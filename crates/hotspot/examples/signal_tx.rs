//! Send a plain signal into a dummy load with an SX1255, for an analyser on the bench, or
//! write it to a file.
//!
//! cargo run --release -p hotspot --example signal_tx -- CONFIG SECONDS SIGNAL --transmit dummy-load
//! cargo run --release -p hotspot --example signal_tx -- CONFIG SECONDS SIGNAL --transmit --tx-iq FILE
//!
//! SIGNAL is one of
//!
//! - `carrier`: nothing but the carrier, on the channel. The chip's own oscillator leaks out
//!   at the same frequency, and one cannot be told from the other;
//! - `tone`: a single line `TONE_HZ` above the channel. What is on the channel is then the
//!   leakage, and what is as far below it is the image;
//! - `m17`: M17's bit error rate test, as `bert_tx` sends it with a Pluto.
//!
//! The first command switches the transmitter on. It goes the hotspot's way to the radio, with
//! the same channels, highest power, limit of 180 s, watchdog and sign of life for a board's
//! transmit guard. As the hotspot, it first measures the sample rate, which takes about 11 s.
//! In place of the limit of 10 minutes in any 15, it waits after sending, before it ends.
//!
//! CONFIG is the hotspot's, with `uri = "sx1255:"`, and `enabled = true` under `[transmit]`.
//! No signal carries a callsign, so none must ever reach an antenna. `dummy-load` says that
//! there is a load on the transmit connector. The file is as the hotspot's: cs16, 384000
//! samples per second.

pub mod rest;
mod sending;

use hotspot::{
    air::MAX_ON_AIR,
    config::Config,
    source::{Heard, Source},
    transmitter::{Permit, Sink, Transmitter},
    txguard::TxGuard,
};
use m17_phy::{HZ_PER_UNIT, tx::bert_symbols};
use m17_sys::FRAME_SYMBOLS;
use sending::{Asked, FRAMES_PER_SECOND};
pub use sending::{Stop, pause, send};
use std::{
    process::ExitCode,
    sync::mpsc::RecvTimeoutError,
    thread::sleep,
    time::{Duration, Instant},
};

const USAGE: &str =
    "usage: signal_tx CONFIG SECONDS carrier|tone|m17 --transmit dummy-load|--tx-iq FILE";
const UNSURE: &str = "the transmitter may still be on until the watchdog switches it off; if in \
    doubt, pull the Raspberry Pi's plug";
/// The sample rate is known after 11 s, unless samples are lost.
const PATIENCE: Duration = Duration::from_secs(60);
/// A guard reports once a second.
const REPORTS: Duration = Duration::from_secs(3);
/// The modulator makes a steady line of a symbol that is repeated, `HZ_PER_UNIT` times the
/// symbol above the channel. So this one is no further out than M17's outer symbols, 3, and
/// what a chip adds at three times the distance is still inside 12.5 kHz. A 3 would not do: a
/// little of the symbol rate is left 4800 Hz to each side of the line, just where the image
/// would be.
const TONE: i8 = 2;
pub const TONE_HZ: f32 = TONE as f32 * HZ_PER_UNIT;

#[derive(Clone, Copy, PartialEq)]
enum Signal {
    Carrier,
    Tone,
    M17,
}

impl Signal {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "carrier" => Some(Signal::Carrier),
            "tone" => Some(Signal::Tone),
            "m17" => Some(Signal::M17),
            _ => None,
        }
    }

    /// The hotspot's transmitter takes nothing but symbols, and these are all it needs. So the
    /// amplitude is that of any M17 signal.
    fn symbols(self, frames: usize) -> Vec<i8> {
        match self {
            Signal::Carrier => vec![0; frames * FRAME_SYMBOLS],
            Signal::Tone => vec![TONE; frames * FRAME_SYMBOLS],
            Signal::M17 => bert_symbols(frames),
        }
    }

    /// What to look for.
    fn text(self) -> String {
        match self {
            Signal::Carrier => "a plain carrier on the channel".into(),
            Signal::Tone => format!(
                "one line {TONE_HZ} Hz above the channel; on the channel is the leakage, and \
                 {TONE_HZ} Hz below it the image"
            ),
            Signal::M17 => "M17's bit error rate test".into(),
        }
    }
}

/// An SX1255's board. Nothing can be sent before its `source` has measured the sample rate.
/// When that ends, the transmitter goes off, too.
pub struct Board {
    pub sink: Box<dyn Sink>,
    pub source: Source,
    pub guard: Option<TxGuard>,
}

fn open(permit: &Permit, config: &Config) -> Result<Board, String> {
    let shared = hotspot::source::board::Shared::new(&config.radio);
    let guard = shared.guard.clone();
    let sink = hotspot::board_sink::BoardSink::new(permit, config, shared.clone());
    let sink = sink.map_err(|e| e + &explained(guard.as_ref()))?;
    Ok(Board {
        sink: Box::new(sink),
        source: Source::board(config.radio.clone(), shared),
        guard,
    })
}

/// Without its supply the radio does not answer. A guard that can cut it says so.
fn explained(guard: Option<&TxGuard>) -> String {
    let said = guard.and_then(TxGuard::explains);
    said.map_or(String::new(), |said| format!("; {said}"))
}

/// Waits until the sample rate is known, and then has the watchdog checked. Returns when both
/// are fine, or when asked to stop. The first answer counts: whoever started this can start it
/// again.
fn prove(
    asked: &Asked,
    board: &mut Board,
    stop: &Stop,
    say: impl Fn(String),
) -> Result<(), String> {
    let start = Instant::now();
    while !stop.asked() {
        // Without its supply the chip never answers.
        let (guard, now) = (board.guard.as_ref(), Instant::now());
        if let Some(guard) = guard.filter(|guard| guard.stuck(now) || guard.has_cut(now)) {
            return Err(guard.forbids(now).unwrap_or_default());
        }
        match board.source.events.recv_timeout(Duration::from_millis(50)) {
            Ok(Heard::Judged) => {
                board.sink.check();
                if let Some(why) = board.sink.refusal() {
                    return Err(format!("transmitting is refused: {why}"));
                }
                say("the watchdog works, and the transmitter is off".into());
                return heed(asked, board.guard.as_ref(), stop);
            }
            Ok(Heard::Connected(radio)) => say(format!(
                "radio: {radio}; measuring its sample rate, which takes about 11 s"
            )),
            Ok(Heard::Failed(why)) => {
                let advice = asked.config.radio.advice();
                let said = explained(guard);
                return Err(format!("the radio failed: {why}; {advice}{said}"));
            }
            Err(RecvTimeoutError::Disconnected) => return Err("the receiver crashed".into()),
            // What a `Note` says about the rate is in the refusal, too.
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
        }
        if start.elapsed() > PATIENCE {
            return Err(format!(
                "transmitting is refused: the sample rate could not be measured within {} s, \
                 see docs/troubleshooting.md",
                PATIENCE.as_secs()
            ));
        }
    }
    Ok(())
}

/// What a board's transmit guard has to say, if there is one. It also knows what other
/// programs have sent lately.
fn heed(asked: &Asked, guard: Option<&TxGuard>, stop: &Stop) -> Result<(), String> {
    let Some(guard) = guard else {
        return Ok(());
    };
    // Its last report may be from before the check, which has written the registers anew.
    let checked = Instant::now();
    while let Some(why) = guard.refusal(Instant::now()) {
        if stop.asked() {
            return Ok(());
        }
        if checked.elapsed() > REPORTS {
            return Err(format!("transmitting is refused: {why}"));
        }
        sleep(Duration::from_millis(50));
    }
    let used = guard.used().map_or(Duration::ZERO, |(_, used)| used);
    if used + Duration::from_secs(asked.seconds.into()) > MAX_ON_AIR {
        return Err(format!(
            "the board's transmit guard has counted {} s on the air lately, and {} s more would \
             be over 10 minutes in 15",
            used.as_secs(),
            asked.seconds
        ));
    }
    Ok(())
}

/// `on_air` becomes the time for which the radio transmitted, however this ends. `open` finds
/// the board.
pub fn run(
    args: &[&str],
    stop: &Stop,
    say: impl Fn(String),
    on_air: &mut Duration,
    open: impl FnOnce(&Permit, &Config) -> Result<Board, String>,
) -> Result<(), String> {
    let [path, seconds, signal, options @ ..] = args else {
        return Err(USAGE.into());
    };
    let signal = Signal::from_name(signal).ok_or(USAGE)?;
    let asked = Asked::new(USAGE, path, seconds, options)?;
    if !asked.config.radio.is_sx1255() {
        let why =
            "this is for an SX1255 only, with uri = \"sx1255:\"; for a Pluto there is bert_tx";
        return Err(why.into());
    }
    // Ends after the transmitter, and also takes the chip away from one that hangs.
    let mut _source = None;
    let transmitter = match asked.file(&say)? {
        Some(file) => Transmitter::new(&asked.permit, file),
        None => {
            stop.opens(UNSURE);
            // Whoever has pressed Ctrl-C waits to hear whether it is off.
            let whether = |e: String| match stop.asked() {
                true => format!("{e}; {UNSURE}"),
                false => e,
            };
            let mut board = open(&asked.permit, &asked.config).map_err(whether)?;
            // It would only hear itself.
            board.source.set_deaf(true);
            prove(&asked, &mut board, stop, &say).map_err(whether)?;
            _source = Some(board.source);
            Transmitter::new(&asked.permit, board.sink)
        }
    };
    if stop.asked() {
        say(format!(
            "stopped before anything was sent{}",
            stop.ended(true)
        ));
        return Ok(());
    }
    say(signal.text());
    let symbols = signal.symbols(asked.frames());
    let (sent, end) = asked.transmit(transmitter, &symbols, stop, &say, on_air)?;
    say(format!(
        "sent {:.1} s{end}",
        (sent + 1) as f64 / f64::from(FRAMES_PER_SECOND)
    ));
    Ok(())
}

fn main() -> ExitCode {
    sending::start(|args, stop, say, on_air| run(args, stop, say, on_air, open))
}

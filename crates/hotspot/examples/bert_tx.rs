//! Send M17's bit error rate test into a dummy load, for a receiver on the bench, or
//! write it to a file.
//!
//! cargo run --release -p hotspot --example bert_tx -- CONFIG SECONDS --transmit dummy-load
//! cargo run --release -p hotspot --example bert_tx -- CONFIG SECONDS --transmit --tx-iq FILE
//!
//! The first one switches the transmitter of a Pluto on. It goes the hotspot's way to the
//! radio, with the same channels, highest power, limit of 180 s and watchdog. The limit of
//! 10 minutes in any 15 is not part of that way. In place of it, this waits after sending,
//! before it ends.
//!
//! CONFIG is the hotspot's, with `enabled = true` under `[transmit]`. The test carries no
//! callsign, so it must never reach an antenna. `dummy-load` says that there is a load
//! on the transmit port. The file is as the hotspot's: cs16, 384000 samples per second.

pub mod rest;

use hotspot::{
    air::{MAX_FRAMES, Order},
    config::Config,
    playout::FRAME_PERIOD,
    pluto_sink::PlutoSink,
    print_line,
    transmitter::{FileSink, Permit, Sink, Transmitter},
};
use m17_phy::tx::bert_symbols;
use std::{
    io,
    process::{ExitCode, exit},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread::sleep,
    time::{Duration, Instant},
};

const USAGE: &str = "usage: bert_tx CONFIG SECONDS --transmit dummy-load|--tx-iq FILE";
const FRAMES_PER_SECOND: u32 = 25;
const UNSURE: &str = "the transmitter may still be on until the watchdog on the Pluto switches \
    it off; if in doubt, unplug the Pluto";

/// What Ctrl-C asks for.
#[derive(Default)]
pub struct Stop {
    asked: AtomicBool,
    /// Whether a transmitter may be on.
    radio: AtomicBool,
}

impl Stop {
    /// Ctrl-C was pressed: what to say to that, and whether to end at once.
    pub fn press(&self) -> (Option<String>, bool) {
        let again = self.asked.swap(true, SeqCst);
        let text = match (self.radio.load(SeqCst), again) {
            (true, false) => {
                Some("stopping: wait until this says that the transmitter is off".into())
            }
            (true, true) => Some(format!("ended without waiting: {UNSURE}")),
            (false, _) => None,
        };
        (text, again)
    }

    pub fn asked(&self) -> bool {
        self.asked.load(SeqCst)
    }

    /// Nothing is sent any more: what to say about the transmitter, whose last check says
    /// whether it is off.
    pub fn ended(&self, off: bool) -> String {
        match (self.radio.load(SeqCst), off) {
            (false, _) => String::new(),
            (true, true) => {
                self.radio.store(false, SeqCst);
                "; the transmitter is off".into()
            }
            (true, false) => format!("; {UNSURE}"),
        }
    }

    /// Whether a transmitter may still be on.
    pub fn unsure(&self) -> bool {
        self.radio.load(SeqCst)
    }
}

/// Sends `frames` frames of the test, or fewer when asked to stop, and returns how many.
/// `pace` is called before each frame, and has to wait until it is time for it. If the
/// transmitter is still on the air after an error, its thread hangs.
pub fn send(
    transmitter: &Transmitter,
    frames: usize,
    stop: &Stop,
    mut pace: impl FnMut(u32),
) -> Result<usize, String> {
    let symbols = bert_symbols(frames);
    let Some((end, start)) = symbols.as_chunks().0.split_last() else {
        return Ok(0);
    };
    let (began, mut sent) = (Instant::now(), 0);
    let mut kept = transmitter.send(Order::Key);
    for frame in start {
        pace(sent);
        // It is off the air when it has stopped by itself.
        if stop.asked() || !transmitter.on_air() {
            break;
        }
        kept = transmitter.send(Order::Symbols(*frame));
        if !kept {
            break;
        }
        sent += 1;
    }
    // After a gap, an end marker would make it look whole. Without one, the transmitter
    // stops for want of the next frame.
    if kept {
        pace(sent);
        // If the second one is lost, that is so, too.
        kept = transmitter.send(Order::Symbols(*end)) || !transmitter.on_air();
        transmitter.send(Order::Unkey);
    }
    while transmitter.on_air() {
        if began.elapsed() > transmitter.patience() {
            return Err("the transmitter's thread does not come to an end".into());
        }
        sleep(Duration::from_millis(1));
    }
    let lost = (!kept).then(|| "it takes the signal too slowly, so a frame was lost".into());
    let notes = std::iter::from_fn(|| transmitter.note());
    let trouble: Vec<String> = lost.into_iter().chain(notes).collect();
    if trouble.is_empty() {
        // The first one was the preamble.
        Ok(sent.saturating_sub(1) as usize)
    } else {
        Err(trouble.join("; "))
    }
}

/// `on_air` becomes the time for which the radio transmitted, however this ends.
pub fn run(
    args: &[&str],
    stop: &Stop,
    say: impl Fn(String),
    on_air: &mut Duration,
) -> Result<(), String> {
    let [path, seconds, options @ ..] = args else {
        return Err(USAGE.into());
    };
    let (flag, load, file) = match options {
        ["--transmit", "dummy-load"] => (true, true, None),
        ["--transmit", "--tx-iq", file] => (true, false, Some(*file)),
        ["--transmit"] => (true, false, None),
        [] => (false, false, None),
        _ => return Err(USAGE.into()),
    };
    // Preamble and end marker count, too.
    let most = (MAX_FRAMES - 2) / FRAMES_PER_SECOND;
    let seconds = seconds.parse().ok().filter(|s| (1..=most).contains(s));
    let seconds: u32 = seconds.ok_or_else(|| format!("SECONDS is a number from 1 to {most}"))?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let config = Config::parse(&text).map_err(|e| format!("{path}: {e}"))?;
    let permit = Permit::new(&config, flag)?;
    let sink: Box<dyn Sink> = match file {
        Some(file) => {
            say(format!("writing to {file}, not to a radio"));
            Box::new(FileSink::create(file).map_err(|e| format!("{file}: {e}"))?)
        }
        None if !load => {
            return Err(format!(
                "this has no callsign in it, so it is only for a dummy load. If there is one \
                 on the transmit port, say `dummy-load` after --transmit. {USAGE}"
            ));
        }
        None if config.radio.is_sx1255() => {
            return Err("this transmits with a Pluto only, not with an SX1255".into());
        }
        None => {
            stop.radio.store(true, SeqCst);
            // Whoever has pressed Ctrl-C waits to hear whether it is off.
            let sink = PlutoSink::new(&permit, &config).map_err(|e| match stop.asked() {
                true => format!("{e}; {UNSURE}"),
                false => e,
            })?;
            say("the watchdog works, and the transmitter is off".into());
            Box::new(sink)
        }
    };
    if stop.asked() {
        say("stopped before anything was sent".into());
        return Ok(());
    }
    if load {
        say(format!(
            "switching the transmitter on: {seconds} s on {:.4} MHz, gain {} dB, into a dummy load",
            config.radio.frequency_mhz, config.transmit.gain_db
        ));
    }
    let transmitter = Transmitter::new(&permit, sink);
    let start = Instant::now();
    let pace = |n| sleep((start + FRAME_PERIOD * n).saturating_duration_since(Instant::now()));
    let frames = (seconds * FRAMES_PER_SECOND) as usize;
    let result = send(&transmitter, frames, stop, pace);
    if load {
        *on_air = start.elapsed();
    }
    // A thread that hangs may still transmit. Otherwise the last check of the watchdog
    // says whether the transmitter is off.
    let hangs = transmitter.on_air();
    let end = stop.ended(!hangs && !transmitter.refused());
    if hangs {
        // The end of the program must not wait for it.
        std::mem::forget(transmitter);
    }
    let sent = result.map_err(|e| e + &end)?;
    say(format!(
        "sent {sent} frames, {:.1} s{end}",
        sent as f64 / f64::from(FRAMES_PER_SECOND)
    ));
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let say = |text| print_line(io::stdout(), text);
    let stop = Arc::new(Stop::default());
    let handler = ctrlc::set_handler({
        let stop = stop.clone();
        // The second time it ends at once, in case something hangs. That leaves the
        // transmitter to the watchdog. Before its first check there may not be one, but
        // then nothing has been sent, and the attenuation is the largest.
        move || {
            let (text, end) = stop.press();
            text.into_iter().for_each(say);
            if end {
                exit(1);
            }
        }
    });
    let mut on_air = Duration::ZERO;
    let result = handler.map_err(|e| e.to_string());
    let result = result.and_then(|()| run(&args, &stop, say, &mut on_air));
    if let Err(e) = &result {
        print_line(io::stderr(), format_args!("error: {e}"));
    }
    // If that is not sure, somebody has to look after the transmitter now.
    if !on_air.is_zero() && !stop.unsure() {
        // From here on Ctrl-C ends the pause.
        stop.asked.store(false, SeqCst);
        rest::rest(on_air, || stop.asked(), say);
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

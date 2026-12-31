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
mod sending;

use hotspot::{
    pluto_sink::PlutoSink,
    transmitter::{Sink, Transmitter},
};
use m17_phy::tx::bert_symbols;
pub use sending::Stop;
use sending::{Asked, FRAMES_PER_SECOND};
use std::{process::ExitCode, time::Duration};

const USAGE: &str = "usage: bert_tx CONFIG SECONDS --transmit dummy-load|--tx-iq FILE";
const UNSURE: &str = "the transmitter may still be on until the watchdog on the Pluto switches \
    it off; if in doubt, unplug the Pluto";

/// Sends `frames` frames of the test, or fewer when asked to stop, and returns how many.
/// `pace` is called before each frame, and has to wait until it is time for it. If the
/// transmitter is still on the air after an error, its thread hangs.
pub fn send(
    transmitter: &Transmitter,
    frames: usize,
    stop: &Stop,
    pace: impl FnMut(u32),
) -> Result<usize, String> {
    let sent = sending::send(transmitter, &bert_symbols(frames), stop, pace)?;
    // The first one was the preamble.
    Ok(sent.saturating_sub(1))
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
    let asked = Asked::new(USAGE, path, seconds, options)?;
    let sink: Box<dyn Sink> = match asked.file(&say)? {
        Some(file) => file,
        None if asked.config.radio.is_sx1255() => {
            return Err(
                "this transmits with a Pluto only; for an SX1255 there is signal_tx".into(),
            );
        }
        None => {
            stop.opens(UNSURE);
            // Whoever has pressed Ctrl-C waits to hear whether it is off.
            let sink = PlutoSink::new(&asked.permit, &asked.config);
            let sink = sink.map_err(|e| match stop.asked() {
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
    let transmitter = Transmitter::new(&asked.permit, sink);
    let symbols = bert_symbols(asked.frames());
    let (sent, end) = asked.transmit(transmitter, &symbols, stop, &say, on_air)?;
    let sent = sent.saturating_sub(1);
    say(format!(
        "sent {sent} frames, {:.1} s{end}",
        sent as f64 / f64::from(FRAMES_PER_SECOND)
    ));
    Ok(())
}

fn main() -> ExitCode {
    sending::start(run)
}

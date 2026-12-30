//! Switches the transmitter of M17's SX1255 board off when nobody looks after it: see
//! `m17_radio::watchdog`. It takes no options and runs for ever.

#![deny(clippy::print_stdout, clippy::print_stderr)]

use hotspot::print_line;
use std::{io, process::ExitCode};

#[cfg(not(target_arch = "arm"))]
fn main() -> ExitCode {
    use m17_radio::{
        hat::{SOUND_OUT_STATUS, Wires},
        watchdog::{Act, PAUSE, Watchdog, given},
    };
    use std::{fs::read_to_string, thread::sleep, time::Instant};

    let mut wires = match Wires::beside() {
        Ok(wires) => wires,
        Err(e) => {
            print_line(io::stderr(), format_args!("sx1255-watchdog: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let (mut watchdog, start) = (Watchdog::default(), Instant::now());
    let mut failure = String::new();
    loop {
        // While nobody plays anything, there may be nothing to read.
        let status = read_to_string(SOUND_OUT_STATUS).unwrap_or_default();
        match watchdog.look(&mut wires, start.elapsed(), given(&status)) {
            Some(Act::Off(why)) => {
                failure.clear();
                print_line(
                    io::stdout(),
                    format_args!("transmitter switched off: {why}"),
                );
            }
            // It goes on trying, but says so once.
            Some(Act::Failed(why)) if why != failure => {
                print_line(
                    io::stdout(),
                    format_args!("cannot switch the transmitter off: {why}"),
                );
                failure = why;
            }
            _ => {}
        }
        sleep(PAUSE);
    }
}

#[cfg(target_arch = "arm")]
fn main() -> ExitCode {
    let text = "sx1255-watchdog: this program is for a Pluto; an SX1255 needs a 64-bit one";
    print_line(io::stderr(), text);
    ExitCode::FAILURE
}

//! Switches the transmitter of M17's SX1255 board off when nobody looks after it: see
//! `m17_radio::watchdog`. It runs for ever. `device/sx1255-watchdog.service` starts it.
//!
//! With `--reset` it only puts the chip in reset, unless a hotspot has the reset pin. The
//! service does that when the watchdog has ended, such as when the system goes down.

#![deny(clippy::print_stdout, clippy::print_stderr)]

use hotspot::print_line;
use std::{io, process::ExitCode};

#[cfg(not(target_arch = "arm"))]
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => watch(),
        [arg] if arg == "--reset" => match m17_radio::hat::reset_unused() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(format_args!("the chip was not reset: {e}")),
        },
        _ => fail(format_args!("usage: sx1255-watchdog [--reset]")),
    }
}

#[cfg(not(target_arch = "arm"))]
fn fail(why: std::fmt::Arguments) -> ExitCode {
    print_line(io::stderr(), format_args!("sx1255-watchdog: {why}"));
    ExitCode::FAILURE
}

#[cfg(not(target_arch = "arm"))]
fn watch() -> ! {
    use m17_radio::{
        hat::{SOUND_OUT_STATUS, Wires},
        watchdog::{Act, Alive, PAUSE, Watchdog, given},
    };
    use std::{
        fs::read_to_string,
        path::Path,
        thread::sleep,
        time::{Duration, Instant},
    };

    /// It starts early in the boot. The board's files are there a little later.
    const BOOT: Duration = Duration::from_secs(20);

    let (alive, start) = (Alive::from_env(), Instant::now());
    let mut failure = String::new();
    let mut wires = loop {
        let why = match Wires::beside() {
            Ok(wires) => break wires,
            Err(e) => e.to_string(),
        };
        if why != failure && start.elapsed() > BOOT {
            print_line(io::stdout(), format_args!("waiting for the board: {why}"));
            failure = why;
        }
        alive.tell();
        sleep(PAUSE);
    };
    let mut watchdog = Watchdog::default();
    loop {
        // While nobody plays anything, there may be nothing to read.
        let status = read_to_string(SOUND_OUT_STATUS).unwrap_or_default();
        let given = given(&status, Path::new("/proc"));
        match watchdog.round(&mut wires, start.elapsed(), given, &alive) {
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

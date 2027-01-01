//! Tell what works on a new board with an SX1255, and what does not. **It never transmits.**
//!
//! cargo run --release -p hotspot --example board_check -- [--label NAME] [--json FILE]
//!     [--carrier HZ] [--guard PORT] [--hours N] [--play-silence]
//!
//! It needs no signal, and takes about 30 seconds. Put a 50 ohm terminator on the receive
//! connector, and a load on that of the transmitter. The hotspot must not run at the same time.
//! Each check prints a line. After a failure that has what to look at first. `to compare` is no
//! failure: it is unusual by a guess of ours, which no datasheet backs. The exit code is
//! 0 if nothing failed, 1 if something did, and 2 if the check could not be made or was
//! stopped.
//!
//! - `--label` is a name for the board, for the log.
//! - `--json` adds a line to that file, with all that was measured.
//! - `--carrier` looks for the plain carrier of a signal generator on the receive connector, at
//!   that frequency. About -60 dBm is right. The chip stands no more than +6 dBm, and works up
//!   to 0 dBm, by its datasheet. Never connect a handheld.
//! - `--guard` is the serial port of the board's transmit guard, if it has one of its own.
//! - `--hours` goes on receiving for so long afterwards, and reports each gap and each time the
//!   receiver loses its lock.
//! - `--play-silence` plays zeros, and only zeros, through the sound card for a few seconds. The
//!   transmitter stays off, and its gain 0. Without this option nothing is played.
//!
//! Ctrl-C ends it early and in good order. If it is pressed twice, or this is killed, it cleans up
//! nothing: the chip may go on receiving. The transmitter is off then, too, as it always was.
//!
//! This is no part of the hotspot, which has little room on a Pluto, but an example as the
//! other bench tools are. The limits come from the datasheet, DS.SX1255.W.APP Rev. 3.1, where
//! that has any. The others are a guess until somebody has measured boards that work.

pub mod board;
pub mod guard;
pub mod machine;
pub mod measure;
pub mod quiet;
mod real;
pub mod report;
pub mod samples;
pub mod silence;
pub mod wires;

use board::{Board, Closed};
use guard::Witness;
use hotspot::print_line;
use m17_radio::sx1255::CHANNELS_MHZ;
use quiet::Quiet;
use report::{Check, Report, State};
use std::{
    fs::OpenOptions,
    io::{self, Write},
    process::{ExitCode, exit},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{SystemTime, UNIX_EPOCH},
};

const USAGE: &str = "usage: board_check [--label NAME] [--json FILE] [--carrier HZ] \
    [--guard PORT] [--hours N] [--play-silence]";
/// The chip and its board, before anything that depends on it.
const OPEN: &str = "board";
/// A month.
const MOST_HOURS: f64 = 744.0;

#[derive(Debug, Default, PartialEq)]
pub struct Options {
    pub label: Option<String>,
    pub json: Option<String>,
    pub carrier: Option<f64>,
    pub guard: Option<String>,
    pub hours: Option<f64>,
    pub play_silence: bool,
}

impl Options {
    pub fn parse(args: &[&str]) -> Result<Self, String> {
        let mut options = Options::default();
        let mut args = args.iter();
        while let Some(name) = args.next() {
            if *name == "--play-silence" {
                options.play_silence = true;
                continue;
            }
            let value = args.next().ok_or(USAGE)?;
            let text = || Some((*value).to_owned());
            let number = |least: f64, most: f64| {
                let number = value.parse().ok().filter(|n| (least..=most).contains(n));
                let why = || format!("{name} is a number from {least} to {most}");
                number.map(Some).ok_or_else(why)
            };
            match *name {
                "--label" => options.label = text(),
                "--json" => options.json = text(),
                "--guard" => options.guard = text(),
                "--hours" => options.hours = number(0.001, MOST_HOURS)?,
                "--carrier" => {
                    let (first, last) = CHANNELS_MHZ.into_inner();
                    options.carrier = number(first * 1e6, last * 1e6)?;
                }
                _ => return Err(USAGE.into()),
            }
        }
        Ok(options)
    }
}

/// Makes all the checks. An error if there was nothing to check, or nobody may.
pub fn run<D: Board>(options: &Options, board: &mut D, report: &mut Report) -> Result<(), String> {
    // Before anything else, so that nothing is transmitted.
    let mut bus = match board.open() {
        Ok(bus) => Some(Quiet::new(bus)),
        Err(Closed::Busy(why)) => {
            return Err(format!(
                "another program has the board, or this user may not use it: {why}. Stop the \
                 hotspot first"
            ));
        }
        Err(Closed::Missing(why)) => {
            let check = Check::failed(OPEN, why, "wires to the chip");
            report.add(check.causes(&[
                machine::OVERLAY,
                "the user's groups: spi, gpio and audio",
                "the connector: does the board sit on all of its pins?",
            ]));
            None
        }
    };
    let mut witness = Witness::new(board);
    let mut off = bus.as_ref().is_some_and(|bus| bus.off);
    machine::system(board, report);
    witness.look();
    let alive = match &mut bus {
        Some(bus) => {
            let alive = chip(options, board, bus, &mut witness, report);
            // What the last look at it says.
            off = bus.standby();
            alive
        }
        None => {
            report.skip(&CHIP, "no wires to the chip");
            report.skip(&samples::ALL, "no wires to the chip");
            report.skip(&silence::ALL, "no wires to the chip");
            guard::reports(board, options.guard.as_deref(), report)
        }
    };
    if !report.stopped() {
        guard::sign_of_life(board, options.guard.as_deref(), alive, report);
        machine::speed(report);
    }
    if let (Some(hours), Some(bus)) = (options.hours, &mut bus) {
        if off && !report.stopped() {
            samples::soak(
                board,
                bus,
                hours,
                options.carrier,
                || witness.look(),
                report,
            );
            off = bus.standby();
        } else {
            report.skip(&[samples::SOAK], "the chip does not work");
        }
    }
    // Asleep from here on, or in reset.
    let wired = bus.is_some();
    drop(bus);
    if wired {
        witness.tell(off, report);
    } else {
        report.skip(&[guard::SILENT], "no wires to the chip");
    }
    Ok(())
}

const CHIP: [&str; 9] = [
    wires::WIRES,
    wires::PATTERNS,
    wires::RESET,
    wires::TRANSMITTER,
    wires::OSCILLATOR,
    wires::LOCK,
    wires::SUPPLY,
    wires::LOCK_PIN,
    wires::TX_LOCK_PIN,
];

/// Returns what `guard::reports` does.
fn chip<D: Board>(
    options: &Options,
    board: &mut D,
    bus: &mut Quiet<D::Bus>,
    witness: &mut Witness,
    report: &mut Report,
) -> Option<bool> {
    if !wires::spi(bus, board.spi_hz(), report) {
        report.skip(&CHIP[2..], "SPI does not work");
        let alive = guard::reports(board, options.guard.as_deref(), report);
        report.skip(&samples::ALL, "SPI does not work");
        report.skip(&silence::ALL, "SPI does not work");
        return alive;
    }
    if board.has_line(m17_radio::hat::RESET_LINE) {
        wires::reset(bus, report);
    } else {
        report.skip(&[wires::RESET], "there is no line for it");
    }
    wires::transmit_registers(bus, report);
    witness.look();
    // Whatever that says, the receiver is tried.
    let ready = wires::ready(bus);
    let mut pin = match board.input(machine::LOCK_RX) {
        Ok(pin) => pin,
        Err(e) => {
            report.note(format!("{}: {e}", machine::LOCK_RX));
            None
        }
    };
    wires::clock(bus, &ready, pin.as_mut(), report);
    let why = if board.has_line(machine::LOCK_TX) {
        "RADIO_PLL_LOCK_TX needs a transmission"
    } else {
        "the board has no line RADIO_PLL_LOCK_TX"
    };
    report.skip(&[wires::TX_LOCK_PIN], why);
    witness.look();
    let alive = guard::reports(board, options.guard.as_deref(), report);
    let from = report.checks.len();
    samples::check(board, bus, options.carrier, report);
    witness.look();
    let come = |c: &Check| c.name == samples::SAMPLES && c.state == State::Ok;
    if report.checks[from..].iter().any(come) {
        silence::check(board, bus, options.play_silence, report);
        witness.look();
    } else {
        report.skip(
            &silence::ALL,
            "no samples come, so there is no clock to play with",
        );
    }
    alive
}

pub fn exit_code(report: &Report) -> u8 {
    if report.count(State::Failed) > 0 {
        1
    } else if report.stopped() {
        2
    } else {
        0
    }
}

/// Adds a line to the file, whatever is in it.
pub fn log(path: &str, line: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    file.write_all(format!("{line}\n").as_bytes())
}

fn main() -> ExitCode {
    let say = |text: String| print_line(io::stdout(), text);
    let fail = |why: String| {
        print_line(io::stderr(), format_args!("error: {why}"));
        ExitCode::from(2)
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let options = match Options::parse(&args) {
        Ok(options) => options,
        Err(why) => return fail(why),
    };
    // Now, and not after half a minute.
    if let Some(path) = &options.json
        && let Err(e) = OpenOptions::new().append(true).create(true).open(path)
    {
        return fail(format!("{path}: {e}"));
    }
    let stop = Arc::<AtomicBool>::default();
    let handler = ctrlc::set_handler({
        let stop = stop.clone();
        // The transmitter is off all the time. So the second time nothing has to be waited for.
        move || {
            if stop.swap(true, SeqCst) {
                exit(2);
            }
        }
    });
    if let Err(e) = handler {
        return fail(e.to_string());
    }
    say("this never transmits. Ctrl-C ends it early".into());
    if options.play_silence {
        say("it plays zeros, and only zeros, into a transmitter that is off".into());
    }
    if let Some(hz) = options.carrier {
        say(format!(
            "WARNING: the signal at {hz} Hz on the receive connector should have about -60 dBm. \
             Above 0 dBm nothing is right, and above +6 dBm the chip may break"
        ));
    }
    let mut report = Report::new(&say, &stop);
    let result = run(&options, &mut real::Real::default(), &mut report);
    if let Err(why) = result {
        return fail(why);
    }
    say(report.summary());
    if let Some(path) = &options.json {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let line = report.json(options.label.as_deref(), now.map_or(0, |t| t.as_secs()));
        if let Err(e) = log(path, &line) {
            return fail(format!("{path}: {e}"));
        }
    }
    ExitCode::from(exit_code(&report))
}

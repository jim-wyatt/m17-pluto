//! What a board with a transmit guard of its own has more than others: its reports, the sign of
//! life, and a line that tells whether the transmitter is on.

use super::{
    board::{Board, Input, Output},
    machine::TX_STATE,
    report::{Check, Report},
};
use hotspot::txguard::{Line, TxGuard};
use m17_radio::hat::KEEPALIVE_LINE;
use std::{
    io::{self, Read},
    thread::sleep,
    time::{Duration, Instant},
};

pub const REPORTS: &str = "guard's reports";
pub const READY: &str = "guard ready";
/// Only what Linux sees at its own end of the line.
pub const LIFE: &str = "sign-of-life pin";
/// From there to the guard.
pub const WIRE: &str = "sign-of-life wire";
pub const SILENT: &str = "transmitter off";

/// It sends one report a second.
const LISTEN: Duration = Duration::from_millis(4500);
const LEAST: u32 = 3;
/// Longer than any report.
const LONGEST: usize = 200;

#[derive(Default)]
struct Heard {
    bytes: usize,
    /// Lines that end, and those of them that make sense.
    lines: u32,
    good: u32,
    last: Option<Line>,
    /// The transmitter was on in one of them.
    on: bool,
    /// It has seen the sign of life in one of them.
    alive: bool,
}

/// `each` is called every 25 ms.
fn listen(
    port: &mut dyn Read,
    guard: &TxGuard,
    report: &Report,
    each: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<Heard> {
    let (mut heard, mut line, mut buffer) = (Heard::default(), Vec::new(), [0; 1024]);
    // The first may have begun before.
    let mut whole = false;
    let start = Instant::now();
    while start.elapsed() < LISTEN && !report.stopped() {
        each()?;
        let count = match port.read(&mut buffer) {
            Ok(0) => return Err(io::Error::other("the port has gone")),
            Ok(count) => count,
            Err(e)
                if [io::ErrorKind::WouldBlock, io::ErrorKind::Interrupted].contains(&e.kind()) =>
            {
                0
            }
            Err(e) => return Err(e),
        };
        heard.bytes += count;
        for &byte in buffer.get(..count).unwrap_or_default() {
            if byte != b'\n' {
                if line.len() < LONGEST {
                    line.push(byte);
                }
                continue;
            }
            let parsed = Line::parse(&line);
            let alive = String::from_utf8_lossy(&line).contains(" beat=alive ");
            line.clear();
            if parsed.is_none() && !whole {
                whole = true;
                continue;
            }
            whole = true;
            heard.lines += 1;
            if let Some(parsed) = parsed {
                heard.good += 1;
                heard.on |= parsed.on;
                heard.alive |= alive;
                heard.last = Some(parsed);
                guard.hear(Instant::now(), parsed);
            }
        }
        sleep(Duration::from_millis(25));
    }
    Ok(heard)
}

/// The chip has to be out of reset, with its transmit level written. Returns whether the guard
/// has seen a sign of life, though there is none yet. `None` if it did not say.
pub fn reports<D: Board>(board: &mut D, port: Option<&str>, report: &mut Report) -> Option<bool> {
    let Some(name) = port else {
        report.skip(&[REPORTS, READY], "needs --guard and its serial port");
        return None;
    };
    const WANTED: &str = "3 good ones in 4.5 s, and no bad one";
    let guard = TxGuard::new(name, Instant::now());
    let heard = board
        .guard(name)
        .and_then(|mut port| listen(&mut *port, &guard, report, &mut || Ok(())));
    let heard = match heard {
        Ok(heard) => heard,
        Err(e) => {
            let check = Check::failed(REPORTS, format!("{name}: {e}"), WANTED);
            report.add(check.causes(&[
                "the name of the port: `ls -l /dev/serial*`",
                "the device tree: is the serial port in it? On a Raspberry Pi `enable_uart=1` in \
                 config.txt",
                "the user's groups: dialout",
            ]));
            report.skip(&[READY], "no reports");
            return None;
        }
    };
    let Heard {
        bytes, lines, good, ..
    } = heard;
    let measured = if bytes == 0 {
        "nothing comes".into()
    } else {
        format!("{good} good ones of {lines} lines, {bytes} bytes")
    };
    let check = if good >= LEAST {
        // One that is spoiled does no harm, and nobody knows how many are usual.
        Check::guess(REPORTS, good == lines, measured, WANTED)
    } else {
        Check::failed(REPORTS, measured, WANTED)
    };
    let causes: &[&str] = if bytes == 0 {
        &[
            "the wire from the guard's output to the serial input: joints, and not output to output",
            "the guard's supply, and whether it has a program",
            "the console of Linux, which must not use this port",
        ]
    } else if good == 0 {
        &[
            "the speed: 115200 baud, 8 bits, no parity",
            "the guard's own clock",
            "a wire that is inverted, or another device on this port",
        ]
    } else {
        &[
            "the ground between the two, and the length of the wire",
            "the guard's own clock",
            "another program that reads from the same port",
        ]
    };
    report.add(check.causes(causes));
    let Some(last) = heard.last else {
        report.skip(&[READY], "no reports");
        return None;
    };
    let state = match last {
        _ if heard.on => "it says that the transmitter is on",
        Line { tripped: true, .. } => "it has switched off",
        Line { reset: true, .. } => "it sees the radio in reset",
        _ => "ready",
    };
    let why = guard.forbids(Instant::now());
    let mut measured = match &why {
        Some(why) => format!("{state}; {why}"),
        None => state.into(),
    };
    // Not every guard has these words. By themselves they are neither good nor bad.
    if let Some(helper) = last.helper {
        measured += &format!("; the board's second sign of life: {}", helper.text());
    }
    if let Some(supply) = last.supply {
        measured += &format!("; the radio's supply, by the guard: {}", supply.text());
    }
    let good = why.is_none() && !heard.on;
    report.add(
        Check::new(
            READY,
            good,
            measured,
            "ready, with nothing against transmitting",
        )
        .causes(&[
            "what it names: docs/troubleshooting.md has a list, under `guard:`",
            "the radio's supply, if the guard can cut it: is it switched on, and was it switched off \
             and on after a cut?",
            "the switch on the board that forbids transmitting, if it has one",
            "the wires from the guard to the radio's SPI and reset",
        ]),
    );
    Some(heard.alive)
}

/// It may be the wire, or the guard counts only while the amplifier is on, which is bit 3 of
/// `MODE`. Nothing here ever sets that.
const UNSEEN: &str = "NOTHING IS KNOWN of this wire, and it may be broken: the guard has not reported \
                      the changes. One that counts them only while the transmitter is on never does \
                      so here. Then the first transmission into a load is the first proof";
/// The guard counts no change that comes sooner than 20 ms after the last.
const PACE: Duration = Duration::from_millis(50);

/// `port` is that of the guard, if there is one, and `before` what `reports` has returned.
pub fn sign_of_life<D: Board>(
    board: &mut D,
    port: Option<&str>,
    before: Option<bool>,
    report: &mut Report,
) {
    const WANTED: &str = "what is read back is what was set. It says nothing about the wire";
    let mut line = match board.output(KEEPALIVE_LINE) {
        Ok(Some(line)) => line,
        Ok(None) => {
            report.skip(&[LIFE, WIRE], "the board has no line SX1255_TX_KEEPALIVE");
            return;
        }
        Err(e) => {
            let check = Check::failed(LIFE, e.to_string(), WANTED);
            report.add(check.causes(&["another program that has the line"]));
            report.skip(&[WIRE], "the line cannot be set");
            return;
        }
    };
    let mut trial = || {
        let (mut low, mut high) = (0, 0);
        for n in 0..6 {
            let wanted = n % 2 == 0;
            line.set(wanted)?;
            sleep(PACE);
            let wrong = line.level()? != wanted;
            *if wanted { &mut high } else { &mut low } += u32::from(wrong);
        }
        Ok::<_, io::Error>((low, high))
    };
    let result = trial();
    let _ = line.set(false);
    let works = matches!(result, Ok((0, 0)));
    let check = match result {
        Err(e) => Check::failed(LIFE, e.to_string(), WANTED),
        Ok((0, 0)) => Check::new(LIFE, true, "right 6 times of 6".into(), WANTED),
        Ok((low, high)) => {
            let measured = format!("{high} of 3 times not high, {low} of 3 times not low");
            Check::failed(LIFE, measured, WANTED)
        }
    };
    report.add(check.causes(&[
        "a short from that line to ground, to 3.3 V or to the pin beside it",
        "something else that drives the same line",
        "the device tree: is the line named so the right one?",
    ]));
    match port {
        _ if !works => report.skip(&[WIRE], "the line cannot be set"),
        None => report.skip(&[WIRE], "only a guard's reports can show it: needs --guard"),
        // Then it proves nothing that it does while the line changes.
        Some(_) if before == Some(true) => report.skip(
            &[WIRE],
            "the guard has reported `beat=alive` before the line changed at all",
        ),
        Some(_) if before.is_none() => {
            report.skip(&[WIRE], "the guard sent no reports before the line changed");
        }
        Some(port) => {
            let heard = beaten(board, port, &mut *line, report);
            let _ = line.set(false);
            match heard {
                Ok(true) => {
                    let measured = "the guard reports a sign of life, `beat=alive`, and did not \
                                    before the line changed";
                    let measured = measured.into();
                    report.add(Check::new(WIRE, true, measured, ""));
                }
                Ok(false) => report.skip(&[WIRE], UNSEEN),
                Err(e) => report.skip(&[WIRE], &e.to_string()),
            }
        }
    }
}

/// Whether the guard sees the line change.
fn beaten<D: Board>(
    board: &mut D,
    port: &str,
    line: &mut dyn Output,
    report: &Report,
) -> io::Result<bool> {
    let (mut high, mut due) = (false, Instant::now());
    let mut beat = || {
        if Instant::now() >= due {
            high = !high;
            line.set(high)?;
            due = Instant::now() + PACE;
        }
        Ok(())
    };
    let guard = TxGuard::new(port, Instant::now());
    let heard = listen(&mut *board.guard(port)?, &guard, report, &mut beat)?;
    Ok(heard.alive)
}

/// Looks at `SX1255_TX_STATE` from the start to the end, if there is one.
pub struct Witness {
    line: Option<Box<dyn Input>>,
    fault: Option<String>,
    high: u32,
}

impl Witness {
    pub fn new<D: Board>(board: &D) -> Self {
        let (line, fault) = match board.input(TX_STATE) {
            Ok(line) => (line, None),
            Err(e) => (None, Some(e.to_string())),
        };
        Witness {
            line,
            fault,
            high: 0,
        }
    }

    pub fn look(&mut self) {
        match self.line.as_mut().map(|line| line.was_high()) {
            Some(Ok(high)) => self.high += u32::from(high),
            Some(Err(e)) => self.fault = Some(e.to_string()),
            None => {}
        }
    }

    /// `chip` is whether the chip itself has said that its transmitter is off each time.
    pub fn tell(&mut self, chip: bool, report: &mut Report) {
        self.look();
        let line = match (&self.line, &self.fault, self.high) {
            (_, Some(fault), _) => format!("{TX_STATE}: {fault}"),
            (None, None, _) => format!("there is no line {TX_STATE}"),
            (Some(_), None, 0) => {
                format!("{TX_STATE} was low all the time, which an open wire would be, too")
            }
            (Some(_), None, _) => format!("{TX_STATE} WAS HIGH"),
        };
        let word = if chip {
            "the chip says that it is off"
        } else {
            "the chip does NOT say that it is off"
        };
        let good = chip && self.fault.is_none() && self.high == 0;
        // Whoever has pressed Ctrl-C wants to know, too.
        let check = Check::new(
            SILENT,
            good,
            format!("{word}, and {line}"),
            "off all the time",
        );
        report.keep(check.causes(&[
            "PULL THE PLUG if in doubt: something may be transmitting",
            "the SPI wires, if the checks above say so",
            "the wire and the joint of SX1255_TX_STATE, and what pulls it low",
        ]));
    }
}

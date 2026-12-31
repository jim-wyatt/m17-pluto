//! What the bench tools have in common that send a signal into a dummy load: the command line,
//! Ctrl-C, and the hotspot's transmitter, which gets the signal as symbols and in time.

use super::rest;
use hotspot::{
    air::{MAX_FRAMES, Order},
    config::Config,
    playout::FRAME_PERIOD,
    print_line,
    transmitter::{FileSink, Permit, Sink, Transmitter},
};
use std::{
    io,
    process::{ExitCode, exit},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread::sleep,
    time::{Duration, Instant},
};

pub const FRAMES_PER_SECOND: u32 = 25;

/// What Ctrl-C asks for.
#[derive(Default)]
pub struct Stop {
    asked: AtomicBool,
    /// If a transmitter may be on: what to say and do if nobody knows whether it is.
    radio: Mutex<Option<&'static str>>,
    /// The transmitter's thread hangs, so that only the end of the program takes the radio
    /// away from it.
    hangs: AtomicBool,
}

impl Stop {
    /// From here on a transmitter may be on.
    pub fn opens(&self, unsure: &'static str) {
        *self.radio() = Some(unsure);
    }

    fn radio(&self) -> MutexGuard<'_, Option<&'static str>> {
        self.radio.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ctrl-C was pressed: what to say to that, and whether to end at once.
    pub fn press(&self) -> (Option<String>, bool) {
        let again = self.asked.swap(true, SeqCst);
        let text = self.radio().map(|unsure| match again {
            false => "stopping: wait until this says that the transmitter is off".into(),
            true => format!("ended without waiting: {unsure}"),
        });
        (text, again)
    }

    pub fn asked(&self) -> bool {
        self.asked.load(SeqCst)
    }

    /// Nothing is sent any more: what to say about the transmitter, whose last check says
    /// whether it is off.
    pub fn ended(&self, off: bool) -> String {
        let mut radio = self.radio();
        match *radio {
            None => String::new(),
            Some(_) if off => {
                *radio = None;
                "; the transmitter is off".into()
            }
            Some(unsure) => format!("; {unsure}"),
        }
    }

    pub fn hangs(&self) {
        self.hangs.store(true, SeqCst);
    }

    /// Whether a transmitter may still be on.
    pub fn unsure(&self) -> bool {
        self.radio().is_some()
    }
}

/// What the command line asks for, if all of it is allowed.
pub struct Asked<'a> {
    pub seconds: u32,
    pub config: Config,
    pub permit: Permit,
    /// Where the signal goes, if not to a radio with a dummy load.
    file: Option<&'a str>,
}

impl<'a> Asked<'a> {
    /// `options` is what comes after the signal.
    pub fn new(
        usage: &str,
        path: &str,
        seconds: &str,
        options: &[&'a str],
    ) -> Result<Self, String> {
        let (flag, load, file) = match options {
            ["--transmit", "dummy-load"] => (true, true, None),
            ["--transmit", "--tx-iq", file] => (true, false, Some(*file)),
            ["--transmit"] => (true, false, None),
            [] => (false, false, None),
            _ => return Err(usage.into()),
        };
        // Preamble and end marker count, too.
        let most = (MAX_FRAMES - 2) / FRAMES_PER_SECOND;
        let seconds = seconds.parse().ok().filter(|s| (1..=most).contains(s));
        let seconds = seconds.ok_or_else(|| format!("SECONDS is a number from 1 to {most}"))?;
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let config = Config::parse(&text).map_err(|e| format!("{path}: {e}"))?;
        let permit = Permit::new(&config, flag)?;
        if file.is_none() && !load {
            return Err(format!(
                "this has no callsign in it, so it is only for a dummy load. If there is one \
                 on the transmit port, say `dummy-load` after --transmit. {usage}"
            ));
        }
        Ok(Asked {
            seconds,
            config,
            permit,
            file,
        })
    }

    pub fn frames(&self) -> usize {
        (self.seconds * FRAMES_PER_SECOND) as usize
    }

    /// `None` if it goes to a radio.
    pub fn file(&self, say: impl Fn(String)) -> Result<Option<Box<dyn Sink>>, String> {
        let Some(file) = self.file else {
            return Ok(None);
        };
        say(format!("writing to {file}, not to a radio"));
        let sink = FileSink::create(file).map_err(|e| format!("{file}: {e}"))?;
        Ok(Some(Box::new(sink)))
    }

    /// Sends `symbols`, or fewer when asked to stop. Returns how many frames went out before
    /// the last one, and what there is to say about the transmitter. `on_air` becomes the time
    /// for which a radio transmitted, however this ends.
    pub fn transmit(
        &self,
        transmitter: Transmitter,
        symbols: &[i8],
        stop: &Stop,
        say: impl Fn(String),
        on_air: &mut Duration,
    ) -> Result<(usize, String), String> {
        let radio = self.file.is_none();
        if radio {
            say(format!(
                "switching the transmitter on: {} s on {:.4} MHz, gain {} dB, into a dummy load",
                self.seconds, self.config.radio.frequency_mhz, self.config.transmit.gain_db
            ));
        }
        let start = Instant::now();
        let pace = |n| sleep((start + FRAME_PERIOD * n).saturating_duration_since(Instant::now()));
        let result = send(&transmitter, symbols, stop, pace);
        if radio {
            *on_air = start.elapsed();
        }
        // A thread that hangs may still transmit. Otherwise the last check of the watchdog
        // says whether the transmitter is off.
        let hangs = transmitter.on_air();
        let end = stop.ended(!hangs && !transmitter.refused());
        if hangs {
            stop.hangs();
            // The end of the program must not wait for it.
            std::mem::forget(transmitter);
        }
        match result {
            Ok(sent) => Ok((sent, end)),
            Err(e) => Err(e + &end),
        }
    }
}

/// Sends `symbols`, whole frames of them, or fewer when asked to stop, and the last frame in
/// any case. Returns how many went out before that one. `pace` is called before each frame, and
/// has to wait until it is time for it. If the transmitter is still on the air after an error,
/// its thread hangs.
pub fn send(
    transmitter: &Transmitter,
    symbols: &[i8],
    stop: &Stop,
    mut pace: impl FnMut(u32),
) -> Result<usize, String> {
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
        Ok(sent as usize)
    } else {
        Err(trouble.join("; "))
    }
}

/// The pause after a transmission, however that ended. By now everything else has been said.
pub fn pause(on_air: Duration, stop: &Stop, say: impl Fn(String)) {
    if on_air.is_zero() || stop.hangs.load(SeqCst) {
        return;
    }
    // From here on Ctrl-C ends the pause. If the transmitter may be on, `press` says so and
    // ends the program, as it does for a second one.
    let unsure = *stop.radio();
    stop.asked.store(unsure.is_some(), SeqCst);
    let Some(unsure) = unsure else {
        return rest::rest(on_air, || stop.asked(), say);
    };
    rest::rest(on_air, || false, |line| say(format!("{unsure}; {line}")));
    say(unsure.into());
}

/// The `main` of a tool whose work is `run`. That gets the command line, and where to say for
/// how long the radio transmitted. After that comes the pause.
pub fn start(
    run: impl FnOnce(&[&str], &Stop, fn(String), &mut Duration) -> Result<(), String>,
) -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let say: fn(String) = |text| print_line(io::stdout(), text);
    let stop = Arc::new(Stop::default());
    let handler = ctrlc::set_handler({
        let stop = stop.clone();
        // The second time it ends at once, in case something hangs. That leaves the
        // transmitter to the watchdog. Before its first check there may not be one, but
        // then nothing has been sent, and the power is the lowest.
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
    pause(on_air, &stop, say);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

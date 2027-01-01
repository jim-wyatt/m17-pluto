//! The program. `HELP` lists its options.

#![deny(clippy::print_stdout, clippy::print_stderr)]

use hotspot::{
    config::Config,
    pluto_sink::PlutoSink,
    print_line,
    run::{Failure, LogOutput, run},
    source::{Source, board::Shared},
    status::{Fixed, RadioState, Report, Reporter, TxMode},
    summary::summary,
    transmitter::{FileSink, Permit, Sink, Transmitter},
    txguard::TxGuard,
    web,
};
use m17_radio::file::Format;
use std::{
    io,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Instant,
};

const USAGE: &str = "usage: hotspot CONFIG [--check] \
    [--iq FILE cs16|cf32 RATE OFFSET_HZ] [--transmit [--tx-iq FILE]]";

/// An M17 signal is about 9 kHz wide.
const MIN_RATE: u32 = 10_000;

const HELP: &str = "\
An M17 hotspot. CONFIG is a file like hotspot.example.toml.

  --check          check the configuration, say what it means, and stop
  --iq FILE cs16|cf32 RATE OFFSET_HZ
                   play a recording in place of the radio, and stop after it
  --transmit       switch the transmitter on when there is something to send;
                   the configuration has to allow it too
  --tx-iq FILE     with --transmit: write to a file, not to the radio
                   (cs16, 384000 samples per second)
  -h, --help       show this
  --version        show the version

The exit code is 0 after a normal end and 1 after an error. It is 75 if the
transmit guard of an SX1255's board has cut the radio's supply: that has to be
switched off and on before the next start.";

/// Whether this was started under the name `m17-tunnel`. On a Pluto that name is
/// a link to this program, as there is little room for a second one.
fn is_tunnel(called: Option<&str>) -> bool {
    called.is_some_and(|name| name.rsplit('/').next() == Some("m17-tunnel"))
}

/// The board's end of `m17-tunnel`. It has nothing to do with the radio, and
/// only ends when something is wrong.
fn tunnel() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let wrong = m17_net::tunnel::board(&args)
        .unwrap_or_else(|| "usage on this board: m17-tunnel --board [PORT]".into());
    print_line(io::stderr(), format_args!("m17-tunnel: {wrong}"));
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    if is_tunnel(std::env::args().next().as_deref()) {
        return tunnel();
    }
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure { why, code }) => {
            print_line(io::stderr(), format_args!("error: {why}"));
            ExitCode::from(code)
        }
    }
}

/// Says which word is wrong.
fn misused(what: String) -> String {
    format!("{what}; `hotspot --help` lists the options")
}

/// Refuses a radio that would go on transmitting without us.
fn radio_sink(permit: &Permit, config: &Config, board: &Shared) -> Result<Box<dyn Sink>, String> {
    if config.radio.is_sx1255() {
        let sink = hotspot::board_sink::BoardSink::new(permit, config, board.clone())?;
        return Ok(Box::new(sink));
    }
    Ok(Box::new(PlutoSink::new(permit, config)?))
}

fn radio_source(config: &Config, board: &Shared) -> Source {
    if config.radio.is_sx1255() {
        return Source::board(config.radio.clone(), board.clone());
    }
    Source::pluto(config.radio.clone())
}

fn start() -> Result<(), Failure> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args.iter().any(|a| ["-h", "--help"].contains(a)) {
        print_line(io::stdout(), format_args!("{USAGE}\n\n{HELP}"));
        return Ok(());
    }
    if args.contains(&"--version") {
        let version = env!("CARGO_PKG_VERSION");
        print_line(io::stdout(), format_args!("hotspot {version}"));
        return Ok(());
    }
    let (path, rest) = args.split_first().ok_or(USAGE)?;
    if path.starts_with('-') {
        let why = misused(format!("the configuration file comes first, not {path}"));
        return Err(why.into());
    }
    let (mut check, mut transmit, mut tx_file, mut recording) = (false, false, None, None);
    let mut rest = rest;
    loop {
        rest = match rest {
            [] => break,
            ["--check", rest @ ..] => {
                check = true;
                rest
            }
            ["--transmit", rest @ ..] => {
                transmit = true;
                rest
            }
            ["--tx-iq", file, rest @ ..] => {
                tx_file = Some(*file);
                rest
            }
            ["--iq", file, format, rate, offset, rest @ ..] => {
                let wrong = |word: &str, want| misused(format!("--iq: {word} is not {want}"));
                let format =
                    Format::from_name(format).ok_or_else(|| wrong(format, "cs16 or cf32"))?;
                let rate = rate
                    .parse()
                    .ok()
                    .filter(|r| *r >= MIN_RATE)
                    .ok_or_else(|| wrong(rate, "a sample rate of 10000 or more"))?;
                let offset = offset
                    .parse()
                    .ok()
                    .filter(|o: &f64| o.is_finite())
                    .ok_or_else(|| wrong(offset, "an offset in Hz"))?;
                recording = Some((*file, format, rate, offset));
                rest
            }
            ["--tx-iq"] => return Err(misused("--tx-iq needs FILE".into()).into()),
            ["--iq", ..] => {
                return Err(misused("--iq needs FILE cs16|cf32 RATE OFFSET_HZ".into()).into());
            }
            [word, ..] => return Err(misused(format!("unknown option {word}")).into()),
        }
    }
    if tx_file.is_some() && !transmit {
        return Err(misused("--tx-iq needs --transmit too".into()).into());
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let config = Config::parse(&text).map_err(|e| format!("{path}: {e}"))?;
    let tx = match (transmit, tx_file) {
        (false, None) => TxMode::Off,
        (true, None) => TxMode::Radio,
        (_, Some(_)) => TxMode::File,
    };
    if check {
        // The flag counts as given.
        if config.transmit.enabled || transmit {
            Permit::new(&config, true).map_err(|e| format!("{path}: {e}"))?;
        }
        let summary = summary(&config, tx);
        print_line(io::stdout(), format_args!("{path} is fine\n{summary}"));
        return Ok(());
    }
    print_line(io::stdout(), summary(&config, tx));
    let (reporter, reports) = match &config.web {
        Some(_) => {
            let (reporter, reports) = Reporter::channel();
            (reporter, Some(reports))
        }
        None => (Reporter::none(), None),
    };
    let mut log = {
        let reporter = reporter.clone();
        move |text: String| {
            print_line(io::stdout(), &text);
            reporter.log(&text);
        }
    };
    // What the two directions of an SX1255 share.
    let board = Shared::new(&config.radio);
    let transmitter = match (transmit, tx_file) {
        (false, None) => None,
        (true, None) => {
            let permit = Permit::new(&config, true)?;
            let sink = radio_sink(&permit, &config, &board).map_err(|e| {
                // Nothing answers without a supply.
                let guard = board.guard.as_ref();
                let said = guard.and_then(TxGuard::explains);
                match guard.is_some_and(|guard| guard.has_cut(Instant::now())) {
                    true => Failure::without_supply(),
                    false => {
                        let said = said.map_or(String::new(), |said| format!("; {said}"));
                        format!("TX: {e}{said}").into()
                    }
                }
            })?;
            log(format!(
                "TX: the radio transmits on {:.4} MHz, gain {} dB",
                config.radio.frequency_mhz, config.transmit.gain_db
            ));
            let mut transmitter = Transmitter::new(&permit, sink);
            transmitter.guard = board.guard.clone();
            Some(transmitter)
        }
        (flag, Some(file)) => {
            let permit = Permit::new(&config, flag)?;
            let sink = FileSink::create(file).map_err(|e| format!("{file}: {e}"))?;
            log(format!("TX: writing to {file}, not to a radio"));
            Some(Transmitter::new(&permit, Box::new(sink)))
        }
    };
    let mut source = match recording {
        Some((file, format, rate, offset)) => {
            let source = Source::recording(file, format, rate, offset)
                .map_err(|e| format!("{file}: {e}"))?;
            log(format!(
                "recording: playing {file}, not listening to a radio"
            ));
            let state = RadioState::Up("playing a recording".into());
            reporter.report(Report::Radio(state));
            source
        }
        None => radio_source(&config, &board),
    };
    source.guard = board.guard.clone();
    let stop = Arc::new(AtomicBool::new(false));
    ctrlc::set_handler({
        let stop = stop.clone();
        move || stop.store(true, Relaxed)
    })
    .map_err(|e| e.to_string())?;
    // Held until `run` returns: dropping it stops the page.
    let _web = config.web.as_ref().zip(reports).map(|(settings, reports)| {
        let fixed = Fixed {
            version: env!("CARGO_PKG_VERSION"),
            callsign: config.callsign.clone(),
            frequency_hz: (config.radio.frequency_mhz * 1e6).round() as u64,
            reflector: config
                .reflector
                .as_ref()
                .map(|r| (format!("{}:{}", r.host, r.port), r.module, r.listen_only)),
            tx,
        };
        web::spawn(settings, fixed, reports, reporter.clone())
    });
    run(
        &config,
        source,
        transmitter,
        &mut LogOutput::new(reporter.clone()),
        &mut log,
        &reporter,
        &stop,
    )
}

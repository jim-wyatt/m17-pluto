//! hotspot CONFIG [--check] [--iq FILE cs16|cf32 RATE OFFSET_HZ]
//!                [--transmit [--tx-iq FILE]]
//!
//! --check only reads the configuration. --iq plays a recording in place of the
//! radio, and stops after it. --transmit switches the transmitter on when there
//! is something to send, if the configuration allows it too. With --tx-iq that
//! goes to a file instead, as cs16 at 384 kS/s.

use hotspot::{
    config::Config,
    pluto_sink::PlutoSink,
    run::{LogOutput, run},
    source::Source,
    transmitter::{FileSink, Permit, Transmitter},
};
use m17_radio::file::Format;
use std::{
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

const USAGE: &str = "usage: hotspot CONFIG [--check] \
    [--iq FILE cs16|cf32 RATE OFFSET_HZ] [--transmit [--tx-iq FILE]]";

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (path, rest) = args.split_first().ok_or(USAGE)?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let config = Config::parse(&text).map_err(|e| format!("{path}: {e}"))?;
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
                let format = Format::from_name(format).ok_or(USAGE)?;
                let rate = rate.parse().map_err(|_| USAGE)?;
                let offset = offset.parse().map_err(|_| USAGE)?;
                recording = Some((*file, format, rate, offset));
                rest
            }
            _ => return Err(USAGE.into()),
        }
    }
    if check {
        println!("{path} is fine");
        return Ok(());
    }
    let transmitter = match (transmit, tx_file) {
        (false, None) => None,
        (true, None) => {
            let permit = Permit::new(&config, true)?;
            let sink = PlutoSink::new(&permit, &config).map_err(|e| format!("TX: {e}"))?;
            println!(
                "TX: the radio transmits on {:.4} MHz, gain {} dB",
                config.radio.frequency_mhz, config.transmit.gain_db
            );
            Some(Transmitter::new(&permit, Box::new(sink)))
        }
        (flag, Some(file)) => {
            let permit = Permit::new(&config, flag)?;
            let sink = FileSink::create(file).map_err(|e| format!("{file}: {e}"))?;
            println!("TX: writing to {file}, not to a radio");
            Some(Transmitter::new(&permit, Box::new(sink)))
        }
    };
    let source = match recording {
        Some((file, format, rate, offset)) => {
            Source::recording(file, format, rate, offset).map_err(|e| format!("{file}: {e}"))?
        }
        None => Source::pluto(config.radio.clone()),
    };
    let stop = Arc::new(AtomicBool::new(false));
    ctrlc::set_handler({
        let stop = stop.clone();
        move || stop.store(true, Relaxed)
    })
    .map_err(|e| e.to_string())?;
    let mut log = |text: String| println!("{text}");
    run(
        &config,
        source,
        transmitter,
        &mut LogOutput::default(),
        &mut log,
        &stop,
    )
}

//! hotspot CONFIG [--check] [--iq FILE cs16|cf32 RATE [OFFSET_HZ]]
//!
//! --check only reads the configuration. --iq plays a recording in place of the
//! radio, and stops after it.

use hotspot::{
    config::Config,
    run::{LogOutput, run},
    source::Source,
};
use m17_radio::file::Format;
use std::{
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

const USAGE: &str = "usage: hotspot CONFIG [--check] [--iq FILE cs16|cf32 RATE [OFFSET_HZ]]";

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
    let source = match *rest {
        [] => Source::pluto(config.radio.clone()),
        ["--check"] => {
            println!("{path} is fine");
            return Ok(());
        }
        ["--iq", file, format, rate, ref offset @ ..] if offset.len() <= 1 => {
            let format = Format::from_name(format).ok_or(USAGE)?;
            let rate = rate.parse().map_err(|_| USAGE)?;
            let offset = offset.first().unwrap_or(&"0").parse().map_err(|_| USAGE)?;
            Source::recording(file, format, rate, offset).map_err(|e| format!("{file}: {e}"))?
        }
        _ => return Err(USAGE.into()),
    };
    let stop = Arc::new(AtomicBool::new(false));
    ctrlc::set_handler({
        let stop = stop.clone();
        move || stop.store(true, Relaxed)
    })
    .map_err(|e| e.to_string())?;
    let mut log = |text: String| println!("{text}");
    run(&config, source, &mut LogOutput::default(), &mut log, &stop)
}

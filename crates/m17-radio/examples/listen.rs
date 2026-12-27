//! Receive M17 with a Pluto and print callsigns and an estimated frame error
//! rate. Never transmits.
//!
//! cargo run --release -p m17-radio --example listen -- [FREQ_MHZ] [options]
//!
//!   FREQ_MHZ         default 441.150
//!   --uri URI        default ip:192.168.2.1
//!   --gain DB|auto   default auto
//!   --ppm PPM        how far this device tunes low; default 0
//!   --record FILE    also save the IQ as cs16, for `replay`
//!   --seconds N      stop by itself

use m17_phy::rx::{DOUBTFUL_METRIC, Event, Receiver, Signal};
use m17_phy::{Complex32, filter};
use m17_radio::file;
use m17_radio::pluto::{Gain, Pluto, SAMPLE_RATE, Settings};
use m17_sys::StreamFrame;
use std::error::Error;
use std::f64::consts::TAU;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// The hotspot's channel: see "Frequency" in CLAUDE.md.
const DEFAULT_MHZ: f64 = 441.150;
/// Tune this far below the signal, to keep it away from the DC spike.
const LO_OFFSET_HZ: f64 = 100_000.0;
const BLOCKS_PER_SECOND: u64 = 25;
/// Seconds between status lines.
const STATUS_PERIOD: u64 = 5;

struct Options {
    signal_hz: f64,
    uri: String,
    gain: Gain,
    ppm: f64,
    record: Option<String>,
    seconds: Option<u64>,
}

fn options() -> Result<Options, Box<dyn Error>> {
    let mut args = std::env::args().skip(1).peekable();
    let mhz: f64 = match args.next_if(|a| !a.starts_with("--")) {
        Some(mhz) => mhz
            .parse()
            .map_err(|_| format!("{mhz:?} is not a frequency in MHz"))?,
        None => DEFAULT_MHZ,
    };
    if !(70.0..=6000.0).contains(&mhz) {
        return Err("the frequency is in MHz, 70 to 6000".into());
    }
    let mut options = Options {
        signal_hz: mhz * 1e6,
        uri: "ip:192.168.2.1".into(),
        gain: Gain::Auto,
        ppm: 0.0,
        record: None,
        seconds: None,
    };
    while let Some(name) = args.next() {
        let value = args.next().ok_or(format!("{name} needs a value"))?;
        match name.as_str() {
            "--uri" => options.uri = value,
            "--gain" if value == "auto" => options.gain = Gain::Auto,
            "--gain" => options.gain = Gain::ManualDb(value.parse()?),
            "--ppm" => options.ppm = value.parse()?,
            "--record" => options.record = Some(value),
            "--seconds" => options.seconds = Some(value.parse()?),
            _ => return Err(format!("unknown option {name}").into()),
        }
    }
    Ok(options)
}

/// Running totals for one transmission.
#[derive(Default)]
struct Totals {
    frames: u32,
    doubtful: u32,
    offset_hz: f64,
    deviation_hz: f64,
}

impl Totals {
    fn add(&mut self, frame: &StreamFrame, synced: bool, signal: &Signal) {
        self.frames += 1;
        self.doubtful += u32::from(!synced || frame.metric > DOUBTFUL_METRIC);
        self.offset_hz += f64::from(signal.offset_hz);
        self.deviation_hz += f64::from(signal.deviation_hz);
    }

    fn report(&self) {
        let n = f64::from(self.frames.max(1));
        println!(
            "  {} frames, {:.1} s, about {:.1}% bad, carrier {:+.0} Hz, deviation {:.0} Hz",
            self.frames,
            f64::from(self.frames) * 0.04,
            100.0 * f64::from(self.doubtful) / n,
            self.offset_hz / n,
            self.deviation_hz / n,
        );
    }
}

fn dbfs(power: f64, samples: usize) -> f64 {
    10.0 * (power / samples.max(1) as f64 + 1e-15).log10()
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let options = options()?;
    let stop = Arc::new(AtomicBool::new(false));
    ctrlc::set_handler({
        let stop = stop.clone();
        move || stop.store(true, Relaxed)
    })?;

    let pluto = Pluto::connect(&options.uri)?;
    println!("{}", pluto.describe());
    println!("transmitter is off");
    let lo_hz = (options.signal_hz - LO_OFFSET_HZ).round() as u64;
    // If the device tunes low, signals appear high by the same amount.
    let shift_hz = options.signal_hz * (1.0 + options.ppm * 1e-6) - lo_hz as f64;
    let mut radio = pluto.receive(&Settings {
        lo_hz,
        gain: options.gain,
    })?;
    let mut recording = match &options.record {
        Some(path) => {
            println!("recording; decode with: replay {path} cs16 {SAMPLE_RATE} {shift_hz:.0}");
            Some(BufWriter::new(File::create(path)?))
        }
        None => None,
    };
    println!("listening on {:.4} MHz", options.signal_hz / 1e6);

    let mut receiver = Receiver::default();
    let mut channel = filter::channel_filter();
    let mut totals: Option<Totals> = None;
    let (mut turns, step) = (0.0, -shift_hz / f64::from(SAMPLE_RATE));
    let (mut iq, mut events) = (Vec::new(), Vec::new());
    let (mut band, mut in_channel) = ((0.0, 0), (0.0, 0));
    let (mut blocks, mut overruns) = (0u64, 0u32);

    while !stop.load(Relaxed)
        && options
            .seconds
            .is_none_or(|s| blocks < s * BLOCKS_PER_SECOND)
    {
        iq.clear();
        if let Err(e) = radio.read(&mut iq) {
            // A signal can interrupt the wait, which is not a fault.
            if stop.load(Relaxed) {
                break;
            }
            return Err(e.into());
        }
        blocks += 1;
        if let Some(out) = &mut recording {
            file::write_cs16(out, &iq)?;
        }
        for z in &mut iq {
            band = (band.0 + f64::from(z.norm_sqr()), band.1 + 1);
            *z *= Complex32::from_polar(1.0, (turns * TAU) as f32);
            turns = (turns + step).fract();
            if let Some(z) = channel.push(*z) {
                in_channel = (in_channel.0 + f64::from(z.norm_sqr()), in_channel.1 + 1);
            }
        }
        receiver.process(&iq, &mut events);
        for event in events.drain(..) {
            match event {
                Event::Lsf(lsf) => println!(
                    "{} -> {}  type {:04x}",
                    lsf.src(),
                    lsf.dst(),
                    lsf.type_field()
                ),
                Event::Frame {
                    frame,
                    synced,
                    signal,
                } => totals
                    .get_or_insert_with(Totals::default)
                    .add(&frame, synced, &signal),
                Event::End { timed_out } => {
                    totals.take().unwrap_or_default().report();
                    println!("  {}", if timed_out { "signal lost" } else { "end" });
                }
            }
        }
        if blocks.is_multiple_of(BLOCKS_PER_SECOND) && radio.overflowed()? {
            overruns += 1;
            println!("OVERRUN: samples were lost in the last second");
        }
        if blocks.is_multiple_of(BLOCKS_PER_SECOND * STATUS_PERIOD) {
            println!(
                "[{:>4} s] channel {:.1} dBFS, band {:.1} dBFS, gain {:.0} dB",
                blocks / BLOCKS_PER_SECOND,
                dbfs(in_channel.0, in_channel.1),
                dbfs(band.0, band.1),
                radio.gain_db()?,
            );
            (band, in_channel) = ((0.0, 0), (0.0, 0));
        }
    }
    if let Some(totals) = totals {
        totals.report();
    }
    if let Some(mut out) = recording {
        out.flush()?;
    }
    println!(
        "stopped after {:.1} s, {overruns} seconds with overruns",
        blocks as f64 / BLOCKS_PER_SECOND as f64
    );
    Ok(())
}

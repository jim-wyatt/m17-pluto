//! Receive M17 with a Pluto and print callsigns and an estimated frame error
//! rate. Never transmits.
//!
//! cargo run --release -p m17-radio --example listen -- [FREQ_MHZ] [options]
//!
//!   FREQ_MHZ         default 441.150
//!   --uri URI        default ip:192.168.2.1
//!   --gain DB|auto   default auto
//!   --ppm PPM        how far this device tunes low; default 0
//!   --record PATH    also save the IQ as cs16, for `replay` and `calibrate`; in
//!                    a directory, the file is named by date, frequency and gain
//!   --record-mb N    stop recording at this size; default 1000, about 11 minutes
//!   --seconds N      stop by itself

use m17_phy::Complex32;
use m17_phy::rx::{DOUBTFUL_METRIC, Event, Receiver, Signal};
use m17_phy::{filter, mixer::Mixer};
use m17_radio::file;
use m17_radio::pluto::{Gain, Pluto, SAMPLE_RATE, Settings, tuning};
use m17_sys::StreamFrame;
use m17_sys::packet::{describe, text};
use std::error::Error;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::SystemTime;

/// The hotspot's default channel: see docs/configuration.md.
const DEFAULT_MHZ: f64 = 441.150;
const BLOCKS_PER_SECOND: u64 = 25;
/// Seconds between status lines.
const STATUS_PERIOD: u64 = 5;

struct Options {
    signal_hz: f64,
    uri: String,
    gain: Gain,
    ppm: f64,
    record: Option<String>,
    record_mb: u64,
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
        record_mb: 1000,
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
            "--record-mb" => options.record_mb = value.parse()?,
            "--seconds" => options.seconds = Some(value.parse()?),
            _ => return Err(format!("unknown option {name}").into()),
        }
    }
    Ok(options)
}

/// UTC, as `2027-01-31_235959Z`, without a crate for it.
fn timestamp(seconds: u64) -> String {
    // Howard Hinnant's civil_from_days, for years that begin in March.
    let days = seconds / 86_400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    let year = year + era * 400 + u64::from(month <= 2);
    let s = seconds % 86_400;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    format!("{year}-{month:02}-{day:02}_{h:02}{m:02}{s:02}Z")
}

fn file_name(seconds: u64, signal_hz: f64, gain: Gain) -> String {
    let gain = match gain {
        Gain::Auto => "auto".into(),
        Gain::ManualDb(db) => format!("{db}dB"),
    };
    let mhz = signal_hz / 1e6;
    format!("{}_{mhz:.4}MHz_gain-{gain}.cs16", timestamp(seconds))
}

/// Writes IQ until the file is as large as allowed, or writing fails.
struct Recorder<W> {
    out: Option<W>,
    bytes: u64,
    limit: u64,
}

impl<W: Write> Recorder<W> {
    fn new(out: W, limit: u64) -> Self {
        Recorder {
            out: Some(out),
            bytes: 0,
            limit,
        }
    }

    /// Why it has stopped, the one time that it does.
    fn write(&mut self, iq: &[Complex32]) -> Option<String> {
        let out = self.out.as_mut()?;
        let size = 4 * iq.len() as u64;
        let why = if self.bytes + size > self.limit {
            "it has reached its size limit, see --record-mb".into()
        } else if let Err(e) = file::write_cs16(out, iq) {
            // A full disk says "No space left on device".
            e.to_string()
        } else {
            self.bytes += size;
            return None;
        };
        self.out = None;
        Some(why)
    }
}

/// A new file in `path` if that is a directory, and else `path` itself.
fn create(path: &str, options: &Options) -> io::Result<(PathBuf, File)> {
    if !Path::new(path).is_dir() {
        return Ok((path.into(), File::create(path)?));
    }
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let now = now.map_or(0, |t| t.as_secs());
    let path = Path::new(path).join(file_name(now, options.signal_hz, options.gain));
    let file = File::create_new(&path)?;
    Ok((path, file))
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
    let tuning = tuning(options.signal_hz, options.ppm);
    let shift_hz = tuning.rx_shift_hz;
    let mut radio = pluto.receive(&Settings {
        lo_hz: tuning.rx_lo_hz,
        gain: options.gain,
    })?;
    let mut recording = match &options.record {
        Some(path) => {
            let (path, file) = create(path, &options).map_err(|e| format!("{path}: {e}"))?;
            let path = path.display();
            println!("recording; decode with: replay {path} cs16 {SAMPLE_RATE} {shift_hz:.0}");
            println!(
                "or measure ppm with: calibrate {:.4} --reference-ppm PPM --file {path} cs16 \
                 {SAMPLE_RATE} {:.6}",
                options.signal_hz / 1e6,
                tuning.rx_lo_hz as f64 / 1e6
            );
            Some(Recorder::new(
                file,
                options.record_mb.saturating_mul(1_000_000),
            ))
        }
        None => None,
    };
    println!("listening on {:.4} MHz", options.signal_hz / 1e6);

    let mut receiver = Receiver::default();
    let mut channel = filter::ChannelFilter::default();
    let mut totals: Option<Totals> = None;
    let mut mixer = Mixer::new(shift_hz, SAMPLE_RATE.into());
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
        if let Some(why) = recording.as_mut().and_then(|r| r.write(&iq)) {
            println!("RECORDING STOPPED, still listening: {why}");
        }
        mixer.process(&mut iq);
        for z in &iq {
            band = (band.0 + f64::from(z.norm_sqr()), band.1 + 1);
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
                Event::PacketFrame { .. } => {}
                Event::Packet(packet) => {
                    println!("  packet, {}: {:?}", describe(&packet), text(&packet));
                }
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
    if let Some(recording) = recording {
        let cut = if recording.out.is_none() {
            ", stopped early"
        } else {
            ""
        };
        println!("recorded {} MB{cut}", recording.bytes / 1_000_000);
    }
    println!(
        "stopped after {:.1} s, {overruns} seconds with overruns",
        blocks as f64 / BLOCKS_PER_SECOND as f64
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_date_frequency_and_gain() {
        assert_eq!(timestamp(0), "1970-01-01_000000Z");
        assert_eq!(timestamp(951_868_799), "2000-02-29_235959Z");
        assert_eq!(timestamp(1_800_000_000), "2027-01-15_080000Z");
        assert_eq!(
            file_name(1_800_000_000, 441_150_000.0, Gain::Auto),
            "2027-01-15_080000Z_441.1500MHz_gain-auto.cs16"
        );
        assert!(file_name(0, 882_300_000.0, Gain::ManualDb(40.0)).ends_with("_gain-40dB.cs16"));
    }

    #[test]
    fn stops_at_the_limit() {
        let mut recorder = Recorder::new(Vec::new(), 100);
        let block = [Complex32::default(); 10];
        assert_eq!(recorder.write(&block), None);
        assert_eq!(recorder.write(&block), None);
        assert!(recorder.write(&block).unwrap().contains("size limit"));
        assert_eq!(recorder.write(&block), None);
        assert_eq!(recorder.bytes, 80);
    }

    #[test]
    fn a_full_disk_stops_it_with_a_message() {
        let full = File::options().write(true).open("/dev/full").unwrap();
        let mut recorder = Recorder::new(full, u64::MAX);
        let why = recorder.write(&[Complex32::default(); 10]).unwrap();
        assert!(why.contains("No space left"), "{why}");
        assert_eq!(recorder.write(&[Complex32::default(); 10]), None);
    }
}

//! Receive M17's bit error rate test with a Pluto or from a recording, and count
//! the wrong bits. Never transmits.
//!
//! cargo run --release -p m17-radio --example bert -- [FREQ_MHZ] [options]
//! cargo run --release -p m17-radio --example bert -- --file FILE cs16|cf32 RATE [OFFSET_HZ]
//!
//!   FREQ_MHZ         default 441.150
//!   --uri URI        default ip:192.168.2.1
//!   --gain DB|auto   default auto
//!   --ppm PPM        how far this device tunes low; default 0
//!   --seconds N      stop by itself
//!
//! OFFSET_HZ is where the signal sits relative to the centre of the recording.
//! Record with `listen --record`.

use m17_phy::bert::{Checker, Event, Frame, Receiver};
use m17_phy::{Complex32, IQ_RATE, filter::ChannelFilter, mixer::Mixer, resample::Resampler};
use m17_radio::file::{self, Format};
use m17_radio::pluto::{Gain, Pluto, SAMPLE_RATE, Settings, tuning};
use std::error::Error;
use std::fs::File;
use std::io::BufReader;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const BLOCKS_PER_SECOND: u64 = 25;
/// Seconds between status lines.
const STATUS_PERIOD: u64 = 5;
/// Bits of a frame on the air, without its sync word.
const CODED_BITS: f64 = 368.0;

/// One test, from its first frame to its end marker.
#[derive(Default)]
struct Totals {
    checker: Checker,
    frames: u32,
    /// How often the signal was lost before the end.
    lost: u32,
    corrected: f64,
    offset_hz: f64,
    deviation_hz: f64,
}

impl Totals {
    fn add(&mut self, frame: &Frame) {
        self.checker.frame(&frame.contents);
        self.frames += 1;
        self.corrected += f64::from(frame.metric) / f64::from(0xFFFF);
        self.offset_hz += f64::from(frame.signal.offset_hz);
        self.deviation_hz += f64::from(frame.signal.deviation_hz);
    }

    fn report(&self) {
        let n = f64::from(self.frames.max(1));
        let Checker { bits, errors, .. } = self.checker;
        let rate = match (bits, errors) {
            (0, _) => "too bad to be counted".into(),
            (_, 0) => format!("no error in {bits} bits"),
            _ => format!(
                "{errors} errors in {bits} bits, rate {:.1e}",
                errors as f64 / bits as f64
            ),
        };
        println!(
            "  {} frames, {:.1} s: {rate}",
            self.frames,
            f64::from(self.frames) * 0.04
        );
        println!(
            "  before error correction about {:.1e}, carrier {:+.0} Hz, deviation {:.0} Hz",
            self.corrected / n / CODED_BITS,
            self.offset_hz / n,
            self.deviation_hz / n,
        );
        if self.lost > 0 || self.checker.lost > 0 {
            println!(
                "  signal lost {} times, place in the sequence {} times: not all is counted",
                self.lost, self.checker.lost
            );
        }
    }
}

#[derive(Default)]
struct Test {
    receiver: Receiver,
    events: Vec<Event>,
    totals: Option<Totals>,
}

impl Test {
    /// Takes IQ at `IQ_RATE`, centred on the signal.
    fn process(&mut self, iq: &[Complex32]) {
        self.receiver.process(iq, &mut self.events);
        for event in self.events.drain(..) {
            match event {
                Event::Start => match &mut self.totals {
                    None => {
                        println!("test begins");
                        self.totals = Some(Totals::default());
                    }
                    Some(totals) => {
                        println!("test goes on");
                        // Some of it is missing.
                        totals.checker.restart();
                    }
                },
                Event::Frame(frame) => self.totals.get_or_insert_default().add(&frame),
                Event::End { timed_out: false } => {
                    println!("test ends");
                    self.totals.take().unwrap_or_default().report();
                }
                Event::End { timed_out: true } => {
                    println!("signal lost");
                    self.totals.get_or_insert_default().lost += 1;
                }
            }
        }
    }

    fn report(&self) {
        if let Some(totals) = &self.totals {
            totals.report();
        }
    }
}

fn replay(args: &[String]) -> Result<(), Box<dyn Error>> {
    let (path, format, rate, offset) = match args {
        [path, format, rate] => (path, format, rate, 0.0),
        [path, format, rate, offset] => (path, format, rate, offset.parse::<f64>()?),
        _ => return Err("usage: bert --file FILE cs16|cf32 RATE [OFFSET_HZ]".into()),
    };
    let format = Format::from_name(format).ok_or("format must be cs16 or cf32")?;
    let rate: u32 = rate.parse()?;
    if rate == 0 {
        return Err("the sample rate must be nonzero".into());
    }
    let mut input = BufReader::new(File::open(path).map_err(|e| format!("{path}: {e}"))?);
    let mut resampler = Resampler::new(rate, IQ_RATE as u32);
    let mut mixer = Mixer::new(offset, rate.into());
    let mut test = Test::default();
    loop {
        let mut iq = file::read(&mut input, format, 1 << 16)?;
        if iq.is_empty() {
            break;
        }
        mixer.process(&mut iq);
        let mut resampled = Vec::new();
        resampler.process(&iq, &mut resampled);
        test.process(&resampled);
    }
    // The end marker is only looked at when all of it has arrived.
    test.process(&vec![Complex32::default(); IQ_RATE as usize / 20]);
    test.report();
    Ok(())
}

fn receive(args: Vec<String>) -> Result<(), Box<dyn Error>> {
    let mut args = args.into_iter().peekable();
    let mhz: f64 = match args.next_if(|a| !a.starts_with("--")) {
        Some(mhz) => mhz
            .parse()
            .map_err(|_| format!("{mhz:?} is not a frequency in MHz"))?,
        None => 441.150,
    };
    if !(70.0..=6000.0).contains(&mhz) {
        return Err("the frequency is in MHz, 70 to 6000".into());
    }
    let mut uri = "ip:192.168.2.1".to_string();
    let (mut gain, mut ppm, mut seconds) = (Gain::Auto, 0.0, u64::MAX);
    while let Some(name) = args.next() {
        let value = args.next().ok_or(format!("{name} needs a value"))?;
        match name.as_str() {
            "--uri" => uri = value,
            "--gain" if value == "auto" => gain = Gain::Auto,
            "--gain" => gain = Gain::ManualDb(value.parse()?),
            "--ppm" => ppm = value.parse()?,
            "--seconds" => seconds = value.parse()?,
            _ => return Err(format!("unknown option {name}").into()),
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    ctrlc::set_handler({
        let stop = stop.clone();
        move || stop.store(true, Relaxed)
    })?;
    let pluto = Pluto::connect(&uri)?;
    println!("{}", pluto.describe());
    println!("transmitter is off");
    let tuning = tuning(mhz * 1e6, ppm);
    let lo_hz = tuning.rx_lo_hz;
    let mut radio = pluto.receive(&Settings { lo_hz, gain })?;
    println!("waiting for a bit error rate test on {mhz:.4} MHz");

    let mut mixer = Mixer::new(tuning.rx_shift_hz, SAMPLE_RATE.into());
    let mut channel = ChannelFilter::default();
    let (mut power, mut samples) = (0.0, 0u32);
    let mut test = Test::default();
    let mut iq = Vec::new();
    let mut blocks = 0;
    while !stop.load(Relaxed) && blocks / BLOCKS_PER_SECOND < seconds {
        iq.clear();
        if let Err(e) = radio.read(&mut iq) {
            // A signal can interrupt the wait, which is not a fault.
            if stop.load(Relaxed) {
                break;
            }
            return Err(e.into());
        }
        blocks += 1;
        mixer.process(&mut iq);
        for z in iq.iter().filter_map(|z| channel.push(*z)) {
            power += f64::from(z.norm_sqr());
            samples += 1;
        }
        test.process(&iq);
        if blocks.is_multiple_of(BLOCKS_PER_SECOND) && radio.overflowed()? {
            println!("OVERRUN: samples were lost in the last second, which counts as errors");
        }
        if blocks.is_multiple_of(BLOCKS_PER_SECOND * STATUS_PERIOD) {
            println!(
                "[{:>4} s] channel {:.1} dBFS, gain {:.0} dB",
                blocks / BLOCKS_PER_SECOND,
                10.0 * (power / f64::from(samples.max(1)) + 1e-15).log10(),
                radio.gain_db()?,
            );
            test.report();
            (power, samples) = (0.0, 0);
        }
    }
    println!("stopped");
    test.report();
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((first, rest)) if first == "--file" => replay(rest),
        _ => receive(args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

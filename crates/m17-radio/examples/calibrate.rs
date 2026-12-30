//! Measure how far a Pluto is off frequency, with a steady carrier whose
//! frequency is well known, and print the `ppm` to set. Only receives.
//!
//! cargo run --release -p m17-radio --example calibrate -- FREQ_MHZ --reference-ppm PPM
//!
//!   FREQ_MHZ             what the carrier really is
//!   --reference-ppm PPM  how far that may be wrong
//!   --uri URI            default ip:192.168.2.1
//!   --gain DB|auto       default auto
//!   --seconds N          default 30
//!   --file FILE cs16|cf32 RATE CENTRE_MHZ
//!                        measure a recording, tuned to CENTRE_MHZ, instead

use m17_phy::Complex32;
use m17_radio::file::{self, Format};
use m17_radio::pluto::{Gain, MAX_PPM, Pluto, SAMPLE_RATE, Settings, tuning};
use std::{error::Error, f64::consts::TAU, fs::File, io::BufReader, process::ExitCode};

/// How far off a device is looked for: a little further than the hotspot can correct, to be
/// able to say so.
const SEARCH_PPM: f64 = MAX_PPM + 5.0;
/// The DC spike sits where the device is tuned, so nothing this near counts.
const DC_GUARD_HZ: f64 = 2_000.0;
/// Parts of up to 0.7 s that have to agree.
const MIN_PARTS: usize = 8;
/// A carrier is this many times the median power of a frequency bin: 20 dB.
const STRONG: f64 = 100.0;
/// A steady carrier moves by less than this.
const MAX_SPREAD_PPM: f64 = 0.25;
/// A value less certain than this is not given.
const MAX_UNCERTAINTY_PPM: f64 = 0.5;

/// Where in the samples to look.
#[derive(Debug, Clone, Copy)]
struct Search {
    signal_hz: f64,
    centre_hz: f64,
    rate: u32,
    half_width_hz: f64,
}

impl Search {
    fn new(signal_hz: f64, centre_hz: f64, rate: u32) -> Result<Self, String> {
        if !(10_000..=10_000_000).contains(&rate) {
            return Err("the sample rate is 10000 to 10000000".into());
        }
        let expected = (signal_hz - centre_hz).abs();
        let half_width_hz = (signal_hz * SEARCH_PPM * 1e-6)
            .min(expected - DC_GUARD_HZ)
            .min(f64::from(rate) / 2.0 - expected);
        if half_width_hz.is_nan() || half_width_hz < DC_GUARD_HZ {
            return Err(format!(
                "the carrier would be {:.1} kHz from where the device is tuned: it has to be at \
                 least 4 kHz away, clear of the DC spike, and inside the {} kHz received",
                expected / 1e3,
                rate / 1000
            ));
        }
        Ok(Search {
            signal_hz,
            centre_hz,
            rate,
            half_width_hz,
        })
    }

    fn ppm(&self, offset_hz: f64) -> f64 {
        // The inverse of `tuning`: a device that tunes low hears signals high.
        (self.centre_hz + offset_hz - self.signal_hz) / self.signal_hz * 1e6
    }
}

/// In-place radix-2 transform. The length is a power of two.
fn fft(x: &mut [(f64, f64)]) {
    let n = x.len();
    let shift = usize::BITS - n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> shift;
        if i < j {
            x.swap(i, j);
        }
    }
    let turns: Vec<_> = (0..n / 2)
        .map(|k| (-TAU * k as f64 / n as f64).sin_cos())
        .collect();
    let mut half = 1;
    while half < n {
        for block in x.chunks_exact_mut(2 * half) {
            let (low, high) = block.split_at_mut(half);
            for (k, (a, b)) in low.iter_mut().zip(high).enumerate() {
                let (sin, cos) = turns[k * (n / 2 / half)];
                let t = (b.0 * cos - b.1 * sin, b.0 * sin + b.1 * cos);
                *b = (a.0 - t.0, a.1 - t.1);
                *a = (a.0 + t.0, a.1 + t.1);
            }
        }
        half *= 2;
    }
}

/// The strongest carrier in one part.
struct Peak {
    /// From the centre of the samples.
    offset_hz: f64,
    /// Another one is within 10 dB of it.
    rivalled: bool,
}

fn peak(search: &Search, part: &[Complex32]) -> Option<Peak> {
    let n = part.len();
    let mut x: Vec<_> = part
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let window = 0.5 - 0.5 * (TAU * i as f64 / n as f64).cos();
            (f64::from(z.re) * window, f64::from(z.im) * window)
        })
        .collect();
    fft(&mut x);
    let bin_hz = f64::from(search.rate) / n as f64;
    let expected = search.signal_hz - search.centre_hz;
    let first = ((expected - search.half_width_hz) / bin_hz).ceil() as i64;
    let last = ((expected + search.half_width_hz) / bin_hz).floor() as i64;
    let power = |bin: i64| {
        let (re, im) = x[bin.rem_euclid(n as i64) as usize];
        re * re + im * im
    };
    let powers: Vec<_> = (first..=last).map(power).collect();
    let mut sorted = powers.clone();
    sorted.sort_by(f64::total_cmp);
    let strong = STRONG * sorted[sorted.len() / 2];
    let (at, top) = powers
        .iter()
        .copied()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if top.is_nan() || top <= strong {
        return None;
    }
    let rivalled = powers
        .iter()
        .enumerate()
        .any(|(i, &p)| i.abs_diff(at) > 8 && p > strong && p > top / 10.0);
    // A parabola through the logarithms of the peak and its neighbours.
    let bin = first + at as i64;
    let [a, b, c] = [bin - 1, bin, bin + 1].map(|k| power(k).max(f64::MIN_POSITIVE).ln());
    let offset_hz = (bin as f64 + 0.5 * (a - c) / (a - 2.0 * b + c)) * bin_hz;
    offset_hz.is_finite().then_some(Peak {
        offset_hz,
        rivalled,
    })
}

/// Cuts the samples into parts and finds the carrier in each.
struct Meter {
    search: Search,
    size: usize,
    waiting: Vec<Complex32>,
    peaks: Vec<Option<Peak>>,
}

#[derive(Debug)]
struct Calibration {
    ppm: f64,
    /// Half of how far the carrier moved between the parts.
    measurement_ppm: f64,
    offset_hz: f64,
    parts: usize,
}

impl Meter {
    fn new(search: Search) -> Self {
        // The longest power of two within 0.7 s.
        let size = 1 << (search.rate * 7 / 10).ilog2();
        Meter {
            search,
            size,
            waiting: Vec::new(),
            peaks: Vec::new(),
        }
    }

    fn push(&mut self, iq: &[Complex32]) {
        self.waiting.extend_from_slice(iq);
        while self.waiting.len() >= self.size {
            let part = peak(&self.search, &self.waiting[..self.size]);
            self.peaks.push(part);
            self.waiting.drain(..self.size);
        }
    }

    fn result(&self, reference_ppm: f64) -> Result<Calibration, String> {
        let search = &self.search;
        let parts = self.peaks.len();
        if parts < MIN_PARTS {
            let needed = (MIN_PARTS * self.size) as f64 / f64::from(search.rate);
            return Err(format!("too short: at least {needed:.1} s are needed"));
        }
        let mut offsets: Vec<_> = self.peaks.iter().flatten().map(|p| p.offset_hz).collect();
        let rivalled = self.peaks.iter().flatten().filter(|p| p.rivalled).count();
        if offsets.len() * 10 < parts * 9 {
            return Err(format!(
                "no steady carrier: {} of {parts} parts have one within {:.1} kHz of where it \
                 belongs",
                offsets.len(),
                search.half_width_hz / 1e3
            ));
        }
        offsets.sort_by(f64::total_cmp);
        let spread = offsets[offsets.len() - 1] - offsets[0];
        let spread_ppm = spread / search.signal_hz * 1e6;
        if spread_ppm > MAX_SPREAD_PPM {
            return Err(format!(
                "no steady carrier: it moved by {spread:.0} Hz. A modulated signal does that, \
                 and so does a device that is still warming up"
            ));
        }
        if rivalled * 10 > parts {
            return Err("no single carrier: there is another of about the same strength".into());
        }
        let offset_hz = offsets[offsets.len() / 2];
        let calibration = Calibration {
            ppm: search.ppm(offset_hz),
            measurement_ppm: spread_ppm / 2.0,
            offset_hz,
            parts,
        };
        let uncertainty = reference_ppm + calibration.measurement_ppm;
        if uncertainty > MAX_UNCERTAINTY_PPM {
            return Err(not_good_enough(uncertainty));
        }
        if calibration.ppm.abs() > MAX_PPM {
            return Err(format!(
                "the device would be off by {:.1} ppm, and the hotspot corrects {MAX_PPM} at \
                 most: is the carrier really on that frequency?",
                calibration.ppm
            ));
        }
        Ok(calibration)
    }
}

fn not_good_enough(uncertainty_ppm: f64) -> String {
    format!(
        "the reference is not good enough: the value would be certain to {uncertainty_ppm:.2} ppm \
         only, and {MAX_UNCERTAINTY_PPM} is the most accepted"
    )
}

struct Options {
    signal_hz: f64,
    reference_ppm: f64,
    uri: String,
    gain: Gain,
    seconds: u32,
    file: Option<(String, Format, u32, f64)>,
}

fn options() -> Result<Options, Box<dyn Error>> {
    const USAGE: &str = "usage: calibrate FREQ_MHZ --reference-ppm PPM \
        [--uri URI] [--gain DB|auto] [--seconds N] [--file FILE cs16|cf32 RATE CENTRE_MHZ]";
    let mut args = std::env::args().skip(1);
    let mhz: f64 = args.next().ok_or(USAGE)?.parse().map_err(|_| USAGE)?;
    if !(70.0..=6000.0).contains(&mhz) {
        return Err("the frequency is in MHz, 70 to 6000".into());
    }
    let mut options = Options {
        signal_hz: mhz * 1e6,
        reference_ppm: f64::NAN,
        uri: "ip:192.168.2.1".into(),
        gain: Gain::Auto,
        seconds: 30,
        file: None,
    };
    while let Some(name) = args.next() {
        let mut value = || args.next().ok_or(USAGE);
        match name.as_str() {
            "--reference-ppm" => options.reference_ppm = value()?.parse()?,
            "--uri" => options.uri = value()?,
            "--gain" => {
                options.gain = match value()?.as_str() {
                    "auto" => Gain::Auto,
                    db => Gain::ManualDb(db.parse()?),
                }
            }
            "--seconds" => options.seconds = value()?.parse()?,
            "--file" => {
                let path = value()?;
                let format = Format::from_name(&value()?).ok_or("format must be cs16 or cf32")?;
                let rate = value()?.parse()?;
                let centre: f64 = value()?.parse()?;
                options.file = Some((path, format, rate, centre * 1e6));
            }
            _ => return Err(USAGE.into()),
        }
    }
    if options.reference_ppm.is_nan() || options.reference_ppm < 0.0 {
        return Err(format!("say how far the reference may be wrong; {USAGE}").into());
    }
    if options.reference_ppm > MAX_UNCERTAINTY_PPM {
        return Err(not_good_enough(options.reference_ppm).into());
    }
    Ok(options)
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
    let meter = match &options.file {
        Some((path, format, rate, centre_hz)) => {
            let mut meter = Meter::new(Search::new(options.signal_hz, *centre_hz, *rate)?);
            let mut input = BufReader::new(File::open(path).map_err(|e| format!("{path}: {e}"))?);
            loop {
                let iq = file::read(&mut input, *format, 1 << 16)?;
                if iq.is_empty() {
                    break meter;
                }
                meter.push(&iq);
            }
        }
        None => receive(&options)?,
    };
    let found = meter.result(options.reference_ppm)?;
    println!(
        "carrier {:+.0} Hz from where {:.4} MHz belongs, in {} parts",
        found.offset_hz - (options.signal_hz - meter.search.centre_hz),
        options.signal_hz / 1e6,
        found.parts
    );
    println!("ppm = {:.2}", found.ppm);
    println!(
        "certain to about {:.2} ppm: {:.2} from the reference, {:.2} from this measurement",
        options.reference_ppm + found.measurement_ppm,
        options.reference_ppm,
        found.measurement_ppm
    );
    println!("set it as ppm under [radio], in place of the value there");
    Ok(())
}

fn receive(options: &Options) -> Result<Meter, Box<dyn Error>> {
    // Untouched by any correction, so that the result is the whole of it.
    let centre_hz = tuning(options.signal_hz, 0.0).rx_lo_hz;
    let search = Search::new(options.signal_hz, centre_hz as f64, SAMPLE_RATE)?;
    let pluto = Pluto::connect(&options.uri)?;
    println!("{}", pluto.describe());
    println!("transmitter is off");
    let mut radio = pluto.receive(&Settings {
        lo_hz: centre_hz,
        gain: options.gain,
    })?;
    println!("measuring for {} s", options.seconds);
    let mut meter = Meter::new(search);
    let (mut iq, mut overruns) = (Vec::new(), false);
    // Blocks of 40 ms.
    for block in 1..=u64::from(options.seconds) * 25 {
        iq.clear();
        radio.read(&mut iq)?;
        meter.push(&iq);
        if block % 25 == 0 {
            overruns |= radio.overflowed()?;
        }
    }
    if overruns {
        println!("OVERRUN: samples were lost, run it again if in doubt");
    }
    Ok(meter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use m17_radio::sim::Channel;

    const F: f64 = 441_150_000.0;

    /// `seconds` of a carrier at `offset_hz` with noise, and a DC spike as strong.
    fn samples(offset_hz: f64, rate: u32, seconds: u32, seed: u64) -> Vec<Complex32> {
        let channel = Channel {
            sample_rate: rate.into(),
            snr_db: Some(0.0),
            frequency_error_hz: offset_hz,
            clock_error_ppm: 0.0,
            seed,
        };
        let carrier = vec![Complex32::new(1.0, 0.0); (rate * seconds) as usize + 2];
        let mut iq = channel.apply(&carrier);
        iq.iter_mut().for_each(|z| *z += Complex32::new(1.0, 0.0));
        iq
    }

    fn measure(centre_hz: f64, rate: u32, iq: &[Complex32]) -> Result<Calibration, String> {
        let mut meter = Meter::new(Search::new(F, centre_hz, rate).unwrap());
        meter.push(iq);
        meter.result(0.1)
    }

    fn refused(iq: &[Complex32]) -> String {
        measure(F - 100_000.0, 384_000, iq).unwrap_err()
    }

    /// A device that tunes low by `ppm` is really at less than it was told. The
    /// value found has to make `tuning` put both directions right.
    #[test]
    fn the_sign_is_that_of_tuning() {
        for ppm in [4.3, -4.3, 18.0, -18.0] {
            let low = 1.0 - ppm * 1e-6;
            let centre = tuning(F, 0.0).rx_lo_hz as f64;
            let heard_at = F - centre * low;
            let found = measure(centre, 384_000, &samples(heard_at, 384_000, 6, 1)).unwrap();
            assert!((found.ppm - ppm).abs() < 0.02, "{ppm}: {found:?}");
            let set = tuning(F, found.ppm);
            assert!((set.rx_shift_hz - heard_at).abs() < 10.0, "{ppm}");
            assert!((set.tx_lo_hz as f64 * low - F).abs() < 10.0, "{ppm}");
        }
    }

    #[test]
    fn a_recording_tuned_above_the_carrier_works_too() {
        let iq = samples(-100_000.0 + 1_500.0, 250_000, 6, 2);
        let found = measure(F + 100_000.0, 250_000, &iq).unwrap();
        assert!(
            (found.ppm - 1_500.0 / F * 1e6).abs() < 0.02,
            "{}",
            found.ppm
        );
    }

    #[test]
    fn noise_and_the_dc_spike_are_no_carrier() {
        // The carrier is far outside the search, so only the spike is left.
        let iq = samples(-100_000.0, 384_000, 6, 3);
        assert!(refused(&iq).starts_with("no steady carrier: 0 of"));
    }

    #[test]
    fn a_carrier_that_comes_and_goes_or_drifts_is_refused() {
        let mut iq = samples(100_000.0, 384_000, 6, 4);
        let half = iq.len() / 2;
        iq[half..].copy_from_slice(&samples(-100_000.0, 384_000, 6, 5)[half..]);
        assert!(refused(&iq).starts_with("no steady carrier"));
        let mut iq = samples(100_000.0, 384_000, 3, 6);
        iq.extend(samples(100_400.0, 384_000, 3, 7));
        assert!(refused(&iq).contains("it moved by"));
    }

    #[test]
    fn a_modulated_signal_is_refused() {
        let lsf = m17_sys::Lsf::new("N0CALL", "@ALL", m17_sys::TYPE_VOICE_STREAM).unwrap();
        let payloads: Vec<[u8; 16]> = (0..150u8)
            .map(|i| std::array::from_fn(|j| i.wrapping_mul(37) ^ j as u8))
            .collect();
        let symbols = m17_phy::tx::voice_symbols(&lsf, &payloads).unwrap();
        let mut iq = Vec::new();
        m17_phy::tx::Modulator::default().modulate(&symbols, &mut iq);
        m17_phy::mixer::Mixer::new(-100_000.0, 384_000.0).process(&mut iq);
        assert!(refused(&iq).starts_with("no "), "{}", refused(&iq));
    }

    #[test]
    fn two_carriers_are_refused() {
        let mut iq = samples(100_000.0, 384_000, 6, 8);
        let other = samples(104_000.0, 384_000, 6, 9);
        iq.iter_mut().zip(other).for_each(|(a, b)| *a += b * 0.8);
        assert!(refused(&iq).starts_with("no single carrier"));
    }

    #[test]
    fn a_poor_reference_or_a_short_run_gives_no_value() {
        let iq = samples(100_000.0, 384_000, 6, 10);
        let mut meter = Meter::new(Search::new(F, F - 100_000.0, 384_000).unwrap());
        meter.push(&iq);
        let why = meter.result(2.0).unwrap_err();
        assert!(why.contains("not good enough"), "{why}");
        assert!(refused(&iq[..384_000]).starts_with("too short"));
    }

    /// More likely, the carrier is not where it was said to be.
    #[test]
    fn a_device_further_off_than_can_be_corrected_is_an_error() {
        for (ppm, fine) in [(24.5, true), (-24.5, true), (26.0, false), (-26.0, false)] {
            let iq = samples(100_000.0 + F * ppm * 1e-6, 384_000, 6, 11);
            let result = measure(F - 100_000.0, 384_000, &iq);
            assert_eq!(result.is_ok(), fine, "{ppm}: {result:?}");
            let why = result.err().unwrap_or_default();
            assert!(fine || why.contains("corrects 25 at most"), "{why}");
        }
    }

    #[test]
    fn a_carrier_at_the_dc_spike_is_not_looked_for() {
        assert!(Search::new(F, F, 384_000).is_err());
        assert!(Search::new(F, F - 300_000.0, 384_000).is_err());
    }
}

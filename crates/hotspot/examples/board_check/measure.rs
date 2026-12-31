//! What samples say about the board. Only arithmetic.

use m17_phy::Complex32;
use m17_radio::sx1255::SAMPLE_RATE;
use std::{collections::HashSet, f64::consts::TAU};

pub fn db(ratio: f64) -> f64 {
    10.0 * ratio.max(1e-30).log10()
}

/// One of I and Q. Full scale is 1.
#[derive(Debug, Clone, Copy, Default)]
pub struct Channel {
    pub mean: f64,
    /// Without the mean.
    pub power: f64,
    pub peak: f64,
    /// Different values, counted up to `MANY`.
    pub values: usize,
    /// Parts of the samples: at the end of the scale, close to its middle, and between.
    pub full: f64,
    small: f64,
    between: f64,
    /// Those at the largest or the smallest value that came.
    at_ends: f64,
    /// Those that are more than half of the scale and some away from the one before.
    pub jumps: f64,
    /// Single samples that fit to none of their neighbours, as after a bit that was read wrongly.
    pub spikes: usize,
}

/// This many different values are enough for any noise.
pub const MANY: usize = 64;

impl Channel {
    fn new(samples: impl Iterator<Item = f32> + Clone) -> Self {
        let count = samples.clone().count().max(1) as f64;
        let part = |fits: &dyn Fn(f32) -> bool| {
            samples.clone().filter(|x| fits(*x)).count() as f64 / count
        };
        let mean = samples.clone().map(f64::from).sum::<f64>() / count;
        let power = samples.clone().map(|x| (f64::from(x) - mean).powi(2));
        let (least, most) =
            (samples.clone()).fold((f32::MAX, f32::MIN), |(a, b), x| (a.min(x), b.max(x)));
        let mut values = HashSet::new();
        for x in samples.clone() {
            values.insert(x.to_bits());
            if values.len() >= MANY {
                break;
            }
        }
        Channel {
            mean,
            power: power.sum::<f64>() / count,
            peak: f64::from(least.abs().max(most.abs())),
            values: values.len(),
            full: part(&|x| x.abs() >= 0.98),
            small: part(&|x| x.abs() < 0.1),
            between: part(&|x| (0.1..0.9).contains(&x.abs())),
            at_ends: part(&|x| x == least || x == most),
            jumps: jumps(samples.clone()),
            spikes: spikes(samples),
        }
    }

    /// Also at a limit below the full scale, where many samples are then exactly the same.
    fn clipped(&self) -> bool {
        self.full > 1e-3 || self.peak > 0.1 && self.at_ends > 0.02 && self.values >= MANY
    }

    /// The bits are where others belong: what is small and changes its sign is then either
    /// small or at the end of the scale, and never between.
    fn torn(&self) -> bool {
        self.small > 0.1 && self.small < 0.9 && self.between < 0.05
    }
}

fn jumps(samples: impl Iterator<Item = f32> + Clone) -> f64 {
    let pairs = samples.clone().zip(samples.clone().skip(1));
    pairs.filter(|(a, b)| (a - b).abs() > 1.2).count() as f64 / samples.count().max(1) as f64
}

/// How far each is from the middle between its neighbours is at most 1.4 times the median with a
/// carrier, and eight standard deviations of noise are 12 times the median.
fn spikes(samples: impl Iterator<Item = f32>) -> usize {
    let x: Vec<_> = samples.collect();
    let away: Vec<_> = x
        .windows(3)
        .map(|w| (w[1] - (w[0] + w[2]) / 2.0).abs())
        .collect();
    let mut sorted = away.clone();
    sorted.sort_by(f32::total_cmp);
    let median = sorted.get(sorted.len() / 2).copied().unwrap_or_default();
    // Its neighbours are half as far away.
    let top = |w: &&[f32]| w[1] > (12.0 * median).max(0.01) && w[1] > w[0] && w[1] >= w[2];
    away.windows(3).filter(top).count()
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Pair {
    pub i: Channel,
    pub q: Channel,
    /// From -1 to 1. Noise and a carrier have 0.
    pub correlation: f64,
    /// Each I is the same as its Q, or as its negative.
    pub equal: bool,
}

impl Pair {
    pub fn new(iq: &[Complex32]) -> Self {
        let (i, q) = (iq.iter().map(|z| z.re), iq.iter().map(|z| z.im));
        let (i, q) = (Channel::new(i), Channel::new(q));
        let both = iq
            .iter()
            .map(|z| (f64::from(z.re) - i.mean) * (f64::from(z.im) - q.mean));
        let both = both.sum::<f64>() / iq.len().max(1) as f64;
        let equal = iq.iter().all(|z| z.re == z.im) || iq.iter().all(|z| z.re == -z.im);
        Pair {
            i,
            q,
            correlation: both / (i.power * q.power).sqrt().max(1e-30),
            equal,
        }
    }

    pub fn clipped(&self) -> bool {
        self.i.clipped() || self.q.clipped()
    }

    pub fn torn(&self) -> bool {
        self.i.torn() || self.q.torn()
    }

    /// In dB below a carrier of full scale.
    pub fn level_db(&self) -> f64 {
        db(self.i.power + self.q.power)
    }

    pub fn balance_db(&self) -> f64 {
        db(self.i.power / self.q.power.max(1e-30))
    }

    /// How far I and Q are from 90 degrees apart.
    pub fn phase_deg(&self) -> f64 {
        self.correlation.clamp(-1.0, 1.0).asin().to_degrees()
    }
}

/// Samples for one look at the spectrum: 0.52 s, and lines 1.9 Hz apart.
pub const LOOK: usize = 65_536;
const LINE_HZ: f64 = SAMPLE_RATE as f64 / LOOK as f64;
/// The chip's own oscillator is in the middle.
const MIDDLE_HZ: f64 = 300.0;
/// The decimator lets in more and more from outside towards the edges.
const EDGE_HZ: f64 = 50_000.0;
/// How much more than the median line a carrier must have. The strongest of so many lines of
/// noise has about 12 dB more.
const CLEAR_DB: f64 = 20.0;

/// Of a carrier of full scale. The window leaves 3/8 of the power.
const FULL: f64 = (LOOK as f64) * (LOOK as f64) * 0.375;

pub struct Spectrum(Vec<f64>);

impl Spectrum {
    /// `None` if there are not enough samples.
    pub fn new(iq: &[Complex32]) -> Option<Self> {
        let mut x: Vec<_> = iq
            .get(..LOOK)?
            .iter()
            .enumerate()
            .map(|(n, z)| {
                let window = 0.5 - 0.5 * (TAU * n as f64 / LOOK as f64).cos();
                (f64::from(z.re) * window, f64::from(z.im) * window)
            })
            .collect();
        fft(&mut x);
        Some(Spectrum(x.iter().map(|(a, b)| a * a + b * b).collect()))
    }

    fn line(&self, line: i64) -> f64 {
        self.0[line.rem_euclid(LOOK as i64) as usize]
    }

    /// Of a carrier there, in dB of full scale.
    pub fn power_db(&self, hz: f64) -> f64 {
        let middle = (hz / LINE_HZ).round() as i64;
        let sum: f64 = (middle - 3..=middle + 3).map(|n| self.line(n)).sum();
        db(sum / FULL)
    }

    /// Of the noise, where a carrier is looked for, as `power_db` would have it.
    pub fn noise_db(&self) -> f64 {
        db(7.0 * self.median() / FULL)
    }

    fn lines() -> impl Iterator<Item = i64> {
        let (first, last) = (MIDDLE_HZ / LINE_HZ, EDGE_HZ / LINE_HZ);
        (first as i64..last as i64).flat_map(|n| [n, -n])
    }

    fn median(&self) -> f64 {
        let mut sorted: Vec<_> = Self::lines().map(|n| self.line(n)).collect();
        sorted.sort_by(f64::total_cmp);
        sorted[sorted.len() / 2]
    }

    /// Where the strongest carrier is, if there is one.
    pub fn carrier(&self) -> Option<f64> {
        let median = self.median();
        let top = Self::lines().max_by(|a, b| self.line(*a).total_cmp(&self.line(*b)))?;
        if self.line(top) <= 0.0 || db(self.line(top) / median.max(1e-30)) < CLEAR_DB {
            return None;
        }
        // A parabola through the logarithms of the line and its neighbours.
        let [a, b, c] = [top - 1, top, top + 1].map(|n| self.line(n).max(1e-30).ln());
        let hz = (top as f64 + 0.5 * (a - c) / (a - 2.0 * b + c)) * LINE_HZ;
        hz.is_finite().then_some(hz)
    }
}

/// In place. The length is a power of two.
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

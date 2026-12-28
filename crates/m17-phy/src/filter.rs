//! FIR filters.

use num_complex::Complex32;
use std::f32::consts::PI;
use std::ops::{Add, Mul};

/// Blackman-windowed low-pass with unity gain at 0 Hz.
/// `cutoff` is the -6 dB point as a fraction of the sample rate.
pub fn lowpass(taps: usize, cutoff: f32) -> Vec<f32> {
    let mid = (taps - 1) as f32 / 2.0;
    let mut h: Vec<f32> = (0..taps)
        .map(|n| {
            let t = n as f32 - mid;
            let sinc = if t == 0.0 {
                2.0 * cutoff
            } else {
                (2.0 * PI * cutoff * t).sin() / (PI * t)
            };
            let w = 2.0 * PI * n as f32 / (taps - 1) as f32;
            sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
        })
        .collect();
    let sum: f32 = h.iter().sum();
    h.iter_mut().for_each(|x| *x /= sum);
    h
}

/// Streaming FIR that keeps one output in every `decimation`.
pub struct Fir<T, H = f32> {
    taps: Vec<H>,
    /// Two copies of the delay line, so a contiguous window always exists.
    line: Vec<T>,
    pos: usize,
    decimation: usize,
    phase: usize,
}

impl<T, H> Fir<T, H>
where
    T: Copy + Default + Add<Output = T> + Mul<H, Output = T>,
    H: Copy,
{
    /// The taps go from the oldest sample to the newest.
    pub fn new(taps: Vec<H>, decimation: usize) -> Self {
        assert!(!taps.is_empty() && decimation > 0);
        Fir {
            line: vec![T::default(); taps.len() * 2],
            pos: 0,
            decimation,
            phase: 0,
            taps,
        }
    }

    pub fn push(&mut self, x: T) -> Option<T> {
        let n = self.taps.len();
        self.line[self.pos] = x;
        self.line[self.pos + n] = x;
        self.pos = (self.pos + 1) % n;
        self.phase += 1;
        if self.phase < self.decimation {
            return None;
        }
        self.phase = 0;
        let window = &self.line[self.pos..self.pos + n];
        Some(dot(window, &self.taps))
    }
}

/// Sum of products. Four sums side by side, because a processor can start an
/// addition long before the one before it is finished.
#[inline]
fn dot<T, H>(x: &[T], h: &[H]) -> T
where
    T: Copy + Default + Add<Output = T> + Mul<H, Output = T>,
    H: Copy,
{
    let (x4, x_rest) = x.as_chunks::<4>();
    let (h4, h_rest) = h.as_chunks::<4>();
    let mut sums = [T::default(); 4];
    for (x, h) in x4.iter().zip(h4) {
        for i in 0..4 {
            sums[i] = sums[i] + x[i] * h[i];
        }
    }
    let rest = x_rest
        .iter()
        .zip(h_rest)
        .fold(T::default(), |acc, (&x, &h)| acc + x * h);
    (sums[0] + sums[1]) + (sums[2] + sums[3]) + rest
}

/// Raises the sample rate by a whole factor. The same as a `Fir` fed with
/// zeros between the samples, but without the multiplications by zero.
pub struct Interpolator {
    /// The taps each of the outputs per input uses.
    phases: Vec<Vec<f32>>,
    line: Vec<f32>,
    pos: usize,
}

impl Interpolator {
    pub fn new(taps: &[f32], factor: usize) -> Self {
        assert!(!taps.is_empty() && factor > 0);
        let length = taps.len().div_ceil(factor);
        let phases = (0..factor)
            .map(|phase| {
                // Oldest sample first, like the delay line.
                (0..length)
                    .rev()
                    .map(|n| taps.get(n * factor + phase).copied().unwrap_or(0.0))
                    .collect()
            })
            .collect();
        Interpolator {
            phases,
            line: vec![0.0; length * 2],
            pos: 0,
        }
    }

    pub fn push(&mut self, x: f32) -> impl Iterator<Item = f32> {
        let n = self.line.len() / 2;
        self.line[self.pos] = x;
        self.line[self.pos + n] = x;
        self.pos = (self.pos + 1) % n;
        let window = &self.line[self.pos..self.pos + n];
        self.phases.iter().map(move |taps| dot(window, taps))
    }
}

/// Half the width of the channel filter, at -6 dB. An M17 signal needs about
/// 4.4 kHz either side. Wider lets in noise, which costs far more than the
/// slight distortion of a narrow filter. In simulation 4.5 kHz is a little
/// better for an ideal transmitter, but worse for one with 15% too much
/// deviation.
const CHANNEL_CUTOFF: f32 = 5_000.0;

/// Channel filter: 384 kS/s IQ down to 48 kS/s.
///
/// The first stage only removes what would fold onto the channel at 96 kS/s.
/// The second makes the channel, with a quarter of the taps it would need at
/// 384 kS/s.
///
/// The filter is hardly wider than a signal, so it can be moved to where the
/// signal is. That changes only what passes: the output stays at its own
/// frequency and its phase does not jump.
pub struct ChannelFilter {
    first: Fir<Complex32>,
    second: Fir<Complex32, Complex32>,
    /// Second stage centred on 0 Hz.
    prototype: Vec<f32>,
}

impl Default for ChannelFilter {
    fn default() -> Self {
        let (first, prototype) = channel_taps();
        ChannelFilter {
            first: Fir::new(first, 4),
            second: Fir::new(centred(&prototype, 0.0).collect(), 2),
            prototype,
        }
    }
}

impl ChannelFilter {
    #[inline]
    pub fn push(&mut self, z: Complex32) -> Option<Complex32> {
        self.first.push(z).and_then(|z| self.second.push(z))
    }

    /// Move the middle of the channel to `hz`.
    pub fn centre(&mut self, hz: f32) {
        for (tap, new) in self
            .second
            .taps
            .iter_mut()
            .zip(centred(&self.prototype, hz))
        {
            *tap = new;
        }
    }
}

/// Low-pass at the second stage's rate moved to `hz`, without phase shift at
/// its middle.
fn centred(prototype: &[f32], hz: f32) -> impl Iterator<Item = Complex32> {
    let step = -2.0 * PI * hz / (crate::IQ_RATE / 4.0);
    let mid = (prototype.len() - 1) as f32 / 2.0;
    let taps = prototype.iter().enumerate();
    taps.map(move |(n, &h)| Complex32::from_polar(h, step * (n as f32 - mid)))
}

fn channel_taps() -> (Vec<f32>, Vec<f32>) {
    let rate = crate::IQ_RATE;
    (
        lowpass(28, 48_000.0 / rate),
        lowpass(96, CHANNEL_CUTOFF / (rate / 4.0)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gain_db<H: Copy + Into<Complex32>>(taps: &[H], freq: f32, rate: f32) -> f32 {
        let sum = taps
            .iter()
            .enumerate()
            .fold(Complex32::default(), |acc, (n, &h)| {
                acc + h.into() * Complex32::from_polar(1.0, 2.0 * PI * freq / rate * n as f32)
            });
        20.0 * sum.norm().log10()
    }

    #[test]
    fn channel_filter_passes_signal_and_rejects_neighbour() {
        for centre in [-1_000.0, 0.0, 1_000.0] {
            let mut filter = ChannelFilter::default();
            filter.centre(centre);
            // The second stage repeats every 96 kHz, which is what folds.
            let gain = |f| {
                gain_db(&filter.first.taps, f, crate::IQ_RATE)
                    + gain_db(&filter.second.taps, f, crate::IQ_RATE / 4.0)
            };
            for f in (-2_400..=2_400).step_by(100) {
                let g = gain(centre + f as f32);
                assert!(g.abs() < 0.2, "{f} Hz from {centre}: {g}");
            }
            for f in (8_000..=190_000).step_by(100) {
                for f in [-f, f] {
                    let g = gain(centre + f as f32);
                    assert!(g < -65.0, "{f} Hz from {centre}: {g}");
                }
            }
        }
    }

    #[test]
    fn moving_the_channel_does_not_disturb_a_signal() {
        let mut filter = ChannelFilter::default();
        let step = 2.0 * PI * 700.0 / crate::IQ_RATE;
        let mut previous = Complex32::default();
        for n in 0..8_000 {
            if n == 4_001 {
                filter.centre(700.0);
            }
            let phase = (step * n as f32) % (2.0 * PI);
            if let Some(z) = filter.push(Complex32::from_polar(1.0, phase)) {
                if n > 1_000 {
                    let turn = (z * previous.conj()).arg();
                    assert!((turn - 8.0 * step).abs() < 1e-3, "{n}: {turn}");
                    assert!((z.norm() - 1.0).abs() < 0.02, "{n}: {z}");
                }
                previous = z;
            }
        }
    }

    #[test]
    fn interpolator_equals_a_filter_fed_with_zeros() {
        let taps: Vec<f32> = (0..23).map(|n| (n * n % 17) as f32 - 5.0).collect();
        let reversed = taps.iter().rev().copied().collect();
        let (mut fast, mut slow) = (Interpolator::new(&taps, 5), Fir::new(reversed, 1));
        for n in 0..50 {
            let x = (n * 7 % 13) as f32;
            let want: Vec<_> = (0..5)
                .map(|i| slow.push(if i == 0 { x } else { 0.0 }).unwrap())
                .collect();
            assert_eq!(fast.push(x).collect::<Vec<_>>(), want);
        }
    }

    /// RRC response limits from M17_spec 2.2.0, "4FSK Generation".
    #[test]
    fn rrc_meets_spec_mask() {
        let h = m17_sys::rrc_taps_48k();
        let dc = gain_db(&h, 0.0, 48_000.0);
        for f in (0..=2400).step_by(50).map(|f| f as f32) {
            let x = f / 4800.0;
            let ideal = if x <= 0.25 {
                1.0
            } else {
                (PI / 2.0 * (x - 0.25) / 0.5).cos()
            };
            let err = gain_db(&h, f, 48_000.0) - dc - 20.0 * ideal.log10();
            assert!(err.abs() < 0.5, "{f} Hz: {err} dB");
        }
        for f in (4800..=24_000).step_by(100) {
            let g = gain_db(&h, f as f32, 48_000.0) - dc;
            assert!(g < -40.0, "{f} Hz: {g} dB");
        }
    }
}

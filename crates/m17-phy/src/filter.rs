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
pub struct Fir<T> {
    taps: Vec<f32>,
    /// Two copies of the delay line, so a contiguous window always exists.
    line: Vec<T>,
    pos: usize,
    decimation: usize,
    phase: usize,
}

impl<T> Fir<T>
where
    T: Copy + Default + Add<Output = T> + Mul<f32, Output = T>,
{
    pub fn new(taps: Vec<f32>, decimation: usize) -> Self {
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
        // Every filter here is symmetric, so tap order does not matter.
        let window = &self.line[self.pos..self.pos + n];
        Some(
            window
                .iter()
                .zip(&self.taps)
                .fold(T::default(), |acc, (&s, &h)| acc + s * h),
        )
    }
}

/// Channel filter: 384 kS/s IQ down to 48 kS/s. The passband leaves room for
/// the signal plus the 1 kHz carrier error the specification allows.
pub fn channel_filter() -> Fir<Complex32> {
    Fir::new(lowpass(385, 6_500.0 / crate::IQ_RATE), crate::RATE_RATIO)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gain_db(taps: &[f32], freq: f32, rate: f32) -> f32 {
        let sum = taps
            .iter()
            .enumerate()
            .fold(Complex32::default(), |acc, (n, &h)| {
                acc + Complex32::from_polar(h, -2.0 * PI * freq / rate * n as f32)
            });
        20.0 * sum.norm().log10()
    }

    #[test]
    fn channel_filter_passes_signal_and_rejects_neighbour() {
        let h = lowpass(385, 6_500.0 / crate::IQ_RATE);
        assert!(gain_db(&h, 3_500.0, crate::IQ_RATE).abs() < 0.2);
        for f in [12_500.0, 25_000.0, 48_000.0, 96_000.0] {
            assert!(gain_db(&h, f, crate::IQ_RATE) < -65.0, "{f} Hz");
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

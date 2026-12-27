//! Resampling between arbitrary integer rates, for recordings that were not
//! made at `IQ_RATE`.

use num_complex::Complex32;
use std::f64::consts::PI;

/// Table entries per input sample, with linear interpolation between them.
const STEPS: usize = 256;

pub struct Resampler {
    from: u64,
    to: u64,
    half: usize,
    /// Right half of the symmetric kernel.
    kernel: Vec<f32>,
    buffer: Vec<Complex32>,
    /// Next output position in `buffer`: `index + fraction / to`. Integers, so
    /// that the result does not depend on the block size or drift over time.
    index: usize,
    fraction: u64,
}

impl Resampler {
    /// Passes signals up to 0.3 of the lower rate, which must be nonzero.
    pub fn new(from: u32, to: u32) -> Self {
        assert!(from > 0 && to > 0, "sample rates must be nonzero");
        let ratio = (f64::from(from) / f64::from(to)).max(1.0);
        let half = (12.0 * ratio).ceil() as usize;
        let cutoff = 0.4 / ratio;
        let kernel = (0..=half * STEPS + 1)
            .map(|i| {
                let t = i as f64 / STEPS as f64;
                if t >= half as f64 {
                    return 0.0;
                }
                let sinc = if i == 0 {
                    2.0 * cutoff
                } else {
                    (2.0 * PI * cutoff * t).sin() / (PI * t)
                };
                let w = PI * t / half as f64;
                (sinc * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos())) as f32
            })
            .collect();
        Resampler {
            from: from.into(),
            to: to.into(),
            half,
            kernel,
            buffer: vec![Complex32::default(); half],
            index: half,
            fraction: 0,
        }
    }

    pub fn process(&mut self, input: &[Complex32], out: &mut Vec<Complex32>) {
        self.buffer.extend_from_slice(input);
        while self.index + self.half < self.buffer.len() {
            let offset = self.fraction as f32 / self.to as f32;
            let first = self.index + 1 - self.half;
            let window = &self.buffer[first..=self.index + self.half];
            let centre = (self.half - 1) as f32 + offset;
            out.push(
                window
                    .iter()
                    .enumerate()
                    .fold(Complex32::default(), |acc, (k, &x)| {
                        let t = (centre - k as f32).abs() * STEPS as f32;
                        let (i, frac) = (t as usize, t.fract());
                        acc + x * (self.kernel[i] * (1.0 - frac) + self.kernel[i + 1] * frac)
                    }),
            );
            self.fraction += self.from;
            self.index += (self.fraction / self.to) as usize;
            self.fraction %= self.to;
        }
        let drop = (self.index + 1 - self.half).min(self.buffer.len());
        self.buffer.drain(..drop);
        self.index -= drop;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, rate: u32, count: usize) -> Vec<Complex32> {
        (0..count)
            .map(|n| {
                let turns = (freq * n as f64 / f64::from(rate)).fract();
                Complex32::from_polar(1.0, (2.0 * PI * turns) as f32)
            })
            .collect()
    }

    #[test]
    fn tones_keep_frequency_phase_and_level() {
        for from in [44_100, 48_000, 125_000, 384_000, 3_072_000] {
            let mut out = Vec::new();
            Resampler::new(from, 384_000)
                .process(&tone(5_000.0, from, from as usize / 50), &mut out);
            let ideal = tone(5_000.0, 384_000, out.len());
            assert!(out.len() > 7_000, "{from}: {}", out.len());
            for (a, b) in out.iter().zip(&ideal).skip(500).take(6_000) {
                assert!((a - b).norm() < 0.003, "{from}: {a} {b}");
            }
        }
    }

    #[test]
    fn aliases_are_rejected() {
        let mut out = Vec::new();
        Resampler::new(3_072_000, 384_000).process(&tone(389_000.0, 3_072_000, 60_000), &mut out);
        assert!(out[500..].iter().all(|z| z.norm() < 0.001));
    }

    #[test]
    fn block_size_does_not_change_the_result() {
        let input = tone(3_000.0, 125_000, 5_000);
        let mut whole = Vec::new();
        Resampler::new(125_000, 384_000).process(&input, &mut whole);
        for block in [1, 13, 999] {
            let (mut r, mut out) = (Resampler::new(125_000, 384_000), Vec::new());
            input.chunks(block).for_each(|b| r.process(b, &mut out));
            assert_eq!(out, whole, "block {block}");
        }
    }
}

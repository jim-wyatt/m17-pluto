//! Simulated radio channel: noise, carrier error and clock drift.

use num_complex::Complex32;
use std::f64::consts::PI;

/// Bandwidth in which `Channel::snr_db` is defined: the 9 kHz M17 channel.
pub const SNR_BANDWIDTH: f64 = 9_000.0;

#[derive(Debug, Clone, Copy)]
pub struct Channel {
    pub sample_rate: f64,
    /// Signal power over noise power in `SNR_BANDWIDTH`. The input is taken
    /// to have unit power. `None` adds no noise.
    pub snr_db: Option<f64>,
    pub frequency_error_hz: f64,
    /// Receiver sample clock error relative to the transmitter.
    pub clock_error_ppm: f64,
    pub seed: u64,
}

impl Channel {
    pub fn apply(&self, input: &[Complex32]) -> Vec<Complex32> {
        let mut rng = Rng(self.seed);
        // White noise over the whole sample rate, split between I and Q.
        let sigma = self.snr_db.map_or(0.0, |db| {
            let noise = 10f64.powf(-db / 10.0) * self.sample_rate / SNR_BANDWIDTH;
            (noise / 2.0).sqrt()
        });
        let step = 1.0 + self.clock_error_ppm * 1e-6;
        let count = (input.len().saturating_sub(1) as f64 / step) as usize;
        (0..count)
            .map(|n| {
                // The signal is heavily oversampled, so linear is enough.
                let t = n as f64 * step;
                let (i, frac) = (t as usize, t.fract() as f32);
                let s = input[i] * (1.0 - frac) + input[i + 1] * frac;
                let turns = (self.frequency_error_hz * t / self.sample_rate).fract();
                let noise =
                    Complex32::new((rng.normal() * sigma) as f32, (rng.normal() * sigma) as f32);
                s * Complex32::from_polar(1.0, (2.0 * PI * turns) as f32) + noise
            })
            .collect()
    }
}

/// SplitMix64. Repeatable across platforms, and not for anything secret.
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in (0, 1].
    fn uniform(&mut self) -> f64 {
        ((self.next_u64() >> 11) + 1) as f64 / (1u64 << 53) as f64
    }

    /// Standard normal, by Box-Muller.
    pub fn normal(&mut self) -> f64 {
        (-2.0 * self.uniform().ln()).sqrt() * (2.0 * PI * self.uniform()).cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_power_matches_requested_snr() {
        let ch = Channel {
            sample_rate: 384_000.0,
            snr_db: Some(10.0),
            frequency_error_hz: 0.0,
            clock_error_ppm: 0.0,
            seed: 1,
        };
        let out = ch.apply(&vec![Complex32::default(); 400_000]);
        let power = out.iter().map(|z| f64::from(z.norm_sqr())).sum::<f64>() / out.len() as f64;
        let in_band = power * SNR_BANDWIDTH / ch.sample_rate;
        assert!((10.0 * in_band.log10() + 10.0).abs() < 0.05);
    }

    #[test]
    fn frequency_and_clock_errors_are_applied() {
        let ch = Channel {
            sample_rate: 1000.0,
            snr_db: None,
            frequency_error_hz: 10.0,
            clock_error_ppm: 100_000.0,
            seed: 0,
        };
        let out = ch.apply(&[Complex32::new(1.0, 0.0); 1101]);
        assert!((999..=1000).contains(&out.len()));
        // 10 Hz at the transmitter's clock, seen through steps 10% longer.
        let turns = (out[1] * out[0].conj()).arg() / std::f32::consts::TAU;
        assert!((turns - 0.011).abs() < 1e-4);
    }
}

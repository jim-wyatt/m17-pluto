//! Oscillator and frequency shift.

use num_complex::Complex32;
use std::{f64::consts::TAU, sync::LazyLock};

const TABLE_BITS: u32 = 10;
/// One turn of the unit circle.
static CIRCLE: LazyLock<Vec<Complex32>> = LazyLock::new(|| {
    (0..1 << TABLE_BITS)
        .map(|i| {
            let (sin, cos) = (f64::from(i) * TAU / f64::from(1 << TABLE_BITS)).sin_cos();
            Complex32::new(cos as f32, sin as f32)
        })
        .collect()
});

/// Point on the unit circle at `phase`, where 2^32 is a whole turn.
///
/// The nearest table entry is turned by the small angle that is left. The error
/// is below 1e-5, less than the last bit of a 16-bit sample.
#[inline]
pub(crate) fn phasor(circle: &[Complex32], phase: u32) -> Complex32 {
    const SHIFT: u32 = 32 - TABLE_BITS;
    const HALF: u32 = 1 << (SHIFT - 1);
    const TURN: f32 = (TAU / 4_294_967_296.0) as f32;
    let nearest = phase.wrapping_add(HALF);
    let z = circle[(nearest >> SHIFT) as usize];
    let rest = ((nearest & ((1 << SHIFT) - 1)) as i32 - HALF as i32) as f32 * TURN;
    Complex32::new(z.re - z.im * rest, z.im + z.re * rest)
}

pub(crate) fn circle() -> &'static [Complex32] {
    &CIRCLE
}

/// Moves a signal at `shift_hz` to the centre.
pub struct Mixer {
    circle: &'static [Complex32],
    /// 2^32 is a whole turn.
    phase: u32,
    step: u32,
}

impl Mixer {
    /// Exact to `sample_rate` / 2^33, which is far below 1 mHz here.
    pub fn new(shift_hz: f64, sample_rate: f64) -> Self {
        let turns = (-shift_hz / sample_rate).rem_euclid(1.0);
        Mixer {
            circle: circle(),
            phase: 0,
            step: (turns * 4_294_967_296.0).round() as u64 as u32,
        }
    }

    pub fn process(&mut self, iq: &mut [Complex32]) {
        for z in iq {
            *z *= phasor(self.circle, self.phase);
            self.phase = self.phase.wrapping_add(self.step);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phasor_is_accurate() {
        for i in 0..100_000u32 {
            let phase = i.wrapping_mul(2_654_435_769);
            let (sin, cos) = (f64::from(phase) / 4_294_967_296.0 * TAU).sin_cos();
            let error = phasor(circle(), phase) - Complex32::new(cos as f32, sin as f32);
            assert!(error.norm() < 1e-5, "{phase}: {error}");
        }
    }

    #[test]
    fn shifts_to_the_centre_without_drift() {
        for hz in [100_000.0, -37_123.4] {
            let mut iq: Vec<_> = (0..384_000)
                .map(|n| {
                    let turns = (hz * f64::from(n) / 384_000.0).fract();
                    Complex32::from_polar(1.0, (turns * TAU) as f32)
                })
                .collect();
            Mixer::new(hz, 384_000.0).process(&mut iq);
            for z in iq.iter().step_by(1000) {
                assert!((z - 1.0).norm() < 1e-3, "{hz}: {z}");
            }
        }
    }
}

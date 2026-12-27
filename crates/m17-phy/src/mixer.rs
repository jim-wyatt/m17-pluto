//! Frequency shift.

use num_complex::Complex32;
use std::f64::consts::TAU;

/// Moves a signal at `shift_hz` to the centre.
pub struct Mixer {
    /// Phase and phase step, in turns.
    phase: f64,
    step: f64,
}

impl Mixer {
    pub fn new(shift_hz: f64, sample_rate: f64) -> Self {
        Mixer {
            phase: 0.0,
            step: -shift_hz / sample_rate,
        }
    }

    pub fn process(&mut self, iq: &mut [Complex32]) {
        for z in iq {
            *z *= Complex32::from_polar(1.0, (self.phase * TAU) as f32);
            self.phase = (self.phase + self.step).fract();
        }
    }
}

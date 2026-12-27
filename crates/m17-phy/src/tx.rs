//! Transmitter: symbols to IQ.

use crate::filter::{Fir, lowpass};
use crate::{BASEBAND_RATE, HZ_PER_UNIT, IQ_RATE, RATE_RATIO, SPS};
use m17_sys::{Error, Lsf};
use num_complex::Complex32;
use std::f32::consts::PI;

/// Symbols of a complete voice transmission: preamble, LSF, one stream frame
/// per payload and the end-of-transmission marker.
pub fn voice_symbols(lsf: &Lsf, payloads: &[[u8; 16]]) -> Result<Vec<i8>, Error> {
    let mut out = Vec::with_capacity((payloads.len() + 3) * m17_sys::FRAME_SYMBOLS);
    out.extend(m17_sys::preamble());
    out.extend(m17_sys::lsf_frame(lsf));
    for (i, payload) in payloads.iter().enumerate() {
        let last = if i + 1 == payloads.len() { 0x8000 } else { 0 };
        let number = (i % 0x8000) as u16 | last;
        out.extend(m17_sys::stream_frame(payload, lsf, (i % 6) as u8, number)?);
    }
    out.extend(m17_sys::eot());
    Ok(out)
}

/// Continuous-phase 4FSK modulator with unit-amplitude output at `IQ_RATE`.
pub struct Modulator {
    shape: Fir<f32>,
    interpolate: Fir<f32>,
    phase: f32,
}

impl Default for Modulator {
    fn default() -> Self {
        // libm17's taps have gain sqrt(SPS). With impulses at one sample in
        // SPS, another sqrt(SPS) makes the matched-filter output equal the
        // transmitted symbol.
        let gain = (SPS as f32).sqrt();
        let shape = m17_sys::rrc_taps_48k().iter().map(|h| h * gain).collect();
        let interpolate = lowpass(97, 0.5 * BASEBAND_RATE / IQ_RATE)
            .iter()
            .map(|h| h * RATE_RATIO as f32)
            .collect();
        Modulator {
            shape: Fir::new(shape, 1),
            interpolate: Fir::new(interpolate, 1),
            phase: 0.0,
        }
    }
}

impl Modulator {
    pub fn modulate(&mut self, symbols: &[i8], out: &mut Vec<Complex32>) {
        out.reserve(symbols.len() * SPS * RATE_RATIO);
        for &symbol in symbols {
            for i in 0..SPS {
                let impulse = if i == 0 { f32::from(symbol) } else { 0.0 };
                let shaped = self.shape.push(impulse).unwrap();
                for j in 0..RATE_RATIO {
                    let x = if j == 0 { shaped } else { 0.0 };
                    let units = self.interpolate.push(x).unwrap();
                    self.phase += 2.0 * PI * HZ_PER_UNIT / IQ_RATE * units;
                    self.phase = self.phase.rem_euclid(2.0 * PI);
                    out.push(Complex32::from_polar(1.0, self.phase));
                }
            }
        }
    }

    /// Push the filter tails out. Needed after the last symbol.
    pub fn flush(&mut self, out: &mut Vec<Complex32>) {
        self.modulate(&[0; 12], out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The calibration rule in M17_spec 2.2.0: repeating +3 +3 -3 -3 gives a
    /// 1.2 kHz tone of 2400*sqrt(2) Hz peak deviation, and +1 +1 -1 -1 a third.
    #[test]
    fn deviation_matches_spec_calibration() {
        for level in [1i8, 3] {
            let symbols: Vec<i8> = [level, level, -level, -level].repeat(64);
            let mut iq = Vec::new();
            Modulator::default().modulate(&symbols, &mut iq);
            let hz: Vec<f32> = iq[iq.len() / 2..]
                .windows(2)
                .map(|w| (w[1] * w[0].conj()).arg() * IQ_RATE / (2.0 * PI))
                .collect();
            let want = 800.0 * f32::from(level) * 2f32.sqrt();
            let max = hz.iter().copied().fold(f32::MIN, f32::max);
            let min = hz.iter().copied().fold(f32::MAX, f32::min);
            assert!((max / want - 1.0).abs() < 0.05, "+{max} Hz, want {want}");
            assert!((min / want + 1.0).abs() < 0.05, "{min} Hz, want -{want}");

            let crossings = hz.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            let tone = crossings as f32 / (hz.len() as f32 / IQ_RATE);
            assert!((tone - 1200.0).abs() < 30.0, "{tone} Hz");
        }
    }

    #[test]
    fn positive_symbols_are_positive_frequency() {
        let mut iq = Vec::new();
        Modulator::default().modulate(&[3; 40], &mut iq);
        let step = (iq[2400] * iq[2399].conj()).arg() * IQ_RATE / (2.0 * PI);
        assert!((step - 2400.0).abs() < 120.0, "{step} Hz");
    }
}

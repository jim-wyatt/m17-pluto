//! Transmitter: symbols to IQ.

use crate::bert::Prbs9;
use crate::filter::{Interpolator, lowpass};
use crate::mixer::{circle, phasor};
use crate::{BASEBAND_RATE, HZ_PER_UNIT, IQ_RATE, RATE_RATIO, SPS};
use m17_sys::{Error, Lsf};
use num_complex::Complex32;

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

/// Symbols of a complete packet transmission. `packet` is its type and contents,
/// without the CRC. `None` if it is empty or too long. To test the receiver with:
/// the hotspot does not transmit packets.
pub fn packet_symbols(lsf: &Lsf, packet: &[u8]) -> Option<Vec<i8>> {
    let frames = m17_sys::packet::frames(packet)?;
    let mut out = Vec::with_capacity((frames.len() + 3) * m17_sys::FRAME_SYMBOLS);
    out.extend(m17_sys::preamble());
    out.extend(m17_sys::lsf_frame(lsf));
    out.extend(frames.iter().flatten());
    out.extend(m17_sys::eot());
    Some(out)
}

/// Symbols of a bit error rate test of `frames` frames. To test receivers with: a bench
/// tool transmits it, and the hotspot does not.
pub fn bert_symbols(frames: usize) -> Vec<i8> {
    let mut out = Vec::with_capacity((frames + 2) * m17_sys::FRAME_SYMBOLS);
    out.extend(m17_sys::bert_preamble());
    let mut generator = Prbs9::default();
    for _ in 0..frames {
        out.extend(m17_sys::bert_frame(&generator.contents()));
    }
    out.extend(m17_sys::eot());
    out
}

/// Continuous-phase 4FSK modulator with unit-amplitude output at `IQ_RATE`.
pub struct Modulator {
    shape: Interpolator,
    interpolate: Interpolator,
    circle: &'static [Complex32],
    /// 2^32 is a whole turn.
    phase: u32,
}

impl Default for Modulator {
    fn default() -> Self {
        // libm17's taps have gain sqrt(SPS). With impulses at one sample in
        // SPS, another sqrt(SPS) makes the matched-filter output equal the
        // transmitted symbol.
        let gain = (SPS as f32).sqrt();
        let shape: Vec<f32> = m17_sys::rrc_taps_48k().iter().map(|h| h * gain).collect();
        let interpolate: Vec<f32> = lowpass(97, 0.5 * BASEBAND_RATE / IQ_RATE)
            .iter()
            .map(|h| h * RATE_RATIO as f32)
            .collect();
        Modulator {
            shape: Interpolator::new(&shape, SPS),
            interpolate: Interpolator::new(&interpolate, RATE_RATIO),
            circle: circle(),
            phase: 0,
        }
    }
}

impl Modulator {
    pub fn modulate(&mut self, symbols: &[i8], out: &mut Vec<Complex32>) {
        const STEP: f32 = (HZ_PER_UNIT as f64 / IQ_RATE as f64 * 4_294_967_296.0) as f32;
        out.reserve(symbols.len() * SPS * RATE_RATIO);
        for &symbol in symbols {
            for shaped in self.shape.push(f32::from(symbol)) {
                for units in self.interpolate.push(shaped) {
                    let step = (units * STEP) as i32;
                    self.phase = self.phase.wrapping_add_signed(step);
                    out.push(phasor(self.circle, self.phase));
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
    use std::f32::consts::PI;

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

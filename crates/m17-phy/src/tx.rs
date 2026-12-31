//! Transmitter: symbols to IQ.

use crate::bert::Prbs9;
use crate::filter::{HIGH, LOW, Polyphase, lowpass, to_125k};
use crate::mixer::{circle, phasor};
use crate::{BASEBAND_RATE, HZ_PER_UNIT, IQ_RATE, IqRate, RATE_RATIO, SPS};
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
/// without the CRC. `None` if it is empty or too long. To test the receiver with.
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

/// Continuous-phase 4FSK modulator with unit-amplitude output, by default at `IQ_RATE`.
pub struct Modulator {
    shape: Polyphase<f32>,
    /// Works on the frequency and not on the samples, so their amplitude stays 1.
    interpolate: Polyphase<f32>,
    circle: &'static [Complex32],
    /// 2^32 is a whole turn.
    phase: u32,
    /// What one symbol unit adds to the phase with each sample.
    step: f32,
    /// Samples per symbol, rounded up.
    samples: usize,
}

impl Default for Modulator {
    fn default() -> Self {
        Self::new(IqRate::default())
    }
}

impl Modulator {
    /// For output at `rate`.
    pub fn new(rate: IqRate) -> Self {
        // libm17's taps have gain sqrt(SPS). With impulses at one sample in
        // SPS, another sqrt(SPS) makes the matched-filter output equal the
        // transmitted symbol.
        let gain = (SPS as f32).sqrt();
        let shape: Vec<f32> = m17_sys::rrc_taps_48k().iter().map(|h| h * gain).collect();
        let interpolate = match rate {
            IqRate::K48 => Polyphase::new(&[1.0], 1, 1),
            IqRate::K125 => Polyphase::new(&to_125k(), HIGH, LOW),
            IqRate::K384 => {
                let taps = lowpass(97, 0.5 * BASEBAND_RATE / IQ_RATE);
                let taps: Vec<f32> = taps.iter().map(|h| h * RATE_RATIO as f32).collect();
                Polyphase::new(&taps, RATE_RATIO, 1)
            }
        };
        Modulator {
            shape: Polyphase::new(&shape, SPS, 1),
            interpolate,
            circle: circle(),
            phase: 0,
            step: (f64::from(HZ_PER_UNIT) / f64::from(rate.hz()) * 4_294_967_296.0) as f32,
            samples: (rate.hz() / BASEBAND_RATE * SPS as f32).ceil() as usize,
        }
    }

    /// Whole frames make whole numbers of samples at each rate. At 125 kS/s a single symbol
    /// makes 26 or 27, and the last of the fraction comes with the next one.
    pub fn modulate(&mut self, symbols: &[i8], out: &mut Vec<Complex32>) {
        out.reserve(symbols.len() * self.samples);
        for &symbol in symbols {
            for shaped in self.shape.push(f32::from(symbol)) {
                for units in self.interpolate.push(shaped) {
                    let step = (units * self.step) as i32;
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
        for (rate, level) in [
            (IqRate::K384, 1i8),
            (IqRate::K384, 3),
            (IqRate::K125, 1),
            (IqRate::K125, 3),
            (IqRate::K48, 3),
        ] {
            let symbols: Vec<i8> = [level, level, -level, -level].repeat(64);
            let mut iq = Vec::new();
            Modulator::new(rate).modulate(&symbols, &mut iq);
            let hz: Vec<f32> = iq[iq.len() / 2..]
                .windows(2)
                .map(|w| (w[1] * w[0].conj()).arg() * rate.hz() / (2.0 * PI))
                .collect();
            let want = 800.0 * f32::from(level) * 2f32.sqrt();
            let max = hz.iter().copied().fold(f32::MIN, f32::max);
            let min = hz.iter().copied().fold(f32::MAX, f32::min);
            assert!((max / want - 1.0).abs() < 0.05, "+{max} Hz, want {want}");
            assert!((min / want + 1.0).abs() < 0.05, "{min} Hz, want -{want}");

            let crossings = hz.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            let tone = crossings as f32 / (hz.len() as f32 / rate.hz());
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

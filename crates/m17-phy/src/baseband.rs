//! What every receiver starts with: IQ to baseband, finding sync words in it, and
//! frames to symbols.

use crate::filter::{ChannelFilter, Fir};
use crate::{BASEBAND_RATE, HZ_PER_UNIT, IqRate, SPS};
use m17_sys::{FRAME_SYMBOLS, PAYLOAD_SYMBOLS, SYNC_SYMBOLS};
use num_complex::Complex32;
use std::f32::consts::PI;

pub(crate) const FRAME: usize = FRAME_SYMBOLS * SPS;
/// Distance from the first to the last symbol of a sync word.
const SYNC_SPAN: usize = (SYNC_SYMBOLS - 1) * SPS;
/// Samples needed from the start of a frame to decode it. The last one is only
/// there to interpolate with.
pub(crate) const FRAME_SPAN: usize = (FRAME_SYMBOLS - 1) * SPS + 2;

/// Correlation needed to consider a sync word found while searching.
const SEARCH_THRESHOLD: f32 = 0.85;
/// Correlation needed at a position where a sync word is expected.
pub(crate) const TRACK_THRESHOLD: f32 = 0.7;
/// How far the expected position may move per frame, in samples.
pub(crate) const TRACK_WINDOW: usize = 2;
/// Baseband samples between looks at what has arrived. A fixed number, so that
/// the size of the blocks the caller uses never changes the result.
const STEP: usize = 48;
/// How wrong a sync word may be about the carrier, in units of `HZ_PER_UNIT`. Symbols
/// are two units apart, so one that is off by a whole unit is lost.
const MAX_DOUBT: f32 = 0.7;
/// Share of each frame's measured carrier error that goes into the tuning.
const TUNING_SHARE: f32 = 0.25;

/// What a frame's symbols say about the transmitter and the receiver's tuning.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Signal {
    /// Carrier frequency error.
    pub offset_hz: f32,
    /// Deviation of the outer symbols, nominally 2400 Hz.
    pub deviation_hz: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Sync {
    Lsf,
    Stream,
    Packet,
    Bert,
    Eot,
}

/// Straight-line fit of received samples to a known sync word.
#[derive(Clone, Copy)]
pub(crate) struct Fit {
    /// Normalised correlation, 1.0 for a perfect match.
    pub(crate) rho: f32,
    pub(crate) gain: f32,
    pub(crate) offset: f32,
}

pub(crate) struct Baseband {
    channel: ChannelFilter,
    /// Where the channel filter is centred: the carrier error of the
    /// transmission being received, or 0 while searching.
    tuning_hz: f32,
    previous: Complex32,
    matched: Fir<f32>,
    samples: Vec<f32>,
    /// Baseband samples since the last look.
    fresh: usize,
}

impl Default for Baseband {
    fn default() -> Self {
        Self::new(IqRate::default())
    }
}

impl Baseband {
    pub(crate) fn new(rate: IqRate) -> Self {
        let scale = (SPS as f32).sqrt().recip();
        let taps = m17_sys::rrc_taps_48k().iter().map(|h| h * scale).collect();
        Baseband {
            channel: ChannelFilter::new(rate),
            tuning_hz: 0.0,
            previous: Complex32::default(),
            matched: Fir::new(taps, 1),
            samples: Vec::new(),
            fresh: 0,
        }
    }

    /// Takes a sample, and says when it is time to look at what there is.
    pub(crate) fn push(&mut self, z: Complex32) -> bool {
        // A non-finite sample would poison the filters for good.
        let z = if z.is_finite() {
            z
        } else {
            Complex32::default()
        };
        let Some(z) = self.channel.push(z) else {
            return false;
        };
        let turn = (z * self.previous.conj()).arg() / (2.0 * PI);
        self.previous = z;
        let units = turn * BASEBAND_RATE / HZ_PER_UNIT;
        let units = if units.is_finite() { units } else { 0.0 };
        self.samples.extend(self.matched.push(units));
        self.fresh += 1;
        let look = self.fresh == STEP;
        if look {
            self.fresh = 0;
        }
        look
    }

    pub(crate) fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether a whole frame that starts at `at` has arrived.
    pub(crate) fn holds(&self, at: usize) -> bool {
        at + FRAME_SPAN <= self.samples.len()
    }

    /// Drop samples from the start.
    pub(crate) fn drop(&mut self, count: usize) {
        self.samples.drain(..count);
    }

    /// Centre the channel filter on a signal, or on 0 Hz to search.
    pub(crate) fn tune(&mut self, hz: f32) {
        self.tuning_hz = hz;
        self.channel.centre(hz);
    }

    /// Without a sync word: the old tuning, and the nominal deviation.
    pub(crate) fn blind(&self) -> Fit {
        Fit {
            rho: 0.0,
            gain: 1.0,
            offset: self.tuning_hz / HZ_PER_UNIT,
        }
    }

    /// Correct what a sync word says about the carrier by what is known of it. In noise,
    /// eight symbols can be so wrong that the whole frame is taken for its neighbours.
    /// They are still believed if the carrier has moved far away.
    pub(crate) fn steady(&self, fit: Fit) -> Fit {
        let known = self.tuning_hz / HZ_PER_UNIT;
        let (lo, hi) = (fit.offset - MAX_DOUBT, fit.offset + MAX_DOUBT);
        Fit {
            offset: known.max(lo).min(hi),
            ..fit
        }
    }

    /// Follow the carrier as it drifts.
    pub(crate) fn follow_carrier(&mut self, signal: Signal) {
        let error = signal.offset_hz - self.tuning_hz;
        self.tune(self.tuning_hz + TUNING_SHARE * error);
    }

    /// Payload symbols of the frame at `at`, normalised to -3, -1, +1, +3.
    ///
    /// Eight sync symbols give a noisy first estimate of deviation and carrier
    /// error, and the time to the nearest sample. All three are refined against
    /// the nearest ideal symbols.
    pub(crate) fn symbols(&self, at: usize, fit: Fit) -> ([f32; PAYLOAD_SYMBOLS], Signal) {
        // In samples after `at`.
        let mut late = 0.0;
        let (mut raw, mut slope) = self.sample(at, late);
        let mut gain = fit.gain.clamp(0.7, 1.4);
        let mut offset = fit.offset;
        for _ in 0..3 {
            let ideal = raw.map(|x| {
                let level = ((x - offset) / gain + 3.0) / 2.0;
                level.round().clamp(0.0, 3.0) * 2.0 - 3.0
            });
            let refined = line_fit(&raw, &ideal);
            if !(0.7..=1.4).contains(&refined.gain) {
                break;
            }
            (gain, offset) = (refined.gain, refined.offset);
            // Where the signal rises and is too high, it was sampled too late.
            let (mut above, mut power) = (0.0, f32::EPSILON);
            for ((x, ideal), slope) in raw.iter().zip(ideal).zip(slope) {
                above += (x - (gain * ideal + offset)) * slope;
                power += slope * slope;
            }
            late = (late - above / power).clamp(-1.0, 1.0);
            (raw, slope) = self.sample(at, late);
        }
        let signal = Signal {
            offset_hz: offset * HZ_PER_UNIT,
            deviation_hz: 3.0 * gain * HZ_PER_UNIT,
        };
        (raw.map(|x| (x - offset) / gain), signal)
    }

    /// Payload symbols of the frame at `at`, sampled `late` by up to one sample,
    /// and the slope of the signal there. Interpolates with a parabola, which is
    /// plenty at ten samples per symbol.
    fn sample(&self, at: usize, late: f32) -> ([f32; PAYLOAD_SYMBOLS], [f32; PAYLOAD_SYMBOLS]) {
        let (mut value, mut slope) = ([0.0; PAYLOAD_SYMBOLS], [0.0; PAYLOAD_SYMBOLS]);
        for i in 0..PAYLOAD_SYMBOLS {
            let middle = at + (SYNC_SYMBOLS + i) * SPS;
            let [a, b, c] = [-1, 0, 1].map(|n| self.samples[middle.wrapping_add_signed(n)]);
            let (rise, bend) = ((c - a) / 2.0, a - 2.0 * b + c);
            value[i] = b + late * (rise + late * bend / 2.0);
            slope[i] = rise + late * bend;
        }
        (value, slope)
    }

    pub(crate) fn fit(&self, at: usize, sync: Sync) -> Fit {
        let word = match sync {
            Sync::Lsf => m17_sys::lsf_sync(),
            Sync::Stream => m17_sys::stream_sync(),
            Sync::Packet => m17_sys::packet_sync(),
            Sync::Bert => m17_sys::bert_sync(),
            Sync::Eot => m17_sys::eot_sync(),
        };
        let window = &self.samples[at..=at + SYNC_SPAN];
        let received: [f32; SYNC_SYMBOLS] = std::array::from_fn(|i| window[i * SPS]);
        line_fit(&received, &word.map(f32::from))
    }

    /// Position of the best correlation in `lo..=hi`.
    pub(crate) fn peak(&self, lo: usize, hi: usize, sync: Sync) -> usize {
        (lo..=hi)
            .map(|at| (at, self.fit(at, sync).rho))
            .fold((lo, f32::MIN), |a, b| if b.1 > a.1 { b } else { a })
            .0
    }
}

impl Fit {
    pub(crate) fn plausible(&self) -> bool {
        self.rho >= SEARCH_THRESHOLD
            && (0.6..=1.5).contains(&self.gain)
            && self.offset.abs() * HZ_PER_UNIT <= 2_500.0
    }
}

/// Least-squares fit of `y = gain * x + offset`.
fn line_fit(y: &[f32], x: &[f32]) -> Fit {
    let n = y.len() as f32;
    let (mx, my) = (x.iter().sum::<f32>() / n, y.iter().sum::<f32>() / n);
    let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
    for (&x, &y) in x.iter().zip(y) {
        xx += (x - mx) * (x - mx);
        yy += (y - my) * (y - my);
        xy += (x - mx) * (y - my);
    }
    if xx <= f32::EPSILON || yy <= f32::EPSILON {
        return Fit {
            rho: 0.0,
            gain: 0.0,
            offset: my,
        };
    }
    let gain = xy / xx;
    Fit {
        rho: xy / (xx * yy).sqrt(),
        gain,
        offset: my - gain * mx,
    }
}

//! FIR filters.

use crate::{BASEBAND_RATE, IQ_RATE, IqRate};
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

/// Changes the sample rate by `up / down`. The same as a `Fir` at `up` times the input's
/// rate, fed with zeros between the samples, of which one output in `down` is kept, but
/// without the multiplications by zero and the outputs that nobody wants.
pub struct Polyphase<T> {
    /// The taps for an output at each of the `up` places between two inputs.
    phases: Vec<Vec<f32>>,
    down: usize,
    /// Place of the next output, from the next input on. An integer, so that nothing
    /// drifts, however long it runs.
    next: usize,
    line: Vec<T>,
    pos: usize,
}

impl<T> Polyphase<T>
where
    T: Copy + Default + Add<Output = T> + Mul<f32, Output = T>,
{
    /// For the level to stay the same, the taps have to add up to `up`.
    pub fn new(taps: &[f32], up: usize, down: usize) -> Self {
        assert!(!taps.is_empty() && up > 0 && down > 0);
        let length = taps.len().div_ceil(up);
        let phases = (0..up)
            .map(|phase| {
                // Oldest sample first, like the delay line.
                (0..length)
                    .rev()
                    .map(|n| taps.get(n * up + phase).copied().unwrap_or(0.0))
                    .collect()
            })
            .collect();
        Polyphase {
            phases,
            down,
            next: 0,
            line: vec![T::default(); length * 2],
            pos: 0,
        }
    }

    pub fn push(&mut self, x: T) -> impl Iterator<Item = T> {
        let n = self.line.len() / 2;
        self.line[self.pos] = x;
        self.line[self.pos + n] = x;
        self.pos = (self.pos + 1) % n;
        let window = &self.line[self.pos..self.pos + n];
        let (first, phases) = (self.next, &self.phases);
        // Now, as the caller may not take all of them.
        while self.next < phases.len() {
            self.next += self.down;
        }
        self.next -= phases.len();
        let due = (first..).step_by(self.down);
        due.map_while(|place| phases.get(place))
            .map(move |taps| dot(window, taps))
    }
}

/// 125 and 48 kS/s, in kS/s. They have no common divisor, so a filter between them works at
/// 125 times 48 kS/s.
pub(crate) const HIGH: usize = 125;
pub(crate) const LOW: usize = 48;

/// Taps of the low-pass from 125 to 48 kS/s, 24 for each output.
///
/// It passes 7.5 kHz, half a channel with the carrier up to 2.5 kHz off, to 0.004 dB. What
/// is within 7.5 kHz of a multiple of 48 kHz ends up there and is 101 dB down. That is not
/// only what the radio gives near 48 kHz: its samples repeat every 125 kHz, so 19 kHz is
/// also 144 kHz. The rest ends up beside the channel, where the channel filter takes it, so
/// there it may be less: 67 dB from 37.5 kHz on, which the channel filter's edge can reach.
pub(crate) fn from_125k() -> Vec<f32> {
    kaiser_lowpass(24 * LOW, 22_500, 10.0, LOW)
}

/// Taps of the low-pass from 48 to 125 kS/s, 8 for each output.
///
/// The baseband ends at 3.6 kHz, which it passes to 0.01 dB. The images of that, around the
/// multiples of 48 kHz, are 109 dB down.
pub(crate) fn to_125k() -> Vec<f32> {
    kaiser_lowpass(8 * HIGH, 21_000, 11.0, HIGH)
}

/// Kaiser-windowed low-pass of an even number of taps for 6 MS/s, which add up to `gain`.
/// `cutoff` is the -6 dB point in Hz.
///
/// It only adds, multiplies, divides and takes square roots, all of which IEEE 754 defines
/// to the last bit. A library's sine may differ between processors. These taps do not, so
/// they can be compared with those of an FPGA.
fn kaiser_lowpass(taps: usize, cutoff: u64, beta: f64, gain: usize) -> Vec<f32> {
    const RATE: u64 = 1000 * (HIGH * LOW) as u64;
    let half: Vec<f64> = (0..taps as u64 / 2)
        .map(|n| {
            // Twice the distance from the middle, which is between two taps.
            let t = 2 * n + 1;
            let x = t as f64 / (taps - 1) as f64;
            sin_half_turns(t * cutoff, RATE) / t as f64 * bessel_i0(beta * (1.0 - x * x).sqrt())
        })
        .collect();
    let scale = gain as f64 / (2.0 * half.iter().sum::<f64>());
    let mirrored = half.iter().rev().chain(&half);
    mirrored.map(|h| (h * scale) as f32).collect()
}

/// Sine of `n / d` half turns.
fn sin_half_turns(n: u64, d: u64) -> f64 {
    let n = n % (2 * d);
    let (n, sign) = if n < d { (n, 1.0) } else { (n - d, -1.0) };
    let x = n.min(d - n) as f64 / d as f64 * std::f64::consts::PI;
    // At most a quarter turn. After 13 terms the rest is far below the last bit.
    let terms = (1..13).rev().fold(1.0, |rest, k| {
        1.0 - x * x / f64::from(2 * k * (2 * k + 1)) * rest
    });
    sign * x * terms
}

/// Modified Bessel function of the first kind, of order 0. For `x` up to 12.
fn bessel_i0(x: f64) -> f64 {
    (1..50)
        .rev()
        .fold(1.0, |rest, k| 1.0 + x * x / f64::from(4 * k * k) * rest)
}

/// Half the width of the channel filter, at -6 dB. An M17 signal needs about
/// 4.4 kHz either side. Wider lets in noise, which costs far more than the
/// slight distortion of a narrow filter. In simulation 4.5 kHz is a little
/// better for an ideal transmitter, but worse for one with 15% too much
/// deviation.
const CHANNEL_CUTOFF: f32 = 5_000.0;

/// Channel filter: IQ down to 48 kS/s.
///
/// The first stage only removes what would fold onto the channel, at 96 kS/s or, from
/// 125 kS/s, at 48. The second makes the channel, with far fewer taps than it would need
/// before.
///
/// The filter is hardly wider than a signal, so it can be moved to where the
/// signal is. That changes only what passes: the output stays at its own
/// frequency and its phase does not jump.
pub struct ChannelFilter {
    first: First,
    second: Fir<Complex32, Complex32>,
    /// Second stage centred on 0 Hz.
    prototype: Vec<f32>,
    /// Sample rate of the second stage.
    rate: f32,
}

enum First {
    /// The input has the second stage's rate.
    Same,
    Whole(Fir<Complex32>),
    Fraction(Polyphase<Complex32>),
}

impl Default for ChannelFilter {
    fn default() -> Self {
        Self::new(IqRate::default())
    }
}

impl ChannelFilter {
    /// For input at `rate`.
    pub fn new(rate: IqRate) -> Self {
        let (first, decimation) = match rate {
            IqRate::K48 => (First::Same, 1),
            IqRate::K125 => (First::Fraction(Polyphase::new(&from_125k(), LOW, HIGH)), 1),
            IqRate::K384 => (
                First::Whole(Fir::new(lowpass(28, 48_000.0 / IQ_RATE), 4)),
                2,
            ),
        };
        let rate = BASEBAND_RATE * decimation as f32;
        let prototype = lowpass(48 * decimation, CHANNEL_CUTOFF / rate);
        ChannelFilter {
            first,
            second: Fir::new(centred(&prototype, 0.0, rate).collect(), decimation),
            prototype,
            rate,
        }
    }

    #[inline]
    pub fn push(&mut self, z: Complex32) -> Option<Complex32> {
        let z = match &mut self.first {
            First::Same => z,
            First::Whole(first) => first.push(z)?,
            First::Fraction(first) => first.push(z).next()?,
        };
        self.second.push(z)
    }

    /// Move the middle of the channel to `hz`.
    pub fn centre(&mut self, hz: f32) {
        for (tap, new) in self
            .second
            .taps
            .iter_mut()
            .zip(centred(&self.prototype, hz, self.rate))
        {
            *tap = new;
        }
    }
}

/// Low-pass at `rate` moved to `hz`, without phase shift at its middle.
fn centred(prototype: &[f32], hz: f32, rate: f32) -> impl Iterator<Item = Complex32> {
    let step = -2.0 * PI * hz / rate;
    let mid = (prototype.len() - 1) as f32 / 2.0;
    let taps = prototype.iter().enumerate();
    taps.map(move |(n, &h)| Complex32::from_polar(h, step * (n as f32 - mid)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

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
        for rate in [IqRate::K48, IqRate::K384] {
            for centre in [-2_500.0, -1_000.0, 0.0, 1_000.0, 2_500.0] {
                let mut filter = ChannelFilter::new(rate);
                filter.centre(centre);
                // The second stage repeats at its rate, which is what folds.
                let gain = |f| {
                    let first = match &filter.first {
                        First::Whole(first) => gain_db(&first.taps, f, rate.hz()),
                        _ => 0.0,
                    };
                    first + gain_db(&filter.second.taps, f, filter.rate)
                };
                for f in (-2_400..=2_400).step_by(100) {
                    let g = gain(centre + f as f32);
                    assert!(g.abs() < 0.2, "{rate:?}: {f} Hz from {centre}: {g}");
                }
                // As far as half the rate on the other side.
                for f in (8_000..rate.hz() as i32 - 8_000).step_by(100) {
                    let g = gain(centre + f as f32);
                    assert!(g < -65.0, "{rate:?}: {f} Hz from {centre}: {g}");
                }
            }
        }
    }

    fn tone(hz: f64, rate: IqRate) -> impl Iterator<Item = Complex32> {
        let turns = hz / f64::from(rate.hz());
        (0..).map(move |n| {
            let (sin, cos) = ((f64::from(n) * turns).fract() * TAU).sin_cos();
            Complex32::new(cos as f32, sin as f32)
        })
    }

    /// Measured with tones over everything that the radio can give, as a tone that folds
    /// from 125 kS/s ends up at several frequencies.
    #[test]
    fn from_125k_passes_signal_and_rejects_neighbour() {
        for centre in [-2_500i16, 0, 2_500] {
            let levels = |f: i32| {
                let mut filter = ChannelFilter::new(IqRate::K125);
                filter.centre(centre.into());
                let input = tone(f64::from(f), IqRate::K125).take(700);
                let out = input.filter_map(|z| filter.push(z)).skip(80);
                let db = out.map(|z| 20.0 * z.norm().log10());
                db.fold((f32::MAX, f32::MIN), |(lo, hi), db| {
                    (lo.min(db), hi.max(db))
                })
            };
            for f in (-62_500..=62_500).step_by(250) {
                let (from, (lo, hi)) = (f - i32::from(centre), levels(f));
                if from.abs() <= 2_400 {
                    assert!(
                        lo > -0.2 && hi < 0.2,
                        "{from} Hz from {centre}: {lo} to {hi}"
                    );
                } else if from.abs() >= 8_000 {
                    assert!(hi < -65.0, "{from} Hz from {centre}: {hi}");
                }
            }
        }
    }

    /// At `hz`, of a low-pass that `kaiser_lowpass` made.
    fn response_db(taps: &[f32], hz: u32) -> f64 {
        let half = &taps[taps.len() / 2..];
        let turn = TAU * f64::from(hz) / 6e6;
        let part = |(n, &h): (usize, &f32)| f64::from(h) * ((n as f64 + 0.5) * turn).cos();
        let all: f64 = half.iter().map(|&h| f64::from(h)).sum();
        let sum: f64 = half.iter().enumerate().map(part).sum();
        20.0 * (sum / all).abs().log10()
    }

    /// The limits that their descriptions give.
    #[test]
    fn between_125k_and_48k_it_passes_the_signal_and_nothing_that_folds() {
        let (receive, transmit) = (from_125k(), to_125k());
        for hz in (0..=7_500).step_by(500) {
            assert!(response_db(&receive, hz).abs() < 0.004, "{hz} Hz");
        }
        for hz in (0..=3_600).step_by(300) {
            assert!(response_db(&transmit, hz).abs() < 0.01, "{hz} Hz");
        }
        for hz in (37_500..=3_000_000).step_by(1_500) {
            let gain = response_db(&receive, hz);
            assert!(gain < -67.0, "{hz} Hz: {gain}");
        }
        for multiple in (48_000..3_000_000).step_by(48_000) {
            for hz in (multiple - 7_500..=multiple + 7_500).step_by(1_500) {
                let gain = response_db(&receive, hz);
                assert!(gain < -101.0, "{hz} Hz: {gain}");
            }
            for hz in (multiple - 3_600..=multiple + 3_600).step_by(900) {
                let gain = response_db(&transmit, hz);
                assert!(gain < -109.0, "{hz} Hz: {gain}");
            }
        }
    }

    /// Against numpy.sinc(2 * cutoff / 6e6 * t) * numpy.kaiser(taps, beta), with t from the
    /// middle, times what makes the sum 48 or 125.
    #[test]
    fn taps_between_125k_and_48k_are_those_that_numpy_calculates() {
        let numpy = [
            (576, 0.359_984_627_902_092_35),
            (676, 0.091_822_698_882_883_34),
            (826, -0.008_831_616_348_591_203),
            (976, -3.182_941_603_475_611e-5),
            (1151, 7.900_814_009_505_636e-6),
        ];
        check(&from_125k(), 1152, numpy, 0x9D6E_0C24_9C31_A08D);
        let numpy = [
            (500, 0.874_986_069_338_419_5),
            (600, 0.256_420_123_152_890_5),
            (750, -0.027_148_569_399_497_464),
            (900, 0.000_897_345_453_175_277_4),
            (999, -1.092_861_154_689_208_5e-5),
        ];
        check(&to_125k(), 1000, numpy, 0x2E62_37F7_230C_7979);

        fn check(taps: &[f32], count: usize, numpy: [(usize, f64); 5], sum: u64) {
            assert_eq!(taps.len(), count);
            for (n, want) in numpy {
                assert_eq!(taps[n], want as f32, "{n}");
            }
            assert!(taps.iter().eq(taps.iter().rev()));
            // FNV-1a of their bits: each has to be the same on every processor.
            let hash = taps.iter().fold(0xCBF2_9CE4_8422_2325, |hash: u64, h| {
                (hash ^ u64::from(h.to_bits())).wrapping_mul(0x100_0000_01B3)
            });
            assert_eq!(hash, sum, "{hash:#X}");
        }
    }

    #[test]
    fn moving_the_channel_does_not_disturb_a_signal() {
        let want = 2.0 * PI * 700.0 / BASEBAND_RATE;
        for rate in [IqRate::K48, IqRate::K125, IqRate::K384] {
            let mut filter = ChannelFilter::new(rate);
            let mut previous = Complex32::default();
            let second = rate.hz() as usize;
            for (n, z) in tone(700.0, rate).take(second / 48).enumerate() {
                if n == second / 96 + 1 {
                    filter.centre(700.0);
                }
                if let Some(z) = filter.push(z) {
                    if n > second / 384 {
                        let error = (z * previous.conj()).arg() - want;
                        assert!(error.abs() < 1e-3, "{rate:?}, {n}: {error}");
                        assert!((z.norm() - 1.0).abs() < 0.02, "{rate:?}, {n}: {z}");
                    }
                    previous = z;
                }
            }
        }
    }

    #[test]
    fn polyphase_equals_a_filter_fed_with_zeros() {
        let taps: Vec<f32> = (0..23).map(|n| (n * n % 17) as f32 - 5.0).collect();
        for (up, down) in [(5, 1), (5, 3), (3, 5), (1, 4), (7, 30)] {
            let reversed = taps.iter().rev().copied().collect();
            let mut slow = Fir::new(reversed, 1);
            let mut fast = Polyphase::new(&taps, up, down);
            let (mut got, mut want) = (Vec::new(), Vec::new());
            for n in 0..210 {
                let x = (n * 7 % 13) as f32;
                got.extend(fast.push(x));
                want.extend((0..up).map(|i| slow.push(if i == 0 { x } else { 0.0 }).unwrap()));
            }
            let want: Vec<_> = want.into_iter().step_by(down).collect();
            assert_eq!(got, want, "{up} / {down}");
        }
    }

    /// After a whole number of periods it is where it began, so it cannot drift.
    #[test]
    fn counts_exactly() {
        let mut receive = Polyphase::new(&from_125k(), LOW, HIGH);
        let mut transmit = Polyphase::new(&to_125k(), HIGH, LOW);
        for _ in 0..100 {
            let made: usize = (0..HIGH).map(|_| receive.push(1.0f32).count()).sum();
            assert_eq!((made, receive.next), (LOW, 0));
            let made: usize = (0..LOW).map(|_| transmit.push(1.0f32).count()).sum();
            assert_eq!((made, transmit.next), (HIGH, 0));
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

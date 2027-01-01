//! How fast samples come, by this computer's clock. The radio's crystal sets the pace, so
//! this shows whether it is the right one.
//!
//! The samples themselves do not show it for a long time: up to 65,536 wait in the sound card
//! and more in a pipe, and if more and more of them wait, a crystal of 33 MHz looks like one
//! of 32. So this does not look at when they arrive. Linux counts what the sound card has
//! written into memory, and tells it in `/proc/asound`. The count is not one from a moment
//! ago: each time that file is read, Linux asks the hardware. So whatever waits, and for however
//! long, the count belongs to a moment between just before and just after reading. What is
//! not known is no more than those two are apart, and `SLACK`.
//!
//! Some drivers count in steps, or only what they were told at the end of a period. Such a count
//! is late, and nobody can tell by how much. So it has to have been in enough places in a period.
//!
//! From two such readings follow a lowest and a highest rate that are possible. There is a
//! result once these are no further than `PRECISION` from the middle.
//!
//! That Linux works so was read in the source of the Raspberry Pi's 6.12, `sound/core` and the
//! two drivers in `drivers/dma`. It has not been tried with a board. If anything is missing or
//! does not fit together, there is no result, and without one nothing is transmitted.

use crate::watchdog::field;
use std::{
    collections::HashSet,
    io,
    time::{Duration, Instant},
};

/// From the first reading to the last, at least.
const SPAN: Duration = Duration::from_secs(5);
/// How far the result may be from the real rate, as a part of the rate.
const PRECISION: f64 = 0.002;
/// Samples that may be on their way from the wires to where the count is made. The chip's
/// interface on the Raspberry Pi and its DMA hold less than 100.
const SLACK: f64 = 1024.0;
/// How long the first reading may take. For the others `PRECISION` sees to it.
const QUICK: Duration = Duration::from_millis(5);
/// Linux counts whole turns of the sound card's buffer only if it looks once in each. For any
/// rate between these, as parts of the right one, `Count::follows` sees a turn that is missed or
/// counted twice. The chip takes crystals up to 36.864 MHz, which is 1.15. They do not keep
/// other rates out: between readings 7 ms apart `SLACK` is more than the rate makes, so 48,000
/// or 192,000 a second is measured, too, and does not fit.
const FASTEST: f64 = 1.5;
const SLOWEST: f64 = 0.5;
/// A driver may count in steps, such as whole periods, and is then late by up to one. `SLACK`
/// has room for steps of this. Larger ones are noticed if they divide the period, see
/// `Count::places`. Others are not, such as 1536 of 4096: a result may then be off by what they
/// are larger than `SLACK`, in `SPAN`, which is 0.1 % more there.
const STEP: usize = 512;
/// Samples in the smallest round of `Count::places`, or a few more. Steps are not seen in a
/// period that is as short as they are.
const ROUND: u32 = 4096;
/// Samples in the sound card's buffer, and in the part of it after which it tells Linux, by the
/// file `hw_params` of a device that a program has open.
pub fn granted(settings: &str) -> Option<(u32, u32)> {
    let size = |name| field(settings, name);
    Some((size("buffer_size")?, size("period_size")?))
}

/// After this long without a result somebody has to be told why.
const LONG: Duration = Duration::from_secs(30);

/// Gives one of the files that Linux has about the sound card: `hw_params`, or `status`. It has
/// to be made when it is asked for.
pub type Ask = Box<dyn FnMut(&str) -> io::Result<String> + Send>;

pub struct Meter {
    rate: f64,
    /// The process that records.
    recorder: u32,
    ask: Ask,
    /// When Linux says that the sound card was started, and what was counted since.
    run: Option<(String, Count)>,
    /// The last result, or the start.
    since: Instant,
    /// What was in the way of one since then, at last.
    why: Option<Why>,
    long: Duration,
}

/// Why there is no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    NoStatus,
    Stopped,
    Another,
    NoSizes,
    Anew,
    Steps,
    /// For a buffer of so many samples.
    Late(u32),
    Slow,
}

impl Why {
    fn text(self) -> String {
        match self {
            Why::NoStatus => "Linux does not count what its sound card records".into(),
            Why::Stopped => "its sound card does not record".into(),
            Why::Another => "another program records from its sound card".into(),
            Why::NoSizes => "Linux does not say how large its sound card's buffer is".into(),
            Why::Anew => "its sound card starts anew again and again".into(),
            Why::Steps => "its sound card counts in steps that are too large".into(),
            Why::Late(buffer) => {
                format!("the computer is too busy for a sound card's buffer of {buffer} samples")
            }
            Why::Slow => "the computer is too busy".into(),
        }
    }
}

impl Meter {
    /// For samples that should come at this rate.
    pub fn new(rate: u32, recorder: u32, ask: Ask) -> Self {
        Meter {
            rate: rate.into(),
            recorder,
            ask,
            run: None,
            since: Instant::now(),
            why: None,
            long: LONG,
        }
    }

    /// Call it often, and not when samples arrive: that is always at the same place in a period.
    /// Returns the rate about every 5 s.
    pub fn look(&mut self) -> Option<f64> {
        let rate = self.measure();
        let why = self.run.as_mut().and_then(|(_, count)| count.why.take());
        self.why = why.or(self.why);
        if rate.is_some() {
            (self.since, self.why) = (Instant::now(), None);
        }
        rate
    }

    /// If there has been no result for long: why.
    pub fn trouble(&self) -> Option<String> {
        let long = self.since.elapsed() >= self.long;
        long.then(|| self.why.unwrap_or(Why::Slow).text())
    }

    fn measure(&mut self) -> Option<f64> {
        let before = Instant::now();
        let status = (self.ask)("status").unwrap_or_default();
        let after = Instant::now();
        let (started, count) = match position(&status, self.recorder) {
            Ok(position) => position,
            Err(why) => {
                (self.run, self.why) = (None, Some(why));
                return None;
            }
        };
        // After a gap the sound card is started anew, and counts from 0.
        if self.run.as_ref().is_none_or(|(at, _)| *at != started) {
            let before = self.run.take();
            self.why = before.map(|_| Why::Anew).or(self.why);
            let settings = (self.ask)("hw_params").unwrap_or_default();
            let Some((buffer, period)) = granted(&settings) else {
                self.why = Some(Why::NoSizes);
                return None;
            };
            self.run = Some((started, Count::new(self.rate, buffer, period)));
        }
        let (_, counted) = self.run.as_mut()?;
        counted.see(Seen {
            count,
            before,
            after,
        })
    }
}

/// When it was started, and what it has counted since.
fn position(status: &str, recorder: u32) -> Result<(String, u64), Why> {
    let state: String = field(status, "state").ok_or(Why::NoStatus)?;
    if state != "RUNNING" {
        return Err(Why::Stopped);
    }
    let owner: u32 = field(status, "owner_pid").ok_or(Why::NoStatus)?;
    if owner != recorder {
        return Err(Why::Another);
    }
    let started = field(status, "trigger_time").ok_or(Why::NoStatus)?;
    Ok((started, field(status, "hw_ptr").ok_or(Why::NoStatus)?))
}

/// The count at one moment between the two.
#[derive(Clone, Copy)]
struct Seen {
    count: u64,
    before: Instant,
    after: Instant,
}

struct Count {
    rate: f64,
    /// Samples in the sound card's buffer, and in the part of it after which it tells Linux.
    buffer: u32,
    period: u32,
    /// Where in so many whole periods as make `ROUND` a count was, in halves of a `STEP`. A
    /// driver that counts whole periods, or a half, or a quarter of one, is never in enough of
    /// these places if that is more than a `STEP`, whatever it began with. Nor is one that is
    /// asked once in a period.
    places: HashSet<u64>,
    /// Whether the count once stood still for longer than a `STEP` takes. Only then it is the
    /// driver that counts in steps, and not we who ask too seldom.
    stood: bool,
    why: Option<Why>,
    began: Option<Instant>,
    first: Option<Seen>,
    last: Option<Seen>,
}

impl Count {
    fn new(rate: f64, buffer: u32, period: u32) -> Self {
        Count {
            rate,
            buffer,
            period,
            places: HashSet::new(),
            stood: false,
            why: None,
            began: None,
            first: None,
            last: None,
        }
    }

    fn see(&mut self, now: Seen) -> Option<f64> {
        let round = self
            .period
            .checked_mul(ROUND.div_ceil(self.period.max(1)))?;
        let place = now.count.checked_rem(round.into())?;
        self.places.insert(place / (STEP as u64 / 2));
        let began = *self.began.get_or_insert(now.after);
        let long = now.before.saturating_duration_since(began) >= SPAN;
        let steps = self.places.len() * STEP < round as usize;
        let last = self.last.replace(now);
        self.stood |= last.is_some_and(|last| {
            let apart = now.before.saturating_duration_since(last.after);
            now.count == last.count && apart.as_secs_f64() * self.rate > STEP as f64
        });
        if last.is_some_and(|last| !self.follows(last, now)) {
            self.first = None;
            self.why = Some(Why::Late(self.buffer));
        } else if steps && long {
            self.why = Some(Why::Slow);
        }
        if steps && long && self.stood {
            self.why = Some(Why::Steps);
        }
        let Some(first) = self.first else {
            self.first = Some(now).filter(|now| now.after - now.before <= QUICK);
            return None;
        };
        let count = now.count.checked_sub(first.count)? as f64;
        let least = now.before.saturating_duration_since(first.after);
        let most = now.after.saturating_duration_since(first.before);
        if steps || least < SPAN {
            return None;
        }
        let low = (count - SLACK) / most.as_secs_f64();
        let high = (count + SLACK) / least.as_secs_f64();
        if high - low > 2.0 * PRECISION * self.rate {
            self.why = Some(Why::Slow);
            return None;
        }
        self.first = Some(now);
        Some((low + high) / 2.0)
    }

    /// Whether Linux has neither missed a turn of the buffer between these, nor counted one too
    /// many: with one more or less, the rate would have to be an impossible one.
    fn follows(&self, last: Seen, now: Seen) -> bool {
        let most = now.after.saturating_duration_since(last.before);
        let least = now.before.saturating_duration_since(last.after);
        let most = most.as_secs_f64() * self.rate * FASTEST + SLACK;
        let least = least.as_secs_f64() * self.rate * SLOWEST - SLACK;
        let Some(count) = now.count.checked_sub(last.count) else {
            return false;
        };
        let (count, turn) = (count as f64, f64::from(self.buffer));
        (least..=most).contains(&count) && count + turn > most && count - turn < least
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{hat::EXTRA, sx1255::fits};

    const RATE: f64 = 125e3;
    const PERIOD: u32 = 4096;

    fn seconds(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    /// Everything that comes out in `time` seconds. A reading is made for each block of 40 ms,
    /// when that arrives, and `late` says how much later than it was recorded, in seconds. With
    /// `more` there are others while nothing arrives.
    /// `width` is how long it takes, and at which part of that Linux looked.
    fn rates(
        real: f64,
        buffer: u32,
        time: f64,
        more: bool,
        late: impl Fn(f64) -> f64,
        width: impl Fn(f64) -> (f64, f64),
    ) -> Vec<f64> {
        // One known driver grants no more than 4,096 samples, and 512 in a period.
        let period = PERIOD.min(buffer / 8);
        let (mut count, start) = (Count::new(RATE, buffer, period), Instant::now());
        let (mut rates, mut free) = (Vec::new(), 0.0);
        for n in 1..=(time * real) as usize / 5000 {
            let recorded = (n * 5000) as f64 / real;
            let arrives = recorded + late(recorded);
            let mut done = false;
            while !done {
                // The one before has to be over.
                done = !more || free + EXTRA.as_secs_f64() >= arrives;
                let before = if done {
                    f64::max(free, arrives)
                } else {
                    free + EXTRA.as_secs_f64()
                };
                let (width, part) = width(before);
                free = before + width;
                // The hardware counts 16 at a time, and up to 1000 are still on their way.
                let written = (before + width * part) * real - 1000.0 * (1.0 - part);
                let counted = written.max(0.0) as u64 / 16 * 16;
                rates.extend(count.see(Seen {
                    count: counted,
                    before: start + seconds(before),
                    after: start + seconds(free),
                }));
            }
        }
        rates
    }

    fn quick(_: f64) -> (f64, f64) {
        (1e-4, 0.5)
    }

    #[test]
    fn it_measures_within_the_precision() {
        for real in [109_375.0, 120e3, 125e3, 128e3, 144e3, 156_250.0] {
            // The computer is busy at first.
            let busy = |t| if t < 0.5 { (0.05, 0.5) } else { quick(t) };
            let rates = rates(real, 65_536, 60.0, false, |_| 0.0, busy);
            assert!(rates.len() >= 10, "{real}: {}", rates.len());
            for rate in rates {
                assert!((rate - real).abs() < PRECISION * RATE, "{rate}, not {real}");
            }
        }
    }

    /// Every delay of these: as many samples as can wait do so from some time on, or until
    /// then, all at once or more and more. And reading takes long, more and more so or less
    /// and less, with the real moment at its one end first and then at the other, and more or
    /// fewer samples still on their way.
    fn everything(real: f64, mut each: impl FnMut(&str, &[f64])) {
        let mut some = 0;
        for buffer in [4_096, 8_192, 16_384, 32_768, 65_536, 131_072, 524_288] {
            let most = f64::from(buffer + 12_288 + 5000) / real;
            for turn in [0.0, 1.0, 2.5, 5.0, 7.0, 9.5, 14.0] {
                for time in [0.01, 1.0, 5.0, 6.0, 10.0, 14.0, 20.0, 30.0, 67.0] {
                    for early in [true, false] {
                        for width in [1e-4, 4.9e-3, 0.03, 0.2] {
                            let part = |t: f64| {
                                let part = ((t - turn) / time).clamp(0.0, 1.0);
                                if early { 1.0 - part } else { part }
                            };
                            let reading = |t: f64| (width, part(t));
                            let rates =
                                rates(real, buffer, 80.0, early, |t| most * part(t), reading);
                            some += usize::from(rates.len() > 1);
                            let what = format!("{real} {buffer} {turn} {time} {early} {width}");
                            each(&what, &rates);
                        }
                    }
                }
            }
        }
        assert!(some > 500, "only {some} of 3528 measured anything");
    }

    #[test]
    fn no_delay_makes_a_wrong_crystal_look_right() {
        for mhz in [28.0, 30.0, 30.72, 32.768, 33.0, 34.0, 36.0, 36.864, 40.0] {
            everything(mhz * 1e6 / 256.0, |what, rates| {
                assert!(!rates.iter().any(|rate| fits(*rate)), "{mhz} MHz: {what}");
            });
        }
    }

    /// 1 % is allowed, and `PRECISION` comes on top of it. Nor is the right one refused.
    #[test]
    fn a_crystal_that_passes_is_off_by_no_more_than_1_2_percent() {
        let passes = |off: f64| {
            let mut count = (0, 0);
            everything(RATE * (1.0 + off), |_, rates| {
                count.0 += rates.iter().filter(|rate| fits(**rate)).count();
                count.1 += rates.len();
            });
            count
        };
        for sign in [-1.0, 1.0] {
            assert_eq!(passes(sign * 0.0121).0, 0);
            assert!(passes(sign * 0.0105).0 > 0);
            let (fit, all) = passes(sign * 0.0079);
            assert_eq!(fit, all);
        }
    }

    /// It would miss turns of the buffer, or see some that were none.
    #[test]
    fn what_does_not_follow_begins_anew() {
        let start = Instant::now();
        let seen = |ms: u64, count: u64| Seen {
            count,
            before: start + Duration::from_millis(ms),
            after: start + Duration::from_millis(ms),
        };
        // One reading is so late that a turn may have been missed, or the count jumps by one,
        // or goes back.
        for (at, more) in [(3200, 0i64), (2040, 65_536), (2040, -65_536)] {
            let mut count = Count::new(RATE, 65_536, PERIOD);
            let mut found = Vec::new();
            for ms in (0..12_000).step_by(40).filter(|ms| *ms < 2040 || *ms >= at) {
                let jumped = if ms >= at { more } else { 0 };
                let counted = (ms * 125 + 100_001_u64).saturating_add_signed(jumped);
                found.extend(count.see(seen(ms, counted)).map(|rate| (ms, rate)));
            }
            // From that one on, and not from the start.
            let anew = at.div_ceil(40) * 40 + 5000;
            assert_eq!(found[0].0, anew, "{at} {more}: {found:?}");
            assert!((found[0].1 / RATE - 1.0).abs() < 1e-3);
        }
        // Whatever the rate and the pause, what is off by one or more turns does not follow.
        for buffer in [4_096, 65_536, 524_288] {
            let count = Count::new(RATE, buffer, PERIOD);
            for part in 50..=150 {
                for ms in 0..3000 {
                    let real = ms * 125 * part / 100;
                    let turns = 1..=real / u64::from(buffer) + 2;
                    for off in turns.map(|n| n * u64::from(buffer)) {
                        let more = count.follows(seen(0, 0), seen(ms, real + off));
                        let less = real >= off && count.follows(seen(0, 0), seen(ms, real - off));
                        assert!(!more && !less, "{buffer} {part} {ms} {off}");
                    }
                }
            }
        }
        // The right rate, and what is too slow or too fast for any.
        let count = Count::new(RATE, 65_536, PERIOD);
        assert!(count.follows(seen(0, 0), seen(1000, 125_000)));
        assert!(!count.follows(seen(0, 0), seen(1100, 137_500)));
        assert!(!count.follows(seen(0, 0), seen(100, 3_000)));
        assert!(!count.follows(seen(0, 0), seen(100, 21_000)));
    }

    /// A 32-bit kernel counts to 2^30 with these buffers, which takes 2.4 hours, and goes on
    /// from 0.
    #[test]
    fn a_count_that_turns_over_only_begins_anew() {
        let start = Instant::now();
        for buffer in [4_096, 65_536, 524_288] {
            for real in [RATE, 1.03 * RATE, 0.97 * RATE] {
                let mut count = Count::new(RATE, buffer, PERIOD);
                let mut found = Vec::new();
                for ms in (0..40_000).step_by(7) {
                    let at = start + Duration::from_millis(ms);
                    // It turns over after 20 s.
                    let counted = (1 << 30) + ((ms as f64 / 1000.0 - 20.0) * real) as i64;
                    let (before, after) = (at, at);
                    let count = count.see(Seen {
                        count: counted as u64 % (1 << 30),
                        before,
                        after,
                    });
                    found.extend(count.map(|rate| (ms, rate)));
                }
                assert!(
                    found
                        .iter()
                        .all(|(_, rate)| (rate / real - 1.0).abs() < 2e-3)
                );
                let pauses = found.windows(2).map(|pair| pair[1].0 - pair[0].0);
                assert!(pauses.max().unwrap() < 10_100, "{buffer} {real}: {found:?}");
            }
        }
    }

    /// Nor is a hotspot that stands still for 0.36 s every 4 s, if nothing is lost.
    #[test]
    fn small_buffers_large_periods_and_pauses_are_not_in_the_way() {
        for (buffer, period, stall) in [
            (65_536, 4096, 0.0),
            (8_192, 4096, 0.0),
            (4_096, 2048, 0.0),
            (4_096, 1024, 0.0),
            (4_096, 512, 0.0),
            (4_096, 512, 0.036),
            (65_536, 8192, 0.0),
            (65_536, 32_768, 0.0),
            (65_536, 4096, 0.36),
        ] {
            let (mut count, start) = (Count::new(RATE, buffer, period), Instant::now());
            let (mut t, mut pause, mut found) = (0.0, 4.0, 0);
            while t < 60.0 {
                t += EXTRA.as_secs_f64() + 1e-4;
                if t > pause {
                    (t, pause) = (t + stall, pause + 4.0);
                }
                let at = start + seconds(t);
                let seen = Seen {
                    count: (t * RATE) as u64,
                    before: at,
                    after: at + seconds(1e-4),
                };
                found += usize::from(count.see(seen).is_some());
            }
            assert!(found >= 10, "{buffer} {period} {stall}: {found}");
        }
    }

    /// With the smallest buffer a pause may not be longer than 49 ms: a turn of the buffer could
    /// have been missed, and that is 0.7 % of what is counted in 5 s.
    #[test]
    fn a_small_buffer_and_a_longer_pause_measure_nothing_and_say_why() {
        for (pause, some) in [(48, true), (50, false)] {
            let (mut count, start) = (Count::new(RATE, 4096, 512), Instant::now());
            let (mut ms, mut found) = (0, 0);
            for n in 1..8000 {
                ms += if n % 600 == 0 { pause } else { 7 };
                let at = start + Duration::from_millis(ms);
                let seen = Seen {
                    count: ms * 125,
                    before: at,
                    after: at,
                };
                found += usize::from(count.see(seen).is_some());
            }
            assert_eq!(found > 5, some, "{pause}: {found}");
            assert_eq!(count.why == Some(Why::Late(4096)), !some, "{:?}", count.why);
        }
    }

    /// Of a period that is shorter, too.
    #[test]
    fn a_count_in_steps_of_more_than_a_short_period_is_not_believed() {
        for (period, step, some) in [
            (512, 16, true),
            (512, 512, true),
            (512, 1024, false),
            (512, 2048, false),
            (512, 4096, false),
            (1536, 512, true),
            (1536, 1536, false),
        ] {
            let (mut count, start) = (Count::new(RATE, 4096, period), Instant::now());
            let found = (0..60_000 / 7).any(|n: u64| {
                let at = start + Duration::from_millis(n * 7);
                let seen = Seen {
                    count: n * 7 * 125 / step * step + 9,
                    before: at,
                    after: at,
                };
                count.see(seen).is_some()
            });
            assert_eq!(found, some, "{period} {step}");
        }
    }

    /// Such a driver is late by up to a step. From an offset, too, and also if it only knows
    /// what it was told at the end of a period, a little later each time.
    #[test]
    fn a_count_in_large_steps_is_not_believed() {
        for (step, offset, jitter, some) in [
            (4096, 0, 0, false),
            (4096, 7, 0, false),
            (4096, 7, 900, false),
            (2048, 7, 0, false),
            (1024, 1000, 0, false),
            (512, 7, 0, true),
            (16, 0, 0, true),
        ] {
            for ms in [7, 40] {
                let (mut count, start) = (Count::new(RATE, 65_536, PERIOD), Instant::now());
                let found = (0..60_000 / ms).any(|n: u64| {
                    let at = start + Duration::from_millis(n * ms);
                    let whole = (n * ms * 125) / step;
                    let late = (whole * 7919 % 1000) * jitter / 1000;
                    let seen = Seen {
                        count: whole * step + offset + late,
                        before: at,
                        after: at,
                    };
                    count.see(seen).is_some()
                });
                assert_eq!(found, some, "{step} {offset} {jitter} {ms}");
                // Every 40 ms, it might as well be a computer that is busy.
                let why = if ms == 7 { Why::Steps } else { Why::Slow };
                assert!(
                    some || count.why == Some(why),
                    "{step} {ms}: {:?}",
                    count.why
                );
            }
        }
    }

    /// It is always at the same place then, or at one of two, as with a driver that counts whole
    /// periods. But that is not the driver's fault.
    #[test]
    fn a_computer_that_asks_too_seldom_is_busy() {
        for part in [1, 2] {
            let (mut count, start) = (Count::new(RATE, 65_536, PERIOD), Instant::now());
            for n in 0..1000 {
                let samples = n * u64::from(PERIOD) / part;
                let at = start + Duration::from_micros(samples * 8);
                let seen = Seen {
                    count: samples + 9,
                    before: at,
                    after: at,
                };
                assert_eq!(count.see(seen), None);
            }
            assert_eq!(count.why, Some(Why::Slow));
        }
    }

    fn status(state: &str, owner: &str, started: &str, count: &str) -> String {
        format!(
            "state: {state}\nowner_pid   : {owner}\ntrigger_time: {started}\n\
             tstamp      : 5.000000000\ndelay       : 7\navail       : 7\navail_max   : 9\n\
             -----\nhw_ptr      : {count}\nappl_ptr    : 3\n"
        )
    }

    #[test]
    fn only_a_sound_card_that_records_for_us_counts() {
        let good = status("RUNNING", "71", "4.000000001", "123");
        assert_eq!(position(&good, 71), Ok(("4.000000001".into(), 123)));
        assert_eq!(position(&good, 72), Err(Why::Another));
        assert_eq!(
            position(&status("XRUN", "71", "4.0", "1"), 71),
            Err(Why::Stopped)
        );
        for bad in [
            status("RUNNING", "", "4.0", "123"),
            status("RUNNING", "71", "4.0", "-1"),
            good.replace("trigger_time", "time"),
            good.replace("hw_ptr", "ptr"),
            "closed\n".into(),
            String::new(),
        ] {
            assert_eq!(position(&bad, 71), Err(Why::NoStatus), "{bad}");
        }
    }

    /// With the real clock. It is told why, after a while.
    #[test]
    fn nothing_is_measured_if_linux_does_not_say_all_of_it() {
        let both = "access: RW_INTERLEAVED\nrate: 48000 (48000/1)\nperiod_size: 4096\n\
                    buffer_size: 65536\n";
        let measured = |settings: &'static str, owner: u32, restarts: bool| {
            let start = Instant::now();
            let ask = move |name: &str| {
                let ms = start.elapsed().as_millis() as u64;
                match name {
                    "hw_params" if settings.is_empty() => Err(io::Error::other("gone")),
                    "hw_params" => Ok(settings.into()),
                    "status" if owner == 0 => Err(io::Error::other("gone")),
                    "status" => {
                        // Every 3 s, as after a gap.
                        let run = if restarts { ms / 3000 } else { 0 };
                        let count = (ms - run * 3000) * 125 + 1;
                        let (owner, run) = (owner.to_string(), run.to_string());
                        Ok(status("RUNNING", &owner, &run, &count.to_string()))
                    }
                    _ => panic!("{name}"),
                }
            };
            let mut meter = Meter::new(125_000, 71, Box::new(ask));
            meter.long = Duration::from_secs(8);
            while start.elapsed() < Duration::from_secs(9) {
                assert!(start.elapsed() > meter.long || meter.trouble().is_none());
                meter.look();
                std::thread::sleep(Duration::from_millis(20));
            }
            meter.trouble()
        };
        let sizes = Some(Why::NoSizes);
        std::thread::scope(|scope| {
            for (settings, owner, restarts, why) in [
                (both, 71, false, None),
                (both, 71, true, Some(Why::Anew)),
                (both, 72, false, Some(Why::Another)),
                (both, 0, false, Some(Why::NoStatus)),
                ("", 71, false, sizes),
                ("period_size: 4096\n", 71, false, sizes),
                ("buffer_size: 65536\n", 71, false, sizes),
            ] {
                scope.spawn(move || {
                    let told = measured(settings, owner, restarts);
                    assert_eq!(told, why.map(Why::text), "{settings}");
                });
            }
        });
    }
}

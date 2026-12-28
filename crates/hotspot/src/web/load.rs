//! Reads the load from /proc.

use crate::status::Load;
use std::{
    fs::read_to_string,
    time::{Duration, Instant},
};

const PERIOD: Duration = Duration::from_secs(1);
/// Nobody has asked for this long: an average since then would mislead.
const STALE: Duration = Duration::from_secs(10);

/// Processor time so far, in ticks. All processors together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticks {
    pub total: u64,
    pub idle: u64,
    pub own: u64,
}

#[derive(Default)]
pub struct Meter {
    last: Option<(Instant, Option<Ticks>)>,
    load: Load,
}

impl Meter {
    /// Reads at most once a second. The percentages need two readings.
    pub fn read(&mut self, now: Instant) -> &Load {
        let age = self.last.map(|(at, _)| now.saturating_duration_since(at));
        if age.is_some_and(|age| age < PERIOD) {
            return &self.load;
        }
        let file = |path| read_to_string(path).unwrap_or_default();
        let ticks = ticks(&file("/proc/stat"), &file("/proc/self/stat"));
        let before = self.last.and_then(|(_, ticks)| ticks);
        let (own, system) = match (before, ticks) {
            (Some(before), Some(ticks)) if age.is_some_and(|age| age < STALE) => {
                percent(before, ticks).unzip()
            }
            _ => (None, None),
        };
        self.load = Load {
            cpu_percent: own,
            system_percent: system,
            load1: load1(&file("/proc/loadavg")),
            mem_free_kb: mem_free_kb(&file("/proc/meminfo")),
        };
        self.last = Some((now, ticks));
        &self.load
    }
}

/// From /proc/stat and /proc/self/stat.
pub fn ticks(system: &str, own: &str) -> Option<Ticks> {
    let cpu = system.lines().next()?.strip_prefix("cpu ")?;
    // user nice system idle iowait irq softirq steal. Guests are in user.
    let cpu: Vec<u64> = cpu
        .split_ascii_whitespace()
        .take(8)
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    // The program's name comes second, and may contain anything.
    let mut own = own.rsplit_once(')')?.1.split_ascii_whitespace().skip(11);
    let mut next = || own.next()?.parse::<u64>().ok();
    Some(Ticks {
        total: cpu.iter().fold(0, |sum, n| sum.saturating_add(*n)),
        idle: cpu.get(3)?.saturating_add(*cpu.get(4)?),
        own: next()?.saturating_add(next()?),
    })
}

/// This process and everything, from 0 to 100.
pub fn percent(before: Ticks, now: Ticks) -> Option<(f32, f32)> {
    let total = now.total.checked_sub(before.total).filter(|&t| t > 0)?;
    let share = |ticks: u64| (ticks as f32 * 100.0 / total as f32).min(100.0);
    // The kernel's idle time may step back a little.
    let idle = now.idle.saturating_sub(before.idle).min(total);
    let own = share(now.own.saturating_sub(before.own));
    // The kernel measures a program exactly, but only looks what the processor does 100
    // times a second, and may miss much of what runs in step with that.
    Some((own, share(total - idle).max(own)))
}

pub fn load1(loadavg: &str) -> Option<f32> {
    let load: f32 = loadavg.split_ascii_whitespace().next()?.parse().ok()?;
    load.is_finite().then_some(load)
}

pub fn mem_free_kb(meminfo: &str) -> Option<u64> {
    let line = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))?;
    line.split_ascii_whitespace().next()?.parse().ok()
}

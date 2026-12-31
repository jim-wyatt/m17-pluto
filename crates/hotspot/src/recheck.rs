//! When to try something again that may go on failing for days.

use std::time::{Duration, Instant};

/// How long to wait at first.
pub(crate) const RECHECK: Duration = Duration::from_secs(300);
/// Each time it waits twice as long, but no longer than this.
pub(crate) const RECHECK_MOST: Duration = Duration::from_secs(3600);

pub(crate) struct Recheck {
    pub at: Instant,
    first: Duration,
    wait: Duration,
}

impl Recheck {
    /// The first wait begins now.
    pub fn new(now: Instant, first: Duration) -> Self {
        Recheck {
            at: now + first,
            first,
            wait: first,
        }
    }

    /// Something has changed.
    pub fn anew(&mut self, now: Instant) {
        *self = Self::new(now, self.first);
    }

    /// Something refuses. If that is a guard, which may change its mind all the time, this does
    /// not begin a new pause in the middle of one.
    pub fn refused(&mut self, now: Instant, by_guard: bool) {
        if !by_guard || now >= self.at {
            self.anew(now);
        }
    }

    /// After one that was due.
    pub fn again(&mut self, now: Instant) {
        self.wait = (self.wait * 2).min(RECHECK_MOST);
        self.at = now + self.wait;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_watchdog_that_stays_away_is_asked_less_and_less() {
        let mut now = Instant::now();
        let mut recheck = Recheck::new(now, RECHECK);
        let minutes = [5, 10, 20, 40, 60, 60].map(|minutes| {
            let wait = recheck.at - now;
            now = recheck.at;
            recheck.again(now);
            (wait.as_secs(), minutes * 60)
        });
        assert!(minutes.iter().all(|(got, want)| got == want), "{minutes:?}");
    }

    #[test]
    fn a_guard_that_changes_its_mind_begins_no_new_pause() {
        let start = Instant::now();
        let mut recheck = Recheck::new(start, RECHECK);
        let later = start + RECHECK / 2;
        recheck.refused(later, true);
        assert_eq!(recheck.at, start + RECHECK);
        recheck.refused(later, false);
        assert_eq!(recheck.at, later + RECHECK);
        recheck.refused(later + RECHECK, true);
        assert_eq!(recheck.at, later + 2 * RECHECK);
    }
}

//! The sign of life for a board with a transmit guard of its own, on a line named
//! `SX1255_TX_KEEPALIVE`. The guard switches the transmitter off when that line stands still,
//! whether high or low.
//!
//! The line changes only if the sound card has played more of the transmission's samples
//! since the last change, and only from the transmitter's thread, which makes them. So it
//! stands still if that thread hangs, the player does, or the chip gives no clock.
//!
//! It has never been tried with a board.

use crate::watchdog::field;
use std::{
    fs::read_to_string,
    io,
    path::PathBuf,
    thread::sleep,
    time::{Duration, Instant},
};

/// At least this long from one change to the next, however fast the samples are written. That
/// is one for each block of samples. The guard does not count what comes much sooner, so this
/// must never be less than 20 ms.
const PACE: Duration = Duration::from_millis(40);
/// How often to call `tend`, at least, while something is transmitted.
pub const TEND: Duration = Duration::from_millis(10);

/// Sets the line high, or low.
pub type Line = Box<dyn FnMut(bool) -> io::Result<()> + Send>;

/// Low until the first transmission, after each one, and after a drop.
pub struct Beat {
    /// It has to be low already.
    line: Line,
    /// What Linux tells about the transmitter's samples, see `hat::SOUND_OUT_STATUS`.
    status: PathBuf,
    high: bool,
    changed: Option<Instant>,
    /// The process that has the sound card.
    player: u32,
    /// How many samples had been played when it was last asked.
    played: Option<u64>,
}

impl Beat {
    pub fn new(line: Line, status: PathBuf) -> Self {
        Beat {
            line,
            status,
            high: false,
            changed: None,
            player: 0,
            played: None,
        }
    }

    /// Before the transmitter is switched on. Only what this process plays counts.
    pub fn begin(&mut self, player: u32) {
        self.player = player;
        self.played = self.count();
    }

    /// Changes the line if it is time to, and if there is a reason.
    pub fn tend(&mut self) -> io::Result<()> {
        if self.changed.is_some_and(|at| at.elapsed() < PACE) {
            return Ok(());
        }
        let Some(played) = self.count() else {
            return Ok(());
        };
        // `aplay` begins to count anew if the samples came too late.
        let before = self.played.replace(played);
        if before.is_some_and(|before| played > before) {
            self.set(!self.high)?;
        }
        Ok(())
    }

    /// Low again. The transmitter has to be off by now.
    pub fn rest(&mut self) -> io::Result<()> {
        self.played = None;
        if !self.high {
            return Ok(());
        }
        // This is a change, too.
        if let Some(at) = self.changed {
            sleep(PACE.saturating_sub(at.elapsed()));
        }
        self.set(false)
    }

    fn set(&mut self, high: bool) -> io::Result<()> {
        (self.line)(high)?;
        self.high = high;
        // Not before the change, or the next one could come too soon.
        self.changed = Some(Instant::now());
        Ok(())
    }

    /// How many samples the sound card has played, and not only got.
    fn count(&self) -> Option<u64> {
        let status = read_to_string(&self.status).ok()?;
        (field(&status, "owner_pid") == Some(self.player))
            .then(|| field(&status, "hw_ptr"))
            .flatten()
    }
}

impl Drop for Beat {
    fn drop(&mut self) {
        let _ = self.rest();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::{Arc, Mutex},
    };

    type Changes = Arc<Mutex<Vec<(Instant, bool)>>>;

    struct Bench {
        changes: Changes,
        status: PathBuf,
        beat: Beat,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let status =
                std::env::temp_dir().join(format!("m17-beat-{name}-{}", std::process::id()));
            let changes = Changes::default();
            let line = {
                let changes = changes.clone();
                move |high| {
                    changes.lock().unwrap().push((Instant::now(), high));
                    Ok(())
                }
            };
            let beat = Beat::new(Box::new(line), status.clone());
            Bench {
                changes,
                status,
                beat,
            }
        }

        /// As Linux has it.
        fn plays(&self, player: u32, given: u64, played: u64) {
            let text = format!(
                "state: RUNNING\nowner_pid   : {player}\ntrigger_time: 73.1\ndelay       : 9\n\
                 avail       : 1\navail_max   : 2\n-----\nhw_ptr      : {played}\n\
                 appl_ptr    : {given}\n"
            );
            fs::write(&self.status, text).unwrap();
        }

        /// Whether it changes now, if it may.
        fn changes(&mut self) -> bool {
            sleep(PACE);
            let before = self.changes.lock().unwrap().len();
            self.beat.tend().unwrap();
            self.changes.lock().unwrap().len() > before
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.status);
        }
    }

    #[test]
    fn only_samples_that_were_played_are_a_sign_of_life() {
        let mut b = Bench::new("life");
        b.beat.begin(7);
        assert!(!b.changes(), "nobody plays anything");
        b.plays(7, 1024, 0);
        assert!(!b.changes(), "nothing is known from before");
        b.plays(7, 9000, 0);
        assert!(!b.changes(), "given, but not played");
        b.plays(7, 9000, 1);
        assert!(b.changes());
        assert!(!b.changes(), "the same ones");
        b.plays(7, 9000, 5000);
        assert!(b.changes());
        // As after an underrun.
        b.plays(7, 1024, 10);
        assert!(!b.changes(), "fewer");
        b.plays(7, 1024, 11);
        assert!(b.changes(), "more than after the underrun");
        // A 32-bit kernel begins at 0 again.
        b.plays(7, 1 << 30, (1 << 30) - 1);
        assert!(b.changes());
        b.plays(7, 90, 0);
        assert!(!b.changes(), "fewer");
        b.plays(7, 90, 1);
        assert!(b.changes(), "more than after that");
        b.plays(8, 9000, 5000);
        assert!(!b.changes(), "somebody else's");
        fs::write(&b.status, "closed\n").unwrap();
        assert!(!b.changes(), "closed");
        fs::write(&b.status, "owner_pid: 7\nhw_ptr: -1\n").unwrap();
        assert!(!b.changes(), "no number");
        b.plays(7, 9000, 12);
        assert!(b.changes());
        let levels: Vec<_> = b.changes.lock().unwrap().iter().map(|c| c.1).collect();
        assert_eq!(levels, [true, false, true, false, true, false]);
    }

    #[test]
    fn it_never_changes_too_soon_and_ends_low() {
        let mut b = Bench::new("pace");
        for transmission in 0..2 {
            b.plays(7, 0, 0);
            b.beat.begin(7);
            let start = Instant::now();
            let mut played = 0;
            // Three changes, so that the line is high at the end.
            while b.changes.lock().unwrap().len() < 4 * transmission + 3 {
                assert!(start.elapsed() < Duration::from_secs(5));
                played += 1;
                b.plays(7, played, played);
                b.beat.tend().unwrap();
            }
            b.beat.rest().unwrap();
            b.beat.rest().unwrap();
        }
        let changes = b.changes.lock().unwrap().clone();
        assert_eq!(changes.len(), 8);
        for pair in changes.windows(2) {
            assert!(pair[1].0 - pair[0].0 >= PACE);
            assert_ne!(pair[1].1, pair[0].1);
        }
        assert!(!changes[7].1);
    }

    #[test]
    fn a_drop_leaves_it_low() {
        let b = Bench::new("drop");
        let mut beat = Beat::new(
            Box::new({
                let changes = b.changes.clone();
                move |high| {
                    changes.lock().unwrap().push((Instant::now(), high));
                    Ok(())
                }
            }),
            b.status.clone(),
        );
        b.plays(7, 9, 1);
        beat.begin(7);
        b.plays(7, 9, 2);
        beat.tend().unwrap();
        drop(beat);
        let levels: Vec<_> = b.changes.lock().unwrap().iter().map(|c| c.1).collect();
        assert_eq!(levels, [true, false]);
    }
}

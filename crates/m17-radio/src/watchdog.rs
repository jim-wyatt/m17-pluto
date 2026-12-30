//! Switches the SX1255's transmitter off when nobody looks after it. The program
//! `sx1255-watchdog` does nothing else.
//!
//! The hotspot switches it off itself, but cannot do that once it has been killed or
//! hangs. So this does, when the transmitter is on and
//!
//! - nobody has given Linux any samples for it for half a second, or
//! - it has been on for longer than the hotspot's limit of 180 s.
//!
//! It asks the chip and Linux, and never the hotspot. After each transmission the hotspot
//! leaves the transmitter's oscillator to it, to see that it still works. So it counts in
//! `MARK` each time. `device/tx-watchdog.sh` does the same for a Pluto.

use crate::sx1255::{Bus, MARK, MODE, TX_DRIVER, TX_GAIN, TX_PARTS};
use std::{io, time::Duration};

/// How often to look.
pub const PAUSE: Duration = Duration::from_millis(200);
const STALLED: Duration = Duration::from_millis(500);
/// Longer than the hotspot's own limit, which counts samples from later on.
const LIMIT: Duration = Duration::from_secs(185);

#[derive(Default)]
pub struct Watchdog {
    on: Option<On>,
}

struct On {
    since: Duration,
    /// When samples were last seen to come.
    moved: Duration,
    given: Option<u64>,
}

/// What it did, if that is worth telling.
#[derive(Debug, PartialEq)]
pub enum Act {
    /// Switched off after something went wrong, and what that was.
    Off(String),
    /// It could not switch off.
    Failed(String),
}

impl Watchdog {
    /// Call it every `PAUSE`. `now` is from any clock that only goes forward, and `given`
    /// from `given`.
    pub fn look<B: Bus>(&mut self, bus: &mut B, now: Duration, given: Option<u64>) -> Option<Act> {
        // A chip that does not answer may be transmitting.
        if bus.read(MODE).is_ok_and(|mode| mode & TX_PARTS == 0) {
            self.on = None;
            return None;
        }
        let on = self.on.get_or_insert(On {
            since: now,
            moved: now,
            given,
        });
        if on.given != given {
            (on.moved, on.given) = (now, given);
        }
        let why = if now.saturating_sub(on.moved) >= STALLED {
            "no samples"
        } else if now.saturating_sub(on.since) >= LIMIT {
            "on for too long"
        } else {
            return None;
        };
        // Whatever is on the next time is a new transmission.
        self.on = None;
        match switch_off(bus) {
            // The hotspot wanted to see it.
            Ok(true) => None,
            Ok(false) => Some(Act::Off(why.into())),
            Err(e) => Some(match reset(bus) {
                Ok(()) => Act::Off(format!("{why}, with a reset, as {e}")),
                Err(reset) => Act::Failed(format!("{why}, but {e}; {reset}")),
            }),
        }
    }
}

/// Returns whether nothing was on the air.
fn switch_off<B: Bus>(bus: &mut B) -> io::Result<bool> {
    let mode = bus.read(MODE)?;
    // The receiver goes on.
    let off = mode & 0x0F & !TX_PARTS;
    bus.write(MODE, &[off])?;
    if bus.read(MODE)? != off {
        return Err(io::Error::other("the SX1255 does not do what it is told"));
    }
    let gain = bus.read(TX_GAIN)?;
    bus.write(TX_GAIN, &[0])?;
    // Only now, so that it does not move a signal.
    let mark = bus.read(MARK)?;
    bus.write(MARK, &[mark.wrapping_add(1)])?;
    Ok(mode & TX_DRIVER == 0 && gain == 0)
}

/// Takes no SPI, but the pin, which only one program can have.
fn reset<B: Bus>(bus: &mut B) -> io::Result<()> {
    bus.reset(true)?;
    bus.sleep(Duration::from_millis(1));
    bus.reset(false)
}

/// How many samples programs have given Linux to play, from the text in
/// `hat::SOUND_OUT_STATUS`. `None` if nobody plays any. Without it nothing seems to move,
/// which is the safe way to be wrong.
pub fn given(status: &str) -> Option<u64> {
    let mut lines = status.lines().filter_map(|line| line.split_once(':'));
    let (_, count) = lines.find(|(name, _)| name.trim() == "appl_ptr")?;
    count.trim().parse().ok()
}

//! Switches the SX1255's transmitter off when nobody looks after it. The program
//! `sx1255-watchdog` does nothing else.
//!
//! The hotspot switches it off itself, but cannot do that once it has been killed or
//! hangs. So this does, when the transmitter is on and
//!
//! - a hotspot has given Linux no samples for it for half a second, or
//! - it has been on for longer than the hotspot's limit of 180 s.
//!
//! It asks the chip and Linux, and never the hotspot. After each transmission the hotspot
//! leaves the transmitter's oscillator to it, to see that it still works. So it counts in
//! `MARK` each time. `device/tx-watchdog.sh` does the same for a Pluto.

use crate::sx1255::{Bus, MARK, MODE, MODE_BITS, TX_DRIVER, TX_GAIN, TX_PARTS};
use std::{
    env, ffi::OsString, fs, io, os::unix::net::UnixDatagram, path::Path, thread, time::Duration,
};

/// How often to look.
pub const PAUSE: Duration = Duration::from_millis(200);
const STALLED: Duration = Duration::from_millis(500);
/// What the program that starts the player calls itself. The kernel cuts names off after 15
/// letters.
pub const HOTSPOT: &str = "hotspot";
/// Longer than the hotspot's own limit, which counts samples from later on.
const LIMIT: Duration = Duration::from_secs(185);
/// The same that comes sooner than this is nothing new.
const AGAIN: Duration = Duration::from_secs(5);
/// But if that goes on, it is told as often as this.
const STILL: Duration = Duration::from_secs(5 * 60);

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

/// What of that goes to the log. A chip without a supply may look as if it transmitted, and then
/// it is switched off again and again, for as long as that lasts.
#[derive(Default)]
pub struct Told {
    off: Option<Off>,
    failed: String,
}

struct Off {
    why: String,
    last: Duration,
    /// When there was a line for it, and how often it has happened since without one.
    told: Duration,
    untold: u32,
}

impl Told {
    /// A line, if there is something new to say. `now` is from the same clock as for `look`.
    pub fn line(&mut self, act: Act, now: Duration) -> Option<String> {
        match act {
            Act::Off(why) => {
                self.failed.clear();
                let untold = match &mut self.off {
                    Some(off)
                        if off.why == why && now < off.last + AGAIN && now < off.told + STILL =>
                    {
                        (off.last, off.untold) = (now, off.untold.saturating_add(1));
                        return None;
                    }
                    off => off.as_ref().map_or(0, |off| off.untold),
                };
                let text = match untold {
                    0 => format!("transmitter switched off: {why}"),
                    _ => format!(
                        "transmitter switched off: {why}; {} times since the last line",
                        untold.saturating_add(1)
                    ),
                };
                let (last, told) = (now, now);
                self.off = Some(Off {
                    why,
                    last,
                    told,
                    untold: 0,
                });
                Some(text)
            }
            // It goes on trying, but says so once.
            Act::Failed(why) => {
                let again = self.failed == why;
                self.failed.clone_from(&why);
                (!again).then(|| format!("cannot switch the transmitter off: {why}"))
            }
        }
    }
}

impl Watchdog {
    /// One time round the program's loop: `look`, and tell systemd.
    pub fn round<B: Bus>(
        &mut self,
        bus: &mut B,
        now: Duration,
        given: Option<u64>,
        alive: &Alive,
    ) -> Option<Act> {
        let act = self.look(bus, now, given);
        alive.tell();
        act
    }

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

/// Puts the chip in reset and leaves it there, which switches its transmitter off. `set` sets
/// the reset pin.
pub fn leave_in_reset(set: impl FnOnce(bool) -> io::Result<()>) -> io::Result<()> {
    set(true)?;
    // Ten times what the chip needs.
    thread::sleep(Duration::from_millis(1));
    Ok(())
}

/// Returns whether nothing was on the air.
fn switch_off<B: Bus>(bus: &mut B) -> io::Result<bool> {
    let mode = bus.read(MODE)?;
    // The receiver goes on.
    let off = mode & MODE_BITS & !TX_PARTS;
    bus.write(MODE, &[off])?;
    if bus.read(MODE)? & MODE_BITS != off {
        return Err(io::Error::other("the SX1255 does not do what it is told"));
    }
    let gain = bus.read(TX_GAIN)?;
    bus.write(TX_GAIN, &[0])?;
    // Only now, so that it does not move a signal. If this was held up, the hotspot may have
    // begun to transmit again.
    let mark = bus.read(MARK)?;
    if bus.read(MODE)? & TX_DRIVER == 0 {
        bus.write(MARK, &[mark.wrapping_add(1)])?;
    }
    Ok(mode & TX_DRIVER == 0 && gain == 0)
}

/// Takes no SPI, but the pin, which only one program can have.
fn reset<B: Bus>(bus: &mut B) -> io::Result<()> {
    bus.reset(true)?;
    bus.sleep(Duration::from_millis(1));
    bus.reset(false)
}

/// Takes that name, whatever the program's file is called. The hotspot does this before it
/// transmits.
pub fn introduce() -> io::Result<()> {
    fs::write("/proc/self/comm", HOTSPOT)
}

/// How many samples a hotspot has given Linux to play, from the text in
/// `hat::SOUND_OUT_STATUS`, and from `proc`, which is `/proc`. `None` if nobody plays any, or
/// somebody else does. Without it nothing seems to move, which is the safe way to be wrong.
///
/// The status names the process that has the sound card open. That is `aplay`, and its parent
/// is the hotspot. If that ends, Linux gives `aplay` another parent at once.
pub fn given(status: &str, proc: &Path) -> Option<u64> {
    let count = field(status, "appl_ptr")?;
    let player: u32 = field(status, "owner_pid")?;
    let player = fs::read_to_string(proc.join(format!("{player}/status"))).ok()?;
    let parent: u32 = field(&player, "PPid")?;
    let name = fs::read_to_string(proc.join(format!("{parent}/comm"))).ok()?;
    (name.trim_end() == HOTSPOT).then_some(count)
}

/// The number behind this name, in what Linux tells in /proc.
pub fn field<T: std::str::FromStr>(text: &str, name: &str) -> Option<T> {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let (_, value) = lines.find(|(n, _)| n.trim() == name)?;
    value.trim().parse().ok()
}

/// Tells systemd that the loop still goes round, sd_notify(3). It ends and restarts a
/// watchdog that does not, see `WatchdogSec` in `device/sx1255-watchdog.service`.
pub struct Alive {
    /// `None` if nobody wants to know.
    to: Option<(UnixDatagram, OsString)>,
}

impl Alive {
    pub fn from_env() -> Self {
        Self::to(env::var_os("NOTIFY_SOCKET"))
    }

    /// systemd's socket for the whole system is a file. Others are not told.
    pub fn to(socket: Option<OsString>) -> Self {
        let open = |path| {
            let from = UnixDatagram::unbound()?;
            // Whoever does not listen must not stop the watchdog.
            from.set_nonblocking(true)?;
            Ok::<_, io::Error>((from, path))
        };
        Alive {
            to: socket.and_then(|path| open(path).ok()),
        }
    }

    /// Call it each time round. If it fails, systemd restarts the watchdog.
    pub fn tell(&self) {
        if let Some((from, path)) = &self.to {
            let _ = from.send_to(b"WATCHDOG=1", path);
        }
    }
}

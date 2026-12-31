//! What a board's own transmit guard says about itself: a line of text at least every second on
//! a serial port, `radio.guard_port`. The hotspot only listens. The guard works without it.
//! Lines may come as fast as the port can carry them. Nothing here counts lines, only time and
//! what has changed, and nobody looks at `seq`.
//!
//! ```text
//! G1 seq=006 state=on why=none freq=BF78AB on=000 used=000 beat=alive helper=live cap=20 clock=32000000 build=00000000*34
//! ```
//!
//! After the `*` is the XOR of all characters before it. In the state `trip` it has switched the
//! transmitter off, and `why` is the reason. Otherwise `why` is what would speak against
//! transmitting now. `helper` is about the board's second sign of life. An older guard does not
//! have that word. All this has never been tried with a board.

use crate::recheck::{RECHECK, RECHECK_MOST};
use m17_radio::sx1255::CRYSTAL_HZ;
use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

/// Longer than any line. The one above has 119 characters.
const LONGEST: usize = 200;
/// After this long without a line there is a warning.
const LATE: Duration = Duration::from_secs(3);
/// After this long without one, nothing is transmitted.
const GONE: Duration = Duration::from_secs(10);
/// After this long the guard has noticed a transmission, and a line about the time before has
/// arrived: it sends at least one a second.
const NOTICED: Duration = Duration::from_secs(2);
/// So many transmissions in a row that it did not let out are too many.
const KEPT: u32 = 2;
/// So many of our own measurements in a row have to fit after the guard saw a wrong crystal. The
/// second one has begun after that.
const MEASURED: u32 = 2;

/// Why the guard keeps the transmitter off, or would.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Nothing,
    Heartbeat,
    Time,
    Budget,
    Frequency,
    Reset,
    Inhibit,
    Switch,
    Spi,
    Level,
    Clock,
    Supply,
    Stuck,
    Open,
    /// The same, and it was not the first time.
    OpenAgain,
    Crystal,
    Helper,
    /// The state itself is not known here.
    State,
    /// A word that is not known here.
    Other,
}

impl Why {
    fn from_word(word: &str) -> Self {
        match word {
            "none" => Why::Nothing,
            "heartbeat" => Why::Heartbeat,
            "time" => Why::Time,
            "budget" => Why::Budget,
            "freq" => Why::Frequency,
            "reset" => Why::Reset,
            "inhibit" => Why::Inhibit,
            "switch" => Why::Switch,
            "spi" => Why::Spi,
            "level" => Why::Level,
            "clock" => Why::Clock,
            "supply" => Why::Supply,
            "stuck" => Why::Stuck,
            "open" => Why::Open,
            "crystal" => Why::Crystal,
            "helper" => Why::Helper,
            _ => Why::Other,
        }
    }

    fn text(self) -> &'static str {
        match self {
            Why::Nothing => "no reason given",
            Why::Heartbeat => "no sign of life from the hotspot (heartbeat)",
            Why::Time => "one transmission was too long (time)",
            Why::Budget => "the transmitter was on too much lately (budget)",
            Why::Frequency => "the frequency is not an allowed one (freq)",
            Why::Reset => "the radio is in reset (reset)",
            Why::Inhibit => "something on the board forbids transmitting (inhibit)",
            Why::Switch => "transmitting is switched off on the board (switch)",
            Why::Spi => "it did not understand what was written to the radio (spi)",
            Why::Level => "the transmit level is above its limit, or it does not know it (level)",
            Why::Clock => "its own clock is not as it should be (clock)",
            Why::Supply => "the radio's supply is not as it should be (supply)",
            Why::Stuck => {
                "the transmitter did not go off, so the radio has no supply until the board is \
                 started again (stuck)"
            }
            Why::Open => "a connection is open (open)",
            Why::OpenAgain => {
                "a connection was open more than once since the hotspot started, so nothing is \
                 transmitted until it has been started again (open)"
            }
            Why::Crystal => {
                "the radio's crystal or its sample clock is not the right one (crystal)"
            }
            Why::Helper => "the board's second sign of life is missing (helper)",
            Why::State => "it is in a state that this program does not know",
            Why::Other => "a reason that this program does not know",
        }
    }

    /// Whether this is a reason not to begin. The frequency is not known to the guard before the
    /// first transmission, which writes it, and there can be no sign of life before one.
    fn refuses(self) -> bool {
        !matches!(self, Why::Nothing | Why::Frequency | Why::Heartbeat)
    }
}

/// What the guard says about the board's second sign of life. Only `why` says whether that speaks
/// against transmitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Helper {
    Idle,
    Seen,
    Miss,
    Live,
    /// A word that is not known here.
    Other,
}

impl Helper {
    fn from_word(word: &str) -> Self {
        match word {
            "idle" => Helper::Idle,
            "seen" => Helper::Seen,
            "miss" => Helper::Miss,
            "live" => Helper::Live,
            _ => Helper::Other,
        }
    }

    /// The guard's own word.
    pub fn text(self) -> &'static str {
        match self {
            Helper::Idle => "idle",
            Helper::Seen => "seen",
            Helper::Miss => "miss",
            Helper::Live => "live",
            Helper::Other => "a word that this program does not know",
        }
    }
}

/// What is used of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    /// It lets a transmission out.
    pub on: bool,
    /// It has switched the transmitter off, and waits.
    pub tripped: bool,
    /// The radio is in reset.
    pub reset: bool,
    /// `State` if it says that it does something that nobody here knows.
    pub why: Why,
    /// How long the transmitter was on, by its count of the last minutes.
    pub used: Duration,
    /// `None` from a guard that does not have the word.
    pub helper: Option<Helper>,
    /// Of the crystal that it takes the radio to have.
    pub clock_hz: u32,
}

impl Line {
    /// Without its end. `None` for whatever does not fit. Unknown fields do not matter.
    pub fn parse(line: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(line).ok()?;
        let (text, sum) = text.strip_suffix('\r').unwrap_or(text).rsplit_once('*')?;
        // `from_str_radix` would also take a sign.
        if sum.len() != 2 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        if u8::from_str_radix(sum, 16) != Ok(text.bytes().fold(0, |x, b| x ^ b)) {
            return None;
        }
        let (mut state, mut why, mut used, mut clock) = (None, None, None, None);
        let mut helper = None;
        for field in text.strip_prefix("G1 ")?.split(' ') {
            let (name, value) = field.split_once('=').unwrap_or((field, ""));
            let place = match name {
                "state" => &mut state,
                "why" => &mut why,
                "used" => &mut used,
                "clock" => &mut clock,
                "helper" => &mut helper,
                _ => continue,
            };
            // Nobody could tell which of two is right.
            if place.replace(value).is_some() {
                return None;
            }
        }
        let (state, mut why) = (state?, Why::from_word(why?));
        if !["ready", "on", "trip", "reset"].contains(&state) {
            why = Why::State;
        }
        Some(Line {
            on: state == "on",
            tripped: state == "trip",
            reset: state == "reset",
            why,
            used: Duration::from_secs(number(used?)?.into()),
            helper: helper.map(Helper::from_word),
            clock_hz: number(clock?)?,
        })
    }
}

/// Digits only.
fn number(text: &str) -> Option<u32> {
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| digits)
}

/// Finds the lines in what comes from the port, whatever that is.
#[derive(Default)]
pub struct Lines {
    kept: Vec<u8>,
    too_long: bool,
}

impl Lines {
    /// Calls `each` for those that fit.
    pub fn push(&mut self, bytes: &[u8], mut each: impl FnMut(Line)) {
        for &byte in bytes {
            if byte == b'\n' {
                if !self.too_long {
                    Line::parse(&self.kept).into_iter().for_each(&mut each);
                }
                self.kept.clear();
                self.too_long = false;
            } else if self.kept.len() < LONGEST {
                self.kept.push(byte);
            } else {
                self.too_long = true;
            }
        }
    }
}

/// What there is to tell. The same again is no news.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum News {
    /// All is well.
    Nothing,
    /// No line comes.
    Silence,
    Trouble {
        tripped: bool,
        why: Why,
        /// If it is not that of the radio.
        clock_hz: Option<u32>,
    },
    /// It did not let the last transmission out. `rests` if the next one has to wait for that.
    Kept { why: Why, rests: bool },
}

impl News {
    /// Whether only a pause is over, and the rest is as it was `before`.
    pub fn repeats(self, before: News) -> bool {
        matches!(self, News::Kept { why, rests: false } if before == News::Kept { why, rests: true })
    }
}

/// The latest line, for all who want to know it.
#[derive(Clone)]
pub struct TxGuard(Arc<Shared>);

struct Shared {
    port: String,
    since: Instant,
    heard: Mutex<Heard>,
}

#[derive(Default)]
struct Heard {
    last: Option<(Instant, Line)>,
    /// What is wrong with the port.
    fault: Option<String>,
    doubt: Option<Doubt>,
    /// How often a connection was open.
    opened: u32,
    kept: Option<Kept>,
}

/// The guard did not let the last transmissions out, or not to the end. That is over once it
/// has.
struct Kept {
    /// The last time.
    why: Why,
    count: u32,
    /// The end of the pause.
    until: Instant,
    /// How long the next one is.
    next: Duration,
}

/// The guard has seen a wrong crystal. It can say so only while the transmitter is on, so it is
/// not over when it stops. It is once our own measurement has fitted again, and if that happens
/// again and again, only after a pause.
struct Doubt {
    /// The end of the pause.
    until: Instant,
    /// How long the next one is.
    next: Duration,
    /// Measurements in a row that fitted since.
    fitted: u32,
}

impl Heard {
    fn doubted(&self, now: Instant) -> bool {
        let doubt = self.doubt.as_ref();
        doubt.is_some_and(|doubt| now < doubt.until || doubt.fitted < MEASURED)
    }
}

impl Shared {
    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl TxGuard {
    /// Nobody listens to the port yet.
    pub fn new(port: &str, now: Instant) -> Self {
        TxGuard(Arc::new(Shared {
            port: port.into(),
            since: now,
            heard: Mutex::default(),
        }))
    }

    /// Never waits. A thread listens for as long as anybody has this, and tries again if the
    /// port fails.
    pub fn open(port: &str) -> Self {
        let guard = Self::new(port, Instant::now());
        port::spawn(&guard);
        guard
    }

    /// A line of the guard has come.
    pub fn hear(&self, now: Instant, line: Line) {
        let mut heard = self.0.heard();
        let before = heard.last.replace((now, line));
        heard.fault = None;
        let opened = |line: Line| line.tripped && line.why == Why::Open;
        if opened(line) && !before.is_some_and(|(_, before)| opened(before)) {
            heard.opened += 1;
        }
        if line.why == Why::Crystal {
            let again = heard.doubt.is_some() && !heard.doubted(now);
            let doubt = heard.doubt.get_or_insert(Doubt {
                until: now,
                next: RECHECK,
                fitted: 0,
            });
            if again && now >= doubt.until + RECHECK_MOST {
                // After so long this is the first time again.
                (doubt.until, doubt.next) = (now, RECHECK);
            } else if again {
                doubt.until = now + doubt.next;
                doubt.next = (doubt.next * 2).min(RECHECK_MOST);
            }
            doubt.fitted = 0;
        }
    }

    /// The sample rate of the radio has been measured, which goes on all the time. Whether it
    /// fits.
    pub fn measured(&self, fits: bool) {
        if let Some(doubt) = &mut self.0.heard().doubt {
            doubt.fitted = if fits {
                doubt.fitted.saturating_add(1)
            } else {
                0
            };
        }
    }

    fn line(&self) -> Option<Line> {
        self.0.heard().last.map(|(_, line)| line)
    }

    /// Since the last line, or since the start.
    fn silent(&self, now: Instant) -> Duration {
        let last = self.0.heard().last;
        now.saturating_duration_since(last.map_or(self.0.since, |(at, _)| at))
    }

    fn why(&self) -> Why {
        self.line().map_or(Why::Nothing, |line| line.why)
    }

    /// Whether writing the registers of the radio anew may help: the guard has not understood
    /// one, or it waits after a trip until the transmitter is switched off by a write.
    pub fn wants_a_write(&self) -> bool {
        let line = self.line();
        line.is_some_and(|line| line.tripped || matches!(line.why, Why::Spi | Why::Level))
    }

    /// The radio has no supply, and nothing but a start of the board changes that. Not if the
    /// guard has gone: whether the hotspot receives must not depend on it.
    pub fn stuck(&self, now: Instant) -> bool {
        self.why() == Why::Stuck && self.silent(now) < GONE
    }

    /// When it last said how long the transmitter was on lately, and how long that was.
    pub fn used(&self) -> Option<(Instant, Duration)> {
        self.0.heard().last.map(|(at, line)| (at, line.used))
    }

    pub fn news(&self, now: Instant) -> News {
        if self.silent(now) > LATE {
            return News::Silence;
        }
        let news = self.trouble(now);
        let heard = self.0.heard();
        let on = heard.last.is_some_and(|(_, line)| line.on);
        match &heard.kept {
            Some(kept) if news == News::Nothing && !on => News::Kept {
                why: kept.why,
                rests: now < kept.until,
            },
            _ => news,
        }
    }

    /// By the latest line, however old that is.
    fn trouble(&self, now: Instant) -> News {
        let heard = self.0.heard();
        let Some((_, line)) = heard.last else {
            return News::Nothing;
        };
        let clock_hz = Some(line.clock_hz).filter(|hz| *hz != CRYSTAL_HZ);
        let why = if line.tripped && line.why == Why::Open && heard.opened > 1 {
            Why::OpenAgain
        } else if line.tripped || line.why.refuses() {
            line.why
        } else if line.reset {
            Why::Reset
        } else if heard.opened > 1 {
            Why::OpenAgain
        } else if heard.doubted(now) {
            Why::Crystal
        } else {
            Why::Nothing
        };
        if !line.tripped && why == Why::Nothing && clock_hz.is_none() {
            return News::Nothing;
        }
        News::Trouble {
            tripped: line.tripped,
            why,
            clock_hz,
        }
    }

    /// In words. `None` if all is well.
    pub fn tell(&self, news: News) -> Option<String> {
        let (tripped, why, clock_hz) = match news {
            News::Nothing => return None,
            News::Silence => {
                let fault = self.0.heard().fault.clone();
                return Some(format!(
                    "nothing comes from it on {}{}",
                    self.0.port,
                    fault.map_or(String::new(), |why| format!(": {why}"))
                ));
            }
            News::Trouble {
                tripped,
                why,
                clock_hz,
            } => (tripped, why, clock_hz),
            News::Kept { why, rests: false } => return Some(kept(why)),
            News::Kept { why, rests: true } => {
                return Some(format!(
                    "{}. That was not the first time, so the next one has to wait",
                    kept(why)
                ));
            }
        };
        let mut parts = Vec::new();
        if tripped {
            parts.push(format!("it switched the transmitter off: {}", why.text()));
        } else if why != Why::Nothing {
            parts.push(why.text().into());
        }
        if let Some(hz) = clock_hz {
            parts.push(format!(
                "it expects a crystal of {} MHz, and the hotspot one of {}",
                f64::from(hz) / 1e6,
                f64::from(CRYSTAL_HZ) / 1e6
            ));
        }
        Some(parts.join("; "))
    }

    /// Why a transmission has to end. When the lines stop it goes on, as the guard acts by
    /// itself.
    pub fn forbids(&self, now: Instant) -> Option<String> {
        let text = self.tell(self.trouble(now))?;
        Some(format!("the board's transmit guard: {text}"))
    }

    /// Why a transmission that began then has to end now although nothing `forbids` it: it is not
    /// let out. If the reason went away, the guard would let the rest out. Without a line since
    /// it goes on.
    pub fn keeps(&self, began: Instant, now: Instant) -> Option<String> {
        let mut heard = self.0.heard();
        let (at, line) = heard.last?;
        if line.on || at < began + NOTICED {
            return None;
        }
        let kept_back = heard.kept.get_or_insert(Kept {
            why: line.why,
            count: 0,
            until: now,
            next: RECHECK,
        });
        (kept_back.why, kept_back.count) = (line.why, kept_back.count.saturating_add(1));
        if kept_back.count >= KEPT {
            kept_back.until = now + kept_back.next;
            kept_back.next = (kept_back.next * 2).min(RECHECK_MOST);
        }
        Some(format!("the board's transmit guard: {}", kept(line.why)))
    }

    /// A transmission that began then has ended by itself, and the transmitter is still on. If the
    /// guard lets it out, those that it kept back are forgotten. Not before: it may let each out
    /// for a while.
    pub fn ended(&self, began: Instant) {
        let mut heard = self.0.heard();
        if heard.last.is_some_and(|(at, line)| line.on && at >= began) {
            heard.kept = None;
        }
    }

    /// Why none may begin.
    pub fn refusal(&self, now: Instant) -> Option<String> {
        let ever = self.line().is_some();
        if ever && self.silent(now) < GONE {
            let rests = || {
                let heard = self.0.heard();
                let why = heard.kept.as_ref().filter(|kept| now < kept.until)?.why;
                drop(heard);
                let text = self.tell(News::Kept { why, rests: true })?;
                Some(format!("the board's transmit guard: {text}"))
            };
            return self.forbids(now).or_else(rests);
        }
        Some(format!(
            "nothing comes from the board's transmit guard on {}{}",
            self.0.port,
            if ever { " any more" } else { " yet" }
        ))
    }
}

fn kept(why: Why) -> String {
    match why {
        Why::Nothing => "it has not noticed the transmission".into(),
        why => format!("it did not let the transmission out: {}", why.text()),
    }
}

/// For a program that wants to see all that comes.
pub use port::open as open_port;

/// The serial port, 115200 8N1. It is only read.
mod port {
    use super::{Lines, Shared, TxGuard};
    use nix::{
        libc::{O_NOCTTY, O_NONBLOCK},
        sys::termios::{
            BaudRate, ControlFlags, InputFlags, SetArg::TCSANOW, cfmakeraw, cfsetspeed, tcgetattr,
            tcsetattr,
        },
    };
    use std::{
        fs::{File, OpenOptions},
        io::{self, Read},
        os::unix::fs::OpenOptionsExt,
        sync::{Arc, Weak},
        thread,
        time::{Duration, Instant},
    };

    /// How often to read. That is up to 300 bytes.
    const PAUSE: Duration = Duration::from_millis(25);
    /// Before the port is opened again.
    const RETRY: Duration = Duration::from_secs(5);

    pub(super) fn spawn(guard: &TxGuard) {
        let shared = Arc::downgrade(&guard.0);
        thread::spawn(move || {
            while let Some(guard) = shared.upgrade() {
                let port = guard.port.clone();
                drop(guard);
                if let Err(e) = listen(&port, &shared)
                    && let Some(guard) = shared.upgrade()
                {
                    guard.heard().fault = Some(e.to_string());
                }
                thread::sleep(RETRY);
            }
        });
    }

    /// Until nobody wants to know, or the port fails.
    fn listen(port: &str, shared: &Weak<Shared>) -> io::Result<()> {
        let mut port = open(port)?;
        let (mut lines, mut buffer) = (Lines::default(), [0; 1024]);
        loop {
            let count = match port.read(&mut buffer) {
                Ok(0) => return Err(io::Error::other("the port has gone")),
                Ok(count) => count,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => 0,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => 0,
                Err(e) => return Err(e),
            };
            let Some(shared) = shared.upgrade() else {
                return Ok(());
            };
            let guard = TxGuard(shared);
            lines.push(&buffer[..count], |line| guard.hear(Instant::now(), line));
            drop(guard);
            thread::sleep(PAUSE);
        }
    }

    /// Does not wait for a partner, and leaves nothing on that would answer: neither an echo
    /// nor flow control.
    pub fn open(port: &str) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOCTTY | O_NONBLOCK)
            .open(port)?;
        let mut settings = tcgetattr(&file)?;
        // 8 bits, no parity, no echo.
        cfmakeraw(&mut settings);
        (settings.input_flags).remove(InputFlags::IXOFF | InputFlags::IXANY);
        (settings.control_flags).remove(ControlFlags::CSTOPB | ControlFlags::CRTSCTS);
        (settings.control_flags).insert(ControlFlags::CLOCAL | ControlFlags::CREAD);
        cfsetspeed(&mut settings, BaudRate::B115200)?;
        tcsetattr(&file, TCSANOW, &settings)?;
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HZ: u32 = 32_000_000;
    const S: Duration = Duration::from_secs(1);

    /// With the right sum.
    fn whole(text: &str) -> String {
        format!("{text}*{:02X}", text.bytes().fold(0, |x, b| x ^ b))
    }

    fn line(state: &str, why: &str, used: &str, clock: &str) -> String {
        whole(&format!(
            "G1 seq=001 state={state} why={why} freq=BF78AB on=000 used={used} beat=alive cap=20 \
             clock={clock} build=00000000"
        ))
    }

    /// What it says, with nothing else wrong.
    fn say(guard: &TxGuard, now: Instant, state: &str, why: &str) {
        guard.hear(now, parse(&line(state, why, "0", "32000000")).unwrap());
    }

    fn parse(text: &str) -> Option<Line> {
        Line::parse(text.as_bytes())
    }

    #[test]
    fn a_line_says_what_the_guard_does() {
        // Its sum was made with another program.
        let example = "G1 seq=006 state=on why=none freq=BF78AB on=000 used=000 beat=alive \
                       helper=live cap=20 clock=32000000 build=00000000*34";
        // From one that is older.
        let older = "G1 seq=006 state=on why=none freq=BF78AB on=000 used=000 beat=alive \
                     cap=20 clock=32000000 build=00000000*39";
        let well = Line {
            on: true,
            tripped: false,
            reset: false,
            why: Why::Nothing,
            used: Duration::ZERO,
            helper: Some(Helper::Live),
            clock_hz: HZ,
        };
        assert_eq!(parse(example), Some(well));
        assert_eq!(parse(&format!("{example}\r")), Some(well));
        let well = Line {
            helper: None,
            ..well
        };
        assert_eq!(parse(older), Some(well));
        let tripped = Line {
            on: false,
            tripped: true,
            reset: false,
            why: Why::Heartbeat,
            used: 719 * S,
            helper: None,
            clock_hz: 36_864_000,
        };
        assert_eq!(
            parse(&line("trip", "heartbeat", "719", "36864000")),
            Some(tripped)
        );
        // In another order, with fields from the future, and without those nobody needs.
        let other = whole("G1 clock=32000000 new=1 used=0 = word why=none  state=reset");
        assert_eq!(
            parse(&other),
            Some(Line {
                on: false,
                reset: true,
                ..well
            })
        );
        let other = parse(&line("ready", "moon", "0", "32000000")).unwrap();
        assert_eq!(other.why, Why::Other);
    }

    /// Whatever it says there, only the reason counts, and a line with a new word is still a line.
    #[test]
    fn the_second_sign_of_life_is_read_but_only_the_reason_refuses() {
        let now = Instant::now();
        for (word, helper) in [
            ("idle", Helper::Idle),
            ("seen", Helper::Seen),
            ("miss", Helper::Miss),
            ("live", Helper::Live),
            ("moon", Helper::Other),
            ("", Helper::Other),
        ] {
            for why in ["none", "helper", "switch"] {
                let text = line("ready", why, "0", "32000000");
                let (text, _) = text.split_once('*').unwrap();
                let new = format!("beat=alive helper={word} ");
                let text = whole(&text.replace("beat=alive ", &new));
                let said = parse(&text).unwrap();
                assert_eq!(said.helper, Some(helper));
                let known = helper != Helper::Other;
                assert_eq!(helper.text() == word, known);
                let guard = TxGuard::new("/dev/ttyS9", now);
                guard.hear(now, said);
                assert_eq!(guard.refusal(now).is_some(), why != "none", "{word} {why}");
            }
        }
        let guard = TxGuard::new("/dev/ttyS9", now);
        say(&guard, now, "trip", "helper");
        let text = "the board's transmit guard: it switched the transmitter off: the board's second \
                    sign of life is missing (helper)";
        assert_eq!(guard.forbids(now).unwrap(), text);
    }

    #[test]
    fn what_does_not_fit_is_no_line() {
        let good = line("ready", "none", "5", "32000000");
        assert!(parse(&good).is_some());
        // Any one character that is another.
        for at in 0..good.len() {
            for flip in [1, 2, 4, 8, 16, 64, 128] {
                let mut bad = good.clone().into_bytes();
                bad[at] ^= flip;
                let same = bad.eq_ignore_ascii_case(good.as_bytes());
                assert!(same || Line::parse(&bad).is_none(), "{at} {flip}");
            }
            assert_eq!(parse(&good[..at]), None);
            assert_eq!(parse(&good[at + 1..]), None);
        }
        let (text, sum) = good.split_once('*').unwrap();
        // One with a sum below 16.
        let mut any = ('0'..='~').map(|c| whole(&format!("{text} x={c}")));
        let low = any.find(|line| line.contains("*0")).unwrap();
        assert!(parse(&low).is_some());
        for bad in [
            String::new(),
            "*".into(),
            "*00".into(),
            text.into(),
            format!("{text}*"),
            format!("{text}*0{sum}"),
            format!("{text}*{sum} "),
            // It would be the right number.
            low.replace("*0", "*+"),
            whole(&text.replace("G1", "G2")),
            whole(&text.replace("state=ready ", "")),
            whole(&text.replace("why=none ", "")),
            whole(&text.replace("used=5 ", "")),
            whole(&text.replace("clock=32000000 ", "")),
            whole(&text.replace("used=5", "used=")),
            whole(&text.replace("used=5", "used=+5")),
            whole(&text.replace("used=5", "used=-5")),
            whole(&text.replace("used=5", "used=4294967296")),
            whole(&format!("{text} state=ready")),
            whole(&format!("{text} used=0")),
            whole(&format!("{text} helper=live helper=live")),
        ] {
            assert_eq!(parse(&bad), None, "{bad:?}");
        }
        assert_eq!(Line::parse(&[0xFF; 90]), None);
    }

    #[test]
    fn lines_are_found_in_whatever_comes() {
        let good = line("ready", "none", "5", "32000000");
        // The end of one, garbage, one too long for anybody, and one that would be right but
        // for its length.
        let long = whole(&format!(
            "{} x={}",
            good.split('*').next().unwrap(),
            "y".repeat(200)
        ));
        let mut bytes = format!("{}\n\n\r\n", &good[40..]).into_bytes();
        bytes.extend([0xFF, 0, b'*', b'\n']);
        bytes.extend(vec![b'z'; 100_000]);
        bytes.extend(format!("{good}\n{long}\n{good}\r\n{good}").bytes());
        for size in [1, 7, 1000, bytes.len()] {
            let (mut lines, mut count) = (Lines::default(), 0);
            for part in bytes.chunks(size) {
                lines.push(part, |_| count += 1);
                assert!(lines.kept.len() <= LONGEST && lines.kept.capacity() <= 2 * LONGEST);
            }
            // The first is the end of the long one, and the last has not ended.
            assert_eq!(count, 1, "{size}");
            lines.push(b"\n", |_| count += 1);
            assert_eq!(count, 2);
        }
    }

    /// Each word, and what comes of it.
    #[test]
    fn every_reason_to_be_off_refuses_and_is_told() {
        let now = Instant::now();
        let mut texts = Vec::new();
        for why in [
            "none",
            "heartbeat",
            "freq",
            "time",
            "budget",
            "reset",
            "inhibit",
            "switch",
            "spi",
            "level",
            "clock",
            "supply",
            "stuck",
            "open",
            "crystal",
            "helper",
            "unheard-of",
        ] {
            for state in ["ready", "on", "reset", "trip"] {
                let guard = TxGuard::new("/dev/ttyS9", now);
                say(&guard, now, state, why);
                // Each is as it should be before a transmission.
                let well = ["none", "heartbeat", "freq"].contains(&why);
                let refuses = !well || ["trip", "reset"].contains(&state);
                let text = guard.tell(guard.news(now));
                assert_eq!(text.is_some(), refuses, "{state} {why}");
                assert_eq!(guard.refusal(now), guard.forbids(now));
                assert_eq!(guard.stuck(now), why == "stuck");
                let writes = state == "trip" || ["spi", "level"].contains(&why);
                assert_eq!(guard.wants_a_write(), writes);
                let Some(text) = text else {
                    assert_eq!(guard.refusal(now), None);
                    continue;
                };
                let refusal = guard.refusal(now).unwrap();
                assert_eq!(refusal, format!("the board's transmit guard: {text}"));
                if state == "reset" && well {
                    assert_eq!(text, "the radio is in reset (reset)");
                }
                if state == "trip" {
                    let start = "it switched the transmitter off: ";
                    texts.push(text.strip_prefix(start).unwrap().to_owned());
                }
            }
        }
        assert!(!texts.iter().any(|t| t.contains("unheard")));
        let count = texts.len();
        texts.sort();
        texts.dedup();
        assert_eq!((texts.len(), count), (17, 17));
        assert!(texts.contains(&"transmitting is switched off on the board (switch)".into()));
    }

    /// Those that say what is so now are over when it says so.
    #[test]
    fn a_reason_that_is_gone_refuses_no_more() {
        let now = Instant::now();
        let guard = TxGuard::new("/dev/ttyS9", now);
        for why in ["switch", "inhibit", "spi", "level", "supply", "budget"] {
            say(&guard, now, "ready", why);
            assert!(guard.refusal(now).is_some());
            say(&guard, now, "ready", "none");
            assert_eq!((guard.refusal(now), guard.news(now)), (None, News::Nothing));
        }
    }

    #[test]
    fn another_crystal_refuses() {
        let now = Instant::now();
        let guard = TxGuard::new("/dev/ttyS9", now);
        let other = |state, why| {
            let line = parse(&line(state, why, "0", "36864000")).unwrap();
            guard.hear(now, line);
            guard.tell(guard.news(now)).unwrap()
        };
        let text = "it expects a crystal of 36.864 MHz, and the hotspot one of 32";
        assert_eq!(other("ready", "none"), text);
        assert!(guard.refusal(now).unwrap().ends_with(text));
        let told = other("trip", "clock");
        assert!(told.ends_with(&format!("(clock); {text}")), "{told}");
    }

    #[test]
    fn a_silent_guard_warns_after_3_s_and_refuses_after_10() {
        let start = Instant::now();
        let guard = TxGuard::new("/dev/ttyS9", start);
        // Nothing at all yet.
        assert_eq!(guard.news(start + 3 * S), News::Nothing);
        assert_eq!(guard.news(start + 3 * S + S / 10), News::Silence);
        let never = "nothing comes from the board's transmit guard on /dev/ttyS9 yet";
        assert_eq!(guard.refusal(start).unwrap(), never);
        assert_eq!(guard.forbids(start), None);
        let heard = start + 5 * S;
        let well = parse(&line("ready", "none", "7", "32000000")).unwrap();
        guard.hear(heard, well);
        assert_eq!(
            (guard.news(heard), guard.refusal(heard)),
            (News::Nothing, None)
        );
        assert_eq!(guard.news(heard + 4 * S), News::Silence);
        assert_eq!(guard.refusal(heard + 10 * S - S / 100), None);
        let gone = heard + 10 * S;
        let refusal = guard.refusal(gone).unwrap();
        assert!(refusal.ends_with("ttyS9 any more"), "{refusal}");
        // One that is on the air already goes on, and its count stays.
        assert_eq!(
            (guard.forbids(gone), guard.used()),
            (None, Some((heard, 7 * S)))
        );
        // So does the last trouble.
        say(&guard, heard, "trip", "stuck");
        assert!(guard.stuck(heard + 9 * S) && guard.forbids(gone).is_some());
        // But then the radio is tried again, only to receive.
        assert!(!guard.stuck(gone) && guard.refusal(gone).is_some());
    }

    /// It can say so only while the transmitter is on. So it counts until our own measurement
    /// has fitted twice, and each time after that there is a pause, too.
    #[test]
    fn a_guard_that_saw_a_wrong_crystal_refuses_until_it_was_measured_again() {
        let start = Instant::now();
        let guard = TxGuard::new("/dev/ttyS9", start);
        let refused = |now| {
            say(&guard, now, "ready", "none");
            let refusal = guard.refusal(now);
            assert!(refusal.iter().all(|why| why.ends_with("(crystal)")));
            assert_eq!(guard.news(now) == News::Nothing, refusal.is_none());
            refusal.is_some()
        };
        // What was measured before proves nothing.
        guard.measured(true);
        guard.measured(true);
        let mut now = start;
        for minutes in [0, 5, 10, 20, 40, 60, 60] {
            assert!(!refused(now));
            say(&guard, now, "on", "crystal");
            assert!(guard.forbids(now).unwrap().ends_with("(crystal)"));
            // The reason of a trip stays for a while. That is no other time.
            say(&guard, now + S, "trip", "crystal");
            guard.measured(true);
            say(&guard, now + 2 * S, "trip", "crystal");
            guard.measured(true);
            let before = now + minutes * 60 * S;
            now = before.max(now + 3 * S);
            assert!(refused(now));
            // One that does not fit in between.
            for fits in [false, true] {
                guard.measured(fits);
                assert!(refused(now));
            }
            guard.measured(true);
            assert!(!refused(now), "{minutes}");
            if minutes > 0 {
                assert!(refused(now - S), "{minutes}");
            }
        }
        // After an hour without it, it is the first time again.
        now += 3600 * S;
        say(&guard, now, "ready", "crystal");
        guard.measured(true);
        guard.measured(true);
        assert!(!refused(now));
    }

    #[test]
    fn a_transmission_that_is_not_let_out_has_to_end() {
        let start = Instant::now();
        let guard = TxGuard::new("/dev/ttyS9", start);
        assert_eq!(guard.keeps(start, start), None);
        let began = start + 10 * S;
        for (why, text) in [
            ("none", "it has not noticed the transmission"),
            (
                "freq",
                "it did not let the transmission out: the frequency is not an allowed one (freq)",
            ),
        ] {
            // From before, and from a guard that has not noticed yet. No others means no answer.
            for at in [began - S, began, began + 2 * S - S / 100] {
                say(&guard, at, "ready", why);
                assert_eq!(guard.keeps(began, at), None);
                assert_eq!(guard.news(at), News::Nothing);
            }
            let at = began + 2 * S;
            say(&guard, at, "on", "none");
            assert_eq!(guard.keeps(began, at), None);
            // Also if it was let out for a while.
            say(&guard, at, "ready", why);
            let end = guard.keeps(began, at).unwrap();
            assert_eq!(end, format!("the board's transmit guard: {text}"));
            assert_eq!(guard.tell(guard.news(at)).unwrap(), text);
            // The next one is tried.
            assert_eq!((guard.forbids(at), guard.refusal(at)), (None, None));
            // Whatever holds it back now comes first.
            say(&guard, at, "ready", "switch");
            assert!(guard.tell(guard.news(at)).unwrap().contains("(switch)"));
            say(&guard, at, "ready", "none");
            assert_eq!(guard.tell(guard.news(at)).unwrap(), text);
            assert_eq!(guard.news(at + 4 * S), News::Silence);
            say(&guard, at, "on", "none");
            assert_eq!(guard.news(at), News::Nothing);
            guard.ended(began);
        }
    }

    /// Each time the transmitter would be on for 2 s for nothing.
    #[test]
    fn a_guard_that_lets_nothing_out_gets_fewer_and_fewer_tries() {
        let mut now = Instant::now();
        let guard = TxGuard::new("/dev/ttyS9", now);
        let tried = |now, why| {
            say(&guard, now, "ready", why);
            guard.keeps(now - 3 * S, now).unwrap();
        };
        for _ in 0..2 {
            tried(now, "none");
            assert_eq!(guard.refusal(now), None);
            for (minutes, why) in [(5, "freq"), (10, "none"), (20, "freq"), (40, "none")]
                .into_iter()
                .chain([(60, "none"); 3])
            {
                // What it says now is all well.
                tried(now, why);
                let before = now + minutes * 60 * S - S;
                for at in [now, before] {
                    say(&guard, at, "ready", "none");
                    let refusal = guard.refusal(at).unwrap();
                    assert!(
                        refusal.ends_with("so the next one has to wait"),
                        "{refusal}"
                    );
                    assert_eq!(refusal.contains("(freq)"), why == "freq");
                    let told = guard.tell(guard.news(at)).unwrap();
                    assert_eq!(refusal, format!("the board's transmit guard: {told}"));
                    // That is no reason to end one.
                    assert_eq!(guard.forbids(at), None);
                }
                now = before + S;
                say(&guard, now, "ready", "none");
                assert_eq!(guard.refusal(now), None, "{minutes}");
                assert!(guard.tell(guard.news(now)).is_some());
            }
            // It lets one out for a while, or one that has ended before it said so.
            say(&guard, now, "on", "none");
            assert_eq!(guard.news(now), News::Nothing);
            guard.ended(now + S);
            tried(now, "none");
            guard.ended(now);
            assert!(guard.refusal(now).is_some());
            // And one to the end.
            say(&guard, now, "on", "none");
            assert!(guard.refusal(now).is_some());
            guard.ended(now);
            say(&guard, now, "ready", "none");
            assert_eq!((guard.refusal(now), guard.news(now)), (None, News::Nothing));
        }
    }

    /// From a guard that is newer than this program.
    #[test]
    fn a_state_that_nobody_knows_refuses_and_says_so() {
        let now = Instant::now();
        let guard = TxGuard::new("/dev/ttyS9", now);
        for why in ["none", "freq"] {
            say(&guard, now, "resting", why);
            let text = "the board's transmit guard: it is in a state that this program does not \
                        know";
            assert_eq!(guard.refusal(now).unwrap(), text);
            assert_eq!(guard.forbids(now).unwrap(), text);
        }
        say(&guard, now, "ready", "none");
        assert_eq!(guard.refusal(now), None);
    }

    #[test]
    fn a_connection_that_is_open_twice_refuses_until_a_restart() {
        let now = Instant::now();
        let guard = TxGuard::new("/dev/ttyS9", now);
        for _ in 0..10 {
            say(&guard, now, "trip", "open");
        }
        assert!(guard.refusal(now).unwrap().ends_with("is open (open)"));
        say(&guard, now, "ready", "none");
        assert_eq!(guard.refusal(now), None);
        for state in ["trip", "ready", "on"] {
            say(
                &guard,
                now,
                state,
                if state == "trip" { "open" } else { "none" },
            );
            let refusal = guard.refusal(now).unwrap();
            assert!(refusal.contains("since the hotspot started"), "{refusal}");
            assert!(guard.tell(guard.news(now)).is_some());
        }
        guard.measured(true);
        guard.measured(true);
        assert!(guard.refusal(now + 7200 * S).is_some());
    }

    /// One a second, or four, ten or a hundred: what follows from them is the same. All the rules go
    /// by time, or by what has changed.
    #[test]
    fn a_guard_that_reports_more_often_gets_the_same_answers() {
        // From this second on it says that.
        let says = [
            (0, "ready", "freq"),
            (10, "on", "none"),
            (20, "trip", "heartbeat"),
            (30, "ready", "none"),
            // Two that it keeps back, one for a while only.
            (40, "ready", "freq"),
            (50, "on", "none"),
            (54, "ready", "none"),
            // The pause of 5 minutes, and one that goes out.
            (370, "on", "none"),
            (380, "ready", "none"),
            // A wrong crystal, twice.
            (390, "on", "crystal"),
            (391, "trip", "crystal"),
            (400, "ready", "none"),
            (430, "on", "crystal"),
            (431, "ready", "none"),
            // A connection that is open, once and then again.
            (800, "trip", "open"),
            (810, "ready", "none"),
            (820, "trip", "open"),
            (830, "ready", "none"),
        ];
        let sent = [(10, 20), (40, 45), (50, 56), (370, 380)];
        let story = |every: u32| {
            let start = Instant::now();
            let guard = TxGuard::new("/dev/ttyS9", start);
            let (mut lines, mut waiting, mut seen) = (Lines::default(), Vec::new(), Vec::new());
            for ms in (0..900_000).step_by(10) {
                let (now, second) = (start + ms * S / 1000, ms / 1000);
                // The last line comes at the same time from each.
                if (ms % every == 0 || ms == 869_000) && ms <= 869_000 {
                    let (_, state, why) = says.iter().rfind(|(from, ..)| *from <= second).unwrap();
                    let text = line(state, why, &second.to_string(), "32000000");
                    let (text, _) = text.split_once('*').unwrap();
                    let seq = format!("seq={:03}", ms / every % 1000);
                    waiting.extend(whole(&text.replace("seq=001", &seq)).bytes());
                    waiting.extend(b"\r\n");
                }
                // Read as the port is, in pieces that end anywhere.
                if ms % 30 == 0 {
                    let rest = if every < 1000 && second < 869 {
                        waiting.len() % 7
                    } else {
                        0
                    };
                    let part: Vec<_> = waiting.drain(..waiting.len() - rest).collect();
                    lines.push(&part, |line| guard.hear(now, line));
                }
                // Halfway between two lines of the slowest.
                if ms % 1000 != 500 {
                    continue;
                }
                if [405, 410, 440, 445].contains(&second) {
                    guard.measured(true);
                }
                let mut ended = None;
                for (from, to) in sent {
                    if (from..to).contains(&second) {
                        ended = guard.keeps(start + from * S, now);
                    } else if to == second {
                        guard.ended(start + from * S);
                    }
                }
                let said = guard.tell(guard.news(now));
                let used = guard.used().unwrap().1;
                seen.push((ended, said, guard.refusal(now), guard.wants_a_write(), used));
            }
            seen
        };
        let slow = story(1000);
        assert_eq!(slow.len(), 900);
        let count = |seen: &dyn Fn(&str) -> bool| {
            let refusals = slow.iter().filter_map(|s| s.2.as_deref());
            refusals.filter(|why| seen(why)).count()
        };
        // All that it is about does happen.
        assert!(slow.iter().filter(|s| s.0.is_some()).count() >= 2);
        assert!(count(&|why| why.ends_with("has to wait")) > 250);
        assert!(count(&|why| why.ends_with("(crystal)")) > 250);
        assert!(count(&|why| why.contains("since the hotspot started")) > 30);
        assert!(count(&|why| why.ends_with("any more")) > 15);
        for every in [10, 100, 250] {
            let fast = story(every);
            for (second, (fast, slow)) in fast.iter().zip(&slow).enumerate() {
                assert_eq!(fast, slow, "{second} s, a line every {every} ms");
            }
        }
    }

    /// A pair of devices in place of the port.
    mod port {
        use super::*;
        use nix::{
            fcntl::OFlag,
            pty::{PtyMaster, grantpt, posix_openpt, ptsname_r, unlockpt},
        };
        use std::{
            io::{Read, Write},
            thread::sleep,
        };

        /// The board's end, and the name of ours.
        fn pair() -> (PtyMaster, String) {
            let flags = OFlag::O_RDWR | OFlag::O_NOCTTY | OFlag::O_NONBLOCK;
            let board = posix_openpt(flags).unwrap();
            grantpt(&board).unwrap();
            unlockpt(&board).unwrap();
            let name = ptsname_r(&board).unwrap();
            (board, name)
        }

        fn wait(done: impl Fn() -> bool) {
            let deadline = Instant::now() + 20 * S;
            while !done() {
                assert!(Instant::now() < deadline);
                sleep(S / 100);
            }
        }

        #[test]
        fn a_port_is_read_and_nothing_is_sent() {
            let (mut board, name) = pair();
            let guard = TxGuard::open(&name);
            sleep(S / 5);
            board.write_all(b"garbage\xff\0\n").unwrap();
            let text = line("on", "none", "12", "32000000");
            // In two pieces.
            board.write_all(&text.as_bytes()[..30]).unwrap();
            sleep(S / 5);
            assert_eq!(guard.line(), None);
            board.write_all(&text.as_bytes()[30..]).unwrap();
            board.write_all(b"\r\n").unwrap();
            wait(|| guard.line().is_some_and(|line| line.used == 12 * S));
            assert_eq!(guard.refusal(Instant::now()), None);
            // Neither an echo nor an answer.
            let error = board.read(&mut [0; 100]).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
            // Its end goes away.
            drop(board);
            wait(|| guard.0.heard().fault.is_some());
        }

        /// That is about all that the port can carry.
        #[test]
        fn lines_every_10_ms_all_arrive() {
            let (mut board, name) = pair();
            let guard = TxGuard::open(&name);
            sleep(S / 5);
            for n in 0..200 {
                // Each second one is a change that counts.
                let (state, why) = [("trip", "open"), ("on", "none")][n % 2];
                let text = line(state, why, &n.to_string(), "32000000");
                board.write_all(format!("{text}\r\n").as_bytes()).unwrap();
                sleep(S / 100);
            }
            let written = Instant::now();
            wait(|| guard.line().is_some_and(|line| line.used == 199 * S));
            assert!(written.elapsed() < S / 2, "they wait somewhere");
            assert_eq!(guard.0.heard().opened, 100);
        }

        #[test]
        fn a_port_that_is_none_is_told_and_blocks_nothing() {
            for (port, why) in [
                ("/dev/no-such-port", "No such file"),
                ("/dev/null", "Inappropriate ioctl"),
            ] {
                let guard = TxGuard::open(port);
                wait(|| guard.0.heard().fault.is_some());
                let text = guard.tell(News::Silence).unwrap();
                let start = format!("nothing comes from it on {port}: ");
                assert!(text.starts_with(&start) && text.contains(why), "{text}");
            }
        }
    }
}

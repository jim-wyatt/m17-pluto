//! Plays zeros, to see the part of the sound card that would feed the transmitter. That stays
//! off meanwhile, and its gain 0, see `quiet`. **It does not show that the wire into the chip
//! works**: the chip hears the zeros, or not, and says nothing.
//!
//! This is the only file here that can play anything, and it has nothing but zeros.

use super::{
    board::{Board, Stream},
    machine::{granted, room},
    quiet::Quiet,
    report::{Check, Report},
    samples::{CHANNEL_HZ, SILENCE},
    wires::receive,
};
use m17_phy::Complex32;
use m17_radio::{
    beat::Beat,
    hat::{LARGEST_BUFFER, Playback},
    sx1255::{Gain, SAMPLE_RATE},
    watchdog::field,
};
use std::{
    fs::read_to_string,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

pub const PLAYS: &str = "playing silence";
pub const COUNTER: &str = "player's counter";
pub const BEAT: &str = "sign-of-life logic";
pub const RESTART: &str = "recording starts anew";
pub const ALL: [&str; 4] = [PLAYS, COUNTER, BEAT, RESTART];

/// Of `hat`, in /proc/asound/SX1255.
const DEVICE: &str = "pcm1p/sub0";
/// After this long without another sample the player stands still.
const STILL: Duration = Duration::from_millis(250);
/// 40 ms, as the hotspot writes them.
const BLOCK: usize = SAMPLE_RATE as usize / 25;
const PLAY: Duration = Duration::from_secs(3);
/// How long to look whether the player goes on. Longer than what waits in the sound card, which
/// is 131 ms, and in the pipe.
const LOOK: Duration = Duration::from_millis(600);
/// From step 4.14 of docs/bench-tests.md: the longest time between two changes of the line, and
/// the longest if the computer is busy with something else.
const LATE: Duration = Duration::from_millis(120);
const TOO_LATE: Duration = Duration::from_millis(400);

/// A player that gets zeros, whoever has it.
pub struct Silence(Playback);

impl Silence {
    /// `Playback` begins with zeros of its own.
    pub fn new(playback: Playback) -> Self {
        Silence(playback)
    }

    /// 40 ms more. Waits while there is plenty, and calls `tend` meanwhile.
    fn more(&mut self, tend: &mut dyn FnMut() -> io::Result<()>) -> io::Result<()> {
        self.0.write(&[Complex32::default(); BLOCK], tend)
    }

    fn id(&self) -> u32 {
        self.0.id()
    }

    /// Waits until Linux says how large the buffer is that it plays from.
    fn buffer(&mut self, device: &Path) -> io::Result<u32> {
        self.0.buffer(&device.join("hw_params"))
    }

    /// An error if samples came too late.
    fn finish(self) -> io::Result<()> {
        self.0.finish(&mut || Ok(()))
    }
}

/// What Linux says about how many samples have been played.
struct Count {
    status: PathBuf,
    /// When it last went up.
    moved: Instant,
    last: Option<u64>,
    up: Vec<u64>,
    /// How often it went back, as it does after a gap.
    back: u32,
}

impl Count {
    fn look(&mut self) {
        let now = read_to_string(&self.status).ok();
        let now = now.and_then(|status| field(&status, "hw_ptr"));
        if let (Some(last), Some(now)) = (self.last, now) {
            if now > last {
                self.up.push(now - last);
                self.moved = Instant::now();
            }
            // Where a 32-bit Linux begins at 0 again. No player gets there in this short time.
            self.back += u32::from(now < last && last < 1 << 29);
        }
        self.last = now.or(self.last);
    }
}

/// When the line of the sign of life would have changed.
type Changes = Arc<Mutex<Vec<Instant>>>;

struct Player {
    silence: Silence,
    count: Count,
}

impl Player {
    fn play(&mut self, beat: &mut Beat, over: &AtomicBool, stop: &AtomicBool) -> io::Result<()> {
        while !over.load(SeqCst) && !stop.load(SeqCst) {
            let count = &mut self.count;
            self.silence.more(&mut || {
                count.look();
                beat.tend()
            })?;
        }
        Ok(())
    }

    /// Plays in a thread of its own until `other` returns. So whatever that has to wait for, such
    /// as a program that starts, the player does not run dry. Returns what became of both.
    fn meanwhile<T>(
        &mut self,
        beat: &mut Beat,
        stop: &AtomicBool,
        other: impl FnOnce() -> T,
    ) -> (io::Result<()>, T) {
        /// Also after a panic, or nobody would tell the thread to end.
        struct Over<'a>(&'a AtomicBool);
        impl Drop for Over<'_> {
            fn drop(&mut self) {
                self.0.store(true, SeqCst);
            }
        }
        let over = AtomicBool::new(false);
        thread::scope(|scope| {
            let end = Over(&over);
            let playing = scope.spawn(|| self.play(beat, &over, stop));
            let result = other();
            drop(end);
            let died = |_| Err(io::Error::other("a mistake in this program"));
            (playing.join().unwrap_or_else(died), result)
        })
    }
}

/// Reads what is recorded for so long.
fn hear(stream: &mut dyn Stream, time: Duration, stop: &AtomicBool) -> io::Result<()> {
    let (began, mut iq) = (Instant::now(), Vec::new());
    while began.elapsed() < time && !stop.load(SeqCst) {
        iq.clear();
        stream.read(&mut iq)?;
    }
    Ok(())
}

/// Which of the two did not work. The one says nothing about the other.
enum Fault {
    Player(io::Error),
    Recorder(io::Error),
}

/// `wanted` is whether the user has asked for it.
pub fn check<D: Board>(board: &mut D, bus: &mut Quiet<D::Bus>, wanted: bool, report: &mut Report) {
    if !wanted {
        report.skip(&ALL, "needs --play-silence");
        return;
    }
    if !board.has_program("aplay") {
        report.skip(&ALL, "there is no aplay");
        return;
    }
    let from = report.checks.len();
    let result = all(board, bus, report);
    // The chip's parts for transmitting have been off all the time, and stay so.
    bus.standby();
    let left = |report: &Report| {
        let done = &report.checks[from..];
        let left = ALL
            .iter()
            .filter(|name| done.iter().all(|c| c.name != **name));
        left.copied().collect::<Vec<_>>()
    };
    let mut left = left(report);
    match result {
        Err(Fault::Player(e)) if !left.is_empty() => {
            let check = Check::failed(left.remove(0), e.to_string(), "it plays without a gap");
            report.add(check.causes(CAUSES));
            report.skip(&left, "nothing is played");
        }
        // The hotspot cannot do without it either.
        Err(Fault::Recorder(e)) if !left.is_empty() => {
            left.retain(|name| *name != RESTART);
            report.skip(
                &left,
                "the recording failed, and the chip's clock comes with it",
            );
            let measured = format!("the recording failed: {e}");
            report
                .add(Check::failed(RESTART, measured, "samples that keep coming").causes(SILENCE));
        }
        _ => {}
    }
}

const CAUSES: &[&str] = &[
    "the sound card: `aplay -l` has to list SX1255 with a device 1, and no other program may \
     have it",
    "the device tree: the part of the sound interface that plays, its DMA channel, and that it \
     takes both clocks from the chip",
    "the kernel's log: `dmesg | grep -i -e asoc -e dma`",
    "other programs that keep the computer busy: `top`",
];

fn all<D: Board>(board: &mut D, bus: &mut Quiet<D::Bus>, report: &mut Report) -> Result<(), Fault> {
    use Fault::{Player as Playing, Recorder as Recording};
    // Without the chip's clock neither of them works, and samples are what shows it.
    receive(bus, CHANNEL_HZ, Gain::default()).map_err(Recording)?;
    let mut stream = board.record().map_err(Recording)?;
    // The chip gives the clock now.
    stream.read(&mut Vec::new()).map_err(Recording)?;
    let asound = board.root().join("proc/asound/SX1255");
    let status = asound.join(DEVICE).join("status");
    let mut silence = board.play().map_err(Playing)?;
    silence.buffer(&asound.join(DEVICE)).map_err(Playing)?;
    let changes = Changes::default();
    // No line is touched here. That is what `sign_of_life` does.
    let mut beat = Beat::new(noted(&changes), status.clone());
    beat.begin(silence.id());
    let count = Count {
        status,
        moved: Instant::now(),
        last: None,
        up: Vec::new(),
        back: 0,
    };
    let mut player = Player { silence, count };
    let (began, stop) = (Instant::now(), report.stop());
    let (played, heard) = player.meanwhile(&mut beat, stop, || hear(&mut stream, PLAY, stop));
    let sizes = granted(&asound.join(DEVICE));
    let ended = Instant::now();
    if report.stopped() {
        report.skip(&ALL, "stopped");
        return Ok(());
    }
    heard.map_err(Recording)?;
    played.map_err(Playing)?;
    // The lock must not be held below, where the line goes on.
    let changes = std::mem::take(&mut *changes.lock().unwrap_or_else(PoisonError::into_inner));
    let steps = std::mem::take(&mut player.count.up);

    let gaps = std::mem::take(&mut player.count.back);
    let restart = again(board, stream, &mut player, &mut beat, stop);
    let finished = match &restart {
        Ok(After::GoesOn) => player.silence.finish(),
        // It has ended already, or never will, or the gap was then.
        _ => Ok(()),
    };
    report.add(plays(sizes, gaps, finished));
    report.add(counter(steps));
    report.add(beats(began, &changes, ended));
    report.add(restarted(restart));
    Ok(())
}

fn noted(changes: &Changes) -> m17_radio::beat::Line {
    let changes = changes.clone();
    Box::new(move |_| {
        let mut changes = changes.lock().unwrap_or_else(PoisonError::into_inner);
        changes.push(Instant::now());
        Ok(())
    })
}

pub fn plays(sizes: Option<(u32, u32)>, gaps: u32, finished: io::Result<()>) -> Check {
    const WANTED: &str = "zeros are played without a gap, from a buffer of 24576 samples at most";
    let text = match sizes {
        Some((buffer, period)) => room(buffer, period),
        None => "Linux does not say how large the buffer is".into(),
    };
    let measured = match &finished {
        Err(e) => format!("{text}; {e}"),
        Ok(()) if gaps > 0 => format!("{text}; it began anew {gaps} times"),
        Ok(()) => format!("{text}; no gap"),
    };
    // With a larger one the hotspot transmits nothing.
    let fits = sizes.is_some_and(|(buffer, _)| buffer <= LARGEST_BUFFER);
    let good = fits && gaps == 0 && finished.is_ok();
    let mut check = Check::new(PLAYS, good, measured, WANTED).causes(CAUSES);
    if let Some((buffer, period)) = sizes {
        check = check.value("buffer", buffer.into());
        check = check.value("period", period.into());
    }
    check
}

pub fn counter(mut up: Vec<u64>) -> Check {
    const WANTED: &str = "it goes up while something is played";
    up.sort_unstable();
    let check = match up.get(up.len() / 2) {
        Some(step) => {
            let measured = format!(
                "goes up by {step} samples from one look to the next, {} at most",
                up[up.len() - 1]
            );
            Check::new(COUNTER, true, measured, WANTED).value("step", *step as f64)
        }
        None => Check::failed(COUNTER, "stands still".into(), WANTED),
    };
    check.causes(&[
        "the kernel option CONFIG_SND_VERBOSE_PROCFS",
        "the kernel's driver for the sound interface",
    ])
}

/// The same code that changes the line while the hotspot transmits.
pub fn beats(began: Instant, changes: &[Instant], ended: Instant) -> Check {
    const WANTED: &str = "a change every 120 ms at most, and every 400 ms on a busy computer";
    let ends = [&[began], changes, &[ended]].concat();
    let apart = ends.windows(2).map(|two| two[1].duration_since(two[0]));
    let longest = apart.max().unwrap_or_default();
    let measured = format!(
        "{} changes in {:.1} s, {} ms apart at most; the line itself was not touched",
        changes.len(),
        ended.duration_since(began).as_secs_f64(),
        longest.as_millis()
    );
    let check = if longest <= TOO_LATE && !changes.is_empty() {
        Check::guess(BEAT, longest <= LATE, measured, WANTED)
    } else {
        Check::failed(BEAT, measured, WANTED)
    };
    let check = check.causes(&[
        "the kernel's count of the player, `hw_ptr`: how large are its steps?",
        "other programs that keep the computer busy: `top`",
    ]);
    check.value("longest_ms", longest.as_secs_f64() * 1e3)
}

/// What the player does when the recording ends and begins again.
#[derive(Debug, PartialEq, Eq)]
enum After {
    GoesOn,
    /// Linux says that no more samples are played.
    Stalls,
}

/// Ends the recording and begins another one.
fn again<D: Board>(
    board: &mut D,
    stream: D::Stream,
    player: &mut Player,
    beat: &mut Beat,
    stop: &AtomicBool,
) -> io::Result<After> {
    let goes_on = |player: &mut Player, played: io::Result<()>| {
        // A player that stands still takes no samples any more, and that is an error, too.
        player.count.look();
        if player.count.moved.elapsed() > STILL {
            return Ok(false);
        }
        let ours = |e| io::Error::other(format!("the player: {e}"));
        played.map(|()| true).map_err(ours)
    };
    let (played, ()) = player.meanwhile(beat, stop, || {
        drop(stream);
        thread::sleep(LOOK);
    });
    let alone = goes_on(player, played)?;
    let (played, heard) = player.meanwhile(beat, stop, || {
        let mut stream = board.record()?;
        stream.read(&mut Vec::new())?;
        hear(&mut stream, LOOK, stop)
    });
    // Whether it stalls is the question here, so that comes first.
    let both = goes_on(player, played)?;
    heard.map_err(|e| io::Error::other(format!("the recording: {e}")))?;
    if player.count.back > 0 {
        return Err(io::Error::other("the player: there was a gap"));
    }
    Ok(if alone && both {
        After::GoesOn
    } else {
        After::Stalls
    })
}

fn restarted(result: io::Result<After>) -> Check {
    const WANTED: &str = "the player goes on";
    let (good, measured) = match result {
        Ok(After::GoesOn) => (true, "the player goes on meanwhile".into()),
        Ok(After::Stalls) => (
            false,
            "the player STALLS: no more samples are played".into(),
        ),
        Err(e) => (false, format!("an ERROR: {e}")),
    };
    // Nothing in the hotspot depends on it.
    Check::guess(RESTART, good, measured, WANTED).causes(&[
        "nothing on the board: the kernel's driver for the sound interface does that, so note it \
         with the kernel's version, `uname -r`",
    ])
}

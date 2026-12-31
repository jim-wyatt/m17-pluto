//! What connects M17's SX1255 board to a Raspberry Pi, as Linux shows it once the board's
//! overlay is loaded (<https://github.com/M17-Project/SX1255_HAT-hw>, `sw/README.md`).
//!
//! It has never been tried with a board.

use crate::{
    beat::{Beat, TEND},
    rate::{Ask, Meter},
    sx1255::{Bus, SAMPLE_RATE, pack, unpack},
    watchdog::{field, leave_in_reset},
};
use gpiocdev::{Request, line::Value};
use num_complex::Complex32;
use spidev::{SpiModeFlags, Spidev, SpidevOptions, SpidevTransfer};
use std::{
    collections::VecDeque,
    fs::{read_link, read_to_string},
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, ChildStderr, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const SPI: &str = "/dev/spidev0.0";
/// The chip takes ten times this.
pub const SPI_HZ: u32 = 1_000_000;
/// Found by its name, which comes with the board. On a Pi without one, whatever is at this
/// pin is left alone.
pub const RESET_LINE: &str = "SX1255_RESET";
/// Only on a board with a transmit guard of its own, see `beat`.
pub const KEEPALIVE_LINE: &str = "SX1255_TX_KEEPALIVE";
/// What the watchdog calls itself when it has the reset pin.
const WATCHDOG: &str = "sx1255-watchdog";
/// The board's overlay calls the sound card so. Its device 0 is the receiver, and 1 the
/// transmitter.
const SOUND: &str = "hw:SX1255,0";
const SOUND_OUT: &str = "hw:SX1255,1";
/// What Linux tells about the transmitter's samples, see `watchdog::given`.
pub const SOUND_OUT_STATUS: &str = "/proc/asound/SX1255/pcm1p/sub0/status";
/// What its driver has agreed to, once a program has the sound card open.
pub const SOUND_OUT_SETTINGS: &str = "/proc/asound/SX1255/pcm1p/sub0/hw_params";

/// What Linux tells about the receiver's samples, see `rate`.
pub const SOUND_IN: &str = "/proc/asound/SX1255/pcm0c/sub0";
/// Of `SCHED_RR`. Less than Linux gives its own work, and than the watchdog has, see
/// `device/sx1255-watchdog.service`.
const AHEAD: &str = "20";

/// Samples in a block: 40 ms.
const BLOCK: usize = SAMPLE_RATE as usize / 25;
const SAMPLE_BYTES: usize = 8;
/// Blocks that may wait here: a second.
const WAITING: usize = 25;
/// Longer than `arecord` takes to start.
const PATIENCE: Duration = Duration::from_secs(3);

/// How often to look at what the sound card counts. The smallest buffers are full in 30 ms.
pub(crate) const EXTRA: Duration = Duration::from_millis(7);

/// Samples that wait in the sound card, 131 ms. `aplay` starts when they are there. It is
/// how late the next samples may be, and `aplay`. Not every driver grants so many. With one
/// that grants 4,096, or 33 ms, most of the rest waits in the pipe, and `aplay` itself may be no
/// later than 33 ms.
const LEAD: usize = 16_384;
/// The largest buffer to transmit with, if the driver does not grant one of `LEAD`. `aplay`
/// starts the sound card only when its buffer is full, and until then nothing can show the
/// board's own guard, if it has one, that the hotspot lives (see `beat`). That guard waits for
/// 500 ms after the transmitter was switched on. The first sign of life comes after
///
/// - 80 ms at most, for the 8,192 samples more than `LEAD`: two blocks. The first two of an M17
///   transmission, the preamble and the link setup, come at once, but a test signal's do not;
/// - 98 ms if the driver counts whole periods, which are half a buffer at most;
/// - 50 ms if it tells so late, and 100 ms if the clock starts so late, both of them guesses;
/// - 10 ms until somebody looks, see `beat::TEND`.
///
/// Those are 338 ms. With 65,536 samples it would be more than 600 ms, of which 400 are blocks.
pub const LARGEST_BUFFER: u32 = LEAD as u32 * 3 / 2;
/// How long to wait until `aplay` has the sound card open.
const OPENING: Duration = Duration::from_millis(500);
/// Longer than all of the lead and what is in the pipe take to be played.
const PLAY_PATIENCE: Duration = Duration::from_secs(1);

/// SPI and the reset pin.
pub struct Wires {
    spi: Spidev,
    reset: Option<Pin>,
    /// Hold on to the reset pin.
    ours: bool,
}

struct Pin {
    name: &'static str,
    pin: Request,
    offset: u32,
}

impl Pin {
    /// Low at first. Only one program at a time gets it. `None` if there is none of that
    /// name.
    fn find(name: &'static str, program: &str) -> io::Result<Option<Self>> {
        let Some(line) = gpiocdev::find_named_line(name) else {
            return Ok(None);
        };
        let pin = Request::builder()
            .with_consumer(program)
            .with_found_line(&line)
            .as_output(Value::Inactive)
            .request()
            .map_err(|e| within(name, &e))?;
        Ok(Some(Pin {
            name,
            pin,
            offset: line.info.offset,
        }))
    }

    fn reset(program: &str) -> io::Result<Self> {
        Self::find(RESET_LINE, program)?
            .ok_or_else(|| io::Error::other(format!("there is no pin named {RESET_LINE}")))
    }

    fn set(&self, high: bool) -> io::Result<()> {
        let value = if high { Value::Active } else { Value::Inactive };
        self.pin
            .set_value(self.offset, value)
            .map(|_| ())
            .map_err(|e| within(self.name, &e))
    }
}

/// For the board's own transmit guard. `None` if the board has no line for it.
pub fn keep_alive() -> io::Result<Option<Beat>> {
    let pin = Pin::find(KEEPALIVE_LINE, "hotspot")?;
    Ok(pin.map(|pin| Beat::new(Box::new(move |high| pin.set(high)), SOUND_OUT_STATUS.into())))
}

/// From now on this thread runs before all usual programs, and so does every thread and
/// program that it starts. An error says why not, such as a missing right, see
/// docs/configuration.md. `chrt` does it, as there is no other way without `unsafe`.
pub fn go_ahead() -> io::Result<()> {
    schedule("chrt", &["-r", "-p", AHEAD])
}

/// With the number of this thread at the end.
fn schedule(program: &str, args: &[&str]) -> io::Result<()> {
    let thread = read_link("/proc/thread-self")?;
    let thread = thread.file_name().unwrap_or_default();
    let mut command = Command::new(program);
    let done = command.args(args).arg(thread).stdin(Stdio::null()).output();
    let done = done.map_err(|e| within(program, &e))?;
    if done.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&done.stderr);
    let why = why.lines().next().unwrap_or("it failed").to_owned();
    Err(io::Error::other(why))
}

impl Wires {
    /// Only one program at a time.
    pub fn open() -> io::Result<Self> {
        Ok(Wires {
            spi: open_spi()?,
            reset: Some(Pin::reset("hotspot")?),
            ours: true,
        })
    }

    /// For a program that watches the one that uses the board. It leaves the reset pin
    /// alone until it needs it, and gets it only if that other one has ended.
    pub fn beside() -> io::Result<Self> {
        Ok(Wires {
            spi: open_spi()?,
            reset: None,
            ours: false,
        })
    }

    /// The clock of SPI that Linux says it uses at most, in Hz. The real one may be lower, as
    /// not every number can be made, and Linux tells nobody.
    pub fn spi_hz(&self) -> Option<u32> {
        self.spi.query_configuration().ok()?.max_speed_hz
    }
}

/// Resets the chip, which switches its transmitter off, but only if no other program has the
/// reset pin. For when the watchdog ends. Raspberry Pi's Linux leaves the pin high after
/// that, so the chip stays in reset until a hotspot starts. If it did not, the transmitter
/// would be off all the same.
pub fn reset_unused() -> io::Result<()> {
    let pin = Pin::reset(WATCHDOG)?;
    leave_in_reset(|high| pin.set(high))
}

fn open_spi() -> io::Result<Spidev> {
    let mut spi = Spidev::open(SPI).map_err(|e| within(SPI, &e))?;
    let options = SpidevOptions::new()
        .bits_per_word(8)
        .max_speed_hz(SPI_HZ)
        .mode(SpiModeFlags::SPI_MODE_0)
        .build();
    spi.configure(&options).map_err(|e| within(SPI, &e))?;
    Ok(spi)
}

impl Bus for Wires {
    fn read(&mut self, address: u8) -> io::Result<u8> {
        let (send, mut got) = ([address, 0], [0; 2]);
        self.spi
            .transfer(&mut SpidevTransfer::read_write(&send, &mut got))
            .map_err(|e| within(SPI, &e))?;
        Ok(got[1])
    }

    fn write(&mut self, address: u8, values: &[u8]) -> io::Result<()> {
        let mut send = vec![address | 0x80];
        send.extend(values);
        self.spi
            .transfer(&mut SpidevTransfer::write(&send))
            .map_err(|e| within(SPI, &e))
    }

    fn reset(&mut self, high: bool) -> io::Result<()> {
        let reset = match self.reset.take() {
            Some(reset) => reset,
            None => Pin::reset(WATCHDOG)?,
        };
        let result = reset.set(high);
        // For the next hotspot. The board pulls the pin low.
        if self.ours || high {
            self.reset = Some(reset);
        }
        result
    }

    fn sleep(&mut self, time: Duration) {
        thread::sleep(time);
    }
}

fn within(what: &str, e: &dyn std::fmt::Display) -> io::Error {
    io::Error::other(format!("{what}: {e}"))
}

/// What the receiver hears, from ALSA's own `arecord`. That needs no C library in this
/// program, and works like the board's own first test.
pub struct Samples {
    program: Child,
    blocks: Receiver<Vec<u8>>,
    /// Without a meter there is never anything in it.
    pace: Arc<Mutex<Pace>>,
    /// Why this does not run ahead of other programs.
    behind: Option<String>,
    lost: Arc<AtomicBool>,
    complaints: Option<JoinHandle<String>>,
}

/// What a `Meter` has found.
#[derive(Default)]
struct Pace {
    /// All that nobody has taken yet. If one took the place of another, two that fit could
    /// look like two in a row, with one between them that does not.
    measured: VecDeque<f64>,
    trouble: Option<String>,
}

impl Pace {
    /// Of 5 minutes. Whoever looks at the samples also takes these, so there is hardly ever one.
    const MOST: usize = 64;

    fn add(&mut self, rate: f64) {
        if self.measured.len() >= Self::MOST {
            // Those are lost, and what comes before and after them is not in a row.
            self.measured.clear();
            self.measured.push_back(f64::NAN);
        }
        self.measured.push_back(rate);
    }
}

impl Samples {
    /// The chip has to be receiving already, as it drives the clock. All that may not be late
    /// goes ahead of other programs, if it can, but not whoever calls this.
    pub fn start() -> io::Result<Self> {
        let start = || {
            let ahead = go_ahead();
            let samples = Self::open()?;
            Ok(match ahead {
                Ok(()) => samples,
                Err(why) => samples.behind_others(why.to_string()),
            })
        };
        let started = thread::scope(|scope| scope.spawn(start).join());
        started.unwrap_or_else(|_| Err(io::Error::other("the start of arecord crashed")))
    }

    fn open() -> io::Result<Self> {
        let samples = Self::from_program(&mut arecord());
        let ask = |name: &str| read_to_string(format!("{SOUND_IN}/{name}"));
        let samples = samples.map(|s| s.counted(Box::new(ask)));
        samples.map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::other("arecord is missing, it is in the package alsa-utils")
            } else {
                within("arecord", &e)
            }
        })
    }

    /// From a program that writes `S32_LE` to its output, and complains like `arecord`.
    pub fn from_program(command: &mut Command) -> io::Result<Self> {
        let mut program = spawn(command.stdin(Stdio::null()).stdout(Stdio::piped()))?;
        let mut output = program.stdout.take().expect("it is piped");
        let lost = Arc::<AtomicBool>::default();
        let complaints = listen(program.stderr.take(), "overrun", {
            let lost = lost.clone();
            move || lost.store(true, Relaxed)
        });
        let (send, blocks) = sync_channel(WAITING);
        thread::spawn(move || {
            let mut block = vec![0; BLOCK * SAMPLE_BYTES];
            while output.read_exact(&mut block).is_ok() && send.send(block).is_ok() {
                block = vec![0; BLOCK * SAMPLE_BYTES];
            }
        });
        Ok(Samples {
            program,
            blocks,
            pace: Arc::default(),
            behind: None,
            lost,
            complaints: Some(complaints),
        })
    }

    /// The process that has the sound card.
    pub fn id(&self) -> u32 {
        self.program.id()
    }

    /// Measures the rate by what Linux says about the sound card. That goes on in a thread of
    /// its own: what is done with the samples may take longer than a small buffer lasts.
    pub fn counted(self, ask: Ask) -> Self {
        let mut meter = Meter::new(SAMPLE_RATE, self.id(), ask);
        let pace = Arc::downgrade(&self.pace);
        thread::spawn(move || {
            while let Some(pace) = pace.upgrade() {
                let (measured, trouble) = (meter.look(), meter.trouble());
                let mut pace = pace.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(rate) = measured {
                    pace.add(rate);
                }
                pace.trouble = trouble;
                drop(pace);
                thread::sleep(EXTRA);
            }
        });
        self
    }

    fn pace(&self) -> MutexGuard<'_, Pace> {
        self.pace.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Other programs may make this one late, and why.
    pub fn behind_others(self, why: String) -> Self {
        let mut samples = self;
        samples.behind = Some(why);
        samples
    }

    /// Why this does not run ahead of other programs, if it does not.
    pub fn behind(&self) -> Option<&str> {
        self.behind.as_deref()
    }

    /// Appends 40 ms. Waits for them, but not for long.
    pub fn read(&mut self, iq: &mut Vec<Complex32>) -> io::Result<()> {
        match self.blocks.recv_timeout(PATIENCE) {
            Ok(block) => {
                unpack(&block, iq);
                Ok(())
            }
            Err(RecvTimeoutError::Timeout) => {
                Err(io::Error::other("no samples come from the SX1255"))
            }
            Err(RecvTimeoutError::Disconnected) => {
                end(&mut self.program);
                Err(reason(self.complaints.take(), "arecord ended by itself"))
            }
        }
    }

    /// How many samples a second really come, each time that has been measured: about every
    /// 5 s, unless some are lost. The oldest first. If nobody asks for minutes, some are left out,
    /// and there is a NaN in their place, which fits no crystal.
    pub fn measured(&mut self) -> Option<f64> {
        self.pace().measured.pop_front()
    }

    /// Why that has not been measured for 30 s, if so.
    pub fn unmeasured(&self) -> Option<String> {
        self.pace().trouble.clone()
    }

    /// Whether samples were lost since the last call.
    pub fn overflowed(&self) -> bool {
        self.lost.swap(false, Relaxed)
    }
}

impl Drop for Samples {
    fn drop(&mut self) {
        end(&mut self.program);
    }
}

/// What to transmit, through ALSA's own `aplay`. The chip hears it whether its transmitter
/// is on or not.
///
/// If this program is killed, `aplay` comes to the end of its input, and ends.
pub struct Playback {
    program: Child,
    /// To the thread that waits for the pipe.
    blocks: Option<SyncSender<Vec<u8>>>,
    /// From it, after each block.
    written: Receiver<()>,
    waiting: usize,
    late: Arc<AtomicBool>,
    complaints: Option<JoinHandle<String>>,
}

/// What has to go on while `Playback` waits.
pub type Tend<'a> = &'a mut dyn FnMut() -> io::Result<()>;

impl Playback {
    /// Begins with silence. The chip has to be receiving already, as it drives the clock.
    pub fn start() -> io::Result<Self> {
        Self::to_program(&mut aplay()).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::other("aplay is missing, it is in the package alsa-utils")
            } else {
                e
            }
        })
    }

    /// To a program that takes `S32_LE` from its input, and complains like `aplay`.
    pub fn to_program(command: &mut Command) -> io::Result<Self> {
        let mut program = spawn(command.stdin(Stdio::piped()).stdout(Stdio::null()))?;
        let mut input = program.stdin.take().expect("it is piped");
        let late = Arc::<AtomicBool>::default();
        let complaints = listen(program.stderr.take(), "underrun", {
            let late = late.clone();
            move || late.store(true, Relaxed)
        });
        let (blocks, inbox) = sync_channel::<Vec<u8>>(2);
        let (outbox, written) = sync_channel(2);
        thread::spawn(move || {
            for block in inbox {
                if input.write_all(&block).is_err() || outbox.send(()).is_err() {
                    break;
                }
            }
        });
        let mut playback = Playback {
            program,
            blocks: Some(blocks),
            written,
            waiting: 0,
            late,
            complaints: Some(complaints),
        };
        // Nothing is on the air yet.
        let tend = &mut || Ok(());
        playback.write(&[Complex32::default(); LEAD], tend)?;
        // The pipe holds half of it, but all if Linux has larger pages: see `buffer`.
        playback.wait_until(0, tend)?;
        Ok(playback)
    }

    /// The process that has the sound card.
    pub fn id(&self) -> u32 {
        self.program.id()
    }

    /// How many samples have to wait in the sound card before it starts, by what Linux says in
    /// this file, see `SOUND_OUT_SETTINGS`. Waits until the sound card is open.
    pub fn buffer(&mut self, settings: &Path) -> io::Result<u32> {
        let deadline = Instant::now() + OPENING;
        loop {
            // Before that it says `closed`.
            let settings = read_to_string(settings).unwrap_or_default();
            if let Some(buffer) = field(&settings, "buffer_size") {
                return Ok(buffer);
            }
            if self.program.try_wait()?.is_some() {
                return Err(self.ended());
            }
            if Instant::now() > deadline {
                return Err(io::Error::other(
                    "Linux does not say how large the buffer is that the SX1255 plays from",
                ));
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Of amplitude 1 at most. Waits while there is plenty, but not for long, and calls
    /// `tend` every `TEND` meanwhile. If that fails, so does this.
    pub fn write(&mut self, iq: &[Complex32], tend: Tend) -> io::Result<()> {
        self.wait_until(1, tend)?;
        let blocks = self.blocks.as_ref();
        if blocks.is_none_or(|b| b.send(pack(iq)).is_err()) {
            return Err(self.ended());
        }
        self.waiting += 1;
        Ok(())
    }

    /// Until no more than so many blocks wait for the pipe.
    fn wait_until(&mut self, most: usize, tend: Tend) -> io::Result<()> {
        let mut since = Instant::now();
        while self.waiting > most {
            tend()?;
            match self.written.recv_timeout(TEND) {
                Ok(()) => (self.waiting, since) = (self.waiting - 1, Instant::now()),
                Err(RecvTimeoutError::Timeout) if since.elapsed() < PLAY_PATIENCE => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err(io::Error::other("the SX1255 takes no samples"));
                }
                Err(RecvTimeoutError::Disconnected) => return Err(self.ended()),
            }
        }
        Ok(())
    }

    /// Returns when all has been played. An error if samples came too late. Calls `tend` as
    /// `write` does.
    pub fn finish(mut self, tend: Tend) -> io::Result<()> {
        self.wait_until(0, tend)?;
        self.blocks = None;
        let deadline = Instant::now() + PLAY_PATIENCE;
        let status = loop {
            if let Some(status) = self.program.try_wait()? {
                break status;
            }
            if Instant::now() > deadline {
                return Err(io::Error::other("the SX1255 does not finish"));
            }
            tend()?;
            thread::sleep(Duration::from_millis(2));
        };
        if !status.success() {
            return Err(self.ended());
        }
        // All it had to say is known only now.
        let _ = self.complaints.take().map(JoinHandle::join);
        if self.late.load(Relaxed) {
            return Err(io::Error::other("samples came too late, leaving gaps"));
        }
        Ok(())
    }

    fn ended(&mut self) -> io::Error {
        end(&mut self.program);
        reason(self.complaints.take(), "aplay ended by itself")
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        end(&mut self.program);
    }
}

fn spawn(command: &mut Command) -> io::Result<Child> {
    command
        .env("LC_ALL", "C")
        .stderr(Stdio::piped())
        // Ctrl-C in a terminal is for the hotspot, which then ends this.
        .process_group(0)
        .spawn()
}

/// It fails only if the program has ended.
fn end(program: &mut Child) {
    let _ = program.kill();
    let _ = program.wait();
}

/// Calls `tell` for each line that starts with `word`. Ends with the program, with the
/// last of its other lines.
fn listen(
    errors: Option<ChildStderr>,
    word: &'static str,
    tell: impl Fn() + Send + 'static,
) -> JoinHandle<String> {
    let errors = BufReader::new(errors.expect("it is piped"));
    thread::spawn(move || {
        let mut last = String::new();
        for line in errors.lines().map_while(Result::ok) {
            if line.starts_with(word) {
                tell();
            } else if !line.trim().is_empty() {
                last = line;
            }
        }
        last
    })
}

/// Why a program that has ended did so.
fn reason(complaints: Option<JoinHandle<String>>, otherwise: &str) -> io::Error {
    let why = complaints.and_then(|c| c.join().ok());
    let why = why.filter(|w| !w.is_empty());
    io::Error::other(why.unwrap_or_else(|| otherwise.into()))
}

fn alsa(program: &str, device: &str) -> Command {
    let mut command = Command::new(program);
    command.args(["-q", "-D", device, "-t", "raw", "-f", "S32_LE", "-c", "2"]);
    // The chip decides the rate. ALSA only wants to be told one.
    command.args(["-r", "48000"]);
    command
}

fn arecord() -> Command {
    let mut command = alsa("arecord", SOUND);
    // 33 ms at a time, and room for half a second. A driver that cannot grant that grants
    // what comes next, such as 4 ms and room for 33.
    command.args(["--period-size=4096", "--buffer-size=65536"]);
    command
}

fn aplay() -> Command {
    let mut command = alsa("aplay", SOUND_OUT);
    // 8 ms at a time.
    command.args(["--period-size=1024", &format!("--buffer-size={LEAD}")]);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurements_that_nobody_takes_leave_a_gap() {
        let mut pace = Pace::default();
        for n in 0..Pace::MOST {
            pace.add(n as f64);
        }
        assert_eq!(pace.measured.len(), Pace::MOST);
        assert_eq!(pace.measured[0], 0.0);
        pace.add(1e6);
        let left: Vec<f64> = pace.measured.into();
        assert!(matches!(left[..], [gap, 1e6] if gap.is_nan()), "{left:?}");
    }

    /// How Linux schedules it. That is the 41st, and the second is a name in brackets.
    fn policy(path: &str) -> String {
        let stat = read_to_string(format!("{path}/stat")).unwrap();
        let (_, rest) = stat.rsplit_once(") ").unwrap();
        rest.split(' ').nth(38).unwrap().to_owned()
    }

    fn own() -> String {
        policy("/proc/thread-self")
    }

    /// `SCHED_BATCH` needs no right, and is passed on in the same way.
    #[test]
    fn a_thread_goes_ahead_with_all_that_it_starts_and_no_other_does() {
        assert_eq!(own(), "0");
        let theirs = thread::scope(|scope| {
            let first = scope.spawn(|| {
                schedule("chrt", &["-b", "-p", "0"]).unwrap();
                let mut child = Command::new("sleep").arg("60").spawn().unwrap();
                let program = policy(&format!("/proc/{}", child.id()));
                end(&mut child);
                [own(), program, thread::spawn(own).join().unwrap()]
            });
            first.join().unwrap()
        });
        assert_eq!(theirs, ["3", "3", "3"]);
        assert_eq!(own(), "0");
        // It is told why not.
        let failed = |program, args: &[&str]| schedule(program, args).unwrap_err().to_string();
        // An emulated processor may not know that it is missing, but only that it failed.
        let missing = failed("no-such-chrt", &[]);
        assert!(
            [
                "no-such-chrt: No such file or directory (os error 2)",
                "it failed"
            ]
            .contains(&&*missing)
        );
        let refused = "echo 'chrt: Operation not permitted' >&2; echo more >&2; exit 1";
        assert_eq!(
            failed("sh", &["-c", refused]),
            "chrt: Operation not permitted"
        );
        assert_eq!(failed("false", &[]), "it failed");
    }
}

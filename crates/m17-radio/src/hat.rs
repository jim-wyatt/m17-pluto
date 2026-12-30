//! What connects M17's SX1255 board to a Raspberry Pi, as Linux shows it once the board's
//! overlay is loaded (<https://github.com/M17-Project/SX1255_HAT-hw>, `sw/README.md`).
//!
//! It has never been tried with a board.

use crate::{
    sx1255::{Bus, SAMPLE_RATE, pack, unpack},
    watchdog::leave_in_reset,
};
use gpiocdev::{Request, line::Value};
use num_complex::Complex32;
use spidev::{SpiModeFlags, Spidev, SpidevOptions, SpidevTransfer};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    process::{Child, ChildStderr, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const SPI: &str = "/dev/spidev0.0";
/// The chip takes ten times this.
const SPI_HZ: u32 = 1_000_000;
/// Found by its name, which comes with the board. On a Pi without one, whatever is at this
/// pin is left alone.
const RESET_LINE: &str = "SX1255_RESET";
/// What the watchdog calls itself when it has that pin.
const WATCHDOG: &str = "sx1255-watchdog";
/// The board's overlay calls the sound card so. Its device 0 is the receiver, and 1 the
/// transmitter.
const SOUND: &str = "hw:SX1255,0";
const SOUND_OUT: &str = "hw:SX1255,1";
/// What Linux tells about the transmitter's samples, see `watchdog::given`.
pub const SOUND_OUT_STATUS: &str = "/proc/asound/SX1255/pcm1p/sub0/status";

/// Samples in a block: 40 ms.
const BLOCK: usize = SAMPLE_RATE as usize / 25;
const SAMPLE_BYTES: usize = 8;
/// Blocks that may wait here: a second.
const WAITING: usize = 25;
/// Longer than `arecord` takes to start.
const PATIENCE: Duration = Duration::from_secs(3);

/// Samples that wait in the sound card, 131 ms. `aplay` starts when they are there. It is
/// how late the next samples may be.
const LEAD: usize = 16_384;
/// Longer than all of the lead and what is in the pipe take to be played.
const PLAY_PATIENCE: Duration = Duration::from_secs(1);

/// SPI and the reset pin.
pub struct Wires {
    spi: Spidev,
    reset: Option<Reset>,
    /// Hold on to the reset pin.
    ours: bool,
}

struct Reset {
    pin: Request,
    offset: u32,
}

impl Reset {
    /// Only one program at a time gets it.
    fn take(program: &str) -> io::Result<Self> {
        let line = gpiocdev::find_named_line(RESET_LINE)
            .ok_or_else(|| io::Error::other(format!("there is no pin named {RESET_LINE}")))?;
        let pin = Request::builder()
            .with_consumer(program)
            .with_found_line(&line)
            .as_output(Value::Inactive)
            .request()
            .map_err(|e| within(RESET_LINE, &e))?;
        Ok(Reset {
            pin,
            offset: line.info.offset,
        })
    }

    fn set(&self, high: bool) -> io::Result<()> {
        let value = if high { Value::Active } else { Value::Inactive };
        self.pin
            .set_value(self.offset, value)
            .map(|_| ())
            .map_err(|e| within(RESET_LINE, &e))
    }
}

impl Wires {
    /// Only one program at a time.
    pub fn open() -> io::Result<Self> {
        Ok(Wires {
            spi: open_spi()?,
            reset: Some(Reset::take("hotspot")?),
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
}

/// Resets the chip, which switches its transmitter off, but only if no other program has the
/// reset pin. For when the watchdog ends. Raspberry Pi's Linux leaves the pin high after
/// that, so the chip stays in reset until a hotspot starts. If it did not, the transmitter
/// would be off all the same.
pub fn reset_unused() -> io::Result<()> {
    let pin = Reset::take(WATCHDOG)?;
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
            None => Reset::take(WATCHDOG)?,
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
    lost: Arc<AtomicBool>,
    complaints: Option<JoinHandle<String>>,
}

impl Samples {
    /// The chip has to be receiving already, as it drives the clock.
    pub fn start() -> io::Result<Self> {
        Self::from_program(&mut arecord()).map_err(|e| {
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
        let lost = Arc::new(AtomicBool::new(false));
        let complaints = listen(program.stderr.take(), "overrun", &lost);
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
            lost,
            complaints: Some(complaints),
        })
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
        let late = Arc::new(AtomicBool::new(false));
        let complaints = listen(program.stderr.take(), "underrun", &late);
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
        playback.write(&[Complex32::default(); LEAD])?;
        // The pipe holds half of it. So once it has taken all, the sound card is open.
        playback.wait_until(0)?;
        Ok(playback)
    }

    /// Of amplitude 1 at most. Waits while there is plenty, but not for long.
    pub fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
        self.wait_until(1)?;
        let blocks = self.blocks.as_ref();
        if blocks.is_none_or(|b| b.send(pack(iq)).is_err()) {
            return Err(self.ended());
        }
        self.waiting += 1;
        Ok(())
    }

    /// Until no more than so many blocks wait for the pipe.
    fn wait_until(&mut self, most: usize) -> io::Result<()> {
        while self.waiting > most {
            match self.written.recv_timeout(PLAY_PATIENCE) {
                Ok(()) => self.waiting -= 1,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(io::Error::other("the SX1255 takes no samples"));
                }
                Err(RecvTimeoutError::Disconnected) => return Err(self.ended()),
            }
        }
        Ok(())
    }

    /// Returns when all has been played. An error if samples came too late.
    pub fn finish(mut self) -> io::Result<()> {
        self.wait_until(0)?;
        self.blocks = None;
        let deadline = Instant::now() + PLAY_PATIENCE;
        let status = loop {
            if let Some(status) = self.program.try_wait()? {
                break status;
            }
            if Instant::now() > deadline {
                return Err(io::Error::other("the SX1255 does not finish"));
            }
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

/// Sets the flag for each line that starts with `word`. Ends with the program, with the
/// last of its other lines.
fn listen(
    errors: Option<ChildStderr>,
    word: &'static str,
    flag: &Arc<AtomicBool>,
) -> JoinHandle<String> {
    let errors = BufReader::new(errors.expect("it is piped"));
    let flag = flag.clone();
    thread::spawn(move || {
        let mut last = String::new();
        for line in errors.lines().map_while(Result::ok) {
            if line.starts_with(word) {
                flag.store(true, Relaxed);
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
    // 33 ms at a time, and room for half a second.
    command.args(["--period-size=4096", "--buffer-size=65536"]);
    command
}

fn aplay() -> Command {
    let mut command = alsa("aplay", SOUND_OUT);
    // 8 ms at a time.
    command.args(["--period-size=1024", &format!("--buffer-size={LEAD}")]);
    command
}

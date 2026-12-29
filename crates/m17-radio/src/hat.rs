//! What connects M17's SX1255 board to a Raspberry Pi, as Linux shows it once the board's
//! overlay is loaded (<https://github.com/M17-Project/SX1255_HAT-hw>, `sw/README.md`).
//!
//! It has never been tried with a board.

use crate::sx1255::{Bus, SAMPLE_RATE, unpack};
use gpiocdev::{Request, line::Value};
use num_complex::Complex32;
use spidev::{SpiModeFlags, Spidev, SpidevOptions, SpidevTransfer};
use std::{
    io::{self, BufRead, BufReader, Read},
    os::unix::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const SPI: &str = "/dev/spidev0.0";
/// The chip takes ten times this.
const SPI_HZ: u32 = 1_000_000;
/// Found by its name, which comes with the board. On a Pi without one, whatever is at this
/// pin is left alone.
const RESET_LINE: &str = "SX1255_RESET";
/// The board's overlay calls the sound card so. Its device 0 is the receiver.
const SOUND: &str = "hw:SX1255,0";

/// Samples in a block: 40 ms.
const BLOCK: usize = SAMPLE_RATE as usize / 25;
const SAMPLE_BYTES: usize = 8;
/// Blocks that may wait here: a second.
const WAITING: usize = 25;
/// Longer than `arecord` takes to start.
const PATIENCE: Duration = Duration::from_secs(3);

/// SPI and the reset pin.
pub struct Wires {
    spi: Spidev,
    reset: Request,
    reset_offset: u32,
}

impl Wires {
    /// Only one program at a time gets the reset pin.
    pub fn open() -> io::Result<Self> {
        let mut spi = Spidev::open(SPI).map_err(|e| within(SPI, &e))?;
        let options = SpidevOptions::new()
            .bits_per_word(8)
            .max_speed_hz(SPI_HZ)
            .mode(SpiModeFlags::SPI_MODE_0)
            .build();
        spi.configure(&options).map_err(|e| within(SPI, &e))?;
        let line = gpiocdev::find_named_line(RESET_LINE)
            .ok_or_else(|| io::Error::other(format!("there is no pin named {RESET_LINE}")))?;
        let reset = Request::builder()
            .with_consumer("hotspot")
            .with_found_line(&line)
            .as_output(Value::Inactive)
            .request()
            .map_err(|e| within(RESET_LINE, &e))?;
        Ok(Wires {
            spi,
            reset,
            reset_offset: line.info.offset,
        })
    }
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
        let value = if high { Value::Active } else { Value::Inactive };
        self.reset
            .set_value(self.reset_offset, value)
            .map(|_| ())
            .map_err(|e| within(RESET_LINE, &e))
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
        let mut program = command
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Ctrl-C in a terminal is for the hotspot, which then ends this.
            .process_group(0)
            .spawn()?;
        let mut output = program.stdout.take().expect("it is piped");
        let errors = BufReader::new(program.stderr.take().expect("it is piped"));
        let lost = Arc::new(AtomicBool::new(false));
        let (send, blocks) = sync_channel(WAITING);
        thread::spawn(move || {
            let mut block = vec![0; BLOCK * SAMPLE_BYTES];
            while output.read_exact(&mut block).is_ok() && send.send(block).is_ok() {
                block = vec![0; BLOCK * SAMPLE_BYTES];
            }
        });
        let complaints = thread::spawn({
            let lost = lost.clone();
            move || {
                let mut last = String::new();
                for line in errors.lines().map_while(Result::ok) {
                    if line.starts_with("overrun") {
                        lost.store(true, Relaxed);
                    } else if !line.trim().is_empty() {
                        last = line;
                    }
                }
                last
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
                self.end();
                // Ends with the program.
                let why = self.complaints.take().and_then(|c| c.join().ok());
                let why = why.filter(|w| !w.is_empty());
                Err(io::Error::other(
                    why.unwrap_or_else(|| "arecord ended by itself".into()),
                ))
            }
        }
    }

    /// Whether samples were lost since the last call.
    pub fn overflowed(&self) -> bool {
        self.lost.swap(false, Relaxed)
    }

    fn end(&mut self) {
        // It fails only if the program has ended.
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

impl Drop for Samples {
    fn drop(&mut self) {
        self.end();
    }
}

fn arecord() -> Command {
    let mut command = Command::new("arecord");
    command.args(["-q", "-D", SOUND, "-t", "raw", "-f", "S32_LE", "-c", "2"]);
    // The chip decides the rate. ALSA only wants to be told one.
    command.args(["-r", "48000"]);
    // 33 ms at a time, and room for half a second.
    command.args(["--period-size=4096", "--buffer-size=65536"]);
    command
}

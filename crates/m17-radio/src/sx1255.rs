//! Semtech SX1255, as on M17's board for the Raspberry Pi
//! (<https://github.com/M17-Project/SX1255_HAT-hw>).
//!
//! This sets the chip up over SPI and understands its samples. Only `transmit` puts
//! something on the air, and only on `CHANNELS_HZ`. It has never been tried on a chip.
//!
//! A program that is killed cannot switch the transmitter off again. That is up to
//! `sx1255-watchdog`, a program of its own (`watchdog.rs`). So `transmit` needs a proof
//! that it works, and the end of each transmission gives the one for the next.
//!
//! Registers are from the datasheet, DS.SX1255.W.APP Rev. 3.1 of March 2018, section
//! 5. Section 3.3.3.3 has the frequency step wrong by a factor of two, as the reset
//! value of 434 MHz in section 5.1 shows.

use crate::pluto::{CHANNELS_HZ, TX_MAX_GAIN_DB};
use num_complex::Complex32;
use std::{io, mem::discriminant, ops::RangeInclusive, time::Duration};

/// The reference oscillator of the board. The chip cannot tell which one it has: with
/// another one it would transmit elsewhere, such as at 508 MHz with 36.864 MHz, or at 423.5
/// with 30.72. So `Sx1255` does not before `clocked`.
pub const CRYSTAL_HZ: u32 = 32_000_000;
/// Of the samples in both directions. `BRIDGE` is set to this.
pub const SAMPLE_RATE: u32 = CRYSTAL_HZ / (8 << 5);
/// How far the measured sample rate may be from `SAMPLE_RATE`, and two that say the same from
/// each other. The measurement may be off by 0.2 % more, see `rate`. It says nothing about how
/// accurate the frequency is: 1 % would be 4.4 MHz.
const RATE_TOLERANCE: f64 = 0.01;

/// Whether samples that come so fast can be those of the right crystal.
pub fn fits(rate: f64) -> bool {
    near(rate, SAMPLE_RATE.into())
}

fn near(rate: f64, other: f64) -> bool {
    (rate / other - 1.0).abs() <= RATE_TOLERANCE
}

/// What is known of the crystal from the samples.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Clock {
    Unknown,
    /// Measured twice in a row.
    Fits,
    /// It was about this rate.
    Unfit(f64),
    /// The same, twice in a row. That stays until the chip starts anew.
    Wrong(f64),
}
/// What the synthesizers tune to, in Hz.
const RANGE_HZ: RangeInclusive<f64> = 400e6..=510e6;
/// The receiver is tuned this far below the signal, to keep it away from the DC
/// spike. More would bring it closer to the edges of the band, where the chip's
/// decimator lets in signals from outside.
const LO_OFFSET_HZ: f64 = 20_000.0;
/// Where it can receive, in MHz.
pub const CHANNELS_MHZ: RangeInclusive<f64> = 400.02..=510.0;
/// The most that `ppm` may be, either way. M17's board is good to 0.5 ppm. So a
/// larger value is a mistake, and it would move the transmitter. With this one the signal
/// stays inside its own 12.5 kHz, however wrong the value is.
pub const MAX_PPM: f64 = 3.0;
/// The most gain, in dB.
pub const MAX_GAIN_DB: f64 = 78.0;
/// The lowest transmit gain, in dB below the highest. `TX_MAX_GAIN_DB` is the most that
/// is allowed. If the highest gives the 5 dBm of the datasheet's compression point, that
/// is about -15 dBm. The board's maker measured up to 5 dB more than that point. It has
/// to be measured.
pub const TX_MIN_GAIN_DB: f64 = -39.0;
/// The largest amplitude to transmit. The datasheet asks for less than -3 dB of full
/// scale from a modulator outside the chip (section 6.2.3), and says nothing of its own.
const TX_AMPLITUDE: f32 = 0.7;
/// The watchdog has to act within this time. It needs 0.5 to 0.8 s.
pub const WATCHDOG: Duration = Duration::from_secs(2);

pub const MODE: u8 = 0x00;
/// The bits of `MODE` that mean something. The datasheet calls the others unused, and does
/// not promise what they read.
pub const MODE_BITS: u8 = 0x0F;
pub const RX_FREQUENCY: u8 = 0x01;
pub const TX_FREQUENCY: u8 = 0x04;
/// The lowest byte of the transmitter's frequency. The watchdog counts here each time it
/// has switched off, when nobody hears that. It is set anew for each transmission.
pub(crate) const MARK: u8 = 0x06;
pub const VERSION: u8 = 0x07;
pub const TX_GAIN: u8 = 0x08;
pub const TX_TANK: u8 = 0x09;
pub const TX_FILTER: u8 = 0x0A;
pub const TX_TAPS: u8 = 0x0B;
pub const RX_GAIN: u8 = 0x0C;
pub const RX_FILTER: u8 = 0x0D;
const RX_PLL: u8 = 0x0E;
const LOOPBACK: u8 = 0x10;
pub const STATUS: u8 = 0x11;
const I2S: u8 = 0x12;
pub const BRIDGE: u8 = 0x13;

/// Oscillator on, the rest off.
pub const STANDBY: u8 = 1 << 0;
pub const RECEIVE: u8 = STANDBY | 1 << 1;
/// All of the transmitter but the amplifier at its end.
const TX_FRONT: u8 = 1 << 2;
/// That amplifier. Nothing goes out without it.
pub(crate) const TX_DRIVER: u8 = 1 << 3;
pub const TX_PARTS: u8 = TX_FRONT | TX_DRIVER;
/// In `LOOPBACK`: no loopback, and the output on for the clock of the samples.
const CLOCK_OUT: u8 = 1 << 1;
pub const V1A: u8 = 0x11;
const TX_LOCKED: u8 = 1 << 0;
pub const RX_LOCKED: u8 = 1 << 1;
pub const I2S_ERROR: u8 = 1 << 1;

/// Not what a reset leaves in `RX_FREQUENCY`, which is 0xC0.
const BEFORE_RESET: u8 = 0x3F;

/// How long the oscillator and the synthesizer may take. The datasheet says 0.65 ms.
const LOCK_TRIES: u32 = 100;
const LOCK_PAUSE: Duration = Duration::from_millis(1);

/// The wires to the chip.
pub trait Bus {
    /// Read one register: a byte with the address, and one that comes back. SPI mode
    /// 0, 10 MHz at most.
    fn read(&mut self, address: u8) -> io::Result<u8>;
    /// Write registers that follow each other, in one transfer. The first byte is the
    /// address with the highest bit set.
    fn write(&mut self, address: u8, values: &[u8]) -> io::Result<()>;
    /// Drive the reset pin high, or low.
    fn reset(&mut self, high: bool) -> io::Result<()>;
    fn sleep(&mut self, time: Duration);
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub channel_hz: f64,
    /// How far the board tunes low, in parts per million: `MAX_PPM` at most.
    pub ppm: f64,
    pub gain: Gain,
}

/// Of the receiver, above its lowest gain. The chip has no AGC.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gain {
    /// 0, 12, 24, 36, 42 or 48.
    pub lna_db: u8,
    /// An even number up to 30.
    pub pga_db: u8,
}

impl Default for Gain {
    /// As in jancona/m17. What suits a handheld close by has to be tried.
    fn default() -> Self {
        Gain {
            lna_db: 24,
            pga_db: 0,
        }
    }
}

impl Gain {
    /// The nearest that the chip has, with as much of it as possible at the antenna, where
    /// it hides the noise of what follows.
    pub fn nearest(db: f64) -> Self {
        let db = db.clamp(0.0, MAX_GAIN_DB);
        let lna = [48, 42, 36, 24, 12]
            .into_iter()
            .find(|&l| f64::from(l) <= db);
        let lna_db = lna.unwrap_or(0);
        Gain {
            lna_db,
            pga_db: ((db - f64::from(lna_db)) / 2.0).round() as u8 * 2,
        }
    }

    pub fn db(self) -> u8 {
        self.lna_db + self.pga_db
    }

    /// For `RX_GAIN`.
    pub fn register(self) -> io::Result<u8> {
        // Codes 0 and 7 are not allowed.
        let lna = match self.lna_db {
            48 => 1,
            42 => 2,
            36 => 3,
            24 => 4,
            12 => 5,
            0 => 6,
            other => return Err(invalid(format!("the receiver has no gain of {other} dB"))),
        };
        if self.pga_db > 30 || self.pga_db % 2 != 0 {
            let other = self.pga_db;
            return Err(invalid(format!("the amplifier has no gain of {other} dB")));
        }
        // Bit 0 is the input impedance of 200 ohms, as after a reset.
        Ok((lna << 5) | ((self.pga_db / 2) << 1) | 1)
    }
}

/// What the registers hold while the chip receives.
pub struct Receiving {
    /// From `RX_FREQUENCY` on. The new frequency counts from the last of these bytes on.
    pub frequency: [u8; 3],
    /// The others, in this order, and `MODE` last. The rate must not change while it
    /// receives: tejeez/sxxcvr has seen I and Q change places.
    pub registers: [(u8, u8); 7],
    /// Where the channel then is in the received samples, in Hz.
    pub shift_hz: f64,
}

impl Receiving {
    pub fn new(settings: &Settings) -> io::Result<Self> {
        let (word, shift_hz) = tune(settings.channel_hz, settings.ppm)?;
        let [_, high, middle, low] = word.to_be_bytes();
        Ok(Receiving {
            frequency: [high, middle, low],
            registers: [
                (RX_GAIN, settings.gain.register()?),
                // For less than 100 kHz, the recommended trim, and the narrowest filter in
                // front of the converter, 500 kHz.
                (RX_FILTER, 1 << 5 | 5 << 2 | 3),
                // The narrowest, 75 kHz.
                (RX_PLL, 0),
                (LOOPBACK, CLOCK_OUT),
                // The crystal / (8 * 2^5), see `SAMPLE_RATE`, and the highest bits of each
                // sample first.
                (BRIDGE, 5 << 3 | 1 << 2),
                // Mode B2, which is plain I2S, with a clock of the crystal / 4: 32 bits each
                // for I and Q. The 4 and the 256 above belong together.
                (I2S, 2 << 4 | 2),
                (MODE, RECEIVE),
            ],
            shift_hz,
        })
    }
}

/// Shows that the watchdog has just worked. Only seeing it work makes one, and a
/// transmission uses it up.
#[derive(Debug)]
#[must_use]
pub struct WatchdogProof(());

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TxSettings {
    /// One of `CHANNELS_HZ`.
    pub channel_hz: u32,
    /// How far the board tunes low, in parts per million: `MAX_PPM` at most.
    pub ppm: f64,
    /// From `TX_MIN_GAIN_DB` to `TX_MAX_GAIN_DB`. 0 would be all that the chip has.
    pub gain_db: f64,
}

impl TxSettings {
    /// What to set the frequency and the gain to, if that is allowed.
    fn registers(&self) -> io::Result<(u32, u8)> {
        if !CHANNELS_HZ.contains(&self.channel_hz) {
            let hz = self.channel_hz;
            return Err(invalid(format!("{hz} Hz is not a hotspot channel")));
        }
        check_ppm(self.ppm)?;
        if !(TX_MIN_GAIN_DB..=TX_MAX_GAIN_DB).contains(&self.gain_db) {
            let db = self.gain_db;
            return Err(invalid(format!("a transmit gain of {db} dB")));
        }
        let corrected = f64::from(self.channel_hz) * (1.0 + self.ppm * 1e-6);
        let word = frequency_word(corrected);
        Ok((word, tx_gain(self.gain_db)))
    }
}

/// The register for the highest gain that is not above `db`. The mixer has steps of 2 dB,
/// and the converter in front of it steps of 3 dB. What the mixer lets through of the
/// oscillator does not get weaker with the converter, so that takes as little as possible.
fn tx_gain(db: f64) -> u8 {
    let (mut best, mut least) = (0, -TX_MIN_GAIN_DB);
    for converter in 0..=3 {
        for mixer in 0..=15 {
            let loss = f64::from(3 * converter + 2 * mixer);
            if loss >= -db && loss < least {
                (best, least) = ((3 - converter) << 4 | (15 - mixer), loss);
            }
        }
    }
    best
}

/// A chip that answers. Its transmitter is off until `transmit`, and after a drop.
pub struct Sx1255<B: Bus> {
    bus: B,
    /// Whether the samples come as fast as with the right crystal.
    clock: Clock,
    /// The last measurement.
    measured: Option<f64>,
    /// Why there has been none for long.
    unmeasured: Option<String>,
    /// What the registers have to hold, but for those of the transmitter.
    expected: Vec<(u8, u8)>,
    /// What the transmitter's frequency holds once the watchdog has counted in its last
    /// byte, `MARK`.
    marked: Option<[u8; 3]>,
    /// The frequency's register while it transmits.
    on_air: Option<u32>,
    /// It could not be switched off in any other way than by holding it in reset.
    held: bool,
}

impl<B: Bus> Sx1255<B> {
    /// Resets the chip, and sees that the reset pin does that: it is the last resort when SPI
    /// fails, here and for the watchdog.
    pub fn new(bus: B) -> io::Result<Self> {
        let mut chip = Sx1255 {
            bus,
            clock: Clock::Unknown,
            measured: None,
            unmeasured: None,
            expected: Vec::new(),
            marked: None,
            on_air: None,
            held: false,
        };
        // First of all, whatever another program has left behind.
        chip.reset()?;
        match chip.bus.read(VERSION)? {
            V1A => {}
            // What the wires say if nothing drives them.
            0x00 | 0xFF => return Err(invalid("no SX1255 answers".into())),
            other => {
                return Err(invalid(format!(
                    "an SX1255 of unknown version {other:#04x}"
                )));
            }
        }
        // Off, even if the pin does nothing.
        chip.standby()?;
        chip.put(RX_FREQUENCY, BEFORE_RESET)?;
        chip.reset()?;
        if chip.bus.read(RX_FREQUENCY)? == BEFORE_RESET {
            return Err(invalid("the reset pin does not reset the SX1255".into()));
        }
        chip.standby()?;
        Ok(chip)
    }

    fn reset(&mut self) -> io::Result<()> {
        // 0.1 ms and 5 ms are enough, section 6.2.2, and this is twice that.
        self.bus.reset(true)?;
        self.bus.sleep(Duration::from_millis(1));
        self.bus.reset(false)?;
        self.bus.sleep(Duration::from_millis(11));
        Ok(())
    }

    /// Everything off but the oscillator, and the lowest transmit gain.
    fn standby(&mut self) -> io::Result<()> {
        // There are no samples any more.
        (self.clock, self.measured) = (Clock::Unknown, None);
        self.unmeasured = None;
        self.expected = vec![(MODE, STANDBY)];
        self.silence()
    }

    /// What `MODE` holds while the transmitter is off.
    fn mode(&self) -> u8 {
        let mode = self.expected.iter().find(|(a, _)| *a == MODE);
        mode.map_or(STANDBY, |(_, value)| *value)
    }

    /// Switch the transmitter off, whatever it did.
    pub fn silence(&mut self) -> io::Result<()> {
        (self.marked, self.on_air) = (None, None);
        // Try both even if one fails.
        let mode = self.put(MODE, self.mode());
        let gain = self.put(TX_GAIN, 0);
        let result = mode.and(gain);
        if result.is_err() {
            // This takes no SPI. The receiver is off then, too, and `check` says so.
            self.held = true;
            let _ = self.bus.reset(true);
        }
        result
    }

    /// Tell it how many samples a second come, each time that has been measured since
    /// `receive`. The chip can transmit only once that has fitted `SAMPLE_RATE` twice in a
    /// row. A NaN stands for measurements that are missing. Returns whether `clock` says something new.
    pub fn clocked(&mut self, rate: f64) -> bool {
        let before = self.clock;
        let last = self.measured.replace(rate);
        let told = !rate.is_nan() && self.unmeasured.take().is_some();
        self.clock = match before {
            Clock::Wrong(_) => before,
            // Once is not enough, neither for this nor for `Wrong`.
            _ if fits(rate) && last.is_some_and(fits) => Clock::Fits,
            _ if fits(rate) => before,
            // A place where measurements are missing. It says nothing, but nothing goes past it.
            _ if rate.is_nan() => before,
            _ if last.is_some_and(|last| near(rate, last) && !fits(last)) => Clock::Wrong(rate),
            // A crystal does not change while the chip runs, and a new start begins with
            // `Unknown`. So one that does not fit is a busy computer or lost samples. If it
            // were the chip, `check` and `on_air` would see it in the registers.
            Clock::Fits => before,
            _ => Clock::Unfit(rate),
        };
        told || discriminant(&before) != discriminant(&self.clock)
    }

    /// Tell it why nothing could be measured for long. Returns whether `clock` says something
    /// new, which is once, until something is measured.
    pub fn unclocked(&mut self, why: String) -> bool {
        let new = self.clock == Clock::Unknown && self.unmeasured.is_none();
        if new {
            self.unmeasured = Some(why);
        }
        new
    }

    /// Whether the samples show that the crystal is the right one, or why not.
    pub fn clock(&self) -> io::Result<()> {
        let sends = |rate: f64| {
            let rate = (rate / 1e3).round() * 1e3;
            format!("the SX1255 sends about {rate:.0} samples a second and not {SAMPLE_RATE}")
        };
        let why = match self.clock {
            Clock::Fits => return Ok(()),
            Clock::Unknown => {
                let why = self.unmeasured.as_ref();
                let why = why.map_or(String::new(), |why| format!(": {why}"));
                format!("the sample rate of the SX1255 is not measured yet{why}")
            }
            Clock::Unfit(rate) => sends(rate),
            Clock::Wrong(rate) => format!(
                "{}, again and again, so its crystal is not one of {} MHz",
                sends(rate),
                CRYSTAL_HZ / 1_000_000
            ),
        };
        Err(invalid(why))
    }

    /// Whether nothing but a new start can change what `clock` says.
    pub fn has_wrong_crystal(&self) -> bool {
        matches!(self.clock, Clock::Wrong(_))
    }

    /// Set up the transmitter, which has to be off: the frequency must never change while
    /// the amplifier is on.
    fn prepare(&mut self, word: u32) -> io::Result<()> {
        let bytes = word.to_be_bytes();
        self.bus.write(TX_FREQUENCY, &bytes[1..])?;
        // It is so since `receive`, but a broken transfer could have changed it.
        self.put(LOOPBACK, CLOCK_OUT)?;
        // The first two as the datasheet recommends: that includes the narrowest filter
        // behind the converter, 209 kHz to each side.
        self.put(TX_TANK, 4 << 3 | 4)?;
        self.put(TX_FILTER, 3 << 5)?;
        // The narrowest in the converter, 290 kHz.
        self.put(TX_TAPS, 5)?;
        self.verify_frequency(word)
    }

    /// Switch the transmitter on. The chip has to be receiving, and goes on with it.
    /// Samples have to be on their way already, or the watchdog switches off again.
    ///
    /// It stays on until `silence`, `leave_to_watchdog` or a drop, or if this fails.
    pub fn transmit(&mut self, settings: &TxSettings, _proof: WatchdogProof) -> io::Result<()> {
        let on = self.switch_on(settings);
        if on.is_err() {
            let _ = self.silence();
        }
        on
    }

    fn switch_on(&mut self, settings: &TxSettings) -> io::Result<()> {
        let (word, gain) = settings.registers()?;
        if self.mode() != RECEIVE {
            return Err(invalid("the SX1255 has no clock for the samples".into()));
        }
        self.clock()?;
        self.silence()?;
        self.prepare(word)?;
        // A chip that has reset itself would not take the samples as they are. If it does so
        // after this, the frequency below shows it.
        self.check()?;
        // The amplifier only once the oscillator is where it should be. The chip has a bit
        // for each, and libsx1255 does it in this order, too.
        self.put(MODE, RECEIVE | TX_FRONT)?;
        self.wait_for(TX_LOCKED, "transmitter")?;
        // A chip that has reset itself locks, too, but elsewhere.
        self.verify_frequency(word)?;
        self.put(MODE, RECEIVE | TX_PARTS)?;
        // `put` has read `MODE` back. This once more, before there is more power than the
        // least.
        self.verify_frequency(word)?;
        self.on_air = Some(word);
        self.put(TX_GAIN, gain)
    }

    /// Whether it still transmits. An error if not.
    pub fn on_air(&mut self) -> io::Result<()> {
        if self.bus.read(MODE)? & TX_PARTS != TX_PARTS {
            return Err(invalid("something switched the transmitter off".into()));
        }
        if self.bus.read(STATUS)? & TX_LOCKED == 0 {
            return Err(invalid("the transmitter's oscillator lost its lock".into()));
        }
        // Not if samples have shown meanwhile that this is wrong.
        self.clock()?;
        // Nobody else should write it, but this is where the signal is.
        self.on_air
            .map_or(Ok(()), |word| self.verify_frequency(word))
    }

    /// Take everything off the air, but leave the transmitter's oscillator to the watchdog
    /// to switch off, to see whether it works. Nothing goes out meanwhile. There must be
    /// no more samples on their way. Then ask `watched`, and whatever comes of it, end
    /// with `silence`. Before `clocked` this is an error, as the oscillator might run
    /// anywhere.
    pub fn leave_to_watchdog(&mut self, settings: &TxSettings) -> io::Result<()> {
        // First of all.
        self.silence()?;
        self.clock()?;
        let (word, _) = settings.registers()?;
        self.prepare(word)?;
        self.put(MODE, self.mode() | TX_FRONT)?;
        let [_, high, middle, low] = word.to_be_bytes();
        self.marked = Some([high, middle, low.wrapping_add(1)]);
        Ok(())
    }

    /// Whether the watchdog has switched off since `leave_to_watchdog`.
    pub fn watched(&mut self) -> io::Result<Option<WatchdogProof>> {
        // In this order, as the watchdog marks last.
        let mark = self.bus.read(MARK)?;
        let off = self.bus.read(MODE)? & MODE_BITS == self.mode();
        // A chip that has reset itself is off, too, and its last byte could be the right one
        // by chance. The others are not those of any channel then.
        let high = self.bus.read(TX_FREQUENCY)?;
        let middle = self.bus.read(TX_FREQUENCY + 1)?;
        let marked = self.marked == Some([high, middle, mark]);
        Ok((off && marked).then_some(WatchdogProof(())))
    }

    /// Returns where the channel then is in the received samples, in Hz.
    ///
    /// The chip drives the clock of the samples, and only from here on. How fast they come
    /// is for `clocked`.
    pub fn receive(&mut self, settings: &Settings) -> io::Result<f64> {
        let setup = Receiving::new(settings)?;
        self.standby()?;
        self.bus.write(RX_FREQUENCY, &setup.frequency)?;
        for (address, value) in (RX_FREQUENCY..).zip(setup.frequency) {
            self.expect(address, value)?;
        }
        for (address, value) in setup.registers {
            self.set(address, value)?;
        }
        if let Err(e) = self.wait_for(RX_LOCKED, "receiver") {
            self.standby()?;
            return Err(e);
        }
        self.check().map(|()| setup.shift_hz)
    }

    fn wait_for(&mut self, lock: u8, whose: &str) -> io::Result<()> {
        for _ in 0..LOCK_TRIES {
            if self.bus.read(STATUS)? & lock != 0 {
                return Ok(());
            }
            self.bus.sleep(LOCK_PAUSE);
        }
        Err(invalid(format!("the {whose}'s oscillator does not lock")))
    }

    /// Whether the chip is still set up as it was. A dip of the supply resets it, and
    /// then it is silent. Call it now and then. The transmitter does not matter here.
    pub fn check(&mut self) -> io::Result<()> {
        if self.held {
            return Err(invalid("the SX1255 had to be held in reset".into()));
        }
        for i in 0..self.expected.len() {
            let (address, value) = self.expected[i];
            let got = self.bus.read(address)?;
            let ours = match address {
                MODE => MODE_BITS & !TX_PARTS,
                // The rest of this register is not ours to write.
                BRIDGE => !I2S_ERROR,
                _ => 0xFF,
            };
            if got & ours != value {
                return Err(differs(address, value, got));
            }
        }
        if self.expected.contains(&(MODE, RECEIVE)) {
            if self.bus.read(STATUS)? & RX_LOCKED == 0 {
                return Err(invalid("the receiver's oscillator lost its lock".into()));
            }
            if self.bus.read(BRIDGE)? & I2S_ERROR != 0 {
                return Err(invalid("the chip sends no samples".into()));
            }
        }
        Ok(())
    }

    /// Write a register, and see that it took it.
    fn put(&mut self, address: u8, value: u8) -> io::Result<()> {
        self.bus.write(address, &[value])?;
        self.verify(address, value)
    }

    fn verify_frequency(&mut self, word: u32) -> io::Result<()> {
        let bytes = word.to_be_bytes();
        for (address, value) in (TX_FREQUENCY..).zip(&bytes[1..]) {
            self.verify(address, *value)?;
        }
        Ok(())
    }

    fn verify(&mut self, address: u8, value: u8) -> io::Result<()> {
        let got = self.bus.read(address)?;
        let ours = if address == MODE { MODE_BITS } else { 0xFF };
        if got & ours != value {
            return Err(differs(address, value, got));
        }
        Ok(())
    }

    /// The same for one that has to stay so.
    fn set(&mut self, address: u8, value: u8) -> io::Result<()> {
        self.bus.write(address, &[value])?;
        self.expect(address, value)
    }

    fn expect(&mut self, address: u8, value: u8) -> io::Result<()> {
        self.verify(address, value)?;
        self.expected.retain(|(a, _)| *a != address);
        self.expected.push((address, value));
        Ok(())
    }
}

impl<B: Bus> Drop for Sx1255<B> {
    fn drop(&mut self) {
        // Asleep, with the oscillator off, too. There is nobody to tell if it fails, and
        // then a reset switches the transmitter off.
        let asleep = self
            .bus
            .write(MODE, &[0])
            .and_then(|()| self.bus.read(MODE));
        if !asleep.is_ok_and(|mode| mode & MODE_BITS == 0) {
            let _ = self.bus.reset(true);
            self.bus.sleep(Duration::from_millis(1));
        }
    }
}

/// The frequency register for a channel, and where the channel then is in the received
/// samples. See `pluto::tuning`.
fn tune(channel_hz: f64, ppm: f64) -> io::Result<(u32, f64)> {
    check_ppm(ppm)?;
    let lo_hz = channel_hz - LO_OFFSET_HZ;
    if !RANGE_HZ.contains(&lo_hz) || !RANGE_HZ.contains(&channel_hz) {
        return Err(invalid(format!(
            "the SX1255 cannot tune to {channel_hz} Hz"
        )));
    }
    let word = frequency_word(lo_hz);
    let corrected = channel_hz * (1.0 + ppm * 1e-6);
    Ok((word, corrected - f64::from(word) * STEP_HZ))
}

fn check_ppm(ppm: f64) -> io::Result<()> {
    if !(-MAX_PPM..=MAX_PPM).contains(&ppm) {
        return Err(invalid(format!(
            "a correction of {ppm} ppm, and an SX1255 may have {MAX_PPM} at most"
        )));
    }
    Ok(())
}

/// Of the frequency registers: 30.5 Hz.
const STEP_HZ: f64 = CRYSTAL_HZ as f64 / (1 << 20) as f64;

pub fn frequency_word(hz: f64) -> u32 {
    (hz / STEP_HZ).round() as u32
}

/// Samples as ALSA delivers them, `S32_LE` with I on the left and Q on the right. Takes
/// whole samples only, and leaves out what is behind the last one.
pub fn unpack(bytes: &[u8], iq: &mut Vec<Complex32>) {
    let (samples, _) = bytes.as_chunks::<4>();
    let part = |b: [u8; 4]| i32::from_le_bytes(b) as f32 / 2f32.powi(31);
    let (pairs, _) = samples.as_chunks::<2>();
    iq.extend(
        pairs
            .iter()
            .map(|[i, q]| Complex32::new(part(*i), part(*q))),
    );
}

/// The other way round, from an amplitude of 1 at most.
pub fn pack(iq: &[Complex32]) -> Vec<u8> {
    // Any larger one, or none that is a number, must not become something else.
    let part = |x: f32| (f64::from(x.clamp(-1.0, 1.0) * TX_AMPLITUDE) * 2f64.powi(31)) as i32;
    iq.iter()
        .flat_map(|z| [part(z.re), part(z.im)])
        .flat_map(i32::to_le_bytes)
        .collect()
}

fn differs(address: u8, wanted: u8, got: u8) -> io::Error {
    invalid(format!(
        "register {address:#04x} of the SX1255 holds {got:#04x} and not {wanted:#04x}"
    ))
}

fn invalid(why: String) -> io::Error {
    io::Error::other(why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frequency_becomes_the_datasheets_register_value() {
        // Table 2-4 has this step.
        assert!((STEP_HZ - 30.5).abs() < 0.02);
        // The first value in tejeez/sxxcvr, for 433.92 MHz with 32 MHz.
        assert_eq!(frequency_word(433.92e6), 0xD8_F5C3);
        assert_eq!(SAMPLE_RATE, 125_000);
    }

    #[test]
    fn the_rounding_of_the_frequency_is_made_up_for() {
        for (channel, ppm) in [(441.15e6, 0.0), (440.925e6, 2.5), (441.175e6, -3.0)] {
            let (word, shift) = tune(channel, ppm).unwrap();
            let lo = f64::from(word) * 32e6 / 1_048_576.0;
            assert!((lo + shift - channel * (1.0 + ppm * 1e-6)).abs() < 1e-3);
            assert!((shift - channel * ppm * 1e-6 - 20e3).abs() < 15.3);
        }
    }

    #[test]
    fn the_nearest_gain_is_one_that_exists() {
        for (db, lna, pga) in [
            (0.0, 0, 0),
            (11.0, 0, 12),
            (12.0, 12, 0),
            (24.4, 24, 0),
            (35.0, 24, 12),
            (41.9, 36, 6),
            (45.0, 42, 4),
            (60.0, 48, 12),
            (78.0, 48, 30),
            (99.0, 48, 30),
            (-5.0, 0, 0),
        ] {
            let gain = Gain::nearest(db);
            assert_eq!((gain.lna_db, gain.pga_db), (lna, pga), "{db}");
        }
        for tenth in 0..=780 {
            let db = f64::from(tenth) / 10.0;
            let gain = Gain::nearest(db);
            gain.register().unwrap();
            assert!((f64::from(gain.db()) - db).abs() <= 1.0, "{db}: {gain:?}");
        }
        Gain::default().register().unwrap();
    }

    /// Never more power than was asked for, and at most 2 dB less.
    #[test]
    fn the_transmit_gain_is_one_that_exists() {
        let db = |register: u8| {
            assert!(register <= 0x3F, "a test mode");
            3 * i32::from(register >> 4) + 2 * i32::from(register & 0xF) - 39
        };
        for (wanted, register) in [
            (-39.0, 0x00),
            (-38.9, 0x00),
            (-30.0, 0x30),
            (-29.0, 0x22),
            (-20.0, 0x35),
        ] {
            assert_eq!(tx_gain(wanted), register, "{wanted}");
        }
        for tenth in -390..=-200 {
            let wanted = f64::from(tenth) / 10.0;
            let got = f64::from(db(tx_gain(wanted)));
            assert!(got <= wanted && got > wanted - 2.0, "{wanted}: {got}");
        }
    }

    #[test]
    fn it_transmits_nowhere_else_and_with_no_more_power() {
        let fine = TxSettings {
            channel_hz: 441_150_000,
            ppm: 0.0,
            gain_db: -30.0,
        };
        for channel_hz in CHANNELS_HZ {
            for ppm in [-3.0, 0.0, 2.5, 3.0] {
                let settings = TxSettings {
                    channel_hz,
                    ppm,
                    ..fine
                };
                let (word, _) = settings.registers().unwrap();
                let hz = f64::from(word) * STEP_HZ;
                assert!((hz - f64::from(channel_hz) * (1.0 + ppm * 1e-6)).abs() < 15.3);
            }
        }
        for channel_hz in [0, 441_000_000, 441_150_001, 435_000_000, 446_000_000] {
            assert!(TxSettings { channel_hz, ..fine }.registers().is_err());
        }
        for ppm in [3.01, -3.01, 20.0, f64::NAN, f64::INFINITY] {
            assert!(TxSettings { ppm, ..fine }.registers().is_err());
        }
        for gain_db in [-19.9, 0.0, 5.0, -39.1, f64::NAN] {
            assert!(TxSettings { gain_db, ..fine }.registers().is_err());
        }
    }

    #[test]
    fn samples_to_send_have_i_first_and_never_wrap() {
        let mut back = Vec::new();
        unpack(&pack(&[Complex32::new(0.5, -1.0)]), &mut back);
        assert!((back[0] - Complex32::new(0.35, -0.7)).norm() < 1e-6);
        back.clear();
        let wild = [
            Complex32::new(3.0, -3.0),
            Complex32::new(f32::INFINITY, f32::NAN),
        ];
        unpack(&pack(&wild), &mut back);
        assert!((back[0] - Complex32::new(0.7, -0.7)).norm() < 1e-6);
        assert!((back[1] - Complex32::new(0.7, 0.0)).norm() < 1e-6);
    }

    #[test]
    fn it_tunes_to_all_that_it_promises() {
        for mhz in [*CHANNELS_MHZ.start(), *CHANNELS_MHZ.end()] {
            tune(mhz * 1e6, 0.0).unwrap();
        }
    }

    #[test]
    fn what_it_cannot_tune_to_is_refused() {
        for (channel, ppm) in [
            (400.01e6, 0.0),
            (510.1e6, 0.0),
            (f64::NAN, 0.0),
            (f64::INFINITY, 0.0),
            (-441e6, 0.0),
            (441e6, 3.01),
            (441e6, -3.01),
            (441e6, f64::NAN),
        ] {
            assert!(tune(channel, ppm).is_err(), "{channel} {ppm}");
        }
    }
}

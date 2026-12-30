//! Semtech SX1255, as on M17's board for the Raspberry Pi
//! (<https://github.com/M17-Project/SX1255_HAT-hw>).
//!
//! This sets the chip up over SPI and understands its samples. It only receives:
//! nothing here can switch the transmitter on. It has never been tried on a chip.
//!
//! Registers are from the datasheet, DS.SX1255.W.APP Rev. 3.1 of March 2018, section
//! 5. Section 3.3.3.3 has the frequency step wrong by a factor of two, as the reset
//! value of 434 MHz in section 5.1 shows.

use num_complex::Complex32;
use std::{io, ops::RangeInclusive, time::Duration};

/// Of the samples in both directions.
pub const SAMPLE_RATE: u32 = 125_000;
/// Of the board's reference oscillator.
const CRYSTAL_HZ: f64 = 32e6;
/// What the synthesizers tune to, in Hz.
const RANGE_HZ: RangeInclusive<f64> = 400e6..=510e6;
/// The receiver is tuned this far below the signal, to keep it away from the DC
/// spike. More would bring it closer to the edges of the band, where the chip's
/// decimator lets in signals from outside.
const LO_OFFSET_HZ: f64 = 20_000.0;
/// Where it can receive, in MHz.
pub const CHANNELS_MHZ: RangeInclusive<f64> = 400.02..=510.0;
/// The most gain, in dB.
pub const MAX_GAIN_DB: f64 = 78.0;

const MODE: u8 = 0x00;
const RX_FREQUENCY: u8 = 0x01;
const VERSION: u8 = 0x07;
const TX_GAIN: u8 = 0x08;
const RX_GAIN: u8 = 0x0C;
const RX_FILTER: u8 = 0x0D;
const RX_PLL: u8 = 0x0E;
const LOOPBACK: u8 = 0x10;
const STATUS: u8 = 0x11;
const I2S: u8 = 0x12;
const BRIDGE: u8 = 0x13;

/// Oscillator on, the rest off.
const STANDBY: u8 = 1 << 0;
const RECEIVE: u8 = STANDBY | 1 << 1;
/// Both parts of the transmitter are bits 2 and 3 of `MODE`.
const V1A: u8 = 0x11;
const RX_LOCKED: u8 = 1 << 1;
const I2S_ERROR: u8 = 1 << 1;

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
    /// How far the board tunes low, in parts per million.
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

    fn register(self) -> io::Result<u8> {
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

/// A chip that answers, with its transmitter off.
pub struct Sx1255<B: Bus> {
    bus: B,
    /// What the registers have to hold.
    expected: Vec<(u8, u8)>,
}

impl<B: Bus> Sx1255<B> {
    /// Resets the chip.
    pub fn new(bus: B) -> io::Result<Self> {
        let mut chip = Sx1255 {
            bus,
            expected: Vec::new(),
        };
        // 0.1 ms and 5 ms are enough, section 6.2.2.
        chip.bus.reset(true)?;
        chip.bus.sleep(Duration::from_millis(1));
        chip.bus.reset(false)?;
        chip.bus.sleep(Duration::from_millis(10));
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
        chip.standby()?;
        Ok(chip)
    }

    /// Everything off but the oscillator, and the lowest transmit gain.
    fn standby(&mut self) -> io::Result<()> {
        self.expected.clear();
        // Try both even if one fails.
        let mode = self.set(MODE, STANDBY);
        let gain = self.set(TX_GAIN, 0);
        mode.and(gain)
    }

    /// Returns where the channel then is in the received samples, in Hz.
    ///
    /// The chip drives the clock of the samples, and only from here on.
    pub fn receive(&mut self, settings: &Settings) -> io::Result<f64> {
        let (word, shift_hz) = tune(settings.channel_hz, settings.ppm)?;
        let gain = settings.gain.register()?;
        // The rate must not change while it receives: tejeez/sxxcvr has seen I and Q
        // change places.
        self.standby()?;
        // The new frequency counts from the last of these bytes on.
        let bytes = word.to_be_bytes();
        self.bus.write(RX_FREQUENCY, &bytes[1..])?;
        for (address, value) in (RX_FREQUENCY..).zip(&bytes[1..]) {
            self.expect(address, *value)?;
        }
        self.set(RX_GAIN, gain)?;
        // For less than 100 kHz, the recommended trim, and the narrowest filter in front
        // of the converter, 500 kHz.
        self.set(RX_FILTER, 1 << 5 | 5 << 2 | 3)?;
        // The narrowest, 75 kHz.
        self.set(RX_PLL, 0)?;
        // No loopback, and the clock output on, which is the clock of the samples.
        self.set(LOOPBACK, 1 << 1)?;
        // 32 MHz / (8 * 2^5) = 125 kS/s, and the highest bits of each sample first.
        self.set(BRIDGE, 5 << 3 | 1 << 2)?;
        // Mode B2, which is plain I2S, with a clock of 32 MHz / 4: 32 bits each for I
        // and Q.
        self.set(I2S, 2 << 4 | 2)?;
        self.set(MODE, RECEIVE)?;
        for _ in 0..LOCK_TRIES {
            if self.bus.read(STATUS)? & RX_LOCKED != 0 {
                return self.check().map(|()| shift_hz);
            }
            self.bus.sleep(LOCK_PAUSE);
        }
        self.standby()?;
        Err(invalid("the receiver's oscillator does not lock".into()))
    }

    /// Whether the chip is still set up as it was. A dip of the supply resets it, and
    /// then it is silent. Call it now and then.
    pub fn check(&mut self) -> io::Result<()> {
        for i in 0..self.expected.len() {
            let (address, value) = self.expected[i];
            let got = self.bus.read(address)?;
            // The rest of this register is not ours to write.
            let ours = if address == BRIDGE { !I2S_ERROR } else { 0xFF };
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
    fn set(&mut self, address: u8, value: u8) -> io::Result<()> {
        self.bus.write(address, &[value])?;
        self.expect(address, value)
    }

    fn expect(&mut self, address: u8, value: u8) -> io::Result<()> {
        let got = self.bus.read(address)?;
        if got != value {
            return Err(differs(address, value, got));
        }
        self.expected.retain(|(a, _)| *a != address);
        self.expected.push((address, value));
        Ok(())
    }
}

impl<B: Bus> Drop for Sx1255<B> {
    fn drop(&mut self) {
        // Asleep, with the oscillator off, too. There is nobody to tell if it fails.
        let _ = self.bus.write(MODE, &[0]);
    }
}

/// The frequency register for a channel, and where the channel then is in the received
/// samples. See `pluto::tuning`.
fn tune(channel_hz: f64, ppm: f64) -> io::Result<(u32, f64)> {
    if !(-200.0..=200.0).contains(&ppm) {
        return Err(invalid(format!("a correction of {ppm} ppm")));
    }
    let lo_hz = channel_hz - LO_OFFSET_HZ;
    if !RANGE_HZ.contains(&lo_hz) || !RANGE_HZ.contains(&channel_hz) {
        return Err(invalid(format!(
            "the SX1255 cannot tune to {channel_hz} Hz"
        )));
    }
    let word = frequency_word(lo_hz, CRYSTAL_HZ);
    let corrected = channel_hz * (1.0 + ppm * 1e-6);
    Ok((word, corrected - f64::from(word) * step(CRYSTAL_HZ)))
}

fn step(crystal_hz: f64) -> f64 {
    crystal_hz / f64::from(1 << 20)
}

fn frequency_word(hz: f64, crystal_hz: f64) -> u32 {
    (hz / step(crystal_hz)).round() as u32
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

    /// The datasheet's own example, the reset value of the frequency registers.
    #[test]
    fn a_frequency_becomes_the_datasheets_register_value() {
        assert_eq!(frequency_word(434e6, 36e6), 0xC0_E38E);
        assert!((step(36e6) - 34.3323).abs() < 1e-4);
        // The first value in tejeez/sxxcvr, for 433.92 MHz with 32 MHz.
        assert_eq!(frequency_word(433.92e6, 32e6), 0xD8_F5C3);
    }

    #[test]
    fn the_rounding_of_the_frequency_is_made_up_for() {
        for (channel, ppm) in [(441.15e6, 0.0), (440.925e6, 2.5), (441.175e6, -20.0)] {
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
            (441e6, 201.0),
            (441e6, f64::NAN),
        ] {
            assert!(tune(channel, ppm).is_err(), "{channel} {ppm}");
        }
    }
}

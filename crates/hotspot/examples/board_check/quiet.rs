//! The wires to the chip, for a program that never transmits.
//!
//! Whoever has these cannot switch any part of the transmitter on, whatever he writes. It is
//! off from the first access on, and when this is dropped, which is so after an error and a
//! panic, too. The transmit gain stays 0, which is the lowest, and so whatever is played goes
//! nowhere.

use m17_radio::sx1255::{
    Bus, MODE, MODE_BITS, STANDBY, TX_FREQUENCY, TX_GAIN, TX_PARTS, frequency_word,
};
use std::{io, time::Duration};

/// One of the ten channels on which the hotspot may transmit. A reset leaves something else in
/// the chip, which is 385.778 MHz with the crystal of these boards.
const CHANNEL_HZ: f64 = 441.15e6;

pub struct Quiet<B: Bus> {
    bus: B,
    /// Whether the chip has shown, at the last try, that its transmitter is off.
    pub off: bool,
}

impl<B: Bus> Quiet<B> {
    /// Switches the transmitter off, whatever another program has left behind.
    pub fn new(bus: B) -> Self {
        let mut quiet = Quiet { bus, off: false };
        // Whoever had the chip in reset until now has let go of it a moment ago. It takes
        // nothing before 5 ms have passed, and its transmitter is off then.
        quiet.bus.sleep(Duration::from_millis(11));
        quiet.off = quiet.switch_off(STANDBY);
        if !quiet.off {
            // This takes no SPI.
            let _ = quiet.pulse();
            quiet.off = quiet.switch_off(STANDBY);
        }
        quiet
    }

    /// Resets the chip, with twice the times of the datasheet's section 6.2.2.
    pub fn pulse(&mut self) -> io::Result<()> {
        self.reset(true)?;
        self.sleep(Duration::from_millis(1));
        self.reset(false)?;
        self.sleep(Duration::from_millis(11));
        Ok(())
    }

    /// Everything off but what `mode` says, the lowest transmit gain, and a frequency that is
    /// allowed. A board's transmit guard that listens to the wires knows the two only once they
    /// have been written. Whether the chip says so, too.
    fn switch_off(&mut self, mode: u8) -> bool {
        let mode = mode & !TX_PARTS;
        let written = self.bus.write(MODE, &[mode]);
        let _ = self.bus.write(TX_GAIN, &[0]);
        let word = frequency_word(CHANNEL_HZ).to_be_bytes();
        let _ = self.bus.write(TX_FREQUENCY, &word[1..]);
        let got = self.bus.read(MODE);
        written.is_ok() && got.is_ok_and(|got| got & MODE_BITS == mode)
    }

    /// Oscillator on, the rest off. Whether the chip says so.
    pub fn standby(&mut self) -> bool {
        self.off = self.switch_off(STANDBY);
        self.off
    }
}

/// Whether this would switch a part of the transmitter on, or raise its gain. In one transfer
/// the chip counts the address up, and the highest bit of it is the one that means writing.
fn transmits(address: u8, values: &[u8]) -> bool {
    let forbidden = |(n, value): (usize, &u8)| {
        let address = (usize::from(address) + n) % 0x80;
        address == usize::from(MODE) && value & TX_PARTS != 0
            || address == usize::from(TX_GAIN) && *value != 0
    };
    values.iter().enumerate().any(forbidden) || address >= 0x80
}

impl<B: Bus> Bus for Quiet<B> {
    fn read(&mut self, address: u8) -> io::Result<u8> {
        self.bus.read(address)
    }

    fn write(&mut self, address: u8, values: &[u8]) -> io::Result<()> {
        if transmits(address, values) {
            return Err(io::Error::other("this program never transmits"));
        }
        self.bus.write(address, values)
    }

    fn reset(&mut self, high: bool) -> io::Result<()> {
        self.bus.reset(high)
    }

    fn sleep(&mut self, time: Duration) {
        self.bus.sleep(time);
    }
}

impl<B: Bus> Drop for Quiet<B> {
    fn drop(&mut self) {
        // Asleep. If the chip does not say so, it stays in reset.
        if !self.switch_off(0) {
            let _ = self.bus.reset(true);
            self.bus.sleep(Duration::from_millis(1));
        }
    }
}

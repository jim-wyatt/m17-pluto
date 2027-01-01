//! What a board is made of, for the real one and for one that is pretended.

use super::silence::Silence;
use m17_phy::Complex32;
use m17_radio::sx1255::Bus;
use std::{
    io::{self, Read},
    path::Path,
};

/// Why there are no wires to the chip.
pub enum Closed {
    /// Another program has it. Nothing may be done then.
    Busy(String),
    Missing(String),
}

/// A line that is only looked at.
pub trait Input {
    /// Whether it is high.
    fn level(&mut self) -> io::Result<bool>;
    /// Whether it was high at any time since the last call, as far as Linux has noticed.
    fn was_high(&mut self) -> io::Result<bool>;
}

/// A line that this program sets, low at first.
pub trait Output {
    fn set(&mut self, high: bool) -> io::Result<()>;
    /// What is really there.
    fn level(&mut self) -> io::Result<bool>;
}

/// What the sound card records.
pub trait Stream {
    /// Appends 40 ms.
    fn read(&mut self, iq: &mut Vec<Complex32>) -> io::Result<()>;
    /// See `m17_radio::hat::Samples`.
    fn measured(&mut self) -> Option<f64>;
    fn unmeasured(&self) -> Option<String>;
    fn overflowed(&self) -> bool;
    /// How many samples Linux has counted.
    fn position(&mut self) -> Option<u64>;
}

pub trait Board {
    type Bus: Bus;
    type Stream: Stream;
    /// Where /dev and /proc are.
    fn root(&self) -> &Path;
    fn open(&mut self) -> Result<Self::Bus, Closed>;
    /// Whether there is a program of that name.
    fn has_program(&self, name: &str) -> bool;
    /// The clock of SPI, by what Linux says, once it is open.
    fn spi_hz(&self) -> Option<u32>;
    fn has_line(&self, name: &str) -> bool;
    /// `None` if the board has none of that name.
    fn input(&self, name: &str) -> io::Result<Option<Box<dyn Input>>>;
    fn output(&self, name: &str) -> io::Result<Option<Box<dyn Output>>>;
    /// The chip has to be receiving already.
    fn record(&mut self) -> io::Result<Self::Stream>;
    /// Plays zeros, and has no way to play anything else. The chip has to be receiving already,
    /// with its transmitter off.
    fn play(&mut self) -> io::Result<Silence>;
    /// The serial port of a transmit guard. Reading never waits.
    fn guard(&mut self, port: &str) -> io::Result<Box<dyn Read>>;
}

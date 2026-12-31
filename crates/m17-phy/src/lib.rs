//! M17 modem DSP.
//!
//! Deterministic and block-based: the output depends only on the samples, not
//! on how they are split into blocks. No I/O and no hardware access.

mod baseband;
pub mod bert;
pub mod filter;
pub mod mixer;
pub mod resample;
pub mod rx;
pub mod tx;

pub use num_complex::Complex32;

pub const SYMBOL_RATE: f32 = 4800.0;
/// Complex sample rate at the modem's edge: the Pluto after its /8 decimator.
pub const IQ_RATE: f32 = 384_000.0;
/// Rate of the FM baseband.
pub const BASEBAND_RATE: f32 = 48_000.0;
/// Ratio between the two.
pub const RATE_RATIO: usize = 8;
/// Baseband samples per symbol.
pub const SPS: usize = 10;
/// Frequency deviation of one symbol unit, so +/-3 is +/-2400 Hz.
pub const HZ_PER_UNIT: f32 = 800.0;

/// What the modem takes and makes, in samples per second.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IqRate {
    /// 48,000. Whoever makes these has to remove what would fold.
    K48,
    /// 125,000: an SX1255 with its usual crystal of 32 MHz. A symbol is 26 1/24 samples
    /// long, and a frame exactly 5000.
    K125,
    /// `IQ_RATE`.
    #[default]
    K384,
}

impl IqRate {
    pub const fn hz(self) -> f32 {
        match self {
            IqRate::K48 => BASEBAND_RATE,
            IqRate::K125 => 125_000.0,
            IqRate::K384 => IQ_RATE,
        }
    }
}

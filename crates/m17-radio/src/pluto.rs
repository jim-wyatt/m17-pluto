//! ADALM-Pluto and compatible AD936x boards. Receive only.
//!
//! The transmitter is on after every boot, so the first thing done with a
//! connection is to switch it off and check that it is off.

use iio::{Context, Direction, InputStream, Result};
use num_complex::Complex32;
use std::time::Duration;

/// Rate of the AD936x, before the FPGA's decimator.
const ADC_RATE: u32 = 3_072_000;
/// Rate delivered to the caller, after the FPGA's /8 decimator.
pub const SAMPLE_RATE: u32 = ADC_RATE / 8;
/// Analogue filter. This is the narrowest the chip offers.
const RF_BANDWIDTH: u32 = 200_000;
/// The largest attenuation the transmitter has.
const TX_OFF_GAIN_DB: f64 = -89.75;

/// 40 ms, one M17 frame.
const BLOCK: usize = SAMPLE_RATE as usize / 25;
/// About 0.6 s of slack in the device for scheduling and USB hiccups.
const KERNEL_BUFFERS: u32 = 16;

/// Status register of the ADC core. The overflow bit is cleared by writing it.
const ADC_STATUS: u32 = 0x8000_0088;
const ADC_OVERFLOW: u32 = 1 << 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Gain {
    /// The chip's slow-attack AGC.
    Auto,
    ManualDb(f64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    /// Local oscillator, not necessarily the wanted signal: see `Receiver`.
    pub lo_hz: u64,
    pub gain: Gain,
}

/// A connected device with its transmitter off.
pub struct Pluto {
    context: Context,
}

impl Pluto {
    pub fn connect(uri: &str) -> Result<Self> {
        let pluto = Pluto {
            context: Context::open(uri, Duration::from_secs(3))?,
        };
        pluto.silence_transmitter()?;
        Ok(pluto)
    }

    pub fn describe(&self) -> String {
        let attr = |name| self.context.attr(name).unwrap_or_else(|| "?".into());
        format!("{}, firmware {}", attr("hw_model"), attr("fw_version"))
    }

    /// Power the TX oscillator down and set the largest attenuation.
    pub fn silence_transmitter(&self) -> Result<()> {
        let phy = self.context.device("ad9361-phy")?;
        let lo = phy.channel("altvoltage1", Direction::Output)?;
        let tx = phy.channel("voltage0", Direction::Output)?;
        // Try both even if one fails.
        let gain = tx.write("hardwaregain", TX_OFF_GAIN_DB);
        lo.write("powerdown", 1)?;
        gain?;
        expect("TX LO powerdown", lo.read_number("powerdown")?, 1.0, 0.0)?;
        expect(
            "TX gain",
            tx.read_number("hardwaregain")?,
            TX_OFF_GAIN_DB,
            0.01,
        )
    }

    pub fn receive(&self, settings: &Settings) -> Result<Receiver<'_>> {
        let phy = self.context.device("ad9361-phy")?;
        let rx = phy.channel("voltage0", Direction::Input)?;
        let lo = phy.channel("altvoltage0", Direction::Output)?;
        let adc = self.context.device("cf-ad9361-lpc")?;
        // Named explicitly: a 2R2T board has a second pair.
        let i = adc.channel("voltage0", Direction::Input)?;
        let q = adc.channel("voltage1", Direction::Input)?;

        rx.write("sampling_frequency", ADC_RATE)?;
        let rate = rx.read_number("sampling_frequency")?;
        expect("ADC rate", rate, ADC_RATE.into(), 2.0)?;
        rx.write("rf_bandwidth", RF_BANDWIDTH)?;
        i.write("sampling_frequency", SAMPLE_RATE)?;
        let rate = i.read_number("sampling_frequency")?;
        expect("decimated rate", rate, SAMPLE_RATE.into(), 1.0)?;

        lo.write("frequency", settings.lo_hz)?;
        expect(
            "RX LO",
            lo.read_number("frequency")?,
            settings.lo_hz as f64,
            10.0,
        )?;
        match settings.gain {
            Gain::Auto => rx.write("gain_control_mode", "slow_attack")?,
            Gain::ManualDb(db) => {
                rx.write("gain_control_mode", "manual")?;
                rx.write("hardwaregain", db)?;
                expect("RX gain", rx.read_number("hardwaregain")?, db, 1.0)?;
            }
        }
        let mut receiver = Receiver {
            stream: adc.stream_iq(i, q, BLOCK, KERNEL_BUFFERS)?,
            rx,
        };
        // Starting the stream always sets the flag.
        receiver.stream.read(|_, _| ())?;
        receiver.overflowed()?;
        Ok(receiver)
    }
}

impl Drop for Pluto {
    fn drop(&mut self) {
        // Nothing here turns the transmitter on. This is only a last check,
        // and there is nobody left to report a failure to.
        let _ = self.silence_transmitter();
    }
}

/// A running receive stream at `SAMPLE_RATE`.
pub struct Receiver<'a> {
    stream: InputStream<'a>,
    rx: iio::Channel<'a>,
}

impl Receiver<'_> {
    /// Wait for the next 40 ms block and append it. Full scale is 1.0.
    pub fn read(&mut self, out: &mut Vec<Complex32>) -> Result<()> {
        out.reserve(BLOCK);
        self.stream.read(|i, q| out.push(Complex32::new(i, q)))
    }

    /// Whether samples were lost since the last call.
    pub fn overflowed(&self) -> Result<bool> {
        let adc = self.stream.device();
        let set = adc.read_register(ADC_STATUS)? & ADC_OVERFLOW != 0;
        if set {
            adc.write_register(ADC_STATUS, ADC_OVERFLOW)?;
        }
        Ok(set)
    }

    /// Current receive gain, which the AGC changes.
    pub fn gain_db(&self) -> Result<f64> {
        self.rx.read_number("hardwaregain")
    }
}

/// The driver rounds or clamps what it cannot do, so check what it did.
fn expect(what: &str, got: f64, want: f64, tolerance: f64) -> Result<()> {
    if (got - want).abs() <= tolerance {
        Ok(())
    } else {
        Err(iio::Error::invalid(format!(
            "{what} is {got}, expected {want}"
        )))
    }
}

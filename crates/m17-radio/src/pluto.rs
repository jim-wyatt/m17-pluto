//! ADALM-Pluto and compatible AD936x boards.
//!
//! The transmitter is on after every boot, so the first thing done with a
//! connection is to switch it off and check that it is off. Only `transmit`
//! switches it on, and only on `CHANNELS_HZ`.
//!
//! A program that is killed cannot switch it off again, nor can one whose cable
//! is pulled. That is up to `device/tx-watchdog.sh`, which runs on the board.

use iio::{Context, Direction, InputStream, OutputStream, REMOTE_BLOCKS, Result};
use num_complex::Complex32;
use std::{
    thread::sleep,
    time::{Duration, Instant},
};

/// Rate of the AD936x, before the FPGA's decimator.
const ADC_RATE: u32 = 3_072_000;
/// Rate delivered to the caller, after the FPGA's /8 decimator.
pub const SAMPLE_RATE: u32 = ADC_RATE / 8;
/// Analogue filter. This is the narrowest the chip offers.
const RF_BANDWIDTH: u32 = 200_000;
/// The largest attenuation the transmitter has.
const TX_OFF_GAIN_DB: f64 = -89.75;
/// The most power anything here transmits with, about -11 dBm. A cable from the
/// transmitter to the receiver is then harmless, which it is not at full power:
/// that is about 9 dBm, and the receiver takes 2.5 dBm.
pub const TX_MAX_GAIN_DB: f64 = -20.0;

/// 40 ms, one M17 frame.
const BLOCK: usize = SAMPLE_RATE as usize / 25;
/// About 0.6 s of slack in the device for scheduling and USB hiccups.
const BUFFERS: usize = 16;

/// The hotspot channels of the SERA 420-450 MHz band plan, in Hz. See
/// docs/configuration.md. Nothing transmits anywhere else.
pub const CHANNELS_HZ: [u32; 10] = [
    440_925_000,
    440_950_000,
    440_975_000,
    441_025_000,
    441_050_000,
    441_075_000,
    441_100_000,
    441_125_000,
    441_150_000,
    441_175_000,
];

/// 20 ms.
const TX_BLOCK: usize = SAMPLE_RATE as usize / 50;
const TX_BUFFERS: usize = 16;
/// Silence sent ahead, in blocks. It is how late the next samples may be, less
/// the first block, which has gone when the caller gets to send any.
const TX_LEAD: usize = 7;
/// Room for the overshoot of the FPGA's interpolation filter.
const TX_AMPLITUDE: f32 = 0.7;
/// The watchdog has to act within this time to pass `check_watchdog`.
const WATCHDOG: Duration = Duration::from_secs(2);

/// Status register of the DAC core, cleared by writing it.
const DAC_STATUS: u32 = 0x8000_0088;
const DAC_UNDERFLOW: u32 = 1 << 0;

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TxSettings {
    /// One of `CHANNELS_HZ`.
    pub channel_hz: u32,
    /// How far the device tunes low, in parts per million.
    pub ppm: f64,
    /// From -89.75 to `TX_MAX_GAIN_DB`. 0 would be about 9 dBm.
    pub gain_db: f64,
    /// Do everything except switch the transmitter on, for tests.
    pub silent: bool,
}

impl TxSettings {
    /// What to tune to, if that is allowed.
    fn lo_hz(&self) -> Result<u64> {
        let refuse = |why: String| Err(iio::Error::invalid(why));
        if !CHANNELS_HZ.contains(&self.channel_hz) {
            return refuse(format!("{} Hz is not a hotspot channel", self.channel_hz));
        }
        if !(-200.0..=200.0).contains(&self.ppm) {
            return refuse(format!("a correction of {} ppm", self.ppm));
        }
        if !(TX_OFF_GAIN_DB..=TX_MAX_GAIN_DB).contains(&self.gain_db) {
            return refuse(format!("a transmit gain of {} dB", self.gain_db));
        }
        Ok((f64::from(self.channel_hz) * (1.0 + self.ppm * 1e-6)).round() as u64)
    }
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
        match (
            self.context.attr("hw_model"),
            self.context.attr("fw_version"),
        ) {
            (Some(model), Some(version)) => format!("{model}, firmware {version}"),
            // Only the board's own library knows these when running on it.
            _ => "AD936x radio".into(),
        }
    }

    /// Power the TX oscillator down and set the largest attenuation.
    pub fn silence_transmitter(&self) -> Result<()> {
        let phy = self.context.device("ad9361-phy")?;
        let lo = phy.channel("altvoltage1", Direction::Output)?;
        let tx = phy.channel("voltage0", Direction::Output)?;
        // Try everything even if something fails.
        let gain = tx.write("hardwaregain", TX_OFF_GAIN_DB);
        // The second transmitter of a 2R2T board, which nothing here uses.
        let second = match phy.channel("voltage1", Direction::Output) {
            Ok(tx2) => tx2.write("hardwaregain", TX_OFF_GAIN_DB),
            Err(_) => Ok(()),
        };
        lo.write("powerdown", 1)?;
        gain?;
        second?;
        expect("TX LO powerdown", lo.read_number("powerdown")?, 1.0, 0.0)?;
        expect(
            "TX gain",
            tx.read_number("hardwaregain")?,
            TX_OFF_GAIN_DB,
            0.01,
        )
    }

    /// Tune and set up everything for transmitting, with the transmitter off.
    fn prepare(&self, lo_hz: u64) -> Result<()> {
        self.silence_transmitter()?;
        let phy = self.context.device("ad9361-phy")?;
        let tx = phy.channel("voltage0", Direction::Output)?;
        let lo = phy.channel("altvoltage1", Direction::Output)?;
        let dac = self.context.device("cf-ad9361-dds-core-lpc")?;
        // The core's own test tones, which it sends while there is no stream.
        // A 2R2T board has eight.
        for n in 0..8 {
            if let Ok(tone) = dac.channel(&format!("altvoltage{n}"), Direction::Output) {
                tone.write("scale", 0)?;
                expect("test tone", tone.read_number("scale")?, 0.0, 0.0)?;
            }
        }
        // Writing these can start a calibration that disturbs the receiver, and
        // the receiver shares the first one.
        let set = |channel: &iio::Channel, attr, value: u32, tolerance| {
            let right = |got: f64| (got - f64::from(value)).abs() <= tolerance;
            if !right(channel.read_number(attr)?) {
                channel.write(attr, value)?;
            }
            expect(attr, channel.read_number(attr)?, value.into(), tolerance)
        };
        set(&tx, "sampling_frequency", ADC_RATE, 2.0)?;
        set(&tx, "rf_bandwidth", RF_BANDWIDTH, 1000.0)?;
        let i = dac.channel("voltage0", Direction::Output)?;
        set(&i, "sampling_frequency", SAMPLE_RATE, 1.0)?;
        lo.write("frequency", lo_hz)?;
        expect("TX LO", lo.read_number("frequency")?, lo_hz as f64, 10.0)?;
        expect("TX LO powerdown", lo.read_number("powerdown")?, 1.0, 0.0)
    }

    /// Switch the transmitter on. It is off again when the result is dropped.
    pub fn transmit(&self, settings: &TxSettings) -> Result<Transmission<'_>> {
        self.prepare(settings.lo_hz()?)?;
        let phy = self.context.device("ad9361-phy")?;
        let tx = phy.channel("voltage0", Direction::Output)?;
        let dac = self.context.device("cf-ad9361-dds-core-lpc")?;
        let i = dac.channel("voltage0", Direction::Output)?;
        let q = dac.channel("voltage1", Direction::Output)?;
        let mut transmission = Transmission {
            stream: dac.output_iq(i, q, TX_BLOCK, TX_BUFFERS)?,
            lo: phy.channel("altvoltage1", Direction::Output)?,
            pluto: self,
            block: Vec::with_capacity(TX_BLOCK),
            silent: settings.silent,
        };
        if !settings.silent {
            transmission.lo.write("powerdown", 0)?;
            transmission.check_power()?;
        }
        for _ in 0..TX_LEAD {
            transmission.send_block()?;
        }
        // Starting may set the flag, so wait until it has started.
        transmission.stream.wait(TX_LEAD - 1)?;
        transmission.underflowed()?;
        if !settings.silent {
            tx.write("hardwaregain", settings.gain_db)?;
            let gain = tx.read_number("hardwaregain")?;
            expect("TX gain", gain, settings.gain_db, 0.25)?;
        }
        Ok(transmission)
    }

    /// See whether the watchdog on the board works: switch the oscillator on,
    /// with the largest attenuation and no samples, and leave it to the watchdog
    /// to switch it off.
    pub fn check_watchdog(&self, settings: &TxSettings) -> Result<()> {
        self.prepare(settings.lo_hz()?)?;
        let phy = self.context.device("ad9361-phy")?;
        let lo = phy.channel("altvoltage1", Direction::Output)?;
        let deadline = Instant::now() + WATCHDOG;
        let mut result = lo.write("powerdown", 0);
        while result.is_ok() {
            match lo.read_number("powerdown") {
                Ok(1.0) => break,
                Ok(_) if Instant::now() > deadline => {
                    result = Err(iio::Error::invalid(
                        "the transmit watchdog is not running on the board, see device/README.md",
                    ));
                }
                Ok(_) => sleep(Duration::from_millis(50)),
                Err(e) => result = Err(e),
            }
        }
        let silenced = self.silence_transmitter();
        result.and(silenced)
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
            stream: adc.stream_iq(i, q, BLOCK, BUFFERS)?,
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
        // The last of several chances, and there is nobody left to report a
        // failure to.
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

/// The transmitter, on, at `SAMPLE_RATE`.
pub struct Transmission<'a> {
    stream: OutputStream<'a>,
    lo: iio::Channel<'a>,
    pluto: &'a Pluto,
    block: Vec<Complex32>,
    silent: bool,
}

impl Transmission<'_> {
    /// Send samples of amplitude 1 at most. Waits while the device has plenty.
    pub fn write(&mut self, iq: &[Complex32]) -> Result<()> {
        for &z in iq {
            self.block.push(z);
            if self.block.len() == TX_BLOCK {
                self.send_block()?;
            }
        }
        Ok(())
    }

    /// Wait until everything has gone out, and switch off. Whether samples came
    /// too late, leaving gaps.
    pub fn finish(mut self) -> Result<bool> {
        self.send_block()?;
        // When the device has taken more blocks of silence than it can hold,
        // nothing else is left in it. One more keeps it busy until the check.
        for _ in 0..REMOTE_BLOCKS + 2 {
            self.send_block()?;
        }
        self.stream.wait(1)?;
        let gaps = self.underflowed()?;
        // The watchdog or another program may have switched it off.
        self.check_power()?;
        self.pluto.silence_transmitter()?;
        Ok(gaps)
    }

    /// Send what there is, filled up with silence.
    fn send_block(&mut self) -> Result<()> {
        let mut samples = self.block.drain(..);
        self.stream.write(|| {
            let z = samples.next().unwrap_or_default() * TX_AMPLITUDE;
            (z.re, z.im)
        })
    }

    fn check_power(&self) -> Result<()> {
        let want = if self.silent { 1.0 } else { 0.0 };
        expect(
            "TX LO powerdown",
            self.lo.read_number("powerdown")?,
            want,
            0.0,
        )
    }

    /// Whether samples were missing since the last call.
    fn underflowed(&self) -> Result<bool> {
        let dac = self.stream.device();
        let set = dac.read_register(DAC_STATUS)? & DAC_UNDERFLOW != 0;
        if set {
            dac.write_register(DAC_STATUS, DAC_UNDERFLOW)?;
        }
        Ok(set)
    }
}

impl Drop for Transmission<'_> {
    fn drop(&mut self) {
        // Before the stream goes, so that its end is not heard.
        let _ = self.pluto.silence_transmitter();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunes_only_to_hotspot_channels() {
        let ok = TxSettings {
            channel_hz: 441_150_000,
            ppm: 10.0,
            gain_db: -30.0,
            silent: false,
        };
        assert_eq!(ok.lo_hz().unwrap(), 441_154_412);
        for channel_hz in CHANNELS_HZ {
            assert!(TxSettings { channel_hz, ..ok }.lo_hz().is_ok());
        }
        for channel_hz in [0, 441_000_000, 441_150_001, 436_000_000, 2_450_000_000] {
            assert!(TxSettings { channel_hz, ..ok }.lo_hz().is_err());
        }
        for ppm in [201.0, -201.0, f64::NAN, f64::INFINITY] {
            assert!(TxSettings { ppm, ..ok }.lo_hz().is_err());
        }
        for gain_db in [0.0, -19.75, -90.0, f64::NAN] {
            assert!(TxSettings { gain_db, ..ok }.lo_hz().is_err());
        }
    }
}

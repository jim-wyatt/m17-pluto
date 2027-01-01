//! ADALM-Pluto and compatible AD936x boards.
//!
//! The transmitter is on after every boot, so the first thing done with a
//! connection is to switch it off and check that it is off. Only `transmit`
//! switches it on, and only on `CHANNELS_HZ`.
//!
//! The driver would switch it on by itself, too, see `prevent_calibration`.
//!
//! A program that is killed cannot switch it off again, nor can one whose cable
//! is pulled. That is up to `device/tx-watchdog.sh`, which runs on the board. So
//! `transmit` needs a proof that it works, and the end of each transmission gives
//! the one for the next.

use crate::hardware::{Channel, Device, Hardware, Input, Output};
use iio::{Context, Direction, REMOTE_BLOCKS, Result};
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
/// The driver's `calib_mode` in which it never calibrates the transmitter by itself.
const NO_TX_CALIBRATION: &str = "manual_tx_quad";
/// The most power anything here transmits with, about -11 dBm. A cable from the
/// transmitter to the receiver is then harmless, which it is not at full power:
/// that is about 9 dBm, and the receiver takes 2.5 dBm.
pub const TX_MAX_GAIN_DB: f64 = -20.0;

/// The most that the transmitter's `ppm` may be, either way. A Pluto's crystal is off by up
/// to 25 ppm. So a larger value is a mistake. This one moves the transmitter by 11 kHz, which
/// keeps the signal clear of 441.000 MHz. Nothing here can know whether the value is right:
/// with the wrong sign, a crystal that is off by as much adds to it.
pub const MAX_PPM: f64 = 25.0;

/// Receive this far below the signal, to keep it away from the DC spike.
const LO_OFFSET_HZ: f64 = 100_000.0;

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
/// The watchdog has to act within this time. It needs 0.5 to 0.8 s.
const WATCHDOG: Duration = Duration::from_secs(2);

/// Shows that the watchdog on the board has just worked. Only seeing it work
/// makes one, and a transmission uses it up.
#[derive(Debug)]
#[must_use]
pub struct WatchdogProof(());

/// Status register of the DAC core, cleared by writing it.
const DAC_STATUS: u32 = 0x8000_0088;
const DAC_UNDERFLOW: u32 = 1 << 0;

/// Status register of the ADC core. The overflow bit is cleared by writing it.
const ADC_STATUS: u32 = 0x8000_0088;
const ADC_OVERFLOW: u32 = 1 << 2;

/// How to receive and transmit on one channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tuning {
    pub rx_lo_hz: u64,
    /// Where the channel then is in the received samples.
    pub rx_shift_hz: f64,
    pub tx_lo_hz: u64,
}

/// For a device that tunes low by `ppm` parts per million.
pub fn tuning(channel_hz: f64, ppm: f64) -> Tuning {
    // What such a device takes for the channel. Signals appear high by as much.
    let corrected = channel_hz * (1.0 + ppm * 1e-6);
    let rx_lo_hz = (channel_hz - LO_OFFSET_HZ).round() as u64;
    Tuning {
        rx_lo_hz,
        rx_shift_hz: corrected - rx_lo_hz as f64,
        tx_lo_hz: corrected.round() as u64,
    }
}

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
    /// How far the device tunes low, in parts per million: `MAX_PPM` at most.
    pub ppm: f64,
    /// From -89.75 to `TX_MAX_GAIN_DB`. 0 would be about 9 dBm.
    pub gain_db: f64,
}

impl TxSettings {
    /// What to tune to, if that is allowed.
    fn lo_hz(&self) -> Result<u64> {
        let refuse = |why: String| Err(iio::Error::invalid(why));
        if !CHANNELS_HZ.contains(&self.channel_hz) {
            return refuse(format!("{} Hz is not a hotspot channel", self.channel_hz));
        }
        if !(-MAX_PPM..=MAX_PPM).contains(&self.ppm) {
            return refuse(format!(
                "a correction of {} ppm, and a Pluto may have {MAX_PPM} at most",
                self.ppm
            ));
        }
        if !(TX_OFF_GAIN_DB..=TX_MAX_GAIN_DB).contains(&self.gain_db) {
            return refuse(format!("a transmit gain of {} dB", self.gain_db));
        }
        Ok(tuning(self.channel_hz.into(), self.ppm).tx_lo_hz)
    }
}

/// A connected device with its transmitter off.
pub struct Pluto<H: Hardware = Context> {
    context: H,
}

type ChannelOf<'a, H> = <<H as Hardware>::Device<'a> as Device>::Channel;
type InputOf<'a, H> = <<H as Hardware>::Device<'a> as Device>::Input;
type OutputOf<'a, H> = <<H as Hardware>::Device<'a> as Device>::Output;

impl Pluto {
    pub fn connect(uri: &str) -> Result<Self> {
        Self::new(Context::open(uri, Duration::from_secs(3))?)
    }
}

impl<H: Hardware> Pluto<H> {
    /// Takes a fresh connection.
    pub fn new(context: H) -> Result<Self> {
        let pluto = Pluto { context };
        pluto.silence_transmitter()?;
        pluto.prevent_calibration()?;
        Ok(pluto)
    }

    /// Keep the driver from calibrating the transmitter. It does so whenever the sample
    /// rate or a filter is set, also for the receiver, and after a large step in
    /// frequency. Then it powers the oscillator up, without showing that in `powerdown`,
    /// and sends a test tone for about 10 ms, far above `TX_MAX_GAIN_DB` whatever the
    /// attenuation is. So this has to come before anything is set, and each time, as
    /// another program may have changed it back. It stays so until the board restarts.
    fn prevent_calibration(&self) -> Result<()> {
        let phy = self.context.device("ad9361-phy")?;
        phy.write("calib_mode", NO_TX_CALIBRATION)?;
        // It reads back with a number after it.
        let mode = phy.read("calib_mode")?;
        if mode.split_whitespace().next() == Some(NO_TX_CALIBRATION) {
            return Ok(());
        }
        Err(iio::Error::invalid(format!(
            "calib_mode is {mode:?}, expected {NO_TX_CALIBRATION}"
        )))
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
        // Try everything even if something fails.
        let gain = self.attenuate();
        lo.write("powerdown", 1)?;
        gain?;
        expect("TX LO powerdown", lo.read_number("powerdown")?, 1.0, 0.0)
    }

    /// Set the largest attenuation.
    fn attenuate(&self) -> Result<()> {
        let phy = self.context.device("ad9361-phy")?;
        let set = |tx: ChannelOf<H>| {
            tx.write("hardwaregain", TX_OFF_GAIN_DB)?;
            let gain = tx.read_number("hardwaregain")?;
            expect("TX gain", gain, TX_OFF_GAIN_DB, 0.01)
        };
        let first = phy.channel("voltage0", Direction::Output).and_then(set);
        // The second transmitter of a 2R2T board, which nothing here uses.
        let second = phy
            .channel("voltage1", Direction::Output)
            .map_or(Ok(()), set);
        first.and(second)
    }

    /// Tune and set up everything for transmitting, with the transmitter off.
    fn prepare(&self, lo_hz: u64) -> Result<()> {
        self.silence_transmitter()?;
        self.prevent_calibration()?;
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
        // Writing these disturbs the receiver, which shares the first one.
        let set = |channel: &ChannelOf<H>, attr, value: u32, tolerance| {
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
    pub fn transmit(
        &self,
        settings: &TxSettings,
        _proof: WatchdogProof,
    ) -> Result<Transmission<'_, H>> {
        self.start(settings, false)
    }

    /// The same without ever switching the transmitter on, for tests.
    pub fn dry_run(&self, settings: &TxSettings) -> Result<Transmission<'_, H>> {
        self.start(settings, true)
    }

    fn start(&self, settings: &TxSettings, silent: bool) -> Result<Transmission<'_, H>> {
        self.prepare(settings.lo_hz()?)?;
        let phy = self.context.device("ad9361-phy")?;
        let tx = phy.channel("voltage0", Direction::Output)?;
        let dac = self.context.device("cf-ad9361-dds-core-lpc")?;
        let i = dac.channel("voltage0", Direction::Output)?;
        let q = dac.channel("voltage1", Direction::Output)?;
        let mut transmission: Transmission<H> = Transmission {
            stream: dac.output_iq(i, q, TX_BLOCK, TX_BUFFERS)?,
            lo: phy.channel("altvoltage1", Direction::Output)?,
            pluto: self,
            block: Vec::with_capacity(TX_BLOCK),
            silent,
        };
        if !silent {
            transmission.lo.write("powerdown", 0)?;
            transmission.check_power()?;
        }
        for _ in 0..TX_LEAD {
            transmission.send_block()?;
        }
        // Starting may set the flag, so wait until it has started.
        transmission.stream.wait(TX_LEAD - 1)?;
        transmission.underflowed()?;
        if !silent {
            tx.write("hardwaregain", settings.gain_db)?;
            let gain = tx.read_number("hardwaregain")?;
            expect("TX gain", gain, settings.gain_db, 0.25)?;
        }
        Ok(transmission)
    }

    /// See whether the watchdog on the board works: switch the oscillator on,
    /// with the largest attenuation and no samples, and leave it to the watchdog
    /// to switch it off.
    pub fn check_watchdog(&self, settings: &TxSettings) -> Result<WatchdogProof> {
        self.prepare(settings.lo_hz()?)?;
        let phy = self.context.device("ad9361-phy")?;
        let lo = phy.channel("altvoltage1", Direction::Output)?;
        let on = lo.write("powerdown", 0);
        let proof = on.and_then(|()| self.watch_the_watchdog(&lo));
        let silenced = self.silence_transmitter();
        proof.and_then(|proof| silenced.map(|()| proof))
    }

    /// With the oscillator on, the largest attenuation and no more samples coming,
    /// wait for the watchdog to switch off. The caller has to do it whatever comes
    /// of this.
    fn watch_the_watchdog(&self, lo: &ChannelOf<H>) -> Result<WatchdogProof> {
        // The watchdog counts here, in thousandths of a degree, each time it has
        // switched off. Other programs switch off too, as each `Pluto` does when it
        // connects.
        let dac = self.context.device("cf-ad9361-dds-core-lpc")?;
        let mark = dac.channel("altvoltage3", Direction::Output)?;
        let next = (mark.read_number("phase")? + 1000.0) % 360e3;
        // Otherwise it would seem to have been switched off just now.
        expect("TX LO powerdown", lo.read_number("powerdown")?, 0.0, 0.0)?;
        let deadline = self.context.now() + WATCHDOG;
        loop {
            let off = lo.read_number("powerdown")? == 1.0;
            // The converter rounds it to about 5.
            if off && (mark.read_number("phase")? - next).abs() < 100.0 {
                return Ok(WatchdogProof(()));
            }
            if self.context.now() > deadline {
                return Err(iio::Error::invalid(if off {
                    "the transmitter was switched off, but not by the transmit watchdog, or by \
                     an old one, see docs/troubleshooting.md"
                } else {
                    "the transmit watchdog is not running on the board, see device/README.md"
                }));
            }
            self.context.sleep(Duration::from_millis(50));
        }
    }

    pub fn receive(&self, settings: &Settings) -> Result<Receiver<'_, H>> {
        self.prevent_calibration()?;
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
        let mut receiver: Receiver<H> = Receiver {
            stream: adc.stream_iq(i, q, BLOCK, BUFFERS)?,
            rx,
        };
        // Starting the stream always sets the flag.
        receiver.stream.read(|_, _| ())?;
        receiver.overflowed()?;
        Ok(receiver)
    }
}

impl<H: Hardware> Drop for Pluto<H> {
    fn drop(&mut self) {
        // The last of several chances, and there is nobody left to report a
        // failure to.
        let _ = self.silence_transmitter();
    }
}

/// A running receive stream at `SAMPLE_RATE`.
pub struct Receiver<'a, H: Hardware + 'a = Context> {
    stream: InputOf<'a, H>,
    rx: ChannelOf<'a, H>,
}

impl<H: Hardware> Receiver<'_, H> {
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
pub struct Transmission<'a, H: Hardware = Context> {
    stream: OutputOf<'a, H>,
    lo: ChannelOf<'a, H>,
    pluto: &'a Pluto<H>,
    block: Vec<Complex32>,
    silent: bool,
}

impl<H: Hardware> Transmission<'_, H> {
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

    /// Wait until everything has gone out, and let the watchdog switch off. If it
    /// does not, do so here. Whether samples came too late, leaving gaps, and the
    /// proof for the next transmission.
    pub fn finish(mut self) -> Result<(bool, Result<WatchdogProof>)> {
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
        let proof = if self.silent {
            Err(iio::Error::invalid("a dry run shows nothing"))
        } else {
            let quiet = self.pluto.attenuate();
            quiet.and_then(|()| self.pluto.watch_the_watchdog(&self.lo))
        };
        self.pluto.silence_transmitter()?;
        Ok((gaps, proof))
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

impl<H: Hardware> Drop for Transmission<'_, H> {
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
    use crate::fake::{Board, Fake, Fault};
    use std::panic::{AssertUnwindSafe, catch_unwind};

    const SETTINGS: TxSettings = TxSettings {
        channel_hz: 441_150_000,
        ppm: 10.0,
        gain_db: -40.0,
    };

    /// Two and a half blocks at full amplitude, no two samples alike.
    fn signal() -> Vec<Complex32> {
        let phase = |n| 1e-3 * n as f32;
        (0..TX_BLOCK * 5 / 2)
            .map(|n| Complex32::from_polar(1.0, phase(n)))
            .collect()
    }

    /// What can be asked for once everybody has gone. After an answer that lies
    /// about the very last write, only that nothing goes out.
    fn off(board: &Board, fault: Fault) -> bool {
        match fault {
            Fault::Gone => true,
            Fault::Altered => !board.radiates(),
            _ => board.is_off(),
        }
    }

    /// With whatever is left of a watchdog that passed the check before.
    fn send(fake: &Fake) -> Result<(bool, Result<WatchdogProof>)> {
        let pluto = Pluto::new(fake.clone())?;
        let mut transmission = pluto.transmit(&SETTINGS, WatchdogProof(()))?;
        transmission.write(&signal())?;
        transmission.finish()
    }

    /// Nothing is wrong with this one.
    fn send_well(fake: &Fake) {
        assert!(matches!(send(fake), Ok((false, Ok(_)))));
    }

    /// Whether the whole signal went out, with room for the overshoot of the
    /// FPGA's filter, and nothing else but silence.
    fn complete(fake: &Fake) -> bool {
        let aired = fake.board().aired.clone();
        aired
            .into_iter()
            .filter(|&z| z != (0.0, 0.0))
            .eq(signal().iter().map(|z| (z.re * 0.7, z.im * 0.7)))
    }

    /// The whole of a transmission. A change here is a change of what the radio
    /// is told, so it has to be tried on one.
    #[test]
    fn one_step_after_the_other() {
        const SILENCE: &str = "write phy out voltage0 hardwaregain -89.75
            read phy out voltage0 hardwaregain
            write phy out altvoltage1 powerdown 1
            read phy out altvoltage1 powerdown";
        const MARK: &str = "read dac out altvoltage3 phase\n";
        let tones = (0..4).map(|n| {
            format!("write dac out altvoltage{n} scale 0\nread dac out altvoltage{n} scale\n")
        });
        let tones: String = tones.collect();
        let queue = |n| "queue a block for the dac\n".repeat(n);
        let wait = |n| "wait for the dac\n".repeat(n);
        // Half a second, then the watchdog's mark.
        let still_on = "read phy out altvoltage1 powerdown\n".repeat(12);
        let proof = format!("{MARK}{still_on}{MARK}read phy out altvoltage1 powerdown\n{MARK}");
        let expected = format!(
            "{SILENCE}
            write phy calib_mode manual_tx_quad
            read phy calib_mode
            {SILENCE}
            write phy calib_mode manual_tx_quad
            read phy calib_mode
            {tones}
            read phy sampling_frequency
            write phy sampling_frequency 3072000
            read phy sampling_frequency
            read phy out voltage0 rf_bandwidth
            write phy out voltage0 rf_bandwidth 200000
            read phy out voltage0 rf_bandwidth
            read phy sampling_frequency
            write phy sampling_frequency 384000
            read phy sampling_frequency
            write phy out altvoltage1 frequency 441154412
            read phy out altvoltage1 frequency
            read phy out altvoltage1 powerdown
            open dac out voltage0, dac out voltage1, 7680 x 16
            write phy out altvoltage1 powerdown 0
            read phy out altvoltage1 powerdown
            {}{}
            read dac register 0x80000088
            write dac register 0x80000088 1
            write phy out voltage0 hardwaregain -40
            read phy out voltage0 hardwaregain
            {}{}
            read dac register 0x80000088
            read phy out altvoltage1 powerdown
            write phy out voltage0 hardwaregain -89.75
            read phy out voltage0 hardwaregain
            {}
            {SILENCE}
            {SILENCE}
            close the dac
            {SILENCE}",
            queue(TX_LEAD),
            wait(1),
            queue(3 + REMOTE_BLOCKS + 2),
            wait(TX_LEAD - 1 + 3 + REMOTE_BLOCKS + 2 - 1),
            proof,
        );
        let fake = Fake::new(1);
        send_well(&fake);
        let expected = expected.lines().map(str::trim).filter(|l| !l.is_empty());
        assert_eq!(fake.board().log, expected.collect::<Vec<_>>());
        assert!(complete(&fake));
    }

    /// Each fault at each step, on a board that was just powered up and on one
    /// that was used before, with one and with two transmitters, with a watchdog
    /// and without.
    #[test]
    fn whatever_goes_wrong_it_ends_switched_off() {
        for (transmitters, used, watched) in [
            (1, false, true),
            (1, true, true),
            (2, false, true),
            (1, false, false),
            (2, true, false),
        ] {
            for fault in [
                Fault::Refused,
                Fault::Late,
                Fault::Ignored,
                Fault::Altered,
                Fault::Cut,
                Fault::Starved,
                Fault::Unwatched,
                Fault::Gone,
            ] {
                let (mut step, mut steps) = (0, 1);
                while step < steps {
                    let fake = Fake::new(transmitters);
                    if used {
                        send_well(&fake);
                        fake.board().aired.clear();
                    }
                    if !watched {
                        fake.board().watchdog = None;
                    }
                    let start = fake.board().log.len();
                    let bites = fake.board().bites;
                    fake.board().fault = Some((start + step, fault));
                    let sent = send(&fake);
                    let whole = complete(&fake);
                    let board = fake.board();
                    let what = format!("{fault:?} at {:?}: {sent:?}", board.log[start + step]);
                    assert!(matches!(sent, Ok((true, _)) | Err(_)) || whole, "{what}");
                    assert!(off(&board, fault), "{what}");
                    let mistakes = &board.mistakes;
                    let excused = fault == Fault::Gone;
                    assert!(mistakes.is_empty() || excused, "{what}: {mistakes:?}");
                    // `Cut` is another program, which does not count as the watchdog.
                    let proven = matches!(sent, Ok((_, Ok(_))));
                    assert!(!proven || board.bites > bites, "{what}");
                    for (hz, gain) in &board.on_air {
                        assert!((hz - 441_154_412.0).abs() < 10.0, "{what}: {hz}");
                        assert!(*gain < TX_MAX_GAIN_DB, "{what}: {gain}");
                    }
                    (step, steps) = (step + 1, board.log.len() - start);
                }
                assert!(step > 60);
            }
        }
    }

    /// The step before which each fault comes, in a transmission without one.
    fn find(entry: &str, nth: usize) -> usize {
        let fake = Fake::new(1);
        send_well(&fake);
        let board = fake.board();
        let mut found = board.log.iter().enumerate().filter(|(_, e)| *e == entry);
        found.nth(nth).unwrap().0
    }

    #[test]
    fn a_transmission_that_was_cut_is_an_error() {
        let on = find("write phy out altvoltage1 powerdown 0", 0);
        let last = find("read dac register 0x80000088", 1);
        for step in on + 1..=last {
            let fake = Fake::new(1);
            fake.board().fault = Some((step, Fault::Cut));
            assert!(send(&fake).is_err(), "{}", fake.board().log[step]);
        }
    }

    #[test]
    fn gaps_are_reported_but_not_the_one_at_the_start() {
        let start = find("read dac register 0x80000088", 0);
        let end = find("read dac register 0x80000088", 1);
        for step in [start, end] {
            let fake = Fake::new(1);
            fake.board().fault = Some((step, Fault::Starved));
            assert_eq!(send(&fake).unwrap().0, step == end);
        }
    }

    #[test]
    fn a_converter_that_takes_nothing_never_gets_to_send() {
        let fake = Fake::new(1);
        fake.board().stalled = true;
        assert!(send(&fake).is_err());
        let board = fake.board();
        assert!(board.is_off() && board.on_air.is_empty());
    }

    #[test]
    fn an_oscillator_that_wakes_up_early_is_an_error() {
        let fake = Fake::new(1);
        fake.board().tuning_wakes = true;
        assert!(send(&fake).is_err());
        assert!(fake.board().is_off());
        assert!(!fake.board().log.iter().any(|e| e.starts_with("open")));
    }

    /// The pretended driver notes each calibration as a mistake.
    #[test]
    fn nothing_is_set_while_the_driver_may_calibrate() {
        let settings = Settings {
            lo_hz: 441_050_000,
            gain: Gain::ManualDb(40.0),
        };
        for fault in [
            None,
            Some(Fault::Refused),
            Some(Fault::Late),
            Some(Fault::Ignored),
            Some(Fault::Altered),
        ] {
            let fake = Fake::new(1);
            let write = 4;
            fake.board().fault = fault.map(|fault| (write, fault));
            let opened = Pluto::new(fake.clone());
            assert_eq!(opened.is_ok(), fault.is_none(), "{fault:?}");
            if let Ok(pluto) = opened {
                let _ = pluto.receive(&settings);
            }
            let board = fake.board();
            assert_eq!(board.log[write], "write phy calib_mode manual_tx_quad");
            assert!(board.mistakes.is_empty(), "{fault:?}: {:?}", board.mistakes);
            let set = board.log.iter().any(|e| e.contains("write phy sampling"));
            assert_eq!(set, fault.is_none(), "{fault:?}");
        }
    }

    #[test]
    fn another_program_cannot_bring_the_calibration_back() {
        let fake = Fake::new(1);
        let pluto = Pluto::new(fake.clone()).unwrap();
        let settings = Settings {
            lo_hz: 441_050_000,
            gain: Gain::Auto,
        };
        fake.board().let_it_calibrate();
        let _ = pluto.receive(&settings);
        fake.board().let_it_calibrate();
        let _ = pluto.dry_run(&SETTINGS);
        let board = fake.board();
        assert!(board.log.iter().any(|e| e.starts_with("open dac")));
        assert!(board.mistakes.is_empty(), "{:?}", board.mistakes);
    }

    #[test]
    fn half_a_switch_off_is_better_than_none() {
        for (broken, other) in [
            (
                "phy out voltage0 hardwaregain",
                "write phy out altvoltage1 powerdown 1",
            ),
            (
                "phy out altvoltage1 powerdown",
                "write phy out voltage0 hardwaregain -89.75",
            ),
        ] {
            let fake = Fake::new(1);
            fake.board().broken = Some(broken);
            assert!(Pluto::new(fake.clone()).is_err());
            assert!(fake.board().log.iter().any(|e| e == other), "{broken}");
        }
    }

    #[test]
    fn a_program_that_ends_early_switches_off_before_the_stream_ends() {
        for panics in [false, true] {
            let fake = Fake::new(1);
            let pluto = Pluto::new(fake.clone()).unwrap();
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let mut transmission = pluto.transmit(&SETTINGS, WatchdogProof(())).unwrap();
                transmission.write(&signal()).unwrap();
                assert!(!fake.board().on_air.is_empty());
                assert!(!panics, "on purpose");
            }));
            // `pluto` is still there and has done nothing.
            assert!(fake.board().is_off());
            assert_eq!(fake.board().mistakes, [""; 0]);
            // Another program does this.
            fake.board().switch_on();
            drop(pluto);
            assert!(fake.board().is_off());
        }
    }

    #[test]
    fn a_dry_run_stays_silent() {
        let fake = Fake::new(1);
        let pluto = Pluto::new(fake.clone()).unwrap();
        let mut transmission = pluto.dry_run(&SETTINGS).unwrap();
        transmission.write(&signal()).unwrap();
        // It proves nothing about the watchdog.
        assert!(matches!(transmission.finish(), Ok((false, Err(_)))));
        let on = |e: &String| e.ends_with("powerdown 0") || e.ends_with("hardwaregain -40");
        assert!(!fake.board().log.iter().any(on));
    }

    #[test]
    fn a_refused_setting_does_not_reach_the_board() {
        let fake = Fake::new(1);
        let pluto = Pluto::new(fake.clone()).unwrap();
        let before = fake.board().log.len();
        for settings in [
            TxSettings {
                channel_hz: 441_000_000,
                ..SETTINGS
            },
            TxSettings {
                ppm: 25.1,
                ..SETTINGS
            },
            TxSettings {
                gain_db: -19.75,
                ..SETTINGS
            },
        ] {
            assert!(pluto.transmit(&settings, WatchdogProof(())).is_err());
            assert!(pluto.check_watchdog(&settings).is_err());
        }
        assert_eq!(fake.board().log.len(), before);
    }

    fn check(fake: &Fake) -> Result<WatchdogProof> {
        Pluto::new(fake.clone())?.check_watchdog(&SETTINGS)
    }

    #[test]
    fn the_check_needs_a_watchdog() {
        let fake = Fake::new(1);
        let _ = check(&fake).unwrap();
        fake.board().watchdog = None;
        let error = check(&fake).unwrap_err().to_string();
        assert!(error.contains("not running"), "{error}");
        assert!(fake.board().is_off());
    }

    /// It switches off, but does not count.
    #[test]
    fn an_old_watchdog_is_not_enough() {
        let fake = Fake::new(1);
        fake.board().old_watchdog = true;
        let error = check(&fake).unwrap_err().to_string();
        assert!(error.contains("an old one"), "{error}");
        assert!(fake.board().bites == 1 && fake.board().is_off());
    }

    /// The transmission went out, but there will not be another.
    #[test]
    fn a_watchdog_that_dies_is_noticed_at_the_end() {
        let fake = Fake::new(1);
        let pluto = Pluto::new(fake.clone()).unwrap();
        let proof = pluto.check_watchdog(&SETTINGS).unwrap();
        let mut transmission = pluto.transmit(&SETTINGS, proof).unwrap();
        transmission.write(&signal()).unwrap();
        fake.board().watchdog = None;
        let began = fake.board().now();
        let (gaps, proof) = transmission.finish().unwrap();
        assert!(!gaps && complete(&fake));
        assert!(proof.unwrap_err().to_string().contains("not running"));
        let took = fake.board().now() - began;
        assert!(took < Duration::from_millis(2100), "{took:?}");
        assert!(fake.board().is_off() && fake.board().mistakes.is_empty());
    }

    /// The receiver has a connection of its own, and switches off when it opens or
    /// closes it. That does not count, whether there is a watchdog or not.
    #[test]
    fn the_receiver_is_not_taken_for_the_watchdog() {
        for watchdog in [None, Some(Duration::from_millis(500))] {
            for after_sending in [false, true] {
                let fake = Fake::new(1);
                fake.board().watchdog = watchdog;
                fake.board().visitor = true;
                let proof = if after_sending {
                    send(&fake).unwrap().1
                } else {
                    check(&fake)
                };
                let error = proof.unwrap_err().to_string();
                assert!(error.contains("not by the transmit watchdog"), "{error}");
                assert!(fake.board().is_off());
            }
        }
    }

    /// The oscillator comes on in the check, but never with any power.
    #[test]
    fn whatever_goes_wrong_in_the_check_nothing_goes_out() {
        for fault in [
            Fault::Refused,
            Fault::Late,
            Fault::Ignored,
            Fault::Altered,
            Fault::Cut,
            Fault::Unwatched,
            Fault::Gone,
        ] {
            let (mut step, mut steps) = (0, 1);
            while step < steps {
                let fake = Fake::new(2);
                fake.board().fault = Some((step, fault));
                // The one that a boot had left on.
                fake.board().switch_off();
                let result = check(&fake);
                let board = fake.board();
                let what = format!("{fault:?} at {:?}: {result:?}", board.log[step]);
                assert!(result.is_err() || board.bites > 0, "{what}");
                assert!(off(&board, fault), "{what}");
                assert!(board.on_air.is_empty(), "{what}");
                assert!(board.mistakes.is_empty() || fault == Fault::Gone, "{what}");
                (step, steps) = (step + 1, board.log.len());
            }
        }
    }

    /// Both directions of a device that tunes low by `ppm` meet on the channel.
    #[test]
    fn receives_and_transmits_on_the_same_frequency() {
        for ppm in [-20.0, 0.0, 20.0] {
            let real = |hz: f64| hz * (1.0 - ppm * 1e-6);
            for channel in CHANNELS_HZ.map(f64::from) {
                let tuning = tuning(channel, ppm);
                let sent = real(tuning.tx_lo_hz as f64);
                assert!((sent - channel).abs() < 1.0, "{ppm} ppm: {sent}");
                let heard = channel - real(tuning.rx_lo_hz as f64) - tuning.rx_shift_hz;
                assert!(heard.abs() < 3.0, "{ppm} ppm: {heard}");
                assert!((tuning.rx_shift_hz - 100e3).abs() < 9e3);
            }
        }
    }

    #[test]
    fn tunes_only_to_hotspot_channels() {
        let ok = TxSettings {
            channel_hz: 441_150_000,
            ppm: 10.0,
            gain_db: -30.0,
        };
        assert_eq!(ok.lo_hz().unwrap(), 441_154_412);
        for channel_hz in CHANNELS_HZ {
            assert!(TxSettings { channel_hz, ..ok }.lo_hz().is_ok());
        }
        for channel_hz in [0, 441_000_000, 441_150_001, 436_000_000, 2_450_000_000] {
            assert!(TxSettings { channel_hz, ..ok }.lo_hz().is_err());
        }
        for ppm in [25.1, -25.1, 200.0, f64::NAN, f64::INFINITY] {
            assert!(TxSettings { ppm, ..ok }.lo_hz().is_err());
        }
        for gain_db in [0.0, -19.75, -90.0, f64::NAN] {
            assert!(TxSettings { gain_db, ..ok }.lo_hz().is_err());
        }
    }
}

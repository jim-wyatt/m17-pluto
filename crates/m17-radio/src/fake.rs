//! A Pluto that exists only in the tests, also in those of `hotspot`, which
//! includes this file. No other build has it.
//!
//! It is no kinder than a real one. It starts as a Pluto does, transmitting. It
//! rounds what it is told, refuses what the driver refuses, and sends a block as
//! late as a real one may. What a real one can do wrong is in `Fault`. What must
//! never happen, whatever goes wrong, it notes in `mistakes`.
#![allow(dead_code)]

use iio::{Direction, Error, REMOTE_BLOCKS, Result, number};
use m17_radio::{hardware, pluto::Pluto};
use std::{
    collections::{BTreeMap, VecDeque},
    fmt::Display,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const TX_POWERDOWN: &str = "phy out altvoltage1 powerdown";
const TX_FREQUENCY: &str = "phy out altvoltage1 frequency";
const TX_GAINS: [&str; 2] = [
    "phy out voltage0 hardwaregain",
    "phy out voltage1 hardwaregain",
];
/// Where the watchdog counts.
const MARK: &str = "dac out altvoltage3 phase";
/// Of the SERA band plan, in kHz. Typed in from the plan, not taken from the program.
const CHANNELS_KHZ: [u32; 10] = [
    440_925, 440_950, 440_975, 441_025, 441_050, 441_075, 441_100, 441_125, 441_150, 441_175,
];
const CALIB_MODE: &str = "phy calib_mode";
const OFF_DB: f64 = -89.75;
/// Of both converters: underflow is bit 0, overflow is bit 2.
const STATUS: u32 = 0x8000_0088;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fault {
    /// It fails, and nothing has changed.
    Refused,
    /// It is done, and then fails, as when the answer is lost.
    Late,
    /// A write that changes nothing, and says it worked.
    Ignored,
    /// A write that sets something else, and says it worked.
    Altered,
    /// Another program switches the transmitter off just before.
    Cut,
    /// The converter runs out of samples just before.
    Starved,
    /// The watchdog ends just before.
    Unwatched,
    /// Nothing works any more, from here on.
    Gone,
}

pub struct Board {
    attrs: BTreeMap<String, String>,
    /// Every access, in order.
    pub log: Vec<String>,
    /// What goes wrong, and at which entry of the log.
    pub fault: Option<(usize, Fault)>,
    /// An attribute that can never be written.
    pub broken: Option<&'static str>,
    /// The stream opens, but the converter never takes a block.
    pub stalled: bool,
    /// Setting the frequency also powers the oscillator up.
    pub tuning_wakes: bool,
    /// The watchdog acts after this long without samples.
    pub watchdog: Option<Duration>,
    /// How often it has.
    pub bites: u32,
    /// It has switched off, but not counted yet.
    marks: bool,
    /// It is from before it counted.
    pub old_watchdog: bool,
    /// The receiver connects during the next wait.
    pub visitor: bool,
    /// How long the oscillator has been on without samples. Time passes only
    /// while somebody sleeps.
    idle: Duration,
    now: Instant,
    /// Where the transmitter was last calibrated, in Hz.
    calibrated: f64,
    /// It has been off since it started.
    settled: bool,
    /// Frequency and gain each time a signal began to go out.
    pub on_air: Vec<(f64, f64)>,
    /// All samples that went out.
    pub aired: Vec<(f32, f32)>,
    pub mistakes: Vec<String>,
    /// What the receiver gets. Then it fails.
    pub input: VecDeque<(f32, f32)>,
    dac_status: u32,
    adc_status: u32,
    /// Blocks on this side of the connection, and in the converter's queue.
    queued: VecDeque<Vec<(f32, f32)>>,
    held: VecDeque<Vec<(f32, f32)>>,
    streaming: bool,
    started: bool,
}

/// A connection. Its clones are more connections to the same board.
#[derive(Clone)]
pub struct Fake(Arc<Mutex<Board>>);

impl Fake {
    /// Just powered up, with one or two transmitters.
    pub fn new(transmitters: usize) -> Self {
        let mut attrs = BTreeMap::new();
        let mut put = |name: &str, value: &str| attrs.insert(name.into(), value.into());
        for name in ["altvoltage0", "altvoltage1"] {
            put(&format!("phy out {name} frequency"), "2450000000");
            put(&format!("phy out {name} powerdown"), "0");
        }
        for gain in &TX_GAINS[..transmitters] {
            put(gain, "-10.000000 dB");
        }
        put("phy in voltage0 hardwaregain", "71.000000 dB");
        put("phy in voltage0 gain_control_mode", "slow_attack");
        put("phy in voltage0 rf_bandwidth", "18000000");
        put("phy out voltage0 rf_bandwidth", "18000000");
        // Both directions have the same one.
        put("phy sampling_frequency", "30720000");
        put(CALIB_MODE, "auto");
        put("dac divider", "1");
        put("adc divider", "1");
        for n in 0..4 * transmitters {
            put(&format!("dac out altvoltage{n} scale"), "0.250000");
            // The watchdog's count goes round in these tests.
            put(&format!("dac out altvoltage{n} phase"), "359000");
        }
        let board = Board {
            attrs,
            log: Vec::new(),
            fault: None,
            broken: None,
            stalled: false,
            tuning_wakes: false,
            watchdog: Some(Duration::from_millis(500)),
            bites: 0,
            marks: false,
            old_watchdog: false,
            visitor: false,
            idle: Duration::ZERO,
            now: Instant::now(),
            calibrated: 2.45e9,
            settled: false,
            on_air: Vec::new(),
            aired: Vec::new(),
            mistakes: Vec::new(),
            input: VecDeque::new(),
            dac_status: 0,
            adc_status: 0,
            queued: VecDeque::new(),
            held: VecDeque::new(),
            streaming: false,
            started: false,
        };
        Fake(Arc::new(Mutex::new(board)))
    }

    pub fn board(&self) -> MutexGuard<'_, Board> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Board {
    pub fn number(&self, name: &str) -> f64 {
        number(&self.attrs[name], || name.into()).unwrap()
    }

    /// The highest of the transmitters.
    fn gain(&self) -> f64 {
        let gains = TX_GAINS.iter().filter(|g| self.attrs.contains_key(**g));
        gains.map(|g| self.number(g)).fold(OFF_DB, f64::max)
    }

    pub fn now(&self) -> Instant {
        self.now
    }

    pub fn radiates(&self) -> bool {
        self.number(TX_POWERDOWN) == 0.0 && self.gain() > OFF_DB
    }

    /// The oscillator is down and the attenuation the largest.
    pub fn is_off(&self) -> bool {
        self.number(TX_POWERDOWN) == 1.0 && self.gain() == OFF_DB
    }

    /// What the watchdog does.
    pub fn switch_off(&mut self) {
        self.attrs.insert(TX_POWERDOWN.into(), "1".into());
        for gain in TX_GAINS {
            if let Some(value) = self.attrs.get_mut(gain) {
                *value = format!("{OFF_DB:.6} dB");
            }
        }
    }

    /// What another program may do, too.
    pub fn let_it_calibrate(&mut self) {
        self.attrs.insert(CALIB_MODE.into(), "auto".into());
        self.attrs
            .insert("phy in voltage0 rf_bandwidth".into(), "18000000".into());
    }

    /// What another program does.
    pub fn switch_on(&mut self) {
        self.attrs.insert(TX_POWERDOWN.into(), "0".into());
        self.attrs.insert(TX_GAINS[0].into(), "0.000000 dB".into());
    }

    fn access<T>(
        &mut self,
        entry: String,
        work: impl FnOnce(&mut Self, Option<Fault>) -> Result<T>,
    ) -> Result<T> {
        let here = self.log.len();
        let fault = self.fault.and_then(|(at, fault)| {
            (here == at || here > at && fault == Fault::Gone).then_some(fault)
        });
        self.log.push(entry.clone());
        if self.number(TX_POWERDOWN) == 1.0 {
            self.idle = Duration::ZERO;
        }
        let was = self.radiates();
        self.settled |= !was;
        match fault {
            Some(Fault::Refused | Fault::Gone) => return Err(Error::invalid(entry)),
            Some(Fault::Cut) => self.switch_off(),
            Some(Fault::Starved) => self.dac_status |= 1,
            Some(Fault::Unwatched) => self.watchdog = None,
            _ => {}
        }
        let result = work(self, fault);
        if self.settled && self.radiates() {
            if !was {
                let now = (self.number(TX_FREQUENCY), self.gain());
                self.on_air.push(now);
            }
            self.inspect(&entry);
        }
        match fault {
            Some(Fault::Late) => result.and(Err(Error::invalid(entry))),
            _ => result,
        }
    }

    /// As the driver does, after it was told something: with the oscillator on, a test
    /// tone, and no regard for the attenuation.
    fn calibrate(&mut self, name: &str, same: bool) {
        let mode = self.attrs[CALIB_MODE].clone();
        let hz = self.number(TX_FREQUENCY);
        let due = match name {
            "phy sampling_frequency" => !mode.starts_with("manual_tx_quad"),
            _ if name.ends_with(" rf_bandwidth") => !same && !mode.starts_with("manual_tx_quad"),
            // At once, in every mode.
            CALIB_MODE => true,
            TX_FREQUENCY => mode == "auto" && (hz - self.calibrated).abs() > 100e6,
            _ => false,
        };
        if name == TX_FREQUENCY && due {
            self.calibrated = hz;
        }
        if due {
            self.mistakes.push(format!("calibrated on the air: {name}"));
        }
    }

    fn pass(&mut self, time: Duration) {
        self.now += time;
        if std::mem::take(&mut self.marks) {
            let count = self.number(MARK) as u32 + 1000;
            self.attrs
                .insert(MARK.into(), (count % 360_000).to_string());
        }
        // Whoever waits sends nothing, so nothing may be on the air.
        if self.radiates() {
            self.mistakes.push("a wait on the air".into());
        }
        if self.number(TX_POWERDOWN) == 0.0 {
            self.idle += time;
            if self.watchdog.is_some_and(|after| self.idle >= after) {
                self.switch_off();
                self.bites += 1;
                self.marks = !self.old_watchdog;
            }
        }
    }

    /// What has to be right while a signal goes out.
    fn inspect(&mut self, entry: &str) {
        let tones = self.attrs.iter().any(|(name, value)| {
            name.ends_with(" scale") && !number(value, String::new).is_ok_and(|v| v == 0.0)
        });
        let rate = self.number("phy sampling_frequency") / self.number("dac divider");
        let hz = self.number(TX_FREQUENCY);
        // 25 ppm, and what it reads back low.
        let near = |khz: &u32| (hz - f64::from(*khz) * 1e3).abs() < 11_032.0;
        for (wrong, what) in [
            (!CHANNELS_KHZ.iter().any(near), "off the channels"),
            (tones, "test tones"),
            ((rate - 384e3).abs() > 1.0, "the wrong sample rate"),
            (
                self.number("phy out voltage0 rf_bandwidth") > 201e3,
                "too wide",
            ),
            (!self.started, "no samples"),
        ] {
            if wrong {
                self.mistakes.push(format!("{what} on the air: {entry}"));
            }
        }
    }

    fn read(&mut self, name: &str) -> Result<String> {
        let (name, divider) = resolve(name);
        self.access(format!("read {name}"), |board, _| {
            let known = board.attrs.get(&name).cloned();
            let text = known.ok_or_else(|| Error::invalid(format!("no {name}")))?;
            if let Some(divider) = divider {
                let rate = board.number(&name) / board.number(divider);
                return Ok(format!("{}", rate.floor()));
            }
            Ok(text)
        })
    }

    fn write(&mut self, name: &str, value: &str) -> Result<()> {
        let (name, divider) = resolve(name);
        self.access(format!("write {name} {value}"), |board, fault| {
            let refused = || Error::invalid(format!("{name} cannot be {value}"));
            if board.broken == Some(&*name) || !board.attrs.contains_key(&name) {
                return Err(refused());
            }
            let altered = |v: f64| match fault {
                Some(Fault::Altered) => v * 1.01 + 1.0,
                _ => v,
            };
            // The driver takes whole numbers only, but for gains and scales.
            let whole = |low: f64, high: f64| {
                let v = value.parse::<u64>().map_err(|_| refused())? as f64;
                (low..=high).contains(&v).then_some(v).ok_or_else(refused)
            };
            let decimal = |low: f64, high: f64| {
                let v = value.parse::<f64>().map_err(|_| refused())?;
                (low..=high).contains(&v).then_some(v).ok_or_else(refused)
            };
            let attr = name.rsplit(' ').next().unwrap_or_default();
            let new = match attr {
                _ if divider.is_some() => {
                    let full = board.number(&name);
                    let v = altered(whole(0.0, 61.44e6)?);
                    let known = [1.0, 8.0].into_iter().find(|d| (full / d - v).abs() <= 1.0);
                    match known {
                        Some(d) => d.to_string(),
                        // It says it worked.
                        None if fault == Some(Fault::Altered) => "1".into(),
                        None => return Err(refused()),
                    }
                }
                "powerdown" => match (whole(0.0, 1.0)? as u8, fault) {
                    (v, Some(Fault::Altered)) => (1 - v).to_string(),
                    (v, _) => v.to_string(),
                },
                // These read back a little low.
                "frequency" => (altered(whole(70e6, 6e9)?) - 1.0).floor().to_string(),
                "sampling_frequency" => (altered(whole(2.084e6, 61.44e6)?) - 1.0)
                    .floor()
                    .to_string(),
                "rf_bandwidth" => {
                    let v = altered(whole(0.0, 1e9)?);
                    v.clamp(200e3, 56e6).floor().to_string()
                }
                "scale" => format!("{:.6}", altered(decimal(0.0, 1.0)?)),
                "gain_control_mode" => value.into(),
                "calib_mode" => match value {
                    "manual_tx_quad" if fault != Some(Fault::Altered) => format!("{value} 14"),
                    "manual" | "manual_tx_quad" => "manual".into(),
                    "auto" => value.into(),
                    _ if value.starts_with("tx_quad") => {
                        board.calibrate(&name, false);
                        return Ok(());
                    }
                    // The driver takes anything, and does nothing.
                    _ => return Ok(()),
                },
                "hardwaregain" if name.starts_with("phy out") => {
                    // In steps of a quarter, and rather more power than less.
                    let v = altered(decimal(OFF_DB, 0.0)?);
                    format!("{:.6} dB", (v * 4.0).ceil() / 4.0)
                }
                "hardwaregain" => {
                    if board.attrs["phy in voltage0 gain_control_mode"] != "manual" {
                        return Err(refused());
                    }
                    format!("{:.6} dB", altered(decimal(-3.0, 71.0)?).round())
                }
                _ => return Err(refused()),
            };
            if fault == Some(Fault::Ignored) {
                return Ok(());
            }
            if board.tuning_wakes && name == TX_FREQUENCY {
                board.attrs.insert(TX_POWERDOWN.into(), "0".into());
            }
            let same = board.attrs.get(&name) == Some(&new);
            board.attrs.insert(divider.unwrap_or(&name).into(), new);
            if divider.is_none() && name != CALIB_MODE {
                board.calibrate(&name, same);
            }
            Ok(())
        })
    }

    /// The converter takes the oldest block. It has gone out only when so many
    /// more have been taken that the converter can no longer hold it.
    fn take(&mut self) -> Result<()> {
        self.access("wait for the dac".into(), |board, _| {
            if board.stalled {
                return Err(Error::invalid("timed out"));
            }
            let block = board.queued.pop_front();
            board.held.push_back(block.expect("nothing is queued"));
            // Starting sets it.
            if !std::mem::replace(&mut board.started, true) {
                board.dac_status |= 1;
            }
            if board.held.len() > REMOTE_BLOCKS
                && let Some(block) = board.held.pop_front()
                && board.radiates()
            {
                board.aired.extend(block);
            }
            Ok(())
        })
    }

    fn status(&mut self, device: &str) -> Result<&mut u32> {
        match device {
            "dac" => Ok(&mut self.dac_status),
            "adc" => Ok(&mut self.adc_status),
            _ => Err(Error::invalid(format!("registers of {device}"))),
        }
    }
}

/// The attribute that holds a value, and for a converter's rate the one with its
/// divider: the FPGA passes all samples on, or one in eight.
fn resolve(name: &str) -> (String, Option<&'static str>) {
    let divider = match name {
        "dac out voltage0 sampling_frequency" => Some("dac divider"),
        "adc in voltage0 sampling_frequency" => Some("adc divider"),
        _ => None,
    };
    let shared = divider.is_some()
        || name == "phy in voltage0 sampling_frequency"
        || name == "phy out voltage0 sampling_frequency";
    let name = if shared {
        "phy sampling_frequency"
    } else {
        name
    };
    (name.into(), divider)
}

impl hardware::Hardware for Fake {
    type Device<'a> = Device;

    fn attr(&self, _: &str) -> Option<String> {
        None
    }

    fn device(&self, name: &str) -> Result<Device> {
        let name = match name {
            "ad9361-phy" => "phy",
            "cf-ad9361-dds-core-lpc" => "dac",
            "cf-ad9361-lpc" => "adc",
            _ => return Err(Error::invalid(format!("no device {name}"))),
        };
        Ok(Device {
            fake: self.clone(),
            name,
        })
    }

    fn now(&self) -> Instant {
        self.board().now
    }

    fn sleep(&self, time: Duration) {
        self.board().pass(time);
        if std::mem::take(&mut self.board().visitor) {
            let _ = Pluto::new(self.clone());
        }
    }
}

pub struct Device {
    fake: Fake,
    name: &'static str,
}

impl hardware::Device for Device {
    type Channel = Channel;
    type Input = Input;
    type Output = Output;

    fn channel(&self, id: &str, direction: Direction) -> Result<Channel> {
        let way = match direction {
            Direction::Input => "in",
            Direction::Output => "out",
        };
        let name = format!("{} {way} {id}", self.name);
        let samples = ["dac out voltage", "adc in voltage"]
            .iter()
            .any(|p| name.strip_prefix(p).is_some_and(|n| n == "0" || n == "1"));
        let mut attrs = self.fake.board().attrs.clone().into_keys();
        if !samples && !attrs.any(|a| a.starts_with(&format!("{name} "))) {
            return Err(Error::invalid(format!("no channel {name}")));
        }
        Ok(Channel {
            fake: self.fake.clone(),
            name,
        })
    }

    fn read(&self, attr: &str) -> Result<String> {
        self.fake.board().read(&format!("{} {attr}", self.name))
    }

    fn write(&self, attr: &str, value: impl Display) -> Result<()> {
        let name = format!("{} {attr}", self.name);
        self.fake.board().write(&name, &value.to_string())
    }

    fn read_register(&self, address: u32) -> Result<u32> {
        let entry = format!("read {} register {address:#x}", self.name);
        self.fake.board().access(entry, |board, _| match address {
            STATUS => board.status(self.name).copied(),
            _ => Err(Error::invalid("no such register")),
        })
    }

    fn write_register(&self, address: u32, value: u32) -> Result<()> {
        let entry = format!("write {} register {address:#x} {value}", self.name);
        self.fake.board().access(entry, |board, fault| {
            if address != STATUS {
                return Err(Error::invalid("no such register"));
            }
            // Writing a one clears a bit.
            if fault != Some(Fault::Ignored) {
                *board.status(self.name)? &= !value;
            }
            Ok(())
        })
    }

    fn stream_iq(self, i: Channel, q: Channel, samples: usize, blocks: usize) -> Result<Input> {
        let entry = format!("open {}, {}, {samples} x {blocks}", i.name, q.name);
        self.fake.board().access(entry, |_, _| Ok(()))?;
        Ok(Input {
            device: self,
            samples,
            started: false,
        })
    }

    fn output_iq(self, i: Channel, q: Channel, samples: usize, blocks: usize) -> Result<Output> {
        let entry = format!("open {}, {}, {samples} x {blocks}", i.name, q.name);
        self.fake.board().access(entry, |board, fault| {
            if std::mem::replace(&mut board.streaming, true) {
                return Err(Error::invalid("the dac is in use"));
            }
            // Nobody gets a stream whose opening failed.
            board.streaming = fault != Some(Fault::Late);
            Ok(())
        })?;
        Ok(Output {
            device: self,
            samples,
            blocks,
        })
    }
}

pub struct Channel {
    fake: Fake,
    name: String,
}

impl hardware::Channel for Channel {
    fn read_number(&self, attr: &str) -> Result<f64> {
        let name = format!("{} {attr}", self.name);
        let text = self.fake.board().read(&name)?;
        number(&text, || name)
    }

    fn write(&self, attr: &str, value: impl Display) -> Result<()> {
        let name = format!("{} {attr}", self.name);
        self.fake.board().write(&name, &value.to_string())
    }
}

pub struct Input {
    device: Device,
    samples: usize,
    started: bool,
}

impl hardware::Input for Input {
    type Device = Device;

    fn device(&self) -> &Device {
        &self.device
    }

    fn read(&mut self, mut sink: impl FnMut(f32, f32)) -> Result<()> {
        let mut board = self.device.fake.board();
        board.access("read a block from the adc".into(), |board, _| {
            if board.input.len() < self.samples {
                return Err(Error::invalid("timed out"));
            }
            // Starting sets it.
            if !std::mem::replace(&mut self.started, true) {
                board.adc_status |= 1 << 2;
            }
            for (i, q) in board.input.drain(..self.samples) {
                sink(i, q);
            }
            Ok(())
        })
    }
}

pub struct Output {
    device: Device,
    samples: usize,
    blocks: usize,
}

impl hardware::Output for Output {
    type Device = Device;

    fn device(&self) -> &Device {
        &self.device
    }

    fn write(&mut self, mut source: impl FnMut() -> (f32, f32)) -> Result<()> {
        let mut board = self.device.fake.board();
        if board.queued.len() == self.blocks {
            board.take()?;
        }
        let block: Vec<_> = (0..self.samples).map(|_| source()).collect();
        let entry = "queue a block for the dac";
        board.access(entry.into(), |board, fault| {
            board.idle = Duration::ZERO;
            if fault == Some(Fault::Ignored) {
                // A hole, which the converter notices.
                board.queued.push_back(Vec::new());
                board.dac_status |= 1;
            } else {
                board.queued.push_back(block);
            }
            Ok(())
        })
    }

    fn wait(&mut self, blocks: usize) -> Result<()> {
        let mut board = self.device.fake.board();
        while board.queued.len() > blocks {
            board.take()?;
        }
        Ok(())
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let mut board = self.device.fake.board();
        board.log.push("close the dac".into());
        if board.radiates() {
            board.mistakes.push("the stream ended on the air".into());
        }
        // What has not gone out by now never does.
        board.queued.clear();
        board.held.clear();
        (board.streaming, board.started) = (false, false);
    }
}

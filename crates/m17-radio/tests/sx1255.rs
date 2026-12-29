//! The SX1255 backend with a chip that exists only here.
//!
//! The chip follows the tables of the datasheet (Rev. 3.1), and not the backend: what it
//! does with a value, the backend does not know. It was never compared with a real one.

use m17_phy::{Complex32, IQ_RATE, mixer::Mixer, resample::Resampler, rx::Event, rx::Receiver};
use m17_radio::{
    file::{self, Format},
    sx1255::{Bus, Gain, SAMPLE_RATE, Settings, Sx1255, unpack},
};
use std::{cell::RefCell, io, rc::Rc, time::Duration};

/// Reset value and writable bits of 0x00 to 0x13, from tables 5-1 to 5-5. Those that the
/// datasheet marks with a star differ after a reset from what it recommends, and it does
/// not say how. So they are something else here.
const REGISTERS: [(u8, u8); 0x14] = [
    (0x01, 0x0F),
    (0xC0, 0xFF),
    (0xE3, 0xFF),
    (0x8E, 0xFF),
    (0xC0, 0xFF),
    (0xE3, 0xFF),
    (0x8E, 0xFF),
    (0x11, 0x00),
    (0x20, 0x7F),
    (0x20, 0x3F),
    (0x60, 0x7F),
    (0x02, 0x07),
    (0x3F, 0xFF),
    (0xE1, 0xFF),
    (0x06, 0x07),
    (0x00, 0xFF),
    (0x02, 0x0F),
    (0x00, 0x00),
    (0x00, 0xFF),
    (0x00, 0xFC),
];

#[derive(Debug, Default)]
struct Chip {
    registers: [u8; 0x14],
    in_reset: bool,
    /// How long the pin was high, and how long ago it went low.
    pulse: Duration,
    since_reset: Duration,
    /// How long the receiver has been on.
    receiving: Duration,
    /// The frequency in use, which changes with the lowest byte.
    rx_word: u32,
    accesses: u32,
    // What is wrong with it.
    absent: Option<u8>,
    version: Option<u8>,
    never_locks: bool,
    /// It reports that it sends no samples.
    silent: bool,
    /// This register keeps its value.
    stuck: Option<usize>,
    /// The wires fail from this access on.
    fails_after: Option<u32>,
}

impl Chip {
    fn power_up(&mut self) {
        self.registers = REGISTERS.map(|(value, _)| value);
        self.rx_word = 0xC0_E38E;
        self.receiving = Duration::ZERO;
    }

    fn ready(&self) -> bool {
        !self.in_reset && self.since_reset >= Duration::from_millis(5)
    }

    /// Table 4-7: bits per sample in mode B2 with the first set of factors, if the chip
    /// can do it at all.
    fn bits(&self) -> Option<u32> {
        let (i2s, bridge) = (self.registers[0x12], self.registers[0x13]);
        let divider = [1, 2, 4, 8, 12, 16, 24, 32, 48].get(usize::from(i2s & 0xF))?;
        let m = u32::from(bridge >> 6 & 1);
        let factor = (8 * 3u32.pow(m)) << (bridge >> 3 & 7);
        assert_eq!(bridge >> 7, 0, "the second set is for 36 MHz");
        assert_eq!(i2s >> 4 & 3, 2, "not plain I2S");
        assert_eq!(i2s >> 6, 0, "one direction is off");
        let bits = factor / 2 / divider;
        (factor % (2 * divider) == 0 && (8..=32).contains(&bits)).then_some(bits)
    }

    fn rate(&self) -> u32 {
        let bridge = self.registers[0x13];
        32_000_000 / ((8 * 3u32.pow(u32::from(bridge >> 6 & 1))) << (bridge >> 3 & 7))
    }

    fn read(&self, address: u8) -> u8 {
        let receives = self.registers[0] & 3 == 3;
        let value = self.registers[usize::from(address)];
        match address {
            0x07 => self.version.unwrap_or(value),
            0x11 => {
                // 0.5 ms for the oscillator and 0.15 ms for the synthesizer.
                let locked =
                    receives && !self.never_locks && self.receiving >= Duration::from_micros(650);
                u8::from(locked) << 1 | 1 << 2
            }
            0x13 => value | u8::from(receives && (self.silent || self.bits().is_none())) << 1,
            _ => value,
        }
    }
}

#[derive(Clone, Default)]
struct Wires(Rc<RefCell<Chip>>);

impl Wires {
    fn new(fault: impl FnOnce(&mut Chip)) -> Self {
        let wires = Wires::default();
        {
            let mut chip = wires.0.borrow_mut();
            chip.power_up();
            // Left behind by another program: transmitting at full power.
            chip.registers[0x00] = 0x0F;
            chip.registers[0x08] = 0x3F;
            fault(&mut chip);
        }
        wires
    }

    fn register(&self, address: usize) -> u8 {
        self.0.borrow().registers[address]
    }

    fn access(&self) -> io::Result<()> {
        let mut chip = self.0.borrow_mut();
        chip.accesses += 1;
        if chip.fails_after.is_some_and(|n| chip.accesses > n) {
            return Err(io::Error::other("the wires fail"));
        }
        assert!(chip.ready(), "too soon after the reset");
        Ok(())
    }
}

impl Bus for Wires {
    fn read(&mut self, address: u8) -> io::Result<u8> {
        self.access()?;
        let chip = self.0.borrow();
        Ok(chip.absent.unwrap_or_else(|| chip.read(address)))
    }

    fn write(&mut self, address: u8, values: &[u8]) -> io::Result<()> {
        self.access()?;
        let mut chip = self.0.borrow_mut();
        for (address, value) in (usize::from(address)..).zip(values) {
            let (_, writable) = REGISTERS[address];
            assert_eq!(value & !writable, 0, "bits of {address:#x} without a use");
            match address {
                // The transmitter, or a part of it.
                0x00 => assert_eq!(value & 0x0C, 0, "the transmitter was switched on"),
                0x0C => assert!(
                    (1..=6).contains(&(value >> 5)),
                    "a gain that is not to be used"
                ),
                0x12 | 0x13 => assert_eq!(chip.registers[0] & 2, 0, "the rate, while receiving"),
                _ => {}
            }
            if chip.stuck != Some(address) {
                chip.registers[address] = *value;
            }
            if address == 0x03 {
                let [a, b, c] = [1, 2, 3].map(|i| u32::from(chip.registers[i]));
                chip.rx_word = a << 16 | b << 8 | c;
            }
            if address == 0x00 && value & 2 == 0 {
                chip.receiving = Duration::ZERO;
            }
        }
        Ok(())
    }

    fn reset(&mut self, high: bool) -> io::Result<()> {
        let mut chip = self.0.borrow_mut();
        if chip.in_reset && !high {
            assert!(chip.pulse >= Duration::from_micros(100), "a short reset");
            chip.power_up();
            chip.since_reset = Duration::ZERO;
        }
        chip.in_reset = high;
        chip.pulse = Duration::ZERO;
        Ok(())
    }

    fn sleep(&mut self, time: Duration) {
        let mut chip = self.0.borrow_mut();
        chip.since_reset += time;
        chip.pulse += time;
        if chip.registers[0] & 2 != 0 {
            chip.receiving += time;
        }
    }
}

const SETTINGS: Settings = Settings {
    channel_hz: 441.15e6,
    ppm: 0.0,
    gain: Gain {
        lna_db: 24,
        pga_db: 10,
    },
};

/// Off, whatever the rest does.
fn expect_no_transmitter(wires: &Wires) {
    assert_eq!(wires.register(0x00) & 0x0C, 0, "the transmitter is on");
}

#[test]
fn it_receives_on_the_channel() {
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    assert_eq!(wires.register(0x00), 0x01);
    assert_eq!(wires.register(0x08), 0x00, "not the lowest transmit gain");
    let shift = chip.receive(&SETTINGS).unwrap();
    {
        let chip = wires.0.borrow();
        assert_eq!((chip.rate(), chip.bits()), (SAMPLE_RATE, Some(32)));
        let lo = f64::from(chip.rx_word) * 32e6 / 1_048_576.0;
        assert!((lo + shift - 441.15e6).abs() < 0.01);
        assert_eq!(chip.registers[0x00], 0x03);
        // 24 dB below the most, and 10 dB above the least.
        assert_eq!(chip.registers[0x0C], 4 << 5 | 5 << 1 | 1);
        // Values that libsx1255 and jancona/m17 use for this rate, too.
        let filters = [0x0D, 0x12, 0x13].map(|i: usize| chip.registers[i]);
        assert_eq!(filters, [0x37, 0x22, 0x2C]);
        assert_eq!(chip.registers[0x10], 0x02, "loopback, or no clock");
    }
    chip.check().unwrap();
    // Another channel without a reset.
    let other = Settings {
        channel_hz: 440.925e6,
        ..SETTINGS
    };
    let shift = chip.receive(&other).unwrap();
    let lo = f64::from(wires.0.borrow().rx_word) * 32e6 / 1_048_576.0;
    assert!((lo + shift - 440.925e6).abs() < 0.01);
    drop(chip);
    assert_eq!(wires.register(0x00), 0x00, "still awake");
}

#[test]
fn a_chip_that_is_not_there_or_unknown_is_an_error() {
    for level in [0x00, 0xFF] {
        let error = Sx1255::new(Wires::new(|c| c.absent = Some(level))).err();
        assert_eq!(error.unwrap().to_string(), "no SX1255 answers");
    }
    let error = Sx1255::new(Wires::new(|c| c.version = Some(0x21))).err();
    assert!(error.unwrap().to_string().contains("0x21"));
}

#[test]
fn it_stops_if_the_oscillator_does_not_lock() {
    let wires = Wires::new(|c| c.never_locks = true);
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    let error = chip.receive(&SETTINGS).unwrap_err().to_string();
    assert!(error.contains("does not lock"), "{error}");
    assert_eq!(wires.register(0x00), 0x01);
}

/// A write that is not taken is noticed, whichever register it is.
#[test]
fn a_register_that_keeps_its_value_is_an_error() {
    for address in [0x00, 0x01, 0x02, 0x03, 0x08, 0x0C, 0x0D, 0x0E, 0x12, 0x13] {
        let wires = Wires::new(|c| c.stuck = Some(address));
        let error = Sx1255::new(wires.clone())
            .and_then(|mut chip| chip.receive(&SETTINGS))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("{address:#04x}")),
            "{address:#x}: {error}"
        );
        expect_no_transmitter(&wires);
    }
}

#[test]
fn wires_that_fail_at_any_moment_are_an_error() {
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    chip.receive(&SETTINGS).unwrap();
    let all = wires.0.borrow().accesses;
    assert!(all > 20);
    for n in 0..all {
        let wires = Wires::new(|c| c.fails_after = Some(n));
        let result = Sx1255::new(wires.clone()).and_then(|mut chip| chip.receive(&SETTINGS));
        assert_eq!(result.unwrap_err().to_string(), "the wires fail", "{n}");
        // The reset alone has switched it off, before the first access.
        expect_no_transmitter(&wires);
    }
}

#[test]
fn a_reset_by_itself_is_noticed() {
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    chip.receive(&SETTINGS).unwrap();
    wires.0.borrow_mut().power_up();
    assert!(chip.check().is_err());
    // It can be set up again.
    chip.receive(&SETTINGS).unwrap();
    chip.check().unwrap();
    wires.0.borrow_mut().never_locks = true;
    let error = chip.check().unwrap_err().to_string();
    assert!(error.contains("lost its lock"), "{error}");
}

#[test]
fn what_changes_behind_its_back_is_noticed() {
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    chip.receive(&SETTINGS).unwrap();
    // The gain only, and it still receives.
    wires.0.borrow_mut().registers[0x0C] ^= 0x02;
    let error = chip.check().unwrap_err().to_string();
    assert!(error.contains("0x0c"), "{error}");
    wires.0.borrow_mut().registers[0x0C] ^= 0x02;
    chip.check().unwrap();
    wires.0.borrow_mut().silent = true;
    let error = chip.check().unwrap_err().to_string();
    assert_eq!(error, "the chip sends no samples");
}

#[test]
fn gains_that_do_not_exist_are_refused() {
    let mut chip = Sx1255::new(Wires::new(|_| {})).unwrap();
    let mut try_gain = |lna_db, pga_db| {
        let gain = Gain { lna_db, pga_db };
        chip.receive(&Settings { gain, ..SETTINGS })
    };
    for lna in [0, 12, 24, 36, 42, 48] {
        try_gain(lna, 30).unwrap();
    }
    for (lna, pga) in [
        (6, 0),
        (18, 0),
        (30, 0),
        (49, 0),
        (48, 1),
        (48, 32),
        (255, 255),
    ] {
        assert!(try_gain(lna, pga).is_err(), "{lna} {pga}");
    }
}

/// What the chip would deliver of another program's transmission: 20 kHz above its
/// frequency, with a DC spike 20 dB above it.
fn received(shift_hz: f64) -> Vec<u8> {
    let bytes = include_bytes!("data/jancona_voice_125k.cs16");
    let mut iq = file::read(&mut bytes.as_slice(), Format::Cs16, usize::MAX / 8).unwrap();
    Mixer::new(-shift_hz, SAMPLE_RATE.into()).process(&mut iq);
    let spike = Complex32::new(0.6, -0.4);
    iq.iter()
        .map(|z| z * 0.144 + spike)
        .flat_map(|z| [z.re, z.im])
        .flat_map(|x| ((f64::from(x) * 2f64.powi(31)) as i32).to_le_bytes())
        .collect()
}

#[test]
fn its_samples_decode() {
    let mut chip = Sx1255::new(Wires::new(|_| {})).unwrap();
    let shift = chip.receive(&SETTINGS).unwrap();
    let bytes = received(shift);
    let mut mixer = Mixer::new(shift, SAMPLE_RATE.into());
    let mut resampler = Resampler::new(SAMPLE_RATE, IQ_RATE as u32);
    let (mut receiver, mut events) = (Receiver::default(), Vec::new());
    for block in bytes.chunks(8 * 5000) {
        let (mut iq, mut resampled) = (Vec::new(), Vec::new());
        unpack(block, &mut iq);
        mixer.process(&mut iq);
        resampler.process(&iq, &mut resampled);
        receiver.process(&resampled, &mut events);
    }
    let Event::Lsf(lsf) = &events[0] else {
        panic!("{:?}", events[0]);
    };
    assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("N0CALL", "@ALL"));
    let payloads: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Frame { frame, .. } => Some(frame.payload),
            _ => None,
        })
        .collect();
    assert_eq!(payloads.len(), 20);
    for (i, payload) in payloads.iter().enumerate() {
        assert_eq!(*payload, std::array::from_fn(|j| (16 * i + j) as u8));
    }
    assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
}

#[test]
fn samples_have_i_first_and_the_lowest_byte_first() {
    let mut iq = Vec::new();
    unpack(
        &[
            0, 0, 0, 0x40, 0, 0, 0, 0x80, 0xFF, 0xFF, 0xFF, 0x7F, 0, 0, 0,
        ],
        &mut iq,
    );
    assert_eq!(iq, [Complex32::new(0.5, -1.0)]);
}

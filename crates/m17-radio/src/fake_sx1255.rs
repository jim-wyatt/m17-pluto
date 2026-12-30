//! An SX1255 that exists only in the tests, also in those of `hotspot`, which includes
//! this file. No other build has it.
//!
//! The chip follows the tables of the datasheet (Rev. 3.1), and not the backend: what it
//! does with a value, the backend does not know. It was never compared with a real one.
//! What must never happen, whatever goes wrong, it notes in `mistakes`.
#![allow(dead_code)]

use m17_radio::sx1255::Bus;
use std::{
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Of the SERA band plan, in kHz. Typed in from the plan, not taken from the program.
const CHANNELS_KHZ: [u32; 10] = [
    440_925, 440_950, 440_975, 441_025, 441_050, 441_075, 441_100, 441_125, 441_150, 441_175,
];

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
pub struct Chip {
    pub registers: [u8; 0x14],
    pub in_reset: bool,
    /// How long the pin was high, and how long ago it went low.
    pulse: Duration,
    since_reset: Duration,
    /// How long the receiver has been on.
    receiving: Duration,
    /// The frequency in use, which changes with the lowest byte.
    pub rx_word: u32,
    /// How long the transmitter's oscillator has been on.
    sending: Duration,
    /// Of the program that owns it, not of the watchdog.
    pub accesses: u32,
    /// Everything that was on the air: the frequency's register, and the gain's.
    pub aired: Vec<(u32, u8)>,
    pub mistakes: Vec<String>,
    /// Somebody holds the reset pin.
    pub pin_taken: bool,
    // What is wrong with it.
    pub absent: Option<u8>,
    pub version: Option<u8>,
    pub never_locks: bool,
    /// It reports that it sends no samples.
    pub silent: bool,
    /// This register keeps its value.
    pub stuck: Option<usize>,
    /// The wires fail from this access on.
    pub fails_after: Option<u32>,
    /// Only this access fails.
    pub fails_at: Option<u32>,
    pub tx_never_locks: bool,
    /// What the unused bits of 0x00 read.
    pub unused: u8,
    /// The reset pin leads nowhere.
    pub pin_dead: bool,
}

impl Chip {
    pub fn power_up(&mut self) {
        self.registers = REGISTERS.map(|(value, _)| value);
        self.rx_word = 0xC0_E38E;
        self.receiving = Duration::ZERO;
        self.sending = Duration::ZERO;
    }

    fn ready(&self) -> bool {
        !self.in_reset && self.since_reset >= Duration::from_millis(5)
    }

    /// Table 4-7: bits per sample in mode B2 with the first set of factors, if the chip
    /// can do it at all.
    pub fn bits(&self) -> Option<u32> {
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

    pub fn rate(&self) -> u32 {
        let bridge = self.registers[0x13];
        32_000_000 / ((8 * 3u32.pow(u32::from(bridge >> 6 & 1))) << (bridge >> 3 & 7))
    }

    pub fn transmits(&self) -> bool {
        self.registers[0] & 0x08 != 0
    }

    pub fn tx_word(&self) -> u32 {
        let [a, b, c] = [4, 5, 6].map(|i| u32::from(self.registers[i]));
        a << 16 | b << 8 | c
    }

    /// After every write: what is on the air now, and whether it may be.
    fn listen(&mut self) {
        if !self.transmits() {
            return;
        }
        let (word, gain) = (self.tx_word(), self.registers[0x08]);
        if self.aired.last() != Some(&(word, gain)) {
            self.aired.push((word, gain));
        }
        let hz = f64::from(word) * 32e6 / 1_048_576.0;
        // 3 ppm, and half a step.
        let near = |khz: &u32| (hz - f64::from(*khz) * 1e3).abs() < 1_339.0;
        let loss = 3 * (3 - i32::from(gain >> 4)) + 2 * (15 - i32::from(gain & 0xF));
        for (wrong, what) in [
            (!CHANNELS_KHZ.iter().any(near), "off the channels"),
            (gain > 0x3F || loss < 20, "too much power"),
            (!self.tx_locked(), "the amplifier before the lock"),
            (self.registers[0x0A] & 0x1F != 0, "a wide filter"),
            (self.registers[0x0B] != 5, "few taps"),
            (self.registers[0x10] & 0x0D != 0, "loopback"),
        ] {
            if wrong {
                self.mistakes
                    .push(format!("{what}: {:02x?}", self.registers));
            }
        }
    }

    fn tx_locked(&self) -> bool {
        // 0.12 ms, once the reference runs.
        let on = self.registers[0] & 5 == 5;
        on && !self.tx_never_locks && self.sending >= Duration::from_micros(120)
    }

    fn read(&self, address: u8) -> u8 {
        let receives = self.registers[0] & 3 == 3;
        let value = self.registers[usize::from(address)];
        match address {
            0x00 => value | self.unused,
            0x07 => self.version.unwrap_or(value),
            0x11 => {
                // 0.5 ms for the oscillator and 0.15 ms for the synthesizer.
                let locked =
                    receives && !self.never_locks && self.receiving >= Duration::from_micros(650);
                u8::from(self.tx_locked()) | u8::from(locked) << 1 | 1 << 2
            }
            0x13 => value | u8::from(receives && (self.silent || self.bits().is_none())) << 1,
            _ => value,
        }
    }
}

/// What a program has of the board.
#[derive(Default)]
pub struct Wires {
    chip: Arc<Mutex<Chip>>,
    /// This program owns it, and is not the watchdog.
    owner: bool,
}

/// Another look at the same board, by its owner.
impl Clone for Wires {
    fn clone(&self) -> Self {
        Wires {
            chip: self.chip.clone(),
            owner: true,
        }
    }
}

impl Wires {
    pub fn new(fault: impl FnOnce(&mut Chip)) -> Self {
        let wires = Wires::default().clone();
        {
            let mut chip = wires.chip();
            chip.power_up();
            // Left behind by another program: transmitting at full power.
            chip.registers[0x00] = 0x0F;
            chip.registers[0x08] = 0x3F;
            fault(&mut chip);
        }
        wires
    }

    /// As the watchdog has it.
    pub fn beside(&self) -> Self {
        Wires {
            chip: self.chip.clone(),
            owner: false,
        }
    }

    pub fn chip(&self) -> MutexGuard<'_, Chip> {
        self.chip.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn register(&self, address: usize) -> u8 {
        self.chip().registers[address]
    }

    fn access(&self) -> io::Result<()> {
        let mut chip = self.chip();
        if !self.owner {
            return match chip.fails_after {
                Some(n) if chip.accesses > n => Err(io::Error::other("the wires fail")),
                _ => Ok(()),
            };
        }
        chip.accesses += 1;
        let n = chip.accesses;
        if chip.fails_after.is_some_and(|after| n > after) || chip.fails_at == Some(n) {
            return Err(io::Error::other("the wires fail"));
        }
        assert!(chip.in_reset || chip.ready(), "too soon after the reset");
        Ok(())
    }
}

impl Bus for Wires {
    fn read(&mut self, address: u8) -> io::Result<u8> {
        self.access()?;
        let chip = self.chip();
        if chip.in_reset {
            return Ok(0);
        }
        Ok(chip.absent.unwrap_or_else(|| chip.read(address)))
    }

    fn write(&mut self, address: u8, values: &[u8]) -> io::Result<()> {
        self.access()?;
        let mut chip = self.chip();
        if chip.in_reset {
            return Ok(());
        }
        for (address, value) in (usize::from(address)..).zip(values) {
            let (_, writable) = REGISTERS[address];
            assert_eq!(value & !writable, 0, "bits of {address:#x} without a use");
            let running = chip.registers[0] & 6 != 0;
            match address {
                0x0C => assert!(
                    (1..=6).contains(&(value >> 5)),
                    "a gain that is not to be used"
                ),
                0x12 | 0x13 => assert!(!running, "the rate, while it runs"),
                0x04..=0x06 | 0x09..=0x0B if chip.transmits() => chip
                    .mistakes
                    .push(format!("{address:#x} changed while transmitting")),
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
            if address == 0x00 && value & 4 == 0 {
                chip.sending = Duration::ZERO;
            }
            chip.listen();
        }
        Ok(())
    }

    fn reset(&mut self, high: bool) -> io::Result<()> {
        let mut chip = self.chip();
        if !self.owner && chip.pin_taken {
            return Err(io::Error::other("the pin is busy"));
        }
        if chip.pin_dead {
            return Ok(());
        }
        if high {
            chip.power_up();
        } else if chip.in_reset {
            assert!(chip.pulse >= Duration::from_micros(100), "a short reset");
            chip.since_reset = Duration::ZERO;
        }
        chip.in_reset = high;
        chip.pulse = Duration::ZERO;
        Ok(())
    }

    fn sleep(&mut self, time: Duration) {
        let mut chip = self.chip();
        chip.since_reset += time;
        chip.pulse += time;
        if chip.registers[0] & 2 != 0 {
            chip.receiving += time;
        }
        if chip.registers[0] & 4 != 0 {
            chip.sending += time;
        }
    }
}

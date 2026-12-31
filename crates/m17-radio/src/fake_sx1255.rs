//! An SX1255 that exists only in the tests, also in those of `hotspot`, which includes
//! this file. No other build has it.
//!
//! The chip follows the tables of the datasheet (Rev. 3.1), and not the backend: what it
//! does with a value, the backend does not know. It was never compared with a real one.
//! What must never happen, whatever goes wrong, it notes in `mistakes`.
#![allow(dead_code)]

use m17_radio::{rate::Ask, sx1255::Bus};
use std::{
    io,
    path::Path,
    process::Command,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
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
    /// Of the board's reference oscillator, whatever the program believes. 32 MHz unless a
    /// test changes it.
    pub crystal_hz: u32,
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
    /// Which registers were written since the transmitter was switched off, a bit for each.
    told: u32,
    /// Everything that was on the air: the frequency's register, and the gain's.
    pub aired: Vec<(u32, u8)>,
    pub mistakes: Vec<String>,
    /// How often it was told to have the amplifier off, whether it was on or not.
    pub silenced: u32,
    /// When the amplifier was switched on, or off.
    pub switched: Vec<(Instant, bool)>,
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
    /// The transmitter's frequency changes when the amplifier comes on.
    pub slips: bool,
    /// It resets itself just before this access.
    pub resets_at: Option<u32>,
    /// The owner switches everything on when the watchdog reads this register.
    pub on_again_at: Option<u8>,
    /// What the unused bits of 0x00 read.
    pub unused: u8,
    /// The reset pin leads nowhere.
    pub pin_dead: bool,
    /// The board turns the reset pin round: low holds the chip in reset.
    pub pin_inverted: bool,
    /// What the wire back makes of a byte. It also gets the number of the access.
    pub spoils: Option<fn(u32, u8) -> u8>,
    /// The wire to the chip is always low, so that everything reads register 0x00.
    pub deaf: bool,
    /// The reference oscillator does not start.
    pub no_oscillator: bool,
    /// It locks below this frequency in Hz only.
    pub locks_below: Option<f64>,
    /// It says that its supply is low.
    pub weak: bool,
    /// The reference oscillator runs, but the chip never says so.
    pub keeps_quiet: bool,
    /// The receiver locks only every second time that it is switched on.
    pub locks_late: bool,
    /// How often it was.
    starts: u32,
    /// The registers of the frequencies tell which are in use, and not what was written last.
    pub tells_used: bool,
    used: [u8; 6],
}

impl Chip {
    pub fn power_up(&mut self) {
        self.registers = REGISTERS.map(|(value, _)| value);
        self.rx_word = 0xC0_E38E;
        self.used.copy_from_slice(&self.registers[1..7]);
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
        self.crystal_hz / ((8 * 3u32.pow(u32::from(bridge >> 6 & 1))) << (bridge >> 3 & 7))
    }

    pub fn transmits(&self) -> bool {
        self.registers[0] & 0x08 != 0
    }

    pub fn tx_word(&self) -> u32 {
        let [a, b, c] = [4, 5, 6].map(|i| u32::from(self.registers[i]));
        a << 16 | b << 8 | c
    }

    /// Where the transmitter's oscillator is.
    pub fn tx_hz(&self) -> f64 {
        f64::from(self.tx_word()) * f64::from(self.crystal_hz) / 1_048_576.0
    }

    /// After every write: what is on the air now, and whether it may be.
    fn listen(&mut self) {
        let hz = self.tx_hz();
        // 3 ppm, and half a step.
        let most = 1_323.6 + f64::from(self.crystal_hz) / 2_097_152.0;
        let near = |khz: &u32| (hz - f64::from(*khz) * 1e3).abs() < most;
        let off = !CHANNELS_KHZ.iter().any(near);
        // Even without the amplifier something may leak out.
        if off && self.registers[0] & 0x0C != 0 {
            self.mistakes.push(format!("the oscillator at {hz} Hz"));
        }
        if !self.transmits() {
            return;
        }
        let (word, gain) = (self.tx_word(), self.registers[0x08]);
        if self.aired.last() != Some(&(word, gain)) {
            self.aired.push((word, gain));
        }
        let loss = 3 * (3 - i32::from(gain >> 4)) + 2 * (15 - i32::from(gain & 0xF));
        for (wrong, what) in [
            (gain > 0x3F || loss < 20, "too much power"),
            (!self.tx_locked(), "the amplifier before the lock"),
            (self.registers[0x0A] & 0x1F != 0, "a wide filter"),
            (self.registers[0x0B] != 5, "few taps"),
            (self.registers[0x10] & 0x0D != 0, "loopback"),
            (self.registers[0x10] & 0x02 == 0, "no clock output"),
            (self.registers[0x12] != 0x22, "another clock of the samples"),
            // A broken transfer could have changed what was written earlier: 0x04 to 0x06,
            // 0x08 to 0x09, and 0x10.
            (!self.told & 0x1_0370 != 0, "not all set up anew"),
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
            0x01..=0x06 if self.tells_used => self.used[usize::from(address) - 1],
            0x07 => self.version.unwrap_or(value),
            0x11 => {
                // 0.5 ms for the oscillator and 0.15 ms for the synthesizer.
                let hz = f64::from(self.rx_word) * f64::from(self.crystal_hz) / 1_048_576.0;
                let far = self.locks_below.is_some_and(|most| hz > most);
                let runs = self.registers[0] & 1 != 0 && !self.no_oscillator;
                let locked = receives
                    && runs
                    && !far
                    && !self.never_locks
                    && !(self.locks_late && self.starts % 2 == 1)
                    && self.receiving >= Duration::from_micros(650);
                u8::from(self.tx_locked())
                    | u8::from(locked) << 1
                    | u8::from(runs && !self.keeps_quiet) << 2
                    | u8::from(self.weak) << 3
            }
            0x13 => value | u8::from(receives && (self.silent || self.bits().is_none())) << 1,
            _ => value,
        }
    }
}

/// Stands in for `arecord`: silence in pieces of 4096 samples, as they come from the sound
/// card. At each of these rates for 8 s, and at the last one for ever.
pub fn recorder(rates: &[u32]) -> Command {
    let mut command = Command::new("python3");
    command.args([
        "-c",
        "import os, sys, time\n\
         due = time.monotonic()\n\
         for rate in sys.argv[1:]:\n    \
             end = due + (8 if rate != sys.argv[-1] else 1e9)\n    \
             while due < end:\n        \
                 due += 4096 / int(rate)\n        \
                 time.sleep(max(0, due - time.monotonic()))\n        \
                 data = bytes(4096 * 8)\n        \
                 while data: data = data[os.write(1, data):]",
    ]);
    command.args(rates.iter().map(u32::to_string));
    command
}

/// Stands in for what Linux says about the sound card behind such a `recorder`, which counts
/// all the time, and 16 samples at once.
pub fn counter(recorder: u32, rates: &[u32]) -> Ask {
    let (start, rates) = (Instant::now(), rates.to_vec());
    Box::new(move |name| {
        if name == "hw_params" {
            return Ok("rate: 48000 (48000/1)\nperiod_size: 4096\nbuffer_size: 65536\n".into());
        }
        let time = start.elapsed().as_secs_f64();
        let mut count = 0.0;
        for (n, rate) in rates.iter().enumerate() {
            let most = if n + 1 < rates.len() { 8.0 } else { 1e9 };
            count += (time - 8.0 * n as f64).clamp(0.0, most) * f64::from(*rate);
        }
        let count = count as u64 / 16 * 16;
        Ok(format!(
            "state: RUNNING\nowner_pid   : {recorder}\ntrigger_time: 7.5\nhw_ptr      : {count}\n"
        ))
    })
}

/// Stands in for `arecord` and a sound card with a buffer of 4,096 samples and 512 in a period.
/// If it is late by more than that buffer, those samples are lost, and it writes into `lost` how
/// often that was.
pub fn small_recorder(rate: u32, lost: &Path) -> Command {
    let mut command = Command::new("python3");
    command.args([
        "-c",
        "import os, sys, time\n\
         clock, rate, lost, taken = time.monotonic, int(sys.argv[1]), 0, 0\n\
         start = clock()\n\
         while True:\n    \
             time.sleep(max(0, start + (taken + 512) / rate - clock()))\n    \
             if (clock() - start) * rate - taken > 4096:\n        \
                 lost += 1\n        \
                 open(sys.argv[2] + '.new', 'w').write(str(lost))\n        \
                 os.replace(sys.argv[2] + '.new', sys.argv[2])\n        \
                 print('overrun!!! (at least 1 ms long)', file=sys.stderr, flush=True)\n        \
                 start, taken = clock(), 0\n        \
                 continue\n    \
             data = bytes(512 * 8)\n    \
             while data: data = data[os.write(1, data):]\n    \
             taken += 512\n",
    ]);
    command.arg(rate.to_string()).arg(lost);
    command
}

/// What Linux says about the sound card behind a `small_recorder`. After a loss it counts from 0.
pub fn small_counter(recorder: u32, rate: u32, lost: &Path) -> Ask {
    let (mut start, mut run, lost) = (Instant::now(), String::new(), lost.to_owned());
    Box::new(move |name| {
        if name == "hw_params" {
            return Ok("rate: 48000 (48000/1)\nperiod_size: 512\nbuffer_size: 4096\n".into());
        }
        let now = std::fs::read_to_string(&lost).unwrap_or_default();
        if now != run {
            (start, run) = (Instant::now(), now);
        }
        let count = (start.elapsed().as_secs_f64() * f64::from(rate)) as u64 / 16 * 16;
        Ok(format!(
            "state: RUNNING\nowner_pid   : {recorder}\ntrigger_time: 7.5{run}\n\
             hw_ptr      : {count}\n"
        ))
    })
}

/// Stands in for `aplay` and the sound card behind it: it begins once so many samples wait,
/// plays them at this rate, and tells how many it has played, as Linux does. What it takes
/// goes into `out`, too. After so many seconds it hangs, and the sound card runs dry. It ends
/// if this program does, however that happens.
///
/// What it tells turns over after half a second, as in a 32-bit Linux kernel at 2^30. There, a
/// real one begins at 0 and would need 2.4 hours.
pub fn player(rate: u32, waiting: usize, hangs: f64, out: &Path, status: &Path) -> Command {
    let mut command = Command::new("python3");
    command.args([
        "-c",
        "import os, sys, threading, time\n\
         rate, size, hangs = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3])\n\
         out, status = open(sys.argv[4], 'ab', 0), sys.argv[5]\n\
         given, start, over = 0, None, False\n\
         clock = time.monotonic\n\
         def played():\n    \
             return min(given, int((clock() - start) * rate)) if start else 0\n\
         def write(text):\n    \
             open(status + '.new', 'w').write(text)\n    \
             os.replace(status + '.new', status)\n\
         def turned(count):\n    \
             return (count - 62500) % 2**30\n\
         def tell():\n    \
             write(f'state: RUNNING\\nowner_pid   : {os.getpid()}\\n'\n          \
                   f'hw_ptr      : {turned(played())}\\nappl_ptr    : {turned(given)}\\n')\n\
         def telling():\n    \
             while not over:\n        \
                 if os.getppid() != int(sys.argv[6]): os._exit(1)\n        \
                 tell(); time.sleep(0.002)\n\
         tell()\n\
         thread = threading.Thread(target=telling, daemon=True)\n\
         thread.start()\n\
         while data := sys.stdin.buffer.read(8192):\n    \
             while start and given + len(data) // 8 - played() > size: time.sleep(0.001)\n    \
             if start and clock() - start > hangs: time.sleep(60)\n    \
             if start and (clock() - start) * rate > given:\n        \
                 print('underrun!!! (at least 1 ms long)', file=sys.stderr, flush=True)\n        \
                 given, start = 0, None\n    \
             out.write(data)\n    \
             given += len(data) // 8\n    \
             if given >= size and not start: start = clock()\n\
         start = start or clock()\n\
         while played() < given: time.sleep(0.001)\n\
         over = True\n\
         thread.join()\n\
         write('closed\\n')\n",
    ]);
    command.args([rate.to_string(), waiting.to_string(), hangs.to_string()]);
    command.args([out, status]);
    command.arg(std::process::id().to_string());
    command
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
            chip.crystal_hz = 32_000_000;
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
        if chip.resets_at == Some(n) {
            chip.power_up();
        }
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
        let mut chip = self.chip();
        if chip.in_reset {
            return Ok(0);
        }
        if !self.owner && chip.on_again_at == Some(address) {
            chip.registers[0] |= 0x0C;
        }
        let address = if chip.deaf { 0 } else { address };
        let value = chip.absent.unwrap_or_else(|| chip.read(address));
        Ok(chip
            .spoils
            .map_or(value, |spoil| spoil(chip.accesses, value)))
    }

    fn write(&mut self, address: u8, values: &[u8]) -> io::Result<()> {
        self.access()?;
        let mut chip = self.chip();
        if chip.in_reset || chip.deaf {
            return Ok(());
        }
        for (address, value) in (usize::from(address)..).zip(values) {
            // The chip itself needs only 5 ms.
            let late = chip.since_reset >= Duration::from_millis(11);
            assert!(late, "a write too soon after the reset");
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
            let (was, parts) = (chip.transmits(), chip.registers[0]);
            if chip.stuck != Some(address) {
                chip.registers[address] = *value;
            }
            if parts & !chip.registers[0] & 0x0C != 0 {
                chip.told = 0;
            }
            chip.told |= 1 << address;
            chip.starts += u32::from(!parts & chip.registers[0] & 2 != 0);
            if was != chip.transmits() {
                let on = !was;
                chip.switched.push((Instant::now(), on));
            }
            if chip.slips && !was && chip.transmits() {
                chip.registers[0x05] ^= 0x01;
            }
            if address == 0x03 {
                let [a, b, c] = [1, 2, 3].map(|i| u32::from(chip.registers[i]));
                chip.rx_word = a << 16 | b << 8 | c;
            }
            if let 0x03 | 0x06 = address {
                let new = [address - 2, address - 1, address].map(|n| chip.registers[n]);
                chip.used[address - 3..address].copy_from_slice(&new);
            }
            if address == 0x00 && value & 8 == 0 {
                chip.silenced += 1;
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
        let high = high != chip.pin_inverted;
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

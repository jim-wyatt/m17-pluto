//! SPI, the reset pin, the oscillator and the receiver's synthesizer. None of this needs
//! samples.

use super::{
    board::Input,
    machine::OVERLAY,
    quiet::Quiet,
    report::{Check, Report},
};
use m17_radio::{
    hat::SPI_HZ,
    sx1255::{
        Bus, CHANNELS_MHZ, Gain, MODE, MODE_BITS, RX_FILTER, RX_FREQUENCY, RX_LOCKED, Receiving,
        STATUS, Settings, TX_FILTER, TX_FREQUENCY, TX_PARTS, TX_TANK, TX_TAPS, V1A, VERSION,
    },
};
use std::{
    io,
    time::{Duration, Instant},
};

pub const WIRES: &str = "SPI answers";
pub const PATTERNS: &str = "SPI patterns";
pub const RESET: &str = "reset pin";
pub const TRANSMITTER: &str = "transmit registers";
pub const OSCILLATOR: &str = "oscillator";
pub const SUPPLY: &str = "supply";
pub const LOCK: &str = "receive PLL";
pub const LOCK_PIN: &str = "lock pin";
pub const TX_LOCK_PIN: &str = "transmitter's lock pin";

/// In `STATUS`, from table 5-5.
const SUPPLY_LOW: u8 = 1 << 3;
const OSCILLATOR_READY: u8 = 1 << 2;

/// Each bit alone, each missing alone, and a few more.
const VALUES: [u8; 20] = [
    0x00, 0xFF, 0x55, 0xAA, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0xFE, 0xFD, 0xFB, 0xF7,
    0xEF, 0xDF, 0xBF, 0x7F,
];
const ROUNDS: usize = 200;

/// What the values that came back have in common.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Zeros,
    Ones,
    /// Always this one.
    Same(u8),
    /// Each is moved by one bit, to the left or to the right.
    Left,
    Right,
    Inverted,
    /// These bits are wrong, and it was always the same ones.
    Bits(u8),
    /// Any bit now and then.
    Scattered,
}

/// `None` if all is well. Each pair is what was written, and what came back.
pub fn diagnose(pairs: &[(u8, u8)]) -> Option<Fault> {
    if pairs.iter().all(|(wrote, got)| wrote == got) {
        return None;
    }
    let all = |fits: fn(u8, u8) -> bool| pairs.iter().all(|(wrote, got)| fits(*wrote, *got));
    let (_, first) = *pairs.first()?;
    let wrong = pairs
        .iter()
        .fold(0, |bits, (wrote, got)| bits | wrote ^ got);
    Some(if pairs.iter().all(|(_, got)| *got == first) {
        match first {
            0x00 => Fault::Zeros,
            0xFF => Fault::Ones,
            other => Fault::Same(other),
        }
    } else if all(|wrote, got| got >> 1 == wrote & 0x7F) {
        Fault::Left
    } else if all(|wrote, got| got & 0x7F == wrote >> 1) {
        Fault::Right
    } else if all(|wrote, got| got == !wrote) {
        Fault::Inverted
    } else if wrong.count_ones() <= 2 {
        Fault::Bits(wrong)
    } else {
        Fault::Scattered
    })
}

impl Fault {
    fn text(self) -> String {
        match self {
            Fault::Zeros => "always 00".into(),
            Fault::Ones => "always FF".into(),
            Fault::Same(value) => format!("always {value:02X}, whatever is written"),
            Fault::Left => "shifted by one bit to the left".into(),
            Fault::Right => "shifted by one bit to the right".into(),
            Fault::Inverted => "every bit turned round".into(),
            Fault::Bits(bits) => format!("single bits wrong, only in {bits:02X}"),
            Fault::Scattered => "single bits wrong, any of them".into(),
        }
    }

    fn causes(self) -> &'static [&'static str] {
        match self {
            Fault::Zeros => &[
                "the chip's supply, 3.3 V on every supply pin",
                "the solder joints of MISO and of the chip select",
                "the reset pin: it must be low",
                "the ground pad under the chip",
                "a short from MISO to ground",
                "the device tree: which chip select /dev/spidev0.0 uses",
            ],
            Fault::Ones => &[
                "the solder joint of MISO, which nothing drives",
                "the chip select: joint, and which one /dev/spidev0.0 uses",
                "the chip's supply, 3.3 V on every supply pin",
                "a short from MISO to 3.3 V",
            ],
            Fault::Same(_) => &[
                "the wire and the solder joint of MOSI: the chip hears nothing on it",
                "MOSI and MISO, which may have changed places",
                "the clock's solder joint",
            ],
            Fault::Left | Fault::Right => &[
                "the SPI mode, which has to be 0",
                "the clock wire: ringing makes one edge too many. Shorter, or 33 ohms in series",
                "a level shifter that is too slow",
            ],
            Fault::Inverted => &["a level shifter or a transistor in MISO that inverts"],
            Fault::Bits(_) | Fault::Scattered => &[
                "the length of the SPI wires, and a ground wire beside the clock",
                "33 ohms in series with the clock",
                "a solder joint with a bad contact: press on the chip and repeat",
                "the supply's capacitors close to the chip",
            ],
        }
    }
}

/// Writes and reads `RX_FILTER`, which does nothing while the chip does not receive. Three
/// wrong bits would make its address that of `MODE`.
fn pairs<B: Bus>(bus: &mut Quiet<B>, rounds: usize) -> io::Result<Vec<(u8, u8)>> {
    let mut pairs = Vec::new();
    for _ in 0..rounds {
        for value in VALUES {
            bus.write(RX_FILTER, &[value])?;
            pairs.push((value, bus.read(RX_FILTER)?));
        }
        // On bad wires anything may have been written anywhere.
        if bus.read(MODE)? & TX_PARTS != 0 {
            bus.standby();
        }
        if wrong_bits(&pairs) * 4 > pairs.len() * 8 {
            break;
        }
    }
    Ok(pairs)
}

fn wrong_bits(pairs: &[(u8, u8)]) -> usize {
    let wrong = pairs.iter().map(|(wrote, got)| (wrote ^ got).count_ones());
    wrong.sum::<u32>() as usize
}

/// Whether SPI is good enough to go on.
pub fn spi<B: Bus>(bus: &mut Quiet<B>, hz: Option<u32>, report: &mut Report) -> bool {
    let wanted = format!("version {V1A:02X}, which is V1A");
    let versions: io::Result<Vec<u8>> = (0..20).map(|_| bus.read(VERSION)).collect();
    let pairs = versions.and_then(|versions| {
        let good = versions.iter().all(|v| *v == V1A);
        Ok((versions, pairs(bus, if good { ROUNDS } else { 1 })?))
    });
    let (versions, pairs) = match pairs {
        Ok(both) => both,
        Err(e) => {
            let check = Check::failed(WIRES, e.to_string(), &wanted);
            report.add(check.causes(&["the kernel's SPI driver: `dmesg | grep spi`", OVERLAY]));
            report.skip(&[PATTERNS], "SPI does not work");
            return false;
        }
    };
    let fault = diagnose(&pairs);
    let good = versions.iter().all(|v| *v == V1A);
    let (first, same) = (versions[0], versions.iter().all(|v| *v == versions[0]));
    let mut check = Check::new(
        WIRES,
        good,
        match (good, same) {
            (true, _) => format!("version {V1A:02X} each time"),
            (_, true) => format!("version {first:02X}"),
            _ => "another version each time".into(),
        },
        &wanted,
    )
    .value("version", first.into());
    if !good {
        match fault {
            Some(fault) => {
                check.measured += &format!(", and what is read back is {}", fault.text());
                check = check.causes(fault.causes());
                if matches!(fault, Fault::Zeros | Fault::Ones) && answers_in_reset(bus) {
                    check.measured += "; it does answer while the reset pin is set high";
                    check = check.causes(&[
                        "the reset pin: the board turns it round. The device tree has to say \
                         `active low` then, or the transistor has to go",
                    ]);
                }
            }
            None => {
                check.measured += ", but what is written can be read back";
                check = check.causes(&["the chip: is it an SX1255, and not an SX1257?"]);
            }
        }
    }
    report.add(check);
    let wrong = wrong_bits(&pairs);
    let mut measured = format!(
        "{wrong} of {} bits wrong at {} MHz",
        pairs.len() * 8,
        f64::from(SPI_HZ) / 1e6
    );
    if let Some(hz) = hz.filter(|hz| *hz != SPI_HZ) {
        measured += &format!(", or {} MHz by what Linux says", f64::from(hz) / 1e6);
    }
    if let Some(fault) = fault {
        measured += &format!(": {}", fault.text());
    }
    let check = Check::new(PATTERNS, fault.is_none(), measured, "none")
        .causes(fault.map_or(&[], Fault::causes))
        .value("bits", (pairs.len() * 8) as f64)
        .value("wrong_bits", wrong as f64)
        .value("spi_hz", hz.unwrap_or(SPI_HZ).into());
    let clean = report.add(check);
    if !bus.standby() {
        let _ = bus.pulse();
        bus.standby();
    }
    // With a wrong bit now and then the rest may still tell something.
    clean || good && wrong * 100 < pairs.len() * 8
}

/// The board may turn the pin round, and hold the chip in reset with a low one.
fn answers_in_reset<B: Bus>(bus: &mut Quiet<B>) -> bool {
    if bus.reset(true).is_err() {
        return false;
    }
    bus.sleep(Duration::from_millis(11));
    let answers = bus.read(VERSION).is_ok_and(|version| version == V1A);
    // Whatever the chip did before it was held.
    bus.standby();
    let _ = bus.reset(false);
    bus.sleep(Duration::from_millis(11));
    answers
}

/// The lowest byte of the receiver's frequency, and what table 5-1 says that a reset leaves there.
const LOW: u8 = RX_FREQUENCY + 2;
const AFTER_RESET: u8 = 0x8E;
const BEFORE: u8 = 0x35;

/// Whether the chip takes anything during the reset is not asked: the datasheet does not say.
pub fn reset<B: Bus>(bus: &mut Quiet<B>, report: &mut Report) {
    const WANTED: &str = "the register is back at 8E, by the datasheet";
    const CAUSES: &[&str] = &[
        "the solder joint of the chip's reset pin, number 9",
        "the wire from the computer: `gpioinfo | grep SX1255_RESET` shows the pin",
        "the device tree: is the line named so the right one?",
    ];
    let mut trial = || {
        bus.write(LOW, &[BEFORE])?;
        let before = bus.read(LOW)?;
        bus.pulse()?;
        Ok::<_, io::Error>((before, bus.read(LOW)?))
    };
    let result = trial();
    // It may still be high after an error.
    let _ = bus.reset(false);
    bus.sleep(Duration::from_millis(11));
    bus.standby();
    let check = match result {
        Err(e) => Check::failed(RESET, e.to_string(), WANTED),
        Ok((before, after)) => {
            let measured = format!(
                "register 0x{LOW:02x} was {before:02X} before the reset and {after:02X} after"
            );
            Check::new(RESET, after == AFTER_RESET, measured, WANTED)
        }
    };
    report.add(check.causes(CAUSES));
}

/// The registers that only the transmitter uses, the bits that each has, and what the hotspot
/// writes there. The frequency is three of them, which count from the last on, so they are read
/// back after that. `Quiet` sees to what is left there.
const TRANSMIT: [(u8, usize, u8, Option<u8>); 4] = [
    (TX_FREQUENCY, 3, 0xFF, None),
    (TX_TANK, 1, 0x3F, Some(4 << 3 | 4)),
    (TX_FILTER, 1, 0x7F, Some(3 << 5)),
    (TX_TAPS, 1, 0x07, Some(5)),
];

/// Writes them and reads them back, while every part of the transmitter is off.
pub fn transmit_registers<B: Bus>(bus: &mut Quiet<B>, report: &mut Report) {
    const WANTED: &str = "each holds what is written, with the transmitter off";
    let mut wrong = Vec::new();
    let mut trial = || {
        if !bus.standby() {
            return Err(io::Error::other(
                "the chip does not say that its transmitter is off",
            ));
        }
        for (first, count, bits, usual) in TRANSMIT {
            let values = [0x55, 0xAA, 0x00, 0xFF].map(|value| value & bits);
            for value in values.into_iter().chain(usual) {
                bus.write(first, &[value; 3][..count])?;
                let before = wrong.len();
                for address in (first..).take(count) {
                    let got = bus.read(address)? & bits;
                    if got != value {
                        wrong.push(format!(
                            "0x{address:02x} holds {got:02X} and not {value:02X}"
                        ));
                    }
                }
                if wrong.len() > before {
                    break;
                }
            }
        }
        Ok(())
    };
    let result = trial();
    // An allowed frequency again.
    bus.standby();
    let measured = match &result {
        Err(e) => e.to_string(),
        Ok(()) if wrong.is_empty() => "all 6 hold it".into(),
        Ok(()) => wrong.join(", "),
    };
    let good = result.is_ok() && wrong.is_empty();
    let check = Check::new(TRANSMITTER, good, measured, WANTED);
    report.add(check.causes(&[
        "SPI, if one of the checks above failed",
        "the 3.3 V at the chip: a dip resets it",
        "the chip: try another one",
    ]));
}

/// Sets the chip up as the hotspot does, and starts the receiver. Returns where the channel is
/// in the samples, in Hz. It does not wait for the lock.
pub fn start<B: Bus>(bus: &mut Quiet<B>, channel_hz: f64, gain: Gain) -> io::Result<f64> {
    let setup = Receiving::new(&Settings {
        channel_hz,
        ppm: 0.0,
        gain,
    })?;
    bus.standby();
    // It counts from its last byte on, so it is read back after that.
    bus.write(RX_FREQUENCY, &setup.frequency)?;
    for (address, value) in (RX_FREQUENCY..).zip(setup.frequency) {
        expect(bus, address, value)?;
    }
    for (address, value) in setup.registers {
        bus.write(address, &[value])?;
        expect(bus, address, value)?;
    }
    Ok(setup.shift_hz)
}

fn expect<B: Bus>(bus: &mut Quiet<B>, address: u8, value: u8) -> io::Result<()> {
    let got = bus.read(address)?;
    let ours = if address == MODE { MODE_BITS } else { 0xFF };
    if got & ours != value {
        return Err(io::Error::other(format!(
            "register 0x{address:02x} holds {got:02X} and not {value:02X}"
        )));
    }
    Ok(())
}

/// The same, and waits for the lock. A synthesizer may need a second try, and the hotspot tries
/// again, too. If there is no lock, that is for others to find.
pub fn receive<B: Bus>(bus: &mut Quiet<B>, channel_hz: f64, gain: Gain) -> io::Result<f64> {
    let mut shift_hz = 0.0;
    for _ in 0..TRIES {
        shift_hz = start(bus, channel_hz, gain)?;
        if wait(bus, RX_LOCKED)?.is_some() {
            break;
        }
    }
    Ok(shift_hz)
}

const TRIES: usize = 3;

pub fn locked<B: Bus>(bus: &mut Quiet<B>) -> io::Result<bool> {
    Ok(bus.read(STATUS)? & RX_LOCKED != 0)
}

/// How long until this bit of `STATUS` is set.
fn wait<B: Bus>(bus: &mut Quiet<B>, bit: u8) -> io::Result<Option<Duration>> {
    let (start, mut slept) = (Instant::now(), Duration::ZERO);
    while slept < Duration::from_millis(100) {
        if bus.read(STATUS)? & bit != 0 {
            return Ok(Some(start.elapsed()));
        }
        let pause = Duration::from_micros(100);
        bus.sleep(pause);
        slept += pause;
    }
    Ok(None)
}

pub fn milliseconds(time: Duration) -> f64 {
    time.as_secs_f64() * 1e3
}

/// Whether and when the chip says in standby that its oscillator runs. No driver that we know of
/// reads that bit, so nobody knows whether it can be trusted: see `clock`.
pub fn ready<B: Bus>(bus: &mut Quiet<B>) -> io::Result<Option<Duration>> {
    bus.standby();
    wait(bus, OSCILLATOR_READY)
}

fn oscillator(ready: &io::Result<Option<Duration>>, locks: bool) -> Check {
    const WANTED: &str = "ready within 100 ms of standby, or a synthesizer that locks";
    const CAUSES: &[&str] = &[
        "the crystal or the oscillator: its supply, its solder joints, which way round it is",
        "the wire from it to the chip's pin XTA",
        "the capacitors beside a crystal",
        "the synthesizer, if samples come below: the oscillator runs then",
    ];
    let said = match ready {
        Ok(Some(time)) => {
            let measured = format!("ready after {:.1} ms", milliseconds(*time));
            return Check::new(OSCILLATOR, true, measured, WANTED);
        }
        Ok(None) => "the chip does not say that it runs".into(),
        Err(e) => e.to_string(),
    };
    let check = if locks {
        let measured = format!("{said}, but the synthesizer locks, which proves it");
        Check::guess(OSCILLATOR, false, measured, WANTED)
    } else {
        let measured = format!("{said}, and the synthesizer does not lock");
        Check::failed(OSCILLATOR, measured, WANTED)
    };
    check.causes(CAUSES)
}

/// Everywhere that `radio.frequency_mhz` can be, and the ends of the ten channels.
fn frequencies() -> Vec<f64> {
    let (first, last) = CHANNELS_MHZ.into_inner();
    let between = (41..51).map(|n| f64::from(n) * 10.0);
    let mut all = vec![first, 440.925, 441.175, last];
    all.extend(between);
    all.sort_by(f64::total_cmp);
    all
}

/// Longer than the datasheet's 0.65 ms, as Linux may be busy with something else.
const SLOW: Duration = Duration::from_millis(10);

/// The oscillator and the receiver's synthesizer. `ready` is what the chip said of the first.
pub fn clock<B: Bus>(
    bus: &mut Quiet<B>,
    ready: &io::Result<Option<Duration>>,
    pin: Option<&mut Box<dyn Input>>,
    report: &mut Report,
) {
    let all = frequencies();
    let (mut never, mut lost, mut longest) = (Vec::new(), Vec::new(), Duration::ZERO);
    let mut second = 0;
    let mut pins = pin.map(|pin| (pin, 0, 0));
    let mut low = false;
    let mut each = |mhz: f64| -> io::Result<()> {
        let mut best: Option<Duration> = None;
        for n in 0..TRIES {
            start(bus, mhz * 1e6, Gain::default())?;
            let time = wait(bus, RX_LOCKED)?;
            second += u32::from(n > 0 && best.is_none() && time.is_some());
            best = [best, time].into_iter().flatten().min();
            if best.is_some_and(|best| best < SLOW) {
                break;
            }
        }
        low |= bus.read(STATUS)? & SUPPLY_LOW != 0;
        match best {
            None => never.push(mhz),
            Some(time) => {
                longest = longest.max(time);
                for _ in 0..50 {
                    bus.sleep(Duration::from_millis(1));
                    if !locked(bus)? {
                        lost.push(mhz);
                        break;
                    }
                }
            }
        }
        // While it receives, table 4-1 says what these pins show.
        if let Some((pin, wrong, looks)) = &mut pins {
            *looks += 1;
            *wrong += usize::from(pin.level()? != locked(bus)?);
        }
        Ok(())
    };
    let done = all.iter().try_for_each(|mhz| each(*mhz));
    bus.standby();
    // Nothing can be locked now. A pin that is always high has looked right until here.
    bus.sleep(Duration::from_millis(1));
    let high = pins.as_mut().map(|(pin, ..)| pin.level());
    let range = format!(
        "locked at all of {} frequencies from {} to {} MHz, within {} ms",
        all.len(),
        all[0],
        all[all.len() - 1],
        SLOW.as_millis()
    );
    let list = |some: &[f64]| {
        let some: Vec<_> = some.iter().map(f64::to_string).collect();
        some.join(", ")
    };
    let longest_ms = milliseconds(longest);
    let mut measured = Vec::new();
    if let Err(e) = &done {
        measured.push(e.to_string());
    }
    if never.len() == all.len() {
        measured.push("no lock at any frequency".into());
    } else if !never.is_empty() {
        measured.push(format!("no lock at {} MHz", list(&never)));
    }
    if !lost.is_empty() {
        measured.push(format!("the lock was lost again at {} MHz", list(&lost)));
    }
    if never.len() < all.len() && done.is_ok() {
        measured.push(format!("locked after {longest_ms:.1} ms at most"));
    }
    if second > 0 {
        measured.push(format!("{second} times only at the second or third try"));
    }
    let good = done.is_ok() && never.is_empty() && lost.is_empty() && longest < SLOW;
    let causes: &[&str] = if never.len() == all.len() {
        &[
            "the supply pins of the synthesizer, and their capacitors",
            "the crystal: 32 MHz, and strong enough at the chip's pin",
            "the ground pad under the chip",
        ]
    } else {
        &[
            "the supply: noise, or a capacitor that is missing close to the chip",
            "the crystal's level at the chip",
            "the chip: try another one",
        ]
    };
    let locks = never.len() < all.len() && done.is_ok();
    let runs = locks || matches!(ready, Ok(Some(_)));
    report.add(oscillator(ready, locks));
    if runs {
        let check = Check::new(LOCK, good, measured.join("; "), &range).causes(causes);
        let check = check.value("longest_ms", longest_ms);
        report.add(check.value("second_tries", second.into()));
    } else {
        report.skip(&[LOCK], "the oscillator does not seem to run");
    }
    // It says that it is low while the receiver takes its current. The datasheet has no number
    // for the voltage below which it does.
    let words = if low {
        "the chip reports a low one, and the datasheet does not say below how many volts"
    } else {
        "the chip reports a good one"
    };
    report.add(
        Check::guess(SUPPLY, !low, words.into(), "a good one").causes(&[
            "the 3.3 V at the chip while it receives: 2.7 V at least",
            "the regulator, and the joints on the way",
        ]),
    );
    match pins {
        None => report.skip(&[LOCK_PIN], "the board has no line RADIO_PLL_LOCK_RX"),
        Some((_, wrong, looks)) => {
            const WANTED: &str = "as the register while it receives, and low in standby";
            let mut measured =
                format!("not as the register in {wrong} of {looks} looks while it receives");
            let check = if wrong > 0 || looks == 0 {
                Check::failed(LOCK_PIN, measured, WANTED)
            } else {
                // In standby table 4-1 says nothing about these pins, so a high one is no fault.
                let low = matches!(high, Some(Ok(false)));
                measured += match high {
                    Some(Ok(false)) => ", and low in standby",
                    Some(Ok(true)) => {
                        ", but high in standby, too, where nothing can be locked: it may be \
                         high all the time"
                    }
                    _ => ", but it could not be read in standby",
                };
                Check::guess(LOCK_PIN, low, measured, WANTED)
            };
            report.add(check.causes(&[
                "the solder joint of the chip's pin DIO0 or DIO3, whichever is used",
                "a short from that line to 3.3 V, or something else that drives it",
                "the device tree: is the line named RADIO_PLL_LOCK_RX the right one?",
            ]));
        }
    }
}

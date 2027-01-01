//! The computer that the board is on: what Linux shows of the board, and whether the processor
//! is fast enough.

use super::{
    board::Board,
    report::{Check, Report},
};
use m17_phy::{
    Complex32, IqRate,
    mixer::Mixer,
    rx::{Event, Receiver},
    tx,
};
use m17_radio::{
    hat::{KEEPALIVE_LINE, RESET_LINE, SPI},
    rate,
    sim::Rng,
    sx1255::SAMPLE_RATE,
};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use nix::time::{ClockId, clock_gettime};
use std::{
    fs::{canonicalize, read_to_string},
    path::Path,
    time::{Duration, Instant},
};

pub const SPI_DEVICE: &str = "SPI device";
pub const LINES: &str = "GPIO lines";
pub const CARD: &str = "sound card";
pub const COUNTS: &str = "kernel's counts";
pub const PROGRAMS: &str = "sound programs";
pub const BITS: &str = "bits";
pub const SPEED: &str = "processor";

/// High while the transmitter is on, on a board that can tell.
pub const TX_STATE: &str = "SX1255_TX_STATE";
pub const LOCK_RX: &str = "RADIO_PLL_LOCK_RX";
pub const LOCK_TX: &str = "RADIO_PLL_LOCK_TX";

pub const OVERLAY: &str = "the device tree: is the board in it? On a Raspberry Pi that is its \
                           overlay, `dtoverlay=` in config.txt";
pub const POWER: &str = "the power supply and the heat, which may slow the processor down. On a \
                         Raspberry Pi `vcgencmd get_throttled` should say 0x0";

pub fn system<D: Board>(board: &D, report: &mut Report) {
    let root = board.root();
    let there = root.join(SPI.trim_start_matches('/')).exists();
    let measured = format!("{SPI} is {}", if there { "there" } else { "missing" });
    report.add(Check::new(SPI_DEVICE, there, measured, "there").causes(&[
        OVERLAY,
        "the kernel option CONFIG_SPI_SPIDEV",
        "the user's groups: spi, gpio and audio",
    ]));

    let reset = board.has_line(RESET_LINE);
    let others: Vec<_> = [KEEPALIVE_LINE, TX_STATE, LOCK_RX, LOCK_TX]
        .into_iter()
        .filter(|name| board.has_line(name))
        .collect();
    let measured = format!(
        "{RESET_LINE} is {}, and of the lines that not every board has: {}",
        if reset { "there" } else { "missing" },
        if others.is_empty() {
            "none".into()
        } else {
            others.join(", ")
        }
    );
    report.add(Check::new(LINES, reset, measured, RESET_LINE).causes(&[
        OVERLAY,
        "the line's name in the device tree, `gpio-line-names`",
        "the user's groups: spi, gpio and audio",
    ]));

    // A link to the card with its number, such as card2.
    let asound = root.join("proc/asound");
    let card = canonicalize(asound.join("SX1255")).ok();
    let number = card.as_deref().and_then(Path::file_name);
    let number = number.and_then(|name| name.to_str()?.strip_prefix("card")?.parse::<u8>().ok());
    let (measured, good) = match number {
        None => ("there is none named SX1255".into(), false),
        Some(n) => {
            let has = |device: &str| root.join(format!("dev/snd/pcmC{n}{device}")).exists();
            let word = |there| if there { "there" } else { "missing" };
            let (records, plays) = (has("D0c"), has("D1p"));
            let text = format!(
                "SX1255 is card {n}, recording is {}, playing is {}",
                word(records),
                word(plays)
            );
            (text, records && plays)
        }
    };
    let wanted = "SX1255 with recording as device 0 and playing as device 1";
    report.add(Check::new(CARD, good, measured, wanted).causes(&[
        OVERLAY,
        "`dmesg | grep -i -e asoc -e sx1255`: what the sound driver complains about",
        "the kernel option of the sound interface, such as CONFIG_SND_BCM2835_SOC_I2S on a \
         Raspberry Pi up to 4",
    ]));

    let missing: Vec<_> = ["arecord", "aplay"]
        .into_iter()
        .filter(|name| !board.has_program(name))
        .collect();
    let measured = if missing.is_empty() {
        "arecord and aplay are there".into()
    } else {
        format!("missing: {}", missing.join(" and "))
    };
    let check = Check::new(PROGRAMS, missing.is_empty(), measured, "arecord and aplay");
    report.add(check.causes(&["the package alsa-utils"]));

    let missing: Vec<_> = [
        "pcm0c/sub0/status",
        "pcm0c/sub0/hw_params",
        "pcm1p/sub0/status",
    ]
    .into_iter()
    .filter(|name| read_to_string(asound.join("SX1255").join(name)).is_err())
    .collect();
    if number.is_none() {
        report.skip(&[COUNTS], "there is no sound card");
    } else {
        let measured = if missing.is_empty() {
            "status and hw_params are there".into()
        } else {
            format!("missing in /proc/asound/SX1255: {}", missing.join(", "))
        };
        let wanted = "status and hw_params, without which the hotspot does not transmit";
        let causes = &["the kernel option CONFIG_SND_VERBOSE_PROCFS"];
        report.add(Check::new(COUNTS, missing.is_empty(), measured, wanted).causes(causes));
    }

    let kernel = read_to_string(root.join("proc/sys/kernel/arch"));
    let kernel = kernel.map_or("not known".into(), |arch| {
        arch.trim().chars().take(20).collect::<String>()
    });
    let measured = format!("this program has {}, the kernel is {kernel}", usize::BITS);
    let check = Check::new(BITS, true, measured, "32 or 64");
    report.add(check.value("program", usize::BITS.into()));
}

/// What the driver has granted, by what Linux says of a sound card's device in /proc while a
/// program has it open.
pub fn granted(device: &Path) -> Option<(u32, u32)> {
    rate::granted(&read_to_string(device.join("hw_params")).ok()?)
}

pub fn room(buffer: u32, period: u32) -> String {
    let ms = |samples| f64::from(samples) * 1e3 / f64::from(SAMPLE_RATE);
    format!(
        "a buffer of {buffer} samples, which is {:.0} ms, in periods of {period}, which is {:.0} ms",
        ms(buffer),
        ms(period)
    )
}

/// What the receiver may need of one core.
///
/// A Raspberry Pi that gets too hot or too little voltage goes down to 600 MHz, from 1000 on a
/// Zero 2 W and from 1500 or more on a 4. So what is above 40 % of a core may then be all of
/// it, and samples are lost. Other computers may do the same or not. Below 20 % there is as much again for the transmitter, the sound
/// programs and the link to the reflector on the same core, even then.
const ENOUGH: f64 = 0.20;
const TIGHT: f64 = 0.40;
const SECONDS: usize = 4;
/// 40 ms.
const BLOCK: usize = 5000;

/// The time that this thread had a processor, so that other programs do not count.
fn busy() -> Option<Duration> {
    let time = clock_gettime(ClockId::CLOCK_THREAD_CPUTIME_ID).ok()?;
    Some(Duration::from(time))
}

/// Speech in noise and then noise alone, 20 kHz beside the middle as an SX1255 delivers it.
fn signal() -> Option<Vec<Complex32>> {
    let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).ok()?;
    let payloads = vec![[0x5A; 16]; SECONDS / 2 * 25 - 3];
    let symbols = tx::voice_symbols(&lsf, &payloads).ok()?;
    let mut iq = Vec::new();
    let mut modulator = tx::Modulator::new(IqRate::K125);
    modulator.modulate(&symbols, &mut iq);
    modulator.flush(&mut iq);
    iq.resize(SECONDS * 25 * BLOCK, Complex32::default());
    Mixer::new(-SHIFT_HZ, IqRate::K125.hz().into()).process(&mut iq);
    let mut rng = Rng(1);
    let mut noise = || (rng.next_u64() >> 40) as f32 / (1u64 << 24) as f32 - 0.5;
    for z in &mut iq {
        *z = *z * 0.1 + Complex32::new(noise(), noise()) * 0.02;
    }
    Some(iq)
}

const SHIFT_HZ: f64 = 20_000.0;

/// The hotspot's receiver on samples that are made up.
pub fn speed(report: &mut Report) {
    let wanted = format!(
        "below {:.0} % of one core is enough, up to {:.0} % tight",
        ENOUGH * 100.0,
        TIGHT * 100.0
    );
    let Some(iq) = signal() else {
        report.skip(&[SPEED], "no signal could be made");
        return;
    };
    let mut mixer = Mixer::new(SHIFT_HZ, IqRate::K125.hz().into());
    let (mut receiver, mut events) = (Receiver::new(IqRate::K125), Vec::new());
    let (start, began) = (Instant::now(), busy());
    let mut slowest = Duration::ZERO;
    let mut copy = Vec::new();
    for block in iq.chunks(BLOCK) {
        let asked = Instant::now();
        copy.clear();
        copy.extend_from_slice(block);
        mixer.process(&mut copy);
        receiver.process(&copy, &mut events);
        slowest = slowest.max(asked.elapsed());
    }
    let used = busy()
        .zip(began)
        .map(|(now, began)| now.saturating_sub(began));
    let used = used.unwrap_or_else(|| start.elapsed());
    let frames = (events.iter()).filter(|e| matches!(e, Event::Frame { .. }));
    let wrong = frames.count() != SECONDS / 2 * 25 - 3;
    let share = used.as_secs_f64() / SECONDS as f64;
    report.add(judged(share, slowest, wrong, &wanted));
}

pub fn judged(share: f64, slowest: Duration, wrong: bool, wanted: &str) -> Check {
    let word = if share < ENOUGH {
        "enough"
    } else if share < TIGHT {
        "tight"
    } else {
        "too slow, if the processor ever has to slow down"
    };
    let mut measured = format!(
        "{word}: the receiver needs {:.1} % of one core, and 40 ms of samples took {:.1} ms at most",
        share * 100.0,
        slowest.as_secs_f64() * 1e3
    );
    if wrong {
        measured += ", but it did not decode the signal that was made up";
    }
    let check = if wrong || share >= 1.0 {
        Check::failed(SPEED, measured, wanted)
    } else {
        // Whether a computer gets slower, and by how much, only its user knows.
        Check::guess(SPEED, share < TIGHT, measured, wanted)
    };
    check
        .causes(&["was this built with --release?", POWER, "a faster computer"])
        .value("share", share)
}

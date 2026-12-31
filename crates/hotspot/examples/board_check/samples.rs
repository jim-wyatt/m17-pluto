//! What comes from the sound card while the chip receives.

use super::{
    board::{Board, Stream},
    machine::{POWER, granted, room},
    measure::{LOOK, MANY, Pair, Spectrum},
    quiet::Quiet,
    report::{Check, Report},
    wires::{locked, milliseconds, receive},
};
use m17_phy::Complex32;
use m17_radio::sx1255::{
    BRIDGE, Bus, CRYSTAL_HZ, Gain, I2S_ERROR, MAX_PPM, MODE, MODE_BITS, RECEIVE, RX_FREQUENCY,
    RX_GAIN, Receiving, SAMPLE_RATE, Settings, fits,
};
use std::{
    io,
    thread::sleep,
    time::{Duration, Instant},
};

pub const SAMPLES: &str = "samples";
pub const STEPS: &str = "sample counter";
pub const BUFFER: &str = "sound buffer";
pub const PACE: &str = "sample rate";
pub const CHANNELS: &str = "I and Q alive";
pub const WORDS: &str = "sample format";
pub const CLIPPING: &str = "clipping";
pub const SPIKES: &str = "single spikes";
pub const LEVEL: &str = "level";
pub const INPUT: &str = "receive path";
pub const GAIN: &str = "gain steps";
pub const DC: &str = "DC offset";
pub const BALANCE: &str = "I and Q balance";
pub const CARRIER: &str = "carrier";
pub const ORDER: &str = "order of I and Q";
pub const POSITION: &str = "word position";
pub const IMAGE: &str = "image";
pub const HELD: &str = "chip stays set up";
pub const GAPS: &str = "gaps";
pub const SOAK: &str = "soak";

/// All but `SOAK`, in the order in which they are made.
pub const ALL: [&str; 18] = [
    SAMPLES, STEPS, BUFFER, PACE, CHANNELS, WORDS, LEVEL, CLIPPING, SPIKES, DC, GAIN, CARRIER,
    ORDER, POSITION, IMAGE, BALANCE, HELD, GAPS,
];
/// Those that need a signal generator.
const WITH_CARRIER: [&str; 4] = [CARRIER, ORDER, POSITION, IMAGE];

/// Where to listen without a carrier: the hotspot's usual channel.
pub const CHANNEL_HZ: f64 = 441.15e6;
const RATE: f64 = SAMPLE_RATE as f64;
/// Of `Stream::read`.
const BLOCKS_PER_SECOND: usize = 25;
/// Counts that go up by more than this each time are those of whole periods, or of parts of
/// them. `m17_radio::rate` can do with 512, and this has room for a late look.
const STEP: u64 = 1024;
/// How far the receiver is tuned to see on which side a carrier is.
const MOVE_HZ: f64 = 5000.0;
/// The most by which I and Q may differ, from table 2-6 of the datasheet.
const MOST_DB: f64 = 1.0;
const MOST_DEG: f64 = 3.0;
/// The image that follows from both together is at -24.0 dB.
const IMAGE_DB: f64 = -23.9;

/// How far above the noise a carrier has to be, so that this is not taken for the image.
const CLEAR_DB: f64 = 40.0;

/// The samples, and how often some were lost.
struct Ear<S> {
    stream: S,
    lost: u32,
    blocks: usize,
}

impl<S: Stream> Ear<S> {
    fn new(stream: S) -> Self {
        Ear {
            stream,
            lost: 0,
            blocks: 0,
        }
    }

    /// Whether samples were lost before these.
    fn read(&mut self, iq: &mut Vec<Complex32>) -> io::Result<bool> {
        self.stream.read(iq)?;
        self.blocks += 1;
        let lost = self.stream.overflowed();
        self.lost += u32::from(lost);
        Ok(lost)
    }

    /// At least so many samples from after this call.
    fn fresh(&mut self, count: usize) -> io::Result<Vec<Complex32>> {
        let mut iq = Vec::new();
        // What waits comes at once.
        for _ in 0..40 {
            let asked = Instant::now();
            iq.clear();
            self.read(&mut iq)?;
            if asked.elapsed() > Duration::from_millis(2) {
                break;
            }
        }
        // As much as the sound card and the pipe may still hold: 98 ms.
        for _ in 0..4 {
            iq.clear();
            self.read(&mut iq)?;
        }
        iq.clear();
        while iq.len() < count {
            self.read(&mut iq)?;
        }
        Ok(iq)
    }
}

/// `carrier` is that of a signal generator, in Hz.
pub fn check<D: Board>(
    board: &mut D,
    bus: &mut Quiet<D::Bus>,
    carrier: Option<f64>,
    report: &mut Report,
) {
    let from = report.checks.len();
    let result = listen(board, bus, carrier, report);
    let Err(e) = result else {
        return;
    };
    // What failed is the first that is missing.
    let done = |name: &str| report.checks[from..].iter().any(|c| c.name == name);
    let mut missing = (ALL.into_iter())
        .filter(|name| !done(name))
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return;
    }
    let trouble = trouble(bus);
    let measured = match &trouble {
        Some(what) => format!("{e}, and the chip: {what}"),
        None => format!("{e}, and the chip says that it receives"),
    };
    let causes = if trouble.is_some() { DIPS } else { SILENCE };
    let check = Check::failed(missing.remove(0), measured, "samples that keep coming");
    report.add(check.causes(causes));
    report.skip(&missing, "no samples");
}

pub const SILENCE: &[&str] = &[
    "the wires and joints of the chip's CLK_OUT and DIO2, which are the clock and the word \
     select: without both the sound card waits for ever",
    "the device tree: the sound card has to take both clocks from the chip",
    "the sound card: `arecord -l` has to list SX1255, and no other program may have it",
    "`arecord` itself, in the package alsa-utils",
];

fn listen<D: Board>(
    board: &mut D,
    bus: &mut Quiet<D::Bus>,
    carrier: Option<f64>,
    report: &mut Report,
) -> io::Result<()> {
    let channel_hz = carrier.unwrap_or(CHANNEL_HZ);
    let shift_hz = receive(bus, channel_hz, Gain::default())?;
    let asked = Instant::now();
    let mut ear = Ear::new(board.record()?);
    ear.read(&mut Vec::new())?;
    let measured = format!("the first after {:.0} ms", milliseconds(asked.elapsed()));
    report.add(Check::new(SAMPLES, true, measured, "within 3 s"));
    report.add(steps(&mut ear.stream));
    let sizes = granted(&board.root().join("proc/asound/SX1255/pcm0c/sub0"));
    report.add(buffer(sizes));
    pace(&mut ear, report)?;

    let mut looks = Vec::new();
    for db in GAINS {
        if report.stopped() {
            break;
        }
        let gain = Gain::nearest(db);
        bus.write(RX_GAIN, &[gain.register()?])?;
        let iq = ear.fresh(LOOK)?;
        looks.push(Look {
            db: gain.db(),
            pair: Pair::new(&iq),
            spectrum: carrier.and_then(|_| Spectrum::new(&iq)),
        });
    }
    let best = looks
        .iter()
        .rposition(|l| !l.pair.clipped() && l.pair.i.peak.max(l.pair.q.peak) < 0.5);
    let Some(best) = looks.get(best.unwrap_or(0)) else {
        // It was stopped before the first.
        report.skip(&ALL[4..], "stopped");
        return Ok(());
    };
    let alive = report.add(channels(best));
    let whole = alive && report.add(words(best));
    if whole {
        noise(best, &looks, report);
        let found = carrier.is_some_and(|_| {
            best.spectrum
                .as_ref()
                .is_some_and(|s| s.carrier().is_some())
        });
        report.add(gain_steps(&looks, best, found));
    } else {
        let why = if alive {
            "the sample format is wrong"
        } else {
            "I or Q is dead"
        };
        report.skip(if alive { &[] } else { &[WORDS] }, why);
        report.skip(&[LEVEL, CLIPPING, SPIKES, DC, GAIN], why);
    }
    bus.write(RX_GAIN, &[Gain::nearest(best.db.into()).register()?])?;
    match carrier {
        None => {
            report.skip(&WITH_CARRIER, "needs a signal generator and --carrier");
            // The chip's own noise says nothing about what is in front of it.
            report.skip(&[INPUT], "from the connector to the chip, needs --carrier");
        }
        Some(_) if !whole => report.skip(&WITH_CARRIER, "the samples are wrong"),
        Some(hz) => find(bus, &mut ear, (hz, shift_hz), best, &looks, report)?,
    }
    if whole {
        report.add(balance(best));
    } else {
        report.skip(&[BALANCE], "the samples are wrong");
    }
    report.add(held(bus));
    let seconds = ear.blocks as f64 / BLOCKS_PER_SECOND as f64;
    let measured = format!("samples were lost {} times in {seconds:.0} s", ear.lost);
    let check = Check::new(GAPS, ear.lost == 0, measured, "never");
    report.add(check.causes(&busy(sizes)).value("lost", ear.lost.into()));
    Ok(())
}

const BUSY: &[&str] = &[
    "other programs that keep the computer busy: `top`",
    "the right to run ahead of them: docs/configuration.md, \"So that no samples are lost\"",
    POWER,
    "the memory card, if the log shows that the gaps come with writing",
];
/// With less than this, which is 100 ms, the sound driver is the first thing to look at.
const ROOM: u32 = SAMPLE_RATE / 10;
const SMALL: &str = "the kernel's sound driver, which grants only a small buffer. So the computer \
                     may be late by no more than that";

/// Why samples get lost.
fn busy(sizes: Option<(u32, u32)>) -> Vec<&'static str> {
    let small = sizes.is_some_and(|(buffer, _)| buffer < ROOM);
    let first = small.then_some(SMALL);
    first.into_iter().chain(BUSY.iter().copied()).collect()
}

/// How much the driver grants of the half second that the hotspot asks for.
fn buffer(sizes: Option<(u32, u32)>) -> Check {
    const WANTED: &str = "Linux says how large it is. 100 ms or more is better";
    let Some((buffer, period)) = sizes else {
        let check = Check::failed(BUFFER, "Linux does not say".into(), WANTED);
        return check.causes(&["the kernel option CONFIG_SND_VERBOSE_PROCFS"]);
    };
    let mut measured = room(buffer, period);
    if buffer < ROOM {
        measured += ". That is small, and it is the kernel's limit and not the board's";
    }
    let check = Check::new(BUFFER, true, measured, WANTED);
    check
        .value("buffer", buffer.into())
        .value("period", period.into())
}

/// How the count of the sound card goes up.
fn steps(stream: &mut impl Stream) -> Check {
    const WANTED: &str = "in steps of 1024 samples or less";
    let (began, mut last, mut up) = (Instant::now(), None, Vec::new());
    while began.elapsed() < Duration::from_millis(500) {
        let position = stream.position();
        if let (Some(last), Some(now)) = (last, position)
            && now > last
        {
            up.push(now - last);
        }
        last = position.or(last);
        sleep(Duration::from_millis(2));
    }
    up.sort_unstable();
    let check = match (up.get(up.len() / 2), last) {
        (Some(step), _) => {
            let measured = format!("goes up by {step} each time");
            Check::new(STEPS, *step <= STEP, measured, WANTED).value("step", *step as f64)
        }
        (None, Some(_)) => Check::failed(STEPS, "stands still".into(), WANTED),
        (None, None) => Check::failed(STEPS, "Linux does not count".into(), WANTED),
    };
    check.causes(&[
        "the kernel option CONFIG_SND_VERBOSE_PROCFS",
        "the kernel's driver for the sound interface, which may count whole periods only: \
         another version of the kernel",
    ])
}

/// Whether two measurements say the same.
fn same(one: f64, other: f64) -> bool {
    (one / other - 1.0).abs() < 0.01
}

/// How fast samples come, measured twice as the hotspot does before it transmits. A look that
/// came late can spoil one, so two in a row have to say the same.
fn pace<S: Stream>(ear: &mut Ear<S>, report: &mut Report) -> io::Result<()> {
    let wanted = format!("{SAMPLE_RATE} to 1 %, twice");
    let (mut rates, mut iq, mut why) = (Vec::new(), Vec::new(), None);
    for _ in 0..45 * BLOCKS_PER_SECOND {
        if matches!(rates[..], [.., a, b] if same(a, b)) || why.is_some() || report.stopped() {
            break;
        }
        iq.clear();
        ear.read(&mut iq)?;
        rates.extend(ear.stream.measured());
        why = ear.stream.unmeasured();
    }
    let check = match rates[..] {
        // Different ones each time say that the computer is late, and not what the board does.
        [.., first, second] if !same(first, second) => {
            let measured = format!("{first:.0} and {second:.0} a second, and never the same twice");
            Check::failed(PACE, measured, &wanted).causes(BUSY)
        }
        [] | [_] => {
            let why = why.unwrap_or_else(|| "no measurement in 45 s".into());
            Check::failed(PACE, format!("not measured: {why}"), &wanted).causes(BUSY)
        }
        [.., first, second] => {
            let good = fits(first) && fits(second);
            let mut measured = format!("{first:.0} and {second:.0} a second");
            if rates.len() > 2 {
                measured += &format!(", after {} others", rates.len() - 2);
            }
            if !good {
                let mhz = second * f64::from(CRYSTAL_HZ) / RATE / 1e6;
                measured += &format!(", as with a crystal of {mhz:.2} MHz");
            }
            let check = Check::new(PACE, good, measured, &wanted).causes(&[
                "the crystal or the oscillator: is it one of 32 MHz?",
                "the wire and the joints of CLK_OUT: ringing makes edges too many",
                "the device tree: 32 bits for each of I and Q",
            ]);
            check.value("rate", second)
        }
    };
    report.add(check);
    Ok(())
}

/// Each LNA step alone, and then the amplifier behind it.
const GAINS: [f64; 11] = [
    0.0, 12.0, 24.0, 36.0, 42.0, 48.0, 54.0, 60.0, 66.0, 72.0, 78.0,
];

struct Look {
    db: u8,
    pair: Pair,
    /// Only if there should be a carrier.
    spectrum: Option<Spectrum>,
}

/// Noise that has no more values than this is that of the lowest bit.
const FEW: usize = 3;

fn channels(best: &Look) -> Check {
    let Pair { i, q, equal, .. } = best.pair;
    let dead = |c: super::measure::Channel| c.values <= FEW;
    let weaker = best.pair.balance_db();
    let differ: &[&str] = &[
        "the wire and the joint of the word select, DIO2",
        "the device tree: the sound format has to be I2S",
        "the chip: try another one",
    ];
    let both: &[&str] = &[
        "the wire and the joint of the data, I_OUT",
        "a short from that wire to ground or 3.3 V",
        "the device tree: the pin of the data",
        "the chip's analog supply pins",
    ];
    let about = |c: super::measure::Channel| match c.values {
        0 | 1 => format!("always {:.6}", c.mean),
        n => format!("only {n} different values"),
    };
    let (good, measured, causes) = if dead(i) && dead(q) {
        let text = format!("both are dead: I is {}, Q {}", about(i), about(q));
        (false, text, both)
    } else if dead(i) {
        (false, format!("I is dead: {}", about(i)), differ)
    } else if dead(q) {
        (false, format!("Q is dead: {}", about(q)), differ)
    } else if equal {
        (false, "I and Q are the same".into(), differ)
    } else if weaker.abs() > 20.0 {
        let which = if weaker < 0.0 { "I" } else { "Q" };
        let text = format!("{which} is {:.0} dB weaker than the other", weaker.abs());
        (false, text, differ)
    } else {
        (true, format!("both, at a gain of {} dB", best.db), both)
    };
    let wanted = "each with noise of its own, and about as much";
    Check::new(CHANNELS, good, measured, wanted).causes(causes)
}

fn words(best: &Look) -> Check {
    let torn = best.pair.torn();
    let measured = if torn {
        "samples are either tiny or at the end of the scale, so their bits are in the wrong place"
    } else {
        "no sign of bits in the wrong place"
    };
    Check::new(
        WORDS,
        !torn,
        measured.into(),
        "32 bits of I2S, highest first",
    )
    .causes(&[
        "the device tree: the format has to be I2S, and not left justified or DSP",
        "the device tree: which edge of the clock counts",
        "the wire of the clock, CLK_OUT: ringing makes edges too many",
    ])
}

/// What can be said without knowing what is received.
fn noise(best: &Look, looks: &[Look], report: &mut Report) {
    let measured = format!(
        "{:.1} dB of full scale at a gain of {} dB. Nobody knows yet what is usual",
        best.pair.level_db(),
        best.db
    );
    let mut check = Check::note(LEVEL, measured);
    for look in looks {
        let name = format!("level_db_at_gain_{}", look.db);
        check = check.value(&name, look.pair.level_db());
    }
    report.add(check);
    let usual = Gain::default().db();
    let clipped: Vec<_> = (looks.iter())
        .filter(|look| look.pair.clipped())
        .map(|look| look.db)
        .collect();
    let measured = match clipped.iter().min() {
        None => "none at any gain".into(),
        Some(db) => format!("from a gain of {db} dB on"),
    };
    let good = clipped.iter().all(|db| *db > usual);
    let wanted = format!("none up to a gain of {usual} dB");
    report.add(Check::new(CLIPPING, good, measured, &wanted).causes(&[
        "the level at the receive connector: too strong a signal, or a transmitter close by",
        "the supply: noise from a regulator in the receiver",
        "the solder joints of the receive input, which may oscillate",
    ]));
    let whole = || looks.iter().filter(|look| !look.pair.clipped());
    let spikes: usize = whole().map(|l| l.pair.i.spikes + l.pair.q.spikes).sum();
    let measured = format!("{spikes} in {} samples", whole().count() * LOOK);
    let check = Check::guess(SPIKES, spikes == 0, measured, "none").causes(&[
        "the wires of CLK_OUT, the word select and the data: a bit that is read wrongly now and \
         then. Shorter, or 33 ohms in series",
        "sparks or a switching regulator close to the receive input",
    ]);
    report.add(check.value("spikes", spikes as f64));

    // At the gain that the hotspot has. The amplifier behind the mixer raises the offset, too, so
    // a good chip may have much of it at the highest gain. The datasheet has no number.
    let at = looks.iter().find(|look| look.db == usual).unwrap_or(best);
    let Pair { i, q, .. } = at.pair;
    let measured = format!(
        "I {:.2} % and Q {:.2} % of full scale at a gain of {} dB",
        i.mean * 100.0,
        q.mean * 100.0,
        at.db
    );
    let usual = i.mean.abs() < 0.1 && q.mean.abs() < 0.1;
    let mut check = Check::guess(DC, usual, measured, "10 % at most").causes(&[
        "the transmitter's or the crystal's signal in the receive input",
        "the chip: try another one",
    ]);
    for look in looks {
        let Pair { i, q, .. } = look.pair;
        check = check.value(&format!("dc_i_at_gain_{}", look.db), i.mean);
        check = check.value(&format!("dc_q_at_gain_{}", look.db), q.mean);
    }
    report.add(check);
}

/// How much the level goes up from one gain to the next. The datasheet gives the steps, but not how
/// exact they are, and nothing about the noise at each gain.
fn gain_steps(looks: &[Look], best: &Look, found: bool) -> Check {
    const CAUSES: &[&str] = &[
        "the solder joints of the receive input and its matching parts",
        "with a generator: its level, and the cable",
        "the chip: try another one",
    ];
    let carrier = best.spectrum.as_ref().and_then(Spectrum::carrier);
    let Some(hz) = carrier.filter(|_| found) else {
        // By table 2-6 the noise figure is 4.5 dB at the highest gain of the LNA and 38 dB at
        // the lowest, which is 48 dB less: so its own noise rises by 14.5 dB from there. The
        // amplifier behind it adds to that.
        let levels: Vec<_> = (looks.iter())
            .filter(|look| !look.pair.clipped())
            .map(|look| (look.db, look.pair.level_db()))
            .collect();
        let falls = levels.windows(2).find(|pair| pair[1].1 < pair[0].1 - 1.0);
        let all = levels.first().zip(levels.last());
        let rise = all.map_or(0.0, |(first, last)| last.1 - first.1);
        let mut measured = format!(
            "the noise rises by {rise:.1} dB from a gain of {} to {} dB",
            levels.first().map_or(0, |l| l.0),
            levels.last().map_or(0, |l| l.0)
        );
        if let Some(pair) = falls {
            measured += &format!(", but falls from {} to {} dB", pair[0].0, pair[1].0);
        }
        if rise < 3.0 {
            measured += ". That is hardly more, as if the chip heard nothing from its first \
                         amplifier on: a signal generator and --carrier show whether it does";
        }
        let good = rise >= 10.0 && falls.is_none();
        let wanted = "10 dB at least, and never less with more gain";
        return Check::guess(GAIN, good, measured, wanted)
            .causes(CAUSES)
            .value("rise_db", rise);
    };
    // The noise around the carrier must not count.
    let levels: Vec<_> = (looks.iter())
        .filter(|look| !look.pair.clipped())
        .filter_map(|look| {
            let spectrum = look.spectrum.as_ref()?;
            let there = spectrum.carrier().is_some_and(|at| (at - hz).abs() < 50.0);
            there.then(|| (look.db, spectrum.power_db(hz)))
        })
        .collect();
    let steps: Vec<_> = (levels.windows(2))
        .map(|pair| {
            let wanted = f64::from(pair[1].0 - pair[0].0);
            (pair[0].0, pair[1].0, pair[1].1 - pair[0].1, wanted)
        })
        .collect();
    let bad = |(_, _, got, wanted): &&(u8, u8, f64, f64)| (got - wanted).abs() > 3.0;
    let measured = match steps.iter().find(bad) {
        Some((from, to, got, _)) => {
            format!("from a gain of {from} to {to} dB the carrier rises by {got:.1} dB")
        }
        None => format!("right in all of {} steps", steps.len()),
    };
    if steps.len() < 3 {
        let why = format!(
            "only {} steps with a carrier that is clear and not clipped",
            steps.len()
        );
        return Check::not_checked(GAIN, &why);
    }
    let good = steps.iter().find(bad).is_none();
    let wanted = "each as large as the chip's own numbers, to 3 dB";
    let mut check = Check::guess(GAIN, good, measured, wanted).causes(CAUSES);
    for (_, to, got, _) in steps {
        check = check.value(&format!("step_to_{to}_db"), got);
    }
    check
}

/// The datasheet's limits are for a signal. Part of the noise comes from behind the mixer, where I
/// and Q are apart already, so what it shows is only a hint.
fn balance(best: &Look) -> Check {
    let (db, deg) = (best.pair.balance_db(), best.pair.phase_deg());
    if best.pair.i.values < MANY || best.pair.q.values < MANY {
        return Check::not_checked(BALANCE, "too little noise to tell");
    }
    let measured = format!("{db:+.2} dB and {deg:+.1} degrees");
    let wanted = format!("{MOST_DB} dB and {MOST_DEG} degrees at most, by the datasheet");
    let good = db.abs() <= MOST_DB && deg.abs() <= MOST_DEG;
    let carrier = best
        .spectrum
        .as_ref()
        .and_then(|s| Some(s.power_db(s.carrier()?)));
    let check = if carrier.is_some_and(|carrier| carrier > best.pair.level_db() - 0.5) {
        Check::new(BALANCE, good, measured, &wanted)
    } else {
        Check::guess(BALANCE, good, measured + ", from noise", &wanted)
    };
    let check = check.causes(&[
        "the chip's analog supply pins and their capacitors",
        "the chip: try another one",
    ]);
    check.value("balance_db", db).value("phase_deg", deg)
}

/// The signal generator.
fn find<B: Bus, S: Stream>(
    bus: &mut Quiet<B>,
    ear: &mut Ear<S>,
    (hz, shift_hz): (f64, f64),
    best: &Look,
    looks: &[Look],
    report: &mut Report,
) -> io::Result<()> {
    let wanted = format!("one within {MAX_PPM} ppm of {hz} Hz");
    let Some((spectrum, at)) = (best.spectrum.as_ref()).and_then(|s| Some((s, s.carrier()?)))
    else {
        let check = Check::failed(CARRIER, "none found".into(), &wanted);
        report.add(check.causes(&[
            "the generator: is it on, on this frequency, and at about -60 dBm?",
            "the cable, and whether it is on the receive connector and not on that of the \
             transmitter",
            "the solder joints from the receive connector to the chip's pins, and the matching \
             parts between them",
            "the crystal: with another one the receiver is tuned to somewhere else",
        ]));
        report.skip(&WITH_CARRIER[1..], "no carrier found");
        return Ok(());
    };
    // Tuned lower, a carrier comes out higher, unless I and Q have changed places.
    let lower = Receiving::new(&Settings {
        channel_hz: hz - MOVE_HZ,
        ppm: 0.0,
        gain: Gain::default(),
    });
    let (moved, left) = match lower {
        Ok(lower) => (lower, 1.0),
        // The end of the range is that way.
        Err(_) => {
            let higher = Settings {
                channel_hz: hz + MOVE_HZ,
                ppm: 0.0,
                gain: Gain::default(),
            };
            (Receiving::new(&higher)?, -1.0)
        }
    };
    // The chip takes the new frequency with the last of these.
    for (address, value) in (RX_FREQUENCY..).zip(moved.frequency) {
        bus.write(address, &[value])?;
    }
    let iq = ear.fresh(LOOK)?;
    let after = Spectrum::new(&iq).and_then(|s| s.carrier());
    let went = after.map(|after| (after - at) * left);
    let swapped = went.is_some_and(|went| (went + MOVE_HZ).abs() < 100.0);
    let right = went.is_some_and(|went| (went - MOVE_HZ).abs() < 100.0);

    let offset_hz = if swapped { -at } else { at } - shift_hz;
    let ppm = offset_hz / hz * 1e6;
    let level = spectrum.power_db(at);
    let measured = format!(
        "{offset_hz:+.0} Hz, which is {ppm:+.2} ppm, from where it should be, at {level:.1} dB \
         of full scale with a gain of {} dB",
        best.db
    );
    // Nobody knows how much of it is the generator's.
    let check = Check::guess(CARRIER, ppm.abs() <= MAX_PPM, measured, &wanted).causes(&[
        "the generator's own frequency: compare it with another one",
        "the crystal or the oscillator: its load capacitors, or the wrong part",
    ]);
    let check = check.value("offset_hz", offset_hz).value("ppm", ppm);
    report.add(check.value("level_db", level));

    let measured = match went {
        _ if right => "a carrier above the middle is above it".into(),
        _ if swapped => "a carrier above the middle comes out below it: they are swapped".into(),
        Some(went) => format!("moved by {went:.0} Hz when it should be {MOVE_HZ:.0}"),
        None => "the carrier went away".into(),
    };
    let clear = level - spectrum.noise_db();
    let weak = format!("the carrier is only {clear:.0} dB above the noise: raise its level");
    // It may have been found once by luck.
    if clear < CLEAR_DB && !right && !swapped {
        report.skip(&[ORDER], &weak);
    } else {
        report.add(
            Check::new(ORDER, right, measured, "I first, then Q").causes(&[
                "the device tree: which level of the word select means left",
                "an inverter or a level shifter in the word select, DIO2",
                "the generator: it must not move or stop meanwhile",
            ]),
        );
    }
    report.add(position(looks));

    if clear < CLEAR_DB {
        report.skip(&[IMAGE], &weak);
        return Ok(());
    }
    let image = spectrum.power_db(-at) - level;
    let wanted = format!("below {IMAGE_DB} dB, which is the datasheet's most for I and Q");
    let measured = format!("{image:.1} dB of the carrier");
    let check = Check::new(IMAGE, image <= IMAGE_DB, measured, &wanted).causes(&[
        "the generator's level: a carrier that is too strong or too weak",
        "the chip's analog supply pins and their capacitors",
        "the chip: try another one",
    ]);
    report.add(check.value("image_db", image));
    Ok(())
}

/// Whether each word begins one bit early. That only doubles every value, so it shows only at the
/// end of the scale: a carrier that is too strong stays there, but with the highest bit missing it
/// jumps to the other end.
fn position(looks: &[Look]) -> Check {
    let least = |look: &Look, of: fn(&super::measure::Channel) -> f64| {
        of(&look.pair.i).min(of(&look.pair.q))
    };
    let stays = looks.iter().any(|look| least(look, |c| c.full) > 0.1);
    let jumps = looks.iter().any(|look| least(look, |c| c.jumps) > 0.01);
    let wanted = "a carrier that is too strong stays at the end of the scale";
    if stays {
        Check::new(POSITION, true, "it stays there".into(), wanted)
    } else if jumps {
        let measured = "samples jump from one end of the scale to the other";
        Check::guess(POSITION, false, measured.into(), wanted).causes(&[
            "the device tree: the format has to be I2S, and not left justified or DSP",
            "the device tree: which edge of the clock counts",
        ])
    } else {
        let why = "the carrier did not reach the end of the scale at any gain: raise its level";
        Check::not_checked(POSITION, why)
    }
}

/// What is wrong with the chip while it should receive.
fn trouble<B: Bus>(bus: &mut Quiet<B>) -> Option<String> {
    let mut look = || {
        let mode = bus.read(MODE)? & MODE_BITS;
        if mode != RECEIVE {
            return Ok(Some(format!(
                "it has reset itself: register 0x00 holds {mode:02X}"
            )));
        }
        if !locked(bus)? {
            return Ok(Some("the receiver's oscillator lost its lock".into()));
        }
        let error = bus.read(BRIDGE)? & I2S_ERROR != 0;
        Ok::<_, io::Error>(error.then(|| "it says that it sends no samples".into()))
    };
    look().unwrap_or_else(|e| Some(e.to_string()))
}

const DIPS: &[&str] = &[
    "the 3.3 V at the chip while it receives: a dip resets it",
    "the solder joint of the reset pin, and a resistor that pulls it low",
    "the crystal or the oscillator",
];

fn held<B: Bus>(bus: &mut Quiet<B>) -> Check {
    let trouble = trouble(bus);
    let good = trouble.is_none();
    let measured = trouble.unwrap_or_else(|| "receiving and locked at the end".into());
    Check::new(HELD, good, measured, "receiving and locked").causes(DIPS)
}

/// How often to start anew without a single sample.
const TRIES: u32 = 5;

/// Samples for hours. Every event gets a line of its own. `look` is called once a second.
pub fn soak<D: Board>(
    board: &mut D,
    bus: &mut Quiet<D::Bus>,
    hours: f64,
    carrier: Option<f64>,
    mut look: impl FnMut(),
    report: &mut Report,
) {
    let (began, seconds) = (Instant::now(), hours * 3600.0);
    let (mut gaps, mut faults, mut starts, mut failed) = (0u32, 0u32, 0u32, 0u32);
    let (mut blocks, mut odd, mut wrong) = (0usize, 0u32, 0u32);
    let mut sizes = None;
    let (mut slowest, mut fastest) = (f64::MAX, f64::MIN);
    let mut iq = Vec::new();
    // By the samples, or by the clock if there are none.
    let time = |blocks: usize| {
        let sampled = blocks as f64 / BLOCKS_PER_SECOND as f64;
        sampled.max(began.elapsed().as_secs_f64())
    };
    let tell = |report: &Report, blocks: usize, what: &str| {
        let s = time(blocks) as u64;
        report.note(format!(
            "{:3}:{:02}:{:02} {what}",
            s / 3600,
            s / 60 % 60,
            s % 60
        ));
    };
    report.note(format!("soak: {hours} hours, Ctrl-C ends it early"));
    while time(blocks) < seconds && !report.stopped() && failed < TRIES {
        failed += 1;
        let opened = receive(bus, carrier.unwrap_or(CHANNEL_HZ), Gain::default())
            .and_then(|_| board.record());
        let mut ear = match opened {
            Ok(stream) => Ear::new(stream),
            Err(e) => {
                tell(report, blocks, &e.to_string());
                starts += 1;
                sleep(Duration::from_secs(1));
                continue;
            }
        };
        // One that does not fit may be a look that came late, but not two that say the same.
        let mut before = None;
        while time(blocks) < seconds && !report.stopped() {
            iq.clear();
            match ear.read(&mut iq) {
                Ok(false) => {}
                Ok(true) => {
                    gaps += 1;
                    tell(report, blocks, "samples were lost");
                }
                Err(e) => {
                    tell(report, blocks, &format!("starting anew: {e}"));
                    starts += 1;
                    break;
                }
            }
            blocks += 1;
            failed = 0;
            if let Some(rate) = ear.stream.measured() {
                (slowest, fastest) = (slowest.min(rate), fastest.max(rate));
                let last = before.replace(rate);
                if !fits(rate) {
                    odd += 1;
                    wrong += u32::from(last.is_some_and(|last| !fits(last) && same(last, rate)));
                    tell(report, blocks, &format!("{rate:.0} samples a second"));
                }
            }
            if blocks.is_multiple_of(3600 * BLOCKS_PER_SECOND) {
                tell(report, blocks, "still running");
            }
            if !blocks.is_multiple_of(BLOCKS_PER_SECOND) {
                continue;
            }
            // Once a second.
            look();
            sizes = sizes.or_else(|| granted(&board.root().join("proc/asound/SX1255/pcm0c/sub0")));
            // A chip that has reset itself sends nothing any more.
            let still = iq.iter().all(|z| *z == iq[0]);
            let what = trouble(bus).or_else(|| still.then(|| "the samples stand still".into()));
            if let Some(what) = what {
                faults += 1;
                tell(report, blocks, &what);
                break;
            }
        }
    }
    let good = gaps + faults + starts + wrong == 0 && blocks > 0;
    let hours = time(blocks) / 3600.0;
    let mut measured = format!(
        "{hours:.2} hours: {gaps} gaps, {faults} times trouble with the chip, {starts} times no \
         samples, {wrong} times a wrong sample rate twice in a row"
    );
    if odd > wrong {
        measured += &format!(", and {} times only once", odd - wrong);
    }
    if slowest <= fastest {
        measured += &format!(", {slowest:.0} to {fastest:.0} samples a second");
    }
    if failed >= TRIES {
        measured += ", and then given up";
    }
    let causes = if gaps > 0 && faults + starts == 0 {
        busy(sizes)
    } else {
        DIPS.to_vec()
    };
    const WANTED: &str = "nothing of that kind";
    let check = if good {
        Check::guess(SOAK, odd == 0, measured, WANTED).causes(BUSY)
    } else {
        Check::failed(SOAK, measured, WANTED).causes(&causes)
    };
    let check = check.value("hours", hours).value("gaps", gaps.into());
    let check = check.value("chip", faults.into());
    report.keep(check.value("odd_rates", odd.into()));
}

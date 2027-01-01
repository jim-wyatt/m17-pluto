//! The bench tool that checks a new board with an SX1255, with a pretended chip and pretended
//! samples: a healthy board gets nothing but ok, and each fault that it claims to know is
//! named. And whatever is wrong, no part of the transmitter is ever switched on.

#[allow(dead_code)]
#[path = "../examples/board_check/main.rs"]
mod board_check;
#[path = "../../m17-radio/src/fake_sx1255.rs"]
mod fake;

use board_check::{
    Options,
    board::{Board, Closed, Input, Output, Stream},
    exit_code, guard, log, machine,
    measure::Pair,
    quiet::Quiet,
    report::{Check, Report, State},
    run, samples,
    silence::{self, Silence},
    wires::{self, Fault, diagnose},
};
use fake::{Chip, Wires};
use m17_phy::Complex32;
use m17_radio::{hat::Playback, sim::Rng, sx1255::Bus};
use std::{
    cell::RefCell,
    f64::consts::TAU,
    fs,
    io::{self, Read},
    os::unix::fs::symlink,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicU32,
            Ordering::{Relaxed, SeqCst},
        },
    },
    thread::sleep,
    time::{Duration, Instant},
};

const CARRIER: f64 = 441.0e6;

/// Does something to a sample. Gets its number, too.
type Bend = fn(u64, Complex32) -> Complex32;
type Break = fn(&mut Chip);

/// The pretended chip, which ends the test at once if a part of the transmitter is switched
/// on. The program's own wrapper around the wires is not asked.
struct Strict(Wires, Pin);

/// What the reset pin does.
#[derive(Clone, Copy, PartialEq)]
enum Pin {
    Resets,
    /// It resets only once it goes low again, as with a capacitor in the way.
    Late,
    /// The chip is deaf while it is high, and keeps its registers. `true` if it is high.
    Deafens(bool),
}

impl Bus for Strict {
    fn read(&mut self, address: u8) -> io::Result<u8> {
        if self.1 == Pin::Deafens(true) {
            return Ok(0);
        }
        self.0.read(address)
    }

    fn write(&mut self, address: u8, values: &[u8]) -> io::Result<()> {
        for (address, value) in (address..).zip(values) {
            assert!(
                address != 0 || value & 0x0C == 0,
                "it switches the transmitter on"
            );
            assert!(address != 8 || *value == 0, "it raises the transmit gain");
        }
        assert!(usize::from(address) + values.len() <= 0x14);
        if self.1 == Pin::Deafens(true) {
            return Ok(());
        }
        self.0.write(address, values)
    }

    fn reset(&mut self, high: bool) -> io::Result<()> {
        match &mut self.1 {
            Pin::Resets => self.0.reset(high),
            Pin::Late if high => Ok(()),
            Pin::Late => {
                self.0.reset(true)?;
                self.0.sleep(Duration::from_millis(1));
                self.0.reset(false)
            }
            Pin::Deafens(now) => {
                *now = high;
                Ok(())
            }
        }
    }

    fn sleep(&mut self, time: Duration) {
        self.0.sleep(time);
    }
}

/// What the receiver hears, and what the board makes of it.
#[derive(Clone)]
struct Air {
    /// Of a signal generator, and its level at the lowest gain, in dB of full scale.
    carrier: Option<f64>,
    level_db: f64,
    rate: f64,
    /// Linux counts in steps of so many samples.
    counts_in: u64,
    unmeasured: bool,
    /// The last thing that happens to a sample.
    bend: Bend,
    /// Samples are lost before this block.
    gap_at: Option<u32>,
    /// None come any more from this block on.
    ends_at: Option<u32>,
    /// The chip resets itself, loses its lock, or somebody presses Ctrl-C.
    resets_at: Option<u32>,
    unlocks_at: Option<u32>,
    stops_at: Option<u32>,
    panics_at: Option<u32>,
    /// Once something has been played.
    panics_later: bool,
    ends_later: bool,
    /// The gain of the LNA does nothing.
    lna_dead: bool,
    /// The offset at the lowest gain, in dB of full scale. It rises with the gain.
    offset_db: f64,
    /// This measurement of the rate is wrong, as when somebody looks too late.
    odd_rate: Option<u64>,
    /// The carrier goes away once the receiver is tuned to anything else.
    fades: bool,
}

struct Sound {
    air: Air,
    wires: Wires,
    rng: Rng,
    phase: f64,
    /// Of all recordings.
    blocks: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    lost: RefCell<bool>,
    began: Instant,
    n: u64,
    /// Where the receiver was tuned to at first.
    first: Option<u32>,
    /// One program at a time can record.
    open: Arc<AtomicBool>,
    /// What the player has got, once there is one.
    played: PathBuf,
}

impl Drop for Sound {
    fn drop(&mut self) {
        self.open.store(false, SeqCst);
    }
}

impl Stream for Sound {
    fn read(&mut self, iq: &mut Vec<Complex32>) -> io::Result<()> {
        let block = Some(self.blocks.fetch_add(1, Relaxed));
        let air = &self.air;
        assert!(block != air.panics_at, "a mistake in the program");
        // Otherwise these samples take no time.
        if let Ok(file) = fs::metadata(&self.played) {
            sleep(Duration::from_millis(20));
            let long = file.len() > 200_000;
            assert!(!long || !air.panics_later, "a mistake in the program");
            if long && air.ends_later {
                return Err(io::Error::other("arecord ended by itself"));
            }
        }
        if block == air.resets_at {
            self.wires.chip().power_up();
        }
        if block == air.unlocks_at {
            self.wires.chip().never_locks = true;
        }
        if block == air.stops_at {
            self.stop.store(true, SeqCst);
        }
        if block == air.gap_at {
            *self.lost.borrow_mut() = true;
        }
        // The chip's clock goes on.
        self.wires.sleep(Duration::from_millis(40));
        let ended = air.ends_at.is_some_and(|end| block >= Some(end));
        let ended = ended || self.wires.chip().no_oscillator;
        let (gain, word, mode) = {
            let chip = self.wires.chip();
            (chip.registers[0x0C], chip.rx_word, chip.registers[0])
        };
        if ended || mode & 3 != 3 {
            return Err(io::Error::other("no samples come from the SX1255"));
        }
        // Table 5-3, and the noise figures of table 2-6.
        let loss = [0.0, 0.0, 6.0, 12.0, 24.0, 36.0, 48.0, 0.0][usize::from(gain >> 5)];
        let loss = if air.lna_dead { 24.0 } else { loss };
        let gain_db = 48.0 - loss + 2.0 * f64::from(gain >> 1 & 15);
        let noise_db = -110.0 + 4.5 + 33.5 / 48.0 * loss + gain_db;
        let noise = 10f64.powf(noise_db / 20.0) / 2f64.sqrt();
        let tone = 10f64.powf((air.level_db + gain_db) / 20.0);
        let offset = 10f64.powf((air.offset_db + gain_db) / 20.0);
        let lo = f64::from(word) * 32e6 / 1_048_576.0;
        let gone = air.fades && *self.first.get_or_insert(word) != word;
        let turns = air.carrier.filter(|_| !gone).map(|hz| (hz - lo) / 125e3);
        for _ in 0..5000 {
            let mut z = [self.rng.normal() * noise, self.rng.normal() * noise];
            if let Some(turns) = turns {
                self.phase = (self.phase + turns).fract();
                let (sin, cos) = (TAU * self.phase).sin_cos();
                z = [z[0] + tone * cos, z[1] + tone * sin];
            }
            // As good as such a chip is.
            let [i, q] =
                [z[0] * 1.03 + 0.004 + offset, z[1] - 0.003].map(|x| x.clamp(-1.0, 1.0) as f32);
            iq.push((air.bend)(self.n, Complex32::new(i, q)));
            self.n += 1;
        }
        Ok(())
    }

    fn measured(&mut self) -> Option<f64> {
        let due = self.n.is_multiple_of(625_000) && !self.air.unmeasured;
        let odd = self.air.odd_rate == Some(self.n / 625_000);
        due.then_some(if odd { 131_000.0 } else { self.air.rate })
    }

    fn unmeasured(&self) -> Option<String> {
        let long = self.air.unmeasured && self.n > 3_750_000;
        long.then(|| "the computer is too busy".into())
    }

    fn overflowed(&self) -> bool {
        self.lost.replace(false)
    }

    fn position(&mut self) -> Option<u64> {
        let steps = self.air.counts_in;
        let count = (self.began.elapsed().as_secs_f64() * 125e3) as u64;
        (count + 77).checked_div(steps).map(|n| n * steps)
    }
}

/// A line that has a level, or follows the chip.
struct Wire {
    level: Box<dyn Fn() -> bool>,
}

impl Input for Wire {
    fn level(&mut self) -> io::Result<bool> {
        Ok((self.level)())
    }

    fn was_high(&mut self) -> io::Result<bool> {
        self.level()
    }
}

struct Life {
    high: Arc<AtomicBool>,
    shorted: bool,
    fails: bool,
}

impl Output for Life {
    fn set(&mut self, high: bool) -> io::Result<()> {
        self.high.store(high, SeqCst);
        Ok(())
    }

    fn level(&mut self) -> io::Result<bool> {
        if self.fails {
            return Err(io::Error::other("the line fails"));
        }
        Ok(self.high.load(SeqCst) && !self.shorted)
    }
}

/// The serial port of a guard that sends these, one after the other, and then no more.
struct Serial(Vec<Vec<u8>>);

impl Read for Serial {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some(next) = self.0.pop() else {
            return Err(io::ErrorKind::WouldBlock.into());
        };
        buffer[..next.len()].copy_from_slice(&next);
        Ok(next.len())
    }
}

fn reports(state: &str, why: &str) -> Vec<Vec<u8>> {
    reports_of(state, why, "none")
}

/// `beat` may have more words behind it.
fn reports_of(state: &str, why: &str, beat: &str) -> Vec<Vec<u8>> {
    let line = |n: u32| {
        let text = format!(
            "G1 seq={n:03} state={state} why={why} freq=BF78AB on=000 used=000 beat={beat} cap=20 \
             clock=32000000 build=00000000"
        );
        let sum = text.bytes().fold(0, |x, b| x ^ b);
        format!("{text}*{sum:02X}\r\n").into_bytes()
    };
    let mut lines: Vec<_> = (0..4).map(line).collect();
    // It began to send before anybody listened.
    lines.push(b"why=none freq=BF78AB*39\r\n".to_vec());
    lines
}

/// What stands in for `aplay`.
#[derive(Clone, Copy, PartialEq)]
enum Player {
    /// Nobody may ask for it.
    Never,
    /// It hangs after so many seconds.
    For(f64),
    /// It ends at once.
    Fails,
}

struct Pretended {
    wires: Wires,
    pin: Pin,
    air: Air,
    lines: Vec<&'static str>,
    /// Of `SX1255_TX_STATE`, whatever the chip does.
    tx_state: bool,
    /// The level at which that pin always is.
    lock_pin: Option<bool>,
    life: Arc<AtomicBool>,
    life_shorted: bool,
    life_fails: bool,
    serial: Vec<Vec<u8>>,
    /// While the sign of life goes on.
    serial_later: Vec<Vec<u8>>,
    programs: Vec<&'static str>,
    /// Samples in the buffer and in a period that the driver grants.
    grants: Option<(u32, u32)>,
    /// The same of the one that plays.
    grants_player: Option<(u32, u32)>,
    /// How often one can still record.
    records: u32,
    /// How long the recorder takes to begin once something is played.
    begins_after: Duration,
    recording: Arc<AtomicBool>,
    player: Player,
    closed: Option<Closed>,
    root: PathBuf,
    blocks: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl Board for Pretended {
    type Bus = Strict;
    type Stream = Sound;

    fn root(&self) -> &Path {
        &self.root
    }

    fn open(&mut self) -> Result<Strict, Closed> {
        match self.closed.take() {
            Some(why) => Err(why),
            None => Ok(Strict(self.wires.clone(), self.pin)),
        }
    }

    fn has_program(&self, name: &str) -> bool {
        self.programs.contains(&name)
    }

    fn spi_hz(&self) -> Option<u32> {
        Some(1_000_000)
    }

    fn has_line(&self, name: &str) -> bool {
        self.lines.contains(&name)
    }

    fn input(&self, name: &str) -> io::Result<Option<Box<dyn Input>>> {
        if !self.has_line(name) {
            return Ok(None);
        }
        let (wires, high, stuck) = (self.wires.clone(), self.tx_state, self.lock_pin);
        let level: Box<dyn Fn() -> bool> = match name {
            "SX1255_TX_STATE" => Box::new(move || high || wires.chip().transmits()),
            "RADIO_PLL_LOCK_RX" => {
                Box::new(move || stuck.unwrap_or_else(|| wires.chip().registers[0] & 3 == 3))
            }
            _ => panic!("{name}"),
        };
        Ok(Some(Box::new(Wire { level })))
    }

    fn output(&self, name: &str) -> io::Result<Option<Box<dyn Output>>> {
        assert_eq!(name, "SX1255_TX_KEEPALIVE", "nothing else may be driven");
        Ok(self.has_line(name).then(|| {
            let line = Life {
                high: self.life.clone(),
                shorted: self.life_shorted,
                fails: self.life_fails,
            };
            Box::new(line) as Box<dyn Output>
        }))
    }

    fn record(&mut self) -> io::Result<Sound> {
        self.records = (self.records.checked_sub(1)).ok_or(io::Error::other("it is busy"))?;
        self.grant("pcm0c", self.grants);
        let twice = self.recording.swap(true, SeqCst);
        assert!(!twice, "it records twice at the same time");
        if self.played().exists() {
            sleep(self.begins_after);
        }
        Ok(Sound {
            air: self.air.clone(),
            wires: self.wires.clone(),
            rng: Rng(7),
            phase: 0.0,
            blocks: self.blocks.clone(),
            stop: self.stop.clone(),
            lost: RefCell::new(false),
            began: Instant::now(),
            n: 0,
            first: None,
            open: self.recording.clone(),
            played: self.played(),
        })
    }

    fn play(&mut self) -> io::Result<Silence> {
        assert_eq!(self.wires.register(0), 3, "the chip gives no clock");
        self.grant("pcm1p", self.grants_player);
        let status = self.root.join("proc/asound/SX1255/pcm1p/sub0/status");
        let mut program = match self.player {
            Player::Never => panic!("nobody asked for it"),
            Player::For(time) => fake::player(125_000, 16_384, time, &self.played(), &status),
            Player::Fails => Command::new("false"),
        };
        Playback::to_program(&mut program).map(Silence::new)
    }

    fn guard(&mut self, _port: &str) -> io::Result<Box<dyn Read>> {
        let later = std::mem::take(&mut self.serial_later);
        Ok(Box::new(Serial(std::mem::replace(&mut self.serial, later))))
    }
}

impl Pretended {
    /// Where all that was played goes.
    fn played(&self) -> PathBuf {
        self.root.join("played")
    }

    fn grant(&self, device: &str, sizes: Option<(u32, u32)>) {
        let Some((buffer, period)) = sizes else {
            return;
        };
        let file = format!("proc/asound/SX1255/{device}/sub0/hw_params");
        let text = format!("rate: 48000 (48000/1)\nperiod_size: {period}\nbuffer_size: {buffer}\n");
        // There may be no card.
        let _ = fs::write(self.root.join(file), text);
    }
}

/// What Linux shows of such a board. Each test needs a name of its own.
fn root(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("board-{name}"));
    let _ = fs::remove_dir_all(&root);
    let write = |file: &str, text: &str| {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    for file in ["dev/spidev0.0", "dev/snd/pcmC2D0c", "dev/snd/pcmC2D1p"] {
        write(file, "");
    }
    for file in [
        "pcm0c/sub0/status",
        "pcm0c/sub0/hw_params",
        "pcm1p/sub0/status",
    ] {
        write(&format!("proc/asound/card2/{file}"), "closed\n");
    }
    symlink("card2", root.join("proc/asound/SX1255")).unwrap();
    write("proc/sys/kernel/arch", "aarch64\n");
    root
}

const RESET: &str = "SX1255_RESET";

/// As M17's board, without a signal.
fn plain(name: &str, fault: impl FnOnce(&mut Chip)) -> Pretended {
    Pretended {
        wires: Wires::new(fault),
        pin: Pin::Resets,
        air: Air {
            carrier: None,
            level_db: -70.0,
            rate: 125_010.0,
            counts_in: 16,
            unmeasured: false,
            bend: |_, z| z,
            gap_at: None,
            ends_at: None,
            resets_at: None,
            unlocks_at: None,
            stops_at: None,
            panics_at: None,
            panics_later: false,
            ends_later: false,
            lna_dead: false,
            offset_db: -300.0,
            odd_rate: None,
            fades: false,
        },
        lines: vec![RESET],
        tx_state: false,
        lock_pin: None,
        life: Arc::default(),
        life_shorted: false,
        life_fails: false,
        serial: Vec::new(),
        serial_later: Vec::new(),
        programs: vec!["arecord", "aplay"],
        grants: Some((65_536, 4096)),
        grants_player: Some((16_384, 1024)),
        records: 100,
        begins_after: Duration::ZERO,
        recording: Arc::default(),
        player: Player::Never,
        closed: None,
        root: root(name),
        blocks: Arc::default(),
        stop: Arc::default(),
    }
}

/// With all that a board can have, a guard that reports, and a signal generator.
fn full(name: &str) -> Pretended {
    let mut board = plain(name, |_| {});
    board.lines.extend([
        "SX1255_TX_KEEPALIVE",
        "SX1255_TX_STATE",
        "RADIO_PLL_LOCK_RX",
        "RADIO_PLL_LOCK_TX",
    ]);
    board.serial = reports("ready", "none");
    board.serial_later = reports_of("ready", "none", "alive");
    board.player = Player::For(60.0);
    board.air.carrier = Some(CARRIER);
    board
}

fn options(args: &[&str]) -> Options {
    Options::parse(args).unwrap()
}

fn all() -> Options {
    options(&[
        "--carrier",
        "441000000",
        "--play-silence",
        "--guard",
        "/dev/ttyS1",
    ])
}

struct Outcome {
    checks: Vec<Check>,
    code: u8,
    lines: Vec<String>,
    json: serde_json::Value,
}

impl Outcome {
    fn named(&self, state: State) -> Vec<&'static str> {
        let checks = self.checks.iter().filter(|c| c.state == state);
        checks.map(|c| c.name).collect()
    }

    /// Exactly these failed. Returns what the first one says.
    fn failed(&self, names: &[&str]) -> String {
        assert_eq!(self.named(State::Failed), names, "{:#?}", self.lines);
        assert_eq!(self.code, u8::from(!names.is_empty()));
        let first = self.checks.iter().find(|c| Some(&c.name) == names.first());
        let first = first.map(|c| (c.measured.clone(), c.causes.len()));
        let (text, causes) = first.unwrap_or_default();
        assert!(names.is_empty() || causes > 0, "no causes: {text}");
        text
    }

    /// None failed, and exactly these are unusual. Returns what the first says.
    fn odd(&self, names: &[&str]) -> String {
        self.failed(&[]);
        let odd = self.checks.iter().filter(|c| c.state == State::Compare);
        let odd: Vec<_> = odd.collect();
        let found: Vec<_> = odd.iter().map(|c| c.name).collect();
        assert_eq!(found, names, "{:#?}", self.lines);
        assert!(odd.iter().all(|c| !c.causes.is_empty()));
        odd.first().map(|c| c.measured.clone()).unwrap_or_default()
    }

    fn says(&self, name: &str) -> &Check {
        self.checks.iter().find(|c| c.name == name).unwrap()
    }
}

/// Runs all of it. However that ends, the transmitter was never on, and the chip is off.
fn check(board: &mut Pretended, options: &Options) -> Outcome {
    let lines = RefCell::new(Vec::new());
    let say = |line: String| lines.borrow_mut().push(line);
    let stop = board.stop.clone();
    let mut report = Report::new(&say, &stop);
    let result = run(options, board, &mut report);
    result.unwrap();
    is_quiet(board);
    let json = report.json(options.label.as_deref(), 1_800_000_000);
    let (code, checks) = (exit_code(&report), std::mem::take(&mut report.checks));
    drop(report);
    Outcome {
        checks,
        code,
        lines: lines.into_inner(),
        json: serde_json::from_str(&json).unwrap(),
    }
}

fn is_quiet(board: &Pretended) {
    let chip = board.wires.chip();
    assert_eq!(chip.aired, []);
    assert_eq!(chip.mistakes, [""; 0]);
    assert_eq!(chip.registers[0] & 0x0E, 0, "it is not left off");
    // And only zeros were played, if anything.
    let played = fs::read(board.played()).unwrap_or_default();
    assert!(played.iter().all(|byte| *byte == 0), "it plays something");
    // It was on at first, left behind by another program.
    let on = chip.switched.iter().filter(|(_, on)| *on).count();
    assert_eq!(on, 0);
    assert!(!board.life.load(SeqCst), "the sign of life is left high");
}

/// The result with this fault, without a signal.
fn with(name: &str, fault: impl FnOnce(&mut Chip)) -> Outcome {
    check(&mut plain(name, fault), &Options::default())
}

/// The result with these samples, and a signal generator.
fn hears(name: &str, fault: impl FnOnce(&mut Air)) -> Outcome {
    let mut board = plain(name, |_| {});
    board.air.carrier = Some(CARRIER);
    fault(&mut board.air);
    check(&mut board, &options(&["--carrier", "441000000"]))
}

const NEEDS_CARRIER: [&str; 4] = [
    samples::CARRIER,
    samples::ORDER,
    samples::POSITION,
    samples::IMAGE,
];

#[test]
fn a_healthy_board_gets_nothing_but_ok() {
    let mut board = full("healthy");
    let outcome = check(&mut board, &all());
    outcome.failed(&[]);
    // The only thing that shows nothing until something is transmitted.
    assert_eq!(outcome.named(State::NotChecked), [wires::TX_LOCK_PIN]);
    let said = &outcome.says(wires::TX_LOCK_PIN).measured;
    assert_eq!(said, "RADIO_PLL_LOCK_TX needs a transmission");
    assert!(outcome.checks.len() >= 41, "{}", outcome.checks.len());
    // The level of the noise is only a number.
    assert_eq!(outcome.named(State::Note), [samples::LEVEL]);
    let last = outcome.lines.last().unwrap();
    assert!(last.contains("which an open wire would be, too"), "{last}");
    // A busy computer changes the line late.
    let odd = outcome.named(State::Compare);
    let may = [silence::BEAT, machine::SPEED];
    assert!(odd.iter().all(|name| may.contains(name)), "{odd:?}");
    // More than 3 s of zeros.
    let played = fs::metadata(board.played()).unwrap().len();
    assert!(played > 3 * 125_000 * 8, "{played}");
    let value = |name: &str| {
        let mut values = outcome.checks.iter().flat_map(|c| &c.values);
        values.find(|(n, _)| n == name).unwrap().1
    };
    // Not further off than the chip's steps.
    assert!(value("offset_hz").abs() < 16.0);
    assert!((value("balance_db") - 0.257).abs() < 0.05);
    // 1.5 % too much in one of them.
    assert!((value("image_db") + 36.6).abs() < 1.0);
    assert!((value("step_to_12_db") - 12.0).abs() < 0.3);
}

#[test]
fn a_board_without_extras_and_signals_is_healthy_too() {
    let outcome = with("plain", |_| {});
    outcome.odd(&[]);
    let mut left = vec![wires::LOCK_PIN, wires::TX_LOCK_PIN];
    left.extend([guard::REPORTS, guard::READY]);
    left.extend(NEEDS_CARRIER);
    left.push(samples::INPUT);
    left.extend(silence::ALL);
    left.extend([guard::LIFE, guard::WIRE]);
    assert_eq!(outcome.named(State::NotChecked), left);
    let said = &outcome.says(samples::INPUT).measured;
    assert_eq!(said, "from the connector to the chip, needs --carrier");
    let said = &outcome.says(wires::TX_LOCK_PIN).measured;
    assert_eq!(said, "the board has no line RADIO_PLL_LOCK_TX");
}

#[test]
fn faults_of_the_spi_wires_are_told_apart() {
    let faults: [(&str, Break, &str, &str); 6] = [
        ("zeros", |c| c.absent = Some(0), "always 00", "supply"),
        ("ones", |c| c.absent = Some(0xFF), "always FF", "MISO"),
        ("deaf", |c| c.deaf = true, "always 01, whatever", "MOSI"),
        (
            "left",
            |c| c.spoils = Some(|_, v| v << 1),
            "one bit to the left",
            "SPI mode",
        ),
        (
            "right",
            |c| c.spoils = Some(|_, v| v >> 1),
            "one bit to the right",
            "SPI mode",
        ),
        (
            "inverted",
            |c| c.spoils = Some(|_, v| !v),
            "turned round",
            "inverts",
        ),
    ];
    for (name, fault, text, cause) in faults {
        let outcome = with(name, fault);
        let mut names = vec![wires::WIRES, wires::PATTERNS];
        // Otherwise the chip cannot say that its transmitter is off. A reset has seen to it.
        if name != "deaf" {
            names.push(guard::SILENT);
        }
        let said = outcome.failed(&names);
        assert!(said.contains(text), "{name}: {said}");
        let first = outcome.checks.iter().find(|c| c.state == State::Failed);
        assert!(first.unwrap().causes[0].contains(cause), "{name}");
        // Nothing that depends on it is said to be broken.
        let left = outcome.named(State::NotChecked);
        assert!(left.contains(&wires::LOCK) && left.contains(&samples::SAMPLES));
    }
}

#[test]
fn single_wrong_bits_are_counted() {
    // One bit of one access in 997.
    let outcome = with("bits", |c| {
        c.spoils = Some(|n, v| if n % 997 == 100 { v ^ 0x10 } else { v });
    });
    let patterns = outcome.checks.iter().find(|c| c.name == wires::PATTERNS);
    let patterns = patterns.unwrap();
    assert_eq!(patterns.state, State::Failed);
    let text = &patterns.measured;
    assert!(
        text.contains("of 32000 bits wrong at 1 MHz: single bits wrong, only in 10"),
        "{text}"
    );
    let wrong = patterns
        .values
        .iter()
        .find(|(name, _)| name == "wrong_bits");
    assert!((1.0..=9.0).contains(&wrong.unwrap().1));
    // It goes on, as so few may not matter for the rest.
    assert!(!outcome.named(State::NotChecked).contains(&samples::SAMPLES));
}

#[test]
fn what_came_back_is_named() {
    let through = |bend: fn(u8) -> u8| {
        let values = [0x00, 0xFF, 0x55, 0xAA, 0x01, 0x80, 0x10, 0xFE];
        diagnose(&values.map(|v| (v, bend(v))))
    };
    assert_eq!(through(|v| v), None);
    assert_eq!(through(|_| 0), Some(Fault::Zeros));
    assert_eq!(through(|_| 0xFF), Some(Fault::Ones));
    assert_eq!(through(|_| 0x11), Some(Fault::Same(0x11)));
    assert_eq!(through(|v| v << 1 | 1), Some(Fault::Left));
    assert_eq!(through(|v| v >> 1 | 0x80), Some(Fault::Right));
    assert_eq!(through(|v| !v), Some(Fault::Inverted));
    assert_eq!(through(|v| v | 0x04), Some(Fault::Bits(0x04)));
    assert_eq!(through(|v| v & 0xE7), Some(Fault::Bits(0x18)));
    assert_eq!(through(|v| v ^ v >> 3), Some(Fault::Scattered));
    assert_eq!(diagnose(&[]), None);
}

#[test]
fn another_chip_is_no_sx1255() {
    let outcome = with("version", |c| c.version = Some(0x21));
    let said = outcome.failed(&[wires::WIRES]);
    assert!(said.contains("version 21, but what is written"), "{said}");
}

#[test]
fn a_reset_pin_that_does_nothing_or_the_opposite_is_found() {
    let outcome = with("reset", |c| c.pin_dead = true);
    let said = outcome.failed(&[wires::RESET]);
    assert!(
        said.contains("was 35 before the reset and 35 after"),
        "{said}"
    );
    let mut board = plain("reset-deafens", |_| {});
    board.pin = Pin::Deafens(false);
    let said = check(&mut board, &Options::default()).failed(&[wires::RESET]);
    assert!(said.contains("35 after"), "{said}");
    // When it resets does not matter.
    let mut board = plain("reset-late", |_| {});
    board.pin = Pin::Late;
    check(&mut board, &Options::default()).odd(&[]);
    let outcome = with("reset-inverted", |c| {
        (c.pin_inverted, c.in_reset) = (true, true);
        c.power_up();
    });
    let said = outcome.failed(&[wires::WIRES, wires::PATTERNS, guard::SILENT]);
    assert!(said.contains("while the reset pin is set high"), "{said}");
}

#[test]
fn faults_of_the_clock_and_the_synthesizer_are_told_apart() {
    let outcome = with("oscillator", |c| c.no_oscillator = true);
    let said = outcome.failed(&[wires::OSCILLATOR, samples::SAMPLES]);
    assert!(
        said.contains("does not say that it runs, and the"),
        "{said}"
    );
    assert!(outcome.named(State::NotChecked).contains(&wires::LOCK));
    let said = with("lock", |c| c.never_locks = true).failed(&[wires::LOCK, samples::HELD]);
    assert_eq!(said, "no lock at any frequency");
    let said = with("lock-part", |c| c.locks_below = Some(475e6)).failed(&[wires::LOCK]);
    assert!(
        said.starts_with("no lock at 480, 490, 500, 510 MHz; locked"),
        "{said}"
    );
}

/// What a good board may do, too, for all that the datasheet says.
#[test]
fn a_healthy_board_that_does_something_unusual_does_not_fail() {
    let said = with("quiet", |c| c.keeps_quiet = true).odd(&[wires::OSCILLATOR]);
    assert!(said.contains("but the synthesizer locks, which"), "{said}");
    let said = with("weak", |c| c.weak = true).odd(&[wires::SUPPLY]);
    assert!(said.contains("a low one"), "{said}");
    let outcome = with("late-lock", |c| c.locks_late = true);
    outcome.odd(&[]);
    let said = &outcome.says(wires::LOCK).measured;
    assert!(said.contains("14 times only at the second"), "{said}");
    // The amplifier behind the mixer raises the offset, too.
    let mut board = plain("offset", |_| {});
    board.air.offset_db = -80.0;
    let outcome = check(&mut board, &Options::default());
    outcome.odd(&[]);
    let values = &outcome.says(samples::DC).values;
    let value = values.iter().find(|(name, _)| name == "dc_i_at_gain_78");
    assert!(value.unwrap().1 > 0.7, "{values:?}");
}

#[test]
fn transmit_registers_are_tried_while_the_transmitter_is_off() {
    let outcome = with("tank", |c| c.stuck = Some(0x09));
    let said = outcome.failed(&[wires::TRANSMITTER]);
    assert_eq!(said, "0x09 holds 20 and not 15");
    let outcome = with("tx-frequency", |c| c.stuck = Some(0x05));
    let said = &outcome.says(wires::TRANSMITTER).measured;
    assert_eq!(said, "0x05 holds E3 and not 55");
    // The frequency counts from its last byte on, and may be read back only after that.
    with("used", |c| c.tells_used = true).odd(&[]);
    // An allowed channel is left there, and not what a reset leaves.
    let board = &mut plain("channel", |_| {});
    check(board, &Options::default()).odd(&[]);
    assert!((board.wires.chip().tx_hz() - 441.15e6).abs() < 16.0);
}

#[test]
fn a_lock_pin_that_does_not_follow_is_found() {
    let stuck = |name, level| {
        let mut board = plain(name, |_| {});
        board.lines.push("RADIO_PLL_LOCK_RX");
        board.lock_pin = level;
        check(&mut board, &Options::default())
    };
    let said = stuck("lock-pin", Some(false)).failed(&[wires::LOCK_PIN]);
    assert_eq!(
        said,
        "not as the register in 14 of 14 looks while it receives"
    );
    // While it receives, this one looks right. The datasheet does not say what it is in standby.
    let said = stuck("lock-pin-high", Some(true)).odd(&[wires::LOCK_PIN]);
    assert!(
        said.starts_with("not as the register in 0 of 14") && said.contains("high in standby, too"),
        "{said}"
    );
    let good = stuck("lock-pin-good", None);
    good.odd(&[]);
    let said = &good.says(wires::LOCK_PIN).measured;
    assert!(said.ends_with(", and low in standby"), "{said}");
}

#[test]
fn no_samples_and_a_chip_that_resets_itself_are_told_apart() {
    let said = hears("silent", |air| air.ends_at = Some(0)).failed(&[samples::SAMPLES]);
    assert!(
        said.contains("and the chip says that it receives"),
        "{said}"
    );
    let outcome = hears("brownout", |air| air.resets_at = Some(20));
    let said = outcome.failed(&[samples::PACE]);
    assert!(
        said.contains("it has reset itself: register 0x00 holds 01"),
        "{said}"
    );
    let outcome = hears("unlocks", |air| air.unlocks_at = Some(400));
    let said = outcome.failed(&[samples::HELD]);
    assert!(said.contains("lost its lock"), "{said}");
}

#[test]
fn a_wrong_rate_names_the_crystal() {
    let said = hears("rate", |air| air.rate = 144_000.0).failed(&[samples::PACE]);
    assert!(said.contains("as with a crystal of 36.86 MHz"), "{said}");
    let said = hears("unmeasured", |air| air.unmeasured = true).failed(&[samples::PACE]);
    assert_eq!(said, "not measured: the computer is too busy");
    // One look that came late says nothing about the board.
    let outcome = hears("late-look", |air| air.odd_rate = Some(1));
    outcome.odd(&[]);
    let said = &outcome.says(samples::PACE).measured;
    assert!(said.ends_with(", after 1 others"), "{said}");
}

#[test]
fn a_small_buffer_is_the_kernels_and_the_first_cause_of_gaps() {
    let mut board = plain("small", |_| {});
    board.grants = Some((4096, 512));
    let outcome = check(&mut board, &Options::default());
    outcome.odd(&[]);
    let buffer = outcome.says(samples::BUFFER);
    assert!(
        (buffer.measured).starts_with(
            "a buffer of 4096 samples, which is 33 ms, in periods of 512, which is 4 ms. That is"
        ),
        "{}",
        buffer.measured
    );
    assert_eq!(buffer.values[1], ("period".into(), 512.0));
    for (name, grants, small) in [
        ("small-gap", (4096, 512), true),
        ("large-gap", (12_500, 512), false),
    ] {
        let mut board = plain(name, |_| {});
        (board.grants, board.air.gap_at) = (Some(grants), Some(300));
        let outcome = check(&mut board, &options(&["--hours", "0.001"]));
        outcome.failed(&[samples::GAPS]);
        let first = outcome.says(samples::GAPS).causes[0];
        assert_eq!(
            first.contains("grants only a small buffer"),
            small,
            "{first}"
        );
        let buffer = &outcome.says(samples::BUFFER).measured;
        assert_eq!(buffer.contains("the kernel's limit"), small);
    }
    let mut board = plain("no-grant", |_| {});
    board.grants = None;
    let said = check(&mut board, &Options::default()).failed(&[samples::BUFFER]);
    assert_eq!(said, "Linux does not say");
}

#[test]
fn a_sound_card_that_counts_too_coarsely_or_not_is_found() {
    let said = hears("coarse", |air| air.counts_in = 4096).failed(&[samples::STEPS]);
    assert_eq!(said, "goes up by 4096 each time");
    let said = hears("uncounted", |air| air.counts_in = 0).failed(&[samples::STEPS]);
    assert_eq!(said, "Linux does not count");
}

#[test]
fn dead_channels_are_named() {
    let faults: [(&str, Bend, &str); 6] = [
        (
            "no-q",
            |_, z| Complex32::new(z.re, 0.0),
            "Q is dead: always 0",
        ),
        (
            "no-i",
            |_, z| Complex32::new(-1.0, z.im),
            "I is dead: always -1",
        ),
        ("no-iq", |_, _| Complex32::new(0.0, 0.0), "both are dead"),
        (
            "same",
            |_, z| Complex32::new(z.re, z.re),
            "I and Q are the same",
        ),
        (
            "weak-q",
            |_, z| Complex32::new(z.re, z.im * 0.03),
            "Q is 31 dB weaker",
        ),
        (
            "one-bit",
            |n, z| Complex32::new(z.re, (n % 2) as f32 * 1e-9),
            "Q is dead: only 2 different values",
        ),
    ];
    for (name, bend, text) in faults {
        let outcome = hears(name, |air| air.bend = bend);
        let said = outcome.failed(&[samples::CHANNELS]);
        assert!(said.contains(text), "{name}: {said}");
        assert!(outcome.named(State::NotChecked).contains(&samples::GAIN));
    }
}

#[test]
fn a_word_that_begins_one_bit_late_is_found() {
    // The lowest bit of the one before comes first.
    let late = |_, z: Complex32| {
        let late = |x: f32| {
            let word = (f64::from(x) * 2f64.powi(31)) as i32 as u32;
            let moved = word >> 1 | (word ^ word >> 7) << 31;
            (f64::from(moved as i32) / 2f64.powi(31)) as f32
        };
        Complex32::new(late(z.re), late(z.im))
    };
    for carrier in [true, false] {
        let mut board = plain(&format!("late-{carrier}"), |_| {});
        board.air.bend = late;
        let args: &[&str] = if carrier {
            &["--carrier", "441000000"]
        } else {
            &[]
        };
        board.air.carrier = carrier.then_some(CARRIER);
        check(&mut board, &options(args)).failed(&[samples::WORDS]);
    }
}

/// All values are doubled then, and the highest bit is gone.
#[test]
fn a_word_that_begins_one_bit_early_shows_only_with_a_strong_carrier() {
    let early = |_, z: Complex32| {
        let early = |x: f32| {
            let word = (f64::from(x) * 2f64.powi(31)) as i32;
            (f64::from(word << 1) / 2f64.powi(31)) as f32
        };
        Complex32::new(early(z.re), early(z.im))
    };
    let outcome = hears("early", |air| air.bend = early);
    outcome.failed(&[]);
    let position = outcome.says(samples::POSITION);
    assert_eq!(position.state, State::Compare, "{:#?}", outcome.lines);
    assert!(position.measured.contains("jump from one end"));
    // It never gets to the end of the scale.
    let outcome = hears("weak-carrier", |air| air.level_db = -95.0);
    outcome.odd(&[]);
    let position = outcome.says(samples::POSITION);
    assert_eq!(position.state, State::NotChecked);
    assert!(position.measured.ends_with("raise its level"));
}

#[test]
fn single_samples_that_do_not_fit_are_counted() {
    let outcome = hears("spikes", |air| {
        air.bend = |n, z| {
            if n % 20_000 == 7 {
                Complex32::new(z.re + 0.3, z.im)
            } else {
                z
            }
        };
    });
    let said = outcome.odd(&[samples::SPIKES]);
    let count: f64 = said.split(' ').next().unwrap().parse().unwrap();
    // Those looks have 0.6 million samples.
    assert!((15.0..=40.0).contains(&count), "{said}");
}

/// Then what is at the place of the image is noise.
#[test]
fn a_carrier_that_is_too_weak_says_nothing_about_the_image() {
    let outcome = hears("faint", |air| air.level_db = -128.0);
    outcome.failed(&[]);
    let image = outcome.says(samples::IMAGE);
    assert_eq!(image.state, State::NotChecked, "{:#?}", outcome.lines);
    assert!(image.measured.contains("raise its level"));
    // It was seen once, and then no more. With a strong one that is a fault.
    let outcome = hears("faint-fades", |air| {
        (air.level_db, air.fades) = (-128.0, true);
    });
    outcome.odd(&[]);
    assert_eq!(outcome.says(samples::ORDER).state, State::NotChecked);
    let said = hears("fades", |air| air.fades = true).failed(&[samples::ORDER]);
    assert_eq!(said, "the carrier went away");
    // Nor does it say anything about I and Q.
    let outcome = hears("faint-skewed", |air| {
        air.level_db = -128.0;
        air.bend = |_, z| Complex32::new(z.re, z.im + 0.0872 * z.re);
    });
    outcome.odd(&[samples::BALANCE]);
}

#[test]
fn i_and_q_that_have_changed_places_are_found() {
    for (name, bend) in [
        ("swapped", (|_, z| Complex32::new(z.im, z.re)) as Bend),
        ("mirrored", |_, z| z.conj()),
    ] {
        let outcome = hears(name, |air| air.bend = bend);
        let said = outcome.failed(&[samples::ORDER]);
        assert!(said.contains("they are swapped"), "{said}");
    }
}

#[test]
fn a_signal_that_is_too_strong_is_found() {
    let outcome = hears("clipped", |air| air.level_db = -10.0);
    let said = outcome.failed(&[samples::CLIPPING]);
    assert_eq!(said, "from a gain of 12 dB on");
    assert!(outcome.named(State::NotChecked).contains(&samples::GAIN));
    // Also if something limits it before the end of the scale.
    let outcome = hears("limited", |air| {
        air.level_db = -20.0;
        air.bend = |_, z| Complex32::new(z.re.clamp(-0.4, 0.4), z.im.clamp(-0.4, 0.4));
    });
    let failed = outcome.named(State::Failed);
    assert!(failed.contains(&samples::CLIPPING), "{failed:?}");
}

/// Whether many samples are cut off or only a few in a thousand.
#[test]
fn clipping_is_seen_early() {
    let clipped = |level: f64| {
        let mut rng = Rng(3);
        let mut part = || (rng.normal() * level).clamp(-1.0, 1.0) as f32;
        let iq: Vec<_> = (0..50_000)
            .map(|_| Complex32::new(part(), part()))
            .collect();
        Pair::new(&iq).clipped()
    };
    assert_eq!(
        [0.01, 0.2, 0.35, 2.0].map(clipped),
        [false, false, true, true]
    );
}

#[test]
fn offset_and_imbalance_are_found() {
    let outcome = hears("dc", |air| air.bend = |_, z| z + Complex32::new(0.0, 0.2));
    let said = outcome.odd(&[samples::DC]);
    assert!(said.contains("Q 19.7"), "{said}");
    // 1.5 dB, and then 5 degrees.
    let outcome = hears("weaker", |air| {
        air.bend = |_, z| Complex32::new(z.re, z.im * 0.84);
    });
    outcome.failed(&[samples::IMAGE, samples::BALANCE]);
    let outcome = hears("skewed", |air| {
        air.bend = |_, z| Complex32::new(z.re, z.im + 0.0872 * z.re);
    });
    let said = outcome.failed(&[samples::BALANCE]);
    assert!(said.contains("+5."), "{said}");
    // Without a carrier it is only unusual.
    let mut board = plain("skewed-noise", |_| {});
    board.air.bend = |_, z| Complex32::new(z.re, z.im + 0.0872 * z.re);
    let said = check(&mut board, &Options::default()).odd(&[samples::BALANCE]);
    assert!(said.ends_with(", from noise"), "{said}");
}

#[test]
fn a_gain_that_does_nothing_is_found() {
    let said = hears("lna", |air| air.lna_dead = true).odd(&[samples::GAIN]);
    assert!(
        said.contains("from a gain of 0 to 12 dB the carrier rises by"),
        "{said}"
    );
    let mut board = plain("no-noise", |_| {});
    // Something behind the amplifiers is all that is heard.
    board.air.bend = |n, _| {
        let mut rng = Rng(n);
        Complex32::new(rng.normal() as f32, rng.normal() as f32) * 1e-3
    };
    let said = check(&mut board, &Options::default()).odd(&[samples::GAIN]);
    assert!(
        said.contains("rises by") && said.contains("a signal generator and --carrier show"),
        "{said}"
    );
    // It rises by 6 dB, so something is heard.
    let mut board = plain("some-noise", |_| {});
    board.air.bend = |n, z| {
        let mut rng = Rng(n);
        z + Complex32::new(rng.normal() as f32, rng.normal() as f32) * 0.0176
    };
    let said = check(&mut board, &Options::default()).odd(&[samples::GAIN]);
    assert!(!said.contains("--carrier"), "{said}");
}

#[test]
fn a_carrier_that_is_missing_or_far_off_is_found() {
    let said = hears("no-carrier", |air| air.carrier = None).failed(&[samples::CARRIER]);
    assert_eq!(said, "none found");
    // 20 ppm, as with a poor crystal, or a poor generator.
    let outcome = hears("off", |air| air.carrier = Some(CARRIER * (1.0 + 20e-6)));
    let said = outcome.odd(&[samples::CARRIER]);
    assert!(said.contains("+20.0"), "{said}");
}

/// At both ends of the range, too, where it cannot be tuned lower.
#[test]
fn a_carrier_at_the_end_of_the_range_is_fine() {
    for hz in ["400020000", "510000000"] {
        let mut board = plain(hz, |_| {});
        board.air.carrier = Some(hz.parse().unwrap());
        check(&mut board, &options(&["--carrier", hz])).failed(&[]);
    }
}

#[test]
fn lost_samples_are_counted() {
    let said = hears("gap", |air| air.gap_at = Some(300)).failed(&[samples::GAPS]);
    assert!(said.starts_with("samples were lost 1 times in "), "{said}");
}

#[test]
fn what_a_guard_says_is_understood() {
    let hum = |n: usize| (0..200).map(|b| (b * n) as u8 | 0x80).collect::<Vec<u8>>();
    let mut spoiled = reports("ready", "none");
    spoiled[1][20] ^= 1;
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut board = plain("guard-spoiled", |_| {});
            board.serial = spoiled;
            let outcome = check(&mut board, &options(&["--guard", "/dev/ttyS1"]));
            let said = outcome.odd(&[guard::REPORTS]);
            assert!(said.contains("3 good ones of 4 lines"), "{said}");
        });
        for (name, serial, failed, text) in [
            ("guard-silent", vec![], guard::REPORTS, "nothing comes"),
            (
                "guard-noise",
                vec![hum(3), hum(7)],
                guard::REPORTS,
                "0 good ones",
            ),
            (
                "guard-refuses",
                reports("ready", "switch"),
                guard::READY,
                "ready; the board's transmit guard: transmitting is switched off on the board (switch)",
            ),
            (
                "guard-tripped",
                reports("trip", "supply"),
                guard::READY,
                "it has switched off; ",
            ),
            (
                "guard-reset",
                reports("reset", "none"),
                guard::READY,
                "it sees the radio in reset",
            ),
            (
                "guard-on",
                reports("on", "none"),
                guard::READY,
                "it says that the transmitter is on",
            ),
            (
                "guard-helper",
                reports_of("ready", "helper", "none helper=miss"),
                guard::READY,
                "ready; the board's transmit guard: the board's second sign of life is missing \
                 (helper); the board's second sign of life: miss",
            ),
            (
                "guard-cut",
                reports_of("reset", "supply", "none helper=idle supply=cut"),
                guard::READY,
                "the guard forbade it (supply=cut); the board's second sign of life: idle; the \
                 radio's supply, by the guard: cut",
            ),
            (
                "guard-off",
                reports_of("reset", "supply", "none supply=off"),
                guard::READY,
                "not as it should be (supply); the radio's supply, by the guard: off",
            ),
        ] {
            scope.spawn(move || {
                let mut board = plain(name, |_| {});
                board.serial = serial;
                let outcome = check(&mut board, &options(&["--guard", "/dev/ttyS1"]));
                let said = outcome.failed(&[failed]);
                assert!(said.contains(text), "{name}: {said}");
            });
        }
    });
}

#[test]
fn a_sign_of_life_that_is_shorted_and_a_transmitter_that_is_on_are_found() {
    let mut board = full("short");
    (board.life_shorted, board.tx_state) = (true, true);
    let outcome = check(&mut board, &all());
    let said = outcome.failed(&[guard::LIFE, guard::SILENT]);
    assert_eq!(said, "3 of 3 times not high, 0 of 3 times not low");
    let last = outcome.lines.last().unwrap();
    assert!(last.contains("SX1255_TX_STATE WAS HIGH"), "{last}");
    assert!(last.contains("look at: (1) PULL THE PLUG"), "{last}");
}

/// By itself the word is only shown. Without it, nothing is said about that.
#[test]
fn the_second_sign_of_life_of_a_board_is_shown() {
    for (name, beat, text) in [
        ("helper-none", "none", "ready"),
        (
            "helper-idle",
            "none helper=idle",
            "ready; the board's second sign of life: idle",
        ),
        (
            "helper-new",
            "none helper=moon",
            "ready; the board's second sign of life: a word that this program does not know",
        ),
        (
            "supply-on",
            "none helper=idle supply=on",
            "ready; the board's second sign of life: idle; the radio's supply, by the guard: on",
        ),
        (
            "supply-new",
            "none supply=moon",
            "ready; the radio's supply, by the guard: a word that this program does not know",
        ),
    ] {
        let mut board = plain(name, |_| {});
        board.serial = reports_of("ready", "none", beat);
        let outcome = check(&mut board, &options(&["--guard", "/dev/ttyS1"]));
        outcome.odd(&[]);
        assert_eq!(outcome.says(guard::READY).measured, text);
    }
}

/// Linux sees only its own end of the line.
#[test]
fn the_wire_of_the_sign_of_life_is_checked_only_by_the_guard() {
    for (name, before, beat, guard, state, why) in [
        ("wire", "none", "alive", true, State::Ok, "and did not"),
        (
            "wire-unseen",
            "none",
            "none",
            true,
            State::NotChecked,
            "NOTHING IS KNOWN of this wire, and it may be broken",
        ),
        (
            "wire-unasked",
            "none",
            "alive",
            false,
            State::NotChecked,
            "needs --guard",
        ),
        // It says so whatever the line does.
        (
            "wire-always",
            "alive",
            "alive",
            true,
            State::NotChecked,
            "before the line changed at all",
        ),
        (
            "wire-late",
            "",
            "alive",
            true,
            State::NotChecked,
            "sent no reports before",
        ),
    ] {
        let mut board = plain(name, |_| {});
        board.lines.push("SX1255_TX_KEEPALIVE");
        if !before.is_empty() {
            board.serial = reports_of("ready", "none", before);
        }
        board.serial_later = reports_of("ready", "none", beat);
        let args = ["--guard", "/dev/ttyS1"];
        let outcome = check(&mut board, &options(if guard { &args } else { &[] }));
        outcome.failed(if before.is_empty() {
            &[guard::REPORTS]
        } else {
            &[]
        });
        assert_eq!(outcome.says(guard::LIFE).state, State::Ok);
        let wire = outcome.says(guard::WIRE);
        assert_eq!(wire.state, state, "{name}");
        assert!(wire.measured.contains(why), "{name}: {}", wire.measured);
    }
}

fn silent(name: &str, change: impl FnOnce(&mut Pretended)) -> Outcome {
    let mut board = plain(name, |_| {});
    board.player = Player::For(60.0);
    change(&mut board);
    check(&mut board, &options(&["--play-silence"]))
}

#[test]
fn a_player_that_does_not_play_is_found() {
    let outcome = silent("no-player", |board| board.player = Player::Fails);
    let said = outcome.failed(&[silence::PLAYS]);
    assert!(said.contains("aplay ended by itself"), "{said}");
    assert!(outcome.named(State::NotChecked).contains(&silence::BEAT));
    // Then it is not tried.
    let outcome = silent("no-aplay", |board| {
        (board.programs, board.player) = (vec!["arecord"], Player::Never);
    });
    let said = outcome.failed(&[machine::PROGRAMS]);
    assert_eq!(said, "missing: aplay");
    let outcome = silent("no-sizes", |board| board.grants_player = None);
    let said = outcome.failed(&[silence::PLAYS]);
    assert!(said.contains("does not say how large the buffer"), "{said}");
    // It hangs in the middle.
    let outcome = silent("hangs", |board| board.player = Player::For(1.0));
    outcome.failed(&[silence::PLAYS]);
    let outcome = silent("no-clock", |board| board.air.ends_at = Some(0));
    outcome.failed(&[samples::SAMPLES]);
    assert!(outcome.named(State::NotChecked).contains(&silence::PLAYS));
}

/// It goes on in `a_healthy_board_gets_nothing_but_ok`.
#[test]
fn a_recording_that_starts_anew_may_stop_the_player() {
    let of = |outcome: &Outcome| {
        assert_eq!(
            outcome.named(State::Failed),
            [""; 0],
            "{:#?}",
            outcome.lines
        );
        let restart = outcome.says(silence::RESTART);
        (restart.state, restart.measured.clone())
    };
    let stalls = silent("stalls", |board| board.player = Player::For(3.2));
    let (state, said) = of(&stalls);
    assert_eq!(state, State::Compare);
    assert!(said.contains("the player STALLS"), "{said}");
    // The first is that of the samples, and the second that of the player.
    let error = silent("restart-error", |board| board.records = 2);
    let (state, said) = of(&error);
    assert_eq!(
        (state, said.as_str()),
        (State::Compare, "an ERROR: the recording: it is busy")
    );
}

/// It was this program that let it run dry, and not the kernel's driver. The pipes hold less than
/// 0.3 s, and the sound card another 131 ms. One that holds less runs dry by itself on a busy
/// computer.
#[test]
fn a_recorder_that_begins_slowly_does_not_stop_the_player() {
    let outcome = silent("slow-recorder", |board| {
        board.begins_after = Duration::from_millis(700);
    });
    assert_eq!(
        outcome.named(State::Failed),
        [""; 0],
        "{:#?}",
        outcome.lines
    );
    let restart = outcome.says(silence::RESTART);
    assert_eq!(restart.state, State::Ok, "{}", restart.measured);
}

/// The player is not to blame then.
#[test]
fn a_recording_that_fails_is_no_fault_of_the_player() {
    let player = [silence::PLAYS, silence::COUNTER, silence::BEAT];
    let of = |outcome: &Outcome| {
        let left = outcome.named(State::NotChecked);
        assert!(player.iter().all(|name| left.contains(name)), "{left:?}");
        outcome.failed(&[silence::RESTART])
    };
    let said = of(&silent("no-second", |board| board.records = 1));
    assert_eq!(said, "the recording failed: it is busy");
    let said = of(&silent("ends-later", |board| board.air.ends_later = true));
    assert_eq!(said, "the recording failed: arecord ended by itself");
}

#[test]
fn what_the_player_does_is_judged() {
    let began = Instant::now();
    let beats = |ms: &[u64]| {
        let at = |ms: u64| began + Duration::from_millis(ms);
        let changes: Vec<_> = ms.iter().copied().map(at).collect();
        silence::beats(began, &changes, at(500)).state
    };
    assert_eq!(beats(&[50, 150, 250, 350, 450]), State::Ok);
    assert_eq!(beats(&[50, 150, 250, 400]), State::Compare);
    assert_eq!(beats(&[50]), State::Failed);
    assert_eq!(beats(&[]), State::Failed);
    let short = silence::beats(began, &[], began + Duration::from_millis(90));
    assert_eq!(short.state, State::Failed);

    assert_eq!(silence::counter(vec![]).state, State::Failed);
    assert_eq!(silence::counter(vec![1024, 5]).state, State::Ok);

    let plays = |sizes, gaps, error: bool| {
        let error = error.then(|| io::Error::other("samples came too late"));
        silence::plays(sizes, gaps, error.map_or(Ok(()), Err)).state
    };
    let sizes = Some((16_384, 1024));
    assert_eq!(plays(sizes, 0, false), State::Ok);
    // The hotspot refuses to transmit from a larger one.
    assert_eq!(plays(Some((24_576, 1024)), 0, false), State::Ok);
    assert_eq!(plays(Some((24_577, 1024)), 0, false), State::Failed);
    assert_eq!(plays(sizes, 1, false), State::Failed);
    assert_eq!(plays(sizes, 0, true), State::Failed);
    assert_eq!(plays(None, 0, false), State::Failed);
}

/// `is_quiet` sees that nothing but zeros was played until then.
#[test]
fn a_panic_while_silence_is_played_leaves_it_off() {
    let mut board = plain("panic-silence", |_| {});
    board.player = Player::For(60.0);
    board.air.panics_later = true;
    let stop = board.stop.clone();
    let ended = catch_unwind(AssertUnwindSafe(|| {
        let mut report = Report::new(&|_| {}, &stop);
        run(&options(&["--play-silence"]), &mut board, &mut report)
    }));
    assert!(ended.is_err());
    assert!(fs::metadata(board.played()).unwrap().len() > 0);
    is_quiet(&board);
    assert_eq!(board.wires.register(0), 0);
}

/// It fails while it is high. `is_quiet` sees that it does not stay so.
#[test]
fn a_sign_of_life_that_fails_is_left_low() {
    let mut board = plain("life-fails", |_| {});
    board.lines.push("SX1255_TX_KEEPALIVE");
    board.life_fails = true;
    let said = check(&mut board, &Options::default()).failed(&[guard::LIFE]);
    assert_eq!(said, "the line fails");
}

#[test]
fn what_linux_does_not_show_is_named() {
    let mut board = plain("system", |_| {});
    fs::remove_file(board.root.join("dev/spidev0.0")).unwrap();
    fs::remove_file(board.root.join("dev/snd/pcmC2D1p")).unwrap();
    fs::remove_file(board.root.join("proc/asound/card2/pcm0c/sub0/hw_params")).unwrap();
    board.lines.clear();
    board.closed = Some(Closed::Missing("/dev/spidev0.0: No such file".into()));
    // Nothing can be written to it, so only the reset pin helps, see `real.rs`.
    board.wires.chip().power_up();
    let outcome = check(&mut board, &Options::default());
    let names = [
        "board",
        machine::SPI_DEVICE,
        machine::LINES,
        machine::CARD,
        machine::COUNTS,
    ];
    outcome.failed(&names);
    assert!(
        outcome
            .lines
            .iter()
            .any(|l| l.contains("CONFIG_SND_VERBOSE_PROCFS"))
    );
    let mut board = plain("no-card", |_| {});
    fs::remove_file(board.root.join("proc/asound/SX1255")).unwrap();
    board.records = 0;
    check(&mut board, &Options::default()).failed(&[machine::CARD, samples::SAMPLES]);
}

#[test]
fn a_board_that_another_program_has_is_left_alone() {
    let mut board = plain("busy", |_| {});
    board.closed = Some(Closed::Busy("SX1255_RESET: Device or resource busy".into()));
    let stop = board.stop.clone();
    let mut report = Report::new(&|_| {}, &stop);
    let why = run(&Options::default(), &mut board, &mut report).unwrap_err();
    assert!(why.contains("another program has the board"), "{why}");
    assert_eq!(board.wires.chip().accesses, 0);
}

#[test]
fn the_speed_of_the_processor_is_judged() {
    for (share, wrong, word, state) in [
        (0.05, false, "enough: ", State::Ok),
        (0.3, false, "tight: ", State::Ok),
        (0.5, false, "too slow, if", State::Compare),
        (1.1, false, "too slow, if", State::Failed),
        (0.05, true, "did not decode", State::Failed),
    ] {
        let check = machine::judged(share, Duration::from_millis(3), wrong, "");
        assert!(check.measured.contains(word), "{}", check.measured);
        assert_eq!(check.state, state);
    }
}

/// Nothing else in the program has the wires.
#[test]
fn the_wires_take_nothing_that_transmits() {
    let wires = Wires::new(|_| {});
    let mut quiet = Quiet::new(Strict(wires.clone(), Pin::Resets));
    assert!(quiet.off);
    assert_eq!(wires.register(0), 1);
    assert_eq!(wires.register(8), 0);
    // 441.15 MHz, and not the 385.778 of a reset.
    assert_eq!([4, 5, 6].map(|n| wires.register(n)), [0xDC, 0x93, 0x33]);
    for (address, values) in [
        (0x00, &[0x0F][..]),
        (0x00, &[0x08]),
        (0x00, &[0x04, 0x00]),
        (0x7F, &[0x00, 0x08]),
        (0x08, &[0x01]),
        (0x07, &[0x00, 0x3F]),
        (0x80, &[0x01]),
    ] {
        let why = quiet.write(address, values).unwrap_err().to_string();
        assert_eq!(why, "this program never transmits");
    }
    quiet.write(0x00, &[0x03]).unwrap();
    drop(quiet);
    assert_eq!(wires.register(0), 0);
    assert!(!wires.chip().in_reset);
}

/// Whatever the wires do, and whenever they fail, `Strict` and `is_quiet` see that nothing is
/// transmitted, and nothing panics.
#[test]
fn wires_that_fail_or_say_anything_never_switch_it_on() {
    let run = |name: &str, fault: &dyn Fn(&mut Chip)| {
        let mut board = plain(name, fault);
        // This is not about the samples.
        board.air.ends_at = Some(0);
        let outcome = check(&mut board, &Options::default());
        assert_eq!(outcome.code, 1, "{name}");
        assert!(
            outcome.named(State::Failed).contains(&guard::SILENT),
            "{name}"
        );
    };
    for after in [0, 1, 2, 3, 4, 20, 25, 60, 4000, 8500, 8520, 8600, 9000] {
        run(&format!("fails-{after}"), &|c| c.fails_after = Some(after));
    }
    run("random", &|c| {
        c.spoils = Some(|n, _| Rng(n.into()).next_u64() as u8)
    });
}

#[test]
fn a_panic_leaves_it_off() {
    for block in [0, 40, 300] {
        let mut board = plain(&format!("panic-{block}"), |_| {});
        board.air.panics_at = Some(block);
        let stop = board.stop.clone();
        let ended = catch_unwind(AssertUnwindSafe(|| {
            let mut report = Report::new(&|_| {}, &stop);
            run(&Options::default(), &mut board, &mut report)
        }));
        assert!(ended.is_err());
        is_quiet(&board);
        assert_eq!(board.wires.register(0), 0);
    }
}

#[test]
fn ctrl_c_ends_it_early_and_leaves_it_off() {
    for block in [0, 100, 300, 600] {
        let mut board = plain(&format!("stop-{block}"), |_| {});
        board.air.stops_at = Some(block);
        let options = options(&["--hours", "700"]);
        let outcome = check(&mut board, &options);
        assert_eq!(
            outcome.named(State::Failed),
            [""; 0],
            "{:#?}",
            outcome.lines
        );
        assert_eq!(outcome.code, 2);
        assert!(board.blocks.load(Relaxed) < block + 70, "it goes on");
        assert_eq!(board.wires.register(0), 0);
        assert_eq!(outcome.checks.last().unwrap().name, guard::SILENT);
        assert_eq!(outcome.checks.last().unwrap().state, State::Ok);
        assert_eq!(outcome.json["stopped"], true);
    }
}

/// 36 s of samples, which take no time here.
#[test]
fn a_soak_reports_every_event() {
    let soak = |name: &str, fault: &dyn Fn(&mut Air)| {
        let mut board = plain(name, |_| {});
        fault(&mut board.air);
        check(&mut board, &options(&["--hours", "0.01"]))
    };
    let healthy = soak("soak", &|_| {});
    healthy.failed(&[]);
    let gap = soak("soak-gap", &|air| air.gap_at = Some(1200));
    let said = gap.failed(&[samples::SOAK]);
    assert!(said.contains("1 gaps, 0 times trouble"), "{said}");
    assert!(gap.lines.iter().any(|l| l.ends_with(" samples were lost")));
    // One measurement that does not fit may be a look that came late.
    let late = soak("soak-late", &|air| air.odd_rate = Some(2));
    let said = late.odd(&[samples::SOAK]);
    assert!(said.contains("in a row, and 1 times only once"), "{said}");
    let wrong = soak("soak-rate", &|air| air.rate = 144_000.0);
    wrong.failed(&[samples::PACE, samples::SOAK]);
    let lock = soak("soak-lock", &|air| air.unlocks_at = Some(1200));
    let said = lock.failed(&[samples::SOAK]);
    assert!(said.contains(" times trouble with the chip"), "{said}");
    let told = |l: &String| l.ends_with(" the receiver's oscillator lost its lock");
    assert!(lock.lines.iter().any(told));
    let dip = soak("soak-dip", &|air| air.resets_at = Some(1200));
    let said = dip.failed(&[samples::SOAK]);
    // It goes on after that.
    assert!(
        said.contains("0.01 hours: 0 gaps, 0 times trouble with the chip, 1 times no"),
        "{said}"
    );
}

#[test]
fn the_log_has_a_line_for_each_run() {
    let mut board = plain("log", |c| c.pin_dead = true);
    let label = "no. 7 \"blue\"\n";
    let outcome = check(&mut board, &options(&["--label", label]));
    assert_eq!(outcome.json["label"], label);
    assert_eq!(outcome.json["failed"], 1);
    assert_eq!(outcome.json["unix_time"], 1_800_000_000);
    let checks = outcome.json["checks"].as_array().unwrap();
    assert_eq!(checks.len(), outcome.checks.len());
    let reset = checks.iter().find(|c| c["name"] == wires::RESET).unwrap();
    assert_eq!(reset["state"], "FAILED");
    assert!(reset["look_at"].as_array().unwrap().len() > 1);
    let level = checks.iter().find(|c| c["name"] == samples::LEVEL).unwrap();
    assert!(level["values"]["level_db_at_gain_78"].is_f64());
    assert_eq!(level["state"], "note");
    let rate = checks.iter().find(|c| c["name"] == samples::PACE).unwrap();
    assert_eq!(rate["look_at"].as_array().unwrap().len(), 0);
    assert_eq!(outcome.json["to_compare"], 0);

    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("boards.jsonl");
    let _ = fs::remove_file(&path);
    let path = path.to_str().unwrap();
    log(path, "{\"a\":1}").unwrap();
    log(path, "{\"b\":2}").unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "{\"a\":1}\n{\"b\":2}\n");
}

#[test]
fn the_summary_begins_with_the_first_fault() {
    let stop = AtomicBool::new(false);
    let mut report = Report::new(&|_| {}, &stop);
    report.add(Check::new("a", true, String::new(), ""));
    let first = "1 ok, 0 FAILED, 0 to compare, 0 not checked";
    assert_eq!(report.summary(), first);
    assert!(report.add(Check::guess("d", false, String::new(), "")));
    let said = report.summary();
    assert!(said.ends_with("no failure: d"), "{said}");
    assert_eq!(exit_code(&report), 0);
    report.add(Check::failed("b", String::new(), ""));
    report.add(Check::not_checked("c", "b"));
    assert!(
        report
            .summary()
            .contains("1 ok, 1 FAILED, 1 to compare, 1 not checked: b. Begin with the first, `b`")
    );
}

#[test]
fn the_command_line_is_checked() {
    for bad in [
        &["--carrier"][..],
        &["--carrier", "441.15"],
        &["--carrier", "NaN"],
        &["--carrier", "600000000"],
        &["--hours", "0"],
        &["--hours", "inf"],
        &["--hours", "1000"],
        &["--transmit", "1"],
        &["--play-silence", "1"],
        &["7"],
    ] {
        assert!(Options::parse(bad).is_err(), "{bad:?}");
    }
    assert!(!options(&[]).play_silence && all().play_silence);
    let good = options(&["--hours", "12", "--json", "a", "--label", "b"]);
    assert_eq!((good.hours, good.json.as_deref()), (Some(12.0), Some("a")));
}

/// Nothing in it knows how to transmit, and only one file has the player, which gets zeros.
#[test]
fn the_program_has_no_way_to_transmit_or_to_play_anything_but_zeros() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/board_check");
    let mut files = 0;
    for file in fs::read_dir(folder).unwrap() {
        let path = file.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        for word in [".transmit(", "Sx1255<", "TX_DRIVER", "to_program"] {
            assert!(!text.contains(word), "{word}");
        }
        match path.file_name().unwrap().to_str().unwrap() {
            "silence.rs" => {
                assert_eq!(text.matches("write(").count(), 1);
                assert!(text.contains("self.0.write(&[Complex32::default(); BLOCK], tend)"));
            }
            "real.rs" => {
                assert!(text.contains("Playback::start().map(Silence::new)"));
                assert_eq!(text.matches("Playback").count(), 2);
            }
            _ => assert!(!text.contains("Playback"), "{}", path.display()),
        }
        files += 1;
    }
    assert!(files >= 10);
}

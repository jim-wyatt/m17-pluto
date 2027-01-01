//! The bench tool `signal_tx` with the pretended board: what it demands, what it sends, and
//! how it ends. The spectrum is measured here with nothing of what makes the signal.

use super::*;
use crate::{
    bert_tx,
    signal_tx::{self, Board, Stop, TONE_HZ, pause, send},
};
use m17_radio::file::{self, Format};
use std::{
    cell::RefCell,
    f64::consts::TAU,
    panic::{AssertUnwindSafe, catch_unwind},
};

const LOAD: [&str; 2] = ["--transmit", "dummy-load"];

#[derive(Debug)]
struct Ran {
    result: Result<(), String>,
    said: String,
    on_air: Duration,
}

impl Ran {
    fn error(self) -> String {
        self.result.unwrap_err()
    }
}

/// A file of its own, gone after the test.
struct Temporary(String);

impl Temporary {
    fn new(text: &str) -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, SeqCst);
        let path = std::env::temp_dir().join(format!("m17-signal-{}-{number}", std::process::id()));
        fs::write(&path, text).unwrap();
        Temporary(path.to_str().unwrap().into())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// `open` is never the tool's own: a test on a Raspberry Pi with a board would transmit.
fn run_with(
    args: &[&str],
    stop: &Stop,
    open: impl FnOnce(&Permit, &Config) -> Result<Board, String>,
) -> Ran {
    let (said, mut on_air) = (RefCell::new(String::new()), Duration::ZERO);
    let say = |line: String| *said.borrow_mut() += &(line + "\n");
    let result = signal_tx::run(args, stop, say, &mut on_air, open);
    let said = said.into_inner();
    Ran {
        result,
        said,
        on_air,
    }
}

fn no_board(_: &Permit, _: &Config) -> Result<Board, String> {
    Err("it looks for a board".into())
}

impl Bench {
    /// The configuration that this was made of.
    fn file(&self) -> Temporary {
        let port = &self.config.radio.guard_port;
        let text = config("sx1255:", "441.150", true);
        Temporary::new(&text.replace("ppm", &format!("guard_port = \"{port}\"\nppm")))
    }

    fn board(&self, sink: BoardSink<Fake>) -> Board {
        Board {
            sink: Box::new(sink),
            source: self.source(),
            guard: self.shared.guard.clone(),
        }
    }

    fn run(&self, seconds: &str, signal: &str, stop: &Stop) -> Ran {
        let file = self.file();
        let args = [&*file.0, seconds, signal, LOAD[0], LOAD[1]];
        run_with(&args, stop, |_, _| Ok(self.board(self.slow_sink(1e9))))
    }

    /// What was played, as a part of all that the chip can take.
    fn iq(&self) -> Vec<Complex32> {
        let mut iq = Vec::new();
        unpack(&fs::read(&self.played).unwrap(), &mut iq);
        iq
    }
}

fn config(uri: &str, mhz: &str, enabled: bool) -> String {
    format!(
        "callsign = \"W1AW\"\n[radio]\nuri = \"{uri}\"\nfrequency_mhz = {mhz}\nppm = 2.5\n\
         [transmit]\nenabled = {enabled}"
    )
}

/// How strong the signal is at this frequency alone, in dB below an amplitude of 1. The window
/// is that of Blackman and Harris: 4 Hz from a line it is 90 dB down, for a second of samples.
fn level(iq: &[Complex32], rate: f64, hz: f64) -> f64 {
    let (mut re, mut im, mut sum) = (0.0, 0.0, 0.0);
    for (n, z) in iq.iter().enumerate() {
        let x = TAU * n as f64 / iq.len() as f64;
        let window =
            0.35875 - 0.48829 * x.cos() + 0.14128 * (2.0 * x).cos() - 0.01168 * (3.0 * x).cos();
        let (sin, cos) = (TAU * (hz * n as f64 / rate).fract()).sin_cos();
        re += window * (f64::from(z.re) * cos + f64::from(z.im) * sin);
        im += window * (f64::from(z.im) * cos - f64::from(z.re) * sin);
        sum += window;
    }
    20.0 * (re.hypot(im) / sum).log10()
}

/// The strongest line within 5 Hz of `hz`, to 0.01 Hz: where, and how strong.
fn line(iq: &[Complex32], rate: f64, hz: f64) -> (f64, f64) {
    let strongest = |hz: f64, step: f64| {
        let near = (-20..=20).map(|n| hz + f64::from(n) * step);
        near.map(|hz| (hz, level(iq, rate, hz)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
    };
    strongest(strongest(hz, 0.25).0, 0.0125)
}

/// `iq` is a whole transmission of `amplitude`, with silence before and after it.
fn assert_signal(iq: &[Complex32], rate: u32, signal: &str, seconds: f64, amplitude: f32) {
    let on = |z: &Complex32| z.norm() > 1e-4;
    let (first, last) = (iq.iter().position(on), iq.iter().rposition(on));
    let iq = &iq[first.unwrap()..=last.unwrap()];
    let rate = f64::from(rate);
    // The modulator's filters run out for 2.5 ms.
    let length = iq.len() as f64 / rate - seconds;
    assert!((0.0..0.003).contains(&length), "{length} s more");
    // It rises and falls in 2 ms, without an edge, and never goes above that.
    let ms = rate as usize / 1000;
    for at in [ms, iq.len() - ms] {
        let half = iq[at].norm() / amplitude;
        assert!((0.4..0.6).contains(&half), "{half}");
    }
    let step = iq.windows(2).map(|w| (w[1].norm() - w[0].norm()).abs());
    assert!(step.fold(0.0, f32::max) < amplitude / ms as f32);
    let most = iq.iter().map(|z| z.norm()).fold(0.0, f32::max);
    assert!((0.999..1.001).contains(&(most / amplitude)), "{most}");

    let iq = &iq[iq.len() / 4..][..rate as usize];
    let full = 20.0 * f64::from(amplitude).log10();
    let at = |hz| level(iq, rate, hz) - full;
    let wanted = match signal {
        "carrier" => 0.0,
        _ => f64::from(TONE_HZ),
    };
    let (hz, _) = line(iq, rate, wanted);
    assert!((hz - wanted).abs() < 2.0, "{signal} at {hz} Hz");
    assert!(at(hz).abs() < 0.01, "{signal}: {} dB", at(hz));
    if signal == "tone" {
        // An SX1255 that shows something here has added it.
        for other in [0.0, -hz, -3.0 * hz, 3.0 * hz, 2.0 * hz] {
            assert!(at(other) < -100.0, "{} dB at {other} Hz", at(other));
        }
        assert!(3.0 * hz < 6250.0);
        for other in [-9600.0, -4800.0, 4800.0, 9600.0].map(|symbols| hz + symbols) {
            assert!(at(other) < -70.0, "{} dB at {other} Hz", at(other));
            // Not to be taken for the image, or the leakage.
            assert!((other + hz).abs() > 1000.0 && other.abs() > 1000.0);
        }
    }
    // Whatever there is at all other frequencies together.
    let turn = |(n, z): (usize, &Complex32)| {
        let (sin, cos) = (TAU * (hz * n as f64 / rate).fract()).sin_cos();
        let (re, im) = (f64::from(z.re), f64::from(z.im));
        [re * cos + im * sin, im * cos - re * sin]
    };
    let turned: Vec<_> = iq.iter().enumerate().map(turn).collect();
    let rest = turned.chunks(ms * 40).map(|part| {
        let mean = [0, 1].map(|i| part.iter().map(|z| z[i]).sum::<f64>() / part.len() as f64);
        let off = part
            .iter()
            .map(|z| (z[0] - mean[0]).powi(2) + (z[1] - mean[1]).powi(2));
        off.sum::<f64>() / part.len() as f64
    });
    let rest = 10.0 * rest.fold(0.0, f64::max).log10() - full;
    assert!(rest < -60.0, "{signal}: {rest} dB beside the line");
}

#[test]
fn each_signal_reaches_an_sx1255_as_it_should_be() {
    thread::scope(|scope| {
        for signal in ["carrier", "tone"] {
            scope.spawn(move || {
                let bench = Bench::new();
                let stop = Stop::default();
                let ran = bench.run("3", signal, &stop);
                assert_eq!(ran.result, Ok(()), "{}", ran.said);
                let end = "sent 3.0 s; the transmitter is off\n";
                assert!(ran.said.ends_with(end), "{}", ran.said);
                assert!(ran.said.contains("about 11 s") && !stop.unsure());
                assert!((3.0..6.0).contains(&ran.on_air.as_secs_f64()));
                assert_signal(&bench.iq(), 125_000, signal, 3.0, 0.7);
                // On the channel, and all the time with the power of the configuration.
                let aired = bench.fake.chip().aired.clone();
                let word = aired[0].0;
                assert!(aired.iter().all(|a| a.0 == word));
                let hz = f64::from(word) * 32e6 / 1_048_576.0;
                assert!((hz - 441.15e6 - 1102.9).abs() < 15.3, "{hz}");
                let (count, pause) = bench.assert_alive();
                assert_eq!(count, 1);
                // Other tests are stricter. This one takes too long to try it again when
                // the computer is busy.
                assert!(pause < 250 * MS, "{pause:?} without a sign of life");
            });
        }
    });
}

#[test]
fn a_file_has_the_same_signals_as_an_sx1255_gets() {
    let config = Temporary::new(&config("sx1255:", "441.150", true));
    let write = |signal| {
        let file = Temporary::new("");
        let args = [&*config.0, "2", signal, "--transmit", "--tx-iq", &file.0];
        let ran = run_with(&args, &Stop::default(), no_board);
        assert_eq!(ran.result, Ok(()));
        assert!(ran.said.contains("not to a radio") && ran.said.ends_with(" s\n"));
        assert_eq!(ran.on_air, Duration::ZERO);
        fs::read(&file.0).unwrap()
    };
    for signal in ["carrier", "tone"] {
        let iq = file::read(&mut &write(signal)[..], Format::Cs16, usize::MAX / 8).unwrap();
        assert_signal(&iq, 384_000, signal, 2.0, 1.0);
    }
    // The other tool's is compared with vectors that are not ours.
    let file = Temporary::new("");
    let args = [&*config.0, "2", "--transmit", "--tx-iq", &file.0];
    let (say, mut on_air) = (|_: String| {}, Duration::ZERO);
    bert_tx::run(&args, &bert_tx::Stop::default(), say, &mut on_air).unwrap();
    assert!(write("m17") == fs::read(&file.0).unwrap());
}

#[test]
fn an_sx1255_gets_a_signal_only_when_everything_is_said() {
    let good = Temporary::new(&config("sx1255:", "441.150", true));
    let off = Temporary::new(&config("sx1255:", "441.150", false));
    let calling = Temporary::new(&config("sx1255:", "441.000", true));
    let between = Temporary::new(&config("sx1255:", "441.155", true));
    let pluto = Temporary::new(&config("ip:192.168.2.1", "441.150", true));
    let file = Temporary::new("as it was");
    let to_file = ["--transmit", "--tx-iq", &*file.0];
    let looks = "it looks for a board";
    for (config, seconds, signal, options, says) in [
        (&good, "1", "carrier", &LOAD[..], looks),
        (&good, "179", "tone", &LOAD, looks),
        (&good, "1", "m17", &LOAD, looks),
        (&good, "1", "tone", &["--transmit"], "only for a dummy load"),
        (&good, "1", "tone", &[], "also needs --transmit"),
        (&good, "1", "tone", &["dummy-load"], "usage"),
        (&good, "1", "tone", &["--transmit", "antenna"], "usage"),
        (
            &good,
            "1",
            "tone",
            &["--transmit", "dummy-load", "x"],
            "usage",
        ),
        (&good, "1", "tone", &["--tx-iq", &file.0], "usage"),
        (&good, "1", "noise", &LOAD, "usage"),
        (&good, "1", "", &LOAD, "usage"),
        (&good, "0", "tone", &LOAD, "from 1 to 179"),
        (&good, "180", "tone", &LOAD, "from 1 to 179"),
        (&good, "-1", "tone", &LOAD, "from 1 to 179"),
        (&off, "1", "tone", &LOAD, "transmit.enabled is not set"),
        (&off, "1", "tone", &to_file, "transmit.enabled is not set"),
        (&calling, "1", "tone", &LOAD, "not allowed"),
        (&calling, "1", "tone", &to_file, "not allowed"),
        (&between, "1", "tone", &LOAD, "not allowed"),
        (&pluto, "1", "tone", &LOAD, "for an SX1255 only"),
        (&pluto, "1", "tone", &to_file, "for an SX1255 only"),
    ] {
        let args = [&[&*config.0, seconds, signal], options].concat();
        let ran = run_with(&args, &Stop::default(), no_board);
        assert_eq!(ran.on_air, Duration::ZERO);
        let error = ran.error();
        assert!(error.contains(says), "{args:?}: {error}");
        assert_eq!(error.contains(looks), says == looks, "{args:?}: {error}");
    }
    let ran = run_with(&[&good.0, "1"], &Stop::default(), no_board);
    assert!(ran.error().contains("usage"));
    assert_eq!(fs::read(&file.0).unwrap(), b"as it was");
}

/// It ends at once, and says what to look at.
#[test]
fn a_radio_that_fails_ends_a_signal_of_an_sx1255() {
    let bench = Bench::new();
    let file = bench.file();
    let args = [&*file.0, "1", "carrier", LOAD[0], LOAD[1]];
    let ran = run_with(&args, &Stop::default(), |_, _| {
        let source = Source::spawn(|send, _| {
            let _ = send.send(Heard::Failed("arecord: no such device".into()));
        });
        Ok(Board {
            source,
            ..bench.board(bench.slow_sink(1e9))
        })
    });
    assert_eq!(ran.on_air, Duration::ZERO);
    let error = ran.error();
    let says = "the radio failed: arecord: no such device; try `ls /dev/spidev0.0`";
    assert!(error.starts_with(says), "{error}");
    assert_eq!(bench.aired(), 0);
    bench.assert_off();
}

/// Everything that the hotspot refuses, this does, too, and says why.
#[test]
fn what_keeps_an_sx1255_off_keeps_a_signal_off() {
    let refused = |bench: &Bench, seconds, sink: BoardSink<Fake>, why: &str| {
        let file = bench.file();
        let args = [&*file.0, seconds, "tone", LOAD[0], LOAD[1]];
        let ran = run_with(&args, &Stop::default(), |_, _| Ok(bench.board(sink)));
        assert!(ran.result.is_err(), "{why}: {}", ran.said);
        let error = ran.error();
        assert!(error.contains(why), "{error}");
        assert_eq!(bench.aired(), 0, "{why}");
        bench.assert_off();
        bench.assert_low();
    };
    let guarded = |state: &str, why: &str, used: u32, reports: u32| {
        let (bench, guard) = super::guarded();
        thread::spawn({
            let what = format!("state={state} why={why}");
            // As many reports as it gives, one a second.
            move || {
                for _ in 0..reports {
                    report(&guard, Instant::now(), &what, used);
                    sleep(Duration::from_secs(1));
                }
            }
        });
        bench
    };
    let refused = &refused;
    thread::scope(|scope| {
        scope.spawn(|| {
            let bench = Bench::with(36_864_000, "");
            let why = "refused: the SX1255 sends about 144000 samples a second and not 125000";
            refused(&bench, "1", bench.slow_sink(1e9), why);
        });
        scope.spawn(|| {
            let bench = Bench::new();
            bench.watched.store(false, SeqCst);
            let why = "refused: the transmit watchdog is not running";
            refused(&bench, "1", bench.slow_sink(1e9), why);
        });
        scope.spawn(|| {
            let bench = Bench::with(32_000_000, GUARDED);
            let start: Start = Box::new(|| panic!("nothing is to be played"));
            let sink = bench.sink_with(start, Ok(None)).unwrap();
            let why = "refused: there is no pin named SX1255_TX_KEEPALIVE";
            refused(&bench, "1", sink, why);
        });
        scope.spawn(|| {
            // It has been silent for longer than 10 s when the rate is known.
            let bench = guarded("ready", "none", 0, 1);
            let why =
                "refused: nothing comes from the board's transmit guard on /dev/ttyS9 any more";
            refused(&bench, "1", bench.slow_sink(1e9), why);
        });
        scope.spawn(|| {
            let bench = guarded("ready", "none", 500, 60);
            let why = "has counted 500 s on the air lately, and 101 s more";
            refused(&bench, "101", bench.slow_sink(1e9), why);
        });
        for why in ["switch", "spi", "a-new-word"] {
            let guarded = &guarded;
            scope.spawn(move || {
                let bench = guarded("ready", why, 0, 60);
                let why = "refused: the board's transmit guard: ";
                refused(&bench, "1", bench.slow_sink(1e9), why);
            });
        }
        scope.spawn(|| {
            let bench = guarded("trip", "stuck", 0, 60);
            let start = Instant::now();
            refused(&bench, "1", bench.slow_sink(1e9), "has no supply");
            assert!(start.elapsed() < Duration::from_secs(5));
        });
        scope.spawn(|| {
            let bench = guarded("reset", "supply supply=cut", 0, 60);
            let start = Instant::now();
            refused(&bench, "1", bench.slow_sink(1e9), "(supply=cut)");
            assert!(start.elapsed() < Duration::from_secs(5));
        });
    });
}

/// Without a supply it does not answer, and the guard knows why.
#[test]
fn a_guard_says_why_there_is_no_sx1255_for_a_signal() {
    for (word, says) in [("off", "(supply)"), ("cut", "(supply=cut)")] {
        let (bench, guard) = super::guarded();
        let file = bench.file();
        let args = [&*file.0, "1", "carrier", LOAD[0], LOAD[1]];
        let ran = run_with(&args, &Stop::default(), |_, _| {
            let source = Source::spawn(move |send, _| {
                let _ = send.send(Heard::Failed("no SX1255 answers".into()));
                for _ in 0..3 {
                    sleep(200 * MS);
                    let what = format!("state=reset why=supply supply={word}");
                    say(&guard, Instant::now(), &what);
                }
            });
            Ok(Board {
                source,
                ..bench.board(bench.slow_sink(1e9))
            })
        });
        assert_eq!((ran.on_air, bench.aired()), (Duration::ZERO, 0));
        let error = ran.error();
        assert!(error.starts_with("the radio failed: no SX1255"), "{error}");
        assert!(error.contains(says), "{error}");
    }
}

#[test]
fn a_guard_that_cuts_the_supply_ends_a_signal_of_an_sx1255() {
    let (bench, guard) = super::guarded();
    let over = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut aired = None;
            while !over.load(SeqCst) {
                if bench.fake.chip().transmits() && aired.is_none() {
                    aired = Some(Instant::now());
                }
                let what = match aired {
                    None => "state=ready why=none supply=on",
                    Some(at) if at.elapsed() < 500 * MS => "state=on why=none supply=on",
                    Some(_) => "state=reset why=supply supply=cut",
                };
                say(&guard, Instant::now(), what);
                sleep(20 * MS);
            }
        });
        let ran = bench.run("60", "carrier", &Stop::default());
        over.store(true, SeqCst);
        assert!(ran.on_air < Duration::from_secs(10), "{:?}", ran.on_air);
        let error = ran.error();
        assert!(error.contains("(supply=cut)"), "{error}");
    });
    bench.assert_off();
    bench.assert_low();
}

#[test]
fn ctrl_c_ends_a_signal_of_an_sx1255() {
    // While it measures, and then while it transmits.
    let bench = Bench::new();
    let stop = Arc::new(Stop::default());
    let press = |stop: &Arc<Stop>, when: &(dyn Fn() -> bool + Sync)| {
        wait(when);
        let (text, end) = stop.press();
        assert!(text.unwrap().contains("wait until") && !end);
    };
    let connected = || bench.shared.chip().is_some();
    let start = Instant::now();
    thread::scope(|scope| {
        scope.spawn(|| press(&stop, &connected));
        let ran = bench.run("60", "carrier", &stop);
        assert_eq!((ran.result, ran.on_air), (Ok(()), Duration::ZERO));
        let end = "stopped before anything was sent; the transmitter is off\n";
        assert!(ran.said.ends_with(end), "{}", ran.said);
    });
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "it goes on measuring"
    );
    assert_eq!(bench.aired(), 0);
    bench.assert_off();

    let bench = Bench::new();
    let stop = Arc::new(Stop::default());
    let ran = thread::scope(|scope| {
        // 5 signs of life are 0.2 s.
        scope.spawn(|| press(&stop, &|| bench.changes().len() > 5));
        bench.run("60", "tone", &stop)
    });
    assert_eq!(ran.result, Ok(()));
    let sent = ran.said.rsplit("sent ").next().unwrap();
    let (sent, end) = sent.split_once(' ').unwrap();
    assert_eq!(end, "s; the transmitter is off\n");
    let sent: f64 = sent.parse().unwrap();
    assert!((0.1..10.0).contains(&sent), "{sent} s");
    let iq = bench.iq();
    assert!(
        iq.windows(2)
            .all(|w| (w[1].norm() - w[0].norm()).abs() < 0.7 / 125.0)
    );
    assert!(iq.last().unwrap().norm() < 1e-4);
    assert_eq!(bench.assert_alive().0, 1);
}

#[test]
fn a_panic_in_the_middle_of_a_signal_switches_an_sx1255_off() {
    let bench = Bench::new();
    let t = Transmitter::with_limit(Box::new(bench.alive(1e9)), Duration::from_secs(180));
    let sent = catch_unwind(AssertUnwindSafe(|| {
        let t = t;
        let pace = |n| {
            sleep(40 * MS);
            assert!(n < 12, "on purpose");
        };
        send(&t, &[2; 192 * 100], &Stop::default(), pace)
    }));
    assert!(sent.is_err() && bench.aired() > 0);
    bench.assert_alive();
    let iq = bench.iq();
    assert!(
        iq.windows(2)
            .all(|w| (w[1].norm() - w[0].norm()).abs() < 0.7 / 125.0)
    );
}

/// The report from before the check, which writes the registers, does not count.
#[test]
fn a_guard_that_is_content_after_the_check_lets_a_signal_of_an_sx1255_out() {
    let (bench, guard) = guarded();
    let fake = bench.fake.clone();
    let end = bench.end.clone();
    thread::spawn(move || {
        while !end.load(SeqCst) {
            // The filter of the transmitter is written by nothing but the check.
            let why = if fake.register(0x0B) == 5 {
                "none"
            } else {
                "spi"
            };
            say(&guard, Instant::now(), &format!("state=ready why={why}"));
            sleep(Duration::from_secs(1));
        }
    });
    let ran = bench.run("1", "tone", &Stop::default());
    assert_eq!(ran.result, Ok(()), "{}", ran.said);
    assert_eq!(bench.assert_alive().0, 1);
}

/// The tool takes no more than 179 s. If it did, the transmitter would still end it, by the
/// count of its samples: here they are taken faster than by any chip.
#[test]
fn no_signal_of_an_sx1255_is_longer_than_180_s() {
    let bench = Bench::new();
    // A byte for each ms, as nobody wants 200 MB here. The watchdog sees that it grows.
    let script = "exec python3 -c 'import sys\n\
             given = told = 0\n\
             with open(\"OUT\", \"ab\", 0) as out:\n    \
                 while data := sys.stdin.buffer.read1(65536):\n        \
                     given += len(data)\n        \
                     out.write(bytes(given // 1000 - told))\n        \
                     told = given // 1000\n\
             print(given // 8, file=open(\"OUT.count\", \"w\"))'";
    let sink = bench.ready(script);
    let permit = Permit::new(&bench.config, true).unwrap();
    let t = Transmitter::new(&permit, Box::new(sink));
    let ms = || fs::metadata(&bench.played).map_or(0, |m| m.len());
    let mut asked = 0;
    // Fewer are under way than the transmitter's queue holds.
    let pace = |n| {
        asked = n;
        wait(|| u64::from(n) * 40 <= ms() + 600 || !t.on_air());
    };
    let start = Instant::now();
    let error = send(&t, &[2; 192 * 25 * 200], &Stop::default(), pace).unwrap_err();
    assert!(
        start.elapsed() < Duration::from_secs(120),
        "too slow to tell"
    );
    assert_eq!(error, "TX: stopped: the time limit was reached");
    assert!(asked < 25 * 182, "{asked}");
    // The silence before it, one frame less than 180 s, as there has to be room for the
    // fall of 2 ms, that, and the silence at the end. The transmitter was on for all of it,
    // 180.1 s.
    let count = fs::read_to_string(bench.played.with_extension("count")).unwrap();
    assert_eq!(
        count.trim(),
        (16_384 + 4499 * 5000 + 250 + 1250).to_string()
    );
    bench.assert_off();
}

#[test]
fn there_is_a_pause_even_if_nobody_knows_whether_the_transmitter_is_off() {
    let paused = |stop: &Stop, on_air| {
        let start = Instant::now();
        pause(on_air, stop, |_| {});
        start.elapsed()
    };
    let (ms, long) = (Duration::from_millis(1), Duration::from_secs(3600));
    // It is sure, and Ctrl-C ended the transmission. The next one ends the pause.
    let stop = Stop::default();
    stop.press();
    assert!(paused(&stop, 400 * ms) >= 300 * ms);
    thread::scope(|scope| {
        let waits = scope.spawn(|| paused(&stop, long));
        sleep(100 * ms);
        assert!(!waits.is_finished());
        assert!(!stop.press().1);
        assert!(waits.join().unwrap() < Duration::from_secs(5));
    });
    // The last check of the watchdog failed.
    for pressed in [false, true] {
        let stop = Stop::default();
        stop.opens("it may be on");
        if pressed {
            stop.press();
        }
        assert_eq!(stop.ended(false), "; it may be on");
        let (said, start) = (RefCell::new(Vec::new()), Instant::now());
        pause(400 * ms, &stop, |line| said.borrow_mut().push(line));
        assert!(start.elapsed() >= 300 * ms);
        let said = said.into_inner();
        assert!(
            said[0].starts_with("it may be on; waiting 1 s, "),
            "{said:?}"
        );
        assert_eq!(said[1..], ["it may be on"]);
        // Ctrl-C ends the program at once, as a second one does.
        let (text, end) = stop.press();
        assert_eq!(text.unwrap(), "ended without waiting: it may be on");
        assert!(end);
        // The end of the program is what helps then.
        stop.hangs();
        assert!(paused(&stop, long) < Duration::from_secs(5));
    }
    assert!(paused(&Stop::default(), Duration::ZERO) < 300 * ms);
}

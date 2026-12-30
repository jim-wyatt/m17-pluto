//! Transmits with an SX1255.

use crate::{
    config::Config,
    source::board::Shared,
    transmitter::{Permit, Sink},
};
use m17_phy::{Complex32, IQ_RATE, resample::Resampler};
use m17_radio::{
    hat::{Playback, Wires},
    sx1255::{Bus, SAMPLE_RATE, Sx1255, TxSettings, WATCHDOG, WatchdogProof},
    watchdog::introduce,
};
use std::{
    io,
    thread::sleep,
    time::{Duration, Instant},
};

/// Silence at the end, 10 ms. It pushes the last samples through the resampler and the
/// chip.
const TAIL: usize = IQ_RATE as usize / 100;

/// How old the last proof of the watchdog may get while nothing is sent. The check for a new
/// one takes 0.5 to 0.8 s, with nothing on the air, and the receiver goes on.
const STALE: Duration = Duration::from_secs(4 * 60);

/// Borrows the chip from the source, which starts it anew when it fails.
pub struct BoardSink<B: Bus = Wires> {
    shared: Shared<B>,
    start: Start,
    settings: TxSettings,
    /// For the next transmission, or why there can be none.
    proof: Result<WatchdogProof, String>,
    /// When the watchdog was last seen to work, or not to.
    seen: Instant,
    stale: Duration,
    running: Option<(Playback, Resampler)>,
}

type Start = Box<dyn Fn() -> io::Result<Playback> + Send>;

impl BoardSink {
    /// Refuses to work without the watchdog. The source must not have the board yet.
    pub fn new(permit: &Permit, config: &Config, shared: Shared) -> Result<Self, String> {
        // The watchdog knows our samples by the name.
        introduce()
            .and_then(|()| Wires::open())
            .and_then(|wires| Self::with(permit, config, shared, wires, Box::new(Playback::start)))
            .map_err(|e| format!("{e}; {}", config.radio.advice()))
    }
}

impl<B: Bus + Send> BoardSink<B> {
    fn with(
        permit: &Permit,
        config: &Config,
        shared: Shared<B>,
        wires: B,
        start: Start,
    ) -> io::Result<Self> {
        let settings = TxSettings {
            channel_hz: permit.frequency_hz(),
            ppm: config.radio.ppm,
            gain_db: config.transmit.gain_db,
        };
        let mut chip = Some(Sx1255::new(wires)?);
        let proof = check_watchdog(&settings, |work| work(chip.as_mut()), &|| false)?;
        let proof = proof.ok_or_else(failed)?;
        Ok(BoardSink {
            shared,
            start,
            settings,
            proof: Ok(proof),
            seen: Instant::now(),
            stale: STALE,
            running: None,
        })
    }

    /// `None` if a transmission is `wanted` before there is an answer.
    fn look(&self, wanted: &dyn Fn() -> bool) -> io::Result<Option<WatchdogProof>> {
        let with = |work: &mut dyn FnMut(Option<&mut Sx1255<B>>)| work(self.shared.chip().as_mut());
        check_watchdog(&self.settings, with, wanted)
    }

    /// For the next transmission.
    fn renew(&mut self) {
        let proof = self.look(&|| false);
        let proof = proof.and_then(|proof| proof.ok_or_else(failed));
        self.proof = proof.map_err(|e| e.to_string());
        self.seen = Instant::now();
    }

    fn key(&mut self) -> io::Result<()> {
        if self.shared.chip().is_none() {
            return Err(away());
        }
        // It runs before the transmitter is on, so that the watchdog sees samples.
        let playback = (self.start)()?;
        let mut chip = self.shared.chip();
        let chip = chip.as_mut().ok_or_else(away)?;
        // The end of this transmission gives the next one.
        let used = Err("the last transmission failed".into());
        let proof = std::mem::replace(&mut self.proof, used).map_err(io::Error::other)?;
        chip.transmit(&self.settings, proof)?;
        self.running = Some((playback, Resampler::new(IQ_RATE as u32, SAMPLE_RATE)));
        Ok(())
    }

    /// All that waits, and then silence.
    fn finish(&mut self) -> io::Result<()> {
        self.write(&[Complex32::default(); TAIL])?;
        match self.running.take() {
            Some((playback, _)) => playback.finish(),
            None => Err(failed()),
        }
    }
}

impl<B: Bus + Send> Sink for BoardSink<B> {
    fn start(&mut self) -> io::Result<()> {
        if let Some(why) = self.refusal() {
            return Err(io::Error::other(why));
        }
        self.key()
    }

    fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
        let (playback, resampler) = self.running.as_mut().ok_or_else(failed)?;
        let mut resampled = Vec::new();
        resampler.process(iq, &mut resampled);
        playback.write(&resampled)?;
        // The source may have started it anew, or the watchdog has switched it off.
        self.shared.chip().as_mut().ok_or_else(away)?.on_air()
    }

    fn stop(&mut self) -> io::Result<()> {
        if self.running.is_none() {
            // What failed to start is off. If that used the proof up, there is a check.
            return Ok(());
        }
        let finished = self.finish();
        self.running = None;
        self.renew();
        if let Err(why) = &self.proof {
            return Err(io::Error::other(why.clone()));
        }
        finished
    }

    fn refusal(&self) -> Option<String> {
        self.proof.as_ref().err().cloned()
    }

    fn check(&mut self) {
        self.renew();
    }

    fn recheck(&mut self, wanted: &dyn Fn() -> bool) {
        if self.seen.elapsed() < self.stale {
            return;
        }
        self.proof = match self.look(wanted) {
            Ok(Some(proof)) => Ok(proof),
            // The last one still counts. The end of the transmission gives a new one.
            Ok(None) => return,
            Err(e) => Err(e.to_string()),
        };
        self.seen = Instant::now();
    }
}

/// See whether the watchdog works: leave it the oscillator to switch off, with nothing on
/// the air. `with` lends the chip, each time for a moment only, as the receiver needs it.
/// `None` if it was `wanted` for something else before the watchdog has acted.
fn check_watchdog<B: Bus>(
    settings: &TxSettings,
    mut with: impl FnMut(&mut dyn FnMut(Option<&mut Sx1255<B>>)),
    wanted: &dyn Fn() -> bool,
) -> io::Result<Option<WatchdogProof>> {
    let mut on_chip =
        |work: &mut dyn FnMut(&mut Sx1255<B>) -> io::Result<Option<WatchdogProof>>| {
            let mut result = Err(away());
            with(&mut |chip| {
                if let Some(chip) = chip {
                    result = work(chip);
                }
            });
            result
        };
    let left = on_chip(&mut |chip| chip.leave_to_watchdog(settings).map(|()| None));
    let deadline = Instant::now() + WATCHDOG;
    let proof = left.and_then(|_| {
        loop {
            if let Some(proof) = on_chip(&mut |chip| chip.watched())? {
                return Ok(Some(proof));
            }
            if wanted() {
                return Ok(None);
            }
            if Instant::now() > deadline {
                return Err(io::Error::other(
                    "the transmit watchdog is not running, see docs/configuration.md",
                ));
            }
            sleep(Duration::from_millis(50));
        }
    });
    let silenced = on_chip(&mut |chip| chip.silence().map(|()| None));
    proof.and_then(|proof| silenced.map(|_| proof))
}

fn away() -> io::Error {
    io::Error::other("the SX1255 is not there")
}

fn failed() -> io::Error {
    io::Error::other("the radio failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        air::Order,
        fake_sx1255::Wires as Fake,
        source::{Heard, Source, board::listen},
        transmitter::Transmitter,
    };
    use m17_phy::rx::{Event, Receiver};
    use m17_radio::{
        hat::Samples,
        sx1255::{Gain, Settings, unpack},
        watchdog::Watchdog,
    };
    use m17_sys::{Lsf, TYPE_VOICE_STREAM};
    use std::{
        fs,
        path::PathBuf,
        process::Command,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
        },
        thread,
    };

    /// A board with a chip that receives, a watchdog, and a file that takes what is played.
    struct Bench {
        fake: Fake,
        shared: Shared<Fake>,
        /// Whether the watchdog runs.
        watched: Arc<AtomicBool>,
        played: PathBuf,
        end: Arc<AtomicBool>,
    }

    impl Bench {
        fn new() -> Self {
            static NUMBER: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "m17-tx-{}-{}",
                std::process::id(),
                NUMBER.fetch_add(1, SeqCst)
            );
            let bench = Bench {
                fake: Fake::new(|_| {}),
                shared: Shared::default(),
                watched: Arc::new(AtomicBool::new(true)),
                played: std::env::temp_dir().join(name),
                end: Arc::default(),
            };
            let (mut wires, played) = (bench.fake.beside(), bench.played.clone());
            let (watched, end) = (bench.watched.clone(), bench.end.clone());
            thread::spawn(move || {
                let (mut watchdog, start) = (Watchdog::default(), Instant::now());
                while !end.load(SeqCst) {
                    let given = fs::metadata(&played).ok().map(|m| m.len());
                    if watched.load(SeqCst) {
                        watchdog.look(&mut wires, start.elapsed(), given);
                    }
                    sleep(Duration::from_millis(10));
                }
            });
            bench
        }

        /// `script` is a shell's, and stands in for `aplay`.
        fn sink(&self, script: &str) -> io::Result<BoardSink<Fake>> {
            let text = "callsign = \"W1AW\"\n[radio]\nuri = \"sx1255:\"\nppm = 2.5\n\
                        [transmit]\nenabled = true";
            let config = Config::parse(text).unwrap();
            let permit = Permit::new(&config, true).unwrap();
            let script = script.replace("OUT", &self.played.display().to_string());
            let start = move || {
                let mut program = Command::new("sh");
                Playback::to_program(program.args(["-c", &script]))
            };
            let (shared, wires) = (self.shared.clone(), self.fake.clone());
            BoardSink::with(&permit, &config, shared, wires, Box::new(start))
        }

        /// As the source does it.
        fn receive(&self) {
            let mut chip = Sx1255::new(self.fake.clone()).unwrap();
            let settings = Settings {
                channel_hz: 441.15e6,
                ppm: 0.0,
                gain: Gain::default(),
            };
            chip.receive(&settings).unwrap();
            *self.shared.chip() = Some(chip);
        }

        fn aired(&self) -> usize {
            self.fake.chip().aired.len()
        }

        fn assert_off(&self) {
            let chip = self.fake.chip();
            assert_eq!(chip.registers[0] & 0x0C, 0, "the transmitter is on");
            assert_eq!(chip.mistakes, [] as [String; 0]);
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.end.store(true, SeqCst);
            let _ = fs::remove_file(&self.played);
        }
    }

    const PLAY: &str = "exec cat >OUT";

    fn wait(done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline);
            sleep(Duration::from_millis(1));
        }
    }

    fn transmit(t: &Transmitter, orders: impl IntoIterator<Item = Order>) {
        t.send(Order::Key);
        for order in orders {
            t.send(order);
        }
        t.send(Order::Unkey);
        wait(|| !t.on_air());
    }

    #[test]
    fn a_board_without_a_watchdog_is_refused() {
        let bench = Bench::new();
        bench.watched.store(false, SeqCst);
        let error = bench.sink(PLAY).err().unwrap().to_string();
        assert!(error.contains("watchdog is not running"), "{error}");
        assert_eq!(bench.aired(), 0);
        bench.assert_off();
    }

    /// What reaches the sound card is an M17 transmission in the middle of the channel.
    #[test]
    fn an_sx1255_gets_what_is_to_be_sent() {
        let bench = Bench::new();
        let sink = bench.sink(PLAY).unwrap();
        assert_eq!(bench.aired(), 0, "the check was on the air");
        bench.receive();
        let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
        let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
        let mut orders = vec![
            Order::Symbols(m17_sys::preamble()),
            Order::Symbols(m17_sys::lsf_frame(&lsf)),
        ];
        for n in 0..6u16 {
            let last = if n == 5 { 0x8000 } else { 0 };
            let frame = m17_sys::stream_frame(&[n as u8; 16], &lsf, n as u8, n | last).unwrap();
            orders.push(Order::Symbols(frame));
        }
        orders.push(Order::Symbols(m17_sys::eot()));
        transmit(&t, orders);
        assert_eq!((t.note(), t.refused()), (None, false));
        bench.assert_off();
        // As far off as the board is, but for the chip's steps.
        let hz = f64::from(bench.fake.chip().aired.last().unwrap().0) * 32e6 / 1_048_576.0;
        assert!((hz - 441.15e6 - 1102.9).abs() < 15.3, "{hz}");
        bench.shared.chip().as_mut().unwrap().check().unwrap();

        let (mut iq, mut resampled) = (Vec::new(), Vec::new());
        unpack(&fs::read(&bench.played).unwrap(), &mut iq);
        // Silence first and last, and nothing too large.
        assert!(iq[..16_384].iter().all(|z| z.norm() == 0.0));
        assert!(iq[iq.len() - 500..].iter().all(|z| z.norm() < 1e-3));
        let most = iq.iter().map(|z| z.norm()).fold(0.0, f32::max);
        assert!((0.69..0.71).contains(&most), "{most}");
        Resampler::new(SAMPLE_RATE, IQ_RATE as u32).process(&iq, &mut resampled);
        let mut events = Vec::new();
        Receiver::default().process(&resampled, &mut events);
        let mut frames = 0;
        for event in &events {
            if let Event::Frame { frame, signal, .. } = event {
                assert_eq!(frame.payload, [frames; 16]);
                assert!(signal.offset_hz.abs() < 20.0, "{signal:?}");
                frames += 1;
            }
        }
        assert_eq!(frames, 6, "{events:?}");
    }

    #[test]
    fn an_sx1255_goes_on_receiving_meanwhile() {
        let bench = Bench::new();
        let mut sink = bench.sink(PLAY).unwrap();
        // There is no chip yet, and that uses nothing up.
        assert!(sink.start().is_err() && sink.stop().is_ok());
        assert_eq!(sink.refusal(), None);
        let (fake, shared) = (bench.fake.clone(), bench.shared.clone());
        let source = Source::spawn(move |send, switches| {
            let start =
                || Samples::from_program(Command::new("sh").args(["-c", "exec cat /dev/zero"]));
            let radio = Config::parse("callsign = \"W1AW\"").unwrap().radio;
            listen(fake, start, &radio, &shared, send, switches).unwrap();
        });
        let connected = source.events.recv().unwrap();
        assert!(matches!(connected, Heard::Connected(_)), "{connected:?}");
        for _ in 0..2 {
            sink.start().unwrap();
            sink.write(&[Complex32::new(0.0, 1.0); 15_360]).unwrap();
            assert!(bench.fake.chip().transmits());
            sink.stop().unwrap();
            bench.assert_off();
        }
        while let Ok(heard) = source.events.try_recv() {
            assert_eq!(heard, Heard::Alive);
        }
        // The source ends in the middle of a transmission.
        sink.start().unwrap();
        drop(source);
        bench.assert_off();
        assert!(sink.write(&[Complex32::default(); 15_360]).is_err());
        assert!(sink.stop().is_err() && sink.refusal().is_some());
    }

    #[test]
    fn without_a_watchdog_one_transmission_is_the_last_of_an_sx1255() {
        let bench = Bench::new();
        let sink = bench.sink(PLAY).unwrap();
        bench.receive();
        let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
        let preamble = || [Order::Symbols(m17_sys::preamble())];
        bench.watched.store(false, SeqCst);
        transmit(&t, preamble());
        assert!(t.refused());
        assert!(t.note().unwrap().contains("watchdog is not running"));
        let aired = bench.aired();
        assert!(aired > 0);
        transmit(&t, preamble());
        assert!(t.note().unwrap().contains("watchdog is not running"));
        assert_eq!(bench.aired(), aired);
        bench.assert_off();

        bench.watched.store(true, SeqCst);
        t.send(Order::Check);
        wait(|| !t.refused());
        transmit(&t, preamble());
        assert!(t.note().unwrap().contains("works again"));
        assert_eq!(t.note(), None);
        assert!(bench.aired() > aired);
        bench.assert_off();
    }

    /// The hotspot has to know, or it would go on talking to nobody.
    #[test]
    fn a_transmission_that_the_watchdog_cuts_off_ends() {
        let bench = Bench::new();
        let mut sink = bench.sink(PLAY).unwrap();
        bench.receive();
        sink.start().unwrap();
        let iq = [Complex32::new(1.0, 0.0); 15_360];
        sink.write(&iq).unwrap();
        bench.fake.beside().write(0x00, &[0x03]).unwrap();
        let error = sink.write(&iq).unwrap_err().to_string();
        assert_eq!(error, "something switched the transmitter off");
        assert!(sink.stop().is_err());
        // The watchdog works, so there can be another.
        assert_eq!(sink.refusal(), None);
        bench.assert_off();
    }

    /// Without this, the next transmission would be the first to run unwatched, and the
    /// last.
    #[test]
    fn a_watchdog_that_has_ended_is_noticed_before_the_next_transmission() {
        let bench = Bench::new();
        let mut sink = bench.sink(PLAY).unwrap();
        bench.receive();
        bench.watched.store(false, SeqCst);
        // It was seen just now.
        let before = bench.fake.chip().accesses;
        sink.recheck(&|| false);
        assert_eq!(bench.fake.chip().accesses, before);
        assert_eq!(sink.refusal(), None);
        sink.stale = Duration::ZERO;
        sink.recheck(&|| false);
        assert!(sink.refusal().unwrap().contains("watchdog is not running"));
        assert!(sink.start().is_err());
        assert_eq!(bench.aired(), 0);
        bench.assert_off();
        // It receives all the time.
        bench.shared.chip().as_mut().unwrap().check().unwrap();

        bench.watched.store(true, SeqCst);
        sink.recheck(&|| false);
        assert_eq!(sink.refusal(), None);
        assert!(sink.seen.elapsed() < Duration::from_secs(1));
    }

    /// Nor does it cost the transmission its proof.
    #[test]
    fn a_transmission_does_not_wait_for_the_check_of_an_old_proof() {
        let bench = Bench::new();
        let mut sink = bench.sink(PLAY).unwrap();
        bench.receive();
        // This check would take 2 s, and fail.
        bench.watched.store(false, SeqCst);
        sink.stale = Duration::ZERO;
        let oscillator = || bench.fake.register(0) & 0x04 != 0;
        // It is wanted at once.
        sink.recheck(&|| {
            assert!(oscillator());
            true
        });
        assert!(!oscillator(), "the oscillator is still on");
        assert_eq!((bench.aired(), sink.refusal()), (0, None));
        let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
        t.send(Order::Recheck);
        wait(oscillator);
        assert_eq!(bench.aired(), 0);
        let asked = Instant::now();
        t.send(Order::Key);
        wait(|| bench.aired() > 0);
        assert!(asked.elapsed() < Duration::from_secs(1));
        t.send(Order::Symbols(m17_sys::preamble()));
        t.send(Order::Unkey);
        wait(|| !t.on_air());
        // It went out. The end of it shows that there is no watchdog.
        let said = t.note().unwrap();
        assert!(said.contains("watchdog is not running"), "{said}");
        assert!(t.refused());
        bench.assert_off();
    }

    #[test]
    fn trouble_with_the_sound_card_is_told_and_no_reason_to_refuse() {
        for (script, why) in [
            (
                "echo 'underrun!!! (at least 9.000 ms long)' >&2; exec cat >OUT",
                "came too late",
            ),
            (
                "head -c 131072 >OUT; echo 'aplay: write error' >&2; exit 1",
                "aplay: write error",
            ),
            ("head -c 131072 >OUT; exec sleep 60", "takes no samples"),
        ] {
            let bench = Bench::new();
            let mut sink = bench.sink(script).unwrap();
            bench.receive();
            sink.start().unwrap();
            let iq = [Complex32::new(1.0, 0.0); 15_360];
            // The pipe takes some of them.
            let mut result = Ok(());
            for _ in 0..10 {
                result = result.and_then(|()| sink.write(&iq));
            }
            let stopped = sink.stop();
            let error = result.and(stopped).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
            assert_eq!(sink.refusal(), None);
            bench.assert_off();
        }
        // It does not even begin.
        let bench = Bench::new();
        let mut sink = bench.sink("echo 'audio open error' >&2; exit 1").unwrap();
        bench.receive();
        let error = sink.start().unwrap_err().to_string();
        assert_eq!(error, "audio open error");
        assert!(sink.stop().is_ok() && sink.refusal().is_none());
        assert_eq!(bench.aired(), 0);
    }

    /// The wires fail at each access of a transmission in turn, once or from then on. It
    /// ends switched off, and the next one is possible only if the watchdog has acted.
    #[test]
    fn whatever_goes_wrong_an_sx1255_ends_switched_off() {
        let case = |once: bool, n: u32| {
            let bench = Bench::new();
            let mut sink = bench.sink(PLAY).unwrap();
            bench.receive();
            let from = bench.fake.chip().accesses;
            if once {
                bench.fake.chip().fails_at = Some(from + n);
            } else {
                bench.fake.chip().fails_after = Some(from + n);
            }
            if sink.start().is_ok() {
                let _ = sink.write(&[Complex32::new(1.0, 0.0); 15_360]);
            }
            let before = bench.fake.chip().accesses - from;
            let _ = sink.stop();
            bench.assert_off();
            let refused = sink.refusal().is_some();
            assert!(once || before < n || refused, "{n}");
            if refused {
                let (aired, why) = (bench.aired(), sink.refusal());
                assert!(sink.start().is_err());
                assert_eq!(sink.refusal(), why);
                assert_eq!(bench.aired(), aired);
            }
            before
        };
        let all = case(true, u32::MAX / 2);
        assert!(all > 15);
        thread::scope(|scope| {
            for n in 1..=all + 12 {
                scope.spawn(move || case(true, n));
                scope.spawn(move || case(false, n));
            }
        });
    }
}

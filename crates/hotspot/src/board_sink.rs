//! Transmits with an SX1255.

use crate::{
    config::Config,
    source::board::{RATE, Shared},
    transmitter::{Permit, Sink},
    txguard::TxGuard,
};
use m17_phy::{Complex32, IqRate};
use m17_radio::{
    beat::Beat,
    hat::{
        KEEPALIVE_LINE, LARGEST_BUFFER, Playback, SOUND_OUT_SETTINGS, Wires, go_ahead, keep_alive,
    },
    sx1255::{Bus, Sx1255, TxSettings, WATCHDOG, WatchdogProof},
    watchdog::introduce,
};
use std::{
    io,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    thread::sleep,
    time::{Duration, Instant},
};

/// Silence at the end, 10 ms. It pushes the last samples through the chip.
const TAIL: usize = RATE.hz() as usize / 100;

/// How old the last proof of the watchdog may get while nothing is sent. The check for a new
/// one takes 0.5 to 0.8 s, with nothing on the air, and the receiver goes on.
const STALE: Duration = Duration::from_secs(4 * 60);

/// Borrows the chip from the source, which starts it anew when it fails.
pub struct BoardSink<B: Bus = Wires> {
    shared: Shared<B>,
    start: Start,
    /// What Linux tells about the sound card, see `hat::SOUND_OUT_SETTINGS`.
    granted: PathBuf,
    settings: TxSettings,
    /// For the next transmission, or why there can be none.
    proof: Result<WatchdogProof, String>,
    /// When the watchdog was last seen to work, or not to.
    seen: Instant,
    stale: Duration,
    /// The sign of life for the board's own transmit guard, if it has one.
    beat: Option<Beat>,
    /// Why there can be no transmission before the program starts again.
    barred: Option<Barred>,
    /// When the transmitter went on, until `stop`.
    began: Option<Instant>,
    /// Not after a fault: then the transmitter is off already.
    running: Option<Playback>,
    /// That fault.
    fault: Option<String>,
}

struct Barred {
    why: String,
    until: &'static str,
}

impl Barred {
    fn by_line(why: String) -> Self {
        let until = "the board's transmit guard can be told that the hotspot lives, and the \
                     hotspot has been started again";
        Barred { why, until }
    }

    fn by_buffer(samples: u32) -> Self {
        Barred {
            why: format!(
                "the SX1255 plays from a buffer of {samples} samples, and only once that is full. \
                 With more than {LARGEST_BUFFER} the transmitter would be on for too long before \
                 the signal"
            ),
            until: "the sound card's driver grants a smaller buffer and the hotspot has been \
                    started again",
        }
    }
}

type Start = Box<dyn Fn() -> io::Result<Playback> + Send>;

impl BoardSink {
    /// The source must not have the board yet. It can transmit only after a `check`, and that
    /// only once the source has measured the sample rate: the check runs the transmitter's
    /// oscillator, which would be anywhere with another crystal.
    pub fn new(permit: &Permit, config: &Config, shared: Shared) -> Result<Self, String> {
        // The watchdog knows our samples by the name.
        introduce()
            .and_then(|()| Wires::open())
            .and_then(|wires| {
                // The first one is where the transmitter's thread is. It makes the samples, and
                // starts `aplay`. If it may not go ahead, the receiver has said so.
                let first = AtomicBool::new(true);
                let start = Box::new(move || {
                    if first.swap(false, SeqCst) {
                        let _ = go_ahead();
                    }
                    Playback::start()
                });
                let granted = SOUND_OUT_SETTINGS.into();
                Self::with(permit, config, shared, wires, start, granted, keep_alive())
            })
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
        granted: PathBuf,
        beat: io::Result<Option<Beat>>,
    ) -> io::Result<Self> {
        let settings = TxSettings {
            channel_hz: permit.frequency_hz(),
            ppm: config.radio.ppm,
            gain_db: config.transmit.gain_db,
        };
        // Shows that the board is there, and switches off what another program has left on.
        let chip = Sx1255::new(wires)?;
        let unknown = chip
            .clock()
            .err()
            .map_or_else(String::new, |e| e.to_string());
        let (beat, barred) = match beat {
            // M17's board has neither such a line nor a guard.
            Ok(None) if config.radio.guard_port.is_empty() => (None, None),
            Ok(None) => {
                let why = format!("there is no pin named {KEEPALIVE_LINE}");
                (None, Some(Barred::by_line(why)))
            }
            Ok(beat) => (beat, None),
            Err(e) => (None, Some(Barred::by_line(e.to_string()))),
        };
        Ok(BoardSink {
            shared,
            start,
            granted,
            settings,
            proof: Err(unknown),
            seen: Instant::now(),
            stale: STALE,
            beat,
            barred,
            began: None,
            running: None,
            fault: None,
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
        // It may have started anew since the last proof.
        self.shared.chip().as_ref().ok_or_else(away)?.clock()?;
        // It runs before the transmitter is on, so that the watchdog sees samples.
        let mut playback = (self.start)()?;
        // That stays off if the sound card would wait for too long before it plays, or if nobody
        // knows whether it would. Then the next transmission looks again: it costs nothing.
        let buffer = playback.buffer(&self.granted)?;
        if buffer > LARGEST_BUFFER {
            // It is the same each time.
            let barred = self.barred.insert(Barred::by_buffer(buffer));
            return Err(io::Error::other(barred.why.clone()));
        }
        if let Some(beat) = &mut self.beat {
            beat.begin(playback.id());
        }
        let mut chip = self.shared.chip();
        let chip = chip.as_mut().ok_or_else(away)?;
        // The end of this transmission gives the next one.
        let used = Err("the last transmission failed".into());
        let proof = std::mem::replace(&mut self.proof, used).map_err(io::Error::other)?;
        chip.transmit(&self.settings, proof)?;
        (self.began, self.running) = (Some(Instant::now()), Some(playback));
        Ok(())
    }

    fn send(&mut self, iq: &[Complex32]) -> io::Result<()> {
        let playback = self.running.as_mut().ok_or_else(failed)?;
        let (guard, began) = (self.shared.guard.as_ref(), self.began);
        // Without a supply the radio takes no more samples, so the guard is also heard while this
        // waits.
        playback.write(iq, &mut || {
            tend(&mut self.beat)?;
            obey(guard, began)
        })?;
        obey(guard, began)?;
        if let (Some(guard), Some(began)) = (guard, began)
            && let Some(why) = guard.keeps(began, Instant::now())
        {
            return Err(io::Error::other(why));
        }
        // The source may have started it anew, or the watchdog has switched it off.
        self.shared.chip().as_mut().ok_or_else(away)?.on_air()
    }

    /// All that waits, and then silence.
    fn finish(&mut self) -> io::Result<()> {
        self.write(&[Complex32::default(); TAIL])?;
        match self.running.take() {
            // The transmitter is on until the sound card is empty.
            Some(playback) => playback.finish(&mut || tend(&mut self.beat)),
            None => Err(failed()),
        }
    }
}

impl<B: Bus> BoardSink<B> {
    /// After a fault the transmitter goes off before anything else happens. What still waits
    /// is not sent: a guard that kept it from the antenna may stop doing so at any moment.
    fn or_off(&mut self, result: io::Result<()>) -> io::Result<()> {
        if let Err(e) = &result
            && self.running.is_some()
        {
            // `stop` does it again, and tells.
            let _ = self.off();
            (self.running, self.fault) = (None, Some(e.to_string()));
        }
        result
    }

    /// First the amplifier, and only then the line that the board's guard watches.
    fn off(&mut self) -> io::Result<()> {
        if let Some(chip) = self.shared.chip().as_mut() {
            // If this fails, it holds the chip in reset, and the check says so.
            let _ = chip.silence();
        }
        self.beat.as_mut().map_or(Ok(()), Beat::rest)
    }
}

/// If something goes so wrong that nobody has called `stop`.
impl<B: Bus> Drop for BoardSink<B> {
    fn drop(&mut self) {
        if self.began.take().is_some() {
            let _ = self.off();
        }
    }
}

fn tend(beat: &mut Option<Beat>) -> io::Result<()> {
    beat.as_mut().map_or(Ok(()), Beat::tend)
}

/// An error if the board's guard ends the transmission that `began` then. After a trip it keeps the
/// transmitter off for as long as ours is on.
fn obey(guard: Option<&TxGuard>, began: Option<Instant>) -> io::Result<()> {
    let why = guard.zip(began);
    let why = why.and_then(|(guard, began)| guard.ends(began, Instant::now()));
    why.map_or(Ok(()), |why| Err(io::Error::other(why)))
}

impl<B: Bus + Send> Sink for BoardSink<B> {
    fn rate(&self) -> IqRate {
        RATE
    }

    fn start(&mut self) -> io::Result<()> {
        // `run` asks the guard, too, but perhaps a moment earlier.
        let guard = self.shared.guard.as_ref();
        let held = guard.and_then(|guard| guard.refusal(Instant::now()));
        if let Some(why) = self.refusal().or(held) {
            return Err(io::Error::other(why));
        }
        self.key()
    }

    fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
        let sent = self.send(iq);
        self.or_off(sent)
    }

    fn tend(&mut self) -> io::Result<()> {
        let tended = tend(&mut self.beat);
        let guard = self.shared.guard.as_ref();
        let tended = tended.and_then(|()| obey(guard, self.began));
        self.or_off(tended)
    }

    fn stop(&mut self) -> io::Result<()> {
        let Some(began) = self.began else {
            // What failed to start is off. If that used the proof up, there is a check.
            return Ok(());
        };
        let finished = match self.fault.take() {
            Some(why) => Err(io::Error::other(why)),
            None => self.finish(),
        };
        if let (Ok(()), Some(guard)) = (&finished, &self.shared.guard) {
            guard.ended(began);
        }
        (self.began, self.running, self.fault) = (None, None, None);
        let low = self.off();
        self.renew();
        if let Err(why) = &self.proof {
            return Err(io::Error::other(why.clone()));
        }
        finished.and(low)
    }

    fn refusal(&self) -> Option<String> {
        let unproven = || self.proof.as_ref().err().cloned();
        let barred = self.barred.as_ref().map(|barred| barred.why.clone());
        barred.or_else(unproven)
    }

    fn until(&self) -> &'static str {
        if let Some(barred) = &self.barred {
            return barred.until;
        }
        match self.shared.chip().as_ref() {
            Some(chip) if chip.clock().is_ok() => "the transmit watchdog passes a check",
            Some(chip) if chip.has_wrong_crystal() => {
                "the board has the right crystal and the hotspot has been started again"
            }
            _ => "the sample rate has been measured and fits",
        }
    }

    fn check(&mut self) {
        // It would run the oscillator for nothing.
        if self.barred.is_none() {
            self.renew();
        }
    }

    fn recheck(&mut self, wanted: &dyn Fn() -> bool) {
        if self.barred.is_some() || self.seen.elapsed() < self.stale {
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
        fake_sx1255::{Wires as Fake, counter, player, recorder},
        source::{Heard, Source, board::listen},
        transmitter::Transmitter,
        txguard::Line,
    };
    use m17_phy::{
        resample::Resampler,
        rx::{Event, Receiver},
    };
    use m17_radio::{
        hat::Samples,
        sx1255::{Gain, Settings, unpack},
        watchdog::Watchdog,
    };
    use m17_sys::{Lsf, TYPE_VOICE_STREAM};
    use std::{
        cell::Cell,
        fs,
        path::PathBuf,
        process::Command,
        sync::{Arc, Mutex, atomic::AtomicU32},
        thread,
        time::SystemTime,
    };

    /// Of the bench tool that goes this way, too.
    mod signal;

    /// A board with a chip that receives, a watchdog, and a file that takes what is played.
    struct Bench {
        fake: Fake,
        shared: Shared<Fake>,
        /// Whether the watchdog runs.
        watched: Arc<AtomicBool>,
        played: PathBuf,
        end: Arc<AtomicBool>,
        config: Config,
        /// Each change of the line for the board's guard.
        changes: Arc<Mutex<Vec<Change>>>,
    }

    #[derive(Debug, Clone, Copy)]
    struct Change {
        at: Instant,
        high: bool,
        /// Whether the amplifier was on.
        on: bool,
    }

    impl Bench {
        fn new() -> Self {
            Self::with(32_000_000, "")
        }

        /// What its crystal is, and a line for the configuration.
        fn with(hz: u32, line: &str) -> Self {
            let text = format!(
                "callsign = \"W1AW\"\n[radio]\nuri = \"sx1255:\"\nppm = 2.5\n{line}\n\
                 [transmit]\nenabled = true"
            );
            static NUMBER: AtomicU32 = AtomicU32::new(0);
            let name = format!(
                "m17-tx-{}-{}",
                std::process::id(),
                NUMBER.fetch_add(1, SeqCst)
            );
            let bench = Bench {
                fake: Fake::new(|c| c.crystal_hz = hz),
                shared: Shared::default(),
                watched: Arc::new(AtomicBool::new(true)),
                played: std::env::temp_dir().join(name),
                end: Arc::default(),
                config: Config::parse(&text).unwrap(),
                changes: Arc::default(),
            };
            bench.grants("buffer_size: 16384\n");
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
            let script = script.replace("OUT", &self.played.display().to_string());
            let start = move || {
                let mut program = Command::new("sh");
                Playback::to_program(program.args(["-c", &script]))
            };
            self.sink_with(Box::new(start), Ok(None))
        }

        fn sink_with(
            &self,
            start: Start,
            beat: io::Result<Option<Beat>>,
        ) -> io::Result<BoardSink<Fake>> {
            let permit = Permit::new(&self.config, true).unwrap();
            let (shared, wires) = (self.shared.clone(), self.fake.clone());
            let granted = self.granted();
            BoardSink::with(&permit, &self.config, shared, wires, start, granted, beat)
        }

        fn granted(&self) -> PathBuf {
            self.played.with_extension("hw_params")
        }

        /// What Linux says that the sound card's driver has agreed to.
        fn grants(&self, text: &str) {
            let new = self.played.with_extension("hw_params.new");
            fs::write(&new, text).unwrap();
            fs::rename(new, self.granted()).unwrap();
        }

        fn status(&self) -> PathBuf {
            self.played.with_extension("status")
        }

        fn beat(&self) -> Beat {
            let (changes, fake) = (self.changes.clone(), self.fake.clone());
            let line = move |high| {
                let on = fake.chip().transmits();
                let at = Instant::now();
                changes.lock().unwrap().push(Change { at, high, on });
                Ok(())
            };
            Beat::new(Box::new(line), self.status())
        }

        /// With the line, and a player that takes its time.
        fn slow_sink(&self, hangs: f64) -> BoardSink<Fake> {
            self.sink_from(16_384, hangs)
        }

        /// From a buffer of so many samples.
        fn sink_from(&self, buffer: u32, hangs: f64) -> BoardSink<Fake> {
            self.grants(&format!(
                "format: S32_LE\nperiod_size: 1024\nbuffer_size: {buffer}\n"
            ));
            let (played, status, size) = (self.played.clone(), self.status(), buffer as usize);
            let start =
                move || Playback::to_program(&mut player(125_000, size, hangs, &played, &status));
            self.sink_with(Box::new(start), Ok(Some(self.beat())))
                .unwrap()
        }

        /// The same, and it may transmit.
        fn alive(&self, hangs: f64) -> BoardSink<Fake> {
            self.allowed(self.slow_sink(hangs))
        }

        fn allowed(&self, mut sink: BoardSink<Fake>) -> BoardSink<Fake> {
            self.receive();
            sink.check();
            assert_eq!(sink.refusal(), None);
            assert!(self.changes().is_empty(), "before the first transmission");
            sink
        }

        fn changes(&self) -> Vec<Change> {
            self.changes.lock().unwrap().clone()
        }

        /// What a board's guard would have seen of transmissions in which nothing went
        /// wrong. Returns how many there were, and the longest time without a sign of life.
        fn assert_alive(&self) -> (usize, Duration) {
            self.assert_off();
            let (changes, chip) = (self.changes(), self.fake.chip());
            assert!(chip.switched.len().is_multiple_of(2));
            for pair in changes.windows(2) {
                assert!(pair[1].at - pair[0].at >= 20 * MS, "too soon: {pair:?}");
                assert_ne!(pair[1].high, pair[0].high);
            }
            let mut longest = Duration::ZERO;
            for times in chip.switched.chunks(2) {
                let [(on, true), (off, false)] = *times else {
                    panic!("{times:?}");
                };
                let during = changes.iter().filter(|c| c.on && on <= c.at && c.at <= off);
                let mut times: Vec<_> = during.map(|c| c.at).collect();
                assert!(!times.is_empty(), "no sign of life");
                times.insert(0, on);
                times.push(off);
                let pauses = times.windows(2).map(|pair| pair[1] - pair[0]);
                longest = longest.max(pauses.max().unwrap());
            }
            self.assert_low();
            (chip.switched.len() / 2, longest)
        }

        fn assert_low(&self) {
            let changes = self.changes();
            let last = changes.last();
            assert!(last.is_none_or(|c| !c.high), "{last:?}");
            assert!(changes.iter().all(|c| c.on || !c.high), "{changes:?}");
        }

        /// Whether it was high at the end of a transmission, and fell with the amplifier off.
        fn rested(&self) -> bool {
            self.changes().iter().any(|c| !c.high && !c.on)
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
            let rate = self.fake.chip().rate();
            chip.clocked(rate.into());
            chip.clocked(rate.into());
            *self.shared.chip() = Some(chip);
        }

        /// One that may transmit.
        fn ready(&self, script: &str) -> BoardSink<Fake> {
            let mut sink = self.sink(script).unwrap();
            self.receive();
            assert!(sink.refusal().unwrap().contains("not measured yet"));
            sink.check();
            assert_eq!(sink.refusal(), None);
            assert_eq!(self.aired(), 0, "the check was on the air");
            sink
        }

        /// The real source, with samples as fast as the chip's crystal makes them.
        fn source(&self) -> Source {
            self.source_after(&[])
        }

        /// First they come at other rates, for 8 s each.
        fn source_after(&self, others: &'static [u32]) -> Source {
            self.source_of(others, false)
        }

        /// Of samples that Linux may not count.
        fn source_of(&self, others: &'static [u32], uncounted: bool) -> Source {
            let (fake, shared) = (self.fake.clone(), self.shared.clone());
            let radio = self.config.radio.clone();
            Source::spawn(move |send, switches| {
                let start = || {
                    let real = [others, &[fake.chip().rate()]].concat();
                    Samples::from_program(&mut recorder(&real)).map(|samples| {
                        let recorder = samples.id() + u32::from(uncounted);
                        let ask = counter(recorder, &real);
                        samples.counted(ask)
                    })
                };
                listen(fake.clone(), start, &radio, &shared, send, switches).unwrap();
            })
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
            let _ = fs::remove_file(self.status());
            let _ = fs::remove_file(self.played.with_extension("status.new"));
            let _ = fs::remove_file(self.played.with_extension("count"));
            let _ = fs::remove_file(self.granted());
        }
    }

    const MS: Duration = Duration::from_millis(1);
    const SECOND: Duration = Duration::from_secs(1);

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
        let mut sink = bench.sink(PLAY).unwrap();
        bench.receive();
        sink.check();
        assert!(sink.refusal().unwrap().contains("watchdog is not running"));
        assert!(sink.start().is_err());
        assert_eq!(bench.aired(), 0);
        bench.assert_off();
    }

    /// What reaches the sound card is an M17 transmission in the middle of the channel.
    #[test]
    fn an_sx1255_gets_what_is_to_be_sent() {
        let bench = Bench::new();
        let sink = bench.ready(PLAY);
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
        let word = f64::from(bench.fake.chip().aired.last().unwrap().0);
        let hz = word * 32e6 / 1_048_576.0;
        assert!((hz - 441.15e6 - 1102.9).abs() < 15.3, "{hz}");
        bench.shared.chip().as_mut().unwrap().check().unwrap();

        let (mut iq, mut resampled) = (Vec::new(), Vec::new());
        unpack(&fs::read(&bench.played).unwrap(), &mut iq);
        // Silence first, 9 frames of 40 ms, 2.5 ms until the filters have run out, and
        // silence for 10 ms. Nothing is too large.
        let (first, last) = (16_384, 16_384 + 9 * 5000 + 313);
        assert_eq!(iq.len(), last + 1250);
        assert!(iq[..first].iter().all(|z| z.norm() == 0.0));
        assert!(iq[last..].iter().all(|z| z.norm() == 0.0));
        // It rises and falls in 2 ms.
        for half in [iq[first + 125], iq[last - 125]] {
            assert!((half.norm() - 0.35).abs() < 0.02, "{half}");
        }
        let most = iq.iter().map(|z| z.norm()).fold(0.0, f32::max);
        assert!((0.69..0.71).contains(&most), "{most}");
        Resampler::new(125_000, 384_000).process(&iq, &mut resampled);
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
        let source = bench.source();
        let connected = source.events.recv().unwrap();
        assert!(matches!(connected, Heard::Connected(_)), "{connected:?}");
        // Nor may it transmit before the sample rate is known, and that takes a while.
        sink.check();
        assert!(sink.refusal().unwrap().contains("not measured yet"));
        assert_eq!(sink.until(), "the sample rate has been measured and fits");
        assert!(sink.start().is_err() && sink.stop().is_ok());
        assert_eq!(news(&source), Some(Heard::Judged));
        bench.assert_off();
        sink.check();
        for _ in 0..2 {
            sink.start().unwrap();
            sink.write(&[Complex32::new(0.0, 1.0); 5000]).unwrap();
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
        assert!(sink.write(&[Complex32::default(); 5000]).is_err());
        assert!(sink.stop().is_err() && sink.refusal().is_some());
    }

    /// With 36.864 MHz it would transmit at 508 MHz. It receives, which means here that samples
    /// come.
    #[test]
    fn a_wrong_crystal_is_told_and_never_transmits() {
        let case = |hz: u32, about: u32| {
            let bench = Bench::with(hz, "");
            let sink = bench.sink(PLAY).unwrap();
            let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
            wait(|| t.refused());
            let refused = "TX: transmitting is refused until the sample rate has been measured \
                           and fits, see docs/troubleshooting.md:";
            let unknown = "the sample rate of the SX1255 is not measured yet";
            assert_eq!(t.note().unwrap(), format!("{refused} {unknown}"));
            let source = bench.source();
            let connected = source.events.recv().unwrap();
            assert_eq!(connected, Heard::Connected("SX1255, gain 24 dB".into()));
            let wrong = format!("the SX1255 sends about {about} samples a second and not 125000");
            let text = format!("radio: {wrong}, see docs/troubleshooting.md");
            assert_eq!(news(&source), Some(Heard::Note(text)));
            assert_eq!(news(&source), Some(Heard::Judged));
            // The second time it is certain.
            let certain = format!("{wrong}, again and again, so its crystal is not one of 32 MHz");
            let text = format!("radio: {certain}, see docs/troubleshooting.md");
            assert_eq!(news(&source), Some(Heard::Note(text)));
            assert_eq!(news(&source), Some(Heard::Judged));
            t.send(Order::Check);
            t.send(Order::Recheck);
            transmit(&t, [Order::Symbols(m17_sys::preamble())]);
            assert!(t.refused());
            let refused = "TX: transmitting is refused until the board has the right crystal \
                           and the hotspot has been started again, see docs/troubleshooting.md:";
            assert_eq!(t.note().unwrap(), format!("{refused} {certain}"));
            assert_eq!(t.note().unwrap(), format!("TX: stopped: {certain}"));
            assert_eq!(bench.aired(), 0);
            // Nor did the oscillator run.
            bench.assert_off();
            // Nothing more is said, and it goes on receiving.
            let end = Instant::now() + Duration::from_secs(8);
            while Instant::now() < end {
                let heard = source.events.recv_timeout(Duration::from_secs(5));
                assert_eq!(heard, Ok(Heard::Alive));
            }
            bench.assert_off();
        };
        thread::scope(|scope| {
            scope.spawn(|| case(36_864_000, 144_000));
            scope.spawn(|| case(28_160_000, 110_000));
        });
    }

    /// It may have been the computer.
    #[test]
    fn a_rate_that_does_not_fit_is_measured_again() {
        let bench = Bench::new();
        let mut sink = bench.sink(PLAY).unwrap();
        let source = bench.source_after(&[120_000]);
        assert!(matches!(news(&source), Some(Heard::Connected(_))));
        assert!(matches!(news(&source), Some(Heard::Note(_))));
        assert_eq!(news(&source), Some(Heard::Judged));
        sink.check();
        assert!(sink.refusal().unwrap().contains("sends about 120000"));
        assert_eq!(news(&source), Some(Heard::Judged));
        sink.check();
        assert_eq!(sink.refusal(), None);
        bench.assert_off();
    }

    /// It may stay so for ever, and nobody would know what to look at.
    #[test]
    fn a_board_that_cannot_be_measured_says_why_after_a_while() {
        let bench = Bench::new();
        let mut sink = bench.sink(PLAY).unwrap();
        let source = bench.source_of(&[], true);
        assert!(matches!(news(&source), Some(Heard::Connected(_))));
        let start = Instant::now();
        let mut heard = source.events.iter().filter(|h| *h != Heard::Alive);
        let why = "the sample rate of the SX1255 is not measured yet: another program records \
                   from its sound card";
        let text = format!("radio: {why}, see docs/troubleshooting.md");
        assert_eq!(heard.next(), Some(Heard::Note(text)));
        assert!((25 * SECOND..60 * SECOND).contains(&start.elapsed()));
        assert_eq!(heard.next(), Some(Heard::Judged));
        sink.check();
        assert_eq!(sink.refusal().unwrap(), why);
        // Once.
        let end = Instant::now() + SECOND;
        while Instant::now() < end {
            assert_eq!(source.events.recv(), Ok(Heard::Alive));
        }
        bench.assert_off();
    }

    /// What comes next, but for the signs of life. `None` if nothing does for long.
    fn news(source: &Source) -> Option<Heard> {
        let end = Instant::now() + Duration::from_secs(20);
        let mut heard = source.events.iter();
        heard
            .find(|h| *h != Heard::Alive || Instant::now() > end)
            .filter(|h| *h != Heard::Alive)
    }

    /// The source has started the chip again since the last proof. It may be another board.
    #[test]
    fn a_board_that_starts_anew_is_measured_anew() {
        let bench = Bench::new();
        let mut sink = bench.ready(PLAY);
        let source = bench.source();
        assert!(matches!(source.events.recv(), Ok(Heard::Connected(_))));
        let error = sink.start().unwrap_err().to_string();
        assert!(error.contains("not measured yet"), "{error}");
        // That did not use the proof up.
        assert_eq!((bench.aired(), sink.refusal()), (0, None));
        sink.check();
        assert!(sink.refusal().unwrap().contains("not measured yet"));
        bench.assert_off();
    }

    #[test]
    fn without_a_watchdog_one_transmission_is_the_last_of_an_sx1255() {
        let bench = Bench::new();
        let sink = bench.ready(PLAY);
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
        assert!(t.note().unwrap().contains("the transmit watchdog works"));
        assert_eq!(t.note(), None);
        assert!(bench.aired() > aired);
        bench.assert_off();
    }

    /// The hotspot has to know, or it would go on talking to nobody.
    #[test]
    fn a_transmission_that_the_watchdog_cuts_off_ends() {
        let bench = Bench::new();
        let mut sink = bench.ready(PLAY);
        sink.start().unwrap();
        let iq = [Complex32::new(1.0, 0.0); 5000];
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
        let mut sink = bench.ready(PLAY);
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
        let mut sink = bench.ready(PLAY);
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
            let mut sink = bench.ready(script);
            sink.start().unwrap();
            let iq = [Complex32::new(1.0, 0.0); 5000];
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
        let mut sink = bench.ready("echo 'audio open error' >&2; exit 1");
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
            let mut sink = bench.ready(PLAY);
            let from = bench.fake.chip().accesses;
            if once {
                bench.fake.chip().fails_at = Some(from + n);
            } else {
                bench.fake.chip().fails_after = Some(from + n);
            }
            if sink.start().is_ok() {
                let _ = sink.write(&[Complex32::new(1.0, 0.0); 5000]);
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

    /// `test` returns the longest time without a sign of life. That may be 120 ms. A computer
    /// that is busy with something else can make it longer now and then, but not each time. Once
    /// it may even be almost the 500 ms after which a guard acts: GitHub's computer has stood
    /// still for 420 ms. Twice is a fault.
    fn in_time(test: impl Fn(Bench) -> Duration) {
        let mut pauses = Vec::new();
        while pauses.last().is_none_or(|pause| *pause > 120 * MS) {
            assert!(pauses.len() < 5, "{pauses:?} without a sign of life");
            pauses.push(test(Bench::new()));
            let long = pauses.iter().filter(|pause| **pause > 400 * MS);
            assert!(long.count() <= 1, "{pauses:?}");
        }
    }

    /// The last sign of life leaves the line low about every other time, and then nothing is
    /// left to do for the end. So this goes on, with a number that counts up, until `test` has
    /// seen it fall after the amplifier.
    fn until_rested(test: impl Fn(u32) -> bool) {
        assert!((0..20).any(test), "it never fell with the amplifier off");
    }

    fn block() -> Order {
        Order::Symbols(m17_sys::preamble())
    }

    /// Samples for 40 ms.
    fn carrier(sink: &BoardSink<Fake>) -> Vec<Complex32> {
        vec![Complex32::new(1.0, 0.0); sink.rate().hz() as usize / 25]
    }

    #[test]
    fn a_board_with_a_guard_is_told_all_the_time_that_an_sx1255_lives() {
        let rested = Cell::new(false);
        in_time(|bench| {
            let t = Transmitter::with_limit(Box::new(bench.alive(1e9)), Duration::from_secs(180));
            // As they come from the reflector, with some that are late.
            t.send(Order::Key);
            let start = Instant::now();
            for n in 0..150u32 {
                t.send(block());
                let late = if n % 7 == 3 { 70 * MS } else { Duration::ZERO };
                let due = start + (n + 1) * 40 * MS + late;
                sleep(due.saturating_duration_since(Instant::now()));
            }
            t.send(Order::Unkey);
            wait(|| !t.on_air());
            assert_eq!(t.note(), None);
            // About one for each block, so never many more. A busy computer makes them fewer. With
            // 100 in these 6 s they are 60 ms apart, half of what `in_time` allows.
            let count = bench.changes().len() as u32;
            assert!((1..=160).contains(&count), "{count}");
            let apart = 150 * 40 * MS / count;
            // Short ones, one with nothing in it, and one that nobody ends.
            for blocks in [1, 2, 0] {
                transmit(&t, (0..blocks).map(|_| block()));
                assert_eq!(t.note(), None);
            }
            t.send(Order::Key);
            t.send(block());
            wait(|| !t.on_air());
            assert!(t.note().unwrap().contains("the next frame did not come"));
            let (count, pause) = bench.assert_alive();
            assert_eq!(count, 5);
            rested.set(rested.get() | bench.rested());
            pause.max(2 * apart)
        });
        assert!(rested.get());
    }

    /// The player takes them no faster, so `write` has to wait, and it lives meanwhile.
    #[test]
    fn a_burst_of_samples_makes_the_sign_of_life_of_an_sx1255_no_faster() {
        in_time(|bench| {
            let t = Transmitter::with_limit(Box::new(bench.alive(1e9)), Duration::from_secs(180));
            for _ in 0..2 {
                transmit(&t, (0..22).map(|_| block()));
                assert_eq!(t.note(), None);
            }
            let (count, pause) = bench.assert_alive();
            assert_eq!(count, 2);
            pause
        });
    }

    #[test]
    fn a_player_that_hangs_ends_the_sign_of_life_of_an_sx1255() {
        until_rested(|n| {
            let bench = Bench::new();
            let mut sink = bench.alive(0.5 + f64::from(n) * 0.02);
            sink.start().unwrap();
            let samples = carrier(&sink);
            let error = (0..100).find_map(|_| sink.write(&samples).err()).unwrap();
            assert_eq!(error.to_string(), "the SX1255 takes no samples");
            let end = Instant::now();
            let changes = bench.changes();
            let last = changes.iter().rfind(|c| c.on).unwrap().at;
            // What waited in the sound card was still played.
            let silent = end - last;
            assert!(silent > 700 * MS, "{silent:?}");
            assert!(sink.stop().is_err());
            bench.assert_off();
            bench.assert_low();
            bench.rested()
        });
    }

    /// `aplay` then counts from 0 again, and would take as long as before to get as far.
    #[test]
    fn samples_that_come_too_late_do_not_end_the_sign_of_life_of_an_sx1255() {
        for buffer in [16_384, 4096] {
            samples_come_too_late(buffer);
        }
    }

    fn samples_come_too_late(buffer: u32) {
        let bench = Bench::new();
        let mut sink = bench.allowed(bench.sink_from(buffer, 1e9));
        sink.start().unwrap();
        let samples = carrier(&sink);
        for _ in 0..40 {
            sink.write(&samples).unwrap();
        }
        // Longer than what waits anywhere.
        let start = Instant::now();
        while start.elapsed() < 400 * MS {
            sink.tend().unwrap();
            sleep(MS);
        }
        let resumed = Instant::now();
        for _ in 0..20 {
            sink.write(&samples).unwrap();
        }
        let changes = bench.changes();
        let next = changes.iter().find(|c| c.at > resumed);
        let pause = next.expect("no sign of life").at - resumed;
        assert!(pause < 400 * MS, "{pause:?}");
        let error = sink.stop().unwrap_err().to_string();
        assert_eq!(error, "samples came too late, leaving gaps");
        bench.assert_off();
        bench.assert_low();
    }

    /// It is not a timer: the samples that wait go on being played for a while.
    #[test]
    fn a_hotspot_that_hangs_gives_no_sign_of_life_for_an_sx1255() {
        until_rested(|_| {
            let bench = Bench::new();
            let mut sink = bench.alive(1e9);
            sink.start().unwrap();
            let samples = carrier(&sink);
            for n in 0..20 {
                if n > 4 && !bench.changes().is_empty() {
                    break;
                }
                sink.write(&samples).unwrap();
            }
            let before = bench.changes().len();
            assert!(before > 0);
            let played = || fs::read_to_string(bench.status()).unwrap();
            let then = played();
            // A timer would have changed it. The samples last for twice as long, or a busy
            // computer would make them run out.
            sleep(60 * MS);
            assert_ne!(played(), then);
            assert_eq!(bench.changes().len(), before);
            sink.stop().unwrap();
            bench.assert_low();
            bench.rested()
        });
    }

    #[test]
    fn a_dropped_sink_of_an_sx1255_ends_with_the_amplifier_and_then_the_line() {
        let bench = Bench::new();
        let mut sink = bench.alive(1e9);
        sink.start().unwrap();
        // Until the line is high.
        let start = Instant::now();
        while bench.changes().len() != 1 {
            assert!(start.elapsed() < 2000 * MS, "no sign of life");
            sink.tend().unwrap();
            sleep(MS);
        }
        assert!(bench.fake.chip().transmits());
        drop(sink);
        bench.assert_off();
        let changes = bench.changes();
        assert_eq!(changes.len(), 2);
        assert!(!changes[1].high && !changes[1].on, "{changes:?}");
        /// Panics in the middle.
        struct Crashing(BoardSink<Fake>, u32);
        impl Sink for Crashing {
            fn rate(&self) -> IqRate {
                self.0.rate()
            }
            fn start(&mut self) -> io::Result<()> {
                self.0.start()
            }
            fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
                self.1 += 1;
                assert!(self.1 < 6, "on purpose");
                self.0.write(iq)
            }
            fn tend(&mut self) -> io::Result<()> {
                self.0.tend()
            }
            fn stop(&mut self) -> io::Result<()> {
                self.0.stop()
            }
        }
        until_rested(|_| {
            let bench = Bench::new();
            let sink = Crashing(bench.alive(1e9), 0);
            let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
            transmit(&t, (0..10).map(|_| block()));
            // It says so right after.
            let note = (0..2000).find_map(|_| {
                sleep(MS);
                t.note()
            });
            assert!(note.unwrap().contains("crashed"));
            bench.assert_off();
            bench.assert_low();
            assert!(!bench.changes().is_empty());
            bench.rested()
        });
    }

    const GUARDED: &str = "guard_port = \"/dev/ttyS9\"";

    /// A board with a guard, and what that says at a time.
    fn guarded() -> (Bench, TxGuard) {
        let mut bench = Bench::with(32_000_000, GUARDED);
        let guard = TxGuard::new("/dev/ttyS9", Instant::now());
        bench.shared.guard = Some(guard.clone());
        (bench, guard)
    }

    fn say(guard: &TxGuard, at: Instant, what: &str) {
        report(guard, at, what, 0);
    }

    fn report(guard: &TxGuard, at: Instant, what: &str, used: u32) {
        let text = format!("G1 {what} used={used} clock=32000000");
        let sum = text.bytes().fold(0, |x, b| x ^ b);
        let line = Line::parse(format!("{text}*{sum:02x}").as_bytes());
        guard.hear(at, line.unwrap());
    }

    /// What it says comes a moment later than what it does.
    #[test]
    fn a_guard_that_trips_ends_the_transmission_of_an_sx1255() {
        until_rested(trips);
    }

    /// After `n` times 10 ms more.
    fn trips(n: u32) -> bool {
        let (bench, guard) = guarded();
        let say = |state: &str| {
            let what = format!("state={state} why=none");
            say(&guard, Instant::now(), &what);
        };
        let mut sink = bench.alive(1e9);
        // It has said nothing yet.
        let error = sink.start().unwrap_err().to_string();
        assert!(
            error.contains("nothing comes from the board's transmit guard"),
            "{error}"
        );
        assert!(sink.stop().is_ok());
        say("ready");
        sink.start().unwrap();
        sink.write(&carrier(&sink)).unwrap();
        for _ in 0..n {
            sleep(10 * MS);
            sink.tend().unwrap();
        }
        say("trip");
        let error = sink.write(&carrier(&sink)).unwrap_err();
        let why = "the board's transmit guard: it switched the transmitter off: no reason given";
        assert_eq!(error.to_string(), why);
        assert!(sink.stop().is_err());
        bench.assert_off();
        bench.assert_low();
        let rested = bench.rested();
        // None before the guard is ready again, and that does not cost the proof.
        let aired = bench.aired();
        assert_eq!(sink.start().unwrap_err().to_string(), why);
        assert!(sink.stop().is_ok());
        assert_eq!((bench.aired(), sink.refusal()), (aired, None));
        let before = bench.changes().len();
        say("ready");
        sink.start().unwrap();
        sink.stop().unwrap();
        assert!(bench.changes().len() > before);
        bench.assert_off();
        bench.assert_low();
        rested
    }

    /// The chip makes the clock of the sound card, so that nothing is played any more, either.
    #[test]
    fn a_guard_that_cuts_the_supply_ends_the_transmission_of_an_sx1255_at_once() {
        for waits_for_samples in [false, true] {
            let (bench, guard) = guarded();
            // The player stops after 0.3 s, when its buffer is long full.
            let mut sink = bench.alive(0.3);
            say(&guard, Instant::now(), "state=ready why=none supply=on");
            sink.start().unwrap();
            say(&guard, Instant::now(), "state=on why=none supply=on");
            thread::scope(|scope| {
                let cut = scope.spawn(|| {
                    sleep(600 * MS);
                    say(&guard, Instant::now(), "state=reset why=supply supply=cut");
                    Instant::now()
                });
                let error = loop {
                    let sent = match waits_for_samples {
                        true => {
                            sleep(MS);
                            sink.tend()
                        }
                        false => sink.write(&carrier(&sink)),
                    };
                    if let Err(e) = sent {
                        break e.to_string();
                    }
                };
                let after = Instant::now();
                assert!(error.ends_with("(supply=cut)"), "{error}");
                let after = after.saturating_duration_since(cut.join().unwrap());
                assert!(after < 300 * MS, "{after:?}");
                bench.assert_off();
                bench.assert_low();
                assert_eq!(sink.stop().unwrap_err().to_string(), error);
            });
            let error = sink.start().unwrap_err().to_string();
            assert!(error.ends_with("(supply=cut)"), "{error}");
            assert!(sink.stop().is_ok());
            bench.assert_off();
        }
    }

    /// A line on the wire while the registers are written tells of the time before. Only a later
    /// one ends the transmission, and a trip at once.
    #[test]
    fn an_outdated_line_of_a_guard_does_not_end_the_transmission_of_an_sx1255() {
        let (bench, guard) = guarded();
        let mut sink = bench.alive(1e9);
        for why in ["level", "spi"] {
            let old = format!("state=ready why={why}");
            let mut send = |last: &[(u64, &str)]| {
                say(&guard, Instant::now(), "state=ready why=freq");
                sink.start().unwrap();
                let began = sink.began.unwrap();
                say(&guard, began + 8 * MS, &old);
                sink.write(&carrier(&sink)).unwrap();
                sink.tend().unwrap();
                for (ms, what) in last {
                    say(&guard, began + Duration::from_millis(*ms), what);
                }
                let sent = sink.write(&carrier(&sink));
                let end = sink.stop();
                (sent.map_err(|e| e.to_string()), end.is_ok())
            };
            // A short one ends before the next line comes, and is whole.
            assert_eq!(send(&[]), (Ok(()), true));
            assert_eq!(send(&[(900, "state=on why=none")]), (Ok(()), true));
            let (sent, _) = send(&[(900, &old)]);
            assert!(sent.unwrap_err().ends_with(&format!("({why})")));
            let (sent, _) = send(&[(9, &format!("state=trip why={why}"))]);
            assert!(sent.unwrap_err().contains("switched the transmitter off"));
            // Also with the last samples.
            say(&guard, Instant::now(), "state=ready why=none");
            sink.start().unwrap();
            say(&guard, sink.began.unwrap(), "state=trip why=time");
            let error = sink.stop().unwrap_err().to_string();
            assert!(error.ends_with("(time)"), "{error}");
            bench.assert_off();
            bench.assert_low();
            // Before a start it is a reason as ever.
            say(&guard, Instant::now(), &old);
            assert!(sink.start().is_err() && sink.stop().is_ok());
        }
    }

    /// If the reason went away, the guard would connect the antenna at once.
    #[test]
    fn a_guard_that_lets_nothing_out_ends_the_transmission_of_an_sx1255() {
        for (why, text) in [
            ("none", "it has not noticed the transmission"),
            ("freq", "an allowed one (freq)"),
            ("heartbeat", "from the hotspot (heartbeat)"),
        ] {
            until_rested(|n| kept(n, why, text));
        }
    }

    /// After `n` times 10 ms more.
    fn kept(n: u32, why: &str, text: &str) -> bool {
        let (bench, guard) = guarded();
        let ready = format!("state=ready why={why}");
        let mut sink = bench.alive(1e9);
        say(&guard, Instant::now(), &ready);
        sink.start().unwrap();
        let began = sink.began.unwrap();
        // The one from before, and one that is too early.
        for at in [None, Some(began + 1900 * MS)] {
            at.into_iter().for_each(|at| say(&guard, at, &ready));
            sink.write(&carrier(&sink)).unwrap();
        }
        for _ in 0..n {
            sleep(10 * MS);
            sink.tend().unwrap();
        }
        say(&guard, began + 2100 * MS, &ready);
        assert!(bench.fake.chip().transmits());
        let error = sink.write(&carrier(&sink)).unwrap_err().to_string();
        assert!(error.ends_with(text), "{error}");
        // Before anybody has called `stop`, which waits for what is still to be played.
        bench.assert_off();
        bench.assert_low();
        assert!(sink.write(&carrier(&sink)).is_err() && !bench.fake.chip().transmits());
        let rested = bench.rested();
        let switched = bench.fake.chip().switched.len();
        assert_eq!(sink.stop().unwrap_err().to_string(), error);
        assert_eq!(bench.fake.chip().switched.len(), switched);
        bench.assert_off();
        // The next one is tried. After that there is a pause, which does not cost the proof.
        assert_eq!(sink.refusal(), None);
        sink.start().unwrap();
        say(&guard, sink.began.unwrap() + 2100 * MS, &ready);
        assert!(sink.write(&carrier(&sink)).is_err() && sink.stop().is_err());
        let aired = bench.aired();
        let error = sink.start().unwrap_err().to_string();
        assert!(error.ends_with("the next one has to wait"), "{error}");
        assert!(sink.stop().is_ok());
        assert_eq!((bench.aired(), sink.refusal()), (aired, None));
        bench.assert_off();
        bench.assert_low();
        rested
    }

    /// It lets each out at first, and then not. Only one that it lets out to the end counts.
    #[test]
    fn a_guard_that_lets_nothing_out_to_the_end_gets_a_pause() {
        let (bench, guard) = guarded();
        let mut sink = bench.alive(1e9);
        let mut send = |end: &str| {
            say(&guard, Instant::now(), "state=ready why=none");
            sink.start().map_err(|e| e.to_string())?;
            let began = sink.began.unwrap();
            say(&guard, began + MS, "state=on why=none");
            sink.write(&carrier(&sink)).unwrap();
            match end {
                "kept" => say(&guard, began + 2100 * MS, "state=ready why=freq"),
                "off" => bench.fake.beside().write(0x00, &[0x03]).unwrap(),
                _ => (),
            }
            assert_eq!(sink.write(&carrier(&sink)).is_err(), end != "good");
            assert_eq!(sink.stop().is_err(), end != "good");
            Ok::<_, String>(())
        };
        for end in ["kept", "good", "kept", "off", "kept"] {
            assert_eq!(send(end), Ok(()));
        }
        let error = send("good").unwrap_err();
        assert!(error.ends_with("the next one has to wait"), "{error}");
        bench.assert_off();
        bench.assert_low();
    }

    /// It waits for that write, and what it says about a trip may come after the end.
    #[test]
    fn every_transmission_of_an_sx1255_ends_with_the_write_that_ends_a_trip() {
        let (bench, guard) = guarded();
        let mut sink = bench.alive(1e9);
        say(&guard, Instant::now(), "state=ready why=none");
        for off in [false, true] {
            sink.start().unwrap();
            sink.write(&carrier(&sink)).unwrap();
            if off {
                // Something else did the same just before.
                bench.fake.beside().write(0x00, &[0x03]).unwrap();
            }
            let before = bench.fake.chip().silenced;
            assert_eq!(sink.stop().is_err(), off);
            assert!(bench.fake.chip().silenced > before);
        }
        say(&guard, Instant::now(), "state=trip why=time");
        assert!(sink.start().is_err() && sink.stop().is_ok());
        say(&guard, Instant::now(), "state=ready why=none");
        sink.start().unwrap();
        sink.stop().unwrap();
        bench.assert_off();
    }

    #[test]
    fn a_guard_that_sees_a_wrong_crystal_ends_the_transmission_of_an_sx1255() {
        let (bench, guard) = guarded();
        let mut sink = bench.alive(1e9);
        say(&guard, Instant::now(), "state=ready why=none");
        sink.start().unwrap();
        sink.write(&carrier(&sink)).unwrap();
        say(&guard, Instant::now(), "state=on why=crystal");
        let error = sink.write(&carrier(&sink)).unwrap_err().to_string();
        assert!(error.ends_with("(crystal)"), "{error}");
        assert!(sink.stop().is_err());
        bench.assert_off();
        bench.assert_low();
        let aired = bench.aired();
        // It cannot see one now.
        say(&guard, Instant::now(), "state=ready why=none");
        assert!(sink.start().unwrap_err().to_string().ends_with("(crystal)"));
        assert!(sink.stop().is_ok());
        assert_eq!((bench.aired(), sink.refusal()), (aired, None));
        // The source starts the chip anew, and measures.
        *bench.shared.chip() = None;
        let source = bench.source();
        assert!(matches!(news(&source), Some(Heard::Connected(_))));
        assert_eq!(news(&source), Some(Heard::Judged));
        say(&guard, Instant::now(), "state=ready why=none");
        sink.start().unwrap();
        drop(source);
        assert!(sink.stop().is_err());
        bench.assert_off();
    }

    /// M17's board has neither, so nothing is said there. But if it is known to have a guard,
    /// that needs the line.
    #[test]
    fn without_the_line_an_sx1255_transmits_only_if_it_has_no_guard() {
        let start = || -> Start {
            Box::new(|| {
                Playback::to_program(Command::new("sh").args(["-c", "exec cat >/dev/null"]))
            })
        };
        let m17 = Bench::new();
        let mut sink = m17.sink_with(start(), Ok(None)).unwrap();
        m17.receive();
        sink.check();
        assert_eq!(sink.refusal(), None);
        let missing = "there is no pin named SX1255_TX_KEEPALIVE";
        let busy = || Err(io::Error::other("SX1255_TX_KEEPALIVE: busy"));
        for (line, beat, why) in [
            (GUARDED, Ok(None), missing),
            (GUARDED, busy(), "SX1255_TX_KEEPALIVE: busy"),
            ("", busy(), "SX1255_TX_KEEPALIVE: busy"),
        ] {
            let bench = Bench::with(32_000_000, line);
            let sink = bench.sink_with(start(), beat).unwrap();
            bench.receive();
            let accesses = bench.fake.chip().accesses;
            let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
            t.send(Order::Check);
            t.send(Order::Recheck);
            transmit(&t, [block()]);
            assert!(t.refused());
            let said = t.note().unwrap();
            assert!(
                said.starts_with("TX: transmitting is refused until the board's"),
                "{said}"
            );
            assert!(said.ends_with(why), "{said}");
            assert_eq!(t.note().unwrap(), format!("TX: stopped: {why}"));
            assert_eq!(t.note(), None);
            // Nor did the check run the oscillator.
            assert_eq!(bench.fake.chip().accesses, accesses);
            // It goes on receiving.
            bench.shared.chip().as_mut().unwrap().check().unwrap();
            assert_eq!(bench.aired(), 0);
            bench.assert_off();
        }
    }

    /// `aplay` starts the sound card when its buffer is full. Until then the transmitter would
    /// be on for nothing, and a board's guard would hear of no sign of life.
    #[test]
    fn an_sx1255_does_not_transmit_from_a_buffer_that_is_too_large() {
        for (buffer, line) in [
            (LARGEST_BUFFER + 1, true),
            (65_536, true),
            (65_536, false),
            (u32::MAX, false),
        ] {
            let bench = Bench::new();
            let started = Arc::new(AtomicU32::new(0));
            let start = Box::new({
                let started = started.clone();
                move || {
                    started.fetch_add(1, SeqCst);
                    Playback::to_program(Command::new("sh").args(["-c", "exec cat >/dev/null"]))
                }
            });
            let sink = bench.sink_with(start, Ok(line.then(|| bench.beat())));
            let sink = bench.allowed(sink.unwrap());
            bench.grants(&format!("rate: 48000\nbuffer_size: {buffer}\n"));
            let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
            assert!(!t.refused());
            transmit(&t, [block()]);
            assert!(t.refused());
            let why = format!(
                "the SX1255 plays from a buffer of {buffer} samples, and only once that is full. \
                 With more than 24576 the transmitter would be on for too long before the signal"
            );
            let refused = "TX: transmitting is refused until the sound card's driver grants a \
                           smaller buffer and the hotspot has been started again, see \
                           docs/troubleshooting.md:";
            assert_eq!(t.note().unwrap(), format!("TX: stopped: {why}"));
            assert_eq!(t.note().unwrap(), format!("{refused} {why}"));
            // Nor is it tried again, whatever happens.
            bench.grants("buffer_size: 16384\n");
            t.send(Order::Check);
            t.send(Order::Recheck);
            transmit(&t, [block()]);
            assert_eq!(t.note().unwrap(), format!("TX: stopped: {why}"));
            assert_eq!((t.note(), t.refused()), (None, true));
            assert_eq!((bench.aired(), started.load(SeqCst)), (0, 1));
            assert!(bench.changes().is_empty());
            // It goes on receiving.
            bench.shared.chip().as_mut().unwrap().check().unwrap();
            bench.assert_off();
        }
    }

    /// The first sign of life comes as soon as from a smaller one, as the first two blocks of
    /// an M17 transmission come at once.
    #[test]
    fn an_sx1255_transmits_from_the_largest_buffer_and_the_guard_is_told_in_time() {
        in_time(|bench| {
            let sink = bench.allowed(bench.sink_from(LARGEST_BUFFER, 1e9));
            let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
            for blocks in [1, 10] {
                t.send(Order::Key);
                t.send(block());
                for _ in 0..blocks {
                    t.send(block());
                    sleep(40 * MS);
                }
                t.send(Order::Unkey);
                wait(|| !t.on_air());
                assert_eq!(t.note(), None);
            }
            let (count, pause) = bench.assert_alive();
            assert_eq!(count, 2);
            pause
        });
    }

    /// Such a driver grants 4,096 samples, 33 ms, and the rest waits in the pipe. The sound card
    /// plays before the transmitter is on, all the same, and that goes off soon after the last
    /// sample, and not before it.
    #[test]
    fn an_sx1255_transmits_all_of_it_from_a_small_buffer_and_not_for_much_longer() {
        let clock = || (Instant::now(), SystemTime::now());
        // The computer of a test may be busy for 33 ms.
        let late = |note: &str| note.contains("came too late");
        let sent = (0..5).any(|_| {
            let bench = Bench::new();
            let sink = bench.allowed(bench.sink_from(4096, 1e9));
            let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
            for frames in [1u32, 25] {
                t.send(Order::Key);
                let start = Instant::now();
                for n in 0..frames + 3 {
                    // The preamble, the link setup and the first frame come at once.
                    let due = start + 40 * MS * n.saturating_sub(2);
                    sleep(due.saturating_duration_since(Instant::now()));
                    t.send(block());
                }
                t.send(Order::Unkey);
                wait(|| !t.on_air());
                if t.note().is_some_and(|note| late(&note)) {
                    return false;
                }
                assert!(t.complete());
                // The player says so when the last sample has been played.
                let (now, time) = clock();
                let closed = fs::metadata(bench.status()).unwrap().modified().unwrap();
                let closed = now - time.duration_since(closed).unwrap();
                let switched = bench.fake.chip().switched.clone();
                let [.., (on, true), (off, false)] = switched[..] else {
                    panic!("{switched:?}");
                };
                // The file's time is that of the last tick of Linux.
                assert!(off + 10 * MS > closed, "before the last sample");
                assert!(
                    off < closed + 100 * MS,
                    "{:?} after the last sample",
                    off - closed
                );
                // Silence first, 65 to 131 ms of it, then all blocks, and 12.5 ms.
                let more = (off - on).saturating_sub(40 * MS * (frames + 3));
                assert!(more > 65 * MS && more < 300 * MS, "{more:?}");
            }
            let (count, pause) = bench.assert_alive();
            assert!(count == 2 && pause < 400 * MS, "{pause:?}");
            pause <= 120 * MS
        });
        assert!(sent, "the samples came too late five times");
    }

    /// It may have been closed right then, so the next one is tried.
    #[test]
    fn an_sx1255_does_not_transmit_from_a_buffer_that_nobody_knows() {
        let bench = Bench::new();
        let mut sink = bench.ready(PLAY);
        for text in [
            "closed\n",
            "",
            "buffer_size: \n",
            "buffer_size: -1\n",
            "buffer_size: 4294967296\n",
            "period_size: 1024\nbuffer: 16384\n",
        ] {
            bench.grants(text);
            let error = sink.start().unwrap_err().to_string();
            let why = "Linux does not say how large the buffer is that the SX1255 plays from";
            assert_eq!(error, why, "{text:?}");
            assert!(sink.stop().is_ok() && sink.refusal().is_none());
        }
        fs::remove_file(bench.granted()).unwrap();
        assert!(sink.start().is_err() && sink.stop().is_ok());
        assert_eq!((bench.aired(), sink.refusal()), (0, None));
        bench.assert_off();
        // The sound card opens a little later than the samples are written.
        bench.grants("closed\n");
        thread::scope(|scope| {
            scope.spawn(|| {
                sleep(200 * MS);
                assert_eq!(bench.aired(), 0);
                bench.grants("buffer_size: 24576\n");
            });
            sink.start().unwrap();
        });
        sink.stop().unwrap();
        assert!(bench.aired() > 0);
        bench.assert_off();
    }

    #[test]
    fn a_line_that_fails_ends_the_transmission_of_an_sx1255() {
        let bench = Bench::new();
        let mut sink = bench.alive(1e9);
        let line = Box::new(|_| Err(io::Error::other("the line failed")));
        sink.beat = Some(Beat::new(line, bench.status()));
        let t = Transmitter::with_limit(Box::new(sink), Duration::from_secs(180));
        transmit(&t, (0..10).map(|_| block()));
        assert_eq!(t.note().unwrap(), "TX: stopped: the line failed");
        bench.assert_off();
    }
}

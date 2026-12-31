//! Turns orders into IQ in a thread of its own, for a `Sink`.

use crate::{air::Order, config::Config, recheck::RECHECK, txguard::TxGuard};
use m17_phy::{Complex32, IQ_RATE, IqRate, tx::Modulator};
use m17_radio::{file::write_cs16, pluto::CHANNELS_HZ};
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// The transmitter stops here by itself, whatever it is told.
const LIMIT: Duration = Duration::from_secs(180);
/// It also stops when the next frame does not come in time.
const STARVED: Duration = Duration::from_millis(200);
/// A sink that takes longer to start has made us lose frames, the end perhaps.
/// What still waits, a second at most, is old.
const SLOW_START: Duration = Duration::from_millis(900);
/// After the limit there is time for the sink to stop. If it takes longer, the
/// thread hangs. A lost link takes many accesses that each run into their timeout,
/// and the watchdog does not wait for any of this.
const STOPPING: Duration = Duration::from_secs(40);
/// How often to call `Sink::tend`. Of the radio's own, `m17_radio::beat::TEND` is the same.
const TEND: Duration = Duration::from_millis(10);
/// How often to ask whether the last proof of the watchdog is too old.
const PAUSE: Duration = Duration::from_secs(60);
/// The board's transmit guard waits 10 s after it has switched the transmitter off, and also
/// for a write that switches it off here.
const TRIP: Duration = Duration::from_secs(11);
/// Rise and fall of the signal, in ms. Hard edges would splatter over the band.
const RAMP_MS: usize = 2;

/// Proof that transmitting is allowed: switched on in the configuration and on
/// the command line, and on a permitted channel.
#[derive(Debug)]
pub struct Permit {
    frequency_hz: u32,
}

impl Permit {
    pub fn new(config: &Config, flag: bool) -> Result<Self, String> {
        if !config.transmit.enabled {
            return Err("transmitting is off: transmit.enabled is not set".into());
        }
        if !flag {
            return Err("transmitting is off: it also needs --transmit".into());
        }
        let hz = config.radio.frequency_mhz * 1e6;
        let channel = CHANNELS_HZ
            .into_iter()
            .find(|c| (hz - f64::from(*c)).abs() < 1.0);
        match channel {
            Some(frequency_hz) => Ok(Permit { frequency_hz }),
            None => Err(format!(
                "{} MHz is not a hotspot channel, so transmitting is not allowed",
                config.radio.frequency_mhz
            )),
        }
    }

    pub fn frequency_hz(&self) -> u32 {
        self.frequency_hz
    }
}

/// Where the signal goes.
pub trait Sink: Send {
    /// How many samples a second `write` gets. It must not change.
    fn rate(&self) -> IqRate {
        IqRate::K384
    }
    fn start(&mut self) -> io::Result<()>;
    /// Wait for room, and do meanwhile what `tend` does. The amplitude is at most 1.
    fn write(&mut self, iq: &[Complex32]) -> io::Result<()>;
    /// What has to be done all the time from `start` to `stop`. It is called every few
    /// milliseconds while there is nothing to `write`. An error ends the transmission.
    fn tend(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Return when nothing is on the air any more. It is called after every
    /// `start`, even one that failed. An error says what went wrong since then.
    fn stop(&mut self) -> io::Result<()>;
    /// Why `start` would refuse now, if it would.
    fn refusal(&self) -> Option<String> {
        None
    }
    /// What has to happen before `start` is possible again.
    fn until(&self) -> &'static str {
        "the transmit watchdog passes a check"
    }
    /// See whether it still has to refuse. This may take a few seconds.
    fn check(&mut self) {}
    /// See whether it would have to refuse by now, if the last time is long ago. It is asked
    /// now and then while nothing is sent. Give up, and leave everything as it was, as soon
    /// as `wanted` says that a transmission waits.
    fn recheck(&mut self, _wanted: &dyn Fn() -> bool) {}
}

/// Writes transmissions to a file, at `IQ_RATE` and at the speed of a radio.
pub struct FileSink {
    output: BufWriter<File>,
    started: Instant,
    samples: u64,
}

impl FileSink {
    pub fn create(path: &str) -> io::Result<Self> {
        Ok(FileSink {
            output: BufWriter::new(File::create(path)?),
            started: Instant::now(),
            samples: 0,
        })
    }
}

impl Sink for FileSink {
    fn start(&mut self) -> io::Result<()> {
        (self.started, self.samples) = (Instant::now(), 0);
        Ok(())
    }

    fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
        write_cs16(&mut self.output, iq)?;
        self.samples += iq.len() as u64;
        let played = Duration::from_secs_f64(self.samples as f64 / f64::from(IQ_RATE));
        thread::sleep((self.started + played).saturating_duration_since(Instant::now()));
        Ok(())
    }

    /// 100 ms without a signal separate two transmissions.
    fn stop(&mut self) -> io::Result<()> {
        write_cs16(
            &mut self.output,
            &[Complex32::default(); IQ_RATE as usize / 10],
        )?;
        self.output.flush()
    }
}

pub struct Transmitter {
    orders: Option<SyncSender<Order>>,
    notes: Receiver<String>,
    flags: Arc<Flags>,
    /// Who is on the air for longer than this hangs.
    pub(crate) patience: Duration,
    /// How often to send `Recheck` while nothing else is sent.
    pub(crate) pause: Duration,
    /// How long to wait at first before a `Check` while it refuses.
    pub(crate) recheck: Duration,
    /// How long after a trip of the guard one more `Check` writes the registers.
    pub(crate) trip: Duration,
    /// Of the board, if the hotspot hears from it.
    pub guard: Option<TxGuard>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Flags {
    on_air: AtomicBool,
    starved: AtomicBool,
    /// All of the last transmission went out.
    complete: AtomicBool,
    /// An order of it was lost.
    lost: AtomicBool,
    refused: AtomicBool,
    /// The program ends.
    ending: AtomicBool,
}

impl Transmitter {
    /// The permit is only asked for, so that nobody can forget it.
    pub fn new(_permit: &Permit, sink: Box<dyn Sink>) -> Self {
        Self::with_limit(sink, LIMIT)
    }

    pub(crate) fn with_limit(sink: Box<dyn Sink>, limit: Duration) -> Self {
        // A second of frames: far more than ever wait.
        let (orders, inbox) = sync_channel(25);
        let (outbox, notes) = channel();
        let flags = Arc::new(Flags::default());
        let thread = thread::spawn({
            let flags = flags.clone();
            move || {
                let inbox = Inbox {
                    orders: Some(inbox),
                    flags: &flags,
                    notes: &outbox,
                };
                work(inbox.orders.as_ref().unwrap(), sink, limit, &flags, &outbox);
            }
        });
        Transmitter {
            orders: Some(orders),
            notes,
            flags,
            patience: limit + STOPPING,
            pause: PAUSE,
            recheck: RECHECK,
            trip: TRIP,
            guard: None,
            thread: Some(thread),
        }
    }

    /// Never waits. If the thread has fallen far behind, the order is lost, and
    /// the thread stops for want of it. Whether it was not lost.
    pub fn send(&self, order: Order) -> bool {
        let key = order == Order::Key;
        if key {
            // Not left over from the one before, even if this one gets nowhere.
            self.flags.starved.store(false, SeqCst);
            self.flags.complete.store(false, SeqCst);
            self.flags.lost.store(false, SeqCst);
            self.flags.on_air.store(true, SeqCst);
        }
        let sent = self
            .orders
            .as_ref()
            .is_some_and(|o| o.try_send(order).is_ok());
        if !sent {
            self.flags.lost.store(true, SeqCst);
        }
        if key && !sent {
            self.flags.on_air.store(false, SeqCst);
        }
        sent
    }

    /// Who is on the air for longer than this hangs.
    pub fn patience(&self) -> Duration {
        self.patience
    }

    /// From `Key` until the sink has stopped.
    pub fn on_air(&self) -> bool {
        self.flags.on_air.load(SeqCst)
    }

    /// Whether the last transmission stopped because the next frame did not
    /// come, and not for a fault.
    pub fn starved(&self) -> bool {
        self.flags.starved.load(SeqCst)
    }

    /// Whether all of the last transmission went out, up to its `Unkey`. Not if there is
    /// any doubt: a lost order, or a sink that reports something when it stops.
    pub fn complete(&self) -> bool {
        self.flags.complete.load(SeqCst) && !self.flags.lost.load(SeqCst)
    }

    /// Whether nothing can be transmitted until a `Check` has passed. It is known
    /// when `on_air` ends.
    pub fn refused(&self) -> bool {
        self.flags.refused.load(SeqCst)
    }

    /// What went wrong, for the log.
    pub fn note(&self) -> Option<String> {
        self.notes.try_recv().ok()
    }
}

impl Drop for Transmitter {
    fn drop(&mut self) {
        self.flags.ending.store(true, SeqCst);
        // The thread stops when nobody can send it anything any more.
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The thread's end of the queue. If the thread dies, an order it accepted just
/// before must not look like a transmission that never ends.
struct Inbox<'a> {
    orders: Option<Receiver<Order>>,
    flags: &'a Flags,
    notes: &'a Sender<String>,
}

impl Drop for Inbox<'_> {
    fn drop(&mut self) {
        // In this order: from here on `send` notices by itself.
        self.orders = None;
        self.flags.on_air.store(false, SeqCst);
        if thread::panicking() {
            let _ = self.notes.send("TX: crashed, and stays off".into());
        }
    }
}

/// Stops the sink however the transmission ends, a panic included.
struct Keyed<'a> {
    sink: &'a mut dyn Sink,
    flags: &'a Flags,
    notes: &'a Sender<String>,
    refusal: &'a mut Option<String>,
    /// It ended with `Unkey`.
    complete: bool,
}

impl Drop for Keyed<'_> {
    fn drop(&mut self) {
        let failed = self.sink.stop().err().map(|e| e.to_string());
        // Perhaps only a passing fault. The check also switches off once more.
        let ending = self.flags.ending.load(SeqCst) || thread::panicking();
        if self.sink.refusal().is_some() && !ending {
            self.sink.check();
        }
        let complete = self.complete && failed.is_none();
        self.flags.complete.store(complete, SeqCst);
        // If the check failed for the same reason, `tell` says so.
        if let Some(why) = failed.filter(|why| Some(why) != self.sink.refusal().as_ref()) {
            let _ = self.notes.send(format!("TX: {why}"));
        }
        tell(self.sink, self.refusal, self.flags, self.notes);
        self.flags.on_air.store(false, SeqCst);
    }
}

/// Passes on whether the sink refuses to start, and what is new about it.
fn tell(sink: &dyn Sink, told: &mut Option<String>, flags: &Flags, notes: &Sender<String>) {
    let refusal = sink.refusal();
    flags.refused.store(refusal.is_some(), SeqCst);
    if refusal != *told {
        let _ = notes.send(match &refusal {
            Some(why) => format!(
                "TX: transmitting is refused until {}, see docs/troubleshooting.md: {why}",
                sink.until()
            ),
            None => "TX: the transmit watchdog works, transmitting is possible".into(),
        });
        *told = refusal;
    }
}

fn work(
    orders: &Receiver<Order>,
    mut sink: Box<dyn Sink>,
    limit: Duration,
    flags: &Flags,
    notes: &Sender<String>,
) {
    let mut refusal = None;
    // Some cannot start from the beginning.
    tell(&*sink, &mut refusal, flags, notes);
    while let Ok(order) = orders.recv() {
        match order {
            Order::Key => {
                let mut keyed = Keyed {
                    sink: &mut *sink,
                    flags,
                    notes,
                    refusal: &mut refusal,
                    complete: false,
                };
                let result = transmission(orders, &mut *keyed.sink, limit, &flags.starved);
                keyed.complete = result.is_ok();
                if let Err(e) = result {
                    let _ = notes.send(format!("TX: stopped: {e}"));
                }
            }
            Order::Check => {
                sink.check();
                tell(&*sink, &mut refusal, flags, notes);
            }
            Order::Recheck => {
                // `send` says so before the order is here.
                sink.recheck(&|| flags.on_air.load(SeqCst) || flags.ending.load(SeqCst));
                tell(&*sink, &mut refusal, flags, notes);
            }
            // The rest of a transmission that failed is skipped.
            _ => {}
        }
    }
}

fn transmission(
    orders: &Receiver<Order>,
    sink: &mut dyn Sink,
    limit: Duration,
    starved: &AtomicBool,
) -> io::Result<()> {
    let started = Instant::now();
    // Everything that is counted in samples follows the rate.
    let rate = sink.rate();
    let max_samples = (limit.as_secs_f64() * f64::from(rate.hz())) as usize;
    let ramp_samples = rate.hz() as usize / 1000 * RAMP_MS;
    let ramp = |i| ramp(i, ramp_samples);
    let (mut modulator, mut samples) = (Modulator::new(rate), 0);
    let mut iq = Vec::new();
    // What was sent last.
    let mut end = Complex32::default();
    sink.start()?;
    if started.elapsed() > SLOW_START {
        return Err(io::Error::other("the radio took too long to start"));
    }
    let why = loop {
        iq.clear();
        let last = match next(orders, sink)? {
            Ok(Order::Symbols(symbols)) => {
                modulator.modulate(&symbols, &mut iq);
                false
            }
            Ok(Order::Unkey) => {
                modulator.flush(&mut iq);
                true
            }
            // Not for a transmission, but the limit below still counts.
            Ok(Order::Note(_) | Order::Check | Order::Recheck) => false,
            Ok(Order::Key) => break "a new one started",
            Err(e) => {
                starved.store(e == RecvTimeoutError::Timeout, SeqCst);
                break "the next frame did not come";
            }
        };
        // The ramp below has to fit, too.
        if samples + iq.len() + ramp_samples > max_samples || started.elapsed() > limit {
            break "the time limit was reached";
        }
        if iq.is_empty() {
            continue;
        }
        if samples == 0 {
            for (i, z) in iq.iter_mut().take(ramp_samples).enumerate() {
                *z *= ramp(i);
            }
        }
        if last {
            for (i, z) in iq.iter_mut().rev().take(ramp_samples).enumerate() {
                *z *= ramp(i);
            }
        }
        samples += iq.len();
        end = iq.last().copied().unwrap_or(end);
        // If the radio fails, there is nothing to ramp down.
        sink.write(&iq)?;
        if last {
            return Ok(());
        }
    };
    if samples > 0 {
        let fall: Vec<_> = (0..ramp_samples).rev().map(|i| end * ramp(i)).collect();
        // `stop` says what went wrong.
        let _ = sink.write(&fall);
    }
    Err(io::Error::other(why))
}

/// The next order, if it comes in time.
fn next(
    orders: &Receiver<Order>,
    sink: &mut dyn Sink,
) -> io::Result<Result<Order, RecvTimeoutError>> {
    let since = Instant::now();
    loop {
        sink.tend()?;
        let left = STARVED.saturating_sub(since.elapsed());
        match orders.recv_timeout(left.min(TEND)) {
            Err(RecvTimeoutError::Timeout) if since.elapsed() < STARVED => {}
            order => return Ok(order),
        }
    }
}

/// Raised cosine from 0 to 1, in so many samples.
fn ramp(i: usize, samples: usize) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * i as f32 / samples as f32).cos()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// In samples at `IQ_RATE`.
    const RAMP: usize = 768;

    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<(Vec<Complex32>, u32, u32)>>);

    impl Sink for Memory {
        fn start(&mut self) -> io::Result<()> {
            self.0.lock().unwrap().1 += 1;
            Ok(())
        }
        fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
            self.0.lock().unwrap().0.extend(iq);
            Ok(())
        }
        fn stop(&mut self) -> io::Result<()> {
            self.0.lock().unwrap().2 += 1;
            Ok(())
        }
    }

    struct Faulty(Memory);

    impl Sink for Faulty {
        fn start(&mut self) -> io::Result<()> {
            self.0.start()
        }
        fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
            panic!("on purpose")
        }
        fn stop(&mut self) -> io::Result<()> {
            self.0.stop()
        }
    }

    /// Takes its time to start.
    struct Slow(Memory);

    impl Sink for Slow {
        fn start(&mut self) -> io::Result<()> {
            thread::sleep(SLOW_START + Duration::from_millis(50));
            self.0.start()
        }
        fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
            self.0.write(iq)
        }
        fn stop(&mut self) -> io::Result<()> {
            self.0.stop()
        }
    }

    /// Takes samples at half the speed it should.
    struct Late(Memory);

    impl Sink for Late {
        fn start(&mut self) -> io::Result<()> {
            self.0.start()
        }
        fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
            thread::sleep(Duration::from_secs_f64(
                2.0 * iq.len() as f64 / f64::from(IQ_RATE),
            ));
            self.0.write(iq)
        }
        fn stop(&mut self) -> io::Result<()> {
            self.0.stop()
        }
    }

    /// Refuses after a transmission, until it is checked. Takes its time to stop.
    struct Refusing(Memory, Arc<Mutex<(bool, u32)>>);

    impl Sink for Refusing {
        fn start(&mut self) -> io::Result<()> {
            self.0.start()
        }
        fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
            self.0.write(iq)
        }
        fn stop(&mut self) -> io::Result<()> {
            self.0.stop()?;
            thread::sleep(Duration::from_millis(100));
            self.1.lock().unwrap().0 = true;
            Err(io::Error::other("no proof"))
        }
        fn refusal(&self) -> Option<String> {
            self.1.lock().unwrap().0.then(|| "no proof".into())
        }
        fn check(&mut self) {
            let mut state = self.1.lock().unwrap();
            *state = (state.1 == 0, state.1 + 1);
        }
    }

    /// No hard edge anywhere, also not at the beginning and the end.
    fn assert_smooth(iq: &[Complex32]) {
        assert!(iq[0].norm() < 1e-3 && iq.last().unwrap().norm() < 1e-3);
        for w in iq.windows(2) {
            assert!((w[1].norm() - w[0].norm()).abs() < 0.003);
        }
    }

    fn wait(t: &Transmitter) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while t.on_air() {
            assert!(Instant::now() < deadline, "still on the air");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn rises_and_falls_smoothly() {
        let memory = Memory::default();
        let t = Transmitter::with_limit(Box::new(memory.clone()), LIMIT);
        for order in [
            Order::Key,
            Order::Symbols(m17_sys::preamble()),
            Order::Unkey,
        ] {
            t.send(order);
        }
        wait(&t);
        let (iq, starts, stops) = memory.0.lock().unwrap().clone();
        assert_eq!((starts, stops, t.note()), (1, 1, None));
        assert!(t.complete());
        assert_eq!(iq.len(), (192 + 12) * 80);
        assert_smooth(&iq);
        assert!((iq[iq.len() / 2].norm() - 1.0).abs() < 1e-3);
    }

    #[test]
    fn stops_by_itself() {
        // Too long, starved, and abandoned.
        let limit = Duration::from_millis(400);
        let memory = Memory::default();
        let t = Transmitter::with_limit(Box::new(memory.clone()), limit);
        t.send(Order::Key);
        for _ in 0..20 {
            t.send(Order::Symbols(m17_sys::preamble()));
        }
        wait(&t);
        assert!(t.note().unwrap().contains("limit"));
        assert!(!t.starved() && !t.complete());
        // Ten frames are as long as the limit, which leaves no room to fall.
        assert_eq!(memory.0.lock().unwrap().0.len(), 9 * 192 * 80 + RAMP);

        t.send(Order::Key);
        t.send(Order::Symbols(m17_sys::preamble()));
        wait(&t);
        assert!(t.note().unwrap().contains("did not come"));
        assert!(t.starved() && !t.complete());

        t.send(Order::Key);
        t.send(Order::Symbols(m17_sys::preamble()));
        t.send(Order::Key);
        wait(&t);
        assert!(t.note().unwrap().contains("a new one"));

        t.send(Order::Key);
        t.send(Order::Symbols(m17_sys::preamble()));
        drop(t);
        let (iq, starts, stops) = memory.0.lock().unwrap().clone();
        assert_eq!((starts, stops), (4, 4));
        assert_eq!(iq.len(), 12 * 192 * 80 + 4 * RAMP);
        assert_smooth(&iq);
    }

    #[test]
    fn the_limit_counts_whatever_the_orders_are() {
        let limit = Duration::from_millis(300);
        let memory = Memory::default();
        let t = Transmitter::with_limit(Box::new(memory.clone()), limit);
        t.send(Order::Key);
        t.send(Order::Symbols(m17_sys::preamble()));
        let started = Instant::now();
        while t.on_air() {
            assert!(started.elapsed() < Duration::from_secs(2), "no limit");
            t.send(Order::Check);
            thread::sleep(Duration::from_millis(20));
        }
        assert!(t.note().unwrap().contains("limit"));
        assert_eq!(memory.0.lock().unwrap().0.len(), 192 * 80 + RAMP);
    }

    #[test]
    fn a_radio_that_failed_is_not_waited_for() {
        struct Failing(Memory);
        impl Sink for Failing {
            fn start(&mut self) -> io::Result<()> {
                self.0.start()
            }
            fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
                self.0.write(iq)?;
                Err(io::Error::other("gone"))
            }
            fn stop(&mut self) -> io::Result<()> {
                self.0.stop()
            }
        }
        let memory = Memory::default();
        let t = Transmitter::with_limit(Box::new(Failing(memory.clone())), LIMIT);
        t.send(Order::Key);
        t.send(Order::Symbols(m17_sys::preamble()));
        wait(&t);
        assert!(t.note().unwrap().contains("gone"));
        assert!(!t.complete());
        let (iq, _, stops) = memory.0.lock().unwrap().clone();
        assert_eq!((iq.len(), stops), (192 * 80, 1));
    }

    /// The thread cannot know that one is missing.
    #[test]
    fn a_transmission_with_a_lost_order_is_not_complete() {
        struct Behind(Memory);
        impl Sink for Behind {
            fn start(&mut self) -> io::Result<()> {
                self.0.start()
            }
            fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
                thread::sleep(Duration::from_millis(20));
                self.0.write(iq)
            }
            fn stop(&mut self) -> io::Result<()> {
                self.0.stop()
            }
        }
        let t = Transmitter::with_limit(Box::new(Behind(Memory::default())), LIMIT);
        // More at once than can wait, and then few enough.
        for (count, complete) in [(40, false), (5, true)] {
            t.send(Order::Key);
            for _ in 0..count {
                t.send(Order::Symbols(m17_sys::preamble()));
            }
            thread::sleep(Duration::from_millis(100));
            t.send(Order::Unkey);
            wait(&t);
            assert_eq!((t.note(), t.complete()), (None, complete));
        }
    }

    #[test]
    fn a_transmission_that_crashes_at_the_end_is_not_complete() {
        /// How often it stopped.
        struct Crashing(u32);
        impl Sink for Crashing {
            fn start(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                self.0 += 1;
                assert!(self.0 < 2, "on purpose");
                Ok(())
            }
        }
        let t = Transmitter::with_limit(Box::new(Crashing(0)), LIMIT);
        for complete in [true, false] {
            t.send(Order::Key);
            t.send(Order::Symbols(m17_sys::preamble()));
            t.send(Order::Unkey);
            wait(&t);
            assert_eq!(t.complete(), complete);
        }
    }

    #[test]
    fn says_once_that_it_refuses_and_when_that_is_over() {
        let state = Arc::default();
        let sink = Refusing(Memory::default(), Arc::clone(&state));
        let t = Transmitter::with_limit(Box::new(sink), LIMIT);
        let transmit = || {
            t.send(Order::Key);
            t.send(Order::Symbols(m17_sys::preamble()));
            t.send(Order::Unkey);
            wait(&t);
        };
        transmit();
        // It has been checked at once, and in vain.
        assert!(t.refused());
        assert_eq!(state.lock().unwrap().1, 1);
        let said = t.note().unwrap();
        assert!(said.contains("is refused") && said.ends_with(": no proof"));
        t.send(Order::Check);
        let deadline = Instant::now() + Duration::from_secs(5);
        while t.refused() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(20));
        assert!(t.note().unwrap().contains("the transmit watchdog works"));
        // Now the check after it passes at once.
        transmit();
        assert!(!t.refused());
        assert_eq!(t.note().unwrap(), "TX: no proof");
        assert_eq!(t.note(), None);
    }

    #[test]
    fn the_end_of_the_program_waits_for_no_further_check() {
        let (memory, state) = (Memory::default(), Arc::default());
        let sink = Refusing(memory.clone(), Arc::clone(&state));
        let t = Transmitter::with_limit(Box::new(sink), LIMIT);
        t.send(Order::Key);
        t.send(Order::Symbols(m17_sys::preamble()));
        t.send(Order::Unkey);
        while memory.0.lock().unwrap().2 == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        drop(t);
        assert_eq!(state.lock().unwrap().1, 0);
    }

    #[test]
    fn the_limit_is_in_seconds_and_not_only_in_samples() {
        let limit = Duration::from_millis(400);
        let memory = Memory::default();
        let t = Transmitter::with_limit(Box::new(Late(memory.clone())), limit);
        t.send(Order::Key);
        for _ in 0..20 {
            t.send(Order::Symbols(m17_sys::preamble()));
        }
        wait(&t);
        assert!(t.note().unwrap().contains("limit"));
        let (iq, _, stops) = memory.0.lock().unwrap().clone();
        assert!((iq.len() as f64) < limit.as_secs_f64() * f64::from(IQ_RATE));
        assert_smooth(&iq);
        assert_eq!(stops, 1);
    }

    /// With a sink that takes them faster than any radio, so that only their count ends it.
    #[test]
    fn at_each_rate_the_count_alone_stops_it_after_180_s() {
        struct Counting(IqRate, usize);
        impl Sink for Counting {
            fn rate(&self) -> IqRate {
                self.0
            }
            fn start(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
                self.1 += iq.len();
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        for (rate, hz) in [(IqRate::K125, 125_000), (IqRate::K384, 384_000)] {
            let (send, orders) = channel();
            // 184 s
            for _ in 0..4600 {
                send.send(Order::Symbols(m17_sys::preamble())).unwrap();
            }
            let mut sink = Counting(rate, 0);
            let started = Instant::now();
            let starved = AtomicBool::new(false);
            let end = transmission(&orders, &mut sink, LIMIT, &starved).unwrap_err();
            assert_eq!(end.to_string(), "the time limit was reached");
            assert!(started.elapsed() < LIMIT / 2, "too slow to tell");
            // One frame less than 180 s, as there has to be room for the fall of 2 ms.
            assert_eq!(sink.1, 4499 * hz / 25 + hz / 500, "{rate:?}");
        }
    }

    /// The hard edges would be three times as long, or as short.
    #[test]
    fn the_signal_rises_in_2_ms_at_each_rate() {
        for (rate, samples, all) in [
            (IqRate::K48, 96, 2040),
            // 5312.5, rounded up.
            (IqRate::K125, 250, 5313),
            (IqRate::K384, 768, 16_320),
        ] {
            struct At(IqRate, Memory);
            impl Sink for At {
                fn rate(&self) -> IqRate {
                    self.0
                }
                fn start(&mut self) -> io::Result<()> {
                    self.1.start()
                }
                fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
                    self.1.write(iq)
                }
                fn stop(&mut self) -> io::Result<()> {
                    self.1.stop()
                }
            }
            let memory = Memory::default();
            let t = Transmitter::with_limit(Box::new(At(rate, memory.clone())), LIMIT);
            t.send(Order::Key);
            t.send(Order::Symbols(m17_sys::preamble()));
            t.send(Order::Unkey);
            wait(&t);
            let iq = memory.0.lock().unwrap().0.clone();
            // A frame of 40 ms, and 2.5 ms until the filters have run out.
            assert_eq!(iq.len(), all);
            let half = |z: &Complex32| (z.norm() - 0.5).abs() < 0.03;
            for at in [samples / 2, iq.len() - 1 - samples / 2] {
                assert!(half(&iq[at]), "{rate:?}: {}", iq[at]);
            }
            assert!((iq[samples].norm() - 1.0).abs() < 1e-3);
        }
    }

    /// Whatever it waits for, and no longer than it transmits.
    #[test]
    fn the_sink_is_tended_all_the_time() {
        struct Tended(Arc<Mutex<Vec<Instant>>>, bool);
        impl Sink for Tended {
            fn start(&mut self) -> io::Result<()> {
                self.1 = true;
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                Ok(())
            }
            fn tend(&mut self) -> io::Result<()> {
                assert!(self.1, "nothing is transmitted");
                self.0.lock().unwrap().push(Instant::now());
                match self.0.lock().unwrap().len() {
                    ..60 => Ok(()),
                    _ => Err(io::Error::other("the line failed")),
                }
            }
            fn stop(&mut self) -> io::Result<()> {
                self.1 = false;
                Ok(())
            }
        }
        let times = Arc::<Mutex<Vec<_>>>::default();
        let t = Transmitter::with_limit(Box::new(Tended(times.clone(), false)), LIMIT);
        t.send(Order::Key);
        for _ in 0..3 {
            t.send(Order::Symbols(m17_sys::preamble()));
            thread::sleep(Duration::from_millis(150));
        }
        t.send(Order::Unkey);
        wait(&t);
        assert_eq!(t.note(), None);
        let count = times.lock().unwrap().len();
        assert!((25..60).contains(&count), "{count}");
        let longest = |t: &[Instant]| t.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        assert!(longest(&times.lock().unwrap()) < Duration::from_millis(60));
        t.send(Order::Key);
        for _ in 0..20 {
            t.send(Order::Symbols(m17_sys::preamble()));
            thread::sleep(Duration::from_millis(40));
        }
        wait(&t);
        assert_eq!(t.note().unwrap(), "TX: stopped: the line failed");
    }

    #[test]
    fn a_panic_still_stops_the_sink() {
        // Often, because the second order has to meet the thread while it dies.
        for _ in 0..200 {
            let memory = Memory::default();
            let t = Transmitter::with_limit(Box::new(Faulty(memory.clone())), LIMIT);
            t.send(Order::Key);
            t.send(Order::Symbols(m17_sys::preamble()));
            wait(&t);
            assert_eq!(memory.0.lock().unwrap().2, 1);
            t.send(Order::Key);
            wait(&t);
        }
    }

    #[test]
    fn a_slow_start_sends_nothing_old() {
        let memory = Memory::default();
        let t = Transmitter::with_limit(Box::new(Slow(memory.clone())), LIMIT);
        t.send(Order::Key);
        for _ in 0..30 {
            t.send(Order::Symbols(m17_sys::preamble()));
        }
        t.send(Order::Unkey);
        wait(&t);
        assert!(t.note().unwrap().contains("too long to start"));
        let (iq, starts, stops) = memory.0.lock().unwrap().clone();
        assert_eq!((iq.len(), starts, stops), (0, 1, 1));
    }

    #[test]
    fn a_permit_needs_everything() {
        let config = |enabled, mhz| {
            Config::parse(&format!(
                "callsign = \"W1AW\"\n[radio]\nfrequency_mhz = {mhz}\n[transmit]\nenabled = {enabled}"
            ))
            .unwrap()
        };
        for hz in CHANNELS_HZ {
            let mhz = f64::from(hz) / 1e6;
            let permit = Permit::new(&config(true, format!("{mhz:?}")), true).unwrap();
            assert_eq!(permit.frequency_hz(), hz);
        }
        let ok = || "441.150".to_string();
        assert!(Permit::new(&config(false, ok()), true).is_err());
        assert!(Permit::new(&config(true, ok()), false).is_err());
        for mhz in [
            "441.000",
            "441.155",
            "441.15001",
            "436.000",
            "433.0",
            "146.52",
        ] {
            assert!(
                Permit::new(&config(true, mhz.into()), true).is_err(),
                "{mhz}"
            );
        }
        let default = Config::parse("callsign = \"W1AW\"").unwrap();
        assert!(Permit::new(&default, true).is_err());
    }
}

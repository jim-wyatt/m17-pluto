//! Turns orders into IQ in a thread of its own, for a `Sink`.

use crate::{air::Order, config::Config};
use m17_phy::{Complex32, IQ_RATE, tx::Modulator};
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
/// Rise and fall of the signal. Hard edges would splatter over the band.
const RAMP: usize = (IQ_RATE * 0.002) as usize;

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

/// Where the signal goes, at `IQ_RATE`.
pub trait Sink: Send {
    fn start(&mut self) -> io::Result<()>;
    /// Wait for room. The amplitude is at most 1.
    fn write(&mut self, iq: &[Complex32]) -> io::Result<()>;
    /// Return when nothing is on the air any more. It is called after every
    /// `start`, even one that failed. An error says what went wrong since then.
    fn stop(&mut self) -> io::Result<()>;
}

/// Writes transmissions to a file, at the speed of a radio.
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
    on_air: Arc<AtomicBool>,
    starved: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Transmitter {
    /// The permit is only asked for, so that nobody can forget it.
    pub fn new(_permit: &Permit, sink: Box<dyn Sink>) -> Self {
        Self::with_limit(sink, LIMIT)
    }

    fn with_limit(sink: Box<dyn Sink>, limit: Duration) -> Self {
        // A second of frames: far more than ever wait.
        let (orders, inbox) = sync_channel(25);
        let (outbox, notes) = channel();
        let on_air = Arc::new(AtomicBool::new(false));
        let starved = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let (on_air, starved) = (on_air.clone(), starved.clone());
            move || {
                let inbox = Inbox {
                    orders: Some(inbox),
                    on_air: &on_air,
                    notes: &outbox,
                };
                work(
                    inbox.orders.as_ref().unwrap(),
                    sink,
                    limit,
                    (&on_air, &starved),
                    &outbox,
                );
            }
        });
        Transmitter {
            orders: Some(orders),
            notes,
            on_air,
            starved,
            thread: Some(thread),
        }
    }

    /// Never waits. If the thread has fallen far behind, the order is lost, and
    /// the thread stops for want of it.
    pub fn send(&self, order: Order) {
        let key = order == Order::Key;
        if key {
            // Not left over from the one before, even if this one gets nowhere.
            self.starved.store(false, SeqCst);
            self.on_air.store(true, SeqCst);
        }
        let sent = self
            .orders
            .as_ref()
            .is_some_and(|o| o.try_send(order).is_ok());
        if key && !sent {
            self.on_air.store(false, SeqCst);
        }
    }

    /// From `Key` until the sink has stopped.
    pub fn on_air(&self) -> bool {
        self.on_air.load(SeqCst)
    }

    /// Whether the last transmission stopped because the next frame did not
    /// come, and not for a fault.
    pub fn starved(&self) -> bool {
        self.starved.load(SeqCst)
    }

    /// What went wrong, for the log.
    pub fn note(&self) -> Option<String> {
        self.notes.try_recv().ok()
    }
}

impl Drop for Transmitter {
    fn drop(&mut self) {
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
    on_air: &'a AtomicBool,
    notes: &'a Sender<String>,
}

impl Drop for Inbox<'_> {
    fn drop(&mut self) {
        // In this order: from here on `send` notices by itself.
        self.orders = None;
        self.on_air.store(false, SeqCst);
        if thread::panicking() {
            let _ = self.notes.send("TX: crashed, and stays off".into());
        }
    }
}

/// Stops the sink however the transmission ends, a panic included.
struct Keyed<'a> {
    sink: &'a mut dyn Sink,
    on_air: &'a AtomicBool,
    notes: &'a Sender<String>,
}

impl Drop for Keyed<'_> {
    fn drop(&mut self) {
        if let Err(e) = self.sink.stop() {
            let _ = self.notes.send(format!("TX: {e}"));
        }
        self.on_air.store(false, SeqCst);
    }
}

fn work(
    orders: &Receiver<Order>,
    mut sink: Box<dyn Sink>,
    limit: Duration,
    (on_air, starved): (&AtomicBool, &AtomicBool),
    notes: &Sender<String>,
) {
    while let Ok(order) = orders.recv() {
        // The rest of a transmission that failed is skipped.
        if order == Order::Key {
            let keyed = Keyed {
                sink: &mut *sink,
                on_air,
                notes,
            };
            if let Err(e) = transmission(orders, &mut *keyed.sink, limit, starved) {
                let _ = notes.send(format!("TX: stopped: {e}"));
            }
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
    let max_samples = (limit.as_secs_f64() * f64::from(IQ_RATE)) as usize;
    let (mut modulator, mut samples) = (Modulator::default(), 0);
    let mut iq = Vec::new();
    sink.start()?;
    if started.elapsed() > SLOW_START {
        return Err(io::Error::other("the radio took too long to start"));
    }
    loop {
        iq.clear();
        let last = match orders.recv_timeout(STARVED) {
            Ok(Order::Symbols(symbols)) => {
                modulator.modulate(&symbols, &mut iq);
                false
            }
            Ok(Order::Unkey) => {
                modulator.flush(&mut iq);
                true
            }
            Ok(Order::Note(_)) => continue,
            Ok(Order::Key) => return Err(io::Error::other("a new one started")),
            Err(e) => {
                starved.store(e == RecvTimeoutError::Timeout, SeqCst);
                return Err(io::Error::other("the next frame did not come"));
            }
        };
        if samples + iq.len() > max_samples || started.elapsed() > limit {
            return Err(io::Error::other("the time limit was reached"));
        }
        if samples == 0 {
            for (i, z) in iq.iter_mut().take(RAMP).enumerate() {
                *z *= ramp(i);
            }
        }
        if last {
            for (i, z) in iq.iter_mut().rev().take(RAMP).enumerate() {
                *z *= ramp(i);
            }
        }
        samples += iq.len();
        sink.write(&iq)?;
        if last {
            return Ok(());
        }
    }
}

/// Raised cosine from 0 to 1.
fn ramp(i: usize) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * i as f32 / RAMP as f32).cos()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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
        assert_eq!(iq.len(), (192 + 12) * 80);
        assert!(iq[0].norm() < 1e-3 && iq.last().unwrap().norm() < 1e-3);
        for w in iq.windows(2) {
            assert!((w[1].norm() - w[0].norm()).abs() < 0.003);
        }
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
        assert!(!t.starved());
        assert_eq!(memory.0.lock().unwrap().0.len(), 10 * 192 * 80);

        t.send(Order::Key);
        t.send(Order::Symbols(m17_sys::preamble()));
        wait(&t);
        assert!(t.note().unwrap().contains("did not come"));
        assert!(t.starved());

        t.send(Order::Key);
        drop(t);
        let (_, starts, stops) = *memory.0.lock().unwrap();
        assert_eq!((starts, stops), (3, 3));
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
        assert_eq!(stops, 1);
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

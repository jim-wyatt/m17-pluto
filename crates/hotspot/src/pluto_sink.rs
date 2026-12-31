//! Transmits with a Pluto.

use crate::{
    config::Config,
    transmitter::{Permit, Sink},
};
use m17_phy::Complex32;
use m17_radio::{
    hardware::Hardware,
    pluto::{Pluto, TxSettings, WatchdogProof},
};
use std::{
    io,
    sync::{
        Arc,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread::{self, JoinHandle},
};

/// Connects anew for each transmission, so that it does not matter if the device
/// was away in between. The connection cannot move between threads, so it lives
/// in one of its own.
pub struct PlutoSink<H: Hardware = iio::Context> {
    connect: Connect<H>,
    settings: TxSettings,
    /// For the next transmission, or why there can be none.
    proof: Result<WatchdogProof, String>,
    running: Option<Running>,
}

type Connect<H> = Arc<dyn Fn() -> Result<Pluto<H>, iio::Error> + Send + Sync>;
type Running = (SyncSender<Vec<Complex32>>, JoinHandle<Finished>);
/// See `Transmission::finish`.
type Finished = Result<(bool, Result<WatchdogProof, iio::Error>), iio::Error>;

impl PlutoSink {
    /// Refuses a board that would go on transmitting without us.
    pub fn new(permit: &Permit, config: &Config) -> Result<Self, String> {
        let uri = config.radio.uri.clone();
        Self::with(permit, config, Arc::new(move || Pluto::connect(&uri)))
    }
}

impl<H: Hardware + 'static> PlutoSink<H> {
    fn with(permit: &Permit, config: &Config, connect: Connect<H>) -> Result<Self, String> {
        let settings = TxSettings {
            channel_hz: permit.frequency_hz(),
            ppm: config.radio.ppm,
            gain_db: config.transmit.gain_db,
        };
        let proof = connect()
            .map_err(|e| format!("{e}; {}", config.radio.advice()))?
            .check_watchdog(&settings)
            .map_err(|e| e.to_string())?;
        Ok(PlutoSink {
            connect,
            settings,
            proof: Ok(proof),
            running: None,
        })
    }
}

impl<H: Hardware + 'static> Sink for PlutoSink<H> {
    fn start(&mut self) -> io::Result<()> {
        if let Some(why) = self.refusal() {
            return Err(io::Error::other(why));
        }
        // The end of this transmission gives the next one.
        let used = Err("the last transmission failed".into());
        let proof = std::mem::replace(&mut self.proof, used).map_err(io::Error::other)?;
        // One block waits here, and the rest in the device.
        let (send, blocks) = sync_channel(1);
        let (ready, started) = sync_channel(1);
        let (connect, settings) = (self.connect.clone(), self.settings);
        let thread = thread::spawn(move || {
            let result = transmit(&connect, &settings, proof, &ready, &blocks);
            // Before `ready`, so that after a failed `start` no block is taken.
            drop(blocks);
            drop(ready);
            result
        });
        self.running = Some((send, thread));
        // If it fails, `stop` says why.
        started.recv().map_err(|_| failed())
    }

    fn write(&mut self, iq: &[Complex32]) -> io::Result<()> {
        let (blocks, _) = self.running.as_ref().ok_or_else(failed)?;
        blocks.send(iq.to_vec()).map_err(|_| failed())
    }

    fn stop(&mut self) -> io::Result<()> {
        let Some((blocks, thread)) = self.running.take() else {
            return Ok(());
        };
        // It finishes when there can be no more blocks.
        drop(blocks);
        let (gaps, proof) = thread
            .join()
            .map_err(|_| io::Error::other("the radio's thread crashed"))?
            .map_err(io::Error::other)?;
        self.proof = proof.map_err(|e| e.to_string());
        if let Err(why) = &self.proof {
            return Err(io::Error::other(why.clone()));
        }
        if gaps {
            return Err(io::Error::other("samples came too late, leaving gaps"));
        }
        Ok(())
    }

    fn refusal(&self) -> Option<String> {
        self.proof.as_ref().err().cloned()
    }

    /// With a connection of its own, which also switches off once more.
    fn check(&mut self) {
        let proof = (self.connect)().and_then(|pluto| pluto.check_watchdog(&self.settings));
        self.proof = proof.map_err(|e| e.to_string());
    }
}

fn failed() -> io::Error {
    io::Error::other("the radio failed")
}

fn transmit<H: Hardware>(
    connect: &Connect<H>,
    settings: &TxSettings,
    proof: WatchdogProof,
    ready: &SyncSender<()>,
    blocks: &Receiver<Vec<Complex32>>,
) -> Finished {
    let pluto = connect()?;
    let mut transmission = pluto.transmit(settings, proof)?;
    let _ = ready.send(());
    for iq in blocks {
        transmission.write(&iq)?;
    }
    transmission.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        air::{Air, Order},
        bert_tx::{Stop, send},
        fake::{Fake, Fault},
        packets::PacketRefusal,
        transmitter::Transmitter,
    };
    use m17_net::packet::PacketDatagram;
    use m17_phy::IQ_RATE;
    use std::{
        cell::Cell,
        time::{Duration, Instant},
    };

    fn sink(fake: &Fake) -> Result<PlutoSink<Fake>, String> {
        let text = "callsign = \"W1AW\"\n[transmit]\nenabled = true\ngain_db = -40.0";
        let config = Config::parse(text).unwrap();
        let permit = Permit::new(&config, true).unwrap();
        let fake = fake.clone();
        PlutoSink::with(&permit, &config, Arc::new(move || Pluto::new(fake.clone())))
    }

    #[test]
    fn a_board_without_a_watchdog_is_refused() {
        let fake = Fake::new(1);
        fake.board().watchdog = None;
        let error = sink(&fake).err().unwrap();
        assert!(error.contains("watchdog is not running"), "{error}");
        assert!(fake.board().is_off());
    }

    #[test]
    fn transmits_on_the_board_and_switches_it_off() {
        let fake = Fake::new(1);
        let mut sink = sink(&fake).unwrap();
        assert!(fake.board().is_off() && fake.board().on_air.is_empty());
        let iq = vec![Complex32::new(0.0, 1.0); 5000];
        for cut in [false, true] {
            fake.board().aired.clear();
            sink.start().unwrap();
            sink.write(&iq).unwrap();
            if cut {
                fake.board().switch_off();
            }
            assert_eq!(sink.stop().is_err(), cut);
            let board = fake.board();
            let sent = board.aired.iter().filter(|&&z| z == (0.0, 0.7)).count();
            assert_eq!(sent, if cut { 0 } else { iq.len() });
            assert!(board.is_off() && board.mistakes.is_empty());
        }
    }

    fn transmit_once(t: &Transmitter) {
        for order in [
            Order::Key,
            Order::Symbols(m17_sys::preamble()),
            Order::Unkey,
        ] {
            t.send(order);
        }
        wait(|| !t.on_air());
    }

    fn wait(mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn without_a_watchdog_one_transmission_is_the_last() {
        let fake = Fake::new(1);
        let sink = Box::new(sink(&fake).unwrap());
        let t = Transmitter::with_limit(sink, Duration::from_secs(180));
        transmit_once(&t);
        assert!(!t.refused());
        assert_eq!((t.note(), fake.board().on_air.len()), (None, 1));

        fake.board().watchdog = None;
        transmit_once(&t);
        assert!(t.refused());
        let said = t.note().unwrap();
        assert!(
            said.contains("transmitting is refused") && said.contains("watchdog is not running")
        );
        assert_eq!((t.note(), fake.board().on_air.len()), (None, 2));

        transmit_once(&t);
        assert!(t.note().unwrap().contains("watchdog is not running"));
        assert_eq!((t.note(), fake.board().on_air.len()), (None, 2));

        fake.board().watchdog = Some(Duration::from_millis(500));
        t.send(Order::Check);
        wait(|| !t.refused());
        transmit_once(&t);
        assert!(t.note().unwrap().contains("the transmit watchdog works"));
        assert_eq!((t.note(), fake.board().on_air.len()), (None, 3));
        assert!(fake.board().is_off() && fake.board().mistakes.is_empty());
    }

    /// After a packet the watchdog is checked, as after every transmission. If that
    /// fails, the next packet is not even queued.
    #[test]
    fn a_packet_ends_with_a_check_of_the_watchdog() {
        let fake = Fake::new(1);
        let sink = Box::new(sink(&fake).unwrap());
        let t = Transmitter::with_limit(sink, Duration::from_secs(180));
        let lsf = m17_sys::Lsf::new("N0CALL", "W1AW", 0).unwrap();
        let packet = PacketDatagram::new(lsf, b"\x05Hi\0".to_vec()).unwrap();
        for watchdog in [Some(Duration::from_millis(500)), None] {
            // Another one each time, as nobody wants to wait for the gap here.
            let mut air = Air::new("W1AW", None, 0).unwrap().with_packets(&[5], 1);
            let sent = fake.board().on_air.len();
            let bites = fake.board().bites;
            fake.board().watchdog = watchdog;
            assert!(air.packet(Instant::now(), &packet).is_ok());
            let mut orders = Vec::new();
            wait(|| {
                air.poll(Instant::now(), &mut orders);
                orders.contains(&Order::Unkey)
            });
            for order in orders {
                if !matches!(order, Order::Note(_)) {
                    t.send(order);
                }
            }
            wait(|| !t.on_air());
            // Without the proof it may have gone wrong.
            assert_eq!(t.complete(), watchdog.is_some());
            air.finished(Instant::now());
            air.set_refused(t.refused());
            let board = fake.board();
            assert_eq!(board.on_air.len(), sent + 1);
            assert!(board.is_off() && board.mistakes.is_empty());
            assert_eq!(board.bites > bites, watchdog.is_some());
            let next = air.packet(Instant::now(), &packet);
            match watchdog {
                Some(_) => assert!(next.is_ok()),
                None => assert_eq!(next, Err(PacketRefusal::Watchdog)),
            }
        }
    }

    /// Two transmissions and a check, with each fault at each step. The next one is
    /// possible only if the watchdog has acted since the last.
    #[test]
    fn whatever_goes_wrong_the_next_one_needs_a_watchdog() {
        let iq = vec![Complex32::new(0.0, 1.0); 5000];
        for watchdog in [None, Some(Duration::from_millis(500))] {
            for fault in [
                Fault::Refused,
                Fault::Late,
                Fault::Ignored,
                Fault::Altered,
                Fault::Starved,
                Fault::Unwatched,
                Fault::Gone,
            ] {
                let (mut step, mut steps) = (0, 1);
                while step < steps {
                    let fake = Fake::new(2);
                    let mut sink = sink(&fake).unwrap();
                    let start = fake.board().log.len();
                    fake.board().watchdog = watchdog;
                    fake.board().fault = Some((start + step, fault));
                    let what = |fake: &Fake| {
                        let entry = fake.board().log.get(start + step).cloned();
                        format!("{watchdog:?}, {fault:?} at {entry:?}")
                    };
                    for _ in 0..2 {
                        let before = {
                            let board = fake.board();
                            (board.bites, board.on_air.len())
                        };
                        let refused = sink.refusal().is_some();
                        if sink.start().is_ok() {
                            let _ = sink.write(&iq);
                        }
                        let _ = sink.stop();
                        let sent = fake.board().on_air.len() > before.1;
                        assert!(!(refused && sent), "{}", what(&fake));
                        if sink.refusal().is_some() {
                            sink.check();
                        }
                        let proven = fake.board().bites > before.0;
                        let allowed = refused || proven || sink.refusal().is_some();
                        assert!(allowed, "{}", what(&fake));
                    }
                    let board = fake.board();
                    // A last write that lies is not noticed, nor is one that sets
                    // a little less attenuation just before the oscillator goes off.
                    let lied = matches!(fault, Fault::Gone | Fault::Altered);
                    let fine = board.is_off() && board.mistakes.is_empty();
                    assert!(fine || lied, "{fault:?} at {step}: {:?}", board.mistakes);
                    (step, steps) = (step + 1, board.log.len() - start);
                }
                assert!(step > 60);
            }
        }
    }

    /// The bench tool `bert_tx` goes the hotspot's way: it cannot transmit for longer.
    #[test]
    fn a_bit_error_rate_test_is_cut_off_after_180_s() {
        const FRAME: usize = m17_sys::FRAME_SYMBOLS * 80;
        for (seconds, cut) in [(2, false), (200, true)] {
            let fake = Fake::new(1);
            let text = "callsign = \"W1AW\"\n[transmit]\nenabled = true";
            let permit = Permit::new(&Config::parse(text).unwrap(), true).unwrap();
            let t = Transmitter::new(&permit, Box::new(sink(&fake).unwrap()));
            let aired = Cell::new(0);
            // Not kept: they are half a gigabyte.
            let count = || aired.set(aired.get() + fake.board().aired.drain(..).len());
            // Faster than a real one, but the limit counts samples, too. Fewer frames are
            // under way than the transmitter's queue holds.
            let mut asked = 0;
            let pace = |n: u32| {
                asked = n as usize;
                wait(|| {
                    count();
                    n as usize <= aired.get() / FRAME + 20 || !t.on_air()
                });
            };
            let result = send(&t, 25 * seconds, &Stop::default(), pace);
            count();
            let board = fake.board();
            assert!(board.is_off() && board.mistakes.is_empty());
            assert_eq!(board.on_air.len(), 1);
            // With the silence before and after it.
            let time = aired.get() as f64 / f64::from(IQ_RATE);
            if cut {
                let error = result.unwrap_err();
                assert!(error.contains("the time limit was reached"), "{error}");
                assert!(!error.contains("lost"), "{error}");
                assert!((179.9..180.3).contains(&time), "{time} s");
                // The tool notices, and does not go on for the 20 s that are left.
                assert!(asked < 25 * 182, "{asked}");
            } else {
                assert_eq!(result, Ok(25 * seconds));
                assert!((2.08..2.5).contains(&time), "{time} s");
            }
        }
    }

    /// Nor does it wait for ever for a thread that hangs.
    #[test]
    fn a_bit_error_rate_test_gives_up_as_the_hotspot_does() {
        struct Hangs;
        impl Sink for Hangs {
            fn start(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                loop {
                    thread::park();
                }
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut t = Transmitter::with_limit(Box::new(Hangs), Duration::from_secs(180));
        assert_eq!(t.patience(), Duration::from_secs(220));
        t.patience = Duration::from_millis(300);
        let start = Instant::now();
        let result = send(&t, 5, &Stop::default(), |_| {});
        assert!(result.unwrap_err().contains("does not come to an end"));
        assert!(start.elapsed() >= t.patience && t.on_air());
        // Dropping it would wait for the thread.
        std::mem::forget(t);
    }

    #[test]
    fn a_start_without_the_device_says_what_to_try() {
        let text = "callsign = \"W1AW\"\n[transmit]\nenabled = true";
        let mut config = Config::parse(text).unwrap();
        config.radio.uri = "nonsense:".into();
        let permit = Permit::new(&config, true).unwrap();
        let error = PlutoSink::new(&permit, &config).err().unwrap();
        assert!(error.contains("iio_info -u nonsense:"), "{error}");
    }

    #[test]
    fn a_missing_device_is_an_error_with_a_reason() {
        let settings = TxSettings {
            channel_hz: 441_150_000,
            ppm: 0.0,
            gain_db: -89.75,
        };
        let pluto = Pluto::new(Fake::new(1)).unwrap();
        let mut sink = PlutoSink {
            connect: Arc::new(|| Pluto::connect("nonsense:")),
            settings,
            proof: Ok(pluto.check_watchdog(&settings).unwrap()),
            running: None,
        };
        assert!(sink.start().is_err());
        assert!(sink.write(&[Complex32::default()]).is_err());
        assert!(sink.stop().unwrap_err().to_string().contains("nonsense:"));
        assert!(sink.stop().is_ok());
        // There is no proof any more, and none to be had.
        sink.check();
        assert!(sink.refusal().unwrap().contains("nonsense:"));
        assert!(sink.start().unwrap_err().to_string().contains("nonsense:"));
    }
}

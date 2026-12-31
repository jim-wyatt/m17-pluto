//! Where the radio signal comes from. Each source runs in a thread of its own
//! and sends what it receives through a channel.

use crate::{config::Radio, print_line, txguard::TxGuard};
use m17_phy::{
    Complex32, IQ_RATE, IqRate,
    mixer::Mixer,
    resample::Resampler,
    rx::{Event, Receiver},
};
use m17_radio::{
    file::{self, Format},
    hardware::Hardware,
    pluto::{Pluto, SAMPLE_RATE, Settings, tuning},
};
use std::{
    fmt::Display,
    fs::File,
    io::{self, BufReader},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{Receiver as Channel, SyncSender, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

// A Pluto's processor is 32-bit ARM. It has little room, and no place for this board.
#[cfg(not(target_arch = "arm"))]
pub mod board;

/// Wait before trying a lost device again.
const RECONNECT: Duration = Duration::from_secs(5);
/// Many seconds' worth.
const QUEUE: usize = 1024;
/// While the radio works there is a sign of life every second. After this long
/// without one, the thread hangs.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    Radio(Event),
    /// The radio works. Says which one it is.
    Connected(String),
    /// The radio does not work, and why. Sent after every attempt.
    Failed(String),
    /// Samples keep coming.
    Alive,
    /// Samples were lost.
    Overrun,
    /// Something for the log.
    Note(String),
    /// Something was found out on which it depends whether the radio may transmit.
    Judged,
    /// The recording is over.
    Finished,
}

pub struct Source {
    pub events: Channel<Heard>,
    /// How long a radio that works may be silent before it hangs.
    pub(crate) patience: Duration,
    /// Of the board, if the hotspot hears from it. `run` says what is new about it.
    pub guard: Option<TxGuard>,
    thread: Option<JoinHandle<()>>,
    switches: Arc<Switches>,
}

#[derive(Default)]
pub(crate) struct Switches {
    pub(crate) stop: AtomicBool,
    deaf: AtomicBool,
}

impl Source {
    pub(crate) fn spawn(work: impl FnOnce(&SyncSender<Heard>, &Switches) + Send + 'static) -> Self {
        let (send, events) = sync_channel(QUEUE);
        let switches = Arc::new(Switches::default());
        let thread = thread::spawn({
            let switches = switches.clone();
            move || work(&send, &switches)
        });
        Source {
            events,
            patience: PATIENCE,
            guard: None,
            thread: Some(thread),
            switches,
        }
    }

    /// Ignore the signal, because it is our own.
    pub fn set_deaf(&self, deaf: bool) {
        self.switches.deaf.store(deaf, Relaxed);
    }

    /// The Pluto of the configuration, which may come and go. Its transmitter is
    /// switched off each time it connects.
    pub fn pluto(radio: Radio) -> Self {
        Self::again_and_again(
            || true,
            move |send, switches| {
                Pluto::connect(&radio.uri)
                    .and_then(|p| listen(&p, &radio, send, switches))
                    .map_err(|e| e.to_string())
            },
        )
    }

    /// The same for an SX1255, which the transmitter gets from `shared`.
    #[cfg(not(target_arch = "arm"))]
    pub fn board(radio: Radio, shared: board::Shared) -> Self {
        // Without its supply it would fail each time.
        let guard = shared.guard.clone();
        let supplied = move || {
            !guard
                .as_ref()
                .is_some_and(|guard| guard.stuck(Instant::now()))
        };
        Self::again_and_again(supplied, move |send, switches| {
            board::connect(&radio, &shared, send, switches).map_err(|e| e.to_string())
        })
    }

    /// Not while it is not `worth` it.
    fn again_and_again(
        worth: impl Fn() -> bool + Send + 'static,
        listen: impl Fn(&SyncSender<Heard>, &Switches) -> Result<(), String> + Send + 'static,
    ) -> Self {
        Self::spawn(move |send, switches| {
            while !switches.stop.load(Relaxed) {
                if worth()
                    && let Err(e) = listen(send, switches)
                {
                    deliver(send, Heard::Failed(e));
                }
                let until = Instant::now() + RECONNECT;
                while Instant::now() < until && !switches.stop.load(Relaxed) {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        })
    }

    /// A recording, played at its own speed.
    pub fn recording(path: &str, format: Format, rate: u32, offset_hz: f64) -> io::Result<Self> {
        if rate == 0 || !offset_hz.is_finite() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let mut input = BufReader::new(File::open(path)?);
        Ok(Self::spawn(move |send, switches| {
            let mut mixer = Mixer::new(offset_hz, rate.into());
            let mut resampler = Resampler::new(rate, IQ_RATE as u32);
            let mut listener = Listener::new(send, &switches.deaf, IqRate::K384);
            let block = (rate / 25).max(1) as usize;
            let (start, mut samples) = (Instant::now(), 0u64);
            while !switches.stop.load(Relaxed) {
                let mut iq = match file::read(&mut input, format, block) {
                    Ok(iq) if !iq.is_empty() => iq,
                    Ok(_) => break,
                    Err(e) => {
                        deliver(send, Heard::Note(format!("recording: {e}")));
                        break;
                    }
                };
                samples += iq.len() as u64;
                mixer.process(&mut iq);
                let mut resampled = Vec::new();
                resampler.process(&iq, &mut resampled);
                listener.process(&resampled);
                let due = start + Duration::from_secs_f64(samples as f64 / f64::from(rate));
                thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            drop(listener);
            let _ = send.send(Heard::Finished);
        }))
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.switches.stop.store(true, Relaxed);
        // The thread may be waiting for room in the queue.
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) {
            let _ = self.events.recv_timeout(Duration::from_millis(10));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Until it is told to stop, or the radio fails. Fails itself if it cannot begin.
fn listen<H: Hardware>(
    pluto: &Pluto<H>,
    radio: &Radio,
    send: &SyncSender<Heard>,
    switches: &Switches,
) -> Result<(), iio::Error> {
    let tuning = tuning(radio.frequency_mhz * 1e6, radio.ppm);
    let mut input = pluto.receive(&Settings {
        lo_hz: tuning.rx_lo_hz,
        gain: radio.gain(),
    })?;
    deliver(send, Heard::Connected(pluto.describe()));
    let mut mixer = Mixer::new(tuning.rx_shift_hz, SAMPLE_RATE.into());
    follow(send, switches, IqRate::K384, |iq, second| {
        input.read(iq)?;
        let overrun = second && input.overflowed()?;
        mixer.process(iq);
        Ok::<_, iio::Error>(overrun)
    });
    Ok(())
}

/// Listens until it is told to stop, or there is nothing more to read. `read` appends 40 ms
/// at `rate`, with the channel in the middle. Once a second it is told so, and says
/// whether samples were lost.
fn follow<E: Display>(
    send: &SyncSender<Heard>,
    switches: &Switches,
    rate: IqRate,
    mut read: impl FnMut(&mut Vec<Complex32>, bool) -> Result<bool, E>,
) {
    let mut listener = Listener::new(send, &switches.deaf, rate);
    let mut iq = Vec::new();
    for block in 1u64.. {
        if switches.stop.load(Relaxed) {
            break;
        }
        iq.clear();
        let second = block.is_multiple_of(25);
        let overrun = match read(&mut iq, second) {
            Ok(overrun) => overrun,
            Err(e) => {
                // Now, as closing a lost connection can take long.
                listener.end();
                deliver(send, Heard::Failed(e.to_string()));
                break;
            }
        };
        listener.process(&iq);
        if second {
            deliver(send, Heard::Alive);
        }
        if overrun {
            deliver(send, Heard::Overrun);
        }
    }
}

/// Every transmission it reports the start of gets an end.
struct Listener<'a> {
    rate: IqRate,
    receiver: Receiver,
    /// In the middle of a transmission.
    active: bool,
    send: &'a SyncSender<Heard>,
    deaf: &'a AtomicBool,
}

impl<'a> Listener<'a> {
    fn new(send: &'a SyncSender<Heard>, deaf: &'a AtomicBool, rate: IqRate) -> Self {
        Listener {
            rate,
            receiver: Receiver::new(rate),
            active: false,
            send,
            deaf,
        }
    }

    fn process(&mut self, iq: &[Complex32]) {
        if self.deaf.load(Relaxed) {
            // Start afresh afterwards. Somebody who is talking by then is
            // picked up in the middle.
            self.end();
            self.receiver = Receiver::new(self.rate);
            return;
        }
        let mut events = Vec::new();
        self.receiver.process(iq, &mut events);
        for event in events {
            self.active = !matches!(event, Event::End { .. });
            deliver(self.send, Heard::Radio(event));
        }
    }

    fn end(&mut self) {
        if std::mem::take(&mut self.active) {
            deliver(self.send, Heard::Radio(Event::End { timed_out: true }));
        }
    }
}

impl Drop for Listener<'_> {
    fn drop(&mut self) {
        self.end();
    }
}

/// Never wait: the radio does not.
fn deliver(send: &SyncSender<Heard>, heard: Heard) {
    match send.try_send(heard) {
        Ok(()) | Err(TrySendError::Disconnected(_)) => {}
        Err(TrySendError::Full(_)) => print_line(
            io::stderr(),
            "radio: the hotspot is too slow, dropped an event",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;
    use crate::{
        config::Config,
        relay::Totals,
        run::{LogOutput, run},
        status::{RadioState, Report, Reporter},
    };
    use m17_phy::{rx::Signal, tx::Modulator};
    use m17_sys::{Lsf, StreamFrame, TYPE_VOICE_STREAM};
    use std::sync::Mutex;

    /// A device that tunes low by `ppm` hears a signal on the channel where the
    /// channel is.
    #[test]
    fn corrects_the_frequency_of_the_radio() {
        let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
        let mut modulator = Modulator::default();
        // The first block goes into starting the stream.
        let mut signal = vec![Complex32::default(); SAMPLE_RATE as usize / 25];
        modulator.modulate(&m17_sys::preamble(), &mut signal);
        modulator.modulate(&m17_sys::lsf_frame(&lsf), &mut signal);
        for n in 0..5 {
            let frame = m17_sys::stream_frame(&[0; 16], &lsf, n, n.into()).unwrap();
            modulator.modulate(&frame, &mut signal);
        }
        signal.resize(
            signal.len() + SAMPLE_RATE as usize / 25,
            Complex32::default(),
        );
        for ppm in [-20.0, 0.0, 20.0] {
            let radio = Radio {
                ppm,
                ..Radio::default()
            };
            let channel_hz = radio.frequency_mhz * 1e6;
            let set_hz = tuning(channel_hz, ppm).rx_lo_hz as f64;
            let mut iq = signal.clone();
            let real_hz = set_hz * (1.0 - ppm * 1e-6);
            Mixer::new(real_hz - channel_hz, SAMPLE_RATE.into()).process(&mut iq);
            let fake = Fake::new(1);
            fake.board().input = iq.iter().map(|z| (z.re, z.im)).collect();

            let (send, heard) = sync_channel(QUEUE);
            let pluto = Pluto::new(fake.clone()).unwrap();
            // Until there are no more samples.
            listen(&pluto, &radio, &send, &Switches::default()).unwrap();
            let got_hz = fake.board().number("phy out altvoltage0 frequency");
            assert!((got_hz - set_hz).abs() < 10.0);
            let mut frames = 0;
            let heard: Vec<_> = heard.try_iter().collect();
            assert!(matches!(heard.last(), Some(Heard::Failed(_))));
            for event in heard {
                if let Heard::Radio(Event::Frame { signal, .. }) = event {
                    assert!(signal.offset_hz.abs() < 100.0, "{ppm} ppm: {signal:?}");
                    frames += 1;
                }
            }
            assert_eq!(frames, 5, "{ppm} ppm");
        }
    }

    /// Such as a board whose guard has taken the supply away.
    #[test]
    fn a_radio_that_is_not_worth_it_is_not_tried_again() {
        let (tried, worth) = (Arc::new(Mutex::new(0)), Arc::new(AtomicBool::new(false)));
        let source = Source::again_and_again(
            {
                let worth = worth.clone();
                move || worth.load(Relaxed)
            },
            {
                let tried = tried.clone();
                move |_, _| {
                    *tried.lock().unwrap() += 1;
                    Err("no device".into())
                }
            },
        );
        thread::sleep(RECONNECT + Duration::from_secs(1));
        assert_eq!(*tried.lock().unwrap(), 0);
        assert!(source.events.try_recv().is_err());
        worth.store(true, Relaxed);
        thread::sleep(RECONNECT);
        assert_eq!(*tried.lock().unwrap(), 1);
    }

    /// What a Pluto that comes and goes causes, all at once, in the log and in
    /// the reports.
    #[test]
    fn a_radio_that_comes_and_goes() {
        let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
        let signal = Signal {
            offset_hz: 10.0,
            deviation_hz: 2400.0,
        };
        let frame = |frame_number| {
            Heard::Radio(Event::Frame {
                frame: StreamFrame {
                    frame_number,
                    payload: [0; 16],
                    lich: None,
                    metric: 0,
                },
                synced: true,
                signal,
            })
        };
        let failed = || Heard::Failed("no device".into());
        let script = vec![
            failed(),
            failed(),
            Heard::Connected("PlutoSDR, firmware v0.40".into()),
            frame(0),
            Heard::Radio(Event::Lsf(lsf)),
            frame(1),
            Heard::Overrun,
            Heard::Radio(Event::End { timed_out: true }),
            failed(),
            Heard::Connected("PlutoSDR, firmware v0.40".into()),
            Heard::Failed("gone".into()),
            Heard::Finished,
        ];
        let source = Source::spawn(move |send, _| {
            for heard in script {
                deliver(send, heard);
            }
        });
        let config = Config::parse("callsign = \"W1AW\"").unwrap();
        let (reporter, reports) = Reporter::channel();
        let (stop, mut log) = (AtomicBool::new(false), Vec::new());
        run(
            &config,
            source,
            None,
            &mut LogOutput::default(),
            &mut |line| {
                stop.fetch_or(line == "recording: finished", Relaxed);
                log.push(line);
            },
            &reporter,
            &stop,
        )
        .unwrap();
        // Lines about the radio may overtake those about who talks.
        log.sort();
        assert_eq!(
            log,
            [
                "RF: N0CALL -> @ALL",
                "RF: signal lost, 0.1 s, 0 of 2 frames lost",
                "radio: PlutoSDR, firmware v0.40, listening on 441.1500 MHz, transmitter off",
                "radio: PlutoSDR, firmware v0.40, listening on 441.1500 MHz, transmitter off",
                "radio: gone; trying again",
                "radio: no device; trying again",
                "radio: overrun, samples were lost",
                "radio: ready, key your M17 radio on 441.1500 MHz to see it here",
                "radio: try `iio_info -u ip:192.168.2.1`, and check the cable and the Pluto's \
                 USB driver on the computer; only one program can use the radio at a time; \
                 see docs/troubleshooting.md",
                "recording: finished",
            ]
        );
        let down = || Report::Radio(RadioState::Down("no device".into()));
        let frame = || Report::RfFrame {
            synced: true,
            signal,
        };
        assert_eq!(
            reports.try_iter().collect::<Vec<_>>(),
            [
                down(),
                down(),
                Report::Radio(RadioState::Up("PlutoSDR, firmware v0.40".into())),
                frame(),
                Report::RfStart {
                    lsf,
                    fate: "no reflector",
                },
                frame(),
                Report::Overrun,
                Report::RfEnd {
                    totals: Totals {
                        frames: 2,
                        lost: 0,
                        timed_out: true,
                    },
                    unsent: 0,
                },
                down(),
                Report::Radio(RadioState::Up("PlutoSDR, firmware v0.40".into())),
                Report::Radio(RadioState::Down("gone".into())),
            ]
        );
    }
}

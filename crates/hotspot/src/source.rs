//! Where the radio signal comes from. Each source runs in a thread of its own
//! and sends what it receives through a channel.

use crate::config::Radio;
use m17_phy::{
    Complex32, IQ_RATE,
    mixer::Mixer,
    resample::Resampler,
    rx::{Event, Receiver},
};
use m17_radio::{
    file::{self, Format},
    pluto::{Pluto, SAMPLE_RATE, Settings},
};
use std::{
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

/// Tune this far below the signal, to keep it away from the DC spike.
const LO_OFFSET_HZ: f64 = 100_000.0;
/// Wait before trying a lost device again.
const RECONNECT: Duration = Duration::from_secs(5);
/// Many seconds' worth.
const QUEUE: usize = 1024;

#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    Radio(Event),
    /// Something for the log.
    Note(String),
    /// The recording is over.
    Finished,
}

pub struct Source {
    pub events: Channel<Heard>,
    thread: Option<JoinHandle<()>>,
    switches: Arc<Switches>,
}

#[derive(Default)]
struct Switches {
    stop: AtomicBool,
    deaf: AtomicBool,
}

impl Source {
    fn spawn(work: impl FnOnce(&SyncSender<Heard>, &Switches) + Send + 'static) -> Self {
        let (send, events) = sync_channel(QUEUE);
        let switches = Arc::new(Switches::default());
        let thread = thread::spawn({
            let switches = switches.clone();
            move || work(&send, &switches)
        });
        Source {
            events,
            thread: Some(thread),
            switches,
        }
    }

    /// Ignore the signal, because it is our own.
    pub fn set_deaf(&self, deaf: bool) {
        self.switches.deaf.store(deaf, Relaxed);
    }

    /// A Pluto, which may come and go. Its transmitter is switched off each time
    /// it connects.
    pub fn pluto(radio: Radio) -> Self {
        Self::spawn(move |send, switches| {
            let mut last_error = String::new();
            while !switches.stop.load(Relaxed) {
                let error = match listen(&radio, send, switches) {
                    Ok(()) => return,
                    Err(e) => e.to_string(),
                };
                if error != last_error {
                    note(send, format!("radio: {error}; trying again"));
                    last_error = error;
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
            let mut listener = Listener::new(send, &switches.deaf);
            let block = (rate / 25).max(1) as usize;
            let (start, mut samples) = (Instant::now(), 0u64);
            while !switches.stop.load(Relaxed) {
                let mut iq = match file::read(&mut input, format, block) {
                    Ok(iq) if !iq.is_empty() => iq,
                    Ok(_) => break,
                    Err(e) => {
                        note(send, format!("recording: {e}"));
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

fn listen(radio: &Radio, send: &SyncSender<Heard>, switches: &Switches) -> Result<(), iio::Error> {
    let pluto = Pluto::connect(&radio.uri)?;
    let signal_hz = radio.frequency_mhz * 1e6;
    let lo_hz = (signal_hz - LO_OFFSET_HZ).round() as u64;
    // If the device tunes low, signals appear high by the same amount.
    let shift_hz = signal_hz * (1.0 + radio.ppm * 1e-6) - lo_hz as f64;
    let mut input = pluto.receive(&Settings {
        lo_hz,
        gain: radio.gain(),
    })?;
    note(
        send,
        format!(
            "radio: {}, listening on {:.4} MHz, transmitter off",
            pluto.describe(),
            radio.frequency_mhz
        ),
    );
    let mut mixer = Mixer::new(shift_hz, SAMPLE_RATE.into());
    let mut listener = Listener::new(send, &switches.deaf);
    let mut iq = Vec::new();
    for block in 1u64.. {
        if switches.stop.load(Relaxed) {
            break;
        }
        iq.clear();
        input.read(&mut iq)?;
        mixer.process(&mut iq);
        listener.process(&iq);
        if block.is_multiple_of(25) && input.overflowed()? {
            note(send, "radio: overrun, samples were lost".into());
        }
    }
    Ok(())
}

/// Every transmission it reports the start of gets an end.
struct Listener<'a> {
    receiver: Receiver,
    /// In the middle of a transmission.
    active: bool,
    send: &'a SyncSender<Heard>,
    deaf: &'a AtomicBool,
}

impl<'a> Listener<'a> {
    fn new(send: &'a SyncSender<Heard>, deaf: &'a AtomicBool) -> Self {
        Listener {
            receiver: Receiver::default(),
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
            self.receiver = Receiver::default();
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

fn note(send: &SyncSender<Heard>, text: String) {
    deliver(send, Heard::Note(text));
}

/// Never wait: the radio does not.
fn deliver(send: &SyncSender<Heard>, heard: Heard) {
    match send.try_send(heard) {
        Ok(()) | Err(TrySendError::Disconnected(_)) => {}
        Err(TrySendError::Full(_)) => eprintln!("radio: the hotspot is too slow, dropped an event"),
    }
}

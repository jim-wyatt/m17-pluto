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
    stop: Arc<AtomicBool>,
}

impl Source {
    fn spawn(work: impl FnOnce(&SyncSender<Heard>, &AtomicBool) + Send + 'static) -> Self {
        let (send, events) = sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stop = stop.clone();
            move || work(&send, &stop)
        });
        Source {
            events,
            thread: Some(thread),
            stop,
        }
    }

    /// A Pluto, which may come and go. Its transmitter is switched off each time
    /// it connects.
    pub fn pluto(radio: Radio) -> Self {
        Self::spawn(move |send, stop| {
            let mut last_error = String::new();
            while !stop.load(Relaxed) {
                let error = match listen(&radio, send, stop) {
                    Ok(()) => return,
                    Err(e) => e.to_string(),
                };
                if error != last_error {
                    note(send, format!("radio: {error}; trying again"));
                    last_error = error;
                }
                let until = Instant::now() + RECONNECT;
                while Instant::now() < until && !stop.load(Relaxed) {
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
        Ok(Self::spawn(move |send, stop| {
            let mut mixer = Mixer::new(offset_hz, rate.into());
            let mut resampler = Resampler::new(rate, IQ_RATE as u32);
            let mut receiver = Receiver::default();
            let block = (rate / 25).max(1) as usize;
            let (start, mut samples) = (Instant::now(), 0u64);
            while !stop.load(Relaxed) {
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
                decode(&mut receiver, &resampled, send);
                let due = start + Duration::from_secs_f64(samples as f64 / f64::from(rate));
                thread::sleep(due.saturating_duration_since(Instant::now()));
            }
            let _ = send.send(Heard::Finished);
        }))
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        // The thread may be waiting for room in the queue.
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) {
            let _ = self.events.recv_timeout(Duration::from_millis(10));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn listen(radio: &Radio, send: &SyncSender<Heard>, stop: &AtomicBool) -> Result<(), iio::Error> {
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
    let mut receiver = Receiver::default();
    let mut iq = Vec::new();
    for block in 1u64.. {
        if stop.load(Relaxed) {
            break;
        }
        iq.clear();
        input.read(&mut iq)?;
        mixer.process(&mut iq);
        decode(&mut receiver, &iq, send);
        if block.is_multiple_of(25) && input.overflowed()? {
            note(send, "radio: overrun, samples were lost".into());
        }
    }
    Ok(())
}

fn decode(receiver: &mut Receiver, iq: &[Complex32], send: &SyncSender<Heard>) {
    let mut events = Vec::new();
    receiver.process(iq, &mut events);
    for event in events {
        deliver(send, Heard::Radio(event));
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

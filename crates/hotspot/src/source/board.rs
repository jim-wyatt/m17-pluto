//! M17's SX1255 board for the Raspberry Pi as a source.
//!
//! The chip is one for both directions, so the transmitter in `board_sink.rs` borrows it
//! from here.

use super::{Heard, Switches, deliver, follow};
use crate::config::Radio;
use m17_phy::{IQ_RATE, mixer::Mixer, resample::Resampler};
use m17_radio::{
    hat::{Samples, Wires},
    sx1255::{Bus, SAMPLE_RATE, Settings, Sx1255},
};
use std::{
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc::SyncSender},
};

/// The chip while it receives, for both threads. Nobody keeps it for long.
pub struct Shared<B: Bus = Wires>(Arc<Mutex<Option<Sx1255<B>>>>);

impl<B: Bus> Shared<B> {
    pub(crate) fn chip(&self) -> MutexGuard<'_, Option<Sx1255<B>>> {
        // A panic leaves it as it was, and what it holds is checked all the time.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<B: Bus> Default for Shared<B> {
    fn default() -> Self {
        Shared(Arc::default())
    }
}

impl<B: Bus> Clone for Shared<B> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

/// Takes the chip away again, which also switches it off.
struct Lent<'a, B: Bus>(&'a Shared<B>);

impl<B: Bus> Drop for Lent<'_, B> {
    fn drop(&mut self) {
        *self.0.chip() = None;
    }
}

pub(super) fn connect(
    radio: &Radio,
    shared: &Shared,
    send: &SyncSender<Heard>,
    switches: &Switches,
) -> io::Result<()> {
    listen(
        Wires::open()?,
        Samples::start,
        radio,
        shared,
        send,
        switches,
    )
}

/// Until it is told to stop, or the board fails. Fails itself if it cannot begin.
///
/// The chip has to run before the samples can start.
pub(crate) fn listen<B: Bus>(
    wires: B,
    start: impl FnOnce() -> io::Result<Samples>,
    radio: &Radio,
    shared: &Shared<B>,
    send: &SyncSender<Heard>,
    switches: &Switches,
) -> io::Result<()> {
    let mut chip = Sx1255::new(wires)?;
    let gain = radio.sx1255_gain();
    let shift_hz = chip.receive(&Settings {
        channel_hz: radio.frequency_mhz * 1e6,
        ppm: radio.ppm,
        gain,
    })?;
    let mut samples = start()?;
    let mut raw = Vec::new();
    // Before that it is not known whether the sound card works.
    samples.read(&mut raw)?;
    *shared.chip() = Some(chip);
    let _lent = Lent(shared);
    deliver(
        send,
        Heard::Connected(format!("SX1255, gain {} dB", gain.db())),
    );
    let mut mixer = Mixer::new(shift_hz, SAMPLE_RATE.into());
    let mut resampler = Resampler::new(SAMPLE_RATE, IQ_RATE as u32);
    follow(send, switches, |iq, second| {
        raw.clear();
        samples.read(&mut raw)?;
        if second && let Some(chip) = &mut *shared.chip() {
            chip.check()?;
        }
        mixer.process(&mut raw);
        resampler.process(&raw, iq);
        Ok::<_, io::Error>(second && samples.overflowed())
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, source::Source};
    use m17_phy::{Complex32, rx::Event};
    use m17_radio::file::{self, Format};
    use std::{fs::File, time::Duration};

    /// An SX1255 that keeps what is written to it, and forgets it after so many reads.
    /// `m17-radio` tests with a better one.
    struct Chip {
        registers: [u8; 0x80],
        reads_left: u32,
    }

    impl Bus for Chip {
        fn read(&mut self, address: u8) -> io::Result<u8> {
            match self.reads_left.checked_sub(1) {
                Some(left) => self.reads_left = left,
                None => self.registers = [0; 0x80],
            }
            Ok(match address {
                0x07 => 0x11,
                0x11 => 2,
                _ => self.registers[usize::from(address)],
            })
        }

        fn write(&mut self, address: u8, values: &[u8]) -> io::Result<()> {
            let start = usize::from(address);
            self.registers[start..start + values.len()].copy_from_slice(values);
            Ok(())
        }

        fn reset(&mut self, _high: bool) -> io::Result<()> {
            self.registers = [0; 0x80];
            Ok(())
        }

        fn sleep(&mut self, _time: Duration) {}
    }

    /// The board, with a shell script in place of `arecord`.
    fn board(radio: &str, reads_left: u32, script: &str) -> Source {
        let text = format!("callsign = \"W1AW\"\n[radio]\nuri = \"sx1255:\"\n{radio}");
        let radio = Config::parse(&text).unwrap().radio;
        let script = script.to_owned();
        Source::spawn(move |send, switches| {
            let chip = Chip {
                registers: [0; 0x80],
                reads_left,
            };
            let start = || {
                let mut program = std::process::Command::new("sh");
                Samples::from_program(program.args(["-c", &script]))
            };
            if let Err(e) = listen(chip, start, &radio, &Shared::default(), send, switches) {
                deliver(send, Heard::Failed(e.to_string()));
            }
        })
    }

    fn next(source: &Source) -> Heard {
        source.events.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    /// Another program's transmission, as the board would deliver it: 20 kHz above the
    /// chip's frequency, which has steps of 30.5 Hz, and as far off as the board is.
    #[test]
    fn hears_through_an_sx1255() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../m17-radio/tests/data/jancona_voice_125k.cs16"
        );
        let mut recording = File::open(path).unwrap();
        let recording = file::read(&mut recording, Format::Cs16, usize::MAX / 8).unwrap();
        for ppm in [-3.0, 0.0, 3.0] {
            // The first 40 ms go into starting.
            let mut iq = vec![Complex32::default(); 5000];
            iq.extend(&recording);
            iq.resize(iq.len() + 10_000, Complex32::default());
            let correction = 441.15e6 * ppm * 1e-6;
            Mixer::new(-20_000.0 - correction, 125_000.0).process(&mut iq);
            let bytes: Vec<u8> = iq
                .iter()
                .flat_map(|z| [z.re, z.im])
                .flat_map(|x| ((f64::from(x) * 2f64.powi(30)) as i32).to_le_bytes())
                .collect();
            let path = std::env::temp_dir().join(format!("m17-{}-{ppm}", std::process::id()));
            std::fs::write(&path, bytes).unwrap();
            let radio = format!("gain_db = 37.0\nppm = {ppm:?}");
            let source = board(&radio, u32::MAX, &format!("cat {}", path.display()));
            let connected = next(&source);
            assert_eq!(connected, Heard::Connected("SX1255, gain 38 dB".into()));
            let mut events = Vec::new();
            let end = loop {
                match next(&source) {
                    Heard::Radio(event) => events.push(event),
                    Heard::Alive => {}
                    other => break other,
                }
            };
            std::fs::remove_file(&path).unwrap();
            assert_eq!(end, Heard::Failed("arecord ended by itself".into()));
            let Some(Event::Lsf(lsf)) = events.first() else {
                panic!("{events:?}");
            };
            assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("N0CALL", "@ALL"));
            let mut frames = 0;
            for event in &events {
                if let Event::Frame { frame, signal, .. } = event {
                    let want = std::array::from_fn(|j| (16 * frames + j) as u8);
                    assert_eq!(frame.payload, want);
                    assert!(signal.offset_hz.abs() < 100.0, "{ppm} ppm: {signal:?}");
                    frames += 1;
                }
            }
            assert_eq!(frames, 20, "{ppm} ppm");
            assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
        }
    }

    #[test]
    fn an_sx1255_is_alive_and_reports_lost_samples() {
        let script = "echo 'overrun!!! (at least 9.000 ms long)' >&2; exec cat /dev/zero";
        let source = board("", u32::MAX, script);
        let connected = next(&source);
        assert_eq!(connected, Heard::Connected("SX1255, gain 24 dB".into()));
        // Both messages come in the same second, this one first.
        assert_eq!(next(&source), Heard::Alive);
        assert_eq!(next(&source), Heard::Overrun);
        assert_eq!(next(&source), Heard::Alive);
        assert_eq!(next(&source), Heard::Alive);
    }

    /// It goes silent then, or worse, on with other settings.
    #[test]
    fn an_sx1255_that_resets_itself_is_started_anew() {
        let source = board("", 60, "exec cat /dev/zero");
        assert!(matches!(next(&source), Heard::Connected(_)));
        // A few seconds at most.
        let failed = (0..10).map(|_| next(&source)).find(|h| *h != Heard::Alive);
        let Some(Heard::Failed(why)) = failed else {
            panic!("{failed:?}");
        };
        assert!(why.contains("of the SX1255 holds 0x00"), "{why}");
    }

    /// Nothing says that the radio is there before samples come.
    #[test]
    fn an_sx1255_without_a_sound_card_is_no_radio() {
        let script = "echo 'arecord: main:850: audio open error: No such device' >&2; exit 1";
        let source = board("", u32::MAX, script);
        let why = "arecord: main:850: audio open error: No such device";
        assert_eq!(next(&source), Heard::Failed(why.into()));
    }
}

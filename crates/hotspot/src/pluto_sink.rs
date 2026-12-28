//! Transmits with a Pluto.

use crate::{
    config::Config,
    transmitter::{Permit, Sink},
};
use m17_phy::Complex32;
use m17_radio::{
    hardware::Hardware,
    pluto::{Pluto, TxSettings},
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
    running: Option<Running>,
}

type Connect<H> = Arc<dyn Fn() -> Result<Pluto<H>, iio::Error> + Send + Sync>;
type Running = (SyncSender<Vec<Complex32>>, JoinHandle<io::Result<()>>);

impl PlutoSink {
    /// Refuses a board that would go on transmitting without us.
    pub fn new(permit: &Permit, config: &Config) -> Result<Self, String> {
        let uri = config.radio.uri.clone();
        Self::with(permit, config, Arc::new(move || Pluto::connect(&uri)))
    }
}

impl<H: Hardware + 'static> PlutoSink<H> {
    fn with(permit: &Permit, config: &Config, connect: Connect<H>) -> Result<Self, String> {
        let sink = PlutoSink {
            connect,
            settings: TxSettings {
                channel_hz: permit.frequency_hz(),
                ppm: config.radio.ppm,
                gain_db: config.transmit.gain_db,
                silent: false,
            },
            running: None,
        };
        (sink.connect)()
            .map_err(|e| format!("{e}; {}", config.radio.advice()))?
            .check_watchdog(&sink.settings)
            .map_err(|e| e.to_string())?;
        Ok(sink)
    }
}

impl<H: Hardware + 'static> Sink for PlutoSink<H> {
    fn start(&mut self) -> io::Result<()> {
        // One block waits here, and the rest in the device.
        let (send, blocks) = sync_channel(1);
        let (ready, started) = sync_channel(1);
        let (connect, settings) = (self.connect.clone(), self.settings);
        let thread = thread::spawn(move || {
            let result = transmit(&connect, &settings, &ready, &blocks);
            // Before `ready`, so that after a failed `start` no block is taken.
            drop(blocks);
            drop(ready);
            result.map_err(io::Error::other)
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
        thread
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("the radio's thread crashed")))
    }
}

fn failed() -> io::Error {
    io::Error::other("the radio failed")
}

fn transmit<H: Hardware>(
    connect: &Connect<H>,
    settings: &TxSettings,
    ready: &SyncSender<()>,
    blocks: &Receiver<Vec<Complex32>>,
) -> Result<(), iio::Error> {
    let pluto = connect()?;
    let mut transmission = pluto.transmit(settings)?;
    let _ = ready.send(());
    for iq in blocks {
        transmission.write(&iq)?;
    }
    if transmission.finish()? {
        return Err(iio::Error::invalid("samples came too late, leaving gaps"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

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
        let mut sink = PlutoSink {
            connect: Arc::new(|| Pluto::connect("nonsense:")),
            settings: TxSettings {
                channel_hz: 441_150_000,
                ppm: 0.0,
                gain_db: -89.75,
                silent: true,
            },
            running: None,
        };
        for _ in 0..2 {
            assert!(sink.start().is_err());
            assert!(sink.write(&[Complex32::default()]).is_err());
            assert!(sink.stop().unwrap_err().to_string().contains("nonsense:"));
            assert!(sink.stop().is_ok());
        }
    }
}

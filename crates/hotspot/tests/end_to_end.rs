//! A recording of somebody else's transmitter goes through the whole program to
//! another client of a simulated reflector, over UDP on localhost, and back.

use hotspot::{
    config::Config,
    playout::Step,
    run::{Output, run},
    source::Source,
    transmitter::{Permit, Sink, Transmitter},
};
use m17_net::{
    client::{self, Event},
    link::Link,
    packet::LAST_FRAME,
    sim::Reflector,
};
use m17_phy::{Complex32, IQ_RATE, rx, tx};
use m17_radio::file::{Format, write_cs16};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{
    net::UdpSocket,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const RECORDING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../m17-radio/tests/data/jancona_voice_125k.cs16"
);

struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        socket
            .set_read_timeout(Some(Duration::from_millis(2)))
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stop = stop.clone();
            move || {
                let mut r = Reflector::new("M17-TST", "ABC", Instant::now()).unwrap();
                let mut buffer = [0; 2048];
                while !stop.load(Relaxed) {
                    if let Ok((n, from)) = socket.recv_from(&mut buffer) {
                        r.receive(Instant::now(), from, &buffer[..n]);
                    }
                    r.poll(Instant::now());
                    while let Some((to, d)) = r.transmit() {
                        socket.send_to(&d, to).unwrap();
                    }
                }
            }
        });
        Server {
            port,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        let _ = self.thread.take().unwrap().join();
    }
}

#[derive(Default)]
struct Steps(Vec<Step>);

impl Output for Steps {
    fn step(&mut self, step: &Step) {
        self.0.push(*step);
    }
}

/// Collects what would go on the air, at the speed of a radio.
#[derive(Clone, Default)]
struct Antenna(Arc<Mutex<Vec<Vec<Complex32>>>>, Option<(Instant, usize)>);

impl Sink for Antenna {
    fn start(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().push(Vec::new());
        self.1 = Some((Instant::now(), 0));
        Ok(())
    }
    fn write(&mut self, iq: &[Complex32]) -> std::io::Result<()> {
        self.0.lock().unwrap().last_mut().unwrap().extend(iq);
        let (start, samples) = self.1.as_mut().unwrap();
        *samples += iq.len();
        let due = *start + Duration::from_secs_f64(*samples as f64 / f64::from(IQ_RATE));
        thread::sleep(due.saturating_duration_since(Instant::now()));
        Ok(())
    }
    fn stop(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn decode(iq: &[Complex32]) -> Vec<rx::Event> {
    let mut events = Vec::new();
    rx::Receiver::default().process(iq, &mut events);
    events
}

fn payloads(events: &[rx::Event]) -> Vec<[u8; 16]> {
    events
        .iter()
        .filter_map(|e| match e {
            rx::Event::Frame { frame, .. } => Some(frame.payload),
            _ => None,
        })
        .collect()
}

fn hotspot(port: u16, relay_from: &str, antenna: &Antenna) -> (Steps, Vec<String>) {
    let config = Config::parse(&format!(
        "callsign = \"W1AW\"\n[reflector]\nhost = \"127.0.0.1\"\nport = {port}\n\
         module = \"A\"\nrelay_from = [{relay_from}]\n[transmit]\nenabled = true\n"
    ))
    .unwrap();
    let permit = Permit::new(&config, true).unwrap();
    let transmitter = Transmitter::new(&permit, Box::new(antenna.clone()));
    let source = Source::recording(RECORDING, Format::Cs16, 125_000, 0.0).unwrap();
    let (mut output, mut log) = (Steps::default(), Vec::new());
    let stop = AtomicBool::new(false);
    run(
        &config,
        source,
        Some(transmitter),
        &mut output,
        &mut |t| log.push(t),
        &stop,
    )
    .unwrap();
    (output, log)
}

fn other_client(port: u16) -> Link {
    let settings = client::Config {
        callsign: "N0CALL".into(),
        module: 'A',
        listen_only: false,
    };
    let mut link = Link::new("127.0.0.1", port, &settings).unwrap();
    assert_eq!(link.next(Duration::from_secs(5)), Some(Event::Linked));
    link
}

#[test]
fn radio_to_reflector_and_back() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let port = server.port;
    let antenna = Antenna::default();
    let program = thread::spawn({
        let antenna = antenna.clone();
        move || hotspot(port, "\"N0CALL\"", &antenna)
    });

    let mut heard = Vec::new();
    loop {
        match other.next(Duration::from_secs(5)) {
            Some(Event::Frame(f)) => heard.push(f),
            Some(Event::End { timed_out, .. }) => {
                assert!(!timed_out);
                break;
            }
            event => panic!("{event:?}"),
        }
    }
    // What the recording is known to contain.
    let expected: Vec<(u16, [u8; 16])> = (0..20)
        .map(|n| {
            let last = if n == 19 { LAST_FRAME } else { 0 };
            (n | last, std::array::from_fn(|j| (16 * n + j as u16) as u8))
        })
        .collect();
    let got: Vec<_> = heard.iter().map(|f| (f.frame_number, f.payload)).collect();
    assert_eq!(got, expected);
    assert_eq!(heard[0].lsf.src(), "N0CALL");

    let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
    for n in 0..10 {
        let last = if n == 9 { LAST_FRAME } else { 0 };
        other
            .send_frame(77, &lsf, n | last, &[n as u8; 16])
            .unwrap();
        thread::sleep(Duration::from_millis(40));
    }
    let (output, log) = program.join().unwrap();
    assert_eq!(output.0.len(), 12, "{log:?}");
    assert!(matches!(output.0[0], Step::Start(l) if l.src() == "N0CALL"));
    for n in 0..10 {
        let Step::Frame(Some(f)) = &output.0[n + 1] else {
            panic!("frame {n} is missing");
        };
        assert_eq!(f.payload, [n as u8; 16]);
    }
    assert_eq!(output.0[11], Step::End);
    // The same went on the air, and only that.
    let sent = antenna.0.lock().unwrap();
    assert_eq!(sent.len(), 1, "{log:?}");
    let events = decode(&sent[0]);
    assert!(matches!(&events[0], rx::Event::Lsf(l) if l.src() == "W1AW"));
    assert_eq!(
        payloads(&events),
        std::array::from_fn::<_, 10, _>(|n| [n as u8; 16])
    );
    assert!(
        log.iter().any(|l| l.contains("0 of 20 frames lost")),
        "{log:?}"
    );
}

#[test]
fn a_callsign_that_is_not_listed_stays_local() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let antenna = Antenna::default();
    let (output, log) = hotspot(server.port, "\"K1ABC\"", &antenna);
    assert!(antenna.0.lock().unwrap().is_empty());
    assert_eq!(output.0, []);
    assert!(log.iter().any(|l| l.contains("not relayed")), "{log:?}");
    assert_eq!(other.next(Duration::from_millis(100)), None);
}

/// No reflector: record an over addressed to ECHO and send it back.
#[test]
fn echo() {
    let lsf = Lsf::new("W1AW", "ECHO", TYPE_VOICE_STREAM).unwrap();
    let over: Vec<[u8; 16]> = (0..15).map(|n| [n; 16]).collect();
    let (mut iq, mut file) = (vec![Complex32::default(); 40_000], Vec::new());
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&tx::voice_symbols(&lsf, &over).unwrap(), &mut iq);
    modulator.flush(&mut iq);
    iq.extend([Complex32::default(); 4_000]);
    write_cs16(&mut file, &iq).unwrap();
    let path = std::env::temp_dir().join(format!("m17-echo-{}.cs16", std::process::id()));
    std::fs::write(&path, file).unwrap();

    let config = Config::parse("callsign = \"W1AW\"\n[transmit]\nenabled = true\n").unwrap();
    let antenna = Antenna::default();
    let permit = Permit::new(&config, true).unwrap();
    let transmitter = Transmitter::new(&permit, Box::new(antenna.clone()));
    let source = Source::recording(path.to_str().unwrap(), Format::Cs16, IQ_RATE as u32, 0.0);
    std::fs::remove_file(&path).unwrap();
    let (mut output, mut log) = (Steps::default(), Vec::new());
    let stop = AtomicBool::new(false);
    run(
        &config,
        source.unwrap(),
        Some(transmitter),
        &mut output,
        &mut |t| log.push(t),
        &stop,
    )
    .unwrap();
    let sent = antenna.0.lock().unwrap();
    assert_eq!(sent.len(), 1, "{log:?}");
    let events = decode(&sent[0]);
    assert_eq!(payloads(&events), over, "{log:?}");
    assert_eq!(events.last(), Some(&rx::Event::End { timed_out: false }));
}

/// Like a real one, which needs a moment to stop.
struct Slow(Antenna);

impl Sink for Slow {
    fn start(&mut self) -> std::io::Result<()> {
        self.0.start()
    }
    fn write(&mut self, iq: &[Complex32]) -> std::io::Result<()> {
        self.0.write(iq)
    }
    fn stop(&mut self) -> std::io::Result<()> {
        thread::sleep(Duration::from_millis(150));
        Ok(())
    }
}

/// Stops the whole program for a while at one step.
struct Stall(u32);

impl Output for Stall {
    fn step(&mut self, _: &Step) {
        self.0 = self.0.wrapping_sub(1);
        if self.0 == 0 {
            thread::sleep(Duration::from_millis(500));
        }
    }
}

/// Reflector streams of these lengths, one right after the other, and what goes
/// on the air: the first byte of each frame, by transmission.
fn from_reflector(lengths: &[u16], stall_at: u32) -> Vec<Vec<u8>> {
    let server = Server::start();
    let mut other = other_client(server.port);
    let config = Config::parse(&format!(
        "callsign = \"W1AW\"\n[reflector]\nhost = \"127.0.0.1\"\nport = {}\n\
         module = \"A\"\n[transmit]\nenabled = true\n",
        server.port
    ))
    .unwrap();
    let antenna = Antenna::default();
    let program = thread::spawn({
        let antenna = antenna.clone();
        move || {
            let permit = Permit::new(&config, true).unwrap();
            let transmitter = Transmitter::new(&permit, Box::new(Slow(antenna)));
            // Somebody who is not relayed, for a second.
            let source = Source::recording(RECORDING, Format::Cs16, 125_000, 0.0).unwrap();
            let stop = AtomicBool::new(false);
            let mut output = Stall(stall_at);
            run(
                &config,
                source,
                Some(transmitter),
                &mut output,
                &mut |_| {},
                &stop,
            )
            .unwrap();
        }
    });
    // Until the channel is clear.
    let wait = Instant::now() + Duration::from_millis(2000);
    while Instant::now() < wait {
        other.next(Duration::from_millis(20));
    }
    let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
    let (mut n, mut due) = (0, Instant::now());
    for (id, length) in (1..).zip(lengths) {
        for i in 0..*length {
            let last = if i + 1 == *length { LAST_FRAME } else { 0 };
            other.send_frame(id, &lsf, i | last, &[n; 16]).unwrap();
            n += 1;
            due += Duration::from_millis(40);
            while Instant::now() < due {
                other.next(due.saturating_duration_since(Instant::now()));
            }
        }
    }
    program.join().unwrap();
    let sent = antenna.0.lock().unwrap();
    sent.iter()
        .map(|iq| payloads(&decode(iq)).iter().map(|p| p[0]).collect())
        .collect()
}

#[test]
fn a_quick_reply_goes_out_whole() {
    let sent = from_reflector(&[10, 15], 0);
    assert_eq!(sent, [(0..10).collect::<Vec<u8>>(), (10..25).collect()]);
}

#[test]
fn the_rest_goes_out_after_a_stall() {
    let sent = from_reflector(&[60], 15);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0][..10], (0..10).collect::<Vec<u8>>());
    assert_eq!(sent[1].last(), Some(&59));
    assert!(sent[1].len() > 25, "{sent:?}");
}

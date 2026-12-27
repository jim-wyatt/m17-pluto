//! A recording of somebody else's transmitter goes through the whole program to
//! another client of a simulated reflector, over UDP on localhost, and back.

use hotspot::{
    config::Config,
    playout::Step,
    run::{Output, run},
    source::Source,
};
use m17_net::{
    client::{self, Event},
    link::Link,
    packet::LAST_FRAME,
    sim::Reflector,
};
use m17_radio::file::Format;
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{
    net::UdpSocket,
    sync::{
        Arc,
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

fn hotspot(port: u16, relay_from: &str) -> (Steps, Vec<String>) {
    let config = Config::parse(&format!(
        "callsign = \"W1AW\"\n[reflector]\nhost = \"127.0.0.1\"\nport = {port}\n\
         module = \"A\"\nrelay_from = [{relay_from}]\n"
    ))
    .unwrap();
    let source = Source::recording(RECORDING, Format::Cs16, 125_000, 0.0).unwrap();
    let (mut output, mut log) = (Steps::default(), Vec::new());
    let stop = AtomicBool::new(false);
    run(&config, source, &mut output, &mut |t| log.push(t), &stop).unwrap();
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
    let program = thread::spawn(move || hotspot(port, "\"N0CALL\""));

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
    assert!(
        log.iter().any(|l| l.contains("0 of 20 frames lost")),
        "{log:?}"
    );
}

#[test]
fn a_callsign_that_is_not_listed_stays_local() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let (output, log) = hotspot(server.port, "\"K1ABC\"");
    assert_eq!(output.0, []);
    assert!(log.iter().any(|l| l.contains("not relayed")), "{log:?}");
    assert_eq!(other.next(Duration::from_millis(100)), None);
}

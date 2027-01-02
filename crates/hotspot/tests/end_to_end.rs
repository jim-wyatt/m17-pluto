//! A recording of somebody else's transmitter goes through the whole program to
//! another client of a simulated reflector, over UDP on localhost, and back.

use hotspot::{
    config::Config,
    playout::Step,
    run::{Output, run},
    source::Source,
    status::{Fixed, LinkState, Load, Packet, Report, Reporter, Status, TxMode},
    transmitter::{Permit, Sink, Transmitter},
};
use m17_net::{
    client::{self, Event},
    link::Link,
    packet::{LAST_FRAME, PacketDatagram, StreamPacket},
    sim::Reflector,
};
use m17_phy::{Complex32, IQ_RATE, rx, tx};
use m17_radio::file::{Format, write_cs16};
use m17_sys::{Lsf, TYPE_META_CALLSIGNS, TYPE_META_POSITION, TYPE_VOICE_STREAM as VOICE};
use std::{
    cell::RefCell,
    fs::File,
    io::Write,
    net::UdpSocket,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const RECORDING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../m17-radio/tests/data/jancona_voice_125k.cs16"
);

/// A text message from another program.
const PACKET: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../m17-radio/tests/data/jancona_packet_125k.cs16"
);

struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        Self::with("ABC")
    }

    fn with(modules: &'static str) -> Self {
        let new = move || Reflector::new("M17-TST", modules, Instant::now()).unwrap();
        Self::run(new)
    }

    fn run(new: impl FnOnce() -> Reflector + Send + 'static) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        socket
            .set_read_timeout(Some(Duration::from_millis(2)))
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stop = stop.clone();
            move || {
                let mut r = new();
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

fn hotspot(port: u16, relay_from: &str, antenna: &Antenna) -> (Steps, Vec<String>, Vec<Report>) {
    hotspot_hears(once_linked(RECORDING), port, relay_from, antenna)
}

fn from_another_program(recording: &str) -> Source {
    Source::recording(recording, Format::Cs16, 125_000, 0.0).unwrap()
}

thread_local! {
    /// Lets the signal of `after_the_link` begin.
    static LINKED: RefCell<Option<mpsc::Sender<()>>> = const { RefCell::new(None) };
}

/// The same, but the signal begins only when the hotspot is linked.
fn once_linked(recording: &str) -> Source {
    after_the_link(std::fs::read(recording).unwrap(), 125_000)
}

/// The signal begins only when the hotspot of this thread is linked: what it hears before, it
/// cannot pass on. That takes long on a busy computer. Without a link the recording ends
/// empty after 30 s.
fn after_the_link(signal: Vec<u8>, rate: u32) -> Source {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let id = (std::process::id(), COUNT.fetch_add(1, Relaxed));
    let path = std::env::temp_dir().join(format!("m17-linked-{}-{}", id.0, id.1));
    assert!(
        Command::new("mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    // Open for both, neither end waits for the other.
    let mut pipe = File::options().read(true).write(true).open(&path).unwrap();
    let source = Source::recording(path.to_str().unwrap(), Format::Cs16, rate, 0.0).unwrap();
    std::fs::remove_file(path).unwrap();
    let (linked, wait) = mpsc::channel();
    LINKED.set(Some(linked));
    thread::spawn(move || {
        if wait.recv_timeout(Duration::from_secs(30)).is_ok() {
            let _ = pipe.write_all(&signal);
        }
    });
    source
}

fn hotspot_hears(
    source: Source,
    port: u16,
    relay_from: &str,
    antenna: &Antenna,
) -> (Steps, Vec<String>, Vec<Report>) {
    hotspot_with("", source, port, relay_from, antenna)
}

/// With more settings of the reflector.
fn hotspot_with(
    settings: &str,
    source: Source,
    port: u16,
    relay_from: &str,
    antenna: &Antenna,
) -> (Steps, Vec<String>, Vec<Report>) {
    hotspot_set([settings, ""], source, port, relay_from, antenna)
}

/// With more settings of the reflector, and of the transmitter.
fn hotspot_set(
    [settings, transmit]: [&str; 2],
    source: Source,
    port: u16,
    relay_from: &str,
    antenna: &Antenna,
) -> (Steps, Vec<String>, Vec<Report>) {
    let sink = Box::new(antenna.clone());
    hotspot_through(sink, |_| (), [settings, transmit], source, port, relay_from)
}

/// With any transmitter. `watch` gets each line of the log, and holds the hotspot up for
/// as long as it takes.
fn hotspot_through(
    sink: Box<dyn Sink>,
    mut watch: impl FnMut(&str),
    [settings, transmit]: [&str; 2],
    source: Source,
    port: u16,
    relay_from: &str,
) -> (Steps, Vec<String>, Vec<Report>) {
    let config = Config::parse(&format!(
        "callsign = \"W1AW\"\n[reflector]\nhost = \"127.0.0.1\"\nport = {port}\n\
         module = \"A\"\nrelay_from = [{relay_from}]\n{settings}\n[transmit]\nenabled = true\n{transmit}\n"
    ))
    .unwrap();
    let permit = Permit::new(&config, true).unwrap();
    let transmitter = Transmitter::new(&permit, sink);
    let (mut output, mut log) = (Steps::default(), Vec::new());
    let (reporter, reports) = Reporter::channel();
    let stop = AtomicBool::new(false);
    run(
        &config,
        source,
        Some(transmitter),
        &mut output,
        &mut |t| {
            if t.contains("linked to ")
                && let Some(linked) = LINKED.take()
            {
                let _ = linked.send(());
            }
            watch(&t);
            log.push(t);
        },
        &reporter,
        &stop,
    )
    .unwrap();
    assert_eq!(reporter.dropped(), 0);
    (output, log, reports.try_iter().collect())
}

fn on_air(reports: &[Report]) -> Vec<(bool, &str)> {
    reports
        .iter()
        .filter_map(|r| match r {
            Report::Tx { on, who } => Some((*on, who.as_str())),
            _ => None,
        })
        .collect()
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

    let lsf = Lsf::new("N0CALL", "@ALL", VOICE).unwrap();
    for n in 0..10 {
        let last = if n == 9 { LAST_FRAME } else { 0 };
        other
            .send_frame(77, &lsf, n | last, &[n as u8; 16])
            .unwrap();
        thread::sleep(Duration::from_millis(40));
    }
    let (output, log, reports) = program.join().unwrap();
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

    // What the radio and the reflector do overlaps, so look at each by itself.
    let only = |wanted: fn(&Report) -> bool| -> Vec<&Report> {
        reports.iter().filter(|r| wanted(r)).collect()
    };
    let link = only(|r| matches!(r, Report::Link(_)));
    assert_eq!(
        link,
        [
            &Report::Link(LinkState::Linking),
            &Report::Link(LinkState::Linked)
        ]
    );
    let rf = only(|r| {
        matches!(
            r,
            Report::RfStart { .. } | Report::RfFrame { .. } | Report::RfEnd { .. }
        )
    });
    assert_eq!(rf.len(), 22, "{rf:?}");
    assert!(
        matches!(rf[0], Report::RfStart { lsf, fate: "relaying" } if lsf.src() == "N0CALL"),
        "{rf:?}"
    );
    for report in &rf[1..21] {
        let Report::RfFrame { synced, signal } = report else {
            panic!("{rf:?}");
        };
        assert!(synced);
        assert!((2000.0..2800.0).contains(&signal.deviation_hz), "{rf:?}");
    }
    assert!(
        matches!(rf[21], Report::RfEnd { totals, unsent: 0 }
            if totals.frames == 20 && totals.lost == 0 && !totals.timed_out),
        "{rf:?}"
    );
    let net = only(|r| {
        matches!(
            r,
            Report::NetStart(_) | Report::NetFrame { .. } | Report::NetEnd
        )
    });
    assert_eq!(net.len(), 12, "{net:?}");
    assert!(matches!(net[0], Report::NetStart(lsf) if lsf.src() == "N0CALL"));
    assert!(
        net[1..11]
            .iter()
            .all(|r| **r == Report::NetFrame { missing: false })
    );
    assert_eq!(net[11], &Report::NetEnd);
    assert_eq!(on_air(&reports), [(true, "N0CALL"), (false, "")]);
    // The caller copies the log, so that no line comes twice.
    assert!(only(|r| matches!(r, Report::Log(_))).is_empty());
}

#[test]
fn packets_go_to_the_reflector_and_not_back_unless_switched_on() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let port = server.port;
    let antenna = Antenna::default();
    let program = thread::spawn({
        let antenna = antenna.clone();
        move || {
            let source = once_linked(PACKET);
            hotspot_hears(source, port, "\"N0CALL\"", &antenna)
        }
    });
    let Some(Event::Packet(heard)) = other.next(Duration::from_secs(5)) else {
        panic!("no packet");
    };
    let text = "73 from another M17 program. This text needs a few packet frames, and the \
                last one is not full.";
    assert_eq!(m17_sys::packet::text(heard.packet()), Some(text));
    let lsf = heard.lsf();
    assert_eq!((lsf.src(), lsf.dst()), ("N0CALL".into(), "@ALL".into()));

    let lsf = Lsf::new("N0CALL", "W1AW", 0).unwrap();
    let reply = PacketDatagram::new(lsf, b"\x05Hi\0".to_vec()).unwrap();
    for _ in 0..30 {
        other.send_packet(&reply).unwrap();
    }
    let (output, log, reports) = program.join().unwrap();
    let position = |line: &str| {
        let found = log.iter().position(|l| l == line);
        found.unwrap_or_else(|| panic!("no {line:?} in {log:#?}"))
    };
    let start = position("RF: N0CALL -> @ALL, relaying");
    let size = text.len() + 2;
    let packet = format!("RF: packet, {size} bytes, a text message, sent to the reflector");
    assert!(start < position(&packet), "{log:#?}");
    // The reflector cannot fill the log.
    let line = "NET: packet N0CALL -> W1AW, 4 bytes, a text message, \
                not transmitted: transmit.packets is off";
    let lines = log.iter().filter(|l| l.starts_with(line)).count();
    assert_eq!(lines, 20, "{log:#?}");
    position(&format!("{line}; no more of these for a minute"));
    // The page shows the text, and no more of the others than the log.
    let shown = Report::RfPacket {
        packet: Some(Packet::new(heard.packet())),
        fate: "sent to the reflector",
    };
    assert!(reports.contains(&shown), "{reports:?}");
    let replies = |r: &&Report| matches!(r, Report::NetPacket { packet, .. } if packet.text.as_deref() == Some("Hi"));
    assert_eq!(reports.iter().filter(replies).count(), 20);
    // The transmitter is on, but not for these.
    assert!(output.0.is_empty() && antenna.0.lock().unwrap().is_empty());
}

/// It arrives while a stream waits in the buffer, and that goes first.
#[test]
fn a_packet_from_the_reflector_goes_on_the_air_after_the_voice() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let port = server.port;
    let antenna = Antenna::default();
    let program = thread::spawn({
        let antenna = antenna.clone();
        move || {
            let source = once_linked(PACKET);
            let settings = ["name = \"M17-TST A\"\nbuffer_ms = 1500", "packets = true"];
            hotspot_set(settings, source, port, "\"N0CALL\"", &antenna)
        }
    });
    let Some(Event::Packet(_)) = other.next(Duration::from_secs(5)) else {
        panic!("no packet");
    };
    // The end of what the radio sent, and the time after it.
    thread::sleep(Duration::from_millis(500));
    let voice = Lsf::new("N0CALL", "@ALL", VOICE).unwrap();
    other.send_frame(77, &voice, 0, &[0; 16]).unwrap();
    let lsf = Lsf::new("K1ABC", "W1AW", 0).unwrap();
    let text = m17_sys::packet::text_message("See you at 9. This takes more than one frame.");
    let message = PacketDatagram::new(lsf, text.unwrap()).unwrap();
    let raw = PacketDatagram::new(lsf, b"\x00Hi".to_vec()).unwrap();
    other.send_packet(&message).unwrap();
    other.send_packet(&raw).unwrap();
    for n in 1..10 {
        thread::sleep(Duration::from_millis(40));
        let last = if n == 9 { LAST_FRAME } else { 0 };
        let payload = [n as u8; 16];
        other.send_frame(77, &voice, n | last, &payload).unwrap();
    }
    let (_, log, reports) = program.join().unwrap();
    // It is told who is on the air, and what became of the packet.
    let tx = [(true, "N0CALL"), (false, ""), (true, "K1ABC"), (false, "")];
    assert_eq!(on_air(&reports), tx, "{log:#?}");
    let position = |line: &str| {
        let found = log.iter().position(|l| l == line);
        found.unwrap_or_else(|| panic!("no {line:?} in {log:#?}"))
    };
    let kind = "a text message, waiting to be transmitted";
    let came = position(&format!("NET: packet K1ABC -> W1AW, 47 bytes, {kind}"));
    let went = position("TX: K1ABC, packet from the reflector");
    assert!(came < went);
    position(
        "NET: packet K1ABC -> W1AW, 3 bytes, raw data, not transmitted: its type is not in \
         transmit.packet_types",
    );
    let fate = Report::NetPacketFate {
        number: 1,
        fate: "transmitted",
    };
    assert!(reports.contains(&fate), "{reports:?}");

    let sent = antenna.0.lock().unwrap();
    assert_eq!(payloads(&decode(&sent[0])).len(), 10);
    let events = decode(&sent[1]);
    let Some(rx::Event::Lsf(heard)) = events.first() else {
        panic!("{events:?}")
    };
    assert_eq!((heard.src(), heard.dst()), ("W1AW".into(), "W1AW".into()));
    assert!(events.contains(&rx::Event::Packet(message.packet().to_vec())));
    assert_eq!(events.last(), Some(&rx::Event::End { timed_out: false }));
}

/// It fails in the middle or gets no frames, and then needs a second to stop, like a
/// Pluto. Meanwhile the hotspot orders the rest of the packet, which goes nowhere.
#[test]
fn a_packet_that_was_cut_off_is_not_called_transmitted() {
    struct Breaks {
        started: mpsc::Sender<()>,
        /// Writes until it fails.
        left: usize,
    }
    impl Sink for Breaks {
        fn start(&mut self) -> std::io::Result<()> {
            let _ = self.started.send(());
            Ok(())
        }
        fn write(&mut self, _: &[Complex32]) -> std::io::Result<()> {
            self.left = self.left.checked_sub(1).ok_or(std::io::ErrorKind::Other)?;
            Ok(())
        }
        fn stop(&mut self) -> std::io::Result<()> {
            thread::sleep(Duration::from_millis(1100));
            Ok(())
        }
    }
    // Preamble, link setup and nine frames are to be sent.
    for (left, why) in [
        (5, "TX: stopped: other error"),
        (100, "TX: stopped: the next frame did not come"),
    ] {
        let server = Server::start();
        let mut other = other_client(server.port);
        let port = server.port;
        let (started, starts) = mpsc::channel();
        let program = thread::spawn(move || {
            let sink = Box::new(Breaks { started, left });
            // A computer that is too slow, but only once the packet is on the air.
            let watch = |line: &str| {
                if line.contains("raw data") {
                    thread::sleep(Duration::from_millis(400));
                }
            };
            let source = once_linked(PACKET);
            let settings = ["", "packets = true"];
            hotspot_through(sink, watch, settings, source, port, "\"N0CALL\"")
        });
        let Some(Event::Packet(_)) = other.next(Duration::from_secs(5)) else {
            panic!("no packet");
        };
        let lsf = Lsf::new("K1ABC", "W1AW", 0).unwrap();
        let long = PacketDatagram::new(lsf, vec![5; 200]).unwrap();
        other.send_packet(&long).unwrap();
        starts.recv_timeout(Duration::from_secs(5)).unwrap();
        if left == 100 {
            let raw = PacketDatagram::new(lsf, b"\x00Hi".to_vec()).unwrap();
            other.send_packet(&raw).unwrap();
        }
        let (_, log, reports) = program.join().unwrap();
        let fate = "perhaps not transmitted: the transmitter stopped";
        let line = format!("TX: the packet from K1ABC is {fate}");
        assert!(log.contains(&line), "{log:#?}");
        assert!(log.iter().any(|l| l == why), "{log:#?}");
        // All of it was ordered before the transmitter was off.
        assert!(log.iter().any(|l| l.starts_with("TX: end, ")), "{log:#?}");
        let fates = reports.iter().filter_map(|r| match r {
            Report::NetPacketFate { fate, .. } => Some(*fate),
            _ => None,
        });
        assert_eq!(fates.collect::<Vec<_>>(), [fate]);
    }
}

fn packet_from_w1aw(to: &str, packet: &[u8]) -> Vec<Complex32> {
    let lsf = Lsf::new("W1AW", to, 0).unwrap();
    let mut iq = vec![Complex32::default(); 40_000];
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&tx::packet_symbols(&lsf, packet).unwrap(), &mut iq);
    modulator.flush(&mut iq);
    iq.extend([Complex32::default(); 4_000]);
    iq
}

#[test]
fn nothing_comes_of_a_packet_that_is_cut_short() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let mut iq = packet_from_w1aw("@ALL", &[5; 200]);
    let half = iq.len() * 2 / 3;
    iq[half..].fill(Complex32::default());
    iq.extend([Complex32::default(); 200_000]);
    let source = linked_recording(&iq);
    let antenna = Antenna::default();
    let (_, log, reports) = hotspot_hears(source, server.port, "\"W1AW\"", &antenna);
    let line = "RF: packet damaged, nothing of it is used";
    assert!(log.iter().any(|l| l == line), "{log:#?}");
    let (packet, fate) = (None, "damaged");
    assert!(reports.contains(&Report::RfPacket { packet, fate }));
    assert_eq!(other.next(Duration::from_millis(100)), None);
}

/// Neither the reflector nor the radio gets a packet that somebody wants back.
#[test]
fn a_packet_to_echo_goes_nowhere() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let iq = packet_from_w1aw("ECHO", b"\x05Hi\0");
    let antenna = Antenna::default();
    let source = recording(&iq, "packet-to-echo");
    let (_, log, _) = hotspot_hears(source, server.port, "\"W1AW\"", &antenna);
    for line in [
        "RF: W1AW -> ECHO, no echo: only for plain voice",
        "RF: packet, 4 bytes, a text message, no echo: only for plain voice",
    ] {
        assert!(log.iter().any(|l| l == line), "{log:#?}");
    }
    assert!(antenna.0.lock().unwrap().is_empty());
    assert_eq!(other.next(Duration::from_millis(100)), None);
}

#[test]
fn a_refused_link_is_explained_at_once() {
    let server = Server::with("BC");
    let (_, log, reports) = hotspot_hears(
        from_another_program(RECORDING),
        server.port,
        "",
        &Antenna::default(),
    );
    let lines: Vec<_> = log.iter().filter(|l| l.contains("refused")).collect();
    let target = format!("127.0.0.1:{} module A", server.port);
    let expected = format!(
        "reflector: {target} refused the link: check the module, and whether your callsign \
         is allowed there; trying again in 60 s, later once an hour"
    );
    assert_eq!(lines, [&expected], "{log:?}");
    let links = reports.iter().filter_map(|r| match r {
        Report::Link(state) => Some(*state),
        _ => None,
    });
    let wait = Duration::from_secs(60);
    let expected = [LinkState::Linking, LinkState::Rejected { wait }];
    assert_eq!(links.collect::<Vec<_>>(), expected);
}

#[test]
fn a_callsign_that_is_not_listed_stays_local() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let antenna = Antenna::default();
    let (output, log, reports) = hotspot(server.port, "\"AB1CD\"", &antenna);
    assert!(antenna.0.lock().unwrap().is_empty());
    assert_eq!(output.0, []);
    assert!(log.iter().any(|l| l.contains("not relayed")), "{log:?}");
    assert_eq!(other.next(Duration::from_millis(100)), None);
    let why = "not relayed: callsign is not in relay_from";
    assert!(
        reports
            .iter()
            .any(|r| matches!(r, Report::RfStart { fate, .. } if *fate == why)),
        "{reports:?}"
    );
    assert_eq!(on_air(&reports), []);
}

fn recording(iq: &[Complex32], name: &str) -> Source {
    let mut file = Vec::new();
    write_cs16(&mut file, iq).unwrap();
    // Tests that run at the same time may use the same name.
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let id = (std::process::id(), COUNT.fetch_add(1, Relaxed));
    let path = std::env::temp_dir().join(format!("m17-{name}-{}-{}.cs16", id.0, id.1));
    std::fs::write(&path, file).unwrap();
    let source = Source::recording(path.to_str().unwrap(), Format::Cs16, IQ_RATE as u32, 0.0);
    std::fs::remove_file(&path).unwrap();
    source.unwrap()
}

/// The same, but it begins only when the hotspot is linked.
fn linked_recording(iq: &[Complex32]) -> Source {
    let mut signal = Vec::new();
    write_cs16(&mut signal, iq).unwrap();
    after_the_link(signal, IQ_RATE as u32)
}

/// What another client gets, and the log, when the radio hears `kind` for a second.
fn relayed(server: &Server, settings: &str, kind: u16) -> (Vec<StreamPacket>, Vec<String>) {
    let mut other = other_client(server.port);
    let source = linked_recording(&frames_with("@ALL", &[(kind, b""), (kind, b"")]));
    let antenna = Antenna::default();
    let (_, log, _) = hotspot_with(settings, source, server.port, "\"W1AW\"", &antenna);
    // None of it is sent back.
    assert!(antenna.0.lock().unwrap().is_empty());
    let mut heard = Vec::new();
    while let Some(event) = other.next(Duration::from_millis(100)) {
        heard.extend(match event {
            Event::Frame(p) => Some(p),
            _ => None,
        });
    }
    (heard, log)
}

#[test]
fn data_goes_to_the_reflector_unchanged() {
    // Without the bit for voice.
    let (heard, log) = relayed(&Server::start(), "", VOICE ^ 0b110);
    let line = "RF: W1AW -> @ALL, data, relaying";
    assert!(log.iter().any(|l| l == line), "{log:#?}");
    let got: Vec<_> = heard.iter().map(|p| (p.frame_number, p.payload)).collect();
    let last = |n| if n == 11 { LAST_FRAME } else { 0 };
    let expected: Vec<_> = (0..12).map(|n| (n | last(n), [n as u8; 16])).collect();
    assert_eq!(got, expected);
    assert!(heard.iter().all(|p| p.lsf.type_field() == 0b011));
}

/// One from before mrefd 1.0 passes nothing on that is not addressed to it.
#[test]
fn an_older_reflector_wants_its_own_name() {
    let old = || {
        let new = Reflector::new("M17-TST", "ABC", Instant::now()).unwrap();
        new.legacy()
    };
    let (heard, _) = relayed(&Server::run(old), "", VOICE);
    assert_eq!(heard, []);
    let settings = "name = \"M17-TST\"\nlegacy_destination = true";
    let (heard, _) = relayed(&Server::run(old), settings, VOICE);
    assert_eq!(heard.len(), 12);
    assert!(heard.iter().all(|p| p.lsf.dst() == "N0CALL"));
}

/// Six frames from W1AW with each of these types and META.
fn frames_with(to: &str, metas: &[(u16, &[u8])]) -> Vec<Complex32> {
    let with = |(kind, meta): &(u16, &[u8])| {
        let lsf = Lsf::new("W1AW", to, *kind).unwrap();
        let mut lsd: [u8; 28] = lsf.0[..28].try_into().unwrap();
        lsd[14..14 + meta.len()].copy_from_slice(meta);
        Lsf::from_lsd(&lsd)
    };
    let mut symbols = vec![m17_sys::preamble(), m17_sys::lsf_frame(&with(&metas[0]))];
    let count = 6 * metas.len() as u16;
    for n in 0..count {
        let lsf = with(&metas[usize::from(n / 6)]);
        let last = if n + 1 == count { LAST_FRAME } else { 0 };
        symbols.push(m17_sys::stream_frame(&[n as u8; 16], &lsf, (n % 6) as u8, n | last).unwrap());
    }
    symbols.push(m17_sys::eot());
    let mut iq = vec![Complex32::default(); 40_000];
    let mut modulator = tx::Modulator::default();
    modulator.modulate(symbols.as_flattened(), &mut iq);
    modulator.flush(&mut iq);
    iq.extend([Complex32::default(); 4_000]);
    iq
}

/// What the page shows at the end of these reports, as JSON.
fn page(reports: &[Report]) -> String {
    let fixed = Fixed {
        version: "",
        callsign: "W1AW".into(),
        frequency_hz: 0,
        reflector: None,
        tx: TxMode::Off,
    };
    let now = Instant::now();
    let (mut status, mut json) = (Status::new(fixed, now), String::new());
    reports.iter().for_each(|r| status.apply(now, r.clone()));
    status.write_json(now, 0, &Load::default(), 0, &mut json);
    json
}

/// To the reflector, where somebody sends the same back.
#[test]
fn text_and_position_get_to_the_page() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let place = b"\x01\x80\x00\x3C\x71\xC7\xCD\x55\x56";
    // What six frames bring is known after them, and goes out with the next six. So
    // radios repeat it.
    let metas: [(u16, &[u8]); 4] = [
        (VOICE | 3 << 7, b"\x31CQ CQ from W1"),
        (VOICE | 3 << 7 | TYPE_META_POSITION, place),
        (VOICE | 3 << 7, b"\x32AW           "),
        (VOICE | 3 << 7, b"\x31CQ CQ from W1"),
    ];
    let iq = frames_with("@ALL", &metas);
    let port = server.port;
    let program = thread::spawn(move || {
        hotspot_hears(linked_recording(&iq), port, "\"W1AW\"", &Antenna::default())
    });
    let mut heard = Vec::new();
    while !heard.last().is_some_and(StreamPacket::is_last) {
        match other.next(Duration::from_secs(5)) {
            Some(Event::Frame(f)) => heard.push(f),
            event => panic!("{event:?}"),
        }
    }
    for f in heard {
        other
            .send_frame(77, &f.lsf, f.frame_number, &f.payload)
            .unwrap();
        thread::sleep(Duration::from_millis(40));
    }
    let (_, log, reports) = program.join().unwrap();
    let line = "RF: W1AW -> @ALL, CAN 3, relaying";
    assert!(log.iter().any(|l| l == line), "{log:#?}");
    // They are nobody's business but the page's.
    assert!(!log.iter().any(|l| l.contains("CQ") || l.contains("42.5")));
    let json = page(&reports);
    let shown = "\"can\":3,\"kind\":\"voice\",\"text\":\"CQ CQ from W1AW\",\
                 \"position\":{\"latitude\":42.5000,\"longitude\":-71.2500,";
    // Once from the radio, and once from the reflector.
    assert_eq!(json.matches(shown).count(), 2, "{json}");
}

/// Its first link setup does not say that it is one.
#[test]
fn another_hotspot_stays_off_the_reflector() {
    let server = Server::start();
    let mut other = other_client(server.port);
    let metas: [(u16, &[u8]); 3] = [
        (VOICE, b""),
        (VOICE | TYPE_META_CALLSIGNS, &[0, 0, 0, 0, 0, 1]),
        (VOICE, b""),
    ];
    let source = linked_recording(&frames_with("@ALL", &metas));
    let antenna = Antenna::default();
    let (_, log, reports) = hotspot_hears(source, server.port, "\"W1AW\"", &antenna);
    let why = "stopped relaying: sent by another hotspot or a repeater";
    let line = format!("RF: {why}");
    assert_eq!(log.iter().filter(|l| **l == line).count(), 1, "{log:#?}");
    assert!(page(&reports).contains(&format!("\"fate\":\"{why}\"")));
    let mut heard = Vec::new();
    while let Some(event) = other.next(Duration::from_millis(100)) {
        if let Event::Frame(p) = event {
            assert!(!p.lsf.from_gateway());
            heard.push(p.frame_number);
        }
    }
    // Told in the sixth frame of the callsigns. The next one makes a proper end.
    assert_eq!(heard.last(), Some(&(12 | LAST_FRAME)), "{heard:x?}");
}

/// 15 frames addressed to ECHO, and what is in them.
fn echo_request(src: &str) -> (Vec<Complex32>, Vec<[u8; 16]>) {
    let lsf = Lsf::new(src, "ECHO", VOICE).unwrap();
    let over: Vec<[u8; 16]> = (0..15).map(|n| [n; 16]).collect();
    let mut iq = vec![Complex32::default(); 40_000];
    let mut modulator = tx::Modulator::default();
    modulator.modulate(&tx::voice_symbols(&lsf, &over).unwrap(), &mut iq);
    modulator.flush(&mut iq);
    iq.extend([Complex32::default(); 4_000]);
    (iq, over)
}

/// The receiver may deliver our own signal late. It carries the callsign that is
/// relayed, but it is not the user's.
#[test]
fn our_own_signal_is_not_relayed() {
    let config = Config::parse("callsign = \"W1AW\"\n[transmit]\nenabled = true\n").unwrap();
    let permit = Permit::new(&config, true).unwrap();
    let hear = |iq: &[Complex32], name| {
        let (antenna, mut log) = (Antenna::default(), Vec::new());
        run(
            &config,
            recording(iq, name),
            Some(Transmitter::new(&permit, Box::new(antenna.clone()))),
            &mut Steps::default(),
            &mut |t| log.push(t),
            &Reporter::none(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let sent = antenna.0.lock().unwrap().concat();
        let starts = log.iter().filter(|l| l.starts_with("RF: W1AW ->")).count();
        (sent, starts, log)
    };
    let (mut iq, _) = echo_request("W1AW");
    let (sent, starts, _) = hear(&iq, "own-1");
    assert_eq!(starts, 1);
    // Once more, and the answer comes back long after it was sent.
    iq.extend(vec![Complex32::default(); IQ_RATE as usize * 5 / 2]);
    iq.extend(&sent);
    iq.extend([Complex32::default(); 4_000]);
    let (again, starts, log) = hear(&iq, "own-2");
    assert_eq!((again.len(), starts), (sent.len(), 1), "{log:?}");
    // It was heard.
    let ends = log.iter().filter(|l| l.starts_with("RF: end")).count();
    assert_eq!(ends, 2, "{log:?}");
}

/// Without a reflector there is no relay_from, and the log says why nothing
/// comes back.
#[test]
fn no_echo_for_others() {
    let only_can_0 = "[radio]\ncan = 0\n[transmit]\nenabled = true";
    let echo = |iq: &[Complex32], want: &str| {
        let config = Config::parse(&format!("callsign = \"W1AW\"\n{only_can_0}\n")).unwrap();
        let antenna = Antenna::default();
        let permit = Permit::new(&config, true).unwrap();
        let mut log = Vec::new();
        run(
            &config,
            recording(iq, "others"),
            Some(Transmitter::new(&permit, Box::new(antenna.clone()))),
            &mut Steps::default(),
            &mut |t| log.push(t),
            &Reporter::none(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(antenna.0.lock().unwrap().is_empty());
        assert!(log.iter().any(|l| l == want), "{log:?}");
    };
    echo(
        &echo_request("N0CALL").0,
        "RF: N0CALL -> ECHO, no echo: only for your own callsign",
    );
    echo(
        &frames_with("ECHO", &[(VOICE | 3 << 7, b"")]),
        "RF: W1AW -> ECHO, CAN 3, no echo: another channel access number",
    );
    echo(
        &frames_with("ECHO", &[(VOICE | 0b10, b"")]),
        "RF: W1AW -> ECHO, voice and data, no echo: only for plain voice",
    );
}

/// No reflector: record an over addressed to ECHO and send it back.
#[test]
fn echo() {
    let (iq, over) = echo_request("W1AW");
    let source = recording(&iq, "echo");
    let config = Config::parse("callsign = \"W1AW\"\n[transmit]\nenabled = true\n").unwrap();
    let antenna = Antenna::default();
    let permit = Permit::new(&config, true).unwrap();
    let transmitter = Transmitter::new(&permit, Box::new(antenna.clone()));
    let (mut output, mut log) = (Steps::default(), Vec::new());
    let (reporter, reports) = Reporter::channel();
    let stop = AtomicBool::new(false);
    run(
        &config,
        source,
        Some(transmitter),
        &mut output,
        &mut |t| log.push(t),
        &reporter,
        &stop,
    )
    .unwrap();
    let sent = antenna.0.lock().unwrap();
    assert_eq!(sent.len(), 1, "{log:?}");
    let events = decode(&sent[0]);
    assert_eq!(payloads(&events), over, "{log:?}");
    assert_eq!(events.last(), Some(&rx::Event::End { timed_out: false }));
    let reports: Vec<_> = reports.try_iter().collect();
    assert_eq!(on_air(&reports), [(true, "W1AW"), (false, "")]);
    assert!(
        reports
            .iter()
            .any(|r| matches!(r, Report::RfStart { fate: "echo", .. })),
        "{reports:?}"
    );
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
                &Reporter::none(),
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
    let lsf = Lsf::new("N0CALL", "@ALL", VOICE).unwrap();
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

/// Over a pair of devices in place of the serial port. The first half of the stream comes
/// while the board's guard rests after it has switched the transmitter off.
#[test]
fn a_stream_waits_for_the_guard_of_a_board_and_that_is_told() {
    use hotspot::txguard::TxGuard;
    use nix::{
        fcntl::OFlag,
        pty::{grantpt, posix_openpt, ptsname_r, unlockpt},
    };
    use std::io::Write;

    let mut board = posix_openpt(OFlag::O_RDWR | OFlag::O_NOCTTY).unwrap();
    grantpt(&board).unwrap();
    unlockpt(&board).unwrap();
    let guard = TxGuard::open(&ptsname_r(&board).unwrap());
    let mut say = move |text: &str| {
        let text = format!("G1 {text} used=000 clock=32000000");
        let sum = text.bytes().fold(0, |x, b| x ^ b);
        write!(board, "{text}*{sum:02X}\r\n").unwrap();
    };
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
            let mut transmitter = Transmitter::new(&permit, Box::new(antenna));
            transmitter.guard = Some(guard.clone());
            let mut source = from_another_program(RECORDING);
            source.guard = Some(guard);
            let (mut log, stop) = (Vec::new(), AtomicBool::new(false));
            run(
                &config,
                source,
                Some(transmitter),
                &mut Steps::default(),
                &mut |line| log.push(line),
                &Reporter::none(),
                &stop,
            )
            .unwrap();
            log
        }
    });
    let lsf = Lsf::new("N0CALL", "@ALL", VOICE).unwrap();
    let start = Instant::now();
    // 2 s until the channel is clear, and 4 s of a stream.
    for tick in 0..150u16 {
        if tick % 25 == 0 {
            say(["state=ready why=none", "state=trip why=heartbeat"][usize::from(tick < 100)]);
        }
        if let Some(n) = tick.checked_sub(50) {
            let last = if n == 99 { LAST_FRAME } else { 0 };
            other.send_frame(5, &lsf, n | last, &[n as u8; 16]).unwrap();
        }
        let due = start + Duration::from_millis(40) * u32::from(tick + 1);
        while Instant::now() < due {
            other.next(due.saturating_duration_since(Instant::now()));
        }
    }
    let log = program.join().unwrap();
    let wait = "TX: N0CALL has to wait: the board's transmit guard: it switched the transmitter \
                off: no sign of life from the hotspot (heartbeat)";
    assert!(log.iter().any(|line| line == wait), "{log:#?}");
    let sent = antenna.0.lock().unwrap();
    assert_eq!(sent.len(), 1);
    let frames: Vec<_> = payloads(&decode(&sent[0])).iter().map(|p| p[0]).collect();
    assert!((35..60).contains(&frames[0]), "{frames:?}");
    assert_eq!(frames.last(), Some(&99));
}

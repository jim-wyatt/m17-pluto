//! The link over real sockets, on localhost.

use m17_net::{
    client::{Config, Event},
    link::Link,
    packet::{LAST_FRAME, PacketDatagram},
    sim::Reflector,
};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{
    io::{BufRead, BufReader},
    net::UdpSocket,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

fn config() -> Config {
    Config {
        callsign: "W1AW".into(),
        module: 'A',
        listen_only: false,
    }
}

/// A simulated reflector on a port of its own.
struct Server {
    port: u16,
    clients: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Server {
    fn new() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        socket
            .set_read_timeout(Some(Duration::from_millis(2)))
            .unwrap();
        let server = Server {
            port,
            clients: Arc::default(),
            stop: Arc::default(),
        };
        let (stop, clients) = (server.stop.clone(), server.clients.clone());
        thread::spawn(move || {
            let mut r = Reflector::new("M17-TST", "ABC", Instant::now()).unwrap();
            let mut buffer = [0; 2048];
            while !stop.load(Ordering::Relaxed) {
                if let Ok((n, from)) = socket.recv_from(&mut buffer) {
                    r.receive(Instant::now(), from, &buffer[..n]);
                }
                r.poll(Instant::now());
                while let Some((to, d)) = r.transmit() {
                    let _ = socket.send_to(&d, to);
                }
                clients.store(r.clients(), Ordering::Relaxed);
            }
        });
        server
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Link to `port`, get ten frames and the largest packet back from the parrot, and
/// say goodbye.
fn parrot_and_goodbye(port: u16, server: &Server) {
    let mut link = Link::new("127.0.0.1", port, &config()).unwrap();
    assert_eq!(link.next(Duration::from_secs(5)), Some(Event::Linked));
    let to = |dst, kind| Lsf::new("W1AW", dst, kind).unwrap();
    let lsf = to("#PARROT", TYPE_VOICE_STREAM);
    for n in 0..10 {
        let last = if n == 9 { LAST_FRAME } else { 0 };
        link.send_frame(5, &lsf, n | last, &[n as u8; 16]).unwrap();
    }
    for n in 0..10 {
        let Some(Event::Frame(f)) = link.next(Duration::from_secs(5)) else {
            panic!("frame {n} is missing");
        };
        assert_eq!(f.payload, [n; 16]);
    }
    let end = link.next(Duration::from_secs(5));
    assert!(matches!(
        end,
        Some(Event::End {
            timed_out: false,
            ..
        })
    ));

    let packet: Vec<u8> = (0..823).map(|i| (i % 100) as u8).collect();
    let datagram = |dst| PacketDatagram::new(to(dst, 0), packet.clone()).unwrap();
    link.send_packet(&datagram("#PARROT")).unwrap();
    let back = link.next(Duration::from_secs(5));
    assert_eq!(back, Some(Event::Packet(datagram("@ALL"))));

    drop(link);
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.clients.load(Ordering::Relaxed) != 0 {
        assert!(Instant::now() < deadline, "the reflector still has us");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn parrot_over_udp_and_a_clean_goodbye() {
    let server = Server::new();
    parrot_and_goodbye(server.port, &server);
}

/// Both ends of the tunnel, without the ssh in between.
#[test]
fn parrot_through_the_tunnel() {
    const TUNNEL: &str = env!("CARGO_BIN_EXE_m17-tunnel");
    let server = Server::new();
    let free = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let mut tunnel = Command::new(TUNNEL)
        .arg(format!("127.0.0.1:{}", server.port))
        .args(["--", TUNNEL, "--board", &port.to_string()])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let output = tunnel.stdout.take().unwrap();
    BufReader::new(output).read_line(&mut line).unwrap();
    assert!(line.starts_with("the board can reach"), "{line:?}");
    parrot_and_goodbye(port, &server);

    // The board's end goes when the other one does, and frees its port.
    tunnel.kill().unwrap();
    tunnel.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while UdpSocket::bind(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "the board's end is still there");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_tunnel_to_something_else_ends() {
    let status = Command::new(env!("CARGO_BIN_EXE_m17-tunnel"))
        .args([
            "127.0.0.1:1",
            "--",
            "echo",
            "Permission denied, please try again.",
        ])
        .status()
        .unwrap();
    assert!(!status.success());
}

#[test]
fn an_unreachable_reflector_is_not_an_error() {
    // Nothing listens on the first, and the second cannot resolve.
    let free = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    for host in ["127.0.0.1", "reflector.invalid"] {
        let mut link = Link::new(host, port, &config()).unwrap();
        assert_eq!(link.next(Duration::from_millis(50)), None);
        assert_eq!(link.client().attempts(), 1);
    }
}

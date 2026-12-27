//! The link over real sockets, on localhost.

use m17_net::{
    client::{Config, Event},
    link::Link,
    packet::LAST_FRAME,
    sim::Reflector,
};
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::{
    net::UdpSocket,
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

#[test]
fn parrot_over_udp_and_a_clean_goodbye() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    socket
        .set_read_timeout(Some(Duration::from_millis(2)))
        .unwrap();
    let (stop, clients) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicUsize::new(0)),
    );
    let server = thread::spawn({
        let (stop, clients) = (stop.clone(), clients.clone());
        move || {
            let mut r = Reflector::new("M17-TST", "ABC", Instant::now()).unwrap();
            let mut buffer = [0; 2048];
            while !stop.load(Ordering::Relaxed) {
                if let Ok((n, from)) = socket.recv_from(&mut buffer) {
                    r.receive(Instant::now(), from, &buffer[..n]);
                }
                r.poll(Instant::now());
                while let Some((to, d)) = r.transmit() {
                    socket.send_to(&d, to).unwrap();
                }
                clients.store(r.clients(), Ordering::Relaxed);
            }
        }
    });

    let mut link = Link::new("127.0.0.1", port, &config()).unwrap();
    assert_eq!(link.next(Duration::from_secs(5)), Some(Event::Linked));
    let lsf = Lsf::new("W1AW", "PARROT", TYPE_VOICE_STREAM).unwrap();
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

    drop(link);
    let deadline = Instant::now() + Duration::from_secs(5);
    while clients.load(Ordering::Relaxed) != 0 {
        assert!(Instant::now() < deadline, "the reflector still has us");
        thread::sleep(Duration::from_millis(5));
    }
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap();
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

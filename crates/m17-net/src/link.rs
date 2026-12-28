//! Runs a `Client` over UDP.

use crate::{
    client::{Client, Config, ConfigError, Event, Lost, SendError},
    packet::PacketDatagram,
};
use m17_sys::Lsf;
use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket},
    sync::mpsc::{Receiver, RecvTimeoutError, sync_channel},
    thread,
    time::{Duration, Instant},
};

/// The port reflectors use unless they say otherwise.
pub const DEFAULT_PORT: u16 = 17000;
/// Look the reflector up again after this many unanswered CONNs.
const STALE_ATTEMPTS: u32 = 3;
/// After a network error, so that a lasting one does not keep us spinning.
const ERROR_PAUSE: Duration = Duration::from_millis(5);

/// Looks a reflector up and connects a socket to it.
pub(crate) type Open = fn(&str, u16) -> io::Result<UdpSocket>;

pub struct Link {
    client: Client,
    host: String,
    port: u16,
    /// `open`, except in tests.
    open: Open,
    /// `None` while the reflector cannot be reached, for example before the
    /// network is up.
    socket: Option<UdpSocket>,
    /// Looking up the name can take a minute, so a thread does it.
    lookup: Option<Receiver<io::Result<UdpSocket>>>,
    /// Goes out when there is a socket.
    waiting: Option<Vec<u8>>,
}

impl Link {
    /// Nothing is sent until `next`. Network trouble is not an error: the link
    /// keeps trying.
    pub fn new(host: &str, port: u16, config: &Config) -> Result<Self, ConfigError> {
        Ok(Link {
            client: Client::new(config, Instant::now())?,
            host: host.to_owned(),
            port,
            open,
            socket: None,
            lookup: None,
            waiting: None,
        })
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Whether there is an address to send to: the host name could be looked up
    /// and the network is there.
    pub fn has_address(&self) -> bool {
        self.socket.is_some()
    }

    /// Wait up to `max_wait` for something to happen. Call it all the time: it
    /// also answers the reflector's keep-alives.
    pub fn next(&mut self, max_wait: Duration) -> Option<Event> {
        let deadline = Instant::now() + max_wait;
        loop {
            let now = Instant::now();
            self.client.poll(now);
            self.flush();
            if let Some(event) = self.client.event() {
                if matches!(event, Event::Lost(Lost::Timeout) | Event::Rejected { .. }) {
                    // The reflector may have moved.
                    self.socket = None;
                }
                return Some(event);
            }
            if now >= deadline {
                return None;
            }
            let until = self
                .client
                .next_timeout()
                .map_or(deadline, |t| t.min(deadline));
            self.wait(until.saturating_duration_since(now));
        }
    }

    pub fn send_frame(
        &mut self,
        stream_id: u16,
        lsf: &Lsf,
        frame_number: u16,
        payload: &[u8; 16],
    ) -> Result<(), SendError> {
        self.client
            .send_frame(stream_id, lsf, frame_number, payload)?;
        self.sent()
    }

    pub fn send_packet(&mut self, packet: &PacketDatagram) -> Result<(), SendError> {
        self.client.send_packet(packet)?;
        self.sent()
    }

    fn sent(&mut self) -> Result<(), SendError> {
        self.flush().then_some(()).ok_or(SendError::NotLinked)
    }

    fn wait(&mut self, time: Duration) {
        // A zero timeout would mean "forever".
        let time = time.max(Duration::from_millis(1));
        let Some(socket) = &self.socket else {
            self.wait_for_lookup(time);
            return;
        };
        // Longer than anything a reflector sends to a client.
        let mut buffer = [0; 2048];
        let received = socket
            .set_read_timeout(Some(time))
            .and_then(|()| socket.recv(&mut buffer));
        match received {
            Ok(n) => self.client.receive(Instant::now(), &buffer[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            // Nothing listens on that port, at least for now.
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
            Err(_) => {
                self.failed();
                thread::sleep(time.min(ERROR_PAUSE));
            }
        }
    }

    /// Whether everything went out. What did not is lost, as UDP datagrams may
    /// be: the client repeats what matters.
    fn flush(&mut self) -> bool {
        let mut sent = true;
        while let Some(datagram) = self.client.transmit() {
            if !self.client.is_linked() && self.client.attempts() > STALE_ATTEMPTS {
                self.socket = None;
            }
            sent &= match &self.socket {
                Some(socket) => match socket.send(&datagram) {
                    Ok(_) => true,
                    Err(e) => {
                        if e.kind() != ErrorKind::ConnectionRefused {
                            self.failed();
                        }
                        false
                    }
                },
                None => {
                    self.waiting = Some(datagram);
                    self.look_up();
                    false
                }
            };
        }
        sent
    }

    /// A reflector knows us by our address and port, so a link needs its socket
    /// for as long as it lasts, even if the network is gone for a moment.
    fn failed(&mut self) {
        if !self.client.is_linked() {
            self.socket = None;
        }
    }

    fn look_up(&mut self) {
        if self.lookup.is_some() {
            return;
        }
        let (result, lookup) = sync_channel(1);
        let (open, host, port) = (self.open, self.host.clone(), self.port);
        let started = thread::Builder::new().spawn(move || {
            let _ = result.send(open(&host, port));
        });
        self.lookup = started.is_ok().then_some(lookup);
    }

    fn wait_for_lookup(&mut self, time: Duration) {
        let Some(lookup) = &self.lookup else {
            thread::sleep(time);
            return;
        };
        match lookup.recv_timeout(time) {
            Err(RecvTimeoutError::Timeout) => return,
            Ok(Ok(socket)) => {
                if let Some(datagram) = self.waiting.take() {
                    let _ = socket.send(&datagram);
                }
                self.socket = Some(socket);
            }
            // The client asks again.
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => self.waiting = None,
        }
        self.lookup = None;
    }
}

impl Drop for Link {
    /// Tell the reflector, so it does not keep sending for another 30 s.
    fn drop(&mut self) {
        self.client.close(Instant::now());
        if let Some(socket) = &self.socket {
            while let Some(datagram) = self.client.transmit() {
                let _ = socket.send(&datagram);
            }
        }
    }
}

/// A connected socket only takes datagrams from the address it is connected to.
pub(crate) fn open(host: &str, port: u16) -> io::Result<UdpSocket> {
    let mut last = io::Error::from(ErrorKind::NotFound);
    for address in (host, port).to_socket_addrs()? {
        let local: SocketAddr = match address {
            SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
            SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
        };
        let connected = UdpSocket::bind(local).and_then(|s| {
            s.connect(address)?;
            Ok(s)
        });
        match connected {
            Ok(socket) => return Ok(socket),
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use m17_sys::TYPE_VOICE_STREAM;

    const MS: Duration = Duration::from_millis(1);

    fn link(port: u16, open: Open) -> Link {
        let config = Config {
            callsign: "W1AW".into(),
            module: 'A',
            listen_only: false,
        };
        let mut link = Link::new("127.0.0.1", port, &config).unwrap();
        link.open = open;
        link
    }

    /// Answers one CONN.
    fn reflector() -> (UdpSocket, u16) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_read_timeout(Some(10_000 * MS)).unwrap();
        let port = socket.local_addr().unwrap().port();
        (socket, port)
    }

    fn accept(socket: &UdpSocket) {
        let (n, from) = socket.recv_from(&mut [0; 64]).unwrap();
        assert_eq!(n, 11);
        socket.send_to(b"ACKN", from).unwrap();
    }

    #[test]
    fn a_slow_lookup_holds_nothing_up() {
        let (socket, port) = reflector();
        let mut link = link(port, |host, port| {
            thread::sleep(700 * MS);
            open(host, port)
        });
        let start = Instant::now();
        let mut calls = 0;
        while start.elapsed() < 400 * MS {
            assert_eq!(link.next(5 * MS), None);
            calls += 1;
        }
        // Not one of them waited for the lookup.
        assert!(calls > 10, "{calls}");
        assert!(!link.has_address());
        // The first CONN goes out as soon as there is an address.
        thread::spawn(move || accept(&socket));
        assert_eq!(link.next(4000 * MS), Some(Event::Linked));
        assert!(start.elapsed() < 4000 * MS);
    }

    #[test]
    fn a_lookup_that_fails_is_tried_again() {
        let (_, port) = reflector();
        let mut link = link(port, |_, _| Err(ErrorKind::NotFound.into()));
        assert_eq!(link.next(50 * MS), None);
        assert!(link.lookup.is_none() && link.waiting.is_none() && !link.has_address());
        link.look_up();
        assert!(link.lookup.is_some());
    }

    /// It may have moved, and the next try can be an hour away.
    #[test]
    fn a_reflector_that_refuses_is_looked_up_again() {
        let (socket, port) = reflector();
        let mut link = link(port, open);
        thread::spawn(move || {
            let mut buffer = [0; 64];
            while let Ok((n, from)) = socket.recv_from(&mut buffer) {
                if buffer[..n].starts_with(b"CONN") {
                    socket.send_to(b"NACK", from).unwrap();
                }
            }
        });
        let event = link.next(8000 * MS);
        assert!(matches!(event, Some(Event::Rejected { .. })), "{event:?}");
        assert!(!link.has_address());
    }

    #[test]
    fn network_trouble_does_not_end_a_link() {
        let (socket, port) = reflector();
        let mut link = link(port, open);
        // The lookup may take its time, and the answer needs somebody waiting.
        let accepted = thread::spawn(move || {
            accept(&socket);
            socket
        });
        assert_eq!(link.next(4000 * MS), Some(Event::Linked));
        let socket = accepted.join().unwrap();
        let address = link.socket.as_ref().unwrap().local_addr().unwrap();

        // Nobody listens any more, and the system says so for the next frame.
        drop(socket);
        let lsf = Lsf::new("W1AW", "@ALL", TYPE_VOICE_STREAM).unwrap();
        let refused = (0..200).any(|n| {
            thread::sleep(MS);
            link.send_frame(1, &lsf, n, &[0; 16]) == Err(SendError::NotLinked)
        });
        assert!(refused, "a frame that was not sent counts as sent");
        link.failed();
        assert!(link.client().is_linked());
        let after = link.socket.as_ref().map(|s| s.local_addr().unwrap());
        assert_eq!(after, Some(address));
    }
}

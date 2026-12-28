//! Runs a `Client` over UDP.

use crate::client::{Client, Config, ConfigError, Event, Lost, SendError};
use m17_sys::Lsf;
use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket},
    time::{Duration, Instant},
};

/// The port reflectors use unless they say otherwise.
pub const DEFAULT_PORT: u16 = 17000;
/// Look the reflector up again after this many unanswered CONNs.
const STALE_ATTEMPTS: u32 = 3;

pub struct Link {
    client: Client,
    host: String,
    port: u16,
    /// `None` while the reflector cannot be reached, for example before the
    /// network is up.
    socket: Option<UdpSocket>,
}

impl Link {
    /// Nothing is sent until `next`. Network trouble is not an error: the link
    /// keeps trying.
    pub fn new(host: &str, port: u16, config: &Config) -> Result<Self, ConfigError> {
        Ok(Link {
            client: Client::new(config, Instant::now())?,
            host: host.to_owned(),
            port,
            socket: None,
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
    /// also answers the reflector's keep-alives. Looking up the host name can
    /// take longer than `max_wait`, but only while there is no link.
    pub fn next(&mut self, max_wait: Duration) -> Option<Event> {
        let deadline = Instant::now() + max_wait;
        loop {
            let now = Instant::now();
            self.client.poll(now);
            self.flush();
            if let Some(event) = self.client.event() {
                if matches!(event, Event::Lost(Lost::Timeout)) {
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
        self.flush();
        Ok(())
    }

    fn wait(&mut self, time: Duration) {
        // A zero timeout would mean "forever".
        let time = time.max(Duration::from_millis(1));
        let Some(socket) = &self.socket else {
            std::thread::sleep(time);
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
            Err(_) => self.socket = None,
        }
    }

    fn flush(&mut self) {
        while let Some(datagram) = self.client.transmit() {
            if !self.client.is_linked() {
                if self.client.attempts() > STALE_ATTEMPTS {
                    self.socket = None;
                }
                if self.socket.is_none() {
                    self.socket = open(&self.host, self.port).ok();
                }
            }
            // What cannot be sent is lost, as UDP datagrams may be. The client
            // repeats what matters.
            if let Some(socket) = &self.socket
                && let Err(e) = socket.send(&datagram)
                && e.kind() != ErrorKind::ConnectionRefused
            {
                self.socket = None;
            }
        }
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

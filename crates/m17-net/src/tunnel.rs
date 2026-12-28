//! Carries a reflector's datagrams over a pair of byte streams, for a hotspot
//! on a board without a network of its own.
//!
//! Each datagram goes behind its length in two bytes. An empty one only says
//! that this end is still there.

use crate::link::{DEFAULT_PORT, Open, open};
use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{RecvTimeoutError, channel},
    },
    thread,
    time::{Duration, Instant},
};

/// Sent first, so that a stray message is not taken for a length.
const GREETING: &[u8] = b"M17 tunnel 1\n";
/// Longer than anything a reflector or its client sends.
const MAX_BYTES: usize = 2048;
const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// Give up after this long without a sign of the other end.
const SILENT: Duration = Duration::from_secs(20);
/// Look the reflector up again after this long without a word from it.
const STALE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(500);

/// Where the datagrams come from and go to. What cannot be sent is lost, as
/// datagrams may be.
pub trait End: Send + Sync + 'static {
    fn send(&self, datagram: &[u8]);
    /// Wait a moment for a datagram.
    fn receive(&self, buffer: &mut [u8]) -> Option<usize>;
}

/// On the board: stands in for the reflector. Only programs on the board itself
/// can reach it.
pub struct Board {
    socket: UdpSocket,
    /// Who sent the last datagram, and so gets the replies.
    client: Mutex<Option<SocketAddr>>,
}

impl Board {
    pub fn new(port: u16) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, port))?;
        socket.set_read_timeout(Some(POLL))?;
        Ok(Board {
            socket,
            client: Mutex::new(None),
        })
    }
}

impl End for Board {
    fn send(&self, datagram: &[u8]) {
        let client = *self.client.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(client) = client {
            let _ = self.socket.send_to(datagram, client);
        }
    }

    fn receive(&self, buffer: &mut [u8]) -> Option<usize> {
        let (n, from) = self.socket.recv_from(buffer).ok()?;
        *self.client.lock().unwrap_or_else(PoisonError::into_inner) = Some(from);
        Some(n)
    }
}

/// On the computer with the internet: talks to the one reflector, and to
/// nothing else.
pub struct Remote {
    host: String,
    port: u16,
    /// `open`, except in tests.
    open: Open,
    /// The socket, and when it was opened or last received something.
    socket: Arc<Mutex<(Option<Arc<UdpSocket>>, Instant)>>,
    /// A thread is looking the reflector up.
    busy: Arc<AtomicBool>,
}

impl Remote {
    pub fn new(host: &str, port: u16) -> Self {
        let socket = connect(open, host, port).ok();
        Remote {
            host: host.to_owned(),
            port,
            open,
            socket: Arc::new(Mutex::new((socket, Instant::now()))),
            busy: Arc::default(),
        }
    }

    /// In a thread, as looking up the name can take a minute, and the other end
    /// must keep hearing from us.
    fn reopen(&self) {
        if self.busy.swap(true, SeqCst) {
            return;
        }
        let (open, host, port) = (self.open, self.host.clone(), self.port);
        let (current, busy) = (self.socket.clone(), self.busy.clone());
        let started = thread::Builder::new().spawn(move || {
            let socket = connect(open, &host, port);
            let mut current = current.lock().unwrap_or_else(PoisonError::into_inner);
            // An old address is better than none.
            if let Ok(socket) = socket {
                current.0 = Some(socket);
            }
            current.1 = Instant::now();
            busy.store(false, SeqCst);
        });
        if started.is_err() {
            self.busy.store(false, SeqCst);
        }
    }

    fn socket(&self) -> (Option<Arc<UdpSocket>>, Instant) {
        self.socket
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn connect(open: Open, host: &str, port: u16) -> io::Result<Arc<UdpSocket>> {
    let socket = open(host, port)?;
    socket.set_read_timeout(Some(POLL))?;
    Ok(Arc::new(socket))
}

impl End for Remote {
    fn send(&self, datagram: &[u8]) {
        if let Some(socket) = self.socket().0 {
            let _ = socket.send(datagram);
        }
    }

    fn receive(&self, buffer: &mut [u8]) -> Option<usize> {
        let (socket, heard) = self.socket();
        if heard.elapsed() > STALE {
            // The reflector or this computer may have a new address.
            self.reopen();
        }
        let started = Instant::now();
        let received = socket.and_then(|s| s.recv(buffer).ok());
        if received.is_some() {
            self.socket.lock().unwrap_or_else(PoisonError::into_inner).1 = Instant::now();
        } else {
            // Errors come at once. Do not spin on them.
            thread::sleep(Duration::from_millis(20).saturating_sub(started.elapsed()));
        }
        received
    }
}

/// The board's end as a program: its input and output carry the traffic. Takes
/// the arguments after the program's name, and only returns if something is
/// wrong. `None` if the arguments are not `--board [PORT]`.
pub fn board(args: &[&str]) -> Option<String> {
    let port = match args {
        ["--board"] => DEFAULT_PORT,
        ["--board", port] => port.parse().ok()?,
        _ => return None,
    };
    Some(match Board::new(port) {
        Ok(end) => run(io::stdin(), io::stdout(), end, || ()).to_string(),
        Err(e) => format!("port {port}: {e}"),
    })
}

/// Pass datagrams both ways until something breaks, and say what. Calls `ready`
/// when the other end answers. Its threads may outlive it, so end the program.
pub fn run(
    mut input: impl Read + Send + 'static,
    mut output: impl Write + Send + 'static,
    end: impl End,
    ready: impl FnOnce(),
) -> io::Error {
    let end = Arc::new(end);
    let (news, events) = channel();
    thread::spawn({
        let (end, news) = (end.clone(), news.clone());
        move || {
            let mut buffer = [0; MAX_BYTES];
            let result = greeted(&mut input).and_then(|()| {
                loop {
                    let _ = news.send(Ok(()));
                    let n = read(&mut input, &mut buffer)?;
                    if n > 0 {
                        end.send(&buffer[..n]);
                    }
                }
            });
            let _ = news.send(result.map_err(|e| match e.kind() {
                ErrorKind::UnexpectedEof => io::Error::other("the other end has gone"),
                _ => e,
            }));
        }
    });
    thread::spawn(move || {
        let mut buffer = [0; MAX_BYTES];
        let mut run = || -> io::Result<()> {
            output.write_all(GREETING)?;
            output.flush()?;
            let mut sent = Instant::now();
            loop {
                match end.receive(&mut buffer) {
                    Some(n) => write(&mut output, &buffer[..n])?,
                    None if sent.elapsed() > KEEP_ALIVE => write(&mut output, &[])?,
                    None => continue,
                }
                sent = Instant::now();
            }
        };
        let _ = news.send(run());
    });
    // No limit for the first sign: somebody may have to type a password.
    match events.recv() {
        Ok(Ok(())) => ready(),
        Ok(Err(e)) => return e,
        Err(_) => return ErrorKind::BrokenPipe.into(),
    }
    loop {
        match events.recv_timeout(SILENT) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return e,
            Err(RecvTimeoutError::Timeout) => return ErrorKind::TimedOut.into(),
            Err(RecvTimeoutError::Disconnected) => return ErrorKind::BrokenPipe.into(),
        }
    }
}

fn greeted(input: &mut impl Read) -> io::Result<()> {
    let mut greeting = [0; GREETING.len()];
    input.read_exact(&mut greeting)?;
    if greeting == GREETING {
        Ok(())
    } else {
        Err(io::Error::other("the other end is not an M17 tunnel"))
    }
}

fn read(input: &mut impl Read, buffer: &mut [u8; MAX_BYTES]) -> io::Result<usize> {
    let mut length = [0; 2];
    input.read_exact(&mut length)?;
    let n = usize::from(u16::from_be_bytes(length));
    let datagram = buffer
        .get_mut(..n)
        .ok_or_else(|| io::Error::other("the other end sent nonsense"))?;
    input.read_exact(datagram)?;
    Ok(n)
}

fn write(output: &mut impl Write, datagram: &[u8]) -> io::Result<()> {
    let length = u16::try_from(datagram.len()).map_err(io::Error::other)?;
    // In one piece, or the second half may wait for the first to be confirmed.
    let mut bytes = length.to_be_bytes().to_vec();
    bytes.extend(datagram);
    output.write_all(&bytes)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The other end gives up when it hears nothing for a while.
    #[test]
    fn a_slow_lookup_does_not_stop_the_keep_alives() {
        let reflector = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = reflector.local_addr().unwrap().port();
        let mut remote = Remote::new("127.0.0.1", port);
        let old = remote.socket().0.unwrap();
        remote.open = |host, port| {
            thread::sleep(Duration::from_millis(1500));
            open(host, port)
        };
        // As if nothing had come from the reflector for too long.
        let long_ago = Instant::now().checked_sub(STALE * 2).unwrap();
        remote.socket.lock().unwrap().1 = long_ago;
        let started = Instant::now();
        assert_eq!(remote.receive(&mut [0; 64]), None);
        assert!(started.elapsed() < Duration::from_millis(1200));
        // The old address still works in the meantime.
        let to = old.local_addr().unwrap();
        reflector.send_to(b"PING", to).unwrap();
        assert_eq!(remote.receive(&mut [0; 64]), Some(4));
        let deadline = started + Duration::from_secs(10);
        while Arc::ptr_eq(&remote.socket().0.unwrap(), &old) {
            assert!(Instant::now() < deadline, "no new socket");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn datagrams_survive_and_damage_is_an_error() {
        let mut bytes = Vec::new();
        for datagram in [&b"one"[..], b"", &[7; MAX_BYTES]] {
            write(&mut bytes, datagram).unwrap();
        }
        let (mut input, mut buffer) = (&bytes[..], [0; MAX_BYTES]);
        assert_eq!(read(&mut input, &mut buffer).unwrap(), 3);
        assert_eq!(&buffer[..3], b"one");
        assert_eq!(read(&mut input, &mut buffer).unwrap(), 0);
        assert_eq!(read(&mut input, &mut buffer).unwrap(), MAX_BYTES);
        // The end, a length that is too large, and one cut short.
        for mut bad in [&b""[..], &[0xFF; 9000], &[0, 5, 1, 2]] {
            assert!(read(&mut bad, &mut buffer).is_err());
        }
        assert!(greeted(&mut &b"root@pluto's password"[..]).is_err());
    }
}

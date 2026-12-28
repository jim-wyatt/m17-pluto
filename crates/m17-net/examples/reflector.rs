//! A simulated reflector on a UDP port, for a hotspot without the internet.
//!
//! cargo run -p m17-net --example reflector -- [ADDRESS:PORT] [MODULES]

use m17_net::sim::Reflector;
use std::{
    error::Error,
    io::ErrorKind::{TimedOut, WouldBlock},
    net::UdpSocket,
    time::{Duration, Instant},
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Only this computer can reach it, unless told otherwise.
    let address = args.first().map_or("127.0.0.1:17000", String::as_str);
    let modules = args.get(1).map_or("A", String::as_str);
    let socket = UdpSocket::bind(address)?;
    socket.set_read_timeout(Some(Duration::from_millis(5)))?;
    let mut reflector = Reflector::new("M17-SIM", modules, Instant::now())?;
    let mut datagram = [0; 2048];
    println!("modules {modules} on {address}");
    loop {
        match socket.recv_from(&mut datagram) {
            Ok((n, from)) => reflector.receive(Instant::now(), from, &datagram[..n]),
            Err(e) if matches!(e.kind(), WouldBlock | TimedOut) => {}
            Err(e) => return Err(e.into()),
        }
        reflector.poll(Instant::now());
        while let Some((to, datagram)) = reflector.transmit() {
            // A client that has gone away is not our problem.
            let _ = socket.send_to(&datagram, to);
        }
    }
}

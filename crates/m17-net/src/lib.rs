//! Reflector client.
//!
//! `packet` is the wire format, `client` the protocol as a state machine
//! without sockets or a clock, and `link` runs it over UDP. `sim` is a
//! reflector to test against. `tunnel` carries the traffic of a board that has no
//! network.
//!
//! The M17 specification does not describe this protocol. It follows mrefd, the
//! usual reflector: its Packet-Description.md, and its source where that is
//! silent.

pub mod client;
pub mod link;
pub mod packet;
pub mod sim;
pub mod tunnel;

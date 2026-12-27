//! M17 hotspot, receive only.
//!
//! radio (`source`) -> `relay` -> reflector (`m17-net`) -> `playout` -> `Output`
//!
//! `relay` and `playout` have no I/O and take the time as an argument.
//! `run` connects them.

pub mod config;
pub mod playout;
pub mod relay;
pub mod run;
pub mod source;

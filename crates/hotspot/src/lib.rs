//! M17 hotspot.
//!
//! radio (`source`) -> `relay` -> reflector (`m17-net`) -> `playout` -> `Output`
//!                                                              \-> `air` -> `transmitter` -> `pluto_sink`
//!
//! `relay`, `playout` and `air` have no I/O and take the time as an argument.
//! `run` connects them.

pub mod air;
pub mod config;
pub mod playout;
pub mod pluto_sink;
pub mod relay;
pub mod run;
pub mod source;
pub mod transmitter;

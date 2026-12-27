//! M17 hotspot. It can transmit into a file, but not yet with a radio.
//!
//! radio (`source`) -> `relay` -> reflector (`m17-net`) -> `playout` -> `Output`
//!                                                              \-> `air` -> `transmitter`
//!
//! `relay`, `playout` and `air` have no I/O and take the time as an argument.
//! `run` connects them.

pub mod air;
pub mod config;
pub mod playout;
pub mod relay;
pub mod run;
pub mod source;
pub mod transmitter;

//! M17 hotspot.
//!
//! radio (`source`) -> `relay` -> reflector (`m17-net`) -> `playout` -> `Output`
//!                                                              \-> `air` -> `transmitter` -> `pluto_sink`
//!
//! `relay`, `playout` and `air` have no I/O and take the time as an argument.
//! `run` connects them, and tells `status` what happens, for the page `web`
//! serves.

pub mod air;
pub mod config;
#[cfg(test)]
#[path = "../../m17-radio/src/fake.rs"]
mod fake;
pub mod json;
pub mod playout;
pub mod pluto_sink;
pub mod relay;
pub mod run;
pub mod source;
pub mod status;
pub mod summary;
pub mod transmitter;
pub mod web;

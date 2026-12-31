//! M17 hotspot.
//!
//! radio (`source`) -> `relay` -> reflector (`m17-net`) -> `playout` -> `Output`
//!                                                              \-> `air` -> `transmitter` -> `pluto_sink`
//!                                                                                      or `board_sink`
//!
//! `relay`, `playout`, `packets` and `air` have no I/O and take the time as an argument.
//! `run` connects them, and tells `status` what happens, for the page `web`
//! serves.

#![deny(clippy::print_stdout, clippy::print_stderr)]

// The name that `bert_tx.rs` and `signal_tx.rs` know this crate by.
#[cfg(test)]
extern crate self as hotspot;

pub mod air;
// Two bench tools, here only to be tried with the pretended radios. The hotspot has none of
// them.
#[cfg(test)]
#[path = "../examples/bert_tx.rs"]
#[allow(dead_code, clippy::duplicate_mod)]
mod bert_tx;
#[cfg(all(test, not(target_arch = "arm")))]
#[path = "../examples/signal_tx.rs"]
#[allow(dead_code, clippy::duplicate_mod)]
mod signal_tx;
// The board that a program for a Pluto has no use for.
#[cfg(not(target_arch = "arm"))]
pub mod board_sink;
pub mod config;
#[cfg(test)]
#[path = "../../m17-radio/src/fake.rs"]
mod fake;
#[cfg(all(test, not(target_arch = "arm")))]
#[path = "../../m17-radio/src/fake_sx1255.rs"]
mod fake_sx1255;
pub mod json;
pub mod packets;
pub mod playout;
pub mod pluto_sink;
mod recheck;
pub mod relay;
pub mod run;
pub mod source;
pub mod status;
pub mod summary;
pub mod transmitter;
pub mod txguard;
pub mod web;

/// Writes a line of the log. A reader that has gone or a full disk must not end
/// the hotspot, as it would with `println!`: the line is lost, and the next one
/// is tried again.
pub fn print_line(mut to: impl std::io::Write, text: impl std::fmt::Display) {
    let _ = to.write_all(format!("{text}\n").as_bytes());
}

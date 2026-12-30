//! Radio backends.

// The name that `fake.rs` knows this crate by, as `hotspot` tests with it too.
#[cfg(test)]
extern crate self as m17_radio;

#[cfg(test)]
mod fake;
pub mod file;
pub mod hardware;
// Not for a Pluto, which has little room.
#[cfg(not(target_arch = "arm"))]
pub mod hat;
pub mod pluto;
pub mod sim;
pub mod sx1255;
pub mod watchdog;

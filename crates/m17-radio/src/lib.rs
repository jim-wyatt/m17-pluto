//! Radio backends.

// The name that `fake.rs` knows this crate by, as `hotspot` tests with it too.
#[cfg(test)]
extern crate self as m17_radio;

#[cfg(test)]
mod fake;
// Not for a Pluto, which has little room.
#[cfg(not(target_arch = "arm"))]
pub mod beat;
pub mod file;
pub mod hardware;
#[cfg(not(target_arch = "arm"))]
pub mod hat;
pub mod pluto;
#[cfg(not(target_arch = "arm"))]
pub mod rate;
pub mod sim;
pub mod sx1255;
pub mod watchdog;

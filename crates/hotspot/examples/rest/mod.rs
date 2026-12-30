//! The pause of a bench tool after it has transmitted. The hotspot remembers how long it
//! was on the air and keeps to 10 minutes in any 15. A tool sends once and ends, and the
//! next start knows nothing of it, so it keeps its own start from ending too early.

use std::{
    thread::sleep,
    time::{Duration, Instant},
};

/// Half as long would be 10 minutes in 15 only on average: with 160 s each time, some 15
/// minutes have 640 s in them. With this, none has more than 600 s, whatever the lengths
/// up to 180 s are.
pub fn length(on_air: Duration) -> Duration {
    on_air * 3 / 4
}

/// Waits with the transmitter off, unless `ended` says otherwise.
pub fn rest(on_air: Duration, ended: impl Fn() -> bool, say: impl Fn(String)) {
    let seconds = |time: Duration| time.as_secs_f64().ceil();
    let (start, length) = (Instant::now(), length(on_air));
    say(format!(
        "waiting {} s with the transmitter off, to keep to 10 minutes on the air in any 15; \
         if you end this now, wait as long before you transmit again",
        seconds(length)
    ));
    while start.elapsed() < length {
        if ended() {
            let left = length.saturating_sub(start.elapsed());
            say(format!(
                "not waited: transmit again in {} s at the earliest",
                seconds(left)
            ));
            return;
        }
        sleep(Duration::from_millis(20));
    }
}

//! What goes on the air and when, without I/O.

use hotspot::{
    air::{Air, ECHO_DELAY, FREE, MAX_FRAMES, MAX_ON_AIR, Order, SILENCE, TURNAROUND, WINDOW},
    playout::Step,
};
use m17_net::packet::{LAST_FRAME, StreamPacket};
use m17_phy::{
    IQ_RATE,
    rx::{Event, Receiver, Signal},
    tx::Modulator,
};
use m17_sys::{Lsf, StreamFrame, TYPE_VOICE_STREAM};
use std::time::{Duration, Instant};

const MS: Duration = Duration::from_millis(1);

fn talker(kind: u16) -> Lsf {
    Lsf::new("N0CALL", "PARROT", kind).unwrap()
}

fn payload(n: u16) -> [u8; 16] {
    std::array::from_fn(|j| n.wrapping_mul(16).wrapping_add(j as u16) as u8)
}

fn frame(n: u16) -> Step {
    Step::Frame(Some(StreamPacket {
        stream_id: 1,
        lsf: talker(TYPE_VOICE_STREAM),
        frame_number: n,
        payload: payload(n & !LAST_FRAME),
    }))
}

fn rf_frame() -> Event {
    Event::Frame {
        frame: StreamFrame {
            frame_number: 0,
            payload: [0; 16],
            lich: None,
            metric: 0,
        },
        synced: true,
        signal: Signal {
            offset_hz: 0.0,
            deviation_hz: 2400.0,
        },
    }
}

struct Bench {
    air: Air,
    start: Instant,
    orders: Vec<Order>,
}

impl Bench {
    fn new() -> Self {
        Bench {
            air: Air::new("W1AW", Some("M17-TST A"), 3).unwrap(),
            start: Instant::now(),
            orders: Vec::new(),
        }
    }

    fn at(&self, ms: u32) -> Instant {
        self.start + ms * MS
    }

    fn step(&mut self, ms: u32, step: Step) {
        self.air.step(self.at(ms), &step, &mut self.orders);
    }

    fn poll(&mut self, ms: u32) {
        self.air.poll(self.at(ms), &mut self.orders);
    }

    /// Modulate and receive all orders so far, one list per transmission.
    fn received(&self) -> Vec<Vec<Event>> {
        let mut all = Vec::new();
        let mut iq = Vec::new();
        let mut modulator = Modulator::default();
        let mut keyed = false;
        for order in &self.orders {
            match order {
                Order::Key => {
                    assert!(!keyed);
                    (keyed, modulator) = (true, Modulator::default());
                    iq.clear();
                }
                Order::Symbols(s) => {
                    assert!(keyed);
                    modulator.modulate(s, &mut iq);
                }
                Order::Unkey => {
                    assert!(keyed);
                    keyed = false;
                    modulator.flush(&mut iq);
                    let mut events = Vec::new();
                    Receiver::default().process(&iq, &mut events);
                    all.push(events);
                }
                Order::Note(_) | Order::Check | Order::Recheck => {}
            }
        }
        assert!(!keyed, "left on the air");
        all
    }
}

fn frames(events: &[Event]) -> Vec<(u16, [u8; 16])> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Frame { frame, .. } => Some((frame.frame_number, frame.payload)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_stream_goes_out_whole_under_our_callsign() {
    let mut b = Bench::new();
    b.step(0, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(0, frame(0));
    assert!(b.air.deaf(b.at(1)));
    b.step(40, frame(1));
    b.step(80, Step::Frame(None));
    b.step(120, frame(3 | LAST_FRAME));
    b.step(120, Step::End);
    let events = b.received().remove(0);
    let Event::Lsf(lsf) = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("W1AW", "@ALL"));
    // Stream, voice, extended callsign data, CAN 3.
    assert_eq!(lsf.type_field(), 1 | 0b10 << 1 | 0b10 << 5 | 3 << 7);
    let meta = |range: std::ops::Range<usize>| m17_sys::callsign(lsf.0[range].try_into().unwrap());
    assert_eq!(meta(14..20), "N0CALL");
    assert_eq!(meta(20..26), "M17-TST A");
    assert_eq!(lsf.0[26..28], [0, 0]);
    assert_eq!(
        frames(&events),
        [
            (0, payload(0)),
            (1, payload(1)),
            (2, SILENCE),
            (3 | LAST_FRAME, payload(3))
        ]
    );
    assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
}

#[test]
fn a_stream_without_an_end_still_ends_properly() {
    let mut b = Bench::new();
    b.step(0, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(0, frame(5));
    b.step(40, Step::End);
    let events = b.received().remove(0);
    assert_eq!(
        frames(&events),
        [(5, payload(5)), (6 | LAST_FRAME, SILENCE)]
    );
    assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
}

#[test]
fn nobody_is_talked_over() {
    let mut b = Bench::new();
    b.air.heard(b.at(0), &rf_frame());
    b.step(10, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(10, frame(0));
    b.air.heard(b.at(40), &Event::End { timed_out: false });
    b.step(50, frame(1));
    // A lost frame is no reason to start.
    b.step(300, Step::Frame(None));
    assert_eq!(b.orders, []);
    // Once the channel is clear, join in the middle.
    let clear = 40 + TURNAROUND.as_millis() as u32;
    b.step(clear, frame(6));
    b.step(clear + 40, frame(7 | LAST_FRAME));
    b.step(clear + 40, Step::End);
    let events = b.received().remove(0);
    assert_eq!(
        frames(&events),
        [(6, payload(6)), (7 | LAST_FRAME, payload(7))]
    );
}

/// A long packet takes 1.3 s.
#[test]
fn a_packet_is_not_talked_over() {
    let signal = Signal {
        offset_hz: 0.0,
        deviation_hz: 2400.0,
    };
    let mut b = Bench::new();
    b.air.heard(b.at(0), &Event::Lsf(talker(0)));
    b.step(10, Step::Start(talker(TYPE_VOICE_STREAM)));
    for n in 0..33 {
        let synced = n % 5 != 3;
        let packet_frame = Event::PacketFrame { synced, signal };
        b.air.heard(b.at(40 * n + 40), &packet_frame);
        b.step(40 * n + 50, frame(n as u16));
    }
    b.air.heard(b.at(1330), &Event::Packet(vec![0; 823]));
    b.air.heard(b.at(1330), &Event::End { timed_out: false });
    b.step(1340, frame(33));
    assert_eq!(b.orders, []);
    b.step(1330 + TURNAROUND.as_millis() as u32, frame(38));
    assert!(b.orders.contains(&Order::Key));
}

#[test]
fn a_receiver_that_died_does_not_block_for_ever() {
    let mut b = Bench::new();
    b.air.heard(b.at(0), &rf_frame());
    b.step(900, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(900, frame(0));
    assert_eq!(b.orders, []);
    b.step(1001, frame(1));
    assert!(b.orders.contains(&Order::Key));
}

#[test]
fn the_next_one_waits_for_the_transmitter() {
    let mut b = Bench::new();
    b.step(0, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(0, frame(LAST_FRAME));
    b.step(0, Step::End);
    let sent = b.orders.len();
    b.step(40, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(40, frame(0));
    assert_eq!(b.orders.len(), sent);
    b.air.finished(b.at(170));
    assert!(b.air.deaf(b.at(200)) && !b.air.deaf(b.at(300)));
    b.step(200, frame(1));
    assert_eq!(b.orders.len(), sent);
    b.step(400, frame(2));
    assert!(b.orders.len() > sent);
}

#[test]
fn a_failed_transmission_is_not_resumed() {
    let mut b = Bench::new();
    b.step(0, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(0, frame(0));
    let sent = b.orders.len();
    b.air.finished(b.at(20));
    for n in 1..50 {
        b.step(40 * n, frame(n as u16));
    }
    b.step(2000, Step::End);
    assert_eq!(b.orders.len(), sent);
    assert!(b.air.idle());
}

/// M17_spec 2.2.0: "A hash address shall not be used as a source address", and the
/// broadcast address and those above it are only for destinations, or reserved.
#[test]
fn streams_from_nobody_stay_off_the_air() {
    let keyed = |source: u64| {
        let mut lsd: [u8; 28] = talker(TYPE_VOICE_STREAM).0[..28].try_into().unwrap();
        lsd[6..12].copy_from_slice(&source.to_be_bytes()[2..]);
        let mut b = Bench::new();
        b.step(0, Step::Start(Lsf::from_lsd(&lsd)));
        b.step(0, frame(0));
        b.step(40, Step::End);
        b.poll(5000);
        b.orders.contains(&Order::Key)
    };
    assert!(keyed(1) && keyed(0xEE6B_27FF_FFFF));
    let hash = 0xEE6B_2800_0001;
    for source in [0, 0xEE6B_2800_0000, hash, 0xF461_0900_0000, (1 << 48) - 1] {
        assert!(!keyed(source), "{source:x}");
    }
}

#[test]
fn encrypted_and_data_streams_stay_off_the_air() {
    for kind in [0x000D, 0x0015, 0x001D, 0x0003, 0x0007, 0x0001] {
        let mut b = Bench::new();
        b.step(0, Step::Start(talker(kind)));
        b.step(0, frame(0));
        b.step(40, Step::End);
        b.air.echo(b.at(100), &talker(kind), vec![Some([0; 16])]);
        b.poll(5000);
        assert!(!b.orders.contains(&Order::Key), "{kind:04x}");
    }
}

#[test]
fn an_echo_waits_and_is_addressed_to_its_sender() {
    let mut b = Bench::new();
    b.air.heard(b.at(0), &Event::End { timed_out: false });
    let recorded = vec![Some(payload(0)), None, Some(payload(2))];
    b.air.echo(b.at(0), &talker(TYPE_VOICE_STREAM), recorded);
    let delay = ECHO_DELAY.as_millis() as u32;
    b.poll(delay - 1);
    assert_eq!(b.orders, []);
    // Somebody else speaks first.
    b.air.heard(b.at(delay - 1), &rf_frame());
    b.poll(delay);
    assert_eq!(b.orders, []);
    b.air.heard(b.at(delay), &Event::End { timed_out: false });
    // Reflector traffic waits for it.
    b.step(1000, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(1000, frame(0));
    assert_eq!(b.orders, []);
    let count = |b: &Bench| {
        let symbols = |o: &&Order| matches!(o, Order::Symbols(_));
        b.orders.iter().filter(symbols).count()
    };
    b.poll(1000);
    assert_eq!(count(&b), 3);
    b.poll(1039);
    assert_eq!(count(&b), 3);
    b.poll(1040);
    b.poll(1080);
    let events = b.received().remove(0);
    let Event::Lsf(lsf) = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("W1AW", "N0CALL"));
    assert_eq!(
        frames(&events),
        [(0, payload(0)), (1, SILENCE), (2 | LAST_FRAME, payload(2))]
    );
}

#[test]
fn a_transmission_stops_before_180_seconds() {
    let mut b = Bench::new();
    b.step(0, Step::Start(talker(TYPE_VOICE_STREAM)));
    for n in 0..5000 {
        b.step(40 * u32::from(n), frame(n));
    }
    let symbols: usize = b
        .orders
        .iter()
        .map(|o| {
            if let Order::Symbols(s) = o {
                s.len()
            } else {
                0
            }
        })
        .sum();
    assert_eq!(symbols, 192 * MAX_FRAMES as usize);
    // The modulator adds 12 symbols of tail.
    assert!((symbols + 12) as f32 / 4800.0 < 180.0 && IQ_RATE == 384_000.0);
    let keys = b.orders.iter().filter(|o| **o == Order::Key).count();
    let unkeys = b.orders.iter().filter(|o| **o == Order::Unkey).count();
    assert_eq!((keys, unkeys), (1, 1));
}

/// The computer paused, and the transmitter stopped for want of frames.
#[test]
fn a_stream_goes_on_after_an_interruption() {
    let mut b = Bench::new();
    b.step(0, Step::Start(talker(TYPE_VOICE_STREAM)));
    b.step(0, frame(0));
    let sent = b.orders.len();
    b.air.interrupted(b.at(300));
    assert!(b.air.busy(b.at(400)));
    b.step(320, frame(8));
    assert_eq!(b.orders.len(), sent);
    b.step(520, frame(13));
    assert_eq!(b.orders.iter().filter(|o| **o == Order::Key).count(), 2);

    // The time limit covers both parts.
    let symbols = |b: &Bench| {
        let is_symbols = |o: &&Order| matches!(o, Order::Symbols(_));
        b.orders.iter().filter(is_symbols).count()
    };
    for n in 14..2 * MAX_FRAMES {
        b.step(40 * n, frame(n as u16));
    }
    assert!(symbols(&b) <= MAX_FRAMES as usize + 1);
    assert!(b.orders.iter().rev().any(|o| *o == Order::Unkey));
}

#[test]
fn an_interrupted_echo_is_over() {
    let mut b = Bench::new();
    b.air
        .echo(b.start, &talker(TYPE_VOICE_STREAM), vec![Some([1; 16]); 50]);
    let due = ECHO_DELAY.as_millis() as u32;
    b.poll(due);
    b.air.interrupted(b.at(due + 300));
    let sent = b.orders.len();
    b.poll(due + 2000);
    assert_eq!(b.orders.len(), sent);
    assert!(b.air.idle());
}

#[test]
fn a_computer_that_is_too_slow_gives_up() {
    let mut b = Bench::new();
    b.step(0, Step::Start(talker(TYPE_VOICE_STREAM)));
    for n in 0..500u32 {
        b.step(40 * n, frame(n as u16));
        if n % 10 == 5 {
            b.air.interrupted(b.at(40 * n + 20));
        }
    }
    let keyed = b.orders.iter().filter(|o| **o == Order::Key).count();
    assert_eq!(keyed, 4);
}

#[test]
fn a_transmitter_that_refuses_is_left_alone() {
    let mut b = Bench::new();
    let lsf = Lsf::new("W1AW", "ECHO", TYPE_VOICE_STREAM).unwrap();
    // One echo waits already, and one comes later. Neither is made up for.
    b.air.echo(b.at(0), &lsf, vec![Some([7; 16]); 5]);
    b.air.set_refused(true);
    b.air.echo(b.at(10), &lsf, vec![Some([7; 16]); 5]);
    b.step(20, Step::Start(talker(TYPE_VOICE_STREAM)));
    for n in 0..100 {
        b.step(20 + 40 * n, frame(n as u16));
        b.poll(20 + 40 * n);
    }
    assert!(b.air.idle() && !b.air.busy(b.at(4000)));
    assert_eq!(b.orders, []);
    // Whoever still talks then is picked up.
    b.air.set_refused(false);
    for n in 100..110 {
        b.step(20 + 40 * n, frame(n as u16));
        b.poll(20 + 40 * n);
    }
    b.step(4500, Step::End);
    let sent = b.received();
    assert_eq!(sent.len(), 1);
    assert_eq!(frames(&sent[0])[0].0, 100);
}

/// The hotspot with a transmitter that goes off 1 s after its last order.
struct Day {
    b: Bench,
    /// Now, in frames of 40 ms.
    tick: u32,
    off_at: Option<u32>,
    /// Of every tick, whether the transmitter was on.
    on: Vec<bool>,
    log: Vec<(u32, String)>,
}

impl Day {
    fn new() -> Self {
        Day {
            b: Bench::new(),
            tick: 0,
            off_at: None,
            on: Vec::new(),
            log: Vec::new(),
        }
    }

    fn pass(&mut self, step: Option<Step>) {
        let ms = 40 * self.tick;
        if let Some(step) = step {
            self.b.step(ms, step);
        }
        self.b.poll(ms);
        let mut on = self.on.last() == Some(&true);
        for order in self.b.orders.drain(..) {
            match order {
                Order::Key => on = true,
                Order::Unkey => self.off_at = Some(self.tick + 25),
                Order::Note(text) => self.log.push((self.tick, text)),
                _ => {}
            }
        }
        if self.off_at.take_if(|at| *at == self.tick).is_some() {
            self.b.air.finished(self.b.at(ms));
            on = false;
        }
        self.on.push(on);
        self.tick += 1;
    }

    fn stream(&mut self, frames: u32) {
        self.pass(Some(Step::Start(talker(TYPE_VOICE_STREAM))));
        for n in 0..frames {
            let last = if n + 1 == frames { LAST_FRAME } else { 0 };
            self.pass(Some(frame(n as u16 & !LAST_FRAME | last)));
        }
        self.pass(Some(Step::End));
    }

    fn quiet(&mut self, ticks: u32) {
        (0..ticks).for_each(|_| self.pass(None));
    }

    fn times(&self, what: &str) -> Vec<u32> {
        let found = self.log.iter().filter(|(_, text)| text.contains(what));
        found.map(|(tick, _)| *tick).collect()
    }

    /// The most ticks on the air in any `WINDOW`.
    fn busiest(&self) -> u32 {
        let window = ticks(WINDOW) as usize;
        let (mut sum, mut most) = (0, 0);
        for (i, on) in self.on.iter().enumerate() {
            sum += u32::from(*on);
            sum -= u32::from(i >= window && self.on[i - window]);
            most = most.max(sum);
        }
        most
    }
}

fn ticks(t: Duration) -> u32 {
    (t.as_millis() / 40) as u32
}

/// Whoever sends, and however it is cut into pieces.
#[test]
fn never_on_the_air_for_more_than_10_minutes_in_15() {
    // Short ones, long ones, and one that never ends.
    for (frames, pause) in [(50, 100), (700, 10), (4250, 250), (100_000, 10)] {
        let mut day = Day::new();
        while day.tick < ticks(Duration::from_secs(5400)) {
            day.stream(frames);
            day.quiet(pause);
        }
        let most = day.busiest();
        assert!(most <= ticks(MAX_ON_AIR), "{frames}: {most}");
        let (began, ended) = (day.times("nothing is sent"), day.times("rested"));
        if frames == 50 {
            // Half of the time is less than the limit.
            assert_eq!((began.len(), ended.len()), (0, 0));
            continue;
        }
        if frames < 100_000 {
            assert!(most > ticks(MAX_ON_AIR) - 100, "{frames}: {most}");
            assert!(began.len() >= 2, "{frames}: {began:?}");
        }
        for (began, ended) in began.iter().zip(&ended) {
            // No longer than the log says, and not in small pieces.
            assert!(ended - began <= ticks(Duration::from_secs(362)));
            assert!(ended - began >= ticks(FREE));
        }
    }
}

#[test]
fn the_rest_is_announced_once_and_ends_in_the_middle_of_a_stream() {
    let mut day = Day::new();
    for _ in 0..3 {
        day.stream(4250);
        day.quiet(250);
    }
    assert!(!day.b.air.resting());
    day.stream(4250);
    let cut = ", cut off after 10 minutes on the air in 15";
    assert_eq!(day.times(cut).len(), 1);
    assert_eq!(day.times("nothing is sent").len(), 1);
    assert!(day.b.air.resting() && day.b.air.idle());
    // Nothing waits for the end of it: neither a stream nor an echo.
    let now = day.b.at(40 * day.tick);
    assert!(!day.b.air.busy(now));
    let lsf = Lsf::new("W1AW", "ECHO", TYPE_VOICE_STREAM).unwrap();
    day.b.air.echo(now, &lsf, vec![Some([7; 16]); 50]);
    assert!(day.b.air.idle());

    let keyed = day.times("from the reflector").len();
    assert_eq!(keyed, 4);
    // The rest lasts until the first transmission is 60 s out of the window.
    day.quiet(ticks(Duration::from_secs(170)));
    day.stream(4250);
    let (rested, again) = (day.times("rested"), day.times("from the reflector"));
    assert_eq!((rested.len(), again.len()), (1, keyed + 1), "{:?}", day.log);
    assert!((rested[0]..rested[0] + 2).contains(&again[keyed]));
}

#[test]
fn echoes_count_for_the_limit_too() {
    let mut day = Day::new();
    let lsf = Lsf::new("W1AW", "ECHO", TYPE_VOICE_STREAM).unwrap();
    for _ in 0..8 {
        let now = day.b.at(40 * day.tick);
        day.b.air.echo(now, &lsf, vec![Some([7; 16]); 2500]);
        day.quiet(2600);
    }
    assert_eq!(day.times("W1AW, echo").len(), 6);
    assert_eq!(day.times("nothing is sent").len(), 1);
    assert!(day.busiest() <= ticks(MAX_ON_AIR));
}

/// After a restart, a board's own guard remembers what this program has forgotten.
#[test]
fn the_larger_count_of_the_time_on_the_air_is_the_one_that_counts() {
    let seconds = Duration::from_secs;
    let mut day = Day::new();
    let count = |day: &mut Day, s: u64| {
        let now = day.b.at(40 * day.tick);
        day.b.air.set_counted(Some((now, seconds(s))));
    };
    count(&mut day, 597);
    day.stream(100);
    assert_eq!(day.times("from the reflector").len(), 1);
    // Whether or not there is more to hear from it.
    assert_eq!(day.times("cut off after 10 minutes").len(), 1);
    let on = day.on.iter().filter(|on| **on).count();
    assert!(on < 60, "{on}");
    day.quiet(300);
    assert!(day.b.air.resting());
    count(&mut day, 541);
    day.quiet(1);
    assert!(day.b.air.resting(), "it rests until a minute is free");
    count(&mut day, 540);
    day.quiet(1);
    assert!(!day.b.air.resting());
    // A smaller one changes nothing.
    for _ in 0..3 {
        count(&mut day, 0);
        day.stream(4250);
        day.quiet(250);
    }
    count(&mut day, 0);
    day.stream(4250);
    assert_eq!(day.times("nothing is sent").len(), 2);
}

/// It would come minutes late.
#[test]
fn an_echo_does_not_wait_for_the_end_of_the_rest() {
    let mut day = Day::new();
    for _ in 0..3 {
        day.stream(4250);
        day.quiet(250);
    }
    day.pass(Some(Step::Start(talker(TYPE_VOICE_STREAM))));
    day.pass(Some(frame(0)));
    let lsf = Lsf::new("W1AW", "ECHO", TYPE_VOICE_STREAM).unwrap();
    let now = day.b.at(40 * day.tick);
    day.b.air.echo(now, &lsf, vec![Some([7; 16]); 50]);
    for n in 1..4000 {
        day.pass(Some(frame(n)));
    }
    assert!(day.b.air.resting() && day.b.air.idle());
    day.quiet(ticks(Duration::from_secs(400)));
    assert_eq!(day.times("rested").len(), 1);
    assert_eq!(day.times("W1AW, echo").len(), 0);
}

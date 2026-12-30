//! What a reflector can make the transmitter do: the client, the playback and the
//! rules for the air, connected as in `run`, with the time made up.

use hotspot::{
    air::{Air, Order},
    playout::{Playout, Step},
};
use m17_net::{
    client::{Client, Config, Event},
    packet::{LAST_FRAME, StreamPacket},
};
use m17_phy::rx::Event as Heard;
use m17_sys::{Lsf, TYPE_VOICE_STREAM};
use std::time::{Duration, Instant};

const MS: Duration = Duration::from_millis(1);
/// What a Pluto needs to stop, with the proof that its watchdog works.
const TAIL: Duration = Duration::from_millis(1100);
const SIGNED: u16 = 1 << 11;

struct World {
    start: Instant,
    now: Instant,
    client: Client,
    playout: Playout,
    air: Air,
    /// How long the transmitter needs to stop.
    tail: Duration,
    stops: Option<Instant>,
    /// From and to, in ms.
    on_air: Vec<(u128, Option<u128>)>,
    notes: Vec<String>,
    /// The most frames that were due at once.
    burst: usize,
}

impl World {
    fn new(tail: Duration) -> Self {
        let now = Instant::now();
        let config = Config {
            callsign: "W1AW    H".into(),
            module: 'A',
            listen_only: false,
        };
        let mut world = World {
            start: now,
            now,
            client: Client::new(&config, now).unwrap(),
            playout: Playout::new(200 * MS),
            air: Air::new("W1AW", None, 0).unwrap(),
            tail,
            stops: None,
            on_air: Vec::new(),
            notes: Vec::new(),
            burst: 0,
        };
        world.tick();
        world.client.receive(now, b"ACKN");
        world
    }

    fn send(&mut self, stream_id: u16, kind: u16, frame_number: u16) {
        let packet = StreamPacket {
            stream_id,
            lsf: Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM | kind).unwrap(),
            frame_number,
            payload: [7; 16],
        };
        self.client.receive(self.now, &packet.to_bytes());
    }

    fn tick(&mut self) {
        self.client.poll(self.now);
        while self.client.transmit().is_some() {}
        while let Some(event) = self.client.event() {
            match event {
                Event::Frame(packet) => self.playout.push(self.now, packet),
                Event::End { stream_id, .. } => self.playout.close(stream_id),
                _ => {}
            }
        }
        let (mut steps, mut orders) = (Vec::new(), Vec::new());
        if self.air.busy(self.now) {
            self.playout.hold(self.now);
        }
        self.playout.poll(self.now, &mut steps);
        let frames = steps.iter().filter(|s| matches!(s, Step::Frame(_)));
        self.burst = self.burst.max(frames.count());
        for step in &steps {
            self.air.step(self.now, step, &mut orders);
        }
        self.air.poll(self.now, &mut orders);
        let ms = (self.now - self.start).as_millis();
        for order in orders {
            match order {
                Order::Key => self.on_air.push((ms, None)),
                Order::Unkey => self.stops = Some(self.now + self.tail),
                Order::Note(text) => self.notes.push(text),
                Order::Symbols(_) | Order::Check | Order::Recheck => {}
            }
        }
        if self.stops.is_some_and(|t| self.now >= t) {
            self.stops = None;
            self.on_air.last_mut().unwrap().1 = Some(ms);
            self.air.finished(self.now);
        }
    }

    fn wait(&mut self, ms: u32) {
        for _ in 0..ms / 5 {
            self.now += 5 * MS;
            self.tick();
        }
    }

    /// Lengths of the transmissions, in ms. The last one has to be over.
    fn lengths(&self) -> Vec<u128> {
        self.on_air.iter().map(|(a, b)| b.unwrap() - a).collect()
    }
}

/// One frame now and then would otherwise keep the transmitter on.
#[test]
fn a_trickle_does_not_hold_the_transmitter() {
    let mut world = World::new(50 * MS);
    for n in 0..200 {
        world.send(9, 0, n);
        world.wait(1500);
    }
    world.wait(10_000);
    let lengths = world.lengths();
    // A frame and 25 of silence, each time. Then the hotspot has had enough.
    assert_eq!(lengths.len(), 4, "{lengths:?}");
    assert!(lengths.iter().all(|ms| *ms < 1300), "{lengths:?}");
    assert!(world.notes[1].ends_with("25 frames replaced by silence, nothing arrives any more"));
}

/// The frames of a signature are no voice.
#[test]
fn signature_frames_do_not_hold_the_transmitter() {
    let mut world = World::new(50 * MS);
    world.send(9, SIGNED, 0);
    for _ in 0..40 {
        world.wait(1500);
        world.send(9, SIGNED, 0x7FFB);
    }
    world.wait(10_000);
    let lengths = world.lengths();
    assert!(lengths.len() == 1 && lengths[0] < 1300, "{lengths:?}");

    // Nor do they keep others out.
    let mut world = World::new(50 * MS);
    world.send(9, SIGNED, 0);
    for n in 0..200 {
        if n % 5 == 0 {
            world.send(9, SIGNED, 0x7FFB);
        }
        world.send(10, 0, n);
        world.wait(40);
    }
    world.wait(5000);
    assert_eq!(world.lengths().len(), 2);
}

/// A gap that the stream survives is no end of it.
#[test]
fn goes_on_after_a_gap() {
    let mut world = World::new(50 * MS);
    for n in (0..50).chain(85..150) {
        if n == 85 {
            world.wait(35 * 40);
        }
        let last = if n == 149 { LAST_FRAME } else { 0 };
        world.send(9, 0, n | last);
        world.wait(40);
    }
    world.wait(3000);
    assert_eq!(world.lengths().len(), 2, "{:?}", world.notes);
    assert!(world.notes[3].contains(" 0 frames replaced"));
}

#[test]
fn rests_after_the_time_limit() {
    let mut world = World::new(TAIL);
    for id in 1..3 {
        // The first one ends soon after it was cut off.
        for n in 0..4600 {
            world.send(id, 0, n | if n == 4599 { LAST_FRAME } else { 0 });
            world.wait(40);
        }
    }
    world.wait(10_000);
    let [first, second] = world.on_air[..] else {
        panic!("{:?}", world.on_air);
    };
    assert!(world.notes[1].contains("cut off at 180 s"));
    assert!(second.0 >= first.1.unwrap() + 10_000, "{:?}", world.on_air);
}

/// Whoever is heard during the rest does not shorten it, and an echo waits, too.
#[test]
fn nobody_shortens_the_rest() {
    for echo in [false, true] {
        let mut world = World::new(TAIL);
        for n in 0..4600 {
            world.send(1, 0, n | if n == 4599 { LAST_FRAME } else { 0 });
            world.wait(40);
        }
        let lsf = Lsf::new("W1AW", "ECHO", TYPE_VOICE_STREAM).unwrap();
        world.air.heard(world.now, &Heard::Lsf(lsf));
        world.wait(40);
        world.air.heard(world.now, &Heard::End { timed_out: false });
        if echo {
            world.air.echo(world.now, &lsf, vec![Some([7; 16]); 25]);
        }
        for n in 0..600 {
            if !echo {
                world.send(2, 0, n | if n == 599 { LAST_FRAME } else { 0 });
            }
            world.wait(40);
        }
        world.wait(5000);
        let [first, second] = world.on_air[..] else {
            panic!("{:?}", world.on_air);
        };
        assert!(world.notes[1].contains("cut off at 180 s"));
        assert!(second.0 >= first.1.unwrap() + 10_000, "{:?}", world.on_air);
    }
}

/// Streams of two frames that are far apart last long. What comes after them is
/// at most 2 s behind, and does not play in a hurry.
#[test]
fn hollow_streams_do_not_delay_the_next_for_long() {
    let mut world = World::new(TAIL);
    for id in 1..=3 {
        world.send(id, 0, 0);
        world.wait(5);
        world.send(id, 0, 125);
        world.wait(295);
    }
    for n in 0..500 {
        world.send(9, 0, n | if n == 499 { LAST_FRAME } else { 0 });
        world.wait(40);
    }
    let arrived = (world.now - world.start).as_millis();
    world.wait(30_000);
    let last = world.on_air.last().unwrap();
    let (start, end) = (last.0, last.1.unwrap());
    assert!(
        end < arrived + 2600 + TAIL.as_millis(),
        "{:?}, {arrived}",
        world.on_air
    );
    assert!(end - start > 10_000, "{:?}, {arrived}", world.on_air);
    assert_eq!(world.burst, 1);
    assert!(world.notes.last().unwrap().contains(" 0 frames replaced"));
}

/// Over after over without a pause, while the transmitter needs one: they fall
/// behind, but not without limit, and what is sent has no holes.
#[test]
fn overs_without_a_pause() {
    let mut world = World::new(TAIL);
    let mut arrived = 0;
    for id in 1..=16 {
        for n in 0..250 {
            world.send(id, 0, n | if n == 249 { LAST_FRAME } else { 0 });
            world.wait(40);
        }
        arrived = (world.now - world.start).as_millis();
    }
    world.wait(20_000);
    let lengths = world.lengths();
    assert_eq!(lengths.len(), 16);
    // The first ones are whole. Later the beginning goes, for as long as the
    // transmitter needs between two.
    assert_eq!(lengths[..2], [11_060; 2], "{lengths:?}");
    assert!(lengths.iter().all(|ms| *ms >= 9_760), "{lengths:?}");
    let silence = world.notes.iter().filter(|n| n.contains("TX: end"));
    assert!(silence.clone().all(|n| n.contains(" 0 frames replaced")));
    assert_eq!((silence.count(), world.playout.refused()), (16, 0));
    let behind = world.on_air[15].1.unwrap() - arrived;
    assert!(behind < 2600 + TAIL.as_millis(), "{behind}");
}

/// Nobody says that a stream is over: it does not block the next one for ever.
#[test]
fn a_forgotten_stream_ends() {
    let now = Instant::now();
    let mut playout = Playout::new(200 * MS);
    playout.push(
        now,
        StreamPacket {
            stream_id: 1,
            lsf: Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap(),
            frame_number: 0,
            payload: [7; 16],
        },
    );
    let mut steps = Vec::new();
    for n in 0..1000 {
        playout.poll(now + n * 5 * MS, &mut steps);
    }
    assert_eq!(steps.last(), Some(&Step::End));
    assert_eq!(playout.next_due(), None);
}

//! Packets from the air. That the coding is right is for the test vectors to say,
//! in conformance.rs.

use m17_phy::resample::Resampler;
use m17_phy::{
    Complex32, IQ_RATE,
    rx::{Event, Receiver},
    tx::{Modulator, packet_symbols, voice_symbols},
};
use m17_radio::{
    file::{self, Format},
    sim::{Channel, Rng},
};
use m17_sys::{
    FRAME_SYMBOLS, Lsf, TYPE_VOICE_STREAM,
    packet::{MAX_BYTES, text},
};

const CLEAN: Channel = Channel {
    sample_rate: IQ_RATE as f64,
    snr_db: None,
    frequency_error_hz: 0.0,
    clock_error_ppm: 0.0,
    seed: 1,
};

fn lsf(kind: u16) -> Lsf {
    Lsf::new("AB1CD", "@ALL", kind).unwrap()
}

fn packet(len: usize) -> Vec<u8> {
    let mut rng = Rng(len as u64 + 1);
    (0..len).map(|_| rng.next_u64() as u8).collect()
}

fn iq(symbols: &[i8]) -> Vec<Complex32> {
    let (mut modulator, mut iq) = (Modulator::default(), Vec::new());
    modulator.modulate(symbols, &mut iq);
    modulator.flush(&mut iq);
    iq
}

fn sent(packet: &[u8]) -> Vec<i8> {
    packet_symbols(&lsf(0), packet).unwrap()
}

fn receive(iq: &[Complex32], block: usize) -> Vec<Event> {
    let (mut rx, mut events) = (Receiver::default(), Vec::new());
    iq.chunks(block).for_each(|b| rx.process(b, &mut events));
    // Time to give up.
    rx.process(&vec![Complex32::default(); 10 * 15_360], &mut events);
    events
}

fn packets(events: &[Event]) -> Vec<Vec<u8>> {
    let packet = |e: &Event| match e {
        Event::Packet(packet) => Some(packet.clone()),
        _ => None,
    };
    events.iter().filter_map(packet).collect()
}

/// One frame each 40 ms, all with a sync word, and then the packet.
fn expect_exact(events: &[Event], want: &[u8]) {
    let frames = (want.len() + 2).div_ceil(25);
    assert_eq!(events.len(), frames + 3);
    assert_eq!(events[0], Event::Lsf(lsf(0)));
    for event in &events[1..=frames] {
        assert!(matches!(event, Event::PacketFrame { synced: true, .. }));
    }
    assert_eq!(events[frames + 1], Event::Packet(want.to_vec()));
    assert_eq!(events[frames + 2], Event::End { timed_out: false });
}

/// A recording at `rate` of one text message, clean and with errors of the channel.
fn expect_text(bytes: &[u8], rate: u32, snr_db: f64, want: &str) {
    let recording = file::read(&mut &*bytes, Format::Cs16, usize::MAX / 8).unwrap();
    let mut iq = Vec::new();
    Resampler::new(rate, IQ_RATE as u32).process(&recording, &mut iq);
    let noisy = Channel {
        snr_db: Some(snr_db),
        frequency_error_hz: 1000.0,
        clock_error_ppm: 50.0,
        ..CLEAN
    };
    for iq in [noisy.apply(&iq), iq] {
        let events = receive(&iq, 4096);
        let Event::Lsf(lsf) = &events[0] else {
            panic!("{:?}", events[0]);
        };
        assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("N0CALL", "@ALL"));
        let packets = packets(&events);
        assert_eq!((packets.len(), text(&packets[0])), (1, Some(want)));
        assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
    }
}

/// It shares no code with ours or libm17. See tests/data/README.md.
#[test]
fn a_packet_from_another_program_arrives() {
    let want = "73 from another M17 program. This text needs a few packet frames, \
                and the last one is not full.";
    // The recording is at half scale, so this is 12 dB.
    expect_text(
        include_bytes!("data/jancona_packet_125k.cs16"),
        125_000,
        18.0,
        want,
    );
}

/// Nor does this one.
#[test]
fn a_packet_from_sdrangel_arrives() {
    expect_text(
        include_bytes!("data/sdrangel_text_48k.cs16"),
        48_000,
        12.0,
        "73 from SDRangel. This text needs more than one frame.",
    );
}

#[test]
fn every_length_arrives() {
    for len in [1, 2, 22, 23, 24, 25, 48, 49, 400, 798, 799, MAX_BYTES] {
        let packet = packet(len);
        expect_exact(&receive(&iq(&sent(&packet)), 4096), &packet);
    }
}

/// Every corner of the tolerances in M17_spec 2.2.0, with moderate noise.
#[test]
fn spec_tolerances_are_exact_with_noise() {
    let packet = packet(MAX_BYTES);
    let iq = iq(&sent(&packet));
    for hz in [-1000.0, 1000.0] {
        for ppm in [-100.0, 100.0] {
            let channel = Channel {
                snr_db: Some(16.0),
                frequency_error_hz: hz,
                clock_error_ppm: ppm,
                ..CLEAN
            };
            expect_exact(&receive(&channel.apply(&iq), 4096), &packet);
        }
    }
}

/// From where most arrive to where hardly any does.
#[test]
fn noise_costs_packets_but_never_makes_a_wrong_one() {
    let packet = packet(100);
    let iq = iq(&sent(&packet));
    let arrived = |snr_db: f64| {
        let count = |seed| {
            let channel = Channel {
                snr_db: Some(snr_db),
                seed,
                ..CLEAN
            };
            let events = receive(&channel.apply(&iq), 4096);
            let got = packets(&events);
            assert!(got.iter().all(|p| *p == packet), "{snr_db} dB, seed {seed}");
            assert!(got.len() <= 1);
            got.len()
        };
        (1..=30).map(count).sum::<usize>()
    };
    let [bad, fair, good] = [2.0, 5.0, 10.0].map(arrived);
    println!("{bad}, {fair} and {good} of 30 packets at 2, 5 and 10 dB");
    assert!(bad < fair && good == 30, "{bad} {fair} {good}");
}

/// One lost frame costs the whole packet. As for voice, the carrier is known from the
/// frames before: believing each sync word alone loses 10 of these.
#[test]
fn long_packets_arrive_in_noise() {
    let packet = packet(MAX_BYTES);
    let iq = &iq(&sent(&packet));
    let arrived = std::thread::scope(|s| {
        let threads = [0, 1, 2, 3].map(|thread| {
            let packet = &packet;
            s.spawn(move || {
                let arrives = |seed: &u64| {
                    let channel = Channel {
                        snr_db: Some(8.0),
                        seed: *seed,
                        ..CLEAN
                    };
                    packets(&receive(&channel.apply(iq), 4096)) == [packet.clone()]
                };
                (thread * 25 + 1..=thread * 25 + 25).filter(arrives).count()
            })
        });
        threads.map(|t| t.join().unwrap()).iter().sum::<usize>()
    });
    println!("{arrived} of 100");
    assert!(arrived >= 96, "{arrived} of 100");
}

#[test]
fn block_size_does_not_change_the_result() {
    let channel = Channel {
        snr_db: Some(7.0),
        ..CLEAN
    };
    let iq = channel.apply(&iq(&sent(&packet(200))));
    let whole = receive(&iq, iq.len());
    assert!(whole.len() > 9);
    for block in [1, 77, 100_003] {
        assert_eq!(receive(&iq, block), whole, "block {block}");
    }
}

/// The timing is known by then, and the CRC says whether it went well.
#[test]
fn a_sync_word_may_be_missed() {
    let packet = packet(90);
    for frame in 0..4 {
        let mut symbols = sent(&packet);
        let at = (2 + frame) * FRAME_SYMBOLS;
        symbols[at..at + 8].copy_from_slice(&[3, -3, -3, 3, -3, 3, 3, -3]);
        let events = receive(&iq(&symbols), 4096);
        assert_eq!(
            packets(&events),
            std::slice::from_ref(&packet),
            "frame {frame}"
        );
        let missed = |e: &&Event| matches!(e, Event::PacketFrame { synced: false, .. });
        assert_eq!(events.iter().filter(missed).count(), 1);
    }
}

/// The channel is busy until the end all the same, and there is one end.
#[test]
fn a_damaged_or_encrypted_packet_is_followed_to_its_end() {
    let packet = packet(150);
    let frames = 7;
    let expect = |symbols: &[i8], why: &str| {
        let events = receive(&iq(symbols), 4096);
        assert!(packets(&events).is_empty(), "{why}");
        let busy = |e: &&Event| matches!(e, Event::PacketFrame { .. });
        assert_eq!(events.iter().filter(busy).count(), frames, "{why}");
        let ends = |e: &&Event| matches!(e, Event::End { .. });
        assert_eq!(events.iter().filter(ends).count(), 1, "{why}");
        assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
    };
    for frame in 0..frames {
        let mut symbols = sent(&packet);
        let at = (2 + frame) * FRAME_SYMBOLS;
        symbols[at + 8..at + 100].fill(3);
        expect(&symbols, &format!("frame {frame} is damaged"));
    }
    for encryption in 1..4 {
        let symbols = packet_symbols(&lsf(encryption << 3), &packet).unwrap();
        expect(&symbols, "encrypted");
    }
}

#[test]
fn a_packet_cut_short_times_out() {
    let mut symbols = sent(&packet(500));
    symbols.truncate(8 * FRAME_SYMBOLS);
    let events = receive(&iq(&symbols), 4096);
    assert!(packets(&events).is_empty());
    assert_eq!(events.last(), Some(&Event::End { timed_out: true }));
}

/// Without a pause, and in any order.
#[test]
fn packets_and_voice_follow_each_other() {
    let (first, second) = (packet(60), packet(10));
    let payloads = [[1; 16], [2; 16], [3; 16]];
    let voice = voice_symbols(&lsf(TYPE_VOICE_STREAM), &payloads).unwrap();
    let mut repeated = sent(&second);
    // Some transmitters send the LSF twice. It is one transmission.
    repeated.splice(192..192, m17_sys::lsf_frame(&lsf(0)));
    let all = [sent(&first), voice, repeated].concat();
    let events = receive(&iq(&all), 4096);
    assert_eq!(packets(&events), [first, second]);
    let count = |f: fn(&&Event) -> bool| events.iter().filter(f).count();
    assert_eq!(count(|e| matches!(e, Event::Frame { synced: true, .. })), 3);
    assert_eq!(count(|e| matches!(e, Event::Lsf(_))), 3);
    assert_eq!(count(|e| matches!(e, Event::End { timed_out: false })), 3);
}

/// Without the link data nobody knows who sent it.
#[test]
fn a_packet_without_its_start_is_not_delivered() {
    let symbols = sent(&packet(60));
    assert_eq!(receive(&iq(&symbols[2 * FRAME_SYMBOLS..]), 4096), []);
}

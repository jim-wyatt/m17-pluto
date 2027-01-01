//! The SX1255 backend and its watchdog, with a chip that exists only in the tests.

#[path = "../src/fake_sx1255.rs"]
mod fake;

use fake::Wires;
use m17_phy::{Complex32, IQ_RATE, mixer::Mixer, resample::Resampler, rx::Event, rx::Receiver};
use m17_radio::{
    file::{self, Format},
    pluto::CHANNELS_HZ,
    sx1255::{
        Bus, Gain, SAMPLE_RATE, Settings, Sx1255, TxSettings, WatchdogProof, frequency_word, unpack,
    },
    watchdog::{Act, Alive, HOTSPOT, PAUSE, Told, Watchdog, given, introduce, leave_in_reset},
};
use std::{
    fs,
    os::unix::net::UnixDatagram,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const SETTINGS: Settings = Settings {
    channel_hz: 441.15e6,
    ppm: 0.0,
    gain: Gain {
        lna_db: 24,
        pga_db: 10,
    },
};

/// Off, whatever the rest does.
fn expect_no_transmitter(wires: &Wires) {
    assert_eq!(wires.register(0x00) & 0x0C, 0, "the transmitter is on");
}

#[test]
fn it_receives_on_the_channel() {
    let wires = Wires::new(|_| {});
    let rx_hz = || f64::from(wires.chip().rx_word) * 32e6 / 1_048_576.0;
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    assert_eq!(wires.register(0x00), 0x01);
    assert_eq!(wires.register(0x08), 0x00, "not the lowest transmit gain");
    let shift = chip.receive(&SETTINGS).unwrap();
    assert!((rx_hz() + shift - 441.15e6).abs() < 0.01);
    {
        let chip = wires.chip();
        assert_eq!((chip.rate(), chip.bits()), (125_000, Some(32)));
        assert_eq!(chip.registers[0x00], 0x03);
        // 24 dB below the most, and 10 dB above the least.
        assert_eq!(chip.registers[0x0C], 4 << 5 | 5 << 1 | 1);
        // Values that libsx1255 and jancona/m17 use for 125 kS/s, too.
        let filters = [0x0D, 0x12, 0x13].map(|i: usize| chip.registers[i]);
        assert_eq!(filters, [0x37, 0x22, 0x2C]);
        assert_eq!(chip.registers[0x10], 0x02, "loopback, or no clock");
    }
    chip.check().unwrap();
    // Another channel without a reset.
    let other = Settings {
        channel_hz: 440.925e6,
        ..SETTINGS
    };
    let shift = chip.receive(&other).unwrap();
    assert!((rx_hz() + shift - 440.925e6).abs() < 0.01);
    drop(chip);
    assert_eq!(wires.register(0x00), 0x00, "still awake");
}

#[test]
fn a_chip_that_is_not_there_or_unknown_is_an_error() {
    for level in [0x00, 0xFF] {
        let error = Sx1255::new(Wires::new(|c| c.absent = Some(level))).err();
        assert_eq!(error.unwrap().to_string(), "no SX1255 answers");
    }
    let error = Sx1255::new(Wires::new(|c| c.version = Some(0x21))).err();
    assert!(error.unwrap().to_string().contains("0x21"));
}

/// It is the last resort, so it has to work before it is needed. Another program had left
/// the transmitter on.
#[test]
fn a_reset_pin_that_does_nothing_is_an_error() {
    let wires = Wires::new(|c| c.pin_dead = true);
    let error = Sx1255::new(wires.clone()).err().unwrap().to_string();
    assert_eq!(error, "the reset pin does not reset the SX1255");
    expect_no_transmitter(&wires);
}

/// The datasheet calls the upper bits of `MODE` unused. A real chip may put anything there.
#[test]
fn bits_without_a_meaning_do_not_matter() {
    let wires = Wires::new(|c| c.unused = 0xF0);
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    chip.receive(&SETTINGS).unwrap();
    chip.check().unwrap();
    measure_twice(&wires, &mut chip);
    let proof = proof(&wires, &mut chip);
    chip.transmit(&TX, proof).unwrap();
    chip.on_air().unwrap();
    // The watchdog switches off without a reset, which would also end the receiver.
    let (act, _) = Beside::new(&wires).watch(Duration::from_secs(2), 0);
    assert_eq!(act, Some(Act::Off("no samples".into())));
    chip.check().unwrap();
    chip.silence().unwrap();
    drop(chip);
    assert!(!wires.chip().in_reset);
    assert_eq!(wires.register(0x00), 0x00);
}

#[test]
fn it_stops_if_the_oscillator_does_not_lock() {
    let wires = Wires::new(|c| c.never_locks = true);
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    let error = chip.receive(&SETTINGS).unwrap_err().to_string();
    assert!(error.contains("does not lock"), "{error}");
    assert_eq!(wires.register(0x00), 0x01);
}

/// A write that is not taken is noticed, whichever register it is.
#[test]
fn a_register_that_keeps_its_value_is_an_error() {
    for address in [0x00, 0x01, 0x02, 0x03, 0x08, 0x0C, 0x0D, 0x0E, 0x12, 0x13] {
        let wires = Wires::new(|c| c.stuck = Some(address));
        let error = Sx1255::new(wires.clone())
            .and_then(|mut chip| chip.receive(&SETTINGS))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("{address:#04x}")),
            "{address:#x}: {error}"
        );
        expect_no_transmitter(&wires);
    }
}

#[test]
fn wires_that_fail_at_any_moment_are_an_error() {
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    chip.receive(&SETTINGS).unwrap();
    let all = wires.chip().accesses;
    assert!(all > 20);
    for n in 0..all {
        let wires = Wires::new(|c| c.fails_after = Some(n));
        let result = Sx1255::new(wires.clone()).and_then(|mut chip| chip.receive(&SETTINGS));
        assert_eq!(result.unwrap_err().to_string(), "the wires fail", "{n}");
        // The reset alone has switched it off, before the first access.
        expect_no_transmitter(&wires);
    }
}

#[test]
fn a_reset_by_itself_is_noticed() {
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    chip.receive(&SETTINGS).unwrap();
    wires.chip().power_up();
    assert!(chip.check().is_err());
    // It can be set up again.
    chip.receive(&SETTINGS).unwrap();
    chip.check().unwrap();
    wires.chip().never_locks = true;
    let error = chip.check().unwrap_err().to_string();
    assert!(error.contains("lost its lock"), "{error}");
}

#[test]
fn what_changes_behind_its_back_is_noticed() {
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    chip.receive(&SETTINGS).unwrap();
    // The gain only, and it still receives.
    wires.chip().registers[0x0C] ^= 0x02;
    let error = chip.check().unwrap_err().to_string();
    assert!(error.contains("0x0c"), "{error}");
    wires.chip().registers[0x0C] ^= 0x02;
    chip.check().unwrap();
    wires.chip().silent = true;
    let error = chip.check().unwrap_err().to_string();
    assert_eq!(error, "the chip sends no samples");
}

#[test]
fn gains_that_do_not_exist_are_refused() {
    let mut chip = Sx1255::new(Wires::new(|_| {})).unwrap();
    let mut try_gain = |lna_db, pga_db| {
        let gain = Gain { lna_db, pga_db };
        chip.receive(&Settings { gain, ..SETTINGS })
    };
    for lna in [0, 12, 24, 36, 42, 48] {
        try_gain(lna, 30).unwrap();
    }
    for (lna, pga) in [
        (6, 0),
        (18, 0),
        (30, 0),
        (49, 0),
        (48, 1),
        (48, 32),
        (255, 255),
    ] {
        assert!(try_gain(lna, pga).is_err(), "{lna} {pga}");
    }
}

/// What the chip would deliver of another program's transmission: 20 kHz above its
/// frequency, with a DC spike 20 dB above it.
fn received(shift_hz: f64) -> Vec<u8> {
    let bytes = include_bytes!("data/jancona_voice_125k.cs16");
    let mut iq = file::read(&mut bytes.as_slice(), Format::Cs16, usize::MAX / 8).unwrap();
    Mixer::new(-shift_hz, SAMPLE_RATE.into()).process(&mut iq);
    let spike = Complex32::new(0.6, -0.4);
    iq.iter()
        .map(|z| z * 0.144 + spike)
        .flat_map(|z| [z.re, z.im])
        .flat_map(|x| ((f64::from(x) * 2f64.powi(31)) as i32).to_le_bytes())
        .collect()
}

#[test]
fn its_samples_decode() {
    let mut chip = Sx1255::new(Wires::new(|_| {})).unwrap();
    let shift = chip.receive(&SETTINGS).unwrap();
    let bytes = received(shift);
    let mut mixer = Mixer::new(shift, SAMPLE_RATE.into());
    let mut resampler = Resampler::new(SAMPLE_RATE, IQ_RATE as u32);
    let (mut receiver, mut events) = (Receiver::default(), Vec::new());
    for block in bytes.chunks(8 * 5000) {
        let (mut iq, mut resampled) = (Vec::new(), Vec::new());
        unpack(block, &mut iq);
        mixer.process(&mut iq);
        resampler.process(&iq, &mut resampled);
        receiver.process(&resampled, &mut events);
    }
    let Event::Lsf(lsf) = &events[0] else {
        panic!("{:?}", events[0]);
    };
    assert_eq!((lsf.src().as_str(), lsf.dst().as_str()), ("N0CALL", "@ALL"));
    let payloads: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Frame { frame, .. } => Some(frame.payload),
            _ => None,
        })
        .collect();
    assert_eq!(payloads.len(), 20);
    for (i, payload) in payloads.iter().enumerate() {
        assert_eq!(*payload, std::array::from_fn(|j| (16 * i + j) as u8));
    }
    assert_eq!(events.last(), Some(&Event::End { timed_out: false }));
}

#[test]
fn samples_have_i_first_and_the_lowest_byte_first() {
    let mut iq = Vec::new();
    unpack(
        &[
            0, 0, 0, 0x40, 0, 0, 0, 0x80, 0xFF, 0xFF, 0xFF, 0x7F, 0, 0, 0,
        ],
        &mut iq,
    );
    assert_eq!(iq, [Complex32::new(0.5, -1.0)]);
}

const TX: TxSettings = TxSettings {
    channel_hz: 441_150_000,
    ppm: 0.0,
    gain_db: -30.0,
};

/// A clock and a watchdog, both of the test.
struct Beside {
    wires: Wires,
    watchdog: Watchdog,
    now: Duration,
}

impl Beside {
    fn new(wires: &Wires) -> Self {
        Beside {
            wires: wires.beside(),
            watchdog: Watchdog::default(),
            now: Duration::from_secs(1000),
        }
    }

    /// Lets it look for so long, while so many samples come each time. Stops at an act, or
    /// when the transmitter is off, and says when. A 32-bit kernel counts to 2^30 and then
    /// from 0 again.
    fn watch(&mut self, time: Duration, samples: u64) -> (Option<Act>, Duration) {
        let start = self.now;
        let mut count = (1 << 30) - 100_000;
        while self.now < start + time {
            count = (count + samples) % (1 << 30);
            let act = self.watchdog.look(&mut self.wires, self.now, Some(count));
            let off = self.wires.register(0) & 0x0C == 0;
            if act.is_some() || off {
                return (act, self.now - start);
            }
            self.now += PAUSE;
        }
        (None, time)
    }
}

/// A chip whose sample rate has been measured.
fn receiving() -> (Wires, Sx1255<Wires>) {
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    chip.receive(&SETTINGS).unwrap();
    measure_twice(&wires, &mut chip);
    (wires, chip)
}

fn measure_twice(wires: &Wires, chip: &mut Sx1255<Wires>) {
    let rate = wires.chip().rate();
    chip.clocked(rate.into());
    chip.clocked(rate.into());
}

fn proof(wires: &Wires, chip: &mut Sx1255<Wires>) -> WatchdogProof {
    chip.leave_to_watchdog(&TX).unwrap();
    let (act, _) = Beside::new(wires).watch(Duration::from_secs(2), 0);
    assert_eq!(act, None, "that is no news");
    let proof = chip.watched().unwrap().unwrap();
    chip.silence().unwrap();
    proof
}

fn transmitting() -> (Wires, Sx1255<Wires>) {
    let (wires, mut chip) = receiving();
    let proof = proof(&wires, &mut chip);
    assert_eq!(wires.chip().aired, [], "the check was on the air");
    chip.transmit(&TX, proof).unwrap();
    (wires, chip)
}

#[test]
fn it_transmits_on_the_channel_and_goes_on_receiving() {
    let (wires, mut chip) = transmitting();
    chip.on_air().unwrap();
    chip.check().unwrap();
    {
        let chip = wires.chip();
        assert_eq!(chip.registers[0x00], 0x0F);
        // 0 dB in the converter, and 30 dB less than the most in the mixer.
        assert_eq!(chip.registers[0x08], 0x30);
        assert!((chip.tx_hz() - 441.15e6).abs() < 15.3);
        assert_eq!((chip.rate(), chip.bits()), (125_000, Some(32)));
        assert_eq!(chip.mistakes, [] as [String; 0]);
    }
    chip.silence().unwrap();
    assert_eq!((wires.register(0x00), wires.register(0x08)), (0x03, 0x00));
    assert!(chip.on_air().is_err());
    chip.check().unwrap();
}

/// The frequency must not be written while the amplifier is on. The pretended chip notes that
/// as a mistake, whoever does it.
#[test]
fn whatever_follows_a_transmission_switches_off_first() {
    let (wires, mut chip) = transmitting();
    let (other_wires, mut other_chip) = receiving();
    let other = TxSettings {
        channel_hz: 440_925_000,
        ..TX
    };
    chip.transmit(&other, proof(&other_wires, &mut other_chip))
        .unwrap();
    assert!(wires.chip().transmits());
    chip.leave_to_watchdog(&TX).unwrap();
    assert!(!wires.chip().transmits());
    assert_eq!(wires.chip().mistakes, [] as [String; 0]);
}

#[test]
fn a_drop_or_a_panic_switches_it_off() {
    let (wires, chip) = transmitting();
    drop(chip);
    assert_eq!(wires.register(0x00), 0x00);
    let (wires, chip) = transmitting();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _chip = chip;
        panic!("on purpose");
    }));
    assert!(result.is_err());
    assert_eq!(wires.register(0x00), 0x00);
    // Without SPI, the reset pin does it.
    let (wires, chip) = transmitting();
    wires.chip().fails_after = Some(0);
    drop(chip);
    expect_no_transmitter(&wires);
}

#[test]
fn it_does_not_transmit_without_a_clock_or_elsewhere() {
    let (wires, mut chip) = receiving();
    for settings in [
        TxSettings {
            channel_hz: 441_000_000,
            ..TX
        },
        TxSettings {
            gain_db: -19.0,
            ..TX
        },
    ] {
        let proof = proof(&wires, &mut chip);
        assert!(chip.transmit(&settings, proof).is_err());
        assert_eq!(wires.chip().aired, []);
    }
    // The proof of one that receives, for one that does not.
    let proof = proof(&wires, &mut chip);
    let wires = Wires::new(|_| {});
    let mut chip = Sx1255::new(wires.clone()).unwrap();
    let error = chip.transmit(&TX, proof).unwrap_err().to_string();
    assert!(error.contains("no clock"), "{error}");
    assert_eq!(wires.chip().aired, []);
}

/// With 36.864 MHz it would transmit at 508 MHz. Not even its oscillator may run there, as it
/// does for the check of the watchdog.
#[test]
fn with_the_wrong_crystal_the_transmitter_stays_off() {
    for (crystal_hz, rate) in [
        (32_000_000, 125_000),
        (36_864_000, 144_000),
        (36_000_000, 140_625),
        (26_000_000, 101_562),
    ] {
        let (good_wires, mut good) = receiving();
        let mut new_proof = || proof(&good_wires, &mut good);
        let wires = Wires::new(|c| c.crystal_hz = crystal_hz);
        let mut chip = Sx1255::new(wires.clone()).unwrap();
        chip.receive(&SETTINGS).unwrap();
        let mut refused = |chip: &mut Sx1255<Wires>, why: &str| {
            let proof = new_proof();
            for result in [chip.transmit(&TX, proof), chip.leave_to_watchdog(&TX)] {
                let error = result.unwrap_err().to_string();
                assert!(error.contains(why), "{error}");
                expect_no_transmitter(&wires);
            }
            // It receives as before.
            chip.check().unwrap();
        };
        refused(&mut chip, "is not measured yet");
        assert_eq!(rate, wires.chip().rate());
        let news = chip.clocked(rate.into());
        if rate == SAMPLE_RATE {
            // Once is not enough.
            assert!(!news);
            refused(&mut chip, "is not measured yet");
            assert!(chip.clocked(rate.into()));
            chip.clock().unwrap();
            chip.leave_to_watchdog(&TX).unwrap();
            chip.silence().unwrap();
        } else {
            assert!(news);
            refused(&mut chip, "samples a second and not 125000");
            assert!(!chip.has_wrong_crystal());
            assert!(chip.clocked(rate.into()));
            // Now it is certain, and stays so.
            for _ in 0..3 {
                refused(&mut chip, "its crystal is not one of 32 MHz");
                assert!(chip.has_wrong_crystal());
                assert!(!chip.clocked(SAMPLE_RATE.into()));
            }
        }
        // Started anew, it may be another board.
        chip.receive(&SETTINGS).unwrap();
        refused(&mut chip, "is not measured yet");
        assert_eq!(wires.chip().aired, []);
    }
}

/// It changes nothing but the text, and only as long as nothing is known.
#[test]
fn why_nothing_is_measured_is_told_once() {
    let mut chip = Sx1255::new(Wires::new(|_| {})).unwrap();
    let told = |chip: &Sx1255<Wires>| chip.clock().unwrap_err().to_string();
    for _ in 0..2 {
        chip.receive(&SETTINGS).unwrap();
        assert!(told(&chip).ends_with("is not measured yet"));
        assert!(chip.unclocked("a reason".into()));
        assert!(!chip.unclocked("another one".into()));
        // A place where measurements are missing is none.
        assert!(!chip.clocked(f64::NAN));
        assert!(told(&chip).ends_with("is not measured yet: a reason"));
        // That is over, and comes again.
        assert!(chip.clocked(SAMPLE_RATE.into()));
        assert!(told(&chip).ends_with("is not measured yet"));
        assert!(chip.unclocked("a new one".into()));
        assert!(told(&chip).ends_with("is not measured yet: a new one"));
        assert!(chip.clocked(SAMPLE_RATE.into()));
        assert!(!chip.unclocked("a reason".into()));
        chip.clock().unwrap();
    }
    chip.receive(&SETTINGS).unwrap();
    assert!(chip.unclocked("a reason".into()));
    chip.receive(&SETTINGS).unwrap();
    assert!(told(&chip).ends_with("is not measured yet"));
    // Nor is it told once it is known.
    chip.clocked(SAMPLE_RATE.into());
    chip.clocked(SAMPLE_RATE.into());
    assert!(!chip.unclocked("a reason".into()));
}

#[test]
fn the_sample_rate_may_be_one_percent_off() {
    let mut chip = Sx1255::new(Wires::new(|_| {})).unwrap();
    for (rate, fits) in [
        (123_763.0, true),
        (126_237.0, true),
        (123_737.0, false),
        (126_263.0, false),
        (0.0, false),
        (f64::NAN, false),
        (f64::INFINITY, false),
    ] {
        chip.receive(&SETTINGS).unwrap();
        chip.clocked(rate);
        chip.clocked(rate);
        assert_eq!(chip.clock().is_ok(), fits, "{rate}");
    }
}

/// One measurement may be wrong, whatever it says. Two in a row that agree are believed.
#[test]
fn only_two_measurements_in_a_row_count() {
    let (right, wrong, neither) = (125e3, 144e3, 120e3);
    for (rates, fits, latched) in [
        (&[right][..], false, false),
        (&[right, neither, right], false, false),
        (&[right, wrong, right], false, false),
        (&[right, f64::NAN, right], false, false),
        (&[wrong, f64::NAN, wrong], false, false),
        (&[right, right, f64::NAN], true, false),
        (&[wrong, right, wrong, right], false, false),
        (&[wrong, neither, wrong], false, false),
        // Almost the same, but only one of them fits.
        (&[126_200.0, 126_300.0], false, false),
        (&[neither, right, right], true, false),
        (&[wrong, neither, right, right], true, false),
        // One that went wrong later does not matter, nor do two that do not agree.
        (&[right, right, neither], true, false),
        (&[right, right, wrong, right], true, false),
        (&[right, right, wrong, neither], true, false),
        (&[right, right, wrong, wrong], false, true),
        (&[neither, neither, right, right, right], false, true),
    ] {
        let mut chip = Sx1255::new(Wires::new(|_| {})).unwrap();
        chip.receive(&SETTINGS).unwrap();
        for rate in rates {
            chip.clocked(*rate);
        }
        let got = (chip.clock().is_ok(), chip.has_wrong_crystal());
        assert_eq!(got, (fits, latched), "{rates:?}");
        assert!(!format!("{:?}", chip.clock()).contains("NaN"), "{rates:?}");
    }
    // Even in the middle of a transmission.
    let (_wires, mut chip) = transmitting();
    chip.clocked(wrong);
    chip.on_air().unwrap();
    chip.clocked(wrong);
    let error = chip.on_air().unwrap_err().to_string();
    assert!(error.contains("not one of 32 MHz"), "{error}");
}

/// The one thing that `on_air` would not see.
#[test]
fn a_frequency_that_changes_with_the_amplifier_is_noticed() {
    let (wires, mut chip) = receiving();
    let proof = proof(&wires, &mut chip);
    wires.chip().slips = true;
    let error = chip.transmit(&TX, proof).unwrap_err().to_string();
    assert!(error.contains("register 0x05"), "{error}");
    expect_no_transmitter(&wires);
    let aired = wires.chip().aired.clone();
    assert!(!aired.is_empty());
    assert!(aired.iter().all(|(_, gain)| *gain == 0), "{aired:?}");
}

/// It is on the air at the frequency it has after a reset only if it resets itself right
/// before the amplifier is switched on, and then until that is read back.
#[test]
fn a_chip_that_resets_itself_while_it_is_switched_on_ends_off() {
    let (wires, mut chip) = receiving();
    let first = proof(&wires, &mut chip);
    let start = wires.chip().accesses;
    chip.transmit(&TX, first).unwrap();
    let all = wires.chip().accesses - start;
    let mut elsewhere = 0;
    for n in 1..=all {
        let (wires, mut chip) = receiving();
        let proof = proof(&wires, &mut chip);
        let next = wires.chip().accesses + n;
        wires.chip().resets_at = Some(next);
        let result = chip.transmit(&TX, proof);
        let on = result.and_then(|()| chip.on_air());
        assert!(on.is_err(), "{n}");
        let _ = chip.silence();
        expect_no_transmitter(&wires);
        let aired = &wires.chip().aired;
        elsewhere += u32::from(aired.iter().any(|(word, _)| *word == 0xC0_E38E));
    }
    assert_eq!(elsewhere, 1);
}

/// The same for the check of the watchdog, which has only the oscillator on.
#[test]
fn a_chip_that_resets_itself_before_the_check_does_not_run_elsewhere() {
    let (wires, mut chip) = receiving();
    let start = wires.chip().accesses;
    chip.leave_to_watchdog(&TX).unwrap();
    let all = wires.chip().accesses - start;
    let mut elsewhere = 0;
    for n in 1..=all {
        let (wires, mut chip) = receiving();
        let next = wires.chip().accesses + n;
        wires.chip().resets_at = Some(next);
        let _ = chip.leave_to_watchdog(&TX);
        assert_eq!(wires.chip().aired, []);
        elsewhere += u32::from(!wires.chip().mistakes.is_empty());
    }
    assert_eq!(elsewhere, 1);
}

/// Not only if it is another one. A board's guard may know it only from that write, and it is what
/// helps if the chip has reset itself unseen.
#[test]
fn every_transmission_writes_the_frequency_even_if_it_is_there_already() {
    let (wires, mut chip) = receiving();
    for _ in 0..3 {
        let proof = proof(&wires, &mut chip);
        // What the watchdog has left there is another one.
        let [_, high, middle, low] = frequency_word(TX.channel_hz.into()).to_be_bytes();
        wires.chip().registers[0x04..=0x06].copy_from_slice(&[high, middle, low]);
        chip.transmit(&TX, proof).unwrap();
        chip.on_air().unwrap();
        chip.silence().unwrap();
        assert_eq!(wires.chip().mistakes, [] as [String; 0]);
    }
}

#[test]
fn a_frequency_that_changes_during_a_transmission_is_noticed() {
    for address in 0x04..=0x06 {
        let (wires, mut chip) = transmitting();
        chip.on_air().unwrap();
        wires.chip().registers[address] ^= 1;
        let error = chip.on_air().unwrap_err().to_string();
        assert!(
            error.contains(&format!("register {address:#04x}")),
            "{error}"
        );
    }
}

/// The watchdog has switched off for a check that the hotspot gave up, and was then held up
/// until the hotspot transmits.
#[test]
fn the_watchdog_leaves_no_mark_in_a_transmission() {
    let (wires, mut chip) = receiving();
    chip.leave_to_watchdog(&TX).unwrap();
    let before = wires.register(0x06);
    wires.chip().on_again_at = Some(0x06);
    let (act, _) = Beside::new(&wires).watch(Duration::from_millis(700), 0);
    assert_eq!(act, None);
    assert!(wires.chip().transmits());
    assert_eq!(wires.register(0x06), before);
    assert_eq!(wires.chip().mistakes, [] as [String; 0]);
}

/// Its samples would be taken at another rate until the next `check`.
#[test]
fn a_chip_that_has_reset_itself_does_not_transmit() {
    let (wires, mut chip) = receiving();
    let proof = proof(&wires, &mut chip);
    wires.chip().power_up();
    assert!(chip.transmit(&TX, proof).is_err());
    assert_eq!(wires.chip().aired, []);
    expect_no_transmitter(&wires);
    assert!(chip.check().is_err());
}

#[test]
fn it_stays_off_if_the_transmitter_does_not_lock() {
    let (wires, mut chip) = receiving();
    let proof = proof(&wires, &mut chip);
    wires.chip().tx_never_locks = true;
    let error = chip.transmit(&TX, proof).unwrap_err().to_string();
    assert_eq!(error, "the transmitter's oscillator does not lock");
    expect_no_transmitter(&wires);
    assert_eq!(wires.chip().mistakes, [] as [String; 0]);
    // It receives as before.
    chip.check().unwrap();
}

/// Once, or from then on. In the end the transmitter is off, and there was nothing on the
/// air that must not be.
#[test]
fn wires_that_fail_while_transmitting_leave_it_off() {
    let (wires, mut chip) = receiving();
    let start = wires.chip().accesses;
    let proof_at = |wires: &Wires, chip: &mut Sx1255<Wires>| {
        let proof = proof(wires, chip);
        wires.chip().accesses = start;
        proof
    };
    let first = proof_at(&wires, &mut chip);
    chip.transmit(&TX, first).unwrap();
    let all = wires.chip().accesses - start;
    assert!(all > 15);
    for once in [true, false] {
        for n in start..start + all {
            let (wires, mut chip) = receiving();
            let proof = proof_at(&wires, &mut chip);
            if once {
                wires.chip().fails_at = Some(n + 1);
            } else {
                wires.chip().fails_after = Some(n);
            }
            let error = chip.transmit(&TX, proof).unwrap_err().to_string();
            assert_eq!(error, "the wires fail", "{n}");
            expect_no_transmitter(&wires);
            assert_eq!(wires.chip().mistakes, [] as [String; 0], "{n}");
        }
    }
}

/// Then only the reset pin helps.
#[test]
fn a_transmitter_that_cannot_be_switched_off_is_held_in_reset() {
    let (wires, mut chip) = transmitting();
    wires.chip().stuck = Some(0x00);
    assert!(chip.silence().is_err());
    expect_no_transmitter(&wires);
    let error = chip.check().unwrap_err().to_string();
    assert!(error.contains("held in reset"), "{error}");
}

#[test]
fn a_transmitter_that_is_cut_off_is_noticed() {
    let (wires, mut chip) = transmitting();
    // The amplifier alone.
    wires.chip().registers[0] = 0x07;
    assert!(chip.on_air().is_err());
    wires.chip().registers[0] = 0x0F;
    chip.on_air().unwrap();
    wires.chip().tx_never_locks = true;
    let error = chip.on_air().unwrap_err().to_string();
    assert!(error.contains("lost its lock"), "{error}");
}

#[test]
fn the_watchdog_cuts_off_a_transmitter_without_samples() {
    let (wires, mut chip) = transmitting();
    let mut beside = Beside::new(&wires);
    // Nothing for a minute while they come.
    let minute = Duration::from_secs(60);
    assert_eq!(beside.watch(minute, 25_000), (None, minute));
    let (act, after) = beside.watch(minute, 0);
    assert_eq!(act, Some(Act::Off("no samples".into())));
    assert!((500..=1000).contains(&after.as_millis()), "{after:?}");
    // It goes on receiving, and the hotspot sees what has happened.
    assert_eq!((wires.register(0x00), wires.register(0x08)), (0x03, 0x00));
    chip.check().unwrap();
    assert!(chip.on_air().is_err());
    assert_eq!(wires.chip().mistakes, [] as [String; 0]);
}

#[test]
fn the_watchdog_knows_the_time_limit() {
    let (wires, _chip) = transmitting();
    let mut beside = Beside::new(&wires);
    let (act, after) = beside.watch(Duration::from_secs(300), 25_000);
    assert_eq!(act, Some(Act::Off("on for too long".into())));
    assert!((185_000..186_000).contains(&after.as_millis()), "{after:?}");
    expect_no_transmitter(&wires);
    // The next one has all of its time again.
    wires.chip().registers[0] = 0x0F;
    let (act, after) = beside.watch(Duration::from_secs(170), 25_000);
    assert_eq!((act, after.as_secs()), (None, 170));
}

/// Without SPI the watchdog needs the reset pin, which it gets once the hotspot has ended.
#[test]
fn the_watchdog_resets_a_chip_that_does_not_listen() {
    let faults: [fn(&mut fake::Chip); 2] = [|c| c.stuck = Some(0x00), |c| c.fails_after = Some(0)];
    for fault in faults {
        let (wires, chip) = transmitting();
        // It was killed.
        std::mem::forget(chip);
        {
            let mut chip = wires.chip();
            fault(&mut chip);
            chip.pin_taken = true;
        }
        let mut beside = Beside::new(&wires);
        let (act, _) = beside.watch(Duration::from_secs(2), 0);
        assert!(matches!(act, Some(Act::Failed(_))), "{act:?}");
        assert!(wires.chip().transmits());
        wires.chip().pin_taken = false;
        let (act, _) = beside.watch(Duration::from_secs(2), 0);
        let Some(Act::Off(why)) = act else {
            panic!("{act:?}");
        };
        assert!(why.starts_with("no samples, with a reset"), "{why}");
        // The next hotspot finds a chip that works.
        assert!(!wires.chip().in_reset);
        expect_no_transmitter(&wires);
    }
}

/// Without a supply every bit may look set, and nothing changes that. The watchdog goes on, as it
/// cannot know whether something transmits, but the log must not fill up for hours.
#[test]
fn a_chip_without_a_supply_is_in_the_watchdogs_log_now_and_then() {
    let wires = Wires::new(|c| c.absent = Some(0xFF));
    let (mut watchdog, mut beside) = (Watchdog::default(), wires.beside());
    let (mut told, mut acts, mut lines) = (Told::default(), 0, Vec::new());
    // An hour.
    for n in 0..18_000 {
        if let Some(act) = watchdog.look(&mut beside, PAUSE * n, None) {
            acts += 1;
            lines.extend(told.line(act, PAUSE * n));
        }
        beside.sleep(PAUSE);
    }
    assert!(acts > 3600, "it has given up after {acts}");
    assert!((11..=13).contains(&lines.len()), "{lines:?}");
    assert!(lines[0].starts_with("transmitter switched off: no samples, with a reset"));
}

#[test]
fn what_the_watchdog_does_again_later_is_told_again() {
    let second = Duration::from_secs(1);
    let mut told = Told::default();
    let mut line = |act, at| told.line(act, at * second);
    let off = |why: &str| Act::Off(why.into());
    let failed = |why: &str| Act::Failed(why.into());
    let text = Some("transmitter switched off: no samples".to_string());
    assert_eq!(line(off("no samples"), 1), text);
    // Each of them starts the time anew. None is lost.
    assert_eq!(line(off("no samples"), 5), None);
    assert_eq!(line(off("no samples"), 9), None);
    let three = text
        .clone()
        .map(|text| text + "; 3 times since the last line");
    assert_eq!(line(off("no samples"), 14), three);
    assert_eq!(
        line(off("on for too long"), 15).unwrap(),
        "transmitter switched off: on for too long"
    );
    assert_eq!(line(off("no samples"), 16), text);
    // What fails is said once, until something works or fails in another way.
    let text = Some("cannot switch the transmitter off: a".to_string());
    assert_eq!(line(failed("a"), 20), text);
    assert_eq!(line(failed("a"), 99), None);
    assert!(line(failed("b"), 100).is_some());
    assert_eq!(line(failed("a"), 101), text);
    assert!(line(off("no samples"), 102).is_some());
    assert_eq!(line(failed("a"), 103), text);
}

/// A transmitter that is switched on again every 2 s must not vanish from the log.
#[test]
fn what_the_watchdog_does_all_the_time_is_told_every_5_minutes() {
    let (mut told, mut lines) = (Told::default(), Vec::new());
    for second in (0..7200).step_by(2) {
        let act = Act::Off("no samples".into());
        let line = told.line(act, Duration::from_secs(second));
        lines.extend(line.map(|line| (second, line)));
    }
    let text = "transmitter switched off: no samples";
    assert_eq!(lines[0], (0, text.to_string()));
    assert_eq!(lines.len(), 24);
    for (n, (second, line)) in (0..).zip(&lines).skip(1) {
        assert_eq!(*second, n * 300);
        assert_eq!(*line, format!("{text}; 150 times since the last line"));
    }
}

/// Only the watchdog's own mark is a proof, and only after it was asked for.
#[test]
fn nothing_else_passes_for_the_watchdog() {
    let (wires, mut chip) = receiving();
    assert!(chip.watched().unwrap().is_none());
    chip.leave_to_watchdog(&TX).unwrap();
    assert!(!wires.chip().transmits());
    assert!(chip.watched().unwrap().is_none());
    // Another program switches off.
    let mark = wires.register(0x06);
    wires.beside().write(0x00, &[0x03]).unwrap();
    assert!(chip.watched().unwrap().is_none());
    // The mark, but the oscillator is on.
    wires.beside().write(0x06, &[mark.wrapping_add(1)]).unwrap();
    wires.beside().write(0x00, &[0x07]).unwrap();
    assert!(chip.watched().unwrap().is_none());
    // Both, but too late.
    wires.beside().write(0x00, &[0x03]).unwrap();
    assert!(chip.watched().unwrap().is_some());
    chip.silence().unwrap();
    assert!(chip.watched().unwrap().is_none());
}

/// A chip that resets itself, as when its supply dips, is off, too. For some settings the
/// last byte of its frequency is then what the watchdog would have made of it.
#[test]
fn a_chip_that_resets_itself_does_not_pass_for_the_watchdog() {
    let mut met = 0;
    for channel_hz in CHANNELS_HZ {
        for hundredth in -300..=300 {
            let ppm = f64::from(hundredth) / 100.0;
            let wires = Wires::new(|_| {});
            // In standby, where a reset leaves `MODE` as it was.
            let mut chip = Sx1255::new(wires.clone()).unwrap();
            chip.clocked(SAMPLE_RATE.into());
            chip.clocked(SAMPLE_RATE.into());
            let settings = TxSettings {
                channel_hz,
                ppm,
                ..TX
            };
            chip.leave_to_watchdog(&settings).unwrap();
            let last = wires.register(0x06);
            wires.chip().power_up();
            met += u32::from(wires.register(0x06) == last.wrapping_add(1));
            assert!(chip.watched().unwrap().is_none(), "{channel_hz} {ppm}");
        }
    }
    assert!(met > 10, "only {met}");
}

#[test]
fn the_watchdog_leaves_a_receiver_alone() {
    let (wires, mut chip) = receiving();
    let before = wires.chip().registers;
    let (mut watchdog, mut beside) = (Watchdog::default(), wires.beside());
    for n in 0..50 {
        assert_eq!(watchdog.look(&mut beside, PAUSE * n, None), None);
    }
    assert_eq!(wires.chip().registers, before);
    chip.check().unwrap();
}

/// Lines as Linux 6.18 writes them, sound/core/pcm.c.
fn status(player: u32) -> String {
    format!(
        "state: RUNNING\nowner_pid   : {player}\ntrigger_time: 1234.567890123\n\
         tstamp      : 1240.123456789\ndelay       : 16000\navail       : 384\n\
         avail_max   : 1024\n-----\nhw_ptr      : 1048576\nappl_ptr    : 1064960\n"
    )
}

/// Each test needs a name of its own.
fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

#[test]
fn the_samples_a_hotspot_gives_to_linux_are_counted() {
    let proc = folder("proc");
    let process = |pid: u32, name: &str, parent: u32| {
        let folder = proc.join(pid.to_string());
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("comm"), format!("{name}\n")).unwrap();
        let status = format!("Name:\t{name}\nTgid:\t{pid}\nPid:\t{pid}\nPPid:\t{parent}\n");
        fs::write(folder.join("status"), status).unwrap();
    };
    process(1, "systemd", 0);
    process(1200, "hotspot", 1);
    process(1234, "aplay", 1200);
    assert_eq!(given(&status(1234), &proc), Some(1_064_960));
    for none in ["closed\n", "", "appl_ptr    : x\n", "hw_ptr      : 5\n"] {
        assert_eq!(given(none, &proc), None, "{none}");
    }
    // Without a player that Linux knows.
    assert_eq!(given(&status(99), &proc), None);
    assert_eq!(given("appl_ptr    : 1064960\n", &proc), None);
    // The hotspot was killed, and its player has not ended yet.
    process(1234, "aplay", 1);
    assert_eq!(given(&status(1234), &proc), None);
    // Another program plays.
    process(1300, "bash", 1);
    process(1234, "aplay", 1300);
    assert_eq!(given(&status(1234), &proc), None);
    // Its parent has ended just now.
    process(1234, "aplay", 1301);
    assert_eq!(given(&status(1234), &proc), None);
}

/// With this computer's own `/proc`: a shell that calls itself as the hotspot does, and a
/// player that it starts.
#[test]
fn a_player_whose_hotspot_is_killed_counts_for_nothing() {
    let script = format!("echo {HOTSPOT} >/proc/$$/comm; sleep 30 >&2 & echo $!; read -r _");
    let mut hotspot = Command::new("sh")
        .args(["-c", &script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut output = std::io::BufReader::new(hotspot.stdout.take().unwrap());
    std::io::BufRead::read_line(&mut output, &mut line).unwrap();
    let player: u32 = line.trim().parse().unwrap();
    let proc = Path::new("/proc");
    let before = given(&status(player), proc);
    hotspot.kill().unwrap();
    hotspot.wait().unwrap();
    let alive = proc.join(player.to_string()).exists();
    let after = given(&status(player), proc);
    let _ = Command::new("kill").arg(player.to_string()).status();
    assert_eq!((before, alive, after), (Some(1_064_960), true, None));
}

/// Somebody may have given its file another name, as this test has one.
#[test]
fn a_hotspot_is_known_whatever_its_file_is_called() {
    let mut player = Command::new("sleep").arg("30").spawn().unwrap();
    let count = || given(&status(player.id()), Path::new("/proc"));
    let before = count();
    introduce().unwrap();
    let after = count();
    player.kill().unwrap();
    player.wait().unwrap();
    assert_eq!((before, after), (None, Some(1_064_960)));
}

/// When the watchdog has ended, nothing else would switch the transmitter off.
#[test]
fn the_end_of_the_watchdog_leaves_the_chip_in_reset() {
    let (wires, _chip) = transmitting();
    let mut beside = wires.beside();
    leave_in_reset(|high| beside.reset(high)).unwrap();
    assert!(wires.chip().in_reset);
    expect_no_transmitter(&wires);
}

/// Or it would restart the watchdog every few seconds.
#[test]
fn systemd_hears_from_the_watchdog_each_time_round() {
    let path = folder("round").join("socket");
    let systemd = UnixDatagram::bind(&path).unwrap();
    systemd.set_nonblocking(true).unwrap();
    let alive = Alive::to(Some(path.into()));
    let (wires, _chip) = transmitting();
    let (mut watchdog, mut beside) = (Watchdog::default(), wires.beside());
    let mut acts = 0;
    // Samples come at first, and then none.
    for n in 0..10 {
        let act = watchdog.round(&mut beside, PAUSE * n, Some(n.min(5).into()), &alive);
        acts += u32::from(act.is_some());
        let mut message = [0; 64];
        assert_eq!(systemd.recv(&mut message).unwrap(), 10, "round {n}");
    }
    assert_eq!(acts, 1);
    expect_no_transmitter(&wires);
}

#[test]
fn systemd_is_told_that_the_watchdog_lives() {
    let path = folder("notify").join("socket");
    let systemd = UnixDatagram::bind(&path).unwrap();
    systemd.set_read_timeout(Some(PAUSE)).unwrap();
    let alive = Alive::to(Some(path.into()));
    alive.tell();
    let mut message = [0; 64];
    let length = systemd.recv(&mut message).unwrap();
    assert_eq!(&message[..length], b"WATCHDOG=1");
    // Nobody reads it, and then nobody is there. Neither holds the watchdog up.
    let start = Instant::now();
    for _ in 0..5000 {
        alive.tell();
    }
    drop(systemd);
    alive.tell();
    Alive::to(None).tell();
    assert!(start.elapsed() < Duration::from_secs(5));
}

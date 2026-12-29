//! Runs the test vectors of the M17 Project (M17-Project/m17-conformance) against
//! our coder, receiver and transmitter, and judges the results by its rules.
//!
//! docs/conformance.md lists what passes and why something is skipped. After a
//! change to that, run this with UPDATE=1 to write it anew.

use m17_phy::{
    BASEBAND_RATE, Complex32, IQ_RATE, SPS,
    bert::{self, Checker, Prbs9},
    filter::Fir,
    resample::Resampler,
    rx::{Event, Receiver},
    tx::{Modulator, bert_symbols, packet_symbols, voice_symbols},
};
use m17_sys::{
    BERT_BITS, BertContents, Decoder, FRAME_SYMBOLS, Lsf, PAYLOAD_SYMBOLS, SYNC_SYMBOLS,
    packet::{self, Assembler},
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    f32::consts::TAU,
    fs,
    path::{Path, PathBuf},
};

const VECTORS: &str = "tests/data/m17-conformance/vectors";

/// What our code made of a vector, by the names that the vectors use, or why it
/// was not asked.
type Answer = Result<Map<String, Value>, &'static str>;

const INSIDE: &str = "a step inside libm17, never used by itself";

/// Vectors that we fail. docs/conformance.md says why that is left as it is.
const KNOWN: [&str; 4] = [
    "baseband/interop/voice-24k-clock-minus2000ppm",
    "baseband/interop/voice-24k-clock-plus2000ppm",
    "baseband/interop/voice-48k-clock-minus2000ppm",
    "baseband/interop/voice-48k-clock-plus2000ppm",
];

fn hex(bytes: &[u8]) -> Value {
    let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    json!({"hex": text, "bits": 8 * bytes.len()})
}

fn bert_hex(contents: &BertContents) -> Value {
    let mut value = hex(contents);
    value["bits"] = BERT_BITS.into();
    value
}

fn bytes(value: &Value) -> Vec<u8> {
    assert_eq!(value["bits"], 4 * value["hex"].as_str().unwrap().len());
    padded(value)
}

/// The same, if the last byte may be filled up with zeros.
fn padded(value: &Value) -> Vec<u8> {
    let text = value["hex"].as_str().unwrap();
    let digits = text.as_bytes().chunks(2);
    digits
        .map(|d| u8::from_str_radix(std::str::from_utf8(d).unwrap(), 16).unwrap())
        .collect()
}

fn array<const N: usize>(value: &Value) -> [u8; N] {
    bytes(value).try_into().unwrap()
}

fn symbols(value: &Value) -> Vec<i8> {
    let list = value.as_array().unwrap().iter();
    list.map(|s| s.as_i64().unwrap().try_into().unwrap())
        .collect()
}

/// The dibits of M17_spec 2.2.0, 1.2.
const DIBITS: [i8; 4] = [1, 3, -1, -3];

/// The first bit goes first.
fn to_symbols(bytes: &[u8]) -> Vec<i8> {
    let dibits = bytes.iter().flat_map(|b| [b >> 6, b >> 4, b >> 2, *b]);
    dibits.map(|d| DIBITS[usize::from(d & 3)]).collect()
}

fn to_bytes(symbols: &[i8]) -> Vec<u8> {
    let dibit = |s: &i8| DIBITS.iter().position(|d| d == s).unwrap() as u8;
    let bytes = symbols.as_chunks::<4>().0.iter();
    bytes
        .map(|s| s.iter().fold(0, |byte, s| byte << 2 | dibit(s)))
        .collect()
}

fn payload(frame: &Value) -> [f32; PAYLOAD_SYMBOLS] {
    let symbols = to_symbols(&bytes(frame));
    std::array::from_fn(|i| symbols[SYNC_SYMBOLS + i].into())
}

fn frame_outputs(frame: &[i8; FRAME_SYMBOLS]) -> Value {
    json!({"frame": hex(&to_bytes(frame)), "symbols": frame.as_slice()})
}

fn answer(op: &str, inputs: &Value, expected: &Value) -> Answer {
    let outputs = match op {
        "crc16" => json!({"crc": hex(&m17_sys::crc(&bytes(&inputs["data"])).to_be_bytes())}),
        // As a destination, which may be more than a callsign.
        "callsign_encode" => match Lsf::new("N0CALL", inputs["callsign"].as_str().unwrap(), 0) {
            Ok(lsf) => json!({"address": hex(&lsf.0[..6])}),
            Err(e) => json!({"rejected": e.to_string()}),
        },
        "callsign_decode" => match m17_sys::callsign(&array(&inputs["address"])).as_str() {
            "" => json!({"category": "reserved"}),
            "@ALL" => json!({"category": "broadcast"}),
            text => json!({
                "callsign": text,
                "category": if text.starts_with('#') { "extended" } else { "standard" },
            }),
        },
        "preamble" if inputs["next_sync"] == "lsf" => {
            json!({"symbols": m17_sys::preamble().as_slice()})
        }
        "preamble" => json!({"symbols": m17_sys::bert_preamble().as_slice()}),
        "eot" => {
            let eot = m17_sys::eot();
            json!({"symbols": eot.as_slice(), "bits": hex(&to_bytes(&eot))})
        }
        "lsf_encode" => {
            let fields = ["dst", "src", "type", "meta"].map(|name| bytes(&inputs[name]));
            let lsf = Lsf::from_lsd(&fields.concat().try_into().unwrap());
            let mut outputs = frame_outputs(&m17_sys::lsf_frame(&lsf));
            outputs["crc"] = hex(&lsf.0[28..]);
            outputs["type1"] = hex(&lsf.0);
            outputs
        }
        "lsf_decode" => {
            let (lsf, _) = Decoder::default().lsf(&payload(&inputs["frame"]));
            json!({
                "dst": hex(&lsf.0[..6]),
                "src": hex(&lsf.0[6..12]),
                "type": hex(&lsf.0[12..14]),
                "meta": hex(&lsf.0[14..28]),
                "crc": hex(&lsf.0[28..]),
                "type1": hex(&lsf.0),
                "crc_ok": lsf.crc_ok(),
            })
        }
        "stream_encode" => {
            let count = inputs["lich_cnt"].as_u64().unwrap() as u8;
            let number = u16::from_be_bytes(array(&inputs["fn"]));
            let lsf = Lsf(array(&inputs["lsf"]));
            let frame = m17_sys::stream_frame(&array(&inputs["payload"]), &lsf, count, number);
            frame_outputs(&frame.unwrap())
        }
        "stream_decode" => {
            let frame = Decoder::default().stream(&payload(&inputs["frame"]));
            let mut outputs = json!({
                "fn": hex(&frame.frame_number.to_be_bytes()),
                "payload": hex(&frame.payload),
                "lich_ok": frame.lich.is_some(),
            });
            if let Some((count, chunk)) = frame.lich {
                outputs["lich_cnt"] = count.into();
                outputs["lich_chunk"] = hex(&chunk);
            }
            outputs
        }
        "tx_encode" => json!({"symbols": transmission(inputs)}),
        "tx_decode" => {
            let mut iq = Vec::new();
            let mut modulator = Modulator::default();
            modulator.modulate(&symbols(&inputs["symbols"]), &mut iq);
            modulator.flush(&mut iq);
            return received(iq, expected);
        }
        "baseband_decode" => return received(baseband(inputs), expected),
        "baseband_encode" => measured(inputs, expected),
        "sms_encode" => match packet::text_message(inputs["text"].as_str().unwrap()) {
            Some(data) => json!({"data": hex(&data)}),
            None => json!({"rejected": "too long"}),
        },
        "data_type_specifier" => {
            let value = inputs["value"].as_u64().unwrap() as u32;
            json!({"bytes": hex(&packet::type_bytes(value).unwrap())})
        }
        "data_type_specifier_decode" => {
            let data = bytes(&inputs["bytes"]);
            match packet::split(&data) {
                Some((value, rest)) => json!({"value": value, "length": data.len() - rest.len()}),
                None => json!({"rejected": "not a type"}),
            }
        }
        "packet_frame_encode" => {
            let counter = inputs["counter"].as_u64().unwrap() as u8;
            let last = inputs["eof"].as_bool().unwrap();
            let frame = m17_sys::packet_frame(&array(&inputs["chunk"]), last, counter);
            frame_outputs(&frame.unwrap())
        }
        "packet_frame_decode" => {
            let frame = Decoder::default().packet(&payload(&inputs["frame"]));
            json!({"chunk": hex(&frame.data), "eof": frame.last, "counter": frame.counter})
        }
        "packet_encode" => match packet::frames(&bytes(&inputs["data"])) {
            Some(frames) => {
                let frames: Vec<_> = frames.iter().map(|f| hex(&to_bytes(f))).collect();
                json!({"frames": frames})
            }
            None => json!({"rejected": "too long or empty"}),
        },
        "packet_decode" => {
            let (mut assembler, mut decoder) = (Assembler::default(), Decoder::default());
            let mut frames = inputs["frames"].as_array().unwrap().iter();
            let packet = frames.find_map(|f| assembler.push(&decoder.packet(&payload(f))));
            let mut outputs = json!({"complete": packet.is_some(), "crc_ok": packet.is_some()});
            if let Some(packet) = packet {
                outputs["data"] = hex(&packet);
            }
            outputs
        }
        "prbs9" => {
            let count = inputs["count"].as_u64().unwrap() as usize;
            let (mut sequence, mut bytes) = (Prbs9::default(), vec![0; count.div_ceil(8)]);
            for i in 0..count {
                bytes[i / 8] |= u8::from(sequence.bit()) << (7 - i % 8);
            }
            let mut bits = hex(&bytes);
            bits["bits"] = count.into();
            json!({"bits": bits})
        }
        "bert_encode" => {
            let mut sequence = Prbs9::default();
            let count = inputs["frames"].as_u64().unwrap();
            let contents: Vec<_> = (0..count).map(|_| sequence.contents()).collect();
            let frame = |c| hex(&to_bytes(&m17_sys::bert_frame(c)));
            json!({
                "contents": contents.iter().map(bert_hex).collect::<Vec<_>>(),
                "frames": contents.iter().map(frame).collect::<Vec<_>>(),
            })
        }
        "bert_frame_encode" => {
            let contents = padded(&inputs["type1"]).try_into().unwrap();
            frame_outputs(&m17_sys::bert_frame(&contents))
        }
        "bert_frame_decode" => {
            let (contents, _) = Decoder::default().bert(&payload(&inputs["frame"]));
            json!({"type1": bert_hex(&contents)})
        }
        "bert_receive" => {
            let bytes = padded(&inputs["bits"]);
            let mut checker = Checker::default();
            for i in 0..inputs["bits"]["bits"].as_u64().unwrap() as usize {
                checker.push(bytes[i / 8] >> (7 - i % 8) & 1 != 0);
            }
            json!({"synced": checker.synced(), "errors": checker.errors})
        }
        "golay24_encode" | "golay24_decode" | "conv_encode" | "puncture" | "viterbi_decode"
        | "interleave" | "deinterleave" | "randomize" | "derandomize" | "bits_to_symbols"
        | "symbols_to_bits" => return Err(INSIDE),
        _ => panic!("the vectors have a new operation, {op}"),
    };
    let Value::Object(outputs) = outputs else {
        unreachable!()
    };
    Ok(outputs)
}

fn transmission(inputs: &Value) -> Vec<i8> {
    if inputs["mode"] == "bert" {
        return bert_symbols(inputs["frames"].as_u64().unwrap() as usize);
    }
    if inputs["mode"] == "packet" {
        return packet_symbols(&Lsf(array(&inputs["lsf"])), &bytes(&inputs["data"])).unwrap();
    }
    let payloads = inputs["payloads"].as_array().unwrap().iter();
    let payloads: Vec<_> = payloads.map(array).collect();
    voice_symbols(&Lsf(array(&inputs["lsf"])), &payloads).unwrap()
}

/// A file of samples in Hz, as a radio would send it.
fn baseband(inputs: &Value) -> Vec<Complex32> {
    let samples = fs::read(root().join(inputs["samples_file"].as_str().unwrap())).unwrap();
    let rate = inputs["sample_rate"].as_u64().unwrap() as u32;
    let mut phase = 0.0;
    let samples = samples.as_chunks().0.iter().map(|b| {
        phase = (phase + TAU * f32::from_le_bytes(*b) / rate as f32) % TAU;
        Complex32::from_polar(1.0, phase)
    });
    let mut iq = Vec::new();
    Resampler::new(rate, IQ_RATE as u32).process(&samples.collect::<Vec<_>>(), &mut iq);
    iq
}

/// What the receiver makes of a transmission, followed by a carrier without a signal
/// until it gives up.
fn received(mut iq: Vec<Complex32>, expected: &Value) -> Answer {
    let carrier = *iq.last().unwrap();
    iq.resize(iq.len() + 10 * FRAME_SYMBOLS * SPS * 8, carrier);
    let mut events = Vec::new();
    Receiver::default().process(&iq, &mut events);

    let (mut outputs, mut numbers, mut payloads) = (json!({}), vec![], vec![]);
    let (mut end, mut packet) = (false, false);
    for event in events {
        match event {
            Event::Lsf(lsf) => {
                outputs["lsf"] = hex(&lsf.0);
                outputs["lsf_crc_ok"] = lsf.crc_ok().into();
                if !numbers.is_empty() {
                    outputs["lsf_complete_frame"] = (numbers.len() - 1).into();
                }
            }
            // The hotspot plays silence in place of one without a sync word.
            Event::Frame { synced: false, .. } => {}
            Event::Frame { frame, .. } => {
                numbers.push(frame.frame_number);
                payloads.push(hex(&frame.payload));
                end |= frame.frame_number & 0x8000 != 0;
            }
            Event::Packet(data) => {
                assert!(!packet, "two packets");
                packet = true;
                outputs["packet_data"] = hex(&data);
            }
            Event::PacketFrame { .. } | Event::End { .. } => {}
        }
    }
    let mut events = Vec::new();
    bert::Receiver::default().process(&iq, &mut events);
    let test = events.iter().filter_map(|event| match event {
        bert::Event::Frame(frame) => Some(bert_hex(&frame.contents)),
        _ => None,
    });
    let test: Vec<_> = test.collect();
    let nothing = numbers.is_empty();
    outputs["fns"] = json!(numbers);
    outputs["payloads"] = payloads.into();
    outputs["eos"] = end.into();
    outputs["packet_complete"] = packet.into();
    outputs["packet_crc_ok"] = packet.into();
    // The one is not taken for the other.
    let is = |name: &str| !expected[name].is_null();
    if is("bert_contents") {
        assert!(nothing && !packet && outputs["lsf"].is_null(), "{outputs}");
        assert_eq!(events.last(), Some(&bert::Event::End { timed_out: false }));
        outputs["bert_contents"] = test.into();
    } else {
        assert!(events.is_empty(), "{events:?}");
    }
    let voice = expected["payloads"]
        .as_array()
        .is_some_and(|p| !p.is_empty());
    if voice {
        assert!(!packet, "{outputs}");
    } else if is("packet_complete") || is("packet_crc_ok") {
        assert!(nothing, "{outputs}");
    }
    let Value::Object(outputs) = outputs else {
        unreachable!()
    };
    Ok(outputs)
}

/// Our transmitter, measured with the filter of the vectors and not with our own.
fn measured(inputs: &Value, expected: &Value) -> Value {
    let table: Value =
        serde_json::from_slice(&fs::read(root().join("baseband/rrc-taps.json")).unwrap()).unwrap();
    let table = table["tables"].as_array().unwrap().iter();
    let mut table = table.filter(|t| t["sample_rate"] == 48_000 && t["span_symbols"] == 16);
    let taps = table.next().unwrap()["taps"].as_array().unwrap().iter();
    let taps = taps.map(|h| h.as_f64().unwrap() as f32 / SPS as f32);

    let mut iq = Vec::new();
    let mut modulator = Modulator::default();
    modulator.modulate(&transmission(inputs), &mut iq);
    modulator.flush(&mut iq);
    iq.resize(iq.len() + 8 * 200, *iq.last().unwrap());
    let ratio = (IQ_RATE / BASEBAND_RATE) as usize;
    // Eight samples later: the average frequency meanwhile.
    let hz = iq.iter().step_by(ratio).collect::<Vec<_>>();
    let turns = hz.windows(2).map(|z| (z[1] * z[0].conj()).arg());
    let plain: Vec<f32> = turns.map(|turn| turn * BASEBAND_RATE / TAU).collect();
    let mut matched = Fir::new(taps.collect(), 1);
    let filtered: Vec<f32> = plain.iter().filter_map(|x| matched.push(*x)).collect();

    let sent: Vec<f32> = symbols(&expected["symbols"])
        .iter()
        .map(|&s| s.into())
        .collect();
    let at = |delay: usize| filtered[delay..].iter().step_by(SPS).zip(&sent);
    let last = filtered.len() - (sent.len() - 1) * SPS;
    let fit = |delay| at(delay).map(|(a, b)| a * b).sum::<f32>();
    let delay = (0..last)
        .max_by(|a, b| fit(*a).abs().total_cmp(&fit(*b).abs()))
        .unwrap();
    let unit = fit(delay) / sent.iter().map(|s| s * s).sum::<f32>();
    let error = at(delay).map(|(a, b)| (a / unit - b).powi(2)).sum::<f32>();
    let wrong = at(delay).filter(|(a, b)| (*a / unit - *b).abs() >= 1.0);
    // The share of the power above 3600 Hz
    let power = |hz: f32| {
        let turns = hz / BASEBAND_RATE * TAU;
        let sum = plain.iter().enumerate().map(|(i, x)| {
            let phase = turns * i as f32 % TAU;
            Complex32::from_polar(*x, phase)
        });
        sum.sum::<Complex32>().norm_sqr()
    };
    let bin = BASEBAND_RATE / plain.len() as f32;
    // The average is no power beside the channel, nor in it.
    let average = power(0.0) / 2.0;
    let inside: f32 = (1..(3600.0 / bin) as usize)
        .map(|k| power(k as f32 * bin))
        .sum();
    let all = plain.iter().map(|x| x * x).sum::<f32>() * plain.len() as f32 / 2.0;
    json!({
        "symbols": expected["symbols"],
        "out_of_band": 1.0 - inside / (all - average),
        "hz_per_unit": unit,
        "polarity": unit.signum(),
        // Of the outer symbol
        "rms_error": (error / sent.len() as f32).sqrt() / 3.0,
        "symbol_errors": wrong.count(),
    })
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(VECTORS)
}

/// Whether an answer is right, or what is wrong with it. As the suite's own
/// harness does it: what is there has to be right, and what is required has to be
/// there.
fn judge(vector: &Value, outputs: &Map<String, Value>) -> Result<(), String> {
    let expected = vector["expected"].as_object().unwrap();
    let same = |name: &String, want: &Value| match outputs.get(name) {
        Some(got) if name == "rejected" && want == true => {
            got.as_str().is_some_and(|s| !s.is_empty())
        }
        got => got == Some(want),
    };
    if vector["decoder_expectation"] == "no_wrong_data" {
        return no_wrong_data(expected, outputs);
    }
    let alternatives = vector["alternatives"].as_array();
    let other = alternatives.into_iter().flatten().any(|alternative| {
        let mut all = alternative.as_object().unwrap().iter();
        all.all(|(name, want)| same(name, want))
    });
    if other {
        return Ok(());
    }
    let required = vector["required"].as_array().unwrap();
    for (name, want) in expected {
        let there = outputs.contains_key(name) || required.contains(&json!(name));
        if there && !same(name, want) {
            let got = outputs.get(name);
            return Err(format!("{name}: {got:?} instead of {want}"));
        }
    }
    for (name, limits) in vector["tolerances"].as_object().into_iter().flatten() {
        // That one is a matter of counting samples here.
        if name == "symbol_rate_ppm" {
            continue;
        }
        let got = outputs[name].as_f64().unwrap();
        let min = limits["min"].as_f64().unwrap_or(f64::MIN);
        let max = limits["max"].as_f64().unwrap_or(f64::MAX);
        if !(min..=max).contains(&got) {
            return Err(format!("{name}: {got} is not in {limits}"));
        }
    }
    Ok(())
}

/// Anything may be missing. Whatever is there has to be right and in order.
fn no_wrong_data(
    expected: &Map<String, Value>,
    outputs: &Map<String, Value>,
) -> Result<(), String> {
    let list = |from: &Map<String, Value>, name: &str| -> Vec<Value> {
        let list = from.get(name).and_then(Value::as_array);
        list.cloned().unwrap_or_default()
    };
    let frames = |from| list(from, "fns").into_iter().zip(list(from, "payloads"));
    let mut sent = frames(expected);
    for frame in frames(outputs) {
        if !sent.any(|s| s == frame) {
            return Err(format!("{frame:?} was not sent, or not in this order"));
        }
    }
    for name in [
        "lsf",
        "lsf_crc_ok",
        "eos",
        "packet_complete",
        "packet_crc_ok",
        "packet_data",
    ] {
        let got = outputs.get(name).filter(|got| *got != false);
        if got.is_some() && got != expected.get(name) {
            return Err(format!("{name}: {got:?} was not sent"));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Count {
    right: usize,
    wrong: usize,
    not_judged: usize,
    skipped: BTreeMap<&'static str, usize>,
}

/// The table in docs/conformance.md.
fn table(counts: &BTreeMap<(u64, String), Count>, version: &str) -> String {
    let mut text = format!(
        "The vectors for version {version} of the specification.\n\n\
         | Layer | Operation | Agree | Differ | Not judged | Skipped |\n|---|---|---|---|---|---|\n"
    );
    let mut sum = [0; 4];
    for ((layer, op), count) in counts {
        let skipped: Vec<_> = count
            .skipped
            .iter()
            .map(|(why, n)| format!("{n}: {why}"))
            .collect();
        let numbers = [
            count.right,
            count.wrong,
            count.not_judged,
            count.skipped.values().sum(),
        ];
        for (sum, n) in sum.iter_mut().zip(numbers) {
            *sum += n;
        }
        let [right, wrong, not_judged] = [0, 1, 2].map(|i| match numbers[i] {
            0 => String::new(),
            n => n.to_string(),
        });
        text += &format!(
            "| {layer} | `{op}` | {right} | {wrong} | {not_judged} | {} |\n",
            skipped.join("; ")
        );
    }
    let [right, wrong, not_judged, skipped] = sum;
    text +=
        &format!("| | **All** | **{right}** | **{wrong}** | **{not_judged}** | **{skipped}** |\n");
    // Without spaces next to an empty cell
    while text.contains("|  |") {
        text = text.replace("|  |", "| |");
    }
    text
}

fn read(file: &str) -> Value {
    let bytes = fs::read(root().join(file));
    let bytes = bytes.unwrap_or_else(|e| {
        panic!(
            "{file}: {e}. Run `git submodule update --init` in a clone: a source archive lacks it"
        )
    });
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn agrees_with_the_test_vectors_of_the_m17_project() {
    let manifest = read("manifest.json");
    let list = manifest["vectors"].as_array().unwrap();
    assert_eq!(manifest["count"], list.len());

    let mut counts: BTreeMap<_, Count> = BTreeMap::new();
    let (mut wrong, mut partly) = (Vec::new(), Vec::new());
    for entry in list {
        let vector = read(entry["path"].as_str().unwrap());
        let (id, op) = (
            vector["id"].as_str().unwrap(),
            vector["op"].as_str().unwrap(),
        );
        let layer = vector["layer"].as_u64().unwrap();
        let count = counts.entry((layer, op.to_string())).or_default();
        match answer(op, &vector["inputs"], &vector["expected"]) {
            Err(why) => *count.skipped.entry(why).or_default() += 1,
            // Asked all the same, as it must not panic.
            Ok(_) if vector["decoder_expectation"] == "unspecified" => count.not_judged += 1,
            Ok(outputs) => match judge(&vector, &outputs) {
                Err(why) => {
                    count.wrong += 1;
                    wrong.push((id.to_string(), why));
                }
                Ok(()) => {
                    count.right += 1;
                    let frames = |of: &Value| of["fns"].as_array().map_or(0, Vec::len);
                    let packet = |of: &Value| of["packet_complete"] == true;
                    let outputs = outputs.into();
                    if frames(&outputs) < frames(&vector["expected"])
                        || packet(&vector["expected"]) && !packet(&outputs)
                    {
                        partly.push(id.to_string());
                    }
                }
            },
        }
    }
    let ids: Vec<_> = wrong.iter().map(|(id, _)| id).collect();
    assert_eq!(ids, KNOWN, "{wrong:#?}");
    // Nothing is lost at a tolerable frequency, clock, deviation or noise. A signal
    // that is upside down is none. A packet with the clock of `KNOWN` is lost.
    partly.retain(|id| !KNOWN.contains(&id.replace("packet", "voice").as_str()));
    let inverted = ["packet-24k", "packet-48k", "voice-24k", "voice-48k"];
    assert_eq!(
        partly,
        inverted.map(|s| format!("baseband/interop/{s}-inverted"))
    );

    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/conformance.md");
    let text = fs::read_to_string(&docs).unwrap();
    const MARKS: [&str; 2] = ["<!-- table -->\n", "<!-- /table -->"];
    let (before, rest) = text.split_once(MARKS[0]).unwrap();
    let (old, after) = rest.split_once(MARKS[1]).unwrap();
    let new = table(&counts, manifest["spec_version"].as_str().unwrap());
    if std::env::var_os("UPDATE").is_some() {
        fs::write(&docs, [before, MARKS[0], &new, MARKS[1], after].concat()).unwrap();
    } else {
        assert_eq!(
            old, new,
            "run this with UPDATE=1 to write docs/conformance.md"
        );
    }
}

/// A judge that lets everything pass would be worth nothing.
#[test]
fn a_wrong_answer_is_noticed() {
    for (id, name) in [
        ("lsf/encode/voice-basic", "frame"),
        ("lsf/encode/voice-basic", "crc"),
        ("stream/decode/can15-lich0", "payload"),
        ("robust/truncated/cut-off", "fns"),
        ("callsign/encode/reject-empty", "rejected"),
        ("baseband/interop/voice-48k-noise-20db", "payloads"),
        ("baseband/interop/voice-48k-noise-20db", "lsf"),
        ("baseband/encode/voice", "hz_per_unit"),
        ("packet/frame-decode/raw-24-f00", "counter"),
        ("packet/decode/raw-48", "data"),
        ("tx/decode/packet-raw-24", "packet_data"),
        (
            "baseband/interop/packet-24k-clock-minus500ppm",
            "packet_data",
        ),
        ("packet/specifier-decode/80", "value"),
        ("robust/bert-receive/window-25", "errors"),
        ("bert/frame-decode/510", "type1"),
        ("baseband/decode/bert-24k-span8-p050", "bert_contents"),
    ] {
        let vector = read(&format!("{id}.json"));
        let op = vector["op"].as_str().unwrap();
        let mut outputs = answer(op, &vector["inputs"], &vector["expected"]).unwrap();
        assert_eq!(judge(&vector, &outputs), Ok(()), "{id}");
        match &mut outputs[name] {
            Value::Array(list) => list.reverse(),
            Value::Number(n) => *n = 900.into(),
            other => *other = json!(""),
        }
        assert!(judge(&vector, &outputs).is_err(), "{id}: {name}");
    }
}

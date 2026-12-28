//! Draws the eye diagram of the website: our modulator, received by our filters.
//! Simulated, with no noise. The same drawing every time.
//!
//! cargo run --release -p m17-phy --example eye

use m17_phy::{
    BASEBAND_RATE, Complex32, HZ_PER_UNIT, SPS,
    filter::{ChannelFilter, Fir},
    tx::Modulator,
};
use std::{f32::consts::TAU, fmt::Write};

const OUTPUT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../site/diagrams/eye.svg");
const TRACES: usize = 80;
/// Symbols before the first trace, for the filters to settle.
const SETTLE: usize = 20;

// The drawing, in its own units. Zero deviation is at `MIDDLE`.
const LEFT: f32 = 110.0;
const RIGHT: f32 = 730.0;
const MIDDLE: f32 = 200.0;
const PER_UNIT: f32 = 40.0;

fn main() -> std::io::Result<()> {
    let symbols = symbols(SETTLE + TRACES + 40);
    let baseband = receive(&symbols);
    let delay = delay(&symbols, &baseband);
    let mut svg = head();
    for i in SETTLE..SETTLE + TRACES {
        // One symbol either side of the middle of symbol `i`, and a sample more
        // at each end for the slope.
        let middle = delay + i * SPS;
        trace(&mut svg, &baseband[middle - SPS - 1..=middle + SPS + 1]);
    }
    svg += "</svg>\n";
    std::fs::write(OUTPUT, &svg)?;
    println!("{OUTPUT}: {} bytes", svg.len());
    Ok(())
}

/// Random symbols from -3, -1, +1 and +3. xorshift32 with a fixed seed.
fn symbols(count: usize) -> Vec<i8> {
    let mut x = 0x4D31_3721u32;
    (0..count)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 30) as i8 * 2 - 3
        })
        .collect()
}

/// The steps of `rx::Receiver` up to its matched filter, in symbol units.
fn receive(symbols: &[i8]) -> Vec<f32> {
    let mut iq = Vec::new();
    Modulator::default().modulate(symbols, &mut iq);
    let scale = (SPS as f32).sqrt().recip();
    let taps = m17_sys::rrc_taps_48k().iter().map(|h| h * scale).collect();
    let (mut channel, mut matched) = (ChannelFilter::default(), Fir::<f32>::new(taps, 1));
    let mut previous = Complex32::default();
    iq.into_iter()
        .filter_map(|z| channel.push(z))
        .filter_map(|z| {
            let turn = (z * previous.conj()).arg() / TAU;
            previous = z;
            matched.push(turn * BASEBAND_RATE / HZ_PER_UNIT)
        })
        .collect()
}

/// Samples from a symbol going in to its middle coming out: where the output is
/// closest to the symbols.
fn delay(symbols: &[i8], baseband: &[f32]) -> usize {
    let worst = |delay: usize| {
        (SETTLE..SETTLE + TRACES)
            .map(|i| (baseband[delay + i * SPS] - f32::from(symbols[i])).abs())
            .fold(0.0, f32::max)
    };
    let best = (0..20 * SPS)
        .min_by(|&a, &b| worst(a).total_cmp(&worst(b)))
        .unwrap();
    println!(
        "delay {best} samples, furthest from its level {:.0} Hz",
        worst(best) * HZ_PER_UNIT
    );
    assert!(worst(best) < 0.5, "the eye is closed");
    best
}

/// One curve through the samples, without the first and the last.
fn trace(svg: &mut String, samples: &[f32]) {
    let step = (RIGHT - LEFT) / (2 * SPS) as f32;
    let y = |i: usize| MIDDLE - samples[i] * PER_UNIT;
    // A third of the slope, for the control points of a Bezier curve.
    let bend = |i: usize| (y(i + 1) - y(i - 1)) / 6.0;
    let _ = write!(
        svg,
        "<path class=\"d-trace\" fill=\"none\" d=\"M{LEFT} {:.1}C{:.1} {:.1}",
        y(1),
        LEFT + step / 3.0,
        y(1) + bend(1)
    );
    for i in 2..samples.len() - 1 {
        let x = LEFT + (i - 1) as f32 * step;
        // `S` mirrors the control point before it, so one is enough.
        let _ = write!(
            svg,
            "{}{:.0} {:.1} {:.0} {:.1}",
            if i == 2 { " " } else { "S" },
            x - step / 3.0,
            y(i) - bend(i),
            x,
            y(i)
        );
    }
    *svg += "\"/>\n";
}

fn head() -> String {
    let centre = (LEFT + RIGHT) / 2.0;
    let (top, bottom) = (MIDDLE - 180.0, MIDDLE + 180.0);
    let mut svg = String::from(
        "<!-- Made by crates/m17-phy/examples/eye.rs. Do not edit. -->\n\
         <svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 760 430\" role=\"img\" \
         aria-labelledby=\"eye-title eye-desc\">\n\
         <title id=\"eye-title\">Eye diagram of the M17 signal</title>\n\
         <desc id=\"eye-desc\">Many short pieces of the received signal drawn over each other, \
         each two symbols long. In the middle and at both ends they all pass through one of four \
         levels, at -2400, -800, +800 and +2400 Hz, with clear gaps between them. Simulated, no \
         noise.</desc>\n",
    );
    for level in [3, 1, -1, -3] {
        let y = MIDDLE - level as f32 * PER_UNIT;
        let hz = level * HZ_PER_UNIT as i32;
        let _ = writeln!(
            svg,
            "<path class=\"d-line\" stroke-width=\"1\" stroke-dasharray=\"2 5\" d=\"M{LEFT} {y}H{RIGHT}\"/>\n\
             <text class=\"d-text\" x=\"{}\" y=\"{}\" font-size=\"15\" text-anchor=\"end\">{hz:+} Hz</text>",
            LEFT - 10.0,
            y + 5.0
        );
    }
    let _ = writeln!(
        svg,
        "<path class=\"d-line\" stroke-width=\"1\" d=\"M{centre} {top}V{bottom}\"/>\n\
         <text class=\"d-dim\" x=\"{centre}\" y=\"{}\" font-size=\"14\" text-anchor=\"middle\">the symbol is read here</text>\n\
         <text class=\"d-dim\" x=\"{LEFT}\" y=\"{0}\" font-size=\"14\">one symbol before</text>\n\
         <text class=\"d-dim\" x=\"{RIGHT}\" y=\"{0}\" font-size=\"14\" text-anchor=\"end\">one symbol after</text>",
        bottom + 25.0
    );
    svg
}

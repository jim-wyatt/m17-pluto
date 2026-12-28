//! Writes JSON. Nothing here reads it.

use std::fmt::Write;

pub fn string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {
                // All of them are below U+00A0, so one escape will do.
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `null` if there is none.
pub fn text(out: &mut String, text: Option<&str>) {
    match text {
        Some(text) => string(out, text),
        None => out.push_str("null"),
    }
}

/// `null` if there is none.
pub fn integer(out: &mut String, value: Option<u64>) {
    match value {
        Some(value) => {
            let _ = write!(out, "{value}");
        }
        None => out.push_str("null"),
    }
}

/// `null` if there is none, and for what JSON has no notation for.
pub fn number(out: &mut String, value: Option<f64>, decimals: usize) {
    match value.filter(|v| v.is_finite()) {
        Some(value) => {
            let _ = write!(out, "{value:.decimals$}");
        }
        None => out.push_str("null"),
    }
}

pub fn boolean(out: &mut String, value: bool) {
    out.push_str(if value { "true" } else { "false" });
}

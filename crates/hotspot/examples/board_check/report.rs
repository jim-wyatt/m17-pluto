//! What was found, as lines to read and as JSON.

use hotspot::json;
use std::{
    fmt::Write as _,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ok,
    Failed,
    /// Unusual by a guess of ours, which no datasheet and no measurement backs. So it is no
    /// failure, and other boards have to say what is usual.
    Compare,
    /// Only a number, which nobody can judge yet.
    Note,
    NotChecked,
}

impl State {
    fn text(self) -> &'static str {
        match self {
            State::Ok => "ok",
            State::Failed => "FAILED",
            State::Compare => "to compare",
            State::Note => "note",
            State::NotChecked => "not checked",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Check {
    pub name: &'static str,
    pub state: State,
    /// Or why it was not checked.
    pub measured: String,
    pub expected: String,
    /// The most likely ones, in the order to look at them.
    pub causes: Vec<&'static str>,
    /// For the log, to compare boards with.
    pub values: Vec<(String, f64)>,
}

impl Check {
    pub fn new(name: &'static str, good: bool, measured: String, expected: &str) -> Self {
        Check {
            name,
            state: if good { State::Ok } else { State::Failed },
            measured,
            expected: expected.into(),
            causes: Vec::new(),
            values: Vec::new(),
        }
    }

    pub fn failed(name: &'static str, measured: String, expected: &str) -> Self {
        Self::new(name, false, measured, expected)
    }

    /// For a limit that is only a guess. See `State::Compare`.
    pub fn guess(name: &'static str, usual: bool, measured: String, expected: &str) -> Self {
        let state = if usual { State::Ok } else { State::Compare };
        Check {
            state,
            ..Self::new(name, true, measured, expected)
        }
    }

    /// Neither good nor bad.
    pub fn note(name: &'static str, measured: String) -> Self {
        Check {
            state: State::Note,
            ..Self::new(name, true, measured, "")
        }
    }

    pub fn not_checked(name: &'static str, why: &str) -> Self {
        Check {
            state: State::NotChecked,
            ..Self::new(name, true, why.into(), "")
        }
    }

    pub fn causes(mut self, causes: &[&'static str]) -> Self {
        self.causes = causes.to_vec();
        self
    }

    pub fn value(mut self, name: &str, value: f64) -> Self {
        self.values.push((name.into(), value));
        self
    }

    /// Whether there is anything to look at.
    fn odd(&self) -> bool {
        matches!(self.state, State::Failed | State::Compare)
    }

    fn line(&self) -> String {
        let mut line = format!("{:<12} {}: {}", self.state.text(), self.name, self.measured);
        if !self.expected.is_empty() {
            let word = if self.state == State::Compare {
                "usual, by a guess"
            } else {
                "expected"
            };
            let _ = write!(line, "; {word}: {}", self.expected);
        }
        if self.odd() && !self.causes.is_empty() {
            line.push_str(if self.state == State::Compare {
                "; if other boards differ, look at:"
            } else {
                "; look at:"
            });
            for (n, cause) in self.causes.iter().enumerate() {
                let comma = if n > 0 { "," } else { "" };
                let _ = write!(line, "{comma} ({}) {cause}", n + 1);
            }
        }
        line
    }
}

/// Prints each check when it is done, and keeps it.
pub struct Report<'a> {
    pub checks: Vec<Check>,
    say: &'a dyn Fn(String),
    stop: &'a AtomicBool,
}

impl<'a> Report<'a> {
    pub fn new(say: &'a dyn Fn(String), stop: &'a AtomicBool) -> Self {
        Report {
            checks: Vec::new(),
            say,
            stop,
        }
    }

    /// For another thread.
    pub fn stop(&self) -> &'a AtomicBool {
        self.stop
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(SeqCst)
    }

    /// Whether it did not fail, and was checked. What was being measured when Ctrl-C was pressed
    /// says nothing about the board.
    pub fn add(&mut self, check: Check) -> bool {
        if self.stopped() {
            self.keep(Check::not_checked(check.name, "stopped"))
        } else {
            self.keep(check)
        }
    }

    /// Also after Ctrl-C.
    pub fn keep(&mut self, check: Check) -> bool {
        (self.say)(check.line());
        let good = !matches!(check.state, State::Failed | State::NotChecked);
        self.checks.push(check);
        good
    }

    pub fn skip(&mut self, names: &[&'static str], why: &str) {
        for name in names {
            self.add(Check::not_checked(name, why));
        }
    }

    pub fn note(&self, text: String) {
        (self.say)(text);
    }

    pub fn count(&self, state: State) -> usize {
        self.checks.iter().filter(|c| c.state == state).count()
    }

    pub fn summary(&self) -> String {
        let named = |state| {
            let checks = self.checks.iter().filter(|c| c.state == state);
            checks.map(|c| c.name).collect::<Vec<_>>()
        };
        let (failed, compare) = (named(State::Failed), named(State::Compare));
        let mut text = format!(
            "{} ok, {} FAILED, {} to compare, {} not checked",
            self.count(State::Ok),
            failed.len(),
            compare.len(),
            self.count(State::NotChecked)
        );
        // Each check comes after those that it depends on.
        if let [first, ..] = failed[..] {
            let _ = write!(
                text,
                ": {}. Begin with the first, `{first}`: the others may follow from it",
                failed.join(", ")
            );
        }
        if !compare.is_empty() {
            let _ = write!(
                text,
                ". To compare with other boards, and no failure: {}",
                compare.join(", ")
            );
        }
        if self.stopped() {
            text.push_str(". It was stopped early");
        }
        text
    }

    /// One line, without its end.
    pub fn json(&self, label: Option<&str>, unix_time: u64) -> String {
        let mut out = String::from("{\"program\":\"board_check\",\"version\":");
        json::string(&mut out, env!("CARGO_PKG_VERSION"));
        out.push_str(",\"label\":");
        json::text(&mut out, label);
        let _ = write!(out, ",\"unix_time\":{unix_time}");
        let _ = write!(out, ",\"ok\":{}", self.count(State::Ok));
        let _ = write!(out, ",\"failed\":{}", self.count(State::Failed));
        let _ = write!(out, ",\"to_compare\":{}", self.count(State::Compare));
        let _ = write!(out, ",\"not_checked\":{}", self.count(State::NotChecked));
        out.push_str(",\"stopped\":");
        json::boolean(&mut out, self.stopped());
        out.push_str(",\"checks\":[");
        for (n, check) in self.checks.iter().enumerate() {
            if n > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":");
            json::string(&mut out, check.name);
            out.push_str(",\"state\":");
            json::string(&mut out, check.state.text());
            out.push_str(",\"measured\":");
            json::string(&mut out, &check.measured);
            out.push_str(",\"expected\":");
            json::string(&mut out, &check.expected);
            out.push_str(",\"look_at\":[");
            if check.odd() {
                for (n, cause) in check.causes.iter().enumerate() {
                    if n > 0 {
                        out.push(',');
                    }
                    json::string(&mut out, cause);
                }
            }
            out.push_str("],\"values\":{");
            for (n, (name, value)) in check.values.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                json::string(&mut out, name);
                out.push(':');
                json::number(&mut out, Some(*value), 4);
            }
            out.push_str("}}");
        }
        out.push_str("]}");
        out
    }
}

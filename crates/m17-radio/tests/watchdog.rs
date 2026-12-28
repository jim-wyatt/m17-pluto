//! Runs the Pluto's transmit watchdog against an imitation of its files and of
//! its clock, which only moves while the script sleeps.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
};

struct Fake {
    root: PathBuf,
    script: Child,
    /// Gets a line each time the script goes to sleep: for how long.
    naps: BufReader<ChildStdout>,
    /// Hundredths of a second.
    now: u64,
    transfers: u32,
}

/// Wakes up when it is told to.
const SLEEP: &str = "#!/bin/sh\necho \"$1\"\nread -r _\n";
const LOGGER: &str = "#!/bin/sh\necho \"$*\" >>\"${0%/bin/logger}/log\"\n";

impl Fake {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        for (n, device) in ["xadc", "ad9361-phy"].iter().enumerate() {
            let dir = root.join(format!("sys/bus/iio/devices/iio:device{n}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("name"), format!("{device}\n")).unwrap();
        }
        fs::create_dir_all(root.join("proc")).unwrap();
        fs::create_dir_all(root.join("bin")).unwrap();
        for (name, text) in [("sleep", SLEEP), ("logger", LOGGER)] {
            fs::write(root.join("bin").join(name), text).unwrap();
        }
        let ok = Command::new("chmod")
            .arg("-R")
            .arg("+x")
            .arg(root.join("bin"))
            .status();
        assert!(ok.unwrap().success());
        let path = format!(
            "{}:{}",
            root.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let now = 1234;
        switch_on(&root);
        put(&root, "proc/interrupts", &interrupts(0));
        put(&root, "proc/uptime", &uptime(now));
        let mut script = Command::new("sh")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../device/tx-watchdog.sh"
            ))
            .arg(&root)
            .env("PATH", path)
            .env_remove("LIMIT_CS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut fake = Fake {
            naps: BufReader::new(script.stdout.take().unwrap()),
            root,
            script,
            now,
            transfers: 0,
        };
        fake.nap();
        fake
    }

    /// Returns when the script has looked at everything and sleeps again.
    fn nap(&mut self) {
        let mut line = String::new();
        self.naps.read_line(&mut line).unwrap();
        let seconds: f64 = line.trim().parse().expect("the script has ended");
        assert!(seconds <= 0.2, "it looks only every {seconds} s");
    }

    /// Lets `time` pass before the script looks again, with or without samples.
    fn pass(&mut self, time: u64, flowing: bool) {
        self.now += time;
        put(&self.root, "proc/uptime", &uptime(self.now));
        if flowing {
            self.transfers += 1;
            put(&self.root, "proc/interrupts", &interrupts(self.transfers));
        }
        writeln!(self.script.stdin.as_mut().unwrap()).unwrap();
        self.nap();
    }

    /// How long it stays on without samples, with naps as long as the script's.
    fn starve(&mut self) -> u64 {
        let start = self.now;
        while !self.is_off() {
            assert!(self.now - start < 1000, "still on after 10 s");
            self.pass(20, false);
        }
        self.now - start
    }

    fn is_off(&self) -> bool {
        let read = |f: &str| fs::read_to_string(self.root.join(PHY).join(f)).unwrap();
        let gain = |n| read(&format!("out_voltage{n}_hardwaregain"));
        read(POWERDOWN).trim() == "1" && gain(0).trim() == "-89.75" && gain(1).trim() == "-89.75"
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.join("log")).unwrap_or_default()
    }
}

const PHY: &str = "sys/bus/iio/devices/iio:device1";
const POWERDOWN: &str = "out_altvoltage1_TX_LO_powerdown";

/// With two transmitters, as some boards have.
fn switch_on(root: &Path) {
    for n in 0..2 {
        put(
            root,
            &format!("{PHY}/out_voltage{n}_hardwaregain"),
            "-10.000000 dB\n",
        );
    }
    put(root, &format!("{PHY}/{POWERDOWN}"), "0\n");
}

fn uptime(now: u64) -> String {
    format!("{}.{:02} 99999.99\n", now / 100, now % 100)
}

fn interrupts(transfers: u32) -> String {
    format!(
        "           CPU0\n 28:  9376  GIC-0  89 Level  7c400000.dma-controller\n \
         29:  {transfers}  GIC-0  88 Level  7c420000.dma-controller\n"
    )
}

fn put(root: &Path, file: &str, text: &str) {
    fs::write(root.join(file), text).unwrap();
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.script.kill();
        let _ = self.script.wait();
    }
}

#[test]
fn stops_a_transmitter_without_samples() {
    // As after a boot, then again after a transmission whose sender dies.
    let mut fake = Fake::new("starved");
    assert!((50..80).contains(&fake.starve()));
    switch_on(&fake.root);
    for _ in 0..100 {
        fake.pass(20, true);
        assert!(!fake.is_off());
    }
    assert!((50..80).contains(&fake.starve()));
    assert_eq!(fake.log().matches("no samples").count(), 2);
}

#[test]
fn a_transmission_right_after_a_stop_gets_the_full_time_to_start() {
    let mut fake = Fake::new("again");
    fake.starve();
    switch_on(&fake.root);
    // It is first seen after one nap.
    assert!((70..100).contains(&fake.starve()));
}

/// The hotspot does that after each transmission. A line in the log for each would
/// hide the ones that matter.
#[test]
fn a_proof_leaves_no_line_in_the_log() {
    let mut fake = Fake::new("proof");
    fake.starve();
    let lines = |fake: &Fake| fake.log().lines().count();
    assert_eq!(lines(&fake), 1);
    // One transmitter is left with power, then none.
    for (left, more) in [(Some(0), 1), (Some(1), 1), (None, 0)] {
        let before = lines(&fake);
        for n in 0..2 {
            let db = if left == Some(n) { "-30" } else { "-89.75" };
            let gain = format!("{PHY}/out_voltage{n}_hardwaregain");
            put(&fake.root, &gain, &format!("{db}0000 dB\n"));
        }
        put(&fake.root, &format!("{PHY}/{POWERDOWN}"), "0\n");
        assert!((50..100).contains(&fake.starve()));
        assert_eq!(lines(&fake), before + more, "{left:?}");
    }
}

/// The hotspot stops after 180 s, and is not to be cut short.
#[test]
fn stops_a_transmission_that_is_too_long() {
    let mut fake = Fake::new("long");
    for limit in ["the first", "the next"] {
        fake.pass(18_000, true);
        fake.pass(480, true);
        assert!(!fake.is_off(), "{limit}: off before 185 s");
        fake.pass(20, true);
        assert!(fake.is_off(), "{limit}: on after 185 s");
        switch_on(&fake.root);
        fake.pass(20, true);
    }
    assert_eq!(fake.log().matches("on for too long").count(), 2);
}

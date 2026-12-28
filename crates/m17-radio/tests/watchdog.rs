//! Runs the Pluto's transmit watchdog against an imitation of its files.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread::sleep,
    time::{Duration, Instant},
};

struct Fake {
    root: PathBuf,
    script: Child,
    transfers: u32,
}

impl Fake {
    fn new(name: &str, limit_cs: u32) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        for (n, device) in ["xadc", "ad9361-phy"].iter().enumerate() {
            let dir = root.join(format!("sys/bus/iio/devices/iio:device{n}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("name"), format!("{device}\n")).unwrap();
        }
        fs::create_dir_all(root.join("proc")).unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../device/tx-watchdog.sh");
        let mut fake = Fake {
            script: Command::new("true").spawn().unwrap(),
            root,
            transfers: 0,
        };
        fake.switch_on();
        fake.transfer();
        fake.script.wait().unwrap();
        fake.script = Command::new("sh")
            .arg(script)
            .arg(&fake.root)
            .env("LIMIT_CS", limit_cs.to_string())
            .spawn()
            .unwrap();
        fake
    }

    fn phy(&self, file: &str) -> PathBuf {
        self.root.join("sys/bus/iio/devices/iio:device1").join(file)
    }

    /// Replaced in one go, as the script may be reading.
    fn put(&self, path: PathBuf, text: &str) {
        let new = self.root.join("new");
        fs::write(&new, text).unwrap();
        fs::rename(new, path).unwrap();
    }

    fn switch_on(&self) {
        self.put(self.phy("out_voltage0_hardwaregain"), "-10.000000 dB\n");
        self.put(self.phy("out_altvoltage1_TX_LO_powerdown"), "0\n");
    }

    fn is_off(&self) -> bool {
        let read = |f| fs::read_to_string(self.phy(f)).unwrap();
        read("out_altvoltage1_TX_LO_powerdown").trim() == "1"
            && read("out_voltage0_hardwaregain").trim() == "-89.75"
    }

    fn transfer(&mut self) {
        self.transfers += 1;
        let text = format!(
            "           CPU0\n 28:  9376  GIC-0  89 Level  7c400000.dma-controller\n \
             29:  {}  GIC-0  88 Level  7c420000.dma-controller\n",
            self.transfers
        );
        self.put(self.root.join("proc/interrupts"), &text);
    }

    /// How long it stays on, with or without samples flowing.
    fn on_for(&mut self, flowing: bool, at_most: Duration) -> Option<Duration> {
        let start = Instant::now();
        while start.elapsed() < at_most {
            if self.is_off() {
                return Some(start.elapsed());
            }
            if flowing {
                self.transfer();
            }
            sleep(Duration::from_millis(20));
        }
        None
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.script.kill();
        let _ = self.script.wait();
    }
}

const LONG: Duration = Duration::from_secs(10);

#[test]
fn stops_a_transmitter_without_samples() {
    // As after a boot, then again after a transmission whose sender dies.
    let mut fake = Fake::new("starved", 18_500);
    assert!(fake.on_for(false, LONG).is_some());
    fake.switch_on();
    assert_eq!(fake.on_for(true, Duration::from_secs(2)), None);
    let left = fake.on_for(false, LONG).unwrap();
    assert!(left > Duration::from_millis(300), "{left:?}");
}

#[test]
fn a_transmission_right_after_a_stop_gets_the_full_time_to_start() {
    let mut fake = Fake::new("again", 18_500);
    assert!(fake.on_for(false, LONG).is_some());
    fake.switch_on();
    let left = fake.on_for(false, LONG).unwrap();
    assert!(left > Duration::from_millis(400), "{left:?}");
}

#[test]
fn stops_a_transmission_that_is_too_long() {
    let mut fake = Fake::new("long", 150);
    let on = fake.on_for(true, LONG).unwrap();
    assert!(on > Duration::from_millis(1400), "{on:?}");
}

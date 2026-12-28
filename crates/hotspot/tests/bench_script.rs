//! Runs device/bench/limits.sh and pull.sh, which transmit, with imitations of the
//! board and of all programs. Whatever ends them, the transmitter has to be off
//! afterwards.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// Runs the command here, with the board's folders below $BOARD.
const SSH: &str = "#!/bin/sh
echo called >>\"$BOARD/calls\"
exec sh -c \"$(printf %s \"$2\" | sed \"s#/tmp/bench#$BOARD/bench#g
    s#/sys/#$BOARD/sys/#g; s#/mnt/jffs2#$BOARD/store#g\")\"
";
/// Transmits, and does not switch anything off when it is told to end.
const HOTSPOT: &str = "#!/bin/sh
cat \"$1\" >\"$BOARD/config\"
echo $$ >\"$BOARD/pid\"
echo 0 >\"$BOARD/sys/bus/iio/devices/iio:device0/out_altvoltage1_TX_LO_powerdown\"
echo -40 >\"$BOARD/sys/bus/iio/devices/iio:device0/out_voltage0_hardwaregain\"
echo linked to it
while :; do sleep 0.1; done
";
/// Takes a while to start, as the real one does.
const INSTALLED: &str = "[ $1 = status ] || echo \"$@\" >>\"${0%/*}/orders\"
[ $1 != start ] || sleep 1
";
const IDLE: &str = "#!/bin/sh\nexec sleep 20\n";

struct Board(PathBuf);

impl Board {
    fn new(name: &str) -> Self {
        let board = Board(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name));
        let _ = fs::remove_dir_all(&board.0);
        board.put("sys/bus/iio/devices/iio:device0/name", "ad9361-phy\n");
        board.put(LO, "1\n");
        board.put(GAIN, "-89.75\n");
        board.put("store/hotspot.sh", INSTALLED);
        board.put("ssh", SSH);
        let armv7 = "target/armv7-unknown-linux-gnueabihf/release";
        board.put(&format!("{armv7}/hotspot"), HOTSPOT);
        board.put("target/release/hotspot", HOTSPOT);
        for idle in [
            &format!("{armv7}/m17-tunnel"),
            "target/release/m17-tunnel",
            "target/release/examples/link",
            "target/release/examples/reflector",
        ] {
            board.put(idle, IDLE);
        }
        let ok = Command::new("chmod")
            .args(["-R".as_ref(), "+x".as_ref(), board.0.as_os_str()])
            .status();
        assert!(ok.unwrap().success());
        board
    }

    fn put(&self, file: &str, text: &str) {
        let path = self.0.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn get(&self, file: &str) -> String {
        let text = fs::read_to_string(self.0.join(file)).unwrap_or_default();
        text.trim().into()
    }

    fn start(&self, script: &str, args: &[&str]) -> Child {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../device/bench");
        let mut command = Command::new("sh");
        command
            .arg(Path::new(folder).join(script))
            .args(args)
            .env("BOARD", &self.0);
        command.env("SSH", self.0.join("ssh"));
        command.env("CARGO_TARGET_DIR", self.0.join("target"));
        command.stdout(Stdio::null()).stderr(Stdio::null());
        command.spawn().unwrap()
    }
}

const LO: &str = "sys/bus/iio/devices/iio:device0/out_altvoltage1_TX_LO_powerdown";
const GAIN: &str = "sys/bus/iio/devices/iio:device0/out_voltage0_hardwaregain";

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(20), "not {what}");
        sleep(Duration::from_millis(20));
    }
}

#[test]
fn does_nothing_without_saying_what_is_on_the_port_and_who_transmits() {
    let board = Board::new("bench-refused");
    for args in [
        &[][..],
        &["antenna", "AB1CD"],
        &["AB1CD"],
        &["cable", "N0CALL"],
    ] {
        let status = board.start("limits.sh", args).wait().unwrap();
        assert_eq!(status.code(), Some(2), "{args:?}");
    }
    for args in [
        &["antenna", "AB1CD", "hand"][..],
        &["cable", "N0CALL", "hand"],
        &["cable", "AB1CD"],
    ] {
        let status = board.start("pull.sh", args).wait().unwrap();
        assert_eq!(status.code(), Some(2), "{args:?}");
    }
    assert_eq!(board.get("calls"), "");
}

#[test]
fn switches_off_whatever_ends_it() {
    // The second one cannot be caught: the board notices by itself.
    for signal in ["TERM", "KILL"] {
        let board = Board::new(&format!("bench-{signal}"));
        let mut script = board.start("limits.sh", &["cable", "AB1CD"]);
        wait_until("transmitting", || {
            board.get("bench/times").contains("overs")
        });
        assert_eq!((board.get(LO), board.get(GAIN)), ("0".into(), "-40".into()));
        assert!(board.get("config").contains("gain_db = -40.0"));

        let pid = script.id().to_string();
        let sent = Command::new("kill").arg("-s").arg(signal).arg(pid).status();
        assert!(sent.unwrap().success());
        assert!(!script.wait().unwrap().success());
        wait_until("finished", || !board.0.join("bench").exists());
        assert_eq!(
            (board.get(LO), board.get(GAIN)),
            ("1".into(), "-89.75".into())
        );
        let alive = Path::new("/proc").join(board.get("pid")).join("cmdline");
        let alive = fs::read_to_string(alive).unwrap_or_default();
        assert!(!alive.contains("hotspot"), "{alive}");
        // The installed one is back, once, and without --transmit.
        assert_eq!(board.get("store/orders"), "stop\nstart");
    }
}

#[test]
fn the_cable_test_switches_off_when_it_is_stopped() {
    let board = Board::new("bench-pull");
    let mut script = board.start("pull.sh", &["cable", "AB1CD", "hand"]);
    wait_until("transmitting", || board.get(GAIN) == "-40");
    assert!(board.get("config").contains("gain_db = -40.0"));

    let pid = script.id().to_string();
    let sent = Command::new("kill").arg(pid).status();
    assert!(sent.unwrap().success());
    assert!(!script.wait().unwrap().success());
    assert_eq!(
        (board.get(LO), board.get(GAIN)),
        ("1".into(), "-89.75".into())
    );
    assert!(!board.0.join("bench").exists());
    assert_eq!(board.get("store/orders"), "stop\nstart");
}

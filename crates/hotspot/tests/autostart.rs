//! Runs the Pluto's start-up script with an imitation of the hotspot.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread::sleep,
    time::{Duration, Instant},
};

const PROGRAM: &str = "#!/bin/sh
[ \"$2\" = --check ] && { grep -q good \"$1\"; exit; }
echo \"$@\" >>\"${0%/*}/starts\"
while :; do sleep 0.1; done
";

/// Keeps what the script itself says.
const LOGGER: &str = "#!/bin/sh
[ $# = 2 ] && exec cat >/dev/null
echo \"$3\" >>\"${0%/bin/logger}/said\"
";

struct Board {
    store: PathBuf,
    run: PathBuf,
}

impl Board {
    fn new(name: &str, config: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        let (store, run) = (root.join("store"), root.join("run"));
        fs::create_dir_all(&store).unwrap();
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("bin/logger"), LOGGER).unwrap();
        let ok = Command::new("chmod")
            .args(["+x".as_ref(), root.join("bin/logger").as_os_str()])
            .status();
        assert!(ok.unwrap().success());
        fs::write(store.join("hotspot"), PROGRAM).unwrap();
        let ok = Command::new("xz").arg(store.join("hotspot")).status();
        assert!(ok.expect("xz is needed").success());
        fs::write(store.join("hotspot.toml"), config).unwrap();
        Board { store, run }
    }

    fn script(&self, args: &[&str]) -> bool {
        let bin = self.store.with_file_name("bin");
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../device/hotspot.sh");
        let mut command = Command::new("sh");
        command.arg(script).args(args).env("PATH", path);
        command.env("STORE", &self.store).env("RUN", &self.run);
        command.env("PAUSE", "0.2").env("LONG_PAUSE", "1.5");
        command.status().unwrap().success()
    }

    fn starts(&self) -> Vec<String> {
        let text = fs::read_to_string(self.run.join("starts")).unwrap_or_default();
        text.lines().map(String::from).collect()
    }

    fn kill(&self) {
        let pid = fs::read_to_string(self.run.join("hotspot.pid")).unwrap();
        let killed = Command::new("kill").args(["-9", pid.trim()]).status();
        assert!(killed.unwrap().success());
    }

    fn said(&self) -> String {
        fs::read_to_string(self.store.with_file_name("said")).unwrap_or_default()
    }

    fn wait_for_starts(&self, n: usize) {
        let began = Instant::now();
        while self.starts().len() < n {
            assert!(began.elapsed() < Duration::from_secs(10), "not started");
            sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Board {
    fn drop(&mut self) {
        self.script(&["stop"]);
    }
}

#[test]
fn starts_once_and_again_after_a_crash_until_stopped() {
    let board = Board::new("autostart", "good");
    assert!(board.script(&["start"]));
    board.wait_for_starts(1);
    assert!(board.script(&["start"]));
    assert!(board.script(&["status"]));
    let tunnel = fs::read_link(board.run.join("m17-tunnel")).unwrap();
    assert_eq!(tunnel, Path::new("hotspot"));

    board.kill();
    board.wait_for_starts(2);
    assert_eq!(board.said(), "ended, starting it again in 0.2 s\n");

    assert!(board.script(&["stop"]));
    assert!(!board.script(&["status"]));
    sleep(Duration::from_millis(600));
    // Never more than the configuration: transmitting has to be asked for.
    let config = board.store.join("hotspot.toml");
    assert_eq!(board.starts(), vec![config.display().to_string(); 2]);
}

#[test]
fn passes_options_on() {
    let board = Board::new("options", "good");
    assert!(board.script(&["start", "--transmit"]));
    board.wait_for_starts(1);
    assert!(board.starts()[0].ends_with("hotspot.toml --transmit"));
}

/// It would begin to count its time on the air at zero.
#[test]
fn a_transmitter_rests_longer_after_a_crash() {
    let board = Board::new("rest", "good");
    assert!(board.script(&["start", "--transmit"]));
    board.wait_for_starts(1);
    let killed = Instant::now();
    board.kill();
    board.wait_for_starts(2);
    assert!(killed.elapsed() >= Duration::from_millis(1500));
    let said =
        "ended, starting it again in 1.5 s, as it does not know how long it was on the air\n";
    assert_eq!(board.said(), said);

    // It can be stopped meanwhile, and then does not come back.
    board.kill();
    assert!(board.script(&["stop"]));
    sleep(Duration::from_millis(2000));
    assert_eq!(board.starts().len(), 2);
}

#[test]
fn the_pauses_on_a_real_board() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../device/hotspot.sh");
    let script = fs::read_to_string(script).unwrap();
    assert!(
        script.contains("pause=${PAUSE:-10} ") && script.contains("pause=${LONG_PAUSE:-300}\n")
    );
}

#[test]
fn does_not_start_with_a_bad_configuration() {
    let board = Board::new("bad-config", "wrong");
    assert!(board.script(&["start"]));
    sleep(Duration::from_millis(800));
    assert!(!board.script(&["status"]));
    assert!(board.starts().is_empty());
}

/// Runs device/install-watchdog.sh with `store` in place of the Pluto's.
fn install_watchdog(root: &Path) -> bool {
    const SSH: &str = "#!/bin/sh
PATH=\"$ROOT/bin:$PATH\" exec sh -c \"$(printf %s \"$2\" | sed \"s#/mnt/jffs2#$ROOT/store#g\")\"
";
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::write(root.join("bin/ssh"), SSH).unwrap();
    fs::write(
        root.join("bin/reboot"),
        "#!/bin/sh\necho >>\"$ROOT/reboots\"\n",
    )
    .unwrap();
    let ok = Command::new("chmod")
        .args(["-R".as_ref(), "+x".as_ref(), root.join("bin").as_os_str()])
        .status();
    assert!(ok.unwrap().success());
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../device/install-watchdog.sh"
    );
    let mut command = Command::new("sh");
    command.arg(script).env("ROOT", root);
    let status = command.env("SSH", root.join("bin/ssh")).status();
    status.unwrap().success()
}

#[test]
fn installing_the_watchdog_leaves_the_rest_of_the_startup_alone() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("install-watchdog");
    let store = root.join("store");
    let script = format!("{}/tx-watchdog.sh", store.display());
    let old = format!("{script} </dev/null >/dev/null 2>&1 &\n");
    let new = format!("while :; do {script}; sleep 1; done </dev/null >/dev/null 2>&1 &\n");
    let first = "echo 'a \\ b' >  /tmp/c # not tx-watchdog.sh\n";
    let last = "sh /mnt/jffs2/hotspot.sh start --transmit";
    for (before, after) in [
        (None, new.clone()),
        (Some(old.clone()), new.clone()),
        (
            Some(format!("{first}{old}{last}\n")),
            format!("{first}{new}{last}\n"),
        ),
        (
            Some(format!("{first}{last}")),
            format!("{first}{last}\n{new}"),
        ),
        // Somebody's own way to start it.
        (
            Some(format!("sh {script} &\n")),
            format!("sh {script} &\n{new}"),
        ),
    ] {
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&store).unwrap();
        let autorun = store.join("autorun.sh");
        if let Some(before) = &before {
            fs::write(&autorun, before).unwrap();
        }
        for reboots in 1..=2 {
            assert!(install_watchdog(&root));
            assert_eq!(fs::read_to_string(&autorun).unwrap(), after);
            let count = fs::read_to_string(root.join("reboots")).unwrap();
            assert_eq!(count.lines().count(), reboots);
        }
        let installed = fs::read(&script).unwrap();
        let original = concat!(env!("CARGO_MANIFEST_DIR"), "/../../device/tx-watchdog.sh");
        assert_eq!(installed, fs::read(original).unwrap());
        assert_eq!(fs::read_dir(&store).unwrap().count(), 2);
    }

    // It comes back after it has ended. The second time, it ends the loop.
    let starts = root.join("starts");
    let text = format!(
        "#!/bin/sh\necho >>{0}\n[ $(wc -l <{0}) = 1 ] || kill $PPID\n",
        starts.display()
    );
    fs::write(&script, text).unwrap();
    let autorun = store.join("autorun.sh");
    fs::write(&autorun, &new).unwrap();
    let ran = Command::new("sh").arg(&autorun).status();
    assert!(ran.unwrap().success());
    let began = Instant::now();
    while fs::read_to_string(&starts)
        .unwrap_or_default()
        .lines()
        .count()
        < 2
    {
        assert!(began.elapsed() < Duration::from_secs(10), "not restarted");
        sleep(Duration::from_millis(20));
    }
}

#[test]
fn installing_says_how_to_build_what_is_missing() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("install");
    let _ = fs::remove_dir_all(&root);
    // A copy, so that nothing built in the source tree counts.
    let script = root.join("device/install-hotspot.sh");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    let original = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../device/install-hotspot.sh"
    );
    fs::copy(original, &script).unwrap();
    let config = root.join("hotspot.toml");
    fs::write(&config, "uri = \"local:\"\n").unwrap();
    let built = root.join("target/armv7-unknown-linux-gnueabihf/release");
    fs::create_dir_all(&built).unwrap();
    let output = Command::new("sh")
        .arg(&script)
        .arg(&config)
        .env("SSH", "false")
        .output()
        .unwrap();
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success());
    assert!(
        said.contains("/hotspot is missing. Build it first: ci/check.sh"),
        "{said}"
    );
}

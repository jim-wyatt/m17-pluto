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
        fs::write(root.join("bin/logger"), "#!/bin/sh\nexec cat >/dev/null\n").unwrap();
        let ok = Command::new("chmod")
            .args(["+x".as_ref(), root.join("bin/logger").as_os_str()])
            .status();
        assert!(ok.unwrap().success());
        for name in ["hotspot", "m17-tunnel"] {
            fs::write(store.join(name), PROGRAM).unwrap();
            let ok = Command::new("xz").arg(store.join(name)).status();
            assert!(ok.expect("xz is needed").success());
        }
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
        command.env("PAUSE", "0.2").status().unwrap().success()
    }

    fn starts(&self) -> Vec<String> {
        let text = fs::read_to_string(self.run.join("starts")).unwrap_or_default();
        text.lines().map(String::from).collect()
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
    assert!(board.run.join("m17-tunnel").exists());

    let pid = fs::read_to_string(board.run.join("hotspot.pid")).unwrap();
    let killed = Command::new("kill").args(["-9", pid.trim()]).status();
    assert!(killed.unwrap().success());
    board.wait_for_starts(2);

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

#[test]
fn does_not_start_with_a_bad_configuration() {
    let board = Board::new("bad-config", "wrong");
    assert!(board.script(&["start"]));
    sleep(Duration::from_millis(800));
    assert!(!board.script(&["status"]));
    assert!(board.starts().is_empty());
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
    for (present, missing) in [(None, "hotspot"), (Some("hotspot"), "m17-tunnel")] {
        if let Some(present) = present {
            fs::write(built.join(present), PROGRAM).unwrap();
        }
        let output = Command::new("sh")
            .arg(&script)
            .arg(&config)
            .env("SSH", "false")
            .output()
            .unwrap();
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(!output.status.success());
        assert!(
            said.contains(&format!(
                "/{missing} is missing. Build it first: ci/check.sh"
            )),
            "{said}"
        );
    }
}

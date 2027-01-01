//! Runs the start scripts for a system without systemd (`device/init.d`) with imitations of
//! the programs.

use std::{
    fs,
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

/// Writes down when it starts and ends. It takes a while to switch the transmitter off, and
/// with a file `deaf` it does not listen at all. With a file `cut` it ends at once, and only once. After a minute it ends, in case the scripts
/// are broken and lose it.
const PROGRAM: &str = "#!/bin/sh
root=${0%/usr/bin/*}
name=${0##*/}
say() { echo \"$name $*\" >>\"$root/story\"; }
case $* in
*--check)
    echo \"$*\" >>\"$root/checked\"
    case $(cat \"$1\") in
    good) echo 'transmitter: off, it needs enabled = true under [transmit]' ;;
    'good, enabled') echo 'transmitter: off, add --transmit to switch it on' ;;
    'good, but strange') echo 'something new' ;;
    *) echo 'the settings are wrong'; exit 1 ;;
    esac
    exit ;;
--reset) say reset; exit ;;
esac
trap 'sleep 0.2; say off; exit' TERM
[ ! -e \"$root/deaf\" ] || trap '' TERM
say start \"$@\"
[ ! -e \"$root/cut\" ] || { rm \"$root/cut\"; exit 75; }
echo 'hello from the program'
n=0
while [ $n -lt 1200 ]; do sleep 0.05; n=$((n + 1)); done
";

const HOTSPOT: &str = "S90hotspot";
const WATCHDOG: &str = "S20sx1255-watchdog";

struct System {
    root: PathBuf,
    /// What the scripts take for a second.
    tick: &'static str,
    _syslog: UnixListener,
}

impl System {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        let folders = [
            "etc/init.d",
            "etc/m17",
            "usr/bin",
            "usr/lib/m17",
            "run",
            "dev",
            "proc/asound/SX1255",
        ];
        for folder in folders {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        // The path to a socket has to be short.
        let here = fs::File::open(root.join("dev")).unwrap();
        let fd = std::os::fd::AsRawFd::as_raw_fd(&here);
        let syslog = UnixListener::bind(format!("/proc/self/fd/{fd}/log")).unwrap();
        let system = System {
            root,
            tick: "0.1",
            _syslog: syslog,
        };
        let device = concat!(env!("CARGO_MANIFEST_DIR"), "/../../device/init.d");
        let read = |name: &str| fs::read_to_string(format!("{device}/{name}.sh")).unwrap();
        for script in [HOTSPOT, WATCHDOG] {
            system.program(&format!("etc/init.d/{script}"), &read(script));
        }
        system.program("usr/lib/m17/keep.sh", &read("keep"));
        system.program("usr/bin/hotspot", PROGRAM);
        system.program("usr/bin/sx1255-watchdog", PROGRAM);
        let root = system.root.display();
        system.program(
            "usr/bin/logger",
            &format!("#!/bin/sh\nexec cat >>'{root}/log'\n"),
        );
        system.program(
            "usr/bin/chrt",
            &format!("#!/bin/sh\necho \"chrt $*\" >>'{root}/priority'\n"),
        );
        fs::write(system.root.join("etc/m17/hotspot.toml"), "good").unwrap();
        fs::write(system.root.join("dev/spidev0.0"), "").unwrap();
        system
    }

    fn program(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn sh(&self, args: &[&str]) -> Output {
        let bin = self.root.join("usr/bin");
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let mut command = Command::new("sh");
        command
            .args(args)
            .env("PATH", path)
            .env("M17_TICK", self.tick);
        command.env("M17_ROOT", &self.root).output().unwrap()
    }

    fn script(&self, script: &str, word: &str) -> bool {
        let path = self.root.join("etc/init.d").join(script);
        let output = self.sh(&[path.to_str().unwrap(), word]);
        output.status.success()
    }

    /// Changes a line of the hotspot's script, as a person would.
    fn edit(&self, from: &str, to: &str) {
        let path = format!("etc/init.d/{HOTSPOT}");
        let text = self.read(&path);
        assert_eq!(text.matches(from).count(), 1, "{from}");
        self.program(&path, &text.replace(from, to));
    }

    fn settings(&self, text: &str) {
        fs::write(self.root.join("etc/m17/hotspot.toml"), text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap_or_default()
    }

    /// What the programs did, without where the settings are.
    fn story(&self) -> Vec<String> {
        let settings = format!(" {}/etc/m17/hotspot.toml", self.root.display());
        let story = self.read("story").replace(&settings, " SETTINGS");
        story.lines().map(String::from).collect()
    }

    fn wait(&self, what: &str, path: &str, times: usize) {
        let began = Instant::now();
        while self.read(path).matches(what).count() < times {
            assert!(began.elapsed() < Duration::from_secs(20), "no {what}");
            sleep(Duration::from_millis(10));
        }
    }

    fn kill(&self, file: &str) -> String {
        let pid = self.read(&format!("run/{file}.pid")).trim().to_owned();
        let killed = Command::new("kill").args(["-9", &pid]).status();
        assert!(killed.unwrap().success());
        pid
    }
}

impl Drop for System {
    fn drop(&mut self) {
        self.script(HOTSPOT, "stop");
        self.script(WATCHDOG, "stop");
    }
}

/// A program that is not one of ours, for as long as this is there.
struct Other(Child);

impl Other {
    fn new(name: &str) -> Self {
        let mut command = Command::new("sh");
        command.args(["-c", "while :; do sleep 0.1; done", name]);
        Other(command.stdout(Stdio::null()).spawn().unwrap())
    }

    fn id(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_hotspot_runs_once_and_again_after_a_crash_until_it_is_stopped() {
    let system = System::new("init-hotspot");
    assert!(!system.script(HOTSPOT, "status"));
    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 1);
    assert!(system.script(HOTSPOT, "start"));
    assert!(system.script(HOTSPOT, "status"));
    system.kill("hotspot");
    system.wait("start", "story", 2);
    assert!(system.script(HOTSPOT, "restart"));
    system.wait("start", "story", 3);
    assert!(system.script(HOTSPOT, "stop"));
    assert!(!system.script(HOTSPOT, "status"));

    // It has switched off before `stop` ends. And never more than the settings: transmitting
    // has to be asked for.
    let (start, off) = ("hotspot start SETTINGS", "hotspot off");
    let story = [start, start, off, start, off];
    assert_eq!(system.story(), story);
    sleep(Duration::from_millis(1500));
    assert_eq!(system.story(), story);
    assert_eq!(fs::read_dir(system.root.join("run")).unwrap().count(), 0);
    let log = system.read("log");
    assert_eq!(log.matches("hello from the program").count(), 3, "{log}");
    assert_eq!(log.matches("ended, starting it again").count(), 1, "{log}");
}

#[test]
fn there_are_never_two_of_them() {
    let system = System::new("init-two");
    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 1);
    system.kill("hotspot.keeper");
    assert!(system.script(HOTSPOT, "status"));
    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 2);
    let start = "hotspot start SETTINGS";
    assert_eq!(system.story(), [start, "hotspot off", start]);
}

#[test]
fn a_number_that_another_program_has_now_is_not_stopped() {
    let system = System::new("init-number");
    let mut other = Other::new("another");
    for file in ["run/hotspot.pid", "run/hotspot.keeper.pid"] {
        fs::write(system.root.join(file), format!("{}\n", other.id())).unwrap();
    }
    assert!(!system.script(HOTSPOT, "status"));
    assert!(system.script(HOTSPOT, "stop"));
    assert!(other.0.try_wait().unwrap().is_none());
}

#[test]
fn the_hotspot_waits_for_the_board_but_not_for_ever() {
    let system = System::new("init-waits");
    let chip = system.root.join("dev/spidev0.0");
    fs::remove_file(&chip).unwrap();
    assert!(system.script(HOTSPOT, "start"));
    sleep(Duration::from_millis(400));
    assert!(system.story().is_empty());
    assert!(!system.script(HOTSPOT, "status"));
    fs::write(&chip, "").unwrap();
    system.wait("start", "story", 1);
    assert_eq!(system.read("log").matches("there is no").count(), 0);
    assert!(system.script(HOTSPOT, "stop"));

    fs::remove_dir(system.root.join("proc/asound/SX1255")).unwrap();
    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 2);
    system.wait("there is no /proc/asound/SX1255 yet", "log", 1);
}

#[test]
fn it_can_be_stopped_while_it_waits() {
    let system = System::new("init-stop-waiting");
    fs::remove_file(system.root.join("dev/spidev0.0")).unwrap();
    assert!(system.script(HOTSPOT, "start"));
    assert!(system.script(HOTSPOT, "stop"));
    sleep(Duration::from_secs(4));
    assert!(system.story().is_empty());

    // In the pause after an end, too.
    fs::write(system.root.join("dev/spidev0.0"), "").unwrap();
    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 1);
    system.kill("hotspot");
    system.wait("ended", "log", 1);
    assert!(system.script(HOTSPOT, "stop"));
    sleep(Duration::from_millis(1500));
    assert_eq!(system.story().len(), 1);
}

/// A new run does not know how long the last one was on the air. Any 15 minutes with both in them
/// have all of the pause in them, so at most 10 remain.
#[test]
fn a_hotspot_that_may_transmit_stays_off_for_5_minutes_after_a_crash() {
    let mut system = System::new("init-transmit");
    system.edit("\noptions=\n", "\noptions='--transmit --loud'\n");
    system.settings("good, enabled");
    let start = "hotspot start SETTINGS --transmit --loud";
    system.tick = "0.5";
    let why = "starting it again in 300 s, as it does not know how long it was on the air";

    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 1);
    system.kill("hotspot");
    system.wait(why, "log", 1);
    // Longer than the usual pause of 10.
    sleep(Duration::from_secs(6));
    assert_eq!(system.story(), [start]);
    let began = Instant::now();
    assert!(system.script(HOTSPOT, "stop"));
    // By itself, and not because it is killed after 13.
    assert!(began.elapsed() < Duration::from_secs(4));

    system.tick = "0.02";
    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 2);
    system.kill("hotspot");
    let began = Instant::now();
    system.wait("start", "story", 3);
    assert!(began.elapsed() >= Duration::from_secs(6));
    assert_eq!(system.story(), [start; 3]);
    let checked = system.read("checked");
    assert!(
        checked
            .lines()
            .all(|l| l.ends_with("--transmit --loud --check")),
        "{checked}"
    );
}

/// The script does not ask for the reason of an end. Where a person switches the supply off and on,
/// that happens before every start, and the pause stays.
#[test]
fn a_hotspot_without_a_supply_is_started_again_with_one() {
    let mut system = System::new("init-supply");
    system.tick = "0.1";
    fs::write(system.root.join("cut"), "").unwrap();
    system.edit(
        "launch() { exec ",
        "launch() { echo supply >>\"$root/story\"; sleep 0.2; exec ",
    );
    let (supply, start) = ("supply", "hotspot start SETTINGS");
    let began = Instant::now();
    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 2);
    assert!(began.elapsed() >= Duration::from_secs(1));
    assert_eq!(system.story(), [supply, start, supply, start]);
    assert!(system.script(HOTSPOT, "stop"));
    assert!(
        system
            .read("log")
            .contains("ended, starting it again in 10 s")
    );
}

/// It is the hotspot that says so, and what is not understood counts as yes.
#[test]
fn whether_it_may_transmit_does_not_depend_on_where_that_was_written() {
    let paused = |system: &System, seconds: u32, times| {
        system.wait("start", "story", times);
        system.kill("hotspot");
        system.wait("starting it again in", "log", times);
        let log = system.read("log");
        let last = log.lines().rfind(|l| l.contains("starting it again in"));
        let last = last.unwrap();
        assert!(last.contains(&format!(" in {seconds} s")), "{last}");
    };
    for (n, settings) in ["good, enabled", "good, but strange"]
        .into_iter()
        .enumerate()
    {
        let system = System::new(&format!("init-anywhere-{n}"));
        system.settings(settings);
        system.edit("$options; }", "$options --transmit; }");
        assert!(system.script(HOTSPOT, "start"));
        paused(&system, 300, 1);
        assert!(system.story()[0].ends_with("--transmit"));
    }
    // The settings may change while it runs.
    let system = System::new("init-anywhere");
    assert!(system.script(HOTSPOT, "start"));
    system.wait("start", "story", 1);
    paused(&system, 10, 1);
    system.settings("good, enabled");
    paused(&system, 300, 2);
}

/// The words that the script looks for are those of the program.
#[test]
fn the_script_understands_the_real_hotspot() {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../device/init.d/S90hotspot.sh"
    );
    let script = fs::read_to_string(script).unwrap();
    let (words, _) = script.split_once("\"*) pause=10 ").unwrap();
    let (_, words) = words.rsplit_once("*\"").unwrap();
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("init-real.toml");
    for enabled in [false, true] {
        let text = format!(
            "callsign = \"N0CALL\"\n[radio]\nuri = \"sx1255:\"\nfrequency_mhz = 441.150\n\
             [transmit]\nenabled = {enabled}\n"
        );
        fs::write(&file, text).unwrap();
        for options in [&["--check"][..], &["--transmit", "--check"]] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_hotspot"));
            let output = command.arg(&file).args(options).output().unwrap();
            let said = String::from_utf8(output.stdout).unwrap();
            // With --transmit it refuses settings that do not allow it.
            assert_eq!(output.status.success(), enabled || options.len() == 1);
            assert_eq!(said.contains(words), !enabled && options.len() == 1);
        }
    }
}

#[test]
fn starts_at_the_same_moment_make_one_keeper() {
    let system = System::new("init-same-moment");
    let gone = Other::new("hotspot").id().to_string();
    for round in 1..=5 {
        // What a start that was killed has left is for only one of them to take.
        std::os::unix::fs::symlink(&gone, system.root.join("run/hotspot.lock")).unwrap();
        std::thread::scope(|scope| {
            let starts = [0; 6].map(|_| scope.spawn(|| system.script(HOTSPOT, "start")));
            for start in starts {
                assert!(start.join().unwrap());
            }
        });
        system.wait("start", "story", round);
        sleep(Duration::from_millis(300));
        assert_eq!(system.read("story").matches("start").count(), round);
        assert!(!system.script(HOTSPOT, "keep"));
        assert!(system.script(HOTSPOT, "stop"));
        assert_eq!(system.read("story").matches("off").count(), round);
    }
    assert_eq!(fs::read_dir(system.root.join("run")).unwrap().count(), 0);
}

/// Between a look at the lock and taking its place, somebody else can have been faster.
#[test]
fn a_new_lock_is_left_alone() {
    let system = System::new("init-new-lock");
    let lock = system.root.join("run/hotspot.lock");
    let gone = Other::new("hotspot").id();
    let busy = Other::new("hotspot");
    let ln = format!(
        "#!/bin/sh\nfor last; do :; done\n\
         case $last in *.lock.{gone}) /bin/ln -sfn {} '{}'; echo >'{}' ;; esac\n\
         exec /bin/ln \"$@\"\n",
        busy.id(),
        lock.display(),
        system.root.join("faster").display(),
    );
    system.program("usr/bin/ln", &ln);
    std::os::unix::fs::symlink(gone.to_string(), &lock).unwrap();
    let began = Instant::now();
    assert!(system.script(HOTSPOT, "start"));
    // It waits for the new one as for any other.
    assert!(began.elapsed() > Duration::from_secs(5));
    assert!(system.root.join("faster").exists());
    let left = fs::read_dir(system.root.join("run")).unwrap();
    let left = left.map(|f| f.unwrap().file_name().into_string().unwrap());
    assert!(!left.collect::<String>().contains("lock"));
}

/// What a start that was killed has left does not count, but one that goes on does.
#[test]
fn a_lock_does_not_block_for_ever() {
    let system = System::new("init-lock");
    let lock = system.root.join("run/hotspot.lock");
    let dead = Other::new("hotspot").id();
    let (unknown, busy) = (Other::new("another"), Other::new("hotspot"));
    let cases = [(dead, 0..5), (unknown.id(), 0..5), (busy.id(), 5..30)];
    for (round, (owner, seconds)) in cases.into_iter().enumerate() {
        std::os::unix::fs::symlink(owner.to_string(), &lock).unwrap();
        let began = Instant::now();
        assert!(system.script(HOTSPOT, "start"));
        assert!(seconds.contains(&began.elapsed().as_secs()), "{round}");
        system.wait("start", "story", round + 1);
        assert!(!lock.is_symlink());
        assert!(system.script(HOTSPOT, "stop"));
    }
}

#[test]
fn the_hotspot_is_not_started_with_bad_settings() {
    let system = System::new("init-settings");
    fs::write(system.root.join("etc/m17/hotspot.toml"), "bad").unwrap();
    system.script(HOTSPOT, "start");
    let why = "hotspot: not started: the settings are wrong";
    system.wait(why, "log", 1);
    sleep(Duration::from_millis(1500));
    assert!(system.story().is_empty());
    assert!(!system.script(HOTSPOT, "status"));
}

#[test]
fn the_chip_is_reset_whenever_the_watchdog_has_ended() {
    let system = System::new("init-watchdog");
    assert!(system.script(WATCHDOG, "start"));
    system.wait("start", "story", 1);
    let pid = system.kill("sx1255-watchdog");
    system.wait("start", "story", 2);
    system.wait(&format!("chrt -r -p 30 {pid}\n"), "priority", 1);
    system.wait("chrt", "priority", 2);
    assert!(system.script(WATCHDOG, "stop"));
    let (start, reset) = ("sx1255-watchdog start", "sx1255-watchdog reset");
    let off = "sx1255-watchdog off";
    assert_eq!(system.story(), [start, reset, start, off, reset]);

    // Without the right to run ahead of others, it runs all the same.
    system.program("usr/bin/chrt", "#!/bin/sh\nexit 1\n");
    assert!(system.script(WATCHDOG, "start"));
    system.wait("start", "story", 3);
    system.wait("runs, but not ahead", "log", 1);
    // Without its keeper, `stop` sees to the reset.
    system.kill("sx1255-watchdog.keeper");
    assert!(system.script(WATCHDOG, "stop"));
    assert_eq!(system.story()[5..], [start, off, reset]);

    // Also if both were killed. After that there is nothing left to do.
    assert!(system.script(WATCHDOG, "start"));
    system.wait("start", "story", 4);
    system.kill("sx1255-watchdog.keeper");
    system.kill("sx1255-watchdog");
    assert!(system.script(WATCHDOG, "stop"));
    assert!(system.script(WATCHDOG, "stop"));
    assert_eq!(system.story()[8..], [start, reset]);
}

#[test]
fn a_program_that_does_not_listen_is_ended_all_the_same() {
    let system = System::new("init-deaf");
    fs::write(system.root.join("deaf"), "").unwrap();
    assert!(system.script(WATCHDOG, "start"));
    system.wait("start", "story", 1);
    // Somebody else takes the lock meanwhile, and keeps it.
    let lock = system.root.join("run/sx1255-watchdog.lock");
    let new = lock.with_extension("new");
    std::os::unix::fs::symlink("another", &new).unwrap();
    std::thread::scope(|scope| {
        let stop = scope.spawn(|| system.script(WATCHDOG, "stop"));
        while !lock.is_symlink() {
            sleep(Duration::from_millis(10));
        }
        fs::rename(&new, &lock).unwrap();
        assert!(stop.join().unwrap());
    });
    assert_eq!(fs::read_link(&lock).unwrap(), Path::new("another"));
    assert!(!system.script(WATCHDOG, "status"));
    let story = ["sx1255-watchdog start", "sx1255-watchdog reset"];
    assert_eq!(system.story(), story);
}

#[test]
fn without_syslog_the_console_gets_the_lines() {
    let system = System::new("init-console");
    fs::remove_file(system.root.join("dev/log")).unwrap();
    fs::write(system.root.join("dev/console"), "").unwrap();
    assert!(system.script(HOTSPOT, "start"));
    system.wait("hello from the program", "dev/console", 1);
    assert_eq!(system.read("log"), "");
}

/// BusyBox's rcS reads such a script instead of running it. Then `$0` is rcS itself, which
/// must not be started again as the keeper.
#[test]
fn a_script_that_is_installed_with_sh_in_its_name_refuses() {
    let system = System::new("init-name");
    for script in [HOTSPOT, WATCHDOG] {
        let path = system.root.join("etc/init.d").join(script);
        let line = format!("set start; . {}", path.display());
        let output = system.sh(&["-c", &line, "/etc/init.d/rcS"]);
        assert_eq!(output.status.code(), Some(2));
        let why = String::from_utf8(output.stderr).unwrap();
        assert!(why.contains("must not have .sh"), "{why}");
    }
    assert!(system.story().is_empty());
}

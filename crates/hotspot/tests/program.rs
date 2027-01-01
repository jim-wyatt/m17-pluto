//! The program itself: its options, and what it says at the start.

use nix::{
    fcntl::OFlag,
    pty::{grantpt, posix_openpt, ptsname_r, unlockpt},
};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream, UdpSocket},
    os::unix::{fs::symlink, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const RECORDING: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../m17-radio/tests/data/jancona_voice_125k.cs16"
);

/// Whether it succeeded, what it said, and its complaints.
fn hotspot(args: &[&str]) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_hotspot"))
        .args(args)
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (
        output.status.success(),
        text(output.stdout),
        text(output.stderr),
    )
}

/// Each test needs a name of its own.
fn config(name: &str, text: &str) -> String {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.toml"));
    fs::write(&path, text).unwrap();
    path.to_str().unwrap().into()
}

#[test]
fn help_and_version() {
    for args in [&["--help"][..], &["-h"], &["any.toml", "--help"]] {
        let (ok, said, _) = hotspot(args);
        assert!(ok);
        for option in ["--check", "--iq", "--transmit", "--tx-iq", "--version"] {
            assert!(said.contains(&format!("\n  {option} ")), "{option}: {said}");
        }
        assert!(said.contains("It is 75 if"), "{said}");
    }
    let version = format!("hotspot {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(hotspot(&["--version"]), (true, version, String::new()));
}

/// On a Pluto, `m17-tunnel` is a link to the hotspot.
#[test]
fn is_the_boards_end_of_the_tunnel_under_that_name() {
    let link = Path::new(env!("CARGO_TARGET_TMPDIR")).join("m17-tunnel");
    let _ = fs::remove_file(&link);
    symlink(env!("CARGO_BIN_EXE_hotspot"), &link).unwrap();

    let radio = UdpSocket::bind("127.0.0.1:0").unwrap();
    let limit = Some(Duration::from_secs(10));
    radio.set_read_timeout(limit).unwrap();
    let free = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let mut tunnel = Command::new(&link)
        .args(["--board", &port.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut input, mut output) = (tunnel.stdin.take().unwrap(), tunnel.stdout.take().unwrap());
    let mut greeting = [0; 13];
    output.read_exact(&mut greeting).unwrap();
    assert_eq!(&greeting, b"M17 tunnel 1\n");
    input.write_all(&greeting).unwrap();

    // Each goes behind its length.
    radio.send_to(b"CONN", ("127.0.0.1", port)).unwrap();
    let mut message = [0; 6];
    output.read_exact(&mut message).unwrap();
    assert_eq!(&message, b"\x00\x04CONN");
    input.write_all(b"\x00\x04ACKN").unwrap();
    let mut answer = [0; 9];
    let (n, from) = radio.recv_from(&mut answer).unwrap();
    assert_eq!((&answer[..n], from.port()), (&b"ACKN"[..], port));

    // It goes when the other end does.
    drop(input);
    assert!(!tunnel.wait().unwrap().success());
}

/// Whatever the arguments, that name never starts a hotspot.
#[test]
fn under_the_tunnels_name_it_is_no_hotspot() {
    let config = config("no-hotspot", "callsign = \"N0CALL\"\n");
    for name in ["m17-tunnel", "/tmp/hotspot.run/m17-tunnel"] {
        for args in [
            &[][..],
            &["--help"],
            &[&config, "--transmit"],
            &["--board", "x"],
        ] {
            let output = Command::new(env!("CARGO_BIN_EXE_hotspot"))
                .arg0(name)
                .args(args)
                .output()
                .unwrap();
            assert!(!output.status.success() && output.stdout.is_empty());
            let said = String::from_utf8(output.stderr).unwrap();
            assert_eq!(
                said,
                "m17-tunnel: usage on this board: m17-tunnel --board [PORT]\n"
            );
        }
    }
}

#[test]
fn usage_errors_name_the_wrong_word() {
    for (args, want) in [
        (&[][..], "usage: hotspot CONFIG"),
        (
            &["--check"],
            "the configuration file comes first, not --check",
        ),
        (&["no.toml", "--chek"], "unknown option --chek;"),
        (&["no.toml", "--check", "more"], "unknown option more;"),
        (&["no.toml", "--tx-iq"], "--tx-iq needs FILE;"),
        (
            &["no.toml", "--iq", "f", "cs16"],
            "--iq needs FILE cs16|cf32",
        ),
        (
            &["no.toml", "--iq", "f", "wav", "1", "0"],
            "wav is not cs16 or cf32",
        ),
        (
            &["no.toml", "--iq", "f", "cs16", "0", "0"],
            "0 is not a sample rate of 10000 or more",
        ),
        (
            &["no.toml", "--iq", "f", "cs16", "48000", "x"],
            "x is not an offset",
        ),
        (
            &["no.toml", "--tx-iq", "f"],
            "--tx-iq needs --transmit too;",
        ),
        (&["no.toml", "--check"], "no.toml: No such file"),
    ] {
        let (ok, said, error) = hotspot(args);
        assert!(!ok && said.is_empty(), "{args:?}: {said}");
        assert!(error.contains(want), "{args:?}: {error}");
        assert_eq!(error.lines().count(), 1, "{error}");
    }
}

#[test]
fn the_example_passes_with_only_a_callsign_filled_in() {
    let example = include_str!("../../../hotspot.example.toml");
    let filled = example.replace("callsign = \"\"", "callsign = \"W1AW\"");
    let path = config("example", &filled);
    let (ok, said, error) = hotspot(&[&path, "--check"]);
    assert!(ok, "{error}");
    let want = "is fine\n\
        W1AW on 441.1500 MHz, radio at ip:192.168.2.1\n\
        reflector: none, only listening to the radio\n\
        web page: off\n\
        transmitter: off, it needs enabled = true under [transmit] and also --transmit\n";
    assert!(said.ends_with(want), "{said}");
}

#[test]
fn check_says_what_the_settings_mean() {
    let path = config(
        "full",
        "callsign = \"W1AW\"\n[radio]\ncan = 5\n[transmit]\nenabled = true\n\
         [reflector]\nhost = \"127.0.0.1\"\nmodule = \"C\"\nrelay_from = [\"W1AW\", \"N0CALL\"]\n\
         [web]\nlisten = \"0.0.0.0:8017\"\npassword = \"correct horse\"\n",
    );
    let (ok, said, error) = hotspot(&[&path, "--check"]);
    assert!(ok, "{error}");
    for line in [
        "reflector: 127.0.0.1:17000 module C, relaying W1AW, N0CALL on CAN 5 only",
        "web page: http://THIS-COMPUTER:8017/, on every address it has",
        "transmitter: off, add --transmit to switch it on",
    ] {
        assert!(said.lines().any(|l| l == line), "{line}: {said}");
    }
    assert!(!said.contains("correct horse"), "{said}");

    let start = "callsign = \"W1AW\"\n[transmit]\nenabled = true\n";
    for (n, (more, want)) in [
        ("", "transmitter: on"),
        ("packet_types = [0]", "transmitter: on"),
        (
            "packets = true",
            "transmitter: on, also packets of type 5, 2",
        ),
        (
            "packets = true\npacket_types = [5]",
            "transmitter: on, also packets of type 5",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let path = config(&format!("packets-{n}"), &format!("{start}{more}\n"));
        let (_, said, error) = hotspot(&[&path, "--check", "--transmit"]);
        assert!(said.lines().any(|l| l == want), "{want}: {said}{error}");
    }
}

#[test]
fn check_refuses_what_a_start_would_refuse() {
    let radio = |mhz: &str, transmit: &str| {
        format!("callsign = \"W1AW\"\n[radio]\nfrequency_mhz = {mhz}\n[transmit]\n{transmit}\n")
    };
    for (n, (text, options, want)) in [
        (
            radio("446.0", "enabled = true"),
            &[][..],
            "446 MHz is not a hotspot channel",
        ),
        (
            radio("441.0", "enabled = true"),
            &[],
            "441 MHz is not a hotspot channel",
        ),
        (
            radio("441.15", "enabled = true\ngain_db = -10.0"),
            &[],
            "transmit.gain_db must be -89.75 to -20",
        ),
        (
            radio("441.15", "enabled = false"),
            &["--transmit"],
            "transmit.enabled is not set",
        ),
        (
            radio("441.15", "enabled = true"),
            &["--tx-iq", "never-written"],
            "--tx-iq needs --transmit too",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let path = config(&format!("refused-{n}"), &text);
        let (ok, said, error) = hotspot(&[&[path.as_str(), "--check"], options].concat());
        assert!(!ok && said.is_empty(), "{text}{said}");
        assert!(error.contains(want), "{error}");
    }
    // Listening is allowed anywhere.
    let path = config("receive-only", &radio("446.0", "enabled = false"));
    assert!(hotspot(&[&path, "--check"]).0);
}

#[test]
fn an_sx1255_transmits_only_when_told_to() {
    let text = "callsign = \"W1AW\"\n[radio]\nuri = \"sx1255:\"\n";
    let path = config("sx1255", text);
    let (ok, said, error) = hotspot(&[&path, "--check"]);
    assert!(ok, "{error}");
    assert!(said.contains("W1AW on 441.1500 MHz, radio at SPI and I2S, an SX1255\n"));
    let off = "transmitter: off, it needs enabled = true";
    assert!(said.contains(off), "{said}");
    let (ok, _, error) = hotspot(&[&path, "--transmit"]);
    assert!(!ok && error.contains("transmit.enabled is not set"));
    let enabled = config("sx1255-tx", &format!("{text}[transmit]\nenabled = true\n"));
    let (ok, said, error) = hotspot(&[&enabled, "--check"]);
    assert!(ok, "{error}");
    let off = "transmitter: off, add --transmit to switch it on\n";
    assert!(said.contains(off), "{said}");
}

/// How the program ends that hears these of a board's guard, the last one on and on, and what it
/// complains about. `None` if it has to be stopped. There is no radio.
fn guarded(name: &str, options: &[&str], said: &[&str]) -> (Option<i32>, String) {
    let board = posix_openpt(OFlag::O_RDWR | OFlag::O_NOCTTY).unwrap();
    grantpt(&board).unwrap();
    unlockpt(&board).unwrap();
    let port = ptsname_r(&board).unwrap();
    let text = format!(
        "callsign = \"W1AW\"\n[radio]\nuri = \"sx1255:\"\nguard_port = \"{port}\"\n\
         [transmit]\nenabled = true\n"
    );
    let mut program = Command::new(env!("CARGO_BIN_EXE_hotspot"))
        .arg(config(name, &text))
        .args(options)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut code = None;
    for n in 0..20 {
        let said = said.get(n).or(said.last()).unwrap();
        let text = format!("G1 {said} used=0 clock=32000000");
        let sum = text.bytes().fold(0, |x, b| x ^ b);
        (&board)
            .write_all(format!("{text}*{sum:02X}\r\n").as_bytes())
            .unwrap();
        sleep(Duration::from_millis(200));
        code = program.try_wait().unwrap().and_then(|status| status.code());
        if code.is_some() {
            break;
        }
    }
    let _ = program.kill();
    let mut complaints = String::new();
    let mut errors = program.stderr.take().unwrap();
    errors.read_to_string(&mut complaints).unwrap();
    program.wait().unwrap();
    (code, complaints)
}

/// A start script has to know that the supply has to be switched off and on. With `--transmit` the
/// program ends at its start without a radio, and that must not hide it.
#[test]
fn a_guard_that_has_cut_the_supply_gets_an_exit_code_of_its_own() {
    if Path::new("/dev/spidev0.0").exists() {
        eprintln!("not with a real radio");
        return;
    }
    let cut = "state=reset why=supply supply=cut";
    for (name, options) in [
        ("cut-receive", &[][..]),
        ("cut-transmit", &["--transmit"][..]),
    ] {
        let (code, complaints) = guarded(name, options, &[cut]);
        assert_eq!(code, Some(75), "{name}: {complaints}");
        let why = "error: the board's transmit guard has cut the radio's supply. ";
        assert!(complaints.starts_with(why), "{complaints}");
        assert!(complaints.contains("(exit code 75)"), "{complaints}");
    }
    let off = "state=reset why=supply supply=off";
    assert_eq!(guarded("off-receive", &[], &[off]).0, None);
    let (code, complaints) = guarded("off-transmit", &["--transmit"], &[off]);
    assert_eq!(code, Some(1), "{complaints}");
    assert!(complaints.trim_end().ends_with("(supply)"), "{complaints}");
}

/// A mistake in the service must not look like a watchdog that runs.
#[test]
fn the_watchdog_of_an_sx1255_takes_no_other_option() {
    for args in [&["--hold"][..], &["--reset", "now"]] {
        let program = env!("CARGO_BIN_EXE_sx1255-watchdog");
        let output = Command::new(program).args(args).output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && said.contains("usage"), "{said}");
    }
}

/// It has to begin before the rest of the system and end after it, as the chip keeps
/// transmitting through a restart. systemd says whether it understands the file.
#[test]
fn the_service_of_that_watchdog_covers_the_whole_time() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../device/sx1255-watchdog.service"
    );
    let text = fs::read_to_string(file).unwrap();
    for line in [
        "DefaultDependencies=no",
        "Before=sysinit.target shutdown.target",
        "Conflicts=shutdown.target",
        "WantedBy=sysinit.target",
        "ExecStopPost=-/usr/local/bin/sx1255-watchdog --reset",
        "Restart=always",
        // Where Linux does not allow it, the watchdog has to run all the same.
        "ExecStartPost=-+/bin/sh -c 'chrt -r -p 30 \"$$MAINPID\" || \
         echo \"sx1255-watchdog: runs, but not ahead of other programs\"'",
        "WatchdogSec=5",
    ] {
        assert!(text.lines().any(|l| l == line), "{line}");
    }
    let program = env!("CARGO_BIN_EXE_sx1255-watchdog");
    let text = text.replace("/usr/local/bin/sx1255-watchdog", program);
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("systemd");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("sx1255-watchdog.service");
    fs::write(&file, text).unwrap();
    // Not every system has it.
    let verify = Command::new("systemd-analyze")
        .arg("verify")
        .arg(file)
        .output();
    if let Ok(output) = verify {
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!said.contains("sx1255-watchdog.service:"), "{said}");
    }
}

/// A recording takes the place of the radio, so this needs none.
#[test]
fn a_start_says_what_the_settings_mean() {
    let path = config(
        "replay",
        "callsign = \"w1aw\"\n[web]\nlisten = \"127.0.0.1:0\"\npassword = \"correct horse\"\n",
    );
    let (ok, said, error) = hotspot(&[&path, "--iq", RECORDING, "cs16", "125000", "0"]);
    assert!(ok, "{error}");
    let summary = "W1AW on 441.1500 MHz, radio at ip:192.168.2.1\n\
        reflector: none, only listening to the radio\n\
        web page: http://127.0.0.1:0/\n\
        transmitter: off, it needs enabled = true under [transmit] and also --transmit\n";
    assert!(said.starts_with(summary), "{said}");
    assert!(said.contains("RF: N0CALL -> @ALL"), "{said}");
    assert!(said.ends_with("recording: finished\n"), "{said}");
    assert!(!(said + &error).contains("correct horse"));
}

#[test]
fn a_recording_at_the_wrong_rate_gets_a_hint() {
    let path = config("rate", "callsign = \"W1AW\"");
    let (ok, said, _) = hotspot(&[&path, "--iq", RECORDING, "cs16", "250000", "0"]);
    assert!(ok && !said.contains("RF:"), "{said}");
    assert!(said.contains("no M17 heard; check its format"), "{said}");
}

/// As in `hotspot ... | head -1`, or with the log on a full disk.
#[test]
fn a_log_that_cannot_be_written_does_not_end_the_program() {
    let path = config("unread", "callsign = \"W1AW\"");
    let args = [&path, "--iq", RECORDING, "cs16", "125000", "0"];
    let start = |out: Stdio| {
        Command::new(env!("CARGO_BIN_EXE_hotspot"))
            .args(args)
            .stdout(out)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let ended_well = |program: std::process::Child| {
        let output = program.wait_with_output().unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success() && error.is_empty(), "{error}");
    };

    let mut program = start(Stdio::piped());
    let mut line = String::new();
    let mut reader = BufReader::new(program.stdout.take().unwrap());
    reader.read_line(&mut line).unwrap();
    assert!(line.starts_with("W1AW on "), "{line}");
    drop(reader);
    ended_well(program);

    let full = fs::OpenOptions::new().write(true).open("/dev/full");
    ended_well(start(full.unwrap().into()));
}

/// The status of the page at `port`, or nothing if there is no answer yet.
fn status(port: u16) -> String {
    let mut page = String::new();
    if let Ok(mut c) = TcpStream::connect(("127.0.0.1", port)) {
        let _ = write!(
            c,
            "GET /api/status?since=0 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        );
        let _ = c.read_to_string(&mut page);
    }
    page
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

/// A log that nobody takes holds up the main loop, which the page has to show:
/// it is served by a thread of its own.
#[test]
fn the_page_tells_when_the_main_loop_stands_still() {
    let port = free_port();
    let text = format!("callsign = \"W1AW\"\n[web]\nlisten = \"127.0.0.1:{port}\"");
    let path = config("stall", &text);
    // Silence first, so that the lines about the recording come late enough.
    let recording = Path::new(env!("CARGO_TARGET_TMPDIR")).join("stall.cs16");
    let mut samples = vec![0; 3 * 125_000 * 4];
    samples.extend(fs::read(RECORDING).unwrap());
    fs::write(&recording, samples).unwrap();
    let (reader, mut writer) = std::io::pipe().unwrap();
    let mut program = Command::new(env!("CARGO_BIN_EXE_hotspot"))
        .args([path.as_str(), "--iq", recording.to_str().unwrap()])
        .args(["cs16", "125000", "0"])
        .stdout(writer.try_clone().unwrap())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    while !line.starts_with("web: page on") {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0);
    }
    // More than a pipe holds.
    let filler = std::thread::spawn(move || writer.write_all(&[b'\n'; 1 << 20]));

    let age = || -> Option<u64> {
        let page = status(port);
        let (_, rest) = page.split_once("\"loop_age_ms\":")?;
        rest.split(',').next()?.parse().ok()
    };
    let wait_for = |want: &dyn Fn(u64) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let age = age();
            if age.is_some_and(want) {
                break;
            }
            assert!(Instant::now() < deadline, "loop_age_ms is {age:?}");
            sleep(Duration::from_millis(100));
        }
    };
    wait_for(&|age| age < 1000);
    wait_for(&|age| age > 2000);
    // Somebody takes the log again.
    let drain = std::thread::spawn(move || std::io::copy(&mut reader, &mut std::io::sink()));
    wait_for(&|age| age < 1000);
    program.kill().unwrap();
    program.wait().unwrap();
    filler.join().unwrap().unwrap();
    drain.join().unwrap().unwrap();
}

/// Somebody who tries the page without a radio should not read that it is down.
#[test]
fn a_recording_counts_as_the_radio_on_the_page() {
    let port = free_port();
    let text = format!("callsign = \"W1AW\"\n[web]\nlisten = \"127.0.0.1:{port}\"");
    let path = config("page", &text);
    let mut program = Command::new(env!("CARGO_BIN_EXE_hotspot"))
        .args([&path, "--iq", "/dev/zero", "cs16", "48000", "0"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut page = String::new();
    while !page.contains("playing a recording") && Instant::now() < deadline {
        sleep(Duration::from_millis(100));
        page = status(port);
    }
    program.kill().unwrap();
    program.wait().unwrap();
    let want = r#""radio":{"state":"up","detail":"playing a recording""#;
    assert!(page.contains(want), "{page}");
}

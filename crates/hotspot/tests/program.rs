//! The program itself: its options, and what it says at the start.

use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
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
    }
    let version = format!("hotspot {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(hotspot(&["--version"]), (true, version, String::new()));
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
        "callsign = \"W1AW\"\n[transmit]\nenabled = true\n\
         [reflector]\nhost = \"127.0.0.1\"\nmodule = \"C\"\nrelay_from = [\"W1AW\", \"N0CALL\"]\n\
         [web]\nlisten = \"0.0.0.0:8017\"\npassword = \"correct horse\"\n",
    );
    let (ok, said, error) = hotspot(&[&path, "--check"]);
    assert!(ok, "{error}");
    for line in [
        "reflector: 127.0.0.1:17000 module C, relaying W1AW, N0CALL",
        "web page: http://THIS-COMPUTER:8017/, on every address it has",
        "transmitter: off, add --transmit to switch it on",
    ] {
        assert!(said.lines().any(|l| l == line), "{line}: {said}");
    }
    assert!(!said.contains("correct horse"), "{said}");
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

/// Somebody who tries the page without a radio should not read that it is down.
#[test]
fn a_recording_counts_as_the_radio_on_the_page() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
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
        page.clear();
        if let Ok(mut c) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = write!(
                c,
                "GET /api/status?since=0 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            );
            let _ = c.read_to_string(&mut page);
        }
    }
    program.kill().unwrap();
    program.wait().unwrap();
    let want = r#""radio":{"state":"up","detail":"playing a recording""#;
    assert!(page.contains(want), "{page}");
}

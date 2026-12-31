//! The configuration file.

use m17_net::{
    client::{ConfigError, may_listen},
    link::DEFAULT_PORT,
};
use m17_radio::{
    pluto::{self, Gain, TX_MAX_GAIN_DB},
    sx1255,
};
use m17_sys::packet;
use serde::{Deserialize, Deserializer, de};
use std::{
    fmt,
    net::{Ipv6Addr, SocketAddr},
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The hotspot's own callsign, used on the reflector link.
    pub callsign: String,
    #[serde(default)]
    pub radio: Radio,
    #[serde(default)]
    pub transmit: Transmit,
    /// Leave it out to only listen to the radio.
    pub reflector: Option<Reflector>,
    /// Leave it out for no web page.
    pub web: Option<Web>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Radio {
    /// Where the Pluto is, or `SX1255`.
    pub uri: String,
    pub frequency_mhz: f64,
    /// Receive gain in dB. If left out, a Pluto chooses it, and an SX1255 takes a fixed one.
    pub gain_db: Option<f64>,
    /// How far this device tunes low, in parts per million. It moves the transmitter, so there
    /// is a limit for each radio.
    pub ppm: f64,
    /// Relay and echo only this channel access number. Any if left out.
    pub can: Option<u8>,
    /// Where the transmit guard of an SX1255's board reports. Empty for nowhere.
    pub guard_port: String,
}

impl Default for Radio {
    fn default() -> Self {
        Radio {
            uri: "ip:192.168.2.1".into(),
            // One of the transmit channels: see docs/configuration.md.
            frequency_mhz: 441.150,
            gain_db: None,
            ppm: 0.0,
            can: None,
            guard_port: String::new(),
        }
    }
}

/// The `uri` of M17's board for the Raspberry Pi. There can only be one.
const SX1255: &str = "sx1255:";

impl Radio {
    /// Of a Pluto.
    pub fn gain(&self) -> Gain {
        self.gain_db.map_or(Gain::Auto, Gain::ManualDb)
    }

    pub fn sx1255_gain(&self) -> sx1255::Gain {
        self.gain_db
            .map_or_else(sx1255::Gain::default, sx1255::Gain::nearest)
    }

    /// Whether it is M17's board for the Raspberry Pi, and not a Pluto.
    pub fn is_sx1255(&self) -> bool {
        self.uri == SX1255
    }

    /// What to try when the radio cannot be reached.
    pub fn advice(&self) -> String {
        if self.is_sx1255() {
            return "try `ls /dev/spidev0.0`, `gpioinfo | grep SX1255` and `arecord -l` on the \
                    Raspberry Pi: each has to show the board; your user has to be in the \
                    groups spi, gpio and audio; only one program can use the radio at a \
                    time; see docs/troubleshooting.md"
                .into();
        }
        let uri = &self.uri;
        let check = if uri.starts_with("local") {
            format!(
                "try `iio_info -u {uri}` on the Pluto; a hotspot on a computer needs \
                 uri = \"ip:192.168.2.1\" instead"
            )
        } else {
            format!(
                "try `iio_info -u {uri}`, and check the cable and the Pluto's USB driver on \
                 the computer"
            )
        };
        format!(
            "{check}; only one program can use the radio at a time; see docs/troubleshooting.md"
        )
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Transmit {
    /// Transmitting also needs a command-line flag.
    pub enabled: bool,
    /// Channel access number, 0 to 15.
    pub can: u8,
    /// From -89.75, or -39 on an SX1255, to `TX_MAX_GAIN_DB`. 0 would be about 9 dBm on a
    /// Pluto.
    pub gain_db: f64,
    /// Transmit packets from the reflector, too.
    pub packets: bool,
    /// Which ones, by the type M17 gives them.
    pub packet_types: Vec<u32>,
}

impl Default for Transmit {
    fn default() -> Self {
        Transmit {
            enabled: false,
            can: 0,
            gain_db: -30.0,
            packets: false,
            packet_types: vec![packet::TEXT, packet::APRS],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reflector {
    pub host: String,
    /// Sent along with its traffic on the air, such as "M17-ABC C".
    pub name: Option<String>,
    #[serde(default = "default_port")]
    pub port: u16,
    pub module: char,
    /// Goes into the ninth place of the callsign on the link, where M17
    /// hotspots put an H. Empty for none.
    #[serde(default = "default_suffix")]
    pub suffix: String,
    /// Relay nothing from the radio.
    #[serde(default)]
    pub listen_only: bool,
    /// Whose transmissions to relay. Only the hotspot's own callsign if left
    /// out.
    pub relay_from: Option<Vec<String>>,
    /// Address streams to the reflector, as those before mrefd 1.0 want it.
    #[serde(default)]
    pub legacy_destination: bool,
    /// How long to hold frames from the reflector, to even out the network.
    #[serde(default = "default_buffer")]
    pub buffer_ms: u32,
}

impl Reflector {
    pub fn buffer(&self) -> Duration {
        Duration::from_millis(self.buffer_ms.into())
    }

    /// Where streams go, if not where they were sent to: the module's letter is in the
    /// ninth place after the reflector's name. `None` without a name, too.
    pub fn destination(&self) -> Option<[u8; 6]> {
        let name = self.name.as_deref().filter(|_| self.legacy_destination)?;
        let name = name.split(' ').next()?;
        m17_sys::address(&format!("{name:8}{}", self.module)).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Web {
    pub listen: SocketAddr,
    /// Needed unless `listen` is a loopback address.
    pub password: Secret,
    /// Other names the page may be opened under.
    pub hosts: Vec<String>,
}

impl Default for Web {
    fn default() -> Self {
        Web {
            listen: SocketAddr::from(([127, 0, 0, 1], 8017)),
            password: Secret::default(),
            hosts: Vec::new(),
        }
    }
}

/// A password, kept out of logs.
#[derive(Clone, Default, PartialEq)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // The usual error would quote the value.
        String::deserialize(d)
            .map(Secret)
            .map_err(|_| de::Error::custom("the password must be a string"))
    }
}

const MIN_PASSWORD: usize = 12;

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_suffix() -> String {
    "H".into()
}

fn default_buffer() -> u32 {
    200
}

fn missing(message: &str) -> Option<&str> {
    message.strip_prefix("missing field `")?.strip_suffix('`')
}

/// The common mistakes in words for people who do not write Rust.
fn explain(mut error: toml::de::Error) -> String {
    let message = error.message().to_owned();
    // Without the text it names the setting instead of quoting the line.
    error.set_input(None);
    let shown = error.to_string();
    let setting = shown
        .lines()
        .last()
        .and_then(|l| l.strip_prefix("in `")?.strip_suffix('`'));
    let Some(setting) = setting else {
        return message;
    };
    let wrong_type = message.starts_with("invalid type: ");
    let want = match message.rsplit("expected ").next() {
        _ if setting == "web.listen" => "an IP address and port, such as 127.0.0.1:8017",
        Some("f64") => "a number, without quotes",
        Some("u8" | "u16" | "u32") if wrong_type => "a whole number, without quotes",
        Some("a boolean") => "true or false, without quotes",
        Some("a string") => "text in quotes",
        Some("a character") => "one letter in quotes",
        Some("a sequence") if setting == "web.hosts" => "a list, such as [\"pluto.example\"]",
        Some("a sequence") if setting == "transmit.packet_types" => "a list, such as [5, 2]",
        Some("a sequence") => "a list, such as [\"W1AW\"]",
        _ => {
            return match missing(&message) {
                Some(field) => format!("{setting}.{field} is missing"),
                None => format!("{setting}: {message}"),
            };
        }
    };
    format!("{setting} must be {want}")
}

/// M17 can encode more than a station may use, such as "ECHO". A letter may
/// follow after spaces.
fn is_station(callsign: &str) -> bool {
    let (base, rest) = callsign.split_once(' ').unwrap_or((callsign, ""));
    base.len() >= 3
        && base.bytes().any(|b| b.is_ascii_digit())
        && base.bytes().any(|b| b.is_ascii_uppercase())
        && rest.trim_start().len() <= 1
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        // Not the usual message, which quotes the line: it may hold a password.
        let mut config: Config = toml::from_str(text).map_err(|e| {
            if e.message() == "missing field `callsign`" {
                // There is no line to name.
                return "callsign is missing".into();
            }
            let start = e.span().map_or(0, |span| span.start);
            let line = text.bytes().take(start).filter(|&b| b == b'\n').count() + 1;
            format!("line {line}: {}", explain(e))
        })?;
        // M17 has no small letters, so this is what others see.
        config.callsign.make_ascii_uppercase();
        if let Some(r) = &mut config.reflector {
            r.module.make_ascii_uppercase();
            r.suffix.make_ascii_uppercase();
            let callsigns = r.relay_from.iter_mut().flatten().chain(&mut r.name);
            callsigns.for_each(|c| c.make_ascii_uppercase());
        }
        config.check()?;
        Ok(config)
    }

    pub fn relay_from(&self) -> Vec<String> {
        match &self.reflector {
            Some(Reflector {
                relay_from: Some(list),
                ..
            }) => list.clone(),
            _ => vec![self.callsign.clone()],
        }
    }

    /// The callsign to link with. A listen-only link takes no suffix, and there
    /// is no room for one after nine characters.
    pub fn link_callsign(&self) -> String {
        match &self.reflector {
            Some(r) if !r.listen_only && !r.suffix.is_empty() && self.callsign.len() < 9 => {
                format!("{:8}{}", self.callsign, r.suffix)
            }
            _ => self.callsign.clone(),
        }
    }

    fn check(&self) -> Result<(), String> {
        let callsign = |what: &str, c: &str| match m17_sys::address(c) {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("{what}: {c:?} is not a callsign")),
        };
        callsign("callsign", &self.callsign)?;
        if !is_station(&self.callsign) {
            return Err(format!(
                "callsign: {:?} is not the callsign of a station, such as W1AW",
                self.callsign
            ));
        }
        let uri = &self.radio.uri;
        let sx1255 = self.radio.is_sx1255();
        if !sx1255 && !["ip:", "usb:", "local:"].iter().any(|s| uri.starts_with(s)) {
            return Err(format!(
                "radio.uri: {uri:?} must start with ip:, usb: or local:, as in \
                 ip:192.168.2.1, or be {SX1255}"
            ));
        }
        if sx1255 && cfg!(target_arch = "arm") {
            return Err(
                "radio.uri: this program is for a Pluto; an SX1255 needs a 64-bit one".into(),
            );
        }
        let port = &self.radio.guard_port;
        if !port.is_empty() && !sx1255 {
            return Err(format!(
                "radio.guard_port is only for an SX1255, uri = \"{SX1255}\"; leave it out"
            ));
        }
        if !port.is_empty() && !port.starts_with("/dev/") {
            return Err(
                "radio.guard_port must be a serial device, such as /dev/ttyS1, or empty".into(),
            );
        }
        let (tunes, with) = if sx1255 {
            (sx1255::CHANNELS_MHZ, " with an SX1255")
        } else {
            (70.0..=6000.0, "")
        };
        if !tunes.contains(&self.radio.frequency_mhz) {
            return Err(format!(
                "radio.frequency_mhz must be {} to {}, in MHz{with}",
                tunes.start(),
                tunes.end()
            ));
        }
        let most = if sx1255 {
            sx1255::MAX_PPM
        } else {
            pluto::MAX_PPM
        };
        if !(-most..=most).contains(&self.radio.ppm) {
            return Err(format!(
                "radio.ppm must be -{most} to {most}{with}, as the radio's crystal is not further off"
            ));
        }
        // What the radio chip allows depends on the frequency, within this.
        let gains = if sx1255 {
            0.0..=sx1255::MAX_GAIN_DB
        } else {
            -10.0..=73.0
        };
        if (self.radio.gain_db).is_some_and(|g| !gains.contains(&g)) {
            return Err(format!(
                "radio.gain_db must be {} to {}{with}",
                gains.start(),
                gains.end()
            ));
        }
        if self.radio.can.is_some_and(|can| can > 15) {
            return Err("radio.can must be 0 to 15".into());
        }
        if self.transmit.can > 15 {
            return Err("transmit.can must be 0 to 15".into());
        }
        let types = &self.transmit.packet_types;
        if types.iter().any(|t| packet::type_bytes(*t).is_none()) {
            return Err("transmit.packet_types must be numbers from 0 to 2097151".into());
        }
        if self.transmit.packets && types.is_empty() {
            return Err("transmit.packets needs a type in transmit.packet_types".into());
        }
        let lowest = if sx1255 {
            sx1255::TX_MIN_GAIN_DB
        } else {
            -89.75
        };
        if !(lowest..=TX_MAX_GAIN_DB).contains(&self.transmit.gain_db) {
            return Err(format!(
                "transmit.gain_db must be {lowest} to {TX_MAX_GAIN_DB}{with}"
            ));
        }
        if let Some(web) = &self.web
            && !web.listen.ip().is_loopback()
            && web.password.expose().chars().count() < MIN_PASSWORD
        {
            return Err(format!(
                "web.password needs {MIN_PASSWORD} characters or more unless web.listen \
                 is 127.0.0.1 or ::1"
            ));
        }
        if let Some(reflector) = &self.reflector {
            if let Some(name) = &reflector.name {
                callsign("reflector.name", name)?;
            }
            if !reflector.module.is_ascii_uppercase() {
                return Err("reflector.module must be a letter from A to Z".into());
            }
            let plain = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
            if reflector.suffix.len() > 1 || !reflector.suffix.chars().all(plain) {
                return Err("reflector.suffix must be one letter or digit, or empty".into());
            }
            let address = m17_sys::address(&self.callsign);
            if reflector.listen_only && !address.is_ok_and(|a| may_listen(&a)) {
                return Err(format!("callsign: {}", ConfigError::ListenCallsign));
            }
            if reflector.legacy_destination && reflector.destination().is_none() {
                return Err(
                    "reflector.legacy_destination needs reflector.name, such as \"M17-ABC A\""
                        .into(),
                );
            }
            if reflector.host.is_empty() {
                return Err("reflector.host is empty".into());
            }
            if reflector.host.contains(':') && reflector.host.parse::<Ipv6Addr>().is_err() {
                return Err(format!(
                    "reflector.host: {:?} must be a name or an address only; the port goes \
                     into reflector.port",
                    reflector.host
                ));
            }
            if reflector.port == 0 {
                return Err("reflector.port must be 1 to 65535".into());
            }
            if reflector.buffer_ms > 2000 {
                return Err("reflector.buffer_ms must be 0 to 2000".into());
            }
            for c in reflector.relay_from.iter().flatten() {
                callsign("reflector.relay_from", c)?;
            }
        }
        Ok(())
    }
}

//! The configuration file.

use m17_net::{
    client::{ConfigError, may_listen},
    link::DEFAULT_PORT,
};
use m17_radio::pluto::{Gain, TX_MAX_GAIN_DB};
use serde::Deserialize;
use std::time::Duration;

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
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Radio {
    pub uri: String,
    pub frequency_mhz: f64,
    /// Receive gain in dB. Automatic if left out.
    pub gain_db: Option<f64>,
    /// How far this device tunes low, in parts per million.
    pub ppm: f64,
}

impl Default for Radio {
    fn default() -> Self {
        Radio {
            uri: "ip:192.168.2.1".into(),
            // See "Frequency" in CLAUDE.md.
            frequency_mhz: 441.150,
            gain_db: None,
            ppm: 0.0,
        }
    }
}

impl Radio {
    pub fn gain(&self) -> Gain {
        self.gain_db.map_or(Gain::Auto, Gain::ManualDb)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Transmit {
    /// Transmitting also needs a command-line flag.
    pub enabled: bool,
    /// Channel access number, 0 to 15.
    pub can: u8,
    /// From -89.75 to `TX_MAX_GAIN_DB`. 0 would be about 9 dBm on a Pluto.
    pub gain_db: f64,
}

impl Default for Transmit {
    fn default() -> Self {
        Transmit {
            enabled: false,
            can: 0,
            gain_db: -30.0,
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
    /// How long to hold frames from the reflector, to even out the network.
    #[serde(default = "default_buffer")]
    pub buffer_ms: u64,
}

impl Reflector {
    pub fn buffer(&self) -> Duration {
        Duration::from_millis(self.buffer_ms)
    }
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_suffix() -> String {
    "H".into()
}

fn default_buffer() -> u64 {
    200
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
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
        if !(70.0..=6000.0).contains(&self.radio.frequency_mhz) {
            return Err("radio.frequency_mhz must be 70 to 6000".into());
        }
        if !(-200.0..=200.0).contains(&self.radio.ppm) {
            return Err("radio.ppm must be -200 to 200".into());
        }
        if self.radio.gain_db.is_some_and(|g| !g.is_finite()) {
            return Err("radio.gain_db must be a number".into());
        }
        if self.transmit.can > 15 {
            return Err("transmit.can must be 0 to 15".into());
        }
        if !(-89.75..=TX_MAX_GAIN_DB).contains(&self.transmit.gain_db) {
            return Err(format!(
                "transmit.gain_db must be -89.75 to {TX_MAX_GAIN_DB}"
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
            if reflector.host.is_empty() {
                return Err("reflector.host is empty".into());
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

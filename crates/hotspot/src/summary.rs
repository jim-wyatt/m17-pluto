//! What a configuration means, in words, for the start and for --check.

use crate::{config::Config, status::TxMode, transmitter::Permit};

pub fn summary(config: &Config, tx: TxMode) -> String {
    let radio = &config.radio;
    let reflector = match &config.reflector {
        None => "none, only listening to the radio".into(),
        Some(r) => {
            let from = if r.listen_only {
                "listen only, relaying nobody".into()
            } else if config.relay_from().is_empty() {
                "relaying nobody, relay_from is empty".into()
            } else {
                let can = config.radio.can;
                let can = can.map_or(String::new(), |can| format!(" on CAN {can} only"));
                format!("relaying {}{can}", config.relay_from().join(", "))
            };
            format!("{}:{} module {}, {from}", r.host, r.port, r.module)
        }
    };
    let web = match &config.web {
        None => "off".into(),
        Some(web) if web.listen.ip().is_unspecified() => format!(
            "http://THIS-COMPUTER:{}/, on every address it has",
            web.listen.port()
        ),
        Some(web) => format!("http://{}/", web.listen),
    };
    let mut packets = String::new();
    if config.transmit.packets {
        let types = config.transmit.packet_types.iter().map(u32::to_string);
        packets = format!(
            ", also packets of type {}",
            types.collect::<Vec<_>>().join(", ")
        );
    }
    let transmitter = match (tx, Permit::new(config, true)) {
        (TxMode::Radio, Ok(_)) => format!("on{packets}"),
        (TxMode::File, Ok(_)) => format!("to a file, not the radio{packets}"),
        (TxMode::Off, Ok(_)) => "off, add --transmit to switch it on".into(),
        (_, Err(_)) if !config.transmit.enabled => {
            "off, it needs enabled = true under [transmit] and also --transmit".into()
        }
        (_, Err(why)) => format!("off, {why}"),
    };
    format!(
        "{} on {:.4} MHz, radio at {}\n\
         reflector: {reflector}\n\
         web page: {web}\n\
         transmitter: {transmitter}",
        config.callsign,
        radio.frequency_mhz,
        if radio.is_sx1255() {
            "SPI and I2S, an SX1255"
        } else {
            &radio.uri
        }
    )
}

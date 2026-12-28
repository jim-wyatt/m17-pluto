//! Connects the parts.

use crate::{
    air::{Air, Order},
    config::Config,
    playout::{Playout, Step},
    relay::{Action, Refusal, Relay},
    source::{Heard, Source},
    transmitter::Transmitter,
};
use m17_net::{
    client::{self, Dropped, SendError},
    link::Link,
    packet::{LAST_FRAME, StreamPacket},
};
use m17_sys::Lsf;
use std::{
    hash::{BuildHasher, RandomState},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

/// How often to look at the radio's queue.
const TICK: Duration = Duration::from_millis(5);

/// Send here to get it back.
const ECHO: &str = "ECHO";

/// Where reflector traffic goes, one step every 40 ms while there is any.
pub trait Output {
    fn step(&mut self, step: &Step);
}

/// Run until `stop` is set or a recording is over and everything has played.
pub fn run(
    config: &Config,
    source: Source,
    transmitter: Option<Transmitter>,
    output: &mut dyn Output,
    log: &mut dyn FnMut(String),
    stop: &AtomicBool,
) -> Result<(), String> {
    let (mut link, delay, target) = match &config.reflector {
        Some(r) => {
            let settings = client::Config {
                callsign: config.link_callsign(),
                module: r.module,
                listen_only: r.listen_only,
            };
            let link = Link::new(&r.host, r.port, &settings).map_err(|e| e.to_string())?;
            let target = format!("{}:{} module {}", r.host, r.port, r.module);
            log(format!(
                "reflector: linking to {target} as {}",
                settings.callsign
            ));
            (Some(link), r.buffer(), target)
        }
        None => (None, Duration::ZERO, String::new()),
    };
    let mut air = match transmitter {
        Some(transmitter) => {
            let name = config.reflector.as_ref().and_then(|r| r.name.as_deref());
            let air = Air::new(&config.callsign, name, config.transmit.can);
            Some((air.map_err(|e| e.to_string())?, transmitter))
        }
        None => None,
    };
    let mut echo = Recorder::default();
    let mut orders = Vec::new();
    let mut relay = Relay::new(&config.relay_from(), RandomState::new().hash_one(0) as u16);
    let mut playout = Playout::new(delay);
    let mut dropped = Dropped::default();
    let (mut actions, mut steps) = (Vec::new(), Vec::new());
    let (mut unsent, mut finished) = (0u32, None);
    let mut keyed = false;

    while !stop.load(Relaxed) {
        let now = Instant::now();
        let wait = playout
            .next_due()
            .map_or(TICK, |due| due.saturating_duration_since(now).min(TICK));
        let event = match &mut link {
            Some(link) => link.next(wait),
            None => {
                std::thread::sleep(wait);
                None
            }
        };
        let now = Instant::now();
        match event {
            Some(client::Event::Linked) => log(format!("reflector: linked to {target}")),
            Some(client::Event::Unanswered) => {
                let why = if link.as_ref().is_some_and(Link::has_address) {
                    "check the host and port, that UDP gets out of your network, and that \
                     your callsign is written plainly: reflectors ignore ones they dislike"
                } else {
                    "it cannot be looked up or reached: check the host name and your network"
                };
                log(format!(
                    "reflector: no answer from {target}, still trying; {why}"
                ));
            }
            Some(client::Event::Lost(why)) => {
                log(format!("reflector: link lost ({why:?}), trying again"));
            }
            Some(client::Event::Rejected) => {
                log(format!("reflector: {target} refused the link, giving up"));
            }
            Some(client::Event::Frame(packet)) => playout.push(now, packet),
            Some(client::Event::End { stream_id, .. }) => playout.close(stream_id),
            None => {}
        }

        loop {
            match source.events.try_recv() {
                Ok(Heard::Radio(event)) => {
                    if let Some((air, _)) = &mut air {
                        air.heard(now, &event);
                    }
                    relay.process(&event, &mut actions);
                }
                Ok(Heard::Note(text)) => log(text),
                Ok(Heard::Finished) => {
                    finished = Some(now);
                    log("recording: finished".into());
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) if finished.is_some() => break,
                Err(TryRecvError::Disconnected) => return Err("the radio thread died".into()),
            }
        }
        for action in actions.drain(..) {
            match action {
                Action::Start(lsf, verdict) => {
                    let fate = match (verdict, &config.reflector) {
                        (Err(why), Some(_)) => refusal(why),
                        (Ok(()), _) if lsf.dst() == ECHO && air.is_some() => ", echo",
                        (Ok(()), _) if lsf.dst() == ECHO => ", no echo: transmitting is off",
                        (_, None) => "",
                        (_, Some(r)) if r.listen_only => ", not relayed: listen-only link",
                        (Ok(()), _) => ", relaying",
                    };
                    log(format!("RF: {} -> {}{fate}", lsf.src(), lsf.dst()));
                }
                Action::Send(p) if p.lsf.dst() == ECHO => echo.push(&p),
                Action::Send(p) => {
                    if let Some(link) = &mut link {
                        match link.send_frame(p.stream_id, &p.lsf, p.frame_number, &p.payload) {
                            Ok(()) | Err(SendError::ListenOnly) => {}
                            Err(SendError::NotLinked) => unsent += 1,
                        }
                    }
                }
                Action::Cut(why) => log(format!("RF: stopped relaying{}", refusal(why))),
                Action::End(totals) => {
                    if let Some((lsf, payloads)) = echo.take()
                        && let Some((air, _)) = &mut air
                    {
                        air.echo(now, &lsf, payloads);
                    }
                    let mut text = format!(
                        "RF: {}, {:.1} s, {} of {} frames lost",
                        if totals.timed_out {
                            "signal lost"
                        } else {
                            "end"
                        },
                        f64::from(totals.frames) * 0.04,
                        totals.lost,
                        totals.frames
                    );
                    if unsent > 0 {
                        text += &format!(", {unsent} not sent for want of a link");
                        unsent = 0;
                    }
                    log(text);
                }
            }
        }

        playout.poll(now, &mut steps);
        for step in steps.drain(..) {
            output.step(&step);
            if let Some((air, _)) = &mut air {
                air.step(now, &step, &mut orders);
            }
            if step == Step::End
                && let Some(link) = &link
            {
                let total = link.client().dropped();
                if total != dropped {
                    log(format!("reflector: dropped so far {total:?}"));
                    dropped = total;
                }
            }
        }
        if let Some((air, transmitter)) = &mut air {
            air.poll(now, &mut orders);
            for order in orders.drain(..) {
                match order {
                    Order::Note(text) => log(text),
                    order => {
                        if order == Order::Key {
                            source.set_deaf(true);
                            keyed = true;
                        }
                        transmitter.send(order);
                    }
                }
            }
            while let Some(text) = transmitter.note() {
                log(text);
            }
            if keyed && !transmitter.on_air() {
                keyed = false;
                air.finished(now);
            }
            source.set_deaf(air.deaf(now));
        }
        // Give answers to the end of a recording time to come back.
        if finished.is_some_and(|at| now > at + Duration::from_secs(3))
            && playout.next_due().is_none()
            && air.as_ref().is_none_or(|(air, _)| air.idle())
        {
            break;
        }
    }
    Ok(())
}

/// Holds a transmission to be echoed.
#[derive(Default)]
struct Recorder {
    lsf: Option<Lsf>,
    first: u16,
    payloads: Vec<Option<[u8; 16]>>,
}

impl Recorder {
    fn push(&mut self, packet: &StreamPacket) {
        let number = packet.frame_number & !LAST_FRAME;
        if self.lsf.is_none() {
            *self = Recorder {
                lsf: Some(packet.lsf),
                first: number,
                payloads: Vec::new(),
            };
        }
        // `Relay` counts these numbers itself and stops at 180 s.
        let index = number.wrapping_sub(self.first) & !LAST_FRAME;
        self.payloads.resize(index.into(), None);
        self.payloads.push(Some(packet.payload));
    }

    fn take(&mut self) -> Option<(Lsf, Vec<Option<[u8; 16]>>)> {
        let recorded = std::mem::take(self);
        Some((recorded.lsf?, recorded.payloads))
    }
}

fn refusal(why: Refusal) -> &'static str {
    match why {
        Refusal::Callsign => ", not relayed: callsign is not in relay_from",
        Refusal::Encrypted => ", not relayed: encrypted",
        Refusal::NotVoice => ", not relayed: not a voice stream",
        Refusal::TooLong => ": longer than 180 s",
    }
}

/// Logs the start and the end of each stream.
#[derive(Default)]
pub struct LogOutput {
    frames: u32,
    missing: u32,
}

impl Output for LogOutput {
    fn step(&mut self, step: &Step) {
        match step {
            Step::Start(lsf) => {
                *self = Self::default();
                println!("NET: {} -> {}", lsf.src(), lsf.dst());
            }
            Step::Frame(frame) => {
                self.frames += 1;
                self.missing += u32::from(frame.is_none());
            }
            Step::End => println!(
                "NET: end, {:.1} s, {} of {} frames missing",
                f64::from(self.frames) * 0.04,
                self.missing,
                self.frames
            ),
        }
    }
}

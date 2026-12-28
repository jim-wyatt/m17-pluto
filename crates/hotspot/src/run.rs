//! Connects the parts.

use crate::{
    air::{Air, Order},
    config::Config,
    playout::{Playout, Step},
    print_line,
    relay::{Action, Recorder, Refusal, Relay},
    source::{Heard, Source},
    status::{LinkState, RadioState, Report, Reporter},
    transmitter::Transmitter,
};
use m17_net::{
    client::{self, Dropped, SendError},
    link::Link,
};
use m17_phy::rx::Event;
use m17_sys::Lsf;
use std::{
    hash::{BuildHasher, RandomState},
    io,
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

/// Puts what happens to the link into words. A refusal and a missing answer go
/// into the log once until there is a link again: they can go on for weeks.
#[derive(Default)]
pub struct LinkNews {
    unanswered: bool,
    refused: bool,
}

impl LinkNews {
    /// The new state, and a line for the log if there is something new to say.
    /// `None` if the event is about a stream.
    pub fn tell(
        &mut self,
        event: client::Event,
        target: &str,
        has_address: bool,
    ) -> Option<(LinkState, Option<String>)> {
        Some(match event {
            client::Event::Linked => {
                *self = Self::default();
                (LinkState::Linked, Some(format!("linked to {target}")))
            }
            client::Event::Unanswered => {
                let why = if has_address {
                    "check the host and port, that UDP gets out of your network, that \
                     m17-tunnel runs if you use it, and your callsign: reflectors ignore \
                     ones they dislike"
                } else {
                    "it cannot be looked up or reached: check the host name and your network"
                };
                let text = format!("no answer from {target}, still trying; {why}");
                let new = !std::mem::replace(&mut self.unanswered, true);
                (LinkState::Unanswered, new.then_some(text))
            }
            client::Event::Lost(why) => {
                let text = format!("link lost ({why:?}), trying again");
                (LinkState::Lost, Some(text))
            }
            client::Event::Rejected { wait } => {
                let text = format!(
                    "{target} refused the link: check the module, and whether your callsign \
                     is allowed there; trying again in {} s, later once an hour",
                    wait.as_secs()
                );
                let new = !std::mem::replace(&mut self.refused, true);
                (LinkState::Rejected { wait }, new.then_some(text))
            }
            client::Event::Frame(_) | client::Event::End { .. } => return None,
        })
    }
}

/// Run until `stop` is set or a recording is over and everything has played.
pub fn run(
    config: &Config,
    source: Source,
    transmitter: Option<Transmitter>,
    output: &mut dyn Output,
    log: &mut dyn FnMut(String),
    reports: &Reporter,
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
            reports.report(Report::Link(LinkState::Linking));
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
    // Of the reflector stream that is playing, and of the latest echo.
    let (mut playing, mut echoed) = (None, None);
    let mut radio_error = String::new();
    // Said once, not each time the radio comes or goes.
    let (mut invited, mut advised) = (false, false);
    let mut news = LinkNews::default();
    let mut heard_any = false;
    // Reports from the radio, and how many of `actions` come before each.
    let mut pending = Vec::new();

    while !stop.load(Relaxed) {
        // The page says so if these stop.
        reports.pass();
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
            Some(client::Event::Frame(packet)) => playout.push(now, packet),
            Some(client::Event::End { stream_id, .. }) => playout.close(stream_id),
            Some(event) => {
                let has_address = link.as_ref().is_some_and(Link::has_address);
                if let Some((state, text)) = news.tell(event, &target, has_address) {
                    text.into_iter()
                        .for_each(|text| log(format!("reflector: {text}")));
                    reports.report(Report::Link(state));
                }
            }
            None => {}
        }

        loop {
            match source.events.try_recv() {
                Ok(Heard::Radio(Event::Lsf(lsf)))
                    if air.as_ref().is_some_and(|(air, _)| air.is_own(&lsf)) => {}
                Ok(Heard::Radio(event)) => {
                    heard_any = true;
                    if let Some((air, _)) = &mut air {
                        air.heard(now, &event);
                    }
                    if let Event::Frame { synced, signal, .. } = event {
                        pending.push((actions.len(), Report::RfFrame { synced, signal }));
                    }
                    relay.process(&event, &mut actions);
                }
                Ok(Heard::Connected(radio)) => {
                    let off = match air {
                        Some(_) => "",
                        None => ", transmitter off",
                    };
                    log(format!(
                        "radio: {radio}, listening on {:.4} MHz{off}",
                        config.radio.frequency_mhz
                    ));
                    if !std::mem::replace(&mut invited, true) {
                        log(format!(
                            "radio: ready, key your M17 radio on {:.4} MHz to see it here",
                            config.radio.frequency_mhz
                        ));
                    }
                    pending.push((actions.len(), Report::Radio(RadioState::Up(radio))));
                }
                Ok(Heard::Failed(error)) => {
                    // The same one again is no news for the log.
                    if error != radio_error {
                        log(format!("radio: {error}; trying again"));
                        radio_error.clone_from(&error);
                        if !std::mem::replace(&mut advised, true) {
                            log(format!("radio: {}", config.radio.advice()));
                        }
                    }
                    pending.push((actions.len(), Report::Radio(RadioState::Down(error))));
                }
                Ok(Heard::Overrun) => {
                    log("radio: overrun, samples were lost".into());
                    pending.push((actions.len(), Report::Overrun));
                }
                Ok(Heard::Note(text)) => log(text),
                Ok(Heard::Finished) => {
                    finished = Some(now);
                    log(if heard_any {
                        "recording: finished".into()
                    } else {
                        "recording: finished, no M17 heard; check its format, sample rate and \
                         offset"
                            .into()
                    });
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) if finished.is_some() => break,
                Err(TryRecvError::Disconnected) => return Err("the radio thread died".into()),
            }
        }
        let mut waiting = pending.drain(..).peekable();
        for (i, action) in actions.drain(..).enumerate() {
            while let Some((_, report)) = waiting.next_if(|(before, _)| *before <= i) {
                reports.report(report);
            }
            match action {
                Action::Start(lsf, verdict) => {
                    let fate = match (verdict, &config.reflector) {
                        (Err(why), Some(_)) => refusal(why),
                        (Err(Refusal::Callsign), None) if lsf.dst() == ECHO => {
                            ", no echo: only for your own callsign"
                        }
                        (Ok(()), _) if lsf.dst() == ECHO && air.is_some() => ", echo",
                        (Ok(()), _) if lsf.dst() == ECHO => ", no echo: transmitting is off",
                        (_, None) => "",
                        (_, Some(r)) if r.listen_only => ", not relayed: listen-only link",
                        (Ok(()), _) => ", relaying",
                    };
                    log(format!("RF: {} -> {}{fate}", lsf.src(), lsf.dst()));
                    reports.report_with(|| Report::RfStart {
                        src: lsf.src(),
                        dst: lsf.dst(),
                        fate: match fate.trim_start_matches(", ") {
                            "" => "no reflector",
                            fate => fate,
                        },
                    });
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
                        echoed = Some(lsf);
                    }
                    reports.report(Report::RfEnd { totals, unsent });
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

        waiting.for_each(|(_, report)| reports.report(report));

        // Whose transmission goes on the air now, if it is from the reflector.
        let mut talker = None;
        if air.as_ref().is_some_and(|(air, _)| air.busy(now)) {
            playout.hold(now);
        }
        playout.poll(now, &mut steps);
        for step in steps.drain(..) {
            output.step(&step);
            match &step {
                Step::Start(lsf) => {
                    playing = Some(*lsf);
                    reports.report_with(|| Report::NetStart {
                        src: lsf.src(),
                        dst: lsf.dst(),
                    });
                }
                Step::Frame(frame) => reports.report(Report::NetFrame {
                    missing: frame.is_none(),
                }),
                Step::End => reports.report(Report::NetEnd),
            }
            if let Some((air, _)) = &mut air {
                air.step(now, &step, &mut orders);
                if talker.is_none() && orders.contains(&Order::Key) {
                    talker = playing;
                }
            }
            if step == Step::End
                && let Some(link) = &link
            {
                let total = link.client().dropped();
                if total != dropped {
                    log(format!("reflector: dropped so far {total:?}"));
                    dropped = total;
                    reports.report(Report::Dropped(total));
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
                            reports.report_with(|| Report::Tx {
                                on: true,
                                who: talker.or(echoed).map_or(String::new(), |l: Lsf| l.src()),
                            });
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
                if transmitter.starved() {
                    air.interrupted(now);
                } else {
                    air.finished(now);
                }
                reports.report(Report::Tx {
                    on: false,
                    who: String::new(),
                });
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
    /// Gets a copy of each line.
    reports: Reporter,
    frames: u32,
    missing: u32,
}

impl LogOutput {
    pub fn new(reports: Reporter) -> Self {
        LogOutput {
            reports,
            ..Self::default()
        }
    }

    fn line(&self, text: String) {
        print_line(io::stdout(), &text);
        self.reports.log(&text);
    }
}

impl Output for LogOutput {
    fn step(&mut self, step: &Step) {
        match step {
            Step::Start(lsf) => {
                (self.frames, self.missing) = (0, 0);
                self.line(format!("NET: {} -> {}", lsf.src(), lsf.dst()));
            }
            Step::Frame(frame) => {
                self.frames += 1;
                self.missing += u32::from(frame.is_none());
            }
            Step::End => self.line(format!(
                "NET: end, {:.1} s, {} of {} frames missing",
                f64::from(self.frames) * 0.04,
                self.missing,
                self.frames
            )),
        }
    }
}

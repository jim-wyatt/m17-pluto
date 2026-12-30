//! Connects the parts.

use crate::{
    air::{Air, Order},
    config::{Config, Reflector},
    packets::Fate,
    playout::{Playout, Step},
    print_line,
    relay::{Action, Recorder, Refusal, Relay},
    source::{Heard, Source},
    status::{LinkState, Packet, RadioState, Report, Reporter},
    transmitter::Transmitter,
};
use m17_net::{
    client::{self, Dropped, SendError},
    link::Link,
};
use m17_phy::rx::Event;
use m17_sys::{Lsf, packet::describe};
use std::{
    hash::{BuildHasher, RandomState},
    io,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

/// How often to look at the radio's queue.
const TICK: Duration = Duration::from_millis(5);

/// How often to see whether a watchdog that failed the check is back.
const RECHECK: Duration = Duration::from_secs(300);

/// A pass of the main loop counts as no longer than this. After a longer one, the
/// whole program stood still, or the computer slept: that is nobody's fault.
const PASS: Duration = Duration::from_millis(500);

/// Lines a minute about packets from the reflector.
const MAX_LINES: u32 = 20;

/// Send here to get it back.
const ECHO: &str = "ECHO";
const NO_ECHO: &str = ", no echo: only for plain voice";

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
    /// `None` if the event is not about the link.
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
            client::Event::Frame(_) | client::Event::End { .. } | client::Event::Packet(_) => {
                return None;
            }
        })
    }
}

/// Keeps a reflector that sends one packet after the other from filling the log.
#[derive(Default)]
struct Chatter {
    since: Option<Instant>,
    lines: u32,
}

impl Chatter {
    /// `None` if there were enough of these lines within the last minute, and else
    /// what to add to this one.
    fn line(&mut self, now: Instant) -> Option<&'static str> {
        if self.is_over(now) {
            (self.since, self.lines) = (Some(now), 0);
        }
        self.lines += 1;
        match self.lines {
            ..MAX_LINES => Some(""),
            MAX_LINES => Some("; no more of these for a minute"),
            _ => None,
        }
    }

    fn is_over(&self, now: Instant) -> bool {
        self.since
            .is_none_or(|since| now >= since + Duration::from_secs(60))
    }

    /// Once the minute is over: how many got no line, if any did not.
    fn hidden(&mut self, now: Instant) -> Option<u32> {
        if self.lines <= MAX_LINES || !self.is_over(now) {
            return None;
        }
        Some(std::mem::take(self).lines - MAX_LINES)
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
    let seed = RandomState::new().hash_one(0);
    let mut air = match transmitter {
        Some(transmitter) => {
            let name = config.reflector.as_ref().and_then(|r| r.name.as_deref());
            let air = Air::new(&config.callsign, name, config.transmit.can);
            let mut air = air.map_err(|e| e.to_string())?;
            if config.transmit.packets {
                air = air.with_packets(&config.transmit.packet_types, seed);
            }
            Some((air, transmitter))
        }
        None => None,
    };
    let mut echo = Recorder::default();
    let mut orders = Vec::new();
    let destination = config.reflector.as_ref().and_then(Reflector::destination);
    let mut relay = Relay::new(&config.relay_from(), seed as u16)
        .only_can(config.radio.can)
        .to(destination);
    let mut playout = Playout::new(delay);
    let mut dropped = Dropped::default();
    let (mut actions, mut steps) = (Vec::new(), Vec::new());
    let (mut unsent, mut finished) = (0u32, None);
    let mut keyed = false;
    // Of the reflector stream that is playing, and of the latest echo.
    let (mut playing, mut echoed) = (None, None);
    // The latest link setup of that stream, whose metadata may change.
    let mut meta = None;
    let mut radio_error = String::new();
    // Said once, not each time the radio comes or goes.
    let (mut invited, mut advised) = (false, false);
    let mut news = LinkNews::default();
    let mut chatter = Chatter::default();
    let mut heard_any = false;
    // Reports from the radio, and how many of `actions` come before each.
    let mut pending = Vec::new();
    // The transmitter refuses to start, and when to let it check again.
    let (mut refused, mut check_at) = (false, Instant::now());
    // When a transmitter that does not refuse was last asked to see whether it still can.
    let mut asked_at = Instant::now();
    // The radio was away. Perhaps it has started again, or is another one.
    let mut returned = false;
    // For how long the radio has been silent, while it works, and for how long the
    // transmitter has been on the air.
    let (mut silent, mut sending) = (None, Duration::ZERO);
    let mut last_pass = Instant::now();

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
        let passed = now.saturating_duration_since(last_pass).min(PASS);
        last_pass = now;
        silent = silent.map(|t| t + passed);
        sending += passed;
        if let Some(count) = chatter.hidden(now) {
            log(format!("NET: {count} more packets are not in the log"));
        }
        match event {
            Some(client::Event::Frame(packet)) => playout.push(now, packet),
            Some(client::Event::End { stream_id, .. }) => playout.close(stream_id),
            Some(client::Event::Packet(p)) => {
                let verdict = air.as_mut().map(|(air, _)| air.packet(now, &p));
                let (number, fate) = match verdict {
                    Some(Ok(number)) => (Some(number), "waiting to be transmitted"),
                    Some(Err(why)) => (None, why.text()),
                    None => (None, ""),
                };
                // Few enough may wait that each of them gets a line.
                let line = match number {
                    Some(_) => Some(""),
                    None => chatter.line(now),
                };
                if let Some(end) = line {
                    let (src, dst) = (p.lsf().src(), p.lsf().dst());
                    let comma = if fate.is_empty() { "" } else { ", " };
                    log(format!(
                        "NET: packet {src} -> {dst}, {}{comma}{fate}{end}",
                        describe(p.packet())
                    ));
                    reports.report_with(|| Report::NetPacket {
                        lsf: *p.lsf(),
                        packet: Packet::new(p.packet()),
                        fate: Some(fate).filter(|f| !f.is_empty()),
                        number,
                    });
                }
            }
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
            let heard = source.events.try_recv();
            if heard.is_ok() {
                silent = silent.map(|_| Duration::ZERO);
            }
            match heard {
                Ok(Heard::Alive) => {}
                Ok(Heard::Radio(Event::Lsf(lsf)))
                    if air.as_ref().is_some_and(|(air, _)| air.is_own(&lsf)) => {}
                Ok(Heard::Radio(event)) => {
                    heard_any = true;
                    if let Some((air, _)) = &mut air {
                        air.heard(now, &event);
                    }
                    if let Event::Frame { synced, signal, .. }
                    | Event::PacketFrame { synced, signal } = event
                    {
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
                    returned = std::mem::replace(&mut invited, true);
                    if !returned {
                        log(format!(
                            "radio: ready, key your M17 radio on {:.4} MHz to see it here",
                            config.radio.frequency_mhz
                        ));
                    }
                    pending.push((actions.len(), Report::Radio(RadioState::Up(radio))));
                    silent = Some(Duration::ZERO);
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
                    silent = None;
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
        if silent.is_some_and(|t| t > source.patience) {
            abort("nothing comes from the radio's thread any more", log);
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
                        (Ok(()), _) if lsf.dst() == ECHO && !lsf.is_plain_voice() => NO_ECHO,
                        (Err(Refusal::Callsign), None) if lsf.dst() == ECHO => {
                            ", no echo: only for your own callsign"
                        }
                        (Err(Refusal::Can), None) if lsf.dst() == ECHO => {
                            ", no echo: another channel access number"
                        }
                        (Ok(()), _) if lsf.dst() == ECHO && refused => {
                            ", no echo: transmitting is refused"
                        }
                        (Ok(()), _) if lsf.dst() == ECHO && air.is_some() => ", echo",
                        (Ok(()), _) if lsf.dst() == ECHO => ", no echo: transmitting is off",
                        (_, None) => "",
                        (_, Some(r)) if r.listen_only => ", not relayed: listen-only link",
                        (Ok(()), _) => ", relaying",
                    };
                    log(format!("RF: {}{fate}", route(&lsf)));
                    let fate = told(fate);
                    reports.report(Report::RfStart { lsf, fate });
                }
                Action::Meta(lsf) => reports.report(Report::RfMeta(lsf)),
                Action::Send(p) if p.lsf.dst() == ECHO => echo.push(&p),
                Action::Send(p) => {
                    if let Some(link) = &mut link {
                        match link.send_frame(p.stream_id, &p.lsf, p.frame_number, &p.payload) {
                            Ok(()) | Err(SendError::ListenOnly) => {}
                            Err(SendError::NotLinked) => unsent += 1,
                        }
                    }
                }
                Action::Packet(packet, datagram) => {
                    let fate = match (datagram, &mut link) {
                        (_, None) => "",
                        (Err(why), _) => refusal(why),
                        (Ok(d), _) if d.lsf().dst() == ECHO => NO_ECHO,
                        (Ok(d), Some(link)) => match link.send_packet(&d) {
                            Ok(()) => ", sent to the reflector",
                            Err(SendError::ListenOnly) => ", not relayed: listen-only link",
                            Err(SendError::NotLinked) => ", not relayed: no link",
                        },
                    };
                    log(format!("RF: packet, {}{fate}", describe(&packet)));
                    reports.report_with(|| Report::RfPacket {
                        packet: Some(Packet::new(&packet)),
                        fate: told(fate),
                    });
                }
                Action::Damaged => {
                    log("RF: packet damaged, nothing of it is used".into());
                    let fate = "damaged";
                    reports.report(Report::RfPacket { packet: None, fate });
                }
                Action::Cut(why) => {
                    let why = match why {
                        Refusal::Gateway => {
                            "stopped relaying: sent by another hotspot or a repeater"
                        }
                        _ => "stopped relaying: longer than 180 s",
                    };
                    log(format!("RF: {why}"));
                    reports.report(Report::RfCut(why));
                }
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
                    meta = Some(*lsf);
                    reports.report(Report::NetStart(*lsf));
                }
                Step::Frame(frame) => {
                    if let Some(lsf) = frame.map(|f| f.lsf).filter(|lsf| meta != Some(*lsf)) {
                        meta = Some(lsf);
                        reports.report(Report::NetMeta(lsf));
                    }
                    let missing = frame.is_none();
                    reports.report(Report::NetFrame { missing });
                }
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
            air.set_voice_waits(playout.next_due().is_some());
            air.poll(now, &mut orders);
            for order in orders.drain(..) {
                match order {
                    Order::Note(text) => log(text),
                    order => {
                        if order == Order::Key {
                            source.set_deaf(true);
                            keyed = true;
                            sending = Duration::ZERO;
                            reports.report_with(|| Report::Tx {
                                on: true,
                                who: match air.packet_from() {
                                    Some(from) => from.into(),
                                    None => {
                                        talker.or(echoed).map_or(String::new(), |l: Lsf| l.src())
                                    }
                                },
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
                if transmitter.complete() {
                    air.completed(now);
                } else if transmitter.starved() {
                    air.interrupted(now);
                } else {
                    air.finished(now);
                }
                reports.report(Report::Tx {
                    on: false,
                    who: String::new(),
                });
            }
            if keyed && sending > transmitter.patience {
                abort("the transmitter's thread does not come to an end", log);
            }
            let was = std::mem::replace(&mut refused, !keyed && transmitter.refused());
            if refused && !was {
                check_at = now + RECHECK;
            }
            // What was seen of the watchdog before the radio was away proves nothing,
            // so this does not wait for a pause.
            if (returned && !keyed) || (refused && now >= check_at && !air.busy(now)) {
                transmitter.send(Order::Check);
                returned = false;
                check_at = now + RECHECK;
            }
            // Only while the radio is there, and nobody is heard or about to be sent.
            let waits = playout.next_due().is_some() || air.busy(now);
            if now.saturating_duration_since(asked_at) >= transmitter.pause
                && !(keyed || refused || waits || silent.is_none())
            {
                transmitter.send(Order::Recheck);
                asked_at = now;
            }
            air.set_refused(refused);
            for fate in air.fates() {
                let Fate { number, text, .. } = fate;
                if !fate.sent {
                    log(format!("TX: the packet from {} is {text}", fate.from));
                }
                reports.report(Report::NetPacketFate { number, fate: text });
            }
            reports.set_refused(refused);
            reports.set_resting(air.resting());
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

/// Ends the program without waiting for a thread that hangs, as a normal end would.
/// The watchdog on the board then switches the transmitter off, and the keeper in
/// device/hotspot.sh starts the program again.
fn abort(why: &str, log: &mut dyn FnMut(String)) -> ! {
    log(format!("hotspot: {why}, so the program ends here"));
    std::process::abort()
}

/// From whom, to whom, and what is out of the ordinary about it.
fn route(lsf: &Lsf) -> String {
    let mut text = format!("{} -> {}", lsf.src(), lsf.dst());
    if lsf.can() != 0 {
        text += &format!(", CAN {}", lsf.can());
    }
    let kind = lsf.kind();
    if !["voice", "packet"].contains(&&*kind) {
        text += &format!(", {kind}");
    }
    text
}

/// For the status page.
fn told(fate: &'static str) -> &'static str {
    match fate.trim_start_matches(", ") {
        "" => "no reflector",
        fate => fate,
    }
}

fn refusal(why: Refusal) -> &'static str {
    match why {
        Refusal::Callsign => ", not relayed: callsign is not in relay_from",
        Refusal::Encrypted => ", not relayed: encrypted",
        Refusal::Gateway => ", not relayed: sent by another hotspot or a repeater",
        Refusal::Can => ", not relayed: another channel access number",
        Refusal::Unknown => ", not relayed: unknown kind of stream",
        Refusal::NoType => ", not relayed: no valid type or nothing in it",
        Refusal::TooLong => ", not relayed: longer than 180 s",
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
                self.line(format!("NET: {}", route(lsf)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{source::Heard::*, transmitter::Sink};
    use m17_phy::{Complex32, rx::Signal};
    use m17_sys::{StreamFrame, TYPE_VOICE_STREAM};
    use std::{
        process::Command,
        sync::{Arc, Mutex, mpsc::SyncSender},
        thread::sleep,
    };

    const MS: Duration = Duration::from_millis(1);

    /// What it logs until the recording is over, or the test has seen enough.
    fn log_of(
        source: Source,
        transmitter: Option<Transmitter>,
        mut watch: impl FnMut(&str, &AtomicBool),
    ) -> Vec<String> {
        let config = Config::parse("callsign = \"W1AW\"").unwrap();
        let (stop, mut lines) = (AtomicBool::new(false), Vec::new());
        let mut log = |line: String| {
            print_line(io::stdout(), &line);
            watch(&line, &stop);
            lines.push(line);
        };
        run(
            &config,
            source,
            transmitter,
            &mut LogOutput::default(),
            &mut log,
            &Reporter::none(),
            &stop,
        )
        .unwrap();
        lines
    }

    #[test]
    fn a_flood_of_packets_is_counted_and_not_listed() {
        let mut chatter = Chatter::default();
        let start = Instant::now();
        let lines: Vec<_> = (0..10_000).map(|n| chatter.line(start + n * MS)).collect();
        assert_eq!(lines.iter().flatten().count(), 20);
        assert!(lines[19].unwrap().contains("no more of these"));
        // Without another one, and once.
        assert_eq!(chatter.hidden(start + 59_999 * MS), None);
        assert_eq!(chatter.hidden(start + 60_000 * MS), Some(9980));
        assert_eq!(chatter.hidden(start + 60_001 * MS), None);
        assert_eq!(chatter.line(start + 60_002 * MS), Some(""));
        assert_eq!(chatter.hidden(start + 200_000 * MS), None);
    }

    /// The hotspot's user asks for an echo.
    fn echo(send: &SyncSender<Heard>) {
        let lsf = Lsf::new("W1AW", ECHO, TYPE_VOICE_STREAM).unwrap();
        send.send(Radio(Event::Lsf(lsf))).unwrap();
        for frame_number in 0..5 {
            let frame = StreamFrame {
                frame_number,
                payload: [0; 16],
                lich: None,
                metric: 0,
            };
            let signal = Signal {
                offset_hz: 0.0,
                deviation_hz: 2400.0,
            };
            let synced = true;
            let frame = Event::Frame {
                frame,
                synced,
                signal,
            };
            send.send(Radio(frame)).unwrap();
        }
        let end = Event::End { timed_out: false };
        send.send(Radio(end)).unwrap();
    }

    /// Runs one of the tests below in a process of its own, where it does what it
    /// must not do here: hang. That has to end the process, and say why.
    fn hangs(test: &str, why: &str) -> bool {
        const HANG: &str = "HOTSPOT_TEST_HANGS";
        if std::env::var_os(HANG).is_some() {
            return true;
        }
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "--nocapture", test]).env(HANG, "1");
        let mut child = child.stdout(std::process::Stdio::piped()).spawn().unwrap();
        let deadline = Instant::now() + 20_000 * MS;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                child.kill().unwrap();
                panic!("it hangs");
            }
            sleep(10 * MS);
        }
        let output = child.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(!output.status.success() && said.contains(why), "{said}");
        false
    }

    #[test]
    fn a_transmitter_that_hangs_ends_the_program() {
        struct Stuck;
        impl Sink for Stuck {
            fn start(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                loop {
                    std::thread::park();
                }
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let name = "run::tests::a_transmitter_that_hangs_ends_the_program";
        if hangs(name, "the transmitter's thread does not come to an end") {
            let source = Source::spawn(|send, _| {
                echo(send);
                loop {
                    std::thread::park();
                }
            });
            let mut transmitter = Transmitter::with_limit(Box::new(Stuck), 200 * MS);
            transmitter.patience = 500 * MS;
            log_of(source, Some(transmitter), |_, _| ());
        }
    }

    #[test]
    fn a_receiver_that_hangs_ends_the_program() {
        let name = "run::tests::a_receiver_that_hangs_ends_the_program";
        if hangs(name, "nothing comes from the radio's thread any more") {
            let mut source = Source::spawn(|send, _| {
                send.send(Connected("a radio".into())).unwrap();
                loop {
                    std::thread::park();
                }
            });
            source.patience = 300 * MS;
            log_of(source, None, |_, _| ());
        }
    }

    /// A radio that comes back may be one without a watchdog.
    #[test]
    fn a_radio_that_comes_back_is_checked_before_anything_is_sent() {
        /// Has started, and was checked. The check fails.
        struct Exchanged(Arc<Mutex<(u32, u32)>>);
        impl Sink for Exchanged {
            fn start(&mut self) -> io::Result<()> {
                self.0.lock().unwrap().0 += 1;
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn refusal(&self) -> Option<String> {
                (self.0.lock().unwrap().1 > 0).then(|| "no watchdog".into())
            }
            fn check(&mut self) {
                self.0.lock().unwrap().1 += 1;
            }
        }
        let state = Arc::default();
        let sink = Exchanged(Arc::clone(&state));
        let seen = Arc::clone(&state);
        let source = Source::spawn(move |send, switches| {
            send.send(Connected("a radio".into())).unwrap();
            sleep(300 * MS);
            // The first time, the start of the program has just checked it.
            assert_eq!(*seen.lock().unwrap(), (0, 0));
            send.send(Failed("gone".into())).unwrap();
            send.send(Connected("a radio".into())).unwrap();
            sleep(300 * MS);
            echo(send);
            while !switches.stop.load(Relaxed) {
                sleep(5 * MS);
            }
        });
        let transmitter = Transmitter::with_limit(Box::new(sink), 180_000 * MS);
        log_of(source, Some(transmitter), |line, stop| {
            stop.fetch_or(line.contains("no echo: transmitting is refused"), Relaxed);
        });
        assert_eq!(*state.lock().unwrap(), (0, 1));
    }

    /// So that a transmission after a long pause does not find an old proof. Not while
    /// somebody is heard, nor while the radio is away.
    #[test]
    fn a_transmitter_that_rests_is_asked_now_and_then() {
        struct Resting(Arc<Mutex<u32>>);
        impl Sink for Resting {
            fn start(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn recheck(&mut self, _wanted: &dyn Fn() -> bool) {
                *self.0.lock().unwrap() += 1;
            }
        }
        let count: Arc<Mutex<u32>> = Arc::default();
        let seen = Arc::clone(&count);
        let source = Source::spawn(move |send, _| {
            let during = |what: &dyn Fn()| {
                let before = *seen.lock().unwrap();
                what();
                *seen.lock().unwrap() - before
            };
            // It is not there yet.
            assert_eq!(during(&|| sleep(400 * MS)), 0);
            send.send(Connected("a radio".into())).unwrap();
            assert!((2..=8).contains(&during(&|| sleep(900 * MS))));
            // Somebody else's, whose every frame is heard.
            let lsf = Lsf::new("N0CALL", "@ALL", TYPE_VOICE_STREAM).unwrap();
            let talk = || {
                for _ in 0..10 {
                    send.send(Radio(Event::Lsf(lsf))).unwrap();
                    sleep(50 * MS);
                }
            };
            // One may have been on its way.
            assert!(during(&talk) <= 1);
            let end = Event::End { timed_out: false };
            send.send(Radio(end)).unwrap();
            assert!(during(&|| sleep(900 * MS)) >= 1);
            send.send(Finished).unwrap();
        });
        let sink = Resting(Arc::clone(&count));
        let mut transmitter = Transmitter::with_limit(Box::new(sink), 180_000 * MS);
        transmitter.pause = 200 * MS;
        let lines = log_of(source, Some(transmitter), |_, _| ());
        // The source has come to its end, and not in a panic.
        let end = lines.last().unwrap();
        assert!(end.contains("recording: finished"), "{end}");
    }

    /// The time counts from the start of a transmission, not of the program.
    #[test]
    fn a_transmitter_that_waited_long_does_not_hang() {
        struct Quick;
        impl Sink for Quick {
            fn start(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let source = Source::spawn(|send, switches| {
            sleep(2500 * MS);
            echo(send);
            while !switches.stop.load(Relaxed) {
                sleep(5 * MS);
            }
        });
        let mut transmitter = Transmitter::with_limit(Box::new(Quick), 180_000 * MS);
        transmitter.patience = 2000 * MS;
        log_of(source, Some(transmitter), |line, stop| {
            stop.fetch_or(line.contains("TX: end"), Relaxed);
        });
    }

    /// Neither a radio that is away, nor a recording, nor a program that stood still
    /// itself.
    #[test]
    fn silence_with_a_reason_is_no_hang() {
        let script = |script: fn(&SyncSender<Heard>)| {
            let mut source = Source::spawn(move |send, _| {
                script(send);
                send.send(Finished).unwrap();
            });
            source.patience = 900 * MS;
            source
        };
        let lost = script(|send| {
            send.send(Connected("a radio".into())).unwrap();
            for _ in 0..10 {
                sleep(100 * MS);
                send.send(Alive).unwrap();
            }
            send.send(Failed("gone".into())).unwrap();
            sleep(1000 * MS);
        });
        let recording = script(|_| sleep(1000 * MS));
        let paused = script(|send| {
            send.send(Connected("a radio".into())).unwrap();
            sleep(1600 * MS);
            send.send(Failed("gone".into())).unwrap();
        });
        std::thread::scope(|s| {
            s.spawn(|| log_of(lost, None, |_, _| ()));
            s.spawn(|| log_of(recording, None, |_, _| ()));
            s.spawn(|| {
                log_of(paused, None, |line, _| {
                    if line.contains("ready") {
                        sleep(1500 * MS);
                    }
                })
            });
        });
    }

    #[test]
    fn a_refused_transmitter_is_checked_when_the_radio_is_back() {
        /// Refuses after its first transmission. The second check passes.
        struct Refusing(Arc<Mutex<(u32, u32)>>);
        impl Sink for Refusing {
            fn start(&mut self) -> io::Result<()> {
                self.0.lock().unwrap().0 += 1;
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn refusal(&self) -> Option<String> {
                let (starts, checks) = *self.0.lock().unwrap();
                (starts == 1 && checks < 2).then(|| "no proof".into())
            }
            fn check(&mut self) {
                self.0.lock().unwrap().1 += 1;
            }
        }
        let source = Source::spawn(|send, switches| {
            send.send(Connected("a radio".into())).unwrap();
            echo(send);
            sleep(1500 * MS);
            echo(send);
            sleep(1000 * MS);
            send.send(Connected("a radio".into())).unwrap();
            while !switches.stop.load(Relaxed) {
                sleep(5 * MS);
            }
        });
        let state = Arc::default();
        let sink = Refusing(Arc::clone(&state));
        let transmitter = Transmitter::with_limit(Box::new(sink), 180_000 * MS);
        let lines = log_of(source, Some(transmitter), |line, stop| {
            stop.fetch_or(line.contains("works again"), Relaxed);
        });
        let position = |text: &str| {
            let found = lines.iter().position(|l| l.contains(text));
            found.unwrap_or_else(|| panic!("no {text:?} in {lines:#?}"))
        };
        let refused = position("transmitting is refused until");
        let echo = position("no echo: transmitting is refused");
        assert!(refused < echo && echo < position("works again"));
        // The second echo is not made up for.
        assert_eq!(*state.lock().unwrap(), (1, 2));
    }
}

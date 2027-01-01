//! Connects the parts.

use crate::{
    air::{Air, Order},
    config::{Config, Reflector},
    packets::Fate,
    playout::{Playout, Step},
    print_line,
    recheck::{RECHECK, Recheck},
    relay::{Action, Recorder, Refusal, Relay},
    source::{Heard, Source},
    status::{LinkState, Packet, RadioState, Report, Reporter},
    transmitter::Transmitter,
    txguard::{News, TxGuard, Why},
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
    sync::mpsc::{TryRecvError, channel},
    thread,
    time::{Duration, Instant},
};

/// The exit code of a hotspot that has ended because the board's transmit guard has cut the
/// radio's supply. Whoever starts it can switch the supply off and on before the next start.
pub const SUPPLY_CUT: u8 = 75;

/// How long the transmitter and then the receiver may take to end without a supply. Either may
/// have to wait for a radio that is gone.
const LEAVE: [Duration; 2] = [Duration::from_secs(3), Duration::from_secs(5)];

/// Why the hotspot has ended, and its exit code.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub why: String,
    pub code: u8,
}

impl Failure {
    /// The guard has cut the radio's supply.
    pub fn without_supply() -> Self {
        Failure {
            why: format!(
                "the board's transmit guard has cut the radio's supply. It has to be switched off \
                 and on before the next start, see docs/troubleshooting.md (exit code {SUPPLY_CUT})"
            ),
            code: SUPPLY_CUT,
        }
    }
}

impl From<String> for Failure {
    fn from(why: String) -> Self {
        Failure { why, code: 1 }
    }
}

impl From<&str> for Failure {
    fn from(why: &str) -> Self {
        String::from(why).into()
    }
}

/// How often to look at the radio's queue.
const TICK: Duration = Duration::from_millis(5);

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

/// The same for what a board's transmit guard says. That it switched the transmitter off is
/// counted apart, so that nothing else hides it.
#[derive(Default)]
struct Complaints {
    trips: Chatter,
    others: Chatter,
}

impl Complaints {
    fn line(&mut self, now: Instant, news: News) -> Option<&'static str> {
        match news {
            News::Trouble { tripped: true, .. } => self.trips.line(now),
            _ => self.others.line(now),
        }
    }

    fn hidden(&mut self, now: Instant) -> impl Iterator<Item = String> {
        let trips = self.trips.hidden(now);
        let others = self.others.hidden(now);
        let trips =
            trips.map(|count| format!("guard: it switched the transmitter off {count} more times"));
        let others = others.map(|count| format!("guard: {count} more lines are not in the log"));
        trips.into_iter().chain(others)
    }
}

/// Run until `stop` is set or a recording is over and everything has played, or the board's guard
/// has cut the radio's supply.
pub fn run(
    config: &Config,
    source: Source,
    transmitter: Option<Transmitter>,
    output: &mut dyn Output,
    log: &mut dyn FnMut(String),
    reports: &Reporter,
    stop: &AtomicBool,
) -> Result<(), Failure> {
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
    // Of the board's transmit guard: what was said last, and why it holds the transmitter
    // back.
    let (mut guarded, mut held) = (News::Nothing, None::<String>);
    let mut complaints = Complaints::default();
    // It does not know what was written to the radio. When that was last written anew at
    // once, and whether it is to be now.
    let (mut rewritten, mut missed) = (None::<Instant>, false);
    // It has switched the transmitter off, and when to write them once more: it waits for that,
    // and what ended the transmission may have been lost.
    let mut tripped = None::<Instant>;
    let mut heard_any = false;
    // Reports from the radio, and how many of `actions` come before each.
    let mut pending = Vec::new();
    // The transmitter refuses to start, and when to let it check again. Without a watchdog,
    // each check has the transmitter's oscillator on for up to 2 s.
    let first = (air.as_ref()).map_or(RECHECK, |(_, transmitter)| transmitter.recheck);
    let (mut refused, mut recheck) = (false, Recheck::new(Instant::now(), first));
    // When a transmitter that does not refuse was last asked to see whether it still can.
    let mut asked_at = Instant::now();
    // The radio was away. Perhaps it has started again, or is another one. Or it is known
    // only now whether it may transmit.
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
        complaints.hidden(now).for_each(&mut *log);
        if let Some(guard) = &source.guard {
            // The check writes the registers anew. More of them follow as after any refusal, and
            // no sooner if the guard changes its mind all the time.
            let long_ago = rewritten.is_none_or(|at| now >= at + first);
            let news = guard.news(now);
            let before = std::mem::replace(&mut guarded, news);
            if news != before {
                let text = guard.tell(news);
                if !news.repeats(before)
                    && let Some(end) = complaints.line(now, news)
                {
                    let said = text.as_deref().unwrap_or("all is well again");
                    log(format!("guard: {said}{end}"));
                }
                reports.report(Report::Guard(text));
                let unknown = matches!(
                    news,
                    News::Trouble {
                        why: Why::Spi | Why::Level,
                        ..
                    }
                );
                missed |= unknown && long_ago;
                let trips = |news| matches!(news, News::Trouble { tripped: true, .. });
                if !trips(news) {
                    tripped = None;
                } else if !trips(before)
                    && let Some((_, transmitter)) = &air
                {
                    tripped = Some(now + transmitter.trip);
                }
            }
            if tripped.is_some_and(|at| now >= at) {
                tripped = None;
                missed |= long_ago;
            }
            // The first such line has ended the transmission.
            if guard.has_cut(now) {
                log(
                    "hotspot: the board's transmit guard has cut the radio's supply, and \
                     goes on saying so, so the program ends here"
                        .into(),
                );
                leave(air.map(|(_, transmitter)| transmitter), source, LEAVE);
                return Err(Failure::without_supply());
            }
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
                Ok(Heard::Judged) => returned = true,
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
                    if let Some(why) = &held {
                        log(format!("TX: {} has to wait: {why}", lsf.src()));
                    }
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
            held = (transmitter.guard.as_ref()).and_then(|guard| guard.refusal(now));
            let refuses = transmitter.refused() || held.is_some();
            let was = std::mem::replace(&mut refused, !keyed && refuses);
            // There is nothing to check without a supply.
            let supplied = !(transmitter.guard.as_ref()).is_some_and(|guard| guard.stuck(now));
            // Nor can a check change what else the board's guard holds against transmitting.
            let writes = (transmitter.guard.as_ref()).is_some_and(TxGuard::wants_a_write);
            let helps = transmitter.refused() || writes;
            if refused && !was {
                recheck.refused(now, !transmitter.refused());
            }
            // What was seen of the watchdog before the radio was away proves nothing,
            // so this does not wait for a pause.
            if returned && !keyed && supplied {
                transmitter.send(Order::Check);
                (returned, missed) = (false, false);
                recheck.anew(now);
            } else if missed && !keyed && supplied {
                transmitter.send(Order::Check);
                (rewritten, missed) = (Some(now), false);
                recheck.refused(now, true);
            } else if refused && now >= recheck.at && !air.busy(now) && supplied && helps {
                transmitter.send(Order::Check);
                recheck.again(now);
            }
            // Only while the radio is there, and nobody is heard or about to be sent.
            let waits = playout.next_due().is_some() || air.busy(now);
            if now.saturating_duration_since(asked_at) >= transmitter.pause
                && !(keyed || transmitter.refused() || waits || silent.is_none())
                && supplied
            {
                transmitter.send(Order::Recheck);
                asked_at = now;
            }
            air.set_refused(refused);
            if let Some(guard) = &transmitter.guard {
                air.set_counted(guard.used());
            }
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

/// Ends both as at any end, the transmitter first, but waits for each only so long. The end of the
/// program does the rest: it takes the radio away from a thread that hangs.
fn leave(
    transmitter: Option<Transmitter>,
    source: Source,
    [for_transmitter, for_source]: [Duration; 2],
) {
    // The sign for the end is that nobody can send any more.
    let (sending, sent) = channel::<()>();
    thread::spawn(move || {
        drop(transmitter);
        drop(sending);
    });
    let _ = sent.recv_timeout(for_transmitter);
    let (listening, listened) = channel::<()>();
    thread::spawn(move || {
        drop(source);
        drop(listening);
    });
    let _ = listened.recv_timeout(for_source);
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
    use crate::{
        source::{Heard::*, Switches},
        transmitter::Sink,
        txguard::Line,
    };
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
            stop.fetch_or(line.contains("the transmit watchdog works"), Relaxed);
        });
        let position = |text: &str| {
            let found = lines.iter().position(|l| l.contains(text));
            found.unwrap_or_else(|| panic!("no {text:?} in {lines:#?}"))
        };
        let refused = position("transmitting is refused until");
        let echo = position("no echo: transmitting is refused");
        assert!(refused < echo && echo < position("the transmit watchdog works"));
        // The second echo is not made up for.
        assert_eq!(*state.lock().unwrap(), (1, 2));
    }

    /// A sink that counts its starts and its checks, and a board whose guard says every 50 ms
    /// what `said` holds.
    struct Guarded {
        counts: Arc<Mutex<(u32, u32)>>,
        said: Arc<Mutex<&'static str>>,
        guard: TxGuard,
        /// Of the transmitter: `recheck` and `trip`.
        pauses: Option<[Duration; 2]>,
    }

    impl Sink for Arc<Mutex<(u32, u32)>> {
        fn start(&mut self) -> io::Result<()> {
            self.lock().unwrap().0 += 1;
            Ok(())
        }
        fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
            Ok(())
        }
        fn stop(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn check(&mut self) {
            self.lock().unwrap().1 += 1;
        }
    }

    impl Guarded {
        fn new() -> Self {
            let said = Arc::new(Mutex::new("state=ready why=none used=0"));
            let guard = TxGuard::new("/dev/ttyS9", Instant::now());
            let (weak, to) = (Arc::downgrade(&said), guard.clone());
            std::thread::spawn(move || {
                while let Some(said) = weak.upgrade() {
                    let text = format!("G1 {} clock=32000000", said.lock().unwrap());
                    let sum = text.bytes().fold(0, |x, b| x ^ b);
                    let line = Line::parse(format!("{text}*{sum:02x}").as_bytes());
                    to.hear(Instant::now(), line.unwrap());
                    sleep(50 * MS);
                }
            });
            let counts = Arc::default();
            Guarded {
                counts,
                said,
                guard,
                pauses: None,
            }
        }

        fn with_pauses(recheck: Duration, trip: Duration) -> Self {
            Guarded {
                pauses: Some([recheck, trip]),
                ..Self::new()
            }
        }

        /// Follows a script. It gets what to say things to, and what counts.
        fn log(
            self,
            script: impl FnOnce(&SyncSender<Heard>, &dyn Fn(&'static str), &dyn Fn() -> (u32, u32))
            + Send
            + 'static,
        ) -> Vec<String> {
            let sink = Box::new(self.counts.clone());
            let mut transmitter = Transmitter::with_limit(sink, 180_000 * MS);
            transmitter.guard = Some(self.guard.clone());
            if let Some([recheck, trip]) = self.pauses {
                (transmitter.recheck, transmitter.trip) = (recheck, trip);
            }
            let guard = self.guard.clone();
            let mut source = Source::spawn(move |send, switches| {
                let say = |text| {
                    *self.said.lock().unwrap() = text;
                    sleep(200 * MS);
                };
                sleep(200 * MS);
                send.send(Connected("a radio".into())).unwrap();
                script(send, &say, &|| *self.counts.lock().unwrap());
                send.send(Finished).unwrap();
                // The guard goes on.
                while !switches.stop.load(Relaxed) {
                    sleep(5 * MS);
                }
            });
            source.guard = Some(guard);
            log_of(source, Some(transmitter), |_, _| ())
        }
    }

    #[test]
    fn a_guard_that_has_tripped_holds_back_what_comes_and_is_told_once() {
        let lines = Guarded::new().log(|send, say, counts| {
            say("state=trip why=heartbeat used=0");
            // The same for a while.
            sleep(500 * MS);
            echo(send);
            sleep(1000 * MS);
            assert_eq!(counts(), (0, 0));
            say("state=ready why=none used=0");
            echo(send);
            sleep(1500 * MS);
            assert_eq!(counts(), (1, 0));
        });
        let told: Vec<_> = lines.iter().filter(|l| l.starts_with("guard: ")).collect();
        let tripped = "guard: it switched the transmitter off: no sign of life from the hotspot \
                       (heartbeat)";
        assert_eq!(told, [tripped, "guard: all is well again"]);
        let echoes: Vec<_> = lines.iter().filter(|l| l.contains("ECHO")).collect();
        assert!(echoes[0].contains("no echo: transmitting is refused"));
        assert!(echoes[1].ends_with(", echo"));
    }

    /// The check writes the registers anew.
    #[test]
    fn a_guard_that_does_not_know_a_register_gets_a_check() {
        for why in ["state=ready why=spi used=0", "state=ready why=level used=0"] {
            let lines = Guarded::new().log(move |_, say, counts| {
                // As before the first transmission.
                say("state=ready why=freq used=0");
                assert_eq!(counts(), (0, 0));
                say(why);
                sleep(500 * MS);
                assert_eq!(counts(), (0, 1));
            });
            let told = lines.iter().filter(|l| l.starts_with("guard: "));
            assert_eq!(told.count(), 1, "{lines:?}");
        }
    }

    /// Nothing is written for it, and it is over at once.
    #[test]
    fn a_switch_on_the_board_holds_back_what_comes_until_it_is_on_again() {
        let lines = Guarded::new().log(|send, say, counts| {
            say("state=ready why=switch used=0");
            echo(send);
            sleep(1000 * MS);
            assert_eq!(counts(), (0, 0));
            say("state=ready why=none used=0");
            echo(send);
            sleep(1500 * MS);
            assert_eq!(counts(), (1, 0));
        });
        let told: Vec<_> = lines.iter().filter(|l| l.starts_with("guard: ")).collect();
        let off = "guard: transmitting is switched off on the board (switch)";
        assert_eq!(told, [off, "guard: all is well again"]);
    }

    #[test]
    fn without_a_supply_nothing_is_tried_again() {
        Guarded::new().log(|send, say, counts| {
            say("state=trip why=stuck used=0");
            // The radio is measured, or comes back.
            send.send(Judged).unwrap();
            send.send(Failed("gone".into())).unwrap();
            send.send(Connected("a radio".into())).unwrap();
            echo(send);
            sleep(500 * MS);
            assert_eq!(counts(), (0, 0));
            say("state=ready why=none used=0");
            sleep(200 * MS);
            assert_eq!(counts(), (0, 1));
        });
    }

    #[test]
    fn the_time_on_the_air_that_a_guard_counted_counts_here() {
        let lines = Guarded::new().log(|send, say, counts| {
            say("state=ready why=none used=600");
            echo(send);
            sleep(1000 * MS);
            assert_eq!(counts(), (0, 0));
        });
        let rest = "TX: on the air for 10 of the last 15 minutes";
        assert!(lines.iter().any(|l| l.starts_with(rest)), "{lines:?}");
    }

    /// At once, but then only now and then, however often the guard changes its mind.
    #[test]
    fn a_guard_that_misses_registers_all_the_time_gets_one_check() {
        Guarded::new().log(|_, say, counts| {
            for _ in 0..8 {
                say("state=ready why=spi used=0");
                say("state=ready why=none used=0");
            }
            assert_eq!(counts(), (0, 1));
        });
    }

    /// The write that ended the transmission may have been lost, and it waits for one.
    #[test]
    fn a_guard_that_has_tripped_gets_one_more_check() {
        let (rare, soon) = (600_000 * MS, 600 * MS);
        Guarded::with_pauses(rare, soon).log(move |send, say, counts| {
            // This one is over before.
            say("state=trip why=time used=0");
            say("state=ready why=none used=0");
            sleep(2 * soon);
            assert_eq!(counts(), (0, 0));
            say("state=trip why=time used=0");
            assert_eq!(counts(), (0, 0));
            let deadline = Instant::now() + 10_000 * MS;
            while counts().1 == 0 {
                assert!(Instant::now() < deadline, "it waits for ever");
                sleep(10 * MS);
            }
            say("state=ready why=none used=0");
            echo(send);
            sleep(1000 * MS);
            assert_eq!(counts(), (1, 1));
            // Again and again, and then for long.
            for _ in 0..3 {
                say("state=trip why=time used=0");
                sleep(2 * soon);
                assert_eq!(counts(), (1, 1));
                say("state=ready why=none used=0");
            }
        });
        // Only a start of the board helps.
        Guarded::with_pauses(rare, soon).log(move |_, say, counts| {
            say("state=trip why=stuck used=0");
            sleep(2 * soon);
            assert_eq!(counts(), (0, 0));
        });
        let sink = Box::new(Arc::<Mutex<_>>::default());
        let transmitter = Transmitter::with_limit(sink, 180_000 * MS);
        assert_eq!(transmitter.trip, 11_000 * MS);
        assert_eq!(transmitter.recheck, 300_000 * MS);
    }

    /// How a hotspot ends whose guard says these, one every 50 ms and the last one on and on, what it
    /// logs, and after what time. Somebody stops it after 2 s.
    fn ended(
        said: &[&str],
        transmitter: Option<Transmitter>,
        work: impl FnOnce(&SyncSender<Heard>, &Switches) + Send + 'static,
    ) -> (Result<(), Failure>, Vec<String>, Duration) {
        let guard = TxGuard::new("/dev/ttyS9", Instant::now());
        let mut source = Source::spawn(work);
        source.guard = Some(guard.clone());
        let transmitter = transmitter.map(|mut transmitter| {
            transmitter.guard = Some(guard.clone());
            transmitter
        });
        let config = Config::parse("callsign = \"W1AW\"").unwrap();
        let (stop, start, mut lines) = (AtomicBool::new(false), Instant::now(), Vec::new());
        let parsed = said.iter().map(|said| {
            let text = format!("G1 {said} used=0 clock=32000000");
            let sum = text.bytes().fold(0, |x, b| x ^ b);
            Line::parse(format!("{text}*{sum:02x}").as_bytes()).unwrap()
        });
        let parsed: Vec<_> = parsed.collect();
        let (result, after) = std::thread::scope(|scope| {
            scope.spawn(|| {
                for n in 0..40 {
                    guard.hear(Instant::now(), *parsed.get(n).or(parsed.last()).unwrap());
                    sleep(50 * MS);
                }
                stop.store(true, Relaxed);
            });
            let result = run(
                &config,
                source,
                transmitter,
                &mut LogOutput::default(),
                &mut |line| lines.push(line),
                &Reporter::none(),
                &stop,
            );
            (result, start.elapsed())
        });
        (result, lines, after)
    }

    const CUT: &str = "state=reset why=supply supply=cut";

    /// Until it is told to stop.
    fn listens(_: &SyncSender<Heard>, switches: &Switches) {
        while !switches.stop.load(Relaxed) {
            sleep(5 * MS);
        }
    }

    /// The radio is gone for a hotspot that only receives, too.
    #[test]
    fn a_guard_that_has_cut_the_supply_ends_the_hotspot_with_a_code_of_its_own() {
        let counts = Arc::<Mutex<(u32, u32)>>::default();
        let sink = Box::new(counts.clone());
        let transmitter = Transmitter::with_limit(sink, 180_000 * MS);
        for transmitter in [None, Some(transmitter)] {
            let (result, lines, after) =
                ended(&["state=ready why=none", CUT], transmitter, listens);
            let Failure { why, code } = result.unwrap_err();
            assert_eq!(code, 75);
            assert!(why.contains("has cut the radio's supply"), "{why}");
            assert!(after < 1500 * MS, "{after:?}");
            let last = lines.last().unwrap();
            assert!(last.ends_with("so the program ends here"), "{lines:?}");
            let told = lines.iter().filter(|l| l.starts_with("guard: "));
            assert_eq!(told.count(), 1, "{lines:?}");
        }
        // Nothing was written to a radio that is gone.
        assert_eq!(*counts.lock().unwrap(), (0, 0));
        // Any other error.
        let error: Failure = String::from("another").into();
        assert_eq!(error.code, 1);
    }

    #[test]
    fn a_guard_that_says_anything_else_of_the_supply_does_not_end_the_hotspot() {
        for said in [
            // Once, and then something else.
            &[
                CUT,
                "state=ready why=none supply=on",
                CUT,
                "state=ready why=none",
            ][..],
            &["state=reset why=supply supply=off"],
            &["state=reset why=supply supply=moon"],
            &["state=reset why=supply"],
            &["state=trip why=stuck supply=cut"],
        ] {
            let (result, lines, after) = ended(said, None, listens);
            assert_eq!(result, Ok(()), "{said:?}: {lines:?}");
            assert!(after > 1500 * MS);
        }
    }

    /// SPI or the sound card may never answer again.
    #[test]
    fn a_guard_that_has_cut_the_supply_ends_a_hotspot_that_hangs() {
        struct Hanging;
        impl Sink for Hanging {
            fn start(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                sleep(60_000 * MS);
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let transmitter = Transmitter::with_limit(Box::new(Hanging), 180_000 * MS);
        transmitter.send(Order::Key);
        transmitter.send(Order::Symbols([0; 192]));
        sleep(100 * MS);
        let hangs = |_: &SyncSender<Heard>, _: &Switches| sleep(60_000 * MS);
        let (result, _, after) = ended(&[CUT], Some(transmitter), hangs);
        assert_eq!(result.unwrap_err().code, 75);
        let most = LEAVE[0] + LEAVE[1];
        assert!(after >= most && after < most + 3000 * MS, "{after:?}");
    }

    /// The receiver has to go on for the transmitter's last words to the chip.
    #[test]
    fn a_guard_that_has_cut_the_supply_lets_the_transmitter_end_before_the_receiver() {
        struct Last(Arc<Mutex<Vec<&'static str>>>);
        impl Sink for Last {
            fn start(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                sleep(40 * MS);
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                sleep(300 * MS);
                self.0.lock().unwrap().push("transmitter");
                Ok(())
            }
        }
        let ends = Arc::<Mutex<Vec<_>>>::default();
        let sink = Box::new(Last(ends.clone()));
        let transmitter = Transmitter::with_limit(sink, 180_000 * MS);
        transmitter.send(Order::Key);
        transmitter.send(Order::Symbols([0; 192]));
        let to = ends.clone();
        let (result, ..) = ended(&[CUT], Some(transmitter), move |send, switches| {
            listens(send, switches);
            to.lock().unwrap().push("receiver");
        });
        assert_eq!(result.unwrap_err().code, 75);
        assert_eq!(*ends.lock().unwrap(), ["transmitter", "receiver"]);
    }

    /// Less and less often, and only while it may help.
    #[test]
    fn a_guard_that_goes_on_refusing_gets_later_checks_only_if_they_help() {
        let later = |said: &'static str, want: std::ops::RangeInclusive<u32>| {
            let guarded = Guarded::with_pauses(500 * MS, 600_000 * MS);
            guarded.log(move |_, say, counts| {
                // The first pause is not that of the start of the program.
                sleep(700 * MS);
                say(said);
                sleep(200 * MS);
                assert_eq!(counts(), (0, 0));
                // After 500, 1500 and 3500 ms.
                sleep(2000 * MS);
                let checks = counts().1;
                assert!(want.contains(&checks), "{said}: {checks}");
            });
        };
        std::thread::scope(|scope| {
            scope.spawn(|| later("state=trip why=heartbeat used=0", 1..=2));
            // Without a supply there is nothing to check.
            scope.spawn(|| later("state=trip why=stuck used=0", 0..=0));
            scope.spawn(|| later("state=ready why=switch used=0", 0..=0));
        });
    }

    #[test]
    fn that_a_guard_switched_off_is_never_hidden_by_the_rest() {
        let now = Instant::now();
        let mut complaints = Complaints::default();
        let trip = News::Trouble {
            tripped: true,
            cut: false,
            why: Why::Heartbeat,
            clock_hz: None,
        };
        let mut told = |n, news| (0..n).filter_map(|_| complaints.line(now, news)).count();
        assert_eq!(told(500, News::Nothing), 20);
        assert_eq!(told(7, trip), 7);
        assert_eq!(told(500, trip), 13);
        assert_eq!(complaints.hidden(now + 59_000 * MS).count(), 0);
        let hidden: Vec<_> = complaints.hidden(now + 60_000 * MS).collect();
        assert_eq!(
            hidden,
            [
                "guard: it switched the transmitter off 487 more times",
                "guard: 480 more lines are not in the log"
            ]
        );
        assert_eq!(complaints.hidden(now + 120_000 * MS).count(), 0);
    }

    /// Only that the transmitter has to wait is said, and not the same again after the pause.
    #[test]
    fn the_end_of_a_pause_after_a_guard_that_lets_nothing_out_is_not_in_the_log() {
        let guarded = Guarded::new();
        let guard = guarded.guard.clone();
        let lines = guarded.log(move |_, _, _| {
            // The pause of 5 minutes has begun long ago, and ends soon.
            let then = Instant::now() - 299_400 * MS;
            for _ in 0..2 {
                guard.keeps(then - 3000 * MS, then).unwrap();
            }
            sleep(300 * MS);
            assert!(guard.refusal(Instant::now()).is_some());
            sleep(700 * MS);
            assert_eq!(guard.refusal(Instant::now()), None);
        });
        let last = lines.iter().rfind(|l| l.starts_with("guard: ")).unwrap();
        assert!(last.ends_with("so the next one has to wait"), "{lines:?}");
    }

    /// It may be broken, or somebody else's.
    #[test]
    fn a_guard_that_changes_its_mind_all_the_time_does_not_fill_the_log() {
        let lines = Guarded::new().log(|_, say, _| {
            for _ in 0..15 {
                say("state=ready why=inhibit used=0");
                say("state=ready why=none used=0");
            }
        });
        let told: Vec<_> = lines.iter().filter(|l| l.starts_with("guard: ")).collect();
        assert_eq!(told.len(), 20, "{told:?}");
        assert!(told[19].ends_with("; no more of these for a minute"));
    }

    /// As with an SX1255, whose sample rate has to be measured first.
    #[test]
    fn a_transmitter_that_refuses_from_the_start_is_checked_once_that_may_help() {
        struct Waiting(Arc<AtomicBool>, Arc<Mutex<u32>>, bool);
        impl Sink for Waiting {
            fn start(&mut self) -> io::Result<()> {
                *self.1.lock().unwrap() += 1;
                Ok(())
            }
            fn write(&mut self, _: &[Complex32]) -> io::Result<()> {
                Ok(())
            }
            fn stop(&mut self) -> io::Result<()> {
                Ok(())
            }
            fn refusal(&self) -> Option<String> {
                (!self.2).then(|| "nobody knows".into())
            }
            fn check(&mut self) {
                self.2 = self.0.load(Relaxed);
            }
        }
        let (known, starts) = (Arc::<AtomicBool>::default(), Arc::default());
        let sink = Waiting(known.clone(), Arc::clone(&starts), false);
        let transmitter = Transmitter::with_limit(Box::new(sink), 180_000 * MS);
        let source = Source::spawn(move |send, switches| {
            sleep(300 * MS);
            send.send(Connected("a radio".into())).unwrap();
            echo(send);
            sleep(1500 * MS);
            known.store(true, Relaxed);
            send.send(Judged).unwrap();
            while !switches.stop.load(Relaxed) {
                sleep(5 * MS);
            }
        });
        let lines = log_of(source, Some(transmitter), |line, stop| {
            stop.fetch_or(line.contains("the transmit watchdog works"), Relaxed);
        });
        let at = |text: &str| lines.iter().position(|l| l.contains(text)).unwrap();
        assert!(at("is refused until") < at("no echo: transmitting is refused"));
        assert_eq!(*starts.lock().unwrap(), 0);
    }
}

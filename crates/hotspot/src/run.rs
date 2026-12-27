//! Connects the parts.

use crate::{
    config::Config,
    playout::{Playout, Step},
    relay::{Action, Refusal, Relay},
    source::{Heard, Source},
};
use m17_net::{
    client::{self, Dropped, SendError},
    link::Link,
};
use std::{
    hash::{BuildHasher, RandomState},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

/// How often to look at the radio's queue.
const TICK: Duration = Duration::from_millis(5);

/// Where reflector traffic goes, one step every 40 ms while there is any.
pub trait Output {
    fn step(&mut self, step: &Step);
}

/// Run until `stop` is set or a recording is over and everything has played.
pub fn run(
    config: &Config,
    source: Source,
    output: &mut dyn Output,
    log: &mut dyn FnMut(String),
    stop: &AtomicBool,
) -> Result<(), String> {
    let (mut link, delay, target) = match &config.reflector {
        Some(r) => {
            let settings = client::Config {
                callsign: config.callsign.clone(),
                module: r.module,
                listen_only: r.listen_only,
            };
            let link = Link::new(&r.host, r.port, &settings).map_err(|e| e.to_string())?;
            let target = format!("{}:{} module {}", r.host, r.port, r.module);
            log(format!("reflector: linking to {target}"));
            (Some(link), r.buffer(), target)
        }
        None => (None, Duration::ZERO, String::new()),
    };
    let mut relay = Relay::new(&config.relay_from(), RandomState::new().hash_one(0) as u16);
    let mut playout = Playout::new(delay);
    let mut dropped = Dropped::default();
    let (mut actions, mut steps) = (Vec::new(), Vec::new());
    let (mut unsent, mut finished) = (0u32, None);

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
                Ok(Heard::Radio(event)) => relay.process(&event, &mut actions),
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
                        (_, None) => "",
                        (Err(why), _) => refusal(why),
                        (_, Some(r)) if r.listen_only => ", not relayed: listen-only link",
                        (Ok(()), _) => ", relaying",
                    };
                    log(format!("RF: {} -> {}{fate}", lsf.src(), lsf.dst()));
                }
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
        // Give answers to the end of a recording time to come back.
        if finished.is_some_and(|at| now > at + Duration::from_secs(3))
            && playout.next_due().is_none()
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

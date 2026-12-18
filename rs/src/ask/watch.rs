//! `slack ask --pending --push --watch`: ts/cli.ts askPushWatch. A full pass
//! now and every `--interval` minutes (2 mid-round, after a pass a 429 cut
//! short), printing only what each pushed. With a relay (SLACK_RELAY_URL
//! and SLACK_RELAY_TOKEN) its doorbells for an open question start a pass
//! of that question alone, three seconds later (a pill press often comes
//! with a reply); the relay's client (rs/src/relay.rs) runs on a thread of
//! its own, reconnecting as the TypeScript does (φ backoff from 2 s, at most
//! 5 min), and everything is printed from the main thread.

use super::pending::{cmd_ask_pending, PendingOpts};
use super::{hand_back_on, Ctx, Tokens};
use crate::identity::Identity;
use crate::realtime::{self, now_ms, phi_delay};
use crate::relay::{self, Event, Failed, Subscriber};
use crate::send::Stop;
use crate::{gate, js, out, sentlog};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;

/// What the relay's thread heard, for the main thread.
enum Heard {
    /// A hello: what it carried (relayNotice reads it).
    Hello(Value),
    /// A bell's question key (`channel:thread_ts ?? ts`) and when it came.
    Bell(String, f64),
    /// A subscription that failed: its message.
    Failed(String),
}

static INBOX: Mutex<VecDeque<Heard>> = Mutex::new(VecDeque::new());

fn tell(h: Heard) {
    INBOX.lock().unwrap_or_else(|p| p.into_inner()).push_back(h);
    realtime::ring();
}

/// The relay's loop: subscribe, and after each subscription that ends (or
/// fails, said on stderr) wait `phiDelay(attempt, 2 s, 5 min)` and again;
/// a hello sets the count of attempts back to 0.
fn subscribe_forever(sub: Subscriber) {
    let attempt = std::cell::Cell::new(0f64);
    loop {
        let r = sub.subscribe_from(None, &mut |e| {
            match e {
                Event::Hello(h) => {
                    attempt.set(0.0);
                    tell(Heard::Hello(h));
                }
                Event::Bell(_, b) => {
                    let ts = js::coalesce(js::get(Some(&b), "thread_ts"), js::get(Some(&b), "ts"));
                    tell(Heard::Bell(format!("{}:{}", js::to_string(js::get(Some(&b), "channel")), js::to_string(ts)), now_ms()));
                }
            }
            true
        });
        if let Err(Failed::Auth(m) | Failed::Other(m)) = r {
            tell(Heard::Failed(m));
        }
        std::thread::sleep(std::time::Duration::from_secs_f64(phi_delay(attempt.get(), 2000.0, 300_000.0) / 1000.0));
        attempt.set(attempt.get() + 1.0);
    }
}

/// How long `setTimeout` waits for `ms`: whole milliseconds, at least 1. A
/// wait past its range (2^31-1 ms, about 24.8 days) is waited out in full
/// here, where bun warns and waits 1 ms.
fn timer_ms(ms: f64) -> f64 {
    if ms.is_nan() || ms < 1.0 {
        1.0
    } else {
        ms.floor()
    }
}

struct Watch<'a> {
    c: &'a Ctx<'a>,
    tokens: &'a Tokens,
    ids: &'a [(String, Identity)],
    base: &'a PendingOpts,
    since: &'a str,
    /// Questions looked at this round (a pass a 429 cut short leaves the
    /// rest to the next).
    round: Vec<String>,
    /// Questions a bell asked about, for the next pass.
    queued: Vec<String>,
    /// When a bell's pass is due.
    kicks: Vec<f64>,
}

impl Watch<'_> {
    /// `parseSince(since) ?? sinceMs`.
    fn since_ms(&self) -> f64 {
        hand_back_on(sentlog::parse_since(self.c.cfg, self.since, crate::tz::now_ms())).unwrap_or(self.base.since_ms)
    }

    /// What the relay said since the last look: notices and failures
    /// printed, the bells for a question still open queued.
    fn heard(&mut self) {
        loop {
            let Some(h) = INBOX.lock().unwrap_or_else(|p| p.into_inner()).pop_front() else { return };
            match h {
                Heard::Hello(h) => {
                    if let Some(note) = relay::notice(&h, false) {
                        out::err(&format!("slack ask --watch: {note}"));
                    }
                }
                Heard::Failed(m) => out::err(&format!("slack ask --watch: relay: {m} — reconnecting")),
                Heard::Bell(key, at) => {
                    let open = hand_back_on(sentlog::uncollected_asks(self.c.cfg, self.since_ms())).unwrap_or_default();
                    if !open.iter().any(|r| format!("{}:{}", r.channel, r.ts) == key) {
                        continue;
                    }
                    if !self.queued.contains(&key) {
                        self.queued.push(key);
                    }
                    self.kicks.push(at + 3000.0);
                }
            }
        }
    }

    /// One pass: every question (`only` none), or those a bell asked about.
    fn pass(&mut self, only: Option<Vec<String>>) {
        let full = only.is_none();
        let opts = PendingOpts {
            since_ms: self.since_ms(),
            watch: true,
            skip: full.then(|| self.round.clone()),
            only,
            ..self.base.clone()
        };
        match cmd_ask_pending(self.c, self.tokens, self.ids, &opts) {
            Ok(pass) if full && pass.throttled => {
                for k in pass.checked {
                    if !self.round.contains(&k) {
                        self.round.push(k);
                    }
                }
            }
            Ok(_) if full => self.round.clear(),
            Ok(_) => {}
            Err(Stop::Error(m)) => out::err(&format!("slack ask --watch: pass failed: {}", gate::friendly_slack_error(&m))),
            // Only another module's helper hands back: passed on.
            Err(Stop::HandBack) => out::hand_back(),
        }
    }

    /// kick: passes until neither a full one nor a bell's is due.
    fn kick(&mut self, mut full: bool) {
        while full || !self.queued.is_empty() {
            let only = (!full).then(|| std::mem::take(&mut self.queued));
            full = false;
            self.queued.clear();
            self.pass(only);
            self.heard();
        }
    }
}

/// askPushWatch. Never returns.
pub fn watch(c: &Ctx, tokens: &Tokens, ids: &[(String, Identity)], base: &PendingOpts, since: &str, minutes: f64) -> ! {
    let env = &c.cfg.env;
    match (env.truthy("SLACK_RELAY_URL"), env.truthy("SLACK_RELAY_TOKEN")) {
        (Some(url), Some(token)) => {
            let sub = Subscriber::new(url, token, relay::transport(env.get("SLACK_RELAY_TRANSPORT")));
            std::thread::spawn(move || subscribe_forever(sub));
        }
        _ => out::err("slack ask --watch: no SLACK_RELAY_URL / SLACK_RELAY_TOKEN — checking every interval only"),
    }
    let mut w = Watch { c, tokens, ids, base, since, round: Vec::new(), queued: Vec::new(), kicks: Vec::new() };
    loop {
        w.kick(true);
        // Mid-round, the next pass comes sooner: a 429 window is a minute.
        let due = now_ms() + timer_ms(if w.round.is_empty() { minutes } else { minutes.min(2.0) } * 60_000.0);
        loop {
            let seen = realtime::rings();
            w.heard();
            let now = now_ms();
            if w.kicks.iter().any(|&k| k <= now) {
                w.kicks.retain(|&k| k > now);
                w.kick(false);
                continue;
            }
            if now >= due {
                break;
            }
            realtime::wait_until(seen, w.kicks.iter().copied().fold(due, f64::min));
        }
    }
}

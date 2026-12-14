//! `--void`/`ask void`: askLoadOwnOpen (a question of ours, still open),
//! askApplyVoid (the 🚫 text, our pills off, 🚫 on) and cmdAskVoid (several
//! links behind one confirm code); `--reask` uses the first two.

use super::model::{ask_build_void_text, ask_detect_lang, ask_explain_reject, ask_parse_message, ask_salvage_unreadable, ask_seed_marker, AskParsed, Lang, Open, ASK_EXPLAIN_MARKER, ASK_KEYCAPS, ASK_MARKER, ASK_OTHER_MARKER, ASK_SUBMIT_MARKER, ASK_VOID_MARKER};
use super::wait::{fetch_at, locate};
use super::{die, keycap_names, slack, Ctx, EXIT_ERROR};
use crate::api::Fail;
use crate::gate::{self, strip_terminal_controls, SelfId};
use crate::send::Stop;
use crate::{js, out};
use serde_json::{json, Value};

/// AskVoidTarget: a question about to be voided.
#[derive(Clone)]
pub struct VoidTarget {
    pub link: String,
    pub channel_id: String,
    pub ts: String,
    pub parsed: Open,
    pub seed_marker: String,
}

/// `voidAfter`: the question a `--reask` replaces, and why.
pub struct VoidAfter {
    pub target: VoidTarget,
    pub reason: String,
}

/// What askLoadOwnOpen found.
pub struct OwnOpen {
    pub target: VoidTarget,
    pub msg: Value,
    pub thread_ts: Option<String>,
}

pub enum Loaded {
    Open(Box<OwnOpen>),
    Void,
    /// Said why on stderr.
    Refused,
}

/// Is `msg` ours (the user, or the bot)?
fn own(me: Option<&SelfId>, msg: &Value) -> bool {
    let is = |key: &str, v: &str| !v.is_empty() && js::get(Some(msg), key) == Some(&json!(v));
    me.is_some_and(|s| is("user", &s.user_id) || is("bot_id", &s.bot_id))
}

/// askLoadOwnOpen: the question a link names, if it is ours and open.
pub fn load_own_open(c: &Ctx, token: &str, link: &str, me: Option<&SelfId>, as_bot: bool, cookie: Option<&str>) -> Result<Loaded, Stop> {
    let shown = strip_terminal_controls(link);
    let Some((channel_id, ts, thread_ts)) = locate(link) else {
        out::err(&format!("✗ {shown}: not a permalink (or 'C…:1700000000.000100')"));
        return Ok(Loaded::Refused);
    };
    let Some(msg) = fetch_at(c, token, &channel_id, &ts, thread_ts.as_deref(), cookie)? else {
        out::err(&format!("✗ {shown}: message not found"));
        return Ok(Loaded::Refused);
    };
    if !own(me, &msg) {
        out::err(&format!("✗ {shown}: not a question posted by you ({}){}", gate::sender_label(me, as_bot), if as_bot { "" } else { " — if the bot posted it, use --as-bot" }));
        return Ok(Loaded::Refused);
    }
    let text = gate::string(Some(&msg), "text").unwrap_or("").to_string();
    match ask_parse_message(c.copies, &text) {
        AskParsed::Void { .. } => Ok(Loaded::Void),
        AskParsed::Resolved { answer, .. } => {
            out::err(&format!("✗ {shown}: already answered (answer: {}) — cannot be changed", strip_terminal_controls(answer.split('\n').next().unwrap_or(""))));
            Ok(Loaded::Refused)
        }
        AskParsed::Other => {
            out::err(&format!("✗ {shown}: cannot be read as a `slack ask` question — {}", ask_explain_reject(&text)));
            Ok(Loaded::Refused)
        }
        AskParsed::Open(parsed) => {
            let seed_marker = ask_seed_marker(c.copies, &text).unwrap_or(ASK_MARKER).to_string();
            Ok(Loaded::Open(Box::new(OwnOpen { target: VoidTarget { link: link.to_string(), channel_id, ts, parsed, seed_marker }, msg, thread_ts })))
        }
    }
}

/// askApplyVoid: void one question; `false` when its text could not be
/// rewritten (said on stderr).
pub fn apply_void(c: &Ctx, token: &str, t: &VoidTarget, reason: &str, superseded_by: Option<&str>, cookie: Option<&str>) -> bool {
    let shown = strip_terminal_controls(&t.link);
    let p = &t.parsed;
    let next = ask_build_void_text(c.copies, &p.question, reason, p.lang, Some(&p.body).filter(|b| !b.is_empty()).map(String::as_str), superseded_by).unwrap_or_else(|_| out::hand_back());
    let ts = json!(t.ts);
    if let Err(e) = slack::edit_plain(c.api, token, &t.channel_id, &ts, &next, cookie) {
        out::err(&format!("✗ {shown}: failed to rewrite: {}", slack::message(e)));
        return false;
    }
    let mut names = keycap_names(p.reactable.len());
    names.push(&t.seed_marker);
    if p.explain {
        names.push(ASK_EXPLAIN_MARKER);
    }
    if p.multi {
        names.push(ASK_SUBMIT_MARKER);
    }
    for name in names {
        let _ = slack::reaction_remove(c.api, token, &t.channel_id, &ts, name, cookie);
    }
    if let Err(e) = slack::reaction_add(c.api, token, &t.channel_id, &ts, ASK_VOID_MARKER, cookie) {
        out::err(&format!("  ({shown}: could not add the 🚫 reaction: {})", slack::message(e)));
    }
    out::err(&format!("✓ Voided: {shown}"));
    true
}

/// What cmdAskVoid is given.
pub struct VoidArgs {
    pub links: Vec<String>,
    pub reason: String,
    pub superseded_by: Option<String>,
    pub code: Option<String>,
    pub as_bot: bool,
    pub cookie: Option<String>,
}

/// One target of cmdAskVoid.
struct Target {
    t: VoidTarget,
    pressed: Vec<String>,
    unreadable: bool,
}

/// `asArray(msg.reactions).map(asRecord)`.
fn reactions(msg: &Value) -> Vec<Value> {
    js::array(js::get(Some(msg), "reactions")).iter().map(|r| if r.is_object() { r.clone() } else { json!({}) }).collect()
}

/// `asArray(r.users).includes(id)`.
fn has_user(r: &Value, id: &str) -> bool {
    js::array(js::get(Some(r), "users")).iter().any(|u| u == &json!(id))
}

/// cmdAskVoid: the exit code it ends with.
pub fn cmd_ask_void(c: &Ctx, token: &str, a: &VoidArgs) -> Result<i32, Stop> {
    let cookie = a.cookie.as_deref();
    let me = super::self_identity(c.api, token, cookie)?;
    if let Some(sup) = &a.superseded_by {
        let shown = strip_terminal_controls(sup);
        let Some((ch, ts, tt)) = locate(sup) else {
            die(&format!("Error: --superseded-by must be a message permalink (or 'C…:1700000000.000100'): {shown}"), EXIT_ERROR);
        };
        match fetch_at(c, token, &ch, &ts, tt.as_deref(), cookie) {
            Ok(Some(_)) => {}
            Ok(None) => die(&format!("Error: --superseded-by message not found: {shown}"), EXIT_ERROR),
            Err(Fail::HandBack) => return Err(Stop::HandBack),
            Err(e) => die(&format!("Error: cannot check --superseded-by: {shown} ({})", e.message()), EXIT_ERROR),
        }
    }
    let self_user = me.as_ref().map(|s| s.user_id.clone()).unwrap_or_else(|| "\u{0}".into());
    let mut targets: Vec<Target> = Vec::new();
    let mut refused = 0;
    for link in &a.links {
        let shown = strip_terminal_controls(link);
        let Some((channel_id, ts, thread_ts)) = locate(link) else {
            out::err(&format!("✗ {shown}: not a permalink (or 'C…:1700000000.000100')"));
            refused += 1;
            continue;
        };
        let Some(msg) = fetch_at(c, token, &channel_id, &ts, thread_ts.as_deref(), cookie)? else {
            out::err(&format!("✗ {shown}: message not found"));
            refused += 1;
            continue;
        };
        if !own(me.as_ref(), &msg) {
            out::err(&format!(
                "✗ {shown}: not a question posted by you ({}), so it cannot be voided{}",
                gate::sender_label(me.as_ref(), a.as_bot),
                if a.as_bot { "" } else { " — if the bot posted it, use --as-bot" }
            ));
            refused += 1;
            continue;
        }
        let text = gate::string(Some(&msg), "text").unwrap_or("").to_string();
        let rs = reactions(&msg);
        let (parsed, unreadable) = match ask_parse_message(c.copies, &text) {
            AskParsed::Void { .. } => {
                out::err(&format!("- {shown}: already voided (nothing to do)"));
                continue;
            }
            AskParsed::Resolved { answer, .. } => {
                out::err(&format!("✗ {shown}: an answered question cannot be voided (answer: {})", strip_terminal_controls(answer.split('\n').next().unwrap_or(""))));
                refused += 1;
                continue;
            }
            AskParsed::Open(p) => (p, false),
            AskParsed::Other => {
                let Some((question, body)) = ask_salvage_unreadable(c.copies, &text)? else {
                    out::err(&format!("✗ {shown}: cannot be read as a `slack ask` question — {}", ask_explain_reject(&text)));
                    refused += 1;
                    continue;
                };
                let seeded: Vec<usize> = rs
                    .iter()
                    .filter(|r| has_user(r, &self_user))
                    .filter_map(|r| ASK_KEYCAPS.iter().position(|k| js::get(Some(r), "name") == Some(&json!(k.0))))
                    .collect();
                let n = seeded.iter().max().map_or(0, |m| m + 1);
                let explain = rs.iter().any(|r| js::get(Some(r), "name") == Some(&json!(ASK_EXPLAIN_MARKER)) && has_user(r, &self_user));
                let lang = ask_detect_lang(&text).unwrap_or(Lang::Ja);
                (Open { question, body, reactable: vec![String::new(); n], overflow: Vec::new(), thread_only: true, lang, explain, multi: false }, true)
            }
        };
        let seed_marker = if unreadable {
            let ours = rs.iter().any(|r| js::get(Some(r), "name") == Some(&json!(ASK_OTHER_MARKER)) && has_user(r, &self_user));
            if ours { ASK_OTHER_MARKER } else { ASK_MARKER }
        } else {
            ask_seed_marker(c.copies, &text).unwrap_or(ASK_MARKER)
        };
        let pressed: Vec<String> = rs
            .iter()
            .filter_map(|r| match js::get(Some(r), "name") {
                Some(Value::String(n)) if ASK_KEYCAPS.iter().any(|k| k.0 == n) => Some((r, n.clone())),
                _ => None,
            })
            .filter(|(r, _)| js::array(js::get(Some(r), "users")).iter().any(|u| me.as_ref().is_none_or(|s| *u != json!(s.user_id))))
            .map(|(_, n)| format!(":{n}:"))
            .collect();
        targets.push(Target { t: VoidTarget { link: link.clone(), channel_id, ts, parsed, seed_marker: seed_marker.to_string() }, pressed, unreadable });
    }
    if targets.is_empty() {
        out::err(if refused > 0 { "No questions can be voided." } else { "Nothing to do." });
        return Ok(if refused > 0 { EXIT_ERROR } else { 0 });
    }

    let mut parts: Vec<String> = vec!["ask-void".into()];
    parts.extend(targets.iter().map(|t| format!("{}:{}", t.t.channel_id, t.t.ts)));
    parts.push(a.reason.clone());
    parts.push(a.superseded_by.clone().unwrap_or_default());
    parts.push(me.as_ref().map(|s| s.user_id.clone()).unwrap_or_default());
    let code = gate::safety_code(&parts.iter().map(String::as_str).collect::<Vec<_>>());
    if a.code.as_deref() != Some(code.as_str()) {
        let mut lines: Vec<String> = vec!["--- Void -----------------------------------------".into(), gate::from_line(me.as_ref(), a.as_bot, None)];
        lines.push(format!("  Reason:   {}", if a.reason.is_empty() { "(none)".to_string() } else { strip_terminal_controls(&a.reason) }));
        if let Some(s) = &a.superseded_by {
            lines.push(format!("  Replaced: {}", strip_terminal_controls(s)));
        }
        lines.push(format!("  {} question(s):", targets.len()));
        for t in &targets {
            let first = strip_terminal_controls(t.t.parsed.question.split('\n').next().unwrap_or(""));
            let mut l = format!("   • {}\n     {}", strip_terminal_controls(&t.t.link), gate::slice_utf16(&first, 100));
            if !t.pressed.is_empty() {
                l.push_str(&format!("\n     (already pressed: {} — left in place, never collected)", t.pressed.join(" ")));
            }
            if t.unreadable {
                l.push_str("\n     ⚠ its layout no longer reads as an ask (edited by hand?) — voided from a best-effort read: question and the rest of the text kept as they are");
            }
            lines.push(l);
        }
        lines.push("  Each becomes 🚫 (body kept, options and instructions removed); our pills and marker (➕, or ❓) come off; a 🚫 reaction is added.".into());
        if refused > 0 {
            lines.push(format!("  ({refused} link(s) above were refused and will be skipped)"));
        }
        lines.push("----------------------------------------------".into());
        let clock = gate::clock_line(c.cfg, crate::quiet::now_ms(), None)?;
        gate::require_code(a.code.as_deref(), &code, &lines, clock.as_deref());
    }

    let mut failed = 0;
    for t in &targets {
        if !apply_void(c, token, &t.t, &a.reason, a.superseded_by.as_deref(), cookie) {
            failed += 1;
        }
    }
    Ok(if failed > 0 || refused > 0 { EXIT_ERROR } else { 0 })
}

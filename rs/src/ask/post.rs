//! cmdAsk: who may answer, the language, the body, the confirm gate, then
//! the post, its pills seeded in order, the sent log, the void of the
//! question a `--reask` replaces, and the resume command or the wait.

use super::model::{ask_build_text, ask_flatten, ask_resolve_lang, ASK_EXPLAIN_MARKER, ASK_KEYCAPS, ASK_MARKER, ASK_MAX_REACTION_CHOICES, ASK_OTHER_MARKER};
use super::void::{apply_void, VoidAfter};
use super::wait::{ask_wait_for_answer, WaitCtx};
use super::{code_matches, die, encode_broadcasts, keycap_names, refuse_unresolved, resume_command, seed_reactions_in_order, slack, tagged_ids, Ctx, SelfLookup, EXIT_ERROR};
use crate::api::Fail;
use crate::attribution::{attribution_enabled, attribution_metadata, capture_attribution, hub_env};
use crate::cache::{Cache, Lookups};
use crate::gate::{self, strip_terminal_controls};
use crate::mentions::{self, Encoded};
use crate::send::{get_permalink, Code, Stop};
use crate::sentlog::{record_sent, RecordSent};
use crate::{escapes, identity, js, jsre, out, resolve, target, urlguard};
use serde_json::Value;

/// AskArgs.
pub struct AskArgs {
    pub allow_url_adjacent: bool,
    pub void_after: Option<VoidAfter>,
    pub lang: Option<String>,
    pub target: String,
    pub question: String,
    pub choices: Vec<String>,
    pub body: Option<String>,
    pub code: Option<Code>,
    pub channel_id: Option<String>,
    pub user_id: Option<String>,
    pub as_bot: bool,
    pub wait: bool,
    pub explain: Option<bool>,
    pub explain_exit: bool,
    pub json: bool,
    pub timeout: f64,
    pub cookie: Option<String>,
    pub mention_token: String,
    pub mention_cookie: Option<String>,
}

/// askExplainDefault: `SLACK_HUB_ASK_EXPLAIN` 1/true/yes/on.
fn explain_default(c: &Ctx) -> bool {
    hub_env(c.cfg, "ASK_EXPLAIN").is_some_and(|v| ["1", "true", "yes", "on"].iter().any(|w| v.eq_ignore_ascii_case(w)))
}

/// `LC_ALL || LC_MESSAGES || LANG`.
pub fn system_locale(c: &Ctx) -> Option<String> {
    let env = |k: &str| c.cfg.env.get(k).map(str::to_string);
    [env("LC_ALL"), env("LC_MESSAGES")].into_iter().flatten().find(|v| !v.is_empty()).or_else(|| env("LANG"))
}

/// The destination's last message for the gate (fail-soft): its first
/// line's text and who wrote it.
pub fn last_message(c: &Ctx, token: &str, channel_id: &str, cookie: Option<&str>) -> Result<(String, String), Stop> {
    match slack::history(c.api, token, channel_id, "1", None, cookie, false) {
        Ok(resp) => {
            let msgs = slack::messages(&resp);
            let last = msgs.iter().find(|m| matches!(js::get(Some(m), "subtype"), None | Some(Value::Null)));
            let text = gate::string(last, "text").unwrap_or("").to_string();
            let user = match (gate::string(last, "user"), gate::string(last, "username")) {
                (Some(u), _) => gate::user_name(c.api, token, u, cookie),
                (None, Some(n)) => n.to_string(),
                _ => "?".into(),
            };
            Ok((text, user))
        }
        Err(Fail::HandBack) => Err(Stop::HandBack),
        Err(_) => Ok((String::new(), "?".into())),
    }
}

/// `maskSecrets(lastText.split("\n")[0] ?? "").slice(0, 100)`.
pub fn last_line(text: &str) -> String {
    gate::slice_utf16(&gate::mask_secrets(text.split('\n').next().unwrap_or("")), 100)
}

fn empty_encoded() -> Encoded {
    Encoded { text: String::new(), resolved: Vec::new(), unresolved: Vec::new() }
}

/// cmdAsk. Returns once the question is posted (and not waited on).
pub fn cmd_ask(c: &Ctx, token: &str, a: &AskArgs) -> Result<(), Stop> {
    let place = match target::parse_target_thread(c.cfg, &a.target, false)? {
        Ok(p) => p,
        Err(m) => return Err(Stop::Error(m)),
    };
    let r#ref = place.r#ref.clone();
    let thread_ts = place.ts.clone().filter(|t| !t.is_empty());
    let cookie = a.cookie.as_deref();
    let mut me = SelfLookup::default();
    let channel_id = if let Some(ch) = &a.channel_id {
        ch.clone()
    } else if let Some(u) = &a.user_id {
        resolve::open_dm(c.api, token, u, cookie)?
    } else {
        resolve::resolve_channel(c.api, token, &r#ref, cookie)?
    };
    let self_id = me.get(c.api, token, cookie)?.map(|s| s.user_id).unwrap_or_default();
    let counterpart = gate::im_counterpart(c.api, token, &channel_id, cookie);

    let agent = identity::in_agent(c.cfg).is_some();
    if !a.as_bot && !self_id.is_empty() && counterpart.as_deref() == Some(self_id.as_str()) {
        out::err(&format!(
            "{}: \"{}\" is a DM to yourself — Slack will NOT notify you of your own message.\n  To reach yourself with a notification, ask as the bot:  slack @<bot> ask '{}' '...'   (or --as-bot)",
            if agent { "Error" } else { "Warning" },
            a.target,
            a.target
        ));
        if agent {
            out::exit(EXIT_ERROR);
        }
    }

    // Who may answer: the tags in the text.
    let (q_text, q_kinds) = encode_broadcasts(&escapes::unescape_arg(&a.question));
    let (b_text, b_kinds) = encode_broadcasts(&escapes::unescape_arg(a.body.as_deref().unwrap_or("")));
    let mut kinds: Vec<String> = Vec::new();
    for k in q_kinds.into_iter().chain(b_kinds) {
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    let both = format!("{q_text}\n{b_text}");
    let bu = jsre::utf16(&both);
    for m in jsre::Re::new(r"<!(here|channel|everyone)(?:\|[^>]*)?>", "g").expect("the TypeScript's own pattern").all(&bu) {
        let k = m.text(&bu, 1).unwrap_or_default();
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    let mention_token = a.mention_token.as_str();
    let mention_cookie = a.mention_cookie.as_deref();
    let q_rep = mentions::encode_mentions_detailed(c.api, mention_token, &q_text, Some(&channel_id), mention_cookie)?;
    let b_rep = if b_text.is_empty() { empty_encoded() } else { mentions::encode_mentions_detailed(c.api, mention_token, &b_text, Some(&channel_id), mention_cookie)? };
    let question = q_rep.text.clone();
    let body = b_rep.text.clone();
    let resolved: Vec<_> = q_rep.resolved.iter().chain(&b_rep.resolved).cloned().collect();
    let unresolved: Vec<_> = q_rep.unresolved.iter().chain(&b_rep.unresolved).cloned().collect();
    refuse_unresolved(&unresolved);

    let text_both = format!("{question}\n{body}");
    let tagged_self = !self_id.is_empty()
        && (resolved.iter().any(|r| r.user_id == self_id) || jsre::Re::new(&format!(r"<@{self_id}(?:\|[^>]*)?>"), "").map_err(|_| Stop::HandBack)?.test(&text_both));
    if agent && !a.as_bot && tagged_self {
        die(
            &format!(
                "Error: `ask` would post as you ({self_id}) a question addressed to you — the asker and the one asked are the same person.\n  To ask yourself, ask as the bot:  slack @<bot> ask '{}' '{}'   (or --as-bot)\n  To ask someone else as yourself, tag them, not you.",
                a.target, a.question
            ),
            EXIT_ERROR,
        );
    }
    let broadcast = !kinds.is_empty();
    let mut audience: Vec<String> = Vec::new();
    let mut names: Vec<(String, String)> = Vec::new();
    let set_name = |names: &mut Vec<(String, String)>, id: &str, name: String| match names.iter_mut().find(|(k, _)| k == id) {
        Some(e) => e.1 = name,
        None => names.push((id.to_string(), name)),
    };
    for r in &resolved {
        if r.user_id != self_id && !audience.contains(&r.user_id) {
            audience.push(r.user_id.clone());
        }
        set_name(&mut names, &r.user_id, r.display.clone());
    }
    for id in tagged_ids(&text_both, true) {
        if id == self_id || audience.contains(&id) {
            continue;
        }
        audience.push(id.clone());
        let n = gate::user_name(c.api, mention_token, &id, mention_cookie);
        set_name(&mut names, &id, n);
    }
    let audience_label = if broadcast {
        format!("anyone in {} ({})", r#ref, kinds.iter().map(|k| format!("@{k}")).collect::<Vec<_>>().join(", "))
    } else {
        if audience.is_empty() {
            if let Some(cp) = counterpart.as_deref().filter(|cp| !cp.is_empty() && *cp != self_id) {
                audience.push(cp.to_string());
                let n = gate::user_name(c.api, token, cp, cookie);
                set_name(&mut names, cp, n);
            }
        }
        if audience.is_empty() {
            die(
                &format!(
                    "Error: `ask` will not post a question nobody is addressed to — no one is tagged.\n  Tag the person who should answer:  slack ask '{t}' '@alice {q}' ...\n  Or open it to the whole channel:   slack ask '{t}' '@here {q}' ...\n  (In a 1:1 DM the other person counts automatically.)",
                    t = a.target,
                    q = a.question
                ),
                EXIT_ERROR,
            );
        }
        audience
            .iter()
            .map(|id| {
                let n = names.iter().find(|(k, _)| k == id).map_or(id.as_str(), |(_, n)| n.as_str());
                format!("@{} ({id})", strip_terminal_controls(n))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };

    let esc: Vec<String> = a.choices.iter().map(|x| escapes::unescape_arg(x)).collect();
    let reactable: Vec<String> = esc.iter().take(ASK_MAX_REACTION_CHOICES).cloned().collect();
    let overflow: Vec<String> = esc.iter().skip(ASK_MAX_REACTION_CHOICES).cloned().collect();
    let thread_only = !channel_id.starts_with('D') || thread_ts.is_some();
    let mut reader_locales: Vec<Option<String>> = Vec::new();
    if !broadcast {
        for id in &audience {
            reader_locales.push(slack::user_locale(c.api, mention_token, id, mention_cookie)?);
        }
    }
    let mut content: Vec<&str> = vec![&question, &body];
    content.extend(reactable.iter().chain(&overflow).map(String::as_str));
    let env_lang = hub_env(c.cfg, "LANG");
    let sys = system_locale(c);
    let Some((lang, source)) = ask_resolve_lang(a.lang.as_deref(), env_lang, &reader_locales, &content, sys.as_deref()) else {
        die(
            &format!("Error: unsupported language \"{}\" — use one of: ja, en", strip_terminal_controls(a.lang.as_deref().or(env_lang).unwrap_or(""))),
            EXIT_ERROR,
        );
    };
    let explain = a.explain.unwrap_or_else(|| explain_default(c));
    let message = ask_build_text(c.copies, &question, &body, &reactable, &overflow, thread_only, lang, explain, false);
    let mut warn = |m: &str| out::err(m);
    urlguard::guard_url_boundaries(&message, a.allow_url_adjacent, &mut warn, &urlguard::ALL_SIDES, true).map_err(Stop::Error)?;

    let (last_text, last_user) = last_message(c, token, &channel_id, cookie)?;
    let s = me.get(c.api, token, cookie)?;
    let mut lookups = Lookups::new(Cache::new(c.cfg.home().join(".config").join("slack-cli").join("cache.json")));
    let recipient_tz = gate::recipient_tz(c.api, &mut lookups, token, &channel_id, cookie);
    let self_user = s.as_ref().map(|s| s.user_id.clone()).unwrap_or_default();
    let mut parts: Vec<String> = vec![channel_id.clone(), thread_ts.clone().unwrap_or_default(), last_text.clone(), message.clone(), self_user];
    if let Some(v) = &a.void_after {
        parts.extend(["reask".to_string(), format!("{}:{}", v.target.channel_id, v.target.ts), v.reason.clone()]);
    }
    let code = gate::safety_code(&parts.iter().map(String::as_str).collect::<Vec<_>>());
    if !code_matches(a.code.as_ref(), &code) {
        let dest = gate::dest_label(c.api, token, &channel_id, &r#ref, cookie);
        let mut lines: Vec<String> = vec!["--- Last message in channel ------------------".into(), format!("  {last_user}: {}", last_line(&last_text))];
        if reactable.is_empty() {
            lines.push("--- Choices ----------------------------------".into());
            lines.push("  (none — free-text reply)".into());
        } else {
            lines.push("--- Choices (seeded as reactions) ------------".into());
            lines.extend(reactable.iter().enumerate().map(|(i, x)| format!("  {} {}", ASK_KEYCAPS[i].1, ask_flatten(x))));
            lines.extend(overflow.iter().enumerate().map(|(i, x)| format!("  ({}) {} — text answer only", i + 11, ask_flatten(x))));
        }
        lines.push("--- Asking -----------------------------------".into());
        lines.push(gate::from_line(s.as_ref(), a.as_bot, None));
        lines.push(format!("  → {dest}{}", if thread_ts.is_some() { " — THREAD REPLY" } else { " — NEW top-level message" }));
        lines.push(format!("  Question: {question}"));
        lines.push(format!("  Answerable by: {audience_label}"));
        lines.push(format!("  Via:      {}", if thread_only { "reactions or thread replies" } else { "reactions or replies in this DM" }));
        if explain {
            lines.push("  Explain:  \u{2139}\u{FE0F} pill offered — pressing it asks you to explain; it is never an answer".into());
        }
        if let Some(v) = &a.void_after {
            let reason = if v.reason.is_empty() { "none" } else { v.reason.as_str() };
            lines.push(format!("  Then void: {} (reason: {}) — replaced by this question", strip_terminal_controls(&v.target.link), strip_terminal_controls(reason)));
        }
        lines.push(format!("  Language: {} ({}; override with --lang)", lang.as_str(), source.label()));
        // Choices only; preview only: the code hashes the posted text, so the --code run is unchanged.
        let pronouns = super::pronoun::lines(c.copies.of(lang), &esc).map_err(|_| Stop::HandBack)?;
        lines.extend(pronouns.iter().map(|l| strip_terminal_controls(l)));
        lines.push("--------------------------------────────────".into());
        let clock = gate::clock_line(c.cfg, crate::quiet::now_ms(), recipient_tz.as_deref())?;
        gate::require_code(a.code.as_ref().map(|c| c.text.as_str()), &code, &lines, clock.as_deref());
    }

    // The post: from here on nothing is handed back.
    let attribution = attribution_enabled(c.cfg).then(|| capture_attribution(c.cfg));
    let metadata = attribution.as_ref().map(|at| attribution_metadata("ask", at));
    let ts_v = slack::send_plain(c.api, token, &channel_id, &message, thread_ts.as_deref(), cookie, metadata)?;
    let ts = js::to_string(Some(&ts_v));

    let seed_marker = if reactable.is_empty() { ASK_MARKER } else { ASK_OTHER_MARKER };
    let mut names_seeded = keycap_names(reactable.len());
    names_seeded.push(seed_marker);
    if explain {
        names_seeded.push(ASK_EXPLAIN_MARKER);
    }
    seed_reactions_in_order(
        c.cfg,
        &names_seeded,
        |name| slack::reaction_add(c.api, token, &channel_id, &ts_v, name, cookie),
        |name, why| {
            if name == seed_marker {
                out::err(&format!("  (could not add marker {name}: {why})"));
            } else {
                out::err(&format!("  (could not add reaction {name}: {why})"));
            }
        },
    );

    let permalink = match get_permalink(c.api, token, &channel_id, &ts, cookie) {
        Ok(p) => p,
        Err(Fail::HandBack) => out::hand_back(),
        Err(_) => Value::String(String::new()),
    };
    let permalink_s = js::to_string(Some(&permalink));
    let shown = super::collection_link(if js::truthy(Some(&permalink)) { &permalink_s } else { "" }, &channel_id, &ts, thread_ts.as_deref());
    out::err(&format!("✓ Asked: {shown}"));
    if let Some(at) = &attribution {
        record_sent(
            c.cfg,
            &RecordSent {
                kind: "ask",
                team: s.as_ref().map(|s| s.team.as_str()),
                channel: &channel_id,
                target: Some(&a.target),
                ts: &ts,
                thread_ts: thread_ts.as_deref(),
                permalink: Some(&permalink_s),
                text: &message,
                as_bot: a.as_bot,
                attribution: at,
            },
        );
    }
    if let Some(v) = &a.void_after {
        if !apply_void(c, token, &v.target, &v.reason, Some(&shown), cookie) {
            out::err(&format!(
                "  ⚠ The new question is posted, but the old one could not be voided — do it by hand: slack ask --void='{}' --superseded-by='{shown}'",
                strip_terminal_controls(&v.target.link)
            ));
        }
    }

    if !a.wait {
        out::out(&resume_command(&shown, a.as_bot, None));
        return Ok(());
    }
    out::err(&format!("  Waiting for an answer (up to {})… Ctrl-C to stop", super::ask_format_timeout(a.timeout)));
    let ctx = WaitCtx {
        channel_id,
        ts: ts.clone(),
        ts_v,
        thread_parent_ts: thread_ts,
        question,
        reactable,
        overflow,
        thread_only,
        seed_marker: seed_marker.to_string(),
        lang,
        audience,
        broadcast,
        asker_user_id: s.as_ref().map(|s| s.user_id.clone()).unwrap_or_default(),
        asker_bot_id: s.as_ref().map(|s| s.bot_id.clone()).unwrap_or_default(),
        timeout: a.timeout,
        cookie: a.cookie.clone(),
        shown,
        as_bot: a.as_bot,
        after: None,
        json: a.json,
        explain_exit: a.explain_exit,
        explain,
    };
    ask_wait_for_answer(c, token, &ctx)
}

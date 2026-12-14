//! `ask --edit=<link>`: cmdAskEdit, an open question of ours rebuilt through
//! the ask layout (askHasResponses locks the options once anyone answered).

use super::model::{apply_invalid_notice, ask_build_text, ask_flatten, ask_resolve_lang, ask_seed_marker, read_invalid_notice, ASK_EXPLAIN_MARKER, ASK_KEYCAPS, ASK_MARKER, ASK_MAX_REACTION_CHOICES, ASK_OTHER_MARKER};
use super::void::{load_own_open, Loaded};
use super::{die, encode_broadcasts, keycap_names, refuse_unresolved, seed_reactions_in_order, slack, tagged_ids, Ctx, EXIT_ERROR};
use crate::gate::{self, strip_terminal_controls, SelfId};
use crate::send::Stop;
use crate::{escapes, js, jsre, mentions, out, urlguard};
use serde_json::{json, Value};

/// What cmdAskEdit is given.
pub struct EditArgs {
    pub link: String,
    pub question: Option<String>,
    pub body: Option<String>,
    pub choices: Option<Vec<String>>,
    pub lang: Option<String>,
    pub code: Option<String>,
    pub as_bot: bool,
    pub mention_token: String,
    pub cookie: Option<String>,
    pub allow_url_adjacent: bool,
}

/// askHasResponses: a pressed keycap, someone else in the thread, or (in a
/// DM) a message after the question.
fn has_responses(c: &Ctx, token: &str, channel_id: &str, ts: &str, msg: &Value, me: Option<&SelfId>, cookie: Option<&str>) -> Result<bool, Stop> {
    let not_self = |u: &Value| matches!(u, Value::String(s) if me.is_none_or(|m| *s != m.user_id));
    let pressed = js::array(js::get(Some(msg), "reactions"))
        .iter()
        .any(|r| ASK_KEYCAPS.iter().any(|k| js::get(Some(r), "name") == Some(&json!(k.0))) && js::array(js::get(Some(r), "users")).iter().any(not_self));
    if pressed {
        return Ok(true);
    }
    let q = js::string_to_number(ts);
    let others = |msgs: Vec<Value>| msgs.iter().any(|m| js::to_number(js::get(Some(m), "ts")) > q && js::get(Some(m), "user").is_some_and(not_self) && !js::truthy(js::get(Some(m), "bot_id")));
    if js::to_number(js::get(Some(msg), "reply_count")) > 0.0 && others(slack::messages(&slack::replies(c.api, token, channel_id, ts, "100", cookie)?)) {
        return Ok(true);
    }
    if channel_id.starts_with('D') && others(slack::messages(&slack::history(c.api, token, channel_id, "30", Some(ts), cookie, true)?)) {
        return Ok(true);
    }
    Ok(false)
}

/// cmdAskEdit.
pub fn cmd_ask_edit(c: &Ctx, token: &str, a: &EditArgs) -> Result<(), Stop> {
    let cookie = a.cookie.as_deref();
    let me = super::self_identity(c.api, token, cookie)?;
    let t = match load_own_open(c, token, &a.link, me.as_ref(), a.as_bot, cookie)? {
        Loaded::Open(t) => t,
        Loaded::Void => die(&format!("✗ {}: a voided question cannot be edited", strip_terminal_controls(&a.link)), EXIT_ERROR),
        Loaded::Refused => out::exit(EXIT_ERROR),
    };
    let old = &t.target.parsed;
    if old.multi {
        // Editing a multi-select question (its ☑️ pill) is not ported yet.
        return Err(Stop::HandBack);
    }
    let channel_id = t.target.channel_id.as_str();
    let encode = |raw: &str| -> Result<String, Stop> {
        let (text, _) = encode_broadcasts(&escapes::unescape_arg(raw));
        let rep = mentions::encode_mentions_detailed(c.api, &a.mention_token, &text, Some(channel_id), cookie)?;
        refuse_unresolved(&rep.unresolved);
        Ok(rep.text)
    };
    let question = match &a.question {
        Some(q) => encode(q)?,
        None => old.question.clone(),
    };
    let body = match &a.body {
        Some(b) => encode(b)?,
        None => old.body.clone(),
    };
    let old_choices: Vec<String> = old.reactable.iter().chain(&old.overflow).cloned().collect();
    let choices: Vec<String> = match &a.choices {
        Some(cs) => cs.iter().map(|x| escapes::unescape_arg(x)).collect(),
        None => old_choices.clone(),
    };
    let flat = |v: &[String]| v.iter().map(|x| ask_flatten(x)).collect::<Vec<_>>();
    let changed = flat(&choices) != flat(&old_choices);
    if changed && has_responses(c, token, channel_id, &t.target.ts, &t.msg, me.as_ref(), cookie)? {
        die(
            &format!(
                "✗ This question already has responses (reactions or replies) — changing the choices would change what the pressed reactions mean.\n  The question and body can still be changed. To change the choices, void it and ask again:\n  slack ask --void='{}' --reask{} …",
                strip_terminal_controls(&a.link),
                if a.as_bot { " --as-bot" } else { "" }
            ),
            EXIT_ERROR,
        );
    }
    let both = format!("{question}\n{body}");
    let self_user = me.as_ref().map(|s| s.user_id.as_str());
    let tagged = tagged_ids(&both, true).iter().any(|id| Some(id.as_str()) != self_user);
    let broadcast = jsre::Re::new("<!(?:here|channel|everyone)", "").expect("the TypeScript's own pattern").test(&both);
    if !(tagged || broadcast || channel_id.starts_with('D')) {
        die("✗ The question would be addressed to nobody — keep an @mention of who can answer", EXIT_ERROR);
    }
    let lang = match &a.lang {
        Some(l) => ask_resolve_lang(Some(l), None, &[], &[], None).map_or(old.lang, |(l, _)| l),
        None => old.lang,
    };
    let reactable: Vec<String> = choices.iter().take(ASK_MAX_REACTION_CHOICES).cloned().collect();
    let overflow: Vec<String> = choices.iter().skip(ASK_MAX_REACTION_CHOICES).cloned().collect();
    let old_text = gate::string(Some(&t.msg), "text").unwrap_or("").to_string();
    let mut next = ask_build_text(c.copies, &question, &body, &reactable, &overflow, old.thread_only, lang, old.explain, old.multi);
    let invalid = read_invalid_notice(c.copies, &old_text);
    if !invalid.is_empty() {
        next = apply_invalid_notice(c.copies, &next, &invalid, lang);
    }
    let mut warn = |m: &str| out::err(m);
    urlguard::guard_url_boundaries(&next, a.allow_url_adjacent, &mut warn, &urlguard::ALL_SIDES, true).map_err(Stop::Error)?;
    if next == old_text {
        out::err("No changes.");
        return Ok(());
    }

    let code = gate::safety_code(&["ask-edit", &format!("{channel_id}:{}", t.target.ts), &next, self_user.unwrap_or("")]);
    if a.code.as_deref() != Some(code.as_str()) {
        let show = |label: &str, x: &str, y: &str| -> Vec<String> {
            if x == y {
                return vec![format!("  {label}: (unchanged)")];
            }
            let mut v = vec![format!("  {label}:")];
            v.extend(x.split('\n').map(|l| format!("    - {l}")));
            v.extend(y.split('\n').map(|l| format!("    + {l}")));
            v
        };
        let mut lines: Vec<String> = vec!["--- Editing question --------------------------".into(), gate::from_line(me.as_ref(), a.as_bot, None), format!("  {}", strip_terminal_controls(&a.link))];
        lines.extend(show("Question", &old.question, &question));
        lines.extend(show("Body", &old.body, &body));
        if changed {
            lines.push("  Choices (nobody has answered yet — pills are re-seeded):".into());
            lines.extend(old_choices.iter().enumerate().map(|(i, x)| format!("    - {}. {}", i + 1, ask_flatten(x))));
            lines.extend(choices.iter().enumerate().map(|(i, x)| format!("    + {}. {}", i + 1, ask_flatten(x))));
        } else {
            lines.push("  Choices: (unchanged)".into());
        }
        if lang != old.lang {
            lines.push(format!("  Language: {} → {} (the instructions are rewritten)", old.lang.as_str(), lang.as_str()));
        }
        // The same pronoun check as the ask gate, on the choices as they will read.
        let pronouns = super::pronoun::lines(c.copies.of(lang), &choices).map_err(|_| Stop::HandBack)?;
        lines.extend(pronouns.iter().map(|l| strip_terminal_controls(l)));
        lines.push("----------------------------------------------".into());
        let clock = gate::clock_line(c.cfg, crate::quiet::now_ms(), None)?;
        gate::require_code(a.code.as_deref(), &code, &lines, clock.as_deref());
    }

    let ts = json!(t.target.ts);
    slack::edit_plain(c.api, token, channel_id, &ts, &next, cookie)?;
    let seed_marker = if reactable.is_empty() { ASK_MARKER } else { ASK_OTHER_MARKER };
    let old_seed = ask_seed_marker(c.copies, &old_text).unwrap_or(ASK_MARKER);
    if changed {
        let tail = |m: &'static str| if old.explain { vec![m, ASK_EXPLAIN_MARKER] } else { vec![m] };
        let mut off = keycap_names(old.reactable.len());
        off.extend(tail(old_seed));
        for name in off {
            let _ = slack::reaction_remove(c.api, token, channel_id, &ts, name, cookie);
        }
        let mut on = keycap_names(reactable.len());
        on.extend(tail(seed_marker));
        seed_reactions_in_order(c.cfg, &on, |name| slack::reaction_add(c.api, token, channel_id, &ts, name, cookie), |name, why| out::err(&format!("  (could not add reaction {name}: {why})")));
    } else if old_seed != seed_marker {
        let swapped = slack::reaction_add(c.api, token, channel_id, &ts, seed_marker, cookie).and_then(|()| slack::reaction_remove(c.api, token, channel_id, &ts, old_seed, cookie));
        if let Err(e) = swapped {
            out::err(&format!("  (could not swap the marker to {seed_marker}: {})", slack::message(e)));
        }
    }
    out::err(&format!("✓ Edited: {}", strip_terminal_controls(&a.link)));
    Ok(())
}

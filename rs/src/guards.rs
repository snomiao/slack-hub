//! The warnings `send` (and `reply`, through it) prints on stderr and never
//! blocks on: the choice-question hint (ts/choiceHint.ts), the DM to
//! yourself, the unreplied guard (the last message is yours) and the
//! duplicate guard (a near-identical thread message, ts/cli.ts
//! normalizeForDup/textSimilarity).

use crate::config::HandBack;
use crate::jsre::{utf16, Re};
use crate::locales::Packs;
use serde_json::Value;
use std::collections::HashMap;
use std::collections::HashSet;

/// prose: the text without what cannot be part of a question — code, Slack's
/// `<…>` tokens, URLs.
fn prose(text: &str) -> String {
    let mut t = text.to_string();
    for src in ["```[\\s\\S]*?```", "`[^`\\n]*`", "<[^>\\s]*>", "https?:\\/\\/\\S+"] {
        // These compile: they are the TypeScript's own.
        if let Ok(re) = Re::new(src, "g") {
            t = re.replace_all_str(&t, " ");
        }
    }
    t
}

/// choiceQuestionLang: the language whose `choice_patterns` match a line of
/// the text's prose, if any. The patterns are compiled first, as there, so a
/// pack the binary cannot read hands back whatever the text.
pub fn choice_question_lang(packs: &Packs, text: &str) -> Result<Option<String>, HandBack> {
    let pats = packs.choice_patterns()?;
    for line in prose(text).split('\n') {
        for (lang, re) in &pats {
            if re.test(line) {
                return Ok(Some(lang.clone()));
            }
        }
    }
    Ok(None)
}

/// choiceHint.
pub fn choice_hint(target: &str) -> String {
    format!("hint: this looks like a choice question — use  slack ask '{target}' \"<question>\" <choice>…  so the reader can tap an answer instead of typing it")
}

/// The warning for a DM to yourself (cmdSend).
pub fn self_dm_warning(target: &str) -> String {
    format!(
        "Warning: \"{target}\" is a DM to yourself — Slack will NOT notify you of your own message.\n  To reach yourself with a notification, send as the bot:  slack send '{target}' '...' --as-bot"
    )
}

/// The unreplied guard's lines, around the command that edits the last message.
pub fn unreplied_lines(edit_cmd: &str) -> [String; 4] {
    [
        "⚠ They haven't replied yet (the last message is yours).".into(),
        "  To avoid a string of messages, consider editing your last message instead of sending a new one:".into(),
        format!("    {edit_cmd}"),
        "  To send anyway, confirm with --code=XXXX.".into(),
    ]
}

/// threadParticipants: everyone a thread reply notifies — each message's
/// `user` and `parent_user_id`, and the `reply_users` Slack lists.
pub fn thread_participants(msgs: &[Value]) -> HashSet<String> {
    let mut out = HashSet::new();
    for m in msgs {
        for k in ["user", "parent_user_id"] {
            if let Some(Value::String(u)) = crate::js::get(Some(m), k) {
                out.insert(u.clone());
            }
        }
        for u in crate::js::array(crate::js::get(Some(m), "reply_users")) {
            if let Value::String(u) = u {
                out.insert(u.clone());
            }
        }
    }
    out
}

/// `s.toLowerCase()`; `HandBack` where this binary cannot be sure the
/// TypeScript's runtime gives the same.
pub fn to_lower(s: &str) -> Result<String, HandBack> {
    // Characters whose lower case moved between Unicode versions, or depends
    // on context, are left to the JavaScript.
    if s.chars().any(|c| !c.is_ascii() && unsure_case(c)) {
        return Err(HandBack);
    }
    Ok(s.to_lowercase())
}

/// A character whose `toLowerCase` this binary does not vouch for: final
/// sigma's context, and the blocks whose case pairs are recent.
fn unsure_case(c: char) -> bool {
    matches!(c, '\u{3A3}' | '\u{1C89}'..='\u{1C8F}' | '\u{A7C0}'..='\u{A7FF}' | '\u{10570}'..='\u{105BF}' | '\u{10D50}'..='\u{10D8F}' | '\u{16EA0}'..='\u{16EDF}' | '\u{1E900}'..='\u{1E95F}')
}

/// normalizeForDup: lower case, Slack's `<@…>`/`<#…>`/`<!…>` markup and
/// punctuation as spaces, whitespace collapsed, trimmed.
fn normalize_for_dup(s: &str) -> Result<String, HandBack> {
    let markup = Re::new("<[@#!][^>]+>", "g").map_err(|_| HandBack)?;
    let punct = Re::new("[^\\p{L}\\p{N}\\s]", "gu").map_err(|_| HandBack)?;
    let ws = Re::new("\\s+", "g").map_err(|_| HandBack)?;
    let t = markup.replace_all_str(&to_lower(s)?, " ");
    let t = punct.replace_all_str(&t, " ");
    let t = ws.replace_all_str(&t, " ");
    Ok(crate::js::trim(&t).to_string())
}

/// textSimilarity: the Dice coefficient of the two texts' code-unit bigrams,
/// after normalizeForDup.
pub fn text_similarity(a: &str, b: &str) -> Result<f64, HandBack> {
    let na = utf16(&normalize_for_dup(a)?);
    let nb = utf16(&normalize_for_dup(b)?);
    if na.is_empty() || nb.is_empty() {
        return Ok(0.0);
    }
    if na == nb {
        return Ok(1.0);
    }
    let bigrams = |s: &[u16]| -> HashMap<(u16, u16), usize> {
        let mut m = HashMap::new();
        for w in s.windows(2) {
            *m.entry((w[0], w[1])).or_insert(0) += 1;
        }
        m
    };
    let ba = bigrams(&na);
    let bb = bigrams(&nb);
    if ba.is_empty() || bb.is_empty() {
        return Ok(0.0);
    }
    let overlap: usize = ba.iter().map(|(g, n)| bb.get(g).map_or(0, |o| (*n).min(*o))).sum();
    let total: usize = ba.values().sum::<usize>() + bb.values().sum::<usize>();
    Ok(if total == 0 { 0.0 } else { (2 * overlap) as f64 / total as f64 })
}

/// The duplicate guard: the thread message most like `message` (the first
/// of equals), when it is at least 82% alike, with its similarity in percent.
pub fn duplicate<'a>(message: &str, msgs: &'a [Value]) -> Result<Option<(u32, &'a Value)>, HandBack> {
    let mut best: (f64, Option<&Value>) = (0.0, None);
    for m in msgs {
        let t = crate::js::get(Some(m), "text").and_then(Value::as_str).unwrap_or("");
        if t.is_empty() {
            continue;
        }
        let sim = text_similarity(message, t)?;
        if sim > best.0 {
            best = (sim, Some(m));
        }
    }
    Ok(match best {
        (sim, Some(m)) if sim >= 0.82 => Some(((sim * 100.0).round() as u32, m)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similarity() {
        assert_eq!(text_similarity("Deploy done.", "deploy   DONE").unwrap(), 1.0);
        assert_eq!(text_similarity("", "x").unwrap(), 0.0);
        assert_eq!(text_similarity("<@U1> ok", "ok").unwrap(), 1.0);
        let s = text_similarity("night", "nacht").unwrap();
        assert!((s - 0.25).abs() < 1e-9, "{s}");
        assert_eq!(prose("a `x?` <https://a?b> https://c?d ```\ny?\n``` z?"), "a         z?");
    }

    #[test]
    fn participants() {
        let msgs = serde_json::json!([{ "user": "U1", "reply_users": ["U2", 3] }, { "parent_user_id": "U3" }]);
        let p = thread_participants(msgs.as_array().unwrap());
        assert!(p.contains("U1") && p.contains("U2") && p.contains("U3") && p.len() == 3);
    }
}

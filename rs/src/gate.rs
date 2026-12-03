//! The confirm-hash gate every write shares (ts/cli.ts safetyCode,
//! requireCode, senderLabel/fromLine), the text it is drawn with
//! (stripTerminalControls, ts/format.ts maskSecrets), the lookups its preview
//! makes (userName, destLabel, threadMsgLine, threadParentLine,
//! recipientTzFor), and friendlySlackError, which turns a failed write's
//! Slack error into one line of guidance.

use crate::api::{Api, Fail};
use crate::cache::Lookups;
use crate::config::{Config, HandBack};
use crate::{js, jsre, msgfmt, out, quiet};
use serde_json::Value;

/// safetyCode(...parts): the first 4 hex digits of the SHA-256 of the parts
/// joined by newlines.
pub fn safety_code(parts: &[&str]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, parts.join("\n").as_bytes());
    digest.as_ref()[..2].iter().map(|b| format!("{b:02x}")).collect()
}

/// stripTerminalControls: CSI sequences (`ESC [ params intermediates
/// final`), then every C0 and C1 control (newlines and tabs too), then the
/// bidi controls.
pub fn strip_terminal_controls(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut no_csi = Vec::with_capacity(c.len());
    let mut i = 0;
    while i < c.len() {
        if c[i] == '\u{1b}' && c.get(i + 1) == Some(&'[') {
            let mut j = i + 2;
            while j < c.len() && matches!(c[j], '0'..='9' | ';' | ':' | '?') {
                j += 1;
            }
            while j < c.len() && (' '..='/').contains(&c[j]) {
                j += 1;
            }
            if j < c.len() && ('@'..='~').contains(&c[j]) {
                i = j + 1;
                continue;
            }
        }
        no_csi.push(c[i]);
        i += 1;
    }
    no_csi
        .into_iter()
        .filter(|&ch| !matches!(ch, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}'))
        .filter(|&ch| !matches!(ch, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect()
}

/// ts/format.ts maskSecrets: every run of 32 or more of `[A-Za-z0-9_-]`
/// becomes its first four, `…` and how many were masked.
pub fn mask_secrets(text: &str) -> String {
    let token = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.len() >= 32 {
            out.push_str(&format!("{}…({} masked)", &run[..4], run.len() - 4));
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if token(c) {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// ts/cli.ts SCOPE_FOR_METHOD: the scope a Slack method needs, for
/// missing_scope guidance.
pub const SCOPE_FOR_METHOD: &[(&str, &str)] = &[
    ("reactions.add", "reactions:write"),
    ("reactions.remove", "reactions:write"),
    ("chat.postMessage", "chat:write"),
    ("chat.update", "chat:write"),
    ("chat.delete", "chat:write"),
    ("pins.add", "pins:write"),
    ("slackLists.create", "lists:write"),
    ("slackLists.items.create", "lists:write"),
    ("slackLists.items.update", "lists:write"),
    ("slackLists.items.list", "lists:read"),
    ("slackLists.access.set", "lists:write"),
    ("conversations.rename", "channels:manage (or groups:write for a private channel)"),
    ("conversations.replies", "channels:history (or groups:history)"),
    ("conversations.history", "channels:history (or groups:history)"),
];

/// `raw.match(/Slack error on (\S+): (\w+)/)`: the method and the code.
fn slack_error_parts(raw: &str) -> Option<(String, String)> {
    let re = jsre::Re::new(r"Slack error on (\S+): (\w+)", "").ok()?;
    let u = jsre::utf16(raw);
    let m = re.exec(&u, 0)?;
    Some((m.text(&u, 1)?, m.text(&u, 2)?))
}

/// friendlySlackError: a Slack error a write commonly meets, as one line of
/// guidance; any other message as it is.
pub fn friendly_slack_error(raw: &str) -> String {
    let Some((method, code)) = slack_error_parts(raw) else { return raw.to_string() };
    match code.as_str() {
        "missing_scope" => {
            let scope = SCOPE_FOR_METHOD.iter().find(|(m, _)| *m == method).map_or("the required", |(_, s)| *s);
            format!("Error: token lacks the {scope} scope (needed for {method}). Add it to your Slack App's User Token Scopes (or Bot Token Scopes if you use a bot token / --as-bot) — it must be on the token type the CLI actually uses — then reinstall to the workspace.")
        }
        "invalid_name" => "Error: not a valid emoji shortcode — use the name without colons (e.g. white_check_mark), and make sure it exists in the workspace.".into(),
        "already_reacted" => "Error: you've already added that reaction to the message.".into(),
        "no_reaction" => "Error: that reaction isn't on the message — nothing to remove.".into(),
        "message_not_found" => "Error: no message found at that timestamp in the channel — check the target ts/permalink.".into(),
        "channel_not_found" => "Error: channel not found — check the target.".into(),
        _ => raw.to_string(),
    }
}

/// ts/cli.ts Self: who `auth.test` says the acting token is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelfId {
    pub user_id: String,
    pub user: String,
    pub bot_id: String,
    pub team: String,
}

impl SelfId {
    /// From authScopes' fields (`?? ""` of what Slack sent). `None` for a
    /// value that is not a string: the TypeScript would then fail in its
    /// runtime's words somewhere along the gate, so the caller hands back.
    pub fn from_values(user_id: &Value, user: &Value, bot_id: &Value, team: &Value) -> Option<SelfId> {
        let s = |v: &Value| match v {
            Value::String(s) => Some(s.clone()),
            Value::Null => Some(String::new()),
            _ => None,
        };
        Some(SelfId { user_id: s(user_id)?, user: s(user)?, bot_id: s(bot_id)?, team: s(team)? })
    }
}

/// senderLabel: `@user (Uid) — Team`, ` [as bot]` when the bot token acts.
pub fn sender_label(me: Option<&SelfId>, as_bot: bool) -> String {
    let suffix = if as_bot { " [as bot]" } else { "" };
    let Some(me) = me else { return format!("(unknown — auth.test failed){suffix}") };
    let name = strip_terminal_controls(if !me.user.is_empty() { &me.user } else if !me.user_id.is_empty() { &me.user_id } else { "?" });
    let id = if me.user_id.is_empty() { String::new() } else { format!(" ({})", me.user_id) };
    let team = if me.team.is_empty() { String::new() } else { format!(" — {}", strip_terminal_controls(&me.team)) };
    format!("@{name}{id}{team}{suffix}")
}

/// fromLine: the `From:` line of a gate, its label padded to `pad` (6).
pub fn from_line(me: Option<&SelfId>, as_bot: bool, pad: Option<usize>) -> String {
    let label = js::pad_end_slice("From:", pad.unwrap_or(6).max(5), ' ');
    format!("  {label}{}", sender_label(me, as_bot))
}

/// The clock line requireCode prints under the preview (quietHoursNotice):
/// `when_ms` is when the message reaches its reader (now, for a send).
/// Worked out before the preview is printed, so that a zone this binary
/// cannot vouch for still hands back.
pub fn clock_line(cfg: &Config, when_ms: i64, recipient_tz: Option<&str>) -> Result<Option<String>, HandBack> {
    quiet::quiet_hours_notice(&|k| cfg.env.get(k).map(str::to_string), when_ms, recipient_tz)
}

/// requireCode: the preview on stdout, the clock under it (from
/// `clock_line`), then on stderr the mismatch (when a code was given) and
/// the code to rerun with; exit 1.
pub fn require_code(provided: Option<&str>, expected: &str, context: &[String], clock: Option<&str>) -> ! {
    for line in context {
        out::out(line);
    }
    if let Some(clock) = clock {
        out::out(clock);
    }
    if let Some(p) = provided {
        out::err(&format!("Code mismatch (got {p}, expected {expected})"));
    }
    out::err(&format!("Rerun with --code={expected}"));
    out::exit(1)
}


/// `typeof v === "string" ? v : undefined`.
pub fn string<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a str> {
    js::get(v, key).and_then(Value::as_str)
}

/// ts/slack.ts userName: display name, else real name, else handle, else the
/// id; the id when the lookup fails.
pub fn user_name(api: &Api, token: &str, user_id: &str, cookie: Option<&str>) -> String {
    let Ok(resp) = api.get(token, "users.info", &[("user", user_id)], cookie) else { return user_id.to_string() };
    let user = js::get(Some(&resp), "user");
    let display = js::get(js::get(user, "profile"), "display_name");
    // `display && display.length > 0`: a string that is not empty (an array
    // has a length too, but Slack never sends one).
    if let Some(Value::String(d)) = display {
        if !d.is_empty() {
            return d.clone();
        }
    }
    let v = js::coalesce(js::coalesce(js::get(user, "real_name"), js::get(user, "name")), None);
    match v {
        Some(v) => js::to_string(Some(v)),
        None => user_id.to_string(),
    }
}

/// threadMsgLine: `2026-06-11 08:05 @handle: head…` for one thread message,
/// its first line masked and cut at `head_len` code units. The author is
/// named (users.info) only on a terminal; off one, the user id stays.
pub fn thread_msg_line(api: &Api, token: &str, m: &Value, head_len: usize, cookie: Option<&str>) -> String {
    let author = match (string(Some(m), "user"), string(Some(m), "username")) {
        (Some(u), _) if std::io::IsTerminal::is_terminal(&std::io::stdout()) => user_name(api, token, u, cookie),
        (Some(u), _) => u.to_string(),
        (None, Some(n)) => n.to_string(),
        _ => "?".into(),
    };
    let text = string(Some(m), "text").unwrap_or("");
    let head = mask_secrets(text.split('\n').next().unwrap_or(""));
    let head_short = if js::utf16_len(&head) > head_len { format!("{}…", slice_utf16(&head, head_len)) } else { head };
    let ts = string(Some(m), "ts").unwrap_or("");
    let stamp = if ts.is_empty() { String::new() } else { slice_utf16(&msgfmt::slack_ts_to_iso(ts), 16).replacen('T', " ", 1) };
    if head_short.is_empty() {
        format!("{stamp} @{author}")
    } else {
        format!("{stamp} @{author}: {head_short}")
    }
}

/// threadParentLine: the thread's parent (the message whose ts is the
/// thread's, else the first) as a threadMsgLine of 40; the ts when the
/// thread could not be read.
pub fn thread_parent_line(api: &Api, token: &str, thread_ts: &str, msgs: &[Value], cookie: Option<&str>) -> String {
    let parent = msgs.iter().find(|m| js::to_string(js::get(Some(m), "ts")) == thread_ts).or(msgs.first());
    match parent {
        None => thread_ts.to_string(),
        Some(p) => thread_msg_line(api, token, p, 40, cookie),
    }
}

/// `s.slice(0, n)` in UTF-16 code units; half a surrogate pair is U+FFFD.
pub fn slice_utf16(s: &str, n: usize) -> String {
    let u: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&u)
}

/// ts/slack.ts conversationInfo: `conversations.info`.
pub fn conversation_info(api: &Api, token: &str, channel: &str, cookie: Option<&str>) -> Result<Value, Fail> {
    api.get(token, "conversations.info", &[("channel", channel)], cookie)
}

/// `/^#?[CDG][A-Z0-9]{8,}$/`.
fn is_id_ref(r: &str) -> bool {
    let id = r.strip_prefix('#').unwrap_or(r);
    let mut b = id.bytes();
    matches!(b.next(), Some(b'C' | b'D' | b'G')) && id.len() >= 9 && b.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Does destLabel read conversations.info for `r` (a raw id, or a target
/// that is neither `#name` nor `@name`)?
pub fn dest_needs_info(r: &str) -> bool {
    is_id_ref(r) || (!r.starts_with('#') && !r.starts_with('@'))
}

/// destLabel: `#general (C…)` or `@handle (D…)` for a gate; the target as
/// typed when it already names the place, the id alone when nothing better
/// can be read.
pub fn dest_label(api: &Api, token: &str, channel_id: &str, r: &str, cookie: Option<&str>) -> String {
    dest_label_with(api, token, channel_id, r, None, cookie)
}

/// destLabel, given the answer of the conversations.info it reads when the
/// caller has it already (cmdSend's, started beside its other lookups).
pub fn dest_label_with(api: &Api, token: &str, channel_id: &str, r: &str, info: Option<&Result<Value, Fail>>, cookie: Option<&str>) -> String {
    let mut name = r.to_string();
    if dest_needs_info(r) {
        let fetched;
        let info = match info {
            Some(i) => i,
            None => {
                fetched = conversation_info(api, token, channel_id, cookie);
                &fetched
            }
        };
        name = match info {
            Err(_) => channel_id.to_string(),
            Ok(info) => {
                let ch = js::get(Some(info), "channel").filter(|v| v.is_object());
                if js::get(ch, "is_im") == Some(&Value::Bool(true)) {
                    match string(ch, "user").filter(|u| !u.is_empty()) {
                        Some(uid) => format!("@{}", user_name(api, token, uid, cookie)),
                        None => channel_id.to_string(),
                    }
                } else {
                    match string(ch, "name") {
                        Some(n) => format!("#{n}"),
                        None => channel_id.to_string(),
                    }
                }
            }
        };
    }
    if name == channel_id {
        channel_id.to_string()
    } else {
        format!("{name} ({channel_id})")
    }
}

/// The other member of a 1:1 DM in conversations.info's answer.
pub fn counterpart_in(info: &Value) -> Option<String> {
    let ch = js::get(Some(info), "channel").filter(|v| v.is_object());
    if js::get(ch, "is_im") != Some(&Value::Bool(true)) {
        return None;
    }
    string(ch, "user").map(str::to_string)
}

/// imCounterpart / dmCounterparty: the other member of a 1:1 DM; `None` for
/// any other channel or a failed lookup (no request for a non-`D` id).
pub fn im_counterpart(api: &Api, token: &str, channel_id: &str, cookie: Option<&str>) -> Option<String> {
    if !channel_id.starts_with('D') {
        return None;
    }
    counterpart_in(&conversation_info(api, token, channel_id, cookie).ok()?)
}

/// isSelfDmChannel, given conversations.info's answer.
pub fn is_self_dm_in(info: &Result<Value, Fail>, self_user_id: Option<&str>) -> bool {
    let (Some(me), Ok(info)) = (self_user_id.filter(|u| !u.is_empty()), info) else { return false };
    let ch = js::get(Some(info), "channel").filter(|v| v.is_object());
    js::get(ch, "is_im") == Some(&Value::Bool(true)) && string(ch, "user") == Some(me)
}

/// isSelfDmChannel: is `channel_id` the token owner's DM with themselves?
pub fn is_self_dm_channel(api: &Api, token: &str, channel_id: &str, self_user_id: Option<&str>, cookie: Option<&str>) -> bool {
    let Some(me) = self_user_id.filter(|u| !u.is_empty()) else { return false };
    if !channel_id.starts_with('D') {
        return false;
    }
    let Ok(info) = conversation_info(api, token, channel_id, cookie) else { return false };
    let ch = js::get(Some(&info), "channel").filter(|v| v.is_object());
    js::get(ch, "is_im") == Some(&Value::Bool(true)) && string(ch, "user") == Some(me)
}

/// ts/todo.ts userTzCached: the person's IANA zone, `None` when Slack has
/// none (bots and USLACKBOT count as none); cached in cache.json for an hour
/// as the zone or `?`, except when the lookup failed. The cache is scoped by
/// the token's team (cacheScope, auth.test memoised per token).
pub fn user_tz(api: &Api, lookups: &mut Lookups, token: &str, user_id: &str, cookie: Option<&str>) -> Option<String> {
    let scope = lookups.cache_scope(api, token, cookie);
    let key = format!("tz:{user_id}");
    if let Some(hit) = lookups.cache.get_user(&scope, &key) {
        return (hit != "?").then_some(hit);
    }
    let resp = api.retry("users.info", || api.get(token, "users.info", &[("user", user_id)], cookie)).ok()?;
    let user = js::get(Some(&resp), "user");
    let tz = if js::get(user, "is_bot") == Some(&Value::Bool(true)) || user_id == "USLACKBOT" {
        None
    } else {
        string(user, "tz").filter(|t| !t.is_empty()).map(str::to_string)
    };
    lookups.cache.set_user(&scope, &key, Value::String(tz.clone().unwrap_or_else(|| "?".into())));
    tz
}

/// recipientTzFor: the DM recipient's zone, for the quiet-hours line;
/// `None` for a channel, a failed lookup, or someone with no zone.
pub fn recipient_tz(api: &Api, lookups: &mut Lookups, token: &str, channel_id: &str, cookie: Option<&str>) -> Option<String> {
    let other = im_counterpart(api, token, channel_id, cookie)?;
    user_tz(api, lookups, token, &other, cookie)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_text() {
        // sha256("a\nb") = 0b7b7a…
        assert_eq!(safety_code(&["a", "b"]).len(), 4);
        assert_eq!(safety_code(&[""]), "e3b0");
        assert_eq!(strip_terminal_controls("\u{1b}[31mred\u{1b}[0m\tx\ny\u{202e}z\u{1b}[?25h\u{1b}[1"), "redxyz[1");
        assert_eq!(strip_terminal_controls("\u{85}a\u{9f}"), "a");
        let key = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
        assert_eq!(mask_secrets(&format!("key {key}!")), "key sk-a…(35 masked)!");
        assert_eq!(mask_secrets("short_one"), "short_one");
    }

    #[test]
    fn friendly() {
        assert_eq!(friendly_slack_error("Slack error on chat.postMessage: channel_not_found"), "Error: channel not found — check the target.");
        assert!(friendly_slack_error("Slack error on chat.postMessage: missing_scope").contains("lacks the chat:write scope (needed for chat.postMessage)"));
        assert!(friendly_slack_error("Slack error on conversations.history?channel=C1&limit=1: missing_scope").contains("the required scope (needed for conversations.history?channel=C1&limit=1)"));
        assert_eq!(friendly_slack_error("Slack error on a:b: c: d"), "Slack error on a:b: c: d");
        let parts = |s: &str| slack_error_parts(s).map(|(a, b)| format!("{a}|{b}"));
        assert_eq!(parts("Slack error on a:b: c: d").as_deref(), Some("a:b|c"));
        assert_eq!(parts("x Slack error on m: invalid_name — more").as_deref(), Some("m|invalid_name"));
        assert_eq!(slack_error_parts("Slack error on : x"), None);
        assert_eq!(slack_error_parts("Slack error on m: -x"), None);
        assert_eq!(friendly_slack_error("boom"), "boom");
    }

    #[test]
    fn labels() {
        let me = SelfId { user_id: "U1".into(), user: "me".into(), bot_id: String::new(), team: "Acme".into() };
        assert_eq!(sender_label(Some(&me), true), "@me (U1) — Acme [as bot]");
        assert_eq!(sender_label(None, false), "(unknown — auth.test failed)");
        assert_eq!(from_line(Some(&me), false, None), "  From: @me (U1) — Acme");
        assert_eq!(from_line(None, false, Some(9)), "  From:    (unknown — auth.test failed)");
        assert!(is_id_ref("#C00000001") && is_id_ref("D12345678") && !is_id_ref("#general") && !is_id_ref("C1234567"));
    }
}

//! `slack channel invite <channel> <users..>`, `slack channel create <name>`
//! (`new`) and `slack channel rename <channel> <new-name>` (`mv`): the inline
//! yargs handlers of ts/cli.ts's `channel` group, each behind its
//! confirm-hash gate, as main.rs' NATIVE table dispatches them (group aliases
//! `channels`, `ch`). tests/parity/channel-files.test.ts holds the proof.
//!
//! Each handler prints its own failures and exits (none reaches yargs'
//! `.fail`). Up to the write, whatever only the JavaScript can answer is
//! handed back; from it on (`out::commit_write`), every failure is reported
//! here.

use crate::api::{Api, Fail};
use crate::gate::{self, SelfId};
use crate::middleware::Ready;
use crate::send::{arg_str, Code};
use crate::yargs::Argv;
use crate::{js, jsre, out, quiet, resolve};
use serde_json::{json, Value};

/// `argv.code` as these handlers compare it (`argv.code !== code`), not only
/// when truthy: `--code=` is a code that does not match.
fn code_of(argv: &Argv) -> Option<Code> {
    match argv.get("code") {
        None | Some(Value::Null) => None,
        Some(Value::String(c)) => Some(Code { text: c.clone(), matchable: true }),
        Some(v) => Some(Code { text: js::to_string(Some(v)), matchable: false }),
    }
}

/// Does `argv.code` confirm `expected`?
fn confirms(code: Option<&Code>, expected: &str) -> bool {
    code.is_some_and(|c| c.matchable && c.text == expected)
}

/// A string array of argv (`<users..>`, `--invite`), each element as
/// `String(x)` writes it; empty when absent.
fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(|v| js::to_string(Some(v))).collect(),
        Some(v) => vec![js::to_string(Some(v))],
    }
}

/// `s.replace(/^#/, "").toLowerCase()`; `None` for a lower case this binary
/// is not sure of.
fn channel_name(s: &str) -> Option<String> {
    js::to_lower(s.strip_prefix('#').unwrap_or(s))
}

/// Would resolveUserId(ref) be answered here? A name it would lower-case is
/// checked before anything is sent, so a name this binary cannot lower-case
/// is handed back rather than found unanswerable after a write.
fn resolvable(r: &str) -> bool {
    let bare = r.strip_prefix('@').unwrap_or(r);
    resolve::is_user_id(bare) || !r.starts_with('@') || !matches!(resolve::norm_name(bare), Err(Fail::HandBack))
}

/// The token and cookie the channel commands act with (`tok`, `ck`).
fn tokens(ready: &Ready) -> (String, Option<&str>) {
    let t = crate::send::token_of(ready);
    ready.tok();
    (t, ready.cookie.as_deref())
}

/// ts/cli.ts channelWriteIdentity: under --as-bot the bot token, no cookie,
/// and with -w the check that the bot is of that workspace (auth.test of
/// both at once, the selected one first); otherwise `tok`, `ck`.
fn write_identity<'r>(ready: &'r Ready, argv: &Argv, api: &Api) -> (String, Option<&'r str>, bool) {
    if argv.get("as-bot") != Some(&Value::Bool(true)) {
        let (t, c) = tokens(ready);
        return (t, c, false);
    }
    let bot = crate::delete::require_bot_token(ready);
    if ready.workspace.as_deref().is_some_and(|w| !w.is_empty()) {
        let (user, cookie) = tokens(ready);
        let selected = api.auth_scopes(&user, cookie);
        let theirs = api.auth_scopes(&bot, None);
        // Promise.all: the first to fail is what is thrown.
        let (selected, theirs) = match (selected, theirs) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(Fail::HandBack), _) | (_, Err(Fail::HandBack)) => out::hand_back(),
            (Err(e), _) | (_, Err(e)) => crate::cli::fail(&e.message()),
        };
        if !js::strict_eq(Some(&selected.url), Some(&theirs.url)) {
            out::err("Error: --as-bot token belongs to a different workspace than -w; select that workspace's bot token.");
            out::exit(2)
        }
    }
    (bot, None, true)
}

/// selfIdentity, its hand-back taken.
fn me(api: &Api, token: &str, cookie: Option<&str>) -> Option<SelfId> {
    crate::delete::self_identity(api, token, cookie).unwrap_or_else(|_| out::hand_back())
}

/// requireCode with the clock line of now.
fn gate(ready: &Ready, code: Option<&Code>, expected: &str, lines: &[String]) -> ! {
    let Ok(clock) = gate::clock_line(&ready.cfg, quiet::now_ms(), None) else { out::hand_back() };
    gate::require_code(code.map(|c| c.text.as_str()), expected, lines, clock.as_deref())
}

const FOOTER: &str = "--------------------------------────────────";

/// `/^[UW][A-Z0-9]{2,}$/`: a user id as `channel invite` takes one as it is.
fn looks_like_user_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && matches!(b[0], b'U' | b'W') && b[1..].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

// ─────────────────────────────── invite ───────────────────────────────

/// The `channel invite` handler.
pub fn invite(ready: &Ready, argv: &Argv) -> ! {
    let (channel_ref, users) = (arg_str(argv, "channel").unwrap_or_default(), strings(argv.get("users")));
    let code = code_of(argv);
    if !users.iter().filter(|r| !looks_like_user_id(r)).all(|r| resolvable(r)) {
        out::hand_back()
    }
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let (token, cookie, as_bot) = write_identity(ready, argv, &api);
    let resolved = resolve::resolve_channel(&api, &token, &channel_ref, cookie).and_then(|channel| {
        let mut ids = Vec::new();
        for r in &users {
            ids.push(if looks_like_user_id(r) { r.clone() } else { resolve::resolve_user_id(&api, &token, r, cookie)? });
        }
        Ok((channel, ids))
    });
    let (channel, ids) = match resolved {
        Ok(v) => v,
        Err(Fail::HandBack) => out::hand_back(),
        Err(e) => {
            out::err(&gate::friendly_slack_error(&e.message()));
            out::exit(1)
        }
    };
    let me = me(&api, &token, cookie);
    let label = gate::dest_label(&api, &token, &channel, &channel_ref, cookie);
    let users_s = ids.join(",");
    let expected = gate::safety_code(&["channel-invite", &channel, &users_s, me.as_ref().map_or("", |m| m.user_id.as_str())]);
    if !confirms(code.as_ref(), &expected) {
        let lines = [
            "--- Inviting to a channel --------------------".to_string(),
            gate::from_line(me.as_ref(), as_bot, Some(9)),
            format!("  channel: {label}"),
            format!("  users:   {}", ids.join(", ")),
            FOOTER.to_string(),
        ];
        gate(ready, code.as_ref(), &expected, &lines);
    }
    out::commit_write("conversations.invite");
    match api.post(&token, "conversations.invite", &json!({ "channel": channel, "users": users_s }), cookie) {
        Ok(_) => {}
        Err(e) => {
            let raw = e.message();
            // Inviting someone already there is not a failure worth exit 1.
            if !raw.contains("already_in_channel") {
                let hint = if raw.contains("not_in_channel") { "\n  The inviter must be a member of the channel first." } else { "" };
                out::err(&format!("✗ invite failed: {}{hint}", gate::friendly_slack_error(&raw)));
                out::exit(1)
            }
        }
    }
    out::out(&format!("✓ Invited {} to {label}", ids.len()));
    out::exit(0)
}

// ─────────────────────────────── create ───────────────────────────────

/// The `channel create` handler.
pub fn create(ready: &Ready, argv: &Argv) -> ! {
    let invites = strings(argv.get("invite"));
    // A name whose lower case is not sure here: see `resolvable`.
    let Some(name) = channel_name(&arg_str(argv, "name").unwrap_or_default()) else { out::hand_back() };
    let is_private = argv.get("private") == Some(&Value::Bool(true));
    let invites: Vec<String> = invites.into_iter().filter(|r| !r.is_empty()).collect();
    let code = code_of(argv);
    let to_resolve = |r: &&String| !(r.starts_with('U') || r.starts_with('W'));
    if !invites.iter().filter(to_resolve).all(|r| resolvable(r)) {
        out::hand_back()
    }
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let (token, cookie, as_bot) = write_identity(ready, argv, &api);
    let me = me(&api, &token, cookie);
    let mark = if is_private { "🔒 " } else { "#" };
    let expected = gate::safety_code(&[&name, if is_private { "true" } else { "false" }, &invites.join(","), me.as_ref().map_or("", |m| m.user_id.as_str())]);
    if !confirms(code.as_ref(), &expected) {
        let mut lines = vec![
            "--- Creating channel -------------------------".to_string(),
            gate::from_line(me.as_ref(), as_bot, Some(9)),
            format!("  name:    {mark}{name}"),
            format!("  private: {is_private}"),
        ];
        if !invites.is_empty() {
            lines.push(format!("  invite:  {}", invites.join(", ")));
        }
        lines.push(FOOTER.to_string());
        gate(ready, code.as_ref(), &expected, &lines);
    }
    out::commit_write("conversations.create");
    let resp = match api.post(&token, "conversations.create", &json!({ "name": name, "is_private": is_private }), cookie) {
        Ok(r) => r,
        Err(e) => {
            out::err(&e.message());
            out::exit(1)
        }
    };
    // `{ id: resp.channel?.id ?? "", name: resp.channel?.name ?? name }`.
    let ch = js::get(Some(&resp), "channel");
    let id = js::coalesce(js::get(ch, "id"), None).cloned().unwrap_or_else(|| json!(""));
    let created_name = js::coalesce(js::get(ch, "name"), None).cloned().unwrap_or_else(|| json!(name));
    out::out(&format!("✓ Created {mark}{}  ({})", js::to_string(Some(&created_name)), js::to_string(Some(&id))));
    if invites.is_empty() {
        out::exit(0)
    }
    let mut ids: Vec<String> = Vec::new();
    for r in &invites {
        if !to_resolve(&r) {
            ids.push(r.clone());
            continue;
        }
        match resolve::resolve_user_id(&api, &token, r, cookie) {
            Ok(u) => ids.push(u),
            Err(e) => out::err(&format!("  ! could not resolve {r}: {}", e.message())),
        }
    }
    // A guest's invite can succeed without adding them: warn first
    // (fail-soft, a failed lookup says nothing).
    for uid in &ids {
        match api.get(&token, "users.info", &[("user", uid)], cookie) {
            Ok(info) => {
                let u = js::get(Some(&info), "user");
                if js::get(u, "is_ultra_restricted") == Some(&Value::Bool(true)) {
                    out::err(&format!("⚠ {uid} is a single-channel guest — Slack restricts them to their one existing channel; this invite will likely report success but not actually add them."));
                } else if js::get(u, "is_restricted") == Some(&Value::Bool(true)) {
                    out::err(&format!("⚠ {uid} is a multi-channel guest — double-check they were actually added (guest invites can silently no-op depending on workspace restrictions)."));
                }
            }
            Err(_) => {}
        }
    }
    if !ids.is_empty() {
        out::commit_write("conversations.invite");
        match api.post(&token, "conversations.invite", &json!({ "channel": id, "users": ids.join(",") }), cookie) {
            Ok(_) => out::out(&format!("✓ Invited {} member{}", ids.len(), if ids.len() == 1 { "" } else { "s" })),
            Err(e) => out::err(&format!("  ! invite failed: {}", e.message())),
        }
    }
    out::exit(0)
}

// ─────────────────────────────── rename ───────────────────────────────

/// `/^[CG][A-Z0-9]{8,}$/`: a channel id `rename` takes without a `#`.
fn looks_like_channel_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 9 && matches!(b[0], b'C' | b'G') && b[1..].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// The properties every object has in JavaScript (Object.prototype's, in
/// bun): `hint[code]` finds them too, and console.error prints the function
/// (or the prototype) as bun inspects it.
const OBJECT_PROTOTYPE: &[&str] = &[
    "constructor", "__defineGetter__", "__defineSetter__", "hasOwnProperty", "__lookupGetter__", "__lookupSetter__",
    "isPrototypeOf", "propertyIsEnumerable", "toString", "valueOf", "__proto__", "toLocaleString",
];

/// The guidance for a refused rename: `raw.match(/Slack error on
/// conversations\.rename: (\w+)/)?.[1]` looked up in the handler's hints,
/// Object.prototype's properties included (as bun's console.error prints
/// them: `[Function: toString]`).
fn rename_hint(raw: &str, new_name: &str, old_name: &str) -> Option<String> {
    let re = jsre::Re::new(r"Slack error on conversations\.rename: (\w+)", "").expect("the TypeScript's own pattern");
    let u = jsre::utf16(raw);
    let code = re.exec(&u, 0).and_then(|m| m.text(&u, 1))?;
    if OBJECT_PROTOTYPE.contains(&code.as_str()) {
        return Some(match code.as_str() {
            "constructor" => "[Function: Object]".to_string(),
            "__proto__" => "[Object: null prototype] {}".to_string(),
            name => format!("[Function: {name}]"),
        });
    }
    Some(match code.as_str() {
        "name_taken" => format!("Error: a channel named #{new_name} already exists."),
        "invalid_name" => format!("Error: \"{new_name}\" is not a valid channel name (lowercase letters, numbers, hyphens, underscores; max 80 chars)."),
        "invalid_name_specials" => format!("Error: \"{new_name}\" contains characters Slack doesn't allow in channel names."),
        "invalid_name_maxlength" => format!("Error: \"{new_name}\" is too long (max 80 chars)."),
        "invalid_name_required" => "Error: the new channel name can't be empty.".to_string(),
        "not_authorized" => format!("Error: this token isn't allowed to rename #{old_name} (workspace settings may restrict renaming to admins or the channel creator)."),
        "not_in_channel" => format!("Error: this token isn't a member of #{old_name} — join it first."),
        "is_archived" => format!("Error: #{old_name} is archived — unarchive it before renaming."),
        _ => return None,
    })
}

/// The `channel rename` handler.
pub fn rename(ready: &Ready, argv: &Argv) -> ! {
    let new_name = if argv.has("newName") { arg_str(argv, "newName") } else { arg_str(argv, "new-name") }.unwrap_or_default();
    let r = arg_str(argv, "channel").unwrap_or_default();
    let dry_run = argv.get("dryRun").or_else(|| argv.get("dry-run")) == Some(&Value::Bool(true));
    let code = code_of(argv);
    if r.starts_with('@') {
        out::err(&format!("Error: {r} is a DM — only channels can be renamed."));
        out::exit(1)
    }
    // A bare word is a channel name unless it is shaped like an ID.
    let channel_ref = if r.starts_with('#') || looks_like_channel_id(&r) { r.clone() } else { format!("#{r}") };
    // A name whose lower case is not sure here: see `resolvable`.
    let Some(new_name) = channel_name(&new_name) else { out::hand_back() };
    let (token, cookie) = tokens(ready);
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let channel_id = match resolve::resolve_channel(&api, &token, &channel_ref, cookie) {
        Ok(c) => c,
        Err(Fail::HandBack) => out::hand_back(),
        Err(e) => {
            out::err(&format!("Error: could not resolve channel {r}: {}", e.message()));
            out::exit(1)
        }
    };
    let bare_ref = channel_ref.strip_prefix('#').unwrap_or(&channel_ref).to_string();
    // conversations.info only labels the preview: a token without
    // channels:read can still rename. A channel that is not there cannot.
    let old_name = match gate::conversation_info(&api, &token, &channel_id, cookie) {
        Ok(info) => {
            let ch = js::get(Some(&info), "channel");
            if js::get(ch, "is_im") == Some(&Value::Bool(true)) || js::get(ch, "is_mpim") == Some(&Value::Bool(true)) {
                out::err(&format!("Error: {channel_id} is a DM — only channels can be renamed."));
                out::exit(1)
            }
            gate::string(ch, "name").map_or(bare_ref, str::to_string)
        }
        Err(Fail::HandBack) => out::hand_back(),
        Err(e) => {
            if e.message().contains("channel_not_found") {
                out::err(&format!("Error: could not resolve channel {r}: channel not found (or not visible to this token)."));
                out::exit(1)
            }
            bare_ref
        }
    };
    if dry_run {
        out::out(&format!("#{old_name} -> #{new_name}  ({channel_id})"));
        out::out("(dry run — conversations.rename not called)");
        out::exit(0)
    }
    let me = me(&api, &token, cookie);
    let expected = gate::safety_code(&["rename", &channel_id, &new_name, me.as_ref().map_or("", |m| m.user_id.as_str())]);
    if !confirms(code.as_ref(), &expected) {
        let lines = [
            "--- Renaming channel -------------------------".to_string(),
            gate::from_line(me.as_ref(), false, Some(9)),
            format!("  channel: {channel_id}"),
            format!("  from:    #{old_name}"),
            format!("  to:      #{new_name}"),
            FOOTER.to_string(),
        ];
        gate(ready, code.as_ref(), &expected, &lines);
    }
    out::commit_write("conversations.rename");
    match api.post(&token, "conversations.rename", &json!({ "channel": channel_id, "name": new_name }), cookie) {
        Ok(resp) => {
            // `{ id: resp.channel?.id ?? channel, name: resp.channel?.name ?? name }`.
            let ch = js::get(Some(&resp), "channel");
            let id = js::coalesce(js::get(ch, "id"), None).cloned().unwrap_or_else(|| json!(channel_id));
            let renamed = js::coalesce(js::get(ch, "name"), None).cloned().unwrap_or_else(|| json!(new_name));
            out::out(&format!("✓ Renamed #{old_name} -> #{}  ({})", js::to_string(Some(&renamed)), js::to_string(Some(&id))));
            out::exit(0)
        }
        Err(e) => {
            let raw = e.message();
            let hint = rename_hint(&raw, &new_name, &old_name);
            out::err(&hint.unwrap_or_else(|| gate::friendly_slack_error(&raw)));
            out::exit(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes() {
        assert!(looks_like_user_id("U12") && looks_like_user_id("W0ABC") && !looks_like_user_id("U1") && !looks_like_user_id("Uab") && !looks_like_user_id("@U123"));
        assert!(looks_like_channel_id("C00000001") && looks_like_channel_id("G12345678") && !looks_like_channel_id("D12345678") && !looks_like_channel_id("C1234567"));
        assert_eq!(channel_name("#Dev-Ops").as_deref(), Some("dev-ops"));
        assert_eq!(channel_name("##x").as_deref(), Some("#x"));
        assert_eq!(channel_name("ΣΑΣ").as_deref(), Some("σας"));
        assert!(resolvable("@alice") && resolvable("U1") && resolvable("@U0000001") && resolvable("bob") && resolvable("@Σ"));
    }

    #[test]
    fn hints() {
        let h = |raw: &str| rename_hint(raw, "new", "old");
        assert_eq!(h("Slack error on conversations.rename: name_taken"), Some("Error: a channel named #new already exists.".into()));
        assert_eq!(h("Slack error on conversations.rename: is_archived — x"), Some("Error: #old is archived — unarchive it before renaming.".into()));
        assert_eq!(h("Slack error on conversations.rename: missing_scope"), None);
        assert_eq!(h("Slack rate limited on conversations.rename — retry after 60s"), None);
        assert_eq!(h("Slack error on conversations.rename: toString").as_deref(), Some("[Function: toString]"));
        assert_eq!(h("Slack error on conversations.rename: constructor").as_deref(), Some("[Function: Object]"));
        assert_eq!(h("Slack error on conversations.rename: __proto__").as_deref(), Some("[Object: null prototype] {}"));
        assert_eq!(h("Slack error on conversations.rename: -x"), None);
    }
}

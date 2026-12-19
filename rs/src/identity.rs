//! `slack @<who> <command> …`: ts/identity.ts — splitWho, listIdentities,
//! applyIdentity, inAgent and userSessionRefusal.

use crate::config::{Config, Env, HandBack};
use crate::dotenv;
use crate::settings::{self, Fail, Scope};
use crate::yaml::Js;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bot,
    User,
}

impl Kind {
    #[cfg(test)]
    pub fn name(self) -> &'static str {
        match self {
            Kind::Bot => "bot",
            Kind::User => "user",
        }
    }
}

/// ts/identity.ts Identity.
#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    pub kind: Kind,
    pub env: Option<String>,
    pub env_file: Option<String>,
    pub profile: Option<String>,
}

/// `WHO_RE.test("@" + name)`: `^@([a-z0-9][a-z0-9._-]{0,63})$`.
pub fn valid_who(name: &str) -> bool {
    let b = name.as_bytes();
    let first = |c: &u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    !b.is_empty() && b.len() <= 64 && first(&b[0]) && b[1..].iter().all(|c| first(c) || matches!(c, b'.' | b'_' | b'-'))
}

/// ts/identity.ts splitWho: `@who` as the first argument, and the rest.
pub fn split_who(args: &[String]) -> (Option<String>, &[String]) {
    match args.first().and_then(|a| a.strip_prefix('@')).filter(|w| valid_who(w)) {
        Some(who) => (Some(who.to_string()), &args[1..]),
        None => (None, args),
    }
}

/// ts/identity.ts asIdentity.
fn as_identity(v: &Js) -> Option<Identity> {
    if !v.is_object() {
        return None;
    }
    let kind = match v.get("kind") {
        Some(Js::Str(k)) if k == "bot" => Kind::Bot,
        Some(Js::Str(k)) if k == "user" => Kind::User,
        _ => return None,
    };
    let string = |k: &str| v.get(k).and_then(Js::as_str).map(str::to_string);
    let env = string("env").filter(|e| e.starts_with(|c: char| c.is_ascii_uppercase() || c == '_') && e.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'));
    Some(Identity { kind, env, env_file: string("env_file"), profile: string("profile") })
}

/// `Map.set`: a name already there keeps its place.
fn set(out: &mut Vec<(String, Identity)>, name: &str, id: Identity) {
    match out.iter_mut().find(|(n, _)| n == name) {
        Some(slot) => slot.1 = id,
        None => out.push((name.to_string(), id)),
    }
}

/// One parsed settings file's `identities:`, added to `out`.
pub fn identities_from(raw: &Js, out: &mut Vec<(String, Identity)>) {
    let Some(ids) = raw.get("identities").filter(|v| v.is_object()) else { return };
    for (name, v) in ids.entries() {
        if let Some(id) = as_identity(v) {
            if valid_who(&name) {
                set(out, &name, id);
            }
        }
    }
}

/// ts/identity.ts listIdentities: the global scope's, then the nearest
/// `.slack-hub/`'s (settings.yml, then settings.local.yml unless the scope is
/// restricted); nearer wins. A settings.yml that cannot be read is the
/// error readSettingsFile throws; a settings.local.yml bun cannot read is skipped.
pub fn list_identities(cfg: &Config) -> Result<Vec<(String, Identity)>, Fail> {
    let near = settings::find_scope(cfg)?;
    let scopes = if near.global { vec![near] } else { vec![Scope { dir: settings::global_scope_dir(cfg)?, global: true }, near] };
    let mut out = Vec::new();
    for s in &scopes {
        let base = settings::read_settings_file(&settings::join(&s.dir, "settings.yml"))?;
        let files: &[&str] = if base.restrict_to_subscriptions { &["settings.yml"] } else { &["settings.yml", "settings.local.yml"] };
        for f in files {
            let text = match settings::read_file(&settings::join(&s.dir, f)) {
                Ok(Some(t)) => t,
                Ok(None) | Err(Fail::Error(_)) => continue,
                Err(Fail::HandBack) => return Err(Fail::HandBack),
            };
            // A file bun fails on is skipped (`catch { continue; }`).
            let Ok(raw) = settings::parse(&text) else { continue };
            identities_from(&raw, &mut out);
        }
    }
    Ok(out)
}

/// ts/identity.ts readEnvFile, after `~` is the home directory. `Ok(None)`:
/// it cannot be read. Read as `readFileSync(path, "utf8")` decodes (bytes
/// that are not UTF-8 as U+FFFD). Never `Err`.
fn read_env_file(cfg: &Config, path: &str) -> Result<Option<Vec<(String, String)>>, HandBack> {
    let expanded = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", cfg.homedir().to_string_lossy()),
        _ => path.to_string(),
    };
    let Ok(bytes) = std::fs::read(&expanded) else { return Ok(None) };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.split('\n') {
        if let Some((k, v)) = dotenv::identity_line(line) {
            match out.iter_mut().find(|(n, _)| *n == k) {
                Some(slot) => slot.1 = v,
                None => out.push((k, v)),
            }
        }
    }
    Ok(Some(out))
}

/// ts/identity.ts applyIdentity: point the environment at identity `who`.
/// Its kind, or the error (printed as `Error: …`, exit 2).
pub fn apply_identity(cfg: &mut Config, who: &str, ids: &[(String, Identity)]) -> Result<Result<Kind, String>, HandBack> {
    let mut env = cfg.env.clone();
    let r = apply_identity_to(cfg, &mut env, who, ids);
    cfg.env = env;
    r
}

/// applyIdentity(who, env): the same, on `env` (a copy of `process.env`,
/// `{ ...process.env }`) instead of the process's own.
pub fn apply_identity_to(cfg: &Config, env: &mut Env, who: &str, ids: &[(String, Identity)]) -> Result<Result<Kind, String>, HandBack> {
    let Some((_, id)) = ids.iter().find(|(n, _)| n == who) else {
        let mut names: Vec<&str> = ids.iter().map(|(n, _)| n.as_str()).collect();
        names.sort_unstable();
        let known = if names.is_empty() {
            "(none: add `identities:` to .slack-hub/settings.yml)".to_string()
        } else {
            names.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(", ")
        };
        return Ok(Err(format!("unknown identity @{who}. Known: {known}")));
    };
    let env_file = id.env_file.as_deref().filter(|f| !f.is_empty());
    if let (Kind::User, Some(profile), None, None) = (id.kind, id.profile.as_deref().filter(|p| !p.is_empty()), id.env.as_deref(), env_file) {
        env.set("SLACK_WORKSPACE", profile);
        env.remove("SLACK_TOKEN");
        env.remove("SLACK_BOT_TOKEN");
        env.set("SLACK_HUB_IDENTITY", who);
        return Ok(Ok(Kind::User));
    }
    let name = id.env.clone().unwrap_or_else(|| if id.kind == Kind::Bot { "SLACK_BOT_TOKEN" } else { "SLACK_TOKEN" }.into());
    let token = match env_file {
        Some(file) => match read_env_file(cfg, file)? {
            Some(vars) => vars.into_iter().find(|(k, _)| *k == name).map(|(_, v)| v),
            None => return Ok(Err(format!("@{who}: cannot read {file}"))),
        },
        None => env.get(&name).map(str::to_string),
    };
    let Some(token) = token.filter(|t| !t.is_empty()) else {
        let where_ = env_file.map_or_else(|| " in the environment".to_string(), |f| format!(" in {f}"));
        return Ok(Err(format!("@{who}: no {name}{where_}")));
    };
    if id.kind == Kind::Bot && !token.starts_with("xoxb-") {
        return Ok(Err(format!("@{who} is a bot, but {name} is not a bot token (xoxb-)")));
    }
    if id.kind == Kind::User && token.starts_with("xoxb-") {
        return Ok(Err(format!("@{who} is a user, but {name} holds a bot token")));
    }
    if id.kind == Kind::Bot {
        env.set("SLACK_BOT_TOKEN", &token);
        env.set("SLACK_TOKEN", &token);
    } else {
        env.set("SLACK_TOKEN", &token);
        env.remove("SLACK_BOT_TOKEN");
    }
    env.set("SLACK_HUB_IDENTITY", who);
    Ok(Ok(id.kind))
}

/// ts/identity.ts inAgent: the first agent variable that is set (non-empty).
pub fn in_agent(cfg: &Config) -> Option<&'static str> {
    ["AY_AGENT_ID", "AGENT_YES_PID", "CLAUDECODE"].into_iter().find(|k| cfg.env.truthy(k).is_some())
}

pub struct SessionCheck<'a> {
    pub is_write: bool,
    pub who: Option<&'a str>,
    pub as_bot: bool,
    pub as_user: bool,
    pub active_is_bot: bool,
    pub agent: Option<&'a str>,
    /// Sorted.
    pub identities: Vec<String>,
    /// Sorted.
    pub user_identities: Vec<String>,
    pub cmd: String,
}

/// ts/identity.ts userSessionRefusal.
pub fn user_session_refusal(o: &SessionCheck) -> Option<String> {
    if !o.is_write || o.who.is_some() || o.as_bot || o.active_is_bot {
        return None;
    }
    let users = &o.user_identities;
    if o.as_user && o.agent.is_none() {
        return None;
    }
    let names = o.identities.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" | ");
    let cmd = &o.cmd;
    let pick = if names.is_empty() {
        format!("  Add identities to .slack-hub/settings.yml, then: slack @<who> {cmd} …")
    } else {
        let first = o.identities.first().map_or_else(|| "@<who>".to_string(), |n| format!("@{n}"));
        format!("  Name who acts:   slack {first} {cmd} …   ({names})")
    };
    if let Some(agent) = o.agent {
        let person = match users.first() {
            Some(u) => format!("  As a person, on purpose:  slack @{u} {cmd} …   ({})", users.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(" | ")),
            None => format!("  As a person, on purpose:  add them to `identities:` (kind: user), then slack @<name> {cmd} …"),
        };
        let mut lines = vec![format!("Error: refusing to post as the user session from inside an agent ({agent} is set): `{cmd}` would go out as a PERSON.")];
        if o.as_user {
            lines.push("  --as-user is not accepted from an agent: it hides whose name the post goes out under.".into());
        }
        lines.extend([pick, "  As the app:      add --as-bot".into(), person]);
        return Some(lines.join("\n"));
    }
    if o.identities.len() >= 2 {
        return Some([format!("Error: several identities are configured ({names}): name the one `{cmd}` acts as."), pick, "  Or: --as-bot / --as-user".into()].join("\n"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::yaml::tests::{corpus, enc};
    use serde_json::{json, Value};

    fn enc_ids(ids: &[(String, Identity)]) -> Value {
        Value::Array(
            ids.iter()
                .map(|(n, id)| {
                    let mut o = vec![json!(["kind", id.kind.name()])];
                    for (k, v) in [("env", &id.env), ("env_file", &id.env_file), ("profile", &id.profile)] {
                        if let Some(v) = v {
                            o.push(json!([k, v]));
                        }
                    }
                    json!([n, { "$o": o }])
                })
                .collect(),
        )
    }

    /// The identities of each document of the corpus, against bun's listIdentities.
    #[test]
    fn identities_agree_with_bun() {
        let mut failures = Vec::new();
        for c in corpus() {
            let yaml = c["yaml"].as_str().unwrap();
            let Ok(raw) = crate::yaml::parse(yaml) else { continue };
            let mut out = Vec::new();
            identities_from(&raw, &mut out);
            if enc_ids(&out) != c["identities"] {
                failures.push(format!("{yaml:?}: {} != bun's {} ({})", enc_ids(&out), c["identities"], enc(&raw)));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// The texts are ts/identity.ts userSessionRefusal's for the same inputs.
    #[test]
    fn session_refusals_as_the_typescript_words_them() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let check = |as_user: bool, agent: Option<&'static str>, ids: &[&str], users: &[&str], cmd: &str| {
            user_session_refusal(&SessionCheck { is_write: true, who: None, as_bot: false, as_user, active_is_bot: false, agent, identities: v(ids), user_identities: v(users), cmd: cmd.into() })
        };
        assert_eq!(
            check(true, Some("CLAUDECODE"), &["alice", "deploy-bot"], &["alice"], "pinlog new").as_deref(),
            Some("Error: refusing to post as the user session from inside an agent (CLAUDECODE is set): `pinlog new` would go out as a PERSON.\n  --as-user is not accepted from an agent: it hides whose name the post goes out under.\n  Name who acts:   slack @alice pinlog new …   (@alice | @deploy-bot)\n  As the app:      add --as-bot\n  As a person, on purpose:  slack @alice pinlog new …   (@alice)")
        );
        assert_eq!(
            check(false, Some("AY_AGENT_ID"), &[], &[], "send").as_deref(),
            Some("Error: refusing to post as the user session from inside an agent (AY_AGENT_ID is set): `send` would go out as a PERSON.\n  Add identities to .slack-hub/settings.yml, then: slack @<who> send …\n  As the app:      add --as-bot\n  As a person, on purpose:  add them to `identities:` (kind: user), then slack @<name> send …")
        );
        assert_eq!(
            check(false, None, &["a", "b"], &[], "send").as_deref(),
            Some("Error: several identities are configured (@a | @b): name the one `send` acts as.\n  Name who acts:   slack @a send …   (@a | @b)\n  Or: --as-bot / --as-user")
        );
        assert_eq!(check(false, None, &["a"], &[], "send"), None);
    }

    #[test]
    fn who() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let a = args(&["@deploy-bot", "search", "q"]);
        assert_eq!(split_who(&a), (Some("deploy-bot".into()), &a[1..]));
        for bad in ["@Alice", "@", "@-x", "alice", "@a b", "@a/b"] {
            let a = args(&[bad, "x"]);
            assert_eq!(split_who(&a).0, None, "{bad}");
        }
        assert!(valid_who(&"a".repeat(64)) && !valid_who(&"a".repeat(65)));
    }
}

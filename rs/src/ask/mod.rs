//! `slack ask` and `slack poll`/`vote`: the yargs command handlers of
//! ts/cli.ts and what they run (cmdAsk, the `--wait`/`--waitFor` poller,
//! `--void`, `--reask`, `--edit`; cmdPoll, `--results`, `--close`), with the
//! message model they post and read back (model.rs for ts/ask.ts,
//! poll_model.rs for ts/poll.ts) and ts/tick.ts, which `edit`/`tick` share.
//!
//! `ask --ls` and `ask --pending` (with `--push`, and `--watch` over the
//! relay: relay.rs) read the sent log: ls.rs, pending.rs and push.rs.
//! Every invocation is answered here; what is still handed back comes from
//! another module's helper (`hand_back_on`, `Fail::HandBack`), passed on.

pub mod model;
pub mod poll_model;
#[allow(dead_code)] // `edit`/`tick` use it
pub mod tick;
#[cfg(test)]
mod corpus;
mod edit;
mod ls;
mod pending;
pub mod poll;
mod post;
mod push;
mod slack;
mod void;
mod wait;
mod watch;

use crate::api::{Api, Fail};
use crate::config::{Config, HandBack};
use crate::gate::{self, SelfId};
use crate::locales::Packs;
use crate::mentions::{Reason, Unresolved};
use crate::middleware::Ready;
use crate::send::{Code, Stop};
use crate::yargs::Argv;
use crate::{escapes, js, jsre, out, resolve};
use model::{Copies, ASK_KEYCAPS};
use serde_json::Value;

/// ASK_EXIT_*: the exit codes `--wait`/`--waitFor` callers branch on.
pub const EXIT_TIMEOUT: i32 = 2;
pub const EXIT_ERROR: i32 = 3;
pub const EXIT_UNCHOSEN: i32 = 4;
pub const EXIT_FREETEXT: i32 = 5;
pub const EXIT_VOID: i32 = 6;
pub const EXIT_EXPLAIN: i32 = 7;

/// The tokens `--ls`/`--pending` read with: the user's (and its cookie) and
/// the bot's, each when there is one.
#[derive(Clone, Default)]
pub struct Tokens {
    pub user: Option<String>,
    pub bot: Option<String>,
    pub cookie: Option<String>,
}

/// What every part of a command shares.
pub struct Ctx<'a> {
    pub api: &'a Api<'a>,
    pub cfg: &'a Config,
    pub copies: &'a Copies,
}

/// `console.error(line); process.exit(code)`.
pub fn die(line: &str, code: i32) -> ! {
    out::err(line);
    out::exit(code)
}

/// The handler's `catch`: `friendlySlackError(e)`, exit `code`. (A
/// `Stop::HandBack` only another module's helper gives is passed on.)
pub fn fail(e: Stop, code: i32) -> ! {
    match e {
        Stop::HandBack => out::hand_back(),
        Stop::Error(m) => die(&gate::friendly_slack_error(&m), code),
    }
}

/// The value of another module's helper that may still hand back (settings,
/// sent log, time zones): its hand-back passed on.
pub fn hand_back_on<T>(r: Result<T, HandBack>) -> T {
    r.unwrap_or_else(|HandBack| out::hand_back())
}

/// What authScopes' field holds, as the code that reads it uses it: a
/// string, `""` for null, anything else by `String(…)`.
fn field_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        v => js::to_string(Some(v)),
    }
}

/// selfIdentity: auth.test for the acting token; `None` when it fails.
pub fn self_identity(api: &Api, token: &str, cookie: Option<&str>) -> Result<Option<SelfId>, Stop> {
    match api.auth_scopes(token, cookie) {
        Ok(a) => Ok(Some(SelfId { user_id: field_text(&a.user_id), user: field_text(&a.user), bot_id: field_text(&a.bot_id), team: field_text(&a.team) })),
        Err(Fail::HandBack) => Err(Stop::HandBack),
        Err(_) => Ok(None),
    }
}

/// selfLookup: selfIdentity at most once.
#[derive(Default)]
pub struct SelfLookup(Option<Option<SelfId>>);

impl SelfLookup {
    pub fn get(&mut self, api: &Api, token: &str, cookie: Option<&str>) -> Result<Option<SelfId>, Stop> {
        if let Some(s) = &self.0 {
            return Ok(s.clone());
        }
        let me = self_identity(api, token, cookie)?;
        self.0 = Some(me.clone());
        Ok(me)
    }
}

/// Keep the thread root even when Slack returns a bare permalink or no link.
fn collection_link(permalink: &str, channel: &str, ts: &str, thread_ts: Option<&str>) -> String {
    let Some(root) = thread_ts.filter(|root| !root.is_empty() && *root != ts) else {
        return if permalink.is_empty() { format!("{channel}:{ts}") } else { permalink.to_string() };
    };
    if crate::target::parse_slack_permalink(permalink).and_then(|p| p.thread_ts).as_deref() == Some(root) {
        return permalink.to_string();
    }
    let base = permalink.split(['?', '#']).next().filter(|s| !s.is_empty()).map(str::to_string)
        .unwrap_or_else(|| format!("https://app.slack.com/archives/{channel}/p{}", ts.replace('.', "")));
    format!("{base}?thread_ts={root}&cid={channel}")
}

/// askResumeCommand: the `slack ask --waitFor=…` line.
pub fn resume_command(shown: &str, as_bot: bool, after: Option<&str>) -> String {
    let bot = if as_bot { " --as-bot" } else { "" };
    let after = after.filter(|a| !a.is_empty()).map(|a| format!(" --after={a}")).unwrap_or_default();
    format!("slack ask --waitFor='{shown}'{bot}{after}")
}

/// askNextCursor: the newest of the given timestamps (by `Number`).
pub fn next_cursor(tss: &[Option<&str>]) -> String {
    let mut out = String::new();
    for t in tss.iter().flatten().filter(|t| !t.is_empty()) {
        if out.is_empty() || js::string_to_number(t) > js::string_to_number(&out) {
            out = t.to_string();
        }
    }
    out
}

/// ts/reactionSeed.ts seedGapMs, and the test-environment check that skips
/// the pause.
fn seed_gap_ms(cfg: &Config) -> f64 {
    let set = |k: &str| cfg.env.get(k).is_some_and(|v| !v.is_empty());
    if set("VITEST") || cfg.env.get("NODE_ENV") == Some("test") || set("BUN_TEST") {
        return 0.0;
    }
    match cfg.env.get("SLACK_REACTION_SEED_GAP_MS") {
        None | Some("") => 1100.0,
        Some(raw) => {
            let n = js::string_to_number(raw);
            if !n.is_finite() || n < 0.0 {
                1100.0
            } else {
                n
            }
        }
    }
}

/// seedReactionsInOrder: `names` one at a time, in order, a pause after
/// each that went on (but the last); a failure is reported and skipped.
pub fn seed_reactions_in_order(cfg: &Config, names: &[&str], mut add: impl FnMut(&str) -> Result<(), Fail>, mut on_error: impl FnMut(&str, String)) {
    let gap = seed_gap_ms(cfg);
    for (i, name) in names.iter().enumerate() {
        let ok = match add(name) {
            Ok(()) => true,
            Err(e) => {
                on_error(name, slack::message(e));
                false
            }
        };
        if ok && gap > 0.0 && i + 1 < names.len() {
            std::thread::sleep(std::time::Duration::from_secs_f64(gap / 1000.0));
        }
    }
}

/// askEncodeBroadcasts: `@here`/`@channel`/`@everyone` as `<!here>`…, and
/// which were used, in order.
pub fn encode_broadcasts(s: &str) -> (String, Vec<String>) {
    let re = jsre::Re::new(r"(?<![A-Za-z0-9._@<-])@(here|channel|everyone)(?![A-Za-z0-9._-])", "giu").expect("the TypeScript's own pattern");
    let mut kinds: Vec<String> = Vec::new();
    let text = re.replace_all(s, |m, u| {
        let kind = m.text(u, 1).unwrap_or_default().to_ascii_lowercase();
        if !kinds.contains(&kind) {
            kinds.push(kind.clone());
        }
        format!("<!{kind}>")
    });
    (text, kinds)
}

/// askRefuseUnresolved: an `@tag` that names nobody stops the command.
pub fn refuse_unresolved(unresolved: &[Unresolved]) {
    if unresolved.is_empty() {
        return;
    }
    let reasons: Vec<String> = unresolved
        .iter()
        .map(|u| {
            let tag = gate::strip_terminal_controls(&u.surface);
            match u.reason {
                Reason::Unavailable => format!("{tag}: could not fetch the user list or channel members (users:read missing or an API/connection error)"),
                Reason::Ambiguous => format!("{tag}: matches multiple people — use an explicit <@USERID> tag"),
                Reason::NoMatch => format!("{tag}: matched no one"),
            }
        })
        .collect();
    die(&format!("Error: `ask` will not post with unresolved answerer tags.\n  {}", reasons.join("\n  ")), EXIT_ERROR)
}

/// The ids `<@U…>` tags name, in order (`matchAll` of
/// `/<@([UW][A-Z0-9]+)(?:\|[^>]*)?>/g` with `labels`, else of
/// `/<@([UW][A-Z0-9]+)>/g`).
pub fn tagged_ids(text: &str, labels: bool) -> Vec<String> {
    let src = if labels { r"<@([UW][A-Z0-9]+)(?:\|[^>]*)?>" } else { r"<@([UW][A-Z0-9]+)>" };
    let u = jsre::utf16(text);
    jsre::Re::new(src, "g").expect("the TypeScript's own pattern").all(&u).iter().filter_map(|m| m.text(&u, 1)).collect()
}

/// The keycap names of the first `n` pills.
pub fn keycap_names(n: usize) -> Vec<&'static str> {
    ASK_KEYCAPS[..n.min(ASK_KEYCAPS.len())].iter().map(|k| k.0).collect()
}

/// "--as-bot needs a bot token", exit `code`.
pub fn no_bot_token(code: i32) -> ! {
    die("Error: --as-bot needs a bot token, but no xoxb- token was found.\n  Set SLACK_BOT_TOKEN=xoxb-... in ~/.config/slack-cli/.env (or your shell).", code)
}

/// A string positional as the handler reads it: `None` when absent. yargs
/// gives these as strings; anything else is read by `String(…)`.
pub fn text_of(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        v => Some(js::to_string(v)),
    }
}

/// An option kept only when truthy and used as a string: `None` when falsy.
/// A repeated option is an array, which `String(…)` joins with commas
/// where the TypeScript passes it on as a request parameter.
pub fn truthy_text(v: Option<&Value>) -> Option<String> {
    match v {
        v if js::truthy(v) => Some(js::to_string(v)),
        _ => None,
    }
}

/// A list option or variadic positional (`array: true`): its elements by
/// `String(…)`; a lone value is a list of one.
pub fn list_of(v: Option<&Value>) -> Vec<String> {
    match v {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(|v| js::to_string(Some(v))).collect(),
        v => vec![js::to_string(v)],
    }
}

/// An option the TypeScript uses as a string where a repeated one (an
/// array) is a TypeError in its runtime's words: here, that plain refusal.
pub fn once(argv: &Argv, key: &str, code: i32) {
    if let Some(Value::Array(a)) = argv.get(key) {
        die(&format!("Error: --{key} takes one value (given {} times)", a.len()), code);
    }
}

/// `--code` as the handlers keep it (only when truthy): `String(argv.code)`,
/// which for an array (a repeated option) never matches.
pub fn code_of(v: Option<&Value>) -> Option<Code> {
    match v {
        Some(Value::String(c)) if !c.is_empty() => Some(Code { text: c.clone(), matchable: true }),
        v if js::truthy(v) => Some(Code { text: js::to_string(v), matchable: false }),
        _ => None,
    }
}

/// `args.code === code`.
pub fn code_matches(given: Option<&Code>, code: &str) -> bool {
    given.is_some_and(|c| c.matchable && c.text == code)
}

/// `unescapeArg(String(argv.reason ?? "")).trim()`.
fn reason_of(argv: &Argv) -> String {
    let raw = match argv.get("reason") {
        None | Some(Value::Null) => String::new(),
        v => js::to_string(v),
    };
    js::trim(&escapes::unescape_arg(&raw)).to_string()
}

/// ts/ask.ts parseAskTimeout: plain seconds, a duration (90s / 30m / 2h /
/// 1d), or forever|never|inf|infinity (= Infinity); `None` for anything
/// else.
pub fn parse_ask_timeout(v: Option<&Value>) -> Option<f64> {
    let t = match v {
        None | Some(Value::Null) => String::new(),
        v => js::to_string(v),
    };
    let t = js::trim(&t).to_lowercase();
    if ["forever", "never", "inf", "infinity"].contains(&t.as_str()) {
        return Some(f64::INFINITY);
    }
    // `^\d+(\.\d+)?$`, then an optional unit.
    let (num, unit) = match t.char_indices().last() {
        Some((i, c @ ('s' | 'm' | 'h' | 'd'))) => (&t[..i], Some(c)),
        _ => (t.as_str(), None),
    };
    let (int, frac) = match num.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (num, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    let n = js::string_to_number(num);
    Some(match unit {
        None => n,
        Some('s') => n,
        Some('m') => n * 60.0,
        Some('h') => n * 3600.0,
        _ => n * 86400.0,
    })
}

/// ts/ask.ts askFormatTimeout: "3600s" reads badly for the long waits.
pub fn ask_format_timeout(sec: f64) -> String {
    if !sec.is_finite() {
        return "forever".into();
    }
    if sec >= 3600.0 && sec % 3600.0 == 0.0 {
        return format!("{}h", js::num_to_string(sec / 3600.0));
    }
    if sec >= 60.0 && sec % 60.0 == 0.0 {
        return format!("{}m", js::num_to_string(sec / 60.0));
    }
    format!("{}s", js::num_to_string(sec))
}

/// The handler of `slack ask`: the lifecycle flags and verbs first, then
/// the question.
pub fn run(ready: &Ready, argv: &Argv) -> ! {
    let flag = |k: &str| js::truthy(argv.get(k));
    if flag("ls") || flag("pending") {
        lists(ready, argv)
    }
    let cfg = &ready.cfg;
    // Only another module's hand-back comes back from these two.
    let Ok(api) = Api::new(cfg) else { out::hand_back() };
    let packs = hand_back_on(Packs::new(cfg));
    let copies = Copies::new(&packs);
    let c = Ctx { api: &api, cfg, copies: &copies };
    // `ask` is never let through without a token (middleware.rs).
    let user_token = ready.token.clone().unwrap_or_default();
    let user_cookie = ready.cookie.clone().filter(|c| !c.is_empty());
    let as_bot = flag("as-bot");
    // askTokenFor: the user's token (and cookie), or the bot's.
    let token_for = |as_bot: bool| -> (String, Option<String>) {
        if !as_bot {
            ready.tok();
            return (user_token.clone(), user_cookie.clone());
        }
        match ready.bot_token.clone() {
            Some(b) => (b, None),
            None => no_bot_token(EXIT_ERROR),
        }
    };
    let mut target = text_of(argv.get("target"));
    let mut question = text_of(argv.get("question"));
    let mut choices: Vec<String> = list_of(argv.get("choices"));
    // `--choices "A|B"` (taken out before yargs) after the positional ones.
    choices.extend(ready.ask_choices.iter().cloned());
    // Positionals after a lifecycle flag are the new question and choices.
    let new_question = target.clone().filter(|t| t != "void" && t != "collect");
    let new_choices: Vec<String> = question.iter().cloned().chain(choices.iter().cloned()).collect();

    if flag("edit") {
        if flag("void") || flag("wait") || flag("waitFor") {
            die("Error: --edit changes one open question — do not combine it with --void/--wait/--waitFor.", EXIT_ERROR);
        }
        let (token, cookie) = token_for(as_bot);
        let a = edit::EditArgs {
            link: js::to_string(argv.get("edit")),
            question: new_question,
            body: argv.get("body").filter(|v| !v.is_null()).map(|v| js::to_string(Some(v))),
            choices: (!new_choices.is_empty()).then(|| new_choices.iter().map(|x| js::trim(x).to_string()).filter(|x| !x.is_empty()).collect()),
            lang: flag("lang").then(|| js::to_string(argv.get("lang"))),
            code: flag("code").then(|| js::to_string(argv.get("code"))),
            as_bot,
            mention_token: token.clone(),
            cookie,
            allow_url_adjacent: flag("allow-url-adjacent"),
        };
        match edit::cmd_ask_edit(&c, &token, &a) {
            Ok(()) => out::exit(0),
            Err(e) => fail(e, EXIT_ERROR),
        }
    }

    let void_flag: Vec<String> = list_of(argv.get("void")).into_iter().filter(|v| !v.is_empty()).collect();
    let mut body = argv.get("body").cloned().filter(|v| !v.is_null());
    let mut lang = argv.get("lang").cloned().filter(|v| !v.is_null());
    let mut explain = argv.get("explain").cloned().filter(|v| !v.is_null());
    let mut channel_id = argv.get("channel-id").cloned().filter(|v| !v.is_null());
    let mut void_after: Option<void::VoidAfter> = None;
    // --void=<link> --reask: the question is asked again through the post
    // below, which voids the old one once the new one is up.
    if flag("reask") {
        if void_flag.len() != 1 || target.as_deref() == Some("void") {
            die("Error: --reask goes with exactly one --void=<permalink> (the question to replace).", EXIT_ERROR);
        }
        if flag("waitFor") {
            die("Error: --reask posts a new question — --wait works, --waitFor does not.", EXIT_ERROR);
        }
        let (token, cookie) = token_for(as_bot);
        // Outside the handler's try: a failure here is yargs' (its message, exit 1).
        let yargs_fail = |e: Stop| -> ! {
            match e {
                Stop::HandBack => out::hand_back(),
                Stop::Error(m) => die(&m, 1),
            }
        };
        let me = self_identity(&api, &token, cookie.as_deref()).unwrap_or_else(|e| yargs_fail(e));
        let t = match void::load_own_open(&c, &token, &void_flag[0], me.as_ref(), as_bot, cookie.as_deref()) {
            Ok(void::Loaded::Open(t)) => t,
            Ok(void::Loaded::Void) => die(&format!("✗ {}: already voided — to ask again, just use slack ask", gate::strip_terminal_controls(&void_flag[0])), EXIT_ERROR),
            Ok(void::Loaded::Refused) => out::exit(EXIT_ERROR),
            Err(e) => yargs_fail(e),
        };
        let p = &t.target.parsed;
        target = Some(match &t.thread_ts {
            Some(tt) => format!("{}:{tt}", t.target.channel_id),
            None => t.target.channel_id.clone(),
        });
        channel_id = Some(Value::String(t.target.channel_id.clone()));
        question = Some(new_question.clone().unwrap_or_else(|| escapes::escape_arg(&p.question)));
        choices = if new_choices.is_empty() { p.reactable.iter().chain(&p.overflow).map(|x| escapes::escape_arg(x)).collect() } else { new_choices.clone() };
        if body.is_none() && !p.body.is_empty() {
            body = Some(Value::String(escapes::escape_arg(&p.body)));
        }
        if !js::truthy(lang.as_ref()) {
            lang = Some(Value::String(p.lang.as_str().to_string()));
        }
        if explain.is_none() && p.explain {
            explain = Some(Value::Bool(true));
        }
        void_after = Some(void::VoidAfter { target: t.target, reason: reason_of(argv) });
    }

    if void_after.is_none() && (target.as_deref() == Some("void") || !void_flag.is_empty()) {
        let verb = target.as_deref() == Some("void");
        let given = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
        if !verb && (given(&target) || given(&question) || !choices.is_empty()) {
            die("Error: --void voids existing questions — do not also pass a target/question/choices.", EXIT_ERROR);
        }
        let mut links = void_flag.clone();
        if verb {
            links.extend(question.iter().chain(&choices).filter(|x| !x.is_empty()).cloned());
        }
        if links.is_empty() {
            die("Error: --void=<permalink> — which question(s)?", EXIT_ERROR);
        }
        if flag("wait") || flag("waitFor") {
            die("Error: --void voids existing questions — do not also pass --wait/--waitFor.", EXIT_ERROR);
        }
        let (token, cookie) = token_for(as_bot);
        let a = void::VoidArgs {
            links,
            reason: reason_of(argv),
            superseded_by: flag("superseded-by").then(|| js::to_string(argv.get("superseded-by"))),
            code: flag("code").then(|| js::to_string(argv.get("code"))),
            as_bot,
            cookie,
        };
        match void::cmd_ask_void(&c, &token, &a) {
            Ok(code) => out::exit(code),
            Err(e) => fail(e, EXIT_ERROR),
        }
    }

    let mut wait_for = if flag("waitFor") { js::to_string(argv.get("waitFor")) } else { String::new() };
    if target.as_deref() == Some("collect") {
        if question.as_deref().is_none_or(str::is_empty) || !choices.is_empty() {
            die("Error: slack ask collect <permalink> — exactly one question.", EXIT_ERROR);
        }
        wait_for = question.take().unwrap_or_default();
        target = None;
    }
    let timeout = match parse_ask_timeout(argv.get("timeout")) {
        Some(t) if t != 0.0 || !wait_for.is_empty() => t,
        _ => die(
            &format!("Error: --timeout must be a positive number of seconds, a duration (90s, 30m, 2h, 1d) or `forever` (got {})", gate::strip_terminal_controls(&js::to_string(argv.get("timeout")))),
            EXIT_ERROR,
        ),
    };
    let given = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
    if !wait_for.is_empty() {
        if given(&target) || given(&question) || !choices.is_empty() {
            die("Error: --waitFor collects an existing question — do not also pass a target/question/choices.", EXIT_ERROR);
        }
        let (token, cookie) = token_for(as_bot);
        let mut a = wait::WaitForArgs { link: wait_for, timeout, as_bot, json: flag("json"), cookie, after: None, explain_exit: flag("explain-exit") };
        if flag("after") {
            let after = js::to_string(argv.get("after"));
            let ok = after.len() == 17 && after.bytes().enumerate().all(|(i, b)| if i == 10 { b == b'.' } else { b.is_ascii_digit() });
            if !ok {
                die(&format!("Error: --after needs a message ts like 1700000000.000100 (got {})", gate::strip_terminal_controls(&after)), EXIT_ERROR);
            }
            a.after = Some(after);
        }
        match wait::cmd_ask_wait_for(&c, &token, &a) {
            Ok(()) => out::exit(0),
            Err(e) => fail(e, EXIT_ERROR),
        }
    }

    let Some(target) = target.filter(|t| !t.is_empty()) else { die("Error: target is required (or use --waitFor <permalink> to collect an answer)", EXIT_ERROR) };
    let question = js::trim(question.as_deref().unwrap_or("")).to_string();
    if question.is_empty() {
        die("Error: question is empty", EXIT_ERROR);
    }
    // Used as strings from here on, where an array is a TypeError.
    // (--reask sets --channel-id itself.)
    once(argv, "body", EXIT_ERROR);
    if void_after.is_none() {
        once(argv, "channel-id", EXIT_ERROR);
    }
    // A repeated --user-id reaches conversations.open as a JSON array there
    // (a group DM); the DM opened here takes one user.
    once(argv, "user-id", EXIT_ERROR);
    let mut args = post::AskArgs {
        allow_url_adjacent: argv.get("allow-url-adjacent") == Some(&Value::Bool(true)),
        void_after,
        lang: lang.filter(|l| js::truthy(Some(l))).map(|l| js::to_string(Some(&l))),
        target: target.clone(),
        question,
        choices: choices.iter().map(|s| js::trim(s).to_string()).filter(|s| !s.is_empty()).collect(),
        body: truthy_text(body.as_ref()),
        code: code_of(argv.get("code")),
        channel_id: truthy_text(channel_id.as_ref()),
        user_id: truthy_text(argv.get("user-id")),
        as_bot: false,
        wait: flag("wait"),
        explain: match explain {
            Some(Value::Bool(b)) => Some(b),
            _ => None,
        },
        explain_exit: flag("explain-exit"),
        json: flag("json"),
        timeout,
        cookie: None,
        mention_token: String::new(),
        mention_cookie: None,
    };
    let ask_token = if as_bot {
        let Some(bot) = ready.bot_token.clone() else { no_bot_token(EXIT_ERROR) };
        // The @user destination and the answerer tags resolve as the bot.
        if args.channel_id.is_none() && args.user_id.is_none() && target.starts_with('@') {
            match resolve::resolve_user_id(&api, &bot, &target, None) {
                Ok(u) => args.user_id = Some(u),
                Err(Fail::HandBack) => out::hand_back(),
                Err(e) => die(&format!("Error: could not resolve {target} to a user for the bot DM.\n  {}\n  Tip: pass --user-id <Uxxxx> to skip the lookup.", e.message()), EXIT_ERROR),
            }
        }
        args.mention_token = bot.clone();
        args.as_bot = true;
        bot
    } else {
        ready.tok();
        args.mention_token = user_token.clone();
        args.cookie = user_cookie.clone();
        args.mention_cookie = user_cookie.clone();
        user_token.clone()
    };
    match post::cmd_ask(&c, &ask_token, &args) {
        Ok(()) => out::exit(0),
        Err(e) => fail(e, EXIT_ERROR),
    }
}

/// `ask --ls` and `ask --pending`: the handler's first branch.
fn lists(ready: &Ready, argv: &Argv) -> ! {
    let flag = |k: &str| js::truthy(argv.get(k));
    if flag("ls") && flag("pending") {
        die("Error: --ls and --pending are separate lists — pick one.", EXIT_ERROR);
    }
    let cfg = &ready.cfg;
    let some = |v: &Option<String>| v.clone().filter(|t| !t.is_empty());
    // `try { return tok(argv) } catch {}`.
    ready.tok();
    let tokens = Tokens { user: some(&ready.token), bot: some(&ready.bot_token), cookie: some(&ready.cookie) };
    let Ok(mut api) = Api::new(cfg) else { out::hand_back() };
    let packs = hand_back_on(Packs::new(cfg));
    let copies = Copies::new(&packs);
    if !flag("pending") {
        let c = Ctx { api: &api, cfg, copies: &copies };
        let n = js::to_number(argv.get("limit"));
        let a = ls::LsArgs {
            stale: flag("stale").then(|| js::to_string(argv.get("stale"))),
            state: match argv.get("state") {
                None | Some(Value::Null) => "open".into(),
                v => js::to_string(v),
            },
            channel: flag("channel").then(|| js::to_string(argv.get("channel"))),
            json: flag("json"),
            limit: if n.is_nan() || n == 0.0 { 50.0 } else { n },
        };
        ls::cmd_ask_ls(&c, &tokens, &a)
    }
    if ["target", "question", "waitFor", "wait", "void", "edit"].iter().any(|k| flag(k)) {
        die("Error: --pending reads the local log — do not also pass a target/question or another ask action.", EXIT_ERROR);
    }
    let since = js::to_string(argv.get("since"));
    let Some(since_ms) = hand_back_on(crate::sentlog::parse_since(cfg, &since, crate::tz::now_ms())) else {
        die(&format!("Error: --since needs 30m / 2h / 7d / 1w or an ISO date (got {})", gate::strip_terminal_controls(&since)), EXIT_ERROR)
    };
    if flag("watch") && !flag("push") {
        die("Error: --watch keeps pushing answers — use it with --push.", EXIT_ERROR);
    }
    let opts = pending::PendingOpts {
        since_ms,
        json: flag("json"),
        channel: flag("channel").then(|| js::to_string(argv.get("channel"))),
        push: flag("push"),
        self_args: ready.workspace.clone().filter(|w| !w.is_empty()).map(|w| vec!["-w".to_string(), w]).unwrap_or_default(),
        watch: false,
        only: None,
        skip: None,
        undelivered: flag("undelivered"),
    };
    // Read by the middleware for every command that needs a token, as `ask` does.
    let ids = ready.identities.as_deref().unwrap_or_default();
    let watch_minutes = if flag("watch") {
        let min = js::to_number(argv.get("interval"));
        // `!(min > 0)`: NaN is refused too.
        if min.is_nan() || min <= 0.0 {
            die("Error: --interval needs a number of minutes above 0.", EXIT_ERROR);
        }
        Some(min)
    } else {
        None
    };
    // Never blocks: one look per question, no waiting out 429s.
    api.set_rate_limit_wait(0.0);
    let c = Ctx { api: &api, cfg, copies: &copies };
    if let Some(min) = watch_minutes {
        watch::watch(&c, &tokens, ids, &opts, &since, min)
    }
    match pending::cmd_ask_pending(&c, &tokens, ids, &opts) {
        Ok(_) => out::exit(0),
        Err(e) => fail(e, EXIT_ERROR),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(next_cursor(&[Some("1700000000.000100"), None, Some(""), Some("1700000002.000100"), Some("1700000001.000100")]), "1700000002.000100");
        assert_eq!(next_cursor(&[None, Some("")]), "");
        assert_eq!(resume_command("C1:1.000001", true, Some("1700000000.000100")), "slack ask --waitFor='C1:1.000001' --as-bot --after=1700000000.000100");
        assert_eq!(resume_command("L", false, Some("")), "slack ask --waitFor='L'");
        let (text, kinds) = encode_broadcasts("@HERE a@here @channel. x@everyone <!here> @everyone-x @Channel, @here");
        assert_eq!(text, "<!here> a@here @channel. x@everyone <!here> @everyone-x <!channel>, <!here>");
        assert_eq!(kinds, vec!["here", "channel"]);
        assert_eq!(wait::channel_ts("C00000001:1700000000.000100"), Some(("C00000001".into(), "1700000000.000100".into())));
        assert_eq!(wait::channel_ts("C1:2:1700000000.000100"), None);
        assert_eq!(wait::channel_ts("C1:170000000.0001000"), None);
        assert_eq!(tagged_ids("<@U1> <@W2|x> <@U1> <@u3>", true), vec!["U1", "W2", "U1"]);
        assert_eq!(tagged_ids("<@U1> <@W2|x>", false), vec!["U1"]);
        assert_eq!(code_of(Some(&serde_json::json!(["a", "b"]))), Some(Code { text: "a,b".into(), matchable: false }));
        assert_eq!(code_of(Some(&serde_json::json!(""))), None);
    }
}

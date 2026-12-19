//! `slack lists`: read a Slack List's rows (`lists <ref>`, through the
//! session's `lists.records.list`, or the public `slackLists.items.list`
//! with `--as-bot`), and the gated writes `lists create/add/set/share`, which
//! act as the bot through the public slackLists.* API. ts/cli.ts cmdLists,
//! cmdListsCreate/Add/Set/Share and the schema and cell model of
//! ts/lists.ts.

use crate::api::{Api, Fail, Res};
use crate::config::Config;
use crate::gate::{self, SelfId};
use crate::middleware::Ready;
use crate::send::{arg_number, arg_str, given_twice, token_of, Code, Stop};
use crate::session;
use crate::yargs::Argv;
use crate::{cli, js, out};
use serde_json::{json, Map, Value};

/// ts/lists.ts LIST_COLUMN_TYPES.
const COLUMN_TYPES: [&str; 7] = ["text", "select", "user", "link", "date", "number", "checkbox"];
/// ts/lists.ts SELECT_COLORS.
const SELECT_COLORS: [&str; 11] = ["gray", "blue", "green", "yellow", "red", "purple", "orange", "pink", "cyan", "indigo", "brown"];

/// `s[i..]` starts with `/lists/`, any case (the regexes' `i` flag).
fn lists_at(b: &[u8], i: usize) -> bool {
    b.len() >= i + 7 && b[i] == b'/' && b[i + 1..i + 6].eq_ignore_ascii_case(b"lists") && b[i + 6] == b'/'
}

/// `F[A-Za-z0-9]+` (the `F` in any case) at `b[i..]`: where it ends.
fn file_id_at(b: &[u8], i: usize) -> Option<usize> {
    if !matches!(b.get(i), Some(b'F' | b'f')) {
        return None;
    }
    let n = b[i + 1..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
    (n > 0).then_some(i + 1 + n)
}

/// ts/cli.ts parseListId: a bare F-id, or the F-id of a list URL
/// (`…/lists/<TEAM>/<F-id>`, else `…/lists/<F-id>`).
fn parse_list_id(r: &str) -> Option<String> {
    let b = r.as_bytes();
    if file_id_at(b, 0) == Some(b.len()) {
        return Some(r.to_string());
    }
    // /\/lists\/[A-Za-z0-9]+\/(F[A-Za-z0-9]+)/i
    for i in 0..b.len() {
        if !lists_at(b, i) {
            continue;
        }
        let team = b[i + 7..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
        let slash = i + 7 + team;
        if team > 0 && b.get(slash) == Some(&b'/') {
            if let Some(end) = file_id_at(b, slash + 1) {
                return Some(r[slash + 1..end].to_string());
            }
        }
    }
    // /\/lists\/(F[A-Za-z0-9]+)/i
    (0..b.len()).filter(|&i| lists_at(b, i)).find_map(|i| file_id_at(b, i + 7).map(|end| r[i + 7..end].to_string()))
}

/// ts/cli.ts listFieldValue: a cell as text, across the value shapes the
/// API uses.
fn list_field_value(f: &Value) -> String {
    if let Some(Value::String(t)) = js::get(Some(f), "text") {
        if !t.is_empty() {
            return t.clone();
        }
    }
    match js::get(Some(f), "value") {
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Bool(_))) => return js::to_string(Some(v)),
        Some(Value::Array(a)) => {
            return a
                .iter()
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    x => {
                        let field = |k: &str| js::get(Some(x), k);
                        js::to_string(Some(js::coalesce(js::coalesce(js::coalesce(field("text"), field("name")), field("value")), None).unwrap_or(&Value::from(""))))
                    }
                })
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        }
        _ => {}
    }
    for k in ["rich_text", "select", "user", "date", "number", "checkbox", "email", "phone"] {
        match js::get(Some(f), k) {
            None | Some(Value::Null) => {}
            Some(tv @ (Value::Object(_) | Value::Array(_))) => return js::stringify(tv),
            Some(tv) => return js::to_string(Some(tv)),
        }
    }
    String::new()
}

/// `s.slice(0, n)`'s end for an array of `len`.
fn slice_end(len: usize, n: f64) -> usize {
    // ToIntegerOrInfinity: NaN (an option given twice) is 0.
    let n = if n.is_nan() { 0.0 } else { n.trunc() };
    if n < 0.0 {
        (len as f64 + n).max(0.0) as usize
    } else {
        n.min(len as f64) as usize
    }
}

fn fail(e: Stop) -> ! {
    match e {
        Stop::HandBack => out::hand_back(),
        Stop::Error(m) => cli::fail(&gate::friendly_slack_error(&m)),
    }
}

/// ts/cli.ts listsBotToken: the bot token, or the hint and exit 1.
fn lists_bot_token(ready: &Ready) -> String {
    match &ready.bot_token {
        Some(b) => b.clone(),
        None => {
            out::err("Error: Slack List writes go through the public slackLists.* API, which needs a bot token (xoxb-) — none was found.\n  Set SLACK_BOT_TOKEN=xoxb-... in ~/.config/slack-cli/.env (or your shell).");
            out::exit(1)
        }
    }
}

/// ts/slack.ts slackListsItemsList: one page of a List's items, with the
/// list itself when `include_list`.
fn slack_lists_items_list(api: &Api, bot: &str, list_id: &str, limit: u32, cursor: Option<&str>, include_list: bool) -> Res {
    let mut body = Map::new();
    body.insert("list_id".into(), Value::from(list_id));
    body.insert("limit".into(), Value::from(limit));
    if let Some(c) = cursor.filter(|c| !c.is_empty()) {
        body.insert("cursor".into(), Value::from(c));
    }
    if include_list {
        body.insert("include_list".into(), Value::Bool(true));
    }
    api.post(bot, "slackLists.items.list", &Value::Object(body), None)
}

/// `slack lists <ref>`: the yargs handler and cmdLists.
pub fn read(ready: &Ready, argv: &Argv) -> ! {
    let r = arg_str(argv, "ref").unwrap_or_default();
    let r = r.as_str();
    let limit = arg_number(argv, "limit").unwrap_or(f64::NAN);
    let json = match argv.get("json") {
        Some(Value::Array(_)) => given_twice("json"),
        v => js::truthy(v),
    };
    let format = arg_str(argv, "format").unwrap_or_default();
    let jsonl = json || format == "jsonl";
    let as_bot = argv.get("asBot") == Some(&Value::Bool(true));
    let token = token_of(ready);
    let token = token.as_str();
    // --as-bot never touches the user token.
    if !as_bot {
        ready.tok();
    }
    let Ok(api) = Api::new(&ready.cfg) else { out::hand_back() };
    let Some(list_id) = parse_list_id(r) else {
        fail(Stop::Error(format!("Not a list ID or list URL: {r}\nExpected F… or https://<ws>.slack.com/lists/<TEAM>/<F-id>")))
    };
    let bot = as_bot.then(|| lists_bot_token(ready));
    let run = || -> Result<Vec<Value>, Stop> {
        let mut records: Vec<Value> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let resp = match &bot {
                Some(b) => slack_lists_items_list(&api, b, &list_id, 200, cursor.as_deref(), false)?,
                None => session::list_records(&api, token, &list_id, 200, cursor.as_deref(), ready.cookie.as_deref())?,
            };
            let items = js::coalesce(js::get(Some(&resp), "items"), js::get(Some(&resp), "records"));
            records.extend(js::array(items).iter().map(|it| if it.is_object() { it.clone() } else { json!({}) }));
            cursor = session::next_cursor(&resp);
            if cursor.is_none() || (records.len() as f64) >= limit {
                break;
            }
        }
        records.truncate(slice_end(records.len(), limit));
        Ok(records)
    };
    let shown = run().unwrap_or_else(|e| fail(e));
    for r in &shown {
        if jsonl {
            out::out(&js::stringify(r));
            continue;
        }
        let id = js::to_string(Some(js::coalesce(js::get(Some(r), "id"), None).unwrap_or(&Value::from(""))));
        let cells: Vec<String> = js::array(js::get(Some(r), "fields"))
            .iter()
            .filter_map(|f| {
                let col = js::to_string(Some(js::coalesce(js::coalesce(js::get(Some(f), "key"), js::get(Some(f), "column_id")), None).unwrap_or(&Value::from("?"))));
                let val = list_field_value(f);
                (!val.is_empty()).then(|| format!("{col}={val}"))
            })
            .collect();
        out::out(&format!("{id}  {}", cells.join(" | ")));
    }
    out::exit(0)
}

/// A `--col`, as ts/lists.ts parseColumnSpec reads it.
#[derive(Clone, Debug, PartialEq)]
struct ColumnSpec {
    name: String,
    r#type: String,
    choices: Option<Vec<String>>,
}

/// ts/lists.ts parseColumnSpec: `name:type` or `name:select:a,b,…`.
fn parse_column_spec(spec: &str) -> Result<ColumnSpec, String> {
    let parts: Vec<&str> = spec.split(':').collect();
    let name = js::trim(parts[0]).to_string();
    let ty = js::trim(parts.get(1).copied().unwrap_or("text")).to_string();
    if name.is_empty() {
        return Err(format!("--col needs a name: {spec}"));
    }
    if !COLUMN_TYPES.contains(&ty.as_str()) {
        return Err(format!("--col {spec}: unknown type \"{ty}\" (expected one of {})", COLUMN_TYPES.join(", ")));
    }
    if ty == "select" {
        let rest = parts[2.min(parts.len())..].join(":");
        let choices: Vec<String> = rest.split(',').map(|s| js::trim(s).to_string()).filter(|s| !s.is_empty()).collect();
        if choices.is_empty() {
            return Err(format!("--col {spec}: a select column needs choices, e.g. {name}:select:todo,doing,done"));
        }
        return Ok(ColumnSpec { name, r#type: ty, choices: Some(choices) });
    }
    if parts.len() > 2 {
        return Err(format!("--col {spec}: only select columns take a third part"));
    }
    Ok(ColumnSpec { name, r#type: ty, choices: None })
}

/// ts/lists.ts buildListSchema: slackLists.create's `schema`.
fn build_list_schema(cols: &[ColumnSpec]) -> Result<Value, String> {
    let Some(first) = cols.first() else { return Err("at least one --col is required (the first one is the primary text column)".into()) };
    if first.r#type != "text" {
        return Err(format!("the first --col is the primary column and must be text, got {}", first.r#type));
    }
    let schema = cols
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut col = Map::new();
            col.insert("key".into(), Value::from(format!("col{}", i + 1)));
            col.insert("name".into(), Value::from(c.name.clone()));
            col.insert("type".into(), Value::from(c.r#type.clone()));
            if i == 0 {
                col.insert("is_primary_column".into(), Value::Bool(true));
            }
            if c.r#type == "select" {
                let choices: Vec<Value> = c.choices.iter().flatten().enumerate().map(|(j, v)| json!({ "value": v, "label": v, "color": SELECT_COLORS[j % SELECT_COLORS.len()] })).collect();
                col.insert("options".into(), json!({ "format": "single_select", "choices": choices }));
            }
            if c.r#type == "user" {
                col.insert("options".into(), json!({ "format": "single_entity" }));
            }
            Value::Object(col)
        })
        .collect();
    Ok(Value::Array(schema))
}

/// ts/lists.ts ListColumn.
#[derive(Clone, Debug, PartialEq)]
struct Column {
    id: String,
    key: String,
    name: String,
    r#type: String,
    /// (value, label)
    choices: Vec<(String, String)>,
}

/// `String(x ?? fallback)`.
fn string_or(v: Option<&Value>, fallback: &str) -> String {
    match js::coalesce(v, None) {
        Some(v) => js::to_string(Some(v)),
        None => fallback.to_string(),
    }
}

/// `x ?? []` read as an array; `None` when it is something else, whose
/// `.map` would throw a TypeError in the JavaScript's own words.
fn array_or_empty(v: Option<&Value>) -> Option<&[Value]> {
    match js::coalesce(v, None) {
        None => Some(&[]),
        Some(Value::Array(a)) => Some(a),
        Some(_) => None,
    }
}

/// ts/lists.ts parseListSchema: the columns of `asRecord(resp.list)`.
fn parse_list_schema(list: Option<&Value>) -> Option<Vec<Column>> {
    let list = list.filter(|l| l.is_object());
    let meta = js::coalesce(js::get(list, "list_metadata"), js::get(list, "metadata"));
    let schema = array_or_empty(js::coalesce(js::get(meta, "schema"), js::get(list, "schema")))?;
    schema
        .iter()
        .map(|r| {
            let opts = js::get(Some(r), "options");
            let choices = array_or_empty(js::get(opts, "choices"))?
                .iter()
                .map(|ch| (string_or(js::get(Some(ch), "value"), ""), string_or(js::coalesce(js::get(Some(ch), "label"), js::get(Some(ch), "value")), "")))
                .collect();
            Some(Column {
                id: string_or(js::get(Some(r), "id"), ""),
                key: string_or(js::get(Some(r), "key"), ""),
                name: string_or(js::get(Some(r), "name"), ""),
                r#type: string_or(js::get(Some(r), "type"), ""),
                choices,
            })
        })
        .collect()
}

/// ts/lists.ts findColumn: by display name, key, then column id.
fn find_column<'a>(cols: &'a [Column], r: &str) -> Result<&'a Column, String> {
    cols.iter().find(|c| c.name == r).or_else(|| cols.iter().find(|c| c.key == r)).or_else(|| cols.iter().find(|c| c.id == r)).ok_or_else(|| {
        let names: Vec<&str> = cols.iter().map(|c| if c.name.is_empty() { c.key.as_str() } else { c.name.as_str() }).collect();
        format!("no column \"{r}\" in this list (columns: {})", names.join(", "))
    })
}

/// ts/lists.ts cellValue: the value part of a cell, from a CLI string.
fn cell_value(col: &Column, raw: &str) -> Result<Map<String, Value>, String> {
    let mut m = Map::new();
    match col.r#type.as_str() {
        "text" => {
            m.insert("rich_text".into(), json!([{ "type": "rich_text", "elements": [{ "type": "rich_text_section", "elements": [{ "type": "text", "text": raw }] }] }]));
        }
        "select" => {
            let Some((value, _)) = col.choices.iter().find(|(v, l)| v == raw || l == raw) else {
                let labels: Vec<&str> = col.choices.iter().map(|(_, l)| l.as_str()).collect();
                return Err(format!("\"{raw}\" is not an option of {} (options: {})", col.name, labels.join(", ")));
            };
            m.insert("select".into(), json!([value]));
        }
        "user" => {
            m.insert("user".into(), json!([raw]));
        }
        "link" => {
            m.insert("link".into(), json!([{ "original_url": raw, "display_as_url": true }]));
        }
        "date" => {
            m.insert("date".into(), json!([raw]));
        }
        "number" => {
            let n = js::string_to_number(raw);
            if !n.is_finite() {
                return Err(format!("{}: \"{raw}\" is not a number", col.name));
            }
            m.insert("number".into(), Value::Array(vec![Value::from(n)]));
        }
        "checkbox" | "todo_completed" => {
            if raw != "true" && raw != "false" {
                return Err(format!("{}: expected true or false, got \"{raw}\"", col.name));
            }
            m.insert("checkbox".into(), Value::Bool(raw == "true"));
        }
        t => return Err(format!("writing a {t} column ({}) from the CLI is not supported", col.name)),
    }
    Ok(m)
}

/// ts/lists.ts parseSets: `name=value`, split on the first `=`.
fn parse_sets(sets: &[String]) -> Result<Vec<(String, String)>, String> {
    sets.iter()
        .map(|s| match s.find('=') {
            Some(i) if i > 0 => Ok((s[..i].to_string(), s[i + 1..].to_string())),
            _ => Err(format!("--set expects name=value, got: {s}")),
        })
        .collect()
}

/// ts/lists.ts completedColumn.
fn completed_column(cols: &[Column]) -> Option<&Column> {
    cols.iter().find(|c| c.key == "todo_completed" || c.r#type == "todo_completed")
}

/// An array option of strings (`--col`, `--set`, `--user`, `--channel`).
fn strings(argv: &Argv, key: &str) -> Vec<String> {
    match argv.get(key) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(|v| js::to_string(Some(v))).collect(),
        // yargs gives an array option as a list.
        v => vec![js::to_string(v)],
    }
}

/// What every List write shares: the API client and the bot token.
struct Writer<'a> {
    api: Api<'a>,
    cfg: &'a Config,
    bot: String,
}

impl<'a> Writer<'a> {
    /// listsBotToken, then requireListsWrite: fail early when the bot lacks
    /// lists:write (a failed lookup lets the write report it).
    fn new(ready: &'a Ready) -> Result<Writer<'a>, Stop> {
        let api = Api::new(&ready.cfg)?;
        let bot = lists_bot_token(ready);
        let scopes = match api.auth_scopes(&bot, None) {
            Ok(a) => a.scopes,
            Err(Fail::HandBack) => return Err(Stop::HandBack),
            Err(_) => vec![],
        };
        if !scopes.is_empty() && !scopes.iter().any(|s| s == "lists:write") {
            out::err("Error: the bot token lacks the lists:write scope (needed for slackLists.* writes).\n  Add it under OAuth & Permissions → Bot Token Scopes in the Slack app config, then reinstall the app.");
            out::exit(1)
        }
        Ok(Writer { api, cfg: &ready.cfg, bot })
    }

    /// ts/cli.ts listColumns: the list's column schema.
    fn columns(&self, list_id: &str) -> Result<Vec<Column>, Stop> {
        let resp = slack_lists_items_list(&self.api, &self.bot, list_id, 1, None, true)?;
        // A schema (or its choices) that is not a list has no columns to
        // read: said as for an empty one (the TypeScript's `.map` throws a
        // TypeError quoting its own transpiled source).
        let cols = parse_list_schema(js::get(Some(&resp), "list")).unwrap_or_default();
        if cols.is_empty() {
            return Err(Stop::Error(format!("could not read the column schema of list {list_id}")));
        }
        Ok(cols)
    }

    fn me(&self) -> Result<Option<SelfId>, Stop> {
        session::self_identity(&self.api, &self.bot, None)
    }

    /// requireCode unless `code` is the expected one: `lines` framed by the
    /// gate's head and foot, with the From line.
    fn gate(&self, code: Option<&Code>, expected: &str, head: &str, me: Option<&SelfId>, lines: Vec<String>) -> Result<(), Stop> {
        if session::code_matches(code, expected) {
            return Ok(());
        }
        let mut all = vec![head.to_string(), gate::from_line(me, true, Some(9))];
        all.extend(lines);
        all.push("--------------------------------────────────".into());
        let clock = gate::clock_line(self.cfg, crate::quiet::now_ms(), None)?;
        gate::require_code(code.map(|c| c.text.as_str()), expected, &all, clock.as_deref())
    }

    /// A slackLists.* write; its failure is listWriteFail's (friendlySlackError, exit 1).
    fn write(&self, method: &str, body: Value) -> Value {
        out::commit_write(method);
        self.api.post(&self.bot, method, &body, None).unwrap_or_else(|e| fail(e.into()))
    }
}

fn user_id(me: Option<&SelfId>) -> &str {
    me.map_or("", |m| m.user_id.as_str())
}

/// The handler's try/catch around a List write: an Error is friendlySlackError'd, exit 1.
fn handle(run: impl FnOnce() -> Result<(), Stop>) -> ! {
    match run() {
        Ok(()) => out::exit(0),
        Err(e) => fail(e),
    }
}

/// `slack lists create <name>`: cmdListsCreate.
pub fn create(ready: &Ready, argv: &Argv) -> ! {
    let (name, cols) = (arg_str(argv, "name").unwrap_or_default(), strings(argv, "col"));
    let name = name.as_str();
    let Some(code) = session::given_code(argv) else { out::hand_back() };
    let todo = argv.get("todo") == Some(&Value::Bool(true));
    handle(|| {
        let specs = cols.iter().map(|c| parse_column_spec(c)).collect::<Result<Vec<_>, _>>().map_err(Stop::Error)?;
        let schema = build_list_schema(&specs).map_err(Stop::Error)?;
        let w = Writer::new(ready)?;
        let me = w.me()?;
        let expected = gate::safety_code(&["lists-create", name, &js::stringify(&schema), if todo { "true" } else { "false" }, user_id(me.as_ref())]);
        let mut lines = vec![format!("  name:    {name}")];
        for (i, c) in specs.iter().enumerate() {
            let choices = c.choices.as_ref().map_or(String::new(), |ch| format!(": {}", ch.join("/")));
            lines.push(format!("  column:  {} ({}{choices}){}", c.name, c.r#type, if i == 0 { " [primary]" } else { "" }));
        }
        lines.push(format!("  todo:    {}", if todo { "on (adds Completed / Assignee / Due date)" } else { "off" }));
        w.gate(code.as_ref(), &expected, "--- Creating Slack List ----------------------", me.as_ref(), lines)?;
        let mut body = Map::new();
        body.insert("name".into(), Value::from(name));
        body.insert("schema".into(), schema);
        if todo {
            body.insert("todo_mode".into(), Value::Bool(true));
        }
        let resp = w.write("slackLists.create", Value::Object(body));
        let list_id = string_or(js::coalesce(js::get(Some(&resp), "list_id"), js::get(js::get(Some(&resp), "list"), "id")), "");
        out::out(&format!("✓ Created list {name}  ({list_id})"));
        out::out(&list_url(&w, &list_id));
        Ok(())
    })
}

/// ts/cli.ts listUrl: the list's URL from the bot's workspace, else its id.
fn list_url(w: &Writer, list_id: &str) -> String {
    let resp = match w.api.get(&w.bot, "auth.test", &[], None) {
        Ok(r) => r,
        Err(_) => return list_id.to_string(),
    };
    let url = js::coalesce(js::get(Some(&resp), "url"), None);
    let team = js::coalesce(js::get(Some(&resp), "team_id"), None);
    if !(js::truthy(url) && js::truthy(team)) {
        return list_id.to_string();
    }
    // `a.url.replace(…)`: anything but a string throws, and the catch gives the id.
    let Some(Value::String(u)) = url else { return list_id.to_string() };
    format!("{}/lists/{}/{list_id}", u.strip_suffix('/').unwrap_or(u), js::to_string(team))
}

/// `(p.col.name || p.col.key).padEnd(8)` and the value: a row of a gate.
fn pair_line(col: &Column, value: &str) -> String {
    let label = if col.name.is_empty() { &col.key } else { &col.name };
    format!("  {} {value}", session::pad_end(label, 8))
}

/// A cell of `p`, as `{ ...head, ...cellValue(p.col, p.value) }` writes it.
fn cell(head: Map<String, Value>, col: &Column, value: &str) -> Result<Value, Stop> {
    let mut m = head;
    m.extend(cell_value(col, value).map_err(Stop::Error)?);
    Ok(Value::Object(m))
}

/// `slack lists add <list> <text>`: cmdListsAdd.
pub fn add(ready: &Ready, argv: &Argv) -> ! {
    let (list, text, sets) = (arg_str(argv, "list").unwrap_or_default(), arg_str(argv, "text").unwrap_or_default(), strings(argv, "set"));
    let (list, text) = (list.as_str(), text.as_str());
    let Some(code) = session::given_code(argv) else { out::hand_back() };
    handle(|| {
        let list_id = parse_list_id(list).ok_or_else(|| Stop::Error(format!("Not a list ID or list URL: {list}")))?;
        let w = Writer::new(ready)?;
        let cols = w.columns(&list_id)?;
        let primary = cols.iter().find(|c| c.r#type == "text").unwrap_or(&cols[0]);
        let mut pairs = vec![(primary, text.to_string())];
        for (c, v) in parse_sets(&sets).map_err(Stop::Error)? {
            pairs.push((find_column(&cols, &c).map_err(Stop::Error)?, v));
        }
        let fields = pairs
            .iter()
            .map(|(c, v)| {
                let mut head = Map::new();
                head.insert("column_id".into(), Value::from(c.id.clone()));
                cell(head, c, v)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let fields = Value::Array(fields);
        let me = w.me()?;
        let expected = gate::safety_code(&["lists-add", &list_id, &js::stringify(&fields), user_id(me.as_ref())]);
        let mut lines = vec![format!("  list:    {list_id}")];
        lines.extend(pairs.iter().map(|(c, v)| pair_line(c, v)));
        w.gate(code.as_ref(), &expected, "--- Adding a row to Slack List ---------------", me.as_ref(), lines)?;
        let resp = w.write("slackLists.items.create", json!({ "list_id": list_id, "initial_fields": fields }));
        out::out(&format!("✓ Added row {}  {text}", string_or(js::get(js::get(Some(&resp), "item"), "id"), "")));
        Ok(())
    })
}

/// `slack lists set <list> <row>`: cmdListsSet.
pub fn set(ready: &Ready, argv: &Argv) -> ! {
    let (list, row, sets) = (arg_str(argv, "list").unwrap_or_default(), arg_str(argv, "row").unwrap_or_default(), strings(argv, "set"));
    let (list, row) = (list.as_str(), row.as_str());
    let Some(code) = session::given_code(argv) else { out::hand_back() };
    // `String(args.done)` in the cell: a boolean, as yargs gives it.
    let done = match argv.get("done") {
        None | Some(Value::Null) => None,
        Some(Value::Array(_)) => given_twice("done"),
        v => Some(js::truthy(v)),
    };
    handle(|| {
        let list_id = parse_list_id(list).ok_or_else(|| Stop::Error(format!("Not a list ID or list URL: {list}")))?;
        let w = Writer::new(ready)?;
        let cols = w.columns(&list_id)?;
        let mut pairs: Vec<(Column, String)> = Vec::new();
        for (c, v) in parse_sets(&sets).map_err(Stop::Error)? {
            pairs.push((find_column(&cols, &c).map_err(Stop::Error)?.clone(), v));
        }
        if let Some(d) = done {
            let Some(completed) = completed_column(&cols) else {
                return Err(Stop::Error(format!("list {list_id} has no Completed column — it was not created with todo mode")));
            };
            pairs.push((Column { r#type: "checkbox".into(), ..completed.clone() }, d.to_string()));
        }
        if pairs.is_empty() {
            return Err(Stop::Error("nothing to set — pass --set name=value and/or --done / --no-done".into()));
        }
        let cells = pairs
            .iter()
            .map(|(c, v)| {
                let mut head = Map::new();
                head.insert("row_id".into(), Value::from(row));
                head.insert("column_id".into(), Value::from(c.id.clone()));
                cell(head, c, v)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let cells = Value::Array(cells);
        let me = w.me()?;
        let expected = gate::safety_code(&["lists-set", &list_id, row, &js::stringify(&cells), user_id(me.as_ref())]);
        let mut lines = vec![format!("  list:    {list_id}"), format!("  row:     {row}")];
        lines.extend(pairs.iter().map(|(c, v)| pair_line(c, v)));
        w.gate(code.as_ref(), &expected, "--- Updating Slack List row -----------------", me.as_ref(), lines)?;
        w.write("slackLists.items.update", json!({ "list_id": list_id, "cells": cells }));
        out::out(&format!("✓ Updated row {row}"));
        Ok(())
    })
}

/// `slack lists share <list>`: cmdListsShare.
pub fn share(ready: &Ready, argv: &Argv) -> ! {
    let (list, users, channels, level) = (arg_str(argv, "list").unwrap_or_default(), strings(argv, "user"), strings(argv, "channel"), arg_str(argv, "level").unwrap_or_default());
    let (list, level) = (list.as_str(), level.as_str());
    let Some(code) = session::given_code(argv) else { out::hand_back() };
    handle(|| {
        let list_id = parse_list_id(list).ok_or_else(|| Stop::Error(format!("Not a list ID or list URL: {list}")))?;
        if users.is_empty() == channels.is_empty() {
            return Err(Stop::Error("pass --user or --channel (Slack takes one kind per call, not both)".into()));
        }
        if level == "owner" && !channels.is_empty() {
            return Err(Stop::Error("only a user can be made owner".into()));
        }
        let w = Writer::new(ready)?;
        let who = if users.is_empty() { &channels } else { &users };
        let me = w.me()?;
        let expected = gate::safety_code(&["lists-share", &list_id, level, &who.join(","), user_id(me.as_ref())]);
        let lines = vec![
            format!("  {} {}", if users.is_empty() { "channels:" } else { "users:  " }, who.join(", ")),
            format!("  access:  {level}{}", if level == "owner" { "  ⚠ transfers ownership" } else { "" }),
        ];
        let mut all = vec![format!("  list:    {list_id}")];
        all.extend(lines);
        w.gate(code.as_ref(), &expected, "--- Sharing Slack List ----------------------", me.as_ref(), all)?;
        let mut body = Map::new();
        body.insert("list_id".into(), Value::from(list_id.clone()));
        body.insert("access_level".into(), Value::from(level));
        if users.is_empty() {
            body.insert("channel_ids".into(), json!(channels));
        } else {
            body.insert("user_ids".into(), json!(users));
        }
        w.write("slackLists.access.set", Value::Object(body));
        out::out(&format!("✓ Granted {level} on {list_id} to {}", who.join(", ")));
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_ids() {
        assert_eq!(parse_list_id("F0123ABC").as_deref(), Some("F0123ABC"));
        assert_eq!(parse_list_id("f0123abc").as_deref(), Some("f0123abc"));
        assert_eq!(parse_list_id("F"), None);
        assert_eq!(parse_list_id("https://acme.slack.com/lists/T0001/F0002?x=1").as_deref(), Some("F0002"));
        assert_eq!(parse_list_id("https://acme.slack.com/LISTS/F0003/x").as_deref(), Some("F0003"));
        assert_eq!(parse_list_id("/lists/T1/x /lists/F9").as_deref(), Some("F9"));
        assert_eq!(parse_list_id("/lists/F1/F2").as_deref(), Some("F2"));
        assert_eq!(parse_list_id("/lists/-/F2"), None);
    }

    #[test]
    fn cells_and_specs() {
        assert_eq!(list_field_value(&json!({ "text": "", "value": ["a", { "name": "b" }, { "value": 3 }, {}, null] })), "a, b, 3");
        assert_eq!(list_field_value(&json!({ "value": false })), "false");
        assert_eq!(list_field_value(&json!({ "value": "" , "select": ["x"] })), "");
        assert_eq!(list_field_value(&json!({ "select": ["x"] })), "[\"x\"]");
        assert_eq!(list_field_value(&json!({ "user": null, "checkbox": true })), "true");
        assert_eq!(parse_column_spec(" 媒体/項目 ").unwrap(), ColumnSpec { name: "媒体/項目".into(), r#type: "text".into(), choices: None });
        assert_eq!(parse_column_spec("s:select:a, b,,c:d").unwrap().choices, Some(vec!["a".into(), "b".into(), "c:d".into()]));
        assert_eq!(parse_column_spec("s:select").unwrap_err(), "--col s:select: a select column needs choices, e.g. s:select:todo,doing,done");
        assert_eq!(parse_column_spec("x:text:y").unwrap_err(), "--col x:text:y: only select columns take a third part");
        assert!(parse_column_spec(":text").is_err() && parse_column_spec("a:bogus").is_err());
        let schema = build_list_schema(&[parse_column_spec("Title").unwrap(), parse_column_spec("S:select:a,b").unwrap(), parse_column_spec("Who:user").unwrap()]).unwrap();
        assert_eq!(
            js::stringify(&schema),
            r#"[{"key":"col1","name":"Title","type":"text","is_primary_column":true},{"key":"col2","name":"S","type":"select","options":{"format":"single_select","choices":[{"value":"a","label":"a","color":"gray"},{"value":"b","label":"b","color":"blue"}]}},{"key":"col3","name":"Who","type":"user","options":{"format":"single_entity"}}]"#
        );
        let col = |t: &str| Column { id: "Col1".into(), key: "k".into(), name: "N".into(), r#type: t.into(), choices: vec![("v1".into(), "One".into())] };
        assert_eq!(js::stringify(&Value::Object(cell_value(&col("number"), " -0 ").unwrap())), r#"{"number":[0]}"#);
        assert_eq!(js::stringify(&Value::Object(cell_value(&col("number"), "1e21").unwrap())), r#"{"number":[1e+21]}"#);
        assert_eq!(js::stringify(&Value::Object(cell_value(&col("select"), "One").unwrap())), r#"{"select":["v1"]}"#);
        assert!(cell_value(&col("number"), "x").is_err() && cell_value(&col("checkbox"), "yes").is_err() && cell_value(&col("rating"), "1").is_err());
        assert_eq!(parse_sets(&["a=b=c".into()]).unwrap(), vec![("a".to_string(), "b=c".to_string())]);
        assert!(parse_sets(&["=x".into()]).is_err());
        assert_eq!(slice_end(5, -2.5), 3);
        assert_eq!(slice_end(5, 1e21), 5);
        assert_eq!(slice_end(5, 0.5), 0);
    }
}

//! The TypeScript's output writers, for any command that prints what they
//! print: a message slimmed for a jsonl line (ts/cli.ts slimMsg, slimFiles),
//! a message as a tsv line (tsvLine), times as text (formatYmdHmsUtc;
//! ts/format.ts formatYmdHm, formatHm), sizes (fmtSize) and text made safe
//! for a terminal (stripTerminalControls).
//!
//! The other writers are elsewhere: `JSON.stringify` compact and pretty, and
//! `String(x)` of any JSON value, are rs/src/js.rs's (`stringify`,
//! `stringify_pretty`, `to_string`); UTF-16 `slice`/`padEnd` are js.rs's too.

use crate::config::HandBack;
use crate::{js, msgfmt, tz};
use serde_json::{Map, Value};

/// `x ?? null`.
fn or_null(v: Option<&Value>) -> Value {
    js::coalesce(v, None).cloned().unwrap_or(Value::Null)
}

/// ts/cli.ts slimFiles: a message's files, each cut to what a script needs
/// to find and fetch it.
pub fn slim_files(m: &Value) -> Vec<Value> {
    js::array(js::get(Some(m), "files"))
        .iter()
        .map(|f| {
            let f = Some(f);
            let mut o = Map::new();
            o.insert("id".into(), or_null(js::get(f, "id")));
            o.insert("name".into(), or_null(js::coalesce(js::get(f, "name"), js::get(f, "title"))));
            o.insert("mimetype".into(), or_null(js::get(f, "mimetype")));
            o.insert("size".into(), or_null(js::get(f, "size")));
            o.insert("url_private_download".into(), or_null(js::coalesce(js::get(f, "url_private_download"), js::get(f, "url_private"))));
            o.insert("permalink".into(), or_null(js::get(f, "permalink")));
            Value::Object(o)
        })
        .collect()
}

/// ts/cli.ts slimMsg: a message cut to the fields a script needs, as
/// `JSON.stringify` writes it for a jsonl line (`js::stringify`).
pub fn slim_msg(m: &Value) -> Value {
    let get = |k: &str| js::get(Some(m), k);
    let files = slim_files(m);
    let attachments = msgfmt::parse_attachments(m);
    let mut o = Map::new();
    o.insert("ts".into(), or_null(get("ts")));
    o.insert("user".into(), or_null(get("user")));
    o.insert("username".into(), or_null(get("username")));
    o.insert("bot_id".into(), or_null(get("bot_id")));
    o.insert("thread_ts".into(), or_null(get("thread_ts")));
    o.insert("text".into(), Value::String(get("text").and_then(Value::as_str).unwrap_or("").to_string()));
    if let Some(Value::Array(reactions)) = get("reactions").filter(|r| !js::array(Some(r)).is_empty()) {
        let slim = reactions
            .iter()
            .map(|r| {
                let r = Some(r);
                let mut o = Map::new();
                o.insert("name".into(), or_null(js::get(r, "name")));
                o.insert("count".into(), or_null(js::get(r, "count")));
                o.insert("users".into(), Value::Array(js::array(js::get(r, "users")).to_vec()));
                Value::Object(o)
            })
            .collect();
        o.insert("reactions".into(), Value::Array(slim));
    }
    // `m.x !== undefined`: present, even as null.
    for k in ["reply_count", "reply_users_count", "latest_reply"] {
        if let Some(v) = get(k) {
            o.insert(k.into(), v.clone());
        }
    }
    if !files.is_empty() {
        o.insert("files".into(), Value::Array(files));
    }
    if !attachments.is_empty() {
        o.insert("attachments".into(), Value::Array(attachments.iter().map(msgfmt::Att::to_json).collect()));
    }
    Value::Object(o)
}

/// ts/cli.ts tsvLine: `<ts> TAB <user or bot id> TAB <text>`, the text with
/// `\`, newline, CR and TAB escaped, and ` [files: N]` when there are files.
pub fn tsv_line(m: &Value) -> String {
    let get = |k: &str| js::get(Some(m), k);
    let author = match (get("user"), get("bot_id")) {
        (Some(Value::String(u)), _) => u.as_str(),
        (_, Some(Value::String(b))) => b.as_str(),
        _ => "",
    };
    let text = get("text").and_then(Value::as_str).unwrap_or("");
    let mut esc = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => esc.push_str("\\\\"),
            '\n' => esc.push_str("\\n"),
            '\r' => esc.push_str("\\r"),
            '\t' => esc.push_str("\\t"),
            c => esc.push(c),
        }
    }
    let files = match get("files") {
        Some(Value::Array(f)) if !f.is_empty() => format!(" [files: {}]", f.len()),
        _ => String::new(),
    };
    format!("{}\t{author}\t{esc}{files}", js::to_string(get("ts")))
}

/// ts/cli.ts formatYmdHmsUtc: `YYYY-MM-DD HH:MM:SS` in UTC.
#[allow(dead_code)] // for drafts (P12)
pub fn format_ymd_hms_utc(epoch_sec: f64) -> String {
    match msgfmt::utc(epoch_sec * 1000.0) {
        None => "NaN-NaN-NaN NaN:NaN:NaN".into(),
        Some(t) => format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second),
    }
}

/// ts/format.ts formatYmdHm: `YYYY-MM-DD HH:MM` in local time. The caller
/// has checked the local clock (`tz::check_local_clock`).
pub fn format_ymd_hm(epoch_sec: f64) -> Result<String, HandBack> {
    Ok(match tz::local_time(epoch_sec * 1000.0)? {
        None => "NaN-NaN-NaN NaN:NaN".into(),
        Some(t) => format!("{}-{:02}-{:02} {:02}:{:02}", t.year, t.month0 + 1, t.day, t.hour, t.minute),
    })
}

/// ts/format.ts formatHm: `HH:MM` in local time, as `format_ymd_hm`.
#[allow(dead_code)] // for stream and tail (P15)
pub fn format_hm(epoch_sec: f64) -> Result<String, HandBack> {
    Ok(match tz::local_time(epoch_sec * 1000.0)? {
        None => "NaN:NaN".into(),
        Some(t) => format!("{:02}:{:02}", t.hour, t.minute),
    })
}

/// ts/cli.ts fmtSize: bytes, KB or MB with one decimal (`toFixed`).
pub fn fmt_size(n: f64) -> String {
    if n < 1024.0 {
        format!("{} B", js::num_to_string(n))
    } else if n < 1_048_576.0 {
        format!("{} KB", js::to_fixed(n / 1024.0, 1))
    } else {
        format!("{} MB", js::to_fixed(n / 1_048_576.0, 1))
    }
}

/// ts/cli.ts stripTerminalControls: CSI sequences (`ESC [ params
/// intermediates final`), then every C0 and C1 control (newlines and tabs
/// too), then the bidi controls.
pub fn strip_terminal_controls(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut no_csi = Vec::with_capacity(c.len());
    let mut i = 0;
    while i < c.len() {
        if c[i] == '\u{1b}' && c.get(i + 1) == Some(&'[') {
            // The three classes are disjoint, so the regex never backtracks
            // into a shorter match.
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn slim() {
        let m = json!({
            "ts": "1.2", "user": "U1", "text": 5, "reply_count": null, "latest_reply": "3.4",
            "reactions": [{ "name": "eyes", "users": "x" }, 7],
            "files": [{ "title": "t", "url_private": "u", "size": 0 }, null],
            "attachments": [{ "is_share": true, "text": "hi", "ts": "1.1" }],
        });
        assert_eq!(
            js::stringify(&slim_msg(&m)),
            r#"{"ts":"1.2","user":"U1","username":null,"bot_id":null,"thread_ts":null,"text":"","reactions":[{"name":"eyes","count":null,"users":[]},{"name":null,"count":null,"users":[]}],"reply_count":null,"latest_reply":"3.4","files":[{"id":null,"name":"t","mimetype":null,"size":0,"url_private_download":"u","permalink":null},{"id":null,"name":null,"mimetype":null,"size":null,"url_private_download":null,"permalink":null}],"attachments":[{"shared":true,"unfurl":false,"author_id":null,"author_name":null,"channel_id":null,"ts":"1.1","title":null,"text":"hi","permalink":null}]}"#
        );
        assert_eq!(js::stringify(&slim_msg(&json!({ "reactions": [], "files": [] }))), r#"{"ts":null,"user":null,"username":null,"bot_id":null,"thread_ts":null,"text":""}"#);
    }

    #[test]
    fn tsv() {
        assert_eq!(tsv_line(&json!({ "ts": "1.2", "user": "U1", "text": "a\\b\nc\rd\te", "files": [1, 2] })), "1.2\tU1\ta\\\\b\\nc\\rd\\te [files: 2]");
        assert_eq!(tsv_line(&json!({ "ts": 1.5, "user": 3, "bot_id": "B1" })), "1.5\tB1\t");
        assert_eq!(tsv_line(&json!({})), "undefined\t\t");
        assert_eq!(tsv_line(&json!({ "ts": null, "files": [] })), "null\t\t");
    }

    #[test]
    fn times_and_sizes() {
        assert_eq!(format_ymd_hms_utc(1_700_000_000.9), "2023-11-14 22:13:20");
        assert_eq!(format_ymd_hms_utc(f64::NAN), "NaN-NaN-NaN NaN:NaN:NaN");
        assert_eq!(fmt_size(512.0), "512 B");
        assert_eq!(fmt_size(1280.0), "1.3 KB");
        assert_eq!(fmt_size(5_242_880.0), "5.0 MB");
    }

    #[test]
    fn terminal_controls() {
        assert_eq!(strip_terminal_controls("\u{1b}[31mred\u{1b}[0m\tx\ny\u{202e}z\u{1b}[?25h\u{1b}[1"), "redxyz[1");
        assert_eq!(strip_terminal_controls("\u{85}a\u{9f}"), "a");
    }
}

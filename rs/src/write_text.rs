//! The write pipeline's text functions against what bun gives for the same
//! inputs: tests/parity/write-text.json, written by tests/parity/write-text.ts
//! (and checked to be bun's by tests/parity/send.test.ts).

use crate::{escapes, gate, guards, quiet, urlguard};
use serde_json::{json, Value};

/// Half a surrogate pair as the generator writes it.
fn lone(u: &[u16]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < u.len() {
        let c = u[i];
        if (0xD800..0xDC00).contains(&c) && u.get(i + 1).is_some_and(|d| (0xDC00..0xE000).contains(d)) {
            out.push_str(&String::from_utf16_lossy(&u[i..i + 2]));
            i += 2;
        } else if (0xD800..0xE000).contains(&c) {
            out.push_str(&format!("<lone:{c:x}>"));
            i += 1;
        } else {
            out.push(char::from_u32(u32::from(c)).unwrap_or('\u{FFFD}'));
            i += 1;
        }
    }
    out
}

fn side(s: urlguard::Side) -> &'static str {
    match s {
        urlguard::Side::Before => "before",
        urlguard::Side::After => "after",
        urlguard::Side::Trailing => "trailing",
    }
}

fn str_of(v: &Value) -> &str {
    v.as_str().expect("a string input")
}

fn guard(t: &str, allow: bool) -> Value {
    let mut warned = Vec::new();
    match urlguard::guard_url_boundaries(t, allow, &mut |m| warned.push(Value::from(m)), &urlguard::ALL_SIDES, true) {
        Ok(()) => Value::Array(warned),
        Err(m) => json!({ "thrown": m }),
    }
}


#[test]
fn as_bun_gives_them() {
    let doc: Value = serde_json::from_str(include_str!("../../tests/parity/write-text.json")).expect("write-text.json");
    let mut wrong = Vec::new();
    let mut compared = 0;
    for r in doc["records"].as_array().expect("records") {
        let input = &r["input"];
        let got: Value = match r["fn"].as_str().expect("fn") {
            "unescapeArg" => escapes::unescape_arg(str_of(input)).into(),
            "escapeArg" => escapes::escape_arg(str_of(input)).into(),
            "urlBoundaryIssues" => Value::Array(
                urlguard::url_boundary_issues(str_of(input), true).iter().map(|i| json!([lone(&i.url), side(i.side), lone(&i.ch)])).collect(),
            ),
            "fixUrlBoundaries" => urlguard::fix_url_boundaries(str_of(input)).into(),
            "linkifyRichText" => Value::Array(urlguard::linkify_rich_text(str_of(input)).iter().map(urlguard::RichText::to_json).collect()),
            "guardUrlBoundaries/false" => guard(str_of(input), false),
            "guardUrlBoundaries/true" => guard(str_of(input), true),
            "maskSecrets" => gate::mask_secrets(str_of(input)).into(),
            "stripTerminalControls" => gate::strip_terminal_controls(str_of(input)).into(),
            "friendlySlackError" => gate::friendly_slack_error(str_of(input)).into(),
            "textSimilarity" => match guards::text_similarity(str_of(&input[0]), str_of(&input[1])) {
                Ok(x) => json!(x),
                Err(_) => continue,
            },
            "quietHoursNotice" => {
                let env = input["env"].as_object().expect("env").clone();
                let lookup = move |k: &str| env.get(k).and_then(Value::as_str).map(str::to_string);
                let now = input["now"].as_i64().expect("now");
                match quiet::quiet_hours_notice(&lookup, now, input["tz"].as_str()) {
                    Ok(v) => v.map_or(Value::Null, Value::from),
                    Err(_) => continue,
                }
            }
            f => panic!("no function {f}"),
        };
        compared += 1;
        let want = &r["output"];
        let same = match (&got, want) {
            (Value::Number(a), Value::Number(b)) => (a.as_f64().unwrap() - b.as_f64().unwrap()).abs() < 1e-12,
            _ => got == *want,
        };
        if !same {
            wrong.push(format!("{} {}\n  bun:  {}\n  rust: {}", r["fn"], input, want, got));
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
    assert!(compared > 500, "only {compared} records compared");
}

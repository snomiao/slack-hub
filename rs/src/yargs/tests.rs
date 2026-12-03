//! yargs' own outcome for a corpus of command lines (rs/src/cli_corpus.json,
//! generated with the table by scripts/cli-table.ts), against this port's.

use super::*;
use serde_json::{json, Value};

/// A value as the corpus writes it: what JSON cannot hold is tagged.
fn tagged(v: &V) -> Value {
    match v {
        V::Undef => json!({ "$": "undefined" }),
        V::Bool(b) => json!(b),
        V::Num(n) if n.is_nan() => json!({ "$": "NaN" }),
        V::Num(n) if n.is_infinite() => json!({ "$": if *n > 0.0 { "Infinity" } else { "-Infinity" } }),
        V::Num(n) if *n == 0.0 && n.is_sign_negative() => json!({ "$": "-0" }),
        V::Num(n) => num_json(*n),
        V::Str(s) => json!(s),
        V::Arr(a) => Value::Array(a.iter().map(tagged).collect()),
        V::Obj(o) => {
            let mut m = Map::new();
            for k in o.keys() {
                m.insert(k.clone(), tagged(o.get(&k).expect("listed key")));
            }
            Value::Object(m)
        }
    }
}

fn help_index(text: &str) -> Value {
    json!(HELP_TEXTS.iter().position(|t| *t == text).expect("a text from the table"))
}

/// This port's outcome, in the corpus' terms.
fn outcome(args: &[String]) -> Value {
    match parse(args) {
        Outcome::Help(text) => json!({ "kind": "help", "help": help_index(text) }),
        Outcome::Version => json!({ "kind": "version" }),
        Outcome::Fail(f) => json!({ "kind": "fail", "msg": f.message, "help": help_index(f.help), "mw": false }),
        Outcome::HandBack => json!({ "kind": "handback" }),
        Outcome::Pending(p) => {
            let mw = tagged(&V::Obj(p.argv.clone()));
            let level = p.path();
            match p.finish() {
                Finished::Run(argv) => json!({ "kind": "run", "level": level, "argv": tagged(&V::Obj(argv)), "mw": mw }),
                Finished::Fail(msg, Some(help)) => json!({ "kind": "fail", "msg": msg, "help": help_index(help), "mw": true }),
                Finished::Fail(_, None) | Finished::Crash => json!({ "kind": "handback" }),
                Finished::Nothing => json!({ "kind": "none" }),
            }
        }
    }
}

/// yargs' outcome, with what the binary hands back (yargs crashes, help the
/// table does not hold) as a hand-back.
fn expected(case: &Value) -> Value {
    let mut c = case.clone();
    let m = c.as_object_mut().expect("an object");
    m.remove("args");
    let handback = match m["kind"].as_str() {
        Some("crash") => true,
        Some("help" | "fail") => m["help"].is_null(),
        _ => false,
    };
    if handback {
        return json!({ "kind": "handback" });
    }
    if m["kind"] == "none" {
        m.remove("mw");
    }
    c
}

#[test]
fn the_corpus_reads_as_yargs_reads_it() {
    let corpus: Vec<Value> = serde_json::from_str(include_str!("../cli_corpus.json")).expect("cli_corpus.json");
    let mut differ = Vec::new();
    for case in &corpus {
        let args: Vec<String> = case["args"].as_array().expect("args").iter().map(|a| a.as_str().expect("a string").to_string()).collect();
        let want = expected(case);
        let got = outcome(&args);
        if got != want {
            differ.push(format!("slack {args:?}\n  yargs: {want}\n  rust:  {got}"));
        }
    }
    assert!(differ.is_empty(), "{} of {} command lines differ:\n{}", differ.len(), corpus.len(), differ.join("\n"));
}

#[test]
fn help_is_sorted_for_binary_search() {
    assert!(HELP.windows(2).all(|w| w[0].0 < w[1].0));
    assert_eq!(help_text(&[]).map(|t| t.starts_with("slack <command>")), Some(true));
    assert_eq!(help_text(&["ch".into(), "list".into()]).map(|t| t.starts_with("slack ch ls")), Some(true));
    assert_eq!(help_text(&["nope".into()]), None);
}

#[test]
fn camel_case_as_yargs_parser() {
    assert_eq!(camel_case("as-user"), "asUser");
    assert_eq!(camel_case("fooBar"), "fooBar");
    assert_eq!(camel_case("FOO-BAR"), "fooBar");
    assert_eq!(camel_case("--a-b"), "aB");
    assert_eq!(camel_case("a_b"), "aB");
    assert_eq!(camel_case("-"), "");
    assert_eq!(decamelize("newText"), "new-text");
}

#[test]
fn numbers_as_yargs_parser() {
    for (s, yes) in [("5", true), ("-1.5", true), ("0x10", true), ("1e3", true), (".5", true), ("5.", true), ("010", false), ("1E3", false), ("", false), (" 5", false), ("-0", true), ("0", true), ("00", false)] {
        assert_eq!(looks_like_number(&V::s(s)), yes, "{s:?}");
    }
    assert_eq!(parse_float("0x10"), 0.0);
    assert_eq!(parse_float("  1.5e3x"), 1500.0);
    assert!(parse_float("x").is_nan());
    assert_eq!(parse_float("-Infinityx"), f64::NEG_INFINITY);
    assert!(negative("-5") && negative("-.5") && negative("-1.25") && !negative("-1.") && !negative("-x") && !negative("5"));
}

#[test]
fn locales() {
    assert!(english("en_US") && english("en") && english("C") && english("POSIX") && english(""));
    assert!(!english("ja_JP") && !english("ja") && !english("pt_BR") && !english("zh_CN") && !english("pirate") && !english("../x"));
    assert!(english("EN_us") && english("en_US@euro") && english("de@euro") && !english("JA_jp"));
}

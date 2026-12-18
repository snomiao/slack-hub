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
        V::Str(_) => json!(lossy(&v.to_js_string())),
        V::Fn(_) => json!({ "$": "function" }),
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

/// This port's outcome, in the corpus' terms; messages in `locale`. A help
/// that crashes is the corpus' `crash` (with the message printed before it).
fn outcome(args: &[String], locale: Option<&str>) -> Value {
    let text = Text::new(locale.unwrap_or("en_US"), Some(80));
    let msg = |m: &Option<Msg>| m.as_ref().map(|m| text.message(m));
    let help = |h: Help| match h {
        Help::Page(p) if locale.is_none() => json!(p),
        _ => Value::Null,
    };
    let fail = |message: &Option<Msg>, h: Help, mw: bool| match h {
        Help::Crash => json!({ "kind": "crash", "msg": msg(message), "mw": mw }),
        h => json!({ "kind": "fail", "msg": msg(message), "help": help(h), "mw": mw }),
    };
    let mut out = match parse(args) {
        Outcome::Help(Help::Crash) => json!({ "kind": "crash" }),
        Outcome::Help(h) => json!({ "kind": "help", "help": help(h) }),
        Outcome::Version => json!({ "kind": "version" }),
        Outcome::Fail(f) => fail(&f.message, f.help, false),
        Outcome::Pending(p) => {
            let mw = tagged(&V::Obj(p.argv.clone()));
            let level = p.path();
            match p.finish() {
                Finished::Run(argv) => json!({ "kind": "run", "level": level, "argv": tagged(&V::Obj(argv)), "mw": mw }),
                Finished::Fail(m, h) => fail(&m, h, true),
                Finished::Crash => json!({ "kind": "crash" }),
                Finished::Nothing => json!({ "kind": "none" }),
            }
        }
    };
    if let Some(l) = locale {
        out.as_object_mut().expect("an object").insert("locale".into(), json!(l));
    }
    out
}

/// yargs' outcome as the corpus has it.
fn expected(case: &Value) -> Value {
    let mut c = case.clone();
    let m = c.as_object_mut().expect("an object");
    m.remove("args");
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
        let got = outcome(&args, case["locale"].as_str());
        if got != want {
            differ.push(format!("slack {args:?}\n  yargs: {want}\n  rust:  {got}"));
        }
    }
    assert!(differ.is_empty(), "{} of {} command lines differ:\n{}", differ.len(), corpus.len(), differ.join("\n"));
}

#[test]
fn help_is_sorted_for_binary_search() {
    assert!(HELP.windows(2).all(|w| w[0].0 < w[1].0));
    assert!(HELP_HIDDEN.windows(2).all(|w| w[0].0 < w[1].0));
    let en = Text::new("en_US", Some(80));
    assert_eq!(help_page(&[], false).map(|p| en.help(p).starts_with("slack <command>")), Some(true));
    assert_eq!(help_page(&["ch".into(), "list".into()], false).map(|p| en.help(p).starts_with("slack ch ls")), Some(true));
    assert_eq!(help_page(&["nope".into()], false), None);
}

/// yargs' help pages in other languages and at other widths
/// (rs/src/cli_help_corpus.json, by their sha256), laid out again here.
#[test]
fn help_is_laid_out_as_yargs_lays_it_out() {
    let corpus: Vec<Value> = serde_json::from_str(include_str!("../cli_help_corpus.json")).expect("cli_help_corpus.json");
    let mut differ = Vec::new();
    for case in &corpus {
        let path: Vec<String> = case["path"].as_str().expect("path").split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect();
        let page = help_page(&path, case["hidden"] == true).expect("a page");
        let text = Text::new(case["locale"].as_str().expect("locale"), case["wrap"].as_u64().map(|w| w as usize)).help(page);
        let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
        let hex: String = digest.as_ref().iter().take(8).map(|b| format!("{b:02x}")).collect();
        if hex != case["sha"].as_str().expect("sha") {
            differ.push(format!("{case}\n{text}"));
        }
    }
    assert!(differ.is_empty(), "{} of {} help pages differ:\n{}", differ.len(), corpus.len(), differ.iter().take(3).cloned().collect::<Vec<_>>().join("\n\n"));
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
fn lone_surrogates_and_inherited_members() {
    // `-😀`: yargs-parser splits the word into its two UTF-16 halves.
    let args: Vec<String> = ["search", "q", "-😀"].iter().map(|s| s.to_string()).collect();
    let Outcome::Pending(p) = parse(&args) else { panic!("pending") };
    let Validated::Fail(f) = p.validate() else { panic!("a usage error") };
    assert_eq!(Text::new("en_US", None).message(&f.message.expect("a message")), "Unknown arguments: \u{FFFD}, \u{FFFD}");
    // `--a.toString x`: `a` inherits Object.prototype.toString.
    let args: Vec<String> = ["search", "q", "--a.toString", "x"].iter().map(|s| s.to_string()).collect();
    let Outcome::Pending(p) = parse(&args) else { panic!("pending") };
    assert_eq!(p.argv().get("a"), Some(&json!({ "toString": ["function toString() {\n    [native code]\n}", "x"] })));
}

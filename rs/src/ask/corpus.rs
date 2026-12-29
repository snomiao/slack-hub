//! The ask/poll message model and ts/tick.ts against what bun gives for the
//! same inputs: tests/parity/ask-model.json, written by
//! tests/parity/ask-model.ts (and checked to be bun's by
//! tests/parity/ask-poll.test.ts).

use super::model::*;
use super::poll_model::*;
use super::tick::*;
use crate::locales::Packs;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

/// The copy of the package's own packs.
pub fn package_copies() -> Copies {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("locales");
    Copies::read(&Packs::at(Some(dir), None)).expect("the package's packs")
}

/// A JavaScript number as JSON.parse gives it back.
fn num(x: f64) -> Value {
    if x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("a string, not {v}"))
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().expect("an array").iter().map(|x| s(x).to_string()).collect()
}

fn lang(v: &Value) -> Lang {
    Lang::of(s(v)).expect("ja or en")
}

fn opt_str(v: &Value) -> Option<&str> {
    v.as_str()
}

fn parsed(p: &AskParsed) -> Value {
    match p {
        AskParsed::Open(o) => json!({
            "kind": "open", "question": o.question, "body": o.body, "reactable": o.reactable, "overflow": o.overflow,
            "threadOnly": o.thread_only, "lang": o.lang.as_str(), "explain": o.explain,
        }),
        AskParsed::Resolved { question, answer } => json!({ "kind": "resolved", "question": question, "answer": answer }),
        AskParsed::Void { question, reason, superseded_by } => {
            let mut o = json!({ "kind": "void", "question": question, "reason": reason });
            if let Some(l) = superseded_by {
                o["supersededBy"] = json!(l);
            }
            o
        }
        AskParsed::Other => json!({ "kind": "other" }),
    }
}

fn keep_json(k: Option<&Keep>) -> Value {
    let Some(k) = k else { return Value::Null };
    let mut o = Map::new();
    if let Some(b) = &k.body {
        o.insert("body".into(), json!(b));
    }
    if let Some(l) = &k.chosen_line {
        o.insert("chosenLine".into(), json!(l));
    }
    Value::Object(o)
}

fn keep_of(v: &Value) -> Option<Keep> {
    v.as_object().map(|o| Keep { body: o.get("body").and_then(Value::as_str).map(str::to_string), chosen_line: o.get("chosenLine").and_then(Value::as_str).map(str::to_string) })
}

fn poll_parsed(p: &PollParsed) -> Value {
    match p {
        PollParsed::Open(o) => json!({ "kind": "open", "question": o.question, "choices": o.choices, "multi": o.multi, "deadline": o.deadline, "invalid": o.invalid }),
        PollParsed::Closed { question, tallies } => json!({ "kind": "closed", "question": question, "tallies": tallies_json(tallies) }),
        PollParsed::Other => json!({ "kind": "other" }),
    }
}

fn tallies_json(t: &[PollTally]) -> Value {
    Value::Array(t.iter().map(|t| json!({ "choice": t.choice, "count": num(t.count) })).collect())
}

fn tallies_of(v: &Value) -> Vec<PollTally> {
    v.as_array().expect("tallies").iter().map(|t| PollTally { choice: s(&t["choice"]).to_string(), count: t["count"].as_f64().expect("count") }).collect()
}

fn copy_json(c: &AskCopy) -> Value {
    json!({
        "instructionReactionThread": c.instruction_reaction_thread, "instructionReactionHere": c.instruction_reaction_here,
        "instructionTextThread": c.instruction_text_thread, "instructionTextHere": c.instruction_text_here, "overflowNote": c.overflow_note,
        "otherThread": c.other_thread, "otherHere": c.other_here, "explainLine": c.explain_line, "explainNote": c.explain_note,
        "invalidPrefix": c.invalid_prefix, "howReply": c.how_reply,
        "answeredVia": [c.answered_via("reaction 1️⃣", "alice"), c.answered_via("x", "")],
        "howReaction": c.how_reaction("2️⃣"), "howReplyN": c.how_reply_n(12),
        "voidStamp": [c.void_stamp("why"), c.void_stamp("")], "supersededBy": c.superseded_by("https://x.example"),
    })
}

fn tick_json(r: &TickResult) -> Value {
    match r {
        TickResult::Ticked { text, n } => json!({ "kind": "ticked", "text": text, "n": num(*n) }),
        TickResult::Already { n } => json!({ "kind": "already", "n": num(*n) }),
        TickResult::None => json!({ "kind": "none" }),
        TickResult::Ambiguous { open } => json!({ "kind": "ambiguous", "open": open.iter().map(|n| num(*n)).collect::<Vec<_>>() }),
        TickResult::Missing { n } => json!({ "kind": "missing", "n": num(*n) }),
    }
}

fn source(s: LangSource) -> &'static str {
    match s {
        LangSource::Flag => "flag",
        LangSource::Env => "env",
        LangSource::Readers => "readers",
        LangSource::Content => "content",
        LangSource::System => "system",
        LangSource::Default => "default",
    }
}

fn run(c: &Copies, f: &str, input: &Value) -> Value {
    match f {
        "copy" => json!({ "ja": copy_json(&c.of(Lang::Ja)), "en": copy_json(&c.of(Lang::En)) }),
        "nfkc" => {
            let n = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc();
            let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
            let mut count = 0;
            for c in (0..=0x10FFFF).filter_map(char::from_u32) {
                let s = c.to_string();
                let out = n.normalize(&s);
                if out != s {
                    ctx.update(format!("{}:{out}\n", c as u32).as_bytes());
                    count += 1;
                }
            }
            let hex: String = ctx.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
            json!({ "count": count, "sha256": hex })
        }
        "askBuildText" => json!(ask_build_text(
            c,
            s(&input["question"]),
            s(&input["body"]),
            &strings(&input["reactable"]),
            &strings(&input["overflow"]),
            input["threadOnly"] == json!(true),
            lang(&input["lang"]),
            input["explain"] == json!(true)
        )),
        "askResolvedKeep" => keep_json(ask_resolved_keep(c, s(&input["text"]), input["choice"].as_u64().map(|n| n as usize)).as_ref()),
        "askBuildResolvedText" => {
            let f = &input["found"];
            let found = AskFound { answer: s(&f["answer"]).into(), how: s(&f["how"]).into(), who: None, ts: None, choice: None };
            json!(ask_build_resolved_text(c, s(&input["question"]), &found, s(&input["who"]), lang(&input["lang"]), keep_of(&input["keep"]).as_ref()))
        }
        "askBuildVoidText" => json!(ask_build_void_text(c, s(&input["question"]), s(&input["reason"]), lang(&input["lang"]), opt_str(&input["body"]), opt_str(&input["supersededBy"]))),
        "text" => {
            let t = s(input);
            let how = ask_resolved_how(t);
            let mut how_j = json!({ "byReply": how.by_reply });
            if let Some(n) = how.n {
                how_j["n"] = num(n);
            }
            let clear = apply_invalid_notice(c, t, &[], Lang::Ja);
            let apply = apply_invalid_notice(c, t, &["U00000005".to_string()], Lang::En);
            json!({
                "parse": parsed(&ask_parse_message(c, t)),
                "seed": ask_seed_marker(c, t),
                "reject": ask_explain_reject(t),
                "how": how_j,
                "salvage": ask_salvage_unreadable(c, t).map(|(q, b)| json!({ "question": q, "body": b })),
                "invalid": read_invalid_notice(c, t),
                "clear": if clear == t { Value::Null } else { json!(clear) },
                "apply": if apply == t { Value::Null } else { json!(apply) },
                "note": ask_is_explain_note(c, Some(t)),
                "lang": ask_detect_lang(t).map(Lang::as_str),
                "poll": poll_parse_message(c, t).kind(),
            })
        }
        "askIsExplainNote" => json!(ask_is_explain_note(c, Some(s(input)))),
        "askMatchChoice" => match ask_match_choice(s(&input["reply"]), &strings(&input["choices"])) {
            ChoiceMatch::Chosen(i) => json!({ "kind": "chosen", "index": i }),
            ChoiceMatch::None => json!({ "kind": "none" }),
            ChoiceMatch::Ambiguous(ix) => json!({ "kind": "ambiguous", "indexes": ix }),
        },
        "askReplyPicked" => json!(ask_reply_picked(s(&input["reply"]), s(&input["answer"]), input["n"].as_u64().unwrap() as usize)),
        "askLangOfLocale" => json!(ask_lang_of_locale(Some(s(input))).map(Lang::as_str)),
        "askResolveLang" => {
            let env = |k: &str| input["env"].get(k).and_then(Value::as_str);
            let env_lang = env("SLACK_HUB_LANG").or(env("SLACK_TERM_LANG"));
            let sys = [env("LC_ALL"), env("LC_MESSAGES"), env("LANG")].into_iter().flatten().find(|v| !v.is_empty()).or(env("LANG"));
            let readers: Vec<Option<String>> = input.get("readers").and_then(Value::as_array).map(|a| a.iter().map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let content: Vec<String> = input.get("content").map(strings).unwrap_or_default();
            let content: Vec<&str> = content.iter().map(String::as_str).collect();
            match ask_resolve_lang(input.get("flag").and_then(Value::as_str), env_lang, &readers, &content, sys) {
                Some((l, src)) => json!({ "lang": l.as_str(), "source": source(src) }),
                None => Value::Null,
            }
        }
        "askNextPollDelay" => num(ask_next_poll_delay(input[0].as_f64().unwrap(), input[1].as_f64().unwrap())),
        "askFlatten" => json!(ask_flatten(s(input))),
        "pollBuildText" => match poll_build_text(c, s(&input["question"]), s(&input["body"]), &strings(&input["choices"]), input["multi"] == json!(true), s(&input["deadline"]), &strings(&input["invalid"])) {
            Ok(t) => json!(t),
            Err(e) => json!({ "thrown": e }),
        },
        "pollBuildClosedText" => json!(poll_build_closed_text(s(&input["question"]), &tallies_of(&input["tallies"]))),
        "pollFormatTallies" => json!(poll_format_tallies(&tallies_of(input))),
        "pollParseMessage" => poll_parsed(&poll_parse_message(c, s(input))),
        "pollTally" => {
            let reactions: Vec<Reaction> = input["reactions"].as_array().unwrap().iter().map(|r| Reaction { name: s(&r["name"]).into(), users: strings(&r["users"]) }).collect();
            let r = poll_tally(&strings(&input["choices"]), &reactions, &strings(&input["exclude"]), input["multi"] == json!(true));
            json!({ "tallies": tallies_json(&r.tallies), "voters": r.voters, "ambiguous": r.ambiguous })
        }
        "tickText" => tick_json(&tick_text(s(&input["text"]), input["n"].as_f64())),
        "keepLanePrefix" => json!(keep_lane_prefix(s(&input["original"]), s(&input["next"]), opt_str(&input["lanePrefix"]))),
        other => panic!("no such record kind: {other}"),
    }
}

#[test]
fn as_bun_gives_them() {
    let doc: Value = serde_json::from_str(include_str!("../../../tests/parity/ask-model.json")).expect("ask-model.json");
    let c = package_copies();
    let mut wrong = Vec::new();
    let records = doc["records"].as_array().expect("records");
    for r in records {
        let f = s(&r["fn"]);
        let got = run(&c, f, &r["input"]);
        if got != r["output"] {
            wrong.push(format!("{f} {}\n  bun:  {}\n  rust: {got}", r["input"], r["output"]));
        }
    }
    assert!(records.len() > 1000);
    assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), records.len(), wrong.iter().take(15).cloned().collect::<Vec<_>>().join("\n"));
}

#[test]
fn packs_read_as_the_typescript_reads_them() {
    let dir = std::env::temp_dir().join(format!("slack-ask-model-test-{}", std::process::id()));
    let over = dir.join("over");
    std::fs::create_dir_all(&over).unwrap();
    let pkg = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("locales");
    let at = || Packs::at(Some(pkg.clone()), Some(over.clone()));
    // A placeholder on Object.prototype is filled with what bun's String() gives.
    std::fs::write(over.join("en.json"), r##"{"lang":"en","ask":{"howReply":"{toString}","howReplyN":"#{n} {valueOf}"}}"##).unwrap();
    let c = Copies::read(&at()).unwrap();
    assert_eq!(c.of(Lang::En).how_reply, "function toString() { [native code] }");
    assert_eq!(c.of(Lang::En).how_reply_n(3), "#3 function valueOf() { [native code] }");
    std::fs::write(over.join("en.json"), r#"{"lang":"en","ask":{"howReply":5}}"#).unwrap();
    assert_eq!(Copies::read(&at()).err().as_deref(), Some("language pack en: ask.howReply is not a string"));
    // `null` is missing (`??`): English's word, or for English itself an error.
    std::fs::write(over.join("en.json"), r#"{"lang":"en","ask":{"howReply":null}}"#).unwrap();
    assert!(Copies::read(&at()).is_err());
    std::fs::remove_file(over.join("en.json")).unwrap();
    std::fs::write(over.join("ja.json"), r#"{"lang":"ja","ask":{"howReply":null,"overflowNote":"{x} kept"}}"#).unwrap();
    let c = Copies::read(&at()).unwrap();
    assert_eq!((c.of(Lang::Ja).how_reply.as_str(), c.of(Lang::Ja).overflow_note.as_str()), ("reply", "{x} kept"));
    // An edited pack is read again; the legacy lines stay as first read.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(over.join("ja.json"), r#"{"lang":"ja","ask":{"overflowNote":"changed"}}"#).unwrap();
    assert_eq!(c.of(Lang::Ja).overflow_note, "changed");
    // A missing template is an error only where it is filled.
    let none = Packs::at(Some(dir.join("none")), None);
    assert_eq!(Copies::read(&none).err().as_deref(), Some("language pack ja: no ask.instructionReactionThread"));
    // Without the package, the packs built in are the package's.
    let c = Copies::read(&Packs::at(None, None)).unwrap();
    assert_eq!(*c.of(Lang::En), *package_copies().of(Lang::En));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nfkc_leaves_what_bun_does_not_assign() {
    // U+0378 is unassigned: it stays, and the runs on each side are normalized.
    assert_eq!(nfkc("ｱ\u{378}７"), "ア\u{378}7");
    assert_eq!(nfkc("e\u{378}\u{301}"), "e\u{378}\u{301}");
    assert!(ask_reply_picked("yes", "yes", 5000));
    assert!(!ask_reply_picked("1", "yes", 5000));
    assert!(ask_reply_picked("1. 2", "1. 2", 3) == ask_reply_picked("1. 2", "1. 2", 3000));
}

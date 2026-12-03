//! ts/tick.ts: `slack tick` turns a "⬜ <n>." item of a posted checklist into
//! "✅ <n>." and changes nothing else (`tick_text`); an edit keeps the lane
//! tag the message was posted with (`keep_lane_prefix`). Pure functions.

use crate::jsre::{self, Re};
use crate::js;

/// TickResult. Item numbers are JavaScript numbers (`Number("…")` of the
/// digits, and the `n` yargs gives).
#[derive(Clone, Debug, PartialEq)]
pub enum TickResult {
    Ticked { text: String, n: f64 },
    Already { n: f64 },
    None,
    Ambiguous { open: Vec<f64> },
    Missing { n: f64 },
}

const BOX: &str = r"(⬜️?|:white_large_square:)(\s*)(\d+)\.";
const DONE: &str = r"(✅|:white_check_mark:)\s*(\d+)\.";

fn re(source: &str) -> Re {
    Re::new(source, "g").expect("a regex of ts/tick.ts")
}

/// The item numbers group `g` of every match holds.
fn numbers(source: &str, text: &str, g: usize) -> Vec<f64> {
    let u = jsre::utf16(text);
    re(source).all(&u).iter().map(|m| js::string_to_number(&m.text(&u, g).unwrap_or_default())).collect()
}

/// tickText: tick item `n`, or without `n` the one open item there is.
pub fn tick_text(text: &str, n: Option<f64>) -> TickResult {
    let open = numbers(BOX, text, 3);
    let done = numbers(DONE, text, 2);
    let n = match n {
        Some(n) => n,
        None => {
            if open.is_empty() {
                return match done.first() {
                    Some(&d) => TickResult::Already { n: d },
                    None => TickResult::None,
                };
            }
            if open.len() > 1 {
                return TickResult::Ambiguous { open };
            }
            open[0]
        }
    };
    if !open.contains(&n) {
        return if done.contains(&n) { TickResult::Already { n } } else { TickResult::Missing { n } };
    }
    let mut hit = false;
    let out = re(BOX).replace_all(text, |m, u| {
        let all = m.text(u, 0).unwrap_or_default();
        let num = m.text(u, 3).unwrap_or_default();
        if hit || js::string_to_number(&num) != n {
            return all;
        }
        hit = true;
        let mark = if m.text(u, 1).unwrap_or_default().starts_with(':') { ":white_check_mark:" } else { "✅" };
        format!("{mark}{}{num}.", m.text(u, 2).unwrap_or_default())
    });
    TickResult::Ticked { text: out, n }
}

/// keepLanePrefix: `next` with the lane tag (`[lane] ` or `[lane@host] `)
/// the original starts with, when `lane_prefix` (the scope's prefix) names
/// that lane.
pub fn keep_lane_prefix(original: &str, next: &str, lane_prefix: Option<&str>) -> String {
    let lp = lane_prefix.map(js::trim).unwrap_or("");
    let u = jsre::utf16(lp);
    let Some(m) = Re::new(r"^\[([^\]@\s]+)\]$", "").expect("a regex of ts/tick.ts").exec(&u, 0) else { return next.to_string() };
    let lane = m.text(&u, 1).unwrap_or_default();
    let mut escaped = String::new();
    for c in lane.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    let Ok(tag) = Re::new(&format!(r"^\[{escaped}(?:@[a-z0-9-]{{1,16}})?\][ \t]*"), "") else { return next.to_string() };
    let ou = jsre::utf16(original);
    let Some(had) = tag.exec(&ou, 0) else { return next.to_string() };
    let nu = jsre::utf16(next);
    let rest = match tag.exec(&nu, 0) {
        Some(m) => String::from_utf16_lossy(&nu[m.end..]),
        None => next.to_string(),
    };
    format!("{}{rest}", had.text(&ou, 0).unwrap_or_default())
}

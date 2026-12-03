#!/usr/bin/env bun
// Writes rs/src/postat_zones.rs: how `schedule send`'s confirm gate names the
// local time zone. ts/cli.ts fmtPostAt formats the post time with
// `Intl.DateTimeFormat("sv-SE", { …, timeZoneName: "short" })`, in the local
// zone (`2026-08-10 18:00:00 GMT+9`); ICU's short name is the GMT offset
// (`GMT+5:30`, `GMT−4`: the TypeScript turns U+2212 into `-`, and so does this
// table), except in zones whose metazone has a Swedish abbreviation (`CET`,
// `CEST`) and in UTC. For every zone bun can name as the local one
// (rs/src/tznames.rs), weekly instants over FROM..TO are formatted: a zone
// whose names are always the offset's is listed as such, a zone with names of
// its own lists them by offset, and a zone where one offset has two names is
// left out (the binary hands it back). The binary works out the offset with
// its own tz database (jiff), which `cargo test` checks against the stamps
// recorded here.
//
//   bun rs/postat.gen.mjs            rewrite this platform's table (below)
//   bun rs/postat.gen.mjs --check    fail if this bun says otherwise
//
// bun on macOS answers from Apple's ICU, whose zones and names are not all
// bun's own ICU's, so each platform has its table: on macOS this reads
// rs/src/tznames_macos.rs and writes and checks rs/src/postat_zones_macos.rs,
// everywhere else rs/src/tznames.rs and rs/src/postat_zones.rs (run
// rs/tz.gen.mjs first). The binary takes the one for the platform it is built
// for; `cargo test` checks both against jiff. Recording the macOS one takes a
// Mac: .github/workflows/bun-tables.yml runs this there.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const MACOS = process.platform === "darwin";
const FILE = `rs/src/${MACOS ? "postat_zones_macos.rs" : "postat_zones.rs"}`;
const TARGET = path.join(HERE, "..", FILE);
const NAMES = path.join(HERE, "src", MACOS ? "tznames_macos.rs" : "tznames.rs");
const check = process.argv.includes("--check");

if (!process.versions.bun) {
  console.error("rs/postat.gen.mjs records bun's time zone names: run it with bun, not node");
  process.exit(2);
}

const FROM = Date.UTC(2000, 0, 1);
const TO = Date.UTC(2041, 0, 1);
const WEEK = 7 * 24 * 3600 * 1000;
// Winter and summer in both hemispheres, and either side of a DST change.
const SAMPLES = [Date.UTC(2026, 0, 15, 12, 0, 7), Date.UTC(2026, 6, 15, 12, 0, 59), Date.UTC(2026, 2, 29, 0, 30), Date.UTC(2031, 9, 26, 1, 30)];

const zones = [...new Set([...fs.readFileSync(NAMES, "utf8").matchAll(/^ {4}\("[^"]*", "([^"]*)"\),$/gm)].map((m) => m[1]))].sort();

const sv = (tz) => new Intl.DateTimeFormat("sv-SE", {
  year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit",
  hour12: false, timeZoneName: "short", timeZone: tz,
});
const off = (tz) => new Intl.DateTimeFormat("en-US", { timeZone: tz, timeZoneName: "longOffset" });

/** The offset in seconds east of UTC, from `GMT`, `GMT+09:00`, `GMT-03:30`. */
function offsetOf(fmt, t) {
  const v = fmt.formatToParts(t).find((p) => p.type === "timeZoneName").value;
  const m = v.match(/^GMT(?:([+-])(\d\d):(\d\d)(?::(\d\d))?)?$/);
  if (!m) throw new Error(`unexpected offset ${v}`);
  const s = m[1] ? Number(m[2]) * 3600 + Number(m[3]) * 60 + Number(m[4] ?? 0) : 0;
  return m[1] === "-" ? -s : s;
}

/** The name ICU gives an offset with no abbreviation of its own. */
function gmt(s) {
  if (s === 0) return "GMT";
  if (s % 60 !== 0) return undefined;
  const a = Math.abs(s);
  const h = Math.floor(a / 3600);
  const m = (a % 3600) / 60;
  return `GMT${s < 0 ? "-" : "+"}${h}${m ? `:${String(m).padStart(2, "0")}` : ""}`;
}

const nameOf = (fmt, t) => fmt.formatToParts(t).find((p) => p.type === "timeZoneName").value.replace(/−/g, "-");

const formula = [];
const named = [];
const mixed = [];
for (const z of zones) {
  const f = sv(z);
  const o = off(z);
  const byOffset = new Map();
  let conflict = false;
  let ownNames = false;
  for (let t = FROM; t < TO; t += WEEK) {
    for (const u of [t, t + 3.5 * 24 * 3600 * 1000]) {
      const s = offsetOf(o, u);
      const n = nameOf(f, u);
      if (n !== gmt(s)) ownNames = true;
      const had = byOffset.get(s);
      if (had !== undefined && had !== n) conflict = true;
      byOffset.set(s, n);
    }
  }
  if (conflict) mixed.push(z);
  else if (!ownNames) formula.push(z);
  else named.push([z, [...byOffset].sort((a, b) => a[0] - b[0])]);
}

const stamp = (z, t) => sv(z).format(new Date(t)).replace(/−/g, "-");
const stamps = [...formula, ...named.map((n) => n[0])].sort().map((z) => [z, SAMPLES.map((t) => stamp(z, t))]);

const out = `//! Written by rs/postat.gen.mjs from bun${MACOS ? " on macOS" : ""} (ICU ${process.versions.icu}); do not edit.
//! \`bun rs/postat.gen.mjs\` writes it again, \`--check\` fails when the bun at
//! hand says otherwise. rs/src/schedule.rs answers from it.

/// The instants the names were read over, in ms since the epoch: [FROM, TO).
pub const FROM_MS: i64 = ${FROM};
pub const TO_MS: i64 = ${TO};

/// Zones whose short name is always their offset's: \`GMT\`, \`GMT+9\`,
/// \`GMT-3:30\`. Sorted.
#[rustfmt::skip]
pub static FORMULA: [&str; ${formula.length}] = [
${formula.map((z) => `    "${z}",`).join("\n")}
];

/// Zones with names of their own, by offset (seconds east of UTC). Sorted.
#[rustfmt::skip]
pub static NAMED: [(&str, &[(i32, &str)]); ${named.length}] = [
${named.map(([z, m]) => `    ("${z}", &[${m.map(([s, n]) => `(${s}, "${n}")`).join(", ")}]),`).join("\n")}
];

/// The instants of the stamps below, in ms since the epoch.
#[cfg(test)]
pub static SAMPLES: [i64; ${SAMPLES.length}] = [${SAMPLES.join(", ")}];

/// What bun prints for each zone at SAMPLES (U+2212 as \`-\`).
#[cfg(test)]
#[rustfmt::skip]
pub static STAMPS: [(&str, [&str; ${SAMPLES.length}]); ${stamps.length}] = [
${stamps.map(([z, s]) => `    ("${z}", [${s.map((x) => JSON.stringify(x)).join(", ")}]),`).join("\n")}
];
`;

if (check) {
  if (fs.readFileSync(TARGET, "utf8") !== out) {
    console.error(`${FILE} is not what this bun says: run bun rs/postat.gen.mjs and look at the diff`);
    process.exit(1);
  }
  console.log(`${FILE}: ${formula.length} zones by offset, ${named.length} named, as this bun says`);
  process.exit(0);
}
fs.writeFileSync(TARGET, out);
console.log(`wrote ${FILE}: ${formula.length} zones by offset, ${named.length} named, ${mixed.length} left out (${mixed.join(", ")})`);

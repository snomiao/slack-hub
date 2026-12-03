#!/usr/bin/env bun
// Writes rs/src/quiet_zones.rs: the time zone names bun's Intl accepts as an
// explicit `timeZone` (ts/quietHours.ts: SLACK_QUIET_TZ, or a DM recipient's
// Slack `tz`), and the en-GB clock the confirm gate prints in each at a few
// instants. ICU matches a name without regard to ASCII case (`asia/tokyo`),
// knows the tz database's links (`US/Pacific`, `Navajo`) and refuses some
// names the database has (`Factory`, `posixrules`); a name it refuses makes
// the TypeScript print no clock line at all. So the binary decides from this
// table, keyed by the lowercased name, and computes the time with its own
// copy of the tz database (jiff), which `cargo test` checks against the
// stamps recorded here.
//
//   bun rs/quiet.gen.mjs            rewrite this platform's table (below)
//   bun rs/quiet.gen.mjs --check    fail if this bun says otherwise for any row
//
// The names tried are bun's own list (`Intl.supportedValuesOf("timeZone")`),
// every name in the tz database the binary carries (jiff-tzdb's tzname.rs,
// from cargo's registry: run `cargo build` or `cargo fetch` first), links
// included, and every zone file under /usr/share/zoneinfo. UTC offsets
// (`+09:00`, `-0500`) are accepted by a pattern in rs/src/quiet.rs, not
// listed here.
//
// bun on macOS answers from Apple's ICU, which refuses names bun's own ICU
// takes (`CST6CDT`), so each platform has its table: on macOS this writes and
// checks rs/src/quiet_zones_macos.rs, everywhere else rs/src/quiet_zones.rs.
// The binary takes the one for the platform it is built for; `cargo test`
// checks both against jiff. Recording the macOS one takes a Mac:
// .github/workflows/bun-tables.yml runs this there.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const MACOS = process.platform === "darwin";
const FILE = `rs/src/${MACOS ? "quiet_zones_macos.rs" : "quiet_zones.rs"}`;
const TARGET = path.join(HERE, "..", FILE);
const check = process.argv.includes("--check");

if (!process.versions.bun) {
  console.error("rs/quiet.gen.mjs records bun's time zone names: run it with bun, not node");
  process.exit(2);
}

// Winter and summer in both hemispheres, and either side of a DST change.
const SAMPLES = [Date.UTC(2026, 0, 15, 12, 0), Date.UTC(2026, 6, 15, 12, 0), Date.UTC(2026, 2, 29, 0, 30), Date.UTC(2026, 9, 25, 1, 30)];

const fmt = (tz) => new Intl.DateTimeFormat("en-GB", {
  timeZone: tz, hour12: false, weekday: "short", year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit",
});

/** bun's canonical name for `name`, or undefined when Intl refuses it. */
function accepted(name) {
  try {
    return fmt(name).resolvedOptions().timeZone;
  } catch {
    return undefined;
  }
}

function zoneinfoNames() {
  const root = "/usr/share/zoneinfo";
  const out = [];
  const walk = (dir, rel) => {
    let entries;
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const e of entries) {
      const r = rel ? `${rel}/${e.name}` : e.name;
      if (!rel && (e.name === "posix" || e.name === "right")) continue;
      const p = path.join(dir, e.name);
      if (fs.statSync(p).isDirectory()) walk(p, r);
      else if (/^[A-Za-z]/.test(e.name) && !/\.(tab|zi|list)$|^(leapseconds|leap-seconds|SECURITY|tzdata)/.test(e.name)) out.push(r);
    }
  };
  walk(root, "");
  return out;
}

/** The zone names of the jiff-tzdb crate Cargo.lock names. */
function jiffNames() {
  const lock = fs.readFileSync(path.join(HERE, "Cargo.lock"), "utf8");
  const version = /\[\[package\]\]\nname = "jiff-tzdb"\nversion = "([^"]+)"/.exec(lock)?.[1];
  if (!version) throw new Error("rs/Cargo.lock has no jiff-tzdb");
  const registry = path.join(process.env.CARGO_HOME ?? path.join(process.env.HOME ?? "", ".cargo"), "registry", "src");
  for (const index of fs.readdirSync(registry)) {
    const file = path.join(registry, index, `jiff-tzdb-${version}`, "tzname.rs");
    if (fs.existsSync(file)) return [...fs.readFileSync(file, "utf8").matchAll(/\(r"([^"]+)", \d+\.\.\d+\)/g)].map((m) => m[1]);
  }
  throw new Error(`jiff-tzdb ${version} is not in ${registry}: run cargo build first`);
}

let rows;
if (check) {
  const text = fs.readFileSync(TARGET, "utf8");
  rows = [...text.matchAll(/^ {4}\("([^"]*)", "([^"]*)"\),$/gm)].map((m) => [m[1], m[2]]);
} else {
  const names = new Set([...Intl.supportedValuesOf("timeZone"), ...jiffNames(), ...zoneinfoNames()]);
  const byKey = new Map();
  for (const n of names) {
    const canon = accepted(n);
    if (canon !== undefined) byKey.set(n.toLowerCase(), canon);
  }
  rows = [...byKey].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
}

const canons = [...new Set(rows.map((r) => r[1]))].sort();
// (--check has a refused zone's rows to report below, not to print in.)
const stamps = canons.filter((c) => accepted(c) !== undefined).map((c) => [c, SAMPLES.map((t) => fmt(c).format(new Date(t)))]);

if (check) {
  const text = fs.readFileSync(TARGET, "utf8");
  let bad = 0;
  for (const [key, canon] of rows) {
    if (accepted(key) !== canon) {
      console.error(`${key}: bun says ${accepted(key) ?? "(refused)"}, the table ${canon}`);
      bad++;
    }
  }
  for (const [c, s] of stamps) {
    const line = `    ("${c}", [${s.map((x) => JSON.stringify(x)).join(", ")}]),`;
    if (!text.includes(line)) {
      console.error(`${c}: bun prints ${s.join(" | ")}, not what the table holds`);
      bad++;
    }
  }
  if (bad) process.exit(1);
  console.log(`${FILE}: ${rows.length} names, ${canons.length} zones, as this bun says`);
  process.exit(0);
}

const out = `//! Written by rs/quiet.gen.mjs from bun${MACOS ? " on macOS" : ""} (ICU ${process.versions.icu}); do not edit.
//! \`bun rs/quiet.gen.mjs\` writes it again, \`--check\` fails when the bun at
//! hand says otherwise for any row. rs/src/quiet.rs answers from it.

/// The SAMPLES of rs/quiet.gen.mjs, in ms since the epoch.
#[cfg(test)]
pub static SAMPLES: [i64; ${SAMPLES.length}] = [${SAMPLES.join(", ")}];

/// A time zone name, lowercased, that \`Intl.DateTimeFormat\` accepts →
/// \`resolvedOptions().timeZone\`; sorted by name.
#[rustfmt::skip]
pub static ZONES: [(&str, &str); ${rows.length}] = [
${rows.map(([k, c]) => `    ("${k}", "${c}"),`).join("\n")}
];

/// Each zone's en-GB clock at SAMPLES, as bun prints it; sorted by zone.
#[cfg(test)]
#[rustfmt::skip]
pub static STAMPS: [(&str, [&str; ${SAMPLES.length}]); ${stamps.length}] = [
${stamps.map(([c, s]) => `    ("${c}", [${s.map((x) => JSON.stringify(x)).join(", ")}]),`).join("\n")}
];
`;
fs.writeFileSync(TARGET, out);
console.log(`wrote ${FILE}: ${rows.length} names, ${canons.length} zones`);

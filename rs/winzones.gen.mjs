#!/usr/bin/env bun
// Writes rs/src/winzones.rs: ICU's windowsZones resource, the table ICU maps
// the Windows time zone (GetDynamicTimeZoneInformation's key name) and the
// user's home region (GetUserGeoID) to a zone with, when TZ is unset
// (uprv_detectWindowsTimeZone, icu4c/source/common/wintz.cpp). bun on Windows
// carries its own ICU, the one it carries on Linux (bun.exe embeds icudt78l
// as the Linux bun does), so its `Intl.DateTimeFormat().resolvedOptions()
// .timeZone` is that zone, named as rs/src/tznames.rs names it. rs/src/tz.rs
// answers from both.
//
//   bun rs/winzones.gen.mjs                     rewrite the table
//   bun rs/winzones.gen.mjs --check             fail if it is not ICU's
//   bun rs/winzones.gen.mjs --from <file>       read windowsZones.txt from here
//
// The rows come from ICU's source, icu4c/source/data/misc/windowsZones.txt
// at the tag release-<ICU version>, which the data in bun is compiled from;
// the ICU version is the one this bun reports, so run it with the bun the
// other tables are recorded from (.bun-version), on Linux: bun on macOS
// reports Apple's ICU. Each row keeps the first zone of ICU's list, the one
// ICU takes. `cargo test` checks the table is for the ICU of tznames.rs.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const FILE = "rs/src/winzones.rs";
const TARGET = path.join(HERE, "..", FILE);
const check = process.argv.includes("--check");
const fromAt = process.argv.indexOf("--from");
const from = fromAt > 0 ? process.argv[fromAt + 1] : undefined;

if (!process.versions.bun) {
  console.error("rs/winzones.gen.mjs takes ICU's version from bun: run it with bun, not node");
  process.exit(2);
}
if (process.platform === "darwin") {
  console.error("rs/winzones.gen.mjs: bun on macOS uses Apple's ICU; run it on Linux or Windows, where bun brings its own");
  process.exit(2);
}

const ICU = process.versions.icu;
// As rs/src/tznames.rs gives it: the major version (78.3 → 78).
const MAJOR = ICU.replace(/\.\d+$/, "");
const URL = `https://raw.githubusercontent.com/unicode-org/icu/release-${ICU}/icu4c/source/data/misc/windowsZones.txt`;

async function source() {
  if (from) return fs.readFileSync(from, "utf8");
  const res = await fetch(URL);
  if (!res.ok) throw new Error(`${URL}: ${res.status} ${res.statusText}`);
  return res.text();
}

/** ICU's resource bundle text, as nested objects: a table is an object, a
 *  string (adjacent quoted pieces joined) a string. */
function parse(text) {
  const body = text.replace(/^\uFEFF/, "").replace(/^\s*\/\/.*$/gm, "");
  const tokens = [...body.matchAll(/"((?:[^"\\]|\\.)*)"|([{}])|([^\s{}"]+)/g)].map((m) =>
    m[1] !== undefined ? { str: m[1] } : m[2] ?? { word: m[3] },
  );
  let i = 0;
  const expect = (t) => {
    if (tokens[i++] !== t) throw new Error(`windowsZones.txt: expected ${t} at token ${i - 1}`);
  };
  const table = () => {
    const out = {};
    while (tokens[i] !== "}" && i < tokens.length) {
      const k = tokens[i++];
      const key = k.str ?? k.word;
      if (key === undefined) throw new Error(`windowsZones.txt: no key at token ${i - 1}`);
      expect("{");
      // A quoted key opens a table of its own; a quoted value does not.
      if (tokens[i]?.str !== undefined && tokens[i + 1] !== "{") {
        let s = "";
        while (tokens[i]?.str !== undefined) s += tokens[i++].str;
        out[key] = s;
      } else {
        out[key] = table();
      }
      expect("}");
    }
    return out;
  };
  return table();
}

function rows(text) {
  const top = parse(text);
  const map = top["windowsZones:table(nofallback)"]?.mapTimezones;
  if (!map) throw new Error("windowsZones.txt: no windowsZones/mapTimezones");
  const out = [];
  for (const [key, regions] of Object.entries(map)) {
    for (const [region, zones] of Object.entries(regions)) out.push([key, region, zones.split(" ")[0]]);
  }
  // The binary searches on (key, region) as Rust orders &str: by bytes, which
  // for these ASCII names is how JavaScript orders strings.
  const cmp = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
  return out.sort((a, b) => cmp(a[0], b[0]) || cmp(a[1], b[1]));
}

const literal = (s) => JSON.stringify(s);
const render = (table) => `//! Written by rs/winzones.gen.mjs from ICU ${MAJOR}'s windowsZones.txt; do not
//! edit. \`bun rs/winzones.gen.mjs\` writes it again, \`--check\` fails when it
//! is not what that ICU says. rs/src/tz.rs answers from it on Windows.

/// The ICU release the rows are from: bun's, on Windows as on Linux. Tests
/// check it is the one rs/src/tznames.rs was recorded with.
#[cfg(test)]
pub const ICU: &str = ${literal(MAJOR)};

/// ICU's windowsZones/mapTimezones: (Windows time zone key, home region or
/// \`001\` for any other, the first zone ICU lists), sorted by key and region.
#[rustfmt::skip]
pub static WINDOWS_ZONES: [(&str, &str, &str); ${table.length}] = [
${table.map(([k, r, z]) => `    (${literal(k)}, ${literal(r)}, ${literal(z)}),`).join("\n")}
];
`;

const table = rows(await source());
const text = render(table);
if (check) {
  const current = fs.existsSync(TARGET) ? fs.readFileSync(TARGET, "utf8") : "";
  if (current !== text) {
    console.error(`${FILE} is not ICU ${ICU}'s windowsZones.txt: write it again with \`bun rs/winzones.gen.mjs\``);
    process.exit(1);
  }
  console.error(`${FILE} is ICU ${ICU}'s windowsZones.txt (${table.length} rows)`);
} else {
  fs.writeFileSync(TARGET, text);
  console.error(`wrote ${FILE} from ICU ${ICU}'s windowsZones.txt (${table.length} rows)`);
}

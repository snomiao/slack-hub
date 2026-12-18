#!/usr/bin/env bun
// Writes rs/src/tznames.rs: for each value of TZ it lists, the name bun gives
// as the local time zone (`Intl.DateTimeFormat().resolvedOptions().timeZone`).
// bun canonicalises it (`Asia/Calcutta` → `Asia/Kolkata`, `US/Pacific` →
// `America/Los_Angeles`, `Etc/UTC` and `GMT` → `UTC`), from its own ICU, so
// the binary cannot take the name from TZ as it stands, nor from the system's
// tz database. `user ls` and `user get` hide a person's zone when it is this
// one; the binary answers from the table (rs/src/tz.rs says what bun makes
// of a TZ the table has no row for).
//
//   bun rs/tz.gen.mjs            rewrite this platform's table (below)
//   bun rs/tz.gen.mjs --check    fail if this bun says otherwise for any row
//
// TZ is read when bun starts (setting process.env.TZ later is not the same:
// `asia/tokyo` is Asia/Tokyo at startup and UTC afterwards), so every name
// costs a bun of its own. The names tried are bun's own list
// (`Intl.supportedValuesOf("timeZone")`) and the links under
// /usr/share/zoneinfo; --check asks again about exactly the rows in the file,
// so it does not depend on the machine's tz database. A name bun does not
// know falls back to the machine's zone: a row is kept only when ICU accepts
// the name as an explicit `timeZone` too and the offsets agree with it, and a
// row that says "UTC" only for the UTC and GMT names (ECMA-402 calls those
// UTC). tests/parity/channels-users.test.ts runs --check.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const MACOS = process.platform === "darwin";
const FILE = `rs/src/${MACOS ? "tznames_macos.rs" : "tznames.rs"}`;
const TARGET = path.join(HERE, "..", FILE);
const check = process.argv.includes("--check");

if (!process.versions.bun) {
  console.error("rs/tz.gen.mjs records bun's time zone names: run it with bun, not node");
  process.exit(2);
}

const UTC_NAMES = /^(Etc\/)?(UTC|UCT|GMT|Universal|Zulu|Greenwich|GMT[+-]?0)$/;
// Instants across the year and across decades, to tell a zone from another.
const SAMPLES = [0, 15552000000, 946684800000, 962409600000, 1700000000000, 1719792000000];

const probe = `
const z = Intl.DateTimeFormat().resolvedOptions().timeZone;
const local = ${JSON.stringify(SAMPLES)}.map((t) => new Date(t).getTimezoneOffset());
console.log(JSON.stringify({ z, local }));
`;

/** What a bun started with TZ=name says. */
async function startup(name) {
  const child = Bun.spawn([process.execPath, "-e", probe], {
    env: { PATH: process.env.PATH ?? "", TZ: name },
    stdout: "pipe",
    stderr: "pipe",
  });
  const out = await new Response(child.stdout).text();
  await child.exited;
  return JSON.parse(out);
}

/** The offsets (minutes, as getTimezoneOffset) of the zone ICU gives this
 *  name explicitly; undefined when ICU does not know the name. */
function explicitOffsets(name) {
  let fmt;
  try {
    fmt = new Intl.DateTimeFormat("en-US", { timeZone: name, timeZoneName: "longOffset" });
  } catch {
    return undefined;
  }
  return SAMPLES.map((t) => {
    const v = fmt.formatToParts(t).find((p) => p.type === "timeZoneName").value; // GMT, GMT+09:00
    const m = v.match(/^GMT(?:([+-])(\d\d):(\d\d)(?::(\d\d))?)?$/);
    if (!m) throw new Error(`unexpected offset ${v} for ${name}`);
    const mins = m[1] ? Number(m[2]) * 60 + Number(m[3]) + Number(m[4] ?? 0) / 60 : 0;
    return m[1] === "+" ? -mins : mins;
  });
}

/** The row for `name`, or undefined when bun's answer cannot be trusted to
 *  be about that name. */
async function row(name) {
  const want = explicitOffsets(name);
  if (!want) return undefined;
  const got = await startup(name);
  if (JSON.stringify(got.local) !== JSON.stringify(want.map((x) => x || 0))) return undefined;
  if (got.z === "UTC" && !UTC_NAMES.test(name)) return undefined;
  return [name, got.z];
}

async function rows(names) {
  const out = [];
  const queue = [...names];
  const work = async () => {
    for (let n = queue.shift(); n !== undefined; n = queue.shift()) {
      const r = await row(n);
      if (r) out.push(r);
    }
  };
  await Promise.all(Array.from({ length: 12 }, work));
  return out.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
}

// tzdata's `backward` links, which many machines no longer install.
const LEGACY = [
  "Africa/Asmera", "Africa/Timbuktu", "America/Argentina/ComodRivadavia", "America/Atka", "America/Buenos_Aires", "America/Catamarca",
  "America/Coral_Harbour", "America/Cordoba", "America/Ensenada", "America/Fort_Wayne", "America/Godthab", "America/Indianapolis",
  "America/Jujuy", "America/Knox_IN", "America/Louisville", "America/Mendoza", "America/Montreal", "America/Nipigon",
  "America/Pangnirtung", "America/Porto_Acre", "America/Rainy_River", "America/Rosario", "America/Santa_Isabel", "America/Shiprock",
  "America/Thunder_Bay", "America/Virgin", "America/Yellowknife", "Antarctica/South_Pole", "Asia/Ashkhabad", "Asia/Calcutta",
  "Asia/Chongqing", "Asia/Chungking", "Asia/Dacca", "Asia/Harbin", "Asia/Istanbul", "Asia/Kashgar",
  "Asia/Katmandu", "Asia/Macao", "Asia/Rangoon", "Asia/Saigon", "Asia/Tel_Aviv", "Asia/Thimbu",
  "Asia/Ujung_Pandang", "Asia/Ulan_Bator", "Atlantic/Faeroe", "Atlantic/Jan_Mayen", "Australia/ACT", "Australia/Canberra",
  "Australia/Currie", "Australia/LHI", "Australia/NSW", "Australia/North", "Australia/Queensland", "Australia/South",
  "Australia/Tasmania", "Australia/Victoria", "Australia/West", "Australia/Yancowinna", "Brazil/Acre", "Brazil/DeNoronha",
  "Brazil/East", "Brazil/West", "Canada/Atlantic", "Canada/Central", "Canada/Eastern", "Canada/Mountain",
  "Canada/Newfoundland", "Canada/Pacific", "Canada/Saskatchewan", "Canada/Yukon", "Chile/Continental", "Chile/EasterIsland",
  "Cuba", "Egypt", "Eire", "Europe/Belfast", "Europe/Kiev", "Europe/Nicosia",
  "Europe/Tiraspol", "Europe/Uzhgorod", "Europe/Zaporozhye", "GB", "GB-Eire", "GMT+0",
  "GMT-0", "GMT0", "Greenwich", "Hongkong", "Iceland", "Iran",
  "Israel", "Jamaica", "Japan", "Kwajalein", "Libya", "Mexico/BajaNorte",
  "Mexico/BajaSur", "Mexico/General", "NZ", "NZ-CHAT", "Navajo", "PRC",
  "Pacific/Enderbury", "Pacific/Johnston", "Pacific/Ponape", "Pacific/Samoa", "Pacific/Truk", "Pacific/Yap",
  "Poland", "Portugal", "ROC", "ROK", "Singapore", "Turkey",
  "UCT", "US/Alaska", "US/Aleutian", "US/Arizona", "US/Central", "US/East-Indiana",
  "US/Eastern", "US/Hawaii", "US/Indiana-Starke", "US/Michigan", "US/Mountain", "US/Pacific",
  "US/Samoa", "Universal", "W-SU", "Zulu", "Etc/Universal", "Etc/Zulu",
  "Etc/UCT", "Etc/Greenwich", "Etc/GMT0", "Etc/GMT+0", "Etc/GMT-0", "CET",
  "CST6CDT", "EET", "EST", "EST5EDT", "HST", "MET",
  "MST", "MST7MDT", "PST8PDT", "WET", "Asia/Kolkata",
];

function systemNames() {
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
      if (["posix", "right", "SystemV"].includes(r) || /\.(tab|zi|list)$/.test(e.name) || e.name.includes(".")) continue;
      if (e.isDirectory()) walk(path.join(dir, e.name), r);
      else if (/^[A-Z]/.test(r)) out.push(r);
    }
  };
  walk(root, "");
  return out;
}

const literal = (s) => JSON.stringify(s);
const render = (table) => `//! Written by rs/tz.gen.mjs from bun${MACOS ? " on macOS" : ""} (ICU ${process.versions.icu.replace(/\.\d+$/, "")}); do not edit.
//! \`bun rs/tz.gen.mjs\` writes it again, \`--check\` fails when the bun at hand
//! says otherwise for any row. rs/src/tz.rs answers from it.

/// TZ as bun reads it at startup → \`Intl.DateTimeFormat().resolvedOptions()
/// .timeZone\`, sorted by TZ.
#[rustfmt::skip]
pub static LOCAL_ZONE: [(&str, &str); ${table.length}] = [
${table.map(([a, b]) => `    (${literal(a)}, ${literal(b)}),`).join("\n")}
];
`;

if (check) {
  const current = fs.existsSync(TARGET) ? fs.readFileSync(TARGET, "utf8") : "";
  const listed = [...current.matchAll(/^ {4}\("([^"]+)", "([^"]+)"\),$/gm)].map((m) => [m[1], m[2]]);
  if (!listed.length) {
    console.error(`${FILE} has no rows: write it with \`bun rs/tz.gen.mjs\``);
    process.exit(1);
  }
  const now = await rows(listed.map(([n]) => n));
  const wrong = listed.filter(([n, z]) => !now.some(([m, y]) => m === n && y === z));
  if (wrong.length) {
    console.error(`bun ${process.versions.bun} (ICU ${process.versions.icu}) does not say what ${FILE} says for: ${wrong.map(([n, z]) => `${n} → ${z}`).join(", ")}. Write the table again with \`bun rs/tz.gen.mjs\`.`);
    process.exit(1);
  }
  console.error(`${FILE} is what bun ${process.versions.bun} says (${listed.length} names)`);
} else {
  const names = [...new Set([...Intl.supportedValuesOf("timeZone"), ...systemNames(), ...LEGACY, "UTC"])];
  const table = await rows(names);
  fs.writeFileSync(TARGET, render(table));
  console.error(`wrote ${FILE} from bun ${process.versions.bun} (ICU ${process.versions.icu}, ${table.length} of ${names.length} names)`);
}

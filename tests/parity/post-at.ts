// `schedule send --at` and `todos --due`: what ts/cli.ts parsePostAt makes
// of each value of a corpus, under bun, in several local zones. parsePostAt
// passes anything but a 10+ digit Unix ts to `new Date(…)`, so this is
// bun's date grammar (V8's, in bun's JavaScriptCore), which rs/src/js_date.rs
// ports. The records are in post-at.json, which `cargo test` compares the
// Rust against (rs/src/schedule.rs); tests/parity/post-at.test.ts checks that
// bun still gives them (PARITY_POST_AT=1 rewrites the file).
//
// TZ is read when bun starts, so each zone is a bun of its own: this file,
// run with TZ set, prints that zone's records.
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const HERE = import.meta.dir;

export const ZONES = ["UTC", "Asia/Tokyo", "America/New_York", "Australia/Lord_Howe", "Asia/Kolkata", "Europe/London"];

export const AT = [
  // ISO 8601 and the Unix ts
  "2026-12-25", "2026-12", "2026", "2026-12-25T10:00", "2026-12-25 10:00", "2026-12-25T10:00:30", "2026-12-25 10:00:30.5",
  "2026-12-25T10:00:00.123456Z", "2026-12-25T10:00Z", "2026-12-25T10:00+09:00", "2026-12-25T10:00-05:00", "2026-12-25T10:00+0900",
  "2026-12-25T10:00+09", "2026-12-25t10:00", "2026-12-25T10", "2026-12-25T24:00", "2026-12-25T24:00:01", "2026-12-25T10:00:00.Z",
  "2026-02-29", "2026-02-30T10:00", "2026-1-5", "+002026-12-25", "-000001-01-01", "-000000-01-01", "+275760-09-13", "+275760-09-14",
  "1798160400", "0000000000", "99999999999999999999", "179816040", "1798160400.5", " 1798160400", "-1798160400",
  // the legacy grammar
  "Dec 25 2026 10:00", "Dec 25 2026", "Dec 25 10:00", "Dec 25 10:00 2026", "December 25, 2026", "December 25, 2026 10:00 PM",
  "Dec 25, 2026 10:00 AM", "Dec 25, 2026 12:00 AM", "Dec 25, 2026 12:30 pm", "Dec 25, 2026 13:00 PM", "Dec 25 2026 10:00 am pm",
  "Thu Dec 25 2026", "Thursday, December 25, 2026 10:00", "Thu, 25 Dec 2026 10:00:00 GMT", "Fri Dec 25 2026 10:00:00 GMT+0900 (Japan Standard Time)",
  "25 Dec 2026", "25 Dec 2026 10:00 +0100", "25-Dec-2026", "25-Dec-26 10:00", "2026 Dec 25", "Dec25 2026", "December25 2026", "Decem 25 2026",
  "Dez 25 2026", "Déc 25 2026", "Dec (x) 25 2026", "(comment) Dec 25 2026", "Dec 25 2026 10:00 (JST)", "Dec 25 2026 10:00 JST",
  "2026/12/25", "2026/12/25 10:00", "2026/12/25 10:00:00.5", "2026/12/25 10:00 PM", "2026/12/25/", "2026/13/1", "2026/12/32", "2026/0/1",
  "12/25/2026", "12/25/2026 10:00", "12/25/2026 10:00 PM", "12/25/26", "12/25", "12/25/2026/", "12-25-2026", "1/2/3", "13/1/2026",
  "0/1/2026", "12/0/2026", "12/32/2026", "12/25/2026 GMT", "12/25/2026 10:00:00 GMT", "2026/12/25 GMT+9",
  "Dec 25 2026 10:00 EST", "Dec 25 2026 10:00 PDT", "Dec 25 2026 10:00 Z", "Dec 25 2026 10:00 UT", "Dec 25 2026 10:00 UTC",
  "Dec 25 2026 10:00 UTC+5", "Dec 25 2026 10:00 GMT+05:30", "Dec 25 2026 10:00 GMT+530", "Dec 25 2026 10:00 GMT-12345",
  "Dec 25 2026 10:00 +09:00", "Dec 25 2026 10:00 +0900", "Dec 25 2026 10:00 -0130", "Dec 25 2026 10:00 +2400", "Dec 25 2026 10:00 +9960",
  "Dec 25 2026 10:00 +5", "Dec 25 2026 10:00 +23", "Dec 25 2026 10:00 +24", "Dec 25 2026 10:00 +123", "Dec 25 2026 10:00 G",
  "Dec 25 2026 10:00 GMTx", "Dec 25 2026 10:00 e", "Dec 25 2026 10", "Dec 25 2026 10:00:61", "Dec 25 2026 10:00:00.5",
  "Dec 25 2026 10::", "Dec 25 2026 10:00.5", "Dec 25 2026 T10:00", "Dec 25 2026 at 10:00", "Dec 25 2026 am",
  "Dec 32 2026", "Feb 30 2026", "Feb 29", "Dec 25 99", "Dec 25 49", "Dec 25 50", "Dec 25 100", "Dec 25 -5", "Jan 1 0 00:00 GMT",
  "Jan 1 10000 GMT", "Sep 13 275760 GMT", "Sep 14 275760 GMT", "Sep 13 275760", "Apr 20 -271821", "Jan 1 1970 00:00 GMT",
  "+0900", "-1", "- Dec 25 2026", "10:00", "1e3", "tomorrow", "soon", "", " ", "now", "2026年12月25日",
  "  Dec 25 2026  ", "Dec\t25\t2026", "Dec\u000b25 2026", "Dec 25 2026", "Dec　25 2026", "Dec 25 2026 10:00　",
  "Monday, 25-Dec-26 10:00:00 GMT", "Dec 25 2026 10:00:00 GMT-0500 (EST)", "Dec 25 2026 10:00 (a (nested) one)", "Dec 25 2026 )",
  "1 2 3 4", "2026 12 25", "25 12 2026", "May 5", "may 5 2026 5:5:5", "Sept 5 2026", "Augustus 5 2026",
  // a local time DST skips, repeats, or keeps
  "2026-03-08T02:30", "2026-11-01T01:30", "2026-03-29T01:30", "2026-10-25T01:30", "2026-10-04T02:15", "2026-04-05T01:45",
  "Mar 8 2026 2:30", "Nov 1 2026 1:30", "1890-07-01T12:00", "1900-01-01T00:00", "1969-12-31T23:59", "2041-06-01T00:00", "9999-12-31T23:59",
];

/** parsePostAt, from ts/cli.ts's source: the code compared is the code that runs. */
function parsePostAt(): (at: string) => number {
  const src = readFileSync(join(HERE, "..", "..", "ts", "cli.ts"), "utf8");
  const at = src.search(/^function parsePostAt\(/m);
  if (at < 0) throw new Error("ts/cli.ts has no parsePostAt");
  const end = src.indexOf("\n}\n", at);
  const body = new Bun.Transpiler({ loader: "ts" }).transformSync(src.slice(at, end + 2));
  return new Function(`${body}\nreturn parsePostAt;`)() as (at: string) => number;
}

export type PostAtRecord = { tz: string; at: string; out: number | null };

/** This bun's records, in the zone it started in. */
function records(): PostAtRecord[] {
  const parse = parsePostAt();
  return AT.map((at) => {
    let out: number | null;
    try {
      out = parse(at);
    } catch {
      out = null;
    }
    return { tz: process.env.TZ ?? "", at, out };
  });
}

/** Every zone's records, a bun for each. */
export function bunGives(): PostAtRecord[] {
  return ZONES.flatMap((tz) => {
    const r = spawnSync(process.execPath, [join(HERE, "post-at.ts")], { encoding: "utf8", env: { PATH: process.env.PATH ?? "", TZ: tz } });
    if (r.status !== 0) throw new Error(`post-at.ts under TZ=${tz}: ${r.stderr}`);
    return JSON.parse(r.stdout) as PostAtRecord[];
  });
}

if (import.meta.main) console.log(JSON.stringify(records()));

// The parity runner: everything the parity suites share.
//
// A command may be served by the Rust binary only once a parity suite shows
// that it behaves exactly like the TypeScript; tests/parity.test.ts explains
// what a case compares. The suites are tests/parity.test.ts (search, news,
// thread, the hand-back, terminals and pipes) and one file per command group
// in tests/parity/*.test.ts, so groups can be ported side by side. Each of
// those imports this module and calls parity() with its cases (and
// handedBack() with the invocations that must still reach the JavaScript).

import { describe, test, expect } from "../harness.ts";
import { isUtf8 } from "node:buffer";
import { spawn, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { startMock, type InlineFixtures } from "../mock.ts";
import { markdownToRichText } from "../slack-markdown.ts";
import { formatJst } from "../../ts/pinlog.ts";
import { terminalOutput } from "../terminal-output.ts";

export type { InlineFixtures };

export const HERE = dirname(fileURLToPath(import.meta.url));
export const ROOT = join(HERE, "..", "..");
export const TS_ENTRY = join(ROOT, "ts", "cli.ts");
export const EXE = process.platform === "win32" ? ".exe" : "";
export const BIN_DIR = process.env.RUSTIFY_BIN_DIR;
export const RUST_BIN = BIN_DIR ? join(BIN_DIR, `slack${EXE}`) : join(ROOT, "rs", "target", "release", `slack${EXE}`);
if (BIN_DIR && !existsSync(RUST_BIN)) {
  throw new Error(`RUSTIFY_BIN_DIR is set, but ${RUST_BIN} does not exist: the binary under test is missing`);
}
export const SELF = process.env.PARITY_SELF === "1";
/** The system the suites run on, as node's process.platform names it. */
export type Os = "linux" | "darwin" | "win32";
export const OS = process.platform as Os;
export const WIN = OS === "win32";
/** Per system: why a case is not run there, or why the binary hands it back there. */
export type ByOs = Partial<Record<Os, string>>;
export const DUMP = process.env.PARITY_DUMP;
export function dump(name: string, outcomes: Record<string, Outcome>): void {
  if (!DUMP) return;
  mkdirSync(DUMP, { recursive: true });
  writeFileSync(join(DUMP, `${name.replace(/[^a-zA-Z0-9]+/g, "_").slice(0, 80)}.json`), JSON.stringify(outcomes, null, 2));
}
export const ENABLED = SELF || existsSync(RUST_BIN);

// Bun keeps a transpiler cache in HOME; keep it out of the HOME under test.
export const BUN_CACHE = join(tmpdir(), "slack-parity-bun-cache");

// ─────────────────────────────── runner ───────────────────────────────

export type Env = Record<string, string | null>;
export type Setup = {
  /** Files to create, relative to HOME. The command runs in HOME/work. */
  files?: Record<string, string>;
  /** Modes to give some of those files (or directories) once written, e.g.
   *  `{ ".config/slack-cli/profiles.json": 0o644 }`. */
  modes?: Record<string, number>;
  /** How long before the run (ms) some of those files were last modified
   *  (H9): `inbox nudge` measures waiting from an inbox file's mtime, and a
   *  lock file older than 10 s is a crashed writer's. Set when the files are
   *  written, so every run sees the same ages. */
  ages?: Record<string, number>;
  /** Added to the base environment; null removes a variable. */
  env?: Env;
  /** The mock's fixtures (default: DEPLOY); "recorded": tests/fixtures/mock/.
   *  `{mock}` in an answer is the mock's own URL (a download URL, say). */
  fixtures?: InlineFixtures | "recorded";
  /** Written to the command's stdin, which is then closed. Without it stdin
   *  is /dev/null (not a terminal, and at its end at once). */
  stdin?: string;
  /** The mock remembers what chat.update stored and answers later reads
   *  of that message with it (H10), as a read-back check needs. */
  rememberEdits?: boolean;
  /** Files a case makes itself, after `files`: binary ones (a browser's
   *  SQLite cookie database, LevelDB tables), built the same for each run.
   *  Called with the run's HOME. */
  build?: (home: string) => void;
  /** SQLite files to make before the run, relative to HOME: each the
   *  database the SQL given makes, run by bun:sqlite (H9: a seeded
   *  sent.sqlite). `{home}` and `{base}` stand for the run's paths here too. */
  sqlite?: Record<string, string>;
  /** A command that leaves work running on its own once it exits
   *  (`--async` starts a detached worker that runs the command): the outcome
   *  is read once this holds for the run's HOME (polled, for up to 30 s),
   *  with the mock still answering. */
  settle?: (home: string) => boolean;
  /** The TypeScript exits with requests it started still in flight
   *  (cmdSend starts its lookups together, then a refused URL throws before
   *  it waits for them): whether the last of them reached the mock is a
   *  race, so one outcome's requests need only be a prefix of the other's. */
  racyTail?: boolean;
  /** A command that never exits (`ask --pending --push --watch`) is ended
   *  with SIGTERM this many ms after it starts: what it printed and did by
   *  then is the outcome (its `signal` is "SIGTERM"). Long enough for its
   *  first pass, which then cannot depend on the clock. */
  killAfter?: number;
  /** Values that differ from run to run by design (`relay init`'s random
   *  RELAY_TOKEN, a directory mkdtemp named): each match becomes
   *  `<masked N>` in stdout, stderr, the files and their names, N numbering
   *  the run's distinct matches in order of appearance, so the outcome still
   *  shows where one value recurs. */
  mask?: RegExp[];
  /** Ends a long-running command (`stream`, `tail`, `agent run`): `signal`
   *  is sent `after` ms (default 0) from when `when` first appears in its
   *  stdout or stderr (without `when`: from its start). The command's own
   *  handling of the signal is what is compared (its exit code, what it
   *  prints and leaves behind). */
  stop?: { signal: "SIGINT" | "SIGTERM" | "SIGHUP"; when?: string; after?: number };
  /** Offsets in seconds: a Slack ts (`\d{10}.\d{6}`) that is the clock
   *  during the run less one of these becomes `<now>` / `<now-N>` (H6):
   *  `stream` and `tail` derive cursors and `oldest` from `Date.now()`, in
   *  their requests, output and state files. The first offset that fits wins. */
  nowTs?: number[];
  /** Not run on these systems, with why: a POSIX shell or tool in the
   *  case, a signal Windows has no way to send. Every other system runs it. */
  skip?: ByOs;
  /** Handed back to the JavaScript on these systems, with why: there the
   *  case shows that the binary reaches ts/cli.ts with the arguments as
   *  typed (as handedBack() does), and has sent no write before it. */
  handback?: ByOs;
};
export type Case = Setup & {
  name: string;
  /** `{home}`, `{base}` and `{mock}` stand for the run's own paths and mock
   *  URL here too, as in `files` and `env` (`relay health --url {mock}`). */
  args: string[];
  /** On a terminal (onATerminal): what is typed, in order. Each `[after,
   *  keys]` sends `keys` once `after` has appeared in the output since the
   *  previous one was sent (a prompt, say), so an answer never arrives before
   *  its question. */
  typed?: [after: string, keys: string][];
  /** Checked on the TypeScript's outcome, so a case cannot silently stop
   *  exercising what its name says. */
  check?: (o: Outcome) => void;
};
export type Req = { http: string; method: string; params: Record<string, string>; body: string; auth: string | null; cookie: string | null; contentType: string | null };
/** A WebSocket or SSE connection the mock took (tests/mock.ts sockets): its
 *  path, query, the headers that carry meaning, and the text frames sent. */
export type Sock = { kind: string; method: string; params: Record<string, string>; protocol: string | null; auth: string | null; accept: string | null; cookie: string | null; received: string[] };
/** `modes`: the permission bits of every file and directory under HOME, in
 *  octal (profiles.json and the .env files the CLI writes are 0600).
 *  `sockets`: the long-lived connections, apart from `requests` (their place
 *  among the Web API calls is a matter of timing). */
export type Outcome = { exit: number | null; signal: string | null; stdout: string; stderr: string; requests: Req[]; sockets: Sock[]; files: Record<string, string>; modes: Record<string, string> };

export const HOUR = 60 * 60 * 1000;

export function snapshot(dir: string, t0: number, t1: number, clean: (s: string) => string, pid?: number, mask: (s: string) => string = (s) => s): Record<string, string> {
  const out: Record<string, string> = {};
  const walk = (d: string): void => {
    for (const name of readdirSync(d).sort()) {
      const p = join(d, name);
      const rel = mask(outboxName(perRunName(relative(dir, p).split(sep).join("/"), pid), t0, t1, pid));
      if (statSync(p).isDirectory()) { out[`${rel}/`] = ""; walk(p); continue; }
      const bytes = readFileSync(p);
      // A file that is not UTF-8 (a downloaded image) as its bytes in base64:
      // decoding it would let two different files compare equal.
      let text = isSqlite(bytes) ? sqliteDump(p, t0, t1, clean, pid)
        : isUtf8(bytes) ? clean(bytes.toString("utf8")) : `base64:${bytes.toString("base64")}`;
      if (name === "cache.json") {
        text = text.replace(/"expires": (\d+)/g, (m, n: string) => {
          const v = Number(n);
          return v >= t0 + HOUR && v <= t1 + HOUR ? `"expires": "<now + 1h>"` : m;
        });
      }
      out[rel] = text;
    }
  };
  walk(dir);
  return out;
}

/** The permission bits of everything under `dir`, keyed as snapshot() keys it. */
export function modesOf(dir: string, pid?: number, t0 = 0, t1 = -1, mask: (s: string) => string = (s) => s): Record<string, string> {
  const out: Record<string, string> = {};
  const walk = (d: string): void => {
    for (const name of readdirSync(d).sort()) {
      const p = join(d, name);
      const rel = mask(outboxName(perRunName(relative(dir, p).split(sep).join("/"), pid), t0, t1, pid));
      const st = statSync(p);
      out[st.isDirectory() ? `${rel}/` : rel] = (st.mode & 0o7777).toString(8);
      if (st.isDirectory()) walk(p);
    }
  };
  walk(dir);
  return out;
}

/** The quiet-hours line of a confirm gate (ts/quietHours.ts) with its time
 *  as `<now>` (H3): `🕐 Thu, 03/12/2026, 10:48 (Asia/Tokyo, …` has minute
 *  resolution, so two runs can straddle a minute. Replaced only when the
 *  stamp is the en-GB time, in the zone the line names, of a minute this run
 *  was alive in, so a wrong zone or format still differs. Whether it is
 *  quiet hours is not normalised: a case pins that with SLACK_QUIET_START and
 *  SLACK_QUIET_END (0 and 24: always; equal: never), or suppresses the line
 *  with an invalid SLACK_QUIET_TZ. */
export function clock(text: string, t0: number, t1: number): string {
  return text.replace(/🕐 (\w{3}, \d{2}\/\d{2}\/\d{4}, \d{2}:\d{2}) \(([^,()]+), /gu, (m, stamp: string, tz: string) => {
    let fmt: Intl.DateTimeFormat;
    try {
      fmt = new Intl.DateTimeFormat("en-GB", { timeZone: tz, hour12: false, weekday: "short", year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" });
    } catch {
      return m;
    }
    for (let t = Math.floor(t0 / 60_000) * 60_000; t <= t1; t += 60_000) {
      if (fmt.format(new Date(t)) === stamp) return `🕐 <now> (${tz}, `;
    }
    return m;
  });
}

const isSqlite = (b: Buffer): boolean => b.subarray(0, 16).toString("latin1") === "SQLite format 3\0";

/** A SQLite file (sent.sqlite) as what it holds (H2): its mode, its schema
 *  and every table's rows, read with bun:sqlite. Its bytes are not compared:
 *  they carry the SQLite library's version, which is bun's in one run and the
 *  binary's own in the other. Per run: a `pid` column holding the run's pid
 *  is `<pid>`, an `*_at` column holding a time within the run is `<now>`,
 *  text is cleaned as everything else is. */
export function sqliteDump(path: string, t0: number, t1: number, clean: (s: string) => string, pid?: number): string {
  // Required here, not imported: bun:sqlite does not resolve under node.
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const { Database } = require("bun:sqlite") as typeof import("bun:sqlite");
  const db = new Database(path, { readonly: true });
  // Each statement finalized before close(): one left open keeps the file
  // open, and Windows cannot remove an open file.
  const all = (sql: string): unknown[] => {
    const statement = db.prepare(sql);
    try {
      return statement.all();
    } finally {
      statement.finalize();
    }
  };
  try {
    const schema = all("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name") as { type: string; name: string; sql: string | null }[];
    const value = (col: string, v: unknown): unknown => {
      if (typeof v === "string") return clean(v);
      if (typeof v === "number" && col === "pid" && v === pid) return "<pid>";
      if (typeof v === "number" && col.endsWith("_at") && v >= t0 && v <= t1) return "<now>";
      if (v instanceof Uint8Array) return { blob: Buffer.from(v).toString("base64") };
      return v;
    };
    const tables: Record<string, unknown[]> = {};
    for (const t of schema.filter((r) => r.type === "table")) {
      tables[t.name] = (all(`SELECT * FROM "${t.name.replaceAll('"', '""')}" ORDER BY rowid`) as Record<string, unknown>[])
        .map((row) => Object.fromEntries(Object.entries(row).map(([k, v]) => [k, value(k, v)])));
    }
    const mode = process.platform === "win32" ? undefined : (statSync(path).mode & 0o777).toString(8);
    return JSON.stringify({ sqlite: { mode, schema, tables } }, null, 2);
  } finally {
    db.close();
  }
}

/** A file name with the run's pid in it (atomicWrite's `.tmp-<pid>-<ms>`,
 *  `outbox add`'s `…-<pid>.yml`), the same for every run. */
export function perRunName(name: string, pid: number | undefined): string {
  if (pid === undefined) return name;
  return name.replace(new RegExp(`\\.tmp-${pid}-\\d+`, "g"), ".tmp-<pid>-<ms>").replace(new RegExp(`(?<!\\d)${pid}(?!\\d)`, "g"), "<pid>");
}

/** `outbox add`'s file name, `<new Date().toISOString() with : and . as ->-<pid>.yml`
 *  (ts/inbox.ts addOutbox), as `<now>-<pid>.yml` when the time is one the run
 *  was alive in and the pid the run's own (already `<pid>` in a file name):
 *  in the file names under HOME and wherever a path to one is printed. */
export function outboxName(text: string, t0: number, t1: number, pid: number | undefined): string {
  return text.replace(/\b(\d{4}-\d{2}-\d{2}T\d{2})-(\d{2})-(\d{2})-(\d{3})Z-(\d+|<pid>)\.yml\b/g, (m, dh: string, mi: string, s: string, ms: string, p: string) => {
    const t = Date.parse(`${dh}:${mi}:${s}.${ms}Z`);
    return t >= t0 && t <= t1 && (p === "<pid>" || Number(p) === pid) ? "<now>-<pid>.yml" : m;
  });
}

/** What else differs between two runs of one case, in a request body (H1):
 *  the process id in a message's attribution metadata (`"pid":N`), random
 *  UUIDs (drafts' `client_msg_id`), and "now" as a Slack ts (drafts'
 *  `client_last_updated_ts`), each replaced only where it is this run's own.
 *  The pid is the child's: under a terminal (onTerminal) that is python's,
 *  so write cases do not run there. */
export function perRunBody(body: string, pid: number | undefined, t0: number, t1: number): string {
  let s = body;
  if (pid !== undefined) s = s.replace(new RegExp(`"pid":${pid}(?=[,}])`, "g"), `"pid":"<pid>"`);
  s = s.replace(/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}/g, "<uuid>");
  return s.replace(/(client_last_updated_ts=)(\d{10}\.\d{6})/g, (m, k: string, v: string) => {
    const ms = Number(v) * 1000;
    return ms >= t0 - 1000 && ms <= t1 + 1000 ? `${k}<now>` : m;
  });
}

export function writeFiles(home: string, files: Record<string, string> | undefined, subst: (s: string) => string, modes: Record<string, number> = {}, ages: Record<string, number> = {}, sqlite: Record<string, string> = {}): void {
  for (const [rel, content] of Object.entries(files ?? {})) {
    const p = join(home, rel);
    if (rel.endsWith("/")) { mkdirSync(p, { recursive: true }); continue; }
    mkdirSync(dirname(p), { recursive: true });
    writeFileSync(p, subst(content));
  }
  for (const [rel, sql] of Object.entries(sqlite)) {
    const p = join(home, rel);
    mkdirSync(dirname(p), { recursive: true });
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    const { Database } = require("bun:sqlite") as typeof import("bun:sqlite");
    const db = new Database(p, { create: true });
    try {
      db.exec(subst(sql));
    } finally {
      db.close();
    }
  }
  for (const [rel, mode] of Object.entries(modes)) chmodSync(join(home, rel), mode);
  for (const [rel, age] of Object.entries(ages)) {
    const t = new Date(Date.now() - age);
    utimesSync(join(home, rel), t, t);
  }
}

/** `new Date().toISOString()` of a moment the run was alive in (an alias's
 *  `added`, an inbox entry's `nudged_at`) is `<now>`, so that two runs
 *  compare; any other time stays as it is. */
export function isoNow(text: string, t0: number, t1: number): string {
  return text.replace(/\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z\b/g, (m) => {
    const t = Date.parse(m);
    return t >= t0 && t <= t1 ? "<now>" : m;
  });
}

/** A Slack ts made from the clock during the run (H6): `t0`..`t1` less one
 *  of `offsets` seconds (`Case.nowTs`), give or take a millisecond. */
export function nowTs(text: string, t0: number, t1: number, offsets: number[] = []): string {
  if (!offsets.length) return text;
  return text.replace(/(?<![\d.])\d{10}\.\d{6}(?![\d.])/g, (m) => {
    const v = Number(m) * 1000;
    for (const d of offsets) {
      if (v >= t0 - d * 1000 - 1 && v <= t1 - d * 1000 + 1) return d ? `<now-${d}>` : "<now>";
    }
    return m;
  });
}

/** The pinlog footer's stamp (ts/pinlog.ts formatJst) of a minute this run
 *  was alive in is `<now> JST` (H3): `最終更新 2026-12-03 15:10 JST` sits in
 *  the HEAD a `pinlog new`/`set` posts — its preview, the request body, the
 *  sent log — with minute resolution, so two runs can straddle a minute. Any
 *  other stamp (a fixture's footer, `pinlog get`'s times) stays as it is. */
export function jstNow(text: string, t0: number, t1: number): string {
  if (!text.includes(" JST")) return text;
  const stamps = new Set<string>();
  for (let t = Math.floor(t0 / 60_000) * 60_000; t <= t1; t += 60_000) stamps.add(formatJst(new Date(t)));
  return text.replace(/\b\d{4}-\d{2}-\d{2} \d{2}:\d{2} JST/g, (m) => stamps.has(m) ? "<now> JST" : m);
}

/** SLACK_HUB_TIMING=1's stderr lines (ts/slack.ts timing, and main()'s at
 *  exit): the seconds since the process started and a call's milliseconds
 *  are the run's own. What was called and its status are compared, and
 *  where the lines fall among the rest; within a run of consecutive timing
 *  lines, not their order: the TypeScript prints one as each answer comes
 *  in, and answers to requests sent side by side come in as the network
 *  decides. */
export function timings(text: string): string {
  const lines = text.split("\n").map((l) => l.replace(/slack-hub timing: \d+\.\d{2}s (\S+)(?: (\S+) \d+ms)?/g, (_m, what: string, status?: string) => `slack-hub timing: <s>s ${what}${status === undefined ? "" : ` ${status} <ms>ms`}`));
  const out: string[] = [];
  let run: string[] = [];
  for (const l of lines) {
    if (l.includes("slack-hub timing: ")) { run.push(l); continue; }
    out.push(...run.sort(), l);
    run = [];
  }
  out.push(...run.sort());
  return out.join("\n");
}

/** The `mask` of a case, as one function for a whole run: a value keeps its
 *  number from stdout through stderr to the files. */
export function masker(patterns: RegExp[] = []): (s: string) => string {
  const seen = new Map<string, number>();
  return (s) => patterns.reduce((text, re) => text.replace(new RegExp(re.source, re.flags.includes("g") ? re.flags : `${re.flags}g`), (m) => {
    if (!seen.has(m)) seen.set(m, seen.size + 1);
    return `<masked ${seen.get(m)}>`;
  }), s);
}

/** The run's own directory as `<tmp>`. On Windows a program may spell it
 *  with backslashes (path.win32), with forward slashes, or JSON-escaped
 *  (backslashes doubled); each spelling becomes `<tmp>` and keeps its own
 *  separators after it, so two outcomes still differ where the programs
 *  spell a path differently. A drive letter in the other case becomes
 *  `<tmp:case>`, for the same reason. */
export function tmpPath(s: string, base: string): string {
  if (!WIN) return s.replaceAll(base, "<tmp>");
  const spellings = [base, base.replaceAll("\\", "/"), base.replaceAll("\\", "\\\\")];
  const other = (p: string): string => (p[0] === p[0]!.toUpperCase() ? p[0]!.toLowerCase() : p[0]!.toUpperCase()) + p.slice(1);
  const pairs: [string, string][] = [
    ...spellings.map((p): [string, string] => [p, "<tmp>"]),
    ...spellings.filter((p) => /^[A-Za-z]:/.test(p)).map((p): [string, string] => [other(p), "<tmp:case>"]),
  ];
  return pairs.sort((a, b) => b[0].length - a[0].length).reduce((t, [p, to]) => t.replaceAll(p, to), s);
}

/** What a Windows program needs to run, and its home: os.homedir() and the
 *  binary read USERPROFILE there, not HOME; APPDATA and LOCALAPPDATA point
 *  under the run's home too, so nothing reaches the runner's own profile. */
export function windowsEnv(home: string): Record<string, string> {
  const env: Record<string, string> = {
    USERPROFILE: home,
    HOMEDRIVE: home.slice(0, 2),
    HOMEPATH: home.slice(2),
    APPDATA: join(home, "AppData", "Roaming"),
    LOCALAPPDATA: join(home, "AppData", "Local"),
  };
  for (const k of ["SystemRoot", "SystemDrive", "windir", "TEMP", "TMP", "PATHEXT", "ComSpec", "COMPUTERNAME", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "OS"]) {
    const v = process.env[k];
    if (v !== undefined) env[k] = v;
  }
  return env;
}

export type Impl = { cmd: string; args: string[] };
export const TS_IMPL: Impl = { cmd: "bun", args: [process.env.PARITY_TS === "dist" ? join(ROOT, "dist", "cli.js") : TS_ENTRY] };
export const RS_IMPL: Impl = SELF ? TS_IMPL : { cmd: RUST_BIN, args: [] };

/** How long the mock holds each answer: long enough that requests a client
 *  sends side by side are seen in flight together, whichever arrives first. */
const ANSWER_DELAY_MS = 5;

/** For each request of an outcome, whether it was in flight together with
 *  the one before it (or one before that, still unanswered); and whether its
 *  case has a racy tail. */
const SIDE_BY_SIDE = new WeakMap<Outcome, { joined: boolean[]; racyTail: boolean }>();

function sideBySide(requests: { at?: number; done?: number }[]): boolean[] {
  let open = -Infinity;
  return requests.map((r) => {
    const at = r.at ?? 0;
    const joined = at < open;
    open = joined ? Math.max(open, r.done ?? at) : (r.done ?? at);
    return joined;
  });
}

/** The two outcomes of a case are the same. Requests sent side by side
 *  (ts/cli.ts cmdSend starts its lookups together; the binary sends them one
 *  after another) reach the mock in an order the network decides: a run of
 *  requests that either outcome had in flight together is compared as a
 *  set; every other request in its place. */
export function same(rs: Outcome, ts: Outcome): void {
  const ra = SIDE_BY_SIDE.get(rs);
  const rb = SIDE_BY_SIDE.get(ts);
  let a = ra?.joined ?? [];
  let b = rb?.joined ?? [];
  // A racy tail (`racyTail`): what both have is compared.
  if (ra?.racyTail || rb?.racyTail) {
    const n = Math.min(rs.requests.length, ts.requests.length);
    rs = { ...rs, requests: rs.requests.slice(0, n) };
    ts = { ...ts, requests: ts.requests.slice(0, n) };
    a = a.slice(0, n);
    b = b.slice(0, n);
  }
  const settled = (o: Outcome): Outcome => {
    if (rs.requests.length !== ts.requests.length) return o;
    const out: Req[] = [];
    let run: Req[] = [];
    const flush = () => { out.push(...run.sort((x, y) => (JSON.stringify(x) < JSON.stringify(y) ? -1 : JSON.stringify(x) > JSON.stringify(y) ? 1 : 0))); run = []; };
    o.requests.forEach((r, i) => {
      if (!(a[i] || b[i])) flush();
      run.push(r);
    });
    flush();
    return { ...o, requests: out };
  };
  expect(settled(rs)).toEqual(settled(ts));
}

export async function run(impl: Impl, c: Setup & { args: string[] }, extraEnv: Env = {}): Promise<Outcome> {
  const base = realpathSync.native(mkdtempSync(join(tmpdir(), "slack-parity-")));
  const home = join(base, "home");
  const cwd = join(home, "work");
  mkdirSync(cwd, { recursive: true });
  const mock = await startMock({ ...(c.fixtures === "recorded" ? {} : { inline: c.fixtures ?? DEPLOY }), rememberEdits: c.rememberEdits === true, writeDefaults: true, answerDelayMs: ANSWER_DELAY_MS });
  const subst = (s: string): string => s.replaceAll("{home}", home).replaceAll("{base}", base).replaceAll("{mock}", mock.baseUrl);
  try {
    writeFiles(home, c.files, subst, c.modes, c.ages, c.sqlite);
    c.build?.(home);
    const env: Record<string, string> = {
      PATH: process.env.PATH ?? "",
      HOME: home,
      TZ: "Asia/Tokyo",
      SLACK_API_BASE: `${mock.baseUrl}/api`,
      SLACK_TOKEN: "xoxp-fake",
      BUN_RUNTIME_TRANSPILER_CACHE_PATH: BUN_CACHE,
      ...(WIN ? windowsEnv(home) : {}),
    };
    for (const [k, v] of Object.entries({ ...c.env, ...extraEnv })) {
      if (v === null) delete env[k];
      else env[k] = subst(v);
    }
    const t0 = Date.now();
    let pid: number | undefined;
    const res = await new Promise<{ exit: number | null; signal: string | null; stdout: Buffer; stderr: Buffer }>((resolve, reject) => {
      const child = spawn(impl.cmd, [...impl.args, ...c.args.map(subst)], { cwd, env, stdio: [c.stdin === undefined ? "ignore" : "pipe", "pipe", "pipe"] });
      if (c.stdin !== undefined) {
        // A command may end without reading it all.
        child.stdin!.on("error", () => {});
        child.stdin!.end(c.stdin);
      }
      pid = child.pid;
      const kill = c.killAfter === undefined ? undefined : setTimeout(() => child.kill("SIGTERM"), c.killAfter);
      const out: Buffer[] = [];
      const err: Buffer[] = [];
      // Piped (above), so never null; a stdin that may be "ignore" or
      // "pipe" leaves TypeScript only spawn's general overload.
      // `stop`: the signal, once `when` has been printed (or from the start).
      let armed = false;
      const arm = (): void => {
        if (!c.stop || armed) return;
        if (c.stop.when !== undefined && !Buffer.concat([...out, ...err]).toString("utf8").includes(c.stop.when)) return;
        armed = true;
        const stop = c.stop;
        setTimeout(() => { if (child.exitCode === null && child.signalCode === null) child.kill(stop.signal); }, stop.after ?? 0);
      };
      child.stdout!.on("data", (d: Buffer) => { out.push(d); arm(); });
      child.stderr!.on("data", (d: Buffer) => { err.push(d); arm(); });
      arm();
      child.on("error", reject);
      child.on("close", (exit, signal) => {
        clearTimeout(kill);
        resolve({ exit, signal, stdout: Buffer.concat(out), stderr: Buffer.concat(err) });
      });
    });
    if (c.settle) {
      for (const until = Date.now() + 30_000; !c.settle(home) && Date.now() < until;) await new Promise((r) => setTimeout(r, 25));
    }
    const t1 = Date.now();
    // The run's own temp path, mock port, ISO times (isoNow) and pinlog stamps (jstNow) are what differ between two runs.
    const mask = masker(c.mask);
    const clean = (s: string): string => mask(nowTs(jstNow(isoNow(outboxName(tmpPath(s, base).replaceAll(mock.baseUrl, "<mock>"), t0, t1, pid), t0, t1), t0, t1), t0, t1, c.nowTs));
    const header = (h: string | string[] | undefined): string | null => (h === undefined ? null : clean(Array.isArray(h) ? h.join(", ") : h));
    const outcome: Outcome = {
      exit: res.exit,
      signal: res.signal,
      stdout: clock(clean(res.stdout.toString("utf8")), t0, t1),
      stderr: timings(clock(clean(res.stderr.toString("utf8")), t0, t1)),
      requests: mock.requests.map((r) => ({
        http: r.httpMethod,
        method: r.method,
        params: Object.fromEntries(Object.entries(r.params).map(([k, v]) => [k, clean(v)])),
        body: perRunBody(clean(r.body), pid, t0, t1),
        auth: (r.headers.authorization as string | undefined) ?? null,
        cookie: (r.headers.cookie as string | undefined) ?? null,
        // How a POST body is sent (JSON, a form, raw bytes) is part of the request.
        contentType: (r.headers["content-type"] as string | undefined) ?? null,
      })),
      sockets: mock.sockets.map((k) => ({
        kind: k.kind,
        method: k.method,
        params: Object.fromEntries(Object.entries(k.params).map(([p, v]) => [p, clean(v)])),
        protocol: header(k.headers["sec-websocket-protocol"]),
        auth: header(k.headers.authorization),
        accept: header(k.headers.accept),
        cookie: header(k.headers.cookie),
        received: k.received.map(clean),
      })),
      files: snapshot(home, t0, t1, clean, pid, mask),
      modes: modesOf(home, pid, t0, t1, mask),
    };
    SIDE_BY_SIDE.set(outcome, { joined: sideBySide(mock.requests), racyTail: c.racyTail === true });
    return outcome;
  } finally {
    await mock.stop();
    // Windows: a file the run's processes had open may take a moment to go,
    // and a process the run started may still be in the directory (the shell
    // of an --async callback, after its file is written): Windows will not
    // remove a directory in use, so the runner's temp is left with it there.
    try {
      rmSync(base, { recursive: true, force: true, maxRetries: 10 });
    } catch (e) {
      if (!WIN || (e as NodeJS.ErrnoException).code !== "EBUSY") throw e;
    }
  }
}

// ─────────────────────────────── fixtures ───────────────────────────────

export const user = (id: string, name: unknown, extra: Record<string, unknown> = {}) => ({ ok: true, user: { id, name, ...extra } });
export const USERS: InlineFixtures = {
  "users.info__user=U00000001": user("U00000001", "alice", { real_name: "Alice Example", profile: { display_name: "Alice" } }),
  "users.info__user=U00000002": user("U00000002", "bob", { real_name: "Bob Example", profile: { display_name: "" } }),
  // `$&`, `$$`, `` $` `` and `$'` mean something in a JS replacement string.
  "users.info__user=U00000003": user("U00000003", "carol", { profile: { display_name: "Ca$&rol $$ $` $'" } }),
  "users.info__user=U00000004": user("U00000004", "dave", { profile: {} }),
  "users.info__user=U00000005": { ok: false, error: "user_not_found" },
  "users.info__user=U00000007": user("U00000007", "eve", { real_name: null }),
};
export const AUTH: InlineFixtures = { "auth.test": { ok: true, team_id: "T00000001", user_id: "U00000009", user: "me", team: "Acme", url: "https://acme.slack.com/" } };

export const flatten = (md: string): string => md.replace(/\n/g, " ");
export const rich = (md: string) => markdownToRichText(md);
export const NEWLINE_SAMPLES = [
  "[slack-hub-nl] 换行测试\n第一行\n第二行\n\n第三行",
  "intro\n\n- one\n- two\n\nafter",
  "1. a\n   - x\n   - y\n2. b",
  "*見出し*\n• 項目 `code`\n• <https://acme.slack.com/x|ラベル の 説明>\n\n<@U00000001> 確認お願いします",
  "run:\n```\nls -la\npwd\n```\ndone",
  "> first\n> second",
  "<https://acme.slack.com/x|a b c>\nnext",
];

let tsSeq = 0;
export const ts = (): string => `17000${String(90000 - ++tsSeq * 7).padStart(5, "0")}.${String(100 + tsSeq).padStart(6, "0")}`;
export const ch = (name: string, extra: Record<string, unknown> = {}) => ({ id: "C00000001", name, ...extra });

export const DEPLOY_MATCHES = [
  {
    type: "message", user: "U00000001", username: "alice", ts: "1700000000.000100",
    text: "Deploying now <@U00000002> and <@U00000003|carol> and <@U00000005> and <@U00000001> <@U0000000X",
    channel: ch("general", { is_channel: true }),
    reactions: [{ name: "eyes", count: 2, users: ["U00000002", "U00000003"] }, { name: "rocket", users: ["U00000002"] }, { count: 5 }, { name: "x", count: "3" }],
    reply_count: 1, permalink: "https://acme.slack.com/archives/C00000001/p1700000000000100",
  },
  {
    type: "message", user: "U00000002", ts: "1699990000.123456",
    text: "line one\nline two\n\n  indented <!date^1700000000^{date_short}|Nov 14> <!date^1700000000^{date}> <!date^abc^x|fb> <!date^99999999999999^{x}|far> <!date^1^x|>",
    channel: ch("random"), reply_count: 3,
  },
  {
    type: "message", user: "U00000003", ts: "1699900000.000001", text: "dm text with <@U00000003>",
    channel: { id: "D00000001", is_im: true, name: "U00000003" },
    files: [
      { name: "a.txt", size: 512, id: "F00000001" },
      { title: "Title only", size: 1280 },
      { size: 5242880, id: "F00000003" },
      { name: "n", size: 1048575 },
      {},
    ],
  },
  { type: "message", username: "deploy-bot", bot_id: "B00000001", ts: "1699800000.5", text: "bot says hi", channel: { id: "D00000002", is_im: true, name: "dm-abc" } },
  { type: "message", ts: "1699700000", text: "100% done %s %d %% $& $$", channel: { id: "C00000009" } },
  {
    type: "message", user: "U00000004", ts: "1699600000.000600", text: "fwd", channel: ch("general"),
    attachments: [
      { is_share: true, author_id: "U00000001", author_name: "alice", channel_id: "C00000001", ts: "1699500000.000100", text: "original <@U00000007> text\nsecond line\n\n\n", from_url: "https://acme.slack.com/archives/C00000001/p1699500000000100" },
      { original_url: "https://example.com", title: "Example", text: "unfurl preview" },
      { title: "Build #12", title_link: "https://ci.example.com/12", text: "passed <@U00000002>", fallback: "Build passed" },
      { message_blocks: [{ team: "T00000001", channel: "C00000002", ts: "1699400000.000200", message: { user: "U00000002", text: "old share text", blocks: [] } }], fallback: "[old] share" },
      { pretext: "only pretext" },
      { is_msg_unfurl: true, text: "", fallback: "", title: "" },
      "not-an-object",
    ],
  },
  ...NEWLINE_SAMPLES.map((md) => ({ type: "message", user: "U00000004", ts: ts(), text: flatten(md).replace(/&/g, "&amp;"), blocks: rich(md), channel: ch("notes") })),
  {
    type: "message", user: "U00000002", ts: ts(), channel: ch("notes"),
    text: "完了 :white_check_mark: 次へ 1️⃣ A B",
    blocks: [{ type: "rich_text", elements: [{ type: "rich_text_section", elements: [{ type: "text", text: "完了 " }, { type: "emoji", name: "white_check_mark", unicode: "2705" }, { type: "text", text: "\n次へ " }, { type: "emoji", name: "one", unicode: "0031-fe0f-20e3" }, { type: "text", text: " A\nB" }] }] }],
  },
];
export const page = (matches: unknown[], p = 1, pages = 1, extra: Record<string, unknown> = {}) => ({
  ok: true, query: "deploy",
  messages: { total: matches.length, pagination: { total_count: matches.length, page: p, per_page: 100, page_count: pages, first: 1, last: matches.length }, paging: { count: 100, total: matches.length, page: p, pages }, matches, ...extra },
});
export const DEPLOY: InlineFixtures = { "search.messages": page(DEPLOY_MATCHES), ...USERS, ...AUTH };

// JSON that a JS object literal cannot express, sent raw: `1.0`, integers past
// 2^53, exponents, `-0`, integer-like keys out of JS order, escapes.
export const RAW_JSON = String.raw`{"ok":true,"query":"deploy","b":1,"2":"two","a":2,"1":"one","01":"zero-one","4294967295":"not an index","4294967294":"index",
"numbers":[1.0,1.5,-0,-0.0,1e21,1E-7,123e-20,12345678901234567890,9007199254740993,0.1,100,1e2,5e-324,1.7976931348623157e308,-1.25e-5],
"text":"quote\" backslash\\ ctl\u0001\u001f del\u007f` + " ls \u2028 raw-ls \u2028 tab\\t nl\\n \u00fc \u{1F389} \\ud83c\\udf89 \\u2028" + /* bun's String.raw spells non-ASCII as escapes */ String.raw` \/ slash",
"empty":{},"emptyArr":[],"nested":{"x":[{"y":null,"z":true,"w":false}]},
"messages":{"matches":[{"user":"U00000001","ts":"1700000000.000100","text":"one","channel":{"id":"C00000001","name":"general"},"score":1.0,"9":"nine","1":"one"}],"paging":{"count":100,"total":1,"page":1,"pages":1},"total":1}}`;

// Three pages of three, addressed by page number.
export const paged = (pages: unknown[][], query = "deploy"): InlineFixtures => Object.fromEntries(pages.map((matches, i) => [
  `search.messages__count=100&page=${i + 1}&query=${query}&sort=timestamp&sort_dir=desc`, page(matches, i + 1, pages.length),
]));
export const pm = (n: number) => ({ type: "message", user: "U00000001", ts: `1700000${String(900 - n).padStart(3, "0")}.000001`, text: `match ${n}`, channel: ch("general") });
export const PAGED: InlineFixtures = { ...paged([[pm(1), pm(2), pm(3)], [pm(4), pm(5), pm(6)], [pm(7), pm(8), pm(9)]]), ...USERS, ...AUTH };

export const ONE = (text = "hello"): InlineFixtures => ({ "search.messages": page([{ type: "message", user: "U00000001", ts: "1700000000.000100", text, channel: ch("general") }]), ...USERS, ...AUTH });

// profiles.json for an account with two workspaces of one team and one more.
export const PROFILES = JSON.stringify({
  profiles: {
    "acme-bot": { token: "xoxb-acme-bot", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "bot" },
    "acme-alice": { token: "xoxc-acme-alice", team: "Acme", teamId: "T00000001", url: "https://acme.slack.com/", user: "alice", identity: "alice@example.com" },
    other: { token: "xoxp-other", team: "Other", teamId: "T00000002", url: "https://other.slack.com/", user: "alice" },
  },
  users: { "alice@example.com": { cookie: "xoxd-shared", source: "chrome:Default" } },
}, null, 2);
export const PROFILES_FILE = { ".config/slack-cli/profiles.json": PROFILES };

/** On Windows a path a check names with `/` is printed with `\` (path.win32,
 *  or JSON-escaped): the separators are taken as one there. The outcomes
 *  themselves are compared as printed. */
/** On Windows, `\` as `/`: the paths a case's check looks for, as written. */
export const seps = (t: string): string => (WIN ? t.replace(/\\+/g, "/") : t);
export const has = (where: "stdout" | "stderr", text: string) => (o: Outcome) => expect(seps(o[where])).toContain(seps(text));
/** A file's (or directory's) permission bits, on the systems that have them:
 *  Windows keeps a read-only flag only, which the outcomes still compare. */
export const modeIs = (path: string, mode: string) => (o: Outcome) => {
  if (!WIN) expect(o.modes[path]).toBe(mode);
};
export const exits = (code: number) => (o: Outcome) => expect(o.exit).toBe(code);
export const all = (...checks: ((o: Outcome) => void)[]) => (o: Outcome) => checks.forEach((c) => c(o));

// ─────────────────────────────── suites ───────────────────────────────

/** Why a case cannot be run on this system, if it cannot: its own `skip`,
 *  or on Windows a signal it is ended by (Windows has no way to send a
 *  console program SIGINT or SIGTERM from here: node's kill() ends it at
 *  once, and a hand-back's bun outlives it). */
export function skipHere(c: Setup): string | undefined {
  const own = c.skip?.[OS];
  if (own) return own;
  if (WIN && c.stop) return `ended by ${c.stop.signal}`;
  if (WIN && c.killAfter !== undefined) return "ended by SIGTERM";
  return undefined;
}

/** `c` without its check: compared, and nothing more looked for. */
export function withoutCheck<T extends { check?: unknown }>(c: T): Omit<T, "check"> {
  const { check: _, ...rest } = c;
  return rest;
}

/** `c`, handed back to the JavaScript on Windows (its `handback`), with why. */
export function backOnWindows<T extends Setup>(c: T, why: string): T {
  return { ...c, handback: { ...c.handback, win32: c.handback?.win32 ?? why } };
}

/** Why a command that reads stdin as ts/cli.ts stdinText does (`await
 *  Bun.stdin.text()`) is not compared on Windows: there bun 1.4 ends it at
 *  that line, exit 0 and nothing said, before it has read a byte, where the
 *  binary reads stdin as everywhere else (the native cases in send.test.ts
 *  prove it there). */
export const STDIN_TEXT_ON_WINDOWS = "bun 1.4's Bun.stdin.text() ends the command, exit 0, nothing said";

/** `c`, not compared on Windows: STDIN_TEXT_ON_WINDOWS. */
export function stdinOnWindows<T extends Setup>(c: T): T {
  return { ...c, skip: { ...c.skip, win32: c.skip?.win32 ?? STDIN_TEXT_ON_WINDOWS } };
}

/** Slack methods that change something: a case the binary hands back must
 *  not have sent any of them first (the JavaScript would send it again). */
export const WRITE_METHOD = /^(chat\.(postMessage|update|delete|scheduleMessage|deleteScheduledMessage|meMessage)|reactions\.(add|remove)|files\.(completeUploadExternal|delete)|conversations\.(create|invite|rename|archive|kick|setTopic|setPurpose)|pins\.(add|remove)|stars\.(add|remove)|saved\.(add|update|delete)|drafts\.(create|update|delete)|slackLists\.|agents\.)/;

/** The binary on a case that it hands back here (`handback`): it must reach
 *  the package's ts/cli.ts with the arguments as typed, under bun, having
 *  sent no write. */
export async function expectHandedBack(c: Case | Route): Promise<void> {
  const root = pkg();
  try {
    const out = await run(RS_IMPL, c, { SLACK_HUB_PACKAGE_ROOT: root, RUSTIFY_HANDBACK_TRACE: null });
    const typed = c.args.map((a) => a.replaceAll("{home}", join("<tmp>", "home")).replaceAll("{base}", "<tmp>").replaceAll("{mock}", "<mock>"));
    expect({ stdout: out.stdout, stderr: out.stderr, exit: out.exit }).toEqual({ stdout: `${JSON.stringify({ handedBack: typed, runtime: "bun" })}\n`, stderr: "", exit: 0 });
    expect(out.requests.map((r) => r.method).filter((m) => WRITE_METHOD.test(m))).toEqual([]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

/** One case of a suite, as `test(name, …)` with the case's marks for this
 *  system: skipped where it cannot run, and where the binary hands it back,
 *  a check that it does (expectHandedBack) instead of `body`. */
export function caseTest(c: Case | Route, timeout: number, body: () => Promise<void>): void {
  const skip = skipHere(c);
  if (skip) {
    test.skip(`${c.name} [not on ${OS}: ${skip}]`, () => {});
    return;
  }
  const back = c.handback?.[OS];
  if (back && !SELF) {
    test(`${c.name} [handed back on ${OS}: ${back}]`, { timeout }, () => expectHandedBack(c));
    return;
  }
  // The case's `check` once the outcomes have been compared: what differs
  // between the two is the first thing a failure says, and both must pass.
  test(c.name, { timeout }, async () => {
    const withCheck = c as Case;
    const check = withCheck.check;
    if (!check) return body();
    const seen: Outcome[] = [];
    withCheck.check = (o: Outcome) => void seen.push(o);
    try {
      await body();
    } finally {
      withCheck.check = check;
    }
    for (const o of seen) check(o);
  });
}

/** Each case once per implementation; the Rust's outcome must equal the
 *  TypeScript's. `check` runs on the TypeScript's outcome first, so a case
 *  cannot silently stop exercising what its name says. */
export function parity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 60_000, async () => {
        const tsOut = await run(TS_IMPL, c);
        c.check?.(tsOut);
        expect(tsOut.signal).toBeNull();
        const rsOut = await run(RS_IMPL, c);
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

/** A package root as npm installs one: its ts/cli.ts only prints its arguments
 *  and runtime; its dist/cli.js, a decoy, fails. */
export const pkg = (): string => {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "slack-parity-pkg-")));
  mkdirSync(join(root, "ts"));
  mkdirSync(join(root, "dist"));
  writeFileSync(join(root, "package.json"), JSON.stringify({ name: "slack-hub" }));
  writeFileSync(join(root, "ts", "cli.ts"), 'console.log(JSON.stringify({ handedBack: process.argv.slice(2), runtime: typeof Bun === "undefined" ? "node" : "bun" }));\n');
  writeFileSync(join(root, "dist", "cli.js"), 'console.error("handed back to dist/cli.js, not ts/cli.ts"); process.exit(3);\n');
  return root;
};

/** Every invocation here must reach the JavaScript exactly as typed: the file
 *  the published `slack` runs, ts/cli.ts, under bun. */
export type Route = Setup & { name: string; args: string[]; native?: false; requests?: "none" | "some" };
export function handedBack(title: string, routes: Route[]): void {
  describe.skipIf(!ENABLED || SELF)(title, () => {
    for (const r of routes) {
      caseTest(r, 60_000, async () => {
        const root = pkg();
        try {
          const out = await run(RS_IMPL, r, { SLACK_HUB_PACKAGE_ROOT: root });
          expect({ stdout: out.stdout, stderr: out.stderr, exit: out.exit }).toEqual({ stdout: `${JSON.stringify({ handedBack: r.args, runtime: "bun" })}\n`, stderr: "", exit: 0 });
          if (r.requests === "some") expect(out.requests.length).toBeGreaterThan(0);
          else if (r.fixtures === undefined) expect(out.requests).toEqual([]);
        } finally {
          rmSync(root, { recursive: true, force: true });
        }
      });
    }
  });
}

/** A case the binary answers on its own where the TypeScript's answer comes
 *  from its runtime (bun's error report, a file only bun reads, a JavaScript
 *  quirk not carried over): what the binary must answer is `expect`, checked
 *  on its outcome alone. The binary runs from an installed package whose
 *  JavaScript only says it was reached, so a hand-back fails the case. Each
 *  such case is a difference from the TypeScript; the ledger says so. */
export type NativeCase = Case & { expect: (o: Outcome) => void };
export function native(title: string, cases: NativeCase[]): void {
  describe.skipIf(!ENABLED || SELF)(title, () => {
    for (const c of cases) {
      caseTest(c, 60_000, async () => {
        const root = pkg();
        try {
          const out = await run(RS_IMPL, c, { SLACK_HUB_PACKAGE_ROOT: root });
          expect(out.stdout).not.toContain('"handedBack"');
          expect(out.stderr).not.toContain("handed back to dist/cli.js");
          c.expect(out);
        } finally {
          rmSync(root, { recursive: true, force: true });
        }
      });
    }
  });
}

/** `expect` for a native case: exactly this on stdout and stderr, and this
 *  exit code, as the outcome has them: the run's temp directory as `<tmp>`
 *  (`<tmp>/home` is HOME), the mock's URL as `<mock>`. */
export const answers = (want: { stdout?: string; stderr?: string; exit: number }) => (o: Outcome) =>
  expect({ stdout: o.stdout, stderr: o.stderr, exit: o.exit }).toEqual({ stdout: want.stdout ?? "", stderr: want.stderr ?? "", exit: want.exit });

/** Cases served natively from an installed package (with a package root). */
export function nativeWithRoot(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED || SELF)(title, () => {
    for (const c of cases) {
      caseTest(c, 60_000, async () => {
        const root = pkg();
        try {
          const tsOut = await run(TS_IMPL, c);
          const rsOut = await run(RS_IMPL, c, { SLACK_HUB_PACKAGE_ROOT: root });
          same(rsOut, tsOut);
        } finally {
          rmSync(root, { recursive: true, force: true });
        }
      });
    }
  });
}

// ─────────────────────────────── terminals ───────────────────────────────
// The runs above have no terminal. On one, bun prints console.error in red
// (unless NO_COLOR is set), so the binary has to as well; python3's pty module
// gives both implementations the same terminal on Linux and macOS. A case's
// `typed` keys are written to it as a user would type them, each once its
// prompt has appeared: the prompts, the echo and the cursor movement
// readline writes are part of the output compared.

// argv: the keys to type (JSON, as `typed`), then the command.
export const PTY = [
  "import json, os, pty, sys, termios, time, fcntl",
  "typed = json.loads(sys.argv[1])",
  "fd, slave = pty.openpty()",
  "name = os.ttyname(slave)",
  "pid = os.fork()",
  "if pid == 0:",
  "    os.close(fd)",
  "    os.setsid()",
  "    fcntl.ioctl(slave, termios.TIOCSCTTY, 0)",
  "    for n in (0, 1, 2):",
  "        os.dup2(slave, n)",
  "    if slave > 2:",
  "        os.close(slave)",
  "    os.execvp(sys.argv[2], sys.argv[2:])",
  "os.close(slave)",
  // Keys are typed once the program has put the terminal in raw mode (as
  // readline does before it reads), or after 2 s for a prompt that never
  // does: typed earlier, the line discipline would echo them itself, at a
  // moment that depends on scheduling.
  "def raw():",
  "    try:",
  "        s = os.open(name, os.O_RDWR | os.O_NOCTTY)",
  "    except OSError:",
  "        return True",
  "    try:",
  "        return not (termios.tcgetattr(s)[3] & termios.ICANON)",
  "    except termios.error:",
  "        return True",
  "    finally:",
  "        os.close(s)",
  "def type_keys(keys):",
  "    deadline = time.monotonic() + 2",
  "    while not raw() and time.monotonic() < deadline:",
  "        time.sleep(0.01)",
  "    os.write(fd, keys.encode())",
  "out = bytearray()",
  "mark = 0",
  "while True:",
  "    while typed:",
  "        after = typed[0][0].encode()",
  "        i = out.find(after, mark)",
  "        if i == -1:",
  "            break",
  "        mark = i + len(after)",
  "        type_keys(typed.pop(0)[1])",
  "    try:",
  "        b = os.read(fd, 65536)",
  "    except OSError:",
  "        break",
  "    if not b:",
  "        break",
  "    out += b",
  "_, status = os.waitpid(pid, 0)",
  "sys.stdout.buffer.write(bytes(out))",
  "sys.exit(os.waitstatus_to_exitcode(status) % 256)",
].join("\n");
export const HAVE_PTY = process.platform !== "win32" && spawnSync("python3", ["-I", "-B", "-c", "import pty"]).status === 0;
// Windows has no pty module; its terminal cases are skipped (onATerminal).
if (BIN_DIR && !HAVE_PTY && !WIN) throw new Error("RUSTIFY_BIN_DIR is set, but python3's pty module is missing: the terminal cases would be skipped");
// -I -B: python itself must leave nothing in HOME (bytecode caches).
export const onTerminal = (impl: Impl, typed: Case["typed"] = []): Impl => ({ cmd: "python3", args: ["-I", "-B", "-c", PTY, JSON.stringify(typed), impl.cmd, ...impl.args] });

/** Cases on a terminal: both implementations under the same pty. */
export function onATerminal(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED || !HAVE_PTY)(title, () => {
    for (const c of cases) {
      caseTest(c, 60_000, async () => {
        const tsOut = await run(onTerminal(TS_IMPL, c.typed), c);
        c.check?.(tsOut);
        const rsOut = await run(onTerminal(RS_IMPL, c.typed), c);
        dump(c.name, { ts: tsOut, rs: rsOut });
        same({ ...rsOut, stdout: terminalOutput(rsOut.stdout) }, { ...tsOut, stdout: terminalOutput(tsOut.stdout) });
      });
    }
  });
}

// Parity for what reads the Slack desktop app's or a browser's session, and
// for what prompts: `slack auth login chrome`, `auth login firefox`, `auth
// cookie` (`chrome`), `auth firefox`, `auth login --from-*`, `auth app`, and
// the login wizard on a terminal (rs/src/auth_import.rs over rs/src/browser
// and rs/src/readline.rs). See tests/parity.test.ts for what a case compares.
//
// Every store is a fixture built under the run's HOME (`build`): Chrome's
// user data folder (Local State, each profile's local storage as LevelDB
// .log and Snappy-compressed .ldb files, and its cookie database, encrypted
// as Chrome does it), Firefox's profiles.ini and cookies.sqlite, and the
// Slack desktop app's local storage. The keyrings are stubs on PATH:
// `secret-tool` (Linux, Chrome's v11 key) and `security` (macOS); each logs
// its calls under HOME, so how often it ran is compared too. Nothing here
// reads this machine's own browsers, keyrings or Slack data.
//
// Prompts are answered two ways: piped (readline off a terminal reads
// lines, and what arrives while no question waits is lost, as in bun), and
// typed on a terminal (`typed`, onATerminal), where readline echoes and
// redraws the line itself and the bytes it writes are compared.
import { expect } from "../harness.ts";
import { Database } from "bun:sqlite";
import { createCipheriv, createHash, pbkdf2Sync } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, join } from "node:path";
import {
  AUTH, PROFILES_FILE, WIN, modeIs, withoutCheck,
  all, answers, exits, handedBack, has, native, onATerminal, parity,
  type Case, type NativeCase, type Outcome, type Route, type Setup,
} from "./runner.ts";

const LINUX = process.platform === "linux";
/** Cases for Linux's paths and keyring only. */
const linuxOnly = (cases: Case[]): Case[] => (LINUX ? cases : []);
const MAC = process.platform === "darwin";
const PROFILES_JSON = ".config/slack-cli/profiles.json";
const no = (text: string) => (o: Outcome) => expect(o.stdout + o.stderr).not.toContain(text);

// ─────────────────────────────── LevelDB ───────────────────────────────

const varint = (n: number): number[] => {
  const out: number[] = [];
  for (;;) {
    const b = n % 128;
    n = Math.floor(n / 128);
    if (n === 0) return [...out, b];
    out.push(b | 0x80);
  }
};

/** A Snappy block: literals, and a copy (2-byte offset) wherever 4 or more
 *  bytes repeat within 64 KiB, as a real compressor would. */
function snappy(data: Buffer): Buffer {
  const out: number[] = varint(data.length);
  let lit: number[] = [];
  const flush = () => {
    for (let i = 0; i < lit.length; i += 60) {
      const chunk = lit.slice(i, i + 60);
      out.push((chunk.length - 1) << 2, ...chunk);
    }
    lit = [];
  };
  let i = 0;
  while (i < data.length) {
    let best = 0;
    let at = 0;
    for (let j = Math.max(0, i - 65535); j < i; j++) {
      let n = 0;
      while (n < 64 && i + n < data.length && data[j + n] === data[i + n]) n++;
      if (n > best) { best = n; at = j; }
    }
    if (best >= 4) {
      flush();
      const offset = i - at;
      out.push(((best - 1) << 2) | 2, offset & 0xff, offset >> 8);
      i += best;
    } else {
      lit.push(data[i]!);
      i++;
    }
  }
  flush();
  return Buffer.from(out);
}

function block(entries: [Buffer, Buffer][]): Buffer {
  const parts: Buffer[] = [];
  for (const [k, v] of entries) parts.push(Buffer.from([...varint(0), ...varint(k.length), ...varint(v.length)]), k, v);
  const restarts = Buffer.alloc(8);
  restarts.writeUInt32LE(1, 4);
  return Buffer.concat([...parts, restarts]);
}

/** A LevelDB table (.ldb): one data block, Snappy-compressed unless told
 *  otherwise, its index block and the footer. */
function ldb(entries: [string, string][], compress = true): Buffer {
  const data = block(entries.map(([k, v]) => [Buffer.from(k, "latin1"), Buffer.from(v, "utf8")]));
  const body = compress ? snappy(data) : data;
  const handle = Buffer.from([...varint(0), ...varint(body.length)]);
  const index = block([[Buffer.from("localConfig_v2\x01"), handle]]);
  const indexAt = body.length + 5;
  const footer = Buffer.alloc(48);
  Buffer.from([...varint(0), ...varint(0), ...varint(indexAt), ...varint(index.length)]).copy(footer);
  footer.writeBigUInt64LE(0xdb4775248b80fb57n, 40);
  return Buffer.concat([body, Buffer.from([compress ? 1 : 0, 0, 0, 0, 0]), index, Buffer.from([0, 0, 0, 0, 0]), footer]);
}

/** A LevelDB write-ahead log (.log) holding one record: plain bytes. */
function log(key: string, value: string): Buffer {
  const payload = Buffer.concat([Buffer.alloc(8), Buffer.from([1, 0, 0, 0, 1]), Buffer.from(varint(key.length)), Buffer.from(key, "latin1"), Buffer.from(varint(Buffer.byteLength(value) + 1)), Buffer.from([1]), Buffer.from(value, "utf8")]);
  const header = Buffer.alloc(7);
  header.writeUInt16LE(payload.length, 4);
  header[6] = 1;
  return Buffer.concat([header, payload]);
}

const KEY = "_https://app.slack.com\x00\x01localConfig_v2";
/** A Slack token for team `n` (its second part is the team id). */
const tok = (n: number, pad = "a") => `xoxc-${1000000000 + n}-${2000000000 + n}-${3000000000 + n}-${pad.repeat(64)}`;
type Team = { n: number; name?: string; url?: string; token?: string };
/** Slack's localConfig_v2, as the desktop app and app.slack.com keep it. */
const localConfig = (teams: Team[]) => JSON.stringify({
  teams: Object.fromEntries(teams.map((t) => [`T0000000${t.n}`, {
    id: `T0000000${t.n}`, ...(t.name ? { name: t.name } : {}), ...(t.url ? { url: t.url } : {}), token: t.token ?? tok(t.n), user_id: `U0000000${t.n}`,
  }])),
});

/** Writes binary files under HOME. */
const put = (home: string, rel: string, bytes: Buffer | string) => {
  const p = join(home, rel);
  mkdirSync(dirname(p), { recursive: true });
  writeFileSync(p, bytes);
};

// ─────────────────────────────── cookies ───────────────────────────────

const PEANUTS = pbkdf2Sync("peanuts", "saltysalt", 1, 16, "sha1");
const V11_PASSWORD = "v11-secret";
const MAC_PASSWORD = "mac-secret";

function cbc(key: Buffer, iv: Buffer, plain: Buffer): Buffer {
  const c = createCipheriv("aes-128-cbc", key, iv);
  return Buffer.concat([c.update(plain), c.final()]);
}

/** A Chrome cookie value as Chrome encrypts it on Linux: `v10`/`v11`, then
 *  AES-128-CBC (IV: 16 spaces) of the value, after the SHA-256 of the host
 *  in newer Chrome (`hashed`). */
function linuxCookie(value: string, opts: { version?: "v10" | "v11"; host?: string; hashed?: boolean } = {}): Buffer {
  const key = opts.version === "v11" ? pbkdf2Sync(V11_PASSWORD, "saltysalt", 1, 16, "sha1") : PEANUTS;
  const plain = Buffer.concat([opts.hashed ? createHash("sha256").update(opts.host ?? ".slack.com").digest() : Buffer.alloc(0), Buffer.from(value)]);
  return Buffer.concat([Buffer.from(opts.version ?? "v10"), cbc(key, Buffer.alloc(16, 32), plain)]);
}

/** macOS: the Keychain password's key (1003 rounds); the older layout, or
 *  the newer one with its own IV after a 16-byte prefix. */
function macCookie(value: string, opts: { embedded?: boolean; password?: string } = {}): Buffer {
  const key = pbkdf2Sync(opts.password ?? MAC_PASSWORD, "saltysalt", 1003, 16, "sha1");
  if (!opts.embedded) return Buffer.concat([Buffer.from("v10"), cbc(key, Buffer.alloc(16, 32), Buffer.from(value))]);
  const iv = Buffer.from("0123456789abcdef");
  return Buffer.concat([Buffer.from("v10"), Buffer.alloc(16, 7), iv, cbc(key, iv, Buffer.from(value))]);
}

type Row = { host?: string; name?: string; value?: unknown; enc?: unknown };
/** Chrome's cookie database (the columns it reads, with Chrome's unique
 *  index). */
function chromeCookies(home: string, rel: string, rows: Row[], opts: { wal?: boolean; table?: string } = {}) {
  const p = join(home, rel);
  mkdirSync(dirname(p), { recursive: true });
  const build = (path: string) => {
    const db = new Database(path, { create: true });
    db.run(`CREATE TABLE ${opts.table ?? "cookies"}(creation_utc INTEGER NOT NULL, host_key TEXT NOT NULL, top_frame_site_key TEXT NOT NULL DEFAULT '', name TEXT NOT NULL, value TEXT, encrypted_value BLOB, path TEXT NOT NULL DEFAULT '/', expires_utc INTEGER NOT NULL DEFAULT 0, UNIQUE (host_key, top_frame_site_key, name, path))`);
    let t = 13300000000000000;
    for (const r of rows) {
      db.run(`INSERT INTO ${opts.table ?? "cookies"}(creation_utc, host_key, name, value, encrypted_value) VALUES (?, ?, ?, ?, ?)`, [t++, r.host ?? ".slack.com", r.name ?? "d", (r.value ?? "") as string, (r.enc ?? Buffer.alloc(0)) as Buffer]);
    }
    return db;
  };
  if (!opts.wal) {
    build(p).close();
    return;
  }
  // The rows only in the write-ahead log: the reader has to copy `-wal` too.
  // A log's salts are random, so it is made once and the same bytes written
  // for every run.
  const key = JSON.stringify(rows, (_, v) => (v?.type === "Buffer" ? Buffer.from(v.data).toString("hex") : v));
  let made = WAL_MADE.get(key);
  if (!made) {
    const tmp = mkdtempSync(join(tmpdir(), "slack-parity-wal-"));
    try {
      const db = new Database(join(tmp, "Cookies"), { create: true });
      db.run("PRAGMA journal_mode=WAL");
      db.run("PRAGMA wal_autocheckpoint=0");
      db.close();
      const live = build(join(tmp, "Cookies"));
      made = [readFileSync(join(tmp, "Cookies")), readFileSync(join(tmp, "Cookies-wal"))];
      live.close();
    } finally {
      rmSync(tmp, { recursive: true, force: true });
    }
    WAL_MADE.set(key, made);
  }
  writeFileSync(p, made[0]);
  writeFileSync(`${p}-wal`, made[1]);
}
const WAL_MADE = new Map<string, [Buffer, Buffer]>();

/** Firefox's cookies.sqlite. */
function firefoxCookies(home: string, rel: string, rows: Row[]) {
  const p = join(home, rel);
  mkdirSync(dirname(p), { recursive: true });
  const db = new Database(p, { create: true });
  db.run("CREATE TABLE moz_cookies(id INTEGER PRIMARY KEY, originAttributes TEXT NOT NULL DEFAULT '', name TEXT, value TEXT, host TEXT, path TEXT DEFAULT '/', expiry INTEGER, CONSTRAINT moz_uniqueid UNIQUE (name, host, path, originAttributes))");
  for (const r of rows) db.run("INSERT INTO moz_cookies(name, value, host, expiry) VALUES (?, ?, ?, 0)", [r.name ?? "d", r.value as string, r.host ?? ".slack.com"]);
  db.close();
}

// ─────────────────────────────── the stubs ───────────────────────────────

const STUB_PATH = { PATH: `{home}/bin${delimiter}${process.env.PATH ?? ""}` };
/** `secret-tool` printing the v11 password (or failing), logging each call. */
const secretTool = (ok = true) => ({
  files: { "bin/secret-tool": `#!/bin/sh\necho "$*" >> "$HOME/secret-tool.calls"\n${ok ? `printf '%s\\n' '${V11_PASSWORD}'` : "exit 1"}\n` },
  modes: { "bin/secret-tool": 0o755 },
  env: STUB_PATH,
});
/** macOS' `security`: the Keychain passwords, by service. */
const security = (passwords: Record<string, string>) => ({
  files: {
    "bin/security": `#!/bin/sh\necho "$*" >> "$HOME/security.calls"\ncase "$*" in\n${Object.entries(passwords).map(([s, p]) => `  *"${s}"*) printf '%s\\n' '${p}' ;;`).join("\n")}\n  *) exit 44 ;;\nesac\n`,
  },
  modes: { "bin/security": 0o755 },
  env: STUB_PATH,
});

// ─────────────────────────────── where things are ───────────────────────────────

// On Windows the TypeScript reads the Slack app and Firefox under APPDATA
// (the run's home's AppData/Roaming), and Chrome nowhere.
const CHROME = MAC ? "Library/Application Support/Google/Chrome" : WIN ? "AppData/Local/Google/Chrome/User Data" : ".config/google-chrome";
const SLACK_APP = MAC ? "Library/Application Support/Slack" : WIN ? "AppData/Roaming/Slack" : ".config/Slack";
const FIREFOX = MAC ? "Library/Application Support/Firefox/Profiles" : WIN ? "AppData/Roaming/Mozilla/Firefox/Profiles" : ".mozilla/firefox";

const LOCAL_STATE = JSON.stringify({
  profile: { info_cache: { Default: { name: "Person 1", user_name: "alice@example.com" }, "Profile 1": { name: "Work", user_name: "" }, "Profile 2": { name: "", user_name: "bob@example.com" } } },
});

/** A Chrome profile's local storage with these workspaces. */
const chromeSessions = (home: string, profile: string, teams: Team[], as: "log" | "ldb" = "log") =>
  put(home, `${CHROME}/${profile}/Local Storage/leveldb/${as === "log" ? "000003.log" : "000005.ldb"}`, as === "log" ? log(KEY, localConfig(teams)) : ldb([[KEY, `\x01${localConfig(teams)}`]]));

const ACME: Team = { n: 1, name: "Acme", url: "https://acme.slack.com/" };
const GLOBEX: Team = { n: 2, name: "Globex Corp", url: "https://globex-corp.slack.com/" };
const INITECH: Team = { n: 3, url: "https://initech-hq.slack.com/" };

/** A profiles.json with one desktop (xoxc-) workspace, and optionally more. */
const profiles = (extra: Record<string, unknown> = {}, users?: Record<string, unknown>) => ({
  [PROFILES_JSON]: JSON.stringify({ profiles: { acme: { token: tok(1), team: "Acme", teamId: "1000000001", url: "https://acme.slack.com/", user: "" }, ...extra }, ...(users ? { users } : {}) }, null, 2),
});
const TWO = profiles({ other: { token: "xoxp-other", team: "Other", teamId: "T00000002", url: "", user: "bob" } });
const BOT = profiles({ bot: { token: "xoxb-bot", team: "Bot", teamId: "T00000003", url: "", user: "bot" } });
const COOKIE = "xoxd-abc%2Fdef%3D%3D";

// ─────────────────────────────── auth login chrome ───────────────────────────────

const LOGIN_CHROME: Case[] = [
  { name: "auth login chrome: no Chrome", args: ["auth", "login", "chrome"], check: all(exits(1), has("stderr", "No Slack session found in Chrome.")) },
  {
    name: "auth login chrome: one profile, one workspace, from the log", args: ["auth", "login", "chrome"],
    files: { [`${CHROME}/Local State`]: LOCAL_STATE }, build: (h) => chromeSessions(h, "Default", [ACME]),
    check: all(exits(0), has("stdout", 'Added workspace "acme": Acme  (identity: alice@example.com)'), has("stdout", "slack auth cookie --workspace acme")),
  },
  {
    // One value holds all three: the first name within 2000 characters of
    // each token is Acme's, so all three are "acme", each replacing the last.
    name: "auth login chrome: workspaces from a Snappy-compressed table", args: ["auth", "login", "chrome"],
    files: { [`${CHROME}/Local State`]: LOCAL_STATE }, build: (h) => chromeSessions(h, "Default", [ACME, GLOBEX, INITECH], "ldb"),
    check: all(exits(0), has("stdout", 'Added workspace "acme": Acme  (identity: alice@example.com)\nAdded workspace "acme"')),
  },
  {
    name: "auth login chrome: workspaces far apart in a table, each its own name or subdomain", args: ["auth", "login", "chrome"],
    build: (h) => put(h, `${CHROME}/Default/Local Storage/leveldb/000005.ldb`, ldb([
      [`${KEY}1`, `\x01${localConfig([ACME])}`], [`${KEY}2`, "z".repeat(4500)], [`${KEY}3`, `\x01${localConfig([GLOBEX])}`], [`${KEY}4`, "q".repeat(4500)], [`${KEY}5`, `\x01${localConfig([INITECH])}`],
    ])),
    check: all(has("stdout", 'Added workspace "globex-corp": Globex Corp'), has("stdout", 'Added workspace "initech-hq": Initech Hq')),
  },
  {
    name: "auth login chrome: a table that is not one is read as it is", args: ["auth", "login", "chrome"],
    build: (h) => put(h, `${CHROME}/Default/Local Storage/leveldb/000007.ldb`, `junk ${localConfig([ACME])} junk`), check: has("stdout", "(identity: Default)"),
  },
  {
    name: "auth login chrome: two profiles, off a terminal", args: ["auth", "login", "chrome"],
    files: { [`${CHROME}/Local State`]: LOCAL_STATE }, build: (h) => { chromeSessions(h, "Default", [ACME]); chromeSessions(h, "Profile 1", [GLOBEX]); },
    check: all(exits(1), has("stderr", 'slack auth login chrome --profile "alice@example.com"'), has("stderr", '--profile "Profile 1"')),
  },
  ...[["--profile", "alice@example.com"], ["-p", "1"], ["-p", "Profile 1"], ["--profile=Profile 2"]].map((p) => ({
    name: `auth login chrome ${p.join(" ")}`, args: ["auth", "login", "chrome", ...p],
    files: { [`${CHROME}/Local State`]: LOCAL_STATE },
    build: (h: string) => { chromeSessions(h, "Default", [ACME]); chromeSessions(h, "Profile 1", [GLOBEX, INITECH]); chromeSessions(h, "Profile 2", [{ n: 4, name: "Hooli", url: "https://hooli.slack.com/" }]); },
    check: exits(0),
  })),
  {
    name: "auth login chrome -p: no session there", args: ["auth", "login", "chrome", "-p", "nobody@example.com"],
    files: { [`${CHROME}/Local State`]: LOCAL_STATE }, build: (h) => { chromeSessions(h, "Default", [ACME]); chromeSessions(h, "Profile 1", [GLOBEX, INITECH]); },
    check: all(exits(1), has("stderr", "  - Work  [Profile 1]  (2 workspaces)"), has("stderr", "(1 workspace)")),
  },
  {
    name: "auth login chrome --profile \"\": as if not given", args: ["auth", "login", "chrome", "--profile", ""],
    build: (h) => { chromeSessions(h, "Default", [ACME]); chromeSessions(h, "Profile 3", [GLOBEX]); }, check: exits(1),
  },
  {
    name: "auth login chrome: added to the profiles there, the identity's cookie kept", args: ["auth", "login", "chrome"],
    files: { [`${CHROME}/Local State`]: LOCAL_STATE, ...profiles({}, { "alice@example.com": { cookie: COOKIE, source: "chrome:Default" } }) },
    build: (h) => chromeSessions(h, "Default", [ACME, GLOBEX]), check: has("stdout", 'Added workspace "acme"'),
  },
  {
    name: "auth login chrome: names from Preferences, then the folder", args: ["auth", "login", "chrome", "-p", "Profile 9"],
    files: { [`${CHROME}/Local State`]: "{not json", [`${CHROME}/Profile 9/Preferences`]: JSON.stringify({ profile: { name: "Nick", user_name: "nick@example.com" } }), [`${CHROME}/Profile 8/Preferences`]: "null" },
    build: (h) => { chromeSessions(h, "Profile 9", [ACME]); chromeSessions(h, "Profile 8", [GLOBEX]); }, check: has("stdout", "(identity: Nick (nick@example.com))"),
  },
  {
    name: "auth login chrome: Local State with neither name nor email, no Preferences", args: ["auth", "login", "chrome"],
    files: { [`${CHROME}/Local State`]: JSON.stringify({ profile: { info_cache: { Default: { name: "", user_name: null } } } }) },
    build: (h) => chromeSessions(h, "Default", [ACME]), check: has("stdout", "(identity: Default)"),
  },
  {
    name: "auth login chrome: XDG_CONFIG_HOME", args: ["auth", "login", "chrome"], env: { XDG_CONFIG_HOME: "{home}/xdg" },
    build: (h) => put(h, "xdg/google-chrome/Default/Local Storage/leveldb/000003.log", log(KEY, localConfig([ACME]))), check: LINUX ? exits(0) : () => {},
  },
  {
    name: "auth login chrome: a longer token wins; a short one, and one without a team, are passed over", args: ["auth", "login", "chrome"],
    build: (h) => {
      put(h, `${CHROME}/Default/Local Storage/leveldb/000003.log`, Buffer.concat([
        log(KEY, localConfig([{ ...ACME, token: tok(1) }])),
        log(KEY, `{"token":"xoxc-1000000001-short"} {"token":"xoxc--${"b".repeat(60)}"} {"token":"${tok(1, "z")}zz","url":"https://acme-two.slack.com/"}`),
      ]));
    },
    check: has("stdout", "Added workspace \"acme\""),
  },
  {
    name: "auth login chrome: a name found by the team id elsewhere, mojibake and all", args: ["auth", "login", "chrome"],
    build: (h) => put(h, `${CHROME}/Default/Local Storage/leveldb/000003.log`, log(KEY, `"team_name":"東京 Team","id":"1000000005" ${"x".repeat(3000)} {"token":"${tok(5)}"}`)),
    check: exits(0),
  },
  {
    name: "auth login chrome: a name found by the URL's subdomain", args: ["auth", "login", "chrome"],
    build: (h) => put(h, `${CHROME}/Default/Local Storage/leveldb/000003.log`, log(KEY, `"name":"Umbrella Inc" umbrella ${"y".repeat(2500)} {"token":"${tok(6)}","url":"https://umbrella.slack.com/"}`)),
    check: has("stdout", ": Umbrella Inc"),
  },
  { name: "auth login chrome: a leveldb that is a file", args: ["auth", "login", "chrome"], build: (h) => put(h, `${CHROME}/Default/Local Storage/leveldb`, "x"), check: exits(1) },
];

// ─────────────────────────────── auth cookie ───────────────────────────────

const chromeDefault = (rows: Row[], rel = "Default/Network/Cookies") => (h: string) => chromeCookies(h, `${CHROME}/${rel}`, rows);

const COOKIE_CASES: Case[] = [
  { name: "auth cookie: no workspaces", args: ["auth", "cookie", "--yes"], check: all(exits(1), has("stderr", "No workspaces configured")) },
  { name: "auth cookie: off a terminal, without --yes", args: ["auth", "cookie"], files: profiles(), check: all(exits(1), has("stderr", "requires confirmation")) },
  { name: "auth cookie --yes: no Chrome", args: ["auth", "cookie", "--yes"], files: profiles(), check: has("stderr", "(scanned 0 profiles)") },
  { name: "auth chrome -w: not a workspace", args: ["auth", "chrome", "-w", "nope", "--yes"], files: TWO, check: all(exits(1), has("stderr", 'Workspace "nope" not found. Available: acme, other')) },
  { name: "auth cookie: a bot workspace, and the user ones", args: ["auth", "cookie", "-w", "bot", "--yes"], files: BOT, check: all(exits(1), has("stderr", "slack auth chrome -w acme")) },
  { name: "auth cookie: a bot workspace alone", args: ["auth", "cookie"], files: { [PROFILES_JSON]: JSON.stringify({ profiles: { bot: { token: "xoxb-1", team: "B" } } }) }, check: has("stderr", "Import your Slack desktop user session") },
  ...linuxOnly([
    {
      name: "auth cookie --yes: a v10 cookie (peanuts), saved", args: ["auth", "cookie", "--yes"], files: profiles(),
      build: chromeDefault([{ enc: linuxCookie(COOKIE) }]), check: all(exits(0), has("stdout", "Found session in Chrome profile: Default"), has("stdout", 'Saved xoxd cookie to workspace "acme"')),
    },
    {
      name: "auth cookie --yes: newer Chrome's host hash before the value", args: ["auth", "cookie", "--yes"], files: { ...profiles(), [`${CHROME}/Local State`]: LOCAL_STATE },
      build: chromeDefault([{ host: "app.slack.com", enc: linuxCookie(COOKIE, { hashed: true, host: "app.slack.com" }) }]), check: has("stdout", "Person 1 (alice@example.com)"),
    },
    {
      name: "auth cookie --yes: a hash of another host is not the value", args: ["auth", "cookie", "--yes"], files: profiles(),
      build: chromeDefault([{ host: "app.slack.com", enc: linuxCookie(COOKIE, { hashed: true, host: "other.com" }) }]), check: exits(1),
    },
    {
      name: "auth cookie --yes: v11, through secret-tool", args: ["auth", "cookie", "--yes"], ...secretTool(), files: { ...secretTool().files, ...profiles() },
      build: chromeDefault([{ enc: linuxCookie(COOKIE, { version: "v11" }) }]), check: all(exits(0), (o) => expect(o.files["secret-tool.calls"]).toBe("lookup application chrome\n")),
    },
    {
      name: "auth cookie --yes: v11 without a key, in two profiles", args: ["auth", "cookie", "--yes"], ...secretTool(false), files: { ...secretTool(false).files, ...profiles() },
      build: (h) => { chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie(COOKIE, { version: "v11" }) }]); chromeCookies(h, `${CHROME}/Profile 1/Cookies`, [{ enc: linuxCookie(COOKIE, { version: "v11" }) }]); },
      check: all(exits(1), has("stderr", "Failed: Chrome v11 cookie key is unavailable"), (o) => expect(o.files["secret-tool.calls"]).toBe("lookup application chrome\nlookup application chrome\n")),
    },
    {
      name: "auth cookie --yes: v11 without secret-tool, but a v10 profile", args: ["auth", "cookie", "--yes"], files: profiles(), env: { PATH: `{home}/nothing:${process.env.PATH ?? ""}` },
      build: (h) => { chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie(COOKIE, { version: "v11" }) }]); chromeCookies(h, `${CHROME}/Profile 1/Network/Cookies`, [{ enc: linuxCookie(COOKIE) }]); },
      check: has("stdout", "Found 1 Slack session across 2 Chrome profiles:"),
    },
    { name: "auth cookie --yes: v20 is refused", args: ["auth", "cookie", "--yes"], files: profiles(), build: chromeDefault([{ enc: Buffer.from("v20xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx") }]), check: has("stderr", "Failed: Chrome cookie uses unsupported v20 app-bound encryption.") },
    { name: "auth cookie --yes: a plaintext value", args: ["auth", "cookie", "--yes"], files: profiles(), build: chromeDefault([{ value: COOKIE }]), check: exits(0) },
    { name: "auth cookie --yes: a plaintext value that is not xoxd", args: ["auth", "cookie", "--yes"], files: profiles(), build: chromeDefault([{ value: "nope" }]), check: exits(1) },
    { name: "auth cookie --yes: an unknown prefix", args: ["auth", "cookie", "--yes"], files: profiles(), build: chromeDefault([{ enc: Buffer.from("x99abc") }]), check: exits(1) },
    { name: "auth cookie --yes: a value that does not decrypt", args: ["auth", "cookie", "--yes"], files: profiles(), build: chromeDefault([{ enc: Buffer.concat([Buffer.from("v10"), Buffer.alloc(32, 9)]) }]), check: exits(1) },
    { name: "auth cookie --yes: the older Cookies file", args: ["auth", "cookie", "--yes"], files: profiles(), build: chromeDefault([{ enc: linuxCookie(COOKIE) }], "Default/Cookies"), check: exits(0) },
    { name: "auth cookie --yes: rows only in the write-ahead log", args: ["auth", "cookie", "--yes"], files: profiles(), build: (h) => chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie(COOKIE) }], { wal: true }), check: exits(0) },
    { name: "auth cookie --yes: not a cookie database", args: ["auth", "cookie", "--yes"], files: { ...profiles(), [`${CHROME}/Default/Network/Cookies`]: "not sqlite" }, check: exits(1) },
    { name: "auth cookie --yes: no cookies table", args: ["auth", "cookie", "--yes"], files: profiles(), build: (h) => chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie(COOKIE) }], { table: "other" }), check: exits(1) },
    {
      name: "auth cookie --yes: other hosts and names are not Slack's d", args: ["auth", "cookie", "--yes"], files: profiles(),
      build: chromeDefault([{ host: "notslack.com", enc: linuxCookie("xoxd-wrong") }, { host: ".slack.com", name: "x", enc: linuxCookie("xoxd-wrong") }, { host: "slack.com", enc: linuxCookie(COOKIE) }]), check: exits(0),
    },
    {
      name: "auth cookie --yes: an identity's workspace, the cookie shared", args: ["auth", "cookie", "--yes", "-w", "work"],
      files: profiles({ work: { token: tok(2), team: "Work", identity: "alice@example.com" } }, { "alice@example.com": { cookie: "xoxd-old", source: "chrome:Default" } }), build: chromeDefault([{ enc: linuxCookie(COOKIE) }]),
      check: has("stdout", 'workspace "work"'),
    },
    {
      name: "auth cookie --yes: the active workspace", args: ["auth", "cookie", "--yes"], files: { ...TWO, "work/.slack-cli/workspace": "other" },
      build: chromeDefault([{ enc: linuxCookie(COOKIE) }]), check: has("stdout", "Using active workspace: other"),
    },
    {
      name: "auth cookie --yes: two profiles with a cookie, the choice piped", args: ["auth", "cookie", "--yes"], files: { ...profiles(), [`${CHROME}/Local State`]: LOCAL_STATE }, stdin: "2\n",
      build: (h) => { chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie("xoxd-one") }]); chromeCookies(h, `${CHROME}/Profile 2/Network/Cookies`, [{ enc: linuxCookie("xoxd-two") }]); },
      check: all(exits(0), has("stdout", "Found 2 Slack sessions across 2 Chrome profiles:\n  1) Person 1 (alice@example.com)  [Default]\n  2) bob@example.com  [Profile 2]")),
    },
    {
      name: "auth cookie --yes: one cookie of two profiles, Enter takes it", args: ["auth", "cookie", "--yes"], files: profiles(), stdin: "\n",
      build: (h) => { chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie(COOKIE) }]); mkdirSync(join(h, CHROME, "Profile 1"), { recursive: true }); },
      check: all(exits(0), has("stdout", "Choice [1-1] [Enter=1]: ")),
    },
    {
      name: "auth cookie --yes: a choice, with stdin at its end", args: ["auth", "cookie", "--yes"], files: profiles(),
      build: (h) => { chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie("xoxd-one") }]); chromeCookies(h, `${CHROME}/Profile 1/Network/Cookies`, [{ enc: linuxCookie("xoxd-two") }]); },
      check: all(exits(0), no("Saved xoxd")),
    },
    {
      name: "auth cookie --yes: an invalid choice", args: ["auth", "cookie", "--yes"], files: profiles(), stdin: "3\n",
      build: (h) => { chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie("xoxd-one") }]); chromeCookies(h, `${CHROME}/Profile 1/Network/Cookies`, [{ enc: linuxCookie("xoxd-two") }]); },
      check: all(exits(1), has("stderr", "Invalid choice.")),
    },
    {
      name: "auth cookie: the workspace chosen from stdin, then --yes", args: ["auth", "cookie", "--yes"], files: TWO, stdin: "2\n",
      build: chromeDefault([{ enc: linuxCookie(COOKIE) }]), check: all(exits(0), has("stdout", "  1) acme  (Acme)\n  2) other  (Other)\nChoice: "), has("stdout", 'workspace "other"')),
    },
    { name: "auth cookie: the workspace choice, stdin at its end", args: ["auth", "cookie", "--yes"], files: TWO, check: all(exits(0), has("stdout", "Choice: ")) },
    { name: "auth cookie: a workspace choice that is not one", args: ["auth", "cookie", "--yes"], files: TWO, stdin: "x\n", check: all(exits(1), has("stderr", "Invalid choice.")) },
  ]),
];

// ─────────────────────────────── auth firefox ───────────────────────────────

const PROFILES_INI = "[Install0000000000000000]\nDefault=abc123.default-release\n\n[Profile1]\nName=default\nIsRelative=1\nPath=xyz789.default\n\n[Profile0]\r\nNAME = default-release\r\nIsRelative=1\r\nPath=Profiles/abc123.default-release\r\nDefault=1\r\n\n[General]\nVersion=2\n";
const ffOne = (h: string) => firefoxCookies(h, `${FIREFOX}/abc123.default-release/cookies.sqlite`, [{ value: COOKIE }]);
const ffTwo = (h: string) => { ffOne(h); firefoxCookies(h, `${FIREFOX}/xyz789.default/cookies.sqlite`, [{ host: "app.slack.com", value: "xoxd-two" }]); };

const FIREFOX_CASES: Case[] = [
  { name: "auth firefox: no workspaces", args: ["auth", "firefox", "--yes"], check: all(exits(1), has("stderr", "No workspaces configured")) },
  { name: "auth firefox: off a terminal, without --yes", args: ["auth", "firefox"], files: profiles(), check: has("stderr", "requires confirmation") },
  { name: "auth login firefox --yes: --yes is not passed on", args: ["auth", "login", "firefox", "--yes"], files: profiles(), build: ffOne, check: all(exits(1), has("stderr", "requires confirmation")) },
  { name: "auth firefox --yes: no Firefox", args: ["auth", "firefox", "--yes"], files: profiles(), check: all(exits(1), has("stderr", "No Slack session found in Firefox.")) },
  {
    name: "auth firefox --yes: one profile, named by profiles.ini", args: ["auth", "firefox", "--yes"], files: { ...profiles(), [`${FIREFOX}/profiles.ini`]: PROFILES_INI }, build: ffOne,
    check: all(exits(0), has("stdout", "Found session in Firefox profile: default-release")),
  },
  { name: "auth firefox --yes: no profiles.ini", args: ["auth", "firefox", "--yes"], files: profiles(), build: ffOne, check: has("stdout", "profile: abc123.default-release") },
  {
    name: "auth firefox --yes: two, the choice piped", args: ["auth", "firefox", "--yes"], files: { ...profiles(), [`${FIREFOX}/profiles.ini`]: PROFILES_INI }, stdin: "2\n", build: ffTwo,
    check: has("stdout", "Multiple Firefox profiles have a Slack session. Choose one:"),
  },
  { name: "auth firefox --yes: two, an invalid choice", args: ["auth", "firefox", "--yes"], files: profiles(), stdin: "0\n", build: ffTwo, check: exits(1) },
  {
    name: "auth firefox --yes: not xoxd, other hosts, other names", args: ["auth", "firefox", "--yes"], files: profiles(),
    build: (h) => { firefoxCookies(h, `${FIREFOX}/p1/cookies.sqlite`, [{ value: "nope" }]); firefoxCookies(h, `${FIREFOX}/p2/cookies.sqlite`, [{ host: "slack.co", value: COOKIE }, { name: "dd", value: COOKIE }]); firefoxCookies(h, `${FIREFOX}/p3/cookies.sqlite`, [{ host: "slack.com", value: COOKIE }]); },
    check: has("stdout", "profile: p3"),
  },
  { name: "auth firefox --yes: not a database", args: ["auth", "firefox", "--yes"], files: { ...profiles(), [`${FIREFOX}/p/cookies.sqlite`]: "nope" }, check: exits(1) },
  ...linuxOnly([
    { name: "auth firefox --yes: the snap's profiles", args: ["auth", "firefox", "--yes"], files: profiles(), build: (h: string) => firefoxCookies(h, "snap/firefox/common/.mozilla/firefox/s1/cookies.sqlite", [{ value: COOKIE }]), check: exits(0) },
    {
      name: "auth firefox --yes: flatpak's, after the others", args: ["auth", "firefox", "--yes", "-w", "acme"], files: profiles(), stdin: "2\n",
      build: (h: string) => { ffOne(h); firefoxCookies(h, ".var/app/org.mozilla.firefox/.mozilla/firefox/f1/cookies.sqlite", [{ value: "xoxd-flat" }]); }, check: has("stdout", "[f1]"),
    },
  ]),
  { name: "auth firefox --yes -w other", args: ["auth", "firefox", "--yes", "-w", "other"], files: TWO, build: ffOne, check: has("stdout", 'workspace "other"') },
  {
    name: "auth firefox --yes: an identity's workspace", args: ["auth", "firefox", "--yes"],
    files: { [PROFILES_JSON]: JSON.stringify({ profiles: { w: { token: tok(1), team: "W", identity: "me" } } }) }, build: ffOne, check: exits(0),
  },
];

// ─────────────────────────────── auth login --from-* ───────────────────────────────

const desktop = (teams: Team[], rel = `${SLACK_APP}/Local Storage/leveldb/000003.log`) => (h: string) => put(h, rel, log(KEY, localConfig(teams)));

const FROM: Case[] = [
  { name: "login --from-desktop: no Slack app", args: ["login", "--from-desktop"], check: all(exits(1), has("stderr", "Slack desktop app LevelDB not found at:\n  <tmp>/home/")) },
  { name: "login --from-desktop: the app, no sessions", args: ["login", "--from-desktop"], files: { [`${SLACK_APP}/Local Storage/leveldb/LOG`]: "x" }, check: has("stderr", "No sessions found.") },
  {
    name: "login --from-desktop: sessions in a Snappy table and a log", args: ["login", "--from-desktop"],
    build: (h) => { put(h, `${SLACK_APP}/Local Storage/leveldb/000005.ldb`, ldb([[KEY, `\x01${localConfig([GLOBEX])}`]])); desktop([ACME, INITECH])(h); },
    check: has("stdout", "Run: slack auth ls"),
  },
  {
    name: "login --from-desktop: a session, no cookie", args: ["login", "--from-desktop"], build: desktop([ACME]),
    check: all(exits(0), has("stdout", 'Added workspace "acme": Acme\n\nRun: slack auth use -g acme')),
  },
  {
    name: "auth login --from-desktop: two sessions, listed after the profiles there", args: ["auth", "login", "--from-desktop"], files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" },
    build: desktop([ACME, GLOBEX]), check: all(has("stdout", "Currently logged in:"), has("stdout", "Run: slack auth ls   then: slack auth use -g <name>")),
  },
  ...linuxOnly([
    { name: "login --from-desktop: the snap's app", args: ["login", "--from-desktop"], build: desktop([ACME], "snap/slack/current/.config/Slack/Local Storage/leveldb/000003.log"), check: exits(0) },
    { name: "login --from-desktop: flatpak's app", args: ["login", "--from-desktop"], build: desktop([GLOBEX], ".var/app/com.slack.Slack/config/Slack/Local Storage/leveldb/000003.log"), check: exits(0) },
    {
      name: "login --from-firefox --yes: the desktop token and Firefox's cookie", args: ["login", "--from-firefox", "--yes"],
      build: (h) => { desktop([ACME])(h); ffOne(h); }, check: all(has("stdout", "Found Slack session cookie in Firefox profile: abc123.default-release"), has("stdout", "+ xoxd cookie")),
    },
    {
      name: "login --from-chrome --from-desktop --yes: Chrome's cookie", args: ["login", "--from-chrome", "--from-desktop", "--yes"],
      build: (h) => { desktop([ACME])(h); chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie(COOKIE) }]); }, check: has("stdout", "in Chrome profile: Default"),
    },
    {
      name: "login --from-desktop --from-all --yes: two browsers, no cookie chosen", args: ["login", "--from-desktop", "--from-all", "--yes"],
      build: (h) => { desktop([ACME])(h); ffOne(h); chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie(COOKIE) }]); },
      check: all(has("stdout", "Multiple browser sessions found."), has("stdout", "Desktop session needs an xoxd cookie on Linux.")),
    },
    {
      name: "login --from-desktop --from-chrome --yes: Chrome's error, said and passed over", args: ["login", "--from-desktop", "--from-chrome", "--yes"],
      build: (h) => { desktop([ACME])(h); chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: Buffer.from("v20zzzzzzzzzzzzzzzz") }]); }, check: has("stderr", "unsupported v20"),
    },
    { name: "login --from-firefox --yes: no browser cookie", args: ["login", "--from-firefox", "--yes"], build: desktop([ACME]), check: has("stdout", "needs an xoxd cookie") },
    {
      name: "login --from-chrome --yes: Chrome's sessions and cookies", args: ["login", "--from-chrome", "--yes"], files: { [`${CHROME}/Local State`]: LOCAL_STATE },
      build: (h) => { chromeSessions(h, "Default", [ACME]); chromeSessions(h, "Profile 1", [GLOBEX]); chromeCookies(h, `${CHROME}/Profile 1/Network/Cookies`, [{ enc: linuxCookie(COOKIE) }]); },
      check: all(exits(0), has("stdout", 'Added workspace "globex-corp": Globex Corp + xoxd cookie')),
    },
    { name: "login --from-chrome --yes: no Chrome", args: ["login", "--from-chrome", "--yes"], check: all(exits(1), has("stderr", "Chrome profile directory was not found.")) },
    { name: "login --from-chrome --yes: Chrome without sessions", args: ["login", "--from-chrome", "--yes"], files: { [`${CHROME}/Local State`]: "{}" }, check: has("stderr", "No Slack session token found in Chrome profiles.") },
    {
      name: "login --from-chrome --yes: one workspace in two profiles", args: ["login", "--from-chrome", "--yes"],
      build: (h) => { chromeSessions(h, "Default", [ACME]); chromeSessions(h, "Profile 1", [ACME]); }, check: has("stderr", "More than one Chrome profile has a token for the same workspace."),
    },
    {
      name: "login --from-all --yes: no desktop app, Chrome's sessions, Firefox's one cookie", args: ["login", "--from-all", "--yes"],
      build: (h) => { chromeSessions(h, "Default", [ACME, GLOBEX]); ffOne(h); }, check: all(has("stderr", "Scanning Slack desktop app..."), has("stdout", "Acme + xoxd cookie")),
    },
    {
      name: "login --from-all --yes: the desktop app there", args: ["login", "--from-all", "--yes"],
      build: (h) => { desktop([INITECH])(h); ffTwo(h); }, check: has("stdout", 'Added workspace "initech-hq": Initech Hq'),
    },
  ]),
];

// ─────────────────────────────── auth app, piped ───────────────────────────────

const APP: Case[] = [
  { name: "auth app: stdin at its end, the question left open", args: ["auth", "app"], check: all(exits(0), (o) => expect(o.stdout.endsWith("\n\nChoice [1/2, Enter=1]: ")).toBe(true)) },
  { name: "auth app --bot: the manifest, then the token's question", args: ["auth", "app", "--bot"], check: all(exits(0), has("stdout", '"bot": [')) },
  { name: "auth app --no-bot", args: ["auth", "app", "--no-bot"], check: has("stdout", '"user": [') },
  { name: "auth app --bot --bot", args: ["auth", "app", "--bot", "--bot"], check: has("stdout", '"bot": [') },
  { name: "auth app: the kind piped, the rest of stdin lost", args: ["auth", "app"], stdin: "2\nxoxb-1\n", check: all(exits(0), has("stdout", "Paste your token: ")) },
  { name: "auth app --bot: no token", args: ["auth", "app", "--bot"], stdin: "  \n", check: all(exits(1), has("stderr", "No token provided.")) },
  { name: "auth app --bot: the wrong kind", args: ["auth", "app", "--bot"], stdin: "xoxp-short-token\n", check: has("stderr", "Expected a xoxb- token, got: xoxp-short...") },
  { name: "auth app --bot: a token, then stdin has ended", args: ["auth", "app", "--bot"], stdin: "xoxb-new\n", fixtures: AUTH, check: all(exits(1), has("stderr", "Verifying token...\nreadline was closed")) },
  { name: "auth app --bot: the last line unended", args: ["auth", "app", "--bot"], stdin: "xoxb-new", fixtures: AUTH, check: exits(0) },
  { name: "auth app: CRLF", args: ["auth", "app"], stdin: "2\r\n", check: has("stdout", "Note: bot tokens") },
  { name: "auth app --bot: Slack's error", args: ["auth", "app", "--bot"], stdin: "xoxb-new\n", fixtures: { "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stderr", "Slack error on auth.test?: invalid_auth") },
  { name: "auth app --bot: not JSON", args: ["auth", "app", "--bot"], stdin: "xoxb-new\n", fixtures: { "auth.test": { __raw: "<html>" } }, check: has("stderr", "is not JSON") },
  { name: "auth app --bot: null", args: ["auth", "app", "--bot"], stdin: "xoxb-new\n", fixtures: { "auth.test": { __raw: "null" } }, check: has("stderr", "null is not an object") },
  { name: "auth app --bot: nothing listening", args: ["auth", "app", "--bot"], stdin: "xoxb-new\n", env: { SLACK_API_BASE: "http://127.0.0.1:1/api" }, check: has("stderr", "no answer from http://127.0.0.1:1") },
  { name: "auth app --bot: a team that is not a string", args: ["auth", "app", "--bot"], stdin: "xoxb-new\n", fixtures: { "auth.test": { ok: true, team: 5 } }, check: has("stderr", "s.toLowerCase is not a function") },
];

// ─────────────────────────────── on a terminal ───────────────────────────────

const ENTER = "\r";
const TERMINAL: Case[] = [
  {
    name: "terminal: auth app, every question answered, saved to profiles.json", args: ["auth", "app"], fixtures: AUTH,
    typed: [["Choice [1/2, Enter=1]: ", `1${ENTER}`], ["Paste your token: ", `xoxp-new${ENTER}`], ["Workspace name [acme]: ", ENTER], ["Choice [1/2/3/4, Enter=1]: ", `4${ENTER}`]],
    check: all(exits(0), has("stdout", 'Saved workspace "acme" to profiles.json: Acme (me)'), modeIs(PROFILES_JSON, "600")),
  },
  {
    name: "terminal: auth app --bot, a name typed, ./.env.local", args: ["auth", "app", "--bot"], fixtures: AUTH,
    typed: [["Paste your token: ", `xoxb-new${ENTER}`], ["Workspace name [acme]: ", `mine${ENTER}`], ["Choice [1/2/3/4, Enter=1]: ", ENTER]],
    check: all(exits(0), has("stdout", "Saved token to <tmp>/home/work/.env.local"), modeIs("work/.env.local", "600")),
  },
  {
    name: "terminal: auth app, ./.slack-hub/.env.local", args: ["auth", "app"], fixtures: AUTH, files: { "work/.slack-hub/.env.local": "OTHER=1\nSLACK_TOKEN=old\n" },
    typed: [["Choice [1/2, Enter=1]: ", ENTER], ["Paste your token: ", `xoxp-new${ENTER}`], ["Workspace name [acme]: ", ENTER], ["Choice [1/2/3/4, Enter=1]: ", `2${ENTER}`]], check: exits(0),
  },
  {
    name: "terminal: auth app, ~/.slack-hub/.env.local", args: ["auth", "app"], fixtures: AUTH,
    typed: [["Choice [1/2, Enter=1]: ", ENTER], ["Paste your token: ", `xoxp-new${ENTER}`], ["Workspace name [acme]: ", ENTER], ["Choice [1/2/3/4, Enter=1]: ", `3${ENTER}`]], check: has("stdout", "<tmp>/home/.slack-hub/.env.local"),
  },
  { name: "terminal: auth app, Ctrl+C", args: ["auth", "app"], typed: [["Choice [1/2, Enter=1]: ", "\x03"]], check: all(exits(1), has("stdout", "Aborted with Ctrl+C")) },
  { name: "terminal: auth app, Ctrl+D on an empty line", args: ["auth", "app"], typed: [["Choice [1/2, Enter=1]: ", "\x04"]], check: has("stdout", "Aborted with Ctrl+D") },
  {
    name: "terminal: auth app, editing the line", args: ["auth", "app", "--bot"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } },
    typed: [["Paste your token: ", `xoxb-nexw\x7f\x7fw\x1b[D\x1b[C\x01\x05\x1bb\x1bf\x0b\x15xoxb-ab\x1b[3~${ENTER}`]], check: all(exits(1), (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxb-ab")),
  },
  {
    name: "terminal: auth app, keys arriving one by one", args: ["auth", "app", "--bot"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } },
    typed: [["Paste your token: ", "x"], ["x", "o"], ["o", "x"], ["x", "b"], ["b", "-"], ["-", "1"], ["1", "\x1b[D"], ["\x1b[1D", "2"], ["2", ENTER]], check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxb-21"),
  },
  {
    name: "terminal: auth app, the history and undo", args: ["auth", "app"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } },
    typed: [["Choice [1/2, Enter=1]: ", `xoxp-hist${ENTER}`], ["Paste your token: ", "abc\x1f\x1f\x1e\x1b[A\x1b[B\x1b[A" + ENTER]], check: exits(1),
  },
  {
    name: "terminal: auth app, the kill ring", args: ["auth", "app", "--bot"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } },
    typed: [["Paste your token: ", `one two\x15xoxb-\x19\x1by\x17\x19${ENTER}`]], check: exits(1),
  },
  {
    name: "terminal: auth app, auth.test's error", args: ["auth", "app", "--bot"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } },
    typed: [["Paste your token: ", `xoxb-new${ENTER}`]], check: all(exits(1), has("stdout", "Slack error on auth.test?: invalid_auth")),
  },
  {
    name: "terminal: wide characters, then backspace, home and end, Ctrl+L", args: ["auth", "app", "--bot"], fixtures: AUTH,
    typed: [["Paste your token: ", `xoxb-new${ENTER}`], ["Workspace name [acme]: ", `日本語\x7f\x1b[H\x1b[Fé\x1bOH\x0c\x1bOF${ENTER}`], ["Choice [1/2/3/4, Enter=1]: ", `4${ENTER}`]],
    check: has("stdout", 'Saved workspace "日本é"'),
  },
  {
    name: "terminal: an emoji, deleted by Ctrl+H, a tab kept", args: ["auth", "app", "--bot"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } },
    // A character past U+00FF: bun's fetch refuses the header, so no request.
    typed: [["Paste your token: ", `xoxb-a\tb😀😀\x08${ENTER}`]], check: all(exits(1), has("stdout", "Slack request failed on auth.test?: no answer from <mock>"), (o) => expect(o.requests).toEqual([])),
  },
  {
    name: "terminal: latin1 in the token is sent a byte each", args: ["auth", "app", "--bot"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } },
    typed: [["Paste your token: ", `xoxb-ü·ÿ${ENTER}`]], check: (o) => expect(o.requests[0]?.auth).toBeTruthy(),
  },
  {
    name: "terminal: a tab in the token is sent", args: ["auth", "app", "--bot"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } },
    typed: [["Paste your token: ", `xoxb-a\tb${ENTER}`]], check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxb-a\tb"),
  },
  {
    name: "terminal: auth app with TERM=dumb", args: ["auth", "app"], env: { TERM: "dumb" },
    typed: [["Choice [1/2, Enter=1]: ", `2${ENTER}`], ["Paste your token: ", `nope${ENTER}`]], check: has("stdout", "Expected a xoxb- token"),
  },

  {
    name: "terminal: login, connect an existing app", args: ["login"], fixtures: AUTH, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "other" },
    typed: [["Choice [1/2/3/4/5]: ", `3${ENTER}`], ["Choice [1/2]: ", `2${ENTER}`], ["Paste your token: ", `xoxb-bot${ENTER}`], ["Workspace name [acme]: ", `acme-2${ENTER}`], ["Choice [1/2/3/4, Enter=1]: ", `4${ENTER}`]],
    check: all(exits(0), has("stdout", "Currently logged in:"), has("stdout", 'Saved workspace "acme-2"')),
  },
  { name: "terminal: login, a new user app", args: ["auth", "login"], typed: [["Choice [1/2/3/4/5]: ", `4${ENTER}`], ["Paste your token: ", ENTER]], check: has("stdout", "No token provided.") },
  { name: "terminal: login, a new bot app", args: ["login"], typed: [["Choice [1/2/3/4/5]: ", `5${ENTER}`], ["Paste your token: ", `xoxp-x${ENTER}`]], check: has("stdout", "Expected a xoxb- token") },
  { name: "terminal: login, not a choice", args: ["login"], typed: [["Choice [1/2/3/4/5]: ", `7${ENTER}`]], check: all(exits(1), has("stdout", 'Invalid choice: "7". Enter 1, 2, 3, 4, or 5.')) },
  { name: "terminal: login, Chrome", args: ["login"], files: { [`${CHROME}/Local State`]: LOCAL_STATE }, build: (h) => chromeSessions(h, "Default", [ACME]), typed: [["Choice [1/2/3/4/5]: ", `2${ENTER}`]], check: has("stdout", "(identity: alice@example.com)") },
  {
    name: "terminal: login, Chrome with two profiles", args: ["login"], files: { [`${CHROME}/Local State`]: LOCAL_STATE },
    build: (h) => { chromeSessions(h, "Default", [ACME]); chromeSessions(h, "Profile 1", [GLOBEX]); }, typed: [["Choice [1/2/3/4/5]: ", `2${ENTER}`], ["Choice [1-2]: ", `2${ENTER}`]], check: has("stdout", "(identity: Work)"),
  },
  { name: "terminal: auth login chrome, two profiles, not a choice", args: ["auth", "login", "chrome"], build: (h) => { chromeSessions(h, "Default", [ACME]); chromeSessions(h, "Profile 1", [GLOBEX]); }, typed: [["Choice [1-2]: ", `0${ENTER}`]], check: has("stdout", "Invalid choice.") },
  { name: "terminal: login, the desktop app, no browser read", args: ["login"], build: desktop([ACME]), typed: [["Choice [1/2/3/4/5]: ", `1${ENTER}`], ["[y/N]: ", `n${ENTER}`]], check: LINUX ? has("stdout", 'Added workspace "acme": Acme') : () => {} },
  {
    name: "terminal: login, the desktop app with Firefox's cookie, saved where asked", args: ["login"], build: (h) => { desktop([ACME])(h); ffOne(h); },
    fixtures: AUTH, typed: [["Choice [1/2/3/4/5]: ", `1${ENTER}`], ["[y/N]: ", `YES${ENTER}`], ["Choice [1/2/3/4, Enter=1]: ", `4${ENTER}`]],
    check: LINUX ? all(has("stdout", "Found workspace: Acme (+ xoxd cookie)"), (o) => expect(o.requests[0]?.cookie).toBe(`d=${COOKIE}`)) : () => {},
  },
  {
    name: "terminal: login, a desktop workspace whose name makes no slug: the name asked", args: ["login"],
    build: (h) => { desktop([{ n: 7, name: "東京", url: "https://tokyo.slack.com/" }])(h); ffOne(h); },
    fixtures: AUTH, typed: [["Choice [1/2/3/4/5]: ", `1${ENTER}`], ["[y/N]: ", `y${ENTER}`], ["Workspace name [acme]: ", `tokyo${ENTER}`], ["Choice [1/2/3/4, Enter=1]: ", `1${ENTER}`]],
    check: LINUX ? all(exits(0), has("stdout", "SLACK_TOKEN will be picked up")) : () => {},
  },
  { name: "terminal: login, the desktop app missing", args: ["login"], typed: [["Choice [1/2/3/4/5]: ", `1${ENTER}`]], check: has("stdout", "Slack desktop app LevelDB not found") },
  { name: "terminal: auth token --token \"\", the existing-app questions", args: ["auth", "token", "--token", ""], fixtures: AUTH, typed: [["Choice [1/2]: ", ENTER], ["Paste your token: ", `xoxp-t${ENTER}`], ["Workspace name [acme]: ", ENTER], ["Choice [1/2/3/4, Enter=1]: ", `4${ENTER}`]], check: has("stdout", 'Saved workspace "acme"') },
  { name: "terminal: login --from-firefox, asked first", args: ["login", "--from-firefox"], build: (h) => { desktop([ACME])(h); ffOne(h); }, typed: [["[y/N]: ", `y${ENTER}`]], check: LINUX ? has("stdout", "+ xoxd cookie") : () => {} },
  { name: "terminal: login --from-chrome, declined", args: ["login", "--from-chrome"], typed: [["[y/N]: ", ENTER]], check: has("stdout", "Browser profile scan cancelled.") },
  { name: "terminal: login --from-all, declined after the desktop app was not found", args: ["login", "--from-all"], typed: [["[y/N]: ", `no${ENTER}`]], check: has("stdout", "Browser profile scan cancelled.") },
  { name: "terminal: auth firefox, asked, declined", args: ["auth", "firefox"], files: profiles(), typed: [["[y/N]: ", `n${ENTER}`]], check: all(exits(0), has("stdout", "Browser profile scan cancelled.")) },
  { name: "terminal: auth login firefox, asked, two profiles", args: ["auth", "login", "firefox"], files: profiles(), build: ffTwo, typed: [["[y/N]: ", `y${ENTER}`], ["Choice: ", `1${ENTER}`]], check: has("stdout", "Saved xoxd cookie") },
  ...linuxOnly([{
    name: "terminal: auth cookie, the workspace, the consent, the profile", args: ["auth", "cookie"], files: TWO,
    build: (h: string) => { chromeCookies(h, `${CHROME}/Default/Network/Cookies`, [{ enc: linuxCookie("xoxd-one") }]); chromeCookies(h, `${CHROME}/Profile 1/Network/Cookies`, [{ enc: linuxCookie("xoxd-two") }]); },
    typed: [["Choice: ", `1${ENTER}`], ["[y/N]: ", `y${ENTER}`], ["Choice [1-2]: ", `2${ENTER}`]], check: has("stdout", 'Saved xoxd cookie to workspace "acme"'),
  }]),
];

// ─────────────────────────────── macOS ───────────────────────────────
// Written for a macOS runner (the Keychain is the `security` stub); skipped
// elsewhere, since the TypeScript reads macOS' paths only there.

const MAC_CASES: Case[] = !MAC ? [] : [
  {
    name: "macOS: auth cookie --yes, the Keychain's key", args: ["auth", "cookie", "--yes"], ...security({ "Chrome Safe Storage": MAC_PASSWORD }), files: { ...security({ "Chrome Safe Storage": MAC_PASSWORD }).files, ...profiles() },
    build: (h) => { chromeCookies(h, `${CHROME}/Default/Cookies`, [{ enc: macCookie(COOKIE, { embedded: true }) }]); chromeCookies(h, `${CHROME}/Profile 1/Cookies`, [{ enc: macCookie("xoxd-two") }]); }, stdin: "1\n",
    check: has("stdout", "macOS may show a dialog"),
  },
  { name: "macOS: auth cookie --yes, the Keychain refuses", args: ["auth", "cookie", "--yes"], ...security({}), files: { ...security({}).files, ...profiles() }, build: (h) => chromeCookies(h, `${CHROME}/Default/Cookies`, [{ enc: macCookie(COOKIE) }]), check: exits(1) },
  { name: "macOS: auth cookie --yes, a cookie that is not v10", args: ["auth", "cookie", "--yes"], ...security({ "Chrome Safe Storage": MAC_PASSWORD }), files: { ...security({ "Chrome Safe Storage": MAC_PASSWORD }).files, ...profiles() }, build: (h) => chromeCookies(h, `${CHROME}/Default/Cookies`, [{ value: COOKIE }]), check: has("stderr", "Unknown cookie encryption prefix.") },
  {
    name: "macOS: auth login chrome, the cookie captured", args: ["auth", "login", "chrome"], ...security({ "Chrome Safe Storage": MAC_PASSWORD }), files: { ...security({ "Chrome Safe Storage": MAC_PASSWORD }).files, [`${CHROME}/Local State`]: LOCAL_STATE },
    build: (h) => { chromeSessions(h, "Default", [ACME, GLOBEX]); chromeCookies(h, `${CHROME}/Default/Cookies`, [{ enc: macCookie(COOKIE) }]); }, check: has("stdout", "Captured xoxd cookie for alice@example.com"),
  },
  {
    name: "macOS: login --from-desktop, the app's own cookie", args: ["login", "--from-desktop"], ...security({ "Slack Safe Storage": "slack-secret" }), files: security({ "Slack Safe Storage": "slack-secret" }).files,
    build: (h) => { desktop([ACME])(h); chromeCookies(h, `${SLACK_APP}/Cookies`, [{ host: ".slack.com", enc: macCookie(COOKIE, { embedded: true, password: "slack-secret" }) }]); }, check: has("stdout", "+ xoxd cookie"),
  },
];

// ─────────────────────────────── odd states ───────────────────────────────
// What the readers once left to the JavaScript, read as JavaScript reads it.

const ODD: Case[] = [
  { name: "auth login chrome --profile twice: joined", args: ["auth", "login", "chrome", "--profile", "a", "--profile", "b"], files: { [`${CHROME}/Local State`]: LOCAL_STATE }, build: (h) => chromeSessions(h, "Default", [ACME]) },
  {
    name: "auth login chrome: an account that is not text", args: ["auth", "login", "chrome"],
    files: { [`${CHROME}/Local State`]: JSON.stringify({ profile: { info_cache: { Default: { user_name: 5 } } } }) }, build: (h) => chromeSessions(h, "Default", [ACME]),
  },
  {
    name: "auth firefox --yes: a profile folder named as an Object member", args: ["auth", "firefox", "--yes"], files: profiles(),
    build: (h) => firefoxCookies(h, `${FIREFOX}/constructor/cookies.sqlite`, [{ value: COOKIE }]),
  },
  {
    name: "auth firefox --yes: profiles.ini naming one", args: ["auth", "firefox", "--yes"], files: { ...profiles(), [`${FIREFOX}/profiles.ini`]: "[Profile0]\nName=x\nPath=__proto__\n" }, build: ffOne,
  },
  {
    name: "auth firefox --yes: two folders named as Object members", args: ["auth", "firefox", "--yes"], files: { ...profiles(), [`${FIREFOX}/profiles.ini`]: "[Profile0]\nName=Mine\nPath=toString\n" }, stdin: "2\n",
    build: (h) => { firefoxCookies(h, `${FIREFOX}/__proto__/cookies.sqlite`, [{ value: COOKIE }]); firefoxCookies(h, `${FIREFOX}/toString/cookies.sqlite`, [{ value: "xoxd-two" }]); },
  },
];

// The binary's own answer where the TypeScript's is bun's EBUSY on Windows:
// the same on every system.
const FIREFOX_NATIVE: NativeCase[] = [
  {
    name: "auth firefox --yes -w other: the cookie saved", args: ["auth", "firefox", "--yes", "-w", "other"], files: TWO, build: ffOne,
    expect: answers({ stdout: 'Scanning Firefox profiles for Slack session...\nFound session in Firefox profile: abc123.default-release\nSaved xoxd cookie to workspace "other".\nRTM WebSocket mode is now available: slack tail @you\n', exit: 0 }),
  },
  {
    name: "auth firefox --yes: two, the choice piped", args: ["auth", "firefox", "--yes", "-w", "other"], files: TWO, stdin: "2\n", build: ffTwo,
    expect: (o) => {
      answers({ stdout: o.stdout, exit: 0 })(o);
      expect(o.stdout).toContain("Multiple Firefox profiles have a Slack session. Choose one:\n");
      // Which profile is the second is the order the system lists them in.
      expect(o.stdout).toContain('Saved xoxd cookie to workspace "other".');
      expect(Object.entries(o.files).some(([k, v]) => k.endsWith("profiles.json") && v.includes('"cookie": "xoxd-'))).toBe(true);
    },
  },
];

// Only the override sends an invocation to the JavaScript now.
const HANDED_BACK: Route[] = [
  { name: "auth cookie: no-native override", args: ["auth", "cookie", "--yes"], files: profiles(), env: { SLACK_HUB_NO_NATIVE: "1" } },
];

// ─────────────────────────────── tests ───────────────────────────────

/** On macOS, Chrome's cookies and the desktop app's are read with the
 *  Keychain's password: every case gets a `security` that refuses (exit
 *  44) unless it brings its own, so that nothing here asks the runner's real
 *  Keychain. Elsewhere, the cases as they are. */
const KEYCHAIN_REFUSES = security({});
function noRealKeychain<T extends Setup>(cases: T[]): T[] {
  if (!MAC) return cases;
  return cases.map((c) => (c.files?.["bin/security"] ? c : {
    ...c,
    files: { ...KEYCHAIN_REFUSES.files, ...c.files },
    modes: { ...KEYCHAIN_REFUSES.modes, ...c.modes },
    env: { ...STUB_PATH, ...c.env },
  }));
}

/** On Windows bun keeps a cookies.sqlite it opened open after `db.close()`,
 *  so the TypeScript's `rmSync` of its copy throws EBUSY and every Firefox
 *  profile with a database ends the command there (exit 1). The binary
 *  reads it and goes on (`native: auth firefox`); these cases are not
 *  compared there. */
const EBUSY_ON_WINDOWS = "bun leaves the copied cookies.sqlite open: the TypeScript's rmSync throws EBUSY";
const bunHoldsTheDatabase = (cases: Case[]): Case[] =>
  cases.map((c) => (WIN && c.args.includes("firefox") && (c.build || Object.keys(c.files ?? {}).some((k) => k.endsWith("cookies.sqlite"))) ? { ...c, skip: { ...c.skip, win32: EBUSY_ON_WINDOWS } } : c));

/** On Windows the TypeScript finds no Chrome session, wherever the case put
 *  one: the outcomes are compared, the checks (written for what Linux and
 *  macOS find) are not. */
const onWindows = <T extends Case>(cases: T[]): T[] => (WIN ? cases.map((c) => withoutCheck(c) as T) : cases);

parity("parity: auth login chrome", onWindows(noRealKeychain(LOGIN_CHROME)));
parity("parity: auth cookie", onWindows(noRealKeychain(COOKIE_CASES)));
parity("parity: auth firefox and auth login firefox", onWindows(noRealKeychain(bunHoldsTheDatabase(FIREFOX_CASES))));
parity("parity: auth login --from-*", onWindows(noRealKeychain(FROM)));
parity("parity: auth app (prompts off a terminal)", noRealKeychain(APP));
parity("parity: what the readers read as JavaScript does", onWindows(noRealKeychain(bunHoldsTheDatabase(ODD))));
native("native: auth firefox, which on Windows the TypeScript ends at EBUSY", noRealKeychain(FIREFOX_NATIVE));
parity("parity: macOS' Keychain", MAC_CASES);
// JSON that JSON.parse reads and serde_json alone does not: read here too.
parity("parity: auth login chrome, what JavaScript itself decides", browsersOnWindows(noRealKeychain([
  {
    name: "auth login chrome: a Local State JSON.parse reads and serde_json does not", args: ["auth", "login", "chrome"],
    files: { [`${CHROME}/Local State`]: '{"x":1e400,"profile":{}}' }, build: (h) => chromeSessions(h, "Default", [ACME]),
  },
])));
onATerminal("parity: auth's prompts on a terminal", noRealKeychain(TERMINAL));
handedBack("parity: auth imports handed back", noRealKeychain(HANDED_BACK));

// Parity for `slack auth …`, `slack login` and `slack relay init|health`: the
// invocations that need no prompt, served by the Rust binary (rs/src/auth.rs,
// rs/src/profiles_write.rs, rs/src/relay_init.rs). See tests/parity.test.ts
// for what a case compares; here the files' modes matter too (profiles.json
// and the env files are 0600), some cases pipe a token to stdin, and
// `relay init`'s random token is masked.
//
// Help and usage errors are rs/src/yargs.rs's, as for every command. What
// prompts (stdin is a terminal), imports from the Slack app or a browser,
// and `auth app` have their cases in tests/parity/auth-import.test.ts. The
// binary answers every invocation here on Linux, macOS and Windows; where
// the TypeScript's answer is bun's own (a relay that cannot be reached, a
// language yargs.rs does not print yet) its answer is checked on its own
// (`native`).
import { describe, test, expect } from "../harness.ts";
import { createServer, type Socket } from "node:net";
import {
  modeIs, WIN, AUTH, ENABLED, PROFILES_FILE, ROOT, RS_IMPL, TS_IMPL,
  all, answers, exits, handedBack, has, native, parity, run, same,
  type Case, type InlineFixtures, type NativeCase, type Outcome, type Route,
} from "./runner.ts";
import { VERSION } from "../../sdk/version.ts";

const PROFILES_JSON = ".config/slack-cli/profiles.json";
const noToken = { SLACK_TOKEN: null };
const saved = (name: string) => (o: Outcome) => {
  expect(o.stdout).toContain(`Saved workspace "${name}" to profiles.json`);
  modeIs(PROFILES_JSON, "600")(o);
};
const wrote = (path: string, mode = "600") => modeIs(path, mode);
/** auth.test answering for the team "Acme Corp — 東京!". */
const TEAM: InlineFixtures = { "auth.test": { ok: true, team_id: "T00000003", user_id: "U00000003", user: "carol", team: "Acme Corp — 東京!", url: "https://acme-tokyo.slack.com/" } };
// A profiles.json the TypeScript wrote by hand: JSON.stringify shapes it anew.
const RAW_PROFILES = String.raw`{"profiles":{"b":{"token":"xoxp-b","team":"B","n":1.0,"big":12345678901234567890,"s":"é \/"},"2":{"token":"xoxp-2","team":5,"user":null},"1":{"token":"xoxp-1","team":"One","user":"u","url":"https://one.slack.com/"}},"users":null,"extra":[1e2,-0,{}]}`;

// ─────────────────────────────── auth (bare), token, env, tokens, ls ───────────────────────────────

const READS: Case[] = [
  // auth and relay skip the middleware, so a settings.yml is never read: not
  // even one that would not parse.
  { name: "auth ls: a settings.yml is not read", args: ["auth", "ls"], files: { ".config/slack-hub/settings.yml": "x: 1\n" } },
  { name: "auth ls: a broken settings.yml is not read either", args: ["auth", "ls"], files: { ".config/slack-hub/settings.yml": "a: [\n" } },
  { name: "auth: the group's help, on stderr, exit 0", args: ["auth"], check: all(exits(0), has("stderr", "slack auth token")) },
  { name: "auth --as-user", args: ["auth", "--as-user"] },
  { name: "auth -w (a missing workspace is not looked up)", args: ["auth", "-w", "gone"] },
  ...["C", "POSIX", "en_GB.UTF-8", "C.UTF-8", ""].map((LANG) => ({ name: `auth with LANG=${LANG}`, args: ["auth"], env: { LANG } })),
  { name: "auth with LC_ALL=en_US.UTF-8 over LANG=C", args: ["auth"], env: { LC_ALL: "en_US.UTF-8", LANG: "C" } },

  { name: "auth token: the active token", args: ["auth", "token"], check: has("stdout", "xoxp-fake") },
  { name: "auth token --name (ignored without --token)", args: ["auth", "token", "--name", "x"] },
  { name: "auth token: no token anywhere", args: ["auth", "token"], env: noToken, check: all(exits(1), has("stderr", "No Slack token found")) },
  { name: "auth token -w", args: ["auth", "token", "-w", "other"], files: PROFILES_FILE, check: has("stdout", "xoxp-other") },
  { name: "auth token --workspace=", args: ["auth", "token", "--workspace=acme-alice"], files: PROFILES_FILE },
  { name: "auth token -w: a missing workspace", args: ["auth", "token", "-w", "gone"], files: PROFILES_FILE, check: exits(1) },
  { name: "auth token: profiles, none selected", args: ["auth", "token"], env: noToken, files: PROFILES_FILE, check: has("stderr", "Workspace not selected") },
  { name: "auth token: the local lockfile", args: ["auth", "token"], env: noToken, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "acme-bot\n" } },
  {
    name: "auth token: the legacy-variable warning, then the token", args: ["auth", "token"],
    env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" }, check: has("stderr", "Warning:"),
  },
  { name: "auth token: SLACK_TOKEN from .slack-hub/.env.local", args: ["auth", "token"], env: noToken, files: { "work/.slack-hub/.env.local": "SLACK_TOKEN=xoxp-walked\n" } },

  { name: "auth env", args: ["auth", "env"], check: has("stdout", "SLACK_TOKEN='xoxp-fake'") },
  { name: "auth env: an xoxc- token and its cookie", args: ["auth", "env"], env: { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-c" }, check: has("stdout", "SLACK_COOKIE='xoxd-c'") },
  { name: "auth env: an xoxp- token leaves the cookie out", args: ["auth", "env"], env: { SLACK_COOKIE: "xoxd-c" } },
  { name: "auth env -w: the identity's shared cookie", args: ["auth", "env", "-w", "acme-alice"], files: PROFILES_FILE, check: has("stdout", "xoxd-shared") },
  { name: "auth env: a quote in the token", args: ["auth", "env"], env: { SLACK_TOKEN: "xoxp-it's" }, check: all(exits(1), has("stderr", "Cannot export SLACK_TOKEN")) },
  { name: "auth env: a newline in the cookie", args: ["auth", "env"], env: { SLACK_TOKEN: "xoxc-s", SLACK_COOKIE: "a\nb" }, check: has("stderr", "Cannot export SLACK_COOKIE") },
  { name: "auth env: no token", args: ["auth", "env"], env: noToken, check: exits(1) },

  { name: "auth tokens", args: ["auth", "tokens"], check: has("stdout", "SLACK_TOKEN=xoxp-fake") },
  {
    name: "auth tokens: cookie and bot token", args: ["auth", "tokens"],
    env: { SLACK_COOKIE: "xoxd-c%2Fd=", SLACK_BOT_TOKEN: "xoxb-bot" }, check: has("stdout", "SLACK_BOT_TOKEN=xoxb-bot"),
  },
  { name: "auth tokens: SLACK_BOT_TOKEN that is not a bot token", args: ["auth", "tokens"], env: { SLACK_BOT_TOKEN: "xoxp-not-a-bot" } },
  { name: "auth tokens: values JSON.stringify quotes", args: ["auth", "tokens"], env: { SLACK_TOKEN: 'xoxp a"b\\c', SLACK_COOKIE: "ü\t" }, check: has("stdout", 'SLACK_TOKEN="xoxp a\\"b\\\\c"') },
  { name: "auth tokens -w: no bot token line", args: ["auth", "tokens", "-w", "acme-alice"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, files: PROFILES_FILE },
  { name: "auth tokens --workspace: an empty token", args: ["auth", "tokens", "--workspace", "e"], files: { [PROFILES_JSON]: JSON.stringify({ profiles: { e: { token: "" } } }) }, check: has("stdout", 'SLACK_TOKEN=""') },
  { name: "auth tokens: a newline", args: ["auth", "tokens"], env: { SLACK_COOKIE: "a\rb" }, check: all(exits(1), has("stderr", "Invalid newline in SLACK_COOKIE.")) },
  { name: "auth tokens: no token", args: ["auth", "tokens"], env: noToken, check: exits(1) },

  { name: "auth ls: nothing configured", args: ["auth", "ls"], check: has("stdout", "No workspaces configured") },
  { name: "auth ls: the local lockfile marks the current one", args: ["auth", "ls"], files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "other" }, check: has("stdout", "* other") },
  { name: "auth status: the global lockfile", args: ["auth", "status"], files: { ...PROFILES_FILE, ".slack-cli/workspace": " acme-bot \n" } },
  { name: "auth ls: fields of any type, names in JavaScript's order", args: ["auth", "ls"], files: { [PROFILES_JSON]: RAW_PROFILES } },
  { name: "auth list: an alias of ls", args: ["auth", "list"], files: PROFILES_FILE, check: all(exits(0), has("stdout", "  other  Other  (alice)  https://other.slack.com/")) },
  {
    name: "auth ls: no user name, no empty parentheses", args: ["auth", "ls"],
    files: { [PROFILES_JSON]: JSON.stringify({ profiles: { acme: { token: "xoxp-a", team: "Acme", user: "", url: "https://acme.slack.com/" } } }) },
    check: has("stdout", "  acme  Acme  https://acme.slack.com/"),
  },
];

// ─────────────────────────────── saving a token ───────────────────────────────

const SAVES: Case[] = [
  { name: "auth token --token: verified and saved", args: ["auth", "token", "--token", "xoxp-new"], fixtures: AUTH, check: all(exits(0), saved("acme")) },
  { name: "auth token --token --name", args: ["auth", "token", "--token", "xoxp-new", "--name", "mine"], fixtures: AUTH, check: saved("mine") },
  { name: "auth token --token=", args: ["auth", "token", "--token=xoxp-new"], fixtures: TEAM, check: saved("acme-corp") },
  {
    name: "auth token --token: added to the profiles there, which become 0600", args: ["auth", "token", "--token", "xoxp-new"],
    fixtures: AUTH, files: PROFILES_FILE, modes: { [PROFILES_JSON]: 0o644 }, check: wrote(PROFILES_JSON),
  },
  { name: "auth token --token: a profile of that name is replaced where it stands", args: ["auth", "token", "--token", "xoxp-new", "--name", "acme-bot"], fixtures: AUTH, files: PROFILES_FILE },
  { name: "auth token --token: profiles.json written anew as JSON.stringify writes it", args: ["auth", "token", "--token", "xoxp-new"], fixtures: AUTH, files: { [PROFILES_JSON]: RAW_PROFILES } },
  { name: "auth token --token: SLACK_MCP_XOXP_TOKEN set", args: ["auth", "token", "--token", "xoxp-new"], fixtures: AUTH, env: { SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, check: has("stdout", "conflicts with profiles") },
  {
    name: "auth token --token: SLACK_MCP_XOXP_TOKEN from a dotenv file", args: ["auth", "token", "--token", "xoxp-new"], fixtures: AUTH,
    files: { ".config/slack-cli/.env": "SLACK_MCP_XOXP_TOKEN=xoxp-legacy\n" }, check: has("stdout", "Unset it"),
  },
  { name: "auth token --token: auth.test without a team", args: ["auth", "token", "--token", "xoxp-new"], fixtures: { "auth.test": { ok: true, user: null, team: null, url: 5 } }, check: saved("") },
  { name: "auth token --token: Slack's error", args: ["auth", "token", "--token", "xoxp-bad"], fixtures: { "auth.test": { ok: false, error: "invalid_auth" } }, check: all(exits(1), has("stderr", "Slack error on auth.test?: invalid_auth")) },
  { name: "auth token --token: an answer without ok", args: ["auth", "token", "--token", "xoxp-bad"], fixtures: { "auth.test": { team: "x" } }, check: exits(1) },
  {
    name: "auth token --token xoxc-: no cookie", args: ["auth", "token", "--token", "xoxc-new"], env: noToken,
    fixtures: { "auth.test": { ok: false, error: "invalid_auth" } }, check: has("stderr", "Desktop app token (xoxc-) needs its session cookie"),
  },
  { name: "auth token --token xoxc-: the cookie in force goes along", args: ["auth", "token", "--token", "xoxc-new"], env: { SLACK_COOKIE: "xoxd-c" }, fixtures: AUTH, check: (o) => expect(o.requests[0]?.cookie).toBe("d=xoxd-c") },
  { name: "auth token --token xoxb-: missing_scope", args: ["auth", "token", "--token", "xoxb-new"], fixtures: { "auth.test": { ok: false, error: "missing_scope" } }, check: has("stderr", "this bot token lacks") },
  {
    name: "auth token --token: rate limited, no budget to wait", args: ["auth", "token", "--token", "xoxp-new"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" },
    fixtures: { "auth.test": { __status: 429, __retryAfter: 1, ok: false } }, check: has("stderr", "Slack rate limited on auth.test? — retry after 1s"),
  },
  {
    name: "auth token --token: rate limited once, waited out", args: ["auth", "token", "--token", "xoxp-new"],
    fixtures: { "auth.test": { __sequence: [{ __status: 429, __retryAfter: 0, ok: false }, AUTH["auth.test"]] } }, check: all(has("stderr", "— waiting"), saved("acme")),
  },

  // A piped token: `--token ""`, `--token=`, a bare `--token`.
  { name: "auth token --token \"\": the token on stdin", args: ["auth", "token", "--token", ""], stdin: "  xoxp-piped \n", fixtures: AUTH, check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxp-piped") },
  { name: "auth token --token=: stdin, with --name", args: ["auth", "token", "--token=", "--name", "piped"], stdin: "xoxp-piped", fixtures: AUTH, check: saved("piped") },
  { name: "auth token --token (last): stdin", args: ["auth", "token", "--token"], stdin: "﻿xoxp-bom\r\n", fixtures: AUTH, check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxp-bom") },
  { name: "auth token --token \"\": stdin at its end", args: ["auth", "token", "--token", ""], check: all(exits(1), has("stderr", "No token provided on stdin.")) },
  { name: "auth token --token \"\": only spaces on stdin", args: ["auth", "token", "--token", ""], stdin: " \n\t\n", check: exits(1) },
  { name: "auth token --token: auth.test not JSON", args: ["auth", "token", "--token", "xoxp-x"], fixtures: { "auth.test": { __raw: "<html>" } }, check: all(exits(1), has("stderr", "Slack error on auth.test?: the answer (HTTP 200) is not JSON")) },
  { name: "auth token --token: nothing listening", args: ["auth", "token", "--token", "xoxp-x"], env: { SLACK_API_BASE: "http://127.0.0.1:1/api" }, check: has("stderr", "no answer from http://127.0.0.1:1") },
  { name: "auth token --token \"\": stdin's token, auth.test not JSON", args: ["auth", "token", "--token", ""], stdin: "xoxp-piped\n", fixtures: { "auth.test": { __raw: "<html>" } }, check: exits(1) },
  { name: "auth token --token \"\": stdin's token rejected", args: ["auth", "token", "--token", ""], stdin: "xoxp-piped\n", fixtures: { "auth.test": { ok: false, error: "token_revoked" } }, check: exits(1) },

  // login and auth login.
  { name: "login --token", args: ["login", "--token", "xoxp-new"], fixtures: AUTH, check: saved("acme") },
  { name: "auth login --token --name --yes", args: ["auth", "login", "--token", "xoxp-new", "--name", "n", "--yes"], fixtures: TEAM, check: saved("n") },
  { name: "login: the token on stdin", args: ["login"], stdin: "xoxp-piped\n", fixtures: AUTH, check: saved("acme") },
  { name: "auth login --token \"\": stdin", args: ["auth", "login", "--token", ""], stdin: "xoxp-piped", fixtures: TEAM },
  { name: "login: stdin at its end", args: ["login"], check: all(exits(1), has("stderr", "No token provided on stdin.")) },
  {
    name: "login --token: the profiles there are listed first", args: ["login", "--token", "xoxp-new"], fixtures: AUTH,
    files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "other" }, check: all(has("stdout", "Currently logged in:\n    acme-bot"), has("stdout", "  * other")),
  },
  { name: "login: a profile without a user is (unknown)", args: ["login"], files: { [PROFILES_JSON]: RAW_PROFILES }, check: all(exits(1), has("stdout", "(unknown)")) },
  {
    name: "login: the listing, then a wait, then the save", args: ["login", "--token", "xoxp-new"], files: PROFILES_FILE,
    fixtures: { "auth.test": { __sequence: [{ __status: 429, __retryAfter: 0, ok: false }, AUTH["auth.test"]] } }, check: has("stderr", "Verifying token...\nslack: Slack rate limited"),
  },
  { name: "login --token: Slack's error after the listing", args: ["login", "--token", "xoxp-bad"], files: PROFILES_FILE, fixtures: { "auth.test": { ok: false, error: "invalid_auth" } }, check: exits(1) },
  { name: "login --from-chrome --from-all", args: ["login", "--from-chrome", "--from-all"], files: PROFILES_FILE, check: all(exits(1), has("stderr", "Choose only one browser source")) },
  ...[["--from-chrome"], ["--from-firefox"], ["--from-all"], ["--from-desktop", "--from-chrome"], ["--from-firefox", "--token", "xoxp-x"]].map((flags) => ({
    name: `login ${flags.join(" ")}: off a terminal, without --yes`, args: ["login", ...flags], check: all(exits(1), has("stderr", "requires confirmation")),
  })),
  { name: "auth login --from-all: the same", args: ["auth", "login", "--from-all"], files: PROFILES_FILE, check: has("stderr", "requires confirmation") },

  // Options given twice: the arrays yargs makes, used as JavaScript does.
  { name: "auth token --token a --token b: the read cache's TypeError", args: ["auth", "token", "--token", "a", "--token", "b"], check: all(exits(1), has("stderr", "token.startsWith is not a function")) },
  { name: "login --token twice, profiles listed first", args: ["login", "--token", "a", "--token", "b"], files: PROFILES_FILE, check: exits(1) },
  { name: "auth token --name twice: joined", args: ["auth", "token", "--token", "xoxp-new", "--name", "a", "--name", "b"], fixtures: AUTH, check: saved("a,b") },
  // A name every JavaScript object answers to: `profiles.__proto__ = …`
  // sets the prototype, so nothing is saved under it.
  { name: "auth token --token --name __proto__", args: ["auth", "token", "--token", "xoxp-x", "--name", "__proto__"], fixtures: AUTH, files: PROFILES_FILE, check: exits(0) },
  { name: "auth token --token --name toString", args: ["auth", "token", "--token", "xoxp-x", "--name", "toString"], fixtures: AUTH, check: saved("toString") },
  // Tokens as bun's fetch sends them: a space as it is, latin1 a byte each.
  { name: "auth token --token with a space", args: ["auth", "token", "--token", "xoxp-a b"], fixtures: AUTH, check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxp-a b") },
  { name: "login --token past latin1: no answer", args: ["login", "--token", "xoxp-あ"], check: all(exits(1), (o) => expect(o.requests).toEqual([])) },
  { name: "auth token --token: a team that is not a string", args: ["auth", "token", "--token", "xoxp-x"], fixtures: { "auth.test": { ok: true, team: 5 } }, check: all(exits(1), has("stderr", "s.toLowerCase is not a function")) },
  { name: "login: stdin's token, a team that is not a string, profiles listed", args: ["login"], stdin: "  xoxp-piped\n", files: PROFILES_FILE, fixtures: { "auth.test": { ok: true, team: 5 } }, check: exits(1) },
  { name: "login: stdin's token with a space", args: ["login"], stdin: "xoxp-a b\n", fixtures: AUTH, check: (o) => expect(o.requests[0]?.auth).toBe("Bearer xoxp-a b") },
];

// ─────────────────────────────── save, use, logout ───────────────────────────────

const SELECTED_ALICE = { ...PROFILES_FILE, "work/.slack-cli/workspace": "acme-alice" };
const ONE_PROFILE = { [PROFILES_JSON]: JSON.stringify({ profiles: { solo: { token: "xoxc-solo", team: "Solo", cookie: "xoxd-solo" } } }) };

const WRITES: Case[] = [
  { name: "auth save: token and shared cookie to a new file, 0600", args: ["auth", "save", "--envfile", "creds.env"], files: SELECTED_ALICE, check: all(exits(0), wrote("work/creds.env")) },
  { name: "auth save: a new .env.local", args: ["auth", "save", "--envfile", ".env.local"], files: SELECTED_ALICE, check: wrote("work/.env.local") },
  { name: "auth save: directories made", args: ["auth", "save", "--envfile", "a/b/../c/x.env"], files: SELECTED_ALICE, check: wrote("work/a/c/x.env") },
  { name: "auth save: an absolute path", args: ["auth", "save", "--envfile={home}/abs.env"], files: SELECTED_ALICE, check: wrote("abs.env") },
  {
    name: "auth save: lines replaced in place, the rest kept, 0644 made 0600", args: ["auth", "save", "--envfile", "../keep.env"],
    files: { ...SELECTED_ALICE, "keep.env": "# creds\nSLACK_COOKIE=old\n  SLACK_TOKEN = old\nSLACK_TOKENS=x\nOTHER=1\n\n\n \n" }, modes: { "keep.env": 0o644 }, check: wrote("keep.env"),
  },
  { name: "auth save: a BOM and CRLF lines", args: ["auth", "save", "--envfile", "bom.env"], files: { ...SELECTED_ALICE, "work/bom.env": "﻿SLACK_TOKEN=old\r\nX=1\r\n" } },
  { name: "auth save: an empty file", args: ["auth", "save", "--envfile", "empty.env"], files: { ...SELECTED_ALICE, "work/empty.env": "" } },
  { name: "auth save -w", args: ["auth", "save", "--envfile", "w.env", "-w", "acme-alice"], files: PROFILES_FILE },
  { name: "auth save: the only profile, unselected", args: ["auth", "save", "--envfile", "solo.env"], files: ONE_PROFILE },
  { name: "auth save -w: no cookie", args: ["auth", "save", "--envfile", "x.env", "-w", "other"], files: PROFILES_FILE, check: all(exits(1), has("stderr", "has no session cookie")) },
  { name: "auth save -w: not there", args: ["auth", "save", "--envfile", "x.env", "--workspace", "gone"], files: PROFILES_FILE, check: has("stderr", 'Workspace "gone" not found. Run: slack auth ls') },
  { name: "auth save --envfile: a directory", args: ["auth", "save", "--envfile", "dir"], files: { ...SELECTED_ALICE, "work/dir/": "" }, check: all(exits(1), has("stderr", "EISDIR")) },
  { name: "auth save --envfile \"\": the working directory", args: ["auth", "save", "--envfile", ""], files: SELECTED_ALICE, check: exits(1) },
  { name: "auth save --envfile twice", args: ["auth", "save", "--envfile", "a", "--envfile", "b"], files: SELECTED_ALICE, check: all(exits(1), has("stderr", "paths[0]")) },
  // Names a JavaScript object answers to without having them.
  { name: "auth use toString", args: ["auth", "use", "toString"], files: PROFILES_FILE, check: exits(0) },
  { name: "auth use -g __proto__", args: ["auth", "use", "-g", "__proto__"], files: PROFILES_FILE },
  { name: "auth logout __proto__: nothing to remove", args: ["auth", "logout", "__proto__"], files: PROFILES_FILE, check: exits(0) },
  { name: "auth logout constructor", args: ["auth", "logout", "constructor"], files: PROFILES_FILE },
  { name: "auth save: none selected", args: ["auth", "save", "--envfile", "x.env"], files: PROFILES_FILE, check: has("stderr", "Select a workspace") },
  { name: "auth save: no profiles", args: ["auth", "save", "--envfile", "x.env"], check: exits(1) },

  { name: "auth use: the local lockfile and its .gitignore", args: ["auth", "use", "other"], files: PROFILES_FILE, check: all(exits(0), has("stdout", "locally")) },
  { name: "auth use -g: the global lockfile", args: ["auth", "use", "-g", "acme-bot"], files: PROFILES_FILE, check: has("stdout", "globally") },
  { name: "auth use NAME -g", args: ["auth", "use", "acme-alice", "-g"], files: { ...PROFILES_FILE, ".slack-cli/workspace": "other\n" } },
  { name: "auth use: a .gitignore there is kept", args: ["auth", "use", "other"], files: { ...PROFILES_FILE, "work/.slack-cli/.gitignore": "custom\n", "work/.slack-cli/workspace": "acme-bot" } },
  { name: "auth use: not a profile, the directory made anyway", args: ["auth", "use", "gone"], files: PROFILES_FILE, check: all(exits(1), has("stderr", "Profile not found: gone")) },
  { name: "auth use -g: not a profile", args: ["auth", "use", "-g", "gone"], files: PROFILES_FILE, check: exits(1) },
  { name: "auth use: no profiles.json", args: ["auth", "use", "x"], check: exits(1) },
  { name: "auth use: an empty name", args: ["auth", "use", ""], files: PROFILES_FILE, check: exits(1) },
  { name: "auth use: a number-like name stays a string", args: ["auth", "use", "2"], files: { [PROFILES_JSON]: RAW_PROFILES } },

  { name: "auth logout: removed, users kept, 0600", args: ["auth", "logout", "acme-alice"], files: PROFILES_FILE, modes: { [PROFILES_JSON]: 0o640 }, check: all(has("stdout", 'Removed workspace "acme-alice"'), wrote(PROFILES_JSON)) },
  { name: "auth rm", args: ["auth", "rm", "acme-bot"], files: PROFILES_FILE },
  { name: "auth remove: JSON.stringify writes the rest anew", args: ["auth", "remove", "b"], files: { [PROFILES_JSON]: RAW_PROFILES } },
  { name: "auth logout: the last one", args: ["auth", "logout", "solo"], files: ONE_PROFILE },
  { name: "auth logout: not a profile", args: ["auth", "logout", "gone"], files: PROFILES_FILE, modes: { [PROFILES_JSON]: 0o644 }, check: all(exits(1), wrote(PROFILES_JSON, "644")) },
  { name: "auth logout: no profiles.json", args: ["auth", "logout", "x"], check: exits(1) },
];

// ─────────────────────────────── relay ───────────────────────────────

// The token `relay init` prints is random: masked, but it must be one token.
const TOKEN = [/\b[0-9a-f]{64}\b/];
// The default dependency is "^" + the package's version, read from the
// package the binary belongs to: this checkout.
const ROOTED = { SLACK_HUB_PACKAGE_ROOT: ROOT };
const tokenTwice = (o: Outcome) => expect(o.stdout.split("<masked 1>").length).toBe(4);

const RELAY: Case[] = [
  // On Windows the TypeScript's report names the folder by its whole path:
  // its test for `${cwd}/` never holds with `\` (ts/relayInit.ts initReport).
  { name: "relay init: the default folder", args: ["relay", "init"], env: ROOTED, mask: TOKEN, check: all(exits(0), tokenTwice, has("stdout", WIN ? "home/work/slack-hub-relay\n" : "0. cd slack-hub-relay\n")) },
  { name: "relay init DIR --slack-hub", args: ["relay", "init", "my-relay", "--slack-hub", "latest"], mask: TOKEN, check: tokenTwice },
  { name: "relay init: a name made from the folder", args: ["relay", "init", "My Relay_v2!", "--slack-hub=file:../slack-hub"], mask: TOKEN, check: has("stdout", 'worker "my-relay-v2"') },
  { name: "relay init --name", args: ["relay", "init", "x", "--name", "relay-1", "--slack-hub", 'a "quoted" spec'], mask: TOKEN },
  { name: "relay init: nested folders", args: ["relay", "init", "a/./b/../c", "--slack-hub", "latest"], mask: TOKEN },
  { name: "relay init .: the working directory", args: ["relay", "init", ".", "--slack-hub", "latest"], mask: TOKEN, check: has("stdout", "0. cd <tmp>/home/work\n") },
  { name: "relay init ..: outside it", args: ["relay", "init", "..", "--slack-hub", "latest"], mask: TOKEN },
  { name: "relay init: a folder name with nothing usable", args: ["relay", "init", "日本", "--slack-hub", "latest"], mask: TOKEN, check: has("stdout", 'worker "slack-hub-relay"') },
  { name: "relay init --name: not a Worker name", args: ["relay", "init", "--name", "Bad_Name"], check: all(exits(2), has("stderr", 'invalid worker name "Bad_Name"')) },
  { name: "relay init: a folder name too long is cut", args: ["relay", "init", `${"a".repeat(62)}-b`, "--slack-hub", "latest"], mask: TOKEN },
  {
    name: "relay init: existing files refused", args: ["relay", "init", "r", "--slack-hub", "latest"],
    files: { "work/r/package.json": "{}\n", "work/r/README.md": "mine\n" }, check: all(exits(2), has("stderr", "  exists: package.json\n  exists: README.md")),
  },
  {
    name: "relay init --force: replaced, modes kept", args: ["relay", "init", "r", "--force", "--slack-hub", "latest"], mask: TOKEN,
    files: { "work/r/package.json": "{}\n", "work/r/src/index.ts": "old\n" }, modes: { "work/r/package.json": 0o640 }, check: wrote("work/r/package.json", "640"),
  },
  // What cannot be written is bun's error, after the files before it.
  { name: "relay init --force: a directory where a file goes", args: ["relay", "init", "r", "--force", "--slack-hub", "x"], mask: TOKEN, files: { "work/r/README.md/": "" }, check: exits(1) },
  { name: "relay init: src is a file", args: ["relay", "init", "r", "--slack-hub", "x"], mask: TOKEN, files: { "work/r/src": "file" }, check: exits(1) },
  { name: "relay init: the folder is a file", args: ["relay", "init", "r", "--slack-hub", "x"], mask: TOKEN, files: { "work/r": "file" }, check: exits(1) },
  // Options given twice: the arrays yargs makes, used as JavaScript does.
  { name: "relay init --slack-hub twice: an array in package.json", args: ["relay", "init", "r", "--slack-hub", "a", "--slack-hub", "b"], mask: TOKEN, check: exits(0) },
  { name: "relay init --name twice", args: ["relay", "init", "r", "--name", "a", "--name", "b"], check: all(exits(2), has("stderr", 'invalid worker name "a,b"')) },
  { name: "relay init --dir twice", args: ["relay", "init", "--dir", "a", "--dir", "b"], check: exits(1) },

  { name: "relay health: not configured", args: ["relay", "health"], check: all(exits(2), has("stderr", "set SLACK_RELAY_URL")) },
  { name: "relay health: only a URL", args: ["relay", "health"], env: { SLACK_RELAY_URL: "{mock}" } },
  { name: "relay health: ok", args: ["relay", "health"], env: { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "tok" }, fixtures: { health: { ok: true, clients: 2, epoch: "e1" } }, check: all(exits(0), (o) => expect(o.requests[0]?.auth).toBe("Bearer tok")) },
  { name: "relay health --url --token, trailing slashes", args: ["relay", "health", "--url", "{mock}//", "--token", "t2"], env: { SLACK_RELAY_URL: "http://127.0.0.1:1", SLACK_RELAY_TOKEN: "x" }, fixtures: { health: { ok: true } } },
  { name: "relay health: from a dotenv file", args: ["relay", "health"], files: { ".config/slack-cli/.env": "SLACK_RELAY_URL={mock}\nSLACK_RELAY_TOKEN=tok\n" }, fixtures: { health: { ok: true } } },
  { name: "relay health: not ok", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { ok: "yes", error: "no events yet" } }, check: exits(1) },
  { name: "relay health: 401", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __status: 401, error: "unauthorized" } }, check: has("stderr", "401 unauthorized") },
  { name: "relay health: HTTP 500 with a body", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __status: 500, error: "boom" } }, check: has("stderr", "HTTP 500 from <mock>/health: {") },
  { name: "relay health: HTTP 503, empty", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __status: 503, __raw: "" } } },
  { name: "relay health: a long body cut at 200 UTF-16 units", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __status: 502, __raw: `${"x".repeat(199)}😀${"y".repeat(50)}` } } },
  { name: "relay health: not JSON", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __raw: "<html>bad gateway</html>" } }, check: has("stderr", "non-JSON reply") },
  { name: "relay health: an empty body", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __raw: "" } } },
  { name: "relay health: JSON.parse's grammar", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __raw: '{"ok":true,}' } } },
  { name: "relay health: an array", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __raw: " [1, 2.50, \"ok\"] " } }, check: exits(1) },
  { name: "relay health: a string", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __raw: '"ok"' } } },
  {
    name: "relay health: numbers and key order as JSON.stringify writes them", args: ["relay", "health", "--url", "{mock}", "--token", "t"],
    fixtures: { health: { __raw: String.raw`{"ok":true,"n":1.0,"big":12345678901234567890,"2":"b","1":"a","s":"é\/","e":1E-7,"o":{"ok":false}}` } }, check: exits(0),
  },
  // The relay's version against this one's (sdk/client.ts relayNotice), on
  // stderr; the cases above are relays that report none.
  { name: "relay health: this relay's version", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { ok: true, version: VERSION, protocol: 1 } }, check: all(exits(0), has("stdout", `"version": "${VERSION}"`), (o) => expect(o.stderr).toBe("")) },
  { name: "relay health: an older relay", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { ok: true, version: "0.0.1", protocol: 1 } }, check: all(exits(0), has("stderr", `slack relay health: the relay runs slack-hub 0.0.1, older than this one (${VERSION}) — update the relay: install slack-hub@latest in the app that mounts it, then redeploy\n`)) },
  { name: "relay health: an older relay that is not ok", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { ok: false, version: "0.0.1-rc.1" } }, check: all(exits(1), has("stderr", "older than this one")) },
  { name: "relay health: another relay protocol", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { ok: true, version: "999.0.0", protocol: 2 } }, check: has("stderr", "the relay (slack-hub 999.0.0) speaks relay protocol 2") },
  { name: "relay health: what does not read as a version or a protocol", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { ok: true, version: "\u001b[2J1.0", protocol: "2" } }, check: (o) => expect(o.stderr).toBe("") },
  { name: "relay health: protocols that are not one", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { __raw: `{"ok":true,"version":"1.0.0-a..b","protocol":2.5}` } } },
  { name: "relay health: an old relay", args: ["relay", "health", "--url", "{mock}", "--token", "t"], fixtures: { health: { ok: true, latest: 3 } }, check: has("stderr", `slack relay health: the relay does not report its version, so it is older than this slack-hub (${VERSION})`) },
  // JSON.parse's answers that serde_json reads otherwise.
  { name: "relay health: null", args: ["relay", "health"], env: { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "t" }, fixtures: { health: { __raw: "null" } }, check: all(exits(1), has("stderr", "null is not an object (evaluating 'json.ok')")) },
  { name: "relay health: a number past f64's range", args: ["relay", "health"], env: { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "t" }, fixtures: { health: { __raw: '{"ok":true,"x":1e400,"y":-1e999}' } }, check: all(exits(0), has("stdout", '"x": null')) },
  { name: "relay health: a lone surrogate", args: ["relay", "health"], env: { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "t" }, fixtures: { health: { __raw: String.raw`{"ok":true,"s":"a\ud800b","t":"\udfff"}` } }, check: has("stdout", String.raw`"s": "a\ud800b"`) },
  { name: "relay health --url twice", args: ["relay", "health", "--url", "{mock}", "--url", "{mock}", "--token", "t"], check: all(exits(1), has("stderr", "url.replace is not a function")) },
  { name: "relay health --token twice: joined", args: ["relay", "health", "--url", "{mock}", "--token", "a", "--token", "b"], fixtures: { health: { ok: true } }, check: (o) => expect(o.requests[0]?.auth).toBe("Bearer a,b") },
];

// ─────────────────────────────── tests ───────────────────────────────

parity("parity: auth (reading)", READS);
parity("parity: auth token and login (saving a token)", SAVES);
parity("parity: auth save, use and logout", WRITES);
parity("parity: relay init and health", RELAY);

// ─────────────────────────────── handed back ───────────────────────────────

// Help, usage errors and what yargs answers itself, read by rs/src/yargs.rs
// (tests/parity/cli.test.ts has the rest).
const YARGS: Case[] = [
  ...[["--help"], ["token", "--help"], ["-h"], ["use"], ["use", "a", "b"], ["logout"], ["save"], ["ls", "x"], ["list", "x"], ["list", "--help"], ["env", "--json"], ["tokens", "-w"]]
    .map((args) => ({ name: `auth ${args.join(" ")}`, args: ["auth", ...args] })),
  ...[[], ["--help"], ["init", "--help"], ["init", "a", "b"], ["health", "x"], ["health", "--url", ""], ["status"]].map((args) => ({ name: `relay ${args.join(" ")}`, args: ["relay", ...args] })),
  // In yargs' other languages.
  { name: "auth: help in German", args: ["auth"], env: { LANG: "de_DE.UTF-8" } },
  { name: "auth: help in Japanese, from LANGUAGE", args: ["auth"], env: { LANGUAGE: "ja_JP:en" } },
  { name: "auth --help in Japanese", args: ["auth", "--help"], env: { LANG: "ja_JP.UTF-8" } },
  { name: "auth use, in German: not enough arguments", args: ["auth", "use"], env: { LANG: "de_DE.UTF-8" } },
];
parity("parity: auth and relay help and usage errors", YARGS);

// Only the override sends an invocation to the JavaScript now.
const HANDED_BACK: Route[] = [
  { name: "auth: no-native override", args: ["auth", "token"], env: { SLACK_HUB_NO_NATIVE: "1" } },
];

handedBack("parity: auth and relay invocations handed back", HANDED_BACK);

// ─────────────────── answered by the binary alone ───────────────────
// Where the TypeScript's answer is its runtime's: yargs' help in another
// language (rs/src/yargs.rs prints English; bare `auth` follows it), the
// version of a package.json without one, and a relay bun's fetch cannot
// reach (its words kept for a refused connection and a name that does not
// resolve, plain words otherwise).

const HELP = "slack auth\n\nAuthentication and workspace management\n\nCommands:\n";
const helpInEnglish = (o: Outcome) => {
  expect(o.exit).toBe(0);
  expect(o.stdout).toBe("");
  expect(o.stderr.startsWith(HELP)).toBe(true);
};
const REFUSED = "ECONNREFUSED: Unable to connect. Is the computer able to access the url?";
const unreachable = (target: string, why: string) => answers({ stderr: `slack relay health: cannot reach ${target}: ${why}\n`, exit: 1 });

const NATIVE: NativeCase[] = [
  { name: "auth: help in German, printed in English", args: ["auth"], env: { LANG: "de_DE.UTF-8" }, expect: helpInEnglish },
  { name: "auth: help in Japanese, from LANGUAGE, printed in English", args: ["auth"], env: { LANGUAGE: "ja_JP:en" }, expect: helpInEnglish },
  {
    name: "relay init: a package.json without a version: the binary's own", args: ["relay", "init"], mask: TOKEN,
    expect: (o) => {
      expect(o.exit).toBe(0);
      expect(Object.entries(o.files).some(([k, v]) => k.endsWith("slack-hub-relay/package.json") && v.includes(`"slack-hub": "^${VERSION}"`))).toBe(true);
    },
  },
  { name: "relay health: nothing listening", args: ["relay", "health", "--url", "http://127.0.0.1:1", "--token", "t"], expect: unreachable("http://127.0.0.1:1/health", REFUSED) },
  { name: "relay health: credentials in the URL are not sent", args: ["relay", "health", "--url", "http://u:p@127.0.0.1:1", "--token", "t"], expect: unreachable("http://u:p@127.0.0.1:1/health", REFUSED) },
  { name: "relay health: a name that does not resolve", args: ["relay", "health", "--url", "http://relay.invalid", "--token", "t"], expect: unreachable("http://relay.invalid/health", "getaddrinfo ENOTFOUND relay.invalid") },
  { name: "relay health: not http", args: ["relay", "health", "--url", "file:///etc", "--token", "t"], expect: unreachable("file:///etc/health", "the relay URL must be http:// or https://") },
  { name: "relay health: not a URL", args: ["relay", "health", "--url", "relay", "--token", "t"], expect: unreachable("relay/health", "fetch() URL is invalid") },
  {
    name: "relay health: a redirect is followed", args: ["relay", "health"], env: { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "t" },
    fixtures: { health: { __status: 302, __headers: { location: "http://127.0.0.1:1/" } } }, expect: unreachable("<mock>/health", REFUSED),
  },
  {
    name: "relay health: a body sent compressed", args: ["relay", "health"], env: { SLACK_RELAY_URL: "{mock}", SLACK_RELAY_TOKEN: "t" },
    fixtures: { health: { ok: true, __headers: { "content-encoding": "gzip" } } }, expect: unreachable("<mock>/health", "the answer is compressed (gzip), which this slack does not decode"),
  },
];

native("native: auth and relay", NATIVE);

// ─────────────────── relay health that gets no answer ───────────────────
// A relay that takes the connection and never answers: after 10 s both say
// bun's "The operation timed out." (The mock always answers.) Both run at once.

describe.skipIf(!ENABLED)("parity: relay health without an answer in 10 s", () => {
  test("relay health: timed out", { timeout: 60_000 }, async () => {
    const sockets: Socket[] = [];
    const server = createServer((s) => { sockets.push(s); });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address() as { port: number };
    try {
      const c: Case = { name: "timed out", args: ["relay", "health", "--url", `http://127.0.0.1:${port}`, "--token", "t"] };
      const [tsOut, rsOut] = await Promise.all([run(TS_IMPL, c), run(RS_IMPL, c)]);
      expect(tsOut.stderr).toBe(`slack relay health: cannot reach http://127.0.0.1:${port}/health: The operation timed out.\n`);
      same(rsOut, tsOut);
    } finally {
      for (const s of sockets) s.destroy();
      server.close();
    }
  });
});

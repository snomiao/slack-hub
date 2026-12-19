// Parity: the Rust binary against the TypeScript CLI, invocation by invocation.
//
// A command may be served by the Rust binary only once this file shows that it
// behaves exactly like the TypeScript. Each case runs once per implementation,
// each run in a fresh, empty HOME with a fresh mock Slack (tests/mock.ts), and
// compares everything a user or a script can observe:
//
//   - stdout and stderr, byte for byte, and the exit code;
//   - every request the mock received (method, query, body, and the
//     Authorization, Cookie and Content-Type headers);
//   - every file left behind under HOME (cache.json's `expires` is the only
//     thing normalised: it is "now + 1 hour", so it is checked to be that),
//     and the mode of every file and directory there.
//
// Then the routing cases check the binary's hand-back: an invocation the Rust
// does not implement (other commands, option values and configuration it does
// not read) must reach the JavaScript unchanged. --help, --version and usage
// errors are tests/parity/cli.test.ts's.
//
// The binary is $RUSTIFY_BIN_DIR/slack in CI (rustify's parity job) and
// rs/target/release/slack locally (`cargo build --release --manifest-path
// rs/Cargo.toml`). Without one the suite is skipped locally — but never in CI:
// there a missing binary fails the run.
//
// PARITY_SELF=1 runs the TypeScript against itself. Every case has to pass
// that way first, or it compares something that is not deterministic.
// PARITY_DUMP=<dir> writes both outcomes of every case there, for reading.
// PARITY_TS=dist compares against the bundle dist/cli.js instead (`bun run
// build` first). It ships in the package, but the published `slack` runs
// ts/cli.ts: npm does not apply publishConfig.bin.
//
// The runner and the fixtures every suite shares are in tests/parity/runner.ts;
// the command groups ported after these have a file each in tests/parity/.
import { describe, test, expect } from "./harness.ts";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  AUTH, DEPLOY, DEPLOY_MATCHES, ENABLED, ONE, PAGED, PROFILES_FILE, RAW_JSON, RS_IMPL, SELF, TS_IMPL, USERS, WIN,
  all, ch, exits, handedBack, has, native, nativeWithRoot, onATerminal, page, paged, parity, pkg, pm, run, user,
  type Case, type Impl, type InlineFixtures, type Outcome, type Route,
} from "./parity/runner.ts";


// ─────────────────────────────── cases ───────────────────────────────

const SEARCH: Case[] = [
  // Output: the message line, mentions, dates, reactions, files, replies,
  // attachments, newline repair, DM labels.
  { name: "search: every part of the message line", args: ["search", "deploy"], check: all(exits(0), has("stdout", "↪ shared message"), has("stdout", "📎"), has("stdout", "[+1 reply]")) },
  { name: "search --json", args: ["search", "deploy", "--json"], check: has("stdout", '"matches": [') },
  { name: "search --json: numbers, key order and escapes as JSON.stringify writes them", args: ["search", "deploy", "--json"], fixtures: { "search.messages": { __raw: RAW_JSON } } },
  { name: "search: the same fixture as text", args: ["search", "deploy"], fixtures: { "search.messages": { __raw: RAW_JSON }, ...USERS, ...AUTH } },
  { name: "search --as-user (no effect on a read)", args: ["search", "deploy", "--as-user"] },
  { name: "search: an empty query", args: ["search", ""] },
  { name: "search: a numeric query stays a string", args: ["search", "123"], fixtures: ONE() },
  { name: "search: no matches", args: ["search", "deploy"], fixtures: { "search.messages": page([]) } },
  { name: "search deploy --count 10, on the recorded fixtures", args: ["search", "deploy", "--count", "10"], fixtures: "recorded", check: has("stdout", "deploy") },
  {
    // The per-command cache shares concurrent lookups of the same person.
    name: "search: two attachments mention the same person", args: ["search", "deploy"],
    fixtures: { ...USERS, ...AUTH, "search.messages": page([{ user: "U00000001", ts: "1700000000.000100", text: "fwd", channel: ch("general"), attachments: [{ is_share: true, text: "a <@U00000007>" }, { is_share: true, text: "b <@U00000007>" }] }]) },
    check: (o) => expect(o.requests.filter((r) => r.method === "users.info" && r.params.user === "U00000007").length).toBe(1),
  },
  {
    name: "search: odd shapes (ts as a number or missing, non-string user, string counts)", args: ["search", "deploy"],
    fixtures: {
      ...USERS, ...AUTH,
      "users.info__user=U00000006": user("U00000006", 42),
      "search.messages": page([
        { ts: 1700000000.5, user: "U00000006", text: "numeric ts", channel: ch("general"), reply_count: "2", reactions: [{ name: "a", count: "x" }, { name: "b", users: "nope" }] },
        { user: 7, username: "named", text: "no ts", channel: "not-an-object" },
        null, 5, "str", [],
        { ts: "1.2.3", text: 12, channel: { is_im: true } },
        { ts: "abc.def", user: "U00000001", text: "bad ts", channel: { name: 5 }, files: [{ name: 3, title: "t", size: "9", id: 4 }] },
        { ts: "1700000000.000100", user: "U00000001", text: "ü<@U00000001>ü", channel: ch("general"), files: "nope", attachments: [null, 1, { text: 5, title: 6 }] },
      ]),
    },
  },

  // No answer, or an answer that is not JSON: ts/slack.ts fetchOrSay and jsonOrSay's words.
  { name: "search: a body that is not JSON", args: ["search", "q"], fixtures: { "search.messages": { __raw: "<html>bad gateway</html>" } }, check: all(exits(1), has("stderr", "the answer (HTTP 200) is not JSON")) },
  { name: "search: a 502 that is not JSON", args: ["search", "q"], fixtures: { "search.messages": { __raw: "<html>bad gateway</html>", __status: 502 } }, check: has("stderr", "(HTTP 502)") },
  { name: "search: nothing listening", args: ["search", "q"], env: { SLACK_API_BASE: "http://127.0.0.1:1/api" }, check: has("stderr", "no answer from http://127.0.0.1:1") },
  { name: "search: an empty SLACK_API_BASE", args: ["search", "q"], env: { SLACK_API_BASE: "" }, check: has("stderr", "no answer from /search.messages?") },
  // --count / -n, and paging.
  { name: "search -n 5: reads pages until it has enough", args: ["search", "deploy", "-n", "5"], fixtures: PAGED },
  { name: "search --count=5", args: ["search", "deploy", "--count=5"], fixtures: PAGED },
  { name: "search --count 7 --json: the last page, holding every match so far", args: ["search", "deploy", "--count", "7", "--json"], fixtures: PAGED },
  { name: "search --count 0", args: ["search", "deploy", "--count", "0"], fixtures: PAGED },
  { name: "search --count 0 --json", args: ["search", "deploy", "--count", "0", "--json"], fixtures: PAGED },
  { name: "search -n 100: stops at the last page", args: ["search", "deploy", "-n", "100"], fixtures: PAGED },
  // Any number yargs makes of --count: searchAll pages while `all.length <
  // max` and slices with it (a negative count from the end, a fraction cut).
  { name: "search --count -1: one page, the last match dropped", args: ["search", "deploy", "--count", "-1"], fixtures: PAGED },
  { name: "search --count 1.5 --json", args: ["search", "deploy", "--count", "1.5", "--json"], fixtures: PAGED },
  { name: "search --count 4.5", args: ["search", "deploy", "--count", "4.5"], fixtures: PAGED },
  { name: "search --count 1e21: every page", args: ["search", "deploy", "--count", "1e21"], fixtures: PAGED },
  // Twice: the array [5, 7] is NaN to `>=` and 0 to slice.
  { name: "search --count twice: every page, no match shown", args: ["search", "deploy", "--count", "5", "--count", "7"], fixtures: PAGED, check: exits(0) },
  { name: "search --count twice --json", args: ["search", "deploy", "-n", "5", "-n", "7", "--json"], fixtures: PAGED },
  {
    name: "search -n 100: stops at an empty page", args: ["search", "deploy", "-n", "100"],
    fixtures: { ...paged([[pm(1), pm(2)], [], [pm(3)]]), ...USERS, ...AUTH },
  },
  {
    name: "search: paging without `pages`, and with a string `pages`", args: ["search", "deploy", "-n", "100", "--json"],
    fixtures: {
      "search.messages__count=100&page=1&query=deploy&sort=timestamp&sort_dir=desc": { ok: true, messages: { matches: [pm(1)], paging: { pages: "2" } } },
      "search.messages__count=100&page=2&query=deploy&sort=timestamp&sort_dir=desc": { ok: true, messages: { matches: [pm(2)] } },
    },
  },
  { name: "search: a response without `messages`", args: ["search", "deploy", "--json"], fixtures: { "search.messages": { ok: true, query: "deploy" } } },
  { name: "search: `messages` without `matches`", args: ["search", "deploy", "--json"], fixtures: { "search.messages": { ok: true, messages: { total: 0 }, after: 1 } } },
  { name: "search: `messages: null`", args: ["search", "deploy", "--json"], fixtures: { "search.messages": { ok: true, messages: null, after: 1 } } },
  // searchAll's `out.messages.matches = …` on a string: the TypeError strict code throws.
  { name: "search: `messages` that is a string", args: ["search", "q"], fixtures: { "search.messages": { ok: true, messages: "x" } }, check: exits(1) },
  { name: "search: `messages` that is a number", args: ["search", "q", "--json"], fixtures: { "search.messages": { ok: true, messages: 5 } }, check: exits(1) },
  { name: "search: `messages` that is an array", args: ["search", "q", "--json"], fixtures: { "search.messages": { ok: true, messages: [1] } } },

  // Where the token comes from.
  { name: "token: none anywhere", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
  { name: "token: SLACK_MCP_XOXP_TOKEN (legacy, no profiles)", args: ["search", "deploy"], env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" } },
  { name: "token: SLACK_BOT_TOKEN (no profiles)", args: ["search", "deploy"], env: { SLACK_TOKEN: null, SLACK_BOT_TOKEN: "xoxp-in-bot-var" } },
  {
    name: "token: an empty SLACK_BOT_TOKEN hides SLACK_MCP_XOXP_TOKEN", args: ["search", "deploy"],
    env: { SLACK_TOKEN: null, SLACK_BOT_TOKEN: "", SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, check: has("stderr", "No Slack token found"),
  },
  { name: "token: an empty SLACK_TOKEN does not count", args: ["search", "deploy"], env: { SLACK_TOKEN: "", SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" } },
  { name: "token: profiles but none selected", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: PROFILES_FILE, check: has("stderr", "Workspace not selected") },
  { name: "token: profile selected in ./.slack-cli/workspace", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "  other \n" } },
  { name: "token: profile selected in ~/.slack-cli/workspace", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" } },
  { name: "token: the local lockfile wins over the global one", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "acme-alice", "work/.slack-cli/workspace": "other" } },
  { name: "token: an empty lockfile is no selection", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": " \n", ".slack-cli/workspace": "other" } },
  { name: "token: lockfile names a missing profile", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "gone" }, check: exits(1) },
  { name: "token: global lockfile names a missing profile", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "gone" }, check: exits(1) },
  { name: "token: SLACK_WORKSPACE", args: ["search", "deploy"], env: { SLACK_TOKEN: null, SLACK_WORKSPACE: "other" }, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "acme-bot" } },
  { name: "token: SLACK_WORKSPACE names a missing profile", args: ["search", "deploy"], env: { SLACK_TOKEN: null, SLACK_WORKSPACE: "gone" }, files: PROFILES_FILE, check: exits(1) },
  { name: "token: -w picks a profile over SLACK_TOKEN", args: ["search", "deploy", "-w", "other"], files: PROFILES_FILE },
  { name: "token: --workspace=NAME", args: ["search", "deploy", "--workspace=other"], files: PROFILES_FILE },
  { name: "token: --workspace NAME", args: ["search", "--workspace", "other", "deploy"], files: PROFILES_FILE },
  { name: "token: -w names a missing profile", args: ["search", "deploy", "-w", "gone"], files: PROFILES_FILE, check: has("stderr", 'Workspace "gone" not found. Available: acme-bot, acme-alice, other') },
  { name: "token: -w with no profiles at all", args: ["search", "deploy", "-w", "gone"], check: has("stderr", "Available: (none)") },
  {
    name: "token: a user token in the legacy variables, with profiles: warned once", args: ["search", "deploy"],
    env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" }, check: has("stderr", "Warning: SLACK_MCP_XOXP_TOKEN"),
  },
  {
    name: "token: no warning when an .env.local up the tree holds the same legacy token", args: ["search", "deploy"],
    env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", ".env.local": "SLACK_MCP_XOXP_TOKEN=xoxp-legacy\n" },
    check: (o) => expect(o.stderr).toBe(""),
  },
  { name: "token: a bot token in the legacy variables is not warned about", args: ["search", "deploy"], env: { SLACK_TOKEN: null, SLACK_BOT_TOKEN: "xoxb-bot" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" } },
  { name: "token: SLACK_TOKEN in ./.slack-hub/.env.local beats profiles", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", "work/.slack-hub/.env.local": "SLACK_TOKEN=xoxp-walked\n" } },
  { name: "token: SLACK_TOKEN in ~/.env.local, at the top of the walk", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other", ".env.local": "SLACK_TOKEN=a\nSLACK_TOKEN=xoxp-last-wins\n" } },
  { name: "token: SLACK_TOKEN in ~/.slack-hub/.env.local", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ".slack-hub/.env.local": "SLACK_TOKEN=xoxp-global-hub\n" } },
  { name: "token: the legacy ~/.slack-term/.env.local", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ".slack-term/.env.local": "SLACK_TOKEN=xoxp-global-term\n" } },
  { name: "token: ./.slack-term/.env.local in the walk", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { "work/.slack-term/.env.local": "SLACK_TOKEN=xoxp-walk-term\n" } },
  { name: "token: an empty SLACK_TOKEN= in the walk is skipped", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { "work/.slack-hub/.env.local": "SLACK_TOKEN=\n", ".env.local": "SLACK_TOKEN=xoxp-next\n" } },
  { name: "dotenv: ~/.slack-cli/.env.local is read first, and the first value wins", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ".slack-cli/.env.local": "SLACK_TOKEN='xoxp-home-local'\n", ".config/slack-cli/.env": "SLACK_TOKEN=xoxp-config\n", "work/.slack-cli/.env.local": "SLACK_TOKEN=xoxp-cwd\n" } },
  { name: "dotenv: ~/.config/slack-cli/.env beats ./.slack-cli/.env.local", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ".config/slack-cli/.env": "SLACK_TOKEN=xoxp-config\n", "work/.slack-cli/.env.local": "SLACK_TOKEN=xoxp-cwd\n" } },
  { name: "dotenv: comments, spaces, quotes, CRLF", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ".config/slack-cli/.env": "# comment\n\n  SLACK_TOKEN = \"xoxp-quoted\"  \r\nOTHER='x\n" } },
  { name: "dotenv: a BOM, lines without =, an empty key, `export`", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { "work/.slack-cli/.env.local": "\uFEFFSLACK_TOKEN=xoxp-bom\nBROKEN LINE\n=novalue\nexport SLACK_TOKEN=ignored\n\"\n" } },
  { name: "dotenv: a lone quote is an empty value", args: ["search", "deploy"], env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, files: { ".config/slack-cli/.env": "SLACK_BOT_TOKEN=\"\n" } },
  { name: "dotenv: the shell's variable beats every dotenv file", args: ["search", "deploy"], env: { SLACK_TOKEN: "xoxp-shell" }, files: { ".config/slack-cli/.env": "SLACK_TOKEN=xoxp-config\n" } },
  { name: "dotenv: SLACK_API_BASE from a dotenv file", args: ["search", "deploy"], env: { SLACK_API_BASE: null }, files: { ".config/slack-cli/.env": "SLACK_API_BASE={mock}/api/\n" } },
  { name: "dotenv: SLACK_RATELIMIT_WAIT_SEC from a dotenv file is read too late to count", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: null }, files: { ".config/slack-cli/.env": "SLACK_RATELIMIT_WAIT_SEC=0\n" }, fixtures: { ...DEPLOY, "search.messages": { __sequence: [{ __status: 429, __retryAfter: 1, ok: false }, page([])] } }, check: has("stderr", "retry after 1s — waiting") },
  { name: "dotenv: SLACK_WORKSPACE from a dotenv file", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.slack-cli/.env.local": "SLACK_WORKSPACE=other\n" } },

  // Session tokens (xoxc-) and their cookie.
  { name: "cookie: xoxc- with SLACK_COOKIE", args: ["search", "deploy"], env: { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-env" } },
  { name: "cookie: xoxc- with the legacy SLACK_MCP_XOXD_COOKIE", args: ["search", "deploy"], env: { SLACK_TOKEN: "xoxc-session", SLACK_MCP_XOXD_COOKIE: "xoxd-legacy" } },
  { name: "cookie: SLACK_COOKIE from the directory walk", args: ["search", "deploy"], env: { SLACK_TOKEN: "xoxc-session" }, files: { "work/.slack-hub/.env.local": "SLACK_COOKIE=xoxd-walked\n" } },
  { name: "cookie: the profile's shared identity cookie", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "acme-alice" } },
  { name: "cookie: -w picks the profile's cookie", args: ["search", "deploy", "-w", "acme-alice"], files: PROFILES_FILE },
  { name: "cookie: a non-session token sends none", args: ["search", "deploy"], env: { SLACK_TOKEN: "xoxp-user", SLACK_COOKIE: "xoxd-env" } },
  {
    name: "cookie: xoxc- without a cookie, rejected", args: ["search", "deploy"], env: { SLACK_TOKEN: "xoxc-session" },
    fixtures: { "search.messages": { ok: false, error: "invalid_auth" } }, check: has("stderr", "Desktop app token (xoxc-) needs its session cookie"),
  },
  { name: "cookie: xoxc- with a cookie, rejected", args: ["search", "deploy"], env: { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-stale" }, fixtures: { "search.messages": { ok: false, error: "invalid_auth" } } },

  // Bot tokens: search needs a user token.
  {
    name: "bot token: falls back to the same team's user-token profile", args: ["search", "deploy"],
    env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "acme-bot" },
    fixtures: { ...DEPLOY, "search.messages": { __byAuth: { "Bearer xoxb-acme-bot": { ok: false, error: "not_allowed_token_type" }, "*": page(DEPLOY_MATCHES.slice(0, 3)) } } },
    check: has("stderr", 'falling back to profile "acme-alice"'),
  },
  {
    name: "bot token: the fallback fails too", args: ["search", "deploy"],
    env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "acme-bot" },
    fixtures: { "search.messages": { __byAuth: { "Bearer xoxb-acme-bot": { ok: false, error: "not_allowed_token_type" }, "*": { ok: false, error: "invalid_auth" } } } },
    check: exits(1),
  },
  {
    name: "bot token: no user-token profile of that team", args: ["search", "deploy"],
    env: { SLACK_TOKEN: "xoxb-unknown" }, files: PROFILES_FILE,
    fixtures: { "search.messages": { ok: false, error: "not_allowed_token_type" } }, check: has("stderr", "search requires a user token"),
  },
  {
    name: "bot token: an error whose text merely contains not_allowed_token_type", args: ["search", "not_allowed_token_type"],
    env: { SLACK_TOKEN: "xoxb-unknown" }, fixtures: { "search.messages": { ok: false, error: "invalid_auth" } }, check: has("stderr", "search requires a user token"),
  },
  { name: "bot token: missing_scope", args: ["search", "deploy"], env: { SLACK_TOKEN: "xoxb-bot" }, fixtures: { "search.messages": { ok: false, error: "missing_scope" } }, check: has("stderr", "lacks the user scope") },
  { name: "bot token: not_allowed_token_type from a user token is a plain error", args: ["search", "deploy"], fixtures: { "search.messages": { ok: false, error: "not_allowed_token_type" } } },

  // Failures.
  {
    name: "error: Slack's error, with the query as URLSearchParams spells it", args: ["search", "a b&c~ü/=+*'()!%"],
    fixtures: { "search.messages": { ok: false, error: "invalid_auth" } }, check: has("stderr", "Slack error on search.messages?query=a+b%26c%7E%C3%BC"),
  },
  { name: "error: a response without `error`", args: ["search", "deploy"], fixtures: { "search.messages": { ok: false } } },
  { name: "error: ok is not exactly true", args: ["search", "deploy"], fixtures: { "search.messages": { ok: "true", messages: { matches: [] } } } },
  { name: "error: on page 2", args: ["search", "deploy", "-n", "10"], fixtures: { ...paged([[pm(1)], [pm(2)]]), "search.messages__count=100&page=2&query=deploy&sort=timestamp&sort_dir=desc": { ok: false, error: "internal_error" } } },
  { name: "error: ratelimited in the body, no waiting allowed", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { "search.messages": { ok: false, error: "ratelimited" } }, check: has("stderr", "retry after 60s") },
  {
    name: "rate limit: HTTP 429, waited out, then answered", args: ["search", "deploy"],
    fixtures: { ...DEPLOY, "search.messages": { __sequence: [{ __status: 429, __retryAfter: 0, ok: false }, page(DEPLOY_MATCHES.slice(0, 2))] } },
    check: has("stderr", "— waiting"),
  },
  {
    name: "rate limit: Retry-After beyond the budget", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: "1" },
    fixtures: { "search.messages": { __status: 429, __retryAfter: 2, ok: false } }, check: has("stderr", "retry after 2s"),
  },
  { name: "rate limit: a Retry-After that is not a number means 60", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: "59" }, fixtures: { "search.messages": { __status: 429, __retryAfter: "soon", ok: false } } },
  { name: "rate limit: Retry-After \" 1.9s\" reads as 1", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { "search.messages": { __status: 429, __retryAfter: " 1.9s", ok: false } } },
  { name: "rate limit: an empty SLACK_RATELIMIT_WAIT_SEC is 0", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: "" }, fixtures: { "search.messages": { __status: 429, __retryAfter: 1, ok: false } } },
  { name: "rate limit: an unreadable SLACK_RATELIMIT_WAIT_SEC is 120", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: "lots" }, fixtures: { "search.messages": { __status: 429, __retryAfter: 121, ok: false } } },
  {
    name: "rate limit: auth.test throttled — retried, then the cache is skipped", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: "0", NODE_ENV: "test" },
    fixtures: { ...ONE(), "auth.test": { __status: 429, __retryAfter: 1, ok: false } }, check: has("stderr", "Warning: Slack rate limit hit on auth.test"),
  },
  {
    name: "rate limit: users.info throttled — the raw id is shown", args: ["search", "deploy"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" },
    fixtures: { ...ONE("hi <@U00000002>"), "users.info__user=U00000001": { __status: 429, __retryAfter: 1, ok: false }, "users.info__user=U00000002": { ok: false, error: "ratelimited" } },
  },

  // The lookup cache (~/.config/slack-cli/cache.json).
  { name: "cache: auth.test fails, so nothing is cached", args: ["search", "deploy"], fixtures: { ...DEPLOY, "auth.test": { ok: false, error: "invalid_auth" } } },
  {
    name: "cache: a fresh entry is used, an expired one is looked up again", args: ["search", "deploy"],
    files: {
      ".config/slack-cli/cache.json": JSON.stringify({
        channels: { "T00000001\t#general": { value: "C00000001", expires: 99999999999999 } },
        users: {
          "T00000001\tU00000001": { value: "alice-cached", expires: 99999999999999 },
          "T00000001\tU00000002": { value: "bob-stale", expires: 1 },
          "T00000002\tU00000003": { value: "other-team", expires: 99999999999999 },
          "T00000001\tU00000004": { value: 4, expires: 99999999999999 },
          "1": { value: "index-like key", expires: 99999999999999.5 },
        },
        extra: true,
      }),
    },
  },
  { name: "cache: a cache.json of another shape", args: ["search", "deploy"], files: { ".config/slack-cli/cache.json": JSON.stringify({ channels: [], users: "x" }) } },
  { name: "cache: a cache.json that is JSON null", args: ["search", "deploy"], files: { ".config/slack-cli/cache.json": "null" } },
  { name: "cache: a handle that is not a string", args: ["search", "deploy"], fixtures: { ...ONE(), "users.info__user=U00000001": user("U00000001", 42) } },
  { name: "cache: a cache.json that cannot be written", args: ["search", "deploy"], files: { ".config/slack-cli/cache.json/": "" } },
];

// `news`: search.messages `to:me`, grouped by LOCAL day relative to now
// (ts/format.ts dayLabel). The fixtures are made once, relative to the time
// this file loads, so both implementations see the same messages; each run
// labels them against its own clock (seconds apart).
const NOW = Math.floor(Date.now() / 1000);
const ago = (sec: number): string => `${NOW - sec}.${String(100 + (sec % 900)).padStart(6, "0")}`;
const NEWS_MATCHES = [
  ...DEPLOY_MATCHES.slice(0, 6).map((m, i) => ({ ...m, ts: ago(60 + i * 1800) })),
  { type: "message", user: "U00000002", ts: ago(86_400 + 120), text: "a day ago <@U00000001>", channel: ch("random") },
  { type: "message", user: "U00000001", ts: ago(86_400 + 7_200), text: "a day and two hours ago", channel: ch("general"), reply_count: 2 },
  { type: "message", user: "U00000004", ts: ago(3 * 86_400), text: "three days ago", channel: { id: "D00000001", is_im: true, name: "U00000003" } },
  { type: "message", user: "U00000004", ts: ago(3 * 86_400 + 3_600), text: "three days and an hour ago", channel: ch("general") },
  { type: "message", user: "U00000002", ts: ago(40 * 86_400), text: "forty days ago", channel: ch("general") },
  { type: "message", user: "U00000002", ts: ago(400 * 86_400), text: "over a year ago", channel: ch("general") },
  ...DEPLOY_MATCHES.slice(6).map((m, i) => ({ ...m, ts: ago(500 * 86_400 + i * 60) })),
];
const NEWS: InlineFixtures = { ...USERS, ...AUTH, "search.messages": page(NEWS_MATCHES) };

const NEWS_CASES: Case[] = [
  { name: "news: default --limit 20, grouped by local day", args: ["news"], fixtures: NEWS, check: all(has("stdout", "\n  ----------------------------\n"), has("stdout", "↪ shared message")) },
  { name: "news --limit 5", args: ["news", "--limit", "5"], fixtures: NEWS },
  { name: "news -l 8", args: ["news", "-l", "8"], fixtures: NEWS },
  { name: "news --limit=0", args: ["news", "--limit=0"], fixtures: NEWS },
  { name: "news --limit 100", args: ["news", "--limit", "100"], fixtures: NEWS },
  { name: "news --as-user", args: ["news", "--as-user", "-l", "3"], fixtures: NEWS },
  { name: "news --limit 5, on the recorded fixtures", args: ["news", "--limit", "5"], fixtures: "recorded" },
  { name: "news: TZ=America/New_York", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "America/New_York" } },
  { name: "news: TZ=Europe/London", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "Europe/London" } },
  { name: "news: TZ=Australia/Lord_Howe (a half-hour DST)", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "Australia/Lord_Howe" } },
  { name: "news: TZ=Asia/Kolkata", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "Asia/Kolkata" } },
  { name: "news: TZ=Pacific/Kiritimati (UTC+14)", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "Pacific/Kiritimati" } },
  { name: "news: TZ=UTC", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "UTC" } },
  { name: "news: TZ unset (the system's zone)", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: null } },
  { name: "news: TZ in POSIX form, America/New_York to bun's own ICU (UTC to Apple's, which knows no EST5EDT)", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "EST5EDT" } },
  { name: "news: TZ naming no zone is UTC", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "Foo/Bar" } },
  { name: "news: a message from before 1970", args: ["news"], fixtures: { "search.messages": page([{ ts: "-86400.000000", text: "old" }]) } },
  { name: "news: a message from 1900", args: ["news"], fixtures: { "search.messages": page([{ ts: "-2208988800.000000", text: "old" }]) } },
  { name: "news: an empty TZ is UTC", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "" } },
  { name: "news: TZ with a leading colon", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: ":America/New_York" } },
  { name: "news: TZ a POSIX rule, the system's zone", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: "EST5EDT,M3.2.0,M11.1.0" } },
  { name: "news: TZ from a dotenv file is never set", args: ["news", "-l", "30"], fixtures: NEWS, env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=America/New_York\n" } },
  { name: "news: no matches", args: ["news"], fixtures: { "search.messages": page([]) } },
  // Any number yargs makes of --limit: `matches.slice(0, limit)`.
  { name: "news --limit -2", args: ["news", "--limit", "-2"], fixtures: NEWS },
  { name: "news --limit 2.9", args: ["news", "--limit", "2.9"], fixtures: NEWS },
  { name: "news --limit twice: nothing", args: ["news", "-l", "1", "--limit", "2"], fixtures: NEWS },
  // Before 1970, a local day all the same.
  { name: "news: a message from before 1970", args: ["news"], fixtures: { ...USERS, "search.messages": page([{ ts: "-86400.000000", text: "old", user: "U00000001", channel: ch("general") }]) } },
  { name: "news: a message from 1965 in New York", args: ["news"], env: { TZ: "America/New_York" }, fixtures: { ...USERS, "search.messages": page([{ ts: "-157766400.000000", text: "old", user: "U00000001", channel: ch("general") }]) } },
  { name: "news: a response without `messages`", args: ["news"], fixtures: { "search.messages": { ok: true } } },
  {
    name: "news: odd shapes (no ts, a ts that is not a number, not an object)", args: ["news"],
    fixtures: { ...USERS, ...AUTH, "search.messages": page([{ user: "U00000001", text: "no ts", channel: ch("general") }, { ts: "abc", text: "bad ts" }, null, 7, { ts: NOW + 0.5, text: "numeric ts", user: "U00000002" }]) },
  },
  { name: "news: -w picks the profile's token", args: ["news", "-w", "other"], fixtures: NEWS, files: PROFILES_FILE },
  { name: "news: -w names a missing profile", args: ["news", "-w", "gone"], files: PROFILES_FILE, check: exits(1) },
  { name: "news: no token", args: ["news"], env: { SLACK_TOKEN: null }, check: has("stderr", "No Slack token found") },
  { name: "news: xoxc- with SLACK_COOKIE", args: ["news", "-l", "3"], fixtures: NEWS, env: { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-env" } },
  // cmdNews passes no cookie: the profile's is not used even with -w.
  { name: "news: xoxc- profile via -w sends resolveCookie()'s cookie, not the profile's", args: ["news", "-w", "acme-alice", "-l", "3"], fixtures: NEWS, files: PROFILES_FILE },
  { name: "news: xoxc- without a cookie, rejected", args: ["news"], env: { SLACK_TOKEN: "xoxc-session" }, fixtures: { "search.messages": { ok: false, error: "invalid_auth" } }, check: has("stderr", "Desktop app token") },
  { name: "news: a bot token gets no fallback", args: ["news"], env: { SLACK_TOKEN: null }, files: { ...PROFILES_FILE, "work/.slack-cli/workspace": "acme-bot" }, fixtures: { "search.messages": { ok: false, error: "not_allowed_token_type" } }, check: exits(1) },
  { name: "news: Slack's error", args: ["news"], fixtures: { "search.messages": { ok: false, error: "invalid_auth" } }, check: has("stderr", "query=to%3Ame") },
  { name: "news: rate limited, then answered", args: ["news", "-l", "3"], fixtures: { ...NEWS, "search.messages": { __sequence: [{ __status: 429, __retryAfter: 0, ok: false }, page(NEWS_MATCHES)] } }, check: has("stderr", "— waiting") },
  { name: "news: a body that is not JSON", args: ["news"], fixtures: { "search.messages": { __raw: "<html>" } }, check: has("stderr", "Slack error on search.messages?query=to%3Ame&sort=timestamp&sort_dir=desc&count=100&page=1: the answer (HTTP 200) is not JSON") },
  { name: "news: a user lookup that is not JSON is the id", args: ["news", "-l", "3"], fixtures: { ...NEWS, "users.info__user=U00000001": { __raw: "<html>" } } },
  { name: "news: the lookup cache", args: ["news", "-l", "4"], fixtures: NEWS, files: { ".config/slack-cli/cache.json": JSON.stringify({ channels: {}, users: { "T00000001\tU00000001": { value: "alice-cached", expires: 99999999999999 } } }) } },
];

// Every invocation here must reach the JavaScript exactly as typed, and the
// file the published `slack` runs: ts/cli.ts, under bun. The package root's
// ts/cli.ts only prints its arguments and runtime; its dist/cli.js, a decoy,
// fails.
const HANDED_BACK: Route[] = [
  { name: "a command in a state not served natively", args: ["stream", "-e", "("] },
  // NaN from yargs: rs/src/yargs.rs hands the whole command line back.
  { name: "news --limit abc", args: ["news", "--limit", "abc"] },
  { name: "news: SLACK_HUB_NO_NATIVE=1", args: ["news"], env: { SLACK_HUB_NO_NATIVE: "1" } },
  { name: "a write command in a state not served natively", args: ["react", "#general:1700000000.000100", "eyes", "--channel-id", "C00000001", "--channel-id", "C00000002"] },
  // NaN from yargs: rs/src/yargs.rs hands the whole command line back.
  { name: "search --count abc", args: ["search", "q", "--count", "abc"] },
  { name: "SLACK_HUB_NO_NATIVE=1", args: ["search", "q"], env: { SLACK_HUB_NO_NATIVE: "1" } },

];

// The process's environment and the files read before any command
// (rs/src/config.rs, rs/src/netenv.rs, rs/src/middleware.rs).
const ENV_CASES: Case[] = [
  // bun has `"TZ" in process.env` always, so the CLI's dotenv files never set it.
  { name: "news: TZ from a dotenv file", args: ["news"], env: { TZ: null }, files: { ".config/slack-cli/.env": "TZ=America/New_York\n" } },
  { name: "search -w with no value", args: ["search", "q", "-w"] },
  { name: "search -w with an empty value", args: ["search", "q", "-w", ""] },
  { name: "search -w that names an Object.prototype key", args: ["search", "q", "-w", "constructor"] },
  // Files the TypeScript fails to read: its runtime's message, exit 1.
  { name: "profiles.json that is not JSON", args: ["search", "q"], files: { ".config/slack-cli/profiles.json": "{nope" } },
  { name: "profiles.json without `profiles`", args: ["search", "q"], files: { ".config/slack-cli/profiles.json": "{}" } },
  { name: "profiles.json with a profile without a token", args: ["search", "q"], files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { a: { team: "x" } } }) } },
  { name: "profiles.json that is a directory", args: ["search", "q"], files: { ".config/slack-cli/profiles.json/": "" } },
  { name: "a lockfile that is a directory", args: ["search", "q"], files: { ...PROFILES_FILE, "work/.slack-cli/workspace/": "" } },
  { name: "a dotenv file that is a directory", args: ["search", "q"], files: { ".config/slack-cli/.env/": "" } },
  // What only bun reads is not read: it configures bun, not the CLI.
  { name: "a bunfig.toml in the cwd", args: ["search", "q"], files: { "work/bunfig.toml": "" } },
  { name: "BUN_OPTIONS", args: ["search", "q"], env: { BUN_OPTIONS: "--smol" } },
  { name: "a cache.json that is not JSON", args: ["search", "q"], files: { ".config/slack-cli/cache.json": "{nope" } },
  // The home is USERPROFILE on Windows.
  // Both runs then share the machine's real home: a search with no matches
  // looks nobody up, so neither reads nor writes its cache.json.
  { name: "HOME unset", args: ["search", "q"], env: { HOME: null }, fixtures: { "search.messages": page([]) }, skip: { win32: "libuv gives a child the parent's USERPROFILE where its environment has none" } },
  // Proxies and certificates, read as bun's fetch reads them (rs/src/netenv.rs).
  { name: "HTTPS_PROXY", args: ["search", "q"], env: { HTTPS_PROXY: "http://127.0.0.1:9" } },
  { name: "no_proxy", args: ["search", "q"], env: { no_proxy: "*" } },
  { name: "NODE_EXTRA_CA_CERTS", args: ["search", "q"], env: { NODE_EXTRA_CA_CERTS: "/nonexistent.pem" } },
  { name: "NODE_TLS_REJECT_UNAUTHORIZED in a dotenv file", args: ["search", "q"], files: { ".config/slack-cli/.env": "NODE_TLS_REJECT_UNAUTHORIZED=0\n" } },
];

const THREAD_FIXTURES: InlineFixtures = { "conversations.replies": { ok: true, messages: DEPLOY_MATCHES }, ...USERS, ...AUTH };
const THREAD_CASES: Case[] = [
  ...["C00000001", "#C00000001", "D00000001", "G00000001"].map(target => ({
    name: `thread: ${target}`, args: ["thread", target, "1700000000.000100"], fixtures: THREAD_FIXTURES,
    check: (o: Outcome) => { expect(o.exit).toBe(0); expect(o.stdout).toContain("@alice"); expect(o.requests[0]?.method).toBe("conversations.replies"); },
  })),
  ...[["--limit", "3"], ["-n", "0"], ["--limit=5"], ["--as-user"]].map(flags => ({
    name: `thread: ${flags.join(" ")}`, args: ["thread", "C00000001", "1700000000.000100", ...flags], fixtures: THREAD_FIXTURES,
  })),
  { name: "thread: workspace and shared desktop cookie", args: ["thread", "C00000001", "1700000000.000100", "-w", "acme-alice"], files: PROFILES_FILE, env: { SLACK_TOKEN: null }, fixtures: THREAD_FIXTURES },
  { name: "thread: empty", args: ["thread", "C00000001", "1700000000.000100"], fixtures: { "conversations.replies": { ok: true, messages: [] } } },
  { name: "thread: non-object messages", args: ["thread", "C00000001", "1700000000.000100"], fixtures: { "conversations.replies": { ok: true, messages: [null, 3, [], "x", {}] } } },
  ...["missing_scope", "channel_not_found", "invalid_auth"].map(error => ({
    name: `thread: ${error}`, args: ["thread", "C00000001", "1700000000.000100"], fixtures: { "conversations.replies": { ok: false, error } },
  })),
  { name: "thread: rate limit, no wait budget", args: ["thread", "C00000001", "1700000000.000100"], env: { SLACK_RATELIMIT_WAIT_SEC: "0" }, fixtures: { "conversations.replies": { __status: 429, __headers: { "retry-after": "1" }, ok: false } } },
];
HANDED_BACK.push(
  // Targets other than an id, and ISO stamps, are native: tests/parity/channels-users.test.ts;
  // --json, --format and --since too: tests/parity/read.test.ts.
  { name: "thread: no-native override", args: ["thread", "C00000001", "1700000000.000100"], env: { SLACK_HUB_NO_NATIVE: "1" } },
);

// With a package root — installed from npm — `search` is still served natively.
const NATIVE_WITH_ROOT: Case[] = [
  { name: "installed: thread is native", args: ["thread", "C00000001", "1700000000.000100"], fixtures: THREAD_FIXTURES },
  { name: "installed: search is native", args: ["search", "deploy"] },
  { name: "installed: search --json is native", args: ["search", "deploy", "--json", "-n", "3"] },
  { name: "installed: news is native", args: ["news", "-l", "5"], fixtures: NEWS },
];

// ─────────────────────────────── tests ───────────────────────────────

// What JavaScript itself decides, answered as it does: JSON that serde_json
// alone does not read, bun's TypeError and RangeError at the newline repair,
// and a mention id that is a RegExp pattern.
const RUNTIME: Case[] = [
  { name: "a lone surrogate", args: ["search", "q"], fixtures: { "search.messages": { __raw: String.raw`{"ok":true,"messages":{"matches":[{"text":"\ud800"}]}}` } } },
  {
    name: "a null block next to rich_text", args: ["search", "q"],
    fixtures: { "search.messages": page([{ text: "a b", blocks: [{ type: "rich_text", elements: [] }, null] }]) },
  },
  {
    name: "an emoji code point past U+10FFFF", args: ["search", "q"],
    fixtures: { "search.messages": page([{ text: "a b", blocks: [{ type: "rich_text", elements: [{ type: "rich_text_section", elements: [{ type: "emoji", name: "x", unicode: "110000" }, { type: "text", text: "\nb" }] }] }] }]) },
  },
  { name: "a mention id a RegExp cannot hold", args: ["search", "q"], fixtures: { "search.messages": page([{ text: "<@U1234567(8>" }]) } },
  { name: "a mention id that is a pattern", args: ["search", "q"], fixtures: { "search.messages": page([{ text: "<@U1234567[8|x> <@U1234567> <@U1234567\\|y> z>" }]) } },
];

parity("parity: TypeScript against Rust", [...SEARCH, ...NEWS_CASES, ...THREAD_CASES, ...ENV_CASES]);
parity("parity: what JavaScript itself decides", RUNTIME);

// A lone surrogate is U+FFFD as soon as it is read: printed as text that is
// what bun writes too (above), but JSON.stringify would write the escape
// `\ud800` where the binary writes the character U+FFFD. A number past f64
// (Infinity to JavaScript) is read as null.
native("native: JSON serde_json alone does not read", [
  {
    name: "search --json: a lone surrogate and a number past f64", args: ["search", "q", "--json"],
    fixtures: { "search.messages": { __raw: String.raw`{"ok":true,"messages":{"matches":[{"text":"a\ud800b","n":1e400}],"paging":{"pages":1}}}` } },
    expect: (o) => { expect(o.exit).toBe(0); expect(o.stdout).toContain('"text": "a\ufffdb"'); expect(o.stdout).toContain('"n": null'); },
  },
]);

// A proxy that only a dotenv file of the CLI's own sets (~/.config/slack-cli/.env):
// bun 1.4.0's fetch looked at proxies only as bun started, later bun at every
// request; the binary uses it, as the newer bun does. The proxy here listens
// nowhere, so the search fails at it, in the TypeScript's words.
native("native: a proxy in a dotenv file is used", [
  {
    name: "a proxy in a dotenv file", args: ["search", "q"], files: { ".config/slack-cli/.env": "HTTP_PROXY=http://127.0.0.1:9\n" },
    expect: (o) => { expect(o.exit).toBe(1); expect(o.stdout).toBe(""); expect(o.stderr).toMatch(/^Slack request failed on search\.messages\?.*: no answer from <mock>\n$/); expect(o.requests).toEqual([]); },
  },
]);

handedBack("parity: what the binary hands back to the JavaScript", HANDED_BACK);

describe.skipIf(!ENABLED || SELF)("parity: without bun", () => {
  // ts/cli.ts is bun's to run (its first line asks for bun), so without bun the
  // hand-back says bun is needed, and a node on PATH is not given the file.
  test("without bun, a hand-back says bun is needed", { timeout: 60_000 }, async () => {
    const root = pkg();
    const path = realpathSync(mkdtempSync(join(tmpdir(), "slack-parity-path-")));
    try {
      writeFileSync(join(path, "node"), '#!/bin/sh\necho "node was given $1" >&2\nexit 9\n', { mode: 0o755 });
      const out = await run(RS_IMPL, { args: ["stream", "-e", "("] }, { SLACK_HUB_PACKAGE_ROOT: root, PATH: path });
      const script = join(root, "ts", "cli.ts");
      // Windows: in the words and exit code of the command prompt's shim
      // (rs/src/js_fallback.rs missing_runtime).
      expect({ stdout: out.stdout, stderr: out.stderr, exit: out.exit }).toEqual(WIN ? {
        stdout: "",
        stderr: `cannot run ${script}: it needs bun; bun was not found in PATH. See https://bun.sh\n`,
        exit: 1,
      } : {
        stdout: "",
        stderr: `cannot run ${script}: it needs bun, which could not be started (No such file or directory (os error 2)). See https://bun.sh\n`,
        exit: 127,
      });
    } finally {
      rmSync(root, { recursive: true, force: true });
      rmSync(path, { recursive: true, force: true });
    }
  });
});

nativeWithRoot("parity: installed from npm", NATIVE_WITH_ROOT);

// ─────────────────────── terminals and closed pipes ───────────────────────

const TERMINAL: Case[] = [
  { name: "terminal: news output", args: ["news", "-l", "8"], fixtures: NEWS, check: has("stdout", "----------------------------") },
  { name: "terminal: an error is red, as bun's console.error prints it", args: ["search", "deploy"], env: { SLACK_TOKEN: null }, check: has("stdout", "\x1b[31mNo Slack token found") },
  { name: "terminal: NO_COLOR=1", args: ["search", "deploy"], env: { SLACK_TOKEN: null, NO_COLOR: "1" }, check: (o) => expect(o.stdout).not.toContain("\x1b[") },
  { name: "terminal: an empty NO_COLOR still colours", args: ["search", "deploy"], env: { SLACK_TOKEN: null, NO_COLOR: "" } },
  { name: "terminal: search output", args: ["search", "deploy"], check: has("stdout", "↪ shared message") },
  {
    name: "terminal: a warning, then the results", args: ["search", "deploy", "-n", "2"],
    env: { SLACK_TOKEN: null, SLACK_MCP_XOXP_TOKEN: "xoxp-legacy" }, files: { ...PROFILES_FILE, ".slack-cli/workspace": "other" }, check: has("stdout", "Warning:"),
  },
];

const BIG: InlineFixtures = {
  ...USERS, ...AUTH,
  "search.messages": page(Array.from({ length: 100 }, (_, i) => ({ user: "U00000001", ts: `17000000${String(i).padStart(2, "0")}.000100`, text: `${"x".repeat(4000)} ${i}`, channel: ch("general") }))),
};

onATerminal("parity: on a terminal", TERMINAL);

// A reader that goes away mid-output makes the CLI exit 141, like a shell's SIGPIPE.
// A real pipe, as a shell gives one: the writer always sees EPIPE. (bun, like
// Node's libuv, gives a child's stdio a socket pair instead, where the error
// is EPIPE or ENOTCONN depending on timing — for both implementations alike —
// so that cannot be compared run against run.)
const piped = (impl: Impl): Impl => ({
  cmd: "bash",
  args: ["-c", '"$@" | head -c 100 > /dev/null; echo "exit ${PIPESTATUS[0]}" >&2', "piped", impl.cmd, ...impl.args],
});

describe.skipIf(!ENABLED || process.platform === "win32")("parity: a reader that goes away", () => {
  test("stdout piped into `head -c 100`: exit 141, nothing else on stderr", { timeout: 60_000 }, async () => {
    const c: Case = { name: "closed pipe", args: ["search", "deploy"], fixtures: BIG };
    const pick = (o: Outcome) => ({ exit: o.exit, stderr: o.stderr });
    const tsOut = await run(piped(TS_IMPL), c);
    expect(tsOut.stderr).toBe("exit 141\n");
    const rsOut = await run(piped(RS_IMPL), c);
    expect(pick(rsOut)).toEqual(pick(tsOut));
  });
});

describe.skipIf(ENABLED)("parity (no Rust binary)", () => {
  test.skip("build it with `cargo build --release --manifest-path rs/Cargo.toml`, or set PARITY_SELF=1", () => {});
});

// Parity: the outbox — `outbox add`, `outbox ls`, `outbox flush` — and
// `sent`, served by the Rust binary (rs/src/outbox.rs, rs/src/sent.rs), with
// the redaction they write through (rs/src/redact.rs: gitleaks' rules on an
// ECMAScript regex engine) and the sent log (rs/src/sentlog.rs). See
// tests/parity.test.ts for what a case compares.
//
// Every case runs the binary with the real package as its root.
//
// `outbox add` names its file after the time and its pid: the runner makes
// that `<now>-<pid>.yml` (outboxName). `sent` reads a sent.sqlite the case
// seeds with SQL (the runner's `sqlite`), and the runner compares the file
// by its rows. Fake secrets are put together from pieces at run time, so
// that none sits in the repository looking like a token.
//
// redact-corpus.ts holds a corpus of texts; the test at the bottom checks
// that bun still finds in each what redact.json records, and still builds
// the rules whose digest it records: what `cargo test` compares
// rs/src/redact.rs and rs/src/gitleaks.rs against.
import { describe, test, expect } from "../harness.ts";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import {
  stdinOnWindows, caseTest, WIN, ENABLED, HERE, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, all, answers, dump, exits, has, native, run, same,
  type Case, type InlineFixtures, type Outcome,
} from "./runner.ts";
import { redactJson } from "./redact-corpus.ts";

/** TypeScript and binary on one case. */
function nativeParity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 60_000, async () => {
        const tsOut = await run(TS_IMPL, c);
        c.check?.(tsOut);
        expect(tsOut.signal).toBeNull();
        const rsOut = await run(RS_IMPL, c, SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT });
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);
const file = (path: string, text: string) => (o: Outcome) => expect(o.files[path]).toBe(text);
const gone = (path: string) => (o: Outcome) => expect(o.files[path]).toBeUndefined();
const posts = (n: number) => (o: Outcome) => expect(o.requests.filter((r) => r.method === "chat.postMessage").length).toBe(n);

const SCOPE = "work/.slack-hub";
const OUTBOX = `${SCOPE}/outbox`;
const SCOPE_DIRS = { [`${SCOPE}/inbox/`]: "", [`${SCOPE}/archived/`]: "", [`${OUTBOX}/`]: "", [`${SCOPE}/sent/`]: "" };
const NEW = `${OUTBOX}/<now>-<pid>.yml`;

/** Token-shaped strings, put together here so that none is a literal. */
const fake = {
  pat: () => ["gh", "p_", "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5"].join(""),
  key: () => ["api", "_key", " = ", '"', "Zq8Wn2Lk5Vb7Xc1Mz9Pd4Rt6Yh3Gf0Js", '"'].join(""),
  url: () => ["https://example.com/cb?", "tok", "en=", "Hk3Jd9Lq2Wm7Xp5Zr8Vn"].join(""),
  sk: () => ["s", "k-", "proj-", "Qw9Er8Ty7Ui6Op5As4Df3Gh2Jk1Lz0Xc9Vb8"].join(""),
};

// ─────────────────────────────── outbox add ───────────────────────────────

const ADD: Case[] = [
  {
    name: "add: a reply queued in the scope",
    args: ["outbox", "add", "board", "hello"], files: SCOPE_DIRS,
    check: all(exits(0), has("stdout", "<tmp>/home/work/.slack-hub/outbox/<now>-<pid>.yml\n"), file(NEW, "to: board\ntext: hello\n"), noRequests),
  },
  { name: "add: no scope here: the global one", args: ["outbox", "add", "board", "hi"], check: file(".config/slack-hub/outbox/<now>-<pid>.yml", "to: board\ntext: hi\n") },
  { name: "add: SLACK_HUB_HOME is the global scope", args: ["outbox", "add", "board", "hi"], env: { SLACK_HUB_HOME: "{home}/hub" }, check: has("stdout", "<tmp>/home/hub/outbox/") },
  { name: "add: SLACK_HUB_HOME empty: a relative outbox", args: ["outbox", "add", "board", "hi"], env: { SLACK_HUB_HOME: "" }, check: has("stdout", "outbox/<now>-<pid>.yml") },
  { name: "add: a scope above the working directory", args: ["outbox", "add", "board", "hi"], files: { "work/.slack-hub/": "", "work/deep/er/": "" }, check: has("stdout", "work/.slack-hub/outbox/") },
  { name: "add: a legacy .slack-term/", args: ["outbox", "add", "board", "hi"], files: { "work/.slack-term/": "" }, check: has("stdout", ".slack-term/outbox/") },
  { name: "add: --in-reply-to", args: ["outbox", "add", "#general:1700000000.000100", "ok", "--in-reply-to", "1700000000.000200"], files: SCOPE_DIRS, check: file(NEW, "to: \"#general:1700000000.000100\"\ntext: ok\nin_reply_to: \"1700000000.000200\"\n") },
  { name: "add: an empty --in-reply-to is left out", args: ["outbox", "add", "board", "ok", "--in-reply-to="], files: SCOPE_DIRS, check: file(NEW, "to: board\ntext: ok\n") },
  { name: "add: a permalink destination", args: ["outbox", "add", "https://acme.slack.com/archives/C00000001/p1700000000000100?thread_ts=1700000000.000100&cid=C00000001", "ok"], files: SCOPE_DIRS },
  { name: "add: text YAML must quote", args: ["outbox", "add", "yes", "- a: b # c\n  'q' \"d\"\n\ttab ¥ \\n 123"], files: SCOPE_DIRS },
  { name: "add: numbers and booleans as text", args: ["outbox", "add", "123", "true"], files: SCOPE_DIRS },
  { name: "add: Unicode", args: ["outbox", "add", "ボード", "完了しました 😀 𠀋 Ünïcödé ŞTRÁSSE"], files: SCOPE_DIRS },
  { name: "add: trailing spaces and blank lines", args: ["outbox", "add", "board", "  a  \n\n b \n"], files: SCOPE_DIRS },
  { name: "add: a token is redacted before it is written", args: ["outbox", "add", "board", `here: ${fake.pat()} ok`], files: SCOPE_DIRS, check: all(has("stderr", "⚠ redacted before queueing: github-pat\n"), file(NEW, "to: board\ntext: \"here: [redacted:github-pat] ok\"\n")) },
  { name: "add: several kinds", args: ["outbox", "add", "board", `${fake.key()}\nsee ${fake.url()}&x=1\n認証コード 482913 です\n${fake.sk()}`], files: SCOPE_DIRS, check: has("stderr", "⚠ redacted before queueing: ") },
  { name: "add: a placeholder with a ; after it is", args: ["outbox", "add", "board", "?key=xxxxxxxx; ok"], files: SCOPE_DIRS, check: has("stderr", "url-secret-param") },
  { name: "add: a placeholder is not a secret", args: ["outbox", "add", "board", "use ?token=<your token> or ?key=xxxxxxxx and order 482913 shipped"], files: SCOPE_DIRS, check: (o) => expect(o.stderr).toBe("") },
  stdinOnWindows<Case>({ name: "add: - reads stdin", args: ["outbox", "add", "board", "-"], stdin: "from stdin\nline two\n\n  \n", files: SCOPE_DIRS, check: file(NEW, "to: board\ntext: \"from stdin\\nline two\"\n") }),
  stdinOnWindows<Case>({ name: "add: stdin with a secret", args: ["outbox", "add", "board", "-"], stdin: `${fake.key()}\n`, files: SCOPE_DIRS, check: has("stderr", "⚠ redacted") }),
  stdinOnWindows<Case>({ name: "add: stdin that is only space", args: ["outbox", "add", "board", "-"], stdin: " \n\t\n", check: all(exits(1), has("stderr", "Error: message is empty\n")) }),
  stdinOnWindows<Case>({ name: "add: empty stdin", args: ["outbox", "add", "board", "-"], check: all(exits(1), has("stderr", "Error: message is empty\n")) }),
  stdinOnWindows<Case>({ name: "add: dest - (yargs makes it \"\") and an empty message read stdin", args: ["outbox", "add", "-", ""], stdin: "piped", files: SCOPE_DIRS, check: file(NEW, "to: \"\"\ntext: piped\n") }),
  { name: "add: an empty message", args: ["outbox", "add", "board", ""], check: all(exits(1), has("stderr", "Error: message is empty\n"), (o) => expect(o.files[`${OUTBOX}/`]).toBeUndefined()) },
  { name: "add: a message of spaces", args: ["outbox", "add", "board", " 　 "], check: all(exits(1), has("stderr", "Error: message is empty")) },
  { name: "add: outbox/ is a file", args: ["outbox", "add", "board", "hi"], files: { [OUTBOX]: "x" }, check: all(exits(1), has("stderr", "EEXIST")) },
  { name: "add: no token", args: ["outbox", "add", "board", "hi"], env: { SLACK_TOKEN: null }, check: all(exits(1), has("stderr", "No Slack token found")) },
  { name: "add: no message", args: ["outbox", "add", "board"], check: exits(1) },
  { name: "add: --help", args: ["outbox", "add", "--help"], check: exits(0) },
  { name: "outbox: no subcommand", args: ["outbox"], check: all(exits(1), has("stderr", "outbox needs a subcommand: add, ls, flush")) },
];

// ─────────────────────────────── outbox ls ───────────────────────────────

const QUEUED = {
  ...SCOPE_DIRS,
  [`${OUTBOX}/2026-01-01T00-00-00-000Z-1.yml`]: "to: board\ntext: first\n",
  [`${OUTBOX}/2026-01-01T00-00-01-000Z-1.yml`]: "to: \"#general:1700000000.000100\"\ntext: second\nattempts: 2\nerror: \"Error: channel not found — check the target.\"\n",
  [`${OUTBOX}/2026-01-01T00-00-02-000Z-1.yml`]: "to: x\ntext: t\nattempts: 1\n",
  [`${OUTBOX}/2026-01-01T00-00-03-000Z-1.yml`]: "to: x\ntext: t\nattempts: 0\nerror: hidden\n",
  [`${OUTBOX}/2026-01-01T00-00-04-000Z-1.yml`]: "to: x\ntext: t\nattempts: \"3\"\nerror: null\n",
  [`${OUTBOX}/2026-01-01T00-00-05-000Z-1.yml`]: "to: x\ntext: t\nattempts: [1, 2]\nerror: [a, b]\n",
  [`${OUTBOX}/B-upper.yml`]: "to: upper\ntext: sorts before lower case\n",
  [`${OUTBOX}/no-text.yml`]: "to: x\n",
  [`${OUTBOX}/to-number.yml`]: "to: 5\ntext: t\n",
  [`${OUTBOX}/a-list.yml`]: "- to: x\n  text: t\n",
  [`${OUTBOX}/not-yaml.txt`]: "to: x\ntext: t\n",
  [`${OUTBOX}/empty.yml`]: "",
};

const LS: Case[] = [
  { name: "ls: the queue, by file name", args: ["outbox", "ls"], files: QUEUED, check: all(exits(0), has("stdout", "-1.yml\t#general:1700000000.000100\tattempts=2\tError: channel not found — check the target.\n"), noRequests) },
  { name: "list: the alias", args: ["outbox", "list"], files: QUEUED },
  { name: "ls: nothing queued", args: ["outbox", "ls"], files: SCOPE_DIRS, check: all(exits(0), (o) => expect(o.stdout).toBe("")) },
  { name: "ls: no outbox/", args: ["outbox", "ls"], check: exits(0) },
  { name: "ls: outbox/ is a file", args: ["outbox", "ls"], files: { [OUTBOX]: "x" }, check: exits(0) },
  { name: "ls: the global scope", args: ["outbox", "ls"], files: { ".config/slack-hub/outbox/q.yml": "to: board\ntext: hi\n" }, check: has("stdout", "<tmp>/home/.config/slack-hub/outbox/q.yml\tboard\n") },
  { name: "ls: no token", args: ["outbox", "ls"], env: { SLACK_TOKEN: null }, check: exits(1) },
];

// ─────────────────────────────── outbox flush ───────────────────────────────

const CHANNELS = { ok: true, channels: [{ id: "C00000002", name: "random" }, { id: "C00000001", name: "General" }] };
const PERMALINK = (ts: string, ch = "C00000001") => ({ ok: true, permalink: `https://acme.slack.com/archives/${ch}/p${ts.replace(".", "")}` });
const FLUSH_FIX: InlineFixtures = {
  "conversations.list": CHANNELS,
  "conversations.replies": { ok: true, messages: [{ ts: "1700000000.000500", thread_ts: "1700000000.000100", text: "a reply" }] },
  "chat.getPermalink": PERMALINK("1700000000.000900"),
  ...USERS,
};
const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone" };

/** safetyCode("outbox", who, ...`channel:thread:text`). */
const flushCode = (bot: boolean, ...items: [string, string, string][]): string =>
  createHash("sha256").update(["outbox", bot ? "bot" : "user", ...items.map((i) => i.join(":"))].join("\n")).digest("hex").slice(0, 4);

const SETTINGS = `${SCOPE}/settings.yml`;
const IDS = { ".config/slack-hub/settings.yml": "identities:\n  deploy-bot: {kind: bot, env: DEPLOY_TOKEN}\n  alice: {kind: user, env: ALICE_TOKEN}\n" };
const SUBS = "subscriptions:\n  board: {channel: C00000001, thread_ts: \"1700000000.000100\"}\n  chan: {channel: C00000002}\n";
const queued = (name: string, body: string) => ({ [`${OUTBOX}/${name}.yml`]: body });
const ONE_ITEM = { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "to: board\ntext: hello there\n") };
const ONE_CODE = flushCode(false, ["C00000001", "1700000000.000100", "hello there"]);
const INBOX_ENTRY = `${SCOPE}/inbox/C00000001-1700000000.000200.yml`;
const ENTRY = "ts: \"1700000000.000200\"\nchannel: C00000001\ntext: a question\nuser: U00000001\npermalink: x\nalias: board\nreceived_at: \"2026-01-02T03:04:05.678Z\"\n";

/** A batch: an alias, a `#name:ts`, a permalink, a bare ts, refused ones. */
const BATCH = {
  ...SCOPE_DIRS,
  [SETTINGS]: `channel: C00000002\n${SUBS}`,
  ...queued("1-alias", "to: board\ntext: one\nin_reply_to: \"1700000000.000200\"\n"),
  ...queued("2-name", "to: \"#general:1700000000.000300\"\ntext: |-\n  two\n  lines\n"),
  ...queued("3-permalink", "to: https://acme.slack.com/archives/C00000001/p1700000000000500\ntext: three 😀\nattempts: 2\nerror: earlier failure\n"),
  ...queued("4-bare-ts", "to: \"1700000000.000400\"\ntext: four\n"),
  ...queued("5-not-a-thread", "to: \"#general\"\ntext: five\n"),
  ...queued("6-empty-dest", "to: \"\"\ntext: six\n"),
  ...queued("7-glued-url", "to: board\ntext: see:https://example.com/x\n"),
  ...queued("8-unknown-channel", "to: \"#nowhere:1700000000.000100\"\ntext: eight\n"),
  [INBOX_ENTRY]: ENTRY,
};
const BATCH_CODE = flushCode(false,
  ["C00000001", "1700000000.000100", "one"], ["C00000001", "1700000000.000300", "two\nlines"],
  ["C00000001", "1700000000.000100", "three 😀"], ["C00000002", "1700000000.000400", "four"]);

const FLUSH: Case[] = [
  { name: "flush: nothing queued", args: ["outbox", "flush"], files: SCOPE_DIRS, check: all(exits(0), has("stderr", "nothing in <tmp>/home/work/.slack-hub/outbox\n"), noRequests) },
  { name: "flush: no outbox/", args: ["outbox", "flush"], check: all(exits(0), has("stderr", "nothing in <tmp>/home/.config/slack-hub/outbox")) },
  {
    name: "flush: the gate, without --code",
    args: ["outbox", "flush"], files: ONE_ITEM, fixtures: FLUSH_FIX, env: QUIET,
    check: all(exits(1), has("stdout", "OUTBOX — 1 reply:\n  → C00000001 thread 1700000000.000100: hello there\n"), has("stderr", `Rerun with --code=${ONE_CODE}\n`), posts(0)),
  },
  { name: "flush: the gate with its clock", args: ["outbox", "flush"], files: ONE_ITEM, fixtures: FLUSH_FIX, env: { SLACK_QUIET_START: "5", SLACK_QUIET_END: "5" }, check: all(exits(1), has("stdout", "🕐 <now> (Asia/Tokyo, sender")) },
  { name: "flush: the gate in quiet hours", args: ["outbox", "flush"], files: ONE_ITEM, fixtures: FLUSH_FIX, env: { SLACK_QUIET_START: "0", SLACK_QUIET_END: "24", SLACK_QUIET_TZ: "Europe/London" }, check: has("stdout", "⚠ QUIET HOURS (0:00-24:00)") },
  { name: "flush: a wrong code", args: ["outbox", "flush", "--code", "zzzz"], files: ONE_ITEM, fixtures: FLUSH_FIX, env: QUIET, check: all(exits(1), has("stderr", `Code mismatch (got zzzz, expected ${ONE_CODE})`), posts(0)) },
  { name: "flush: an empty code", args: ["outbox", "flush", "--code="], files: ONE_ITEM, fixtures: FLUSH_FIX, env: QUIET, check: has("stderr", "Code mismatch (got , expected") },
  {
    name: "flush: sent, recorded, the outbox file gone",
    args: ["outbox", "flush", "--code", ONE_CODE], files: ONE_ITEM, fixtures: FLUSH_FIX, env: QUIET,
    check: all(exits(0), posts(1), has("stdout", "✓ https://acme.slack.com/archives/C00000001/p1700000000000900  (<tmp>/home/work/.slack-hub/sent/a.yml)\n"), gone(`${OUTBOX}/a.yml`)),
  },
  {
    name: "flush: a batch, refusals and all",
    args: ["outbox", "flush"], files: BATCH, fixtures: FLUSH_FIX, env: QUIET,
    check: all(exits(1), has("stderr", "refused (stays queued): "), has("stdout", "OUTBOX — 4 replies:\n"), has("stderr", `Rerun with --code=${BATCH_CODE}`)),
  },
  {
    name: "flush: a batch sent",
    args: ["outbox", "flush", "--code", BATCH_CODE], files: BATCH,
    fixtures: { ...FLUSH_FIX, "chat.postMessage": { __sequence: [{ ok: true, ts: "1700000001.000100" }, { ok: true, ts: "1700000002.000100" }, { ok: true, ts: "1700000003.000100" }, { ok: true, ts: "1700000004.000100" }] } },
    env: QUIET,
    check: all(exits(0), posts(4), gone(INBOX_ENTRY), (o) => expect(o.files[`${SCOPE}/archived/C00000001-1700000000.000200.yml`]).toBeDefined()),
  },
  {
    name: "flush: one fails, the rest go",
    args: ["outbox", "flush", "--code", BATCH_CODE], files: BATCH,
    fixtures: { ...FLUSH_FIX, "chat.postMessage": { __whenBodyIncludes: { needle: "two", response: { ok: false, error: "not_in_channel" } } } },
    env: QUIET,
    check: all(exits(1), posts(4), has("stderr", "✗ <tmp>/home/work/.slack-hub/outbox/2-name.yml: Slack error on chat.postMessage: not_in_channel\n")),
  },
  {
    name: "flush: a gateway answers instead of Slack: it may have been posted",
    args: ["outbox", "flush", "--code", ONE_CODE], files: ONE_ITEM, env: QUIET,
    fixtures: { ...FLUSH_FIX, "chat.postMessage": { __raw: "<html>", __status: 502 } },
    check: all(exits(1), posts(1), has("stderr", "is not JSON — it may have been posted: read the thread before you flush it again\n"), (o) => expect(o.files[`${OUTBOX}/a.yml`]).toContain("may have been posted")),
  },
  {
    name: "flush: a friendly error, attempts counted up",
    args: ["outbox", "flush", "--code", flushCode(false, ["C00000001", "1700000000.000100", "x"], ["C00000001", "1700000000.000100", "y"])],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "to: board\ntext: x\nattempts: 1\nerror: old\n"), ...queued("b", "to: board\ntext: y\nattempts: \"2\"\n") },
    fixtures: { ...FLUSH_FIX, "chat.postMessage": { ok: false, error: "channel_not_found" } }, env: QUIET,
    check: all(exits(1), has("stderr", "Error: channel not found — check the target."), file(`${OUTBOX}/b.yml`, "to: board\ntext: \"y\"\nattempts: \"21\"\nerror: \"Error: channel not found — check the target.\"\n")),
  },
  {
    name: "flush: no permalink: the ts",
    args: ["outbox", "flush", "--code", ONE_CODE], files: ONE_ITEM, fixtures: { ...FLUSH_FIX, "chat.getPermalink": { ok: false, error: "nope" } }, env: QUIET,
    check: has("stdout", "✓ 1700000000.000100  ("),
  },
  {
    name: "flush: the lane prefix goes on, a secret note in the preview",
    args: ["outbox", "flush"],
    files: { ...SCOPE_DIRS, [SETTINGS]: `prefix: "[ops]"\n${SUBS}`, ...queued("a", "to: board\ntext: \"[ops@host] done [redacted:github-pat]\"\n"), ...queued("b", "to: board\ntext: \"[ops]\"\n") },
    fixtures: FLUSH_FIX, env: QUIET,
    check: all(has("stdout", "[ops] done [redacted:github-pat]  (secrets were masked when queued: this is what posts)"), has("stderr", "b.yml: empty")),
  },
  {
    name: "flush: a secret written into the queue by hand is redacted in sent/",
    args: ["outbox", "flush", "--code", flushCode(false, ["C00000001", "1700000000.000100", `key ${fake.pat()}`])],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", `to: board\ntext: key ${fake.pat()}\nredacted: [old]\n`) },
    fixtures: FLUSH_FIX, env: QUIET,
    check: file(`${SCOPE}/sent/a.yml`, "to: board\ntext: \"key [redacted:github-pat]\"\nredacted: \n  - github-pat\nts: \"1700000000.000100\"\npermalink: https://acme.slack.com/archives/C00000001/p1700000000000900\nchannel: C00000001\nthread_ts: \"1700000000.000100\"\nsent_at: <now>\n"),
  },
  {
    name: "flush: a long, controlled preview line",
    args: ["outbox", "flush"],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", `to: board\ntext: "\\e[31mred\\e[0m ${"長".repeat(60)}😀😀 tail"\n`) },
    fixtures: FLUSH_FIX, env: QUIET,
  },
  {
    name: "flush: a trailing-punctuation warning",
    args: ["outbox", "flush"], files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "to: board\ntext: see https://example.com/x.\n") }, fixtures: FLUSH_FIX, env: QUIET,
    check: has("stderr", "⚠ URL ends in punctuation"),
  },
  {
    name: "flush: as the bot",
    args: ["outbox", "flush", "--as-bot", "--code", flushCode(true, ["C00000001", "1700000000.000100", "hello there"])],
    files: ONE_ITEM, fixtures: FLUSH_FIX, env: { ...QUIET, SLACK_BOT_TOKEN: "xoxb-fake-bot" },
    check: all(exits(0), (o) => expect(o.requests.find((r) => r.method === "chat.postMessage")?.auth).toBe("Bearer xoxb-fake-bot")),
  },
  { name: "flush: as the bot, the gate", args: ["outbox", "flush", "--as-bot"], files: ONE_ITEM, fixtures: FLUSH_FIX, env: { ...QUIET, SLACK_BOT_TOKEN: "xoxb-fake-bot" }, check: has("stdout", "OUTBOX — 1 reply as the bot:") },
  { name: "flush: settings' as_bot", args: ["outbox", "flush"], files: { ...ONE_ITEM, [SETTINGS]: `as_bot: true\n${SUBS}` }, fixtures: FLUSH_FIX, env: { ...QUIET, SLACK_BOT_TOKEN: "xoxb-fake-bot" }, check: has("stdout", "as the bot") },
  { name: "flush: --no-as-bot over settings", args: ["outbox", "flush", "--no-as-bot"], files: { ...ONE_ITEM, [SETTINGS]: `as_bot: true\n${SUBS}` }, fixtures: FLUSH_FIX, env: { ...QUIET, SLACK_BOT_TOKEN: "xoxb-fake-bot" }, check: has("stdout", "OUTBOX — 1 reply:") },
  { name: "flush: as the bot without a bot token", args: ["outbox", "flush", "--as-bot"], files: ONE_ITEM, fixtures: FLUSH_FIX, env: QUIET, check: all(exits(1), has("stderr", "Error: as_bot needs a bot token (SLACK_BOT_TOKEN)\n"), noRequests) },
  {
    name: "flush: restricted, --as-bot refused",
    args: ["outbox", "flush", "--as-bot"], files: { ...ONE_ITEM, [SETTINGS]: `restrict_to_subscriptions: true\n${SUBS}` }, fixtures: FLUSH_FIX, env: { ...QUIET, SLACK_BOT_TOKEN: "xoxb-fake-bot" },
    check: all(exits(2), has("stderr", "is restricted: as_bot comes from settings.yml; --as-bot is refused")),
  },
  {
    name: "flush: restricted, a thread outside the subscriptions",
    args: ["outbox", "flush"],
    files: { ...SCOPE_DIRS, [SETTINGS]: `restrict_to_subscriptions: true\n${SUBS}`, ...queued("a", "to: \"#general:1700000000.000300\"\ntext: x\n"), ...queued("b", "to: \"C00000002:1700000000.000300\"\ntext: y\n") },
    fixtures: FLUSH_FIX, env: QUIET,
    check: all(exits(1), has("stderr", "is not one of <tmp>/home/work/.slack-hub's subscriptions (restrict_to_subscriptions)")),
  },
  {
    name: "flush: everything refused",
    args: ["outbox", "flush"], files: { ...SCOPE_DIRS, ...queued("a", "to: nowhere\ntext: x\n"), ...queued("b", "to: \"1700000000.000100\"\ntext: y\n") }, fixtures: FLUSH_FIX, env: QUIET,
    check: all(exits(2), has("stderr", "a bare ts needs a channel"), has("stderr", "\"nowhere\" is not a thread")),
  },
  {
    name: "flush: an ISO ts that is wrong",
    args: ["outbox", "flush"], files: { ...SCOPE_DIRS, ...queued("a", "to: \"#general:2026-05-11T06:01:04\"\ntext: x\n") }, fixtures: FLUSH_FIX, env: QUIET,
    check: exits(2),
  },
  {
    name: "flush: a Slack error while resolving",
    args: ["outbox", "flush"], files: { ...SCOPE_DIRS, ...queued("a", "to: \"#general:1700000000.000100\"\ntext: x\n") }, fixtures: { "conversations.list": { ok: false, error: "missing_scope" } }, env: QUIET,
    check: all(exits(2), has("stderr", "token lacks the")),
  },
  {
    name: "flush: the inbox entry it answers is archived",
    args: ["outbox", "flush", "--code", flushCode(false, ["C00000001", "1700000000.000100", "ok"])],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "to: board\ntext: ok\nin_reply_to: C00000001-1700000000.000200\n"), [INBOX_ENTRY]: ENTRY },
    fixtures: FLUSH_FIX, env: QUIET,
    check: gone(INBOX_ENTRY),
  },
  {
    name: "flush: an answered entry that is not there",
    args: ["outbox", "flush", "--code", flushCode(false, ["C00000001", "1700000000.000100", "ok"])],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "to: board\ntext: ok\nin_reply_to: \"1700000000.000999\"\n") },
    fixtures: FLUSH_FIX, env: QUIET, check: exits(0),
  },
  // `@bot` turns --as-bot on only where argv has it ("as-bot" in argv): flush's has no default.
  {
    name: "flush: @bot posts with its token, not as the bot",
    args: ["@deploy-bot", "outbox", "flush", "--code", ONE_CODE], files: { ...ONE_ITEM, ...IDS },
    fixtures: FLUSH_FIX, env: { ...QUIET, DEPLOY_TOKEN: "xoxb-deploy" }, check: all(exits(0), (o) => expect(o.requests.find((r) => r.method === "chat.postMessage")?.auth).toBe("Bearer xoxb-deploy")),
  },
  { name: "flush: @bot with --no-as-bot is the bot", args: ["@deploy-bot", "outbox", "flush", "--no-as-bot"], files: { ...ONE_ITEM, ...IDS }, fixtures: FLUSH_FIX, env: { ...QUIET, DEPLOY_TOKEN: "xoxb-deploy" }, check: has("stdout", "as the bot") },
  { name: "flush: @user with --as-bot", args: ["@alice", "outbox", "flush", "--as-bot"], files: { ...ONE_ITEM, ...IDS }, env: { ALICE_TOKEN: "xoxp-alice" }, check: all(exits(2), has("stderr", "is a user identity")) },
  { name: "flush: in an agent, refused", args: ["outbox", "flush"], files: ONE_ITEM, fixtures: FLUSH_FIX, env: { ...QUIET, AY_AGENT_ID: "a1" }, check: all(exits(2), noRequests) },
  { name: "flush: a session token and its cookie", args: ["outbox", "flush", "--code", ONE_CODE], files: ONE_ITEM, fixtures: FLUSH_FIX, env: { ...QUIET, SLACK_TOKEN: "xoxc-fake", SLACK_COOKIE: "xoxd-fake" }, check: exits(0) },
  {
    name: "flush: sent/ is a file: posted, but kept as a failure",
    args: ["outbox", "flush", "--code", ONE_CODE], files: { ...Object.fromEntries(Object.entries(ONE_ITEM).filter(([k]) => k !== `${SCOPE}/sent/`)), [`${SCOPE}/sent`]: "x" },
    fixtures: FLUSH_FIX, env: QUIET, check: all(exits(1), posts(1), has("stderr", "✗ <tmp>/home/work/.slack-hub/outbox/a.yml: EEXIST")),
  },
  {
    name: "flush: an entry's own keys, index-like ones first",
    args: ["outbox", "flush", "--code", flushCode(false, ["C00000001", "1700000000.000100", "x"])],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "zeta: z\nto: board\n2: two\ntext: x\n1: one\nchannel: mine\nerror: gone\n") },
    fixtures: FLUSH_FIX, env: QUIET, check: exits(0),
  },
  { name: "flush --help", args: ["outbox", "flush", "--help"], check: exits(0) },
];

// ─────────────────────────────── sent ───────────────────────────────

const DB = ".config/slack-cli/sent.sqlite";
const SCHEMA = `CREATE TABLE IF NOT EXISTS sent (
  id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, team TEXT, channel TEXT NOT NULL, target TEXT, ts TEXT NOT NULL,
  thread_ts TEXT, permalink TEXT, text TEXT NOT NULL, sent_at INTEGER NOT NULL, pid INTEGER NOT NULL, agent_pid INTEGER,
  host TEXT, cwd TEXT NOT NULL, git_branch TEXT, cli TEXT, session_id TEXT, as_bot INTEGER NOT NULL DEFAULT 0,
  collected_at INTEGER, answer TEXT, answer_exit INTEGER, delivered_at INTEGER, delivered_answer TEXT, delivered_cursor TEXT,
  pushed_at INTEGER, pushed_answer TEXT, identity TEXT
);
CREATE INDEX IF NOT EXISTS sent_msg ON sent(channel, ts);
CREATE INDEX IF NOT EXISTS sent_at ON sent(sent_at);
`;
const NOW = Date.now();
const HOUR = 3_600_000;
const q = (s: string | null) => (s === null ? "NULL" : `'${s.replaceAll("'", "''")}'`);
type Row = { kind?: string; channel?: string; target?: string | null; ts?: string; permalink?: string | null; text?: string; sent_at?: number; pid?: number; agent_pid?: number | null; cwd?: string; git_branch?: string | null; cli?: string | null; session_id?: string | null; as_bot?: number; identity?: string | null };
/** A working directory as process.cwd() records it: with `\` on Windows. */
const cwdAsRecorded = (p: string): string => (WIN ? p.replaceAll("/", "\\") : p);
// The runner masks each child's own PID in SQLite snapshots. Its parent
// stays alive across both invocations, so neither child can reuse this ID.
const SEEDED_PID = process.pid;
const row = (r: Row): string =>
  `INSERT INTO sent (kind, channel, target, ts, permalink, text, sent_at, pid, agent_pid, host, cwd, git_branch, cli, session_id, as_bot, identity) VALUES (` +
  [q(r.kind ?? "send"), q(r.channel ?? "C00000001"), q(r.target === undefined ? "#general" : r.target), q(r.ts ?? "1700000000.000100"),
    q(r.permalink === undefined ? "https://acme.slack.com/archives/C00000001/p1700000000000100" : r.permalink), q(r.text ?? "hello"),
    String(r.sent_at ?? 1767229200000), String(r.pid ?? SEEDED_PID), r.agent_pid == null ? "NULL" : String(r.agent_pid), "'host-1'", q(cwdAsRecorded(r.cwd ?? "{home}/work")),
    q(r.git_branch === undefined ? "main" : r.git_branch), q(r.cli === undefined ? "claude-code" : r.cli), q(r.session_id === undefined ? "sess-1234" : r.session_id),
    String(r.as_bot ?? 0), q(r.identity ?? null)].join(", ") + ");\n";
const LOG = SCHEMA + [
  row({}),
  row({ kind: "ask", channel: "D00000001", target: "@bob", text: "Ship it?\n(yes/no)", sent_at: 1767229260000, agent_pid: 777, session_id: null, git_branch: null }),
  row({ kind: "edit", target: null, permalink: null, text: "100%_done \\ back", sent_at: 1767229320000, cli: null, cwd: "{home}/elsewhere" }),
  row({ kind: "poll", text: `\u001b[31mred\u001b[0m ${"長".repeat(120)}`, sent_at: 1767229380000, cli: "", session_id: "sess-9999" }),
  row({ text: "recent one", sent_at: NOW - HOUR, cwd: "{home}/work/sub" }),
  row({ text: "a day old", sent_at: NOW - 30 * HOUR, as_bot: 1, identity: "deploy-bot" }),
  row({ text: "same time, later id", sent_at: 1767229200000, target: "#ops", channel: "C00000002" }),
].join("");
const SEEDED = { [DB]: LOG };

const SENT: Case[] = [
  { name: "sent: everything, newest first", args: ["sent"], sqlite: SEEDED, check: all(exits(0), has("stdout", `2026-01-01 10:00  send  #general  https://acme.slack.com/archives/C00000001/p1700000000000100\n    hello\n    claude-code  session=sess-1234  pid=${SEEDED_PID}  branch=main  cwd=<tmp>/home/work\n`), noRequests) },
  { name: "sent: --json", args: ["sent", "--json"], sqlite: SEEDED, check: has("stdout", '"kind":"ask"') },
  { name: "sent: a query, case-insensitive", args: ["sent", "SHIP"], sqlite: SEEDED, check: has("stdout", "Ship it?") },
  { name: "sent: a query with LIKE's own characters", args: ["sent", "100%_done \\"], sqlite: SEEDED, check: has("stdout", "100%_done") },
  { name: "sent: % matches only itself", args: ["sent", "%"], sqlite: SEEDED },
  { name: "sent: --channel by id or as typed", args: ["sent", "--channel", "@bob"], sqlite: SEEDED, check: has("stdout", "ask ") },
  { name: "sent: --channel by id", args: ["sent", "--channel", "C00000002", "--json"], sqlite: SEEDED },
  { name: "sent: --since 2h", args: ["sent", "--since", "2h"], sqlite: SEEDED, check: has("stdout", "recent one") },
  { name: "sent: --since 1.5D and spaces", args: ["sent", "--since", " 1.5 D "], sqlite: SEEDED, check: has("stdout", "a day old") },
  { name: "sent: --since an ISO date", args: ["sent", "--since", "2026-01-01T10:01", "--json"], sqlite: SEEDED },
  { name: "sent: --since an ISO time in UTC", args: ["sent", "--since", "2026-01-01T01:02:00.5Z"], sqlite: SEEDED },
  { name: "sent: --since the 31st of February", args: ["sent", "--since", "2026-02-31"], sqlite: SEEDED },
  { name: "sent: --since that cannot be read", args: ["sent", "--since", "2026-13-01"], sqlite: SEEDED, check: all(exits(1), has("stderr", "Error: --since needs 30m / 2h / 7d / 1w or an ISO date (got 2026-13-01)\n")) },
  { name: "sent: --since out of range", args: ["sent", "--since", "2026-01-01T24:01"], check: exits(1) },
  { name: "sent: --session, a prefix", args: ["sent", "--session", "sess-9"], sqlite: SEEDED, check: has("stdout", "session=sess-9999") },
  { name: "sent: --session with _", args: ["sent", "--session", "sess_"], sqlite: SEEDED },
  { name: "sent: --cwd . (a prefix)", args: ["sent", "--cwd", "."], sqlite: SEEDED, check: has("stdout", "recent one") },
  { name: "sent: --cwd that is not there", args: ["sent", "--cwd", "../elsewhere"], sqlite: SEEDED, check: has("stdout", "100%_done") },
  { name: "sent: --kind", args: ["sent", "--kind", "poll"], sqlite: SEEDED, check: has("stdout", "poll  #general") },
  { name: "sent: a --kind that is not one", args: ["sent", "--kind", "react"], check: exits(1) },
  { name: "sent: -n 2", args: ["sent", "-n", "2"], sqlite: SEEDED },
  { name: "sent: --count 0 is 50", args: ["sent", "--count", "0", "--json"], sqlite: SEEDED },
  { name: "sent: --count -1 is no limit", args: ["sent", "--count", "-1", "--json"], sqlite: SEEDED },
  { name: "sent: --count twice is 50", args: ["sent", "-n", "1", "--count", "2", "--json"], sqlite: SEEDED },
  { name: "sent: everything at once", args: ["sent", "e", "--channel", "#general", "--since", "2000-01-01", "--session", "sess", "--cwd", "{home}", "--kind", "send", "-n", "3"], sqlite: SEEDED },
  { name: "sent: nothing matches", args: ["sent", "no such text"], sqlite: SEEDED, check: all(exits(0), has("stderr", "No sent messages match (log: <tmp>/home/.config/slack-cli/sent.sqlite).\n")) },
  { name: "sent: no log yet: made, empty", args: ["sent"], check: all(exits(0), has("stderr", "No sent messages match"), (o) => expect(o.files[DB]).toContain('"sqlite"')) },
  { name: "sent: --json and no log", args: ["sent", "--json"], check: all(exits(0), (o) => expect(o.stdout + o.stderr).toBe("")) },
  { name: "sent: SLACK_HUB_SENT_DB", args: ["sent"], env: { SLACK_HUB_SENT_DB: "{home}/logs/x.sqlite" }, sqlite: { "logs/x.sqlite": LOG }, check: has("stdout", "hello") },
  { name: "sent: SLACK_HUB_SENT_DB relative", args: ["sent"], env: { SLACK_HUB_SENT_DB: "rel/x.sqlite" }, check: has("stderr", "(log: rel/x.sqlite)") },
  { name: "sent: SLACK_TERM_SENT_DB", args: ["sent"], env: { SLACK_TERM_SENT_DB: "{home}/t.sqlite" }, check: has("stderr", "t.sqlite") },
  { name: "sent: a log that is a directory", args: ["sent"], env: { SLACK_HUB_SENT_DB: "{home}/logdir" }, files: { "logdir/": "" }, check: all(exits(1), has("stderr", "Error: cannot open the sent log")) },
  { name: "sent: a log that is not a database", args: ["sent"], files: { [DB]: "not sqlite at all, but long enough to have a header of some kind....................................................................." }, check: all(exits(1), has("stderr", "Error: cannot open the sent log")) },
  { name: "sent: an older log gets its columns", args: ["sent", "--json"], sqlite: { [DB]: "CREATE TABLE sent (id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, team TEXT, channel TEXT NOT NULL, target TEXT, ts TEXT NOT NULL, thread_ts TEXT, permalink TEXT, text TEXT NOT NULL, sent_at INTEGER NOT NULL, pid INTEGER NOT NULL, agent_pid INTEGER, host TEXT, cwd TEXT NOT NULL, git_branch TEXT, cli TEXT, session_id TEXT, as_bot INTEGER NOT NULL DEFAULT 0, collected_at INTEGER, answer TEXT, answer_exit INTEGER, delivered_at INTEGER);\nINSERT INTO sent (kind, channel, ts, text, sent_at, pid, cwd) VALUES ('send', 'C1', '1.2', 'old', 1, 2, '/');\n" } },
  { name: "sent: odd values", args: ["sent"], sqlite: { [DB]: `${SCHEMA}INSERT INTO sent (kind, channel, target, ts, text, sent_at, pid, agent_pid, cwd, cli, session_id) VALUES ('x', 'C1', NULL, '1.2', 'a\nb', 1.5e12, 3.5, 0, '/', 'c', '');\nINSERT INTO sent (kind, channel, ts, text, sent_at, pid, cwd, permalink) VALUES ('sendlonger', 'C2', 'ts', '', 0, 9007199254740993, 'x', '');\n` } },
  { name: "sent: odd values as JSON", args: ["sent", "--json"], sqlite: { [DB]: `${SCHEMA}INSERT INTO sent (kind, channel, ts, text, sent_at, pid, agent_pid, cwd, answer_exit) VALUES ('x', 'C1', '1.2', 'é "', 1.5e12, 9007199254740993, 1e308, '/', -0.0);\n` } },
  { name: "sent: the log's mode is made 600", args: ["sent"], sqlite: SEEDED, modes: { [DB]: 0o644 }, check: (o) => { if (!WIN) expect(o.files[DB]).toContain('"mode": "600"'); } },
  { name: "sent: no token needed", args: ["sent"], env: { SLACK_TOKEN: null }, sqlite: SEEDED, check: exits(0) },
  { name: "sent: --help", args: ["sent", "--help"], check: exits(0) },
];

nativeParity("parity: outbox add", ADD);
nativeParity("parity: outbox ls", LS);
nativeParity("parity: outbox flush", FLUSH);
nativeParity("parity: sent", SENT);

// ─────────────────────────────── formerly refused ───────────────────────────────

// What the binary once left to the TypeScript, answered as the TypeScript answers it.
const FORMERLY_HANDED_BACK: Case[] = [
  { name: "outbox ls: a file with an anchor and an alias", args: ["outbox", "ls"], files: { [`${OUTBOX}/a.yml`]: "to: &x board\ntext: *x\n" } },
  { name: "outbox ls: a file bun fails on is skipped", args: ["outbox", "ls"], files: { [`${OUTBOX}/a.yml`]: "to: [board\n", [`${OUTBOX}/b.yml`]: "to: board\ntext: x\n" } },
  {
    name: "outbox flush: an in_reply_to that is not a string",
    args: ["outbox", "flush", "--code", flushCode(false, ["C00000001", "1700000000.000100", "ok"])],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "to: board\ntext: ok\nin_reply_to: 1700000000.0002\n"), [INBOX_ENTRY]: ENTRY },
    fixtures: FLUSH_FIX, env: QUIET, check: exits(0),
  },
  {
    // `${ref}` names the file: a list is its items joined by `,`.
    name: "outbox flush: an in_reply_to that is a list naming the entry",
    args: ["outbox", "flush", "--code", flushCode(false, ["C00000001", "1700000000.000100", "ok"])],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "to: board\ntext: ok\nin_reply_to: [C00000001-1700000000.000200]\n"), [INBOX_ENTRY]: ENTRY },
    fixtures: FLUSH_FIX, env: QUIET, check: gone(INBOX_ENTRY),
  },
  {
    name: "outbox flush: attempts that are a list, counted up",
    args: ["outbox", "flush", "--code", flushCode(false, ["C00000001", "1700000000.000100", "ok"])],
    files: { ...SCOPE_DIRS, [SETTINGS]: SUBS, ...queued("a", "to: board\ntext: ok\nattempts: [1, 2]\n") },
    fixtures: { ...FLUSH_FIX, "chat.postMessage": { ok: false, error: "channel_not_found" } }, env: QUIET, check: exits(1),
  },
  { name: "sent: --count 1.5 (SQLite's datatype mismatch)", args: ["sent", "--count", "1.5"], check: all(exits(1), has("stderr", "datatype mismatch")) },
  { name: "sent: --count past what SQLite holds", args: ["sent", "--count", "1e20"], check: exits(1) },
  { name: "sent: --channel twice", args: ["sent", "--channel", "C1", "--channel", "C2"], sqlite: SEEDED },
  { name: "sent: a blob in the log, as JSON", args: ["sent", "--json"], sqlite: { [DB]: `${SCHEMA}INSERT INTO sent (kind, channel, ts, text, sent_at, pid, cwd) VALUES ('send', 'C1', '1.2', x'00ff', 1, 2, '/');\n` } },
  { name: "sent: text that is not UTF-8", args: ["sent"], env: { TZ: "Asia/Tokyo" }, sqlite: { [DB]: `${SCHEMA}INSERT INTO sent (kind, channel, ts, text, sent_at, pid, cwd) VALUES ('send', 'C1', '1.2', CAST(x'61ff62' AS TEXT), 1, 2, '/');\n` } },
];

nativeParity("parity: outbox and sent, as the TypeScript answers them", FORMERLY_HANDED_BACK);

// The binary's own answers: an option given twice (which the TypeScript goes
// on with as an array), a row the text format would meet with a TypeError.
native("native: outbox and sent", [
  { name: "outbox add: --in-reply-to twice", args: ["outbox", "add", "board", "x", "--in-reply-to", "1", "--in-reply-to", "2"], expect: answers({ stderr: "Error: --in-reply-to was given more than once\n", exit: 1 }) },
  { name: "outbox flush: --code twice", args: ["outbox", "flush", "--code", "a", "--code", "b"], files: ONE_ITEM, fixtures: FLUSH_FIX, expect: answers({ stderr: "Error: --code was given more than once\n", exit: 1 }) },
  { name: "sent: a blob in the log", args: ["sent"], sqlite: { [DB]: `${SCHEMA}INSERT INTO sent (kind, channel, ts, text, sent_at, pid, cwd) VALUES ('send', 'C1', '1.2', x'00ff', 1, 2, '/');\n` }, expect: answers({ stderr: "Error: the sent log holds a row slack-hub did not write (a blob, or a number where text belongs)\n", exit: 1 }) },
]);

// JavaScript's free-form date parser, as bun runs it (rs/src/js_date.rs).
nativeParity("parity: sent --since in Date.parse's own forms", [
  { name: "sent: --since a date bun's fallback parser reads", args: ["sent", "--since", "Jan 1 2026"] },
  { name: "sent: --since a long fraction", args: ["sent", "--since", "2026-01-01T10:00:00.0661Z"] },
  { name: "sent: --since a slash date", args: ["sent", "--since", "2026/01/01 10:00"] },
]);

// ─────────────────────────────── redaction ───────────────────────────────

describe("redaction corpus", () => {
  test("bun builds the rules and finds in each text what redact.json records", { timeout: 60_000 }, () => {
    const path = join(HERE, "redact.json");
    const doc = redactJson();
    if (process.env.PARITY_REDACT === "1") writeFileSync(path, JSON.stringify(doc, null, 1) + "\n");
    const recorded = JSON.parse(readFileSync(path, "utf8"));
    expect(recorded.rules_sha256).toBe(doc.rules_sha256);
    expect(recorded.records).toEqual(JSON.parse(JSON.stringify(doc.records)));
  });
});

// Parity: `slack ask` and `slack poll`/`vote` (rs/src/ask/), against ts/cli.ts
// (the yargs handlers, cmdAsk, the --wait/--waitFor poller, --void, --reask,
// --edit, cmdPoll, --results, --close) and the message model of ts/ask.ts,
// ts/poll.ts and ts/tick.ts (the corpus at the end).
//
// Every case runs the binary with the real package as its root (the ask copy
// is in its locale packs) and RUSTIFY_HANDBACK_TRACE set, so an outcome equal
// to the TypeScript's is the binary's own. The clock line and attribution are
// off unless a case is about them; reactions are seeded without the pause
// (SLACK_REACTION_SEED_GAP_MS=0). The waiting modes get their answer on the
// first look, or look once (--waitFor --timeout 0), or give up at once
// (--wait --timeout 0.001): the number of looks never depends on the clock.
import { describe, test, expect } from "../harness.ts";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { ENABLED, caseTest, HERE, ROOT, RS_IMPL, SELF, TS_IMPL, USERS, all, dump, exits, has, run, same, user, type Case, type InlineFixtures, type Outcome } from "./runner.ts";
import { bunGives } from "./ask-model.ts";
import { applyInvalidNotice, askBuildResolvedText, askBuildText, askBuildVoidText, type AskLang } from "../../ts/ask.ts";
import { pollBuildClosedText, pollBuildText } from "../../ts/poll.ts";

const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off", SLACK_REACTION_SEED_GAP_MS: "0" };
const q = (c: Case): Case => ({ ...c, env: { ...QUIET, ...c.env } });

/** TypeScript and binary on one case; the binary must not hand back. */
function askParity(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const raw of cases) {
      const c = q(raw);
      caseTest(c, 60_000, async () => {
        const tsOut = await run(TS_IMPL, c);
        c.check?.(tsOut);
        expect(tsOut.signal).toBeNull();
        const rsOut = await run(RS_IMPL, c, SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" });
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

/** The code the TypeScript's gate asks for: run once to read it. */
async function codeFor(c: Case): Promise<string> {
  const o = await run(TS_IMPL, q(c));
  const m = /--code=(\w+)/.exec(o.stderr);
  if (!m) throw new Error(`no code for ${c.name}: ${o.stderr}`);
  return m[1]!;
}

/** Cases that pass the code the gate asks for. */
function confirmed(title: string, cases: Case[]): void {
  describe.skipIf(!ENABLED)(title, () => {
    for (const c of cases) {
      caseTest(c, 90_000, async () => {
        const code = await codeFor(c);
        const cc = q({ ...c, args: [...c.args, `--code=${code}`] });
        const tsOut = await run(TS_IMPL, cc);
        c.check?.(tsOut);
        const rsOut = await run(RS_IMPL, cc, SELF ? {} : { SLACK_HUB_PACKAGE_ROOT: ROOT, RUSTIFY_HANDBACK_TRACE: "1" });
        dump(c.name, { ts: tsOut, rs: rsOut });
        same(rsOut, tsOut);
      });
    }
  });
}

const noRequests = (o: Outcome) => expect(o.requests).toEqual([]);
const posted = (o: Outcome) => expect(o.requests.some((r) => r.method === "chat.postMessage")).toBe(true);
const notPosted = (o: Outcome) => expect(o.requests.some((r) => r.method === "chat.postMessage")).toBe(false);
const calls = (method: string) => (o: Outcome) => o.requests.filter((r) => r.method === method).map((r) => (r.body ? JSON.parse(r.body) : r.params));
const reacted = (method: string, names: string[]) => (o: Outcome) => expect(calls(method)(o).map((b) => b.name)).toEqual(names);
const updated = (needle: string) => (o: Outcome) => expect(calls("chat.update")(o).map((b) => b.text).join("\n---\n")).toContain(needle);

// ─────────────────────────────── fixtures ───────────────────────────────

const ME = "U00000009";
const TS0 = "1700000000.000100";
const LINK = "https://acme.slack.com/archives/C00000001/p1700000000000100";
const SCOPED_AUTH = { ok: true, team_id: "T00000001", user_id: ME, user: "me", team: "Acme", url: "https://acme.slack.com/", __headers: { "x-oauth-scopes": "chat:write,users:read" } };
const CHANNELS = { ok: true, channels: [{ id: "C00000002", name: "random" }, { id: "C00000001", name: "general" }] };
const HISTORY = (msgs: unknown[]) => ({ ok: true, messages: msgs });
const ROSTER = {
  ok: true,
  members: [
    { id: "U00000001", name: "alice", real_name: "Alice Example", profile: { display_name: "Alice" } },
    { id: "U00000002", name: "bob", real_name: "Bob Example", profile: { display_name: "" } },
    { id: "U00000003", name: "yamada", real_name: "山田 太郎", profile: { display_name: "山田太郎" } },
    { id: "U00000005", name: "dup1", real_name: "Sam", profile: { display_name: "sam" } },
    { id: "U00000006", name: "dup2", real_name: "Sam", profile: { display_name: "sam" } },
    { id: ME, name: "me", real_name: "Me", profile: { display_name: "me" } },
  ],
};
const PERMALINK = (ts: string, ch = "C00000001") => ({ ok: true, permalink: `https://acme.slack.com/archives/${ch}/p${ts.replace(".", "")}` });
const PREVIEW = HISTORY([{ type: "message", user: "U00000002", ts: "1699999999.000100", text: "earlier\nsecond line" }]);
const BASE: InlineFixtures = {
  "auth.test": SCOPED_AUTH,
  "conversations.list": CHANNELS,
  "conversations.history__channel=C00000001&limit=1": PREVIEW,
  "chat.getPermalink": PERMALINK(TS0),
  "users.list": ROSTER,
  ...USERS,
};
const BOT_AUTH: InlineFixtures = { "auth.test": { __byAuth: { "Bearer xoxb-bot": { ok: true, user_id: "U000000B0", user: "bot", bot_id: "B000000B0", team: "Acme" }, "*": SCOPED_AUTH } } };
const DM: InlineFixtures = {
  ...BASE,
  "conversations.info__channel=D00000001": { ok: true, channel: { id: "D00000001", is_im: true, user: "U00000001" } },
  "conversations.history__channel=D00000001&limit=1": HISTORY([]),
};

/** An ask body as the TypeScript builds it. */
const Q = (question: string, choices: string[] = [], o: { body?: string; threadOnly?: boolean; lang?: AskLang; explain?: boolean } = {}) =>
  askBuildText(question, o.body ?? "", choices.slice(0, 10), choices.slice(10), o.threadOnly ?? true, o.lang ?? "en", o.explain ?? false);
const msg = (text: string, extra: Record<string, unknown> = {}) => ({ type: "message", user: ME, ts: TS0, text, ...extra });
/** What a look at a question in #general reads (history, the question first). */
const LOOK = (own: unknown, ...after: unknown[]) => ({ "conversations.history__channel=C00000001&inclusive=true&limit=30&oldest=1700000000.000100": HISTORY([own, ...after]) });
/** LOOK, after a 429 that makes both wait a second: a deadline of a
 *  millisecond has passed by the end of the first look, however fast the
 *  mock answers, so there is exactly one. */
const SLOW_LOOK = (own: unknown, ...after: unknown[]) => ({ "conversations.history__channel=C00000001&inclusive=true&limit=30&oldest=1700000000.000100": { __sequence: [{ ok: false, error: "ratelimited", __status: 429, __retryAfter: 1 }, HISTORY([own, ...after])] } });
/** What --waitFor reads to find the question. */
const AT = (own: unknown) => ({ "conversations.history__channel=C00000001&inclusive=true&limit=1&oldest=1700000000.000100": HISTORY([own]) });

// ─────────────────────────── ask: the gate ───────────────────────────

const GATE: Case[] = [
  { name: "gate: a free-text question to @alice", args: ["ask", "#general", "@alice ship it?"], fixtures: BASE, check: all(exits(1), has("stdout", "  Answerable by: @Alice (U00000001)"), has("stdout", "--- Choices ----------------------------------\n  (none — free-text reply)"), has("stderr", "Rerun with --code="), notPosted) },
  { name: "gate: choices", args: ["ask", "#general", "@alice ship it?", "yes", "no\\nreally", "  "], fixtures: BASE, check: has("stdout", "--- Choices (seeded as reactions) ------------\n  1️⃣ yes\n  2️⃣ no really\n") },
  { name: "gate: twelve choices, two by text only", args: ["ask", "#general", "@alice pick", ...Array.from({ length: 12 }, (_, i) => `c${i + 1}`)], fixtures: BASE, check: has("stdout", "  (12) c12 — text answer only") },
  { name: "gate: @here opens it to the channel", args: ["ask", "#general", "@here who is on call?"], fixtures: BASE, check: has("stdout", "  Answerable by: anyone in #general (@here)") },
  { name: "gate: @channel and @EVERYONE in the body", args: ["ask", "#general", "@channel q", "--body", "cc @EVERYONE"], fixtures: BASE, check: has("stdout", "(@channel, @everyone)") },
  { name: "gate: an encoded <!here> counts", args: ["ask", "#general", "<!here|here> q"], fixtures: BASE, check: has("stdout", "anyone in #general (@here)") },
  { name: "gate: nobody tagged is refused", args: ["ask", "#general", "ship it?"], fixtures: BASE, check: all(exits(3), has("stderr", "Error: `ask` will not post a question nobody is addressed to — no one is tagged.")) },
  { name: "gate: an unresolved tag is refused", args: ["ask", "#general", "@nobody @sam ship it?"], fixtures: { ...BASE, "conversations.members": { ok: true, members: [] } }, check: all(exits(3), has("stderr", "  @nobody: matched no one\n  @sam: matches multiple people")) },
  { name: "gate: no user list is refused", args: ["ask", "#general", "@alice q"], fixtures: { ...BASE, "users.list": { ok: false, error: "missing_scope" } }, check: has("stderr", "could not fetch the user list or channel members") },
  { name: "gate: a raw <@U> tag counts, named from users.info", args: ["ask", "#general", "<@U00000002> q", "a", "b"], fixtures: BASE, check: has("stdout", "Answerable by: @Bob Example (U00000002)") },
  { name: "gate: tagging yourself grants nothing", args: ["ask", "#general", "@me q"], fixtures: BASE, check: exits(3) },
  { name: "gate: from an agent, tagging yourself is refused", args: ["ask", "#general", "@me @alice q"], env: { CLAUDECODE: "1", SLACK_TOKEN: "xoxb-agent" }, fixtures: BASE, check: all(exits(3), has("stderr", "the asker and the one asked are the same person")) },
  { name: "gate: a 1:1 DM needs no tag", args: ["ask", "D00000001", "ship it?", "yes", "no"], fixtures: DM, check: all(has("stdout", "  Answerable by: @Alice (U00000001)"), has("stdout", "  Via:      reactions or replies in this DM")) },
  { name: "gate: a DM to yourself is a warning", args: ["ask", "D00000009", "@alice q"], fixtures: { ...DM, "conversations.info__channel=D00000009": { ok: true, channel: { id: "D00000009", is_im: true, user: ME } } }, check: has("stderr", "Warning: \"D00000009\" is a DM to yourself") },
  { name: "gate: a DM to yourself from an agent is refused", args: ["ask", "D00000009", "@alice q"], env: { AY_AGENT_ID: "x", SLACK_TOKEN: "xoxb-agent" }, fixtures: { ...DM, "conversations.info__channel=D00000009": { ok: true, channel: { id: "D00000009", is_im: true, user: ME } } }, check: all(exits(3), has("stderr", "Error: \"D00000009\" is a DM to yourself")) },
  { name: "gate: a thread reply", args: ["ask", "#general:1700000000.000100", "@alice q", "a", "b"], fixtures: BASE, check: has("stdout", "— THREAD REPLY") },
  { name: "gate: a permalink target is its channel, top level", args: ["ask", LINK, "@alice q"], fixtures: { ...BASE, "conversations.info__channel=C00000001": { ok: true, channel: { id: "C00000001", name: "general" } } }, check: has("stdout", "— NEW top-level message") },
  { name: "gate: --lang ja", args: ["ask", "#general", "@alice q", "a", "--lang", "ja"], fixtures: BASE, check: has("stdout", "  Language: ja (--lang; override with --lang)") },
  { name: "gate: SLACK_HUB_LANG", args: ["ask", "#general", "@alice q"], env: { SLACK_HUB_LANG: " JA " }, fixtures: BASE, check: has("stdout", "(SLACK_HUB_LANG;") },
  { name: "gate: SLACK_HUB_LANG names no language", args: ["ask", "#general", "@alice q"], env: { SLACK_HUB_LANG: "fr\u001b[1m" }, fixtures: BASE, check: all(exits(3), has("stderr", "Error: unsupported language \"fr\" — use one of: ja, en")) },
  { name: "gate: the reader's Slack locale", args: ["ask", "#general", "@alice q"], fixtures: { ...BASE, "users.info__include_locale=true&user=U00000001": user("U00000001", "alice", { locale: "ja-JP" }) }, check: has("stdout", "Language: ja (answerers' Slack locale;") },
  { name: "gate: the question's own language", args: ["ask", "#general", "@alice 出荷しますか"], fixtures: BASE, check: has("stdout", "Language: ja (the question's text;") },
  { name: "gate: the system locale", args: ["ask", "#general", "@alice 1+1", "2", "3"], env: { LANG: "ja_JP.UTF-8" }, fixtures: BASE, check: has("stdout", "Language: ja (system locale;") },
  { name: "gate: the default", args: ["ask", "#general", "@alice 42"], fixtures: BASE, check: has("stdout", "Language: en (default;") },
  { name: "gate: --explain", args: ["ask", "#general", "@alice q", "a", "--explain"], fixtures: BASE, check: has("stdout", "  Explain:  ℹ️ pill offered") },
  { name: "gate: SLACK_HUB_ASK_EXPLAIN, and --no-explain wins", args: ["ask", "#general", "@alice q", "--no-explain"], env: { SLACK_HUB_ASK_EXPLAIN: "Yes" }, fixtures: BASE },
  { name: "gate: SLACK_HUB_ASK_EXPLAIN on", args: ["ask", "#general", "@alice q"], env: { SLACK_HUB_ASK_EXPLAIN: "ON" }, fixtures: BASE, check: has("stdout", "Explain:") },
  // One answerer per case where locales are read: ts/cli.ts reads them all at
  // once (Promise.all), so two would reach the mock in either order.
  { name: "gate: --body, escapes and a tag in it", args: ["ask", "#general", "q\\tx", "--body", "line1\\nline2 cc @bob"], fixtures: BASE, check: has("stdout", "Answerable by: @Bob Example (U00000002)") },
  { name: "gate: a URL glued to text is refused", args: ["ask", "#general", "@alice see:https://x.example/a"], fixtures: BASE, check: all(exits(3), has("stderr", "Ambiguous URL boundary")) },
  { name: "gate: --allow-url-adjacent warns", args: ["ask", "#general", "@alice see:https://x.example/a", "--allow-url-adjacent"], fixtures: BASE, check: has("stderr", "⚠ Warning: Ambiguous URL boundary") },
  { name: "gate: a wrong code", args: ["ask", "#general", "@alice q", "--code", "zzzz"], fixtures: BASE, check: has("stderr", "Code mismatch (got zzzz, expected ") },
  { name: "gate: --code twice", args: ["ask", "#general", "@alice q", "--code", "a", "--code", "b"], fixtures: BASE, check: has("stderr", "Code mismatch (got a,b, expected ") },
  { name: "gate: --channel-id", args: ["ask", "#whatever", "@alice q", "--channel-id", "C00000001"], fixtures: BASE, check: has("stdout", "#whatever (C00000001)") },
  { name: "gate: --user-id opens the DM", args: ["ask", "@alice", "q", "--user-id", "U00000001"], fixtures: { ...DM, "conversations.open": { ok: true, channel: { id: "D00000001" } } }, check: has("stdout", "@alice (D00000001)") },
  { name: "gate: no history, no auth.test", args: ["ask", "#general", "<@U00000001> q"], fixtures: { "conversations.list": CHANNELS, ...USERS, "users.list": ROSTER }, check: has("stdout", "  ?: \n") },
  { name: "gate: the last message is a bot's, masked and cut", args: ["ask", "#general", "@alice q"], fixtures: { ...BASE, "conversations.history__channel=C00000001&limit=1": HISTORY([{ type: "message", subtype: "bot_message", username: "b", ts: "1.000001", text: "x" }, { username: "ci", ts: "1.0002", text: `${"word ".repeat(30)}key 0123456789abcdef0123456789abcdef0123` }]) } },
  { name: "gate: the clock line with a quiet-hours warning", args: ["ask", "D00000001", "q"], env: { SLACK_QUIET_TZ: null, SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" }, fixtures: { ...DM, "users.info__user=U00000001": user("U00000001", "alice", { tz: "Europe/Paris", profile: { display_name: "Alice" } }) }, check: has("stdout", "(Europe/Paris, recipient)") },
  { name: "gate: @ops asks as the bot", args: ["@ops", "ask", "#general", "@alice q"], env: { OPS: "xoxb-ops" }, files: { ".config/slack-hub/settings.yml": "identities:\n  ops: {kind: bot, env: OPS}\n" }, fixtures: BASE, check: has("stdout", "[as bot]") },
  { name: "gate: a missing channel", args: ["ask", "#nope", "@alice q"], fixtures: BASE, check: all(exits(3), has("stderr", "channel not found")) },
  { name: "gate: a bare word is not a target", args: ["ask", "general", "@alice q"], fixtures: BASE, check: exits(3) },
];

const ARGS: Case[] = [
  { name: "args: no target", args: ["ask"], fixtures: BASE, check: all(exits(3), has("stderr", "Error: target is required"), noRequests) },
  { name: "args: an empty question", args: ["ask", "#general", "  "], fixtures: BASE, check: all(exits(3), has("stderr", "Error: question is empty")) },
  { name: "args: a negative timeout", args: ["ask", "#general", "q", "--timeout", "-1"], fixtures: BASE, check: has("stderr", "Error: --timeout must be a positive number of seconds") },
  { name: "args: --timeout 0 without --waitFor", args: ["ask", "#general", "q", "--timeout", "0", "--wait"], fixtures: BASE, check: exits(3) },
  { name: "args: --as-bot without a bot token", args: ["ask", "#general", "@alice q", "--as-bot"], fixtures: BASE, check: all(exits(3), has("stderr", "--as-bot needs a bot token"), noRequests) },
  { name: "args: --as-bot @nobody", args: ["ask", "@nobody", "q", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: { ...BASE, "conversations.list__limit=200&types=im": { ok: true, channels: [] } }, check: has("stderr", "Error: could not resolve @nobody to a user for the bot DM.") },
  { name: "args: --as-bot asks as the bot", args: ["ask", "#general", "@alice q", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: { ...BASE, ...BOT_AUTH }, check: has("stdout", "[as bot]") },
  { name: "args: --edit with --wait", args: ["ask", "--edit", LINK, "--wait"], fixtures: BASE, check: has("stderr", "Error: --edit changes one open question") },
  { name: "args: --reask without --void", args: ["ask", "#general", "q", "--reask"], fixtures: BASE, check: has("stderr", "Error: --reask goes with exactly one --void=<permalink>") },
  { name: "args: --reask with two --void", args: ["ask", "--void", LINK, "--void", LINK, "--reask"], fixtures: BASE, check: exits(3) },
  { name: "args: --reask with --waitFor", args: ["ask", "--void", LINK, "--reask", "--waitFor", LINK], fixtures: BASE, check: has("stderr", "--waitFor does not") },
  { name: "args: --void with a target", args: ["ask", "#general", "--void", LINK], fixtures: BASE, check: has("stderr", "Error: --void voids existing questions — do not also pass a target/question/choices.") },
  { name: "args: --void with --wait", args: ["ask", "--void", LINK, "--wait"], fixtures: BASE, check: has("stderr", "do not also pass --wait/--waitFor") },
  { name: "args: --void with no link is no --void", args: ["ask", "--void", ""], fixtures: BASE, check: has("stderr", "Error: target is required") },
  { name: "args: ask void with no link", args: ["ask", "void"], fixtures: BASE, check: all(exits(3), has("stderr", "Error: --void=<permalink> — which question(s)?")) },
  { name: "args: ask collect with no link", args: ["ask", "collect"], fixtures: BASE, check: has("stderr", "Error: slack ask collect <permalink> — exactly one question.") },
  { name: "args: ask collect with two", args: ["ask", "collect", LINK, LINK], fixtures: BASE, check: exits(3) },
  { name: "args: --waitFor with a question", args: ["ask", "#general", "--waitFor", LINK], fixtures: BASE, check: has("stderr", "Error: --waitFor collects an existing question") },
  { name: "args: --after that is not a ts", args: ["ask", "--waitFor", LINK, "--after", "17000\u001b[0m"], fixtures: BASE, check: has("stderr", "Error: --after needs a message ts like 1700000000.000100 (got 17000)") },
  { name: "args: --waitFor --as-bot without a bot token", args: ["ask", "--waitFor", LINK, "--as-bot"], fixtures: BASE, check: has("stderr", "--as-bot needs a bot token") },
];

askParity("ask: the confirm gate", GATE);

// The pronoun warning (ts/pronounHint.ts, rs/src/ask/pronoun.rs): the same
// patterns, the same context, the same pack copy, on both gates. Choices only:
// the question and the body are not checked.
const lacks = (stream: "stdout" | "stderr", needle: string) => (o: Outcome) => expect(o[stream]).not.toContain(needle);
const PRONOUNS: Case[] = [
  { name: "pronouns: zh, choices only, in the card's language", args: ["ask", "#general", "@alice 这次由我来上线吗？", "我来上", "alice 来上", "你们看", "--body", "背景: 咱们先停，您确认"], fixtures: BASE, check: all(exits(1), has("stdout", "--- Pronouns ---------------------------------\n"), has("stdout", "    選択肢 1: 「我」 — [我]来上\n"), has("stdout", "    選択肢 3: 「你们」 — [你们]看\n"), lacks("stdout", "選択肢 2:"), lacks("stdout", "質問: "), lacks("stdout", "「咱们」"), lacks("stdout", "「您」"), notPosted) },
  { name: "pronouns: ja, and an honorific that is not one", args: ["ask", "#general", "@alice 私が出しますか？", "私が出す", "あなたの判断で", "君に任せる", "我々で", "僕がやる", "俺がやる", "山田君で"], fixtures: BASE, check: all(has("stdout", "    選択肢 1: 「私」 — [私]が出す\n"), has("stdout", "「あなた」"), has("stdout", "「君」 — [君]に任せる"), has("stdout", "「我々」"), has("stdout", "「僕」"), has("stdout", "「俺」"), lacks("stdout", "選択肢 7")) },
  { name: "pronouns: en, whole words only", args: ["ask", "#general", "@alice Should I deploy, or do you?", "I will", "we wait", "tell us", "my call", "our call", "your call", "ping me", "iOS", "US region", "I/O"], fixtures: BASE, check: all(has("stdout", `    choice 1: "I" — [I] will\n`), has("stdout", `    choice 7: "me" — ping [me]\n`), lacks("stdout", "choice 8"), lacks("stdout", "choice 9"), lacks("stdout", "choice 10"), lacks("stdout", `"US"`), lacks("stdout", "question: ")) },
  { name: "pronouns: past ten, the rest counted", args: ["ask", "#general", "@alice q?", "you ".repeat(12).trim()], fixtures: BASE, check: has("stdout", "    … and 2 more\n") },
  { name: "pronouns: compounds, code and links are not; nor is the question", args: ["ask", "#general", "@alice can you pick one?", "自我介绍", "我慢して", "`I am you`", "https://x.example/you", ":us: ok", "私立", "隐私", "公僕", "君主", "迷你"], fixtures: BASE, check: all(exits(1), lacks("stdout", "Pronouns")) },
  { name: "pronouns: terminal controls are stripped from the context", args: ["ask", "#general", "@alice q", "\u001b[31m你\u001b[0m 来"], fixtures: BASE, check: has("stdout", "[你]") },
  { name: "pronouns: --lang en picks the en copy", args: ["ask", "#general", "@alice 上线吗？", "我来上", "--lang", "en"], fixtures: BASE, check: has("stdout", `    choice 1: "我" — [我]来上\n`) },
];
askParity("ask: the pronoun warning", PRONOUNS);
askParity("ask: arguments", ARGS);

// `--choices "A|B"` (ts/ask.ts askPositionalFlags): taken out before yargs
// (and before `@who`), after the positional choices; `--question` and
// `--target` refused. `--timeout` takes a duration or `forever`.
const FLAGS: Case[] = [
  { name: "choices: --choices A|B", args: ["ask", "#general", "@alice ship it?", "--choices", "yes|no"], fixtures: BASE, check: has("stdout", "  1️⃣ yes\n  2️⃣ no\n") },
  { name: "choices: after the positional ones, repeated, split, trimmed", args: ["ask", "#general", "@alice q", "first", "--choices= a | b ||", "--choices=c"], fixtures: BASE, check: has("stdout", "  1️⃣ first\n  2️⃣ a\n  3️⃣ b\n  4️⃣ c\n") },
  { name: "choices: --choices with no value", args: ["ask", "#general", "@alice q", "--choices"], fixtures: BASE, check: all(exits(3), has("stderr", 'Error: --choices needs a value, e.g. --choices "Yes|No" (or pass the choices as arguments after the question)\n'), noRequests) },
  { name: "choices: --choices followed by an option", args: ["ask", "#general", "@alice q", "--choices", "--json"], fixtures: BASE, check: exits(3) },
  { name: "choices: --choices followed by a short option is its value", args: ["ask", "#general", "@alice q", "--choices", "-x|y"], fixtures: BASE, check: has("stdout", "  1️⃣ -x\n") },
  { name: "choices: --choices= empty", args: ["ask", "#general", "@alice q", "--choices="], fixtures: BASE, check: has("stdout", "(none — free-text reply)") },
  { name: "choices: --question is no flag", args: ["ask", "#general", "--question", "q"], fixtures: BASE, check: all(exits(3), has("stderr", "Error: --question is not a flag: the question is positional — slack ask <target> \"<question>\" [choice…]\n")) },
  { name: "choices: --target= is no flag", args: ["ask", "--target=#general", "q"], fixtures: BASE, check: has("stderr", "Error: --target is not a flag") },
  { name: "choices: before --help", args: ["ask", "--choices", "a|b", "--help"], check: all(exits(0), has("stdout", "slack ask [target] [question] [choices..]")) },
  { name: "choices: --question before --help", args: ["ask", "--help", "--question"], check: exits(3) },
  { name: "choices: after --, yargs' (no choices)", args: ["ask", "#general", "@alice q", "--", "--choices", "x"], fixtures: BASE, check: has("stdout", "(none — free-text reply)") },
  { name: "choices: with @who first", args: ["@ops", "ask", "#general", "@alice q", "--choices", "a|b"], env: { OPS: "xoxb-ops" }, files: { ".config/slack-hub/settings.yml": "identities:\n  ops: {kind: bot, env: OPS}\n" }, fixtures: { ...BASE, "auth.test": { ok: true, user_id: "U000000B0", user: "bot", bot_id: "B000000B0", team: "Acme" } }, check: has("stdout", "  2️⃣ b\n") },
  { name: "choices: refused before an unknown @who", args: ["@nobody", "ask", "--question"], check: exits(3) },
  { name: "choices: an option before `ask` hides it (yargs then reads --choices)", args: ["-w", "acme", "ask", "#general", "q", "--choices", "a|b"], files: { ".config/slack-cli/profiles.json": JSON.stringify({ profiles: { acme: { token: "xoxp-acme", team: "Acme" } } }) }, fixtures: BASE },
  { name: "choices: poll is not ask", args: ["poll", "#general", "q", "a", "b", "--choices", "c"], fixtures: BASE },
  { name: "timeout: a duration", args: ["ask", "#general", "@alice q", "--wait", "--timeout", "90m"], fixtures: BASE, check: exits(1) },
  { name: "timeout: forever", args: ["ask", "#general", "@alice q", "--wait", "--timeout", " Forever "], fixtures: BASE, check: exits(1) },
  { name: "timeout: not a duration", args: ["ask", "#general", "@alice q", "--timeout", "2w"], fixtures: BASE, check: all(exits(3), has("stderr", "Error: --timeout must be a positive number of seconds, a duration (90s, 30m, 2h, 1d) or `forever` (got 2w)\n")) },
  { name: "timeout: given twice", args: ["ask", "#general", "@alice q", "--timeout", "1", "--timeout", "2"], fixtures: BASE, check: has("stderr", "(got 1,2)") },
];
askParity("ask: --choices and --timeout", FLAGS);

// ─────────────────────────── ask: posting ───────────────────────────

const POSTED: Case[] = [
  { name: "post: a free-text question", args: ["ask", "#general", "@alice ship it?"], fixtures: BASE, check: all(exits(0), posted, reacted("reactions.add", ["question"]), has("stdout", `slack ask --waitFor='${LINK}'\n`), has("stderr", `✓ Asked: ${LINK}`)) },
  { name: "post: choices, then ➕", args: ["ask", "#general", "@alice ship it?", "yes", "no"], fixtures: BASE, check: reacted("reactions.add", ["one", "two", "heavy_plus_sign"]) },
  { name: "post: --explain adds ℹ️ last", args: ["ask", "#general", "@alice q", "a", "--explain", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: BASE, check: all(reacted("reactions.add", ["one", "heavy_plus_sign", "information_source"]), has("stdout", "--as-bot\n")) },
  { name: "post: in a thread", args: ["ask", "#general:1699999999.000100", "@alice q", "a", "b"], fixtures: BASE, check: (o) => expect(calls("chat.postMessage")(o)[0].thread_ts).toBe("1699999999.000100") },
  { name: "post: a pill that will not go on", args: ["ask", "#general", "@alice q", "a", "b"], fixtures: { ...BASE, "reactions.add": { __whenBodyIncludes: { needle: '"two"', response: { ok: false, error: "invalid_name" } } } }, check: has("stderr", "  (could not add reaction two: Slack error on reactions.add: invalid_name)") },
  { name: "post: the marker that will not go on", args: ["ask", "#general", "@alice q"], fixtures: { ...BASE, "reactions.add": { ok: false, error: "too_many_reactions" } }, check: has("stderr", "  (could not add marker question: Slack error on reactions.add: too_many_reactions)") },
  { name: "post: no permalink", args: ["ask", "#general", "@alice q"], fixtures: { ...BASE, "chat.getPermalink": { ok: false, error: "x" } }, check: has("stdout", "slack ask --waitFor='C00000001:1700000000.000100'") },
  { name: "post: Slack refuses the post", args: ["ask", "#general", "@alice q"], fixtures: { ...BASE, "chat.postMessage": { ok: false, error: "not_in_channel" } }, check: all(exits(3), has("stderr", "Slack error on chat.postMessage: not_in_channel")) },
  { name: "post: Slack refuses the post, friendly", args: ["ask", "#general", "@alice q"], fixtures: { ...BASE, "chat.postMessage": { ok: false, error: "missing_scope" } }, check: has("stderr", "lacks the chat:write scope") },
  { name: "post: with attribution and the sent log", args: ["ask", "#general", "@alice q", "a"], env: { SLACK_HUB_ATTRIBUTION: null }, fixtures: BASE, check: (o) => expect(Object.keys(o.files)).toContain(".config/slack-cli/sent.sqlite") },
  { name: "post: metadata refused, posted without it", args: ["ask", "#general", "@alice q"], env: { SLACK_HUB_ATTRIBUTION: null }, fixtures: { ...BASE, "chat.postMessage": { __whenBodyIncludes: { needle: '"metadata"', response: { ok: false, error: "invalid_metadata_format" } } } }, check: (o) => expect(calls("chat.postMessage")(o).length).toBe(2) },
  { name: "post: a bot not in the channel joins it to seed the pills", args: ["ask", "#general", "@alice q", "a", "b", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: { ...BASE, ...BOT_AUTH, "reactions.add": { __sequence: [{ ok: false, error: "not_in_channel" }, { ok: true }] }, "conversations.join": { ok: true } }, check: (o) => expect(o.requests.filter((r) => r.http === "POST").map((r) => r.method)).toEqual(["chat.postMessage", "reactions.add", "conversations.join", "reactions.add", "reactions.add", "reactions.add"]) },
  { name: "post: a bot that cannot join", args: ["ask", "#general", "@alice q", "a", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: { ...BASE, ...BOT_AUTH, "reactions.add": { ok: false, error: "not_in_channel" }, "conversations.join": { ok: false, error: "method_not_supported_for_channel_type" } }, check: has("stderr", "  (could not add reaction one: Could not join channel to add reaction: Slack error on conversations.join: method_not_supported_for_channel_type\n  Invite the bot to the channel, or grant channels:join for public channels.)") },
  { name: "post: a 1:1 DM", args: ["ask", "D00000001", "ship it?", "yes", "no"], fixtures: { ...DM, "chat.getPermalink": PERMALINK(TS0, "D00000001") }, check: posted },
  { name: "post: pronouns warn at the gate only, never on the --code run", args: ["ask", "#general", "@alice 这次由我来上线吗？", "我来上", "alice 来上"], fixtures: BASE, check: all(exits(0), posted, lacks("stdout", "Pronouns"), lacks("stderr", "Pronouns"), lacks("stderr", "人称代名詞")) },
];
confirmed("ask: posting", POSTED);

// ─────────────────────────── ask --wait ───────────────────────────

const ASKED = Q("<@U00000001> ship it?", ["yes", "no"]);
const ASKED_FREE = Q("<@U00000001> ship it?");
const WAIT: Case[] = [
  { name: "wait: a pill pressed", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reactions: [{ name: "one", users: [ME, "U00000001"] }, { name: "two", users: [ME] }] })) }, check: all(exits(0), has("stdout", "yes\n"), has("stderr", "  Answered by: Alice"), reacted("reactions.remove", ["one", "two", "heavy_plus_sign"]), updated(":white_check_mark: *<@U00000001> ship it?*")) },
  { name: "wait: --json", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait", "--json"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reactions: [{ name: "two", users: ["U00000001"] }] })) }, check: has("stdout", '{"status":"answered","answer":"no","how":"reaction 2️⃣","who":"U00000001","notes":[],"cursor":"1700000000.000100","permalink"') },
  { name: "wait: a reply in the thread picks one, a later one is a note", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reply_count: 2 })), "conversations.replies": HISTORY([msg(ASKED), { user: "U00000001", ts: "1700000001.000100", text: "2" }, { user: "U00000001", ts: "1700000002.000100", text: "also check\nthe logs" }]) }, check: all(has("stdout", "no\n"), has("stderr", "  1 thread note(s) (separate from the answer):\n    Alice: also check\n           the logs")) },
  { name: "wait: a free-text reply that picks nothing", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reply_count: 1 })), "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000001.000100", text: " what do you mean? " }]) }, check: all(exits(5), has("stdout", "what do you mean?\n"), has("stderr", "  Choices: 1. yes  2. no")) },
  { name: "wait: a free-text reply, --json", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait", "--json"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reply_count: 1 })), "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000001.000100", text: "hm" }]) }, check: has("stdout", '"status":"freetext"') },
  { name: "wait: a free-text question answered", args: ["ask", "#general", "@alice ship it?", "--wait"], fixtures: { ...BASE, ...LOOK(msg(ASKED_FREE, { reply_count: 1 })), "conversations.replies": HISTORY([{ user: "U00000002", ts: "1700000001.000500", text: "not asked" }, { user: "U00000001", ts: "1700000001.000100", text: "go\nahead" }]) }, check: all(exits(0), has("stdout", "go\nahead\n"), reacted("reactions.remove", ["question"])) },
  { name: "wait: an ambiguous reply, then the deadline", args: ["ask", "#general", "@alice ship it?", "yes", "yes", "--wait", "--timeout", "0.001"], fixtures: { ...BASE, ...SLOW_LOOK(msg(ASKED, { reply_count: 1 })), "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000001.000100", text: "Yes!" }]) }, check: all(exits(4), has("stderr", "  Reply: \"Yes!\"")) },
  { name: "wait: --timeout 2h reads as 2h", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait", "--timeout", "2h"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reactions: [{ name: "one", users: ["U00000001"] }] })) }, check: all(exits(0), has("stderr", "  Waiting for an answer (up to 2h)… Ctrl-C to stop\n")) },
  { name: "wait: --timeout forever", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait", "--timeout", "forever"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reactions: [{ name: "one", users: ["U00000001"] }] })) }, check: has("stderr", "(up to forever)") },
  { name: "wait: --timeout 90s, a minute and a half", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait", "--timeout", "90s"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reactions: [{ name: "one", users: ["U00000001"] }] })) }, check: has("stderr", "(up to 90s)") },
  { name: "wait: nobody, then the deadline", args: ["ask", "#general", "@alice ship it?", "--wait", "--timeout", "0.001", "--json"], fixtures: { ...BASE, ...SLOW_LOOK(msg(ASKED_FREE)) }, check: all(exits(2), has("stderr", "Error: no answer within 0.001s (the message is left in place)"), has("stdout", '"status":"timeout"')) },
  { name: "wait: two pills by one person", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait", "--timeout", "0.001"], fixtures: { ...BASE, ...SLOW_LOOK(msg(ASKED, { reactions: [{ name: "one", users: ["U00000001"] }, { name: "two", users: ["U00000001"] }] })) }, check: all(exits(2), has("stderr", "1️⃣ / 2️⃣ are pressed at once"), updated("keep only one: <@U00000001>_")) },
  { name: "wait: two people split", args: ["ask", "#general", "@here ship it?", "yes", "no", "--wait", "--timeout", "0.001"], fixtures: { ...BASE, ...SLOW_LOOK(msg(ASKED, { reactions: [{ name: "one", users: ["U00000001"] }, { name: "two", users: ["U00000002"] }, { name: "heavy_plus_sign", users: ["U00000003"] }] })) }, check: all(has("stderr", "(answers are split: 1️⃣ / 2️⃣"), has("stderr", "(<@U00000003> pressed ➕ other; waiting for their reply)")) },
  { name: "wait: voided while waiting", args: ["ask", "#general", "@alice ship it?", "--wait", "--json"], fixtures: { ...BASE, ...LOOK(msg(askBuildVoidText("x", "moved on", "en", undefined, "https://acme.slack.com/archives/C00000001/p1700000009000100"))) }, check: all(exits(6), has("stderr", "  New question: https://acme.slack.com/archives/C00000001/p1700000009000100"), has("stdout", '"status":"void","answer":null,"how":null,"who":null,"reason":"Void: moved on — this question no longer takes answers.","supersededBy":"https://acme.slack.com')) },
  { name: "wait: ℹ️ pressed, --explain-exit", args: ["ask", "#general", "@alice ship it?", "yes", "--explain", "--wait", "--explain-exit", "--json"], fixtures: { ...BASE, "users.info__user=U00000001": user("U00000001", "alice", { is_bot: false, profile: { display_name: "Alice" } }), ...LOOK(msg(Q("<@U00000001> ship it?", ["yes"], { explain: true }), { reactions: [{ name: "information_source", users: ["U00000001", ME] }] })), "conversations.replies": HISTORY([]) }, check: all(exits(7), has("stdout", '"status":"explain"'), (o) => expect(calls("chat.postMessage")(o).length).toBe(2)) },
  { name: "wait: a look that fails, then the deadline", args: ["ask", "#general", "@alice q", "--wait", "--timeout", "0.001"], fixtures: { ...BASE, "conversations.history__channel=C00000001&inclusive=true&limit=30&oldest=1700000000.000100": { __sequence: [{ ok: false, error: "ratelimited", __status: 429, __retryAfter: 1 }, { ok: false, error: "fatal_error" }] } }, check: all(exits(2), has("stderr", "  (Slack error 1/8, retrying: Slack error on conversations.history?channel=C00000001&limit=30&oldest=1700000000.000100&inclusive=true: fatal_error)")) },
  { name: "wait: a question in a thread, answered in it", args: ["ask", "#general:1699999999.000100", "@alice ship it?", "yes", "no", "--wait"], fixtures: { ...BASE, "conversations.replies": HISTORY([{ user: "U00000002", ts: "1699999999.000100", text: "root" }, msg(ASKED, { reactions: [{ name: "two", users: ["U00000001"] }] })]) }, check: all(exits(0), has("stdout", "no\n")) },
  { name: "wait: answered, the sent log row collected", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait"], env: { SLACK_HUB_ATTRIBUTION: null }, fixtures: { ...BASE, ...LOOK(msg(ASKED, { reactions: [{ name: "one", users: ["U00000001"] }] })) }, check: (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain('"answer": "yes"') },
  { name: "wait: a free-text reply, delivered in the sent log", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait"], env: { SLACK_HUB_ATTRIBUTION: null }, fixtures: { ...BASE, ...LOOK(msg(ASKED, { reply_count: 1 })), "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000001.000100", text: "hm" }]) }, check: (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain('"delivered_answer": "hm"') },
  { name: "wait: the ✅ rewrite refused", args: ["ask", "#general", "@alice ship it?", "yes", "no", "--wait"], fixtures: { ...BASE, ...LOOK(msg(ASKED, { reactions: [{ name: "one", users: ["U00000001"] }] })), "chat.update": { ok: false, error: "cant_update_message" } }, check: all(exits(0), has("stderr", "  (failed to update the original message: Slack error on chat.update: cant_update_message)")) },
];
confirmed("ask --wait", WAIT);

// ─────────────────────────── ask --waitFor / collect ───────────────────────────

const RESOLVED = askBuildResolvedText("<@U00000001> ship it?", { answer: "2. no", how: "reply (2)" }, "Alice", "en", { body: "ctx", chosenLine: ":two: no" });
const COLLECT: Case[] = [
  { name: "collect: already answered", args: ["ask", "--waitFor", LINK], fixtures: { ...BASE, ...AT(msg(RESOLVED)) }, check: all(exits(0), has("stderr", "✓ Answered: <@U00000001> ship it?"), has("stdout", "2. no\n")) },
  { name: "collect: already answered, the answer reply skipped, a note kept", args: ["ask", "collect", LINK, "--json"], fixtures: { ...BASE, ...AT(msg(RESOLVED, { reply_count: 2, edited: { ts: "1700000005.000000" } })), "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000001.000100", text: "（2）" }, { user: "U00000001", ts: "1700000009.000100", text: "thanks" }]) }, check: has("stdout", '"notes":[{"ts":"1700000009.000100","user":"U00000001","text":"thanks"') },
  { name: "collect: already answered, after the cursor", args: ["ask", "--waitFor", LINK, "--after", "1700000009.000100"], fixtures: { ...BASE, ...AT(msg(RESOLVED, { reply_count: 2 })), "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000009.000100", text: "thanks" }, { user: "U00000001", ts: "1700000010.000100", text: "one more" }]) }, check: has("stderr", "--after=1700000010.000100") },
  { name: "collect: already answered, notes on stderr", args: ["ask", "--waitFor", LINK], fixtures: { ...BASE, ...AT(msg(RESOLVED, { reply_count: 1 })), "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000009.000100", text: "thanks\n\u001b[31magain" }]) }, check: has("stderr", "  1 thread note(s) (separate from the answer):\n    Alice: thanks\n           again\n") },
  { name: "collect: as the bot", args: ["ask", "collect", LINK, "--as-bot", "--timeout", "0"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: { ...BASE, ...AT(msg(ASKED)), ...LOOK(msg(ASKED)) }, check: all(has("stderr", "No answer yet"), (o) => expect(o.requests.find((r) => r.method === "conversations.history")?.auth).toBe("Bearer xoxb-bot")) },
  { name: "collect: void", args: ["ask", "--waitFor", LINK, "--json"], fixtures: { ...BASE, ...AT(msg(askBuildVoidText("q", "", "ja"))) }, check: all(exits(6), has("stderr", "This question is void")) },
  { name: "collect: a hand-voided legacy question", args: ["ask", "--waitFor", LINK], fixtures: { ...BASE, ...AT(msg("【superseded】:question: *old*\nrest")) }, check: exits(6) },
  { name: "collect: open, a pill pressed", args: ["ask", "--waitFor", LINK, "--timeout", "0"], fixtures: { ...BASE, ...AT(msg(ASKED)), ...LOOK(msg(ASKED, { reactions: [{ name: "one", users: ["U00000001"] }] })) }, check: all(exits(0), has("stdout", "yes\n"), reacted("reactions.add", ["white_check_mark"])) },
  { name: "collect: open, nobody yet", args: ["ask", "--waitFor", LINK, "--timeout", "0"], fixtures: { ...BASE, ...AT(msg(ASKED)), ...LOOK(msg(ASKED)) }, check: all(exits(2), has("stderr", `No answer yet: ${LINK}`)) },
  { name: "collect: open, nobody yet, --json", args: ["ask", "--waitFor", LINK, "--timeout", "0", "--json", "--after", "1700000000.000500"], fixtures: { ...BASE, ...AT(msg(ASKED)), ...LOOK(msg(ASKED)) }, check: has("stdout", '"cursor":"1700000000.000500"') },
  { name: "collect: a DM's plain reply", args: ["ask", "--waitFor", "D00000001:1700000000.000100", "--timeout", "0"], fixtures: { ...DM, "conversations.history__channel=D00000001&inclusive=true&limit=1&oldest=1700000000.000100": HISTORY([msg(Q("ship it?", ["yes", "no"], { threadOnly: false }))]), "conversations.history__channel=D00000001&inclusive=true&limit=30&oldest=1700000000.000100": HISTORY([msg(Q("ship it?", ["yes", "no"], { threadOnly: false })), { user: "U00000001", ts: "1700000001.000100", text: "１．yes" }]) }, check: all(exits(0), has("stdout", "yes\n")) },
  { name: "collect: a question in a thread", args: ["ask", "--waitFor", "https://acme.slack.com/archives/C00000001/p1700000000000100?thread_ts=1699999999.000100&cid=C00000001", "--timeout", "0"], fixtures: { ...BASE, "conversations.replies": HISTORY([{ user: "U00000002", ts: "1699999999.000100", text: "root" }, msg(ASKED), { user: "U00000001", ts: "1700000001.000100", text: "no" }]) }, check: has("stdout", "no\n") },
  { name: "collect: an overflow choice by number", args: ["ask", "--waitFor", LINK, "--timeout", "0"], fixtures: { ...BASE, ...AT(msg(Q("<@U00000001> pick", Array.from({ length: 12 }, (_, i) => `c${i + 1}`)))), ...LOOK(msg(Q("<@U00000001> pick", Array.from({ length: 12 }, (_, i) => `c${i + 1}`)), { reply_count: 1 })), "conversations.replies": HISTORY([{ user: "U00000001", ts: "1700000001.000100", text: "11" }]) }, check: has("stdout", "c11\n") },
  { name: "collect: ℹ️ pressed posts one note", args: ["ask", "--waitFor", LINK, "--timeout", "0"], fixtures: { ...BASE, "users.info__user=U00000001": user("U00000001", "alice", { is_bot: false }), ...AT(msg(Q("<@U00000001> q", ["a"], { explain: true }))), ...LOOK(msg(Q("<@U00000001> q", ["a"], { explain: true }), { reactions: [{ name: "information_source", users: ["U00000001"] }] })), "conversations.replies": HISTORY([]) }, check: all(exits(2), has("stderr", "pressed ℹ️ explain"), (o) => expect(calls("chat.postMessage")(o)[0]?.text).toContain("Explanation requested")) },
  { name: "collect: ℹ️ pressed, the note already there", args: ["ask", "--waitFor", LINK, "--timeout", "0", "--explain-exit"], fixtures: { ...BASE, "users.info__user=U00000001": user("U00000001", "alice", { is_bot: false }), ...AT(msg(Q("<@U00000001> q", ["a"], { explain: true }))), ...LOOK(msg(Q("<@U00000001> q", ["a"], { explain: true }), { reactions: [{ name: "information_source", users: ["U00000001"] }] })), "conversations.replies": HISTORY([{ bot_id: "B1", ts: "1700000002.000100", text: ":information_source: Explanation requested — it will follow in this thread. The question stays open; answer it after that." }]) }, check: all(exits(2), notPosted) },
  { name: "collect: ℹ️ pressed by a bot", args: ["ask", "--waitFor", LINK, "--timeout", "0"], fixtures: { ...BASE, "users.info__user=U00000001": user("U00000001", "alice", { is_bot: true }), ...AT(msg(Q("@here q", ["a"], { explain: true }).replace("@here", "<!here>"))), ...LOOK(msg(Q("<!here> q", ["a"], { explain: true }), { reactions: [{ name: "information_source", users: ["U00000001", "USLACKBOT"] }] })) }, check: notPosted },
  { name: "collect: an invalid-ballot notice taken down", args: ["ask", "--waitFor", LINK, "--timeout", "0"], fixtures: { ...BASE, ...AT(msg(ASKED)), ...LOOK(msg(applyInvalidNotice(ASKED, ["U00000001"], "en"))) }, check: updated(ASKED) },
  { name: "collect: not an ask", args: ["ask", "--waitFor", LINK], fixtures: { ...BASE, ...AT(msg("hello")) }, check: all(exits(3), has("stderr", "Reason: it does not end with the `ask` instructions line")) },
  { name: "collect: addressed to nobody", args: ["ask", "--waitFor", LINK], fixtures: { ...BASE, ...AT(msg(Q("q", ["a"]))) }, check: has("stderr", "Error: this question is addressed to nobody") },
  { name: "collect: not found", args: ["ask", "--waitFor", LINK], fixtures: { ...BASE, ...AT({ ts: "1" }) }, check: all(exits(3), has("stderr", `Error: message not found: ${LINK}`)) },
  { name: "collect: not a link", args: ["ask", "--waitFor", "#general"], fixtures: BASE, check: all(exits(3), has("stderr", "Error: --waitFor needs the permalink of a question"), noRequests) },
  { name: "collect: the read fails", args: ["ask", "--waitFor", LINK], fixtures: { ...BASE, "conversations.history": { ok: false, error: "channel_not_found" } }, check: all(exits(3), has("stderr", "Error: channel not found — check the target.")) },
  { name: "collect: a look that fails, once", args: ["ask", "--waitFor", LINK, "--timeout", "0"], fixtures: { ...BASE, ...AT(msg(ASKED)) }, check: has("stderr", "(Slack error 1/8, retrying") },
];
askParity("ask --waitFor / collect", COLLECT);

// ─────────────────────────── ask --void / void ───────────────────────────

const OWN_OPEN = msg(ASKED, { reactions: [{ name: "one", users: [ME, "U00000002"] }, { name: "heavy_plus_sign", users: [ME] }] });
const VOID: Case[] = [
  { name: "void: the gate", args: ["ask", "--void", LINK, "--reason", "stale\\nnow"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(1), has("stdout", "  Reason:   stalenow\n"), has("stdout", "(already pressed: :one: — left in place, never collected)")) },
  { name: "void: not mine", args: ["ask", "void", LINK], fixtures: { ...BASE, ...AT({ ...OWN_OPEN, user: "U00000001" }) }, check: all(exits(3), has("stderr", "not a question posted by you (@me (U00000009) — Acme), so it cannot be voided — if the bot posted it, use --as-bot"), has("stderr", "No questions can be voided.")) },
  { name: "void: answered", args: ["ask", "void", LINK], fixtures: { ...BASE, ...AT(msg(RESOLVED)) }, check: has("stderr", "an answered question cannot be voided (answer: 2. no)") },
  { name: "void: already void", args: ["ask", "void", LINK], fixtures: { ...BASE, ...AT(msg(askBuildVoidText("q", "", "en"))) }, check: all(exits(0), has("stderr", "already voided (nothing to do)"), has("stderr", "Nothing to do.")) },
  { name: "void: not found, not a link", args: ["ask", "void", LINK, "nope"], fixtures: { ...BASE, ...AT({ ts: "x" }) }, check: exits(3) },
  { name: "void: an unreadable body", args: ["ask", "void", LINK], fixtures: { ...BASE, ...AT(msg(ASKED.replace(/\n/g, " "), { reactions: [{ name: "two", users: [ME] }, { name: "information_source", users: [ME] }] })) }, check: has("stdout", "its layout no longer reads as an ask") },
  { name: "void: not an ask at all", args: ["ask", "void", LINK], fixtures: { ...BASE, ...AT(msg("lunch?")) }, check: has("stderr", "cannot be read as a `slack ask` question") },
  { name: "void: --superseded-by not found", args: ["ask", "void", LINK, "--superseded-by", "C00000001:1700000099.000100"], fixtures: { ...BASE, ...AT(OWN_OPEN), "conversations.history__channel=C00000001&inclusive=true&limit=1&oldest=1700000099.000100": HISTORY([]) }, check: has("stderr", "Error: --superseded-by message not found: C00000001:1700000099.000100") },
  { name: "void: --superseded-by not a link", args: ["ask", "void", LINK, "--superseded-by", "x"], fixtures: BASE, check: has("stderr", "Error: --superseded-by must be a message permalink") },
  { name: "void: --superseded-by unreadable", args: ["ask", "void", LINK, "--superseded-by", "C00000002:1700000099.000100"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: has("stderr", "Error: cannot check --superseded-by: C00000002:1700000099.000100 (Slack error on") },
  { name: "void: a wrong code", args: ["ask", "void", LINK, "--code", "nope"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: has("stderr", "Code mismatch (got nope") },
];
askParity("ask --void: refusals and the gate", VOID);

const VOIDED: Case[] = [
  { name: "voided: one question", args: ["ask", "--void", LINK, "--reason", "moved on"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(0), has("stderr", `✓ Voided: ${LINK}`), reacted("reactions.remove", ["one", "two", "heavy_plus_sign"]), reacted("reactions.add", ["no_entry_sign"])) },
  { name: "voided: replaced, the link checked", args: ["ask", "void", LINK, "--superseded-by", "C00000001:1700000000.000100"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: updated("↪ Replaced by: C00000001:1700000000.000100") },
  { name: "voided: the rewrite refused", args: ["ask", "void", LINK], fixtures: { ...BASE, ...AT(OWN_OPEN), "chat.update": { ok: false, error: "cant_update_message" } }, check: all(exits(3), has("stderr", "failed to rewrite: Slack error on chat.update: cant_update_message")) },
  { name: "voided: 🚫 will not go on", args: ["ask", "void", LINK], fixtures: { ...BASE, ...AT(OWN_OPEN), "reactions.add": { ok: false, error: "no" } }, check: has("stderr", "could not add the 🚫 reaction") },
  { name: "voided: one refused, one voided", args: ["ask", "void", LINK, "C00000001:1700000077.000100"], fixtures: { ...BASE, ...AT(OWN_OPEN), "conversations.history__channel=C00000001&inclusive=true&limit=1&oldest=1700000077.000100": HISTORY([]) }, check: all(exits(3), has("stderr", "✗ C00000001:1700000077.000100: message not found"), has("stderr", "✓ Voided:")) },
  { name: "voided: an unreadable body", args: ["ask", "void", LINK], fixtures: { ...BASE, ...AT(msg(ASKED.replace(/\n/g, " "), { reactions: [{ name: "two", users: [ME] }, { name: "heavy_plus_sign", users: [ME] }] })) }, check: reacted("reactions.remove", ["one", "two", "heavy_plus_sign"]) },
];
confirmed("ask --void", VOIDED);

// ─────────────────────────── ask --reask ───────────────────────────

const REASK: Case[] = [
  { name: "reask: the gate", args: ["ask", "--void", LINK, "--reask", "--reason", "new options"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(1), has("stdout", `  Then void: ${LINK} (reason: new options) — replaced by this question`)) },
  { name: "reask: new words", args: ["ask", "--void", LINK, "--reask", "@alice really?", "a\\nb", "c"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: has("stdout", "  Question: <@U00000001> really?") },
  { name: "reask: already void", args: ["ask", "--void", LINK, "--reask"], fixtures: { ...BASE, ...AT(msg(askBuildVoidText("q", "", "en"))) }, check: all(exits(3), has("stderr", "already voided — to ask again, just use slack ask")) },
  { name: "reask: not found", args: ["ask", "--void", LINK, "--reask"], fixtures: { ...BASE, ...AT({ ts: "x" }) }, check: all(exits(3), has("stderr", "message not found")) },
  { name: "reask: the read fails (yargs reports it)", args: ["ask", "--void", LINK, "--reask"], fixtures: { ...BASE, "conversations.history": { ok: false, error: "channel_not_found" } }, check: all(exits(1), has("stderr", "Slack error on conversations.history")) },
];
askParity("ask --reask: the gate", REASK);
confirmed("ask --reask", [
  { name: "reasked: posted, then the old one voided", args: ["ask", "--void", LINK, "--reask", "--reason", "x"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(0), posted, updated("↪ Replaced by: https://acme.slack.com/archives/C00000001/p1700000000000100"), has("stderr", "✓ Voided:")) },
  { name: "reasked: the old one cannot be voided", args: ["ask", "--void", LINK, "--reask"], fixtures: { ...BASE, ...AT(OWN_OPEN), "chat.update": { ok: false, error: "edit_window_closed" } }, check: has("stderr", "⚠ The new question is posted, but the old one could not be voided") },
]);

// ─────────────────────────── ask --edit ───────────────────────────

const EDIT: Case[] = [
  { name: "edit: the question", args: ["ask", "--edit", LINK, "@alice ship it today?"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(1), has("stdout", "  Question:\n    - <@U00000001> ship it?\n    + <@U00000001> ship it today?\n  Body: (unchanged)\n  Choices: (unchanged)")) },
  { name: "edit: no changes", args: ["ask", "--edit", LINK], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(0), has("stderr", "No changes.")) },
  { name: "edit: choices after a vote", args: ["ask", "--edit", LINK, "@alice q", "x", "y"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(3), has("stderr", "This question already has responses")) },
  { name: "edit: choices before a vote, the thread read", args: ["ask", "--edit", LINK, "@alice q", "x", "y", "z"], fixtures: { ...BASE, ...AT(msg(ASKED, { reply_count: 1 })), "conversations.replies": HISTORY([{ user: ME, ts: "1700000001.000100", text: "mine" }]) }, check: has("stdout", "  Choices (nobody has answered yet — pills are re-seeded):") },
  { name: "edit: the language", args: ["ask", "--edit", LINK, "--lang", "ja", "--body", "背景"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: has("stdout", "  Language: en → ja (the instructions are rewritten)") },
  { name: "edit: addressed to nobody", args: ["ask", "--edit", LINK, "q"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: has("stderr", "✗ The question would be addressed to nobody") },
  { name: "edit: void", args: ["ask", "--edit", LINK], fixtures: { ...BASE, ...AT(msg(askBuildVoidText("q", "", "en"))) }, check: has("stderr", "a voided question cannot be edited") },
  { name: "edit: answered", args: ["ask", "--edit", LINK], fixtures: { ...BASE, ...AT(msg(RESOLVED)) }, check: has("stderr", "already answered (answer: 2. no) — cannot be changed") },
  { name: "edit: not mine, --as-bot", args: ["ask", "--edit", LINK, "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: { ...BASE, ...BOT_AUTH, ...AT(OWN_OPEN) }, check: has("stderr", "not a question posted by you (@bot (U000000B0) — Acme [as bot])") },
  { name: "edit: an unresolved tag", args: ["ask", "--edit", LINK, "@nobody q"], fixtures: { ...BASE, ...AT(OWN_OPEN), "conversations.members": { ok: true, members: [] } }, check: exits(3) },
  { name: "edit: pronouns in the new choices", args: ["ask", "--edit", LINK, "@alice 我来上线吗？", "我来上", "mail me@x.example", "--body", "if you can"], fixtures: { ...BASE, ...AT(msg(ASKED, { reply_count: 1 })), "conversations.replies": HISTORY([{ user: ME, ts: "1700000001.000100", text: "mine" }]) }, check: all(exits(1), has("stdout", "--- Pronouns ---------------------------------\n"), has("stdout", `    choice 1: "我" — [我]来上\n`), lacks("stdout", `"me"`), lacks("stdout", `"you"`), lacks("stdout", "question: ")) },
  { name: "edit: pronouns in the unchanged choices", args: ["ask", "--edit", LINK, "@alice ship it today?"], fixtures: { ...BASE, ...AT(msg(Q("<@U00000001> ship it?", ["I will", "alice will"]), { reactions: [{ name: "one", users: [ME, "U00000002"] }, { name: "heavy_plus_sign", users: [ME] }] })) }, check: all(exits(1), has("stdout", "  Choices: (unchanged)"), has("stdout", `    choice 1: "I" — [I] will\n`)) },
  { name: "edit: a pronoun in the question only, no section", args: ["ask", "--edit", LINK, "@alice can you ship it today?"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(1), lacks("stdout", "Pronouns")) },
];
askParity("ask --edit: refusals and the gate", EDIT);
confirmed("ask --edit", [
  { name: "edited: the question", args: ["ask", "--edit", LINK, "@alice ship it today?"], fixtures: { ...BASE, ...AT(OWN_OPEN) }, check: all(exits(0), updated("ship it today?"), has("stderr", `✓ Edited: ${LINK}`)) },
  { name: "edited: new choices, re-seeded", args: ["ask", "--edit", LINK, "@alice q", "x", "y", "z"], fixtures: { ...BASE, ...AT(msg(ASKED)) }, check: all(reacted("reactions.remove", ["one", "two", "heavy_plus_sign"]), reacted("reactions.add", ["one", "two", "three", "heavy_plus_sign"])) },
  { name: "edited: an old ❓ pill gets ➕", args: ["ask", "--edit", LINK, "--body", "more"], fixtures: { ...BASE, ...AT(msg(ASKED.replace(":heavy_plus_sign: ", ":question: "))) }, check: all(reacted("reactions.add", ["heavy_plus_sign"]), reacted("reactions.remove", ["question"])) },
  { name: "edited: an invalid-ballot notice stays", args: ["ask", "--edit", LINK, "@alice q2"], fixtures: { ...BASE, ...AT(msg(applyInvalidNotice(ASKED, ["U00000002"], "en"))) }, check: updated("keep only one: <@U00000002>_") },
]);

// ─────────────────────────── poll / vote ───────────────────────────

const POLL_GATE: Case[] = [
  { name: "poll: the gate", args: ["poll", "#general", "Lunch?", "ramen", "soba"], fixtures: BASE, check: all(exits(1), has("stdout", "--- Ballot (seeded as reactions) -------------\n  1️⃣ ramen\n  2️⃣ soba\n"), has("stdout", "  Rule:     one vote per person\n")) },
  { name: "poll: --multi --until", args: ["vote", "#general", "Days? @alice", "mon\\nday", "tue", "--multi", "--until", "Friday"], fixtures: BASE, check: has("stdout", "  Rule:     any number of votes per person (--multi), counted once they press ☑️ — closes Friday") },
  { name: "poll: an unresolved tag is only a warning", args: ["poll", "#general", "@nobody lunch?", "a", "b"], fixtures: { ...BASE, "conversations.members": { ok: true, members: [] } }, check: all(exits(1), has("stderr", "⚠ @nobody matched no one")) },
  { name: "poll: one choice", args: ["poll", "#general", "q", "a", " "], fixtures: BASE, check: all(exits(3), has("stderr", "Error: poll needs 2..10 choices (got 1)."), noRequests) },
  { name: "poll: eleven choices", args: ["poll", "#general", "q", ..."abcdefghijk".split("")], fixtures: BASE, check: exits(3) },
  { name: "poll: no target", args: ["poll"], fixtures: BASE, check: has("stderr", "Error: target is required (or use --results <permalink> to count a poll)") },
  { name: "poll: an empty question", args: ["poll", "#general"], fixtures: BASE, check: has("stderr", "Error: question is empty") },
  { name: "poll: a DM to yourself", args: ["poll", "D00000009", "q", "a", "b"], fixtures: { ...DM, "conversations.info__channel=D00000009": { ok: true, channel: { id: "D00000009", is_im: true, user: ME } } }, check: has("stderr", "post as the bot:  slack poll 'D00000009' '...' --as-bot") },
  { name: "poll: a URL glued to text", args: ["poll", "#general", "see:https://x.example", "a", "b"], fixtures: BASE, check: exits(3) },
  { name: "poll: --as-bot without a bot token", args: ["poll", "#general", "q", "a", "b", "--as-bot"], fixtures: BASE, check: has("stderr", "--as-bot needs a bot token") },
  { name: "poll: --results and --close", args: ["poll", "--results", LINK, "--close", LINK], fixtures: BASE, check: has("stderr", "Error: pass --results or --close, not both") },
  { name: "poll: --results with a target", args: ["poll", "#general", "--results", LINK], fixtures: BASE, check: has("stderr", "Error: --results/--close reads an existing poll") },
  { name: "poll: --no-notify is not an option", args: ["poll", "--results", LINK, "--no-notify"], fixtures: BASE, check: all(exits(1), has("stderr", "Unknown argument: notify")) },
  { name: "poll: pronouns in the choices, in the language of the text", args: ["poll", "#general", "Which day works for you?", "Mon", "我都行"], fixtures: BASE, check: all(exits(1), has("stdout", "    選択肢 2: 「我」 — [我]都行\n"), lacks("stdout", "「you」"), lacks("stdout", "質問: ")) },
  { name: "poll: pronouns, SLACK_HUB_LANG naming no language falls back to en", args: ["poll", "#general", "Lunch?", "for us", "b"], env: { SLACK_HUB_LANG: "fr" }, fixtures: BASE, check: has("stdout", `    choice 1: "us" — for [us]\n`) },
];
askParity("poll: the gate", POLL_GATE);
confirmed("poll: posting", [
  { name: "polled: marker first, then the pills", args: ["poll", "#general", "Lunch?", "ramen", "soba"], fixtures: BASE, check: all(exits(0), reacted("reactions.add", ["ballot_box_with_ballot", "one", "two"]), has("stdout", `slack poll --results='${LINK}'\n`), has("stderr", `  To close:  slack poll --close='${LINK}'\n`)) },
  { name: "polled: --multi seeds ☑️ after the pills", args: ["poll", "#general", "Days?", "mon", "tue", "--multi"], fixtures: BASE, check: all(exits(0), reacted("reactions.add", ["ballot_box_with_ballot", "one", "two", "ballot_box_with_check"])) },
  { name: "polled: as the bot", args: ["poll", "#general", "Lunch?", "a", "b", "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: BASE, check: has("stderr", "--as-bot\n") },
  { name: "polled: a pill that will not go on", args: ["poll", "#general", "Lunch?", "a", "b"], fixtures: { ...BASE, "reactions.add": { ok: false, error: "x" } }, check: has("stderr", "(could not add marker ballot_box_with_ballot") },
  { name: "polled: the sent log", args: ["poll", "#general", "Lunch?", "a", "b"], env: { SLACK_HUB_ATTRIBUTION: null }, fixtures: BASE, check: (o) => expect(o.files[".config/slack-cli/sent.sqlite"]).toContain('"kind": "poll"') },
  { name: "polled: pronouns warn at the gate only", args: ["poll", "#general", "Lunch?", "for us", "b"], fixtures: BASE, check: all(exits(0), lacks("stdout", "Pronouns"), lacks("stderr", "Pronouns")) },
]);

const POLL_TEXT = pollBuildText("Lunch?", "", ["ramen", "soba", "udon"]);
const VOTES = { ok: true, message: { reactions: [{ name: "ballot_box_with_ballot", users: [ME] }, { name: "one", users: [ME, "U00000001", "U00000002"] }, { name: "two", users: [ME, "U00000002"] }, { name: "three", users: [ME, "U00000003"] }] } };
const SUBMIT_TEXT = pollBuildText("Days?", "", ["mon", "tue", "wed"], { multi: true, submit: true });
const SUBMIT_VOTES = { ok: true, message: { reactions: [...VOTES.message.reactions, { name: "ballot_box_with_check", users: [ME, "U00000002", "U00000003"] }] } };
const RESULTS: Case[] = [
  { name: "results: submit poll, a voter without ☑️ not counted", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(SUBMIT_TEXT)), "reactions.get": SUBMIT_VOTES }, check: all(exits(0), has("stdout", "1️⃣   1  ████████████████████ mon\n2️⃣   1  ████████████████████ tue\n3️⃣   1  ████████████████████ wed\n"), has("stderr", "⚠ Pressed choices but not ☑️ yet (not counted): @Alice"), (o) => expect(calls("chat.update")(o)).toEqual([])) },
  { name: "close: submit poll, each voter's picks recorded", args: ["poll", "--close", LINK, "--record-voters"], fixtures: { ...BASE, ...AT(msg(SUBMIT_TEXT)), "reactions.get": SUBMIT_VOTES }, check: all(updated("_投票終了 (計 3 票)_"), updated("\n\n_投票の内訳:_\n<@U00000002> :one: :two:\n<@U00000003> :three:"), reacted("reactions.remove", ["ballot_box_with_ballot", "ballot_box_with_check"])) },
  { name: "close: explicit voter record", args: ["poll", "--close", LINK, "--record-voters"], fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": VOTES }, check: updated("\n\n_投票の内訳:_\n<@U00000001> :one:\n<@U00000003> :three:") },
  { name: "close: tally only by default", args: ["poll", "--close", LINK], fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": VOTES }, check: (o) => expect(calls("chat.update")(o).map((b) => b.text).join("\n")).not.toContain("内訳") },
  { name: "close: a closed poll with a record reads back", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(pollBuildClosedText("Lunch?", [{ choice: "ramen", count: 1 }, { choice: "soba", count: 1 }], [["U00000001"], ["U00000001"]]))) }, check: all(has("stderr", "✓ Poll closed: Lunch?"), has("stdout", "1️⃣   1  ████████████████████ ramen\n2️⃣   1  ████████████████████ soba\n")) },
  { name: "results: counted, the poster left out, a double vote", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": VOTES }, check: all(exits(0), has("stdout", "1️⃣   1  ████████████████████ ramen\n2️⃣   0  soba\n3️⃣   1  ████████████████████ udon\n"), has("stderr", "⚠ One vote per person, but some people pressed several (invalid votes): @Bob Example"), updated("残してください: <@U00000002>_")) },
  { name: "results: --names", args: ["poll", "--results", LINK, "--names"], fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": VOTES }, check: has("stderr", "  1️⃣ @Alice\n") },
  { name: "results: --noNotify leaves the poll alone", args: ["poll", "--results", LINK, "--noNotify"], fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": VOTES }, check: (o) => expect(calls("chat.update")(o)).toEqual([]) },
  { name: "results: multi, with a deadline", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(pollBuildText("Days?", "", ["mon", "tue", "wed"], { multi: true, deadline: "Fri" }))), "reactions.get": VOTES }, check: has("stderr", "Days? (closes Fri)\n  4 vote(s) total (multiple choice)") },
  { name: "results: the notice taken down", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(pollBuildText("Lunch?", "", ["a", "b"], { invalid: ["U00000001"] }))), "reactions.get": { ok: true, message: { reactions: [{ name: "one", users: ["U00000001"] }] } } }, check: updated("投票") },
  { name: "results: the notice cannot be written", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": VOTES, "chat.update": { ok: false, error: "cant_update_message" } }, check: has("stderr", "   Only the poster can rewrite a message — if the bot posted the poll, add --as-bot.") },
  { name: "results: closed", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(pollBuildClosedText("Lunch?", [{ choice: "ramen", count: 3 }, { choice: "soba", count: 0 }]))) }, check: all(has("stderr", "✓ Poll closed: Lunch?"), has("stdout", "1️⃣   3  ████████████████████ ramen\n2️⃣   0  soba\n")) },
  { name: "results: not a poll", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(ASKED)) }, check: all(exits(3), has("stderr", "Error: this is not a `slack poll` poll")) },
  { name: "results: not found", args: ["vote", "--results", "C00000001:1700000000.000100"], fixtures: { ...BASE, ...AT({ ts: "1" }) }, check: has("stderr", "Error: message not found: C00000001:1700000000.000100") },
  { name: "results: not a link", args: ["poll", "--results", "nope"], fixtures: BASE, check: all(exits(3), has("stderr", "Error: --results/--close needs the permalink of a poll")) },
  { name: "results: reactions.get refused", args: ["poll", "--results", LINK], fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": { ok: false, error: "missing_scope" } }, check: has("stderr", "lacks the the required scope") },
  { name: "results: a poll in a thread", args: ["poll", "--results", "https://acme.slack.com/archives/C00000001/p1700000000000100?thread_ts=1699999999.000100&cid=C00000001"], fixtures: { ...BASE, "conversations.replies": HISTORY([msg(POLL_TEXT)]), "reactions.get": { ok: true, message: {} } }, check: has("stdout", "1️⃣   0  ramen") },
  { name: "close: frozen into the message", args: ["poll", "--close", LINK], fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": VOTES }, check: all(updated(":bar_chart: *Lunch?*\n_投票終了 (計 2 票)_"), reacted("reactions.add", ["bar_chart"]), reacted("reactions.remove", ["ballot_box_with_ballot"]), has("stderr", `✓ Closed the poll: ${LINK}`)) },
  { name: "close: as the bot", args: ["poll", "--close", LINK, "--as-bot"], env: { SLACK_BOT_TOKEN: "xoxb-bot" }, fixtures: { ...BASE, ...AT(msg(POLL_TEXT)), "reactions.get": VOTES }, check: (o) => expect(o.requests.find((r) => r.method === "chat.update")?.auth).toBe("Bearer xoxb-bot") },
  { name: "close: the rewrite refused", args: ["poll", "--close", LINK], fixtures: { ...BASE, ...AT(msg(pollBuildText("Lunch?", "", ["a", "b"]))), "reactions.get": { ok: true, message: { reactions: [] } }, "chat.update": { ok: false, error: "cant_update_message" } }, check: all(exits(3), has("stderr", "Slack error on chat.update: cant_update_message")) },
];
askParity("poll --results / --close", RESULTS);

// ─────────────────────────── the model ───────────────────────────

describe("ask/poll model corpus", () => {
  test("bun gives ask-model.json's records", { timeout: 60_000 }, () => {
    const file = join(HERE, "ask-model.json");
    const records = bunGives();
    if (process.env.PARITY_ASK_MODEL === "1") writeFileSync(file, `{"records": [\n${records.map((r) => JSON.stringify(r)).join(",\n")}\n]}\n`);
    expect(JSON.parse(readFileSync(file, "utf8")).records).toEqual(JSON.parse(JSON.stringify(records)));
  });
});

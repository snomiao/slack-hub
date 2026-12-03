// The text functions of the write pipeline, run by bun over a corpus: what
// rs/src/{escapes,urlguard,gate,guards,quiet}.rs must give for each input.
// The records are in write-text.json, which `cargo test` compares the Rust
// against; tests/parity/send.test.ts checks that bun still gives them
// (PARITY_WRITE_TEXT=1 rewrites the file).
//
// ts/cli.ts runs main() when imported, so its helpers are taken from its
// source text, function by function, and evaluated here: the code compared
// is the code that runs.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { escapeArg, unescapeArg } from "../../ts/escapes.ts";
import { fixUrlBoundaries, guardUrlBoundaries, linkifyRichText, urlBoundaryIssues } from "../../ts/urlGuard.ts";
import { maskSecrets } from "../../ts/format.ts";
import { quietHoursNotice } from "../../ts/quietHours.ts";
import { ROOT } from "./runner.ts";

/** `function name(…) {…}` (or `const name = {…};`) from ts/cli.ts's source. */
function cliSource(name: string): string {
  const src = readFileSync(join(ROOT, "ts", "cli.ts"), "utf8");
  const at = src.search(new RegExp(`^(?:async )?function ${name}\\(|^const ${name}\\b`, "m"));
  if (at < 0) throw new Error(`ts/cli.ts has no ${name}`);
  const open = src.indexOf("{", src.indexOf(name, at) + name.length);
  let depth = 0;
  for (let i = open; i < src.length; i++) {
    if (src[i] === "{") depth++;
    else if (src[i] === "}" && --depth === 0) return src.slice(at, i + 1);
  }
  throw new Error(`ts/cli.ts: ${name} does not end`);
}

const CLI = ["stripTerminalControls", "SCOPE_FOR_METHOD", "friendlySlackError", "normalizeForDup", "textSimilarity", "sumCounts"];
const transpiler = new Bun.Transpiler({ loader: "ts" });
const cli = new Function(`${transpiler.transformSync(CLI.map(cliSource).join("\n"))}\nreturn { ${CLI.join(", ")} };`)() as {
  stripTerminalControls: (s: string) => string;
  friendlySlackError: (e: unknown) => string;
  textSimilarity: (a: string, b: string) => number;
};

export const TEXTS = [
  "", "plain", "a\\nb\\tc\\\\n ¥n ¥¥ ¥1000 C:\\path \\", "\\😀\\n", "￥n", "x\\", "tab\there\nnewline",
  "see https://x.example/a then", "说明：https://x.example/内容", "(see https://x.example/a.)", "(https://x.example/a)",
  "x:https://a.example", "`a:https://x.example/内` and <https://y.example/内|y> [l](https://z.example)",
  "```\na:https://x.example\n```\n", "  ~~~ js\nq:https://x.example\n  ~~~  \nafter:https://y.example", "https://x.example/😀 tail",
  "<https://x.example/a b>", "<https://x.example|label>x", "x<https://x.example>y", "HTTPS://X.EXAMPLE/A, then http://y.example?q=1!",
  "a https://x.example/b. <https://y.example|Y> <https://z.example|> end https://w.example/(x)) ok",
  "[a\\]b](https://x.example)c:https://y.example", "``a:https://x.example`` ` b:https://y.example", "`unclosed:https://x.example",
  "`span\n\nbroken:https://x.example`", "```js```c:https://x.example", "\\`x:https://y.example`", "url>https://x.example>y",
  "https://x.example/a.b.c...", "日本語https://x.example", "*https://x.example* _https://y.example_ ~https://z.example~",
  "\u001b[31mred\u001b[0m \u0085c1 \u202edir\u2066 \u001b[1", "key sk-abcdefghijklmnopqrstuvwxyz0123456789 ok", "a_b-c_".repeat(8),
  "Deploy done.", "deploy   DONE", "<@U1> ok", "night", "nacht", "完了しました！", "完了 しました", "Ünïcödé ŞTRÁSSE", "ΣΑΣ",
  "Shall we ship it (yes/no)?", "(a) red or (b) blue?", "どちらにしますか？", "`(yes/no)?` <https://a?b> https://c?d=1",
];

const SLACK_ERRORS = [
  "Slack error on chat.postMessage: channel_not_found", "Slack error on chat.postMessage: missing_scope",
  "Slack error on conversations.history?channel=C1&limit=1: missing_scope", "Slack error on a:b: c: d", "x Slack error on m: invalid_name — more",
  "Slack error on : x", "Slack error on m: -x", "boom", "Slack error on reactions.add: already_reacted", "Slack error on reactions.remove: no_reaction",
  "Slack error on chat.update: message_not_found", "Slack error on chat.postMessage: not_in_channel", "Slack request failed on chat.postMessage: no answer from http://127.0.0.1:9",
];

/** The quiet-hours line at fixed instants, with the environment it reads. */
const CLOCKS: { now: number; tz: string | null; env: Record<string, string> }[] = [
  { now: Date.UTC(2026, 11, 3, 1, 48), tz: null, env: {} },
  { now: Date.UTC(2026, 11, 2, 15, 5), tz: null, env: {} },
  { now: Date.UTC(2026, 11, 2, 15, 5), tz: "America/New_York", env: {} },
  { now: Date.UTC(2026, 11, 2, 15, 5), tz: "Not/AZone", env: {} },
  { now: Date.UTC(2026, 11, 2, 15, 5), tz: "", env: {} },
  { now: Date.UTC(2026, 11, 2, 15, 5), tz: null, env: { SLACK_QUIET_TZ: "Invalid/Zone" } },
  { now: Date.UTC(2026, 11, 2, 15, 5), tz: null, env: { SLACK_QUIET_TZ: "+05:30", SLACK_QUIET_START: "20", SLACK_QUIET_END: "21" } },
  { now: Date.UTC(2026, 11, 2, 12, 5), tz: "europe/london", env: { SLACK_QUIET_START: "0", SLACK_QUIET_END: "24" } },
  { now: Date.UTC(2026, 11, 2, 12, 5), tz: null, env: { SLACK_QUIET_START: "x", SLACK_QUIET_END: "" } },
  { now: Date.UTC(2026, 11, 2, 12, 5), tz: null, env: { SLACK_QUIET_START: "12.5", SLACK_QUIET_END: "0x10" } },
  { now: Date.UTC(2026, 11, 2, 12, 5), tz: null, env: { SLACK_QUIET_TZ: "" } },
];

export type Record_ = { fn: string; input: unknown; output: unknown };

/** JSON cannot carry half a surrogate pair to serde: written `<lone:d83d>`. */
function lone(v: unknown): unknown {
  if (typeof v === "string") return v.replace(/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g, (c) => `<lone:${c.charCodeAt(0).toString(16)}>`);
  if (Array.isArray(v)) return v.map(lone);
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, lone(x)]));
  return v;
}

export function bunGives(): Record_[] {
  const out: Record_[] = [];
  const rec = (fn: string, input: unknown, f: () => unknown) => {
    let output: unknown;
    try {
      output = f();
    } catch (e) {
      output = { thrown: e instanceof Error ? e.message : String(e) };
    }
    out.push({ fn, input, output: lone(output) });
  };
  for (const t of TEXTS) {
    rec("unescapeArg", t, () => unescapeArg(t));
    rec("escapeArg", t, () => escapeArg(t));
    rec("urlBoundaryIssues", t, () => urlBoundaryIssues(t).map((i) => [i.url, i.side, i.char]));
    rec("fixUrlBoundaries", t, () => fixUrlBoundaries(t));
    rec("linkifyRichText", t, () => linkifyRichText(t));
    for (const allow of [false, true]) {
      rec(`guardUrlBoundaries/${allow}`, t, () => {
        const warned: string[] = [];
        guardUrlBoundaries(t, allow, (m) => warned.push(m));
        return warned;
      });
    }
    rec("maskSecrets", t, () => maskSecrets(t));
    rec("stripTerminalControls", t, () => cli.stripTerminalControls(t));
  }
  for (let i = 0; i < TEXTS.length; i++) {
    for (const j of [i, (i + 1) % TEXTS.length]) rec("textSimilarity", [TEXTS[i], TEXTS[j]], () => cli.textSimilarity(TEXTS[i]!, TEXTS[j]!));
  }
  for (const e of SLACK_ERRORS) rec("friendlySlackError", e, () => cli.friendlySlackError(new Error(e)));
  const saved = { ...process.env };
  try {
    for (const c of CLOCKS) {
      for (const k of ["SLACK_QUIET_TZ", "SLACK_QUIET_START", "SLACK_QUIET_END"]) delete process.env[k];
      Object.assign(process.env, c.env);
      rec("quietHoursNotice", c, () => quietHoursNotice(new Date(c.now), c.tz));
    }
  } finally {
    for (const k of ["SLACK_QUIET_TZ", "SLACK_QUIET_START", "SLACK_QUIET_END"]) {
      if (saved[k] === undefined) delete process.env[k];
      else process.env[k] = saved[k];
    }
  }
  return out;
}

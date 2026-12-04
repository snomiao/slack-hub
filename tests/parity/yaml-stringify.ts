// Values, and what `Bun.YAML.stringify(value, null, 2)` writes for each: the
// emitter behind every YAML file slack-hub writes (ts/scope.ts settings.yml
// and settings.local.yml, ts/inbox.ts inbox/outbox/sent entries).
//
// The Rust writes them with rs/src/yaml.rs `stringify`. yaml-stringify.json,
// generated from this corpus, is what its unit tests compare against
// (`cargo test`); scope.test.ts checks that bun still writes what the JSON
// records. Regenerate it with
//   PARITY_WRITE_YAML=1 bun test tests/parity/scope.test.ts
//
// Three parts: the shapes slack-hub writes, a sweep of strings, keys and
// numbers through the quoting rules, and a seeded fuzz of nested values; plus
// every document of settings-yaml.ts that bun parses, written back out (what
// `slack alias set/unset` does to a settings file).
import { YAML_CASES, enc } from "./settings-yaml.ts";

const ISO = "2026-01-02T03:04:05.678Z";
const TS = "1700000000.000100";

/** What slack-hub itself writes. */
const WRITTEN: unknown[] = [
  // `slack init --prefix … --channel … --as-bot`.
  { prefix: "[lane]" }, { prefix: "[lane]", channel: "C00000001", as_bot: true }, { channel: "C00000001" }, { as_bot: false },
  { prefix: "[a b]", channel: "#general" }, { prefix: "lane:" }, { prefix: "x: y" }, { prefix: "-x" }, { prefix: "[yes]" }, { prefix: "yes" },
  // settings.local.yml / settings.yml after `slack alias set` and `alias import`.
  { subscriptions: { board: { channel: "C00000001", thread_ts: TS, added: ISO, note: "a: b # c" } } },
  { subscriptions: { "t-1700000000.000100": { channel: "D00000001", thread_ts: TS, added: ISO, note: "imported from legacy allowlist" }, board: { channel: "C00000002", added: ISO } } },
  { subscriptions: { "10": { channel: "C1", added: ISO }, "2": { channel: "C2", added: ISO }, b: { channel: "C3", added: ISO } } },
  { prefix: "[x]", channel: "C00000001", as_bot: true, restrict_to_subscriptions: true, owner: "~/ws/x/tree/shr", auto_subscribe: ["D00000001", "C00000002"], nudge_after_min: 30, subscriptions: { "t-1700000000.000200": { channel: "D00000001", thread_ts: "1700000000.000200", added: ISO, note: "auto: new top-level message" } } },
  { identities: { "deploy-bot": { kind: "bot", env_file: "~/.config/slack-cli/deploy-bot.env" }, alice: { kind: "user", profile: "acme" } }, subscriptions: { n: { channel: "C1" } } },
  // inbox/<C>-<ts>.yml, as written and after `inbox nudge --eyes`.
  { ts: TS, channel: "C00000001", channel_name: "general", thread_ts: "1700000000.000050", user: "U00000001", user_name: "alice", text: "hello\nworld: «quoted» \"x\" 'y' #tag\ttab", redacted: ["slack-bot-token", "generic-api-key"], files: 2, permalink: "https://acme.slack.com/archives/C00000001/p1700000000000100?thread_ts=1700000000.000050&cid=C00000001", alias: "board", received_at: ISO },
  { ts: TS, channel: "D00000001", channel_name: "dm", user: "U00000002", user_name: "bob", text: "", permalink: "https://acme.slack.com/archives/D00000001/p1700000000000100", alias: "t-1700000000.000100", received_at: ISO, nudged_at: ISO },
  { ts: TS, channel: "C00000001", user: "U1", text: "日本語のテキスト 🎉\n\n  indented\r\nCRLF \\ backslash \u0007 bell", permalink: "p", alias: "a", received_at: ISO },
  // outbox/, sent/ and a failed send.
  { to: "board", text: "reply text", in_reply_to: TS },
  { to: "#general:1700000000.000100", text: "- list item\n- another" },
  { to: "board", text: "x", in_reply_to: TS, redacted: ["k"], ts: "1700000001.000200", permalink: "https://acme.slack.com/archives/C1/p1700000001000200", channel: "C1", thread_ts: TS, sent_at: ISO },
  { to: "board", text: "x", attempts: 3, error: "Slack error on chat.postMessage: channel_not_found" },
];

/** Strings through the quoting rules: alone, as a value and as a key. */
const STRINGS: string[] = (() => {
  const out = new Set<string>();
  const ascii = Array.from({ length: 95 }, (_, i) => String.fromCharCode(32 + i));
  for (const c of ascii) for (const s of [c, `a${c}`, `${c}a`, `a${c}b`, `a${c} b`, `a ${c}b`, `${c}${c}${c}`, `${c} a`, `${c}${c}`]) out.add(s);
  const controls = [...Array.from({ length: 32 }, (_, i) => String.fromCharCode(i)), "\u007f", "\u0080", "\u0084", "\u0085", "\u0086", "\u009f", "\u00a0", "\u00a1", "\u2027", "\u2028", "\u2029", "\u202a", "\ufeff", "\ufffd"];
  for (const c of controls) for (const s of [c, `a${c}`, `${c}a`, `a${c}b`]) out.add(s);
  const words = [
    "true", "True", "TRUE", "tRue", "false", "False", "FALSE", "yes", "Yes", "YES", "yEs", "no", "No", "NO", "nO", "on", "On", "ON", "oN", "off", "Off", "OFF",
    "n", "N", "y", "Y", "null", "Null", "NULL", "nUll", "~", ".inf", ".Inf", ".INF", ".iNf", "-.inf", "+.inf", "-.Inf", "+.INF", "-.iNf", "+.infx", ".infx", ".nan", ".NaN", ".NAN", "-.nan", "+.nan",
    "0", "00", "007", "-0", "+0", "1", "-1", "+1", "1.5", ".5", "5.", "-.5", "+.5", "1e3", "1E3", "1e+3", "1e-3", "1.5e3", "1e", "e1", "1e3e4", "1.2.3", "1-2", "1+2", "1--2", "--1", "+-1", "-+1", "1-", "1+",
    "0x1F", "0X1f", "0xg", "0x", "0X", "-0x10", "+0x10", "0x1e5", "0x+1", "0o7", "0O7", "0o", "0o8", "0o1e", "0b1", "1_000", "1,000", "12:30", "1:2", "ff", "-ff", "0xff", "1d", "1f", "1a", "1A", "1F", "abc1", "1abc",
    "Infinity", "-Infinity", "NaN", "inf", "nan", "+inf", "+", "-", ".", "..", "...", "....", "+.", "-.", ".e", ".e1", "1.e1", "-e1", "+e", "1 2", " 1", "1 ", "1\t", "１", "1\u00a0",
    TS, "1700000000", "1700000000.1", "2026-01-02", ISO, "2026-01-02 03:04:05", "12345678901234567890", "9007199254740993", "1e400", "-1e400",
    "---", "--- x", "---x", "---\tx", "---[", "---]", "---{", "---}", "---,", "---\n", "---\r", "a---", "a--- b", "a---", "--", "-- x", "----", "x---[",
    "...", "... x", "...x", "...\t", "...[", "...,", "a...", "a... b", "x...{",
    "a:b", "a: b", "a:", ":a", "a :b", "a:\tb", "a:\nb", "a:\rb", "a::b", "a::", "http://x", "https://acme.slack.com/x?y=1#z", "C:\\x\\y", "a:🎉",
    "a#b", "a #b", "#", "it's", 'say "hi"', "`x`", "a,b", "a[b", "a]b", "a{b", "a}b", "a&b", "a*b", "a!b", "a%b", "a@b", "a|b", "a>b", "a<b", "a?b",
    " ", "  ", "\t", "a ", " a", "a\n", "\na", "a\nb", "a\r\nb", "a\tb", "a\\b", "\\", "\\n",
    "日本", "ü", "🎉", "a🎉b", "é", "\u00a0x", "x\u00a0", "\u0085", "\u2028", "\ufeffx", "x\ufeff", "a\ufeffb", "\u00e9t\u00e9",
    "C00000001", "U00000001", "<@U00000001>", "<https://x|y>", "[lane]", "[design]", "~/ws/x", "~", "~x", "x~", "imported from legacy allowlist", "auto: new top-level message", "a: b # c",
    "long ".repeat(50), "x".repeat(300), "a\n".repeat(5),
  ];
  for (const w of words) out.add(w);
  out.add("");
  return [...out];
})();

// No 0 here: read from an array of doubles, a zero is one JavaScriptCore holds
// as a double, which bun writes `+0`; SHAPES has the int32 zero slack-hub writes.
const NUMBERS: number[] = [-0, 1, -1, 7, 30, 100, 1.5, -1.5, 0.1, 0.5, 1e21, 1e-7, 123e-20, 2147483647, 2147483648, -2147483648, -2147483649, 4294967296, 9007199254740993, 5e-324, 1.7976931348623157e308, -1e-300, 1700000000.0001, NaN, Infinity, -Infinity, 1 / 3, 1e300 * 10];

const SHAPES: unknown[] = [
  0, { v: 0 }, [0], { files: 0, attempts: 1 },
  {}, [], null, true, false, "plain", 1, { a: {} }, { a: [] }, [[]], [{}], [[], {}], { a: [[]] }, { a: [{}] }, { a: { b: { c: {} } } }, { a: { b: { c: [] } } },
  [[[1]]], [[1, [2, [3, []]]]], [{ a: [1, { b: [] }] }], { a: [[1, 2], [3]] }, [null, true, false, 1, "x", "", [], {}],
  { a: [{ x: 1, y: 2 }, { z: { w: [null] } }] }, [{ a: 1 }, { b: { c: 2 } }], { "": { "": [""] } }, [["a", ["b", ["c"]]], { d: [{ e: [] }] }],
  { a: 1, b: { c: 2, d: [3, { e: 4 }] }, f: [] },
  { b: 1, a: 2, "2": "two", "1": "one", "01": "zero-one", "4294967295": "big", "4294967294": "idx", "-1": "neg" },
];

/** A small seeded generator: the same corpus every time. */
function fuzz(n: number): unknown[] {
  let seed = 0x5eed;
  const rand = (): number => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = seed;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const pick = <T>(a: readonly T[]): T => a[Math.floor(rand() * a.length)]!;
  const alphabet = [..."aZ09 -.:#'\"`,[]{}&*?|<>!%@\\~+_=/\n\t\r", "\u0000", "\u001b", "\u007f", "\u0085", "\u00a0", "\u2028", "é", "日", "🎉"];
  const str = (): string => (rand() < 0.3 ? pick(STRINGS) : Array.from({ length: Math.floor(rand() * 7) }, () => pick(alphabet)).join(""));
  const value = (depth: number): unknown => {
    const r = rand();
    if (depth < 3 && r < 0.2) return Array.from({ length: Math.floor(rand() * 4) }, () => value(depth + 1));
    if (depth < 3 && r < 0.45) return Object.fromEntries(Array.from({ length: Math.floor(rand() * 4) }, () => [str(), value(depth + 1)]));
    if (r < 0.55) return pick(NUMBERS);
    if (r < 0.6) return pick([null, true, false]);
    return str();
  };
  return Array.from({ length: n }, () => value(0));
}

export const STRINGIFY_VALUES: unknown[] = [
  ...WRITTEN,
  ...STRINGS.flatMap((s) => [s, { v: s }, { [s]: 1 }, [s]]),
  ...NUMBERS.flatMap((x) => [x, { v: x }, [x]]),
  ...SHAPES,
  ...fuzz(400),
];

export type StringifyRecord = { value: unknown; yaml: string } | { doc: string; yaml: string };

/** What bun writes for each value, and for each settings-yaml.ts document it parses. */
export function bunWrites(): StringifyRecord[] {
  const out: StringifyRecord[] = STRINGIFY_VALUES.map((v) => ({ value: enc(v), yaml: Bun.YAML.stringify(v, null, 2) }));
  for (const c of YAML_CASES) {
    let parsed: unknown;
    try {
      parsed = Bun.YAML.parse(c.yaml);
    } catch {
      continue;
    }
    out.push({ doc: c.yaml, yaml: Bun.YAML.stringify(parsed, null, 2) });
  }
  return out;
}

// settings.yml documents, and what bun makes of each: `Bun.YAML.parse`, then
// ts/scope.ts readSettingsFile and ts/identity.ts listIdentities over it.
//
// The Rust reads settings.yml with yaml-rust2 (rs/src/yaml.rs, rs/src/settings.rs).
// settings-yaml.json, generated from this corpus, is what its unit tests
// compare against (`cargo test`); global.test.ts checks that bun still gives
// what the JSON records. Regenerate it with
//   PARITY_WRITE_YAML=1 bun test tests/parity/global.test.ts
//
// `native: false` marks a document the Rust must refuse (and hand to the
// JavaScript) instead of reading: what has not been shown to read the same.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export type YamlCase = { yaml: string; native?: false };

/** The template `slack alias init` writes (ts/scope.ts SETTINGS). */
const TEMPLATE = `# slack-hub settings for this directory. settings.local.yml (written by
# \`slack alias\`) has the same keys and wins over this file.
#
# prefix: "[lane]"      # put in front of every \`slack reply\`; never doubled
# channel: C00000001    # default channel
# as_bot: false         # reply as the bot (SLACK_BOT_TOKEN)
# subscriptions:        # alias -> place (\`slack alias set\` writes settings.local.yml)
#   board:
#     channel: C00000001
#     thread_ts: "1700000000.000100"
#
# Only here, never in settings.local.yml:
# restrict_to_subscriptions: true  # the subscriptions above are the whole allowlist,
#                                  # and prefix / as_bot / channel come from here only
# owner: ~/ws/x/tree/shr           # with restrict: --shared writes run only from under it
# auto_subscribe: [D00000001]      # new top-level messages there are subscribed here
# nudge_after_min: 30              # \`slack inbox nudge\` reports what waits longer
`;
const LOCAL_HEADER = "# Written by `slack alias set/unset`; wins over settings.yml. Safe to edit by hand.\n";

const v = (scalar: string): string => `v: ${scalar}\n`;
const no = (yaml: string): YamlCase => ({ yaml, native: false });

export const YAML_CASES: YamlCase[] = [
  // What the CLI writes: the template, `slack alias init --prefix …`, settings.local.yml.
  { yaml: TEMPLATE },
  { yaml: TEMPLATE + "\n" + Bun.YAML.stringify({ prefix: "[lane]", channel: "C00000001", as_bot: true }, null, 2) + "\n" },
  { yaml: LOCAL_HEADER + Bun.YAML.stringify({ subscriptions: { board: { channel: "C00000001", thread_ts: "1700000000.000100", added: "2026-01-02T03:04:05.678Z", note: "a: b # c" }, "t-1700000000.000200": { channel: "D00000001", thread_ts: "1700000000.000200", added: "2026-01-02T03:04:05.678Z" } } }, null, 2) + "\n" },
  { yaml: Bun.YAML.stringify({ s: "yes", n: "123", e: "", t: "true", nl: "a\nb", q: "it's", d: 'say "hi"', u: "日本", lead: " x", hash: "#x", colon: "a:b", dash: "- x", k: ["a", 1, null, true], o: {}, a: [] }, null, 2) + "\n" },

  // Identities, as ts/identity.ts documents them, and in block style.
  {
    yaml: `identities:                       # .slack-hub/settings.yml or ~/.config/slack-hub/settings.yml
  deploy-bot: { kind: bot,  env_file: ~/.config/slack-cli/deploy-bot.env }   # SLACK_BOT_TOKEN in it
  ops-bot:    { kind: bot,  env_file: ~/.config/slack-cli/ops-bot.env }
  alice:      { kind: user, profile: acme }                                # slack auth profile
`,
  },
  { yaml: "identities:\n  deploy-bot:\n    kind: bot\n    env: DEPLOY_TOKEN\n  alice:\n    kind: user\n    profile: acme\n    env_file: \"~/a b.env\"\n  bob:\n    kind: 'user'\n    env: lower_case\n" },
  { yaml: "identities:\n  Bad: {kind: bot}\n  -x: {kind: bot}\n  a..b: {kind: user}\n  9: {kind: bot}\n  x: {kind: robot}\n  y: {kind: bot, env: 5, env_file: true, profile: null}\n  z: [kind, bot]\n  w: bot\n" },
  { yaml: "identities: [{kind: bot}, {kind: user, profile: p}]\n" },
  { yaml: "identities: none\n" },
  { yaml: "identities:\n" },
  { yaml: "identities:\n  a: {kind: bot}\n  a: {kind: user, profile: second}\n" },
  { yaml: "identities:\n  " + "a".repeat(64) + ": {kind: bot}\n  " + "b".repeat(65) + ": {kind: bot}\n" },
  { yaml: "identities:\n  alice: {kind: user, profile: acme}\nprefix: [lane]\nrestrict_to_subscriptions: true\n" },

  // prefix, and the unquoted `prefix: [lane]` scope.ts takes as "[lane]".
  ...["[lane]", "[lane]  # c", "[ lane ]", "[a, b]", "[]", "[1]", '["[x]"]', "[[x]]", "[la ne]", "[la:ne]", "[la: ne]", "[la#ne]", "[lane, ]", "[yes]", "[null]", "[~]", '[""]', "[' x ']",
    '"[lane]"', "'[lane]'", "lane", "  spaced  ", '"  "', '""', "", "~", "42", "true", "{a: 1}", '"[a] "', "|\n  [block]\n"].map((p) => ({ yaml: `prefix: ${p}\n` })),
  no("prefix: [lane\n"),
  no("prefix: [la #ne]\n"),

  // Every other key readSettingsFile keeps.
  { yaml: "channel: C00000001\nas_bot: false\nrestrict_to_subscriptions: true\nauto_subscribe: [D00000001, 5, C00000002, null]\nnudge_after_min: 30\nowner: ~/ws/x/tree/shr\n" },
  { yaml: "channel: \"\"\nas_bot: \"true\"\nrestrict_to_subscriptions: yes\nauto_subscribe: D00000001\nnudge_after_min: -5\nowner: ~\n" },
  { yaml: "channel: 12\nas_bot: True\nrestrict_to_subscriptions: \"true\"\nauto_subscribe:\n  - D00000001\n  - [x]\nnudge_after_min: 1.5\nowner: \"\"\n" },
  { yaml: "nudge_after_min: \"30\"\n" }, { yaml: "nudge_after_min: 0\n" }, { yaml: "nudge_after_min: 1e3\n" },
  no("nudge_after_min: .inf\n"), no("nudge_after_min: 0x1e\n"),
  {
    yaml: "subscriptions:\n  board:\n    channel: C00000001\n    thread_ts: \"1700000000.000100\"\n    added: 2026-01-02T03:04:05.678Z\n    note: hi\n"
      + "  unquoted:\n    channel: C00000001\n    thread_ts: 1700000000.000100\n  short-ts:\n    channel: C00000001\n    thread_ts: \"1700000000.1\"\n"
      + "  no-channel:\n    thread_ts: \"1700000000.000100\"\n  Bad-Name:\n    channel: C00000001\n  \"1700000000.000100\":\n    channel: C00000001\n"
      + "  \"123\":\n    channel: C00000001\n  \"0\":\n    channel: C00000002\n  constructor:\n    channel: C00000003\n  empty:\n    channel: \"\"\n  list: [channel, C00000001]\n  num:\n    channel: 5\n    added: 7\n    note: [x]\n",
  },
  { yaml: "subscriptions: [{channel: C00000001}, {channel: C00000002, thread_ts: \"1700000000.000100\"}]\n" },
  { yaml: "subscriptions: x\n" },
  { yaml: "subscriptions:\n" },

  // Documents that are not a mapping.
  ...["- a\n- b\n", "abc\n", "123\n", '""\n', "[]\n", "{}\n", "", "   \n", "# c\n", "\n\n", "true\n", "~\n"].map((yaml) => ({ yaml })),

  // Scalars, one at a time: the core schema as bun reads it.
  ...["yes", "No", "on", "OFF", "y", "n", "tRue", "nULL", "Inf", "inf", "nan", "Infinity", "NaN", "null", "Null", "NULL", "~", "", "true", "True", "TRUE", "false", "False", "FALSE",
    "0", "-0", "+0", "007", "00", "-007", "08", "1", "+1", "-1", "123456789012345", "5.", "-.5", ".5", "0.", "0.0", "-0.0", "1E5", "1e+5", "1e-5", "1.5e3", "1.0e+3", "1.e3", "0e0", "0.1", "1.10", "3.14159",
    "0O17", "0X1F", "0xg", "0x", "0o", "0o8", "0x_1", "1_000", "1__0", "1_0.5", "1,000", "0b1", "0b11", "-.nan", "+.nan", ".e3", "e5", "1e", "+-1", "--1", "+", ".", "1.2.3", "12:30:45", "1:20",
    "2001-12-14", "2001-12-14t21:59:43.10-05:00", "2001-12-14 21:59:43.10 -5", "2026-01-02T03:04:05.678Z", "=", "<<", "a b  c", "x#y", "x #y", "日本", "C00000001", "~/x", "-x", "?x", ":x", "x:", "x:y", "%x"].map((s) => ({ yaml: v(s) })),
  ...["1234567890123456", "9007199254740993", "1.7976931348623157e309", "1e400", "-1e400", ".inf", ".Inf", ".INF", "+.inf", "-.inf", ".nan", ".NaN", ".NAN", "0o17", "0x1F", "-0x10", "+0x10",
    "0x7FFFFFFFFFFFFFFFF", "0o777777777777777777777777", "1e201", "1700000000.123456", ",b"].map((s) => no(v(s))),

  // Quoted scalars and escapes.
  { yaml: "a: 'it''s'\nb: \"a\\\"b\"\nc: \"\\t\\n\\\\\\/\"\nd: \"\\u00e9\\x41\"\ne: \"\\U0001f600\"\nf: \"\\e\\a\\0\"\ng: \"\\N\\_\\L\\P\"\nh: \"\\ \"\ni: \"\\b\\f\\r\\v\"\nj: \"\\\t\"\n" },
  { yaml: "a: 'x\"y'\nb: \"x'y\"\nc: '#not a comment'\nd: \"a # b\"\ne: ''\nf: \"\"\ng: '  pad  '\n" },
  { yaml: "a: \"quoted\n  continued\"\nb: 'single\n\n  para'\nc: \"esc\\\n  aped\"\n" },
  { yaml: "a: plain\n  continued\n  lines\nb: next\n" },
  { yaml: "a:\n  - b\n   c\n" },
  ...["\"\\q\"", "\"\\x4\"", "\"\\u12\"", "\"\\ud800\"", "\"x\" y", "'x'y", "\"unterminated", "'unterminated"].map((s) => ({ yaml: v(s) })),

  // Comments.
  { yaml: "a: b # comment\nc: d#e\nf: \"g\" # c\nh: 'i' # c\nj: k  #  x\n# k: l\n  # indented\nm: n\t# tab\n" },

  // Block scalars.
  { yaml: "a: |\n  line1\n  line2\nb: >\n  folded\n  text\n\n  para\nc: |-\n  strip\nd: |+\n  keep\n\ne: x\n" },
  { yaml: "a: |2\n   indented\nb: >-\n  x\n\n    more\n  y\n" },
  { yaml: "a: |\n\n  leading blank\n" },
  no("a: |\n"), no("a: >-\n\nb: 1\n"),

  // Flow collections.
  { yaml: "a: {x: 1, y: [p, q]}\nb: [a, {c: d}]\nc: {k}\nd: {k: }\ne: [a, ]\nf: { \"a\": 1 }\n" },
  // bun fails on some flow collections that span lines (the third here).
  no("g: [\n  a,\n  b\n]\n"), no("h: {\n  x: 1, # c\n  y: 2\n}\n"), no("a: {\n x: 1,\n}\n"), no("a: [x, # c\n  y]\n"), no("a: [\n  x,   # c\n  y\n]\n"),
  { yaml: "a: [a, b: c]\nb: {a, b: c}\nc: [[], {}]\n" },

  // Keys.
  { yaml: "1: x\n1.5: y\ntrue: z\nnull: w\n~: v\n\"\": u\n-0: s\nkey with space: q\n010: p\n1e2: o\n" },
  { yaml: "b: 1\na: 2\n2: two\n1: one\n01: zero-one\n4294967295: big\n4294967294: idx\n-1: neg\n" },
  { yaml: "a: 1\na: 2\nb: 3\n" },
  { yaml: "__proto__: x\nconstructor: y\ntoString: z\n" },
  { yaml: "'quoted key': 1\n\"dq key\": 2\n'': 3\n" },
  { yaml: "? a\n: b\n" },
  no("[a]: b\n"), no("{a: 1}: b\n"), no(": x\n"), no("0x10: t\n"), no(".inf: r\n"),

  // Shapes people write by hand.
  { yaml: "identities:\n  - kind: bot\n    env: X\n  - kind: user\n    profile: p\n" },
  { yaml: "a  : b\nurl: https://example.com/x?y=1#z\nb: c:d\npath: C:\\x\\y\nq: it's\nr: say \"hi\"\ns: x # y # z\nt: '#'\nu: [a, 'b c', \"d\"]\n" },
  { yaml: "# leading comment\n\nidentities:   # trailing\n\n  # between\n  deploy-bot:    # here too\n    kind: bot   # and here\n\n    env_file: ~/x.env\n\nprefix: \"[x]\"\n" },
  { yaml: "a: # c\n  b: 1\n" },
  { yaml: "a:\n  - [x, y]\n  - - p\n    - q\n  - {k: v}\n" },
  { yaml: "identities: {deploy-bot: {kind: bot, env_file: \"~/.config/slack-cli/deploy bot.env\"}, alice: {kind: user, profile: acme}}\n" },
  no("identities: {\n  # comment inside\n  deploy-bot: {kind: bot},\n  alice: {kind: user, profile: acme},\n}\n"),
  { yaml: "subscriptions:\n    board:\n        channel: C00000001\n        thread_ts: '1700000000.000100'\n" },
  { yaml: "prefix: \"[lane]\"\nprefix: [other]\n" },
  { yaml: "x: " + "long ".repeat(200) + "\n" },
  { yaml: "a: \"\\u00e9t\\u00e9\"\nb: \"tab\\there\"\nc: 'back\\slash'\nd: back\\slash\n" },
  { yaml: "a: 'multi\n  line\n\n  single'\nb: \"multi\n\n\n  double\"\n" },
  { yaml: "a: plain\n\n  with blank\n" },
  { yaml: "seq:\n- a\n-   b\n-\tc\n" },
  { yaml: "k: v\n\n\n" },
  { yaml: "k: v\n# trailing comment" },
  { yaml: "- - a\n  - b\n- c\n" },
  { yaml: "a: {x: [1, 2], y: {z: [3]}}\n" },

  // Whitespace and encodings.
  { yaml: "\ufeffa: 1\n" }, { yaml: "a: 1\r\nb: 2\r\n" }, { yaml: "a: 1   \nb: 2" }, no("a: x\t\nb:\ty\n"), no("a:\tb\n"), no("a:\n  \tb: 1\n"), { yaml: "a:    spaced value   \n" },
  { yaml: "日本: 語\nü: \"ü\"\n" }, { yaml: "a:\n- x\n- y\nb: z\n" }, { yaml: "a:\n  - \n  - ~\n  -\n" }, { yaml: "a:\nb: \nc: ~\n" },
  { yaml: "a:\n    deep: 1\n    deeper:\n        x: y\n" },
  no("a: 1\rb: 2\n"), no("a: \u0001\n"), no("a: x\u2028y\n"), no("a: \ufeff\n"),

  // Document markers and directives, anchors, aliases, tags.
  { yaml: "---\na: 1\n" }, { yaml: "# c\n--- # c\na: 1\n" },
  no("%YAML 1.2\n---\na: 1\n"), no("a: 1\n...\n"), no("---\na: 1\n---\nb: 2\n"), no("--- a: 1\n"), no("a: 1\n---\n"), no("--- |\n  x\n"),
  no("a: &x 1\nb: *x\n"), no("base: &b {x: 1}\nd:\n  <<: *b\n  y: 2\n"), no("a: !!str 1\n"), no("a: !custom x\n"), no("a: !b\n"), no("a: &b\n"), no("a: *b\n"), no("! a: 1\n"),

  // Broken documents: bun fails on each, with its own message.
  ...["a: \"unterminated\n", "\ta: 1\n", "a:\n\t- x\n", "a: b: c\n", "a: [b\n", "- a\nb: c\n", "\"a\": \"b\" \"c\"\n", "a: @x\n", "a: `x\n", "a: %x\n", "a: 1\n  b: 2\n",
    "a:\n  b: 1\n c: 2\n", "a: -b\n", "c: ?d\n", "e: :f\n", "g: h:\n", "a: |b\n", "a: >b\n", "a: [b]c\n", "a: {b}c\n", "a:\nb: \nc: ~\n- x\n", "a: 'x'y\n", "a: \"x\"y\n", "v: -\n",
    "a: [b, c\n", "a: {b: c\n", "a: }\n", "a: ]\n", "a:\n  - b\n  c: d\n", "- a\n - b\n", "a: b\n- c\n", "a:\n- b\nc\n"].map((yaml) => ({ yaml })),
];

/** A value as the corpus records it: numbers by `String(n)` (and `-0`), objects
 *  as their entries in `Object.keys` order. */
export function enc(v: unknown): unknown {
  if (v === null) return null;
  if (v === undefined) return { $undefined: true };
  if (typeof v === "number") return { $n: Object.is(v, -0) ? "-0" : String(v) };
  if (typeof v === "string" || typeof v === "boolean") return v;
  if (Array.isArray(v)) return v.map(enc);
  if (typeof v === "object" && Object.getPrototypeOf(v) === Object.prototype) return { $o: Object.keys(v).map((k) => [k, enc((v as Record<string, unknown>)[k])]) };
  return { $other: String(v) };
}

export type YamlRecord = YamlCase & { parse: unknown; settings: unknown; identities: unknown };

/** What bun makes of each document. listIdentities runs in a scratch tree, with
 *  SLACK_HUB_HOME pointing at an empty directory, so no real settings are read. */
export async function bunReads(cases: YamlCase[]): Promise<YamlRecord[]> {
  const base = mkdtempSync(join(tmpdir(), "slack-parity-yaml-"));
  const saved = process.env.SLACK_HUB_HOME;
  process.env.SLACK_HUB_HOME = join(base, "global");
  mkdirSync(process.env.SLACK_HUB_HOME);
  try {
    const { readSettingsFile } = await import("../../ts/scope.ts");
    const { listIdentities } = await import("../../ts/identity.ts");
    const scope = join(base, "work", ".slack-hub");
    mkdirSync(scope, { recursive: true });
    const file = join(scope, "settings.yml");
    const attempt = (f: () => unknown): unknown => {
      try { return enc(f()); } catch (e) { return { $error: e instanceof Error ? e.message.replaceAll(file, "<file>") : String(e) }; }
    };
    return cases.map((c) => {
      writeFileSync(file, c.yaml);
      return {
        ...c,
        parse: attempt(() => Bun.YAML.parse(c.yaml)),
        settings: attempt(() => readSettingsFile(file)),
        identities: attempt(() => [...listIdentities(join(base, "work"))]),
      };
    });
  } finally {
    if (saved === undefined) delete process.env.SLACK_HUB_HOME;
    else process.env.SLACK_HUB_HOME = saved;
    rmSync(base, { recursive: true, force: true });
  }
}

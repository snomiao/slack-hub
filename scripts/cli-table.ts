// Generates rs/src/cli_table.rs and rs/src/cli_corpus.json from ts/cli.ts, so
// the Rust argument parser (rs/src/yargs.rs) is driven by the same command
// table as the TypeScript and cannot drift from it.
//
//   bun scripts/cli-table.ts           write both files
//   bun scripts/cli-table.ts --check   exit 1 if a checked-in file differs
//
// How: a child bun process (a fresh HOME, no locale, stdout a pipe so yargs
// wraps at 80 columns) loads ts/cli.ts with `yargs` replaced by a recorder,
// which keeps every call main() makes on it up to `.parseAsync()`. That chain
// is then replayed onto the real yargs, once per command line, with every
// command builder wrapped so each command level's state can be read back as
// yargs holds it (parser options, subcommands, demandCommand, conflicts,
// strict), and with the `.fail()` handler, the global middleware and the
// command handlers replaced by probes. It collects:
//
//   - every command level: cli_table.rs `LEVELS`;
//   - the --help text of every command path as typed (aliases included:
//     yargs prints the names the user typed): `HELP_TEXTS`, `HELP`. A usage
//     error prints the same text (checked here for every path);
//   - yargs' outcome for a corpus of command lines (help, version, usage error
//     and whether the global middleware ran before it, or the argv the
//     handler receives): cli_corpus.json, which yargs.rs's unit tests replay.
//
// yargs features the Rust does not implement (coerce, check, nargs, count,
// implies, wrap, a locale, env, config, …) make the generator fail, so a
// change to ts/cli.ts that needs them cannot slip through.
//
// tests/parity/cli.test.ts runs --check: a change to ts/cli.ts that is not
// regenerated fails the parity suite.

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const TABLE_RS = join(ROOT, "rs", "src", "cli_table.rs");
const CORPUS_JSON = join(ROOT, "rs", "src", "cli_corpus.json");
const HELP_CORPUS_JSON = join(ROOT, "rs", "src", "cli_help_corpus.json");

type Js = any;
type Rec = { m: string; a: any[] };

/** A value as JSON, with what JSON cannot hold tagged: undefined, NaN, ±Infinity, -0. */
function tag(v: Js): Js {
  if (v === undefined) return { $: "undefined" };
  if (typeof v === "number") {
    if (Number.isNaN(v)) return { $: "NaN" };
    if (v === Infinity) return { $: "Infinity" };
    if (v === -Infinity) return { $: "-Infinity" };
    if (Object.is(v, -0)) return { $: "-0" };
    return v;
  }
  if (typeof v === "function") return { $: "function" };
  if (Array.isArray(v)) return v.map(tag);
  if (v && typeof v === "object") {
    const o: Record<string, Js> = {};
    for (const k of Object.keys(v)) o[k] = tag(v[k]);
    return o;
  }
  return v;
}

// ───────────────────────────── child: record and replay ─────────────────────────────

/** yargs methods whose effect the Rust does not reproduce. */
const UNSUPPORTED = [
  "check", "coerce", "implies", "nargs", "count", "requiresArg", "config", "pkgConf", "env", "wrap", "locale",
  "detectLocale", "updateStrings", "updateLocale", "recommendCommands", "strictCommands", "strictOptions",
  "completion", "showHidden", "addShowHiddenOpt", "version", "help", "addHelpOpt", "exitProcess", "commandDir",
  "skipValidation", "normalize", "deprecateOption", "global", "parserConfiguration", "usageConfiguration",
];

async function child(): Promise<void> {
  const { plugin } = await import("bun");
  let resolveRecorded!: (calls: Rec[]) => void;
  const recorded = new Promise<Rec[]>((r) => (resolveRecorded = r));
  const recorder = (): any => {
    const calls: Rec[] = [];
    const p: any = new Proxy({}, {
      get(_t, prop) {
        if (prop === "then") return undefined;
        return (...a: any[]) => {
          calls.push({ m: String(prop), a });
          if (prop === "parseAsync") {
            resolveRecorded(calls);
            return new Promise(() => {});
          }
          return p;
        };
      },
    });
    return p;
  };
  // cliui as yargs' help uses it, with every call kept while `recording`: the
  // layout yargs asks for, which yargs.rs lays out again in any language and
  // at any width.
  const realCliui = (await import(join(ROOT, "node_modules", "cliui", "index.mjs"))).default;
  const uis: { rows: Js[]; out?: string }[] = [];
  let recording = false;
  const recordingCliui = (opts: Js): any => {
    const ui = realCliui(opts);
    if (!recording) return ui;
    const rec: { rows: Js[]; out?: string } = { rows: [] };
    uis.push(rec);
    const copy = (a: any[]) => a.map((x) => (x && typeof x === "object" ? { ...x, ...(x.padding ? { padding: [...x.padding] } : {}) } : x));
    return new Proxy(ui, {
      get(t, p) {
        if (p === "div" || p === "span") return (...a: any[]) => { rec.rows.push({ span: p === "span", args: copy(a) }); return t[p](...a); };
        if (p === "toString") return () => (rec.out = t.toString());
        const v = t[p];
        return typeof v === "function" ? v.bind(t) : v;
      },
    });
  };
  plugin({
    name: "record-yargs",
    setup(build) {
      build.module("yargs", () => ({ exports: { default: () => recorder() }, loader: "object" }));
      build.module("cliui", () => ({ exports: { default: recordingCliui }, loader: "object" }));
    },
  });
  process.argv = [process.argv[0]!, join(ROOT, "ts", "cli.ts")];
  void import(join(ROOT, "ts", "cli.ts"));
  const calls = await recorded;

  const Yargs = (await import(join(ROOT, "node_modules", "yargs", "index.mjs"))).default;
  const { parseCommand } = await import(join(ROOT, "node_modules", "yargs", "build", "lib", "parse-command.js"));
  const version: string = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")).version;
  const DEFAULT = /(^\*)|(^\$0)/;
  // A locale whose every string is its English key between U+E000 and
  // U+E001: help built in it shows where yargs translates.
  const EN: Record<string, Js> = JSON.parse(readFileSync(join(ROOT, "node_modules", "yargs", "locales", "en.json"), "utf8"));
  const MARKER = "zz-slack-hub-marker";
  const MARKERS: Record<string, Js> = {};
  for (const [k, v] of Object.entries(EN)) MARKERS[k] = typeof v === "string" ? `\uE000${k}\uE001` : { one: `\uE000${k}\uE001`, other: `\uE000${k}\uE001` };
  const problems = new Set<string>();

  /** The key yargs files a command's handler under (command.js addHandler). */
  const handlerKey = (cmd: string | string[]): string => {
    const parsed = (Array.isArray(cmd) ? cmd : [cmd]).map((c) => parseCommand(c).cmd as string);
    const plain = parsed.filter((c) => !DEFAULT.test(c));
    return plain.length === parsed.length ? parsed[0]! : (plain[0] ?? "$0");
  };

  class Stop extends Error {}
  const levels = new Map<string, Js>();

  type Probe = {
    fail?: { msg: string | null; err: string | null; help: string; mw: boolean };
    /** Set before the help is built: a crash there still has its message. */
    failed?: { msg: string | null; mw: boolean };
    run?: { level: string; argv: Js; mw: Js };
    /** yargs' own methods this generator calls past the recording guard. */
    reals?: Record<string, (...a: any[]) => any>;
  };

  /** A fresh yargs with main()'s chain on it; `probe` collects what happens. */
  const replay = (args: string[], probe: Probe): any => {
    const y = Yargs(args);
    let path: string[] = [];
    let mw: Js = null;
    const snapshot = (key: string, yy: any): void => {
      if (levels.has(key)) return;
      const o = yy.getOptions();
      const ci = yy.getInternalMethods().getCommandInstance();
      const v = yy.getInternalMethods().getValidationInstance();
      const options: Record<string, any> = {};
      for (const k of Object.keys(o)) if (k !== "__") options[k] = o[k];
      levels.set(key, {
        options: tag(options),
        handlers: Object.entries(ci.handlers).map(([k, h]: [string, any]) => ({
          key: k, original: h.original, demanded: h.demanded, optional: h.optional,
          deprecated: h.deprecated ?? false, middlewares: (h.middlewares ?? []).length,
          aliases: Object.keys(ci.aliasMap).filter((a) => ci.aliasMap[a] === k),
        })),
        defaultKey: ci.defaultCommand ? Object.keys(ci.handlers).find((k) => ci.handlers[k] === ci.defaultCommand)! : null,
        conflicting: tag(v.getConflicting()),
        implied: tag(v.getImplied()),
        strict: yy.getStrict(), strictCommands: yy.getStrictCommands(), strictOptions: yy.getStrictOptions(),
        parserConfiguration: tag(yy.getInternalMethods().getParserConfiguration()),
        usageConfiguration: tag(yy.getInternalMethods().getUsageConfiguration()),
      });
    };
    let top = true;
    // Calls from yargs itself (its locale guess, demandCommand's
    // `.global("_", false)`) are not ts/cli.ts's: only a caller outside
    // node_modules/yargs counts.
    const fromYargs = (): boolean => {
      const frames = (new Error().stack ?? "").split("\n").slice(3);
      return /[\\/]node_modules[\\/]yargs[\\/]/.test(frames[0] ?? "");
    };
    probe.reals = {};
    for (const name of UNSUPPORTED) {
      const real = y[name].bind(y);
      probe.reals[name] = real;
      y[name] = (...a: any[]) => {
        const allowed = name === "parserConfiguration" && Object.keys(a[0]).every((k) => k === "populate--");
        if (!top && !allowed && !fromYargs()) problems.add(`.${name}()`);
        return real(...a);
      };
    }
    const middleware = y.middleware.bind(y);
    y.middleware = (fn: any, before?: boolean, global?: boolean) => {
      if (!top && before) problems.add(".middleware(fn, true) in a command");
      return middleware(fn, before, global);
    };
    const command = y.command.bind(y);
    y.command = (cmd: any, desc: any, builder: any, _handler: any, ...rest: any[]) => {
      const myPath = [...path, handlerKey(cmd)];
      const key = myPath.join(" ");
      if (typeof builder !== "function") problems.add(`${key}: a builder that is not a function`);
      if (rest.some((r) => r !== undefined)) problems.add(`${key}: command middlewares or deprecation`);
      const b = (yy: any, helpOrVersion: boolean) => {
        const saved = path;
        path = myPath;
        // yargs also runs a default command's builder on its parent's level
        // to show the parent's --help; only a reset level is the command's.
        const fresh = Object.keys(yy.getInternalMethods().getCommandInstance().handlers).length === 0;
        try {
          const r = builder(yy, helpOrVersion);
          if (r && typeof r.then === "function") problems.add(`${key}: an async builder`);
          if (fresh) snapshot(key, r && typeof r.getInternalMethods === "function" ? r : yy);
          return r;
        } finally {
          path = saved;
        }
      };
      const h = (argv: Js) => {
        probe.run = { level: key, argv: tag(argv), mw };
      };
      return command(cmd, desc, b, h);
    };
    for (const { m, a } of calls) {
      if (m === "parseAsync") break;
      if (m === "fail") {
        y.fail((msg: string | null, err: Error | undefined, usage: any) => {
          probe.failed = { msg, mw: mw !== null };
          probe.fail = { msg, err: err ? err.message : null, help: err ? "" : usage.help(), mw: mw !== null };
          throw new Stop();
        });
      } else if (m === "middleware") {
        if (a[1] !== true || calls.filter((c) => c.m === "middleware").length !== 1) problems.add("a global middleware other than main()'s");
        // The global middleware, as an async no-op that lets everything through.
        middleware(async (argv: Js) => {
          mw ??= tag({ ...argv });
        }, true);
      } else if (UNSUPPORTED.includes(m)) {
        if (!(m === "help" && a.length === 0) && !(m === "version" && a.length === 1 && a[0] === version)) problems.add(`.${m}(${a.map((x) => JSON.stringify(x)).join(", ")})`);
        y[m](...a);
      } else {
        y[m](...a);
      }
    }
    top = false;
    snapshot("", y);
    return y;
  };

  type Outcome =
    | { kind: "help"; text: string }
    | { kind: "version" }
    | { kind: "fail"; msg: string | null; help: string | null; mw: boolean }
    | { kind: "run"; level: string; argv: Js; mw: Js }
    | { kind: "none"; mw: boolean }
    // yargs itself throws (a TypeError while it builds the help, for one):
    // what the runtime prints then cannot be reproduced; the binary hands back.
    | { kind: "crash"; msg?: string | null; mw?: boolean };
  /** yargs' outcome for a command line: in English, wrapped as on a pipe
   *  (80 columns), unless `locale` (y18n's locale file, or MARKER) or `wrap`
   *  (yargs' wrap width; null: not wrapped) says otherwise. */
  const outcome = async (args: string[], opts: { locale?: string; wrap?: number | null } = {}): Promise<Outcome> => {
    const probe: Probe = {};
    const y = replay(args, probe);
    if (opts.locale !== undefined) {
      probe.reals!.locale!(opts.locale);
      if (opts.locale === MARKER) probe.reals!.updateStrings!(MARKERS);
    }
    if (opts.wrap !== undefined) probe.reals!.wrap!(opts.wrap);
    let output = "";
    try {
      await y.parseAsync(args, (_err: unknown, _argv: unknown, out: string) => { output = out; });
    } catch (e) {
      if (!(e instanceof Stop)) return { kind: "crash", ...(probe.failed ?? {}) };
    }
    if (probe.fail) {
      if (probe.fail.err !== null) problems.add(`yargs failed with an error object: ${probe.fail.err}`);
      return { kind: "fail", msg: probe.fail.msg, help: probe.fail.help, mw: probe.fail.mw };
    }
    if (output === version) return { kind: "version" };
    if (output) return { kind: "help", text: output };
    if (probe.run) return { kind: "run", ...probe.run };
    return { kind: "none", mw: false };
  };

  // Every level, reached by walking the commands from the top.
  await outcome(["--zz-probe-unknown"]);
  const seen = new Set<string>();
  const visit = async (typed: string[], key: string): Promise<void> => {
    if (seen.has(key)) return;
    seen.add(key);
    for (const h of levels.get(key)!.handlers) {
      const childKey = key ? `${key} ${h.key}` : h.key;
      if (!levels.has(childKey)) await outcome([...typed, h.key, "--help"]);
      if (!levels.has(childKey)) await outcome([...typed, h.key]);
      if (!levels.has(childKey)) throw new Error(`level ${childKey} not reached`);
      await visit([...typed, h.key], childKey);
    }
  };
  await visit([], "");

  // Every path as it can be typed: each name and alias at each level.
  const typedPaths: { typed: string[]; key: string }[] = [];
  const walk = (typed: string[], key: string): void => {
    typedPaths.push({ typed, key });
    for (const h of levels.get(key)!.handlers) {
      const childKey = key ? `${key} ${h.key}` : h.key;
      for (const n of [h.key, ...h.aliases]) walk([...typed, n], childKey);
    }
  };
  walk([], "");

  // Every help page: its English text at 80 columns (what a usage error
  // prints too), and the layout yargs asks cliui for, recorded unwrapped (the
  // widths yargs gives its columns are then not yet cut to half the width)
  // in the marker locale.
  const layout = async (args: string[]): Promise<Js[]> => {
    uis.length = 0;
    recording = true;
    let o: Outcome;
    try {
      o = await outcome(args, { locale: MARKER, wrap: null });
    } finally {
      recording = false;
    }
    if (o.kind !== "help") throw new Error(`${args.join(" ")}: ${JSON.stringify(o)}`);
    const hit = uis.filter((u) => u.out !== undefined && u.out.replace(/\s*$/, "") === o.text);
    if (!hit.length) throw new Error(`${args.join(" ")}: the help printed is none of cliui's`);
    return hit.at(-1)!.rows;
  };
  type Page = { typed: string; hidden: boolean; args: string[]; text: string; rows: Js[] };
  const pages: Page[] = [];
  for (const { typed, key } of typedPaths) {
    const t = typed.join(" ");
    const h = await outcome([...typed, "--help"]);
    if (h.kind !== "help") throw new Error(`${t} --help: ${JSON.stringify(h)}`);
    pages.push({ typed: t, hidden: false, args: [...typed, "--help"], text: h.text, rows: await layout([...typed, "--help"]) });
    // A usage error in this command (or in its `$0` default command) prints
    // the same help: yargs.rs keeps one page per path.
    const f = await outcome([...typed, "--zz-probe-unknown"]);
    if (f.kind !== "fail" || f.help !== h.text) problems.add(`\`slack ${t}\`: a usage error prints other help than --help`);
    // Hidden options, shown: yargs' --show-hidden at the top, and below it
    // `--undefined` (yargs loses the option's name there).
    if (levels.get(key)!.options.hiddenOptions.length) {
      const args = [...typed, "--help", key === "" ? "--show-hidden" : "--undefined"];
      const v = await outcome(args);
      if (v.kind !== "help" || v.text === h.text) throw new Error(`${args.join(" ")}: ${JSON.stringify(v)}`);
      pages.push({ typed: t, hidden: true, args, text: v.text, rows: await layout(args) });
    }
  }

  // yargs' help, in other languages and at other widths: yargs.rs's tests lay
  // each page out again and compare (by its sha256).
  const sha = (t: string): string => createHash("sha256").update(t).digest("hex").slice(0, 16);
  const helpCorpus: Js[] = [];
  const SAMPLE = new Set(["", "search", "thread", "auth", "todo ls", "channel", "ask", "alias import"]);
  const LOCALE_SET = [...readdirSync(join(ROOT, "node_modules", "yargs", "locales")).filter((f) => f.endsWith(".json")).map((f) => f.slice(0, -5)).sort(), "xx_YY"];
  const combos: [string, number | null][] = [];
  for (const w of [80, 64, 40, 20, null]) combos.push(["en_US", w]);
  for (const w of [80, 52]) combos.push(["ja", w]);
  for (const l of LOCALE_SET) for (const w of [80, 50]) combos.push([l, w]);
  for (const [locale, wrap] of combos) {
    const all = locale === "en_US" || (locale === "ja" && wrap !== 50);
    for (const p of pages) {
      if (!all && !SAMPLE.has(p.typed)) continue;
      const o = await outcome(p.args, { locale, wrap });
      if (o.kind !== "help") throw new Error(`${p.args.join(" ")} in ${locale}: ${JSON.stringify(o)}`);
      helpCorpus.push({ path: p.typed, hidden: p.hidden, locale, wrap, sha: sha(o.text) });
    }
  }

  const locales = readdirSync(join(ROOT, "node_modules", "yargs", "locales")).filter((f) => f.endsWith(".json")).map((f) => f.slice(0, -5)).sort();

  const corpus: { args: string[]; locale?: string; outcome: Outcome }[] = [];
  for (const args of corpusArgs(levels, typedPaths)) corpus.push({ args, outcome: await outcome(args) });
  // yargs' messages in other languages (y18n's __ and __n).
  const LOCALE_ARGS = [
    ["search"], ["thread", "a"], ["search", "q", "--bogus"], ["search", "q", "--bogus", "--zz"], ["alias", "import", "x"], ["stream"],
    ["read", "#general", "--format", "xml"], ["read", "#general", "--format", "xml", "--format", "a b"], ["todos", "edit", "x", "--todo", "--saved"],
    ["channel"], ["channel", "ls", "a", "b"], ["search", "--to-string"], ["sent", "--", " "],
  ];
  for (const locale of ["ja", "de", "zh_CN", "pt_BR", "pirate", "ru", "he", "uk_UA", "xx_YY", "en"]) {
    for (const args of LOCALE_ARGS) corpus.push({ args, locale, outcome: await outcome(args, { locale }) } as Js);
  }

  const levelList = [...levels.entries()].map(([key, l]) => ({ key, ...l }));
  const strings: Record<string, Js> = {};
  for (const l of locales) strings[l] = JSON.parse(readFileSync(join(ROOT, "node_modules", "yargs", "locales", `${l}.json`), "utf8"));
  const pageList = pages.map(({ typed, hidden, text, rows }) => ({ typed, hidden, text, rows }));
  writeFileSync(process.env.CLI_TABLE_OUT!, JSON.stringify({ version, locales, strings, en: EN, levels: levelList, pages: pageList, helpCorpus, corpus, problems: [...problems] }));
  process.exit(0);
}

// ───────────────────────────── the corpus ─────────────────────────────

/** Command lines whose outcome yargs.rs's tests compare with yargs'. */
function corpusArgs(levels: Map<string, Js>, typedPaths: { typed: string[]; key: string }[]): string[][] {
  const out: string[][] = [];
  const add = (...a: string[]) => out.push(a);
  // How yargs-parser reads options, values and positionals.
  const shapes: string[][] = [
    [], ["--help"], ["-h"], ["help"], ["--version"], ["--help=false"], ["--help", "false"], ["-h", "true"], ["--no-help"],
    ["--version", "--help"], ["--help", "--version"], ["bogus"], ["bogus", "--help"], ["bogus", "--version"], ["--bogus"],
    ["help", "search"], ["search", "help"], ["search", "x", "help"], ["search", "--", "help"], ["search", "help", "--json"],
    ["-w", "acme", "search", "q"], ["--workspace=acme", "search", "q"], ["search", "q", "-w"], ["search", "q", "-w", ""],
    ["search", "q", "-w", "a", "-w", "b"], ["search", "q", "--as-user"], ["search", "q", "--asUser"], ["search", "q", "--as-user=false"],
    ["search", "q", "--no-as-user"], ["search", "q", "--as-user", "false"], ["search", "q", "--as-user", "true"], ["search", "q", "--as-user", "x"],
    ["search"], ["search", ""], ["search", "a", "b"], ["search", "--", "q"], ["search", "q", "--", "x", "5"], ["search", "-5"], ["search", "-x"],
    ["search", "--", "-x"], ["search", "---"], ["search", "-"], ["search", "--"], ["search", "q", "--json"], ["search", "q", "--json", "--json"],
    ["search", "q", "--no-json"], ["search", "q", "--json=false"], ["search", "q", "--json", "false"], ["search", "q", "--json=1"],
    ["search", "q", "-n10"], ["search", "q", "-n=10"], ["search", "q", "-n", "10"], ["search", "q", "--count", "010"], ["search", "q", "--count", "1.5"],
    ["search", "q", "--count", "-1"], ["search", "q", "--count", "abc"], ["search", "q", "--count"], ["search", "q", "--count", "5", "--count", "7"],
    ["search", "q", "--count", "1", "--count", "1"], ["search", "q", "--count", "0x10"], ["search", "q", "--count", "1e3"], ["search", "q", "--count", ""],
    ["search", "q", "--count=", "x"], ["search", "q", "--count", "Infinity"], ["search", "q", "--count", "1e999"], ["search", "q", "--count", " 7 "],
    ["search", "q", "--count", "-0"], ["search", "q", "-n", "-0"], ["search", "q", "-nj"], ["search", "q", "-jn"], ["search", "q", "-n5j"],
    ["search", "123"], ["search", "0x10"], ["search", "1e3"], ["search", "9007199254740993"], ["search", "1700000000.000100"],
    ["search", "q", "--bogus"], ["search", "q", "--foo-bar"], ["search", "q", "--fooBar", "1"], ["search", "q", "--a.b", "1"], ["search", "q", "--a.b.c=2"],
    ["search", "q", "-a.b", "1"], ["search", "q", "-a.b=1"], ["search", "q", "--5", "x"], ["search", "q", "--", "--json"], ["search", "q", "-x5"],
    ["search", "q", "-abc"], ["search", "q", "-a-"], ["search", "q", "-a/b"], ["search", "q", "-ab=c"], ["search", "q", "-w-"], ["search", "q", "-w", "--"],
    ["search", "q", "-w", "-"], ["search", "q", "-w", "---"], ["search", "q", "--workspace", "--"], ["search", "q", "--workspace", "-"],
    ["search", "q", "--workspace", "-5"], ["search", "q", "-w", "-5"], ["search", "q", "--workspace='x'"], ["search", "q", "--workspace=\"x\""],
    ["search", "q", "-w=\"x\""], ["search", "q", "--workspace='"], ["search", "q", "----"], ["search", "q", "---="], ["search", "q", "---x"],
    ["search", "q", "--=x"], ["search", "q", "--=a=b"], ["search", "q", "--x=a=b"], ["search", "q", "--no-"], ["search", "q", "--no-x=1"],
    ["search", "q", "--no-workspace"], ["search", "q", "--no-count"], ["search", "q", "-"], ["search", "q", "--__proto__", "x"],
    ["search", "q", "--constructor", "x"], ["search", "q", "--toString"], ["search", "q", "--to-string"], ["search", "q", "--x", "1", "--x", "1"],
    ["search", "q", "--x", "a", "--x", "1"], ["search", "q", "--x", "a", "--x", "b", "--x", "c"], ["search", "q", "--x", "--y"], ["search", "q", "--x", "-1"],
    ["search", "q", "--x", "true"], ["search", "q", "--x", "false"], ["search", "q", "--x=true"], ["search", "q", "-x", "true"], ["search", "q", "--x\ny=1"],
    ["search", "q", "--a\nb"], ["search", "q", "-\n"], ["search", "q", "--é-ü", "1"], ["search", "q", "-é"], ["search", "q", "--ß-x"], ["search", "q", "--x-Σ"],
    ["search", "q", "--\u2028"], ["search", "q", "-a.\nb", "1"], ["search", "q", "--.x", "1"], ["search", "q", "-.x"], ["search", "q", "-.5"], ["search", "q", "-1"],
    ["search", "q", "--0", "x"], ["search", "q", "--1", "a", "--b", "c", "--0", "d"], ["search", "q", "--a.0", "x"], ["search", "q", "--a", "1", "--a.b", "2"],
    ["search", "q", "--a.b", "1", "--a", "2"], ["search", "q", "--a-b.c-d", "1"], ["search", "q", "-n.x", "1"], ["search", "q", "--count.x", "1"],
    ["search", "q", "--json.x", "1"], ["search", "q", "--a.b", "1", "--a.b", "2"], ["search", "q", "--a.b.c", "1", "--a.b", "2"],
    ["news"], ["news", "-l5"], ["news", "--limit"], ["news", "--limit", "abc"], ["news", "-l", "1", "--limit", "2"], ["news", "x"], ["news", "--json"],
    ["news", "-l", "20"], ["news", "--limit=0"], ["news", "-w", "x", "-l", "3"],
    ["thread"], ["thread", "C00000001"], ["thread", "C00000001", "1700000000.000100"], ["thread", "C00000001", "1700000000.000100", "x"],
    ["thread", "C00000001", "1700000000.000100", "--format", "tsv"], ["thread", "C00000001", "1700000000.000100", "--format", "bad"],
    ["thread", "C00000001", "1700000000.000100", "--format"], ["thread", "C00000001", "1700000000.000100", "--json", "--since", "1"],
    ["thread", "--target", "a", "--ts", "b"], ["thread", "a", "b", "--target", "c"], ["thread", "1", "2"], ["thread", "a", "b", "-n", "5"],
    ["thread", "#general", "1700000000.000100", "-n", "50"], ["thread", "C00000001", "1700000000.000100", "--format", "text", "--format", "tsv"],
    ["read"], ["msgs", "#general"], ["read", "#general", "--format", "jsonl"], ["read", "#general", "--format", "xml"], ["read", "-n"],
    ["channel"], ["channels"], ["ch"], ["ch", "ls"], ["ch", "list", "--format", "bad"], ["channel", "bogus"], ["channel", "ls", "extra"],
    ["channel", "invite", "#c"], ["channel", "invite", "#c", "a", "b", "c"], ["channel", "create", "x", "--invite", "a", "b"],
    ["channel", "create", "x", "--invite", "a", "--invite", "b"], ["channel", "create", "x", "--invite"], ["channel", "create", "x", "--invite=a", "b"],
    ["channel", "create", "x", "--invite=", "b"], ["channel", "invite", "#c", "a", "--users", "b"], ["channel", "rename", "a", "b"],
    ["channel", "rename", "a", "b", "--new-name", "c"], ["channel", "mv", "a", "--newName", "c"],
    ["user"], ["usr", "ls"], ["send", "#c"], ["send", "#c", "hi"], ["send", "#c", "hi", "there"], ["send", "#c", "-"], ["send", "#c", "5"],
    ["ask", "#c", "q?", "a", "b"], ["ask", "--void", "x", "y"], ["poll"], ["vote", "#c", "q", "1", "2"], ["done"], ["done", "a", "b"], ["done", "1", "2"],
    ["upload", "#c"], ["upload", "#c", "a", "b"], ["lists"], ["lists", "x"], ["lists", "x", "y"], ["lists", "--help"], ["lists", "x", "--help"],
    ["lists", "create"], ["lists", "$0", "x"], ["todos"], ["todos", "--help"], ["todos", "ls"], ["todos", "list", "--zz"], ["todos", "--zz"],
    ["todos", "edit", "x", "--todo", "--saved"], ["todos", "edit", "x", "--todo", "a", "--saved", "b"], ["drafts"], ["drafts", "new", "#c", "a", "b"],
    ["auth"], ["auth", "--help"], ["auth", "bogus"], ["auth", "login"], ["auth", "login", "--help"], ["auth", "login", "x"], ["auth", "ls"],
    ["auth", "list"], ["auth", "status"], ["auth", "list", "x"],
    ["login"], ["login", "--help"], ["sent"], ["sent", "--bogus"], ["sent", "a", "b"], ["relay"], ["relay", "init"], ["relay", "bogus"],
    ["agent"], ["agent", "run"], ["agent", "run", "x", "--", "sleep", "5"], ["agent", "run", "x", "--", "--help"], ["agent", "status", "x", "bad"],
    ["agent", "status", "x", "active"], ["alias", "import", "x"], ["alias", "import", "x", "--channel", "c"], ["stream"], ["stream", "-e", "x"],
    ["todo"], ["todo", "ls", "--state", "bad"], ["todo", "ls", "--shared"], ["todo", "ls", "--help", "--show-hidden"], ["mytodo", "ls", "--no-cache"],
    ["todo", "ls", "--show-hidden", "--zz"], ["todo", "ls", "--help", "--undefined"], ["todo", "ls", "--undefined", "--zz"], ["pinlog"], ["pinlog", "pin", "x"], ["tick", "x", "3"], ["tick", "x", "3", "4"], ["edit", "x", "y"],
    ["edit", "x", "--new-text", "y"], ["edit", "x", "y", "--new-text", "z"],
    ["--", "search", "q"], ["-w", "--", "search"], ["--workspace", "x", "--", "y"], ["--as-user", "--", "x"], ["--as-user", "search", "q"],
    ["search", "q", "--help", "--to-string"], ["search", "--to-string"], ["sent", "--value-of"],
  ];
  for (const s of shapes) add(...s);
  // Every path: bare, -h, help, an unknown option, extra positionals.
  for (const { typed } of typedPaths) {
    add(...typed, "-h");
    add(...typed, "help");
  }
  for (const [key] of levels) {
    const typed = key ? key.split(" ") : [];
    if (typed.at(-1) === "$0") continue;
    add(...typed);
    add(...typed, "--zz-unknown");
    add(...typed, "a", "b", "c", "d");
  }
  // Every option, once per kind, given a few ways, the positionals filled.
  const tried = new Set<string>();
  for (const [key, level] of levels) {
    const typed = key ? key.split(" ") : [];
    if (typed.at(-1) === "$0") continue;
    const parent = levels.get(typed.slice(0, -1).join(" "));
    const h = parent?.handlers.find((x: Js) => x.key === typed.at(-1));
    const pos = h ? h.demanded.map(() => "x") : [];
    const o = level.options;
    for (const k of Object.keys(o.key)) {
      if (["help", "version"].includes(k)) continue;
      const kind = JSON.stringify([k, ...["boolean", "string", "number", "array"].map((t) => o[t].includes(k)), o.default[k], o.choices[k], o.alias[k]]);
      if (tried.has(kind)) continue;
      tried.add(kind);
      const flag = k.length === 1 ? `-${k}` : `--${k}`;
      add(...typed, ...pos, flag);
      add(...typed, ...pos, flag, "v", "w");
      add(...typed, ...pos, `${flag}=1`);
      if (o.boolean.includes(k)) add(...typed, ...pos, `--no-${k}`);
      if (o.choices[k]) add(...typed, ...pos, flag, String(o.choices[k][0]));
    }
  }
  return out;
}

// ───────────────────────────── parent: render ─────────────────────────────

function runChild(): Js {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "slack-cli-table-")));
  try {
    mkdirSync(join(home, "work"));
    const out = join(home, "table.json");
    const env: Record<string, string> = { PATH: process.env.PATH ?? "", HOME: home, USERPROFILE: home, TZ: "UTC", CLI_TABLE_CHILD: "1", CLI_TABLE_OUT: out };
    for (const k of ["SYSTEMROOT", "BUN_RUNTIME_TRANSPILER_CACHE_PATH", "BUN_INSTALL"]) if (process.env[k]) env[k] = process.env[k]!;
    const r = spawnSync(process.execPath, [fileURLToPath(import.meta.url)], { cwd: join(home, "work"), env, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
    if (r.status !== 0 || !existsSync(out)) throw new Error(`the generator's child failed (${r.status}):\n${r.stdout}\n${r.stderr}`);
    return JSON.parse(readFileSync(out, "utf8"));
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
}

/** A Rust string literal: raw when that reads better. */
function lit(s: string): string {
  if (/[\n"\\]/.test(s) && !/[\u0000-\u0008\u000b-\u001f\u007f\r\uE000\uE001]/.test(s)) {
    let hashes = "#";
    while (s.includes(`"${hashes}`)) hashes += "#";
    return `r${hashes}"${s}"${hashes}`;
  }
  let o = '"';
  for (const ch of s) {
    const c = ch.codePointAt(0)!;
    if (ch === '"') o += '\\"';
    else if (ch === "\\") o += "\\\\";
    else if (ch === "\n") o += "\\n";
    else if (ch === "\r") o += "\\r";
    else if (ch === "\t") o += "\\t";
    else if (c < 0x20 || c === 0x7f || c === 0xe000 || c === 0xe001) o += `\\u{${c.toString(16)}}`;
    else o += ch;
  }
  return `${o}"`;
}
const strs = (a: string[]): string => `&[${a.map(lit).join(", ")}]`;
const num = (n: number): string => (Number.isInteger(n) ? `${n}.0` : String(n));

function render(data: Js): { table: string; corpus: string; helpCorpus: string } {
  const problems: string[] = [...data.problems];
  const isTag = (v: Js, t: string) => v && typeof v === "object" && !Array.isArray(v) && v.$ === t;
  const levels: Js[] = data.levels;
  levels.sort((a, b) => (a.key === "" ? -1 : b.key === "" ? 1 : a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  const index = new Map(levels.map((l, i) => [l.key, i]));
  const rs: string[] = [];
  for (const l of levels) {
    const o = l.options;
    const where = `level "${l.key}"`;
    for (const k of ["count", "normalize", "skipValidation", "configObjects"]) if (o[k].length) problems.push(`${where}: ${k} ${JSON.stringify(o[k])}`);
    for (const k of ["narg", "config", "deprecatedOptions", "defaultDescription", "implied"]) if (Object.keys(k === "implied" ? l.implied : o[k]).length) problems.push(`${where}: ${k}`);
    if (!isTag(o.envPrefix, "undefined")) problems.push(`${where}: envPrefix`);
    if (o.local.some((k: string) => k !== "_")) problems.push(`${where}: local options ${o.local}`);
    if (!l.strict || l.strictCommands || l.strictOptions) problems.push(`${where}: not plain .strict()`);
    if (Object.keys(l.parserConfiguration).some((k) => k !== "populate--")) problems.push(`${where}: parserConfiguration ${JSON.stringify(l.parserConfiguration)}`);
    if (Object.keys(l.usageConfiguration).length) problems.push(`${where}: usageConfiguration`);
    for (const h of l.handlers) if (h.deprecated || h.middlewares) problems.push(`${where}: command ${h.key} has middlewares or is deprecated`);
    const defaults = Object.entries(o.default).map(([k, v]: [string, Js]) => {
      if (typeof v === "boolean") return `(${lit(k)}, Lit::Bool(${v}))`;
      if (typeof v === "number") return `(${lit(k)}, Lit::Num(${num(v)}))`;
      if (typeof v === "string") return `(${lit(k)}, Lit::Str(${lit(v)}))`;
      if (Array.isArray(v) && v.length === 0) return `(${lit(k)}, Lit::EmptyArray)`;
      problems.push(`${where}: default ${k} = ${JSON.stringify(v)}`);
      return "";
    });
    const choices = Object.entries(o.choices).map(([k, v]: [string, Js]) => {
      if (!v.every((c: Js) => typeof c === "string")) problems.push(`${where}: choices of ${k} that are not strings`);
      return `(${lit(k)}, ${strs(v)})`;
    });
    const demanded = Object.entries(o.demandedOptions).map(([k, v]: [string, Js]) => {
      if (isTag(v, "undefined")) return `(${lit(k)}, None)`;
      if (typeof v === "string") return `(${lit(k)}, Some(${lit(v)}))`;
      problems.push(`${where}: demandOption message of ${k}`);
      return "";
    });
    let demand = "None";
    const dc = o.demandedCommands;
    for (const k of Object.keys(dc)) if (k !== "_") problems.push(`${where}: demandedCommands.${k}`);
    if (dc._) {
      const msg = (m: Js) => (isTag(m, "undefined") ? "None" : m === null ? 'Some("")' : typeof m === "string" ? `Some(${lit(m)})` : (problems.push(`${where}: demandCommand message`), "None"));
      const bound = (n: Js) => (isTag(n, "Infinity") ? "f64::INFINITY" : typeof n === "number" ? num(n) : (problems.push(`${where}: demandCommand bound`), "0.0"));
      demand = `Some(DemandCommand { min: ${bound(dc._.min)}, max: ${bound(dc._.max)}, min_msg: ${msg(dc._.minMsg)}, max_msg: ${msg(dc._.maxMsg)} })`;
    }
    const conflicts = Object.entries(l.conflicting).map(([k, v]: [string, Js]) => {
      if (!Array.isArray(v) || !v.every((x) => typeof x === "string")) problems.push(`${where}: conflicts of ${k}`);
      return `(${lit(k)}, ${strs(v)})`;
    });
    const pos = (list: Js[]) => `&[${list.map((p) => `Positional { names: ${strs(p.cmd)}, variadic: ${p.variadic} }`).join(", ")}]`;
    const commands = l.handlers.map((h: Js) => {
      const child = l.key ? `${l.key} ${h.key}` : h.key;
      return `Command { key: ${lit(h.key)}, aliases: ${strs(h.aliases)}, level: ${index.get(child)}, demanded: ${pos(h.demanded)}, optional: ${pos(h.optional)} }`;
    });
    const def = l.defaultKey === null ? "None" : `Some(${l.handlers.findIndex((h: Js) => h.key === l.defaultKey)})`;
    rs.push([
      `    // ${l.key === "" ? "slack" : `slack ${l.key}`}`,
      `    Level {`,
      `        key: ${lit(l.key)},`,
      `        keys: ${strs(Object.keys(o.key))},`,
      `        alias: &[${Object.entries(o.alias).map(([k, v]: [string, Js]) => `(${lit(k)}, ${strs(v)})`).join(", ")}],`,
      `        array: ${strs(o.array)},`,
      `        boolean: ${strs(o.boolean)},`,
      `        string: ${strs(o.string)},`,
      `        number: ${strs(o.number)},`,
      `        defaults: &[${defaults.join(", ")}],`,
      `        choices: &[${choices.join(", ")}],`,
      `        demanded: &[${demanded.join(", ")}],`,
      `        hidden: ${strs(o.hiddenOptions)},`,
      `        commands: &[${commands.map((c: string) => `\n            ${c},`).join("")}${commands.length ? "\n        " : ""}],`,
      `        default_command: ${def},`,
      `        demand_command: ${demand},`,
      `        conflicts: &[${conflicts.join(", ")}],`,
      `        populate_double_dash: ${l.parserConfiguration["populate--"] === true},`,
      `    },`,
    ].join("\n"));
  }
  if (problems.length) throw new Error(`ts/cli.ts uses yargs in ways rs/src/yargs.rs does not implement; extend it first:\n  ${problems.join("\n  ")}`);

  // The help pages: the rows yargs gives cliui, each kept once (`ROWS`), and
  // each page as a list of them (`PAGES`).
  const enKeys = new Set(Object.keys(data.en));
  const checkText = (t: string, where: string): void => {
    if (/[\u001b\u009b]/.test(t)) problems.push(`${where}: an escape sequence (cliui would measure it as strip-ansi does)`);
    for (const m of t.matchAll(/([^]*)/g)) {
      if (!enKeys.has(m[1]!) || m[1]!.includes("%")) problems.push(`${where}: yargs translates ${JSON.stringify(m[1])} here`);
    }
    if (/[]/.test(t.replace(/[^]*/g, ""))) problems.push(`${where}: U+E000 or U+E001 in the text`);
  };
  const colRs = (a: Js, where: string): string => {
    if (typeof a === "string") {
      checkText(a, where);
      return `Arg::Str(${lit(a)})`;
    }
    for (const k of Object.keys(a)) if (!["text", "padding", "width", "align"].includes(k)) problems.push(`${where}: a column with ${k}`);
    if (typeof a.text !== "string") problems.push(`${where}: a column's text that is not a string`);
    checkText(a.text ?? "", where);
    if (a.align !== undefined && a.align !== "right") problems.push(`${where}: align ${a.align}`);
    if (a.width !== undefined && !(Number.isInteger(a.width) && a.width > 0)) problems.push(`${where}: width ${a.width}`);
    const pad = a.padding === undefined ? "None" : `Some([${a.padding.join(", ")}])`;
    if (a.padding !== undefined && !(a.padding.length === 4 && a.padding.every((n: Js) => Number.isInteger(n) && n >= 0))) problems.push(`${where}: padding ${a.padding}`);
    return `Arg::Col(Col { text: ${lit(a.text ?? "")}, padding: ${pad}, width: ${a.width === undefined ? "None" : `Some(${a.width})`}, right: ${a.align === "right"} })`;
  };
  const rowsRs: string[] = [];
  const rowIndex = new Map<string, number>();
  const pageList: string[] = [];
  const pageIndex = new Map<string, number>();
  const textPage = new Map<string, number>();
  const plain: [string, number][] = [];
  const hidden: [string, number][] = [];
  for (const p of data.pages) {
    const ids = p.rows.map((r: Js) => {
      const rsText = `Row { span: ${r.span}, args: &[${r.args.map((a: Js) => colRs(a, `slack ${p.typed} --help`)).join(", ")}] }`;
      if (!rowIndex.has(rsText)) {
        rowIndex.set(rsText, rowsRs.length);
        rowsRs.push(rsText);
      }
      return rowIndex.get(rsText)!;
    });
    const k = ids.join(",");
    if (!pageIndex.has(k)) {
      pageIndex.set(k, pageList.length);
      pageList.push(`&[${k}]`);
    }
    const n = pageIndex.get(k)!;
    if (textPage.has(p.text) && textPage.get(p.text) !== n) problems.push(`slack ${p.typed} --help: one text, two layouts`);
    textPage.set(p.text, n);
    (p.hidden ? hidden : plain).push([p.typed, n]);
  }
  const sortRows = (l: [string, number][]) => l.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0)).map(([t, n]) => `    (${lit(t)}, ${n}),`);

  // y18n's strings, per locale file.
  const localeRs = (data.locales as string[]).map((l) => {
    const entries = Object.entries(data.strings[l] as Record<string, Js>).map(([k, v]) => {
      if (typeof v === "string") return `(${lit(k)}, Tr::S(${lit(v)}))`;
      if (v && typeof v.one === "string" && typeof v.other === "string") return `(${lit(k)}, Tr::N(${lit(v.one)}, ${lit(v.other)}))`;
      problems.push(`locale ${l}: ${JSON.stringify(k)} is neither a string nor {one, other}`);
      return "";
    });
    return `    Locale { name: ${lit(l)}, strings: &[\n${entries.map((e) => `        ${e},`).join("\n")}\n    ] },`;
  });
  // string-width, as cliui measures: get-east-asian-width's wide and
  // fullwidth code points, Default_Ignorable_Code_Point as this runtime
  // reads it, and emoji-regex's pattern.
  const eaw = readFileSync(join(ROOT, "node_modules", "get-east-asian-width", "lookup-data.js"), "utf8");
  const eawRanges = (name: string): number[] => JSON.parse(eaw.match(new RegExp(`export const ${name} = (\\[[^\\]]*\\]);`))![1]!);
  const pairs = (flat: number[]): [number, number][] => Array.from({ length: flat.length / 2 }, (_, i) => [flat[2 * i]!, flat[2 * i + 1]!] as [number, number]);
  const wide = [...pairs(eawRanges("fullwidthRanges")), ...pairs(eawRanges("wideRanges"))].sort((a, b) => a[0] - b[0]);
  const ignorable: [number, number][] = [];
  for (let c = 0; c <= 0x10ffff; c++) {
    if (c >= 0xd800 && c <= 0xdfff) continue;
    if (!/^\p{Default_Ignorable_Code_Point}$/u.test(String.fromCodePoint(c))) continue;
    const last = ignorable.at(-1);
    if (last && last[1] === c - 1) last[1] = c;
    else ignorable.push([c, c]);
  }
  const emoji = readFileSync(join(ROOT, "node_modules", "emoji-regex", "index.mjs"), "utf8").match(/return \/(.*)\/g;/s)?.[1];
  if (!emoji) problems.push("emoji-regex: no pattern found");
  const ranges = (l: [number, number][]): string => l.map(([a, b]) => `(0x${a.toString(16)}, 0x${b.toString(16)})`).join(", ");

  if (problems.length) throw new Error(`ts/cli.ts uses yargs in ways rs/src/yargs.rs does not implement; extend it first:\n  ${problems.join("\n  ")}`);

  const table = [
    "// @generated by scripts/cli-table.ts from ts/cli.ts and the yargs it runs on. Do not edit.",
    "// Regenerate with `bun scripts/cli-table.ts`; tests/parity/cli.test.ts fails while it is stale.",
    "//",
    "// The command levels of `slack` as yargs holds them once each command's",
    "// builder has run (rs/src/yargs.rs reads them); the --help of every command",
    "// path as typed, as the rows yargs gives cliui (yargs.rs lays them out at",
    "// the terminal's width, U+E000…U+E001 marking what y18n translates); and",
    "// y18n's strings for every locale yargs ships.",
    "",
    "use crate::yargs::{Arg, Col, Command, DemandCommand, Level, Lit, Locale, Positional, Row, Tr};",
    "",
    "/// The locale files yargs ships (node_modules/yargs/locales), sorted.",
    "pub static LOCALES: &[Locale] = &[",
    ...localeRs,
    "];",
    "",
    "/// Every command level; the first is `slack` itself.",
    "pub static LEVELS: &[Level] = &[",
    rs.join("\n"),
    "];",
    "",
    "/// Each command path as typed, sorted, and its page in [`PAGES`].",
    "pub const HELP: &[(&str, u16)] = &[",
    ...sortRows(plain),
    "];",
    "",
    "/// The paths whose page differs with the hidden options shown, and that page.",
    "pub const HELP_HIDDEN: &[(&str, u16)] = &[",
    ...sortRows(hidden),
    "];",
    "",
    "/// Each page: its rows in [`ROWS`].",
    "pub static PAGES: &[&[u16]] = &[",
    ...pageList.map((p, i) => `    // ${i}\n    ${p},`),
    "];",
    "",
    "pub static ROWS: &[Row] = &[",
    ...rowsRs.map((r, i) => `    // ${i}\n    ${r},`),
    "];",
    "",
    "/// get-east-asian-width's fullwidth and wide code points.",
    `pub static WIDE: &[(u32, u32)] = &[${ranges(wide)}];`,
    "",
    "/// Default_Ignorable_Code_Point.",
    `pub static DEFAULT_IGNORABLE: &[(u32, u32)] = &[${ranges(ignorable)}];`,
    "",
    "/// emoji-regex's pattern (no flags: it runs over UTF-16 code units).",
    `pub const EMOJI_REGEX: &str = ${lit(emoji ?? "")};`,
    "",
  ].join("\n");

  const known = (t: string | null): number | null => (t === null ? null : textPage.get(t) ?? null);
  const corpus = data.corpus.map((c: Js) => {
    const o = c.outcome;
    const out: Js = { args: c.args };
    if (c.locale !== undefined) out.locale = c.locale;
    out.kind = o.kind;
    if (o.kind === "help") out.help = known(o.text);
    if (o.kind === "fail") Object.assign(out, { msg: o.msg, help: c.locale === undefined ? known(o.help) : null, mw: o.mw });
    if (o.kind === "run") Object.assign(out, { level: o.level, argv: o.argv, mw: o.mw });
    if (o.kind === "none") out.mw = o.mw;
    if (o.kind === "crash" && "msg" in o) Object.assign(out, { msg: o.msg, mw: o.mw });
    if ((o.kind === "help" || (o.kind === "fail" && c.locale === undefined)) && out.help === null) throw new Error(`slack ${c.args.join(" ")}: help that is no page`);
    return JSON.stringify(out);
  });
  const helpCorpus = data.helpCorpus.map((h: Js) => JSON.stringify(h));
  return { table, corpus: `[\n${corpus.join(",\n")}\n]\n`, helpCorpus: `[\n${helpCorpus.join(",\n")}\n]\n` };
}

export function generate(): { table: string; corpus: string; helpCorpus: string } {
  return render(runChild());
}

if (process.env.CLI_TABLE_CHILD === "1") {
  await child();
} else if (import.meta.main) {
  const { table, corpus, helpCorpus } = generate();
  const lf = (s: string) => s.replace(/\r\n/g, "\n");
  if (process.argv.includes("--check")) {
    const stale = [[TABLE_RS, table], [CORPUS_JSON, corpus], [HELP_CORPUS_JSON, helpCorpus]].filter(([f, want]) => !existsSync(f!) || lf(readFileSync(f!, "utf8")) !== want).map(([f]) => f);
    if (stale.length) {
      console.error(`stale, regenerate with \`bun scripts/cli-table.ts\`: ${stale.join(", ")}`);
      process.exit(1);
    }
  } else {
    writeFileSync(TABLE_RS, table);
    writeFileSync(CORPUS_JSON, corpus);
    writeFileSync(HELP_CORPUS_JSON, helpCorpus);
  }
}

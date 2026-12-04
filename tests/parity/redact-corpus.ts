// ts/redact.ts run by bun over a corpus: what rs/src/redact.rs must find in
// each text (every hit, its rule and its UTF-16 span) and what redact()
// makes of it. The records are in redact.json, which `cargo test` compares
// the Rust against; tests/parity/outbox-sent.test.ts checks that bun still
// gives them (PARITY_REDACT=1 rewrites the file).
//
// redact.json also holds the SHA-256 of the rules themselves as bun builds
// them (rulesJson below: each RegExp's source and flags, keywords, entropy,
// group, allowlists, stopwords), which rs/src/gitleaks.rs's test computes
// from the rules it builds out of the same TOML. Only the digest: the rules
// spell gitleaks' token prefixes, which the repository keeps to ts/vendor/.
//
// The texts are built here, from a seeded generator: for every rule, strings
// drawn from its own regex (so that most rules fire), in prose, quotes, other
// scripts and after astral characters (so spans are counted in UTF-16 code
// units), plus near-misses of each (a character changed, the tail cut), and
// hand-written cases for the allowlists, stopwords, entropy, the edge trim,
// overlapping hits and known values. No text is a real secret, but many are
// token-shaped, which is why redact.json holds every text as the hex of its
// UTF-8: none of them sits in the repository in the clear (and lower-case hex
// never reads as a Slack ID to .githooks/pre-commit, as base64 can).
import { createHash } from "node:crypto";
import { findSecrets, redact, secretRules, type SecretRule } from "../../ts/redact.ts";

let seed = 0x5eed;
const rand = (): number => {
  seed |= 0; seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const pick = <T>(a: readonly T[]): T => a[Math.floor(rand() * a.length)]!;
const int = (lo: number, hi: number): number => lo + Math.floor(rand() * (hi - lo + 1));

// ─────────────────────────────── strings from a regex ───────────────────────────────

/** What a character drawn for a class or `.` is picked from: printable
 *  ASCII, then a few others (Latin-1, the letters whose case folding is
 *  special, CJK, spaces JavaScript's \s knows). */
const ALPHABET = [
  ...Array.from({ length: 95 }, (_, i) => String.fromCharCode(32 + i)),
  ..."\t\néüßſİıΣσςK  　﻿あア漢字",
];
const ALNUM = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

type Node =
  | { k: "seq"; items: Node[] }
  | { k: "alt"; alts: Node[] }
  | { k: "set"; test: (c: string) => boolean }
  | { k: "lit"; c: string; i: boolean }
  | { k: "rep"; n: Node; min: number; max: number }
  | { k: "none" };

const isSpace = (c: string): boolean => /\s/.test(c);
const isWord = (c: string): boolean => /\w/.test(c);
const isDigit = (c: string): boolean => /\d/.test(c);

/** A parser for the regexes the rules use (JavaScript syntax, no `u` flag):
 *  enough to draw strings from them, nothing more. */
function parse(src: string, icase: boolean): Node {
  let i = 0;
  const escapeSet = (c: string): ((x: string) => boolean) | undefined => ({
    d: isDigit, D: (x: string) => !isDigit(x), w: isWord, W: (x: string) => !isWord(x), s: isSpace, S: (x: string) => !isSpace(x),
  } as Record<string, (x: string) => boolean>)[c];
  const escapeChar = (): string => {
    const c = src[i++]!;
    if (c === "n") return "\n";
    if (c === "r") return "\r";
    if (c === "t") return "\t";
    if (c === "f") return "\f";
    if (c === "v") return "\v";
    if (c === "0") return "\0";
    if (c === "x") { const h = src.slice(i, i + 2); i += 2; return String.fromCharCode(parseInt(h, 16)); }
    if (c === "u") { const h = src.slice(i, i + 4); i += 4; return String.fromCharCode(parseInt(h, 16)); }
    return c;
  };
  const cls = (): Node => {
    let neg = false;
    if (src[i] === "^") { neg = true; i++; }
    const tests: ((x: string) => boolean)[] = [];
    while (i < src.length && src[i] !== "]") {
      let lo: string;
      if (src[i] === "\\") {
        i++;
        const set = escapeSet(src[i]!);
        if (set) { tests.push(set); i++; continue; }
        lo = src[i] === "b" ? (i++, "\b") : escapeChar();
      } else lo = src[i++]!;
      if (src[i] === "-" && src[i + 1] !== "]" && i + 1 < src.length) {
        i++;
        let hi: string;
        if (src[i] === "\\") { i++; hi = escapeChar(); } else hi = src[i++]!;
        const a = lo.charCodeAt(0);
        const b = hi.charCodeAt(0);
        tests.push((x) => {
          const v = x.charCodeAt(0);
          if (v >= a && v <= b) return true;
          if (!icase) return false;
          const u = x.toUpperCase().charCodeAt(0);
          const l = x.toLowerCase().charCodeAt(0);
          return (u >= a && u <= b) || (l >= a && l <= b);
        });
      } else {
        const c = lo;
        tests.push((x) => x === c || (icase && x.toLowerCase() === c.toLowerCase()));
      }
    }
    i++; // ]
    return { k: "set", test: (x) => tests.some((t) => t(x)) !== neg };
  };
  const atom = (ic: boolean): Node | undefined => {
    const c = src[i]!;
    if (c === "(") {
      i++;
      if (src.startsWith("?:", i)) { i += 2; const n = alt(ic); i++; return n; }
      if (src.startsWith("?=", i) || src.startsWith("?!", i)) { i += 2; alt(ic); i++; return { k: "none" }; }
      if (src.startsWith("?<=", i) || src.startsWith("?<!", i)) { i += 3; alt(ic); i++; return { k: "none" }; }
      if (src.startsWith("?<", i)) { i = src.indexOf(">", i) + 1; const n = alt(ic); i++; return n; }
      const mod = /^\?([a-z]*)(?:-([a-z]*))?:/.exec(src.slice(i));
      if (mod) {
        i += mod[0].length;
        const on = mod[1]!.includes("i") ? true : (mod[2] ?? "").includes("i") ? false : ic;
        const n = alt(on); i++; return n;
      }
      const n = alt(ic); i++; return n;
    }
    if (c === "[") { i++; return cls(); }
    if (c === "^" || c === "$") { i++; return { k: "none" }; }
    if (c === ".") { i++; return { k: "set", test: (x) => !"\n\r  ".includes(x) }; }
    if (c === "\\") {
      i++;
      if (src[i] === "b" || src[i] === "B") { i++; return { k: "none" }; }
      const set = escapeSet(src[i]!);
      if (set) { i++; return { k: "set", test: set }; }
      return { k: "lit", c: escapeChar(), i: ic };
    }
    i++;
    return { k: "lit", c, i: ic };
  };
  const quant = (n: Node): Node => {
    const c = src[i];
    let min: number;
    let max: number;
    if (c === "*") { min = 0; max = Infinity; i++; }
    else if (c === "+") { min = 1; max = Infinity; i++; }
    else if (c === "?") { min = 0; max = 1; i++; }
    else if (c === "{") {
      const m = /^\{(\d+)(,(\d*))?\}/.exec(src.slice(i));
      if (!m) return n; // a literal `{`, read as such by the caller
      min = Number(m[1]);
      max = m[2] === undefined ? min : m[3] === "" ? Infinity : Number(m[3]);
      i += m[0].length;
    } else return n;
    if (src[i] === "?") i++;
    return { k: "rep", n, min, max };
  };
  const seq = (ic: boolean): Node => {
    const items: Node[] = [];
    while (i < src.length && src[i] !== "|" && src[i] !== ")") {
      const a = atom(ic);
      if (a) items.push(quant(a));
    }
    return { k: "seq", items };
  };
  const alt = (ic: boolean): Node => {
    const alts = [seq(ic)];
    while (src[i] === "|") { i++; alts.push(seq(ic)); }
    return alts.length === 1 ? alts[0]! : { k: "alt", alts };
  };
  return alt(icase);
}

function draw(n: Node): string {
  switch (n.k) {
    case "none": return "";
    case "lit": return n.i && rand() < 0.3 ? (rand() < 0.5 ? n.c.toUpperCase() : n.c.toLowerCase()) : n.c;
    case "seq": return n.items.map(draw).join("");
    case "alt": return draw(pick(n.alts));
    case "set": {
      // Mostly letters and digits, as a secret's body is.
      for (let tries = 0; tries < 4; tries++) {
        const c = rand() < 0.8 ? pick([...ALNUM]) : pick(ALPHABET);
        if (n.test(c)) return c;
      }
      const ok = ALPHABET.filter(n.test);
      return ok.length ? pick(ok) : "";
    }
    case "rep": {
      const hi = n.max === Infinity ? n.min + 8 : Math.min(n.max, n.min + 40);
      const k = int(n.min, Math.max(n.min, hi));
      return Array.from({ length: k }, () => draw(n.n)).join("");
    }
  }
}

/** A string the rule's regex (probably) matches. */
const fromRule = (r: SecretRule): string => draw(parse(r.re.source, r.re.flags.includes("i")));

// ─────────────────────────────── texts ───────────────────────────────

const WORDS = "deploy the board thread reply status done check build review merge test relay worker key token secret password api".split(" ");
const JA = "デプロイ 完了 確認 お願いします スレッド 返信 ボード 状況 了解 修正 レビュー".split(" ");
const filler = (n: number): string => Array.from({ length: n }, (_, i) => pick(i % 3 ? WORDS : JA)).join(" ");

/** The ways a found string sits in a message. */
const SETTINGS: ((s: string, r: SecretRule) => string)[] = [
  (s) => s,
  (s) => `${filler(4)} ${s} ${filler(3)}`,
  (s, r) => `${r.keywords[0] ?? "code"}: ${s}\n${filler(2)}`,
  (s) => `😀🎉 ${s} 完了`,
  (s) => `export SECRET="${s}"; echo ok`,
  (s) => `{"value":"${s}","n":1}`,
  (s) => `line one\n  ${s}\\nnext`,
  (s) => `'${s}' ${s}`,
];

/** A near-miss: one character changed, or the tail cut. */
function mutate(s: string): string {
  if (!s.length) return s;
  if (rand() < 0.5) return s.slice(0, Math.max(0, s.length - int(1, 8)));
  const at = int(0, s.length - 1);
  return s.slice(0, at) + pick([...ALNUM, "-", "_", " ", "\n", "é", "あ", "😀"]) + s.slice(at + 1);
}

const rnd = (n: number, abc = ALNUM): string => Array.from({ length: n }, () => abc[Math.floor(rand() * abc.length)]).join("");
const hex = (n: number): string => rnd(n, "0123456789abcdef");
const dig = (n: number): string => rnd(n, "0123456789");

/** Cases written by hand: what the generated ones may not reach. */
function handWritten(): { text: string; known?: string[] }[] {
  const v = rnd(16);
  return [
    { text: "" }, { text: "完了しました。deploy done, see the board thread." }, { text: "order 482913 shipped" },
    { text: `認証コード ${dig(6)} です` }, { text: `your verification code: ${dig(6)}` }, { text: `code 1.${dig(6)} and pin ${dig(6)}.5 and pin ${dig(7)}` },
    { text: `ワンタイム パスワード：${dig(6)}` }, { text: `CODE${"x".repeat(20)}${dig(6)}` }, { text: `CODE${"x".repeat(21)}${dig(6)}` },
    { text: "see https://example.com/x?secret=secret&y=1" }, { text: `https://example.com/cb?token=${rnd(32)}&x=1&sig=${rnd(10)}` },
    { text: "use ?token=<your token> in the URL, or ?token=xxxxxxxx, ?key=your_key_here, ?api_key=******" },
    { text: `?PASSWORD=${rnd(8)}#frag ?Signature=${rnd(6)}|x` },
    { text: `key sk-${rnd(40)} ok` }, { text: `sk-proj-${rnd(30)} sk-ant-${"a".repeat(30)} sk-or-v1-${hex(40)}` },
    { text: `sk-${"ab".repeat(15)}` }, { text: "`sk-` prefixed keys are rotated monthly" },
    { text: `api_key = "${rnd(32)}"` }, { text: `api_key = "${"a".repeat(32)}"` }, { text: `password: ${rnd(12)}\\n` },
    { text: `password=${rnd(12)}\\r\\n` }, { text: `token: '${rnd(20)}';` }, { text: `secret := \`${rnd(24)}\`` },
    { text: `apiKey: ${rnd(20)}, api_version: 2024-01-01` }, { text: `api_version=${rnd(16)}` },
    { text: `token = "example-${rnd(16)}"` }, { text: `my_token = ${rnd(20)} # example only` },
    { text: `auth_token: \${{ secrets.MY_TOKEN }}` }, { text: `password = "$DB_PASSWORD"` }, { text: "secret = true" },
    { text: `key=${rnd(10)}\nkey=${rnd(40)}\nKEY=${rnd(64)}` },
    { text: `curl -H 'Authorization: Bearer ${rnd(40)}' https://example.com` },
    { text: `curl -u admin:${rnd(16)} https://example.com` },
    { text: `-----BEGIN RSA PRIVATE KEY-----\n${rnd(64)}\n${rnd(64)}\n-----END RSA PRIVATE KEY-----` },
    { text: `ey${"J"}hbGciOiJIUzI1NiJ9.ey${"J"}${rnd(40)}.${rnd(43)}` },
    { text: `ghp_${rnd(36)} and gho_${rnd(36)} and github_pat_${rnd(22)}_${rnd(59)}` },
    { text: `AKIA${rnd(16, "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567")} AKIAIOSFODNN7EXAMPLE` },
    { text: `xox${"b"}-${dig(12)}-${dig(13)}-${rnd(24)}` }, { text: `xox${"p"}-${dig(12)}-${dig(12)}-${dig(13)}-${hex(32)}` },
    { text: `xap${"p"}-1-A${rnd(10, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789")}-${dig(13)}-${hex(64)}` },
    { text: `https://hooks.slack.com/services/T${rnd(10)}/B${rnd(10)}/${rnd(24)}` },
    // Case folding without the u flag: ſ, K (Kelvin), İ and ı fold otherwise than ASCII.
    { text: `ſecret = "${rnd(20)}" Key=${rnd(20)} İd_token=${rnd(20)} ıd=${rnd(20)}` },
    { text: `TOKEN_ΣΑΣ = ${rnd(20)}; σecret=${rnd(20)}` },
    { text: `😀😀 api_key="${rnd(24)}" 😀 token=${rnd(30)} 𠀋` },
    { text: `pİn ${dig(6)}  code　${dig(6)}` },
    { text: `﻿password: ${rnd(14)} next` },
    // What JavaScript's \s and `.` take and leave: U+180E, NEL and ZWSP are not spaces.
    { text: `token:᠎${rnd(20)} password=\u0085${rnd(14)} api_key​=${rnd(20)}` },
    { text: `secret: ${rnd(16)}  key = ${rnd(12)}\r\nkey=\v${rnd(18)}\f` },
    { text: `Şifre: parola ıııı token=${rnd(20)} kılıç ${rnd(6)}ı${rnd(14)} ŞİFRE=${rnd(20)}` },
    { text: `api_key = "${rnd(10)}K${rnd(10)}" token = "${rnd(8)}ſ${rnd(12)}" key=${rnd(9)}ı${rnd(9)}` },
    {
      text: [
        `# deploy notes ${filler(6)}`, `export GITHUB_TOKEN=gh${"p"}_${rnd(36)}`, `db_password: "${rnd(18)}"`,
        `curl -H "X-API-Key: ${rnd(32)}" https://api.example.com`, `slack: xox${"b"}-${dig(11)}-${dig(12)}-${rnd(24)}`,
        `aws_secret_access_key = ${rnd(40, ALNUM + "/+")}`, `認証コード：${dig(6)}`, filler(8),
      ].join("\n"),
    },
    // Overlapping hits: one span, named by the longest.
    { text: `sk-proj-${rnd(48)}T3BlbkFJ${rnd(48)}` }, { text: `token=sk-${rnd(40)}&key=${rnd(20)}` },
    { text: `ghp_${rnd(36)}ghp_${rnd(36)}` },
    // Known values: exact spans, JSON spellings, longest first, under 6 ignored.
    { text: `a ${v} b ${v}`, known: [v] }, { text: JSON.stringify({ p: `pa"ss\\${v}` }), known: [`pa"ss\\${v}`] },
    { text: `x ${v}${v.slice(0, 8)} y`, known: [v.slice(0, 8), `${v}${v.slice(0, 8)}`] }, { text: "abc abc", known: ["abc"] },
    { text: `tab\there ${v}\n`, known: [`tab\there`, v] }, { text: `${v}${v}${v}`, known: [v, v] },
    { text: `ab😀cdef ab😀cdef`, known: ["ab😀cdef"] }, { text: `token=${v}`, known: [v.slice(0, 6)] },
  ];
}

export type RedactRecord = {
  /** The text, the hex of its UTF-8. */
  t: string;
  /** `known` values, in hex too. */
  known?: string[];
  /** findSecrets: [rule id, start, end] in UTF-16 code units. */
  hits: [string, number, number][];
  /** redact(): the text (in hex, half surrogate pairs as `<lone:d83d>`) and the kinds. */
  out: string;
  kinds: string[];
};

const hex8 = (s: string): string => Buffer.from(s, "utf8").toString("hex");
const lone = (s: string): string => s.replace(/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g, (c) => `<lone:${c.charCodeAt(0).toString(16)}>`);

export function bunGives(): RedactRecord[] {
  seed = 0x5eed;
  const texts: { text: string; known?: string[] }[] = handWritten();
  for (const r of secretRules()) {
    for (let k = 0; k < 2; k++) {
      let s = fromRule(r);
      // The first draw is one the rule fires on, where a few tries find one.
      for (let tries = 0; k === 0 && tries < 12 && !findSecrets(s).some((h) => h.id === r.id); tries++) s = fromRule(r);
      texts.push({ text: pick(SETTINGS)(s, r) });
      texts.push({ text: pick(SETTINGS)(mutate(s), r) });
    }
  }
  return texts.map(({ text, known }) => {
    if (lone(text) !== text) throw new Error("a corpus text holds half a surrogate pair");
    const opts = known ? { known } : {};
    const r = redact(text, opts);
    return {
      t: hex8(text),
      ...(known ? { known: known.map(hex8) } : {}),
      hits: findSecrets(text, opts).map((h) => [h.id, h.start, h.end] as [string, number, number]),
      out: hex8(lone(r.text)),
      kinds: r.kinds,
    };
  });
}

/** The rules as bun builds them (secretRules()), in the shape the Rust's
 *  test serialises its own (`g` and `d` left out of a rule's flags). */
export function rulesJson(): string {
  const pats = (list: RegExp[] | undefined) => (list ?? []).map((a) => [a.source, a.flags]);
  return JSON.stringify(secretRules().map((r) => ({
    id: r.id, source: r.re.source, flags: r.re.flags.replace(/[gd]/g, ""), keywords: r.keywords, entropy: r.entropy ?? null, group: r.group ?? null,
    allow: pats(r.allow), allowMatch: pats(r.allowMatch), allowLine: pats(r.allowLine), stop: r.stop,
  })));
}

/** redact.json: the rules' digest and the corpus. */
export function redactJson(): { rules_sha256: string; records: RedactRecord[] } {
  return { rules_sha256: createHash("sha256").update(rulesJson()).digest("hex"), records: bunGives() };
}

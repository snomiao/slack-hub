#!/usr/bin/env bun
// Writes rs/src/icase.rs: which UTF-16 code units bun's RegExp takes for one
// another under the `i` flag without `u` (`new RegExp(grep, "i")`, as
// `slack stream -i` builds it), recorded from the RegExp itself.
//
//   bun rs/icase.gen.mjs            rewrite rs/src/icase.rs
//   bun rs/icase.gen.mjs --check    fail if this bun says otherwise
//
// The specification's Canonicalize (toUpperCase, kept when that is not one
// code unit or leaves ASCII) is not what JavaScriptCore runs: its table is
// older than bun's ICU (bun 1.4: none of Unicode 16's new case pairs, such as
// U+A7CB with U+0264, fold), so the table is taken from what the RegExp
// matches. For every code unit, `/\uXXXX/gi` and `/[\uXXXX]/gi` are run over
// a string of all 65,536 code units; the units each matches form its group,
// and every group must be the same from each of its members. A group is
// recorded by its smallest unit. rs/src/jsgrep.rs matches -i from it.
// tests/parity/realtime.test.ts runs --check.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const TARGET = path.join(HERE, "src", "icase.rs");
const check = process.argv.includes("--check");

if (!process.versions.bun) {
  console.error("rs/icase.gen.mjs records bun's RegExp: run it with bun, not node");
  process.exit(2);
}

const esc = (i) => `\\u${i.toString(16).padStart(4, "0")}`;
let all = "";
for (let i = 0; i <= 0xffff; i++) all += String.fromCharCode(i);
const matched = (source) => {
  const re = new RegExp(source, "gi");
  const at = [];
  for (let m = re.exec(all); m; m = re.exec(all)) at.push(m.index);
  return at;
};

const rep = new Uint32Array(0x10000).fill(0xffffffff);
for (let i = 0; i <= 0xffff; i++) {
  const group = matched(esc(i));
  const inClass = matched(`[${esc(i)}]`);
  if (group.join() !== inClass.join()) {
    console.error(`U+${i.toString(16)}: /x/i and /[x]/i match different units (${group} / ${inClass})`);
    process.exit(1);
  }
  if (!group.includes(i)) {
    console.error(`U+${i.toString(16)}: /x/i does not match x`);
    process.exit(1);
  }
  const least = group[0];
  if (rep[i] !== 0xffffffff && rep[i] !== least) {
    console.error(`U+${i.toString(16)}: its group is not the one its members give`);
    process.exit(1);
  }
  for (const g of group) {
    if (rep[g] !== 0xffffffff && rep[g] !== least) {
      console.error(`U+${g.toString(16)} is in two groups: case-insensitive matching is not an equivalence here`);
      process.exit(1);
    }
    rep[g] = least;
  }
}

const pairs = [];
for (let i = 0; i <= 0xffff; i++) if (rep[i] !== i) pairs.push([i, rep[i]]);
const hex = (code) => `0x${code.toString(16)}`;
const rows = (items, perLine) => {
  const lines = [];
  for (let i = 0; i < items.length; i += perLine) lines.push(`    ${items.slice(i, i + perLine).join(" ")}`);
  return lines.join("\n");
};
const text = `//! Written by rs/icase.gen.mjs from bun's RegExp; do not edit.
//! \`bun rs/icase.gen.mjs\` writes it again, \`--check\` fails when the bun at
//! hand says otherwise. rs/src/jsgrep.rs matches \`-i\` from it.

/// Every UTF-16 code unit that \`new RegExp(x, "i")\` (no \`u\`) matches with
/// a smaller one, and the smallest unit of its group, in order of unit. A
/// unit not here is the smallest of its group (alone, most of them).
#[rustfmt::skip]
pub static GROUP: [(u16, u16); ${pairs.length}] = [
${rows(pairs.map(([a, b]) => `(${hex(a)}, ${hex(b)}),`), 6)}
];
`;

if (check) {
  const current = fs.existsSync(TARGET) ? fs.readFileSync(TARGET, "utf8") : "";
  if (current !== text) {
    const crlf = current.replace(/\r\n/g, "\n") === text;
    console.error(
      crlf
        ? "rs/src/icase.rs differs from what rs/icase.gen.mjs writes only in CR LF line ends: check out rs/ with LF"
        : `rs/src/icase.rs is not what bun ${process.versions.bun}'s RegExp says: its case-insensitive matching has moved. Write the table again with \`bun rs/icase.gen.mjs\``,
    );
    process.exit(1);
  }
  console.error(`rs/src/icase.rs is what bun ${process.versions.bun}'s RegExp says (${pairs.length} units in a group with a smaller one)`);
} else {
  fs.writeFileSync(TARGET, text);
  console.error(`wrote rs/src/icase.rs from bun ${process.versions.bun}'s RegExp (${pairs.length} units in a group with a smaller one)`);
}

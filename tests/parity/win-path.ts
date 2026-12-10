// Paths, and what bun's `path.win32` makes of each: normalize, dirname,
// basename, join and resolve.
//
// On Windows the Rust builds the paths it prints, writes and compares as the
// JavaScript's `node:path` does there (rs/src/nodepath.rs). The parity suite
// runs on Linux only, so this corpus is the proof: win-path.json, generated
// from it, is what the Rust's unit tests (`cargo test`) compare against, and
// win-path.test.ts checks that bun still gives what the JSON records.
// Regenerate it with
//   PARITY_WRITE_WIN_PATH=1 bun test tests/parity/win-path.test.ts
import { win32 } from "node:path";

/** The pieces a path is made of: drives, UNC parts, dots, separators, names. */
const PIECES = ["a", "b", "x.yml", ".", "..", "...", "\\", "/", "\\\\", "//", "C:", "c:", "z:", ":", "x:y", "srv", "shr", " ", "é", ".slack-hub", "?", "C:\\", "\\\\srv\\shr", "//srv/shr/"];

/** mulberry32: the same cases on every run. */
function random(seed: number): () => number {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** The paths of the commands, and the shapes where Windows' roots differ. */
const CHOSEN = [
  "", ".", "..", "/", "\\", "//", "\\\\", "///", "C:", "C:\\", "C:/", "c:x", "C:..\\x", "C:\\a\\..\\..", "C:/a/../..",
  "\\\\srv", "\\\\srv\\", "\\\\srv\\shr", "\\\\srv\\shr\\", "\\\\srv\\shr\\a\\b\\", "//srv/shr/a", "\\\\\\srv\\shr", "\\\\srv\\\\shr\\a",
  "\\\\?\\C:\\x", "\\\\.\\pipe\\x", "a\\..\\..\\b", "./", ".\\", "a:b", "x:\\y:z", "a\\b:\\c", "a/CON:", "...", "a/./b/../c/",
  "C:\\Users\\alice\\proj\\.slack-hub\\outbox\\2026-01-01T00-00-00-000Z-1.yml", "C:\\Users\\alice\\.config\\slack-hub",
  "\\\\srv\\shr\\proj\\.slack-hub\\inbox\\C00000001-1700000000.000100.yml", "out\\", "photo.png", "dir/photo.png",
];

/** The working directories `resolve` is tried from (absolute, as process.cwd() is). */
const CWDS = ["C:\\w\\d", "c:\\W", "C:\\", "D:\\a\\b", "\\\\srv\\shr\\d", "\\\\srv\\shr\\", "\\\\SRV\\Shr\\d\\e"];

/** `X:` with no separator after it: relative to that drive's own working
 *  directory, which bun takes from the environment or process.cwd(). The
 *  Rust hands such a path back (nodepath::resolve), and bun's answer would
 *  name the machine's own working directory, so the corpus leaves it out. */
export const driveRelative = (p: string): boolean => /^[A-Za-z]:(?![\\/])/.test(p);

export type PathCase = { p: string; normalize: string; dirname: string; basename: string };
export type JoinCase = { parts: string[]; join: string };
export type ResolveCase = { cwd: string; p: string; resolve: string };
export type WinPathCorpus = { paths: PathCase[]; joins: JoinCase[]; resolves: ResolveCase[] };

export function winPathCorpus(): WinPathCorpus {
  const next = random(20261209);
  const pick = <T>(xs: readonly T[]): T => xs[Math.floor(next() * xs.length)]!;
  const made = (max: number) => Array.from({ length: 1 + Math.floor(next() * max) }, () => pick(PIECES)).join("");
  const inputs = [...new Set([...CHOSEN, ...Array.from({ length: 900 }, () => made(6))])];
  const paths = inputs.map((p) => ({ p, normalize: win32.normalize(p), dirname: win32.dirname(p), basename: win32.basename(p) }));
  const joins = Array.from({ length: 400 }, (_, i) => {
    const parts = i < CHOSEN.length ? [pick(CWDS), CHOSEN[i]!] : Array.from({ length: 2 + Math.floor(next() * 2) }, () => (next() < 0.3 ? pick(CWDS) : made(4)));
    return { parts, join: win32.join(...parts) };
  });
  const resolves = inputs.slice(0, 700).flatMap((p) => {
    const cwd = pick(CWDS);
    return driveRelative(p) ? [] : [{ cwd, p, resolve: win32.resolve(cwd, p) }];
  });
  return { paths, joins, resolves };
}

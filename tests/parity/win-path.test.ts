// bun's `path.win32` over the corpus of win-path.ts: what win-path.json
// records, which the Rust's unit tests (rs/src/nodepath.rs) compare against.
// Regenerate the JSON with
//   PARITY_WRITE_WIN_PATH=1 bun test tests/parity/win-path.test.ts
import { describe, test, expect } from "../harness.ts";
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { driveRelative, winPathCorpus } from "./win-path.ts";

describe("path.win32 corpus", () => {
  test("bun gives what win-path.json records", () => {
    const file = join(dirname(fileURLToPath(import.meta.url)), "win-path.json");
    const corpus = winPathCorpus();
    if (process.env.PARITY_WRITE_WIN_PATH === "1") {
      // One case a line: a diff names the cases that changed.
      const lines = (cases: unknown[]) => `[\n${cases.map((c) => `  ${JSON.stringify(c)}`).join(",\n")}\n ]`;
      writeFileSync(file, `{\n "paths": ${lines(corpus.paths)},\n "joins": ${lines(corpus.joins)},\n "resolves": ${lines(corpus.resolves)}\n}\n`);
    }
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual(corpus);
  });

  test("no case depends on the working directory it was recorded in", () => {
    // Every working directory is given; one taken from process.cwd() (POSIX
    // here, written with `\` by path.win32) would differ on each machine.
    const here = process.cwd().replaceAll("/", "\\");
    expect(winPathCorpus().resolves.filter((c) => c.resolve.includes(here) || driveRelative(c.p))).toEqual([]);
  });
});

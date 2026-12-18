// The `--at` corpus (tests/parity/post-at.ts): bun must still give the
// records rs/src/schedule.rs is checked against by `cargo test`.
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, test } from "../harness.ts";
import { bunGives } from "./post-at.ts";

describe("--at corpus", () => {
  test("bun gives post-at.json's records", { timeout: 120_000 }, () => {
    const file = join(import.meta.dir, "post-at.json");
    const records = bunGives();
    if (process.env.PARITY_POST_AT === "1") writeFileSync(file, JSON.stringify({ records }, null, 1) + "\n");
    expect(JSON.parse(readFileSync(file, "utf8")).records).toEqual(records);
  });
});

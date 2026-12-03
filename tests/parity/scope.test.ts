// Parity: the `.slack-hub/` scope commands — init, alias, inbox and done —
// against the Rust's rs/src/alias.rs and rs/src/inbox.rs, which write through
// rs/src/scope.rs (ts/scope.ts's writers) and rs/src/yaml.rs's emitter.
//
// yaml-stringify.ts holds a corpus of values; the test at the bottom checks
// that bun still writes each as yaml-stringify.json records, which is what the
// Rust's unit tests (`cargo test`) compare the emitter against.
import { describe, test, expect } from "../harness.ts";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { HERE } from "./runner.ts";
import { bunWrites } from "./yaml-stringify.ts";

// ─────────────────────────────── the YAML corpus ───────────────────────────────

describe("YAML.stringify corpus", () => {
  test("bun writes each value as yaml-stringify.json records", { timeout: 60_000 }, () => {
    const file = join(HERE, "yaml-stringify.json");
    const records = bunWrites();
    if (process.env.PARITY_WRITE_YAML === "1") writeFileSync(file, JSON.stringify({ cases: records }, null, 1) + "\n");
    expect(JSON.parse(readFileSync(file, "utf8")).cases).toEqual(JSON.parse(JSON.stringify(records)));
  });
});

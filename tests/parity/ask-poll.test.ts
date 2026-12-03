// Parity: `slack ask` and `slack poll`/`vote` (rs/src/ask/), against ts/cli.ts
// and the message model of ts/ask.ts, ts/poll.ts and ts/tick.ts.
import { describe, test, expect } from "../harness.ts";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { HERE } from "./runner.ts";
import { bunGives } from "./ask-model.ts";

describe("ask/poll model corpus", () => {
  test("bun gives ask-model.json's records", { timeout: 60_000 }, () => {
    const file = join(HERE, "ask-model.json");
    const records = bunGives();
    if (process.env.PARITY_ASK_MODEL === "1") writeFileSync(file, `{"records": [\n${records.map((r) => JSON.stringify(r)).join(",\n")}\n]}\n`);
    expect(JSON.parse(readFileSync(file, "utf8")).records).toEqual(JSON.parse(JSON.stringify(records)));
  });
});

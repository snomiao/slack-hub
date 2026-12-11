// Writes package.json's version into sdk/version.ts.
//
//   bun scripts/sdk-version.ts
//
// `bun run build` runs it first. A release stamps package.json with the version
// it publishes before it builds, so the relay and the client in dist/ (and the
// CLI bundle) report that version on the wire. tests/peer-version.test.ts keeps
// the checked-in value equal to package.json's.
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const root = join(import.meta.dir, "..");
const { version } = JSON.parse(readFileSync(join(root, "package.json"), "utf8")) as { version: unknown };
if (typeof version !== "string" || !version) throw new Error("package.json has no version");
const file = join(root, "sdk", "version.ts");
const text = readFileSync(file, "utf8");
const line = /^export const VERSION = ".*";$/m;
if (!line.test(text)) throw new Error(`${file} has no \`export const VERSION = "…";\` line`);
const next = text.replace(line, `export const VERSION = ${JSON.stringify(version)};`);
if (next !== text) writeFileSync(file, next);

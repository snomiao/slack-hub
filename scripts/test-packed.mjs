// Check the package as the release pipeline packed it (its `npm-dist`
// artifact), which is what npm will serve: the library entries import and
// work, and what the binary reads beside them is there.
//
//   node scripts/test-packed.mjs <npm-dist>/main [--waiting-is-a-warning]
//
// A native package ships its `files` list from snomiao/rustify#119 on. A
// packer without it packs the launcher alone (`files` is `rustify`), which
// must never be published. That fails here, and stops the release
// (release.yml); a pull request says it is waiting instead
// (--waiting-is-a-warning).
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import assert from "node:assert/strict";

const [dir, ...flags] = process.argv.slice(2);
if (!dir) throw new Error("usage: test-packed.mjs <npm-dist>/main [--waiting-is-a-warning]");
const root = resolve(import.meta.dirname, "..");
const wanted = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
const packed = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));

if (Array.isArray(packed.files) && packed.files.length === 1 && packed.files[0] === "rustify") {
  const what = "the packer ships the launcher alone: no ./client, ./worker, locales/ or updates.mjs. Waiting for snomiao/rustify#119 on releases/v1";
  const warn = flags.includes("--waiting-is-a-warning");
  console.log(`::${warn ? "warning" : "error"} title=packed package::${what}`);
  process.exit(warn ? 0 : 1);
}

const temporary = mkdtempSync(join(tmpdir(), "slack-hub-packed-"));
const run = (command, args, cwd) => {
  const r = spawnSync(command, args, { cwd, encoding: "utf8", timeout: 120_000, shell: process.platform === "win32" });
  if (r.status !== 0) throw new Error(`${command} ${args.join(" ")} failed\n${r.stdout}\n${r.stderr}`);
  return r.stdout;
};
try {
  // What `npm publish` would send of that directory, not the directory.
  const [archive] = JSON.parse(run("npm", ["pack", "--ignore-scripts", "--json", "--pack-destination", temporary], resolve(dir)));
  const consumer = join(temporary, "consumer");
  const installed = join(consumer, "node_modules", "slack-hub");
  mkdirSync(installed, { recursive: true });
  run("tar", ["-xzf", join(temporary, archive.filename), "-C", installed, "--strip-components=1"]);
  writeFileSync(join(consumer, "package.json"), JSON.stringify({ private: true, type: "module" }));

  // What the binary reads from its package.
  for (const file of ["updates.mjs", "update-guard.mjs"]) {
    assert(existsSync(join(installed, file)), `${file} is missing`);
    assert.equal(readFileSync(join(installed, file), "utf8"), readFileSync(join(root, file), "utf8"));
  }
  assert(!existsSync(join(installed, "ts", "cli.ts")), "the native package still contains the TypeScript CLI");
  const locales = readdirSync(join(root, "locales"));
  assert(locales.length > 0, "the repository has no locales/");
  assert.deepEqual(existsSync(join(installed, "locales")) ? readdirSync(join(installed, "locales")).sort() : [], locales.sort());
  for (const file of ["README.md", "SKILL.md", "LICENSE"]) assert(existsSync(join(installed, file)), `${file} is missing`);

  // Every export target, the declarations included. ./worker/cloudflare runs
  // in workerd only (scripts/test-sdk-package.mjs runs it there).
  assert.deepEqual(packed.exports, wanted.exports);
  for (const [entry, target] of Object.entries(packed.exports)) {
    for (const path of typeof target === "string" ? [target] : Object.values(target)) {
      assert(existsSync(join(installed, path)), `${entry}: ${path} is missing`);
    }
  }
  writeFileSync(join(consumer, "check.mjs"), `import assert from "node:assert/strict";
import SlackHubClient from "slack-hub/client";
import SlackHubWorker from "slack-hub/worker";
const worker = new SlackHubWorker({ signingSecret: "synthetic-secret", token: "synthetic-token" });
try {
  const client = new SlackHubClient({ url: "https://relay.example", token: "synthetic-token",
    fetch: (url, init) => worker.fetch(new Request(url, init)) });
  assert.equal((await client.health()).protocol, 1);
} finally { worker.close(); }
`);
  run(process.execPath, ["check.mjs"], consumer);
  console.log(`packed ${packed.name}@${packed.version}: ./client and ./worker import, both updater scripts and locales/ are present`);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}

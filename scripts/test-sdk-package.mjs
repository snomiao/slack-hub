// Exercise the published boundary: a tarball, plain JS imports, and a NodeNext
// TypeScript consumer. Nothing is installed globally or sent to Slack.
import { spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createRequire } from "node:module";
import assert from "node:assert/strict";

const root = resolve(import.meta.dirname, "..");
// The build wrote it into the relay and client it compiled (sdk/version.ts).
const { version } = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
const temporary = mkdtempSync(join(tmpdir(), "slack-hub-sdk-package-"));
const run = (command, args, cwd = root) => {
  const result = spawnSync(command, args, { cwd, encoding: "utf8", timeout: 120_000 });
  if (result.status !== 0) throw new Error(`${command} ${args.join(" ")} failed\n${result.stdout}\n${result.stderr}`);
  return result.stdout;
};
try {
  const [archive] = JSON.parse(run("npm", ["pack", "--ignore-scripts", "--json", "--pack-destination", temporary]));
  const consumer = join(temporary, "consumer");
  mkdirSync(consumer);
  writeFileSync(join(consumer, "package.json"), JSON.stringify({ private: true, type: "module" }));
  run("npm", ["install", "--ignore-scripts", "--no-audit", "--no-fund", join(temporary, archive.filename)], consumer);
  const code = `import assert from "node:assert/strict";
import SlackHubClient from "slack-hub/client";
import SlackHubWorker from "slack-hub/worker";
const worker = new SlackHubWorker({ signingSecret: "synthetic-secret", token: "synthetic-token" });
try {
  const client = new SlackHubClient({ url: "https://relay.example", token: "synthetic-token",
    fetch: (url, init) => worker.fetch(new Request(url, init)) });
  const health = await client.health();
  assert.equal(health.latest, 0);
  assert.equal(health.version, ${JSON.stringify(version)});
  assert.equal(health.protocol, 1);
  assert.equal((await worker.fetch(new Request("https://relay.example/health"))).status, 401);
  assert.equal(typeof client.subscribe, "function");
} finally { worker.close(); }
console.log("packed SDK imports and health: passed");
`;
  writeFileSync(join(consumer, "check.mjs"), code);
  process.stdout.write(run(process.execPath, ["check.mjs"], consumer));
  // Bun imports the same compiled entries, independently of Node's module loader.
  process.stdout.write(run("bun", ["check.mjs"], consumer));
  writeFileSync(join(consumer, "consumer.mts"), `import SlackHubClient, { type RelayHealth } from "slack-hub/client";
import SlackHubWorker, { type RelayBackend } from "slack-hub/worker";
const worker = new SlackHubWorker({ signingSecret: "synthetic-secret", token: "synthetic-token" });
const backend: RelayBackend = { ring() {}, fetch: worker.fetch };
const client = new SlackHubClient({ url: "https://relay.example", token: "synthetic-token", fetch: (url, init) => backend.fetch(new Request(url, init)) });
const nativeSocketClient = new SlackHubClient({ url: "https://relay.example", token: "synthetic-token", WebSocket });
console.log(nativeSocketClient);
const health: RelayHealth = await client.health();
console.log(health.ok);
worker.close();
`);
  run(process.execPath, [join(root, "node_modules/typescript/bin/tsc"), "--noEmit", "--strict", "--skipLibCheck", "false", "--target", "ES2022", "--module", "NodeNext", "--moduleResolution", "NodeNext", "--lib", "ES2022,DOM,DOM.Iterable", "consumer.mts"], consumer);
  const manifest = JSON.parse(readFileSync(join(consumer, "node_modules/slack-hub/package.json"), "utf8"));
  for (const entry of ["./client", "./worker", "./worker/cloudflare"]) {
    for (const field of ["types", "import"]) readFileSync(join(consumer, "node_modules/slack-hub", manifest.exports[entry][field]));
  }
  assert.equal(manifest.peerDependenciesMeta["@cloudflare/workers-types"].optional, true);
  writeFileSync(join(consumer, "cloudflare.mts"), `import adapter, { Relay, Router, type Env } from "slack-hub/worker/cloudflare";
const fetch = (request: Request, env: Env) => adapter.fetch(request, env);
console.log(Relay, Router, fetch);
`);
  run(process.execPath, [join(root, "node_modules/typescript/bin/tsc"), "--noEmit", "--strict", "--target", "ES2022", "--module", "NodeNext", "--moduleResolution", "NodeNext", "--lib", "ES2022", "--types", join(root, "node_modules/@cloudflare/workers-types"), "cloudflare.mts"], consumer);
  const { Miniflare, convertV4MiniflareOptions } = createRequire(join(root, "worker/package.json"))("miniflare");
  for (const router of [false, true]) {
    writeFileSync(join(consumer, "cloudflare.js"), `export { default, Relay${router ? ", Router" : ""} } from "slack-hub/worker/cloudflare";\n`);
    const bundle = join(temporary, "cloudflare-bundle.js");
    run("bun", ["build", "cloudflare.js", "--target=browser", "--external=cloudflare:workers", `--outfile=${bundle}`], consumer);
    // The bundle is already self-contained. Supply its contents so Miniflare
    // does not resolve a temporary script path outside its module root.
    const runtime = new Miniflare({ ...convertV4MiniflareOptions({
      modules: true,
      script: readFileSync(bundle, "utf8"),
      compatibilityDate: "2026-07-01",
      durableObjects: { RELAY: { className: "Relay", useSQLite: true }, ...(router ? { ROUTER: { className: "Router", useSQLite: true } } : {}) },
      bindings: { SLACK_SIGNING_SECRET: "synthetic-secret", RELAY_TOKEN: "synthetic-token" },
    }), telemetry: { enabled: false }, enableDevRegistry: false });
    try {
      const response = await runtime.dispatchFetch("https://relay.example/health", { headers: { authorization: "Bearer synthetic-token" } });
      assert.equal(response.status, 200);
      const health = await response.json();
      assert.equal(health.latest, 0);
      assert.equal(health.version, version);
      assert.equal(health.protocol, 1);
      assert.equal((await runtime.dispatchFetch("https://relay.example/health")).status, 401);
    } finally { await runtime.dispose(); }
  }
  console.log("packed SDK declarations and all export targets: passed");
  console.log("packed Cloudflare adapter in workerd: passed");
} finally {
  rmSync(temporary, { recursive: true, force: true });
}

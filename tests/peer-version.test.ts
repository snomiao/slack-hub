// Versions between the relay and its clients: the relay reports its slack-hub
// version and relay protocol in its hello and /health, a client sends its own
// in the query of /ws and /stream, and relayNotice says which side to update.
// Neither side refuses the other, and a peer that sends neither is served as
// before: both directions are tested here (and the CLI's, Rust against
// TypeScript, in tests/parity/realtime.test.ts and tests/parity/auth.test.ts).

import { afterEach, describe, expect, test } from "./harness.ts";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import pkg from "../package.json" with { type: "json" };
import SlackHubWorker, { RELAY_PROTOCOL as RELAY_SIDE_PROTOCOL, VERSION as RELAY_SIDE_VERSION } from "../sdk/worker.ts";
import SlackHubClient, { parseSse, RELAY_PROTOCOL, relayNotice, VERSION, type Doorbell, type Hello } from "../sdk/client.ts";
import { relayHealth } from "../ts/relayInit.ts";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const TOKEN = "synthetic-relay-token";
const ME = `version=${encodeURIComponent(VERSION)}&protocol=1`;
const UPDATE_RELAY = "update the relay: install slack-hub@latest in the app that mounts it, then redeploy";

const workers: SlackHubWorker[] = [];
afterEach(() => { for (const w of workers.splice(0)) w.close(); });
function relay(backend?: ConstructorParameters<typeof SlackHubWorker>[0]["backend"]): SlackHubWorker {
  const w = new SlackHubWorker({ signingSecret: "synthetic-secret", token: TOKEN, ...(backend ? { backend } : {}) });
  workers.push(w);
  return w;
}
const authed = (path: string): Request => new Request(`https://relay.example${path}`, { headers: { authorization: `Bearer ${TOKEN}` } });

/** The first SSE frame of a /stream response, as JSON. */
async function firstFrame(res: Response): Promise<{ event: string; data: Record<string, unknown> }> {
  const reader = res.body!.getReader();
  const dec = new TextDecoder();
  let buf = "";
  let got: { event: string; data: Record<string, unknown> } | undefined;
  while (!got) {
    const { done, value } = await reader.read();
    if (done) throw new Error("stream ended before a frame");
    buf = parseSse(buf + dec.decode(value, { stream: true }), (event, data) => { got ??= { event, data: JSON.parse(data) as Record<string, unknown> }; });
  }
  await reader.cancel();
  return got;
}

/** A relay from before versions were reported: its hello and /health say nothing about them. */
function oldRelay(urls: string[]): SlackHubWorker {
  return relay({
    ring() {},
    fetch(request) {
      urls.push(request.url);
      if (new URL(request.url).pathname === "/health") {
        return Response.json({ ok: true, epoch: "e", latest: 1, oldest: 1, clients: 0, websocket_clients: 0, sse_clients: 0, retention_sec: 3600 });
      }
      return new Response("event: hello\ndata: {\"seq\":0,\"gap\":false,\"retention_sec\":3600,\"epoch\":\"e\"}\n\nid: 1\nevent: bell\ndata: {\"channel\":\"C00000001\",\"ts\":\"1700000000.000001\"}\n\n", {
        headers: { "content-type": "text/event-stream" },
      });
    },
  });
}

describe("the version slack-hub reports", () => {
  test("is package.json's, on both sides; the relay protocol is 1", () => {
    expect(VERSION).toBe(pkg.version);
    expect(RELAY_SIDE_VERSION).toBe(VERSION);
    expect(RELAY_PROTOCOL).toBe(1);
    expect(RELAY_SIDE_PROTOCOL).toBe(1);
  });

  test("the build writes package.json's version into sdk/version.ts", () => {
    const root = mkdtempSync(join(tmpdir(), "sdk-version-"));
    try {
      mkdirSync(join(root, "scripts"));
      mkdirSync(join(root, "sdk"));
      copyFileSync(join(ROOT, "scripts", "sdk-version.ts"), join(root, "scripts", "sdk-version.ts"));
      copyFileSync(join(ROOT, "sdk", "version.ts"), join(root, "sdk", "version.ts"));
      writeFileSync(join(root, "package.json"), JSON.stringify({ name: "slack-hub", version: "9.8.7-rc.1" }));
      const r = spawnSync("bun", [join(root, "scripts", "sdk-version.ts")], { encoding: "utf8" });
      expect(r.stderr).toBe("");
      expect(r.status).toBe(0);
      const before = readFileSync(join(ROOT, "sdk", "version.ts"), "utf8");
      expect(readFileSync(join(root, "sdk", "version.ts"), "utf8")).toBe(before.replace(`export const VERSION = "${VERSION}";`, 'export const VERSION = "9.8.7-rc.1";'));
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("the relay", () => {
  test("reports its version and protocol in /health and in the hello, to a client that sends none (an old client)", async () => {
    const w = relay();
    expect(await (await w.fetch(authed("/health"))).json()).toMatchObject({ ok: true, latest: 0, version: VERSION, protocol: 1 });
    // An old client: no version in the query. Served as before, with the new fields in the hello.
    const hello = await firstFrame(await w.fetch(authed("/stream?after=0")));
    expect(hello).toEqual({ event: "hello", data: { seq: 0, gap: false, retention_sec: 3600, epoch: expect.any(String), version: VERSION, protocol: 1 } });
  });

  test("hears this client's version and protocol in the query, and still serves it", async () => {
    const urls: string[] = [];
    const w = relay({ ring() {}, fetch: (request) => { urls.push(request.url); return new Response("event: hello\ndata: {\"seq\":3,\"gap\":false,\"retention_sec\":60}\n\n"); } });
    const client = new SlackHubClient({ url: "https://relay.example", token: TOKEN, transport: "sse", fetch: (u, init) => w.fetch(new Request(u, init)) });
    const hellos: Hello[] = [];
    await client.subscribe({ seq: 3 }, new AbortController().signal, { hello: (h) => hellos.push(h), bell: () => {} });
    expect(urls).toEqual([`https://relay.example/stream?after=3&${ME}`]);
    expect(hellos).toEqual([{ seq: 3, gap: false, retention_sec: 60, via: "sse" }]);
  });
});

describe("a new client against an old relay", () => {
  test("connects and takes bells as before; nothing to notice on the stream, an older relay in health", async () => {
    const urls: string[] = [];
    const w = oldRelay(urls);
    const client = new SlackHubClient({ url: "https://relay.example", token: TOKEN, transport: "sse", fetch: (u, init) => w.fetch(new Request(u, init)) });
    const hellos: Hello[] = [];
    const bells: [number, Doorbell][] = [];
    await client.subscribe(undefined, new AbortController().signal, { hello: (h) => hellos.push(h), bell: (s, b) => bells.push([s, b]) });
    expect(urls).toEqual([`https://relay.example/stream?${ME}`]);
    expect(hellos).toEqual([{ seq: 0, gap: false, retention_sec: 3600, epoch: "e", via: "sse" }]);
    expect(bells).toEqual([[1, { channel: "C00000001", ts: "1700000000.000001" }]]);
    expect(relayNotice(hellos[0]!)).toBeNull();
    const health = await client.health();
    expect(health.version).toBeUndefined();
    expect(relayNotice(health)).toBeNull();
    expect(relayNotice(health, { older: true })).toBe(`the relay does not report its version, so it is older than this slack-hub (${VERSION}) — ${UPDATE_RELAY}`);
  });
});

describe("relayNotice", () => {
  test("another relay protocol: names the side to update and how", () => {
    expect(relayNotice({ version: "3.0.0", protocol: 2 })).toBe(`the relay (slack-hub 3.0.0) speaks relay protocol 2, this slack-hub ${VERSION} speaks 1 — update this one: install slack-hub@latest in this app`);
    expect(relayNotice({ protocol: 2 }, { update: "update this one: slack upgrade" })).toBe(`the relay speaks relay protocol 2, this slack-hub ${VERSION} speaks 1 — update this one: slack upgrade`);
    const client = { version: "3.0.0", protocol: 2 };
    expect(relayNotice({ version: "2.5.0", protocol: 1 }, { client })).toBe(`the relay (slack-hub 2.5.0) speaks relay protocol 1, this slack-hub 3.0.0 speaks 2 — ${UPDATE_RELAY}`);
    // A relay that reports no protocol speaks 1.
    expect(relayNotice({}, { client })).toBe(`the relay speaks relay protocol 1, this slack-hub 3.0.0 speaks 2 — ${UPDATE_RELAY}`);
  });

  test("the same protocol: nothing, whatever the versions, unless asked about an older relay", () => {
    const client = { version: "2.5.0", protocol: 1 };
    for (const v of [undefined, "2.4.0", "2.5.0", "2.6.0", "garbage"]) expect(relayNotice({ version: v, protocol: 1 }, { client })).toBeNull();
    expect(relayNotice({ version: "2.4.0", protocol: 1 }, { client, older: true })).toBe(`the relay runs slack-hub 2.4.0, older than this one (2.5.0) — ${UPDATE_RELAY}`);
    expect(relayNotice({ version: "2.5.0-rc.1" }, { client, older: true })).toBe(`the relay runs slack-hub 2.5.0-rc.1, older than this one (2.5.0) — ${UPDATE_RELAY}`);
    expect(relayNotice({ protocol: 1 }, { client, older: true })).toBe(`the relay does not report its version, so it is older than this slack-hub (2.5.0) — ${UPDATE_RELAY}`);
    for (const v of ["2.5.0", "v2.5.0+build", "2.10.0", "garbage", null]) expect(relayNotice({ version: v }, { client, older: true })).toBeNull();
  });

  test("older is semver precedence; what cannot be read is never older", () => {
    const older = (relay: string, client: string): boolean => relayNotice({ version: relay }, { older: true, client: { version: client, protocol: 1 } }) !== null;
    for (const [relay, client] of [
      ["2.4.9", "2.5.0"], ["2.9.9", "2.10.0"], ["2.5", "2.5.1"], ["2.5.0-rc.1", "2.5.0"], ["2.5.0-rc.2", "2.5.0-rc.10"],
      ["2.5.0-rc", "2.5.0-rc.1"], ["2.5.0-1", "2.5.0-alpha"], ["2.5.0-alpha", "2.5.0-beta"], ["v0.9.0", "1.0.0"],
    ] as [string, string][]) expect([relay, client, older(relay, client)]).toEqual([relay, client, true]);
    for (const [relay, client] of [
      ["2.5.0", "2.5.0"], ["2.5.0", "2.5"], ["007.0.0", "7.0.0"], ["2.5.0+a", "2.5.0+b"], ["2.5.0-rc.1", "2.5.0-rc.1"],
      ["2.5.0", "2.5.0-rc.1"], ["2.5.0-rc.10", "2.5.0-rc.2"], ["2.5.0-beta", "2.5.0-alpha"], ["2.5.0-alpha", "2.5.0-1"],
      ["2.5.0-rc.1", "2.5.0-rc"], ["1.0.0", "dev"], ["1.0.0", "1..0"], ["1.0.0-", "2.0.0"], ["1.0.0", "1".repeat(65)],
    ] as [string, string][]) expect([relay, client, older(relay, client)]).toEqual([relay, client, false]);
  });

  test("a relay older than a feature needs", () => {
    const needs = { version: "2.3.0", for: "--reactions" };
    expect(relayNotice({ version: "2.1.0" }, { needs })).toBe(`the relay runs slack-hub 2.1.0; --reactions needs slack-hub 2.3.0 or newer — ${UPDATE_RELAY}`);
    expect(relayNotice({}, { needs })).toBe(`the relay does not report its version; --reactions needs slack-hub 2.3.0 or newer — ${UPDATE_RELAY}`);
    expect(relayNotice({ version: "2.3.0" }, { needs })).toBeNull();
    expect(relayNotice({ version: "2.3.0-beta.2" }, { needs })).not.toBeNull();
  });

  test("what does not read as a version or a protocol is neither shown nor compared", () => {
    expect(relayNotice({ version: "\u001b[2J", protocol: 3 })).toBe(`the relay speaks relay protocol 3, this slack-hub ${VERSION} speaks 1 — update this one: install slack-hub@latest in this app`);
    expect(relayNotice({ version: "9".repeat(65), protocol: 2 })).toContain("the relay speaks relay protocol 2,");
    for (const protocol of [0, -1, 1.5, "2", null, 2 ** 53]) expect(relayNotice({ protocol }, { older: true, client: { version: "1.0.0", protocol: 1 } })).toMatch(/^the relay does not report its version/);
  });
});

describe("slack relay health", () => {
  const health = (body: unknown) => relayHealth("https://r.example", "t", (async () => Response.json(body)) as unknown as typeof fetch);

  test("shows the relay's version and protocol; says nothing more when it is this one", async () => {
    const r = await health({ ok: true, latest: 0, version: VERSION, protocol: 1 });
    expect(r).toEqual({ code: 0, out: JSON.stringify({ ok: true, latest: 0, version: VERSION, protocol: 1 }, null, 2) });
  });

  test("marks an older relay, one that reports no version, and another protocol, on stderr", async () => {
    expect(await health({ ok: true, version: "0.0.1", protocol: 1 })).toMatchObject({ code: 0, note: `slack relay health: the relay runs slack-hub 0.0.1, older than this one (${VERSION}) — ${UPDATE_RELAY}` });
    expect(await health({ ok: true })).toMatchObject({ code: 0, note: `slack relay health: the relay does not report its version, so it is older than this slack-hub (${VERSION}) — ${UPDATE_RELAY}` });
    expect(await health({ ok: false, version: "999.0.0", protocol: 2 })).toMatchObject({ code: 1, note: `slack relay health: the relay (slack-hub 999.0.0) speaks relay protocol 2, this slack-hub ${VERSION} speaks 1 — update this one: slack upgrade` });
    // Not an object: nothing to compare.
    expect((await health([1, 2])).note).toBeUndefined();
  });
});

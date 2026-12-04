import { afterEach, describe, expect, test, vi } from "./harness.ts";
import { Hono } from "hono";
import SlackHubWorker, { type RelayBackend, type SlackHubWorkerOptions } from "../sdk/worker.ts";
import SlackHubClient, { RelayAuthError, bearerProtocol, WS_PROTOCOL, type Doorbell, type RelayFetch } from "../sdk/client.ts";
import { relaySubscriber } from "../ts/relay.ts";

const SECRET = "synthetic-signing-secret";
const TOKEN = "synthetic-relay-token";
const workers: SlackHubWorker[] = [];
afterEach(() => { for (const worker of workers.splice(0)) worker.close(); });
function worker(options: Partial<SlackHubWorkerOptions> = {}): SlackHubWorker {
  const instance = new SlackHubWorker({ signingSecret: SECRET, token: TOKEN, ...options });
  workers.push(instance);
  return instance;
}
function event(ts = "1700000000.000001"): object {
  return { type: "event_callback", team_id: "T00000001", event: { type: "message", channel: "C00000001", ts, text: "private synthetic text" } };
}
async function signed(payload: unknown, secret = SECRET): Promise<Request> {
  const body = typeof payload === "string" ? payload : JSON.stringify(payload);
  const timestamp = String(Math.floor(Date.now() / 1000));
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const signature = await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(`v0:${timestamp}:${body}`));
  const hex = Array.from(new Uint8Array(signature), (byte) => byte.toString(16).padStart(2, "0")).join("");
  return new Request("https://relay.example/slack/events", { method: "POST", body, headers: {
    "x-slack-request-timestamp": timestamp, "x-slack-signature": `v0=${hex}`,
  } });
}
const request = (path: string, init: RequestInit = {}): Request => new Request(`https://relay.example${path}`, {
  ...init, headers: { authorization: `Bearer ${TOKEN}`, ...init.headers },
});
function clientFor(instance: SlackHubWorker, options: { token?: string } = {}): SlackHubClient {
  return new SlackHubClient({ url: "https://relay.example", token: options.token ?? TOKEN, transport: "sse",
    fetch: (input, init) => instance.fetch(new Request(input, init)) });
}

describe("portable relay SDK", () => {
  test("Hono-mounted Worker and public client receive a signed bell without message text", async () => {
    const instance = worker();
    const app = new Hono();
    app.mount("/relay", instance.fetch);
    const client = new SlackHubClient({ url: "https://relay.example/relay", token: TOKEN, transport: "sse",
      fetch: (input, init) => app.fetch(new Request(input, init)) });
    const ac = new AbortController();
    let ready!: () => void;
    const hello = new Promise<void>((resolve) => { ready = resolve; });
    const bells: Doorbell[] = [];
    const subscription = client.subscribe(undefined, ac.signal, {
      hello: (h) => { expect(h.via).toBe("sse"); ready(); },
      bell: (_, bell) => { bells.push(bell); ac.abort(); },
    });
    try {
      await hello;
      const intake = await signed(event());
      const response = await app.fetch(new Request("https://relay.example/relay/slack/events", intake));
      expect(response.status).toBe(200);
      await subscription;
      expect(bells).toEqual([{ channel: "C00000001", ts: "1700000000.000001" }]);
      expect(JSON.stringify(bells)).not.toContain("private synthetic text");
      expect((await client.health()).latest).toBe(1);
      expect(JSON.stringify(client)).not.toContain(TOKEN);
      expect(JSON.stringify(instance)).not.toContain(SECRET);
    } finally { ac.abort(); }
  });

  test("CLI transport uses the public client protocol, including replay and bounded history gaps", async () => {
    const instance = worker({ maxEvents: 2 });
    for (const ts of ["1700000001.000001", "1700000002.000001", "1700000003.000001"]) expect((await instance.fetch(await signed(event(ts)))).status).toBe(200);
    const fetcher: RelayFetch = (input, init) => instance.fetch(new Request(input, init));
    const subscribe = relaySubscriber("https://relay.example", TOKEN, 2000, { transport: "sse", fetch: fetcher });
    const ac = new AbortController();
    const got: number[] = [];
    await subscribe({ seq: 0 }, ac.signal, {
      hello: (hello) => expect(hello.gap).toBe(true),
      bell: (seq) => { got.push(seq); if (seq === 3) ac.abort(); },
    });
    expect(got).toEqual([2, 3]);
    expect(await clientFor(instance).health()).toMatchObject({ latest: 3, oldest: 2 });
  });

  test("verification, workspace filtering, challenge response and event retry deduplication", async () => {
    const instance = worker({ teamId: "T00000001" });
    expect((await instance.fetch(await signed(event(), "wrong-secret"))).status).toBe(401);
    expect((await instance.fetch(await signed({ ...event(), team_id: "T00000002" }))).status).toBe(200);
    expect((await clientFor(instance).health()).latest).toBe(0);
    const challenge = await instance.fetch(await signed({ type: "url_verification", challenge: "synthetic-challenge" }));
    expect(await challenge.text()).toBe("synthetic-challenge");
    await instance.fetch(await signed(event()));
    await instance.fetch(await signed(event()));
    const reaction = { type: "event_callback", team_id: "T00000001", event: {
      type: "reaction_added", user: "U00000001", event_ts: "1700000001.000001",
      item: { type: "message", channel: "C00000001", ts: "1700000000.000001" },
    } };
    await instance.fetch(await signed(reaction));
    await instance.fetch(await signed(reaction));
    expect((await clientFor(instance).health()).latest).toBe(2);
  });

  test("auth precedes backend access; routes and upgrade refusal are portable", async () => {
    let calls = 0;
    const backend: RelayBackend = { ring: () => { calls++; }, fetch: () => { calls++; return Response.json({ ok: true }); } };
    const instance = worker({ backend });
    expect((await instance.fetch(new Request("https://relay.example/health"))).status).toBe(401);
    expect((await instance.fetch(request("/health", { method: "POST" }))).status).toBe(405);
    expect((await instance.fetch(request("/ws"))).status).toBe(426);
    expect((await instance.fetch(request("/unknown"))).status).toBe(404);
    expect(calls).toBe(0);
    expect((await instance.fetch(request("/health"))).status).toBe(200);
    expect(calls).toBe(1);
    expect((await worker().fetch(new Request("https://relay.example/ws", { headers: {
      upgrade: "websocket", "sec-websocket-protocol": `${WS_PROTOCOL}, ${bearerProtocol(TOKEN)}`,
    } }))).status).toBe(426);
  });

  test("invalid and oversized signed bodies do not reach storage", async () => {
    const instance = worker();
    expect((await instance.fetch(new Request("https://relay.example/slack/events", { method: "POST", body: "{}" }))).status).toBe(401);
    expect((await instance.fetch(await signed("not json"))).status).toBe(400);
    const oversized = await signed(event());
    oversized.headers.set("content-length", String((1 << 20) + 1));
    expect((await instance.fetch(oversized)).status).toBe(413);
    expect((await instance.fetch(await signed("x".repeat((1 << 20) + 1)))).status).toBe(413);
    expect((await clientFor(instance).health()).latest).toBe(0);
  });

  test("memory subscriptions release slots on cancel/abort and reject excess clients", async () => {
    const instance = worker({ maxClients: 1 });
    const first = await instance.fetch(request("/stream"));
    expect((await instance.fetch(request("/stream"))).status).toBe(503);
    await first.body!.cancel();
    expect((await clientFor(instance).health()).clients).toBe(0);
    const ac = new AbortController();
    ac.abort();
    const aborted = await instance.fetch(request("/stream", { signal: ac.signal }));
    expect((await clientFor(instance).health()).clients).toBe(0);
    await aborted.body!.cancel();
  });

  test("expired bells disappear, while the high-water mark exposes a resume gap", async () => {
    const instance = worker({ retentionSec: 1 });
    await instance.fetch(await signed(event()));
    await new Promise((resolve) => setTimeout(resolve, 1050));
    expect(await clientFor(instance).health()).toMatchObject({ latest: 1, oldest: null });
    const client = clientFor(instance);
    const ac = new AbortController();
    await client.subscribe({ seq: 0 }, ac.signal, { hello: (hello) => { expect(hello.gap).toBe(true); ac.abort(); }, bell: () => { throw new Error("expired bell"); } });
  });

  test("stalled consumers are dropped within bounded memory", async () => {
    const instance = worker({ maxEvents: 1 });
    const stream = await instance.fetch(request("/stream"));
    for (let n = 1; n <= 66; n++) await instance.fetch(await signed(event(`${1700000000 + n}.000001`)));
    expect((await clientFor(instance).health()).clients).toBe(0);
    await stream.body!.cancel();
  });

  test("explicit client configuration and health errors do not inspect CLI state", async () => {
    expect(() => new SlackHubClient({ url: "file:///tmp/relay", token: TOKEN })).toThrow("http or https");
    expect(() => new SlackHubClient({ url: "https://relay.example?token=x", token: TOKEN })).toThrow("credentials");
    expect(() => new SlackHubClient({ url: "https://relay.example", token: "" })).toThrow("empty");
    expect(() => worker({ token: "" })).toThrow("empty");
    expect(() => worker({ maxEvents: 0 })).toThrow("positive integer");
    await expect(clientFor(worker(), { token: "wrong-token" }).health()).rejects.toBeInstanceOf(RelayAuthError);
    const unavailable = new SlackHubClient({ url: "https://relay.example", token: TOKEN, fetch: async () => new Response(null, { status: 503 }) });
    await expect(unavailable.health()).rejects.toThrow("HTTP 503");
    const ac = new AbortController();
    ac.abort();
    await clientFor(worker()).subscribe(undefined, ac.signal, { hello: () => { throw new Error("aborted"); }, bell: () => { throw new Error("aborted"); } });
  });

  test("the default fetch uses the host runtime and forwards cancellation", async () => {
    const instance = worker();
    const fetcher = vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => instance.fetch(new Request(String(input), init)));
    try {
      const client = new SlackHubClient({ url: "https://relay.example", token: TOKEN });
      expect((await client.health(new AbortController().signal)).ok).toBe(true);
      expect(fetcher).toHaveBeenCalledTimes(1);
    } finally { fetcher.mockRestore(); }
  });
});

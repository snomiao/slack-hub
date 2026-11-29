// Shared by the worker suite: signed Slack requests, admin calls, the Router's clock seam, and fake subrouters
// (WebSocket clients with Ed25519 keys generated here). Placeholder ids only.

import { SELF, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import type { Router } from "../src/router/do.ts";
import { type LaneStatus, linkSigningInput, toBase64url } from "../src/router/wire.ts";

export const BASE = "https://router.test";
export const ADMIN = "test-admin-token";
export const ACME_SECRET = "test-acme-secret";
export const ACME_OPS_SECRET = "test-acme-ops-secret";
export const RELAY_SECRET = "test-relay-secret";
export const S = 1000;

// The frames are JSON from the router; the tests read their fields freely.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type Frame = { v: number; op: string; [k: string]: any };

export const sleep = (ms: number): Promise<void> => new Promise((ok) => setTimeout(ok, ms));

export const routerStub = (): DurableObjectStub<Router> => env.ROUTER!.get(env.ROUTER!.idFromName("router"));
export const relayStub = (): DurableObjectStub => env.RELAY.get(env.RELAY.idFromName("relay"));

/** The test seam: move the Router's clock to `ms` (never back) and run what its alarm runs; tickAt(0) only reads the
 *  clock. Returns the router clock (ms). */
export const tickAt = (ms: number): Promise<number> => runInDurableObject(routerStub(), (o: Router) => o.tickAt(ms));

/** Move the Router's clock to `target` in steps of at most 60 s. After each step every machine in `alive` pings (as
 *  a subrouter does every 25 s), so it stays online; the others go silent. */
export async function advance(target: number, alive: Machine[] = []): Promise<number> {
  let now = await tickAt(0);
  while (now < target) {
    now = await tickAt(Math.min(target, now + 60 * S));
    await sleep(3); // the pings below must carry a later runtime timestamp than the jump
    for (const m of alive) if (!m.closed) await m.ping();
  }
  return now;
}

/** One SQL query inside the Router (or the relay) Durable Object. */
export const routerSql = <T>(q: string, ...b: (string | number | null)[]): Promise<T[]> =>
  runInDurableObject(routerStub(), (_o, state) => state.storage.sql.exec(q, ...b).toArray() as T[]);
export const relaySql = <T>(q: string): Promise<T[]> => runInDurableObject(relayStub(), (_o, state) => state.storage.sql.exec(q).toArray() as T[]);

export function adminFetch(method: string, path: string, body?: unknown, token: string | null = ADMIN): Promise<Response> {
  const headers: Record<string, string> = {};
  if (token !== null) headers.authorization = `Bearer ${token}`;
  if (body !== undefined) headers["content-type"] = "application/json";
  return SELF.fetch(`${BASE}${path}`, { method, headers, ...(body !== undefined ? { body: JSON.stringify(body) } : {}) });
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export async function admin(method: string, path: string, body?: unknown): Promise<{ status: number; body: any }> {
  const r = await adminFetch(method, path, body);
  return { status: r.status, body: await r.json() };
}

/** A Slack Events API request signed as Slack signs it (v0 HMAC-SHA256 over "v0:<ts>:<body>"). */
export async function slackPost(path: string, payload: unknown, secret: string, opts: { sig?: string } = {}): Promise<Response> {
  const body = JSON.stringify(payload);
  const ts = String(Math.floor(Date.now() / 1000));
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(secret), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const mac = await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(`v0:${ts}:${body}`));
  const sig = opts.sig ?? `v0=${[...new Uint8Array(mac)].map((b) => b.toString(16).padStart(2, "0")).join("")}`;
  return SELF.fetch(`${BASE}${path}`, {
    method: "POST", headers: { "content-type": "application/json", "x-slack-request-timestamp": ts, "x-slack-signature": sig }, body,
  });
}

let tsN = 0;
/** A fresh Slack ts. */
export const nextTs = (): string => `${1_700_000_000 + ++tsN}.000100`;

/** An event_callback carrying one message event. */
export function messageEvent(o: {
  ts: string; event_id?: string; text?: string; channel?: string; user?: string; thread_ts?: string; type?: string; team?: string; bot_id?: string;
}): unknown {
  return {
    type: "event_callback", team_id: o.team ?? "T00000001", api_app_id: "A00000001", event_id: o.event_id ?? `Ev${o.ts.replace(".", "")}`,
    authorizations: [{ is_bot: true, user_id: "U0000BOT1" }],
    event: {
      type: o.type ?? "message", channel: o.channel ?? "D00000001", ts: o.ts, text: o.text ?? "hello",
      ...(o.bot_id !== undefined ? { bot_id: o.bot_id } : { user: o.user ?? "U00000001" }),
      ...(o.thread_ts !== undefined ? { thread_ts: o.thread_ts } : {}),
    },
  };
}

export type Key = { priv: CryptoKey; pub: string };

/** A machine key as a subrouter has it: Ed25519, the public half as raw base64url (the JWK x). */
export async function keypair(): Promise<Key> {
  const kp = (await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair;
  const raw = (await crypto.subtle.exportKey("raw", kp.publicKey)) as ArrayBuffer;
  return { priv: kp.privateKey, pub: toBase64url(new Uint8Array(raw)) };
}

/** Enroll `machine` with a fresh key (admin PUT /router/machines/<m>). */
export async function enroll(machine: string): Promise<Key> {
  const key = await keypair();
  const r = await admin("PUT", `/router/machines/${machine}`, { pubkey: key.pub });
  if (r.status !== 200) throw new Error(`enroll ${machine}: ${r.status} ${JSON.stringify(r.body)}`);
  return key;
}

export const lanes = (...names: string[]): LaneStatus[] => names.map((lane) => ({ lane, health: "ready", agents: 1 }));

/** A fake subrouter: one WebSocket to /router/link. */
export class Machine {
  readonly frames: Frame[] = [];
  private readonly taken = new Set<number>();
  private pongs = 0;
  closed: { code: number; reason: string } | undefined;
  private wakers: (() => void)[] = [];

  private constructor(readonly ws: WebSocket, readonly name: string) {
    ws.addEventListener("message", (e) => {
      const d = typeof e.data === "string" ? e.data : "";
      if (d === "pong") this.pongs++;
      else this.frames.push(JSON.parse(d) as Frame);
      this.wake();
    });
    ws.addEventListener("close", (e) => {
      this.closed = { code: e.code, reason: e.reason };
      this.wake();
    });
    ws.accept();
  }

  /** Open the socket (the router sends its challenge at once). */
  static async open(name: string, protocol = "aip.v1"): Promise<Machine> {
    const res = await SELF.fetch(`${BASE}/router/link`, { headers: { upgrade: "websocket", "sec-websocket-protocol": protocol } });
    if (res.status !== 101 || !res.webSocket) throw new Error(`no upgrade: ${res.status} ${await res.text()}`);
    return new Machine(res.webSocket, name);
  }

  /** Open, sign the challenge with `key`, wait for welcome; with `serves`, send the first heartbeat (and wait until
   *  the router has handled it). */
  static async connect(name: string, key: Key, serves?: LaneStatus[]): Promise<Machine> {
    const m = await Machine.open(name);
    await m.auth(key);
    await m.take("welcome");
    if (serves) await m.heartbeat(serves);
    return m;
  }

  async auth(key: Key, as = this.name): Promise<void> {
    const ch = await this.until(() => this.frames.find((f) => f.op === "challenge"), `${this.name}: the challenge`);
    const sig = await crypto.subtle.sign({ name: "Ed25519" }, key.priv, new TextEncoder().encode(linkSigningInput(as, ch.nonce)));
    this.send({ v: 1, op: "auth", machine: as, sig: toBase64url(new Uint8Array(sig)), version: "0.1.0-test" });
  }

  send(frame: unknown): void {
    this.ws.send(typeof frame === "string" ? frame : JSON.stringify(frame));
  }

  async heartbeat(serves: LaneStatus[], jobs?: unknown[]): Promise<void> {
    this.send({ v: 1, op: "heartbeat", lanes: serves, ...(jobs ? { jobs } : {}) });
    await this.sync();
  }

  /** Wait until the router has handled every frame sent so far: an invalid frame is answered with an error, in order. */
  async sync(): Promise<void> {
    this.send({ v: 1, op: "beat" });
    const e = await this.take("error");
    if (!String(e.error).includes("frame(beat)")) throw new Error(`unexpected error frame: ${e.error}`);
  }

  receipt(key: string, status: string, extra: Record<string, unknown> = {}): Promise<void> {
    this.send({ v: 1, op: "receipt", receipt: { v: 1, key, endpoint: `ay://${this.name}/abc123`, status, at: Date.now(), ...extra } });
    return this.sync();
  }

  ack(token: string, kind: "read" | "done" | "decline"): Promise<void> {
    this.send({ v: 1, op: "ack", ack: { v: 1, token, kind, by: `ay://${this.name}/abc123`, at: Date.now() } });
    return this.sync();
  }

  /** "ping" → "pong", answered by the runtime without waking the router. */
  async ping(): Promise<void> {
    const n = this.pongs;
    this.ws.send("ping");
    await this.until(() => this.pongs > n || undefined, "pong");
  }

  /** The next frame with this op not taken yet. */
  async take(op: string, ms = 3000): Promise<Frame> {
    return this.until(() => {
      const i = this.frames.findIndex((f, j) => f.op === op && !this.taken.has(j));
      if (i < 0) return undefined;
      this.taken.add(i);
      return this.frames[i];
    }, `${this.name}: a ${op} frame (got ${this.frames.map((f) => f.op).join(",") || "none"})`, ms);
  }

  /** Every frame with this op received so far. */
  all(op: string): Frame[] {
    return this.frames.filter((f) => f.op === op);
  }

  async closedWith(ms = 3000): Promise<{ code: number; reason: string }> {
    return this.until(() => this.closed, `${this.name}: close`, ms);
  }

  close(): void {
    try {
      this.ws.close(1000, "bye");
    } catch {
      /* closed already */
    }
  }

  private wake(): void {
    const w = this.wakers;
    this.wakers = [];
    for (const f of w) f();
  }

  private async until<T>(pred: () => T | undefined, what: string, ms = 3000): Promise<T> {
    for (;;) {
      const v = pred();
      if (v !== undefined) return v;
      await new Promise<void>((ok, fail) => {
        const t = setTimeout(() => fail(new Error(`timed out waiting for ${what}`)), ms);
        this.wakers.push(() => {
          clearTimeout(t);
          ok();
        });
      });
    }
  }
}

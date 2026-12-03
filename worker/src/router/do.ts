// The Router Durable Object: a thin adapter from Cloudflare's runtime to the pure state machine in core.ts.
//
//   - SQLite (ctx.storage.sql) and transactionSync → core's `Sql` / `Tx`;
//   - hibernating WebSockets (ctx.acceptWebSocket) → core's `Link`. Per-socket auth state lives in the socket's
//     attachment, so it survives hibernation; "ping" is answered "pong" by the runtime without waking the object, and
//     a machine's liveness is max(its last frame, the runtime's last auto-response);
//   - the alarm is always set to the earliest pending deadline (core.nextDeadline, plus unauthenticated sockets'
//     30 s auth timeout); there is no fixed tick.
//
// Opt-in: it exists only where a ROUTER binding is configured (wrangler.router.jsonc). Unlike the relay it stores
// message text: routed messages only, until delivery is final, at most 7 days (core.ts).

import { DurableObject } from "cloudflare:workers";
import type { Env } from "../index.ts";
import { readLimited } from "../slack.ts";
import { admin } from "./admin.ts";
import { type IntakeResult, type Link, RouterCore, type SqlCursor, type SqlValue } from "./core.ts";
import type { IntakeEvent } from "./intake.ts";
import {
  AIP_VERSION, LINK_CLOSE, LINK_PATH, LINK_SUBPROTOCOL, MAX_FRAME_BYTES, type Mode, type T1Frame, type T2Frame, checkT2Frame, newNonce,
  verifyLinkSignature,
} from "./wire.ts";

/** Per-socket state, kept with serializeAttachment (2 KiB max; this is ~150 B). Times are the router clock (ms). */
type Attachment = {
  /** names this socket (and is the challenge it must sign) */
  nonce: string;
  opened: number;
  /** new: challenged, not authenticated yet. authed: serving `machine`. closed: replaced, revoked or closing. */
  state: "new" | "authed" | "closed";
  machine?: string;
  /** last frame received */
  lastSeen: number;
  /** its first heartbeat arrived (handshake step 6) */
  hb: boolean;
};

/** A pending handshake younger than this is never evicted to make room (a signed auth takes well under this). */
export const EVICT_AFTER_MS = 5_000;
/** No auth within this long: close 4408. */
export const AUTH_TIMEOUT_MS = 30_000;
/** Sockets at once, authenticated or not (one per machine is the norm). At the cap the oldest socket still in its
 *  handshake (and at least EVICT_AFTER_MS old) makes room, so unauthenticated sockets cannot lock machines out;
 *  authenticated ones are never evicted. */
export const MAX_SOCKETS = 64;
const ADMIN_BODY_MAX = 64 * 1024;

const att = (ws: WebSocket): Attachment | null => ws.deserializeAttachment() as Attachment | null;

export function modeOf(v: string | undefined): Mode {
  return v === "live" ? "live" : "shadow";
}

/** "8-22" / "08-22" → JST hours; anything else → the default window. */
export function daytimeOf(v: string | undefined): { start: number; end: number } | undefined {
  const m = /^(\d{1,2})-(\d{1,2})$/.exec(v ?? "");
  if (!m) return undefined;
  const start = Number(m[1]);
  const end = Number(m[2]);
  return start < end && end <= 24 ? { start, end } : undefined;
}

export class Router extends DurableObject<Env> {
  /** TEST SEAM state (tickAt): clock offsets (ms) and the real time each began, so a runtime ping timestamp maps to
   *  the router clock of its own moment. Always empty in production: the router clock is Date.now(). */
  private readonly skews: { from: number; skew: number }[] = [];
  /** The alarm time last set (router clock); undefined after a restart, until set again. */
  private armedFor: number | null | undefined;
  /** Sockets (by nonce) closed by this instance or whose close handler ran: never counted again. */
  private readonly gone = new Set<string>();

  private readonly link: Link = {
    machines: () => this.authed().map(([ws, a]) => {
      const ping = this.ctx.getWebSocketAutoResponseTimestamp(ws);
      return { machine: a.machine!, lastSeen: Math.max(a.lastSeen, ping ? this.clockAt(ping.getTime()) : 0) };
    }),
    send: (machine, frame) => {
      let sent = false;
      for (const [ws] of this.authed(machine)) sent = this.sendTo(ws, frame) || sent;
      return sent;
    },
    close: (machine, code, reason) => {
      for (const [ws] of this.authed(machine)) this.closeWs(ws, code, reason);
    },
  };

  private readonly core: RouterCore;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
    const daytime = daytimeOf(env.ROUTER_DAYTIME_JST);
    this.core = new RouterCore({
      sql: { exec: <T>(q: string, ...b: SqlValue[]) => ctx.storage.sql.exec(q, ...b) as unknown as SqlCursor<T> },
      tx: (fn) => ctx.storage.transactionSync(fn),
      link: this.link,
      mode: modeOf(env.ROUTER_MODE),
      ...(daytime ? { daytime } : {}),
    });
    this.core.init();
  }

  private get skew(): number {
    return this.skews.at(-1)?.skew ?? 0;
  }

  private now(): number {
    return Date.now() + this.skew;
  }

  /** A runtime timestamp (real ms) → the router clock at that moment. */
  private clockAt(real: number): number {
    let skew = 0;
    for (const k of this.skews) if (k.from < real) skew = k.skew;
    return real + skew;
  }

  /** Intake RPC (from the Worker's POST /slack/events/<app>): dedupe, store, route — one transaction. */
  async intake(app: string, ev: IntakeEvent): Promise<IntakeResult> {
    const now = this.now();
    this.expireAuth(now);
    const r = this.core.intake(app, ev, now);
    await this.arm(now);
    return r;
  }

  /** GET /router/link (the WebSocket) and the admin API; the Worker checked the admin bearer already. */
  override async fetch(req: Request): Promise<Response> {
    const url = new URL(req.url);
    if (url.pathname === LINK_PATH) return this.accept(req);
    let body: unknown;
    if (req.method === "PUT" || req.method === "POST") {
      const text = await readLimited(req.body, ADMIN_BODY_MAX);
      if (text === null) return Response.json({ ok: false, error: "too large" }, { status: 413 });
      try {
        body = text ? JSON.parse(text) : undefined;
      } catch {
        return Response.json({ ok: false, error: "bad json" }, { status: 400 });
      }
    }
    const now = this.now();
    this.expireAuth(now);
    this.core.tick(now);
    const r = admin(this.core, { method: req.method, path: url.pathname, query: url.searchParams, body }, now);
    await this.arm(now);
    return Response.json(r.body, { status: r.status });
  }

  private async accept(req: Request): Promise<Response> {
    const offered = (req.headers.get("sec-websocket-protocol") ?? "").split(",").map((p) => p.trim());
    if (!offered.includes(LINK_SUBPROTOCOL)) return new Response(`offer subprotocol ${LINK_SUBPROTOCOL}`, { status: 400 });
    const now = this.now();
    this.expireAuth(now);
    // `gone` only needs the nonces of sockets the runtime still lists; without this it grew with every churned socket.
    const listed = new Set(this.ctx.getWebSockets().flatMap((ws) => att(ws)?.nonce ?? []));
    for (const n of this.gone) if (!listed.has(n)) this.gone.delete(n);
    const open = this.ctx.getWebSockets().flatMap((ws) => {
      const s = att(ws);
      return s && s.state !== "closed" && !this.gone.has(s.nonce) ? [[ws, s] as const] : [];
    });
    if (open.length >= MAX_SOCKETS) {
      // Anyone who knows the URL can open sockets; only authenticated ones keep their slot.
      // Only a handshake that had time to sign is evicted: churning sockets cannot push out a machine whose signed
      // auth is in flight. With none that old the newcomer waits (503) and retries.
      const pending = open.filter(([, s]) => s.state === "new" && now - s.opened >= EVICT_AFTER_MS).sort((x, y) => x[1].opened - y[1].opened);
      if (!pending.length) return new Response("too many sockets", { status: 503 });
      this.closeWs(pending[0]![0], LINK_CLOSE.authTimeout, "room for a newer handshake");
    }
    const [client, server] = Object.values(new WebSocketPair()) as [WebSocket, WebSocket];
    this.ctx.acceptWebSocket(server);
    const a: Attachment = { nonce: newNonce(), opened: now, state: "new", lastSeen: now, hb: false };
    server.serializeAttachment(a);
    this.sendTo(server, { v: AIP_VERSION, op: "challenge", nonce: a.nonce, epoch: this.core.epoch });
    await this.arm(now);
    return new Response(null, { status: 101, webSocket: client, headers: { "sec-websocket-protocol": LINK_SUBPROTOCOL } });
  }

  override async webSocketMessage(ws: WebSocket, data: string | ArrayBuffer): Promise<void> {
    const a = att(ws);
    if (!a || a.state === "closed" || this.gone.has(a.nonce)) return;
    const now = this.now();
    const p = parseFrame(data);
    if (a.state === "new") return this.auth(ws, a, p);
    a.lastSeen = now;
    let first = false;
    if (p.frame?.op === "heartbeat" && !a.hb) first = a.hb = true;
    ws.serializeAttachment(a);
    this.expireAuth(now);
    if (!p.frame) this.sendTo(ws, { v: AIP_VERSION, op: "error", error: p.error });
    else this.core.handle(a.machine!, p.frame, now, first);
    await this.arm(now);
  }

  /** The first frame must be `auth`, signed over the challenge with the machine's enrolled key. */
  private async auth(ws: WebSocket, a: Attachment, p: { frame?: T2Frame; error: string; op?: unknown }): Promise<void> {
    if (p.op !== "auth") return this.closeWs(ws, LINK_CLOSE.authFailed, "auth required");
    const f = p.frame?.op === "auth" ? p.frame : undefined;
    const pub = f ? this.core.pubkeyOf(f.machine) : null;
    const good = f !== undefined && pub !== null && (await verifyLinkSignature(pub, f.machine, a.nonce, f.sig));
    // The socket may have closed, or another auth frame raced this one, while the signature was checked.
    const cur = att(ws);
    if (!cur || cur.state !== "new" || this.gone.has(cur.nonce) || ws.readyState !== 1 /* OPEN */) return;
    if (!good || !f) {
      this.sendTo(ws, { v: AIP_VERSION, op: "error", error: "auth failed" });
      return this.closeWs(ws, LINK_CLOSE.authFailed, "auth failed");
    }
    const now = this.now();
    Object.assign(cur, { state: "authed", machine: f.machine, lastSeen: now } satisfies Partial<Attachment>);
    ws.serializeAttachment(cur);
    // One socket per machine: the newer replaces the older.
    for (const [old, oa] of this.authed(f.machine)) if (oa.nonce !== cur.nonce) this.closeWs(old, LINK_CLOSE.replaced, "replaced");
    this.expireAuth(now);
    this.core.authenticated(f.machine, f.version, now);
    await this.arm(now);
  }

  override async webSocketClose(ws: WebSocket, code: number): Promise<void> {
    await this.closed(ws, code === 1005 || code === 1006 ? 1000 : code);
  }

  override async webSocketError(ws: WebSocket): Promise<void> {
    await this.closed(ws, 1011);
  }

  private async closed(ws: WebSocket, code: number): Promise<void> {
    const a = att(ws);
    if (a) {
      this.gone.add(a.nonce);
      // Also on the socket itself: `gone` is pruned, and an auth still verifying must not revive this socket.
      try {
        ws.serializeAttachment({ ...a, state: "closed" } satisfies Attachment);
      } catch {
        /* closed already */
      }
    }
    try {
      ws.close(code, "bye");
    } catch {
      /* already closed */
    }
    const now = this.now();
    this.expireAuth(now);
    if (a?.state === "authed") this.core.tick(now); // its machine may be offline now (q2: fail over at once)
    await this.arm(now);
  }

  override async alarm(): Promise<void> {
    this.armedFor = null;
    await this.run(this.now());
  }

  /** TEST SEAM (worker/test only; nothing in the Worker calls it): move this object's clock forward to `ms` (never
   *  back; tickAt(0) just reads it) and run exactly what the alarm runs. Returns the router clock. The offset stays,
   *  so later events (frames, intake, the real alarm, which is set `offset` earlier) see the same clock, and a
   *  runtime ping counts at the router time it happened. */
  async tickAt(ms: number): Promise<number> {
    // Refused unless the worker suite's own binding is set (worker/vitest.config.ts): a deployed Router's clock is
    // Date.now(), whatever calls this.
    if (this.env.ROUTER_TEST_SEAM !== "1") throw new Error("tickAt is a test seam (ROUTER_TEST_SEAM is not set)");
    const skew = Math.max(this.skew, ms - Date.now());
    if (skew !== this.skew) this.skews.push({ from: Date.now(), skew });
    const now = this.now();
    await this.run(now);
    return now;
  }

  private async run(now: number): Promise<void> {
    this.expireAuth(now);
    this.core.tick(now);
    await this.arm(now);
  }

  /** Close sockets that did not authenticate within AUTH_TIMEOUT_MS (checked whenever the object is awake). */
  private expireAuth(now: number): void {
    for (const ws of this.ctx.getWebSockets()) {
      const a = att(ws);
      if (a?.state === "new" && !this.gone.has(a.nonce) && now - a.opened >= AUTH_TIMEOUT_MS) this.closeWs(ws, LINK_CLOSE.authTimeout, "auth timeout");
    }
  }

  /** Set the alarm to the earliest pending deadline, or clear it. */
  private async arm(now: number): Promise<void> {
    let next = this.core.nextDeadline(now);
    for (const ws of this.ctx.getWebSockets()) {
      const a = att(ws);
      if (a?.state === "new" && !this.gone.has(a.nonce)) next = Math.min(next ?? Infinity, a.opened + AUTH_TIMEOUT_MS);
    }
    if (next === null) {
      if (this.armedFor !== null) await this.ctx.storage.deleteAlarm();
      this.armedFor = null;
      return;
    }
    const at = Math.max(next, now + 500);
    if (this.armedFor === at) return;
    await this.ctx.storage.setAlarm(at - this.skew);
    this.armedFor = at;
  }

  /** Open, authenticated sockets (of one machine). */
  private authed(machine?: string): [WebSocket, Attachment][] {
    const out: [WebSocket, Attachment][] = [];
    for (const ws of this.ctx.getWebSockets()) {
      if (ws.readyState !== WebSocket.OPEN) continue;
      const a = att(ws);
      if (a?.state === "authed" && !this.gone.has(a.nonce) && (machine === undefined || a.machine === machine)) out.push([ws, a]);
    }
    return out;
  }

  private sendTo(ws: WebSocket, frame: T1Frame): boolean {
    try {
      ws.send(JSON.stringify(frame));
      return true;
    } catch {
      this.closeWs(ws, 1011, "send failed");
      return false;
    }
  }

  private closeWs(ws: WebSocket, code: number, reason: string): void {
    const a = att(ws);
    if (a) {
      this.gone.add(a.nonce);
      try {
        ws.serializeAttachment({ ...a, state: "closed" } satisfies Attachment);
      } catch {
        /* closed already */
      }
    }
    try {
      ws.close(code, reason);
    } catch {
      /* closed already */
    }
  }
}

const enc = new TextEncoder();

/** One text frame → a validated machine frame, or the error to answer with. `op`: the op it claimed, if any. */
export function parseFrame(data: string | ArrayBuffer): { frame?: T2Frame; error: string; op?: unknown } {
  if (typeof data !== "string") return { error: "binary frames are not part of aip/1" };
  if (data.length > MAX_FRAME_BYTES || (data.length * 3 > MAX_FRAME_BYTES && enc.encode(data).length > MAX_FRAME_BYTES)) {
    return { error: `frame larger than ${MAX_FRAME_BYTES} bytes` };
  }
  let x: unknown;
  try {
    x = JSON.parse(data);
  } catch {
    return { error: "not JSON" };
  }
  const op = x && typeof x === "object" ? (x as { op?: unknown }).op : undefined;
  const errs = checkT2Frame(x);
  return errs.length ? { error: errs.join("; "), op } : { frame: x as T2Frame, error: "", op };
}

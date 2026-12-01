// aip/1 machine link: the frames between this router (tier 1) and one subrouter per machine (tier 2), with their
// validators. The subrouter lives in another repository and the two sides share no code: this file mirrors the
// "aip/1 machine link" section of that side's protocol module (plus the Envelope / Receipt / Ack it builds on), and
// both sides test the same golden frames (worker/test/fixtures/link-frames.json). Change neither the shapes nor the
// error texts here without changing them there.
//
// Pure: no Cloudflare types, so the CLI suite tests it under bun (tests/router-wire.test.ts) and the worker suite
// tests it inside workerd (worker/test/wire.test.ts).
//
// Transport: WebSocket GET /router/link, subprotocol aip.v1, one JSON object per text frame; the bare strings
// "ping"/"pong" are the keepalive (answered by the runtime). A machine answers the router's challenge with an Ed25519
// signature; the router keeps only public keys. The router addresses lanes (envelope.to = lane:<name>[@<agent id>]);
// the subrouter picks the agent and names it in the receipt.

export const AIP_VERSION = 1 as const;

export const ROLES = ["worker", "observer", "cancel"] as const;
export type Role = (typeof ROLES)[number];
/** accepted: in the agent's input. queued: held by the runtime (agent busy/blocked), delivered later, never resend.
 *  unreachable: nothing delivered. unknown: may have been delivered (no resend). rejected: refused (version, size). */
export const RECEIPT_STATUS = ["accepted", "queued", "unreachable", "unknown", "rejected"] as const;
export type ReceiptStatus = (typeof RECEIPT_STATUS)[number];
/** ready: idle. busy: mid-turn (a delivery queues). blocked: waits on a prompt. limited: usage limit. down: gone. */
export const HEALTH = ["ready", "busy", "blocked", "limited", "down", "unknown"] as const;
export type HealthState = (typeof HEALTH)[number];
export const ACK_KINDS = ["read", "done", "decline"] as const;
export type AckKind = (typeof ACK_KINDS)[number];

/** Where a message came from. */
export interface Source {
  kind: "slack";
  workspace: string;
  /** the intake app (Slack app) the router heard it through */
  app?: string;
  channel: string;
  ts: string;
  thread_ts?: string;
  permalink?: string;
  user: { id: string; name?: string; human: boolean };
}

/** router → machine (`deliver`): one message for one listener. `key` = message id + label, the idempotency key. */
export interface Envelope {
  v: typeof AIP_VERSION;
  key: string;
  id: string;
  /** lane:<name> or lane:<name>@<agent id> on the link */
  to: string;
  role: Role;
  label: string;
  attempt: number;
  src: Source;
  text: string;
  files?: string[];
  reply?: { command: string };
  /** workers only: the receipt token for `ack` */
  ack?: { token: string };
}

export interface Receipt {
  v: typeof AIP_VERSION;
  key: string;
  endpoint: string;
  status: ReceiptStatus;
  at: number;
  detail?: string;
  /** decided, nothing delivered (shadow mode) */
  shadow?: boolean;
}

export interface Ack {
  v: typeof AIP_VERSION;
  token: string;
  kind: AckKind;
  by: string;
  at: number;
  ref?: string;
}

/** A Slack message ts as the link carries it. */
export const TS = /^\d{10}\.\d{6}$/;

export const LINK_SUBPROTOCOL = "aip.v1";
export const LINK_PATH = "/router/link";
/** lane and machine names */
export const NAME = /^[a-z0-9][a-z0-9-]{0,31}$/;
export const JOB = /^[a-z0-9][a-z0-9._-]{0,63}$/;
export const CHANNEL = /^[CDG][A-Z0-9]{2,}$/;
/** a concrete lane address on the link */
export const LANE_ADDRESS = /^lane:[a-z0-9][a-z0-9-]{0,31}(?:@[0-9a-f]{6,32})?$/;
/** a worker label: group letter + failover rank */
export const LABEL = /^[a-z][1-9]$/;
export const MAX_FRAME_BYTES = 256 * 1024;
export const LINK_CLOSE = { authFailed: 4401, authTimeout: 4408, replaced: 4409 } as const;
export const MODES = ["shadow", "live"] as const;
export type Mode = (typeof MODES)[number];
export const ALERT_KINDS = ["machine.silent", "job.late", "intake.silent", "delivery.undeliverable", "lane.conflict"] as const;
export type AlertKind = (typeof ALERT_KINDS)[number];

/** the bytes a machine signs to answer a challenge (UTF-8) */
export const linkSigningInput = (machine: string, nonce: string): string => `aip/1 link\n${machine}\n${nonce}`;

/** a lane placed on a machine (welcome, directory) */
export interface LaneEntry {
  lane: string;
  cwd?: string;
}
/** a lane a machine serves now: it has at least one live agent there */
export interface LaneStatus extends LaneEntry {
  health: HealthState;
  agents: number;
}
/** "job X ran" (ok) or "job X failed" (!ok); a job is late after 3 × every_s without an ok beat */
export interface JobBeat {
  job: string;
  ok: boolean;
  at: number;
  every_s: number;
  detail?: string;
}
export interface Alert {
  kind: AlertKind;
  subject: string;
  state: "open" | "cleared";
  since: number;
  detail?: string;
}
export interface ThreadRef {
  channel: string;
  thread_ts: string;
}

/** router → machine */
export type T1Frame =
  | { v: typeof AIP_VERSION; op: "challenge"; nonce: string; epoch: string }
  | { v: typeof AIP_VERSION; op: "welcome"; machine: string; epoch: string; mode: Mode; lanes: LaneEntry[]; now: number }
  | { v: typeof AIP_VERSION; op: "deliver"; envelope: Envelope; late?: boolean }
  | { v: typeof AIP_VERSION; op: "cancel"; key: string; why: string }
  | { v: typeof AIP_VERSION; op: "directory"; lanes: LaneEntry[] }
  | { v: typeof AIP_VERSION; op: "result"; ref: string; ok: boolean; error?: string; owner?: string }
  | { v: typeof AIP_VERSION; op: "alert"; alert: Alert }
  | { v: typeof AIP_VERSION; op: "error"; error: string };

/** machine → router */
export type T2Frame =
  | { v: typeof AIP_VERSION; op: "auth"; machine: string; sig: string; version: string }
  | { v: typeof AIP_VERSION; op: "heartbeat"; lanes: LaneStatus[]; jobs?: JobBeat[] }
  | ({ v: typeof AIP_VERSION; op: "beat" } & JobBeat)
  | { v: typeof AIP_VERSION; op: "receipt"; receipt: Receipt }
  | { v: typeof AIP_VERSION; op: "ack"; ack: Ack }
  | { v: typeof AIP_VERSION; op: "claim"; id: string; lane: string; thread: ThreadRef; to?: Record<string, string>; cc?: string[] }
  | { v: typeof AIP_VERSION; op: "placement"; id: string; lane: string; cwd?: string; move?: boolean };

export const T1_OPS = ["challenge", "welcome", "deliver", "cancel", "directory", "result", "alert", "error"] as const;
export const T2_OPS = ["auth", "heartbeat", "beat", "receipt", "ack", "claim", "placement"] as const;

// ---- validators: the problems found ([] = valid). They check what this side relies on and ignore the rest
// (unknown fields are ignored, so a newer peer may send more).
type Obj = Record<string, unknown>;
const isObj = (x: unknown): x is Obj => typeof x === "object" && x !== null && !Array.isArray(x);

function base(x: unknown, what: string): { o?: Obj; errs: string[] } {
  if (!isObj(x)) return { errs: [`${what}: not an object`] };
  if (x.v !== AIP_VERSION) return { o: x, errs: [`${what}: unsupported version ${String(x.v)} (this side speaks aip/1)`] };
  return { o: x, errs: [] };
}
function need(o: Obj, k: string, type: "string" | "number" | "boolean", errs: string[], what: string): void {
  if (typeof o[k] !== type) errs.push(`${what}.${k}: want ${type}`);
}
function oneOf(o: Obj, k: string, allowed: readonly string[], errs: string[], what: string): void {
  if (!allowed.includes(o[k] as string)) errs.push(`${what}.${k}: want one of ${allowed.join("|")}`);
}
const named = (o: Obj, k: string, re: RegExp, errs: string[], what: string, desc: string): void => {
  if (typeof o[k] !== "string" || !re.test(o[k] as string)) errs.push(`${what}.${k}: want ${desc}`);
};

export function checkEnvelope(x: unknown): string[] {
  const { o, errs } = base(x, "envelope");
  if (!o || errs.length) return errs;
  for (const k of ["key", "id", "to", "label", "text"]) need(o, k, "string", errs, "envelope");
  need(o, "attempt", "number", errs, "envelope");
  oneOf(o, "role", ROLES, errs, "envelope");
  const s = o.src;
  if (!isObj(s)) errs.push("envelope.src: want an object");
  else {
    for (const k of ["workspace", "channel", "ts"]) need(s, k, "string", errs, "envelope.src");
    if (typeof s.ts === "string" && !TS.test(s.ts)) errs.push("envelope.src.ts: want a Slack ts");
    if (!isObj(s.user) || typeof s.user.id !== "string" || typeof s.user.human !== "boolean") {
      errs.push("envelope.src.user: want {id, human}");
    }
  }
  if (o.role === "worker" && (!isObj(o.ack) || typeof o.ack.token !== "string")) {
    errs.push("envelope.ack.token: a worker envelope needs a receipt token");
  }
  return errs;
}

export function checkReceipt(x: unknown): string[] {
  const { o, errs } = base(x, "receipt");
  if (!o || errs.length) return errs;
  for (const k of ["key", "endpoint"]) need(o, k, "string", errs, "receipt");
  need(o, "at", "number", errs, "receipt");
  oneOf(o, "status", RECEIPT_STATUS, errs, "receipt");
  return errs;
}

export function checkAck(x: unknown): string[] {
  const { o, errs } = base(x, "ack");
  if (!o || errs.length) return errs;
  for (const k of ["token", "by"]) need(o, k, "string", errs, "ack");
  need(o, "at", "number", errs, "ack");
  oneOf(o, "kind", ACK_KINDS, errs, "ack");
  return errs;
}

function laneEntries(x: unknown, what: string, errs: string[], status: boolean): void {
  if (!Array.isArray(x)) return void errs.push(`${what}: want an array`);
  x.forEach((e, i) => {
    const w = `${what}[${i}]`;
    if (!isObj(e)) return void errs.push(`${w}: not an object`);
    named(e, "lane", NAME, errs, w, "a lane name");
    if (e.cwd !== undefined && typeof e.cwd !== "string") errs.push(`${w}.cwd: want string`);
    if (status) {
      oneOf(e, "health", HEALTH, errs, w);
      if (!Number.isInteger(e.agents) || (e.agents as number) < 0) errs.push(`${w}.agents: want a count`);
    }
  });
}

function jobBeat(o: Obj, what: string, errs: string[]): void {
  named(o, "job", JOB, errs, what, "a job name");
  need(o, "ok", "boolean", errs, what);
  need(o, "at", "number", errs, what);
  const e = o.every_s;
  if (!Number.isInteger(e) || (e as number) < 1 || (e as number) > 604_800) errs.push(`${what}.every_s: want 1..604800 seconds`);
  if (o.detail !== undefined && (typeof o.detail !== "string" || o.detail.length > 200)) {
    errs.push(`${what}.detail: want a string of at most 200 chars`);
  }
}

function linkBase(x: unknown, ops: readonly string[]): { o?: Obj; w: string; errs: string[] } {
  const { o, errs } = base(x, "frame");
  if (!o || errs.length) return { w: "frame", errs };
  if (!ops.includes(o.op as string)) return { w: "frame", errs: [`frame.op: want one of ${ops.join("|")}`] };
  return { o, w: `frame(${String(o.op)})`, errs };
}

/** a frame the router sends (the subrouter checks what it receives; the router's tests check what it sends) */
export function checkT1Frame(x: unknown): string[] {
  const { o, w, errs } = linkBase(x, T1_OPS);
  if (!o) return errs;
  switch (o.op) {
    case "challenge":
      need(o, "nonce", "string", errs, w);
      need(o, "epoch", "string", errs, w);
      break;
    case "welcome":
      named(o, "machine", NAME, errs, w, "a machine name");
      need(o, "epoch", "string", errs, w);
      oneOf(o, "mode", MODES, errs, w);
      need(o, "now", "number", errs, w);
      laneEntries(o.lanes, `${w}.lanes`, errs, false);
      break;
    case "deliver": {
      const env = o.envelope;
      errs.push(...checkEnvelope(env).map((e) => `${w}: ${e}`));
      if (isObj(env) && env.v === AIP_VERSION) {
        named(env, "to", LANE_ADDRESS, errs, `${w}.envelope`, "lane:<name>[@<agent id>]");
        if (env.role === "cancel") errs.push(`${w}.envelope.role: want worker|observer`);
      }
      if (o.late !== undefined && typeof o.late !== "boolean") errs.push(`${w}.late: want boolean`);
      break;
    }
    case "cancel":
      need(o, "key", "string", errs, w);
      need(o, "why", "string", errs, w);
      break;
    case "directory":
      laneEntries(o.lanes, `${w}.lanes`, errs, false);
      break;
    case "result":
      need(o, "ref", "string", errs, w);
      need(o, "ok", "boolean", errs, w);
      for (const k of ["error", "owner"]) if (o[k] !== undefined && typeof o[k] !== "string") errs.push(`${w}.${k}: want string`);
      break;
    case "alert": {
      const a = o.alert;
      if (!isObj(a)) {
        errs.push(`${w}.alert: want an object`);
        break;
      }
      oneOf(a, "kind", ALERT_KINDS, errs, `${w}.alert`);
      need(a, "subject", "string", errs, `${w}.alert`);
      oneOf(a, "state", ["open", "cleared"], errs, `${w}.alert`);
      need(a, "since", "number", errs, `${w}.alert`);
      break;
    }
    case "error":
      need(o, "error", "string", errs, w);
  }
  return errs;
}

/** a frame a machine sends (the router checks what it receives) */
export function checkT2Frame(x: unknown): string[] {
  const { o, w, errs } = linkBase(x, T2_OPS);
  if (!o) return errs;
  switch (o.op) {
    case "auth":
      named(o, "machine", NAME, errs, w, "a machine name");
      need(o, "sig", "string", errs, w);
      need(o, "version", "string", errs, w);
      break;
    case "heartbeat":
      laneEntries(o.lanes, `${w}.lanes`, errs, true);
      if (o.jobs !== undefined) {
        if (!Array.isArray(o.jobs)) errs.push(`${w}.jobs: want an array`);
        else o.jobs.forEach((j, i) => (isObj(j) ? jobBeat(j, `${w}.jobs[${i}]`, errs) : errs.push(`${w}.jobs[${i}]: not an object`)));
      }
      break;
    case "beat":
      jobBeat(o, w, errs);
      break;
    case "receipt":
      errs.push(...checkReceipt(o.receipt).map((e) => `${w}: ${e}`));
      break;
    case "ack":
      errs.push(...checkAck(o.ack).map((e) => `${w}: ${e}`));
      break;
    case "claim": {
      need(o, "id", "string", errs, w);
      named(o, "lane", NAME, errs, w, "a lane name");
      const t = o.thread;
      if (!isObj(t)) errs.push(`${w}.thread: want {channel, thread_ts}`);
      else {
        named(t, "channel", CHANNEL, errs, `${w}.thread`, "a channel id");
        named(t, "thread_ts", TS, errs, `${w}.thread`, "a Slack ts");
      }
      if (o.to !== undefined) {
        if (!isObj(o.to)) errs.push(`${w}.to: want {label: lane address}`);
        else {
          for (const [l, a] of Object.entries(o.to)) {
            if (!LABEL.test(l)) errs.push(`${w}.to.${l}: want a label like b2`);
            if (typeof a !== "string" || !LANE_ADDRESS.test(a)) errs.push(`${w}.to.${l}: want lane:<name>[@<agent id>]`);
          }
        }
      }
      if (o.cc !== undefined && (!Array.isArray(o.cc) || !o.cc.every((a) => typeof a === "string" && LANE_ADDRESS.test(a)))) {
        errs.push(`${w}.cc: want lane addresses`);
      }
      break;
    }
    case "placement":
      need(o, "id", "string", errs, w);
      named(o, "lane", NAME, errs, w, "a lane name");
      if (o.cwd !== undefined && typeof o.cwd !== "string") errs.push(`${w}.cwd: want string`);
      if (o.move !== undefined && typeof o.move !== "boolean") errs.push(`${w}.move: want boolean`);
  }
  return errs;
}

// ---- encoding and the challenge signature

const enc = new TextEncoder();

/** base64url without padding, of raw bytes. */
export function toBase64url(bytes: Uint8Array): string {
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/** Raw bytes of a base64url string (padding optional), or null when it is not base64url. */
export function fromBase64url(s: string): Uint8Array<ArrayBuffer> | null {
  if (!/^[A-Za-z0-9_-]*={0,2}$/.test(s) || s.replace(/=+$/, "").length % 4 === 1) return null;
  const b64 = s.replace(/=+$/, "").replace(/-/g, "+").replace(/_/g, "/");
  const bin = atob(b64 + "===".slice((b64.length + 3) % 4));
  return Uint8Array.from(bin, (c) => c.charCodeAt(0));
}

/** An enrolled machine key: a raw 32-byte Ed25519 public key, base64url without padding (= the JWK `x`). */
export const PUBKEY = /^[A-Za-z0-9_-]{43}$/;

/** A challenge nonce: 32 random bytes, base64url. */
export function newNonce(): string {
  return toBase64url(crypto.getRandomValues(new Uint8Array(32)));
}

/** Does `sig` (base64url) sign the challenge `nonce` for `machine` under `pubkey` (raw Ed25519, base64url)?
 *  Any malformed input is simply false. */
export async function verifyLinkSignature(pubkey: string, machine: string, nonce: string, sig: string): Promise<boolean> {
  const raw = PUBKEY.test(pubkey) ? fromBase64url(pubkey) : null;
  const s = fromBase64url(sig);
  if (!raw || raw.length !== 32 || !s || s.length !== 64) return false;
  try {
    const key = await crypto.subtle.importKey("raw", raw, { name: "Ed25519" }, false, ["verify"]);
    return await crypto.subtle.verify({ name: "Ed25519" }, key, s, enc.encode(linkSigningInput(machine, nonce)));
  } catch {
    return false;
  }
}

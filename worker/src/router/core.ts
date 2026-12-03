// The Router's state machine (tier 1 of the Slack thread router), as pure logic: no Cloudflare types and no clock of
// its own, so the CLI suite drives it under bun with bun:sqlite (tests/router-core.test.ts). do.ts adapts the Durable
// Object's SQLite, transactions and hibernating WebSockets to `Sql`, `Tx` and `Link`, and passes `now` (ms) into
// every call; nothing in here reads the time itself.
//
// What it keeps (SQLite):
//   machines   enrolled public keys, liveness as last seen, the last heartbeat (for change detection)
//   lanes      the lane directory: lane → machine, cwd (+ lane_seen: each machine's last heartbeat entry per lane)
//   routes     labelled rows: (channel, thread_ts | "" = the channel default) → {label → lane address}, cc, options
//   messages   routed messages only, with their text until delivery is final, deleted 7 days after intake (q1)
//   deliveries the ledger: one row per (message, label) with its state, machine, attempts, ack token and clock
//   alerts, audit, jobs (job beats), apps (intake liveness), events (Slack event ids, for dedupe)
//
// Routing (step 1: labelled rows; there is no rule engine here). A message uses its thread's row (a claim), else the
// channel default, else it is not routed: nothing is stored. Labels are `<letter><rank>`: a letter is a broadcast
// group, the digit the failover order inside it; `fb:<letter>` is a group's fallback, `cc:<lane>` an observer.
//
// Interpretations of the step-1 contract (the spec text is quoted where it matters):
//   - "All ranks skipped → … the group waits" and "No rank left: the group is exhausted" are read together as: when a
//     pass finds nothing to send, the group is exhausted if somebody holds it (a row in accepted/queued/unknown/read/
//     timeout/shadow) — it stays open, no alert; otherwise it WAITS (one `waiting` row at its lowest retryable rank)
//     as long as some rank may be retried, so a message whose b1 went offline (or answered unreachable) while every
//     other rank was offline is replayed when a machine comes back rather than dropped (q2: "the envelope waits in
//     tier 1"). Only a group with nothing left to retry (every rank declined, or never-again) is exhausted unheld,
//     which opens delivery.undeliverable at once.
//   - A rank that ended skipped/offline/failed may be retried by a later retry pass of a waiting group; declined,
//     cancelled and the never-again states (accepted/queued/unknown/read/timeout/done/shadow) never are.
//   - Waiting groups are retried on a machine's first heartbeat after it authenticates (handshake step 6, which is when
//     its lanes are known), on any heartbeat that changes, and on placement changes, in message order.
//   - `late: true` is set on every deliver whose message is older than 60 s at send time, not only on replays.
//   - A replaced socket does not make its machine offline: the newer socket carries it (its `sent` rows are re-sent
//     after the next first heartbeat, attempt + 1).
//   - A lane placed on a machine that goes offline or stops listing it moves to another online machine that lists
//     it (heartbeats are sent only on change, so waiting for that machine's next heartbeat could wait forever).
//   - Alert `since` is the time the alert entered its current state.

import type { IntakeEvent, RoutedMessage } from "./intake.ts";
import {
  AIP_VERSION, type Ack, type AlertKind, CHANNEL, type Envelope, type JobBeat, LABEL, LANE_ADDRESS, type LaneEntry,
  type LaneStatus, type Mode, NAME, PUBKEY, type Receipt, type Source, type T1Frame, type T2Frame, TS, fromBase64url,
} from "./wire.ts";

// ---- injected seams

export type SqlValue = string | number | null;
export interface SqlCursor<T> {
  toArray(): T[];
  one(): T;
}
/** Shaped like a Durable Object's `ctx.storage.sql`. */
export interface Sql {
  exec<T = Record<string, SqlValue>>(query: string, ...bindings: SqlValue[]): SqlCursor<T>;
}
/** Runs `fn` in one SQLite transaction (a Durable Object's `ctx.storage.transactionSync`). */
export type Tx = <T>(fn: () => T) => T;
/** The machines' sockets, as the Durable Object sees them. */
export interface Link {
  /** Authenticated, open sockets: machine → its last sign of life (ms; a frame, or a runtime-answered ping). */
  machines(): { machine: string; lastSeen: number }[];
  /** Send one frame to the machine's socket; false when it has none or the send failed. */
  send(machine: string, frame: T1Frame): boolean;
  close(machine: string, code: number, reason: string): void;
}
export interface CoreOptions {
  sql: Sql;
  tx: Tx;
  link: Link;
  /** reported in welcome and /router/health (default shadow); the subrouter acts on it */
  mode?: Mode;
  /** intake.silent is evaluated only between these JST hours (default 8-22) */
  daytime?: { start: number; end: number };
}

// ---- constants (q4 clocks are the route defaults)

/** A machine is online while its last ping or frame is less than this old. */
export const LIVE_MS = 90_000;
/** machine.silent: offline for this long. */
export const SILENT_MS = 180_000;
/** A deliver whose message is older than this carries late: true. */
export const LATE_MS = 60_000;
/** Messages, their ledger rows and Slack event ids are deleted this long after intake (q1). */
export const RETAIN_MS = 7 * 86_400_000;
/** A thread route (a claimed "[lane]" root, or one set by hand) with no message for this long is dropped, and audit
 *  rows older than this are deleted: otherwise every lane-root post would leave a row forever. Channel routes stay. */
export const ROUTE_IDLE_MS = 30 * 86_400_000;
/** intake.silent: an app with no events for this long (JST daytime only). */
export const INTAKE_SILENT_MS = 6 * 3_600_000;
/** job.late: no ok beat for this many periods. */
export const JOB_LATE_PERIODS = 3;
/** Close code for a socket silent past LIVE_MS (the relay's /ws uses the same one). */
export const CLOSE_SILENT = 4010;
export const DEFAULTS = { from: "human", read_s: 120, queue_max_s: 3600, ack_s: 600, offline: "failover" } as const;
const JST_MS = 9 * 3_600_000;
const DAY_MS = 86_400_000;
/** The audit rows GET /router/lanes returns. */
export const AUDIT_ROWS = 100;
/** Envelope text above this many characters is cut, so a frame stays under the link's 256 KiB. */
export const MAX_TEXT_CHARS = 40_000;

export const STATES = [
  "waiting", "sent", "accepted", "queued", "unknown", "read", "done", "declined", "failed", "timeout", "offline", "skipped",
  "cancelled", "shadow",
] as const;
export type State = (typeof STATES)[number];
/** the group's current rank, its clock running */
const ACTIVE: ReadonlySet<string> = new Set(["sent", "accepted", "queued", "unknown", "read"]);
/** somebody has the message: a group in this state is not undeliverable */
const HOLDING: ReadonlySet<string> = new Set(["accepted", "queued", "unknown", "read", "timeout", "shadow"]);
/** never sent again */
const NEVER_AGAIN: ReadonlySet<string> = new Set(["sent", "accepted", "queued", "unknown", "read", "timeout", "done", "shadow", "declined", "cancelled"]);
/** still open: a done elsewhere in the group cancels it */
const CANCELLABLE: ReadonlySet<string> = new Set(["sent", "accepted", "queued", "unknown", "read", "timeout"]);
/** counted as open deliveries in /router/health */
const OPEN: ReadonlySet<string> = new Set(["waiting", "sent", "accepted", "queued", "unknown", "read", "timeout"]);

// ---- routes

export type Offline = "failover" | "queue";
/** One routes row: (channel, thread_ts) → labelled lane addresses and options. thread_ts "" = the channel default. */
export interface Route {
  channel: string;
  thread_ts: string;
  /** label (a1, b2) → lane:<name>[@<agent id>] */
  to: Record<string, string>;
  /** observers: lane addresses */
  cc: string[];
  /** "human", "any" or one user id */
  from: string;
  read_s: number;
  queue_max_s: number;
  ack_s: number;
  fallback?: string;
  offline: Offline;
}
export type RouteInput = Partial<Omit<Route, "channel" | "thread_ts" | "to">> & { channel: string; thread_ts?: string; to: Record<string, string> };

const USER = /^[UW][A-Z0-9]{2,}$/;
const SECONDS_MAX = 604_800;

/** Problems with an admin route row ([] = valid). */
export function checkRoute(x: unknown): string[] {
  if (!x || typeof x !== "object" || Array.isArray(x)) return ["route: want an object"];
  const r = x as Record<string, unknown>;
  const errs: string[] = [];
  if (typeof r.channel !== "string" || !CHANNEL.test(r.channel)) errs.push("route.channel: want a channel id");
  if (r.thread_ts !== undefined && r.thread_ts !== "" && (typeof r.thread_ts !== "string" || !TS.test(r.thread_ts))) {
    errs.push("route.thread_ts: want a Slack ts (or none for the channel default)");
  }
  if (!r.to || typeof r.to !== "object" || Array.isArray(r.to)) errs.push("route.to: want {label: lane address}");
  else {
    for (const [l, a] of Object.entries(r.to)) {
      if (!LABEL.test(l)) errs.push(`route.to.${l}: want a label like b2`);
      if (typeof a !== "string" || !LANE_ADDRESS.test(a)) errs.push(`route.to.${l}: want lane:<name>[@<agent id>]`);
    }
  }
  if (r.cc !== undefined && (!Array.isArray(r.cc) || !r.cc.every((a) => typeof a === "string" && LANE_ADDRESS.test(a)))) {
    errs.push("route.cc: want lane addresses");
  }
  if (r.from !== undefined && r.from !== "human" && r.from !== "any" && (typeof r.from !== "string" || !USER.test(r.from))) {
    errs.push("route.from: want human, any or a user id");
  }
  for (const k of ["read_s", "queue_max_s", "ack_s"]) {
    const v = r[k];
    if (v !== undefined && (!Number.isInteger(v) || (v as number) < 1 || (v as number) > SECONDS_MAX)) errs.push(`route.${k}: want 1..${SECONDS_MAX} seconds`);
  }
  if (r.fallback !== undefined && (typeof r.fallback !== "string" || !LANE_ADDRESS.test(r.fallback))) errs.push("route.fallback: want a lane address");
  if (r.offline !== undefined && r.offline !== "failover" && r.offline !== "queue") errs.push("route.offline: want failover|queue");
  if (!errs.length && !Object.keys(r.to as object).length && !(Array.isArray(r.cc) && r.cc.length)) errs.push("route: want at least one target (to or cc)");
  return errs;
}

function normalizeRoute(r: RouteInput): Route {
  return {
    channel: r.channel,
    thread_ts: r.thread_ts ?? "",
    to: { ...r.to },
    cc: [...new Set(r.cc ?? [])],
    from: r.from ?? DEFAULTS.from,
    read_s: r.read_s ?? DEFAULTS.read_s,
    queue_max_s: r.queue_max_s ?? DEFAULTS.queue_max_s,
    ack_s: r.ack_s ?? DEFAULTS.ack_s,
    ...(r.fallback !== undefined ? { fallback: r.fallback } : {}),
    offline: r.offline ?? DEFAULTS.offline,
  };
}

/** lane:<name>[@<pin>] → name */
export const laneOf = (address: string): string => address.slice(5).split("@")[0]!;
/** b2 → b, fb:b → b */
const grpOf = (label: string): string => (label.startsWith("fb:") ? label.slice(3) : label[0]!);

/** The group letters a route sends to, sorted. */
function lettersOf(r: Route): string[] {
  return [...new Set(Object.keys(r.to).map((l) => l[0]!))].sort();
}

type Candidate = { label: string; rank: number; address: string; lane: string };
/** A group's ranks in failover order, then its fallback (`fb:<letter>`, rank 10) unless that lane is already a rank. */
function ranksOf(r: Route, letter: string): Candidate[] {
  const ranks = Object.entries(r.to)
    .filter(([l]) => l[0] === letter)
    .map(([label, address]) => ({ label, rank: Number(label[1]), address, lane: laneOf(address) }))
    .sort((a, b) => a.rank - b.rank);
  if (r.fallback !== undefined && !ranks.some((c) => c.lane === laneOf(r.fallback!))) {
    ranks.push({ label: `fb:${letter}`, rank: 10, address: r.fallback, lane: laneOf(r.fallback) });
  }
  return ranks;
}

// ---- rows

type MachineRow = {
  machine: string; pubkey: string; revoked_at: number | null; enrolled_at: number; version: string | null; first_seen: number | null;
  last_seen: number | null; online: number; offline_since: number | null; hb: string | null;
};
type LaneRow = { lane: string; machine: string; cwd: string | null; first_seen: number; placed_at: number; prev_machine: string | null };
type SeenRow = { lane: string; machine: string; listed: number; health: string; agents: number; cwd: string | null; at: number };
type MsgRow = {
  seq: number; id: string; app: string; team: string; channel: string; ts: string; thread_ts: string | null; user: string; human: number;
  text: string | null; files: string | null; route: string; at: number; final: number; final_at: number | null;
};
type DeliveryRow = {
  msg: number; label: string; grp: string | null; rank: number; role: "worker" | "observer"; address: string; lane: string;
  machine: string | null; state: State; why: string | null; attempts: number; token: string | null; endpoint: string | null;
  status: string | null; ack: string | null; sent_at: number | null; accepted_at: number | null; deadline: number | null; at: number;
};
type AlertRow = { kind: AlertKind; subject: string; state: "open" | "cleared"; since: number; updated_at: number; detail: string | null };
type JobRow = { machine: string; job: string; ok: number; at: number; every_s: number; last_ok: number | null; first_at: number; detail: string | null };

const SCHEMA = [
  "CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT NOT NULL)",
  `CREATE TABLE IF NOT EXISTS machines (
    machine TEXT PRIMARY KEY, pubkey TEXT NOT NULL, revoked_at INTEGER, enrolled_at INTEGER NOT NULL, version TEXT,
    first_seen INTEGER, last_seen INTEGER, online INTEGER NOT NULL DEFAULT 0, offline_since INTEGER, hb TEXT
  )`,
  `CREATE TABLE IF NOT EXISTS lanes (
    lane TEXT PRIMARY KEY, machine TEXT NOT NULL, cwd TEXT, first_seen INTEGER NOT NULL, placed_at INTEGER NOT NULL, prev_machine TEXT
  )`,
  `CREATE TABLE IF NOT EXISTS lane_seen (
    lane TEXT NOT NULL, machine TEXT NOT NULL, listed INTEGER NOT NULL, health TEXT NOT NULL, agents INTEGER NOT NULL, cwd TEXT,
    at INTEGER NOT NULL, PRIMARY KEY (lane, machine)
  )`,
  "CREATE TABLE IF NOT EXISTS audit (id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, kind TEXT NOT NULL, lane TEXT, machine TEXT, detail TEXT)",
  "CREATE TABLE IF NOT EXISTS routes (channel TEXT NOT NULL, thread_ts TEXT NOT NULL, spec TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (channel, thread_ts))",
  `CREATE TABLE IF NOT EXISTS messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, app TEXT NOT NULL, team TEXT NOT NULL, channel TEXT NOT NULL,
    ts TEXT NOT NULL, thread_ts TEXT, user TEXT NOT NULL, human INTEGER NOT NULL, text TEXT, files TEXT, route TEXT NOT NULL,
    at INTEGER NOT NULL, final INTEGER NOT NULL DEFAULT 0, final_at INTEGER
  )`,
  "CREATE INDEX IF NOT EXISTS messages_at ON messages (at)",
  "CREATE INDEX IF NOT EXISTS messages_ct ON messages (channel, ts)",
  "CREATE TABLE IF NOT EXISTS events (event_id TEXT PRIMARY KEY, at INTEGER NOT NULL)",
  "CREATE INDEX IF NOT EXISTS events_at ON events (at)",
  `CREATE TABLE IF NOT EXISTS deliveries (
    msg INTEGER NOT NULL, label TEXT NOT NULL, grp TEXT, rank INTEGER NOT NULL, role TEXT NOT NULL, address TEXT NOT NULL,
    lane TEXT NOT NULL, machine TEXT, state TEXT NOT NULL, why TEXT, attempts INTEGER NOT NULL DEFAULT 0, token TEXT, endpoint TEXT,
    status TEXT, ack TEXT, sent_at INTEGER, accepted_at INTEGER, deadline INTEGER, at INTEGER NOT NULL, PRIMARY KEY (msg, label)
  )`,
  "CREATE INDEX IF NOT EXISTS deliveries_deadline ON deliveries (deadline)",
  "CREATE INDEX IF NOT EXISTS deliveries_state ON deliveries (state, machine)",
  "CREATE UNIQUE INDEX IF NOT EXISTS deliveries_token ON deliveries (token)",
  `CREATE TABLE IF NOT EXISTS alerts (
    kind TEXT NOT NULL, subject TEXT NOT NULL, state TEXT NOT NULL, since INTEGER NOT NULL, updated_at INTEGER NOT NULL, detail TEXT,
    PRIMARY KEY (kind, subject)
  )`,
  `CREATE TABLE IF NOT EXISTS jobs (
    machine TEXT NOT NULL, job TEXT NOT NULL, ok INTEGER NOT NULL, at INTEGER NOT NULL, every_s INTEGER NOT NULL, last_ok INTEGER,
    first_at INTEGER NOT NULL, detail TEXT, PRIMARY KEY (machine, job)
  )`,
  "CREATE TABLE IF NOT EXISTS apps (app TEXT PRIMARY KEY, first_at INTEGER NOT NULL, last_event INTEGER NOT NULL)",
];

export type IntakeResult = { routed: boolean; duplicate?: boolean; id?: string };
export type Result = { ok: true } | { ok: false; error: string; owner?: string };

const iso = (ms: number): string => new Date(ms).toISOString();

export class RouterCore {
  private readonly sql: Sql;
  private readonly tx: Tx;
  private readonly link: Link;
  readonly mode: Mode;
  private readonly daytime: { start: number; end: number };
  private epochValue = "";
  /** Online machines → last sign of life, as of the current call's sync(). */
  private live = new Map<string, number>();
  /** Machines a send to failed during the current call; reap() takes them offline before the call returns. */
  private readonly dead = new Set<string>();

  constructor(o: CoreOptions) {
    this.sql = o.sql;
    this.tx = o.tx;
    this.link = o.link;
    this.mode = o.mode ?? "shadow";
    this.daytime = o.daytime ?? { start: 8, end: 22 };
  }

  /** Create the tables (idempotent) and return the router epoch: names this storage, like the relay's. */
  init(epoch: () => string = () => crypto.randomUUID()): string {
    for (const q of SCHEMA) this.sql.exec(q);
    this.sql.exec("INSERT OR IGNORE INTO meta (k, v) VALUES ('epoch', ?)", epoch());
    this.epochValue = this.sql.exec<{ v: string }>("SELECT v FROM meta WHERE k = 'epoch'").one().v;
    return this.epochValue;
  }

  get epoch(): string {
    return this.epochValue;
  }

  // ======== entry points: each runs in one transaction, after sync(now)

  /** Nothing happened but time passed (the alarm), or a socket closed: liveness, clocks, alerts, retention. */
  tick(now: number): void {
    this.run(now, () => undefined);
  }

  /** The enrolled, unrevoked public key of `machine`, or null. */
  pubkeyOf(machine: string): string | null {
    return this.sql.exec<{ pubkey: string }>("SELECT pubkey FROM machines WHERE machine = ? AND revoked_at IS NULL", machine).toArray()[0]?.pubkey ?? null;
  }

  /** A machine's socket just authenticated: welcome first, then everything else. */
  authenticated(machine: string, version: string, now: number): void {
    this.tx(() => {
      this.emit(machine, {
        v: AIP_VERSION, op: "welcome", machine, epoch: this.epochValue, mode: this.mode, lanes: this.placedOn(machine), now,
      });
      this.sql.exec("UPDATE machines SET version = ? WHERE machine = ?", version.slice(0, 64), machine);
      this.sync(now);
      this.reap(now);
    });
  }

  /** A validated frame from an authenticated machine. `first`: the first heartbeat on this socket. */
  handle(machine: string, f: T2Frame, now: number, first = false): void {
    switch (f.op) {
      case "heartbeat":
        return this.heartbeat(machine, f.lanes, f.jobs ?? [], now, first);
      case "beat":
        return this.beat(machine, f, now);
      case "receipt":
        return this.receipt(machine, f.receipt, now);
      case "ack":
        return this.ack(machine, f.ack, now);
      case "claim":
        return this.claim(machine, f, now);
      case "placement":
        return this.placement(machine, f, now);
      case "auth":
        return this.run(now, () => void this.emit(machine, { v: AIP_VERSION, op: "error", error: "already authenticated" }));
    }
  }

  heartbeat(machine: string, lanes: LaneStatus[], jobs: JobBeat[], now: number, first = false): void {
    this.run(now, () => {
      for (const j of jobs) this.recordBeat(machine, j, now);
      const sorted = [...lanes].sort((a, b) => (a.lane < b.lane ? -1 : a.lane > b.lane ? 1 : 0));
      const canon = JSON.stringify(sorted.map((l) => [l.lane, l.cwd ?? null, l.health, l.agents]));
      const prev = this.machine(machine)?.hb ?? null;
      const changed = canon !== prev;
      if (changed) this.sql.exec("UPDATE machines SET hb = ? WHERE machine = ?", canon, machine);
      // An unchanged heartbeat is a no-op (no audit row). The first one after a (re)connect is evaluated anyway: the
      // machine was offline, so placements and conflicts may have changed meanwhile.
      if (changed || first) {
        const listed = new Set(sorted.map((l) => l.lane));
        const before = this.sql.exec<{ lane: string }>("SELECT lane FROM lane_seen WHERE machine = ? AND listed = 1", machine).toArray().map((r) => r.lane);
        for (const l of sorted) {
          this.sql.exec(
            `INSERT INTO lane_seen (lane, machine, listed, health, agents, cwd, at) VALUES (?, ?, 1, ?, ?, ?, ?)
             ON CONFLICT (lane, machine) DO UPDATE SET listed = 1, health = excluded.health, agents = excluded.agents, cwd = excluded.cwd, at = excluded.at`,
            l.lane, machine, l.health, l.agents, l.cwd ?? null, now,
          );
        }
        const gone = before.filter((l) => !listed.has(l));
        for (const l of gone) this.sql.exec("UPDATE lane_seen SET listed = 0, at = ? WHERE lane = ? AND machine = ?", now, l, machine);
        const dirty = new Set<string>();
        for (const l of sorted) this.placeListed(l.lane, machine, l.cwd, now, dirty);
        for (const l of gone) this.reconcileLane(l, now, dirty);
        this.evalConflicts([...listed, ...gone], now);
        this.directories(dirty);
      }
      if (changed || first) this.replay(first ? machine : null, now);
    });
  }

  beat(machine: string, b: JobBeat, now: number): void {
    this.run(now, () => this.recordBeat(machine, b, now));
  }

  receipt(machine: string, r: Receipt, now: number): void {
    this.run(now, () => {
      const hash = r.key.lastIndexOf("#");
      if (hash < 0) return;
      const msg = this.msgById(r.key.slice(0, hash));
      const row = msg && this.row(msg.seq, r.key.slice(hash + 1));
      // Only the machine the key was sent to may answer for it.
      if (!msg || !row || row.machine !== machine) return;
      const route = this.routeOf(msg);
      this.sql.exec("UPDATE deliveries SET endpoint = ?, status = ? WHERE msg = ? AND label = ?", r.endpoint.slice(0, 200), r.status, row.msg, row.label);
      const ok = r.status === "accepted" || r.status === "queued" || r.status === "unknown";
      if (row.role === "observer") {
        // No clocks, no failover: final at any receipt.
        if (row.state === "sent") this.set(row, { state: r.shadow && ok ? "shadow" : ok ? (r.status as State) : "failed", why: r.detail ?? null, deadline: null }, now);
      } else if (row.state === "sent" || row.state === "unknown" || row.state === "queued") {
        if (r.shadow && ok) {
          this.set(row, { state: "shadow", why: r.detail ?? null, deadline: null }, now);
          this.delivered(msg, row.grp!, now);
        } else if (r.status === "accepted") {
          this.set(row, { state: "accepted", accepted_at: now, deadline: now + route.ack_s * 1000 }, now);
          this.delivered(msg, row.grp!, now);
        } else if (r.status === "queued") {
          // The read clock pauses; the cap runs from the send.
          if (row.state !== "queued") this.set(row, { state: "queued", deadline: (row.sent_at ?? now) + route.queue_max_s * 1000 }, now);
          this.delivered(msg, row.grp!, now);
        } else if (r.status === "unknown") {
          // May have been delivered: the read clock keeps running.
          if (row.state === "sent") this.set(row, { state: "unknown" }, now);
          this.delivered(msg, row.grp!, now);
        } else if (row.state === "sent") {
          this.set(row, { state: "failed", why: r.detail ?? r.status, deadline: null }, now);
          this.advance(msg, row.grp!, row.rank, now);
        }
      }
      // offline / timeout / anything else: recorded above (endpoint, status), clocks untouched.
      this.checkFinal(msg, now);
    });
  }

  ack(machine: string, a: Ack, now: number): void {
    void machine; // any authenticated machine may carry an ack: the token names the delivery
    this.run(now, () => {
      const row = this.sql.exec<DeliveryRow>("SELECT * FROM deliveries WHERE token = ?", a.token).toArray()[0];
      if (!row) return;
      const msg = this.msgBySeq(row.msg)!;
      this.sql.exec("UPDATE deliveries SET ack = ? WHERE msg = ? AND label = ?", a.kind, row.msg, row.label);
      if (row.role === "observer") return; // recorded, changes nothing
      const route = this.routeOf(msg);
      if (a.kind === "read") {
        if (row.state === "sent" || row.state === "unknown" || row.state === "queued" || row.state === "accepted") {
          const from = row.accepted_at ?? now;
          this.set(row, { state: "read", accepted_at: from, deadline: from + route.ack_s * 1000 }, now);
          this.delivered(msg, row.grp!, now);
        }
      } else if (a.kind === "done") {
        if (!["done", "cancelled", "declined", "skipped", "shadow"].includes(row.state)) {
          this.set(row, { state: "done", deadline: null }, now);
          this.delivered(msg, row.grp!, now);
          // Every later rank of the group still open stands down.
          for (const r of this.groupRows(msg.seq, row.grp!)) {
            if (r.rank > row.rank && CANCELLABLE.has(r.state)) {
              if (r.machine && this.live.has(r.machine)) this.emit(r.machine, { v: AIP_VERSION, op: "cancel", key: `${msg.id}#${r.label}`, why: `${row.label} answered` });
              this.set(r, { state: "cancelled", why: `${row.label} answered`, deadline: null }, now);
            } else if (r.state === "waiting") this.set(r, { state: "skipped", why: `${row.label} answered` }, now);
          }
        }
      } else if ((ACTIVE.has(row.state) || row.state === "timeout") && msg.final !== 1) {
        // Not after final: the text is gone, a later rank would get an empty message.
        this.set(row, { state: "declined", why: "declined", deadline: null }, now);
        this.advance(msg, row.grp!, row.rank, now);
      }
      this.checkFinal(msg, now);
    });
  }

  claim(machine: string, f: Extract<T2Frame, { op: "claim" }>, now: number): void {
    this.run(now, () => {
      const lane = this.lane(f.lane);
      if (!lane || lane.machine !== machine) return this.result(machine, f.id, { ok: false, error: `lane ${f.lane} is not placed on ${machine}` });
      const { channel, thread_ts } = f.thread;
      const cur = this.route(channel, thread_ts);
      const b1 = cur?.to.b1;
      if (cur && (b1 === undefined || laneOf(b1) !== f.lane)) {
        return this.result(machine, f.id, { ok: false, error: "thread claimed", ...(b1 !== undefined ? { owner: b1 } : {}) });
      }
      const row = this.claimRow(channel, thread_ts, f.lane);
      Object.assign(row.to, f.to ?? {});
      row.cc = [...new Set([...row.cc, ...(f.cc ?? [])])];
      this.saveRoute(row, now);
      this.audit(now, "claim", f.lane, machine, `${channel}/${thread_ts}`);
      this.result(machine, f.id, { ok: true });
    });
  }

  placement(machine: string, f: Extract<T2Frame, { op: "placement" }>, now: number): void {
    this.run(now, () => {
      const cur = this.lane(f.lane);
      const dirty = new Set<string>();
      let res: Result = { ok: true };
      let conflict: string[] | undefined;
      if (!cur) {
        this.place(f.lane, machine, f.cwd ?? null, now);
        dirty.add(machine);
      } else if (cur.machine === machine) {
        if (f.cwd !== undefined && f.cwd !== cur.cwd) {
          this.sql.exec("UPDATE lanes SET cwd = ? WHERE lane = ?", f.cwd, f.lane);
          dirty.add(machine);
        }
      } else if (f.move === true || !this.live.has(cur.machine) || !this.listedBy(f.lane, cur.machine)) {
        this.move(f.lane, machine, f.cwd ?? cur.cwd, now, "lane.move");
        dirty.add(machine).add(cur.machine);
      } else {
        // Placed on another online machine that lists it: the placement stays, recorded as a conflict.
        conflict = [cur.machine, machine];
        res = { ok: false, error: `lane ${f.lane} is placed on ${cur.machine}, which lists it (send move: true to take it)` };
      }
      this.result(machine, f.id, res);
      if (conflict) this.conflict(f.lane, conflict, now);
      this.directories(dirty);
      if (dirty.size) this.replay(null, now);
    });
  }

  intake(app: string, ev: IntakeEvent, now: number): IntakeResult {
    return this.run(now, (): IntakeResult => {
      this.sql.exec(
        "INSERT INTO apps (app, first_at, last_event) VALUES (?, ?, ?) ON CONFLICT (app) DO UPDATE SET last_event = excluded.last_event",
        app, now, now,
      );
      this.clearAlert("intake.silent", app, now);
      if (ev.event_id !== undefined) {
        const fresh = this.sql.exec("INSERT OR IGNORE INTO events (event_id, at) VALUES (?, ?) RETURNING event_id", ev.event_id, now).toArray();
        if (!fresh.length) return { routed: false, duplicate: true };
      }
      const m = ev.message;
      if (!m) return { routed: false };
      const id = `slack:${m.team}/${m.channel}/${m.ts}`;
      // The same message heard twice (message + app_mention, or a retry with a new event id).
      if (this.msgById(id)) return { routed: false, duplicate: true, id };
      // A thread root "[lane] …" claims its thread for a placed lane (bot posts too: that is how lanes post roots).
      if (m.root !== undefined && m.thread_ts === undefined && this.lane(m.root) && !this.route(m.channel, m.ts)) {
        this.saveRoute(this.claimRow(m.channel, m.ts, m.root), now);
        this.audit(now, "claim.root", m.root, this.lane(m.root)!.machine, `${m.channel}/${m.ts}`);
      }
      const route = this.route(m.channel, m.thread_ts ?? m.ts) ?? this.route(m.channel, "");
      if (!route || !fromMatches(route.from, m) || (!Object.keys(route.to).length && !route.cc.length)) return { routed: false };
      // A thread route in use is not idle (ROUTE_IDLE_MS).
      this.sql.exec("UPDATE routes SET at = ? WHERE channel = ? AND thread_ts = ? AND thread_ts <> ''", now, m.channel, m.thread_ts ?? m.ts);
      const seq = this.sql.exec<{ seq: number }>(
        `INSERT INTO messages (id, app, team, channel, ts, thread_ts, user, human, text, files, route, at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING seq`,
        id, app, m.team, m.channel, m.ts, m.thread_ts ?? null, m.user, m.human ? 1 : 0, m.text,
        m.files?.length ? JSON.stringify(m.files) : null, JSON.stringify(route), now,
      ).one().seq;
      const msg = this.msgBySeq(seq)!;
      for (const letter of lettersOf(route)) this.advance(msg, letter, 0, now);
      for (const address of route.cc) this.observe(msg, `cc:${laneOf(address)}`, address, now);
      this.checkFinal(msg, now);
      return { routed: true, id };
    });
  }

  // ---- admin

  health(now: number): {
    ok: true; mode: Mode; epoch: string; machines: { machine: string; online: boolean; last_seen: number | null }[]; open_deliveries: number; alerts_open: number;
  } {
    return this.run(now, () => {
      const machines = this.sql.exec<MachineRow>("SELECT * FROM machines WHERE revoked_at IS NULL ORDER BY machine").toArray()
        .map((m) => ({ machine: m.machine, online: this.live.has(m.machine), last_seen: this.live.get(m.machine) ?? m.last_seen }));
      const open = this.sql.exec<{ n: number }>(
        `SELECT COUNT(*) AS n FROM deliveries WHERE state IN (${[...OPEN].map(() => "?").join(", ")})`, ...OPEN,
      ).one().n;
      const alerts = this.sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM alerts WHERE state = 'open'").one().n;
      return { ok: true as const, mode: this.mode, epoch: this.epochValue, machines, open_deliveries: open, alerts_open: alerts };
    });
  }

  /** Enroll a machine or rotate its key (base64url raw Ed25519). A rotation closes the socket the old key opened. */
  enroll(machine: string, pubkey: string, now: number): { ok: true; machine: string; rotated: boolean } | { ok: false; error: string } {
    if (!NAME.test(machine)) return { ok: false, error: "machine: want a machine name" };
    if (!PUBKEY.test(pubkey) || fromBase64url(pubkey)?.length !== 32) return { ok: false, error: "pubkey: want a raw Ed25519 public key, base64url (43 chars)" };
    return this.run(now, () => {
      const cur = this.machine(machine);
      if (!cur) {
        this.sql.exec("INSERT INTO machines (machine, pubkey, enrolled_at) VALUES (?, ?, ?)", machine, pubkey, now);
        this.audit(now, "machine.enroll", null, machine, null);
        return { ok: true as const, machine, rotated: false };
      }
      this.sql.exec("UPDATE machines SET pubkey = ?, revoked_at = NULL WHERE machine = ?", pubkey, machine);
      this.audit(now, "machine.rotate", null, machine, null);
      if (cur.pubkey !== pubkey && this.live.has(machine)) this.drop(machine, now, 4401, "key rotated");
      return { ok: true as const, machine, rotated: true };
    });
  }

  /** Revoke a machine's key and close its socket. false: not enrolled. */
  revoke(machine: string, now: number): boolean {
    return this.run(now, () => {
      const cur = this.machine(machine);
      if (!cur || cur.revoked_at !== null) return false;
      this.sql.exec("UPDATE machines SET revoked_at = ? WHERE machine = ?", now, machine);
      this.audit(now, "machine.revoke", null, machine, null);
      if (this.live.has(machine)) this.drop(machine, now, 4401, "revoked");
      this.clearAlert("machine.silent", machine, now, "revoked");
      for (const j of this.sql.exec<{ job: string }>("SELECT job FROM jobs WHERE machine = ?", machine).toArray()) {
        this.clearAlert("job.late", `${machine}/${j.job}`, now, "machine revoked");
      }
      return true;
    });
  }

  lanesView(): { lanes: { lane: string; machine: string; cwd: string | null; placed_at: number; prev_machine: string | null }[]; audit: { at: number; kind: string; lane: string | null; machine: string | null; detail: string | null }[] } {
    return {
      lanes: this.sql.exec<LaneRow>("SELECT * FROM lanes ORDER BY lane").toArray()
        .map((l) => ({ lane: l.lane, machine: l.machine, cwd: l.cwd, placed_at: l.placed_at, prev_machine: l.prev_machine })),
      audit: this.sql.exec<{ at: number; kind: string; lane: string | null; machine: string | null; detail: string | null }>(
        "SELECT at, kind, lane, machine, detail FROM audit ORDER BY id DESC LIMIT ?", AUDIT_ROWS,
      ).toArray(),
    };
  }

  /** Admin: seed a lane or move it (audit lane.seed). */
  seedLane(lane: string, machine: string, cwd: string | undefined, now: number): { ok: true; lane: LaneRow } | { ok: false; error: string } {
    if (!NAME.test(lane)) return { ok: false, error: "lane: want a lane name" };
    if (!NAME.test(machine)) return { ok: false, error: "machine: want a machine name" };
    return this.run(now, () => {
      if (!this.machine(machine)) return { ok: false as const, error: `machine ${machine} is not enrolled` };
      const cur = this.lane(lane);
      const dirty = new Set<string>([machine]);
      if (!cur) {
        this.sql.exec("INSERT INTO lanes (lane, machine, cwd, first_seen, placed_at) VALUES (?, ?, ?, ?, ?)", lane, machine, cwd ?? null, now, now);
      } else {
        this.sql.exec(
          "UPDATE lanes SET machine = ?, cwd = ?, placed_at = ?, prev_machine = ? WHERE lane = ?",
          machine, cwd ?? cur.cwd, cur.machine === machine ? cur.placed_at : now, cur.machine === machine ? cur.prev_machine : cur.machine, lane,
        );
        dirty.add(cur.machine);
      }
      this.audit(now, "lane.seed", lane, machine, cur && cur.machine !== machine ? `from ${cur.machine}` : null);
      this.directories(dirty);
      this.replay(null, now);
      return { ok: true as const, lane: this.lane(lane)! };
    });
  }

  putRoute(r: RouteInput, now: number): Route {
    return this.run(now, () => {
      const route = normalizeRoute(r);
      this.saveRoute(route, now);
      this.audit(now, "route.put", null, null, `${route.channel}/${route.thread_ts}`);
      return route;
    });
  }

  deleteRoute(channel: string, thread_ts: string, now: number): boolean {
    return this.run(now, () => {
      const n = this.sql.exec("DELETE FROM routes WHERE channel = ? AND thread_ts = ? RETURNING channel", channel, thread_ts).toArray().length;
      if (n) this.audit(now, "route.delete", null, null, `${channel}/${thread_ts}`);
      return n > 0;
    });
  }

  routesView(): { routes: Route[] } {
    return { routes: this.sql.exec<{ spec: string }>("SELECT spec FROM routes ORDER BY channel, thread_ts").toArray().map((r) => JSON.parse(r.spec) as Route) };
  }

  messageView(channel: string, ts: string): {
    id: string; app: string; text: string | null; final: boolean; at: number;
    deliveries: { label: string; lane: string; machine: string | null; role: string; state: State; attempts: number; endpoint: string | null; why: string | null; at: number }[];
  } | null {
    const m = this.sql.exec<MsgRow>("SELECT * FROM messages WHERE channel = ? AND ts = ? ORDER BY seq DESC LIMIT 1", channel, ts).toArray()[0];
    if (!m) return null;
    const rows = this.sql.exec<DeliveryRow>("SELECT * FROM deliveries WHERE msg = ? ORDER BY role DESC, grp, rank, label", m.seq).toArray();
    return {
      id: m.id, app: m.app, text: m.text, final: m.final === 1, at: m.at,
      deliveries: rows.map((d) => ({
        label: d.label, lane: d.lane, machine: d.machine, role: d.role, state: d.state, attempts: d.attempts, endpoint: d.endpoint, why: d.why, at: d.at,
      })),
    };
  }

  alertsView(): { alerts: { kind: AlertKind; subject: string; state: "open" | "cleared"; since: number; detail: string | null }[] } {
    return {
      alerts: this.sql.exec<AlertRow>("SELECT * FROM alerts ORDER BY state DESC, since DESC, kind, subject").toArray()
        .map((a) => ({ kind: a.kind, subject: a.subject, state: a.state, since: a.since, detail: a.detail })),
    };
  }

  /** The earliest time anything is due (a clock, a liveness or silence threshold, a beat deadline, retention); null
   *  when nothing is pending. The Durable Object's alarm is always set to this. */
  nextDeadline(now: number): number | null {
    void now;
    const c: number[] = [];
    const add = (t: number | null | undefined): void => void (t !== null && t !== undefined && c.push(t));
    add(this.sql.exec<{ t: number | null }>("SELECT MIN(deadline) AS t FROM deliveries WHERE deadline IS NOT NULL").one().t);
    for (const s of this.link.machines()) add(s.lastSeen + LIVE_MS);
    const off = this.sql.exec<{ t: number | null }>(
      `SELECT MIN(offline_since) AS t FROM machines m WHERE revoked_at IS NULL AND online = 0 AND first_seen IS NOT NULL AND offline_since IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM alerts a WHERE a.kind = 'machine.silent' AND a.subject = m.machine AND a.state = 'open')`,
    ).one().t;
    if (off !== null) add(off + SILENT_MS);
    for (const j of this.lateCandidates()) add((j.last_ok ?? j.first_at) + JOB_LATE_PERIODS * j.every_s * 1000);
    for (const a of this.sql.exec<{ last_event: number }>(
      `SELECT last_event FROM apps p WHERE NOT EXISTS (SELECT 1 FROM alerts a WHERE a.kind = 'intake.silent' AND a.subject = p.app AND a.state = 'open')`,
    ).toArray()) add(this.nextDaytime(a.last_event + INTAKE_SILENT_MS));
    for (const w of this.waitingGroups()) if (!this.isOpen("delivery.undeliverable", `${w.msg.id}#${w.grp}`)) add(w.msg.at + this.routeOf(w.msg).read_s * 1000);
    const oldest = this.sql.exec<{ t: number | null }>("SELECT MIN(at) AS t FROM messages").one().t;
    if (oldest !== null) add(oldest + RETAIN_MS);
    const oldestEvent = this.sql.exec<{ t: number | null }>("SELECT MIN(at) AS t FROM events").one().t;
    if (oldestEvent !== null) add(oldestEvent + RETAIN_MS);
    const oldestCleared = this.sql.exec<{ t: number | null }>("SELECT MIN(updated_at) AS t FROM alerts WHERE state = 'cleared'").one().t;
    if (oldestCleared !== null) add(oldestCleared + RETAIN_MS);
    const idle = this.sql.exec<{ t: number | null }>("SELECT MIN(at) AS t FROM routes WHERE thread_ts <> ''").one().t;
    if (idle !== null) add(idle + ROUTE_IDLE_MS);
    const oldestAudit = this.sql.exec<{ t: number | null }>("SELECT MIN(at) AS t FROM audit").one().t;
    if (oldestAudit !== null) add(oldestAudit + ROUTE_IDLE_MS);
    return c.length ? Math.min(...c) : null;
  }

  /** Is `ms` inside the JST daytime window intake.silent is evaluated in? */
  inDaytime(ms: number): boolean {
    return this.nextDaytime(ms) === ms;
  }

  // ======== internals

  private run<T>(now: number, fn: () => T): T {
    return this.tx(() => {
      this.sync(now);
      const out = fn();
      this.reap(now);
      return out;
    });
  }

  /** Liveness, then due clocks, alerts and retention. Runs at the start of every entry point. */
  private sync(now: number): void {
    // 1. Liveness: online while the last ping or frame is less than LIVE_MS old.
    const seen = new Map<string, number>();
    for (const s of this.link.machines()) seen.set(s.machine, Math.max(seen.get(s.machine) ?? 0, s.lastSeen));
    this.live = new Map();
    for (const [m, t] of seen) {
      if (this.pubkeyOf(m) === null) this.link.close(m, 4401, "revoked");
      else if (now - t >= LIVE_MS) this.link.close(m, CLOSE_SILENT, "silent");
      else this.live.set(m, t);
    }
    for (const m of this.sql.exec<MachineRow>("SELECT * FROM machines WHERE revoked_at IS NULL OR online = 1").toArray()) {
      const t = this.live.get(m.machine);
      if (t !== undefined) {
        if (m.online !== 1) {
          this.sql.exec(
            "UPDATE machines SET online = 1, offline_since = NULL, first_seen = COALESCE(first_seen, ?), last_seen = ? WHERE machine = ?",
            now, t, m.machine,
          );
          this.clearAlert("machine.silent", m.machine, now);
        } else if (m.last_seen === null || t > m.last_seen) this.sql.exec("UPDATE machines SET last_seen = ? WHERE machine = ?", t, m.machine);
      } else if (m.online === 1) {
        // Silent sockets went offline when they crossed LIVE_MS; a closed one, now.
        const last = seen.get(m.machine);
        this.offline(m.machine, last !== undefined ? Math.min(now, last + LIVE_MS) : now, now);
      }
    }
    // 2. Clocks, in deadline order.
    for (const d of this.sql.exec<{ msg: number; label: string }>(
      "SELECT msg, label FROM deliveries WHERE deadline IS NOT NULL AND deadline <= ? ORDER BY deadline, msg, label", now,
    ).toArray()) {
      const r = this.row(d.msg, d.label);
      if (!r || r.deadline === null || r.deadline > now) continue;
      if (!ACTIVE.has(r.state)) {
        this.sql.exec("UPDATE deliveries SET deadline = NULL WHERE msg = ? AND label = ?", r.msg, r.label);
        continue;
      }
      const msg = this.msgBySeq(r.msg)!;
      const route = this.routeOf(msg);
      const why = r.state === "queued" ? `queued past ${route.queue_max_s} s`
        : r.state === "accepted" || r.state === "read" ? `no done within ${route.ack_s} s`
        : `no receipt within ${route.read_s} s`;
      this.set(r, { state: "timeout", why, deadline: null }, now);
      this.advance(msg, r.grp!, r.rank, now);
      this.checkFinal(msg, now);
    }
    // 3. Alerts that open by themselves.
    for (const m of this.sql.exec<{ machine: string; offline_since: number }>(
      "SELECT machine, offline_since FROM machines WHERE revoked_at IS NULL AND online = 0 AND first_seen IS NOT NULL AND offline_since IS NOT NULL AND offline_since <= ?",
      now - SILENT_MS,
    ).toArray()) this.openAlert("machine.silent", m.machine, now, `offline since ${iso(m.offline_since)}`);
    for (const j of this.lateCandidates()) {
      const base = j.last_ok ?? j.first_at;
      if (now >= base + JOB_LATE_PERIODS * j.every_s * 1000) {
        this.openAlert("job.late", `${j.machine}/${j.job}`, now, j.last_ok === null ? `no ok beat since ${iso(j.first_at)}` : `last ok beat ${iso(j.last_ok)}`);
      }
    }
    if (this.inDaytime(now)) {
      for (const a of this.sql.exec<{ app: string; last_event: number }>("SELECT app, last_event FROM apps WHERE last_event <= ?", now - INTAKE_SILENT_MS).toArray()) {
        this.openAlert("intake.silent", a.app, now, `no events since ${iso(a.last_event)}`);
      }
    }
    for (const w of this.waitingGroups()) {
      if (now >= w.msg.at + this.routeOf(w.msg).read_s * 1000) this.openAlert("delivery.undeliverable", `${w.msg.id}#${w.grp}`, now, `waiting: ${w.why ?? "no rank reachable"}`);
    }
    // 4. Retention (q1): 7 days after intake, whatever the state.
    const cutoff = now - RETAIN_MS;
    for (const m of this.sql.exec<{ seq: number; id: string }>("SELECT seq, id FROM messages WHERE at <= ?", cutoff).toArray()) {
      this.sql.exec("DELETE FROM deliveries WHERE msg = ?", m.seq);
      this.sql.exec("DELETE FROM messages WHERE seq = ?", m.seq);
      for (const a of this.sql.exec<{ subject: string }>(
        "SELECT subject FROM alerts WHERE kind = 'delivery.undeliverable' AND state = 'open' AND substr(subject, 1, ?) = ?", m.id.length + 1, `${m.id}#`,
      ).toArray()) this.clearAlert("delivery.undeliverable", a.subject, now, "message expired");
    }
    this.sql.exec("DELETE FROM events WHERE at <= ?", cutoff);
    this.sql.exec("DELETE FROM alerts WHERE state = 'cleared' AND updated_at <= ?", cutoff);
    this.sql.exec("DELETE FROM routes WHERE thread_ts <> '' AND at <= ?", now - ROUTE_IDLE_MS);
    this.sql.exec("DELETE FROM audit WHERE at <= ?", now - ROUTE_IDLE_MS);
  }

  /** Take machines whose sends failed offline, until none is left (offline handling may send, and fail, again). */
  private reap(now: number): void {
    while (this.dead.size) {
      const m = this.dead.values().next().value!;
      this.dead.delete(m);
      if (this.live.has(m)) this.drop(m, now, 1011, "send failed");
    }
  }

  /** Close a machine's socket now and handle it as offline. */
  private drop(machine: string, now: number, code: number, reason: string): void {
    this.link.close(machine, code, reason);
    this.live.delete(machine);
    this.offline(machine, now, now);
  }

  /** A machine went offline (q2): its unreceipted sends fail over at once. */
  private offline(machine: string, since: number, now: number): void {
    this.sql.exec("UPDATE machines SET online = 0, offline_since = ? WHERE machine = ?", since, machine);
    for (const r of this.sql.exec<DeliveryRow>("SELECT * FROM deliveries WHERE machine = ? AND state = 'sent' ORDER BY msg, rank, label", machine).toArray()) {
      const msg = this.msgBySeq(r.msg)!;
      if (r.role === "observer") this.set(r, { state: "waiting", why: `${machine} went offline` }, now);
      else {
        this.set(r, { state: "offline", why: `${machine} went offline`, deadline: null }, now);
        this.advance(msg, r.grp!, r.rank, now);
      }
      this.checkFinal(msg, now);
    }
    const dirty = new Set<string>();
    for (const l of this.sql.exec<{ lane: string }>("SELECT lane FROM lanes WHERE machine = ?", machine).toArray()) this.reconcileLane(l.lane, now, dirty);
    this.evalConflicts(this.sql.exec<{ lane: string }>("SELECT lane FROM lane_seen WHERE machine = ? AND listed = 1", machine).toArray().map((r) => r.lane), now);
    this.directories(dirty);
  }

  private emit(machine: string, frame: T1Frame): void {
    if (!this.link.send(machine, frame)) this.dead.add(machine);
  }

  private result(machine: string, ref: string, r: Result): void {
    this.emit(machine, { v: AIP_VERSION, op: "result", ref, ...r });
  }

  // ---- routing

  /** One pass over a group's ranks after rank `after` (0: from the start): send to the first reachable one. */
  private advance(msg: MsgRow, letter: string, after: number, now: number): void {
    const route = this.routeOf(msg);
    const ranks = ranksOf(route, letter);
    let rows = this.groupMap(msg.seq, letter);
    if ([...rows.values()].some((r) => r.state === "done" || r.state === "shadow" || ACTIVE.has(r.state))) return;
    const held = [...rows.values()].some((r) => HOLDING.has(r.state));
    const why: string[] = [];
    for (const c of ranks) {
      if (c.rank <= after) continue;
      // The fallback is for a message no rank could receive at all.
      if (c.rank === 10 && held) break;
      const row = rows.get(c.label);
      if (row && NEVER_AGAIN.has(row.state)) continue;
      const v = this.reach(c.lane, route.offline);
      if ("machine" in v) return this.send(msg, c, "worker", row, v.machine, now);
      if ("wait" in v) {
        this.put(msg, c, "worker", row, { state: "waiting", why: v.why }, now);
        return;
      }
      this.put(msg, c, "worker", row, { state: "skipped", why: v.why }, now);
      why.push(`${c.label}: ${v.why}`);
    }
    // Nothing sent. Somebody holds it: exhausted, stays open, no alert.
    rows = this.groupMap(msg.seq, letter);
    if ([...rows.values()].some((r) => HOLDING.has(r.state))) return;
    // Nobody holds it: wait at the lowest rank that may be retried, else it is undeliverable.
    const retry = ranks.find((c) => {
      const r = rows.get(c.label);
      return !r || !NEVER_AGAIN.has(r.state);
    });
    if (retry) {
      const r = rows.get(retry.label);
      this.put(msg, retry, "worker", r, { state: "waiting", why: r?.why ?? why[0] ?? "no rank reachable" }, now);
    } else {
      this.openAlert("delivery.undeliverable", `${msg.id}#${letter}`, now, `no rank left (${[...rows.values()].map((r) => `${r.label} ${r.state}`).join(", ")})`);
    }
  }

  /** An observer: sent when its lane's machine is online, else waiting until it is. No clocks, no failover. */
  private observe(msg: MsgRow, label: string, address: string, now: number): void {
    const row = this.row(msg.seq, label);
    if (row && row.state !== "waiting") return;
    const c = { label, rank: 0, address, lane: laneOf(address) };
    const placed = this.lane(c.lane);
    if (placed && this.live.has(placed.machine)) return this.send(msg, c, "observer", row, placed.machine, now);
    this.put(msg, c, "observer", row, { state: "waiting", why: placed ? `${placed.machine} is offline` : `lane ${c.lane} is not placed` }, now);
  }

  private reach(lane: string, offline: Offline): { machine: string } | { wait: true; why: string } | { why: string } {
    const placed = this.lane(lane);
    if (!placed) return { why: `lane ${lane} is not placed` };
    const m = placed.machine;
    if (!this.live.has(m)) return offline === "queue" ? { wait: true, why: `${m} is offline (offline: queue)` } : { why: `${m} is offline` };
    const seen = this.sql.exec<SeenRow>("SELECT * FROM lane_seen WHERE lane = ? AND machine = ?", lane, m).toArray()[0];
    if (!seen || !seen.listed) return { why: `${m} does not list ${lane}` };
    if (seen.health === "down" || seen.health === "limited") return { why: `${lane} on ${m} is ${seen.health}` };
    return { machine: m };
  }

  private send(msg: MsgRow, c: Candidate, role: "worker" | "observer", row: DeliveryRow | undefined, machine: string, now: number): void {
    const route = this.routeOf(msg);
    const attempts = (row?.attempts ?? 0) + 1;
    const token = role === "worker" ? (row?.token ?? crypto.randomUUID()) : null;
    this.put(msg, c, role, row, {
      state: "sent", why: null, machine, attempts, token, sent_at: now, accepted_at: null, deadline: role === "worker" ? now + route.read_s * 1000 : null,
    }, now);
    // Another rank of this group that was waiting is no longer what the group waits on.
    if (role === "worker") {
      this.sql.exec(
        "UPDATE deliveries SET state = 'skipped', why = ?, at = ? WHERE msg = ? AND grp = ? AND state = 'waiting' AND label != ?",
        `${c.label} sent`, now, msg.seq, grpOf(c.label), c.label,
      );
    }
    this.emit(machine, this.deliverFrame(msg, c.label, c.address, role, attempts, token, now));
  }

  /** Re-send a `sent` row on its machine's new socket (attempt + 1, its clock unchanged). */
  private resend(msg: MsgRow, r: DeliveryRow, now: number): void {
    this.sql.exec("UPDATE deliveries SET attempts = attempts + 1, at = ? WHERE msg = ? AND label = ?", now, r.msg, r.label);
    this.emit(r.machine!, this.deliverFrame(msg, r.label, r.address, r.role, r.attempts + 1, r.token, now));
  }

  private deliverFrame(msg: MsgRow, label: string, address: string, role: "worker" | "observer", attempt: number, token: string | null, now: number): T1Frame {
    const src: Source = {
      kind: "slack", workspace: msg.team, app: msg.app, channel: msg.channel, ts: msg.ts,
      ...(msg.thread_ts !== null ? { thread_ts: msg.thread_ts } : {}),
      user: { id: msg.user, human: msg.human === 1 },
    };
    const text = msg.text ?? "";
    const envelope: Envelope = {
      v: AIP_VERSION, key: `${msg.id}#${label}`, id: msg.id, to: address, role, label, attempt, src,
      text: text.length > MAX_TEXT_CHARS ? `${text.slice(0, MAX_TEXT_CHARS)} […]` : text,
      ...(msg.files !== null ? { files: JSON.parse(msg.files) as string[] } : {}),
      ...(token !== null ? { ack: { token } } : {}),
    };
    return { v: AIP_VERSION, op: "deliver", envelope, ...(now - msg.at > LATE_MS ? { late: true } : {}) };
  }

  /** A machine's first heartbeat after it authenticated (re-send its `sent` rows), or any change: retry waiting
   *  groups and observers. In message order. */
  private replay(machine: string | null, now: number): void {
    for (const d of this.sql.exec<{ msg: number; label: string }>(
      "SELECT msg, label FROM deliveries WHERE state = 'waiting' OR (state = 'sent' AND machine = ?) ORDER BY msg, rank, label", machine,
    ).toArray()) {
      const r = this.row(d.msg, d.label);
      if (!r) continue;
      const msg = this.msgBySeq(r.msg)!;
      if (r.state === "sent" && r.machine === machine) this.resend(msg, r, now);
      else if (r.state === "waiting") {
        if (r.role === "observer") this.observe(msg, r.label, r.address, now);
        else this.advance(msg, r.grp!, 0, now);
      }
      this.checkFinal(msg, now);
    }
  }

  /** A row of the group reached somebody: its undeliverable alert (if any) clears. */
  private delivered(msg: MsgRow, grp: string, now: number): void {
    this.clearAlert("delivery.undeliverable", `${msg.id}#${grp}`, now, "delivered");
  }

  /** Final: every group done or exhausted and every observer receipted. Then the text goes (q1). */
  private checkFinal(msg: MsgRow, now: number): void {
    const cur = this.msgBySeq(msg.seq);
    if (!cur || cur.final === 1) return;
    const route = this.routeOf(cur);
    const rows = this.sql.exec<DeliveryRow>("SELECT * FROM deliveries WHERE msg = ?", cur.seq).toArray();
    for (const letter of lettersOf(route)) {
      const g = rows.filter((r) => r.grp === letter);
      if (g.some((r) => r.state === "done" || r.state === "shadow")) continue;
      if (!g.length || g.some((r) => ACTIVE.has(r.state) || r.state === "waiting")) return;
    }
    for (const address of route.cc) {
      const r = rows.find((x) => x.label === `cc:${laneOf(address)}`);
      if (!r || r.state === "sent" || r.state === "waiting") return;
    }
    this.sql.exec("UPDATE messages SET text = NULL, final = 1, final_at = ? WHERE seq = ?", now, cur.seq);
  }

  // ---- lane directory (q3: auto-allowed, recorded)

  /** Machine `m` lists `lane` in a heartbeat. */
  private placeListed(lane: string, m: string, cwd: string | undefined, now: number, dirty: Set<string>): void {
    const cur = this.lane(lane);
    if (!cur) {
      this.place(lane, m, cwd ?? null, now);
      dirty.add(m);
    } else if (cur.machine !== m && (!this.live.has(cur.machine) || !this.listedBy(lane, cur.machine))) {
      this.move(lane, m, cwd ?? cur.cwd, now, "lane.move");
      dirty.add(m).add(cur.machine);
    }
    // On m already: health only (lane_seen). On another online machine that lists it: a conflict (evalConflicts).
  }

  /** A lane whose machine is offline or no longer lists it moves to another online machine that lists it. */
  private reconcileLane(lane: string, now: number, dirty: Set<string>): void {
    const cur = this.lane(lane);
    if (!cur || (this.live.has(cur.machine) && this.listedBy(lane, cur.machine))) return;
    const to = this.sql.exec<SeenRow>("SELECT * FROM lane_seen WHERE lane = ? AND listed = 1 AND machine != ? ORDER BY at DESC, machine", lane, cur.machine)
      .toArray().find((s) => this.live.has(s.machine));
    if (!to) return;
    this.move(lane, to.machine, to.cwd ?? cur.cwd, now, "lane.move");
    dirty.add(to.machine).add(cur.machine);
  }

  /** lane.conflict: open (once per episode, with one audit row) while two online machines list the lane. */
  private evalConflicts(lanes: Iterable<string>, now: number): void {
    for (const lane of new Set(lanes)) {
      const listers = this.sql.exec<{ machine: string }>("SELECT machine FROM lane_seen WHERE lane = ? AND listed = 1 ORDER BY machine", lane).toArray()
        .map((r) => r.machine).filter((m) => this.live.has(m));
      if (listers.length > 1) this.conflict(lane, listers, now);
      else this.clearAlert("lane.conflict", lane, now, listers.length ? `only ${listers[0]} lists it` : "nobody lists it");
    }
  }

  private conflict(lane: string, machines: string[], now: number): void {
    const placed = this.lane(lane)?.machine ?? null;
    const detail = `placed on ${placed}; listed by ${machines.join(", ")}`;
    if (this.openAlert("lane.conflict", lane, now, detail)) this.audit(now, "lane.conflict", lane, placed, detail);
  }

  private place(lane: string, machine: string, cwd: string | null, now: number): void {
    this.sql.exec("INSERT INTO lanes (lane, machine, cwd, first_seen, placed_at) VALUES (?, ?, ?, ?, ?)", lane, machine, cwd, now, now);
    this.audit(now, "lane.new", lane, machine, cwd);
  }

  private move(lane: string, to: string, cwd: string | null, now: number, kind: string): void {
    const from = this.lane(lane)!.machine;
    this.sql.exec("UPDATE lanes SET machine = ?, cwd = ?, placed_at = ?, prev_machine = ? WHERE lane = ?", to, cwd, now, from, lane);
    this.audit(now, kind, lane, to, `from ${from}`);
  }

  private directories(machines: Set<string>): void {
    for (const m of machines) if (this.live.has(m)) this.emit(m, { v: AIP_VERSION, op: "directory", lanes: this.placedOn(m) });
  }

  private placedOn(machine: string): LaneEntry[] {
    return this.sql.exec<{ lane: string; cwd: string | null }>("SELECT lane, cwd FROM lanes WHERE machine = ? ORDER BY lane", machine).toArray()
      .map((l) => (l.cwd !== null ? { lane: l.lane, cwd: l.cwd } : { lane: l.lane }));
  }

  private listedBy(lane: string, machine: string): boolean {
    return this.sql.exec<{ listed: number }>("SELECT listed FROM lane_seen WHERE lane = ? AND machine = ?", lane, machine).toArray()[0]?.listed === 1;
  }

  // ---- jobs

  private recordBeat(machine: string, b: JobBeat, now: number): void {
    const at = Math.min(b.at, now);
    this.sql.exec(
      `INSERT INTO jobs (machine, job, ok, at, every_s, last_ok, first_at, detail) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT (machine, job) DO UPDATE SET ok = excluded.ok, at = excluded.at, every_s = excluded.every_s, detail = excluded.detail,
         last_ok = CASE WHEN excluded.ok = 1 THEN MAX(COALESCE(jobs.last_ok, 0), excluded.at) ELSE jobs.last_ok END`,
      machine, b.job, b.ok ? 1 : 0, at, b.every_s, b.ok ? at : null, now, b.detail?.slice(0, 200) ?? null,
    );
    if (b.ok) this.clearAlert("job.late", `${machine}/${b.job}`, now, "ok beat");
  }

  /** Jobs of enrolled machines whose job.late is not open. */
  private lateCandidates(): JobRow[] {
    return this.sql.exec<JobRow>(
      `SELECT j.* FROM jobs j JOIN machines m ON m.machine = j.machine WHERE m.revoked_at IS NULL
       AND NOT EXISTS (SELECT 1 FROM alerts a WHERE a.kind = 'job.late' AND a.subject = j.machine || '/' || j.job AND a.state = 'open')`,
    ).toArray();
  }

  // ---- alerts (state only in step 1; every change goes to the online machines as an alert frame)

  /** true when it opened now (it was not open). */
  private openAlert(kind: AlertKind, subject: string, now: number, detail: string): boolean {
    if (this.isOpen(kind, subject)) return false;
    this.sql.exec(
      `INSERT INTO alerts (kind, subject, state, since, updated_at, detail) VALUES (?, ?, 'open', ?, ?, ?)
       ON CONFLICT (kind, subject) DO UPDATE SET state = 'open', since = excluded.since, updated_at = excluded.updated_at, detail = excluded.detail`,
      kind, subject, now, now, detail,
    );
    this.broadcastAlert(kind, subject, "open", now, detail);
    return true;
  }

  private clearAlert(kind: AlertKind, subject: string, now: number, detail?: string): void {
    if (!this.isOpen(kind, subject)) return;
    this.sql.exec(
      "UPDATE alerts SET state = 'cleared', since = ?, updated_at = ?, detail = COALESCE(?, detail) WHERE kind = ? AND subject = ?",
      now, now, detail ?? null, kind, subject,
    );
    this.broadcastAlert(kind, subject, "cleared", now, detail);
  }

  private isOpen(kind: AlertKind, subject: string): boolean {
    return this.sql.exec<{ state: string }>("SELECT state FROM alerts WHERE kind = ? AND subject = ?", kind, subject).toArray()[0]?.state === "open";
  }

  private broadcastAlert(kind: AlertKind, subject: string, state: "open" | "cleared", since: number, detail: string | undefined): void {
    for (const m of this.live.keys()) {
      this.emit(m, { v: AIP_VERSION, op: "alert", alert: { kind, subject, state, since, ...(detail !== undefined ? { detail } : {}) } });
    }
  }

  /** The first instant at or after `t` inside the JST daytime window. */
  private nextDaytime(t: number): number {
    const jst = t + JST_MS;
    const day = Math.floor(jst / DAY_MS) * DAY_MS;
    const start = day + this.daytime.start * 3_600_000;
    const end = day + this.daytime.end * 3_600_000;
    if (jst < start) return start - JST_MS;
    if (jst < end) return t;
    return start + DAY_MS - JST_MS;
  }

  private waitingGroups(): { msg: MsgRow; grp: string; why: string | null }[] {
    return this.sql.exec<{ msg: number; grp: string; why: string | null }>(
      "SELECT msg, grp, MIN(why) AS why FROM deliveries WHERE state = 'waiting' AND role = 'worker' GROUP BY msg, grp ORDER BY msg, grp",
    ).toArray().flatMap((w) => {
      const msg = this.msgBySeq(w.msg);
      return msg ? [{ msg, grp: w.grp, why: w.why }] : [];
    });
  }

  // ---- rows

  private audit(now: number, kind: string, lane: string | null, machine: string | null, detail: string | null): void {
    this.sql.exec("INSERT INTO audit (at, kind, lane, machine, detail) VALUES (?, ?, ?, ?, ?)", now, kind, lane, machine, detail);
  }

  private machine(machine: string): MachineRow | undefined {
    return this.sql.exec<MachineRow>("SELECT * FROM machines WHERE machine = ?", machine).toArray()[0];
  }

  private lane(lane: string): LaneRow | undefined {
    return this.sql.exec<LaneRow>("SELECT * FROM lanes WHERE lane = ?", lane).toArray()[0];
  }

  private route(channel: string, thread_ts: string): Route | undefined {
    const r = this.sql.exec<{ spec: string }>("SELECT spec FROM routes WHERE channel = ? AND thread_ts = ?", channel, thread_ts).toArray()[0];
    return r ? (JSON.parse(r.spec) as Route) : undefined;
  }

  private saveRoute(r: Route, now: number): void {
    this.sql.exec(
      "INSERT INTO routes (channel, thread_ts, spec, at) VALUES (?, ?, ?, ?) ON CONFLICT (channel, thread_ts) DO UPDATE SET spec = excluded.spec, at = excluded.at",
      r.channel, r.thread_ts, JSON.stringify(r), now,
    );
  }

  /** A thread's row claimed for `lane`: a copy of the channel default with b1 replaced, or {b1} alone. */
  private claimRow(channel: string, thread_ts: string, lane: string): Route {
    const def = this.route(channel, "");
    const base = def ? { ...def, to: { ...def.to }, cc: [...def.cc] } : normalizeRoute({ channel, to: {} });
    return { ...base, channel, thread_ts, to: { ...base.to, b1: `lane:${lane}` } };
  }

  private routeOf(msg: MsgRow): Route {
    return JSON.parse(msg.route) as Route;
  }

  private msgById(id: string): MsgRow | undefined {
    return this.sql.exec<MsgRow>("SELECT * FROM messages WHERE id = ?", id).toArray()[0];
  }

  private msgBySeq(seq: number): MsgRow | undefined {
    return this.sql.exec<MsgRow>("SELECT * FROM messages WHERE seq = ?", seq).toArray()[0];
  }

  private row(msg: number, label: string): DeliveryRow | undefined {
    return this.sql.exec<DeliveryRow>("SELECT * FROM deliveries WHERE msg = ? AND label = ?", msg, label).toArray()[0];
  }

  private groupRows(msg: number, grp: string): DeliveryRow[] {
    return this.sql.exec<DeliveryRow>("SELECT * FROM deliveries WHERE msg = ? AND grp = ? ORDER BY rank", msg, grp).toArray();
  }

  private groupMap(msg: number, grp: string): Map<string, DeliveryRow> {
    return new Map(this.groupRows(msg, grp).map((r) => [r.label, r]));
  }

  /** Insert or update one ledger row. */
  private put(
    msg: MsgRow, c: Candidate, role: "worker" | "observer", row: DeliveryRow | undefined,
    f: Partial<Pick<DeliveryRow, "state" | "why" | "machine" | "attempts" | "token" | "sent_at" | "accepted_at" | "deadline">>, now: number,
  ): void {
    if (row) return this.set(row, f, now);
    const grp = role === "worker" ? grpOf(c.label) : null;
    this.sql.exec(
      `INSERT INTO deliveries (msg, label, grp, rank, role, address, lane, machine, state, why, attempts, token, sent_at, accepted_at, deadline, at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      msg.seq, c.label, grp, c.rank, role, c.address, c.lane, f.machine ?? null, f.state ?? "waiting", f.why ?? null, f.attempts ?? 0,
      f.token ?? null, f.sent_at ?? null, f.accepted_at ?? null, f.deadline ?? null, now,
    );
  }

  private set(
    row: DeliveryRow, f: Partial<Pick<DeliveryRow, "state" | "why" | "machine" | "attempts" | "token" | "sent_at" | "accepted_at" | "deadline">>, now: number,
  ): void {
    const keys = Object.keys(f) as (keyof typeof f)[];
    if (!keys.length) return;
    this.sql.exec(
      `UPDATE deliveries SET ${keys.map((k) => `${k} = ?`).join(", ")}, at = ? WHERE msg = ? AND label = ?`,
      ...keys.map((k) => (f[k] ?? null) as SqlValue), now, row.msg, row.label,
    );
    Object.assign(row, f);
  }
}

function fromMatches(from: string, m: RoutedMessage): boolean {
  if (m.self) return false; // the receiving app's own posts are never delivered
  if (from === "human") return m.human;
  if (from === "any") return true;
  return m.user === from;
}


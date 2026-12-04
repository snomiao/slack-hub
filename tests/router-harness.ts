// Drives the Router's pure core (worker/src/router/core.ts) under bun: bun:sqlite behind the `Sql` interface, and a
// fake link standing in for the Durable Object's sockets. Bun-only (bun:sqlite), so the router-*.test.ts files that
// use it are excluded from the vitest pass (vitest.config.ts).

import { Database } from "bun:sqlite";
import { type Link, RouterCore, type Sql, type SqlCursor, type SqlValue, type Tx } from "../worker/src/router/core.ts";
import type { RoutedMessage } from "../worker/src/router/intake.ts";
import type { Envelope, HealthState, LaneStatus, Mode, T1Frame } from "../worker/src/router/wire.ts";

/** bun:sqlite as the Durable Object's ctx.storage.sql + transactionSync. */
export function memorySql(): { sql: Sql; tx: Tx; db: Database } {
  const db = new Database(":memory:");
  const sql: Sql = {
    exec<T>(q: string, ...b: SqlValue[]): SqlCursor<T> {
      const rows = db.query(q).all(...b) as T[];
      return {
        toArray: () => rows,
        one: () => {
          if (rows.length !== 1) throw new Error(`expected exactly one row, got ${rows.length}`);
          return rows[0]!;
        },
      };
    },
  };
  const tx: Tx = <T>(fn: () => T): T => (db.transaction(fn) as unknown as () => T)();
  return { sql, tx, db };
}

/** The machines' sockets: `lastSeen` per open socket, every frame sent, every close. */
export class FakeLink implements Link {
  readonly open = new Map<string, number>();
  readonly out: { machine: string; frame: T1Frame }[] = [];
  readonly closed: { machine: string; code: number; reason: string }[] = [];
  /** sends to these machines fail (a socket that died under us) */
  readonly failing = new Set<string>();
  machines(): { machine: string; lastSeen: number }[] {
    return [...this.open].map(([machine, lastSeen]) => ({ machine, lastSeen }));
  }
  send(machine: string, frame: T1Frame): boolean {
    if (!this.open.has(machine) || this.failing.has(machine)) return false;
    this.out.push({ machine, frame });
    return true;
  }
  close(machine: string, code: number, reason: string): void {
    this.open.delete(machine);
    this.closed.push({ machine, code, reason });
  }
}

/** Mon 2026-01-05 12:00 JST: inside the default daytime window. */
export const T0 = Date.UTC(2026, 0, 5, 3, 0, 0);
export const S = 1000;
export const MIN = 60 * S;
export const HOUR = 60 * MIN;
export const DAY = 24 * HOUR;
/** A raw 32-byte Ed25519 public key, base64url: only its shape matters to the core. */
export const PUB = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";

export const lanes = (...names: (string | [string, HealthState])[]): LaneStatus[] =>
  names.map((n) => (typeof n === "string" ? { lane: n, health: "ready", agents: 1 } : { lane: n[0], health: n[1], agents: 1 }));

let tsN = 0;
/** A fresh Slack ts (10.6 digits). */
export const nextTs = (): string => `${1_700_000_000 + ++tsN}.000100`;

export const human = (o: Partial<RoutedMessage> = {}): RoutedMessage => ({
  team: "T00000001", channel: "D00000001", ts: nextTs(), user: "U00000001", human: true, bot: false, self: false, text: "hello", ...o,
});

/** One router core on a fresh database, with a clock and machines that ping while connected. */
export class Rig {
  now = T0;
  readonly link = new FakeLink();
  readonly core: RouterCore;
  readonly db: Database;
  /** machines whose subrouter keeps pinging (their lastSeen follows the clock) */
  readonly pinging = new Set<string>();

  constructor(o: { mode?: Mode; daytime?: { start: number; end: number } } = {}) {
    const { sql, tx, db } = memorySql();
    this.db = db;
    this.core = new RouterCore({ sql, tx, link: this.link, ...o });
    this.core.init(() => "e1");
  }

  /** Move the clock (connected machines keep pinging) and run what the alarm runs. */
  tick(ms: number): void {
    this.at(ms);
    this.core.tick(ms);
  }

  /** Move the clock without running anything. */
  at(ms: number): number {
    this.now = ms;
    for (const m of this.pinging) this.link.open.set(m, ms);
    return ms;
  }

  enroll(...machines: string[]): void {
    for (const m of machines) this.core.enroll(m, PUB, this.now);
  }

  /** A machine's subrouter connects and authenticates; with `serves`, its first heartbeat follows. */
  connect(machine: string, serves?: LaneStatus[]): void {
    if (this.core.pubkeyOf(machine) === null) this.enroll(machine);
    this.link.open.set(machine, this.now);
    this.pinging.add(machine);
    this.core.authenticated(machine, "0.1.0", this.now);
    if (serves) this.core.heartbeat(machine, serves, [], this.now, true);
  }

  /** Its socket closes (the Durable Object's close handler runs a tick). */
  disconnect(machine: string): void {
    this.link.open.delete(machine);
    this.pinging.delete(machine);
    this.core.tick(this.now);
  }

  /** It stops pinging; its socket stays open until the router notices. */
  silence(machine: string): void {
    this.pinging.delete(machine);
  }

  route(r: Parameters<RouterCore["putRoute"]>[0]): void {
    this.core.putRoute(r, this.now);
  }

  intake(m: RoutedMessage, eventId?: string, app = "acme"): ReturnType<RouterCore["intake"]> {
    return this.core.intake(app, { ...(eventId !== undefined ? { event_id: eventId } : {}), message: m }, this.now);
  }

  frames(machine?: string): T1Frame[] {
    return this.link.out.filter((o) => machine === undefined || o.machine === machine).map((o) => o.frame);
  }

  delivers(machine?: string): (Envelope & { late?: boolean })[] {
    return this.frames(machine).flatMap((f) => (f.op === "deliver" ? [{ ...f.envelope, ...(f.late !== undefined ? { late: f.late } : {}) }] : []));
  }

  ops(machine?: string): string[] {
    return this.frames(machine).map((f) => f.op);
  }

  clear(): void {
    this.link.out.length = 0;
  }

  receipt(machine: string, key: string, status: "accepted" | "queued" | "unreachable" | "unknown" | "rejected", extra: { shadow?: boolean; detail?: string } = {}): void {
    this.core.receipt(machine, { v: 1, key, endpoint: `ay://${machine}/abc123`, status, at: this.now, ...extra }, this.now);
  }

  ack(machine: string, token: string, kind: "read" | "done" | "decline"): void {
    this.core.ack(machine, { v: 1, token, kind, by: `ay://${machine}/abc123`, at: this.now }, this.now);
  }

  /** The ledger of the message at channel/ts: label → state. */
  ledger(channel: string, ts: string): Record<string, string> {
    const v = this.core.messageView(channel, ts);
    return Object.fromEntries((v?.deliveries ?? []).map((d) => [d.label, d.state]));
  }

  alert(kind: string, subject: string): string | undefined {
    return this.core.alertsView().alerts.find((a) => a.kind === kind && a.subject === subject)?.state;
  }

  audit(kind?: string): { kind: string; lane: string | null; machine: string | null; detail: string | null }[] {
    return this.core.lanesView().audit.filter((a) => kind === undefined || a.kind === kind).reverse()
      .map(({ kind: k, lane, machine, detail }) => ({ kind: k, lane, machine, detail }));
  }

  count(table: string): number {
    return (this.db.query(`SELECT COUNT(*) AS n FROM ${table}`).get() as { n: number }).n;
  }
}

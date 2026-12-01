// The Router's lane directory (q3: new and moved lanes auto-allowed, only recorded), claims, alerts (evaluated with
// no inbound request, as the alarm runs them) and the admin API's shapes. Bun-only (bun:sqlite).

import { describe, test, expect } from "./harness.ts";
import { DAY, HOUR, MIN, PUB, Rig, S, T0, human, lanes, nextTs } from "./router-harness.ts";
import { admin } from "../worker/src/router/admin.ts";
import { INTAKE_SILENT_MS, SILENT_MS, checkRoute } from "../worker/src/router/core.ts";
import { checkT1Frame } from "../worker/src/router/wire.ts";

const D = "D00000001";

describe("lane directory (q3)", () => {
  test("a first heartbeat places its lanes (lane.new); the same heartbeat again writes no audit row", () => {
    const r = new Rig();
    r.connect("m1");
    r.core.heartbeat("m1", [{ lane: "alpha", cwd: "/w/alpha", health: "ready", agents: 1 }], [], r.now, true);
    expect(r.core.lanesView().lanes).toEqual([{ lane: "alpha", machine: "m1", cwd: "/w/alpha", placed_at: T0, prev_machine: null }]);
    expect(r.audit("lane.new")).toEqual([{ kind: "lane.new", lane: "alpha", machine: "m1", detail: "/w/alpha" }]);
    const rows = r.audit().length;
    r.core.heartbeat("m1", [{ lane: "alpha", cwd: "/w/alpha", health: "ready", agents: 1 }], [], r.now);
    r.core.heartbeat("m1", [{ lane: "alpha", cwd: "/w/alpha", health: "busy", agents: 2 }], [], r.now); // health only
    expect(r.audit().length).toBe(rows);
    expect(r.frames("m1").filter((f) => f.op === "directory")).toEqual([{ v: 1, op: "directory", lanes: [{ lane: "alpha", cwd: "/w/alpha" }] }]);
  });

  test("welcome names the lanes placed on the machine, the mode and the epoch", () => {
    const r = new Rig({ mode: "live" });
    r.connect("m1", lanes("alpha", "beta"));
    r.clear();
    r.at(T0 + 5 * S);
    r.core.authenticated("m1", "0.2.0", r.now);
    const [w] = r.frames("m1");
    expect(w).toEqual({ v: 1, op: "welcome", machine: "m1", epoch: "e1", mode: "live", lanes: [{ lane: "alpha" }, { lane: "beta" }], now: T0 + 5 * S });
    expect(checkT1Frame(w)).toEqual([]);
  });

  test("a lane moves when its machine is offline (lane.move), and the directory goes to the machines affected", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes());
    r.disconnect("m1");
    r.clear();
    r.core.heartbeat("m2", lanes("alpha"), [], r.now);
    expect(r.core.lanesView().lanes[0]).toMatchObject({ lane: "alpha", machine: "m2", prev_machine: "m1" });
    expect(r.audit("lane.move")).toEqual([{ kind: "lane.move", lane: "alpha", machine: "m2", detail: "from m1" }]);
    expect(r.frames("m2")).toEqual([{ v: 1, op: "directory", lanes: [{ lane: "alpha" }] }]);
    expect(r.frames("m1")).toEqual([]); // offline: nothing to send it
  });

  test("a lane moves when its machine no longer lists it", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes());
    r.core.heartbeat("m1", lanes(), [], r.now);
    expect(r.core.lanesView().lanes[0]?.machine).toBe("m1"); // nobody else lists it yet
    r.clear();
    r.core.heartbeat("m2", lanes("alpha"), [], r.now);
    expect(r.core.lanesView().lanes[0]).toMatchObject({ machine: "m2", prev_machine: "m1" });
    expect(r.ops("m1")).toEqual(["directory"]);
    expect(r.frames("m1")[0]).toEqual({ v: 1, op: "directory", lanes: [] });
  });

  test("two online machines list it: the placement stays, one lane.conflict audit row and alert per episode", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes("alpha"));
    r.core.heartbeat("m2", lanes(["alpha", "busy"]), [], r.now);
    r.core.heartbeat("m1", lanes(["alpha", "busy"]), [], r.now);
    expect(r.core.lanesView().lanes[0]?.machine).toBe("m1");
    expect(r.audit("lane.conflict")).toHaveLength(1);
    expect(r.alert("lane.conflict", "alpha")).toBe("open");
    expect(r.frames("m1").filter((f) => f.op === "alert")).toHaveLength(1);
    // Only one machine lists it: cleared. A second episode is a second audit row.
    r.core.heartbeat("m2", lanes(), [], r.now);
    expect(r.alert("lane.conflict", "alpha")).toBe("cleared");
    r.core.heartbeat("m2", lanes("alpha"), [], r.now);
    expect(r.audit("lane.conflict")).toHaveLength(2);
  });

  test("the conflict clears when one of the two machines goes offline, and the lane follows the one left", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes("alpha"));
    r.disconnect("m1");
    expect(r.alert("lane.conflict", "alpha")).toBe("cleared");
    expect(r.core.lanesView().lanes[0]).toMatchObject({ machine: "m2", prev_machine: "m1" });
  });

  test("placement: new (lane.new), refused while another online machine lists it, move: true takes it", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes());
    r.clear();
    r.core.placement("m2", { v: 1, op: "placement", id: "p1", lane: "delta", cwd: "/w/delta" }, r.now);
    expect(r.frames("m2")).toEqual([
      { v: 1, op: "result", ref: "p1", ok: true },
      { v: 1, op: "directory", lanes: [{ lane: "delta", cwd: "/w/delta" }] },
    ]);
    expect(r.audit("lane.new").map((a) => a.lane)).toEqual(["alpha", "delta"]);
    r.clear();
    r.core.placement("m2", { v: 1, op: "placement", id: "p2", lane: "alpha" }, r.now);
    expect(r.frames("m2")[0]).toMatchObject({ op: "result", ref: "p2", ok: false });
    expect(r.core.lanesView().lanes.find((l) => l.lane === "alpha")?.machine).toBe("m1");
    r.clear();
    r.core.placement("m2", { v: 1, op: "placement", id: "p3", lane: "alpha", move: true }, r.now);
    expect(r.frames("m2")[0]).toEqual({ v: 1, op: "result", ref: "p3", ok: true });
    expect(r.core.lanesView().lanes.find((l) => l.lane === "alpha")).toMatchObject({ machine: "m2", prev_machine: "m1" });
    expect(r.frames("m1")).toEqual([{ v: 1, op: "directory", lanes: [] }]);
    expect(r.audit("lane.move")).toHaveLength(1);
  });

  test("admin seed (lane.seed) moves a lane and waiting deliveries follow it", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes("alpha")); // a conflict: alpha stays on m1
    r.route({ channel: D, to: { b1: "lane:alpha" } });
    r.core.heartbeat("m1", lanes(["alpha", "limited"]), [], r.now); // still listed on m1, so it does not move by itself
    const m = human();
    r.intake(m);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "waiting" });
    expect(r.core.seedLane("alpha", "m2", "/w/alpha", r.now)).toMatchObject({ ok: true, lane: { lane: "alpha", machine: "m2", cwd: "/w/alpha" } });
    expect(r.audit("lane.seed")).toEqual([{ kind: "lane.seed", lane: "alpha", machine: "m2", detail: "from m1" }]);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent" });
    expect(r.delivers("m2").map((e) => e.label)).toEqual(["b1"]);
    expect(r.core.seedLane("alpha", "m9", undefined, r.now)).toEqual({ ok: false, error: "machine m9 is not enrolled" });
  });
});

describe("claims", () => {
  test("claim: ok for a lane placed on the caller; ok:false for a lane placed elsewhere or a thread another lane owns", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes("beta"));
    r.route({ channel: D, to: { b1: "lane:gamma", b2: "lane:delta" }, cc: ["lane:gamma"], read_s: 60 });
    r.clear();
    const t1 = nextTs();
    r.core.claim("m1", { v: 1, op: "claim", id: "c1", lane: "alpha", thread: { channel: D, thread_ts: t1 }, to: { c1: "lane:beta" }, cc: ["lane:beta"] }, r.now);
    expect(r.frames("m1")).toEqual([{ v: 1, op: "result", ref: "c1", ok: true }]);
    expect(r.core.routesView().routes.find((x) => x.thread_ts === t1)).toEqual({
      channel: D, thread_ts: t1, to: { b1: "lane:alpha", b2: "lane:delta", c1: "lane:beta" }, cc: ["lane:gamma", "lane:beta"],
      from: "human", read_s: 60, queue_max_s: 3600, ack_s: 600, offline: "failover",
    });
    expect(r.audit("claim")).toEqual([{ kind: "claim", lane: "alpha", machine: "m1", detail: `${D}/${t1}` }]);
    // The same lane again: allowed (the row is rebuilt).
    r.core.claim("m1", { v: 1, op: "claim", id: "c2", lane: "alpha", thread: { channel: D, thread_ts: t1 } }, r.now);
    expect(r.frames("m1").at(-1)).toEqual({ v: 1, op: "result", ref: "c2", ok: true });
    // A lane placed elsewhere.
    r.core.claim("m2", { v: 1, op: "claim", id: "c3", lane: "alpha", thread: { channel: D, thread_ts: nextTs() } }, r.now);
    expect(r.frames("m2").at(-1)).toEqual({ v: 1, op: "result", ref: "c3", ok: false, error: "lane alpha is not placed on m2" });
    // A thread another lane owns.
    r.core.claim("m2", { v: 1, op: "claim", id: "c4", lane: "beta", thread: { channel: D, thread_ts: t1 } }, r.now);
    const res = r.frames("m2").at(-1);
    expect(res).toEqual({ v: 1, op: "result", ref: "c4", ok: false, error: "thread claimed", owner: "lane:alpha" });
    expect(checkT1Frame(res)).toEqual([]);
  });

  test("a root '[alpha] …' (a bot post too) claims its thread with a snapshot of the channel default, b1 replaced", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes("beta", "gamma"));
    r.route({ channel: D, to: { b1: "lane:beta", b2: "lane:gamma" }, cc: ["lane:gamma"] });
    const root = human({ human: false, bot: true, user: "B00000001", text: "[alpha] nightly report", root: "alpha" });
    expect(r.intake(root).routed).toBe(false); // a bot post under from: human is not delivered…
    expect(r.core.routesView().routes.find((x) => x.thread_ts === root.ts)).toMatchObject({
      to: { b1: "lane:alpha", b2: "lane:gamma" }, cc: ["lane:gamma"], from: "human",
    }); // …but it claims the thread
    expect(r.audit("claim.root")).toEqual([{ kind: "claim.root", lane: "alpha", machine: "m1", detail: `${D}/${root.ts}` }]);
    // The channel default changes later; the thread keeps its snapshot.
    r.route({ channel: D, to: { b1: "lane:gamma" } });
    r.clear();
    const reply = human({ thread_ts: root.ts, text: "thanks" });
    r.intake(reply);
    expect(r.delivers("m1").map((e) => [e.label, e.text])).toEqual([["b1", "thanks"]]);
    // A root naming a lane that is not placed claims nothing; neither does a reply's prefix.
    const other = human({ text: "[zeta] hi", root: "zeta" });
    r.intake(other);
    expect(r.core.routesView().routes.find((x) => x.thread_ts === other.ts)).toBeUndefined();
  });

  test("a human root '[alpha] do X' is delivered to alpha itself; an existing thread row is not overwritten", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes("beta"));
    r.route({ channel: D, to: { b1: "lane:beta" } });
    const root = human({ text: "[alpha] please look", root: "alpha" });
    r.intake(root);
    expect(r.delivers("m1").map((e) => e.text)).toEqual(["[alpha] please look"]);
    expect(r.delivers("m2")).toEqual([]);
  });
});

describe("alerts (evaluated with no inbound request, as the alarm runs them)", () => {
  test("machine.silent: an enrolled machine seen once, offline for 180 s; cleared on reconnect; frames to the online machines", () => {
    const r = new Rig();
    r.connect("m1", lanes());
    r.connect("m2", lanes());
    r.enroll("m3"); // never seen: never silent
    r.at(T0 + 10 * S);
    r.disconnect("m1");
    expect(r.core.nextDeadline(r.now)).toBe(T0 + 10 * S + 90 * S); // m2's liveness first
    r.tick(T0 + 10 * S + SILENT_MS - 1);
    expect(r.alert("machine.silent", "m1")).toBeUndefined();
    r.clear();
    r.tick(T0 + 10 * S + SILENT_MS);
    expect(r.alert("machine.silent", "m1")).toBe("open");
    expect(r.alert("machine.silent", "m3")).toBeUndefined();
    const [f] = r.frames("m2");
    expect(f).toEqual({ v: 1, op: "alert", alert: { kind: "machine.silent", subject: "m1", state: "open", since: T0 + 10 * S + SILENT_MS, detail: `offline since ${new Date(T0 + 10 * S).toISOString()}` } });
    expect(checkT1Frame(f)).toEqual([]);
    r.connect("m1");
    expect(r.alert("machine.silent", "m1")).toBe("cleared");
    expect(r.core.health(r.now).alerts_open).toBe(0);
  });

  test("job.late: after 3 × every_s without an ok beat; an ok:false beat does not count; an ok beat clears it", () => {
    const r = new Rig();
    r.connect("m1", lanes());
    r.core.beat("m1", { job: "answers", ok: true, at: T0, every_s: 120 }, r.now);
    r.tick(T0 + 200 * S);
    r.core.beat("m1", { job: "answers", ok: false, at: r.now, every_s: 120, detail: "exit 1" }, r.now);
    r.tick(T0 + 360 * S - 1);
    expect(r.alert("job.late", "m1/answers")).toBeUndefined();
    r.tick(T0 + 360 * S);
    expect(r.alert("job.late", "m1/answers")).toBe("open");
    r.core.beat("m1", { job: "answers", ok: true, at: r.now, every_s: 120 }, r.now);
    expect(r.alert("job.late", "m1/answers")).toBe("cleared");
    // Beats inside a heartbeat count the same.
    r.core.heartbeat("m1", lanes(), [{ job: "sweep", ok: true, at: r.now, every_s: 60 }], r.now);
    r.tick(r.now + 180 * S);
    expect(r.alert("job.late", "m1/sweep")).toBe("open");
  });

  test("intake.silent: 6 h without events from an app, opened only inside JST daytime", () => {
    const r = new Rig();
    // Daytime: an event at 12:00 JST; 18:00 JST is still daytime.
    r.core.intake("acme", { event_id: "Ev1" }, r.now);
    expect(r.core.nextDeadline(r.now)).toBe(T0 + INTAKE_SILENT_MS);
    r.tick(T0 + INTAKE_SILENT_MS);
    expect(r.alert("intake.silent", "acme")).toBe("open");
    r.core.intake("acme", {}, r.now);
    expect(r.alert("intake.silent", "acme")).toBe("cleared");

    // Night: an event at 19:00 JST; 6 h later is 01:00 JST, outside the window: nothing until 08:00 JST.
    const r2 = new Rig();
    const evening = Date.UTC(2026, 0, 5, 10, 0, 0);
    r2.at(evening);
    r2.core.intake("acme", {}, evening);
    expect(r2.core.inDaytime(evening + INTAKE_SILENT_MS)).toBe(false);
    r2.tick(evening + INTAKE_SILENT_MS);
    expect(r2.alert("intake.silent", "acme")).toBeUndefined();
    const morning = Date.UTC(2026, 0, 5, 23, 0, 0); // 08:00 JST
    expect(r2.core.nextDeadline(r2.now)).toBe(morning);
    r2.tick(morning - 1);
    expect(r2.alert("intake.silent", "acme")).toBeUndefined();
    r2.tick(morning);
    expect(r2.alert("intake.silent", "acme")).toBe("open");
  });

  test("a custom daytime window", () => {
    const r = new Rig({ daytime: { start: 0, end: 24 } });
    expect(r.core.inDaytime(Date.UTC(2026, 0, 5, 16, 0, 0))).toBe(true);
    const r2 = new Rig();
    expect(r2.core.inDaytime(Date.UTC(2026, 0, 5, 16, 0, 0))).toBe(false); // 01:00 JST
    expect(r2.core.inDaytime(Date.UTC(2026, 0, 5, 12, 59, 59))).toBe(true); // 21:59:59 JST
    expect(r2.core.inDaytime(Date.UTC(2026, 0, 5, 13, 0, 0))).toBe(false); // 22:00 JST
  });

  test("revoking a machine closes its socket, fails its sends over and clears its alerts", () => {
    const r = new Rig();
    r.connect("m1", lanes("alpha"));
    r.connect("m2", lanes("beta"));
    r.route({ channel: D, to: { b1: "lane:alpha", b2: "lane:beta" } });
    const m = human();
    r.intake(m);
    expect(r.core.revoke("m1", r.now)).toBe(true);
    expect(r.link.closed).toContainEqual({ machine: "m1", code: 4401, reason: "revoked" });
    expect(r.ledger(D, m.ts)).toEqual({ b1: "offline", b2: "sent" });
    expect(r.core.pubkeyOf("m1")).toBeNull();
    expect(r.core.revoke("m1", r.now)).toBe(false);
    r.tick(r.now + DAY);
    expect(r.alert("machine.silent", "m1")).toBeUndefined();
  });
});

describe("admin API shapes", () => {
  const call = (r: Rig, method: string, path: string, body?: unknown) => {
    const u = new URL(`https://x${path}`);
    return admin(r.core, { method, path: u.pathname, query: u.searchParams, body }, r.now);
  };

  test("health, machines, lanes, routes, messages, alerts", () => {
    const r = new Rig();
    expect(call(r, "PUT", "/router/machines/m1", { pubkey: PUB })).toEqual({ status: 200, body: { ok: true, machine: "m1", rotated: false } });
    expect(call(r, "PUT", "/router/machines/m1", { pubkey: "short" }).status).toBe(400);
    expect(call(r, "PUT", "/router/machines/M%201", { pubkey: PUB }).status).toBe(400);
    r.connect("m1", lanes("alpha"));
    expect(call(r, "GET", "/router/health")).toEqual({
      status: 200,
      body: { ok: true, mode: "shadow", epoch: "e1", machines: [{ machine: "m1", online: true, last_seen: T0 }], open_deliveries: 0, alerts_open: 0 },
    });
    expect(call(r, "GET", "/router/lanes").body).toMatchObject({ lanes: [{ lane: "alpha", machine: "m1", cwd: null, placed_at: T0, prev_machine: null }] });
    expect((call(r, "GET", "/router/lanes").body as { audit: unknown[] }).audit[0]).toEqual({ at: T0, kind: "lane.new", lane: "alpha", machine: "m1", detail: null });
    expect(call(r, "PUT", "/router/lanes/beta", { machine: "m1", cwd: "/w/beta" }).body).toMatchObject({ ok: true, lane: { lane: "beta", machine: "m1", cwd: "/w/beta" } });

    expect(call(r, "PUT", "/router/routes", { channel: D, to: { b1: "lane:alpha" }, read_s: 30 })).toMatchObject({ status: 200, body: { ok: true } });
    expect(call(r, "PUT", "/router/routes", { channel: D, to: { b: "lane:alpha" } }).status).toBe(400);
    expect(call(r, "GET", "/router/routes").body).toEqual({
      routes: [{ channel: D, thread_ts: "", to: { b1: "lane:alpha" }, cc: [], from: "human", read_s: 30, queue_max_s: 3600, ack_s: 600, offline: "failover" }],
    });
    const m = human();
    r.intake(m);
    const view = call(r, "GET", `/router/messages?channel=${D}&ts=${m.ts}`);
    expect(view).toEqual({
      status: 200,
      body: {
        id: `slack:T00000001/${D}/${m.ts}`, app: "acme", text: "hello", final: false, at: T0,
        deliveries: [{ label: "b1", lane: "alpha", machine: "m1", role: "worker", state: "sent", attempts: 1, endpoint: null, why: null, at: T0 }],
      },
    });
    expect(call(r, "GET", `/router/messages?channel=${D}&ts=1700009999.000100`).status).toBe(404);
    expect(call(r, "GET", "/router/messages?channel=x").status).toBe(400);
    expect(call(r, "GET", "/router/health").body).toMatchObject({ open_deliveries: 1 });
    expect(call(r, "DELETE", `/router/routes?channel=${D}`)).toEqual({ status: 200, body: { ok: true } });
    expect(call(r, "DELETE", `/router/routes?channel=${D}`).status).toBe(404);
    expect(call(r, "GET", "/router/alerts")).toEqual({ status: 200, body: { alerts: [] } });
    expect(call(r, "DELETE", "/router/machines/m1")).toEqual({ status: 200, body: { ok: true, machine: "m1" } });
    expect(call(r, "DELETE", "/router/machines/m1").status).toBe(404);
    expect(call(r, "POST", "/router/health").status).toBe(405);
    expect(call(r, "GET", "/router/nope").status).toBe(404);
  });

  test("checkRoute names every problem", () => {
    expect(checkRoute({ channel: D, to: { b1: "lane:alpha" } })).toEqual([]);
    expect(checkRoute({ channel: D, thread_ts: "1700000000.000100", to: {}, cc: ["lane:beta@abc123"], from: "U00000001", offline: "queue", fallback: "lane:gamma" })).toEqual([]);
    expect(checkRoute({ channel: "x", thread_ts: "1", to: { z: "ay://m1/1" }, cc: ["lane:$root"], from: "bot", read_s: 0, offline: "drop", fallback: 1 }).join("; ")).toBe([
      "route.channel: want a channel id", "route.thread_ts: want a Slack ts (or none for the channel default)", "route.to.z: want a label like b2",
      "route.to.z: want lane:<name>[@<agent id>]", "route.cc: want lane addresses", "route.from: want human, any or a user id",
      "route.read_s: want 1..604800 seconds", "route.fallback: want a lane address", "route.offline: want failover|queue",
    ].join("; "));
    expect(checkRoute({ channel: D, to: {} })).toEqual(["route: want at least one target (to or cc)"]);
    expect(checkRoute(null)).toEqual(["route: want an object"]);
  });

  test("an unchanged clock does not move: the deadline after a quiet hour is still the next real one", () => {
    const r = new Rig();
    r.connect("m1", lanes());
    r.tick(T0 + HOUR);
    expect(r.core.nextDeadline(r.now)).toBe(T0 + HOUR + 90 * S);
    expect(MIN).toBe(60 * S);
  });
});

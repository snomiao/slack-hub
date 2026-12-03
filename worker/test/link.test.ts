// The machine link end to end inside workerd: fake subrouters (WebSocket clients with Ed25519 keys made here) against
// the Router Durable Object behind the Worker. Auth, the handshake, failover (q2), the lane directory (q3), claims.
import { beforeEach, describe, expect, test } from "vitest";
import { reset } from "cloudflare:test";
import { EVICT_AFTER_MS, MAX_SOCKETS } from "../src/router/do.ts";
import { checkT1Frame } from "../src/router/wire.ts";
import {
  ACME_SECRET, BASE, Machine, S, admin, advance, enroll, keypair, lanes, messageEvent, nextTs, routerSql, slackPost, tickAt,
} from "./helpers.ts";
import { SELF } from "cloudflare:test";

beforeEach(async () => {
  await reset();
});

describe("auth (aip/1 handshake)", () => {
  test("good signature: challenge, then welcome with the mode and the lanes placed on the machine", async () => {
    const key = await enroll("m1");
    expect((await admin("PUT", "/router/lanes/alpha", { machine: "m1", cwd: "/w/alpha" })).status).toBe(200);
    const m = await Machine.open("m1");
    const ch = await m.take("challenge");
    expect(checkT1Frame(ch)).toEqual([]);
    expect(ch.nonce).toMatch(/^[A-Za-z0-9_-]{43}$/);
    await m.auth(key);
    const w = await m.take("welcome");
    expect(checkT1Frame(w)).toEqual([]);
    expect(w).toMatchObject({ v: 1, op: "welcome", machine: "m1", epoch: ch.epoch, mode: "shadow", lanes: [{ lane: "alpha", cwd: "/w/alpha" }] });
    expect(typeof w.now).toBe("number");
    await m.ping(); // answered by the runtime
    expect((await admin("GET", "/router/health")).body.machines).toEqual([{ machine: "m1", online: true, last_seen: expect.any(Number) }]);
  });

  test("bad signature: error 'auth failed', then close 4401", async () => {
    await enroll("m1");
    const m = await Machine.open("m1");
    await m.auth(await keypair()); // someone else's key
    expect((await m.take("error")).error).toBe("auth failed");
    expect((await m.closedWith()).code).toBe(4401);
  });

  test("an unenrolled machine: 4401", async () => {
    const m = await Machine.open("m9");
    await m.auth(await keypair());
    expect((await m.take("error")).error).toBe("auth failed");
    expect((await m.closedWith()).code).toBe(4401);
  });

  test("a frame before auth: close 4401", async () => {
    await enroll("m1");
    const m = await Machine.open("m1");
    m.send({ v: 1, op: "heartbeat", lanes: [] });
    expect((await m.closedWith()).code).toBe(4401);
  });

  test("a second socket replaces the first (4409); the machine stays online", async () => {
    const key = await enroll("m1");
    const first = await Machine.connect("m1", key, lanes("alpha"));
    const second = await Machine.connect("m1", key, lanes("alpha"));
    expect(await first.closedWith()).toEqual({ code: 4409, reason: "replaced" });
    expect((await admin("GET", "/router/health")).body.machines[0]).toMatchObject({ machine: "m1", online: true });
    await second.sync();
  });

  test("DELETE /router/machines/<m> revokes the key and closes its socket", async () => {
    const key = await enroll("m1");
    const m = await Machine.connect("m1", key);
    expect((await admin("DELETE", "/router/machines/m1")).body).toEqual({ ok: true, machine: "m1" });
    expect((await m.closedWith()).code).toBe(4401);
    const again = await Machine.open("m1");
    await again.auth(key);
    expect((await again.closedWith()).code).toBe(4401);
  });

  test("no auth within 30 s: closed 4408 (checked by the alarm path)", async () => {
    const m = await Machine.open("m1");
    const t0 = await tickAt(0);
    await tickAt(t0 + 29 * S);
    expect(m.closed).toBeUndefined();
    await tickAt(t0 + 30 * S);
    expect((await m.closedWith()).code).toBe(4408);
  });

  test("unauthenticated sockets cannot lock machines out: at the cap the oldest handshake makes room", async () => {
    const key = await enroll("m1");
    const pending: Machine[] = [];
    for (let i = 0; i < MAX_SOCKETS; i++) pending.push(await Machine.open(`x${i}`));
    // A handshake younger than EVICT_AFTER_MS keeps its slot (its signed auth may be in flight): the newcomer waits.
    const early = await SELF.fetch(`${BASE}/router/link`, { headers: { upgrade: "websocket", "sec-websocket-protocol": "aip.v1" } });
    expect(early.status).toBe(503);
    await tickAt((await tickAt(0)) + EVICT_AFTER_MS);
    const m1 = await Machine.connect("m1", key);
    expect((await pending[0]!.closedWith()).code).toBe(4408);
    expect(pending.slice(1).filter((p) => p.closed !== undefined)).toEqual([]);
    // Authenticated sockets keep their slot: the next newcomers evict handshakes, never m1.
    await Machine.open("y0");
    expect((await pending[1]!.closedWith()).code).toBe(4408);
    expect(m1.closed).toBeUndefined();
    expect((await admin("GET", "/router/health")).body.machines).toEqual([expect.objectContaining({ machine: "m1", online: true })]);
  });

  test("transport: subprotocol aip.v1 is required; a plain GET is 426; an invalid frame gets an error naming the field", async () => {
    const res = await SELF.fetch(`${BASE}/router/link`, { headers: { upgrade: "websocket", "sec-websocket-protocol": "other.v1" } });
    expect(res.status).toBe(400);
    expect((await SELF.fetch(`${BASE}/router/link`)).status).toBe(426);
    const m = await Machine.connect("m1", await enroll("m1"));
    m.send({ v: 1, op: "heartbeat", lanes: [{ lane: "alpha", health: "sleepy", agents: 1 }] });
    expect((await m.take("error")).error).toContain(".health");
    m.send({ v: 2, op: "heartbeat", lanes: [] });
    expect((await m.take("error")).error).toContain("unsupported version 2");
    m.send("not json");
    expect((await m.take("error")).error).toBe("not JSON");
    expect(m.closed).toBeUndefined();
  });
});

describe("delivery over the link (q2)", () => {
  async function setup(): Promise<{ m1: Machine; m2: Machine }> {
    const [k1, k2] = [await enroll("m1"), await enroll("m2")];
    const m1 = await Machine.connect("m1", k1, lanes("alpha"));
    const m2 = await Machine.connect("m2", k2, lanes("beta"));
    expect((await admin("PUT", "/router/routes", { channel: "D00000001", to: { b1: "lane:alpha", b2: "lane:beta" } })).status).toBe(200);
    return { m1, m2 };
  }

  test("b1 sent, its socket closes before a receipt: b1 offline, b2 gets it at once", async () => {
    const { m1, m2 } = await setup();
    const ts = nextTs();
    expect((await slackPost("/slack/events/acme", messageEvent({ ts, text: "deploy?" }), ACME_SECRET)).status).toBe(200);
    const d1 = await m1.take("deliver");
    expect(checkT1Frame(d1)).toEqual([]);
    expect(d1.envelope).toMatchObject({ to: "lane:alpha", label: "b1", role: "worker", text: "deploy?", src: { app: "acme", channel: "D00000001", ts } });
    m1.close();
    const d2 = await m2.take("deliver");
    expect(d2.envelope).toMatchObject({ label: "b2", to: "lane:beta", attempt: 1 });
    const v = await admin("GET", `/router/messages?channel=D00000001&ts=${ts}`);
    expect(v.body.deliveries.map((d: { label: string; state: string }) => [d.label, d.state])).toEqual([["b1", "offline"], ["b2", "sent"]]);
  });

  test("unreachable receipt: failed, b2 at once; b2's done makes the message final and drops its text", async () => {
    const { m1, m2 } = await setup();
    const ts = nextTs();
    await slackPost("/slack/events/acme", messageEvent({ ts }), ACME_SECRET);
    const d1 = await m1.take("deliver");
    await m1.receipt(d1.envelope.key, "unreachable", { detail: "no live agent" });
    const d2 = await m2.take("deliver");
    await m2.receipt(d2.envelope.key, "accepted");
    expect((await admin("GET", `/router/messages?channel=D00000001&ts=${ts}`)).body).toMatchObject({ text: "hello", final: false });
    await m2.ack(d2.envelope.ack.token, "done");
    const v = await admin("GET", `/router/messages?channel=D00000001&ts=${ts}`);
    expect(v.body).toMatchObject({ text: null, final: true });
    expect(v.body.deliveries.map((d: { label: string; state: string; endpoint: string }) => [d.label, d.state, d.endpoint])).toEqual([
      ["b1", "failed", "ay://m1/abc123"], ["b2", "done", "ay://m2/abc123"],
    ]);
    expect((await routerSql<{ text: string | null }>("SELECT text FROM messages"))[0]?.text).toBeNull();
  });

  test("no receipt within read_s (machines keep pinging): timeout, b2, late; a late b1 done cancels b2", async () => {
    const { m1, m2 } = await setup();
    const ts = nextTs();
    await slackPost("/slack/events/acme", messageEvent({ ts }), ACME_SECRET);
    const t0 = await tickAt(0);
    const d1 = await m1.take("deliver");
    await advance(t0 + 119 * S, [m1, m2]);
    expect(m2.all("deliver")).toEqual([]);
    await advance(t0 + 121 * S, [m1, m2]);
    const d2 = await m2.take("deliver");
    expect(d2.late).toBe(true);
    await m1.ack(d1.envelope.ack.token, "done");
    const c = await m2.take("cancel");
    expect(c).toEqual({ v: 1, op: "cancel", key: d2.envelope.key, why: "b1 answered" });
  });

  test("every rank offline: the message waits, then reaches the machine in order, late, when it is back", async () => {
    const [k1, k2] = [await enroll("m1"), await enroll("m2")];
    const m1 = await Machine.connect("m1", k1, lanes("alpha"));
    const m2 = await Machine.connect("m2", k2, lanes("beta"));
    await admin("PUT", "/router/routes", { channel: "D00000001", to: { b1: "lane:alpha", b2: "lane:beta" } });
    m1.close();
    m2.close();
    await m1.closedWith();
    await m2.closedWith();
    const t0 = await tickAt(0);
    const [a, b] = [nextTs(), nextTs()];
    await slackPost("/slack/events/acme", messageEvent({ ts: a, text: "first" }), ACME_SECRET);
    await slackPost("/slack/events/acme", messageEvent({ ts: b, text: "second" }), ACME_SECRET);
    await advance(t0 + 130 * S);
    expect((await admin("GET", "/router/alerts")).body.alerts.filter((x: { kind: string }) => x.kind === "delivery.undeliverable")).toHaveLength(2);
    const back = await Machine.connect("m1", k1, lanes("alpha"));
    const got = [await back.take("deliver"), await back.take("deliver")];
    expect(got.map((f) => [f.envelope.text, f.late])).toEqual([["first", true], ["second", true]]);
  });
});

describe("lane directory (q3) and claims over the link", () => {
  test("lane.new once; a conflict records one audit row and an alert to the online machines; move: true takes the lane", async () => {
    const [k1, k2] = [await enroll("m1"), await enroll("m2")];
    const m1 = await Machine.connect("m1", k1, lanes("alpha"));
    expect(await m1.take("directory")).toEqual({ v: 1, op: "directory", lanes: [{ lane: "alpha" }] });
    await m1.heartbeat(lanes("alpha")); // unchanged: no audit row
    const m2 = await Machine.connect("m2", k2, lanes("alpha"));
    await m2.heartbeat([{ lane: "alpha", health: "busy", agents: 2 }]);
    const view = (await admin("GET", "/router/lanes")).body;
    expect(view.lanes).toEqual([{ lane: "alpha", machine: "m1", cwd: null, placed_at: expect.any(Number), prev_machine: null }]);
    const kinds = view.audit.map((a: { kind: string }) => a.kind);
    expect(kinds.filter((k: string) => k === "lane.new")).toHaveLength(1);
    expect(kinds.filter((k: string) => k === "lane.conflict")).toHaveLength(1);
    expect((await m1.take("alert")).alert).toMatchObject({ kind: "lane.conflict", subject: "alpha", state: "open" });
    m2.send({ v: 1, op: "placement", id: "p1", lane: "alpha", move: true });
    expect(await m2.take("result")).toEqual({ v: 1, op: "result", ref: "p1", ok: true });
    expect(await m2.take("directory")).toEqual({ v: 1, op: "directory", lanes: [{ lane: "alpha" }] });
    expect(await m1.take("directory")).toEqual({ v: 1, op: "directory", lanes: [] });
  });

  test("claims: ok for a lane placed on the caller, refused elsewhere, refused with the owner on a claimed thread", async () => {
    const [k1, k2] = [await enroll("m1"), await enroll("m2")];
    const m1 = await Machine.connect("m1", k1, lanes("alpha"));
    const m2 = await Machine.connect("m2", k2, lanes("beta"));
    const thread = { channel: "C00000001", thread_ts: nextTs() };
    m1.send({ v: 1, op: "claim", id: "c1", lane: "alpha", thread, cc: ["lane:beta"] });
    expect(await m1.take("result")).toEqual({ v: 1, op: "result", ref: "c1", ok: true });
    m2.send({ v: 1, op: "claim", id: "c2", lane: "alpha", thread: { channel: "C00000001", thread_ts: nextTs() } });
    expect(await m2.take("result")).toMatchObject({ ref: "c2", ok: false, error: "lane alpha is not placed on m2" });
    m2.send({ v: 1, op: "claim", id: "c3", lane: "beta", thread });
    expect(await m2.take("result")).toEqual({ v: 1, op: "result", ref: "c3", ok: false, error: "thread claimed", owner: "lane:alpha" });
    // A reply in the claimed thread goes to alpha, with a copy for beta.
    await slackPost("/slack/events/acme", messageEvent({ channel: "C00000001", ts: nextTs(), thread_ts: thread.thread_ts }), ACME_SECRET);
    expect((await m1.take("deliver")).envelope).toMatchObject({ label: "b1", src: { thread_ts: thread.thread_ts } });
    expect((await m2.take("deliver")).envelope).toMatchObject({ label: "cc:beta", role: "observer" });
  });

  test("a bot's root '[alpha] …' claims the thread from a snapshot of the channel default", async () => {
    const [k1, k2] = [await enroll("m1"), await enroll("m2")];
    const m1 = await Machine.connect("m1", k1, lanes("alpha"));
    await Machine.connect("m2", k2, lanes("beta"));
    await admin("PUT", "/router/routes", { channel: "D00000001", to: { b1: "lane:beta" }, read_s: 30 });
    const root = nextTs();
    await slackPost("/slack/events/acme", messageEvent({ ts: root, bot_id: "B00000001", text: ":robot_face: *[alpha]* report" }), ACME_SECRET);
    const routes = (await admin("GET", "/router/routes")).body.routes;
    expect(routes.find((r: { thread_ts: string }) => r.thread_ts === root)).toMatchObject({ to: { b1: "lane:alpha" }, read_s: 30, from: "human" });
    await slackPost("/slack/events/acme", messageEvent({ ts: nextTs(), thread_ts: root, text: "thanks" }), ACME_SECRET);
    expect((await m1.take("deliver")).envelope).toMatchObject({ text: "thanks", label: "b1" });
    expect((await routerSql<{ kind: string }>("SELECT kind FROM audit WHERE kind = 'claim.root'")).length).toBe(1);
  });
});

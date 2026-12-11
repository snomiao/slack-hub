// The Router's HTTP side inside workerd: per-app Slack intake, text retention (q1), alerts evaluated by the alarm with
// no inbound request, the admin API's shapes, and the feature flag (no ROUTER binding → the old Worker, 404s).
import { beforeEach, describe, expect, test } from "vitest";
import { SELF, reset, runDurableObjectAlarm } from "cloudflare:test";
import { env } from "cloudflare:workers";
import worker, { type Env } from "../src/index.ts";
import {
  ACME_OPS_SECRET, ACME_SECRET, ADMIN, BASE, Machine, RELAY_SECRET, S, admin, adminFetch, advance, enroll, lanes, messageEvent, nextTs,
  relaySql, routerSql, routerStub, sleep, slackPost, tickAt,
} from "./helpers.ts";

const DAY = 86_400_000;
const HOUR = 3_600_000;

beforeEach(async () => {
  await reset();
});

/** alpha served by m1; the DM's default: b1 alpha. */
async function oneLane(): Promise<Machine> {
  const m1 = await Machine.connect("m1", await enroll("m1"), lanes("alpha"));
  await admin("PUT", "/router/routes", { channel: "D00000001", to: { b1: "lane:alpha" } });
  return m1;
}

/** The first instant at or after `after` that is hour:00 in JST. */
function nextJst(hour: number, after: number): number {
  const jst = 9 * HOUR;
  let t = Math.floor((after + jst) / DAY) * DAY + hour * HOUR - jst;
  while (t < after) t += DAY;
  return t;
}

describe("POST /slack/events/<app>", () => {
  test("a signed event is stored and routed; url_verification is answered", async () => {
    const m1 = await oneLane();
    const ts = nextTs();
    const res = await slackPost("/slack/events/acme", messageEvent({ ts, text: "ship it" }), ACME_SECRET);
    expect(res.status).toBe(200);
    expect((await m1.take("deliver")).envelope).toMatchObject({ text: "ship it", src: { workspace: "T00000001", app: "acme" } });
    const v = await admin("GET", `/router/messages?channel=D00000001&ts=${ts}`);
    expect(v.body).toMatchObject({ id: `slack:T00000001/D00000001/${ts}`, app: "acme", text: "ship it", final: false });
    const ch = await slackPost("/slack/events/acme", { type: "url_verification", challenge: "c-123" }, ACME_SECRET);
    expect([ch.status, await ch.text()]).toEqual([200, "c-123"]);
  });

  test("bad signature 401; missing per-app secret 404; not POST 405", async () => {
    expect((await slackPost("/slack/events/acme", messageEvent({ ts: nextTs() }), "wrong-secret")).status).toBe(401);
    expect((await slackPost("/slack/events/acme", messageEvent({ ts: nextTs() }), ACME_SECRET, { sig: "v0=abc" })).status).toBe(401);
    expect((await slackPost("/slack/events/other", messageEvent({ ts: nextTs() }), ACME_SECRET)).status).toBe(404);
    expect((await slackPost("/slack/events/Acme", messageEvent({ ts: nextTs() }), ACME_SECRET)).status).toBe(404);
    expect((await SELF.fetch(`${BASE}/slack/events/acme`)).status).toBe(405);
    expect(await routerSql("SELECT * FROM apps")).toEqual([]);
  });

  test("a replayed event, and the same message as app_mention + message: one message, one delivery", async () => {
    const m1 = await oneLane();
    const ts = nextTs();
    await slackPost("/slack/events/acme", messageEvent({ ts, event_id: "Ev1" }), ACME_SECRET);
    await slackPost("/slack/events/acme", messageEvent({ ts, event_id: "Ev1" }), ACME_SECRET);
    await slackPost("/slack/events/acme", messageEvent({ ts, event_id: "Ev2", type: "app_mention" }), ACME_SECRET);
    await m1.take("deliver");
    await m1.sync();
    expect(m1.all("deliver")).toHaveLength(1);
    expect(await routerSql("SELECT id FROM messages")).toHaveLength(1);
    expect((await routerSql<{ n: number }>("SELECT COUNT(*) AS n FROM events"))[0]?.n).toBe(2);
  });

  test("/slack/events is unchanged: it rings the relay and the Router stores nothing", async () => {
    await oneLane();
    const ts = nextTs();
    expect((await slackPost("/slack/events", messageEvent({ ts }), RELAY_SECRET)).status).toBe(200);
    expect(await relaySql("SELECT channel, ts FROM bells")).toEqual([{ channel: "D00000001", ts }]);
    for (const t of ["messages", "events", "apps", "deliveries"]) expect(await routerSql(`SELECT * FROM ${t}`)).toEqual([]);
  });

  test("ROUTER_BELL_APP=acme: /slack/events/acme also rings the relay; another app does not", async () => {
    const [a, b] = [nextTs(), nextTs()];
    await slackPost("/slack/events/acme", messageEvent({ ts: a }), ACME_SECRET);
    await slackPost("/slack/events/acme-ops", messageEvent({ ts: b }), ACME_OPS_SECRET);
    expect(await relaySql("SELECT ts FROM bells")).toEqual([{ ts: a }]);
    expect((await routerSql<{ app: string }>("SELECT app FROM apps ORDER BY app")).map((r) => r.app)).toEqual(["acme", "acme-ops"]);
  });

  test("SLACK_TEAM_ID_<APP>: another workspace's events are dropped", async () => {
    expect((await slackPost("/slack/events/acme-ops", messageEvent({ ts: nextTs(), team: "T00000002" }), ACME_OPS_SECRET)).status).toBe(200);
    expect(await routerSql("SELECT * FROM apps")).toEqual([]);
  });
});

describe("q1: text kept for routed messages until final, deleted at 7 days", () => {
  test("an unrouted message keeps nothing but its event id", async () => {
    await oneLane();
    await slackPost("/slack/events/acme", messageEvent({ ts: nextTs(), channel: "C00000009", text: "not for the router" }), ACME_SECRET);
    expect(await routerSql("SELECT * FROM messages")).toEqual([]);
    const dump = JSON.stringify(await routerSql("SELECT * FROM events")) + JSON.stringify(await routerSql("SELECT * FROM apps"));
    expect(dump).not.toContain("not for the router");
  });

  test("text goes NULL once final; the alarm deletes the message and its ledger 7 days after intake (real alarm path)", async () => {
    const m1 = await oneLane();
    const t0 = await tickAt(0);
    const [a, b] = [nextTs(), nextTs()];
    await slackPost("/slack/events/acme", messageEvent({ ts: a, text: "one" }), ACME_SECRET);
    const d = await m1.take("deliver");
    await m1.receipt(d.envelope.key, "accepted", { shadow: true });
    expect((await admin("GET", `/router/messages?channel=D00000001&ts=${a}`)).body).toMatchObject({ text: null, final: true });
    await tickAt(t0 + HOUR);
    await slackPost("/slack/events/acme", messageEvent({ ts: b, text: "two" }), ACME_SECRET);
    // One millisecond before a's retention deadline; then let the alarm itself run.
    const before = (await routerSql<{ at: number }>("SELECT at FROM messages ORDER BY seq"))[0]!.at;
    await tickAt(before + 7 * DAY - 1);
    expect(await routerSql("SELECT ts FROM messages ORDER BY seq")).toEqual([{ ts: a }, { ts: b }]);
    await sleep(5);
    expect(await runDurableObjectAlarm(routerStub())).toBe(true);
    expect(await routerSql("SELECT ts FROM messages")).toEqual([{ ts: b }]);
    expect(await routerSql("SELECT label FROM deliveries")).toHaveLength(1); // b's only
  });
});

describe("alerts with no inbound request (the alarm path)", () => {
  test("machine.silent after 180 s offline, cleared on reconnect; alert frames reach the online machines", async () => {
    const [k1, k2] = [await enroll("m1"), await enroll("m2")];
    const m1 = await Machine.connect("m1", k1, lanes("alpha"));
    const m2 = await Machine.connect("m2", k2, lanes("beta"));
    m1.close();
    await m1.closedWith();
    const t0 = await tickAt(0);
    await advance(t0 + 170 * S, [m2]);
    expect((await admin("GET", "/router/alerts")).body.alerts).toEqual([]);
    await advance(t0 + 181 * S, [m2]);
    const open = await m2.take("alert");
    expect(open.alert).toMatchObject({ kind: "machine.silent", subject: "m1", state: "open" });
    await Machine.connect("m1", k1);
    expect((await m2.take("alert")).alert).toMatchObject({ kind: "machine.silent", subject: "m1", state: "cleared" });
  });

  test("a socket that stops pinging is offline after 90 s (closed 4010) and its sends fail over", async () => {
    const [k1, k2] = [await enroll("m1"), await enroll("m2")];
    const m1 = await Machine.connect("m1", k1, lanes("alpha"));
    const m2 = await Machine.connect("m2", k2, lanes("beta"));
    await admin("PUT", "/router/routes", { channel: "D00000001", to: { b1: "lane:alpha", b2: "lane:beta" }, read_s: 600 });
    await slackPost("/slack/events/acme", messageEvent({ ts: nextTs() }), ACME_SECRET);
    await m1.take("deliver");
    const t0 = await tickAt(0);
    await advance(t0 + 80 * S, [m2]); // m1 is silent from here on
    expect(m1.closed).toBeUndefined();
    await advance(t0 + 100 * S, [m2]);
    expect((await m1.closedWith()).code).toBe(4010);
    expect((await m2.take("deliver")).envelope.label).toBe("b2");
  });

  test("job.late after 3 × every_s without an ok beat; an ok:false beat does not count; an ok beat clears it", async () => {
    const m1 = await Machine.connect("m1", await enroll("m1"), lanes());
    const t0 = await tickAt(0);
    m1.send({ v: 1, op: "beat", job: "answers", ok: true, at: t0, every_s: 120 });
    await m1.sync();
    await advance(t0 + 200 * S, [m1]);
    m1.send({ v: 1, op: "beat", job: "answers", ok: false, at: t0 + 200 * S, every_s: 120, detail: "exit 1" });
    await m1.sync();
    await advance(t0 + 361 * S, [m1]);
    expect((await m1.take("alert")).alert).toMatchObject({ kind: "job.late", subject: "m1/answers", state: "open" });
    m1.send({ v: 1, op: "beat", job: "answers", ok: true, at: t0 + 361 * S, every_s: 120 });
    expect((await m1.take("alert")).alert).toMatchObject({ kind: "job.late", subject: "m1/answers", state: "cleared" });
  });

  test("intake.silent after 6 h without events, only inside JST daytime", async () => {
    // Daytime: an event at 10:00 JST, silent at 16:00 JST.
    const day = nextJst(10, (await tickAt(0)) + HOUR);
    await tickAt(day);
    await slackPost("/slack/events/acme", messageEvent({ ts: nextTs(), channel: "C00000009" }), ACME_SECRET);
    await tickAt(day + 6 * HOUR - S);
    expect((await admin("GET", "/router/alerts")).body.alerts).toEqual([]);
    // The event landed a few real milliseconds after `day` (the clock keeps running between calls), so the alert opens
    // within a moment of day + 6 h, not at that exact millisecond.
    await tickAt(day + 6 * HOUR + S);
    const silent = (await admin("GET", "/router/alerts")).body.alerts;
    expect(silent).toEqual([
      { kind: "intake.silent", subject: "acme", state: "open", since: expect.any(Number), detail: expect.stringContaining("no events since") },
    ]);
    expect(silent[0].since).toBeGreaterThanOrEqual(day + 6 * HOUR);
    expect(silent[0].since).toBeLessThan(day + 6 * HOUR + 5 * S);
    // Night: an event at 19:00 JST; 6 h later is 01:00 JST: nothing until 08:00 JST.
    await reset();
    const evening = nextJst(19, (await tickAt(0)) + HOUR);
    await tickAt(evening);
    await slackPost("/slack/events/acme", messageEvent({ ts: nextTs(), channel: "C00000009" }), ACME_SECRET);
    await tickAt(evening + 6 * HOUR);
    expect((await admin("GET", "/router/alerts")).body.alerts).toEqual([]);
    await tickAt(evening + 13 * HOUR); // 08:00 JST
    expect((await admin("GET", "/router/alerts")).body.alerts.map((a: { kind: string; state: string }) => [a.kind, a.state])).toEqual([["intake.silent", "open"]]);
  });
});

describe("admin API (Bearer ROUTER_ADMIN_TOKEN)", () => {
  test("401 without the token or with a wrong one; the shapes of §11", async () => {
    expect((await adminFetch("GET", "/router/health", undefined, null)).status).toBe(401);
    expect((await adminFetch("GET", "/router/health", undefined, "nope")).status).toBe(401);
    expect((await adminFetch("GET", "/router/link", undefined, null)).status).toBe(426);
    const h = await admin("GET", "/router/health");
    expect(h).toEqual({ status: 200, body: { ok: true, mode: "shadow", epoch: expect.any(String), machines: [], open_deliveries: 0, alerts_open: 0 } });
    expect((await admin("PUT", "/router/machines/m1", { pubkey: "x" })).status).toBe(400);
    const m1 = await oneLane();
    expect((await admin("GET", "/router/lanes")).body).toEqual({
      lanes: [{ lane: "alpha", machine: "m1", cwd: null, placed_at: expect.any(Number), prev_machine: null }],
      audit: expect.arrayContaining([{ at: expect.any(Number), kind: "lane.new", lane: "alpha", machine: "m1", detail: null }]),
    });
    expect((await admin("PUT", "/router/lanes/beta", { machine: "m1", cwd: "/w/beta" })).body).toMatchObject({ ok: true, lane: { lane: "beta", machine: "m1" } });
    expect((await m1.take("directory")).lanes).toEqual([{ lane: "alpha" }]);
    expect((await m1.take("directory")).lanes).toEqual([{ lane: "alpha" }, { lane: "beta", cwd: "/w/beta" }]);
    expect((await admin("GET", "/router/routes")).body.routes).toEqual([
      { channel: "D00000001", thread_ts: "", to: { b1: "lane:alpha" }, cc: [], from: "human", read_s: 120, queue_max_s: 3600, ack_s: 600, offline: "failover" },
    ]);
    expect((await admin("PUT", "/router/routes", { channel: "D00000001", to: { x: "lane:alpha" } })).status).toBe(400);
    const ts = nextTs();
    await slackPost("/slack/events/acme", messageEvent({ ts }), ACME_SECRET);
    await m1.take("deliver");
    const msg = await admin("GET", `/router/messages?channel=D00000001&ts=${ts}`);
    expect(msg.body).toEqual({
      id: `slack:T00000001/D00000001/${ts}`, app: "acme", text: "hello", final: false, at: expect.any(Number),
      deliveries: [{ label: "b1", lane: "alpha", machine: "m1", role: "worker", state: "sent", attempts: 1, endpoint: null, why: null, at: expect.any(Number) }],
    });
    expect((await admin("GET", `/router/messages?channel=D00000001&ts=${nextTs()}`)).status).toBe(404);
    expect((await admin("GET", "/router/health")).body).toMatchObject({ machines: [{ machine: "m1", online: true }], open_deliveries: 1 });
    expect((await admin("DELETE", "/router/routes?channel=D00000001")).body).toEqual({ ok: true });
    expect((await admin("GET", "/router/alerts")).body).toEqual({ alerts: [] });
    expect((await admin("GET", "/router/nothing")).status).toBe(404);
  });

  test("an unset ROUTER_ADMIN_TOKEN: every admin request is 401", async () => {
    const e = { ...env, ROUTER_ADMIN_TOKEN: undefined } as unknown as Env;
    const res = await worker.fetch(new Request(`${BASE}/router/health`, { headers: { authorization: "Bearer " } }), e);
    expect(res.status).toBe(401);
    expect(ADMIN).not.toBe("");
  });
});

describe("feature flag: no ROUTER binding", () => {
  const plain = (): Env => ({ ...env, ROUTER: undefined }) as unknown as Env;

  test("/router/* and /slack/events/<app> answer 404 as before; /slack/events, /health and /ws behave as before", async () => {
    for (const [method, path] of [["GET", "/router/health"], ["GET", "/router/link"], ["POST", "/slack/events/acme"], ["PUT", "/router/routes"]] as const) {
      const res = await worker.fetch(new Request(`${BASE}${path}`, { method, headers: { authorization: `Bearer ${ADMIN}` } }), plain());
      expect([path, res.status, await res.text()]).toEqual([path, 404, "not found"]);
    }
    const ts = nextTs();
    const body = JSON.stringify(messageEvent({ ts }));
    const now = String(Math.floor(Date.now() / 1000));
    const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(RELAY_SECRET), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
    const mac = await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(`v0:${now}:${body}`));
    const sig = `v0=${[...new Uint8Array(mac)].map((b) => b.toString(16).padStart(2, "0")).join("")}`;
    const res = await worker.fetch(new Request(`${BASE}/slack/events`, { method: "POST", headers: { "x-slack-request-timestamp": now, "x-slack-signature": sig }, body }), plain());
    expect(res.status).toBe(200);
    expect(await relaySql("SELECT ts FROM bells")).toEqual([{ ts }]);
    const health = await worker.fetch(new Request(`${BASE}/health`, { headers: { authorization: "Bearer test-relay-token" } }), plain());
    expect(await health.json()).toMatchObject({ ok: true, latest: 1, websocket_clients: 0, version: expect.any(String), protocol: 1 });
    expect((await worker.fetch(new Request(`${BASE}/ws`), plain())).status).toBe(401);
    expect((await worker.fetch(new Request(`${BASE}/health`), plain())).status).toBe(401);
  });
});

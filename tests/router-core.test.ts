// The Router's state machine (worker/src/router/core.ts): routing, the delivery ledger and its clocks, q1 (text kept
// until final, 7 days at most) and q2 (an offline machine fails over at once). Bun-only (bun:sqlite).

import { describe, test, expect } from "./harness.ts";
import { MIN, Rig, S, T0, human, lanes } from "./router-harness.ts";
import { LATE_MS, RETAIN_MS, ROUTE_IDLE_MS } from "../worker/src/router/core.ts";
import { checkT1Frame } from "../worker/src/router/wire.ts";

const D = "D00000001";
const C = "C00000001";

/** alpha on m1, beta on m2, gamma on m3, all online; the DM's default: b1 alpha → b2 beta. */
function rig(extra: Partial<Parameters<Rig["route"]>[0]> = {}): Rig {
  const r = new Rig();
  r.connect("m1", lanes("alpha"));
  r.connect("m2", lanes("beta"));
  r.connect("m3", lanes("gamma"));
  r.route({ channel: D, to: { b1: "lane:alpha", b2: "lane:beta" }, ...extra });
  r.clear();
  return r;
}

describe("routing", () => {
  test("a message with no route is not routed and nothing of it is stored", () => {
    const r = rig();
    expect(r.intake(human({ channel: C }))).toEqual({ routed: false });
    expect(r.count("messages")).toBe(0);
    expect(r.frames()).toEqual([]);
  });

  test("the channel default routes; the deliver frame is a valid aip/1 frame for the lane", () => {
    const r = rig();
    const m = human({ text: "hi there", files: ["a.txt"] });
    expect(r.intake(m, "Ev1")).toEqual({ routed: true, id: `slack:T00000001/${D}/${m.ts}` });
    const [f] = r.frames("m1");
    expect(checkT1Frame(f)).toEqual([]);
    const [e] = r.delivers("m1");
    expect(e).toMatchObject({
      key: `slack:T00000001/${D}/${m.ts}#b1`, to: "lane:alpha", role: "worker", label: "b1", attempt: 1, text: "hi there", files: ["a.txt"],
      src: { kind: "slack", workspace: "T00000001", app: "acme", channel: D, ts: m.ts, user: { id: "U00000001", human: true } },
    });
    expect(e!.ack?.token).toMatch(/^[0-9a-f-]{36}$/);
    expect(e!.late).toBeUndefined();
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent" });
    expect(r.delivers("m2")).toEqual([]);
  });

  test("a thread's own row (a claim) wins over the channel default", () => {
    const r = rig();
    const root = human();
    r.route({ channel: D, thread_ts: root.ts, to: { b1: "lane:gamma" } });
    r.intake(human({ thread_ts: root.ts }));
    expect(r.delivers("m3").map((e) => e.src.thread_ts)).toEqual([root.ts]);
    expect(r.delivers("m1")).toEqual([]);
  });

  test("from: a bot post is not routed under from human; the app's own posts never, even under from any", () => {
    const r = rig();
    expect(r.intake(human({ human: false, bot: true, user: "B00000001" })).routed).toBe(false);
    r.route({ channel: C, to: { b1: "lane:alpha" }, from: "any" });
    expect(r.intake(human({ channel: C, human: false, bot: true, user: "B00000001" })).routed).toBe(true);
    expect(r.intake(human({ channel: C, human: false, bot: true, self: true, user: "U00000009" })).routed).toBe(false);
    r.route({ channel: "C00000002", to: { b1: "lane:alpha" }, from: "U00000002" });
    expect(r.intake(human({ channel: "C00000002" })).routed).toBe(false);
    expect(r.intake(human({ channel: "C00000002", user: "U00000002" })).routed).toBe(true);
    expect(r.count("messages")).toBe(2);
  });

  test("a replayed event and the same message heard twice (message + app_mention) make one message, one delivery", () => {
    const r = rig();
    const m = human();
    expect(r.intake(m, "Ev1").routed).toBe(true);
    expect(r.intake(m, "Ev1")).toEqual({ routed: false, duplicate: true });
    expect(r.intake(m, "Ev2")).toMatchObject({ routed: false, duplicate: true });
    expect(r.count("messages")).toBe(1);
    expect(r.delivers("m1")).toHaveLength(1);
  });

  test("two groups go out in parallel; an observer gets a copy without a token or clock", () => {
    const r = rig();
    r.route({ channel: C, to: { a1: "lane:alpha", b1: "lane:beta" }, cc: ["lane:gamma"] });
    const m = human({ channel: C });
    r.intake(m);
    expect(r.delivers("m1").map((e) => e.label)).toEqual(["a1"]);
    expect(r.delivers("m2").map((e) => e.label)).toEqual(["b1"]);
    const [obs] = r.delivers("m3");
    expect(obs).toMatchObject({ label: "cc:gamma", role: "observer", to: "lane:gamma" });
    expect(obs!.ack).toBeUndefined();
    expect(r.ledger(C, m.ts)).toEqual({ a1: "sent", b1: "sent", "cc:gamma": "sent" });
    // Observers have no clock: past every worker clock they are still just sent.
    r.tick(T0 + 10 * MIN);
    expect(r.ledger(C, m.ts)["cc:gamma"]).toBe("sent");
  });
});

describe("q1: text is kept only for routed messages, until final, at most 7 days", () => {
  test("text is stored for a routed message and set NULL once every delivery is final", () => {
    const r = rig();
    const m = human({ text: "secret plan" });
    r.intake(m);
    expect(r.core.messageView(D, m.ts)).toMatchObject({ text: "secret plan", final: false });
    const [e] = r.delivers("m1");
    r.receipt("m1", e!.key, "accepted");
    expect(r.core.messageView(D, m.ts)?.text).toBe("secret plan");
    r.ack("m1", e!.ack!.token, "done");
    expect(r.core.messageView(D, m.ts)).toMatchObject({ text: null, final: true });
    expect(r.ledger(D, m.ts)).toEqual({ b1: "done" });
  });

  test("an observer must have receipted before the text goes", () => {
    const r = rig({ cc: ["lane:gamma"] });
    const m = human();
    r.intake(m);
    const [e] = r.delivers("m1");
    r.receipt("m1", e!.key, "accepted");
    r.ack("m1", e!.ack!.token, "done");
    expect(r.core.messageView(D, m.ts)?.final).toBe(false);
    r.receipt("m3", r.delivers("m3")[0]!.key, "queued");
    expect(r.core.messageView(D, m.ts)).toMatchObject({ final: true, text: null });
  });

  test("an idle thread route and old audit rows go after ROUTE_IDLE_MS; channel routes stay; a routed message keeps a thread route", () => {
    const r = rig();
    r.route({ channel: C, thread_ts: "1700000000.000500", to: { b1: "lane:alpha" } });
    r.route({ channel: C, thread_ts: "1700000000.000600", to: { b1: "lane:alpha" } });
    r.tick(T0 + ROUTE_IDLE_MS - 10 * S);
    r.intake(human({ channel: C, ts: "1700000000.000700", thread_ts: "1700000000.000600" }));
    r.tick(T0 + ROUTE_IDLE_MS);
    expect(r.count("routes")).toBe(2); // the DM default and the thread that had a message
    r.clear();
    r.intake(human({ channel: C, ts: "1700000000.000800", thread_ts: "1700000000.000500" })); // its route is gone
    r.intake(human({ channel: C, ts: "1700000000.000900", thread_ts: "1700000000.000600" }));
    expect(r.delivers("m1").length).toBe(1);
  });

  test("7 days after intake the message and its ledger rows are deleted, whatever their state", () => {
    const r = rig();
    const m = human();
    r.intake(m, "Ev1");
    r.tick(T0 + RETAIN_MS - S);
    expect(r.count("messages")).toBe(1);
    r.tick(T0 + RETAIN_MS);
    expect(r.count("messages")).toBe(0);
    expect(r.count("deliveries")).toBe(0);
    expect(r.count("events")).toBe(0);
    expect(r.core.messageView(D, m.ts)).toBeNull();
  });
});

describe("q2: failover and clocks", () => {
  test("a late decline after the message went final does not hand an empty text to a rank that came back", () => {
    const r = rig();
    r.disconnect("m2");
    const m = human();
    r.intake(m);
    const [e] = r.delivers("m1");
    r.receipt("m1", e!.key, "accepted");
    r.tick(T0 + 600 * S + S);
    r.connect("m2", lanes("beta"));
    r.clear();
    r.ack("m1", e!.ack!.token, "decline");
    expect(r.delivers("m2")).toEqual([]);
  });

  test("b1's machine offline: b1 skipped, b2 sent at once", () => {
    const r = rig();
    r.disconnect("m1");
    const m = human();
    r.intake(m);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "skipped", b2: "sent" });
    expect(r.core.messageView(D, m.ts)?.deliveries.find((d) => d.label === "b1")?.why).toBe("m1 is offline");
    expect(r.delivers("m2").map((e) => e.label)).toEqual(["b2"]);
  });

  test("b1 sent, then its socket closes before a receipt: b1 offline, b2 at once", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    r.at(T0 + 5 * S);
    r.disconnect("m1");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "offline", b2: "sent" });
    // b1's journaled receipt arrives on its reconnect: recorded, nothing restarts.
    r.connect("m1", lanes("alpha"));
    r.receipt("m1", `slack:T00000001/${D}/${m.ts}#b1`, "accepted");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "offline", b2: "sent" });
    expect(r.core.messageView(D, m.ts)?.deliveries[0]).toMatchObject({ label: "b1", endpoint: "ay://m1/abc123" });
  });

  test("a send that fails takes the machine offline and fails over in the same call", () => {
    const r = rig();
    r.link.failing.add("m1");
    const m = human();
    r.intake(m);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "offline", b2: "sent" });
    expect(r.link.closed).toContainEqual({ machine: "m1", code: 1011, reason: "send failed" });
  });

  test("a machine silent for 90 s is offline: its socket is closed and its sends fail over", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    r.silence("m1");
    r.tick(T0 + 89 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent" });
    r.tick(T0 + 90 * S);
    expect(r.link.closed).toContainEqual({ machine: "m1", code: 4010, reason: "silent" });
    expect(r.ledger(D, m.ts)).toEqual({ b1: "offline", b2: "sent" });
  });

  test("unreachable (or rejected) receipt: failed, b2 at once", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    r.receipt("m1", r.delivers("m1")[0]!.key, "unreachable", { detail: "no live agent" });
    expect(r.ledger(D, m.ts)).toEqual({ b1: "failed", b2: "sent" });
    expect(r.core.messageView(D, m.ts)?.deliveries[0]?.why).toBe("no live agent");
  });

  test("decline: declined, b2 at once", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    const [e] = r.delivers("m1");
    r.receipt("m1", e!.key, "accepted");
    r.ack("m1", e!.ack!.token, "decline");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "declined", b2: "sent" });
  });

  test("no receipt within read_s: timeout, b2", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    // The alarm's next deadline: the machines' liveness (90 s after their last ping) first, then b1's read clock.
    expect(r.core.nextDeadline(r.now)).toBe(T0 + 90 * S);
    r.tick(T0 + 60 * S);
    expect(r.core.nextDeadline(r.now)).toBe(T0 + 120 * S);
    r.tick(T0 + 119 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent" });
    r.tick(T0 + 120 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "timeout", b2: "sent" });
    // The failover send is more than 60 s after intake: late.
    expect(r.delivers("m2")[0]?.late).toBe(true);
    expect(LATE_MS).toBe(60 * S);
  });

  test("accepted but no done within ack_s: timeout, b2; then a late b1 done completes the group and cancels b2", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    const [e] = r.delivers("m1");
    r.at(T0 + 10 * S);
    r.receipt("m1", e!.key, "accepted");
    r.tick(T0 + 10 * S + 600 * S - 1);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "accepted" });
    r.tick(T0 + 10 * S + 600 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "timeout", b2: "sent" });
    const b2 = r.delivers("m2")[0]!;
    r.receipt("m2", b2.key, "accepted");
    r.clear();
    r.ack("m1", e!.ack!.token, "done");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "done", b2: "cancelled" });
    expect(r.frames("m2")).toEqual([{ v: 1, op: "cancel", key: b2.key, why: "b1 answered" }]);
    expect(checkT1Frame(r.frames("m2")[0])).toEqual([]);
    expect(r.core.messageView(D, m.ts)?.final).toBe(true);
  });

  test("a read ack keeps the ack clock running from accepted", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    const [e] = r.delivers("m1");
    r.receipt("m1", e!.key, "accepted");
    r.at(T0 + 300 * S);
    r.ack("m1", e!.ack!.token, "read");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "read" });
    r.tick(T0 + 600 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "timeout", b2: "sent" });
  });

  test("queued pauses the read clock, is capped by queue_max_s, and may upgrade to accepted", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    const [e] = r.delivers("m1");
    r.receipt("m1", e!.key, "queued");
    r.tick(T0 + 121 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "queued" });
    r.tick(T0 + 3600 * S - 1);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "queued" });
    r.tick(T0 + 3600 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "timeout", b2: "sent" });

    const m2 = human();
    r.intake(m2);
    const e2 = r.delivers("m1").at(-1)!;
    r.receipt("m1", e2.key, "queued");
    r.at(r.now + 30 * MIN);
    r.receipt("m1", e2.key, "accepted");
    expect(r.ledger(D, m2.ts)).toEqual({ b1: "accepted" });
    r.receipt("m1", e2.key, "queued"); // a repeated, older receipt changes nothing
    expect(r.ledger(D, m2.ts)).toEqual({ b1: "accepted" });
  });

  test("unknown keeps the read clock running", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    r.receipt("m1", r.delivers("m1")[0]!.key, "unknown");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "unknown" });
    r.tick(T0 + 120 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "timeout", b2: "sent" });
  });

  test("a receipt from another machine than the key's is ignored", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    r.receipt("m2", r.delivers("m1")[0]!.key, "accepted");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent" });
  });

  test("a shadow receipt: state shadow, final, no clocks", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    r.receipt("m1", r.delivers("m1")[0]!.key, "accepted", { shadow: true, detail: "would send to ay://m1/abc123" });
    expect(r.ledger(D, m.ts)).toEqual({ b1: "shadow" });
    expect(r.core.messageView(D, m.ts)).toMatchObject({ final: true, text: null });
    r.tick(T0 + 700 * S); // past read_s and ack_s: nothing runs on a shadow row
    expect(r.ledger(D, m.ts)).toEqual({ b1: "shadow" });
    // shadow + unreachable is an ordinary failure: the next rank is tried (and its decision recorded).
    const m2 = human();
    r.intake(m2);
    r.receipt("m1", r.delivers("m1").at(-1)!.key, "unreachable", { shadow: true });
    expect(r.ledger(D, m2.ts)).toEqual({ b1: "failed", b2: "sent" });
  });

  test("the fallback fb:<letter> is tried when every rank is skipped", () => {
    const r = rig({ fallback: "lane:gamma" });
    r.disconnect("m1");
    r.disconnect("m2");
    const m = human();
    r.intake(m);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "skipped", b2: "skipped", "fb:b": "sent" });
    expect(r.delivers("m3")[0]).toMatchObject({ label: "fb:b", to: "lane:gamma", role: "worker" });
  });

  test("a rank whose lane is unlisted, down or limited on its machine is skipped", () => {
    const r = rig();
    r.core.heartbeat("m1", lanes(["alpha", "limited"]), [], r.now);
    const m = human();
    r.intake(m);
    expect(r.core.messageView(D, m.ts)?.deliveries.map((d) => [d.label, d.state, d.why])).toEqual([
      ["b1", "skipped", "alpha on m1 is limited"], ["b2", "sent", null],
    ]);
    r.core.heartbeat("m1", lanes(), [], r.now);
    const m2 = human();
    r.intake(m2);
    expect(r.core.messageView(D, m2.ts)?.deliveries[0]?.why).toBe("m1 does not list alpha");
  });

  test("offline: queue waits for b1's machine instead of skipping to b2", () => {
    const r = rig({ offline: "queue" });
    r.disconnect("m1");
    const m = human();
    r.intake(m);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "waiting" });
    expect(r.delivers()).toEqual([]);
    r.at(T0 + 30 * S);
    r.connect("m1", lanes("alpha"));
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent" });
    expect(r.delivers("m1")[0]?.label).toBe("b1");
  });

  test("every rank offline: the group waits, then is delivered in message order on reconnect, late, and the alert clears", () => {
    const r = rig();
    r.disconnect("m1");
    r.disconnect("m2");
    const a = human({ text: "first" });
    const b = human({ text: "second" });
    r.intake(a);
    r.at(T0 + 5 * S);
    r.intake(b);
    expect(r.ledger(D, a.ts)).toEqual({ b1: "waiting", b2: "skipped" });
    expect(r.alert("delivery.undeliverable", `slack:T00000001/${D}/${a.ts}#b`)).toBeUndefined();
    // Waiting longer than read_s: undeliverable.
    r.tick(T0 + 120 * S);
    expect(r.alert("delivery.undeliverable", `slack:T00000001/${D}/${a.ts}#b`)).toBe("open");
    expect(r.alert("delivery.undeliverable", `slack:T00000001/${D}/${b.ts}#b`)).toBeUndefined();
    r.tick(T0 + 125 * S);
    expect(r.alert("delivery.undeliverable", `slack:T00000001/${D}/${b.ts}#b`)).toBe("open");
    r.at(T0 + 200 * S);
    r.connect("m1", lanes("alpha"));
    const got = r.delivers("m1");
    expect(got.map((e) => [e.text, e.late, e.attempt])).toEqual([["first", true, 1], ["second", true, 1]]);
    expect(r.ledger(D, a.ts)).toEqual({ b1: "sent", b2: "skipped" });
    r.receipt("m1", got[0]!.key, "accepted");
    expect(r.alert("delivery.undeliverable", `slack:T00000001/${D}/${a.ts}#b`)).toBe("cleared");
  });

  test("b1 failed and every other rank offline: the group waits (not dropped) and b1 is retried on the next heartbeat change", () => {
    const r = rig();
    r.disconnect("m2");
    const m = human();
    r.intake(m);
    r.receipt("m1", r.delivers("m1")[0]!.key, "unreachable");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "waiting", b2: "skipped" });
    expect(r.core.messageView(D, m.ts)?.text).toBe("hello");
    r.core.heartbeat("m1", lanes(["alpha", "busy"]), [], r.now);
    expect(r.delivers("m1").map((e) => e.attempt)).toEqual([1, 2]);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent", b2: "skipped" });
  });

  test("every rank declined: exhausted with nobody holding it, undeliverable at once", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    r.ack("m1", r.delivers("m1")[0]!.ack!.token, "decline");
    r.ack("m2", r.delivers("m2")[0]!.ack!.token, "decline");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "declined", b2: "declined" });
    expect(r.alert("delivery.undeliverable", `slack:T00000001/${D}/${m.ts}#b`)).toBe("open");
    expect(r.core.messageView(D, m.ts)).toMatchObject({ final: true, text: null });
  });

  test("exhausted while a timed-out rank still holds it: open, no alert, and its late done still completes it", () => {
    const r = rig();
    r.disconnect("m2");
    const m = human();
    r.intake(m);
    const [e] = r.delivers("m1");
    r.receipt("m1", e!.key, "accepted");
    r.tick(T0 + 600 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "timeout", b2: "skipped" });
    expect(r.alert("delivery.undeliverable", `slack:T00000001/${D}/${m.ts}#b`)).toBeUndefined();
    r.ack("m1", e!.ack!.token, "done");
    expect(r.ledger(D, m.ts)).toEqual({ b1: "done", b2: "skipped" });
  });

  test("observers: wait for an offline machine, get the copy on reconnect; final at any receipt", () => {
    const r = rig({ cc: ["lane:gamma"] });
    r.disconnect("m3");
    const m = human();
    r.intake(m);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent", "cc:gamma": "waiting" });
    r.at(T0 + 90 * S);
    r.connect("m3", lanes("gamma"));
    const [obs] = r.delivers("m3");
    expect(obs).toMatchObject({ label: "cc:gamma", role: "observer", late: true });
    r.receipt("m3", obs!.key, "unreachable");
    expect(r.ledger(D, m.ts)["cc:gamma"]).toBe("failed"); // no failover for observers
    // An observer's ack is recorded and changes nothing.
    expect(r.core.messageView(D, m.ts)?.final).toBe(false);
  });

  test("a sent observer whose machine drops waits again and is re-sent on reconnect", () => {
    const r = rig({ cc: ["lane:gamma"] });
    const m = human();
    r.intake(m);
    r.disconnect("m3");
    expect(r.ledger(D, m.ts)["cc:gamma"]).toBe("waiting");
    r.connect("m3", lanes("gamma"));
    expect(r.delivers("m3").map((e) => e.attempt)).toEqual([1, 2]);
  });

  test("a replaced socket keeps its machine online: its sent rows are re-sent after the next first heartbeat", () => {
    const r = rig();
    const m = human();
    r.intake(m);
    r.at(T0 + 10 * S);
    r.core.authenticated("m1", "0.1.1", r.now); // the newer socket (the Durable Object closed the old one, 4409)
    r.core.heartbeat("m1", lanes("alpha"), [], r.now, true);
    expect(r.delivers("m1").map((e) => e.attempt)).toEqual([1, 2]);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "sent" });
    // The clock did not restart.
    r.tick(T0 + 120 * S);
    expect(r.ledger(D, m.ts)).toEqual({ b1: "timeout", b2: "sent" });
  });
});

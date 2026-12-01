// The Router's admin HTTP API (Authorization: Bearer <ROUTER_ADMIN_TOKEN>, checked by the Worker before a request
// gets here), as pure logic: method + path + query + parsed JSON body → status + JSON body. No Cloudflare types.
//
//   GET    /router/health                       {ok, mode, epoch, machines:[{machine, online, last_seen}], open_deliveries, alerts_open}
//   PUT    /router/machines/<m>  {pubkey}       enroll, or rotate the key
//   DELETE /router/machines/<m>                 revoke (closes its socket)
//   GET    /router/lanes                        {lanes:[{lane, machine, cwd, placed_at, prev_machine}], audit:[last 100]}
//   PUT    /router/lanes/<lane>  {machine, cwd?} seed or move (audit lane.seed)
//   GET    /router/routes                       {routes:[…]}
//   PUT    /router/routes        {channel, thread_ts?, to, cc?, from?, read_s?, queue_max_s?, ack_s?, fallback?, offline?}
//   DELETE /router/routes?channel=&thread_ts=
//   GET    /router/messages?channel=&ts=        {id, app, text (null once final), final, at, deliveries:[…]}, 404 if unknown
//   GET    /router/alerts                       {alerts:[{kind, subject, state, since, detail}]}

import { checkRoute, type RouteInput, type RouterCore } from "./core.ts";
import { CHANNEL, TS } from "./wire.ts";

export type AdminRequest = { method: string; path: string; query: URLSearchParams; body: unknown };
export type AdminResponse = { status: number; body: unknown };

const bad = (error: string, status = 400): AdminResponse => ({ status, body: { ok: false, error } });
const ok = (body: unknown): AdminResponse => ({ status: 200, body });

export function admin(core: RouterCore, req: AdminRequest, now: number): AdminResponse {
  const { method, path, query, body } = req;
  const obj = body && typeof body === "object" && !Array.isArray(body) ? (body as Record<string, unknown>) : undefined;
  const allow = (...methods: string[]): AdminResponse | null => (methods.includes(method) ? null : bad(`method not allowed (${methods.join(", ")})`, 405));

  if (path === "/router/health") return allow("GET") ?? ok(core.health(now));
  if (path === "/router/lanes") return allow("GET") ?? ok(core.lanesView());
  if (path === "/router/alerts") return allow("GET") ?? ok(core.alertsView());

  let m = /^\/router\/machines\/([^/]+)$/.exec(path);
  if (m) {
    const machine = decodeURIComponent(m[1]!);
    if (method === "PUT") {
      if (!obj || typeof obj.pubkey !== "string") return bad("want {pubkey}");
      const r = core.enroll(machine, obj.pubkey, now);
      return r.ok ? ok(r) : bad(r.error);
    }
    if (method === "DELETE") return core.revoke(machine, now) ? ok({ ok: true, machine }) : bad(`machine ${machine} is not enrolled`, 404);
    return bad("method not allowed (PUT, DELETE)", 405);
  }

  m = /^\/router\/lanes\/([^/]+)$/.exec(path);
  if (m) {
    const no = allow("PUT");
    if (no) return no;
    if (!obj || typeof obj.machine !== "string" || (obj.cwd !== undefined && typeof obj.cwd !== "string")) return bad("want {machine, cwd?}");
    const r = core.seedLane(decodeURIComponent(m[1]!), obj.machine, obj.cwd as string | undefined, now);
    return r.ok ? ok({ ok: true, lane: r.lane }) : bad(r.error);
  }

  if (path === "/router/routes") {
    if (method === "GET") return ok(core.routesView());
    if (method === "PUT") {
      const errs = checkRoute(body);
      return errs.length ? bad(errs.join("; ")) : ok({ ok: true, route: core.putRoute(body as RouteInput, now) });
    }
    if (method === "DELETE") {
      const channel = query.get("channel") ?? "";
      const thread_ts = query.get("thread_ts") ?? "";
      if (!CHANNEL.test(channel) || (thread_ts !== "" && !TS.test(thread_ts))) return bad("want ?channel=<id>[&thread_ts=<ts>]");
      return core.deleteRoute(channel, thread_ts, now) ? ok({ ok: true }) : bad("no such route", 404);
    }
    return bad("method not allowed (GET, PUT, DELETE)", 405);
  }

  if (path === "/router/messages") {
    const no = allow("GET");
    if (no) return no;
    const channel = query.get("channel") ?? "";
    const ts = query.get("ts") ?? "";
    if (!CHANNEL.test(channel) || !TS.test(ts)) return bad("want ?channel=<id>&ts=<ts>");
    const v = core.messageView(channel, ts);
    return v ? ok(v) : bad("unknown message", 404);
  }

  return bad("not found", 404);
}

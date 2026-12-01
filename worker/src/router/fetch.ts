// The Worker side of the Router: /router/* and POST /slack/events/<app>. index.ts calls this only when the ROUTER
// binding exists; without it those paths answer 404 exactly as before.
//
//   POST /slack/events/<app>  Slack Events API for one app: its own signing secret SLACK_SIGNING_SECRET_<APP> (app
//                             upper-cased, "-" → "_"; missing → 404), optional SLACK_TEAM_ID_<APP>. The same
//                             pre-checks as /slack/events. The event goes to the Router (intake RPC); when
//                             ROUTER_BELL_APP is <app> it also rings the relay's doorbell exactly as /slack/events
//                             does, so one Slack Request URL can feed both.
//   GET  /router/link         the machines' WebSocket (aip/1 link; auth is the challenge, inside the object)
//   /router/*                 admin API, Authorization: Bearer <ROUTER_ADMIN_TOKEN> (unset → always 401)

import type { Env, Relay } from "../index.ts";
import { MAX_BODY_BYTES, doorbellOf, plausiblySigned, readLimited, safeEqual, verifySlack } from "../slack.ts";
import type { Router } from "./do.ts";
import { intakeOf } from "./intake.ts";
import { LINK_PATH, NAME } from "./wire.ts";

/** The Worker variable for one app's setting: SLACK_SIGNING_SECRET_<APP>, app upper-cased, "-" → "_". */
export const appVar = (prefix: string, app: string): string => `${prefix}_${app.toUpperCase().replace(/-/g, "_")}`;

const notFound = (): Response => new Response("not found", { status: 404 });

function envString(env: Env, name: string): string | undefined {
  const v = (env as unknown as Record<string, unknown>)[name];
  return typeof v === "string" && v ? v : undefined;
}

export async function routerFetch(
  req: Request, url: URL, env: Env, router: DurableObjectStub<Router>, relay: DurableObjectStub<Relay>,
): Promise<Response> {
  const ev = /^\/slack\/events\/([^/]+)$/.exec(url.pathname);
  if (ev) return slackEvents(req, ev[1]!, env, router, relay);
  if (url.pathname === LINK_PATH) {
    if (req.method !== "GET") return new Response("method not allowed", { status: 405 });
    if (req.headers.get("upgrade")?.toLowerCase() !== "websocket") return new Response("upgrade required", { status: 426 });
    return router.fetch(req);
  }
  if (url.pathname.startsWith("/router/")) {
    const token = env.ROUTER_ADMIN_TOKEN;
    if (!token || !safeEqual(req.headers.get("authorization") ?? "", `Bearer ${token}`)) return new Response("unauthorized", { status: 401 });
    return router.fetch(req);
  }
  return notFound();
}

async function slackEvents(req: Request, app: string, env: Env, router: DurableObjectStub<Router>, relay: DurableObjectStub<Relay>): Promise<Response> {
  const secret = NAME.test(app) ? envString(env, appVar("SLACK_SIGNING_SECRET", app)) : undefined;
  if (!secret) return notFound();
  if (req.method !== "POST") return new Response("method not allowed", { status: 405 });
  const timestamp = req.headers.get("x-slack-request-timestamp");
  const signature = req.headers.get("x-slack-signature");
  if (!plausiblySigned(timestamp, signature, Date.now() / 1000)) return new Response("bad signature", { status: 401 });
  if (Number(req.headers.get("content-length") ?? 0) > MAX_BODY_BYTES) return new Response("too large", { status: 413 });
  const body = await readLimited(req.body);
  if (body === null) return new Response("too large", { status: 413 });
  if (!(await verifySlack(secret, timestamp, signature, body, Date.now() / 1000))) return new Response("bad signature", { status: 401 });
  let payload: { type?: unknown; challenge?: unknown };
  try {
    payload = JSON.parse(body) as typeof payload;
  } catch {
    return new Response("bad json", { status: 400 });
  }
  if (payload.type === "url_verification" && typeof payload.challenge === "string") {
    return new Response(payload.challenge, { headers: { "content-type": "text/plain" } });
  }
  // The doorbell first: a Router that fails (500, so Slack retries) never delays a bell, and the retry's bell
  // collapses on the relay's UNIQUE (channel, ts, rid).
  if (env.ROUTER_BELL_APP === app) {
    const bell = doorbellOf(payload, env.SLACK_TEAM_ID || undefined);
    if (bell) await relay.ring(bell);
  }
  // One SQLite transaction in the Router: dedupe (event_id, then team/channel/ts), store, route.
  const intake = intakeOf(payload, envString(env, appVar("SLACK_TEAM_ID", app)));
  if (intake) await router.intake(app, intake);
  return new Response(null, { status: 200 });
}

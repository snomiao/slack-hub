// The router's intake: one Events API payload → the message the router routes. Pure (no Cloudflare types), tested
// under bun (tests/router-intake.test.ts).
//
// Unlike the relay's doorbell (slack.ts), this keeps the text: the router hands it to the machine that serves the
// target lane, so no machine needs a Slack token to read it. The Router keeps it only for routed messages and only
// until every delivery of the message is final, at most 7 days (see core.ts).

import { SKIP_SUBTYPES, selfPost } from "../slack.ts";
import { CHANNEL, TS } from "./wire.ts";

/** One message as the router routes it. */
export type RoutedMessage = {
  /** the payload's team_id (T…), or "-" when absent */
  team: string;
  channel: string;
  ts: string;
  /** set on a reply only (a root has none, even when Slack sends thread_ts == ts) */
  thread_ts?: string;
  /** the sender: a U…/W… user id, else the bot id, else "" */
  user: string;
  /** a person: a U…/W… user, no bot_id, not a bot_message, not the receiving app's own bot */
  human: boolean;
  /** posted by a bot (bot_id or subtype bot_message) */
  bot: boolean;
  /** posted by the receiving app's own bot: never delivered */
  self: boolean;
  text: string;
  /** attached files' names (never their content) */
  files?: string[];
  /** a thread root's "[lane] …" prefix (after an optional :emoji: and *; "[lane@host]" too) */
  root?: string;
};

/** What the router learns from one event_callback: always the app's sign of life (event_id when Slack sent one),
 *  and the message when the event is one it can route. */
export type IntakeEvent = { event_id?: string; message?: RoutedMessage };

const USER = /^[UW][A-Z0-9]{2,}$/;
/** "[alpha] …", ":robot_face: *[alpha]* …", "[alpha@host] …" → alpha */
export const ROOT_PREFIX = /^(?::[a-z0-9_+-]+:\s*)?\*?\[([a-z0-9][a-z0-9-]{0,31})(?:@[a-z0-9-]+)?\]/;

/** The intake view of one Events API payload; null when it is not an event_callback (or another team's, when
 *  `teamId` is set). */
export function intakeOf(payload: unknown, teamId?: string): IntakeEvent | null {
  if (!payload || typeof payload !== "object") return null;
  const p = payload as { type?: unknown; team_id?: unknown; event_id?: unknown; api_app_id?: unknown; authorizations?: unknown; event?: unknown };
  if (p.type !== "event_callback" || !p.event || typeof p.event !== "object") return null;
  if (teamId && p.team_id !== teamId) return null;
  const out: IntakeEvent = typeof p.event_id === "string" && p.event_id ? { event_id: p.event_id } : {};
  const m = messageOf(p, p.event as Record<string, unknown>);
  if (m) out.message = m;
  return out;
}

function messageOf(p: { team_id?: unknown; api_app_id?: unknown; authorizations?: unknown }, e: Record<string, unknown>): RoutedMessage | null {
  if (e.type !== "message" && e.type !== "app_mention") return null;
  if (typeof e.subtype === "string" && SKIP_SUBTYPES.has(e.subtype)) return null;
  if (e.hidden === true) return null;
  const { channel, ts } = e;
  // The link carries Slack's own ts shape only (the subrouter rejects anything else).
  if (typeof channel !== "string" || !CHANNEL.test(channel) || typeof ts !== "string" || !TS.test(ts)) return null;
  const thread_ts = typeof e.thread_ts === "string" && TS.test(e.thread_ts) && e.thread_ts !== ts ? e.thread_ts : undefined;
  const self = selfPost(p, e) !== undefined;
  const userId = typeof e.user === "string" && USER.test(e.user) ? e.user : undefined;
  const botId = typeof e.bot_id === "string" && e.bot_id ? e.bot_id : undefined;
  const bot = botId !== undefined || e.subtype === "bot_message";
  const text = typeof e.text === "string" ? e.text : "";
  const files = Array.isArray(e.files)
    ? e.files.flatMap((f) => (f && typeof f === "object" && typeof (f as { name?: unknown }).name === "string" ? [(f as { name: string }).name] : []))
    : [];
  const root = thread_ts === undefined ? ROOT_PREFIX.exec(text)?.[1] : undefined;
  return {
    team: typeof p.team_id === "string" && p.team_id ? p.team_id : "-",
    channel, ts,
    ...(thread_ts !== undefined ? { thread_ts } : {}),
    user: userId ?? botId ?? "",
    human: userId !== undefined && !bot && !self,
    bot, self, text,
    ...(files.length ? { files } : {}),
    ...(root !== undefined ? { root } : {}),
  };
}

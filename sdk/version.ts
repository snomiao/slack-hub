// What the relay and its clients tell each other about themselves: the relay
// puts both in its hello and /health, a client in the query of /ws and
// /stream. A peer that sends neither is served exactly as before.

/** slack-hub's version. `bun run build` writes it from package.json
 *  (scripts/sdk-version.ts), which a release stamps before building. */
export const VERSION = "1.8.0";

/** The relay protocol, raised whenever the relay's behaviour on the wire
 *  changes incompatibly. 1 is the `slack-hub-relay.v1` WebSocket and the
 *  /stream events; a peer that reports no protocol speaks 1. */
export const RELAY_PROTOCOL = 1;

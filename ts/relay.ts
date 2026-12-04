// CLI compatibility exports: all relay transports live in the public client SDK.
export * from "../sdk/client.ts";
import SlackHubClient, { type RelayOptions, type Subscribe } from "../sdk/client.ts";

/** CLI entry point, backed by the same client exported as slack-hub/client. */
export function relaySubscriber(baseUrl: string, token: string, idleMs = 70_000, options: RelayOptions = {}): Subscribe {
  return new SlackHubClient({ url: baseUrl, token, idleMs, ...options }).subscribe;
}

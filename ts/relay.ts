// CLI compatibility exports: all relay transports live in the public client SDK.
export * from "../sdk/client.ts";
import SlackHubClient, { type RelayOptions, type Subscribe } from "../sdk/client.ts";

/** CLI entry point, backed by the same client exported as slack-hub/client. */
export function relaySubscriber(baseUrl: string, token: string, idleMs = 70_000, options: RelayOptions = {}): Subscribe {
  return new SlackHubClient({ url: baseUrl, token, idleMs, ...options }).subscribe;
}

/** How a relay notice (relayNotice) tells the CLI's user to update it. */
export const UPDATE_CLI = "update this one: slack upgrade";

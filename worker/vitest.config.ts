// The worker suite: the Worker and its Durable Objects (relay + Router) inside workerd via miniflare, against
// wrangler.router.jsonc. Fully local: no Cloudflare account, nothing deployed, nothing sent to Slack. The bindings
// below are test-only values. Run: `bun run test:worker` from the repo root, or here
// `node node_modules/vitest/vitest.mjs run`.
import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.router.jsonc" },
      remoteBindings: false,
      miniflare: {
        bindings: {
          SLACK_SIGNING_SECRET: "test-relay-secret",
          RELAY_TOKEN: "test-relay-token",
          ROUTER_ADMIN_TOKEN: "test-admin-token",
          // Two intake apps: acme (whose events also ring the relay's doorbell) and acme-ops (one team only).
          SLACK_SIGNING_SECRET_ACME: "test-acme-secret",
          SLACK_SIGNING_SECRET_ACME_OPS: "test-acme-ops-secret",
          SLACK_TEAM_ID_ACME_OPS: "T00000001",
          ROUTER_BELL_APP: "acme",
          // Lets the tests move the Router's clock (Router.tickAt); a deployment never sets it.
          ROUTER_TEST_SEAM: "1",
        },
      },
    }),
  ],
  test: { include: ["test/**/*.test.ts"], testTimeout: 20_000 },
});

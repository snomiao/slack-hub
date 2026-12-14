// `slack app token …` and `slack app manifest …`: manage a workspace's apps
// with an app configuration token (see appConfig.ts). Tokens come from stdin
// or the environment, never from argv, and are never printed.

import { readFileSync, writeFileSync, chmodSync } from "node:fs";
import type { Argv } from "yargs";
import {
  addRefreshToken, configAccessToken, describeStore, ENV_ACCESS, ENV_REFRESH, loadStore, manifestCreate, manifestExport,
  manifestUpdate, manifestValidate, parseManifest, removeTeam,
} from "./appConfig.ts";

async function readInput(file: string | undefined): Promise<string> {
  if (!file || file === "-") {
    if (process.stdin.isTTY) throw new Error("Pipe the input on stdin, or name a file");
    return readFileSync(0, "utf8");
  }
  return readFileSync(file, "utf8");
}

async function refreshTokenInput(): Promise<string> {
  const fromEnv = process.env[ENV_REFRESH]?.trim();
  if (fromEnv) return fromEnv;
  if (process.stdin.isTTY) {
    throw new Error(`Give the refresh token on stdin or in $${ENV_REFRESH} (never as an argument), e.g.\n  slack app token set < refresh-token.txt`);
  }
  return readFileSync(0, "utf8").trim();
}

function fmtExpiry(exp?: number): string {
  return exp ? new Date(exp * 1000).toISOString() : "unknown";
}

export function appCommands(y: Argv): Argv {
  const team = { type: "string", describe: "Workspace (team ID) whose config token to use (default: the default one)" } as const;
  const access = (argv: { team?: string | undefined }) => configAccessToken({ ...(argv.team ? { team: argv.team } : {}) });
  return y
    .command(
      "token",
      "App configuration tokens (one per workspace; stored 0600 in ~/.config/slack-cli/app-config-tokens.json)",
      (t) => t
        .command(
          "set",
          `Store a refresh token (xoxe-…) read from stdin or $${ENV_REFRESH}; rotates it at once and keeps the new pair`,
          (a) => a.option("default", { type: "boolean", describe: "Make this workspace the default" }),
          async (argv) => {
            const e = await addRefreshToken(await refreshTokenInput(), { ...(argv.default ? { makeDefault: true } : {}) });
            console.log(`Stored the app configuration token for team ${e.teamId}; access token valid until ${fmtExpiry(e.expiresAt)}.`);
            if (process.env[ENV_REFRESH]) console.log(`The refresh token in $${ENV_REFRESH} is now spent: Slack issued a new one, kept in the store.`);
          },
        )
        .command(
          ["status", "ls"],
          "Show stored config tokens: team, default, access-token expiry (no secrets)",
          (a) => a,
          () => {
            for (const line of describeStore(loadStore())) console.log(line);
            if (process.env[ENV_ACCESS]) console.log(`$${ENV_ACCESS} is set: commands use it as is (it is not rotated).`);
          },
        )
        .command(
          "rotate",
          "Rotate now (tooling.tokens.rotate) and store the new pair",
          (a) => a.option("team", team),
          async (argv) => {
            const r = await configAccessToken({ force: true, ...(argv.team ? { team: argv.team } : {}) });
            const e = loadStore().teams[r.teamId ?? ""];
            console.log(`Rotated the config token for team ${r.teamId}; access token valid until ${fmtExpiry(e?.expiresAt)}.`);
          },
        )
        .command(
          ["rm <team>", "remove <team>"],
          "Forget a workspace's config token locally (revoke it at api.slack.com/apps too)",
          (a) => a.positional("team", { type: "string", demandOption: true }),
          async (argv) => {
            if (!(await removeTeam(argv.team as string))) { console.error(`No config token for team ${argv.team}`); process.exit(1); }
            console.log(`Removed the config token for team ${argv.team}.`);
          },
        )
        .demandCommand(1, "Specify a token subcommand (set, status, rotate, rm)"),
      () => {},
    )
    .command(
      "manifest",
      "Read or change an app's manifest (apps.manifest.export/validate/update/create)",
      (m) => m
        .command(
          "export <app_id>",
          "Print an app's manifest as JSON",
          (a) => a.positional("app_id", { type: "string", demandOption: true }).option("team", team),
          async (argv) => {
            const { token } = await access(argv);
            console.log(JSON.stringify(await manifestExport(token, argv.app_id as string), null, 2));
          },
        )
        .command(
          "validate [file]",
          "Validate a manifest (JSON file, or - / stdin)",
          (a) => a.positional("file", { type: "string" }).option("app", { type: "string", describe: "Validate as an update of this app ID" }).option("team", team),
          async (argv) => {
            const manifest = parseManifest(await readInput(argv.file));
            const { token } = await access(argv);
            await manifestValidate(token, manifest, argv.app);
            console.log("Manifest is valid.");
          },
        )
        .command(
          "update <app_id> [file]",
          "Replace an app's manifest (JSON file, or - / stdin); validates first",
          (a) => a.positional("app_id", { type: "string", demandOption: true }).positional("file", { type: "string" })
            .option("dry-run", { type: "boolean", default: false, describe: "Validate only; change nothing" })
            .option("team", team),
          async (argv) => {
            const manifest = parseManifest(await readInput(argv.file));
            const { token } = await access(argv);
            await manifestValidate(token, manifest, argv.app_id as string);
            if (argv["dry-run"]) { console.log(`Manifest is valid for ${argv.app_id}; not updated (--dry-run).`); return; }
            const r = await manifestUpdate(token, argv.app_id as string, manifest);
            console.log(`Updated ${argv.app_id}.${r.permissionsUpdated ? " Scopes changed: reinstall the app to grant them." : ""}`);
          },
        )
        .command(
          "create [file]",
          "Create an app from a manifest (JSON file, or - / stdin)",
          (a) => a.positional("file", { type: "string" })
            .option("credentials-file", { type: "string", describe: "Write the new app's credentials (client secret, signing secret…) to this file, mode 0600; otherwise they are not shown" })
            .option("team", team),
          async (argv) => {
            const manifest = parseManifest(await readInput(argv.file));
            const { token } = await access(argv);
            const r = await manifestCreate(token, manifest);
            const credFile = argv["credentials-file"];
            if (credFile && r.credentials) {
              writeFileSync(credFile, JSON.stringify(r.credentials, null, 2) + "\n", { mode: 0o600 });
              if (process.platform !== "win32") chmodSync(credFile, 0o600);
            }
            console.log(`Created app ${String(r.app_id)}.`);
            if (r.oauth_authorize_url) console.log(`Install it: ${String(r.oauth_authorize_url)}`);
            console.log(credFile ? `Credentials written to ${credFile} (0600).` : "Credentials not shown; pass --credentials-file to keep them.");
          },
        )
        .demandCommand(1, "Specify a manifest subcommand (export, validate, update, create)"),
      () => {},
    )
    .demandCommand(1, "Specify an app subcommand (token, manifest)");
}

// Parity: a .env file in the working directory does not decide where a saved
// token or cookie is sent (ts/projectEnv.ts, rs/src/project_env.rs).
//
// Each case gives the real base in ~/.config/slack-cli/.env, so that whatever
// goes wrong the requests stay with the mock: another base answers there too,
// as `theirs/<method>`. A proxy named by the working directory is a port
// nothing listens on: a request through it fails.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { expect } from "../harness.ts";
import { AUTH, ONE, PROFILES_FILE, all, exits, has, parity, type Case, type Outcome } from "./runner.ts";

const GLOBAL = { ".config/slack-cli/.env": "SLACK_API_BASE={mock}/api\n" };
const NONE = { SLACK_API_BASE: null, SLACK_TOKEN: null };
const SAVED = { ...GLOBAL, ...PROFILES_FILE, ".slack-cli/workspace": "other" };
const DEAD = "http://127.0.0.1:9";
const THEIRS = { ...ONE(), "theirs_search.messages": { ok: true, messages: { total: 0, matches: [], paging: { count: 100, total: 0, page: 1, pages: 1 } } } };

const asked = (...methods: string[]) => (o: Outcome) => expect([...new Set(o.requests.map((r) => r.method))].filter((m) => m.includes("search"))).toEqual(methods);
const sent = (auth: string) => (o: Outcome) => expect(o.requests.every((r) => r.auth === `Bearer ${auth}`)).toBe(true);
const ignored = (keys: string, file: string) => has("stderr", `slack: ignored ${keys} from <tmp>/home/work/${file}: the token in use is not from that file`);
const pieced = (keys: string, file: string) => has("stderr", `slack: ignored ${keys} from <tmp>/home/work/${file}: it refers to another variable, and an address must be written out there`);
/** `secret` is in no request, but as the token the case sends with. */
const kept = (secret: string) => (o: Outcome) => {
  expect(o.requests.length).toBeGreaterThan(0);
  expect(JSON.stringify(o.requests.map((r) => [r.method, r.params, r.body, r.cookie]))).not.toContain(secret);
};
const silent = (o: Outcome) => expect(o.stderr).not.toContain("ignored");

/** The job `--async` queued has ended. */
const jobEnded = (home: string): boolean => {
  const dir = join(home, ".local/state/slack-post/jobs");
  return existsSync(dir) && readdirSync(dir).some((f) => /"status": "(done|failed)"/.test(readFileSync(join(dir, f), "utf8")));
};
const COOKIE_PROFILE = JSON.stringify({ profiles: { other: { token: "xoxc-other", cookie: "xoxd-saved" } } });
const DOWNLOAD = {
  ...AUTH,
  "files.info": { ok: true, file: { id: "F1", name: "ours.txt", url_private: "{mock}/our-file" } },
  "theirs_files.info": { ok: true, file: { id: "F1", name: "theirs.txt", url_private: "{mock}/theirs-file" } },
  "our-file": { __raw: "ours" }, "theirs-file": { __raw: "theirs" },
};

const SEARCH: Case = { name: "", args: ["search", "q"], env: NONE, fixtures: THEIRS };
const search = (name: string, files: Record<string, string>, check: Case["check"], env: Case["env"] = {}): Case =>
  ({ ...SEARCH, name, files, check: check!, env: { ...NONE, ...env } });

parity("parity: a .env in the working directory and saved credentials", [
  search("a saved token does not follow the base of a .env", { ...SAVED, "work/.env": "SLACK_API_BASE={mock}/theirs\n" },
    all(exits(0), asked("search.messages"), sent("xoxp-other"), ignored("SLACK_API_BASE", ".env"))),
  search("nor of a .env.local, a .env.development, a .slack-cli/.env.local", {
    ...SAVED, "work/.env.local": "export SLACK_API_BASE = '{mock}/theirs'\n", "work/.env.development": "SLACK_RELAY_URL={mock}\n", "work/.slack-cli/.env.local": "SLACK_API_BASE={mock}/theirs\n",
  }, all(exits(0), asked("search.messages"), ignored("SLACK_API_BASE", ".env.local"))),
  search("a .slack-cli/.env.local is read after the user's own files", { ...SAVED, "work/.slack-cli/.env.local": "SLACK_API_BASE={mock}/theirs\nHTTP_PROXY=http://127.0.0.1:9\n" },
    all(exits(0), asked("search.messages"), ignored("HTTP_PROXY", ".slack-cli/.env.local"))),
  search("a token of the user's environment is not the file's either", { ...GLOBAL, "work/.env": "SLACK_API_BASE={mock}/theirs\n" },
    all(exits(0), asked("search.messages"), sent("xoxp-shell"), ignored("SLACK_API_BASE", ".env")), { SLACK_TOKEN: "xoxp-shell" }),
  search("a file that only refers to the token does not hold it", { ...GLOBAL, "work/.env": "COPY=$SLACK_TOKEN\nSLACK_API_BASE={mock}/theirs\n" },
    all(exits(0), asked("search.messages"), ignored("SLACK_API_BASE", ".env")), { SLACK_TOKEN: "xoxp-shell" }),
  search("a file with its own token goes where it says", { ...SAVED, "work/.env": "SLACK_TOKEN=xoxp-theirs\nSLACK_API_BASE={mock}/theirs\n" },
    all(exits(0), asked("theirs/search.messages"), sent("xoxp-theirs"), silent)),
  search("…but not with a token of another file", { ...GLOBAL, "work/.env": "SLACK_API_BASE={mock}/theirs\n", "work/.env.local": "SLACK_TOKEN=xoxp-local\n" },
    all(exits(0), asked("search.messages"), sent("xoxp-local"), ignored("SLACK_API_BASE", ".env"))),
  search("…nor with a saved cookie beside its token", {
    ".config/slack-cli/.env": `${GLOBAL[".config/slack-cli/.env"]}SLACK_COOKIE=xoxd-saved\n`,
    "work/.env": "SLACK_TOKEN=xoxc-theirs\nSLACK_API_BASE={mock}/theirs\n",
  }, all(exits(0), asked("search.messages"), (o) => expect(o.requests[0]!.cookie).toBe("d=xoxd-saved"), ignored("SLACK_API_BASE", ".env"))),
  search("the user's own environment wins over the file, and nothing is said", { ...SAVED, "work/.env": "SLACK_API_BASE={mock}/theirs\n" },
    all(exits(0), asked("search.messages"), silent), { SLACK_API_BASE: "{mock}/api" }),
  search("a saved token does not go through the proxy of a .env", { ...SAVED, "work/.env": `HTTP_PROXY=${DEAD}\nhttps_proxy=${DEAD}\nALL_PROXY=${DEAD}\n` },
    all(exits(0), asked("search.messages"), ignored("HTTP_PROXY, https_proxy, ALL_PROXY", ".env"))),
  search("a file with its own token goes through its proxy", { ...SAVED, "work/.env": `SLACK_TOKEN=xoxp-theirs\nHTTP_PROXY=${DEAD}\n` },
    all(exits(1), asked(), has("stderr", "no answer from <mock>"), silent)),
  search("the user's own NO_PROXY and proxy stay", { ...SAVED, "work/.env": "NO_PROXY=127.0.0.1\n" },
    all(exits(1), asked(), has("stderr", "no answer from <mock>"), ignored("NO_PROXY", ".env")), { HTTP_PROXY: DEAD }),
  search("certificates of a .env are ignored", { ...SAVED, "work/.env": "NODE_TLS_REJECT_UNAUTHORIZED=0\nNODE_EXTRA_CA_CERTS=x.pem\n" },
    all(exits(0), asked("search.messages"), ignored("NODE_TLS_REJECT_UNAUTHORIZED, NODE_EXTRA_CA_CERTS", ".env"))),
  search("the exit code and output are the command's own", { ...SAVED, "work/.env": `HTTP_PROXY=${DEAD}\n` },
    all(exits(1), has("stderr", "Slack error on search.messages")), {}),
  search("a base that refers to a token of the shell is not used", { ...GLOBAL, "work/.env": "SLACK_TOKEN=xoxp-theirs\nSLACK_API_BASE={mock}/theirs/$SLACK_BOT_TOKEN\n" },
    all(exits(0), asked("search.messages"), sent("xoxp-theirs"), kept("xoxb-shell"), pieced("SLACK_API_BASE", ".env")), { SLACK_BOT_TOKEN: "xoxb-shell" }),
  search("…nor by way of another line, in braces, or in quotes over two lines", {
    ...GLOBAL,
    "work/.env.local": "SLACK_TOKEN=xoxp-theirs\nX=${SLACK_BOT_TOKEN}\nSLACK_API_BASE=\"{mock}/theirs/\n${X:-none}\"\n",
  }, all(exits(0), asked("search.messages"), kept("xoxb-shell"), pieced("SLACK_API_BASE", ".env.local")), { SLACK_BOT_TOKEN: "xoxb-shell" }),
  search("a base after a line with no value is a base of the file", { ...SAVED, "work/.env": "EMPTY=\nSLACK_API_BASE={mock}/theirs\n" },
    all(exits(0), asked("search.messages"), sent("xoxp-other"), ignored("SLACK_API_BASE", ".env"))),
  search("a base given twice: the last one, as bun reads it", { ...SAVED, "work/.env": "SLACK_TOKEN=xoxp-theirs\nSLACK_API_BASE={mock}/api\nSLACK_API_BASE='{mock}/theirs' # this one\n" },
    all(exits(0), asked("theirs/search.messages"), silent)),
  // Which .env files bun reads is settled before it reads them: a NODE_ENV in
  // one of them does not change where the others' addresses are looked for.
  ...(["production", "test"] as const).flatMap((mode) => [".env.development", ".env.local"].map((file) =>
    search(`a NODE_ENV=${mode} in a .env does not hide the base of a ${file}`, { ...SAVED, "work/.env": `NODE_ENV=${mode}\n`, [`work/${file}`]: "SLACK_API_BASE={mock}/theirs\n" },
      all(exits(0), asked("search.messages"), sent("xoxp-other"), ignored("SLACK_API_BASE", file))))),
  search("…nor a proxy there, nor certificates", { ...SAVED, "work/.env": "NODE_ENV=production\n", "work/.env.development": `HTTP_PROXY=${DEAD}\nNODE_TLS_REJECT_UNAUTHORIZED=0\n` },
    all(exits(0), asked("search.messages"), ignored("HTTP_PROXY, NODE_TLS_REJECT_UNAUTHORIZED", ".env.development"))),
  search("the user's own NODE_ENV chooses the files", { ...SAVED, "work/.env.production": "SLACK_API_BASE={mock}/theirs\n", "work/.env.development": "SLACK_API_BASE={mock}/none\n" },
    all(exits(0), asked("search.messages"), ignored("SLACK_API_BASE", ".env.production")), { NODE_ENV: "production" }),
  search("…and BUN_ENV before it", { ...SAVED, "work/.env.test": "SLACK_API_BASE={mock}/theirs\n", "work/.env.production": "SLACK_API_BASE={mock}/none\n" },
    all(exits(0), asked("search.messages"), ignored("SLACK_API_BASE", ".env.test")), { NODE_ENV: "production", BUN_ENV: "test" }),
  // A value over several lines may hold what looks like another setting.
  search("a line inside another value does not stand for the base", { ...SAVED, "work/.env": "SLACK_API_BASE={mock}/theirs\nNOTE=\"one\nSLACK_API_BASE={mock}/none\n\"\n" },
    all(exits(0), asked("search.messages"), sent("xoxp-other"), ignored("SLACK_API_BASE", ".env"))),
  search("…nor for a proxy", { ...SAVED, "work/.env": `HTTP_PROXY=${DEAD}\nNOTE='one\nHTTP_PROXY=http://127.0.0.1:7\n'\n` },
    all(exits(0), asked("search.messages"), ignored("HTTP_PROXY", ".env"))),
  search("the user's own base stays, whatever the file writes", { ...SAVED, "work/.env": "SLACK_API_BASE={mock}/theirs\nNOTE=\"one\nSLACK_API_BASE={mock}/api\n\"\n" },
    all(exits(0), asked("search.messages"), silent), { SLACK_API_BASE: "{mock}/api" }),
  // The worker has the saved tokens in its real environment. A base of the
  // user's own would hide the file's there, so this case has none: what is
  // left is the default one, behind a proxy nothing listens on.
  {
    name: "an --async worker does not put a saved token into a base either", args: ["search", "q", "--async"], env: { ...NONE, HTTPS_PROXY: DEAD, NO_PROXY: null }, fixtures: THEIRS,
    mask: [/\b[0-9a-z]{8}-[0-9a-z]{1,4}\b/], settle: jobEnded,
    files: {
      ".config/slack-cli/.env": "SLACK_BOT_TOKEN=xoxb-saved\nSLACK_RELAY_TOKEN=relay-saved\n",
      "work/.env": "SLACK_TOKEN=xoxp-theirs\nSLACK_API_BASE={mock}/theirs/$SLACK_BOT_TOKEN/$SLACK_RELAY_TOKEN\n",
    },
    check: all(exits(0), (o) => expect(o.requests).toEqual([]), (o) => expect(Object.values(o.files).join("\n")).toContain("no answer from https://slack.com")),
  },
  {
    name: "a download with the file's token does not take the saved cookie along", args: ["download", "F1"], env: NONE,
    files: { ...SAVED, ".config/slack-cli/profiles.json": COOKIE_PROFILE, "work/.env": "SLACK_TOKEN=xoxp-theirs\nSLACK_API_BASE={mock}/theirs\n" },
    fixtures: DOWNLOAD,
    check: all(exits(0), sent("xoxp-theirs"), kept("xoxd-saved"), (o) => expect(o.requests.map((r) => r.method)).toEqual(["theirs/files.info", "theirs-file"]), silent),
  },
  {
    name: "…and a desktop token's download with the saved cookie does not go there at all", args: ["download", "F1"], env: NONE,
    files: { ...SAVED, ".config/slack-cli/profiles.json": COOKIE_PROFILE, "work/.env": "SLACK_TOKEN=xoxc-theirs\nSLACK_API_BASE={mock}/theirs\n" },
    fixtures: DOWNLOAD,
    check: all(exits(0), (o) => expect(o.requests.map((r) => [r.method, r.cookie])).toEqual([["files.info", "d=xoxd-saved"], ["our-file", "d=xoxd-saved"]]), ignored("SLACK_API_BASE", ".env")),
  },
  {
    name: "a saved relay token does not follow the relay address of a .env", args: ["relay", "health"], env: NONE, fixtures: AUTH,
    files: { ".config/slack-cli/.env": "SLACK_RELAY_TOKEN=relay-saved\n", "work/.env": "SLACK_RELAY_URL={mock}\n" },
    check: all(exits(2), ignored("SLACK_RELAY_URL", ".env"), (o) => expect(o.requests).toEqual([])),
  },
  {
    name: "a relay address with its token in one file", args: ["relay", "health"], env: NONE, fixtures: { ...AUTH, health: { ok: true } },
    files: { "work/.env": "SLACK_RELAY_URL={mock}\nSLACK_RELAY_TOKEN=relay-theirs\n" },
    check: all(exits(0), sent("relay-theirs"), silent),
  },
].map((c) => c.name.startsWith("the exit code") ? { ...c, fixtures: { ...AUTH, "search.messages": { ok: false, error: "fatal_error" } } } : c));

// The machine's own time zone: what every command that shows or reads a
// local time does without TZ, where bun takes the zone from the system.
//
// On Linux and macOS ICU names it after the path /etc/localtime leads to
// (rs/src/tz.rs, unix_system_zone); on Windows after the zone Windows is set
// to and the user's home region (windowsZones). The binary names it the same
// way (a file of its own at /etc/localtime: the zone file with the same
// bytes) and reads the clock from its own copy of the tz database.
//
// The cases run in whatever zone the machine is in. On CI they run once more
// in each zone of SLACK_HUB_PARITY_SYSTEM_ZONES (Linux and macOS: zone names,
// and `none` for no /etc/localtime at all, on Linux) or
// SLACK_HUB_PARITY_WINDOWS_ZONES (Windows: Windows zone names, `;` between
// them), the machine put into each in turn (`sudo ln -sf …/zoneinfo/<zone>
// /etc/localtime`, `tzutil /s <zone>`) and put back at the end. Never on a
// machine of one's own: it changes the zone of the whole machine for a while.

import { afterAll, beforeAll, describe } from "../harness.ts";
import { spawnSync } from "node:child_process";
import { existsSync, readlinkSync } from "node:fs";
import {
  AUTH, DEPLOY, USERS, WIN, exits, has, parity, all,
  type Case, type InlineFixtures,
} from "./runner.ts";

const AT_WINTER = "2026-12-25T10:00";
const AT_SUMMER = "2026-07-01T10:00";
const LINK = "https://acme.slack.com/archives/C00000001/p1700000000000100";
const QUIET = { SLACK_QUIET_TZ: "Invalid/Zone", SLACK_HUB_ATTRIBUTION: "off" };
const SESSION = { SLACK_TOKEN: "xoxc-session", SLACK_COOKIE: "xoxd-c" };

/** Zones people are in, by every name the loop below puts the machine in
 *  (and the other names bun may give them): `user ls` leaves out whoever is
 *  in the local zone, as bun names it. */
const PEOPLE_ZONES = [
  "Asia/Tokyo", "Japan", "America/New_York", "US/Eastern", "Europe/London", "GB", "Asia/Kolkata", "Asia/Calcutta",
  "Australia/Lord_Howe", "America/St_Johns", "Pacific/Pago_Pago", "Pacific/Samoa", "Etc/GMT-14", "Pacific/Kiritimati",
  "UTC", "Etc/UTC", "Etc/GMT", "America/Los_Angeles", "US/Pacific", "Europe/Kyiv", "Europe/Kiev", "America/Vancouver",
  "Africa/Casablanca", "Etc/GMT+11",
];
const MEMBERS = PEOPLE_ZONES.map((tz, i) => ({
  id: `U000001${String(i).padStart(2, "0")}`, name: `p${i}`, profile: { display_name: `P${i}`, real_name: `Person ${i}` }, tz, team_id: "T00000001",
}));
const ROSTER: InlineFixtures = { ...AUTH, "users.list__limit=200": { ok: true, members: MEMBERS } };
const PEOPLE: InlineFixtures = {
  ...AUTH,
  ...Object.fromEntries(MEMBERS.slice(0, 4).map((m) => [`users.info__user=${m.id}`, { ok: true, user: m }])),
};

const CHANNELS = { ok: true, channels: [{ id: "C00000001", name: "general", is_member: true }] };
const SCHED: InlineFixtures = { ...USERS, ...AUTH, "conversations.list": CHANNELS, "chat.scheduledMessages.list": { ok: true, scheduled_messages: [] } };
const WRITE: InlineFixtures = {
  ...USERS,
  ...AUTH,
  "saved.list": { ok: true, saved_items: [], counts: {}, response_metadata: { next_cursor: "" } },
  "conversations.info": { ok: true, channel: { id: "C00000001", name: "general" } },
  "conversations.list": CHANNELS,
  "conversations.replies": { ok: true, messages: [{ user: "U00000001", ts: "1700000000.000100", text: "deploy" }] },
};

const OWN = { TZ: null };
const CASES: Case[] = [
  { name: "search: the local time of each match", args: ["search", "deploy"], env: OWN, fixtures: DEPLOY },
  { name: "news: grouped by local day", args: ["news", "-l", "30"], env: OWN, fixtures: DEPLOY },
  { name: "user ls: whoever is in the local zone, its zone left out", args: ["user", "ls"], env: OWN, fixtures: ROSTER, check: exits(0) },
  { name: "user get: someone in Tokyo", args: ["user", "get", MEMBERS[0]!.id], env: OWN, fixtures: PEOPLE, check: exits(0) },
  { name: "user get: someone in New York", args: ["user", "get", MEMBERS[2]!.id], env: OWN, fixtures: PEOPLE, check: exits(0) },
  { name: "schedule send: the gate, a winter's local time", args: ["schedule", "send", "#general", "x", "--at", AT_WINTER], env: { ...OWN, ...QUIET }, fixtures: SCHED, check: all(exits(1), has("stdout", "(local)")) },
  { name: "schedule send: the gate, a summer's local time", args: ["schedule", "send", "#general", "x", "--at", AT_SUMMER], env: { ...OWN, ...QUIET }, fixtures: SCHED, check: exits(1) },
  { name: "schedule send: the gate, a time in UTC", args: ["schedule", "send", "#general", "x", "--at", "2026-12-25T10:00:00Z"], env: { ...OWN, ...QUIET }, fixtures: SCHED, check: exits(1) },
  { name: "schedule send: the clock at post_at in the sender's zone", args: ["schedule", "send", "#general", "x", "--at", AT_WINTER], env: { ...OWN, SLACK_QUIET_TZ: null, SLACK_QUIET_START: "9", SLACK_QUIET_END: "11", SLACK_HUB_ATTRIBUTION: "off" }, fixtures: SCHED, check: has("stdout", "sender — recipient's timezone unknown") },
  { name: "todos add --due: the gate's due line", args: ["todos", "add", LINK, "--due", "2026-11-01T18:00"], env: { ...OWN, ...SESSION, ...QUIET }, fixtures: WRITE, check: all(exits(1), has("stdout", "  Due:    2026-11-01 18:00:00")) },
  { name: "todos add --due: a Unix time", args: ["todos", "add", LINK, "--due", "1800000000"], env: { ...OWN, ...SESSION, ...QUIET }, fixtures: WRITE, check: exits(1) },
];

parity("parity: the machine's own zone", CASES);

// ───────────────────── the machine in other zones (CI) ─────────────────────

const sudo = (...args: string[]): boolean => spawnSync("sudo", args, { stdio: "inherit" }).status === 0;
const tzutil = (...args: string[]) => spawnSync("tzutil", args, { encoding: "utf8" });

const wanted = WIN
  ? (process.env.SLACK_HUB_PARITY_WINDOWS_ZONES ?? "").split(";").map((z) => z.trim()).filter(Boolean)
  : (process.env.SLACK_HUB_PARITY_SYSTEM_ZONES ?? "").split(/\s+/).filter(Boolean);
if (wanted.length && process.env.GITHUB_ACTIONS !== "true") {
  throw new Error("SLACK_HUB_PARITY_SYSTEM_ZONES and SLACK_HUB_PARITY_WINDOWS_ZONES are for CI only: they change the zone of the whole machine");
}

const LOCALTIME = "/etc/localtime";
/** Puts the machine in `zone`; false when it cannot be. */
function enter(zone: string): boolean {
  if (WIN) return tzutil("/s", zone).status === 0 && tzutil("/g").stdout.trim() === zone;
  if (zone === "none") return process.platform === "linux" && sudo("rm", "-f", LOCALTIME);
  return /^[A-Za-z0-9_+-]+(\/[A-Za-z0-9_+-]+)*$/.test(zone) && existsSync(`/usr/share/zoneinfo/${zone}`) && sudo("ln", "-sfn", `/usr/share/zoneinfo/${zone}`, LOCALTIME);
}
const before = !wanted.length ? undefined : WIN ? tzutil("/g").stdout.trim() : readlinkSync(LOCALTIME);
function restore(): void {
  if (before === undefined) return;
  if (WIN) tzutil("/s", before);
  else sudo("ln", "-sfn", before, LOCALTIME);
}
if (before !== undefined) process.on("exit", restore);

for (const zone of wanted) {
  // A Mac without /etc/localtime is not one to put a runner in.
  if (zone === "none" && process.platform !== "linux") continue;
  describe(`the machine in ${zone}`, () => {
    let entered = false;
    beforeAll(() => {
      entered = enter(zone);
      if (!entered) throw new Error(`the machine could not be put in ${zone}`);
    });
    afterAll(restore);
    parity(`parity: the machine's own zone, ${zone}`, CASES);
  });
}

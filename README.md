# slack — Slack CLI

A lightweight Slack CLI for quick workspace interaction from the terminal.
Two implementations of one command surface: the npm package installs a native
**Rust** binary for your platform, and ships the **TypeScript** (run by bun)
beside it. On Linux and macOS, every command has a native path. Invocations whose
inputs, configuration or platform are not proven equivalent are handed to
the TypeScript; Windows still hands entire command families back.
The parity suites ([`tests/parity.test.ts`](tests/parity.test.ts) and
[`tests/parity/`](tests/parity)) compare the two, byte for byte, on every change.

## Features

- **News** — Activity feed showing recent mentions (`to:me`), grouped by day with human-readable timestamps
- **Messages** — Browse recent messages across joined channels
- **Tail** — Stream new messages from a channel in real time (like `tail -f`)
- **Search** — Full-text search across the workspace
- **Send** — Send messages to channels, DMs, or threads with a confirm-hash safety gate (prevents accidental sends); targeting a message permalink replies in that message's thread
- **Edit / Delete** — Rewrite or remove a sent message, guarded by the same confirm-hash gate
- **React** — Add or remove an emoji reaction — a lightweight ack that doesn't grow the thread
- **Dump** — Bulk-export channel history as markdown

### Output formatting

- DM channels display as `@DisplayName`, public channels as `#channel-name`
- Slack `<@UID>` mention tokens are resolved to display names
- Slack `<!date^...>` markup is rendered as human-readable dates
- Messages are grouped by day (Today / Yesterday / weekday)

## Comparison with other Slack tools

`slack-hub` focuses on everyday workspace interaction through shell commands:
read, search, reply, and coordinate work from a terminal or an agent script.
The alternatives below serve different workflows; links point to their upstream
documentation.

| Tool | Main workflow | How it compares with this project |
| --- | --- | --- |
| **`slack-hub` (this project)** | Workspace messaging and automation | TypeScript and Rust implementations; explicit user-token setup; message previews and confirm codes for `send`, `edit`, and `delete`; `ask` waits for answers and `todo` tracks tasks through reactions. |
| [`slkcli`](https://github.com/therohitdas/slkcli) | Slack commands for macOS users and agents | Extracts credentials from the Slack desktop app for convenient onboarding. This project offers an explicit-token setup suitable for other platforms, at the cost of configuring an app and scopes. |
| [Official Slack CLI](https://docs.slack.dev/tools/slack-cli/) | Building, running, and deploying Slack apps | Choose it for Slack app development. This project's commands focus on interacting with messages in an existing workspace. |
| [Go `slack-term`](https://github.com/jpbruinsslot/slack-term) | Interactive terminal chat | Provides a full-screen terminal client. This project uses individual shell commands, which fit scripts and quick queries. The two projects are unrelated (this one was formerly also named slack-term). |
| [`wee-slack`](https://github.com/wee-slack/wee-slack) | Slack inside WeeChat | Offers ongoing chat with threads, reactions, and synchronized read markers. Choose it if you already use WeeChat; this project runs as a standalone CLI. |
| [`slackcat`](https://github.com/bcicen/slackcat) | Posting files and piped command output | Focuses on sending stdin, files, and streaming logs to Slack. This project also covers reading, searching, and following conversations. |
| [`slackdump`](https://github.com/rusq/slackdump) | Archiving and exporting Slack data | Offers dedicated archives, export formats, and a local viewer. This project's `dump` provides markdown history exports alongside everyday messaging commands. |

Choose this project when you want **scriptable conversations with a preview before
sending**. The confirmation step adds an extra invocation, and token setup requires
the appropriate Slack scopes. Reactions are immediate and do not use the confirm
gate. For a persistent chat UI or a dedicated archive, the specialized tools above
may be a better fit.

## Installation

### npm (recommended)

One package. Installing it gives you the native `slack` binary for your platform
(Linux, macOS and Windows, x64 and arm64) and the TypeScript fallback, which needs [bun](https://bun.sh).
Ordinary configurations such as a cwd bunfig.toml or proxy variables can
select the fallback; on Windows this also includes file-writing and
long-running command families. `SLACK_HUB_NO_NATIVE=1`
runs every command on the TypeScript.

`slack --version` prints the package version, the runtime that answered the
flag, and the build source, for example `2.1.0 (rust, release)`. If the
package includes the Bun fallback, a second line lists it as
`-> 2.1.0 (bun, release)`. That line describes an available route.
A Git checkout includes its short commit ID when Git is available. A
standalone development binary reports `dev`. For a specific subcommand, set
`RUSTIFY_HANDBACK_TRACE=1` to see any hand-back to Bun on stderr.

```sh
npm install -g slack-hub
# or: bun add -g slack-hub  |  pnpm add -g slack-hub
```

> **Note:** Previously published as `slack-term` and, before that, `@snomiao/slack` (both deprecated).
> Coming from `slack-term`: `npm uninstall -g slack-term && npm install -g slack-hub`. The `slack`
> command is unchanged, and existing `.slack-term/`, `~/.config/slack-term/`, `~/.slack-term/.env.local`
> and `SLACK_TERM_*` env vars keep working; the new names (`.slack-hub/`, `SLACK_HUB_*`, …) win when both exist.

### Rust (cargo)

```sh
cargo install --path rs
```

A binary built this way has no TypeScript beside it, so an input it would hand
back fails with a message saying so: use the npm package for everyday use.

## Updates

slack-hub updates itself. At most once a day, a `slack` command asks npm in
the background whether there is a newer slack-hub; the command does not wait
for the answer. When there is one, and slack-hub is a global install you can
write to (`bun add -g`, `npm install -g` or `pnpm add -g`), it is installed with
that same package manager and runs from the next command on. On a terminal,
after the command's own output, stderr says so once:

```
slack-hub 2.4.0 is installed; it runs from the next start (this is 2.3.0).
(SLACK_HUB_UPDATES=off turns these notices off.)
```

Where it cannot install, for example into an npm prefix owned by root, the
notice gives the command instead:
`slack-hub 2.4.0 is available (this is 2.3.0). Update: npm install -g slack-hub@latest`.

```sh
slack upgrade               # install the latest version now, with the manager that installed slack-hub
slack upgrade --check       # only report whether there is a newer version
slack upgrade --to 2.3.0    # a version or a dist-tag
```

To change this, set one of these in the environment (not in a `.env` file):

- `SLACK_HUB_UPDATES=notify`: check and tell, but never install.
- `SLACK_HUB_UPDATES=off`: no checks and no notices. `slack upgrade` still works.
- `SLACK_HUB_UPDATES=auto`: the default.
- `SLACK_HUB_NO_UPDATE_NOTIFIER=1` or `NO_UPDATE_NOTIFIER=1`: the same as `off`.

Updates are off in CI (when `CI` is set), when `NODE_ENV=test`, and under
`sudo`. A copy that is not a global install, such as a project's dependency, an
`npx` or `bunx` run, or a checkout, is never updated and prints no notice: its
project's lockfile decides. There, `slack upgrade` says how to update it
instead. When a background install is under way, `slack upgrade` waits for it
rather than installing beside it.

The check and the install run in slack-hub's cache directory and get only the
variables they need: where things are installed, npm, bun and pnpm settings,
and proxies. Tokens such as `SLACK_TOKEN`, whether from your shell or from a
project's `.env`, never reach them.

Each installed copy keeps its last check in its own
`~/.cache/slack-hub/update-check-<id>.txt` (`%LOCALAPPDATA%\slack-hub\` on
Windows). The levels this follows are described in
[rustify's docs/updates.md](https://github.com/snomiao/rustify/blob/main/docs/updates.md).

## JavaScript and TypeScript

The relay server and client can also be imported without starting the CLI:

```ts
import SlackHubWorker from "slack-hub/worker";
import SlackHubClient from "slack-hub/client";
```

Both entries ship JavaScript and TypeScript declarations. They use standard
Fetch, Streams and Web Crypto APIs; the server needs a runtime with those APIs
(for example Node 20+, Bun or Cloudflare Workers). Importing them does not read
CLI settings, environment variables or credential files.

### Serve with Hono or another Fetch server

```ts
import { Hono } from "hono";
import SlackHubWorker from "slack-hub/worker";

const relay = new SlackHubWorker({
  signingSecret: process.env.SLACK_SIGNING_SECRET!,
  token: process.env.SLACK_RELAY_TOKEN!,
  // teamId: "T00000001", // optional workspace filter
});

const app = new Hono();
app.mount("/relay", relay.fetch);
export default app; // serve through the Hono adapter for your runtime

// On Bun, serving the handler directly also works:
// Bun.serve({ fetch: relay.fetch });
```

Point Slack's Events API at `/relay/slack/events` in the Hono example. The
handler verifies Slack signatures and serves authenticated `/health`, `/stream`
and `/ws` routes relative to its mount point. The default backend uses SSE;
the client tries WebSocket first and falls back to SSE automatically.

The default backend keeps only bell metadata in this instance's memory, for
one hour, up to 10,000 events and 16 connected clients. `retentionSec`,
`maxEvents` and `maxClients` configure those bounds. It deduplicates retries,
reports replay gaps, and drops slow consumers. Restarting the process resets
its epoch and history. Call `relay.close()` when shutting it down.

For persistent or multiple-instance servers, pass `backend`, an implementation
of the exported `RelayBackend` interface: `ring(bell)` and `fetch(request)`.
It receives verified bells and authenticated stream/health requests. Storage,
expiry, cross-instance fan-out and WebSocket upgrades belong to that backend.

The relay tells its clients which slack-hub it runs: `/health` and the first
message of every stream (the hello) carry `version`, the slack-hub version,
and `protocol`, the relay protocol, an integer raised only when the wire
changes incompatibly (it is 1). A backend of your own should add both, from
the exported `VERSION` and `RELAY_PROTOCOL`. Clients send theirs as
`?version=…&protocol=…` on `/stream` and `/ws`. Neither side refuses the
other over a version, and a peer that sends none is served as before.

### Connect from JavaScript

```ts
import SlackHubClient from "slack-hub/client";

const client = new SlackHubClient({
  url: "https://relay.example/relay",
  token: process.env.SLACK_RELAY_TOKEN!,
});

console.log(await client.health());
const stop = new AbortController();
await client.subscribe(undefined, stop.signal, {
  hello: ({ seq, epoch, gap }) => console.log({ seq, epoch, gap }),
  bell: (seq, bell) => console.log(seq, bell),
});
```

Use `{ seq, epoch }` instead of `undefined` to resume after the last handled
bell. A subscription resolves when disconnected or aborted; the caller controls
reconnection. A `gap` means some history is unavailable, so reconcile from Slack.
Bells contain IDs and timestamps, not message text; consumers read the message
through Slack with their own credentials. Supply `fetch` or `WebSocket` for a
custom transport, or `transport: "sse"` to choose SSE explicitly. For cross-origin
browser clients, configure CORS on the hosting server.

The TypeScript CLI uses this same client implementation for streaming and watch
subscriptions. The native Rust CLI speaks the same relay protocol directly.

`relayNotice(hello)` compares the relay's version and protocol with this
client's. It returns `null`, or a sentence that says which side to update and
how when they differ in a way that matters: another relay protocol, or, with
`{ needs: { version, for } }`, a relay older than a feature you use. With
`{ older: true }` it also speaks up about a relay that is only older than this
client. `slack stream` and `slack watch` print it on stderr once per
connection; `slack relay health` prints the relay's `version` in its JSON and
says on stderr when the relay is older than the CLI. To update a relay,
install `slack-hub@latest` in the app that mounts it and redeploy (for a
`slack relay init` folder: `npm install slack-hub@latest`, then
`npx wrangler deploy`); to update the CLI, run `slack upgrade`.

### Cloudflare Durable Objects adapter

For the existing persistent SQLite relay, hibernating WebSockets and optional
Router, use the Cloudflare adapter:

```ts
export { default, Relay, Router } from "slack-hub/worker/cloudflare";
```

Use the bindings and migrations in [`worker/wrangler.jsonc`](worker/wrangler.jsonc)
(or `worker/wrangler.router.jsonc` for the Router). The adapter uses the same
portable request handler with the Durable Object as its backend. Cloudflare
deployments previously importing the default handler or `Relay`/`Router` from
`slack-hub/worker` should switch that import to `slack-hub/worker/cloudflare`;
`slack-hub/worker` now exports the portable `SlackHubWorker` class.

## Usage

```sh
# Activity feed (mentions directed to you)
slack news
slack news --limit 5

# Recent messages across joined channels
slack msgs

# Channel/DM history. Thread parents are marked `[+N replies]`, so a line with
# replies is distinguishable from one without — open it with `slack thread`.
# --json adds reply_count / reply_users_count / latest_reply.
slack read "#general"
slack read "#general" --unreplied   # only threads/posts whose last word isn't yours

# Search messages
slack search "deploy"
slack search "deploy" --count 50

# Send a message (two-step confirm — quote #channel)
slack send "#general" "Hello team"
# Prints who you're acting as (From: @handle (Uxxxx) — Workspace) + a destination
# preview + confirm code; rerun with --code=<code> to actually send. Every gated write
# (send/edit/delete/upload/schedule/channel create/rename/lists/drafts) shows that From: line and
# binds it into the code, so a profile switch mid-flow invalidates it instead of acting
# as the wrong account.
slack send "#general" "Hello team" --code=<code>

# send/edit/ask refuse ambiguous bare URLs such as https://example.com/path/内容.
# Put the URL on its own line or use <https://example.com/path/> (or <url|label>).
# Intentional Unicode URLs should also be wrapped. --allow-url-adjacent warns only;
# the normal confirmation code is still required.

# Reply in a thread — #chan:<thread_ts>, or just paste a message permalink
slack send "#general:1700000000.000100" "Replying in thread"
slack send "https://acme.slack.com/archives/C0123456789/p1700000000000100" "Replying in thread"

# @handle tokens are auto-converted to real <@USERID> mentions (on by default; also on `edit`).
# Resolves via users.list, then the channel's members so Slack Connect guests work;
# any handle that can't be resolved is left as plain text. The confirm preview shows
# the converted message before sending. Use --no-mentions to keep @text literal.
slack send "#general" "thanks @t.yamada19850101 and @alice"
slack send "#general" "ping @ops on call" --no-mentions   # leave @ops as plain text

# Edit or delete a sent message (same confirm-code gate)
slack edit "<permalink>" "fixed wording"
slack delete "<permalink>"

# React instead of replying for a simple ack — keeps the thread tidy (no confirm gate)
# 👀 seen  ✅ done  ⏳ working on it — target is the #chan:<ts> / permalink form
slack react "#general:1700000000.000100" white_check_mark
slack react "<permalink>" eyes --remove   # take a reaction back

# Ask a question with its choices pre-seeded as 1️⃣..🔟 reactions — answering is
# one tap on an existing pill, no emoji picker. Same two-step confirm gate as send.
# A ➕ "その他 (other)" pill always follows the choices: pressing it means "none of
# these" and the answer comes as a reply (exit 5), not as the ➕ itself. (Pills posted
# before ➕ carry ❓ there; they are still read, collected and voided the same way.)
# --explain (or SLACK_HUB_ASK_EXPLAIN=1) adds an ℹ️ "説明して (explain)" pill after ➕:
# pressing it asks YOU to explain in the thread and is never an answer — the question
# stays open. --wait/--waitFor say so on stderr and may post ONE thread note (once per
# question) saying an explanation is coming; --explain-exit makes that exit 7.
# --pending only reports a ℹ️ press — it posts nothing.
# --multi lets the answerer pick several choices: they press every pill that applies,
# then ☑️ to submit (or reply with the numbers, "1 3"). Nothing is collected before ☑️,
# so a half-made selection is never taken; the ✅ card lists every chosen choice.
# The instructions are posted in ja or en: --lang / SLACK_HUB_LANG, else the
# answerers' Slack locale, else the question's own language, else $LANG, else ja.
slack ask "@bob" "本番に出してよい?" "出してよい" "待って"
# --wait blocks until answered and prints ONLY the answer on stdout, so it composes:
ANS=$(slack ask "@bob" "本番に出してよい?" "出してよい" "待って" --code=<code> --wait)
# exit 0 = answered, 2 = timed out (--timeout, default 3600s), 3 = transport failure,
# 4 = a reply matched several choices, 6 = the question was voided, 5 = a free-text reply that picked NO choice —
# the reply text is on stdout, it is not a decision, and the question stays open.
#
# The question must say WHO may answer — only their reaction/reply is taken as the
# answer, so a bystander can't decide it for them. `ask` refuses to post otherwise.
slack ask "#eng" "@alice この PR 出してよい?" "出す" "待つ"     # only alice's answer counts
slack ask "#eng" "@here 誰か見れる?" "見る" "あとで"            # anyone in #eng; real broadcast
# (In a 1:1 DM the other party counts automatically — no tag needed.)
# Choices name who acts, not a pronoun: "alice 来上", not "我来上". A choice is what the
# answerer clicks, and the answer is kept on record in its words: 「我」 names nobody once
# someone else clicks it. The ask, ask --edit and poll gates list each pronoun in the choices
# (zh 我 我们 你 你们 您 咱们, ja 私 僕 俺 あなた 君 我々, en I me my we us our you your) with
# its choice number and context, under "--- Pronouns ---". The question and --body are not
# checked. Warning only; the --code run is unchanged. Limits (CJK compounds, acronyms): see SKILL.md.
# A tag that resolves to no one (no match, ambiguous, or the user list could not be read)
# refuses the ask rather than dropping that answerer. With --as-bot, @tags and an
# @user destination resolve with the bot token (it needs users:read).
#
# With no choices the question asks for a free-text reply and the reply is the answer.
# In a DM a plain reply counts; in a channel only reactions and thread replies do.
# Once answered, the question is edited to "✅ …回答済み > <answer>" — the body/background
# and the CHOSEN option line stay; the other options, ➕ line and instructions go. The
# unpressed seeds are removed, leaving the chosen pill visible.
#
# Thread notes (audience replies that are not the answer, even after ✅) go to
# stderr; --json puts {answer, notes[], cursor} on stdout. Feed cursor back as --after:
#   slack ask --waitFor='<permalink>' --timeout 0 --json --after=<cursor>
#
# Retire a question that expired / stopped meaning anything (無効化) — waits on it exit 6:
#   slack ask --void='<permalink>' --reason 'head moved' --superseded-by '<new permalink>'
# Change one: slack ask --edit='<permalink>' ["new question" [choices…]] [--body …]
#   (options only while unanswered; after that: --void='<permalink>' --reask …)
# List mine with live state: slack ask --ls [--stale 24h] [--state all] [--json]
# (`slack edit` refuses an edit that would break an ask/poll; --force overrides.)
#
# WITHOUT --wait, stdout is the command that collects the answer later:
RESUME=$(slack ask "@bob" "本番に出してよい?" "出してよい" "待って" --code=<code>)
#   -> slack ask --waitFor='https://acme.slack.com/archives/C00000001/p1700000000000100'
# Run it whenever you like: it re-reads the question from Slack, so nothing is
# stored locally and any machine holding the link can collect. Same stdout/exit
# contract as --wait, plus --timeout 0 = check once (exit 2 while still open, 5 with
# the reply on stdout if somebody wrote free text instead of choosing; re-wait past
# it with --after=<reply ts>),
# which is what a periodic monitor should use instead of parking on --wait.
eval "$RESUME --timeout 0" && echo answered
# In a multi-workspace session, select the same workspace explicitly with -w.
# For a question posted in a thread, quote the whole URL so thread_ts and cid survive.
# A timeout leaves the question open. Run this again after the answer is given.
slack -w acme ask --as-bot --waitFor='https://acme.slack.com/archives/C00000001/p1700000000000100?thread_ts=1699999999.000100&cid=C00000001' --timeout 0
# A pressed pill is invisible to `slack tail` (it only sees `type: "message"`
# events and drops `message_changed`), so this is the only way to hear about an
# answer to a question you did not block on.
#
# Answered but never collected? Asks from THIS machine (local sent-log) whose pill was
# pressed, or that got a reply, while nobody was waiting — grouped by the asking
# session, with whether that agent is still alive and the --waitFor line that
# collects each. Read-only: collecting (that line) is what takes it off the list.
# Never blocks: no waiting out rate limits — a throttled pass says what it skipped.
slack ask --pending                    # last 7 days; --since 2h, --channel, --json
# Push instead of waiting to be asked: each answer goes to the agent that asked
# (`ay send` to its pid from the sent-log, or a parent ay knows), then a decision
# is collected (✅, off the list); a free-text reply is pushed once and the
# question stays open. A gone asker's answer goes to the unique live process in the
# same directory; with no unambiguous successor, it stays listed.
slack ask --pending --push
# Long answers arrive through an owner-only local file, so ay receives a short
# pointer without truncating the full answer or question.
# The sweep: answers that have reached nobody yet.
slack ask --pending --undelivered
# As a service: a pass every --interval (min), and one per question as soon as
# the relay rings for it (SLACK_RELAY_URL / SLACK_RELAY_TOKEN: a reaction on it
# or a reply in its thread). Prints only what it pushed.
slack ask --pending --push --watch --interval 10

# Who sent what: every send/ask/poll/edit is logged locally with its sender —
# pid, cwd, git branch, agent CLI and session id — and the same attribution rides
# along as invisible Slack message metadata (event_type `slack_hub_sent`).
slack sent                                     # newest first, sender on its own line
slack sent "deploy" --since 2h --kind ask      # substring of the text
slack sent --session 4f1c --cwd ~/ws/app --json
# Log: ~/.config/slack-cli/sent.sqlite (SLACK_HUB_SENT_DB overrides).
# Opt out of both with SLACK_HUB_ATTRIBUTION=off. Agent CLIs other than Claude
# Code are found by process name; set SLACK_HUB_AGENT_SESSION / _CLI / _PID to
# name the session explicitly.

# Task tracking on top of reactions — :pushpin: marks a message as a task,
# a second reaction carries its progress (see "todo" below)
slack todo ls                                  # my open tasks
slack todo ls --state untriaged --in "#general"
slack todo set "#general:1700000000.000100" doing
slack todo flag "<permalink>" blocked
slack todo doctor --in "#general"              # find messages stuck in two states

# Bulk export channel history
slack dump --days 7 --filter eng

# Stream new messages in real time (Ctrl-C to stop)
slack tail "#general"
slack tail "#general" --since=10m   # backfill last 10 minutes first
slack tail "#general" --thread=<ts> # follow a single thread
slack tail "#general" --me          # only messages that mention you
slack tail "@bob" --exit-on-message --timeout 30m   # wait for a reply, then exit
```

### ask --multi — several choices, submitted with ☑️

`slack ask --multi` lets the answerer pick more than one choice. They press every pill
that applies, then ☑️ to submit; a reply that names the numbers (`1 3`, `1,3`, `1、3`,
`2️⃣ 4️⃣`) answers too. Reactions can be taken back at any time, so nothing is collected
before ☑️: the choices pressed when ☑️ is seen are the answer, the card turns ✅ and keeps
every chosen line, and a reaction added or removed after that changes nothing.

<img src="docs/ask-multi.svg" alt="slack ask --multi: bob presses 1️⃣ and 2️⃣, takes 2️⃣ back, presses 3️⃣ and then ☑️; the card turns ✅ with 1 and 3, and a later reaction changes nothing" width="760">

```sh
slack ask "@bob" "Which of these can you take this week?" "Review the PR" "Write the docs" "Fix CI" --multi
# --wait prints the chosen choices, one per line:
#   Review the PR
#   Fix CI
# --json adds "answers": ["Review the PR", "Fix CI"] and "choices": [1, 3] (1-based).
```

- Needs at least two choices; ➕ (other) and `--explain` work as without `--multi`.
- When several people may answer, every ☑️ must agree on the same set; until they do,
  `--wait` keeps waiting and says why on stderr.
- `--waitFor`, `--pending`, `--edit`, `--reask` and `--void` read `--multi` back from the
  card itself.

### poll --multi — several votes each, cast with ☑️

`slack poll` seeds the choices as 1️⃣..🔟 reactions. With `--multi` a voter may
press several, and a ☑️ pill is seeded after them: **a voter's picks count only
once they press ☑️**. A half-made selection is never counted, and anyone can still
change their picks until the poll closes.

![slack poll --multi: press your choices, then ☑️ to cast the vote](docs/poll-multi.svg)

```bash
slack poll "#lunch" "Lunch on Friday?" Ramen Sushi Curry --multi --code=<hash>
slack poll --results "<permalink>"   # read-only count; names who pressed choices but not ☑️
slack poll --close "<permalink>"     # freeze the tally
slack poll --close "<permalink>" --record-voters   # include named votes
```

- **Results:** `--results` counts only voters who pressed ☑️ and lists the rest
  on stderr (`⚠ Pressed choices but not ☑️ yet (not counted): …`).
- By default, closing a poll publishes only the tally. Add `--record-voters`
  to include each voter's choices in the message. This record remains after
  reactions are removed.
- **Older polls:** a `--multi` poll posted before ☑️ existed has no ☑️ in its
  instruction line, so it is still counted the old way, every pressed choice.

### --async — send in the background

Add `--async` to any command to queue it and return at once with a job id. A worker runs it in the background with the same `@who` identity and, for `-`, the same piped stdin. A write still needs its `--code`: get it from a run without `--async` first.

```sh
slack @deploy-bot reply "<permalink>" - --code=1a2b --async < note.md
# ✓ Queued (job: m4x2k-9f3a) · check: slack jobs m4x2k-9f3a
slack jobs                 # recent jobs: time, id, status, permalink or last error line
slack jobs m4x2k-9f3a      # one job: status, times, permalink, the command's output on failure
```

`--async-callback '<shell>'` runs a command when the job ends (`SLACK_POST_JOB_ID`, `SLACK_POST_STATUS`, `SLACK_POST_TS`, `SLACK_POST_PERMALINK`, `SLACK_POST_ERROR` set). Jobs live in `~/.local/state/slack-post/jobs/` (owner-only files).

### todo — task tracking on reactions

Tasks are just messages. A **marker** reaction (📌 `:pushpin:`) says "this is a task";
a **progress** reaction says where it stands; **reason flags** stack on top:

| axis | reaction | meaning |
| --- | --- | --- |
| progress 1 | ✅ `white_check_mark` | done |
| progress 2 | 🚫 `no_entry_sign` | dropped |
| progress 3 | 👀 `eyes` | doing |
| progress 4 | ⏳ `hourglass_flowing_sand` | pending |
| progress 5 | *(marker only)* | undefined / untriaged |
| flag | ❗ `exclamation` | alert |
| flag | ❓ `question` | needs discussion |
| flag | 💬 `speech_balloon` | waiting — the other party in this conversation owes a reply |
| flag | 🔒 `lock` | blocked — stuck on something *outside* this conversation |

The invariant is **"at least one progress reaction, readers collapse by priority"** —
not "exactly one". A message carrying both ✅ and 👀 reads as *done*.

**Whose ball is it?** There are only three answers, and `pending` ⏳ already means *mine*.
The other two are the flags:

- 💬 **waiting** — I've done my part; someone **in this conversation** owes the next move
  (I asked a question, I'm waiting on a review, I sent it and need a yes/no).
- 🔒 **blocked** — the hold-up is **outside this conversation**: another task, a third
  party, an external dependency, a deploy window.

They stack with each other and with ❗/❓; `--state stuck` matches a task with any of them.

```sh
# Two listings, split by whose reactions count — the distinction is the command,
# not a flag, so "everyone's list" and "my list" can't be confused at a glance.
slack todo ls                              # EVERYONE's tasks (has:)
slack mytodo ls                            # only tasks YOU reacted to (hasmy:)

slack todo ls --state untriaged            # marked, no progress reaction yet
slack todo ls --state doing --in "#eng"    # scoped to a channel
slack mytodo ls --state stuck              # my unfinished tasks carrying a reason flag
slack todo ls --state stuck --from "@alice" # …and it was alice who wrote it
slack todo ls --from me                    # tasks on my own messages (any reactor)
slack todo ls --mine                       # same as `slack mytodo ls`
slack todo set "#eng:1700000000.000100" doing
slack todo flag "<permalink>" waiting          # their ball now
slack todo flag "<permalink>" needs-discussion
slack todo flag "<permalink>" blocked --remove
slack todo doctor --in "#eng"              # report messages in two progress states
slack todo doctor --in "#eng" --fix        # keep the highest-priority one
```

Notes:

- **`todo ls` vs `mytodo ls`** — `todo ls` matches anyone's reactions (`has:`), `mytodo ls`
  only your own (`hasmy:`). Everything else about them is identical. Both print a
  `From: @handle (Uxxxx) — Workspace` line first, because `hasmy:` resolves against
  whichever account the token belongs to — "my tasks" means nothing until you know who
  *my* is, and a stale profile otherwise lists someone else's list without saying so.
  (`todo ls --mine` is a one-off shortcut to the narrow view.)
- Both are read-only and run **exactly one** `search.messages` call — priority is expressed
  as negated `has:`/`hasmy:` terms in the query, not as multiple searches
  (`search.messages` is Tier 2, ~20 req/min). Slack's search index lags a little
  behind `reactions.add`, so a just-set task may take a moment to appear.
- `todo set` **adds the new reaction before removing the old ones**, and removes serially.
  The reverse order would leave a window with no progress reaction at all — a crash or a
  429 there would drop the task out of every query with nothing left pointing at it.
  Worst case here is a message with two progress reactions, which reads correctly and is
  repairable with `todo doctor --fix`.
- `--from <@user|me>` maps to search's `from:` modifier (a missing `@` is supplied; `me`
  passes through as-is). Reactions carry no reference to *whom* a task waits on, but the
  sender is usually that person — so filtering by author answers most of the question for
  free. It composes with `--in` in the same single search.
- **Not implemented, deliberately:** encoding the actual reference ("blocked on @alice" /
  "blocked on task X") as a machine-readable token in a thread reply. Measured: Slack's
  full-text index splits on punctuation, so a quoted search for `"blocked-on"` returns 0
  hits, and `"1.91"` matches `1.91.0`. A token like `todo:v1 blocked-on=@alice` is therefore
  unsearchable. Any future attempt needs a single alphanumeric marker word (e.g. `tdblock`)
  plus a bare `@mention`.
- `todo doctor` pages history sequentially and scans at most `--limit` messages
  (default 1000); if it hits the limit it says so rather than silently stopping.
- Emoji are configurable in `~/.config/slack-cli/todo.json` (same directory as
  `profiles.json`); anything omitted falls back to the defaults above:

  ```json
  { "marker": "round_pushpin", "progress": { "doing": "construction" } }
  ```

- Channel-name→ID and user-ID→handle lookups are cached in
  `~/.config/slack-cli/cache.json` for 1 hour, namespaced by workspace (`team_id`) since
  both are workspace-scoped; `--no-cache` bypasses it. Reaction state and search results
  are **never** cached — they are exactly the values that change, and Slack's search index
  already lags. A corrupt or unwritable cache is ignored and the command runs uncached.

### .slack-hub/ — aliases and settings per directory

`slack init` makes a `.slack-hub/` in the current directory. `slack` uses the nearest one walking up from where it runs, like `.git`. So each repo, or each agent lane's `tree/<lane>`, has its own aliases and reply prefix, with no pid or env var needed. Without one, it uses `~/.config/slack-hub/`. The dir holds a `.gitignore` of `*`, so nothing in it is committed.

```sh
slack init --prefix "[design]"                 # .slack-hub/{README.md,.gitignore,settings.yml,inbox,outbox,sent,archived}
slack alias set board <permalink>              # a reply's permalink names its thread ROOT
slack alias ls                                 # name  channel  thread_ts  file
slack read board                               # the thread
slack reply board 'done'                       # posts "[design] done" in it, behind the --code gate
slack reply --to <permalink> 'on it'           # replies in the thread where that message is
slack reply board 'on it' --to <permalink>     # exit 2 when that message is in another thread (--any-thread overrides)
slack send '#chan:<ts>' 'x' --to <permalink>   # the same check on send
slack alias unset board
slack tick <permalink> 2                       # ⬜ 2. → ✅ 2. in a posted checklist, nothing else changed
slack thread C00000001 <ts> --since <ts> --format tsv   # <ts> TAB <user|bot id> TAB <escaped text> [files: N], every page
slack edit <permalink> 'new text'              # in a [lane] scope the lane tag the message was posted with is kept
```

- **`settings.yml`** is for people to edit. It holds `prefix`, `channel` (used for a bare `<ts>` destination), `as_bot` and `subscriptions`.
- **`settings.local.yml`** is written by `slack alias set/unset`, under a lock and with an atomic rename. It has the same keys and overrides `settings.yml`.
- **The prefix is never doubled.** A text that already starts with `[design] ` (or `[design@host] `) keeps only one.
- `reply` only posts in threads. Use `send` for a top-level post.

**Inbox and outbox.** These are files, one per message, written atomically:

- **Inbox:** `slack stream --inbox` writes each match into `inbox/` of every registered `.slack-hub/` that subscribes its thread. `slack init` registers the dir in `~/.config/slack-hub/scopes`. An entry is text only: who, where, the text, the permalink, and a count of files (attachments are never downloaded).
- **Redaction:** secrets in the text are replaced with `[redacted:<rule>]` before the entry is written (gitleaks' rules plus ours, `ts/redact.ts`). `slack read <permalink>` fetches the original live.
- **Handled:** `slack done <file|ts>` moves an entry to `archived/`. So does a reply sent with `outbox add … --in-reply-to <ts>` and then `outbox flush`, which records each sent reply's ts and permalink in `sent/`.

```sh
slack inbox listen --timeout 3600 --thread <ts> --from U00000001   # one JSON line per new message, filtered
slack outbox add board 'fixed' --in-reply-to <ts> && slack outbox flush   # then flush again with its --code
slack alias who D00000001 <thread_ts> --json   # for a relay: which lane dir owns a thread
slack alias set t-<ts> <permalink> --shared --dir <lane tree>              # the owner adds to a lane's allowlist
slack alias import allowlist.tsv --channel D00000001 --lane-dir design=~/ws/x/tree/design
```

**Settings only `settings.yml` can hold:** `restrict_to_subscriptions: true`, `auto_subscribe: [<channel>]` and `nudge_after_min` (see `slack inbox nudge`).

- With `restrict_to_subscriptions`, only the `settings.yml` subscriptions count. `alias set` without `--shared` refuses, and `reply` and `outbox flush` refuse any other thread.
  - Who the lane posts as (`prefix`, `as_bot`, `channel`) also comes from `settings.yml` only. `--prefix` and a differing `--as-bot` are refused.
  - `owner: <dir>` names the allowlist's owner. `--shared` writes run only from under that directory, and are refused for everyone when no owner is named. Every lane runs as the same uid, so only the CLI can tell them apart.
- `auto_subscribe` subscribes a new top-level message in that channel to this dir as `t-<ts>`.

### Identities — `slack @<who> <command>`

When several identities exist (bots and people), name the one a command acts as:

```sh
slack @deploy-bot send '#chan:<ts>' 'deployed'     # as the deploy-bot bot (like --as-bot, with its own token)
slack @form-bot ask @alice "ship?" yes no
slack @alice read '#general'                    # as a person's session
```

The names live in `identities:` in `.slack-hub/settings.yml` or `~/.config/slack-hub/settings.yml`. Each name points to **where** a token lives (an env var, optionally in an env file, or a `slack auth` profile), never the token itself:

```yaml
identities:
  deploy-bot: { kind: bot,  env_file: ~/.config/slack-cli/deploy-bot.env }   # reads SLACK_BOT_TOKEN from it
  ops-bot:    { kind: bot,  env_file: ~/.config/slack-cli/ops-bot.env }
  alice:      { kind: user, profile: acme }
```

**A write that would go out as a person's session is refused** (exit 2) unless it names `@who` or `--as-bot`, in two cases:

- from inside an agent (`AY_AGENT_ID`, `AGENT_YES_PID` or `CLAUDECODE` set). `--as-user` is not accepted here: an agent that must act as a person names that person's identity (`slack @alice send …`), so the command says whose name the post goes out under and the sent log records it;
- when two or more identities are configured. Outside an agent, `--as-user` also passes, as before.

This closes the trap where an agent's `slack ask` without `--as-bot` was posted as the person. The default for an agent is the bot: `slack @<bot> ask @alice …`.

From inside an agent, `ask` also refuses a question whose asker is the one asked: one in the person's own DM, or one that tags that person while posting as them. Ask them through the bot instead. A person at a terminal only gets a warning for their own DM.

### Language packs (locales/*.json)

slack-hub's own text (help, errors, logs, hints) is English. Language packs hold only two things: text it posts to **people**, and patterns it looks for in **their** messages.

- `ask`'s copy is `ask.*`. It follows the readers' Slack locale, then the question's language, then the system locale, and finally `en`. Keys marked `(WIRE)` are matched back on questions already posted, so never reword them.
- `choice_patterns` are regexes (flags `iu`). Every pack's patterns are applied, so a "(yes/no)?" question is spotted in any language. `send`/`reply` then print a hint to use `slack ask` instead (a hint only, never a block).
- Packs are read at call time and cached by mtime, so an edit takes effect on the next command with no rebuild.
- A `.slack-hub/locales/<lang>.json` overrides the package's keys. A new file there adds a language.

### pinlog — a pinned status board that keeps a log

A **pinlog** is one pinned top-level message that always holds the *current* state
(HEAD), plus a thread under it with one short reply per change (the log). The HEAD is
**edited in place, which is silent**; each log reply **notifies**. People who want the
state read the pin; people who want to know what changed follow the thread. Good for
anything people come back to: blocker boards, release readiness, incidents — one board
per topic.

```bash
slack pinlog ls  "#gtm"                     # boards in a channel (found by their footer)
slack pinlog get <board>                    # state + log   (--json for one object)
slack pinlog new "#gtm" "販売ブロッカー\n1. 見積テンプレ — 未" ["why this board exists"]
slack pinlog set <board> "<the WHOLE new state>" "見積テンプレ: 未 → 済"
slack pinlog set <board> --file board.md "見積テンプレ: 未 → 済"   # state from a file (- = stdin)
slack pinlog note <board> "まだ法務待ち — 再送済"                   # reason only, state unchanged
```

`<board>` is the board's permalink, `#chan:ts`, or the `C…:ts` id `new` prints. There
are no names and nothing is stored locally: a board *is* its Slack message, so the same
command works from any machine. Each verb takes only its own kind of target — `new` and
`ls` a channel, the rest a board — so a pasted channel can never turn an intended update
into a second board.

- Every HEAD ends with a footer, `_Pinlog · 最終更新 2026-10-08 15:10 JST · 更新はスレッドに_`,
  refreshed on each update. `ls` finds boards by it, and `set` **refuses** a message
  without it, so a wrong link cannot overwrite an ordinary message.
  To turn an existing hand-run board into a pinlog on purpose, pass `set --adopt` once.
- `new`, `set` and `note` use the same two-step `--code` gate as `send`/`edit`, and the
  preview shows the situation, not just your text: `new` lists boards already in the
  channel (usually a sign you meant `set`), and `set` shows the current state next to
  the new one. The `set` code covers the current state, so if someone else changed the
  board after your preview, your code stops matching and you re-read first.
- **`set` order:** the state edit first, then the reason reply. If the edit fails, **no**
  reason is posted. If the reply fails, the command exits 1, says the state *is* updated,
  and prints the exact retry (`slack pinlog note <board> '…' --code=…`).
  A failure that *may* have landed (network error, Slack `internal_error`/`fatal_error`)
  is reported as `UNKNOWN`, not `NOT posted`, with the `get`/`ls` command to check
  first, because a blind retry would post a second board or a second notifying reply.
  A HEAD over Slack's 40,000-character limit is refused before posting, because Slack
  would truncate the footer.
- `new` without the pin scope still creates the board: it says `NOT pinned`, prints
  the `slack pinlog pin <board>` command, and exits 0, because retrying `new` would make a
  second board. Pinning needs `pins:write` on the token you act with.
- `--as-bot` acts as the bot for reads and writes. Slack lets a token edit only its own
  messages, so a board the bot created must be updated `--as-bot`.
- During quiet hours (JST 23:00–08:00) the preview shows the quiet-hours line, and the
  confirmed run warns that the reply notified. It warns but does not block.
- Text is posted as-is (plain mrkdwn, no blocks) so the footer reads back verbatim;
  `@handle`s are **not** converted — write `<@U…>` if you need a real mention.
- Stateless: the only local files are short-lived per-board locks, held while a `set` runs,
  so two writers on one machine cannot interleave.

### tail — real-time message stream

`slack tail` prints new messages in a channel as they arrive, in the same
`[ts]  @handle:  text` format as the `read` command.

- **Transport: RTM WebSocket** (default) when the token is a desktop session
  (`xoxc-` + cookie) and none of `--since`, `--timeout`, `--exit-on-message` is
  given. If RTM can't connect it says why — every attempt reports the reason
  it ended (`RTM attempt 1/3 failed: …`) and retries with a growing φ backoff,
  then says `RTM unavailable — switching to polling.` A stream that *was* up and
  then dropped says `RTM connection lost — switching to polling.` instead.
- **Fallback: polling** every `--interval` ms (default `60000` = 60 s; e.g.
  `--interval=3000` for near-real-time at the cost of more API calls). Used for
  other tokens, with any of the three flags above, or with `--no-rtm`.

```sh
slack tail "#general"               # follow new messages from now
slack tail "#general" --since=30m   # backfill 30 minutes, then stream
slack tail "#general" --thread=1700000000.000100   # one thread only
slack tail "#general" --me          # only messages mentioning you
```

For automation, `--exit-on-message` stops as soon as the first message from
**someone else** arrives (your own posts are ignored), and `--timeout <dur>`
(e.g. `30m`, `2h`) auto-stops after the deadline with exit code 0. Together they
make a "wait for a reply, then act" primitive that won't hang:

```sh
slack tail "@alice" --exit-on-message --timeout 30m --interval 15000
```

A tail that prints nothing is a tail a watcher cannot trust: silence has to
mean "quiet", not "dead". `--health-line` says which transport is carrying the
tail (`[tail] live via rtm` / `[tail] live via poll`) and then repeats
`[tail] alive` every 60 s while it stays up:

```sh
slack tail "@alice" --exit-on-message --timeout 30m --health-line
```

**Note:** Cross-channel mention streaming (`--me` without a target) is not yet
supported — a target channel is required.

### watch — follow one thread or DM

`slack-hub @alice watch` uses the configured `@alice` identity. Pass a Slack
thread permalink, `#channel:<timestamp>`, or an existing DM such as `@bob`
or `D00000001`. A thread watch follows replies even when the root is old.
The first run starts at the current time, a restart resumes its cursor,
and `--since=30m` replays a recent period. Messages from the selected identity
are excluded to avoid echoing an agent's own replies.

```sh
thread='https://acme.slack.com/archives/C00000001/p1700000000000000'
slack-hub @alice watch "$thread" --filter='ready|blocked' --format=jsonl |
  ay send target-agent --stdin --lines --remark="From Slack thread $thread"
```

`--lines` sends batches as they arrive. With only `--stdin`, `ay` waits for
EOF. JSON Lines is the default, and status messages go to stderr. Each match
includes its message permalink, text, sender, channel, and timestamps.

With `SLACK_RELAY_URL` and `SLACK_RELAY_TOKEN` configured, watch connects
to the relay server, using WebSocket by default and SSE as a fallback.
Set `SLACK_RELAY_TRANSPORT=websocket` or `sse` to select one. The configured
Slack identity reads the messages, and polling fills gaps where the relay
has no visibility. Use `--once` for a single polling scan.

### stream — every matching message, across all channels

`slack stream --grep <regex>` watches **every** conversation the identity is in —
new top-level posts *and* thread replies — and prints each message whose text
matches. It is the cross-channel counterpart of `tail`, built for a long-running
consumer (e.g. "wake an agent whenever someone @mentions the bot"):

```sh
slack stream --grep '<@U00000001>|@mybot' --json            # runs until stopped
slack stream --grep 'deploy' -i --channel '#dev' --once       # one scan, then exit
slack stream --grep '<@U00000001>' --since 2h --json          # replay the last 2 hours
slack stream --grep '<@U00000001>' --replies-to self --json   # + every reply in threads the bot is in
```

- **One JSON line per match** with `--json`:
  `{type: "message"|"reply", channel: {id, name}, ts, thread_ts, user: {id, name}, text, permalink, match}`,
  where `match` is `"grep"` or `"replies-to"`.
  `--grep` runs on the raw text (mentions look like `<@U…>`), plus legacy attachment
  text; the emitted `text` has `&lt; &gt; &amp;` decoded.
- **Privacy-safe defaults.** With a bot token (`SLACK_BOT_TOKEN`) it streams **as the
  bot**, so it sees only channels the bot was invited to — never the user's DMs.
  `--as-user` opts into the user identity. Matching happens before anything is
  printed: a non-matching message is never printed, logged, or even name-resolved.
- **Replies in a user's threads.** `--replies-to <user-id>` (repeatable; `self` = the
  streaming identity) also prints every reply in a thread that user started or has
  replied in, whether or not it matches `--grep` — people answer a bot in its thread
  without tagging it. It matches Slack's `parent_user_id`, the parent's
  `reply_users`, and the id's own replies the stream has seen (kept in the state
  file for 30 days). `reply_users` lists at most five people, so a thread cut short
  there is read once in full (as is one whose list is missing). A bot can appear
  as its user id (`U…`) or bot id (`B…`); `self`, or a `B…` id, covers both. Polling reaches threads inside `--thread-window` and threads registered with
  `--threads-file`. The relay also catches replies in older unregistered threads.
- **No self-echo.** Posts by the streaming identity are excluded by sender id (its user
  id and bot id; with `--as-user`, the bot's posts too) — the same text from anyone
  else still matches.
- **Resumable.** A per-channel cursor (plus one per active thread) is saved under
  `$XDG_STATE_HOME/slack-hub/stream/` (one file per identity + grep + channels + `--replies-to`;
  override with `--state`). A restart continues where it stopped: nothing lost,
  nothing repeated. The first run starts *now*; `--since` replays from a point,
  ignoring the saved cursor. Delivery is at-least-once only in one corner — a crash
  between printing a match and saving the cursor repeats that line, so dedupe on
  `channel.id + ts`. A lock file keeps two streams off the same state.
- **Transport: the relay is the primary mode; polling is the fallback.** Deploy
  the relay (a Cloudflare Worker on Slack's Events API — see
  [Setting up the relay](#setting-up-the-relay)) and set `SLACK_RELAY_URL` and
  `SLACK_RELAY_TOKEN`: the stream then hears a *doorbell* — `{channel, ts, thread_ts}`,
  no text — within a second of each post, reads that one message through the Web API
  with its own token and runs it through the same `--grep`. While the relay is
  connected the poll still runs, every `--reconcile` (default `5m`), as the safety net;
  when the relay is down it goes back to `--interval`. Both paths share one record of
  what was printed, so a message is never printed twice. The relay is used only when
  streaming as the bot (it rings for the bot's channels) and never with `--once`.
  The connection is a WebSocket (the relay hibernates between bells, so an idle
  connection costs next to nothing); against a relay deployed before that, it falls
  back to Server-Sent Events. `SLACK_RELAY_TRANSPORT=websocket|sse` pins one.
- **Polling fallback** (no relay configured, `--as-user`, or `--no-relay`). The stream
  prints a `WARNING: polling mode` line on stderr, pointing to the relay setup. It
  polls every `--interval` (default `45s`), paced to stay inside Slack's rate limits:
  - every cycle reads each channel's history **from its cursor only** (new posts);
  - each channel's whole `--thread-window` (default `3d`) — which shows which threads
    gained replies, and only those threads are read — is re-read once per
    `--thread-scan` (default `3m`), spread across cycles rather than all at once, so a
    reply under an older parent can take up to `--thread-scan` to appear;
  - a channel with no post inside the window skips that re-read, and such an idle
    DM/MPIM (`--as-user`) is not read at all between `--thread-scan` periods;
  - all `conversations.history` / `conversations.replies` calls share one token
    bucket, `--calls-per-min` (default `40`, under Tier 3's ~50/min; 10 at once).
  A message is held back until it is 5 s old, so a cursor never skips one Slack has
  not made visible yet. Rate limits honour `Retry-After`.
- **Track specific threads at any age.** Run
  `slack stream --relay --inbox --grep '.*' --channel D00000001 --threads-file .slack-hub/threads.txt`.
  The file takes one `CHANNEL_ID:THREAD_TS` root per line, for example
  `D00000001:1700000000.000100`. Blank lines and lines starting with `#` are
  ignored. Replace the file atomically to add or remove registrations while the
  stream runs. Each poll reloads it and checks registered threads in channels
  the stream already watches, even when it skips an idle DM's history.
  Checks use `conversations.replies` and the existing pacing and match filters.
  Registered cursors are kept in stream state past `--thread-window`. A new
  registration with no saved cursor starts from this run's start or `--since`,
  whichever applies, and never before the root. Removing a registration returns
  the thread to normal discovery and cursor expiry. Inbox delivery still uses
  scope subscriptions.
- Edits that make a message begin matching are not re-emitted.
- **Failures are loud and distinguishable.** A network/API error retries the cycle
  with φ backoff (`2s·1.618ⁿ`, capped at 5 min), one stderr line per attempt; after
  12 consecutive failures (≈16 min) it exits. A channel it cannot read is skipped with
  one stderr line; if *every* channel fails, that is a failure, not "no matches".
- **Exit codes** (same contract as `ask`): `0` matches printed (`--once`) or stopped by
  SIGINT/SIGTERM; `2` `--once` found nothing; `3` transport/auth failure (stderr says
  which); `1` bad arguments (e.g. an invalid regex).

#### Setting up the relay

No clone needed — the relay ships in the npm package as `slack-hub/worker/cloudflare`:

```sh
slack relay init my-relay      # writes package.json, wrangler.jsonc, src/index.ts, .gitignore, README.md
```

It writes local files only (no network; refuses to overwrite without `--force`) and
prints a freshly generated `RELAY_TOKEN` (never saved to disk) with the next steps:
`npm install`, `npx wrangler login` (or `CLOUDFLARE_API_TOKEN` + `CLOUDFLARE_ACCOUNT_ID`),
`npx wrangler deploy` (Node ≥ 22), `wrangler secret put SLACK_SIGNING_SECRET` /
`RELAY_TOKEN` / optional `SLACK_TEAM_ID`, then the Slack app's Event Subscriptions
Request URL `https://<worker>/slack/events`. Check it with `slack relay health`
(GET `/health` using `SLACK_RELAY_URL` / `SLACK_RELAY_TOKEN`) and `slack stream`,
which says `relay connected (websocket)`.

An existing Worker project needs only the re-export (plus the `RELAY` Durable
Object binding and a `new_sqlite_classes: ["Relay"]` migration in wrangler config):

```ts
// src/index.ts
export { default, Relay } from "slack-hub/worker/cloudflare";
```

Endpoints, privacy and protocol: [worker/README.md](worker/README.md), which also
covers deploying straight from a clone of this repo (for contributors).

### app — manage a workspace's apps with a configuration token

An app configuration token manages every app in one workspace through
`apps.manifest.*`. Create one at <https://api.slack.com/apps> → "Your App
Configuration Tokens" → Generate Token, and give slack-hub the **refresh
token** (`xoxe-…`), on stdin or in `SLACK_APP_CONFIG_REFRESH_TOKEN`, never as
an argument:

```sh
slack app token set < refresh-token.txt   # rotates it once and stores the new pair
slack app token status                    # team, default, access-token expiry (no secrets)
slack app manifest export A00000001 > manifest.json
slack app manifest validate manifest.json
slack app manifest update A00000001 manifest.json --dry-run   # validate only
slack app manifest update A00000001 manifest.json
slack app manifest create new-app.json --credentials-file new-app.credentials.json
```

- The access token lives 12 hours. Before it expires, slack-hub calls
  `tooling.tokens.rotate`, which returns a new access token **and a new refresh
  token** — the old refresh token stops working at that moment. The new pair is
  written to `~/.config/slack-cli/app-config-tokens.json` (0600; a temp file is
  fsynced and renamed over, under a lock so concurrent commands rotate once)
  before it is used. Once a refresh token is stored, mint no copies elsewhere:
  whichever side rotates first leaves the other holding a dead token.
- One entry per workspace; `--team <T…>` picks one, `slack app token rm <T…>`
  forgets it (revoke it on the apps page too). `SLACK_APP_CONFIG_FILE` moves the
  store; `SLACK_APP_CONFIG_TOKEN` supplies an access token directly (used as
  is, not rotated).
- `manifest create` never prints the new app's client and signing secrets; pass
  `--credentials-file` to keep them (written 0600).
- Related: [#121](https://github.com/snomiao/slack-hub/issues/121) (opt-in
  rotation for per-app bot and user tokens).

## Configuration

Requires a Slack user token (`xoxp-...`) with the following scopes:

- `search:read` — for search and news
- `channels:history`, `groups:history`, `im:history`, `mpim:history` — for message history
- `channels:read`, `groups:read`, `im:read`, `mpim:read` — for channel listing
- `users:read` — for resolving display names
- `chat:write` — for sending messages
- `reactions:write` — for `react` and for `ask` (seeding / clearing the choice pills)

`ask` needs no `reactions:read`: it reads the answers back from
`conversations.history`, which returns each message's `reactions` (with the user
list) under the `*:history` scopes above. `reactions.get` would need
`reactions:read`, so it is deliberately not used.

> Add each scope to the **token type the CLI actually uses**. The CLI defaults to the
> **user token** (`xoxp-...`), so `reactions:write` must be under **User Token Scopes**.
> Adding it only to **Bot Token Scopes** makes `slack doctor` (which checks the bot
> token) look green while `slack react` still fails with `missing_scope` — the bot scope
> only helps `--as-bot`/bot-token usage. After changing scopes, **reinstall the app** to
> the workspace for it to take effect.

Set the token via environment variable:

```sh
export SLACK_MCP_XOXP_TOKEN=xoxp-...
```

Or place it in `~/.config/slack-cli/.env` or a local `.env` file.

See [`SKILL.md`](SKILL.md) for a full token-acquisition walkthrough.

### Ubuntu desktop session

Sign in to Slack in Chrome or Slack Desktop. `--from-chrome` reads a browser `xoxc-` token and cookie from the same Chrome profile; desktop import reads `xoxc-` tokens from native, Snap, or Flatpak data directories. Browser profiles contain sensitive cookies, so the CLI asks `Read local browser profiles and Slack session cookies? [y/N]` before scanning. Enter `y` to allow a scan; the default is no.

```sh
slack auth login --from-desktop                 # desktop token only
slack auth login --from-chrome                  # Chrome token + Chrome cookie
slack auth login --from-firefox                 # desktop token + Firefox cookie
slack auth login --from-all                     # desktop and browser sources
slack auth login --from-chrome --yes            # bypass the browser-read prompt
slack auth tokens                              # print active credentials in .env format
slack auth save --envfile=./.env.local          # export active token + cookie
```

`--from-all` attaches a cookie only when exactly one browser session is found. If several are found, the desktop token is saved without a cookie; use `slack auth chrome -w <name>` or `slack auth firefox -w <name>` to select the matching profile. These commands also ask before reading browser profiles, and accept `--yes` for scripts. Select the saved workspace with `slack auth use -g <name>`. `auth tokens` prints the active `SLACK_TOKEN`, optional `SLACK_COOKIE`, and optional `SLACK_BOT_TOKEN` to stdout; treat its output as secret. `auth save` requires a cookie, writes `SLACK_TOKEN` and `SLACK_COOKIE`, and makes the env file owner-readable only on Unix. `--workspace <name>` selects a specific profile.

Chrome supports Linux `v10` cookies and `v11` cookies when `secret-tool` can read the unlocked GNOME keyring. Other Linux keyring backends are not yet supported. Firefox discovery covers native, Snap, and Flatpak profiles. If browser session access is unavailable, use `slack auth token` to add a user token from a Slack app. Treat desktop tokens and browser cookies as credentials; keep profile files and local env files private.

### Timing

`SLACK_HUB_TIMING=1` prints one stderr line per Slack call (seconds since start, method, HTTP status or `cached`, milliseconds) and the exit time. It never prints the token, the arguments or the answer. Run a write without `--code` to time it without posting:

```sh
SLACK_HUB_TIMING=1 slack reply "<permalink>" "text"
```

Non-terminal thread previews retain message text and user IDs without fetching
display names. Identity, destination metadata and context reads overlap rather
than waiting for each other. `SLACK_TERM_TIMING=1` is also supported.

Within one command, `auth.test`, `conversations.info` and `users.info` answers are reused for up to a minute; any write clears them.

## Development

```sh
# TypeScript
bun install
bun run dev -- news --limit 3      # run straight from source
bun run typecheck
bun run build                      # produces the CLI and compiled SDK exports
bun run typecheck:worker           # installs local workerd test dependencies
bun run test:sdk:package           # packed Node/Bun imports, declarations, CF adapter

# Rust
cargo run --manifest-path rs/Cargo.toml --release --bin slack -- news --limit 3

# Parity: the Rust binary against the TypeScript, both against a mock Slack
# (no token needed). Compares stdout, stderr, exit codes, every request and
# every file left behind.
cargo build --release --manifest-path rs/Cargo.toml
bun test tests/parity.test.ts tests/parity/ --timeout 90000
```

## Dependencies

**TypeScript impl** — [yargs](https://www.npmjs.com/package/yargs) for
argument parsing; built-in `fetch` and `node:crypto` for HTTP and hashing.

**Rust impl** — arguments are parsed as yargs parses them, from a table
generated from the TypeScript (`scripts/cli-table.ts`), and tables of bun's
own answers (case mapping, zone names) are recorded from bun (`rs/*.gen.mjs`).

- [reqwest](https://crates.io/crates/reqwest), [rustls](https://crates.io/crates/rustls) — HTTP, TLS and WebSocket for the Slack Web API and the relay
- [serde_json](https://crates.io/crates/serde_json) — JSON, in JavaScript's key order
- [yaml-rust2](https://crates.io/crates/yaml-rust2) — `settings.yml`, read as `Bun.YAML` reads it
- [rusqlite](https://crates.io/crates/rusqlite) — the sent log (bundled SQLite)
- [regress](https://crates.io/crates/regress) — ECMAScript regular expressions (locale patterns, gitleaks rules, `--grep`)
- [jiff](https://crates.io/crates/jiff) — time zones
- [icu_normalizer](https://crates.io/crates/icu_normalizer) — NFKC/NFC
- [ring](https://crates.io/crates/ring) — SHA-256 for confirm hashes
- [aes](https://crates.io/crates/aes), [cbc](https://crates.io/crates/cbc) — browser cookie decryption for `auth`
- [unicode-width](https://crates.io/crates/unicode-width) — prompts on a terminal

## Release notes

### v0.x — 2026-05-15: `slack tail`

New `tail` subcommand streams channel messages in real time using poll-based
delivery (3-second interval). Supports `--since=<duration>` for backfill,
`--thread=<ts>` to follow a single thread, and `--me` to filter for messages
that mention you. Uses `conversations.history?oldest=<ts>` as a cursor so
already-seen messages are never re-printed, even across reconnects.

## Ecosystem

This CLI is the human-comms surface of the
[agent-yes](https://github.com/snomiao/agent-yes) fleet: agent-yes runs, watches and
delegates to AI coding agents, and `slack` is how they read and answer the humans they
work with. Neither depends on the other — they share a stance rather than a library:
file-based state over daemons, one command surface across two runtimes, gates on the
irreversible and warnings on the merely unwise, and no real operational data in a public
repo.

A write-up of the design decisions behind the confirm gate lives on the agent-yes lab:
[A confirm code that goes stale](https://lab.agent-yes.com/2026-08-11-slack-term-safe-writes).

## Related / prior art

- [`slkcli`](https://www.npmjs.com/package/slkcli) by
  [@therohitdas](https://github.com/therohitdas) — a macOS-only Node CLI that
  auto-extracts `xoxc-` session tokens from the Slack desktop app. Different
  tradeoffs (zero-config on macOS vs. our cross-platform explicit-token
  approach). See [`docs/comparison-slkcli.md`](docs/comparison-slkcli.md) for
  a full UX side-by-side.
- [`docs/ecosystem.md`](docs/ecosystem.md) — survey of other terminal Slack
  tools (official, `slack-hub`, `wee-slack`, `slackcat`, `slackdump`, …).

## License

`ts/vendor/gitleaks.toml` is gitleaks' default rule set (v8.30.1, MIT, © 2019 Zachary Rice, `ts/vendor/gitleaks.LICENSE`). slack-hub runs it in-process (`ts/redact.ts`) to redact secrets from anything it writes to disk.

MIT

### Print the active token (TypeScript CLI)

`slack auth token` prints the resolved token followed by a newline, like
`gh auth token`. Select a saved workspace with `slack auth token --workspace acme`.
It uses the same environment/profile precedence as other commands and makes no
API request. Diagnostics go to stderr so stdout can be used in scripts.

Use `slack auth login` for interactive setup. Existing imports with
`slack auth token --token <token> --name acme` continue to work.

`slack auth env` prints the active workspace credentials as quoted dotenv
assignments (`SLACK_TOKEN`, plus `SLACK_COOKIE` for desktop tokens when available).
Use `slack auth env --workspace acme` to select a specific saved workspace.
It follows the same credential precedence, makes no API request, and prints only
assignments to stdout. Each export contains one workspace, avoiding duplicate keys.

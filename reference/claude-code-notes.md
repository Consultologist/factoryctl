# Claude Code: facts factoryctl depends on

Gathered while building and running the M39 tooling (November 2026, Claude Code 2.1.3xx). Claude Code
changes; **re-check against the official docs** (code.claude.com/docs, support.claude.com) before
relying on a detail, and record the version it was checked against. `factoryctl version` is meant to
record the version it was tested with ([10](../docs/10-open-questions.md), question 15).

## How sessions are started

```
cd <checkout> && claude -p "<prompt>" --dangerously-skip-permissions \
  --setting-sources user --settings <the build's settings file> \
  --output-format stream-json --verbose
```
- **`-p`** runs one prompt non-interactively and exits.
- **`--dangerously-skip-permissions`**: no permission prompts (unattended). This is why the guard and
  the gate exist.
- **`--setting-sources user`**: only the user's own settings are read; **project and local settings
  (`.claude/` in the repository) are not**, so a session that writes `.claude/settings.json` cannot
  switch the guard off. Found by a security review of the M39 tooling.
- **`--settings <file>`** adds the build's settings (the hook) on top.
- **`--output-format stream-json --verbose`**: one JSON object per line; `factoryctl watch` reads it.

## The hook (`PreToolUse`)

- Configured in settings as `{"hooks":{"PreToolUse":[{"matcher":"Edit|Write|MultiEdit|NotebookEdit|Bash","hooks":[{"type":"command","command":"<path>"}]}]}}`.
- The hook reads the event as JSON on **stdin**: `tool_name`, and `tool_input` (`file_path`,
  `notebook_path`, `command`, …).
- **Exit 0 allows; exit 2 refuses**, and what the hook writes to **stderr** is shown to the model as
  the reason, so it can choose another way.
- The hook runs as a separate process for **every** tool call: it must be fast, and an upgrade of the
  binary takes effect at the next call ([08](../docs/08-distribution.md#upgrading-during-a-build)).
- It must **never fail open**: if it cannot parse the event or load its config, refuse.

## The stream-json log (what `watch` parses)

- One JSON object per line. Assistant turns: `{"type":"assistant","message":{"content":[…]}}`, where
  each content item is `{"type":"text","text":…}` or `{"type":"tool_use","name":…,"input":{…}}`.
- The log file also captures **stderr**, so some lines are not JSON: skip them (the M39 `jq` pipe died
  on one at line 3537).
- The M39 `build-watch` prints the text, and one line per tool call:
  `→ <name>: <input.command // input.file_path // input.description>`.

## Environment

- **`CLAUDECODE=1`** is set inside Claude Code's Bash tool. The M39 `.bashrc` helpers skip themselves
  when it is set, so a session (which runs as the same user) never gets `build-run`/`build-stop`.
  Claude Code snapshots the user's shell functions into its Bash tool, which is why this matters.
- **`ANTHROPIC_API_KEY`**, if present, **always takes precedence in `-p` mode** and moves billing from
  the subscription to the API. `doctor` must check it is absent.

## Subscription and limits

- `claude -p` draws from **the same plan limits** as interactive use (five-hour session limit,
  weekly limit). A support article on the Agent SDK says so; a separate pool for `-p` was announced
  for 2026-06-15 and then paused.
- **A session that hits a limit ends.** Interactive mode can wait for the reset; `-p` cannot
  (unless `CLAUDE_CODE_RETRY_WATCHDOG=1`, which factoryctl does not set). The docs do not state the
  exit code; it is 1 for every failure on 2.1.330 (below). The M39 driver treated any non-zero exit
  as "probably a limit" and waited `wait_minutes` (60); factoryctl reads the stream-json events
  instead (0.2.0, Task 11: "Failed sessions against a stand-in", below).
- There is **no documented machine-readable way** to read remaining usage. `/usage` in an interactive
  session shows an estimate from local history only.
- `claude auth status` prints JSON: `loggedIn`, `authMethod` (`"claude.ai"` for a stored
  subscription login), `subscriptionType` (`"max"`), and (from 2.1.318) when the login expires.
  With a `claude setup-token` token in `CLAUDE_CODE_OAUTH_TOKEN` the answer differs: see "`claude
  auth status` with a long-lived token" below.

## Sessions and issue comments

A session reads the area issue's comments **only when it starts** (the runbook's step 1). Rulings
posted while a session runs reach the **next** session. On M39 this made two rulings miss area 05
and four miss area 07's plan ([m39-run-lessons](m39-run-lessons.md#rulings-and-timing)).

## Checked against the docs, 2026-11-21

Against code.claude.com/docs as published on 2026-11-21; the installed version was Claude Code
2.1.330. The docs track the current release, so re-check when the version changes. "Not documented"
means the docs did not say; those are to test.

| Fact | Result | Source |
|---|---|---|
| Managed settings on Linux: `/etc/claude-code/managed-settings.json` (and `managed-settings.d/*.json`) | confirmed | [managed-settings](https://code.claude.com/docs/en/managed-settings) |
| Precedence: managed, then command line (`--settings`), then local, project, user; nothing overrides a managed key | confirmed | [settings](https://code.claude.com/docs/en/settings) |
| A managed file that is not valid JSON stops Claude Code; an unreadable one is skipped | confirmed | [managed-settings](https://code.claude.com/docs/en/managed-settings) |
| `--setting-sources` takes `user`, `project`, `local` only; managed settings still load | implied, not stated: to test | [cli-reference](https://code.claude.com/docs/en/cli-reference) |
| `disableAllHooks` below managed level cannot disable managed hooks | confirmed | [hooks](https://code.claude.com/docs/en/hooks) |
| `allowManagedHooksOnly`: only managed, SDK and force-enabled plugins' hooks run; user, project, other plugins' and agent-frontmatter hooks are blocked | confirmed | [settings-reference](https://code.claude.com/docs/en/settings-reference) |
| Exit 2 is the only blocking exit; any other exit, a hook that does not start, or invalid JSON output lets the call proceed | confirmed | [hooks](https://code.claude.com/docs/en/hooks) |
| A timed-out command hook does not block `PreToolUse`; the default timeout is 600 s, set with `timeout` | confirmed | [hooks](https://code.claude.com/docs/en/hooks) |
| `onFailure: "block"` (v2.1.295 or later; `command`, `http`, `mcp_tool` hooks) makes a failure act as exit 2: failing to start, a non-zero exit other than 2, invalid JSON, a timeout | confirmed, and tested (below) | [hooks](https://code.claude.com/docs/en/hooks) |
| JSON deny: `hookSpecificOutput` with `hookEventName: "PreToolUse"`, `permissionDecision: "deny"`, `permissionDecisionReason`; deny beats allow | confirmed | [hooks](https://code.claude.com/docs/en/hooks) |
| A hook's deny holds under `--dangerously-skip-permissions` | not stated in the docs; tested (below): it holds | [hooks](https://code.claude.com/docs/en/hooks) |
| `permissions.deny` rules block in every mode, `bypassPermissions` included | confirmed | [permission-modes](https://code.claude.com/docs/en/permission-modes) |
| Hooks fire for tool calls inside subagents | confirmed | [hooks](https://code.claude.com/docs/en/hooks) |
| Matcher `*`, `""` or none matches every tool, MCP tools (`mcp__<server>__<tool>`) included | confirmed | [hooks](https://code.claude.com/docs/en/hooks) |
| `DISABLE_AUTOUPDATER=1` stops background updates (an environment variable, settable in a settings file's `env`); `DISABLE_UPDATES=1` blocks manual updates too; either stops plugin auto-update; per the env-vars page (read as text 2026-12-02), `DISABLE_AUTOUPDATER` leaves manual `claude update` working and `DISABLE_UPDATES` "blocks all updates including manual `claude update` and `claude install`" | confirmed | [setup](https://code.claude.com/docs/en/setup), [env-vars](https://code.claude.com/docs/en/env-vars), [plugins/loading](https://code.claude.com/docs/en/plugins/loading) |
| Managed `requiredMinimumVersion` / `requiredMaximumVersion` make Claude Code refuse to start outside a range; package-manager installs do not update themselves | confirmed | [setup](https://code.claude.com/docs/en/setup) |
| A session loads `~/.claude.json`, `~/.claude/CLAUDE.md`, `settings.json`, `rules/`, `skills/`, `commands/`, `agents/`, `output-styles/`, `workflows/`, `plugins/`, and auto memory (`projects/<project>/memory/MEMORY.md`) | confirmed | [claude-directory](https://code.claude.com/docs/en/claude-directory) |
| `claude -p` without `--bare` connects a project's `.mcp.json` servers, even in an untrusted folder | confirmed; `--setting-sources user` keeps them out: tested (below) | [headless](https://code.claude.com/docs/en/headless) |
| `syncClaudeAiPlugins: false` stops plugins synced from claude.ai | confirmed | [plugins/install](https://code.claude.com/docs/en/plugins/install) |
| The claude.ai account's connectors are turned off by `disableClaudeAiConnectors: true` (v2.1.273 or later; any settings file, managed included; a `true` from any source wins) or `ENABLE_CLAUDEAI_MCP_SERVERS=false`; they load only with a claude.ai subscription login | confirmed (2026-11-22) | [env-vars](https://code.claude.com/docs/en/env-vars), [mcp](https://code.claude.com/docs/en/mcp), [managed-settings](https://code.claude.com/docs/en/managed-settings) |
| Managed `allowManagedMcpServersOnly: true` makes only the managed `allowedMcpServers` count; `deniedMcpServers` merges from every source and can name a connector (`"claude.ai Slack"`) | confirmed (2026-11-22) | [managed-settings](https://code.claude.com/docs/en/managed-settings) |
| `claude -p`'s exit code on a usage limit | not documented: read the stream-json events instead (exit 1 for every failure on 2.1.330, tested 2026-12-03, below) | [headless](https://code.claude.com/docs/en/headless) |
| Auto memory is turned off by `autoMemoryEnabled: false` in settings (also an environment variable, `CLAUDE_CODE_…DISABLE_AUTO_MEMORY`, whose full name was cut off in the fetch: to verify) | confirmed for the setting | [memory](https://code.claude.com/docs/en/memory) |

Two of the notes above need correcting in the light of this: the hook's exit codes are as stated,
but a **timeout** also lets the call through; and the auto memory of the build user is a channel
from one session to the next, so factoryctl turns it off.

## Checked against the docs, 2026-11-27

Against code.claude.com/docs as read on 2026-11-27 (plan 4d); no Claude Code version stated there.

| Fact | Result | Source |
|---|---|---|
| Drop-ins: Claude Code reads every `*.json` file in `managed-settings.d/` after `managed-settings.json`, in alphabetical order; a later file's single values replace earlier ones, blocks such as `env` merge key by key, and lists are added. A drop-in that is not a JSON object makes Claude Code refuse to start; a root-only file the OS denies is skipped, so sessions start without its policies. factoryctl therefore allows no entry in the folder (D2) | checked 2026-11-27 against code.claude.com/docs/en/managed-settings, no version stated (read by the planner; not re-fetched by the task 4 implementer) | [managed-settings](https://code.claude.com/docs/en/managed-settings) |

## Tested on the laptop, 2026-11-21

Claude Code 2.1.330, `claude -p … --model haiku --dangerously-skip-permissions --setting-sources user
--settings <test settings>`, a `PreToolUse` hook with matcher `*` acting only on a Bash command that
writes a marker file. "Ran" means the marker file was written; every event carried
`permission_mode: "bypassPermissions"`.

| Hook | `onFailure` unset | `onFailure: "block"` |
|---|---|---|
| exits 0 (control) | ran | |
| exits 2 | **blocked** | |
| prints the JSON deny, exits 0 | **blocked** | |
| exits 1 | ran (fails open) | **blocked** |
| killed by `SIGKILL` | ran (fails open) | **blocked** |
| sleeps past a 5 s `timeout` | ran (fails open) | **blocked** |
| the command does not exist | ran (fails open) | **blocked** |

A project `.mcp.json` with a stdio server that logs its start: with `--setting-sources user` the
server **did not start**; with `--setting-sources user,project` it started.

Seen in the same sessions' `init` event: the user's MCP servers from `~/.claude.json` (`source:
user`), the plugins' (`source: plugin`) and the **claude.ai account's connectors** (`source:
claudeai`) are all connected in a `-p` session.

## Managed hooks, tested in a container, 2026-11-22

Claude Code 2.1.330 installed in an Ubuntu 26.04 container as a user `builder`, logged in with a
setup token (`CLAUDE_CODE_OAUTH_TOKEN`, deleted after). `/etc/claude-code/managed-settings.json` held
a `PreToolUse` hook (matcher `*`) that only logged its label and the tool. Each session ran `claude
-p … --model haiku --dangerously-skip-permissions` and one `echo` through Bash.

| Session | Hooks that ran |
|---|---|
| `--setting-sources user` | managed |
| `--setting-sources user,project` (control) | managed |
| `--setting-sources user`, the user's settings `{"disableAllHooks": true}` | managed: a user-level `disableAllHooks` does not stop it |
| `--setting-sources user`, a logging hook also in the user's settings (control) | managed and the user's |
| the same, with `allowManagedHooksOnly: true` in managed settings | managed only: the user's hook was blocked |

A first attempt at the last three wrote an empty user settings file (a test-harness slip, `docker
exec` without `-i`); they were re-run with the file checked, and only the re-run is recorded here.


## Checked against the docs, 2026-11-24

- Claude Code's [memory](https://code.claude.com/docs/en/memory) docs, checked 2026-11-24, name
  `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1` as the environment variable that turns auto memory off: this
  resolves the *to verify* on its full name in the 2026-11-21 table above.
- The same page: Claude Code reads `AGENTS.md` and `.claude/AGENTS.md` in its working folder and
  every folder above it, from v2.1.277 (by default only when no `CLAUDE.md`, `.claude/CLAUDE.md` or
  `CLAUDE.local.md` is there or above; with `claude-md-and-agents-md`, alongside them).
- The [sub-agents](https://code.claude.com/docs/en/sub-agents) page: a subagent with `memory: user`
  keeps its memory in `~/.claude/agent-memory/<agent>/`; turning auto memory off
  (`autoMemoryEnabled` or `CLAUDE_CODE_DISABLE_AUTO_MEMORY`) turns it off too.


## `enabledPlugins`, checked against the docs, 2026-11-26

Checked against the
[settings reference](https://code.claude.com/docs/en/settings-reference#enabledplugins) on 2026-11-26 (the installed Claude Code is 2.1.332; the page names no version for the key):

- `enabledPlugins` is an **object** mapping `plugin-name@marketplace-name` to a **Boolean**
  (`true` enables, `false` disables); values are not arrays. Scope: any settings file.
- In managed settings, a plugin set to `false` is blocked from installation at every scope and
  hidden from the marketplace; a plugin force-enabled there cannot be disabled by local settings.
- With no entry at any scope a plugin follows its `defaultEnabled`. This matches the shape the
  design expected, so `doctor` requires exactly the builds' plugins, each `true`.

## Server-managed settings and `claude doctor`, 2026-12-02 (0.2.0, Task 7)

Against code.claude.com/docs as read on 2026-12-02, and Claude Code **2.1.330** run in a throwaway
container with no network (a placeholder token, a fresh home, no terminal).

| Fact | Result | Source |
|---|---|---|
| A Team or Enterprise organisation's server-managed settings and the managed settings file share the highest tier; by default the first source that delivers a policy key wins, server-managed first; hooks are not among the listed per-key exceptions | confirmed | [server-managed-settings](https://code.claude.com/docs/en/server-managed-settings) |
| Server-managed settings reach a session authenticated with a Team or Enterprise OAuth login, an OAuth token in `CLAUDE_CODE_OAUTH_TOKEN`, a directly configured API key, or a `user_oauth` profile; a `CLAUDE_CODE_USE_*` variable or a custom `ANTHROPIC_BASE_URL` skips the fetch | confirmed | [server-managed-settings](https://code.claude.com/docs/en/server-managed-settings) |
| `claude doctor` reports the fetch on a `Managed settings (remote)` line (v2.1.248 or later): loaded, none configured, failed (with the cause and whether a cached policy applies), skipped (with the reason), or in progress; a second line, `Organization policy`, says where the policy came from or why not (v2.1.261 or later) | confirmed | [server-managed-settings](https://code.claude.com/docs/en/server-managed-settings), [managed-settings](https://code.claude.com/docs/en/managed-settings) |
| `policyHelper` computes managed settings at start-up, and its output replaces what the file selects | confirmed | [settings-reference](https://code.claude.com/docs/en/settings-reference) |
| `claude doctor` runs without a terminal (stdin `/dev/null`), prints plain text to stdout and exits 0 whatever it reports, so its lines must be read | tested, 2.1.330 | |
| No network, placeholder token: `Managed settings (remote): checking… (fetch in progress; re-run in a moment)`, on three runs 5 s apart; never `fetch failed` | tested, 2.1.330 | |
| Skipped fetches: `not fetched — no usable credentials for the settings fetch` (no credential), `not fetched — not available with a custom ANTHROPIC_BASE_URL`, `not fetched — not available on Bedrock/Vertex/third-party providers` | tested, 2.1.330 | |
| With the owner's real token (run by the controller, 2026-12-02): the line stays `checking… (fetch in progress; re-run in a moment)` in a one-shot run even after the fetch has written `~/.claude/remote-settings.json` (`{}`) within about a second | tested, 2.1.330 | |

| With the owner's real token (a Max plan), the same runs: the fetch completes about 1 s after start and writes `~/.claude/remote-settings.json` as `{}` and `~/.claude/remote-settings.json.synced-at` as one decimal integer, milliseconds since the epoch; `Organization policy: Loaded from api.anthropic.com` also appeared | tested, 2.1.330 (2026-12-02, run by the controller; the token read from a file, never printed) | |

So a single `claude doctor` run cannot tell "no organisation policy" from "not fetched" by its
line. The `organisation policy` row (decision 19; **Decided**, the owner, 2026-12-02, option A;
built in 0.2.0's Task 7) therefore reads the two files instead, in the doctor's own fresh home: it
passes only on `{}` and a time from that run, neither file there before `claude doctor` ran, and
never reads the line ([04](../docs/04-commands.md#factoryctl-session)). When neither file is written
the row is `unclear` (an outage, waited out; Task 7's fix round 1). What the files hold when an
organisation *does* have a policy was not seen (*to verify*). What 2.1.330 writes after a failed
fetch was seen in Task 13's pre-release checks (2026-12-03, [below](#the-pre-release-checks-on-21330-2026-12-03-020-task-13)):
neither file, so a failed fetch is `unclear`, never a pass. The row passed with the owner's real
token in the container (Task 13); the pass on the server is *to verify* (fctest).

## A hook gets the session's environment, 2026-12-02 (0.2.0, Task 8)

Against code.claude.com/docs/en/hooks.md as read on 2026-12-02, and Claude Code **2.1.330** run in a
throwaway container from the session-test image with no network (a stand-in API on 127.0.0.1, a
placeholder token, an unprivileged user started through `setpriv` with `env -i`).

| Fact | Result | Source |
|---|---|---|
| A hook process inherits Claude Code's environment, apart from the `OTEL_*` exporter variables, the variables `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1` strips (credential-like ones) and, under the HIPAA configuration, Anthropic credentials | confirmed | [hooks](https://code.claude.com/docs/en/hooks) |
| A `PreToolUse` hook (matcher `*`) in `/etc/claude-code/managed-settings.json`, fired by a `Bash` tool call, saw `FACTORYCTL_BUILD=m39` when `claude -p` was started with it, and nothing when it was not (the control) | tested, 2.1.330 | |

So the guard may rely on the `FACTORYCTL_BUILD` the session unit sets: the container suite's O1 shows
the unit sets it, and this run that Claude Code hands it to the hook. `FACTORYCTL_BUILD` is not a
credential-like name, and the session unit does not set the scrub variable (*to verify* again if
either changes).

## `claude -p` with a file as its stdin, 2026-12-01 (0.2.0, Task 16)

Observed on a Claude Code **2.1.333** stand-in on 2026-12-01, with no network and a fake token
(recorded in the 0.2.0 plan's Task 16; not re-run by the Task 16 implementer, who ran no real
Claude Code). **2.1.330**, the version factoryctl is tested with, does the same for a 74-byte and a
131072-byte JSON body (`tests/claude-api/`, rows `stdin-small` and `stdin-large`, 2026-12-03): the
prompt, a newline and the file are one text block of the first user message (Claude Code puts a
`<system-reminder>` block of its own before it), and the file's text is not in the output.

| Fact | Result | Source |
|---|---|---|
| `claude -p "<prompt>"` with a file as its stdin sends one user message: the prompt, a newline, then the file's content, whole and unchanged | observed, 2.1.333 (2026-12-01); **tested, 2.1.330 (2026-12-03)** | `tests/claude-api/` |
| The same for contents from 102 bytes to 360 KB, quotes, newlines and non-ASCII included | observed, 2.1.333 (2026-12-01); 2.1.330: 74 bytes and 131072 bytes, escaped quotes, `\n` and non-ASCII, tested (2026-12-03) | `tests/claude-api/` |
| The stdin's text is not in the `stream-json` output | observed, 2.1.333 (2026-12-01); **tested, 2.1.330 (2026-12-03)** | `tests/claude-api/` |

So the session's rulings go on `claude`'s stdin from a file, never in an argument (whose size is
limited, and which other users may see), and `--input-format` is refused in `claude_args`.

## `claude auth status` with a long-lived token, 2026-12-01 (0.2.0, Task 12)

Observed on a Claude Code **2.1.333** stand-in on 2026-12-01 (recorded in the 0.2.0 plan's Task 12;
not re-run by the Task 12 implementer, who ran no real Claude Code). **2.1.330**, the version
factoryctl is tested with, answers the same with a fake token and a temporary home, the stand-in up
or no network at all, and `"loggedIn": false`, exit 1, with no token (`tests/claude-api/`,
2026-12-03). With the owner's real token, in the container (row 13, 2026-12-03), `doctor`'s
`claude login` passed on 2.1.330; the server's own run is *to verify* (fctest).

| Fact | Result | Source |
|---|---|---|
| With `CLAUDE_CODE_OAUTH_TOKEN` set to a token from `claude setup-token`: `{"loggedIn": true, "authMethod": "oauth_token", "apiProvider": "firstParty"}`, exit 0 | observed, 2.1.333 (2026-12-01) | |
| The same answer, exit 0, when the server refused the token (401) or said it was revoked; `auth status` never sent it to the messages API | observed, 2.1.333 (2026-12-01) | |
| With no token: `"loggedIn": false`, `"authMethod": "none"`, exit 1 | observed, 2.1.333 (2026-12-01) | |
| With a fake `ANTHROPIC_AUTH_TOKEN`, or `ANTHROPIC_BASE_URL` pointing elsewhere, a session used those, and `auth status` gave the same `oauth_token` answer (review C6) | observed, 2.1.333 (2026-12-01) | |
| `claude setup-token` makes "a one-year OAuth token" | confirmed (2026-12-01) | [authentication](https://code.claude.com/docs/en/authentication) |
| A settings file's `env` value wins over the process environment (so a template's `env.CLAUDE_CODE_OAUTH_TOKEN` would replace the build's token) | as the plan states it (review R3-5); *to verify* against the settings docs | [settings](https://code.claude.com/docs/en/settings) |
| `--bare` does not read `CLAUDE_CODE_OAUTH_TOKEN` | as the plan states it; *to verify* | [cli-reference](https://code.claude.com/docs/en/cli-reference) |
| The template's `.claude.json` trust is `projects.<path>.hasTrustDialogAccepted` | *to verify* (Task 13) | |
| Sessions start in the area's worktree since 0.4.0 (#121). A `claude -p` session runs in a folder its `~/.claude.json` does not trust: the template trusted only the checkout, and the session worked as usual in `<worktrees>/fctest-area-21`, outside it | **checked** 2026-12-27, 2.1.330, fctest area 21 (factoryctl's 0.4.0 server test) | |
| A nested `claude` started from a session's Bash tool has no sign-in: it ends at once with `Not logged in · Please run /login` (the session's `CLAUDE_CODE_OAUTH_TOKEN` does not reach the Bash tool's commands; its `GH_TOKEN` does) | **seen** 2026-12-27, 2.1.330, fctest area 21; why the token is left out is not checked | |
| Claude Code may read the legacy `~/.claude/.config.json` in place of `~/.claude.json` (so it could start an MCP server), and may read `~/.claude/settings.local.json` from the home; the root step refuses both, and any other JSON file directly in `~/.claude/` but `settings.json` | *to verify* on 2.1.330 (Task 12 review, I1) | |
| A plugin install at user scope writes `enabledPlugins` into `~/.claude/settings.json` | *to verify*; `setup` says to remove it (the managed settings enable the plugins) | |

So `doctor`'s `claude login` passes only `oauth_token` (with `apiProvider` missing or
`firstParty`), and a pass means a token is set and is the right kind, not that the account accepts
it.

## Failed sessions against a stand-in, 2026-12-03 (0.2.0, Task 11)

**Tested on Claude Code 2.1.330** (the binary of `claude-code_2.1.330-1`), with
`tests/claude-api/run.sh`: in a container with **no network**, a **fake token only**, and a local
stand-in for `api.anthropic.com` (TLS on `127.0.0.1:443`, the name in `/etc/hosts`). The stand-in's
replies are made up, apart from the shape of a real plan limit (the
`anthropic-ratelimit-unified-*` headers, from two M39 logs). The raw answers are in
`tests/claude-api/evidence/2.1.330/`; they hold no account's details. The same tables were first
seen on **2.1.333** on 2026-12-01 (most of that evidence was not saved); 2.1.330 gave the same
answer on every row. The server's version, 2.1.311, was not run (its package needs a download,
which needs the owner's yes).

With Claude Code's default retries:

| What the server answers | Last `assistant.error` and the event before it | Exit; time |
|---|---|---|
| a weekly or five-hour limit (429 with the plan's headers) | `rate_limit`; the `rate_limit_event` **has** `rateLimitType` (`seven_day`, `five_hour`) and `resetsAt` (Unix seconds), `status: "rejected"` | 1; 1 s |
| the same with extra usage not set up, or a spend limit behind it | the same (the message text names a spend limit; only the event is read) | 1; 1 s |
| **made up:** extra usage refused with no plan limit behind it (no claim, no reset) | `rate_limit`; the event `rejected`, with no `rateLimitType` (so `service`) | 1; 1 s |
| **servers busy** (429 without the plan's headers: "not your usage limit") | `rate_limit`; the event `rejected`, but no `rateLimitType` or `resetsAt` | 1; 178 s |
| 500; 529 | `server_error` for both (529 is `overloaded` only on `api_retry`) | 1; 183 s; 176 s |
| connection refused; no DNS; connections dropped after a turn | `server_error`, `api_error_status` `null` | 1; 194 s; 205 s; 183 s |
| 401; a revoked token (403) | `authentication_failed` (one retry) | 1; 3 s |
| no token | `authentication_failed` (no request sent) | 1; 0.5 s |
| the organisation does not allow subscriptions (403) | `oauth_org_not_allowed` | 1; 1 s |
| **made up:** 403 "account is on hold" | `authentication_failed` (not `account_on_hold`) | 1; 1 s |
| no credit (400) | `billing_error` | 1; 1 s |
| the model is not available (404) | `model_not_found` (after a `model_fallback` system event) | 1; 1 s |
| any of these after a turn of work (an `assistant` object with a tool call and no `error`) | the same error on the last `assistant` object | as above |

- In every failure the last `result` had `subtype: "success"`, **`is_error: true`** and
  `terminal_reason: "api_error"`; `api_error_status` was the HTTP status, or `null`. In a session
  that worked: `is_error: false`, `terminal_reason: "completed"`, exit 0.
- **`rejected` alone means nothing**: without `rateLimitType` it is not the plan's limit; and with
  `isUsingOverage: true` a session goes on, on extra usage (a real M39 log).
- `claude auth status` with the fake token: `"loggedIn": true, "authMethod": "oauth_token"`, exit
  0, whether the stand-in is up or there is no network at all; with no token, `"loggedIn": false`,
  `"authMethod": "none"`, exit 1.
- The documented error names also include `account_on_hold`, `cloud_credential_error`,
  `invalid_request`, `max_output_tokens` and `unknown` (not produced here), and a limit's event can
  have `errorCode: "credits_required"` ([errors](https://code.claude.com/docs/en/errors), read
  2026-12-01).

Claude Code's own wait, `CLAUDE_CODE_RETRY_WATCHDOG=1` (factoryctl does not set it,
[06](../docs/06-safety.md#failed-sessions-and-the-cap-on-waiting)):

| Test | Result on 2.1.330 |
|---|---|
| a weekly limit, reset 30 s away | it waited (one `api_retry`), and went on in the same session: exit 0 after 29 s |
| the same, with extra usage also refused (a spend limit) | it stopped after 1 s, as without the setting (the docs say it stops for a spend limit) |
| the reset a day away, `CLAUDE_CODE_RETRY_WATCHDOG_MAX_USAGE_LIMIT_WAIT_MS=10000` | it stopped at once |
| the reset a day away, then `SIGTERM` after 25 s | it ended, and no `claude` was left running |
| servers busy; 500 | still retrying when ended after 25 s and 40 s |
| 401 | it stopped, as without the setting |

*To verify* for real: a five-hour limit, a limit with extra usage off, a spend limit with no plan
limit behind it, `account_on_hold`, and how long a limit session takes through the real service.

## The pre-release checks on 2.1.330, 2026-12-03 (0.2.0, Task 13)

**Claude Code 2.1.330** (apt `2.1.330-1`), in containers from `factoryctl-session-test` (Ubuntu
26.04.1, systemd 259.9), nothing downloaded. A real session used the owner's token (read from a
file, never printed); the rest ran offline against the stand-in for `api.anthropic.com`
(`tests/claude-api/`).

- **A real session** (the container suite's row 13): the guard's refusal reaches the model as
  `PreToolUse:<tool> hook error: <reason>`. `unshare -Urm` gets "Operation not permitted". `loginctl
  enable-linger` cannot reach the system bus. A signed commit works. Rulings on stdin (7769 bytes)
  reach the model whole. Outside a session, `/etc/claude-code` holds no factoryctl hook.
- **The stand-in's rows:** all 38 rows of `tests/claude-api/` pass (2.1.330, apt 2.1.330-1); with
  the `settings-…` and `doctor-…` rows below added, 50 of 50 (fix rounds 1 and 2).
- **`COMMENTS_QUERY`** (gh 2.46.0): it read 231 comments in 3 pages, equal to REST; the history
  test issue read as recorded; no errors; about 1 point per 6 calls. Deletion events and edit
  histories past 100 could not be tried (*to verify*, fctest).
- **`claude doctor` after a failed fetch:** it writes neither `remote-settings.json` nor its
  `.synced-at` on no network, 401, 500, an unparseable body or a hang. It writes `{}` and a time
  about 180 ms after the start only on a 404 from `/api/claude_code/settings`. It always exits 0
  and always says "checking…". (An unparseable 200 `{}` wrote `policy-limits.json` as
  `{"restrictions":{}}` and a `.stamp.json`; `claude doctor` always writes `~/.claude.json`, a
  backup of it under `~/.claude/backups/`, and on a failed request a file under
  `~/.claude/telemetry/`.) So the `organisation policy` row never passes a failed fetch.
- **A stored copy of the organisation's settings** (offline, against a stand-in, a managed hook in
  `/etc/claude-code` that refuses every tool): a user-written `remote-settings.json` in `~/.claude`,
  `$CLAUDE_CONFIG_DIR` or another `$HOME` is applied as the organisation's settings until a fetch
  succeeds (its `.synced-at` is not needed). While the fetch fails or stalls, its
  `disableAllHooks` turns managed hooks off, its `hooks` run and its `model` is used. A successful
  fetch, a 404 included, overwrites it before the first tool call. `forceRemoteSettingsRefresh:
  true` in the managed settings makes Claude Code exit 1 instead. A user-written
  `~/.claude/settings.json` cannot turn managed hooks off: its `disableAllHooks`,
  `allowManagedHooksOnly: false` and `hooks` were ignored, only its `model` was used (Task 12's M5).
  The variables `CLAUDE_CODE_MANAGED_SETTINGS_PATH`, `CLAUDE_CODE_REMOTE_SETTINGS_PATH` and
  `CLAUDE_CODE_MOCK_REMOTE_SETTINGS` were ignored. With the key, the real session and `doctor`'s
  `organisation policy` row still pass.

**How it ends with `forceRemoteSettingsRefresh: true`** (`tests/claude-api/`, rows `settings-…`,
the managed settings holding only that key; evidence in `tests/claude-api/evidence/2.1.330/`):

| The settings fetch (`GET /api/claude_code/settings`) | What Claude Code did |
|---|---|
| 404 (no organisation settings: the control) | the session ran as usual, exit 0 |
| 500 | retried the fetch (6 requests), then exit 1 after about 18 s |
| never answered | retried (6 requests), then exit 1 after about 80 s |
| 401 (the token refused) | exit 1 after 0.3 s |
| not made: no token | the usual ending without a token (`authentication_failed`), exit 1 |

In the three failures it sent **no request for a model**, wrote **nothing to stdout** (no
stream-json at all, not even the `init` line) and one line to stderr: ``Your organization requires
remote managed settings to load, but they could not be loaded. Run `claude auth login` to
re-authenticate, check your network connection, or contact your administrator.`` factoryctl reads
exit 1, no JSON line and a line starting with that line's first sentence as an outage
(`SETTINGS_NOT_LOADED`, [04](../docs/04-commands.md#why-a-session-ended)). A refused token ends the
same way, so with the key a revoked token is read as an outage too; what the real service answers a
revoked token at that fetch is *to verify*.

**The build user's `doctor` under the key** (rows `doctor-…`, run as `src/service/wrapper.rs` runs
them: from `/`, stdin `/dev/null`, the token and the system `PATH`, the managed settings holding
only the key; read with factoryctl's own `claude_logged_in` and `organisation_policy_after`):

| Call | Settings fetch | What it did | factoryctl's row |
|---|---|---|---|
| `claude auth status` | 404 | exit 0 in 0.3 s, `loggedIn: true`, `authMethod: oauth_token`, `apiProvider: firstParty`; it fetched the settings and wrote `remote-settings.json` | `claude login` passes |
| `claude auth status` | 500 | the same answer, exit 0 in 0.3 s; it fetched, nothing written | `claude login` passes |
| `claude doctor` (no key: the control) | 404 | exit 0 in 0.4 s; `remote-settings.json` `{}` and a fresh `.synced-at` | `organisation policy` passes |
| `claude doctor` | 404 | the same, exit 0 in 0.4 to 0.9 s, 12 of 12 repeated runs (in a home holding a stale `.claude.json.lock`, left by an earlier `claude auth status` whose fetch got a 500, it wrote neither file, key or not: a test artifact, since the doctor's home is fresh) | passes |
| `claude doctor` | 500 | exit 1 after 16 to 19 s (under the row's 30 s), the same stderr line, nothing written | unclear |

So the key does not stop the doctor's own calls from working when the service answers, and a failed
fetch never passes the row.

**Found on the way, not caused by the key:** `claude auth status` also fetches the organisation's
settings, and in the same home it may leave `~/.claude/remote-settings.json` behind (no
`.synced-at`): 8 of 12 runs without the key, 4 of 12 with it, against the stand-in. The doctor runs
`claude auth status` and then `claude doctor` in the same home (the unit's `HOME`), and the
`organisation policy` row requires that neither file be there before `claude doctor` runs, so on
such a run the row **fails** and the login check stops the run (`session_login`). Not seen with
the real service (row 13 and the checks' doctor runs passed), where the fetch may take longer
than `auth status`. **Fixed (fix round 2):** the doctor now runs `claude doctor` first and `auth
status` after it, in the same fresh home; rows `doctor-order-nokey` and `doctor-order-404` run that
order twelve times each: the home was clean before `claude doctor` every time, and `organisation
policy` and `claude login` passed 12 of 12 without the key and 12 of 12 with it
([10](../docs/10-open-questions.md)). `claude doctor`'s line still says nothing reliable ("Managed settings
(remote): none configured for this organization" on a 404).

## Anthropic's apt repository, and a held `claude-code`, 2026-12-03 (0.2.0, Task 13)

**Checked against the docs** (`code.claude.com/docs/en/setup.md`, "Install with Linux package
managers", apt tab, 2026-12-03): the key is at `https://downloads.claude.ai/keys/claude-code.asc`;
"The only fingerprint gpg prints should be `31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE`"; the stable
channel's line is `deb [signed-by=/etc/apt/keyrings/claude-code.asc]
https://downloads.claude.ai/claude-code/apt/stable stable main`, written to
`/etc/apt/sources.list.d/claude-code.list`; "Package manager installations do not auto-update
through Claude Code". `setup`'s step 7 quotes these.

**Tested** in a container from `factoryctl-session-test` (Ubuntu 26.04.1, apt 3.2.1), with
`--network none`: two fake `claude-code` packages (`2.1.330-1` and `2.1.340-1`) built with
`dpkg-deb` in a local `file:` repository; `2.1.330-1` installed with `=2.1.330-1`, then
`apt-mark hold claude-code`.

| Command | What happened |
|---|---|
| `apt upgrade`, `apt full-upgrade` (no package named) | kept at `2.1.330-1`, held |
| `apt install claude-code`, `apt upgrade claude-code` (`apt` and `apt-get`), with `-y` | refused: "Held packages were changed and -y was used without --allow-change-held-packages"; kept |
| the same without `-y`, answered `y` | "Changing held packages" and `Continue? [Y/n]` (yes by default), then **upgraded to `2.1.340-1`, and the hold was gone** (`apt-mark showhold` empty) |
| `apt install claude-code=2.1.340-1`, answered `y` | the same: upgraded, the hold gone |

So naming a held package upgrades it after one question, and drops the hold, even with
`=<version>`: step 7 says never to name it without `=<version>`, and to hold it again after a
change. Only `dpkg`, `dpkg-deb`, `apt-get`, `apt` and `apt-mark` were used, nothing downloaded.

## The `LSP` tool, 2026-12-18 (0.3.0 plan 3, Task 2, #76)

**Checked on Claude Code 2.1.352** (the laptop's install; no session was run and nothing was
downloaded), by reading strings in the installed binary: the tool is `LSP`; its input has an
`operation` ("The LSP operation to perform"), a file path, a 1-based `line` and `character`, and a
`query` for `workspaceSymbol` only. The operations named in the binary are nine, all reading:
`goToDefinition`, `findReferences`, `hover`, `documentSymbol`, `workspaceSymbol`,
`goToImplementation`, `prepareCallHierarchy`, `incomingCalls`, `outgoingCalls`; no `rename` or other
editing operation appears among them. The guard allows exactly these, by name. **On 2.1.330 (the
server's tested version) to verify at the server test (#74).**

## The `ToolSearch` tool, 2026-12-21 (0.3.0, #116)

**Checked on Claude Code 2.1.354** (the laptop's install; no session was run, nothing was
downloaded), by reading strings in the installed binary: `ToolSearch`'s input is a `query`, "Query
to find deferred tools. Use "select:<tool_name>" for direct selection, or keywords to search.", and
`max_results`, "Maximum number of results to return (default: 5)". It fetches deferred tools'
schemas into the session, so they can be called; it runs no tool itself. **On 2.1.330** (the
server's tested version) `ToolSearch` is in the `tools` list of every recorded `init` line in
`tests/claude-api/evidence/2.1.330/`, and the server test (fctest-sandbox area 13, 2026-12-21) found
`LSP` deferred there: the session had to load it with `ToolSearch` first, and the guard refused that
call. **Checked on 2.1.330** from that session's log: the call's input was `{"query":"select:LSP",
"max_results":3}`, the two keys the guard allows.

## The `Skill` tool, 2026-12-18 (0.3.0 plan 3, Task 3, #77)

**Checked on Claude Code 2.1.352** (the laptop's install; no session was run, `claude` was not
run, and nothing was downloaded).

- **The tool exists on 2.1.330:** `Skill` is in the `tools` list of every recorded 2.1.330 `init`
  line in `tests/claude-api/evidence/2.1.330/`. That evidence holds **no call** of the tool, so no
  recorded input with a `skill` key.
- **Its input keys, `skill` and `args`, come from the `Skill` tool's schema as the same 2.1.352
  install presents it to its model** (the tool list a running session is given), not from the
  binary's strings. The binary holds their two descriptions, "The name of a skill from the
  available-skills list. Do not guess names." and "Optional arguments for the skill", but not the
  key names beside them. **On 2.1.330 (the server's tested version) to verify at the server test
  (#74).**
- A plugin's skill is named `<plugin>:<skill>`, a skill of a folder `<folder>/<folder>:<skill>`.
  The binary holds "Several skills match that name", so a name can stand for more than one skill.
  Whether Claude Code tidies a name (spaces, a leading `/`, letter case) before it looks it up is not
  known: the guard (Ruling R13) refuses a name that is not plain outright and compares with letter
  case folded, so either way the listed skill is refused.
- **The refusal's limits.** The guard sees only a `Skill` call. A refused skill's instructions can
  still reach a session through a `Read` of its `SKILL.md` that the session then follows, through a
  subagent whose definition preloads skills (2.1.352's text holds "Preloading skill '"; on 2.1.330
  *to verify*), or through the same skill installed under another plugin or folder name.
- **To verify, not built on:** 2.1.352's text holds a per-skill switch ("is switched off for this
  session", `skill_invoke_override_disabled`). What turns it on, and whether 2.1.330 has it, is not
  known; factoryctl does not use it.

## The `--effort` flag, 2026-12-24 (0.4.0 plan 2, Task 4, #123)

- **Checked on 2.1.330** (the owner, on the server, as the build user): `claude --help` shows
  `--effort <level>   Effort level for the current session (low, medium, high, xhigh, max)`.
  factoryctl passes one of those five as `--effort <level>` to every session.
- **The flag is the only source of the level that factoryctl sets:** a build's managed settings
  are factoryctl's own and never hold `effortLevel`, and the settings template may hold only
  `model`. Whether a user or managed `effortLevel`, a `CLAUDE_CODE_EFFORT_LEVEL` variable in the
  session's environment, or a skill's or subagent's own `effort` would outrank the flag is **to
  verify**.

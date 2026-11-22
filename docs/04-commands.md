# 04 Commands

One binary, `factoryctl`, with subcommands. Every subcommand that acts on a build takes the build's
name (the config file's name without `.toml`).

**Decided:** `run`, `stop session|area|clear|status` (no default mode), `watch`, `list`, `guard`,
`init`, `doctor`, `setup` (instructions only). **Decided (2026-11-21 review):** the driver runs as its
own user, apart from the sessions ([06](06-safety.md#1-two-users-the-driver-and-the-sessions)).
**Proposed:** `status`, `version`, and the details below.

| Command | Run as | Changes anything? |
|---|---|---|
| `factoryctl run <build> [--from <area>]` | driver user | yes: sessions, merges, labels |
| `factoryctl stop session <build>` | driver user | the stop file only |
| `factoryctl stop area <build>` | driver user | the stop file only |
| `factoryctl stop clear <build>` | driver user | the stop file only |
| `factoryctl stop status <build>` | driver user | no |
| `factoryctl watch <build> [<area>] [--raw]` | driver user | no |
| `factoryctl list` | anyone | no |
| `factoryctl status <build>` (proposed) | anyone with `gh` | no |
| `factoryctl session` | systemd, as the build user, for each connection to the session socket (the driver connects) | a session's work |
| `factoryctl guard` | Claude Code, as the build user | no (allows or refuses) |
| `factoryctl init <build>` | admin user (`sudo`) | writes the config files |
| `factoryctl doctor <build>` | driver user | no |
| `factoryctl setup [<build>]` | anyone | no (prints) |
| `factoryctl version` | anyone | no |

## `factoryctl run <build> [--from <area>] [--more-sessions <n>]`

The driver. Replaces `run-areas.sh` and `build-run`. Full form: `factoryctl run <build> [--from
<area>] [--more-sessions <n>] [--accept-config-changes]`. `--more-sessions <n>` gives the first area run
`n` sessions beyond `max_sessions`, after an exit 4 (**Decided**, question 20); the log and a
notification record it.

**Before the loop** (exit 5 if any fails, naming what to fix):
1. the config loads and validates; it is root-owned and writable by neither the driver user nor the
   build user (**new, B6**); `run` is running as the configured driver user;
2. no other driver holds the build's lock (**new, B5**);
3. no `ANTHROPIC_API_KEY` in the environment sessions will get (**new, B6**: it would move billing to
   the API);
4. the build's checkout exists and the driver can read it; the runbook exists in it;
5. the session socket answers, and the build user's side of `doctor` passes through it (`claude`
   on its `PATH`, logged in; `gh` can read the repository with the session token); the driver's
   `gh` can read it with the driver token;
6. no pending stop (unlike M39, where a stale stop file stopped a fresh run at once; `run` refuses
   and says `factoryctl stop clear <build>`);
7. create the integration branch from `main` if it does not exist (through the API, with the
   driver's token: the driver user has no deploy key);
8. no process of the build user is running ([06](06-safety.md#1-two-users-the-driver-and-the-sessions));
9. both `main` and the integration branch have rulesets with `pull_request`,
   `required_status_checks`, `non_fast_forward` and `deletion`, and a tag ruleset blocks tag
   creation (**`deletion` and tags new, A6**; read through `repos/<repo>/rules/branches/<b>` and the
   repository's rulesets);
10. the repository uses SHA-1 object names (`GET /repos/{owner}/{repo}/hash-algorithm`); the tamper
    check of the checkout passes ([06](06-safety.md#6-the-tamper-check-before-every-session)); the
    build user's configuration is checked by the session service's root step before each session;
11. the labels exist (created if missing).

Every check that decides anything is made by the driver (reading the build user's repository files
and asking GitHub) or by the session service's root step (the build user's configuration); only
`doctor`'s setup advice comes from the build user's side
([06](06-safety.md#1-two-users-the-driver-and-the-sessions)).

`--accept-config-changes` (**Proposed**) accepts a change to the build user's configuration (a
plugin update, a new skill): the root step prints the changed paths and records them as the new
baseline. Without it, a changed configuration stops the build before the session
([06](06-safety.md#6-the-tamper-check-before-every-session)).

**The loop:** for each area from `--from` (default: the first) to the last, as in
[03](03-build-model.md#one-area-start-to-finish).

**Sessions:** before each one, the driver checks again that no process of the build user is running,
and runs the tamper check. Then it connects to the session socket and asks for a session of this
build and area. Systemd starts `factoryctl session` as the build user, in its own service instance
([below](#factoryctl-session)), which fetches and fast-forwards the checkout's `main` if it is on
`main` and clean (housekeeping, not a check), and then runs:
```
cd <checkout> && claude -p "<prompt>" --dangerously-skip-permissions \
  --setting-sources user \
  --output-format stream-json --verbose
```
The guard's hook comes from the managed settings, which every session reads
([06](06-safety.md#5-the-sessions-read-only-trusted-settings)); M39's `--settings <file>` is no longer
needed. When a session fails, the driver reads the end of its stream-json output to tell a usage
limit from another failure: `claude -p`'s exit code for a usage limit is not documented
(*confirmed*), but the final `result` message and the `system/api_retry` events say why. A usage
limit waits `wait_minutes`; anything else is logged with the reason. Standard output and error come
back over the socket, and the driver writes them to
`<logs>/area-<area>-<UTC timestamp>.jsonl`, in the driver user's state. When the session ends, its
service instance ends, and systemd stops anything it left running. The prompt is fixed by factoryctl, with the build's name, the area, the runbook
path and the owner's account filled in; it says to follow only the owner's comments
([06](06-safety.md#9-comments-from-strangers)).

**Output:** one line per event, UTC timestamps: session started (with its log file), gate result,
merged (with the merge SHA), stop, block. Lines that matter also go to the notifier.

**Exit codes** (as M39):

| Code | Meaning |
|---|---|
| 0 | every area is built, or the build stopped on the stop file |
| 3 | needs the owner: a block (`needs-decision`), a pull request the gate refused (protected paths, `needs-decision` on the PR, a file list cut short), a `built` label without a merged PR, or the tamper check failed mid-run |
| 4 | an area is still unfinished after `max_sessions` sessions, counted across runs |
| 5 | the setup is wrong (any check before the loop) |

**Not needed in Rust:** the M39 driver copied itself to a private file before running, because
bash reads a script as it runs. A compiled binary is loaded once, and an installed one is
root-owned ([06](06-safety.md)).

**Surviving a reboot (Decided, B3):** a reboot must not end a build silently. **Proposed:** the driver
runs as a systemd user service of the driver user, under lingering, which restarts it after a
reboot (`factoryctl run` already resumes from what was pushed); and a heartbeat notification when
the driver has said nothing for longer than expected. See open question 12.

## `factoryctl stop <mode> <build>`

Asks a running driver to stop, at a point the mode names. Replaces `build-stop`. **Decided**
(2026-11-20), replacing an earlier `--clear` / `--after-area` flag design.

| Mode | The driver stops | Use it for |
|---|---|---|
| `session` | when the running session ends: before the next session or gate pass | a quick, safe stop: saving usage, a reboot or maintenance coming, a problem spotted |
| `area` | once the current area is merged (or blocks), before the next area starts | a planned pause at an area boundary: reviewing an area, merging into the integration branch, adjusting the runbook |
| `clear` | (withdraws a pending stop) | resuming, or changing your mind |
| `status` | (changes nothing) | is a stop pending, of which kind, and what is running now |

**There is no default mode.** `factoryctl stop <build>` on its own prints the modes and does nothing,
so nobody stops a build at a point they did not mean. Each mode prints exactly when it will take
effect.

**Why sub-subcommands, not flags:** they read as a sentence ("stop at the end of the session",
"stop at the end of the area"); `clear` and `status` fit the same shape; completion lists the
modes. Rust's `clap` supports nested subcommands directly. For these nested commands the build name
comes last.

**Why not `now`:** the quickest stop still waits for the running session to end, which can take
hours. A mode called `now` would read as "kill it", and be the next surprise. Each mode is named
after the point where the build stops.

**How it works (proposed):** the stop file holds the mode; it is the driver user's, so a session
cannot write or remove it. The driver checks it at the top of each area's loop. A `session` stop
takes effect there. An `area` stop takes effect only before a new area starts, so the current area
keeps getting sessions until its gate merges it. A block, the session limit or a refused PR still
stop the driver whatever the mode. `run` exits 0 on either stop. The area may be left unfinished
after a `session` stop; `run` resumes it from what was pushed.

**Why both modes:** M39's driver had only the `session` behaviour, while its own header said "stop
after the current area"; its owner expected an area boundary. The two modes answer different needs:
"stop soon, safely" is operational, "pause between areas" is planning.

**Note: a possible `abort` mode, for later.** `factoryctl stop abort <build>` would interrupt the
running session at once (stop the `claude` process), and then stop the driver. Only the task in
progress is lost, since sessions push after every task. For when a session is clearly going wrong,
or a usage limit is close. Today's equivalent is Ctrl-C in the driver's terminal. Left out of the
first version; the naming leaves room for it.

## `factoryctl watch <build> [<area>] [--raw]`

Follows what the sessions say and do. Replaces `build-watch` and its `tail | jq` pipeline.

- Follows the newest session log (all areas, or one area), and switches to the next log when a new
  session starts, printing a `=== <file> ===` header.
- Starts with the last 20 entries of the current log.
- Reads `stream-json` line by line and prints, for each assistant message, its text and one line
  per tool call (`→ <tool>: <command | file path | description>`).
- Skips any line that is not JSON (error output is captured in the same file).
- `--raw` prints the lines unparsed.
- Read-only: stopping it (Ctrl-C) never affects the build.

## `factoryctl list`

Lists the configured builds (one per config file), with each one's repository and, **proposed**,
whether a driver for it is running and whether a stop is pending, and of which kind.

## `factoryctl status <build>` (proposed)

One table of the build's areas read from GitHub: built (with its PR and merge), in progress (its
branch's last commit, how far it is behind the integration branch, its PR and checks), blocked
(`needs-decision`), not started; and how far the integration branch is behind `main`. What the
owner otherwise checks by hand each morning.

## `factoryctl session`

**Decided (question 17):** how the driver user starts work as the build user, with no sudo rule. Not
for people, and not run from a shell: systemd starts it as the build user for each connection to
the build's session socket, with the connection as its standard input and output
([06](06-safety.md#1-two-users-the-driver-and-the-sessions), [07](07-build-server.md#the-session-service)).

- It reads one request line from the socket and refuses anything but these two:
  - `session <build> <area>`: fetch and fast-forward the checkout's `main` if it is on `main` and
    clean; then start `claude -p` in the checkout with the fixed flags, the fixed prompt and
    `claude_args`. Its output streams back over the socket; the last line is its exit code.
  - `doctor <build>`: the build user's side of `doctor`, as setup advice only (`claude auth status`,
    `gh` with the session token, signing without a prompt, `ssh -T` through each deploy key,
    `[doctor] checks`). Nothing the driver merges or starts depends on it.
- The build and area must be in the root-owned config, the build must be the service's own
  (`FACTORYCTL_BUILD`), and the service's user must be that build's `build_user`; otherwise it
  refuses.
- **`factoryctl session --fingerprint`** is the service's root step (`ExecStartPre=+`, **Decided**,
  question 22), run before each connection's `factoryctl session`: it reads the build user's Claude
  Code and git configuration as root, compares it with the baseline in `/var/lib/factoryctl/<build>/`,
  and refuses (exits non-zero, so the session does not start) on a change, naming the paths; with the
  driver's `--accept-config-changes` request it records the new baseline instead
  ([06](06-safety.md#6-the-tamper-check-before-every-session)).
- When the connection closes or the session ends, the service instance ends, and systemd stops every
  process in it (the docs *confirm* the mechanism; *to test* on the server). If the driver dies mid-session, the socket closes and the session
  ends with it; `run` resumes from what was pushed.
- The guard refuses `factoryctl session` and any connection to the socket inside a session, like
  `run` and `stop`; the socket's group refuses the build user anyway.

## `factoryctl guard`

The Claude Code `PreToolUse` hook, configured in the managed settings for every tool (matcher `*`).
Reads the hook's JSON event on standard input; exits 0 to allow, or exits 2 with a reason on standard
error (which Claude reads) and the JSON deny decision on standard output to refuse. The hook has an
explicit short `timeout` and `onFailure: "block"` (tested: any failure of the hook then blocks), and
the guard keeps its own deadline inside the timeout
([06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)): a timed-out hook does not
block, so the guard must never be the one that times out. It finds the build from the event's working directory, and
applies every build's protected paths when it cannot tell
([06](06-safety.md#5-the-sessions-read-only-trusted-settings)). Its rules are in
[06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook). Must be fast and must never fail
open: every error, and a panic, exits 2.

## `factoryctl init <build>`

**Decided:** a guided wizard that writes the config, so a build doesn't start from a blank file.

**Proposed behaviour:**
- Run with `sudo`: it writes `/etc/factoryctl/builds/<build>.toml`, the guard's hook into
  `/etc/claude-code/managed-settings.json` if it is not there yet, and the build's session socket
  and service from the templates in `/usr/share/factoryctl/`
  ([07](07-build-server.md#the-session-service)), all root-owned and read-only to the build user and
  the driver user ([06](06-safety.md)). It prints, and does not run, the commands that add the driver
  user to `factoryctl-drivers`, give it read access to the build user's checkouts, and enable the
  socket, if `doctor` finds them missing.
- Asks, one at a time: the repository; the build user and the driver user; where the checkout and
  the worktrees are; the base branch; the integration branch (default `<build>-build`); the area
  ids (a range like `00-13`, or a list); the issue-title prefix; the runbook path; the owner's
  GitHub account; the required check (offering the check names seen on the base branch's latest
  commit); the conclusions accepted for other checks; the merge method; how long to wait for
  checks; content repositories; extra protected paths; forbidden commands; session limits;
  notifications (a topic, or none on purpose); the state folder.
- Offers what it can read as suggestions (the remote of the checkout, the default branch, the CI
  workflow's job names), but every required setting is answered, not assumed
  ([05](05-configuration.md)).
- Shows the finished file and asks before writing. Never overwrites without asking.
- Ends by running `factoryctl doctor <build>` as the driver user.
- `--from <file>` writes a config from a file instead of asking (for scripting).

## `factoryctl doctor <build>`

**Decided:** checks everything the driver depends on and says exactly what is missing and how to
fix it. Read-only. Exits 0 when everything passes, 1 otherwise. One line per check, `✓` or `✗`
with the fix, or `!` for a warning. Fatal: anything `run` would refuse; warnings: server hardening
and expiry dates (open question 14).

**Proposed checks** (`check-server.sh` in `reference/vps-setup/` is the starting point; new ones from
the 2026-11-21 review are marked):

| Area | Check |
|---|---|
| config | loads and validates; root-owned and writable by neither user |
| users | the build user and the driver user exist, differ, and neither has sudo; the driver user is in `factoryctl-drivers` and the build user is not; **the build user is not in any group of the driver user's**, its own group included (it could read the driver's state and token through it); the build user does not linger |
| session service | the build's socket and service are installed, root-owned; the socket is mode `0660`, group `factoryctl-drivers`; the service runs as the configured build user, with `KillMode=control-group`, the `PATH` that finds `claude`, and the root fingerprint step; a test request answers |
| access | the driver can read the build user's checkout and worktrees (the ACL; files git writes are group-readable) |
| tools | `git`, `gh`, `claude` on `PATH`; `claude` at least the version factoryctl was tested with; **Claude Code's auto-update is off**: `DISABLE_AUTOUPDATER=1` in the managed settings' `env` (B7; *confirmed*: it stops plugin auto-update too) |
| Claude | logged in with a subscription (`claude auth status`); no `ANTHROPIC_API_KEY` in the environment (it would move billing to the API); the login's expiry (warning) |
| Claude settings | the managed settings file exists, is root-owned, readable by the build user and valid JSON (an unreadable file is skipped, an invalid one stops Claude Code); its hook runs `/usr/bin/factoryctl guard` for every tool with a short `timeout`; it sets `allowManagedHooksOnly`, force-enables the runbook's plugins, turns auto memory off and sets `syncClaudeAiPlugins: false`; the build user's configuration matches the root step's baseline (warning) |
| GitHub | each token logged in and can read the repository; the session token can write issues and pull requests; the session token **cannot read** interaction limits or secrets (a sign it has no Administration or Secrets permission); the driver token can read rulesets, interaction limits, secrets and environments. That neither token can **write** Administration, Workflows, Secrets or Actions, and that the session token cannot merge, cannot be read from the API (a token cannot report its own permissions, *confirmed*): `doctor` prints it as a reminder of the setup step, not a check; `gh` uses SSH for git (`git_protocol ssh`) |
| keys | `ssh -T` through each repository's host alias answers "successfully authenticated" |
| repository | the checkout exists, its remote matches, the runbook exists |
| branches | the integration branch exists, or `run` will create it |
| rulesets | `main` and the integration branch each have `pull_request`, `required_status_checks` (including the configured checks), `non_fast_forward` and `deletion`; a tag ruleset blocks tag creation |
| secrets | **no repository-level secrets** in the repository or any content repository (Secrets: read, names only); each environment with secrets limits its deployment branches to `main` (Actions: read) (A5) |
| comments | the repository's interaction limits allow only collaborators (Administration: read); warning when there are none, or when they expire within a month (A8) |
| labels | present, or `run` will create them |
| signing | a test commit in a temporary repository signs (`git log --show-signature` says Good) **without a passphrase prompt** (B9); the key's expiry (warning) |
| tamper | the checkout's protected paths equal the base branch's on GitHub (the same check `run` makes, [06](06-safety.md#6-the-tamper-check-before-every-session)) |
| state | no stale stop file (B9); no lock held by a driver that is not running |
| server (warnings) | lingering is on for the driver user, so the driver survives logout; disk space (B9); no automatic reboot; no pending reboot |
| build-specific (B9) | the commands in the build's `[doctor] checks` list, each with the fix to print (**Proposed**; M39: the Playwright browser for the version the tests resolve, pointing at the copy procedure in `vps-setup`) |

## `factoryctl setup [<build>]`

**Decided:** prints the one-time setup steps and never performs them. With a build name, fills in
that build's values. The steps are those of [07](07-build-server.md): accounts, SSH, deploy keys
and clone, the two `gh` tokens, GPG signing, Claude login, managed settings, rulesets, secrets in
environments, interaction limits, labels, notifications. Each step ends with the `factoryctl
doctor` check that confirms it.

## `factoryctl version`

The version, the commit it was built from, and the Claude Code version it was tested with.

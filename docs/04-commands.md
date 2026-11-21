# 04 Commands

One binary, `factoryctl`, with subcommands. Every subcommand that acts on a build takes the build's
name (the config file's name without `.toml`).

**Decided:** `run`, `stop`, `watch`, `list`, `guard`, `init`, `doctor`, `setup` (instructions only).
**Proposed:** `status`, `version`, and the details below.

| Command | Run as | Changes anything? |
|---|---|---|
| `factoryctl run <build> [--from <area>]` | build user | yes: sessions, merges, labels |
| `factoryctl stop session <build>` | build user | the stop file only |
| `factoryctl stop area <build>` | build user | the stop file only |
| `factoryctl stop clear <build>` | build user | the stop file only |
| `factoryctl stop status <build>` | build user | no |
| `factoryctl watch <build> [<area>] [--raw]` | build user | no |
| `factoryctl list` | anyone | no |
| `factoryctl status <build>` (proposed) | anyone with `gh` | no |
| `factoryctl guard --build <build>` | Claude Code, as the build user | no (allows or refuses) |
| `factoryctl init <build>` | admin user (`sudo`) | writes the config files |
| `factoryctl doctor <build>` | build user | no |
| `factoryctl setup [<build>]` | anyone | no (prints) |
| `factoryctl version` | anyone | no |

## `factoryctl run <build> [--from <area>]`

The driver. Replaces `run-areas.sh` and `build-run`.

**Before the loop** (exit 5 if any fails, naming what to fix):
1. the config loads and validates; the build's checkout exists; the runbook exists in it;
2. `claude` is on `PATH`; `gh` can read the repository;
3. no pending stop (unlike M39, where a stale stop file stopped a fresh run at once; `run` refuses
   and says `factoryctl stop clear <build>`);
4. fetch; fast-forward the checkout's `main` if it is on `main` and clean;
5. create the integration branch from `origin/main` if it does not exist;
6. both `main` and the integration branch have rulesets with `pull_request`,
   `required_status_checks` and `non_fast_forward` (read through `repos/<repo>/rules/branches/<b>`);
7. the tamper check passes ([06](06-safety.md));
8. the labels exist (created if missing).

**The loop:** for each area from `--from` (default: the first) to the last, as in
[03](03-build-model.md#one-area-start-to-finish).

**Sessions:**
```
cd <checkout> && claude -p "<prompt>" --dangerously-skip-permissions \
  --setting-sources user --settings <the build's Claude settings file> \
  --output-format stream-json --verbose
```
with standard output and error written to `<logs>/area-<area>-<UTC timestamp>.jsonl`. The prompt
is fixed by factoryctl, with the build's name, the area and the runbook path filled in.

**Output:** one line per event, UTC timestamps: session started (with its log file), gate result,
merged (with the merge SHA), stop, block. Lines that matter also go to the notifier.

**Exit codes** (as M39):

| Code | Meaning |
|---|---|
| 0 | every area is built, or the build stopped on the stop file |
| 3 | needs the owner: a block (`needs-decision`), a pull request the gate refused (protected paths, `needs-decision` on the PR), or the tamper check failed mid-run |
| 4 | an area is still unfinished after `max_sessions` sessions |
| 5 | the setup is wrong (any check before the loop) |

**Not needed in Rust:** the M39 driver copied itself to a private file before running, because
bash reads a script as it runs. A compiled binary is loaded once, and an installed one is
root-owned ([06](06-safety.md)).

## `factoryctl stop <mode> <build>`

Asks a running driver to stop, at a point the mode names. Replaces `build-stop`. **Proposed**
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

**How it works (proposed):** the stop file holds the mode. The driver checks it at the top of each
area's loop. A `session` stop takes effect there. An `area` stop takes effect only before a new area
starts, so the current area keeps getting sessions until its gate merges it. A block, the session
limit or a refused PR still stop the driver whatever the mode. `run` exits 0 on either stop. The
area may be left unfinished after a `session` stop; `run` resumes it from what was pushed.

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
branch's last commit, its PR and checks), blocked (`needs-decision`), not started. What the owner
otherwise checks by hand each morning.

## `factoryctl guard --build <build>`

The Claude Code `PreToolUse` hook. Reads the hook's JSON event on standard input; exits 0 to allow,
or exits 2 with a reason on standard error (which Claude reads) to refuse. Its rules are in
[06](06-safety.md); the protected paths come from the build's config. Must be fast and must never
fail open: if it cannot load the config or parse the event, it refuses.

## `factoryctl init <build>`

**Decided:** a guided wizard that writes the config, so a build doesn't start from a blank file.

**Proposed behaviour:**
- Run with `sudo`: it writes `/etc/factoryctl/builds/<build>.toml` and
  `/etc/factoryctl/builds/<build>.claude-settings.json`, both root-owned and read-only to the build
  user ([06](06-safety.md)).
- Asks, one at a time, with defaults: the repository; where it is checked out; the build user; the
  base branch; the integration branch (default `<build>-build`); the area ids (a range like
  `00-13`, or a list); the issue-title prefix; the runbook path; the required check (offering the
  check names seen on the base branch's latest commit); content repositories; extra protected
  paths; session limits; notifications.
- Fills defaults from what it can read: the remote of the checkout, the default branch, the CI
  workflow's job names.
- Shows the finished file and asks before writing. Never overwrites without asking.
- Ends by running `factoryctl doctor <build>`.
- `--from <file>` writes a config from a file instead of asking (for scripting).

## `factoryctl doctor <build>`

**Decided:** checks everything the driver depends on and says exactly what is missing and how to
fix it. Read-only. Exits 0 when everything passes, 1 otherwise. One line per check, `✓` or `✗`
with the fix.

**Proposed checks:**

| Area | Check |
|---|---|
| config | loads and validates; root-owned and not writable by the build user |
| tools | `git`, `gh`, `claude` on `PATH`; `claude` at least the version factoryctl was tested with |
| Claude | logged in with a subscription (`claude auth status`); no `ANTHROPIC_API_KEY` in the environment (it would move billing to the API) |
| Claude settings | the build's settings file exists, is root-owned, and its hook runs `factoryctl guard --build <build>` |
| GitHub | `gh` logged in; can read the repository; the token can write issues, pull requests and contents |
| keys | `ssh -T` through each repository's host alias answers "successfully authenticated" |
| repository | the checkout exists, its remote matches, the runbook exists |
| branches | the integration branch exists, or `run` will create it |
| rulesets | `main` and the integration branch each have `pull_request`, `required_status_checks` (including the configured check) and `non_fast_forward` |
| labels | present, or `run` will create them |
| signing | a test commit in a temporary repository signs (`git log --show-signature` says Good) |
| tamper | the checkout's protected paths equal `origin/main` |
| server (warnings) | the build user has no sudo; lingering is on, so sessions survive logout |

## `factoryctl setup [<build>]`

**Decided:** prints the one-time setup steps and never performs them. With a build name, fills in
that build's values. The steps are those of [07](07-build-server.md): accounts, SSH, deploy keys
and clone, the `gh` token, GPG signing, Claude login, rulesets, labels, notifications. Each step
ends with the `factoryctl doctor` check that confirms it.

## `factoryctl version`

The version, the commit it was built from, and the Claude Code version it was tested with.

# What running M39 taught

The first unattended build (Milestone 39 of Consultologist-Blazor, specVersion 31, areas 00–13) ran
from 2026-11-20 on the VPS described in `vps-setup`. Times are UTC. These are the facts the design
should answer; most are already in [`TODO/`](../TODO/2026-11-20-build-weak-spots.md) or the design.

## Timeline (first two days)

| Area | Merged | PR | Sessions | Notes |
|---|---|---|---|---|
| 00 contracts | 2026-11-20 07:30 | #1511 | 2 | content repos changed directly on their `m39-build` |
| 01 byte-equivalence fixtures | 10:31 | #1512 | 1 | found two real engine bugs at 30 (fixed by the owner: #1514, #1516) |
| 02 parser | 13:02 | #1513 | 1 | |
| 03 types | 18:57 | #1520 | 2 | the first run was stopped mid-area (see "Stopping") |
| 04 JSON Logic | 23:47 | #1521 | ? | |
| 05 resolver and lock | 2026-11-21 04:56 | #1525 | ? | missed two rulings posted after it started |
| 06 engine loading | 13:33 | #1526 | ? | 87 commits; raised a safety gap (unbounded nested loops) |
| 07 prompts and macros | in progress | | 2 or more | its plan missed four rulings posted after it started |

Sessions are known from the driver's output for areas 00–03 and 07 only ("?": not seen). An area
took about 2 to 5 hours, and 30 to 90 commits. No usage-limit wait was seen in the output that was read.

## Stopping

- The stop file is checked **before every session**, not between areas. A stop on 2026-11-20 at 15:54
  ended area 03's session at 16:04 with no PR; the area resumed cleanly from pushed work.
- The owner expected "after the current area". The design now has both: `factoryctl stop session`
  and `factoryctl stop area`, with no default mode ([04](../docs/04-commands.md#factoryctl-stop-mode-build)).
- A fresh run with a stale stop file stops at once; the bash `build-run` refuses instead, and so
  should `factoryctl run`.

## Restarting

- The session counter is per run: after a restart an area gets up to 8 more sessions. Decide per run
  or per area.
- An area branch made before the integration branch moved keeps its old starting point; harmless
  unless there is a conflict (the gate then fails and the next session resolves it). New areas branch
  from the current integration branch (the runbook's step 3 fetches first).
- A reboot ends the driver; herdr and lingering come back by themselves, the driver does not.

## Rulings and timing

The owner reviews each built area's "Decisions made during build", sorts them into **"later areas
depend on this"** (decide now) and **"local"** (review at the end), and posts rulings as comments on
the issues of the areas that need them. That worked well, but:

- **A session reads its issue's comments only when it starts.** Rulings posted after a session began
  reached the next session: two #1502 rulings were not applied by area 05 (its session had started),
  and area 07's plan (written at 14:14) lacked four rulings posted at 14:30.
- The driver merges as soon as the gate holds, without a human, so a missed ruling lands as
  follow-up work rather than being caught before the merge.

Ideas for `factoryctl` (not yet in the design): a command that lists a built area's decisions for
review; a way to make a pending ruling reach a running area (for example a "rulings since start"
check before the PR, or a gate rule that holds the merge while the area issue has a newer owner
comment than the session's start).

## Verification on the server

- Sessions run the browser (Playwright) suite in the runbook's step 6 through the same script as CI
  (`reference/m39/run-e2e.sh`). Its test server logs thousands of lines; quiet by default keeps them
  out of the session's context.
- Playwright's browser download is refused from the server's region; the browsers are copied from the
  laptop (`vps-setup`). `doctor` should check the browser is present.
- A one-line `pkill -f serve.py` killed the very shell running it (its command line held the text);
  stop servers by process id.

## Merging `main` into the integration branch

`main` gained fixes and tooling during the build (#1514, #1516, #1518, #1519). Each time, the owner
merged `main` into `m39-build` with a PR (#1517, #1528), since a session cannot (protected paths).

## Notifications

None were set up for the M39 run (by choice); stops and blocks were seen by checking the driver's pane
every few hours. The design makes ntfy part of `init` and `doctor`.

## The guard, as sessions met it

Recorded by the area sessions as "traps" (PRs #1529, #1531). Both are the guard working as designed;
what they show is how a session experiences a refusal, which `factoryctl guard` should make clear in
its stderr message.

- **A shell redirect together with a protected path is refused.** A `Bash` command holding `>` and a
  protected path anywhere in its text (for example writing test output to a file whose name mentions
  `.github/`) is refused, even when the write goes elsewhere. The guard matches the command text, not
  the target. Sessions learned to write output to neutral paths.
- **Paths under the build user's own `~/.claude/` are refused**, because `.claude/` is protected
  anywhere. A session that tries to read or write its own Claude Code files there (settings, plans,
  memory) is stopped. Intended, but the refusal should say why, so the session does not retry.
- **A force-push is refused** (as is any push to the base branch). The real lesson: when a plan wants a
  rewritten history (for example a commit trailer added after the fact), the plan must name the exact
  trailer up front, because the fix-up cannot be pushed.

Also learned: a change to a protected path on `main` (for example a new trap in `AGENTS.md`) stops the
build at its next session, because the tamper check compares the checkout's protected paths with
`origin/main`. Changes to them wait until the build is done, or go through a planned stop.

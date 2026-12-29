# 09 Moving M39 over

## Where M39 stands

The M39 build of Consultologist-Blazor runs on the bash tooling in that repository:
`scripts/m39-build/run-areas.sh` (the driver), `guard-protected-paths.sh` (the hook) and
`vps-claude-settings.json`, plus the `build-*` helpers in the build user's `.bashrc` with
`~/.config/factory-builds/m39.conf`. The driver and hook are protected paths there: the driver
refuses to run if they differ from `main`, and Claude's settings point the hook at the script in the
checkout.

## The options

| Option | How | Trade-off |
|---|---|---|
| **Finish M39 on bash** (**Decided**) | factoryctl starts with the next build | nothing changes under a running build; factoryctl is proved on a fresh build first |
| Switch at a planned stop | `factoryctl stop area m39` (or `build-stop` right after an `Area NN built` line); install factoryctl; write `m39.toml`; a PR to the app's `main` that removes `scripts/m39-build/` and updates the runbook's mention of it; `factoryctl run m39 --from <next area>` | M39 benefits sooner; the switch happens mid-build, under a protected-path change |

Either way, the areas already built are found by their labels, so a switch resumes cleanly.

## Parity checklist

Every behaviour of the M39 tooling that factoryctl must keep (or deliberately change):

**Start-up**
- [ ] refuses to start (exit 5) without the runbook, `claude`, or `gh` access to the repository
- [ ] fetches and fast-forwards the configured `base_branch` (`main` in M39) when the checkout is on
      it and clean (since 0.3.0 not at `run`'s start, where a checkout only behind passes, but before each session's tamper check, through the session socket)
- [ ] creates the integration branch from `origin/main` if missing
- [ ] requires `pull_request`, `required_status_checks` and `non_fast_forward` rules on `main` and
      the integration branch
- [ ] runs the tamper check, including ignored and untracked files, before starting
- [ ] creates the four labels if missing (M39 colours: area `1d76db`, parent `0e8a16`, built
      `5319e7`, needs-decision `d93f0b`)

**The loop**
- [ ] checks the stop file before each session and gate pass (not only between areas); exit 0 with a notification
- [ ] runs the tamper check before each session; exit 3 if it fails
- [ ] finds the area issue by label and title prefix; skips an area labelled built
- [ ] exits 3 on an area issue labelled `needs-decision`
- [ ] runs the gate whenever the area issue exists
- [ ] on a merge: labels the issue built, comments "Built: …", notifies, fetches
- [ ] counts sessions; exits 4 after `max_sessions`, naming the last gate reason
- [ ] waits `wait_minutes` after a failed session (from 0.2.0, Task 11, only after one that named
  no limit, outage or sign-in failure: see the differences below)
- [ ] `--from` an unknown area: exit 5
- [ ] at the end: notifies that every area is built and the owner may merge

**The gate:** every rule in [06](06-safety.md#3-the-gate-factoryctl), with the same outcomes
(merged / another session / the owner is needed).

**The session:** the same `claude -p` flags, except `--settings` (the hook now comes from the managed
settings) and, since 0.4.0, with `--effort <level>` added; the same prompt, with the build's values and the rule on comments; the log file named
`area-<area>-<UTC>.jsonl`.

**The guard:** every rule in [06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook), and
the M39 test samples pass.

**The helpers**
- [ ] `run` refuses while the stop file exists (new: M39's driver stopped silently instead)
- [ ] `stop session` (M39's only behaviour) / `stop clear`; new: `stop area`, `stop status`, and
      since 0.4.0 `--after <area>`
- [ ] `watch` follows the newest log, switches logs, skips non-JSON lines, filters by area
- [ ] `list`

**Deliberate changes**
- The driver's self-copy is dropped (a root-owned binary does not change mid-run).
- `scripts/m39-build/` no longer needs to be a protected path; factoryctl's config is root-owned
  instead.
- The protected-path list is one list in the config, used by the guard, the gate and the tamper
  check alike (M39 kept three copies by hand).
- `wait_minutes` has no default; it is required (M39's script defaulted to 30; 60 was used).

**Deliberate changes from the 2026-11-21 review** ([10](10-open-questions.md#decided-in-the-2026-11-21-design-review)):
- The driver and the sessions run as two users with two tokens; only the driver's can merge. The
  stop file, logs and state are the driver user's (M39: one user for all).
- Sessions start through a socket-activated systemd service, which stops anything a session leaves
  running; the build user no longer lingers (M39: the driver ran `claude` directly).
- The tamper check runs as the driver and compares with GitHub's copy through the API (M39: `git
  diff` and `git status` against the checkout's own `origin/main`, which a session could move).
- The guard's hook is in Claude Code's managed settings and matches every tool (M39: a settings
  file passed with `--settings`, matching five tools). Unknown tools and MCP write tools are refused.
- The guard exits 2 on every failure, including a crash.
- The guard also refuses branch deletion, `--mirror`, pushes to the integration branch and
  `factoryctl run`/`stop`/`session`.
- `run` also requires the `deletion` rule and a tag ruleset, refuses `ANTHROPIC_API_KEY` and a
  config either user can write, and holds a lock.
- The tamper check also covers the area's worktree (against the integration branch; built in 0.3.0,
  #92) and the build user's `~/.claude/` (the root step). A worktree only behind the integration
  branch, after the owner merged into it during the area, passes; a session's merge of the
  integration branch into its worktree that is not pushed stops the run once the owner changes a
  protected file on the integration branch again
  ([03](03-build-model.md#if-an-area-is-in-progress), [06](06-safety.md#6-the-tamper-check-before-every-session)).
- **The fetch and fast-forward come before the tamper check (0.3.0, #72):** M39's driver and
  0.2.x's session service fast-forwarded the checkout after the check, at the start of the session,
  so a protected change on the base branch stopped the next session until the checkout was
  fast-forwarded by hand. The driver now sends an update through the session socket first, and a
  checkout only behind the base branch is not tampering
  ([03](03-build-model.md#a-protected-change-on-the-base-branch)).
- **factoryctl makes the area's worktree (0.4.0, #121; the owner's choices, 2026-12-24):** M39's
  runbook had each area's first session run `git worktree add <worktrees>/<area branch> -b <area
  branch> origin/<integration>` and work there, while `claude -p` started in the checkout. The update before every session now
  makes or refreshes `<worktrees>/<area branch>` (from the area's branch on GitHub when it is there,
  else from the integration branch, with no upstream), the session starts in it, and never in the
  checkout; an update that cannot make it stops the run (`worktree`). The runbook has no such step
  ([08](08-distribution.md#upgrading-from-030-to-040)).
- **Stops at a named area (0.4.0, #114):** `stop session|area --after <area>` (M39: a stop acted
  only at the running area).
- **The effort level is a setting (0.4.0, #123):** every session gets `--effort <level>` from
  `[sessions] effort` (M39's driver passed none).
- **With approved plans or the owner's issues (0.3.0, #62, #63, #64)**, the session gets the owner's
  plan and leaves a receipt for it after every session, and an area starts only on the owner's issue
  (M39: the first session filed every issue and each area's session wrote its plan, which stays the
  behaviour with `"session"`).
- The gate: required checks must be `success` (M39 accepted `skipped` and `neutral`); an owner
  comment not yet read by a session that finished (and left a receipt, 0.2.0) holds the merge, by
  exact comment, never by time; a change to the owner's comments by anyone else stops the build; a
  `built` label needs a merged PR behind it.
- **What a pull request changes is read from GitHub's trees (0.5.0, #83), on purpose unlike M39**,
  which read GitHub's list of the pull request's files: that list stops at 3,000, so a larger pull
  request could not be judged. The gate compares the tree of the head with the tree of its merge
  base with the integration branch, and stops on a tree GitHub cuts short
  ([06](06-safety.md#3-the-gate-factoryctl)).
- Sessions follow only the owner's comments.
- The guard keeps its own deadline inside a short hook `timeout` (a timed-out hook does not block);
  managed `permissions.deny` rules back it up.
- `.mcp.json` is a protected path; auto memory is off; plugins and Claude Code do not update
  themselves mid-build.
- The build user's configuration is fingerprinted by a root step before each session; a change
  needs `factoryctl accept config`.
- `run` has two modes, `run background` (a systemd service of the driver user; the terminal is free)
  and `run foreground` (M39's behaviour); `log show|follow` shows the driver's events, which M39
  printed only in the driver's terminal. Every command reads as a sentence: modes are words, value
  options are long flags.
- `max_sessions` counts per area across runs (M39: per run).
- **A failed session is read from Claude Code's own events** (0.2.0, Task 11; M39 treated any
  non-zero exit as "probably a limit" and waited `wait_minutes`). A usage limit waits until 2
  minutes after the reset (M39's 2026-12-01 night: seven sessions, each ending on a limit within 5
  seconds an hour apart, used up the area); a limit, outage or sign-in failure in a session that did
  no work is not counted; an account error stops for the owner; three quick failures in a row stop
  for the owner, keeping the rest of the sessions. All the waiting is within a cap kept across runs,
  `limit_wait_hours` (exit 4, `wait_used_up`), and `grant wait` gives an area more (docs/03, point 4).
- Notifications are a required choice (M39: off unless `NTFY_TOPIC` was set).
- Settings have defaults only where they follow from the build name.

# Carried from plan 4d (2026-11-27)

What plan 4d (settling the carried items) leaves for later. Plan 5, the `.deb` and the
apt repository, is built; its note is `TODO/2026-11-28-plan-5-carried.md`. Every open line of the notes of plans 1, 2,
3a, 3b, 3c, 4a, 4b and 4c is ticked: `Done (plan 4d: Task <n>)`, `Dropped (plan 4d): <reason>`, or
`Kept: see the 4d note`, which means it is in this note. When the `factoryctl` repository is on
GitHub, each item becomes an issue there and this file is deleted.

## The owner's

- [ ] **Confirm or change the guard's refusals** beyond the table and the six readings of an edit
      path, still **Proposed** in [06, layer 4](../docs/06-safety.md) (the plan 1 note).
- [ ] **Create the two machine accounts** and their tokens (question 25), and move the signing key
      to the account that pushes (the plan 2 note).
- [ ] **Run a real `claude` with a long-lived token** (`FACTORYCTL_REAL_TOKEN=<path>
      tests/container/run.sh`, row 13 of plan 3c) (the 3c and 4b notes).
- [x] **Whether `run`, `status` and `rulings` should verify `/usr/bin/gh`** as `doctor` does
      (`probe::verified`). Done (owner, 2026-11-27): `run` checks it at startup, the `gh` row
      after `credentials` (also a row of `doctor`'s run section); `status` and `rulings`, read-only
      views, do not.
- [ ] **Review the controller's rulings S1 to S12** below, and R5's name `stop_abort`.

## Server checks at the first install (plan 5)

Placeholders only: `<driver>` is the driver user, `<uid>` its user id, `<build>` a build. Do the first
one first.

Check 2 is done (2026-11-27, `reference/debian-notes.md`). Checks 1, 3, 4 and 5 need factoryctl
installed on the server and root, so they run when plan 5's `.deb` is installed there (the owner's
decision, 2026-11-27). Plan 5 built the `.deb` and the apt repository (Tasks 2 to 6): they run at
the first install from `packages.consultologist.ai`, the last steps of
[08](../docs/08-distribution.md#the-owners-steps-to-the-first-release) (plan 5 note:
[2026-11-28-plan-5-carried.md](2026-11-28-plan-5-carried.md)).

| # | Check | How | If it fails |
|---|---|---|---|
| 1 | Real Claude Code, Node and Chromium under `PrivateDevices=yes` | start one short real session: `factoryctl run foreground <build>` on a small test build | switch the session unit to `TemporaryFileSystem=/dev/shm` (owner ruling R7's fallback) |
| 2 | apt's spellings of true | **Done 2026-11-27:** `apt-config -c <scratch file> shell R Unattended-Upgrade::Automatic-Reboot/b` for each spelling, no root needed; the row's list matches apt exactly (`reference/debian-notes.md`) | — |
| 3 | A lingering driver user gets `factoryctl-drivers` after a restart | `grep Groups /proc/$(pgrep -u <driver> -f 'systemd --user')/status` before and after `sudo systemctl restart user@<uid>.service` | change the printed advice (`init accounts`, `setup`) to say the user manager must be restarted or the account logged in again |
| 4 | The stop timeout behind `KillMode=mixed` | `systemctl show factoryctl-driver@<build> -p TimeoutStopUSec` | if too short for a merge, set `TimeoutStopSec=` in the driver unit |
| 5 | The `remote` and `automatic reboot` rows | `sudo factoryctl doctor <build>` | fix what the rows report |

## The build server, before the first real build

Each is *to verify* with the real thing; the container cannot show it (docs/10, *still to test*).

- [ ] The session sandbox under a real build (`ProtectSystem=strict`): .NET, Playwright, Claude
      Code and git; add `ReadWritePaths=` where they write (the 3b note).
- [ ] The 3b server checks: whether the server's real git config passes the allow list; whether
      `extensions.worktreeConfig` makes `git worktree add` write `config.worktree`; whether
      `claude auth status` exits 0 when logged in (with a long-lived token); the signing check
      under `PrivateTmp=`.
- [ ] `doctor`'s login checks' pass rules with real tokens: `claude auth status` with a long-lived
      token, `gh api user` with a machine-account token (the 3c note).
- [ ] The rows the container cannot show: the driver user's lingering, the checkout readable by the
      driver user, the managed settings, `/etc/gitconfig`, the GitHub rows on a real repository,
      whether stock Ubuntu 26.04 makes `/usr/bin/sudo` sudo-rs (the 4a note).
- [ ] Installing `claude` as root at `/usr/local/bin/claude`, auto-update off (the 4c note).
- [ ] Whether `claude -p` needs the trust in `.claude.json` (the 4c note).
- [ ] Whether Claude Code rejects a whole managed-settings file over one malformed hook entry (the
      4b note).
- [ ] The 4c steps run for real, on a real server and repository (the 4c note).
- [ ] **Added by plan 4d:** real Claude Code, Node and Chromium running under `PrivateDevices=yes`
      (the container has a stub `claude` and no Node: X5 skips Node; ruling S3). If one needs a
      device node, the fallback is R7's, found on the server (`reference/systemd-notes.md`).
- [x] **Added by plan 4d:** apt's true spellings for `Automatic-Reboot` values (ruling S12). Done
      (2026-11-27, on the build server: `reference/debian-notes.md`).
- [ ] **Added by plan 4d:** the `remote` and `automatic reboot` rows on a real server (server check
      5, at plan 5's install).
      Plan 5 wrote the install step (Task 4); the check itself is still to run, at the first
      install from `packages.consultologist.ai` (check 5).
- [ ] **Added by plan 4d:** `real_capture_drain_grace` is tight by nature: the test needs the
      child to end within the 0.5 s grace of the deadline. A `DRAIN_GRACE` seam would loosen it; a
      wide-margin sibling test exists (Task 11).
- [ ] **Added by plan 4d:** Ctrl-C's SIGINT also reaching `gh` children, and a merge cut mid-call
      repaired by the next `run` (docs/04, *to verify*).

## After the first real build

- [ ] The session token's "cannot read interaction limits or secrets" rows and "can write issues
      and pull requests": they need the session token, on the build user's side, and a real token
      (the 4a note, ruling R6; they would change the wrapper's fixed `doctor` checks,
      `src/service/wrapper.rs`).

## For v2 (`TODO/v2/`)

- A herdr adapter and an allow-listing proxy (`network-limits.md`, question 29).
- A GitHub App (`github-app.md`, question 26).
- A review session (`review-session.md`, question 27).

## Kept in the code, not in a note

- [x] The silence watch's periodic path has no test of its own. Done (owner, 2026-11-27):
      `silence_watch_periodic_path` in `tests/notify.rs`, through `SilenceWatch::start_every`.

- [x] `stop clear` written after the watch has cut a wait short turns a single failed gate or
      tamper read into an owner stop (`github_error`, exit 3) without the usual three tries; not
      unsafe. Decided (owner, 2026-11-27): kept as is; rare (stop abort then stop clear within about
      2 s) and gives a resumable owner stop.
- [x] `others_in_group` skips members in state Z or X. Done (plan 4d: Task 11,
      `live_pgrp_of_stat`).

## Lost

- The deferred minors of the plan 4a ledger (`.superpowers/sdd/2026-11-24-4a-doctor-and-info/`):
  the ledger was deleted with the build's workspace and the 4a note did not list them. They
  cannot be recovered without the session transcripts. Dropped (plan 4d, D9).

## Where the owner's rulings differ from the design

- R5 names the abort's end `stop_abort` (`run_ended`), where the design's D3 said `aborted`; the
  code follows R5. `session_ended`'s reason is `aborted` and `run_ended`'s for a signal is
  `interrupted`.

## The controller's rulings S1 to S12 (made during the build, for the owner to review)

- **S1:** Task 3 replaced the private copies of `DRIVERS_GROUP` that exist (the plan's list was a
  survey guess).
- **S2:** `WatchedClock` lives in `src/gate/run.rs` beside `Clock`.
- **S3:** X5 runs the stub `claude --version` and `/bin/sh` under the unit, and `node --version`
  only if the image has Node; the real tools under `PrivateDevices=yes` are *to verify*.
- **S4:** Task 1's container configs were checked by `bash -n` only; Task 2's container run
  covered both.
- **S5:** accounts are made with `useradd` and explicit flags, never `adduser`, so `init accounts`
  never removes a group membership (D11); both accounts are read again and the shared-group check
  re-run afterwards.
- **S6:** an allow file (`/etc/cron.allow`, `/etc/at.allow`) listing the build user stops
  `init accounts`, naming the file and line (never edited); `at.deny` is not created when neither
  `at` file exists.
- **S7:** `usermod -p '!*'` is kept over `-L` (no hash left; matches 4c's printed step).
- **S8:** `run`'s `credentials` row requires exactly `0600`, as the root half and D10 do.
- **S9:** the abort's log note uses the driver's prefix: `factoryctl-driver: the driver ended the
  session (abort)`.
- **S10:** the leader stays unreaped (`waitid` with `WNOWAIT`) until after the last `killpg`, so
  its pid reserves the group; emptiness is read from `/proc/<pid>/stat`, then it is reaped.
- **S11:** the `remote` row runs no git: it reads `<checkout>/.git/config` as data (no link), and
  fails on `include`, `includeIf`, `url.*.insteadOf` or `pushInsteadOf`, naming the key.
- **S12:** the `automatic reboot` row warns on any value apt reads as true (`yes`, `true`, `with`,
  `on`, `enable`, `1`, case ignored), recorded as *to verify*.

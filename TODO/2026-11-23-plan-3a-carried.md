# Carried from plan 3a (2026-11-23)

What plan 3a (the driver, the session socket's client and the commands) leaves for later plans.
Each item says where it lands. When the `factoryctl` repository is on GitHub, each item becomes an
issue there and this file is deleted. Plan 2's carried note
([2026-11-23-plan-2-carried.md](2026-11-23-plan-2-carried.md)) still holds the items it gave
plan 4. Plan 3b's items are done; what plan 3b leaves is in
[2026-11-24-plan-3b-carried.md](2026-11-24-plan-3b-carried.md).

## For the plan that writes the session service (plan 3b)

- [x] **The service always sends the first control line:** `factoryctl: ready`,
      `factoryctl: accepted <paths>` or `factoryctl: refused <reason>`, from the root step, before
      the session starts. The driver counts a reply without one as a failed session
      ([04](../docs/04-commands.md#factoryctl-session)). Done in 3b, as `accepted <nonce> <paths>`.
- [x] **The final `exit <n>` line comes from `ExecStopPost=+`**, as root, from `$EXIT_STATUS`,
      after the cgroup is killed: the session cannot then write it, and no process of the build user
      is left when the driver checks for strays before the next session (*to verify*,
      [10](../docs/10-open-questions.md)). Done in 3b, and observed in the container on 2026-11-24
      (`exit -1` after a refusal by the root step).
- [x] **No `ANTHROPIC_API_KEY` in the session service's environment**, checked by the root step or by
      `doctor`: the driver refuses it in its own environment only. Done in 3b: the root step refuses.
- [x] **The root step only reads the accept request;** the driver removes it after the session, used
      or not ([06, layer 6](../docs/06-safety.md#6-the-tamper-check-before-every-session)).
- [x] **Bind each accept request to one session:** a nonce the driver writes into the request and the
      root step echoes in `accepted`, so a leftover request can never be accepted. Kept as defence
      in depth: 3a already removes every request after each session call, whether it was there
      before the call or written during it.
- [x] **`doctor` over the socket answers within 120 s:** the driver gives up after 120 s without a
      byte. Done in 3b: each check bounded, 100 s in all.
- [x] **The instruction-file check above the checkout** (from plan 2's note): the root step refuses a
      `CLAUDE.md`, `CLAUDE.local.md` or `.claude/` in any folder above the checkout and the
      worktrees folder, up to `/`.

## For the plan that writes `doctor` (plan 4a)

- [x] **`doctor` warns about processes or logins of the build user between sessions:** the driver
      stops the build before the next session when it finds one (`stray_process`). Done (plan 4a):
      `run`'s `processes` row, a `✗` in `doctor` as in `run` (a login is a process of the user).
- [x] **`doctor` checks `hidepid`** (pid 1 readable by the driver user), **lingering** for the
      driver user, and that **`/run/user/<uid>`** exists. Done (plan 4a): `process list`,
      `lingering` (the build user's too), `runtime folder`.
- [x] **`doctor` checks the driver's state files are `0600`** and its folders `0700`: files written
      before the mode was set are not changed by the driver. Done (plan 4a): `state`.
- [x] **`info`** ([04](../docs/04-commands.md#factoryctl-info-build---json)). Done (plan 4a).

## Later

- [x] **`run_ended` on SIGTERM and SIGINT** (`interrupted`): a driver stopped by a signal writes no
      last event today; the next `run` resumes from what was pushed.
      Done (plan 4d: Task 6). `run_ended` has `interrupted`; the session is ended the same way as for `stop abort`.
- [x] **The deferred minors of the plan 3a ledger** (tests polish), still open:
      - a multi-page label list test; a `200` ref answer without `object.sha`;
      - `sessions.toml`'s written form (`[areas."07"]`) tested; a comment on `last_session_start`'s
        `None`; a doc on `is_held`'s probe; the lock folder's mode tested; an `fsync` of the parent
        folder after a rename;
      - `rfc3339`'s fallback for years above 9999; the silence watch's periodic path tested;
      - `SystemMeta` tested against a temporary file; `uid_of`'s lookup-error wording; reading the
        config through one handle (open, `fstat`, parse); one "Cannot read" message, not two, when
        `lstat` fails;
      - the `NO_COLOR` glue in the binary tested; `-V` with a subcommand; the version tests read
        `CARGO_PKG_VERSION`;
      - `status`: a non-404 compare error drops the whole in-progress area to unreadable; ", N
        behind" shown only with a last commit; a short SHA with control characters tested through
        the view;
      - `watch`: a log replaced by one of equal or larger size; an unterminated last line of the old
        log dropped at a switch; `session_logs` and `last_session_start` share their parsing;
      - `real_env`'s `var_os` tested through the process environment; the echo to a closed pipe
        tested.
      Closed in plan 4d, by the design's lists (D9). Done: the multi-page label list and the `200` ref answer without `object.sha` (Task 11); an `fsync` of the parent folder after a rename (Task 9); `uid_of`'s wording and one "Cannot read" message (Task 10); `status`'s compare error marks only the compare, and `watch` following a replaced log and keeping an unterminated last line (Task 9). Dropped (plan 4d): polish with no user-visible effect: `sessions.toml`'s written form, the comments on `last_session_start` and `is_held`, the lock folder's mode test, `rfc3339`'s fallback above year 9999, `SystemMeta` against a temporary file, reading the config through one handle (it is root-owned), the `NO_COLOR` glue, `-V` with a subcommand, the version tests, ", N behind", the control-character short SHA, `session_logs` and `last_session_start` sharing parsing, `real_env` and the closed-pipe echo. Kept: the silence watch's periodic path tested (not in the design's lists; see the 4d note).

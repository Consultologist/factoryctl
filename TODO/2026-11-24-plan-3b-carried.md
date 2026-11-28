# Carried from plan 3b (2026-11-24)

What plan 3b (the session service, its root step and its units) leaves for later plans. Each item
says where it lands. When the `factoryctl` repository is on GitHub, each item becomes an issue there
and this file is deleted. Plan 3a's note
([2026-11-23-plan-3a-carried.md](2026-11-23-plan-3a-carried.md)) and plan 2's
([2026-11-23-plan-2-carried.md](2026-11-23-plan-2-carried.md)) still hold the items they gave plan 4.
Plan 3c's items below are done; what plan 3c leaves is in
[2026-11-24-plan-3c-carried.md](2026-11-24-plan-3c-carried.md).

## For the plan that writes `init`, `doctor` and `setup` (plan 4: 4a, 4b, 4c)

- [x] (4b, done: `init units`; `daemon-reload` and `enable --now` are printed, never run, and
      `setup` (4c) prints them in its order)
      **`init` installs the build's units** from `src/units.rs` (`render_socket`,
      `render_service`) under the names in [07](../docs/07-build-server.md#the-session-service)
      (`/etc/systemd/system/factoryctl-session-<build>.socket` and
      `factoryctl-session-<build>@.service`, root `0644`): the template names in
      `packaging/systemd/` are source names only. Then `daemon-reload` and `enable --now` of the
      socket, printed by `setup` or done by `init`.
- [x] **The first baseline, `doctor`'s half** (plan 4a): `doctor` says when no baseline is
      recorded, through the doctor connection's refusal (`✗ session service: the root step
      refused: no baseline …`).
- [x] (4c) **The first baseline, `setup`'s half:** after `init`, the root step refuses every
      session until the owner runs `factoryctl accept config <build>`; `setup` prints the step.
      Done (plan 4c: step 13, The template, and its first baseline).
- [x] **`doctor`'s "the build user's configuration matches the root step's baseline" (warning)**
      ([04](../docs/04-commands.md#factoryctl-doctor-build)): the baseline is root's `0600`, so the
      driver cannot read it. Decide how `doctor` learns it (a request over the socket, answered by
      the root step, or dropped). Done (plan 4a, ruling R2): through the doctor connection, whose
      `ready` means the template and the repositories match the baseline; a change is a `✗`, the
      refusal naming it.
- [x] **`doctor`'s "session service" check** makes a test request on the server
      ([07](../docs/07-build-server.md#the-session-service)): a `doctor` request over the socket,
      which also runs the root step. Done (plan 4a): the `session service` and `build user's
      side` rows, never while an accept request is pending; run on the server still to come.
- [ ] **The session sandbox with a real build** (`ProtectSystem=strict`): .NET, Playwright, Claude
      Code and git under it; add `ReadWritePaths=` where they write
      ([10](../docs/10-open-questions.md#still-to-test)).
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).
- [ ] **The checks still to run on the build server before the first real build**
      ([10](../docs/10-open-questions.md#still-to-test)), each *to verify* with real Claude Code:
      whether `~/.claude.json` churns (no longer needed since plan 3c: a session's copy vanishes);
      whether the
      server's real git config passes the allow list (a branch whose remote is in another file is
      refused today); whether `extensions.worktreeConfig` makes `git worktree add` write
      `config.worktree` (every area would stop); whether `claude auth status` exits 0 when logged
      in (now with a long-lived token); the signing check under `PrivateTmp=`; whether the
      `~/.claude/` list covers every file Claude Code reads there (no longer needed since plan 3c:
      the whole template is fingerprinted).
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).

## For plan 3c (the persistence gap; decided 2026-11-24)

The gap: the root step fingerprints a fixed list of the build user's files, but a session runs as
the build user and can write anywhere in that home. It can plant a `git` or `claude` earlier on the
unit's `PATH` (`~/.local/bin`), shell startup files (`~/.bashrc`, `~/.profile`, `~/.bash_profile`),
`~/.ssh/config` (`ProxyCommand`, `LocalCommand`, `Match exec`), `~/.gnupg/*.conf`
(`pinentry-program`), a crontab or `at` job. Such a program could change Claude Code's
configuration after the check and put it back before the next. Found by the final review of plan
3b; written in [06](../docs/06-safety.md#the-persistence-gap-closed-except-cron-and-at) and
[10](../docs/10-open-questions.md), question 28.

**Decided:** staged, in plan 3c, design B as the target; no stopgap fingerprint entries in 3b
(nothing runs on `factoryctl` before then); not a longer list of files (the refusal-list pattern the
git checks abandoned for an allow list).

- [x] **Design B (Proposed):** a fresh home per session from a root-owned template
      (`TemporaryFileSystem=` for the home, `BindReadOnlyPaths=` for the template, `BindPaths=`
      for the islands; exact behaviour *to verify* in a container test). Writes outside the
      islands vanish. The root step fingerprints only the islands. `claude` root-owned outside the
      home; the unit's `PATH` system-only; `git`, `ssh`, `gh`, `claude` by absolute root-owned
      paths. Cron and `at` denied to the build user (a `doctor` check and a `setup` step, plan 4).
      Built in plan 3c, the template fingerprinted whole and the template copied, not mounted;
      cron and `at` carried in the 3c note.
- [x] **Fallback, design A:** a root-owned home with a named list of writable islands. Risk: Claude
      Code may need to write somewhere not listed (a new login file renamed into a root-owned
      `~/.claude/`; *to verify*). Not needed: design B's mounts worked.
- [x] **Solve first:** `ExecStartPre=+` runs outside the unit's namespacing, so the root step sees
      a different filesystem view from the session's. Answered: systemd 259 applies the home's
      mounts to `+` commands, so the root step sees the session's view
      ([06](../docs/06-safety.md#6-the-tamper-check-before-every-session)).
- [x] **Islands to decide:** `~/.claude/.credentials.json` (tokens rotate), `~/.claude.json`'s
      per-project state, the plugin caches if kept, the SSH known-hosts file, gh's login, the
      checkout and the worktrees. Decided: a long-lived token in a root-owned credentials folder;
      `~/.claude.json` from the template; known hosts in the template, a session's additions
      vanish; gh's login a token; the checkout and worktrees in `[home] binds`.
- [x] **Interactive logins** as the build user see the real home, not the session's: `doctor` must
      account for it. Carried to plan 4's `doctor` (the 3c note).
- [x] **The container test** in [10](../docs/10-open-questions.md), question 28. Run on
      2026-11-24, 109 of 109 rows; a real `claude` (row 13) still *to verify*.

## Parked minors of the final re-review (2026-11-24)

- [x] `doctor` checks that `checkout` and `worktrees` are real paths with no link (plan 4a:
      `checkout paths`).
- [x] docs/05: `checkout` and `worktrees` must be real paths with no link (every session after the
      first worktree is refused otherwise); not yet written there.
      Done (plan 4d: Task 12). docs/05's validation list says it.
- [x] Two over-long lines in docs/06 to wrap (wrapped with plan 3c's docs).
- [x] Area ids that git renames for its admin dir (`x.lock`, `a..b`): `doctor` refuses them
      (plan 4a: `area ids`, `HEAD` too).
- [x] (4b, done) The same area ids: `init` refuses them (plan 4b, ruling R5: the config's own
      validation refuses them, so `run`, `doctor`, the guard and `init` share the rule).
- [x] The orphaned doc line above `worktree_git_file` in `src/fingerprint.rs` (removed).

## Later

- [x] **The deferred minors of the plan 3b ledger** still open after the final review's fix wave
      (`.superpowers/sdd/2026-11-23-3b-session-service/progress.md`):
      - fingerprint (Task 2): no test row pins a remote-name spelling mismatch
        (`branch.main.remote = Origin` against `[remote "origin"]`; a dotted `[remote.Origin]`);
        `key ;comment` or `key #comment` with no `=` is read as a boolean, where git refuses the
        line (it fails closed through git; parity only);
      - wrapper (Task 5): the drain grace in `real_capture_drain_grace` leaves about 0.2 s of
        margin (a flake risk under load); no row drip-feeds the request to test its deadline (it
        holds by construction);
      - units (Task 6): `exit_line`'s unused `_service_result` parameter; a comment on the refusal
        rows' socket condition.
      Closed in plan 4d. Done: the remote-name spelling rows (Task 11); `exit_line`'s unused parameter (Task 11); the drain grace widened with a wide-margin sibling test (Task 11; `real_capture_drain_grace` itself stays tight by nature, see the 4d note). Dropped (plan 4d): `key ;comment` with no `=` (git refuses the line, so it fails closed), a drip-fed request's deadline (it holds by construction), the refusal rows' comment.
- [x] **A worktree whose folder name is not its admin dir's** (git names the admin dir `area-011`
      when `area-01` is taken, for example after a worktree folder was deleted without `git
      worktree prune`) is refused: its `.git` line must name `.git/worktrees/<its folder name>`.
      Housekeeping that prunes before `git worktree add` would avoid it; fails closed meanwhile.
      Done (plan 4d: Task 9). Housekeeping runs `git worktree prune` before `git worktree add`.

## Fixed in the final review's fix wave (2026-11-24)

- **A worktree's `.git` through `/proc/self/cwd`** (C1, reproduced): the line is now compared as
  text with `gitdir: <checkout>/.git/worktrees/<n>`, never resolved; the admin dir opened without
  following a link; a git dir inside the worktree no longer accepted; a new worktree's `.git`,
  admin `gitdir` (pointing back) and `commondir` compared by content. Rows in the unit tests and
  the container test.
- **The worktrees folder itself** is checked for instruction files (I1); **`AGENTS.md`** counts (I2).
- **A nonce mismatch** says the baseline was recorded and names the paths, for the owner (I5).
- `/var/lib/factoryctl` created and required `0700` (M1); one `MAX_CONTROL_LINE` (M2); the accept
  request trusted only as the driver user's (M3); the "already used" refusal no longer asks the
  owner to remove the request (M4); the baseline's temporary file named at random (M5); docs/06
  names `~/.claude/agent-memory/` (M6).
- Every Unicode Cc, Cf, Zl and Zp character escaped in a control line (U+2028, U+2029 and the bidi
  marks included: the former item on notifications is closed).
- `session_main`'s refusal names `--report-exit`; the long doc line in `main.rs` wrapped; the stale
  comment on admin `gitdir` contents; docs/04 says a first `accept config` is needed; docs/09 says
  `base_branch`.
- docs/10 gains two rows to verify: (I3) `@path` imports and local plugin sources outside the
  fingerprinted items, (I4) a build-user-written `remote-settings.json` or `policy-limits.json`.

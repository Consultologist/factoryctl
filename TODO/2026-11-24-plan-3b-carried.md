# Carried from plan 3b (2026-11-24)

What plan 3b (the session service, its root step and its units) leaves for later plans. Each item
says where it lands. When the `factoryctl` repository is on GitHub, each item becomes an issue there
and this file is deleted. Plan 3a's note
([2026-11-23-plan-3a-carried.md](2026-11-23-plan-3a-carried.md)) and plan 2's
([2026-11-23-plan-2-carried.md](2026-11-23-plan-2-carried.md)) still hold the items they gave plan 4.

## For the plan that writes `init`, `doctor` and `setup` (plan 4)

- [ ] **`init` installs the build's units** from `src/units.rs` (`render_socket`, `render_service`)
      under the names in [07](../docs/07-build-server.md#the-session-service)
      (`/etc/systemd/system/factoryctl-session-<build>.socket` and
      `factoryctl-session-<build>@.service`, root `0644`): the template names in
      `packaging/systemd/` are source names only. Then `daemon-reload` and `enable --now` of the
      socket, printed by `setup` or done by `init`.
- [ ] **The first baseline:** after `init`, the root step refuses every session until the owner
      runs `factoryctl accept config <build>`. `setup` prints the step, and `doctor` says when no
      baseline is recorded.
- [ ] **`doctor`'s "the build user's configuration matches the root step's baseline" (warning)**
      ([04](../docs/04-commands.md#factoryctl-doctor-build)): the baseline is root's `0600`, so the
      driver cannot read it. Decide how `doctor` learns it (a request over the socket, answered by
      the root step, or dropped).
- [ ] **`doctor`'s "session service" check** makes a test request on the server
      ([07](../docs/07-build-server.md#the-session-service)): a `doctor` request over the socket,
      which also runs the root step.
- [ ] **The session sandbox with a real build** (`ProtectSystem=strict`): .NET, Playwright, Claude
      Code and git under it; add `ReadWritePaths=` where they write
      ([10](../docs/10-open-questions.md#still-to-test)).
- [ ] **The checks still to run on the build server before the first real build**
      ([10](../docs/10-open-questions.md#still-to-test)), each *to verify* with real Claude Code:
      whether `~/.claude.json` churns (a `projects.<path>` per new worktree, caches refreshed at
      start; either would refuse every session until the list of keys left out grows); whether the
      server's real git config passes the allow list (a branch whose remote is in another file is
      refused today); whether `extensions.worktreeConfig` makes `git worktree add` write
      `config.worktree` (every area would stop); whether `claude auth status` exits 0 when logged
      in; the signing check under `PrivateTmp=`; whether the `~/.claude/` list covers every file
      Claude Code reads there.

## Later

- [ ] **The deferred minors of the plan 3b ledger** still open after the final review's fix wave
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
- [ ] **A worktree whose folder name is not its admin dir's** (git names the admin dir `area-011`
      when `area-01` is taken, for example after a worktree folder was deleted without `git
      worktree prune`) is refused: its `.git` line must name `.git/worktrees/<its folder name>`.
      Housekeeping that prunes before `git worktree add` would avoid it; fails closed meanwhile.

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

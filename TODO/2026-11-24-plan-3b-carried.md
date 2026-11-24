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

- [ ] **`docs/09-m39-handover.md` still says housekeeping fast-forwards `main`:** the wrapper
      fast-forwards `origin/<base_branch>` on a clean base branch
      ([04](../docs/04-commands.md#factoryctl-session)). The handover list is ticked when a build
      moves over; update its wording then.
- [ ] **Notifications and the control line:** U+2028, U+2029 and the bidi marks U+200E, U+200F and
      U+061C are not escaped in a control line (the C1 controls and the bidi overrides and isolates
      are). Decide when notifications carry the root step's reasons.
- [ ] **The deferred minors of the plan 3b ledger**, open until the final review
      (`.superpowers/sdd/2026-11-23-3b-session-service/progress.md`):
      - fingerprint: no test row pins a remote-name spelling mismatch (`branch.main.remote = Origin`
        against `[remote "origin"]`; a dotted `[remote.Origin]`); `key ;comment` or `key #comment`
        with no `=` is read as a boolean, where git refuses the line (it fails closed through git;
        parity only);
      - root step: a comment in `src/service/root_step.rs` says `collect` checks a worktree's admin
        `gitdir` contents, which it only hashes; a worktree's `.git` may name a git dir at any
        depth under `.git/worktrees/` or inside the worktree itself (nothing is hidden; the rule is
        loose);
      - wrapper: the drain grace in `real_capture_drain_grace` leaves about 0.2 s of margin (a
        flake risk under load); no row drip-feeds the request to test its deadline (it holds by
        construction);
      - units and `main.rs`: `exit_line`'s unused `_service_result` parameter; a comment on the
        refusal rows' socket condition; `session_main`'s refusal text omits `--report-exit`; a doc
        line in `main.rs` over 100 characters.

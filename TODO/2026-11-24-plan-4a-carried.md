# Carried from plan 4a (2026-11-24)

What plan 4a (`doctor` and `info`) leaves for later plans. Plan 4 is three plans (the owner,
2026-11-24): **4a** `doctor` and `info`, **4b** `init` (`config ask|file`, `units`, `credentials`,
`settings`), **4c** `setup`. Each item says
where it lands. When the `factoryctl` repository is on GitHub, each item becomes an issue there
and this file is deleted. The earlier notes ([3c](2026-11-24-plan-3c-carried.md),
[3b](2026-11-24-plan-3b-carried.md), [3a](2026-11-23-plan-3a-carried.md),
[2](2026-11-23-plan-2-carried.md), [1](2026-11-23-plan-1-carried.md)) still hold the items they
gave `init` and `setup`, each now named 4b or 4c.

## For `init` (plan 4b)

- [x] **`enabledPlugins`** (ruling R5): Done (plan 4b): the config names them (`[guard] plugins`,
      required), `init config ask` asks for them, `init settings` writes the union, and
      `doctor`'s `managed settings` row checks that the managed settings force-enable exactly
      that ([04](../docs/04-commands.md#factoryctl-doctor-build)).
- [x] **The mode of `/etc/factoryctl/credentials`** (done, plan 4b: `init credentials`), the
      parent of the builds' credentials folders:
      **Decided (the owner, 2026-11-25): `0700`.** `init` creates it root `0700`, and the root
      half's `credential files` row then requires exactly `0700` (today it also passes `0755`).
      The driver user's own `doctor` cannot see the build's folder and prints a `!` that the root
      half checks it.
- [x] **The build's credentials folder at `0710 root:factoryctl-drivers`** stays an option
      (decision 3 of plan 4a keeps it root `0700`): see its item in
      [the 3c note](2026-11-24-plan-3c-carried.md#later).
      Done (plan 4d: Task 3).

## For `setup` (plan 4c)

- [x] **The reminder that neither token may write** Administration, Workflows, Secrets or Actions,
      and that the session token cannot merge: a token cannot report its own permissions
      (*confirmed*), so it is a setup step, not a check. **Decided (the owner, 2026-11-25):** in
      `setup` only, with the step that creates the two tokens; `doctor` does not print it. Done (plan 4c: step 8, The credentials: tokens and keys).
- [x] **`gh`'s `git_protocol ssh`**, in docs/04's former GitHub row: not checked by plan 4a. Done
      (plan 4c: step 13, the template's `.config/gh/config.yml`).

## Later

- [ ] **The session token's "cannot read interaction limits or secrets" rows** (ruling R6): they
      need the session token, which only the build user's side has, so they would change the
      wrapper's fixed doctor checks (`src/service/wrapper.rs`). With them, on the build user's
      side: **the session token can write issues and pull requests** (docs/04's former GitHub
      row; not checked by plan 4a).
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md). After the first real build.
- [x] **No automatic reboot:** a `doctor` row (docs/04's former server row). Plan 4a checks only
      a pending reboot (`reboot`).
      Done (plan 4d: Task 9). A warning row, read through `apt-config dump`.
- [x] **The checkout's remote matches the build's repository:** a `doctor` row (docs/04's former
      repository row). `run`'s `checkout` row only reads the folder; no remote is compared.
      Done (plan 4d: Task 9). The `remote` row reads the checkout's git config as data and runs no git.
- [x] **`run` gets the bounded `gh`** (`BoundedGh`, 15 s a call): `doctor` uses it; `run` still uses
      the unbounded `GhCli`.
      Done (plan 4d: Task 9).
- [x] **The signing key row reads only the first `pub` or `sec` record:** a subkey's expiry and a
      revocation are not seen.
      Done (plan 4d: Task 9).
- [x] **That the build user cannot open the driver user's multiplexer sockets**
      ([06](../docs/06-safety.md#1-two-users-the-driver-and-the-sessions)): not a `doctor` row yet.
      A multiplexer running as the build user shows in `run`'s `processes` row.
      Dropped (plan 4d): there is no general way to name another user's sockets; `run`'s `processes` row shows a multiplexer running as the build user.
- [ ] **On the build server** ([10](../docs/10-open-questions.md#still-to-test)): the rows the
      container could not show (the driver user's lingering, the checkout readable by the driver
      user, the managed settings, `/etc/gitconfig`), the GitHub rows on a real repository, and
      whether stock Ubuntu 26.04 makes `/usr/bin/sudo` sudo-rs (*to verify*).
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).
- [x] **The deferred minors of the plan 4a ledger**
      (`.superpowers/sdd/2026-11-24-4a-doctor-and-info/progress.md`, the lines marked "minor
      (deferred)"), carried until the final review; those it fixes are ticked then.
      Dropped (plan 4d): the ledger was deleted with the build's workspace and this note does not list the minors, so they cannot be recovered without the session transcripts. Recorded as lost in the 4d note.

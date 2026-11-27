# Plan 4d: settling the deferred work — design

Status: **draft for the owner's approval** (2026-11-26). Decisions D1 to D8 and D10 to D12 are the owner's
(2026-11-26); D9's sorting is a proposal for the owner to approve line by line; the lines marked
*my call* are the controller's, for the owner to check.

## Intent

Every item deferred by plans 1 to 4c gets a ruling now, so nothing stays "later" or Open without
one (the owner, 2026-11-26: "settle" means decide now and build in plan 4d, **before plan 5**). The
first `.deb` then ships the finished behaviour, and what is left is only what needs the real
server, a real token, or the owner.

**Goals:** D1 to D8 built or recorded; the D9 fixes built; every carried note rewritten so that
each open line is either fixed, dropped with a reason, or kept with a reason and a place.

**Non-goals:** plan 5 (the `.deb`, the apt repository); anything that needs the real server or a
real token (listed under *Kept*); v2 ideas.

**Anti-goals:** a change that weakens the guard, the gate or the tamper check; a fail-open path
added for convenience; a new setting with a default value (CLAUDE.md: explicit over default).

## Constraints

CLAUDE.md's rules hold: the command form (sentence form, no default mode, the build last, long
flags only), `setup` and the new printing command never act, root-only commands for `/etc`, every
gate and guard rule with a table test, no `unwrap` on outside input, facts checked and *to verify*
marked, public-safe, signed commits, CI's four checks on every commit. New behaviour of the session
unit is tested in the Ubuntu 26.04 container (`tests/container/`).

## The decisions

### D1. The runbook skeleton (docs/10 question 4) — B: its own printing command

`factoryctl runbook <build>` (*my call* on the name, from the owner's choice of "a printing-only
command whose output is only the Markdown") prints a runbook skeleton to standard output and
nothing else, so `factoryctl runbook <build> > <path>` gives a file to complete. It never writes a
file. The build is required (*my call*: the names come from the build's config; `setup`'s
placeholder form serves a build not yet configured, the runbook comes after the config).

- **Filled in from the config:** the base and integration branches, the area branch pattern, the
  pull request title prefix, the four labels, the areas' ids and titles as headings, and the rule
  that only the owner's comments are followed ([06](../../06-safety.md#9-comments-from-strangers)).
- **Left for the owner:** each area's content and rules, marked with placeholders the same way
  `setup` marks them (S3: prose names values unquoted).
- **The model:** `reference/m39/BUILD-RUNBOOK.md`, reduced to the parts the gate relies on
  ([03](../../03-build-model.md#the-runbooks-contract)).
- Its output passes through the same control-character escaping as `setup`'s.
- `setup` step 16 names the command instead of listing the names. docs/10 question 4 becomes
  **Decided**.

### D2. Drop-ins in `/etc/claude-code/managed-settings.d/` — A: fail closed

- `doctor`'s `managed settings` row fails while that folder holds any entry (a file, a folder or a
  link), naming each.
- `init settings` refuses to write while it holds any entry, naming them.
- `setup` step 11 says the folder must be empty or absent.
- `run`'s preflight gets the same check, so a drop-in added after `doctor` passed is caught; a
  folder that exists but cannot be listed fails the check too (*my call*: both follow from failing
  closed).
- **First**, the merge rules are checked against Claude Code's managed-settings documentation
  (which files it reads there, in what order, and whether a drop-in can override the single
  file), and recorded in `reference/claude-code-notes.md` with the version checked. The messages
  say what a drop-in could do, in those documented terms. If the documentation says Claude Code
  does not read that folder at all, the row still fails closed (a later version may), and the
  message says so.

### D3. `factoryctl stop abort <build>` — A: build it

A new stop mode, run by the driver user like the others: the running session is stopped at once,
then the driver stops. Only the task in progress is lost; the next `run` resumes from what was
pushed.

- It writes `abort` to the stop file, like `session` and `area`. The driver watches the stop file
  **while a session runs** (today it reads it between sessions), and on `abort` it ends the
  session through its own connection to the session service: no sudo rule, no new privilege, and
  the session still cannot reach the stop file.
- The session service then stops the whole session unit (every process in its cgroup), and its
  `ExecStopPost=+` step runs as for any session end. **To verify in the container:** how the
  service learns of the abort (the driver closing the connection, or a new request on it), and
  that no process of the session survives.
- The driver writes `run_ended` with a new reason (`aborted`) and exits 0, as for the other stops.
- `stop status` shows `abort` while it is pending; `stop clear` withdraws it; with no running
  driver, it stays pending and the next `run` refuses it until `stop clear`, as `area` does.
- docs/04's "Why not `now`" paragraph is kept and extended: `abort` is named after what it does.
- **After the abort (the owner, 2026-11-26):** no gate pass runs on the aborted session's work, so
  nothing it left is merged on the way out; the next `run` gates the area as usual. The aborted
  session counts against the area's limit (it used one). The tamper check runs as after any
  session (never skipped).
- **When no session is running** (a gate wait, a usage-limit wait, between sessions): `abort` acts
  at once, as `session` would there (*my call*: there is nothing to kill, and waiting for the next
  session to start it only to kill it helps nobody).
- **SIGTERM and SIGINT** (the 3a item): an interrupted driver ends the running session through the
  same mechanism, so no session runs without a driver, then writes `run_ended` with `interrupted`
  and exits 1 (*my call*: a signal is not a stop the owner asked for through `stop`, so not 0).

### D4. `factoryctl accept claude-version <build>` — A: refuse a newer Claude Code until accepted

Today `doctor`'s `claude version` row **warns** when the installed Claude Code is newer than
`TESTED_CLAUDE_CODE` (`src/commands/version.rs`), and `run` does not check it.

- `run` (a new preflight row) and `doctor` **fail** on a Claude Code newer than both
  `TESTED_CLAUDE_CODE` and the build's accepted version.
- `sudo factoryctl accept claude-version <build>` (root only, *my call*: the record is root-owned
  so a session cannot write it) records the installed version as accepted for that build, after
  printing it and asking `[y/N]` at a terminal, as `accept config` does.
- The record: one version string in a root-owned file under `/etc/factoryctl/` (path for the
  plan), read by `run` and `doctor` like the config.
- Before asking, it prints what to check first (the guard still refuses: the managed-hook test in
  docs, then `doctor`). It does not run Claude Code itself (*my call*: a check that runs a session
  is the owner's to run, not an `accept`'s).
- An accepted version older than the installed one fails again: each newer version is accepted on
  its own.
- The file is world-readable, like the config (it holds only a version). A missing file means
  nothing is accepted (only versions up to `TESTED_CLAUDE_CODE` pass); a file that exists but
  cannot be read or parsed fails the row (*my call*: fail closed on a file that is there).
- **When it is checked (the owner, 2026-11-26):** in `run`'s preflight **and before every
  session**: a Claude Code updated during a build stops the driver for the owner, with a new
  reason in `stopped_for_owner` (docs/04's events).
- Managed `requiredMaximumVersion` stays **Proposed** in docs/07, not part of 4d.

### D5, D6. A GitHub App (question 26) and a review session (question 27) — not v1

Both become **Decided: not v1** in docs/10, each moved to its own file in `TODO/v2/`, with its text
from docs/10.

### D7. Network limits (question 29) — Decided, not v1, the risk written down

docs/10 question 29 becomes **Decided: not v1**; docs/06 gains a paragraph on the risk (within a
session, nothing limits which hosts or package sources it reaches; a planted source dies with the
session's home) and why `IPAddressAllow=` does not answer it: it takes IP addresses, prefixes and
four symbolic names (`any`, `localhost`, `link-local`, `multicast`), no host names, and has no
effect where eBPF cgroup support is missing (systemd 257's `systemd.resource-control(5)`, checked
2026-11-26). An allow-listing proxy moves to `TODO/v2/`.

### D8. `/dev/shm` and `/dev/mqueue` (question 30) — build it

The session unit gains `RemoveIPC=yes`, `PrivateIPC=yes` and a private `/dev/shm` (the exact
setting, for example `PrivateDevices=` or `TemporaryFileSystem=/dev/shm`, chosen by what the
container shows). Container rows: a file in `/dev/shm` and a POSIX message queue left by one
session are not seen by the next; Node and Claude Code (`--version`, and the fake session's work)
still run under the settings; the root step still sees the session's mounts. `doctor`'s unit check
expects the new lines. docs/10 question 30 becomes **Decided**.

### D10. The credentials folder at `0710 root:factoryctl-drivers` (the 3c and 4a notes) — build it

The owner, 2026-11-26, replacing plan 4a's decision 3 (`0700`): catching a bad credential before
a long run starts is worth more than hiding the files' times from the account that already holds
the merge token.

- `/etc/factoryctl/credentials/<build>/` and its `ssh/` become `0710 root:factoryctl-drivers`: the
  driver user can open a file by the name the config implies, never list the folder. The files
  stay `0600 root`.
- `init credentials` sets it (and changes an existing `0700` folder only after asking, as it does
  for anything it replaces).
- `run`'s preflight gains a row checking each credential the config implies: present, a regular
  file, root-owned, `0600`, never opened. The driver user's `doctor` gains the same row; the root
  half's `credential files` row checks the folders' new mode and group.
- `doctor`'s root half still checks that the build user is not in `factoryctl-drivers`.
- The cost, written in docs/06: the driver user learns each file's existence, size and times;
  a file an admin left group-readable would be readable by the driver user, which `doctor` and
  `run` now fail.
- docs/05 and docs/07 change their decided `0700`; `setup` step 8's text follows.

### D11. `sudo factoryctl init accounts <build>` — the mechanical account steps, performed

The owner, 2026-11-26: `setup` stays print-only, and the account steps that are mechanical, safe
to repeat and carry no lockout risk become an `init` command, which `setup` prints in their place.
Like the other `init` commands: root only, it reads the build's config, prints what it will change,
asks once `[y/N]` at a terminal before changing anything that exists, and ends by naming what it
did and did not change.

- **Its form (the owner, 2026-11-27: option C, with D12):** `init accounts <build>` reads the
  **installed** config. D12 makes the config installable before its accounts exist, so the order
  is: the config (`init config ask|file`), then `init accounts <build>`, then the rest. Rejected:
  A, `--driver <d> --builder <b>` flags (the names typed outside the config, and a pair of flags
  per role once v2 adds roles); B, `init accounts <build> <file>` (a second parse of an uninstalled
  config).
- **It does:**
  - creates the `factoryctl-drivers` group when it does not exist (*my call*: until plan 5's
    `.deb` creates it, nothing else does, and D10's credentials folder needs it);
  - creates each account the config's `[accounts]` declares when it does not exist, with its
    declared home (`adduser --disabled-password --home <home>`);
  - locks both accounts' passwords;
  - adds the driver user to `factoryctl-drivers`;
  - turns lingering on for the driver user and off for the build user;
  - denies cron and `at` to the build user (setup step 4).
- **It never:**
  - touches the admin's account, sudo, the sudoers files or the cloud-init rule (setup step 1's
    sudo part stays printed: a mistake there locks the admin out);
  - removes a user from a group: if the build user shares a group with the driver user it stops,
    naming the group, and leaves the fix to the admin (*my call*: removing a membership could
    break something the admin set up);
  - touches SSH, `/etc/gitconfig`, the checkouts, the credentials or GitHub.
- **The checkouts' access** (setup step 9's ACL and worktrees folder) stays printed: it follows the
  first clone, and it is the one grant of access between the two users, worth reading line by
  line (*my call*).
- A second run with nothing to change changes nothing and says so.
- `setup` prints `sudo factoryctl init accounts <build>` in place of the lines it performs (today's
  steps 1, 2 and 4), each still naming the `doctor` rows that check it. The config's step moves
  first; with D12, `setup <build>` is filled in from its first step, and the placeholder form
  stays for writing the config itself.
- An account that exists with a home other than the declared one stops it, naming both (*my
  call*: moving a home is the admin's).
- Container rows: on a fresh build (new users, its config installed first), `init accounts` then
  `doctor`'s users, passwords,
  groups, lingering and `cron and at` rows pass; a second run changes nothing; a shared group
  stops it; a non-terminal run with something to change refuses.

### D12. Absolute paths only, and an `[accounts]` table (the owner, 2026-11-27)

The loader resolves `~/` through the accounts' homes today, so a config cannot be installed before
its accounts exist. D12 removes that dependency, so the config is the one source of truth for the
accounts and the paths, and it grows to v2's several roles by entries, not new keys.

- **Every path in the config is absolute:** `checkout`, `worktrees`, the content repositories,
  `binds`, the read-only targets (and their sources) and `state`. A value starting `~` is refused,
  naming the key and saying to write the absolute path.
- **The accounts are declared with their homes,** replacing `[build] build_user` and `driver_user`:

  ```toml
  [accounts]
  build  = { user = "builder", home = "/home/builder" }
  driver = { user = "driver",  home = "/home/driver" }
  ```

  Both entries required, unknown roles refused (v1 has two); `user` a valid user name, `home`
  absolute, the two users and the two homes different, neither home `/` nor `/root`.
- **The rules that used the resolved homes use the declared ones:** `binds` directly under the
  build account's home, `checkout`, `worktrees` and the content repositories under a bind, `state`
  under the driver account's home, and the rest of docs/05's path rules, unchanged in meaning.
- **The loader reads no account.** The commands that need one look it up where they need it and
  refuse when it is missing or its home differs from the declared one: `init units` (the uid),
  `run`'s `config` row, `doctor`'s `users` row (which also checks each home), the session service
  and the root step (which use the declared home, after checking it is the account's).
- `init config ask` asks for each account's user and home (the home suggested as `/home/<user>`,
  shown, never assumed), and for absolute paths.
- **Not changed:** commands inside `[doctor] checks` (for example `ls -d ~/.cache/...`): they are
  shell commands run in a session, not config paths.
- `format` stays `1` (*my call*: no build has run on factoryctl and nothing is released). The M39
  fixture, docs/05's example and tables, the wizard and the container configs are rewritten.

### For plan 5 (recorded here, built there)

The `.deb`'s install script does what the package owns: creates the `factoryctl-drivers` group,
`/etc/factoryctl/` and its folders with their modes, and puts the unit templates in place. The
lines of `setup` those replace are removed in plan 5, not 4d.

**Manual pages (the owner, 2026-11-26: option A, in plan 5).** Generated from the `clap`
definitions with the `clap_mangen` crate (a new build-time crate, the owner's choice), so they
cannot drift from `--help`: `factoryctl.1` and one page per subcommand (`factoryctl-run.1`,
`factoryctl-stop.1`, …). Hand-written sections add what `clap` does not know: the exit codes, the
files (`/etc/factoryctl/…`, the state folder), `NO_COLOR`, and SEE ALSO pointing to the design
docs. Whether `clap_mangen` renders its sections separately so extra ones can be added is *to
verify* against its documentation. The `.deb` installs them gzipped in `/usr/share/man/man1/`
(`lintian` warns of a program without one), and a CI test fails when a subcommand has no page. Not
hand-written (option B): every command change would need a matching edit, and nothing would catch
a page left behind.

**In 4d, for the pages' sake** (*my call*): every subcommand's `--help` text is reviewed, with the
message rewrite under D9, since the generated pages are only as good as those texts.

## D9. The carried items, sorted

**Fix** = built in 4d. **Drop** = closed with the reason given, ticked in its note. **Kept** = stays
open, with where it goes. Items already covered by D1 to D8 are not repeated.

### Fix in 4d

- **Safety and correctness**
  - 3c: refuse ssh's default identity names (`id_rsa`, `id_ecdsa`, `id_ecdsa_sk`, `id_ed25519`,
    `id_ed25519_sk`, `id_dsa`) as aliases.
  - 3c: a bind that does not strip against the home fails closed in `mount_points`, as
    `fill_home` does.
  - 3c: `without_userinfo` hides everything up to the last `@` before the host, so a `/` in a
    password is never shown.
  - 4b T6: `set_permissions` after `mkdir` (and `install.rs`'s `make_folder`) sets the mode on the
    opened folder, not by path.
  - 4b T3: `write_atomic` removes only a temporary file it opened itself.
  - 3a: an `fsync` of the parent folder after a rename.
  - 4a: the signing key row reads every `pub`, `sub` and `rev` record (a subkey's expiry, a
    revocation).
  - 4a: `run` uses the bounded `gh` (`BoundedGh`), as `doctor` does.
  - 4a: a `doctor` row: the checkout's remote matches the build's repository. A match (*my
    call*): `owner/repo`, case ignored, `.git` optional, over ssh, with the host being the alias
    `[home] deploy_keys` gives that repository; another host or alias, or https, fails.
  - 4a: a `doctor` row: no automatic reboot (unattended-upgrades' `Automatic-Reboot`). A
    **warning**, like the other server rows (*my call*: some servers reboot on purpose); read
    through `apt-config dump`, so apt's own file order decides; unattended-upgrades not installed
    passes.
  - 3a: `run_ended` on SIGTERM and SIGINT (`interrupted`), next to D3's `aborted`.
  - 3b: housekeeping runs `git worktree prune` before `git worktree add`, so a worktree's admin
    dir always takes its folder's name.
  - 3c: the "no staged copy" refusal, and "installed, baseline not recorded", name how to set the
    staged copy aside (docs/04 gains the documented way; *my call*: a removal command printed in
    the message, no new mode).
  - 3a `status`: a non-404 compare error marks only the compare as unreadable, not the whole area.
  - 3a `watch`: a log replaced by one of equal or larger size is followed; an unterminated last
    line of the old log is kept at a switch.
  - 4b: `init settings` keeps the owner's key order (`serde_json`'s `preserve_order` feature; it
    adds `indexmap` as a dependency, *my call* that this is acceptable; numbers may still be
    reformatted, which docs/05 says).
- **Messages**
  - 2: terminal messages are sentences that say what to do; the gate's and the tamper check's
    terminal texts are rewritten to the rule in docs/04 (event `detail` texts stay fragments).
  - 3a: one "Cannot read" message, not two, when `lstat` fails; `uid_of`'s lookup-error wording.
  - 4b T3: `read_regular`'s messages give a way forward; a failed `fsync` after the rename says
    the file was written; `BadName` ends with a full stop and a way forward.
  - 4b T3: the diff shows a change of the trailing newline, and shows whole files above a size
    cap instead of an unbounded diff.
  - 4b T6: a credential that is a link is reported "present (a link)".
  - 4c T2: a failed write to standard output says so on standard error before exit 1.
  - 4c T7: the `gh api meta` line gets `|| echo …` saying why the clone will stop; step 14's
    two `As …` lines are merged; prose quotes no value (S3); docs/04's placeholder list gains
    `<file>`; docs/04's ruling labels are renamed so they cannot be read as the container's rows.
  - 4c T4: step 8's order (the token's how-to before its paste line); an "As the admin" line ends
    the owner's heading before signing-key.
- **Code tidying**
  - 4b T3: the name check written once, the installed-file read once.
  - 4b T4: the integration-branch and `claude_args` rules checked when asked, not only at the end.
  - 4c T1: `check_deploy_key_set` reuses `check_deploy_keys`' text; no `unreachable!` in
    `ask_one`; the redundant `alias_of` closure removed.
  - 3b: `exit_line`'s unused `_service_result` parameter removed.
  - 3c: the two comment lines over 100 columns.
- **Tests**
  - 3a: a multi-page label list; a `200` ref answer without `object.sha`.
  - 3b: a remote-name spelling mismatch in the fingerprint (`Origin` against `origin`, a dotted
    `[remote.Origin]`); the wrapper's drain grace widened so it cannot flake under load.
  - 4b T1: the duplicate-id row asserts "twice"; `é@m` and a bare `@` refused as plugins.
  - 4b T4: hostile characters in pair and check values; end of input at `[y/N]`; duplicate and
    bad credential ids.
  - 4b T6: `ssh/` as a link, with a wrong mode or owner, a file where a folder should be; the
    `never_opens_a_credential` probe made deterministic.
  - 4b T7: a non-object `hooks`, a non-list `PreToolUse`, a non-object `env`;
    `change_needs_terminal` and the declined test assert the message; a two-build `Next:` test.
  - 4b T8: I4 asserts a positive condition, I3 the refusal's text, I7 without `|| true`;
    `run.sh`'s trailing whitespace and the README's long line.
  - 4c T1: more than one unmatched-credential case.
  - 4c T3: `ssh_files_filled_in` pins the 04 and 05 lines and the `printf | tee` form.
  - 4c T4: `acl_for_each_checkout` asserts five lines.
  - 4c T5: the S9 test matches `doctor`'s row names, not any quoted literal; the shell-naming
    test catches a missing "As the owner" before `gh api`.
  - 4c T6: `/etc/cron.deny` restored as found; `userdel` errors shown, and the groups in the
    leftover check; "S4" checks something that can fail.
  - 4c T7: the driver-block test checks every following step, without an unwrap.
- **Docs**
  - 3b: docs/05 says `checkout` and `worktrees` must be real paths with no link.

### Drop (closed, with the reason)

- 3a: the `rfc3339` fallback above year 9999; `-V` with a subcommand; the `NO_COLOR` glue, the
  `real_env` and closed-pipe tests; the version tests reading `CARGO_PKG_VERSION`; `SystemMeta`
  against a temporary file; the comments on `last_session_start` and `is_held`; `sessions.toml`'s
  written form; the lock folder's mode test; `session_logs` and `last_session_start` sharing
  parsing; ", N behind" only with a last commit; the control-character short SHA through the view;
  reading the config through one handle (the config is root-owned, so nothing can swap it between
  the open and the parse). Reason: polish with no user-visible effect.
- 3b: a `key ;comment` with no `=` read as a boolean (git refuses the line, so it fails closed
  anyway); a drip-fed request's deadline (it holds by construction); the refusal rows' comment.
- 3c: "the owner's laptop" in `reference/systemd-notes.md` (append-only, not private);
  `in_refs`' hint wording; the link-chain suffix (message only); the blank line in
  `tests/units.rs`.
- 4a: the deferred minors of the 4a ledger: the ledger was deleted with the build's workspace and
  the 4a note does not list them, so they cannot be recovered without the session transcripts.
- 4a: a `doctor` row for the multiplexer sockets (no general way to name another user's sockets;
  `run`'s `processes` row shows a multiplexer running as the build user).
- 4b: the case of `HEAD` (Linux only); the test helper's `find().unwrap()` (a test fixture); the
  `Default` type name, `Question.fixed`, `check_build_user`; splitting `ask.rs`.
- 4c: the wizard cannot remove a pair (re-run it, or `init config file`); the `from_utf8_lossy`
  round trip; a test of the caches step's place (Task 4 has one); `usermod` on a missing user (the
  prose frames it); the task report's count slip; the stdin-fed `bash -e`, `head -n 1` under
  `pipefail` and `bash -e` inside `&&` (the container's own runner, acceptable as is).

### Kept (open, with where it goes)

- **The owner's:** confirm or change the guard's refusals beyond the table and the six readings of
  an edit path, still **Proposed** in docs/06 layer 4 (the plan 1 note); create the two machine
  accounts and move the signing key (the plan 2 note); run a real `claude` with a long-lived token
  (`FACTORYCTL_REAL_TOKEN`, row 13).
- **The build server, before the first real build** (docs/10, *still to test*): the session
  sandbox under a real build (`ProtectSystem=strict`); the 3b server checks; `doctor`'s login
  checks with real tokens; the rows the container cannot show; whether stock Ubuntu 26.04 makes
  `/usr/bin/sudo` sudo-rs; installing `claude` as root at `/usr/local/bin/claude`; whether
  `claude -p` needs the trust in `.claude.json`; whether one malformed hook entry rejects the whole
  managed-settings file; the 4c steps run for real.
- **After the first real build:** the session token's "cannot read interaction limits or secrets"
  and "can write issues and pull requests" rows (they need the session token, on the build user's
  side, and a real token to test).
- **`TODO/v2/`:** a herdr adapter (outside the core, the plan 2 note); D5, D6, D7's proxy.

## What is left to the plan

The task split (one task per D, and the D9 fixes grouped by module), the exact file paths, the
accepted-version file's path (D4), the `/dev/shm` setting (D8, from the container), the abort's
mechanism (D3, from the container), and the new container rows. Every carried note is updated in
the last task: each line ticked as fixed or dropped with its reason, or kept with its place, and a
new `TODO/<date>-plan-4d-carried.md` lists what is kept.

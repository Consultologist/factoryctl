# Session-only managed settings, one set per build: design

**Status: the six points at the end were approved by the owner on 2026-11-30**, so every point marked
**Proposed** here is now decided. **It was reviewed twice on 2026-12-01,** and the owner accepted the
changes that followed (points 7 to 13 at the end); they are written in below. It replaces Task 7 of the
release plan (now 0.2.0; its file is still named `…-0.1.1-…`), which has its steps and tests, with
Task 17 for the user manager. What is still unknown is marked *to verify*.

## Why

- **The problem.** `init settings` writes `/etc/claude-code/managed-settings.json`, which every
  account's Claude Code on the server reads. During a build, the owner's own Claude Code would be
  under the guard, which refuses every tool it does not know, and would lose its own hooks, most MCP
  servers, its connectors and auto memory.
- **Decided (the owner, 2026-11-30):** factoryctl's managed settings apply inside factoryctl's
  sessions only, so the owner can use Claude Code as a separate user while builds run.
- **Asked by the owner (2026-11-30), Proposed here:** each build has its own Claude settings, as it
  has its own config.

**Goals:** every factoryctl session runs under the guard, or does not start; no other account gets
factoryctl's settings; each build has its own.

**Not goals:** guarding Claude Code started outside a session; running fctest beside M39 (the owner
waits for M39 to finish); a setting to choose the old way.

**It would be a failure if** any session could start without the guard's hook because of a missing,
unreadable, wrong or stale file or unit.

## Approaches

1. **A per-session read-only mount (Decided).** Each session's systemd unit shows a root-owned
   folder as `/etc/claude-code`. Nothing else on the server changes.
2. **One server-wide file, with a warning** (the old Task 7). Simpler, but the owner's Claude Code
   stays restricted. Not chosen.
3. **A separate server or virtual machine.** Good separation, more to run. Not chosen.

A mount of the **folder**, not the file: it also hides the server's drop-ins, and a file replaced by
a rename is seen at once (tested below).

## The design (Proposed, except where marked)

### Where the settings are

| Path | What it is |
|---|---|
| `/etc/factoryctl/claude-code/` | root `0755`, made by the package (a creation-only `tmpfiles.d` line) |
| `/etc/factoryctl/claude-code/<build>/` | root `0755`, made by `init settings <build>` |
| `…/<build>/managed-settings.json` | root `0644`, **the folder's only entry** |
| `/etc/claude-code/` on the server | not factoryctl's; its sessions never see it, so a setting the admin keeps there does not reach them |

**Any other entry in the build's folder is refused.** This covers `managed-settings.d/` and any other
file Claude Code may read there, now or later, without a list to keep up to date.

### Different settings for each build

It is per **build**, not per build user: builds that take turns with one build user still differ.

| What | Where | Differs per build? |
|---|---|---|
| The model and the user's other Claude settings | the template's `.claude/settings.json` (`/etc/factoryctl/templates/<build>/`) | **yes, already today** |
| Plugins turned on by the managed settings | `[guard] plugins` | **yes, new:** exactly this build's list, no longer every build's together |
| Other managed keys | the build's `managed-settings.json` | **none allowed** (changed 2026-12-01, below): only the reviewed keys; `init settings <build>` names any other key and stops |
| The guard's hook, `allowManagedHooksOnly`, `forceRemoteSettingsRefresh`, the MCP limits, auto memory and connectors off, no updates | the build's `managed-settings.json` | **no.** They are the same for every build and are checked |

A managed key overrides the same key in the template, so the model stays in the template. The guard
still reads **every** build's config, so one build's session cannot change another's files. **For now
one build's config is installed on a server** (the owner, 2026-12-01; several builds at once moves to a
later release, see the plan's Task 8), so "each build" means each build over time.

### Only reviewed keys (changed after the review, 2026-12-01)

- **`managed_settings_problems` refuses every key that is not on a reviewed list,** and every `env`
  name not on its own list, naming each. The keys: `hooks` (only `PreToolUse`, whose only entry is
  the guard's), `allowManagedHooksOnly`, `forceRemoteSettingsRefresh` (added before the release,
  Task 13, 2026-12-03: without it a stored copy of the organisation's settings that the build user
  wrote is applied while the fetch fails, its `disableAllHooks` included), `autoMemoryEnabled`, `syncClaudeAiPlugins`,
  `disableClaudeAiConnectors`, `allowManagedMcpServersOnly`, `allowedMcpServers`, `enabledPlugins`,
  `env` and `disableAllHooks` (absent or `false`). The `env` names: `DISABLE_AUTOUPDATER` and
  `DISABLE_UPDATES`. Adding one is a factoryctl change, reviewed like any other.
- **`policyHelper` is named in its refusal:** by Claude Code's docs its output replaces the file's
  settings, apart from a few keys, so it could take the guard's hook away (review A7).
- **No organisation policy, checked before every run and after every session.** By Claude Code's docs, a Team or Enterprise
  organisation's policy outranks this file and, by default, most of the file is then ignored; hooks
  are not a listed exception, and there is no documented way to make the file win (review A1). Such a
  policy also reaches a session through a `CLAUDE_CODE_OAUTH_TOKEN` authorised for that organisation,
  so a later token could bring one (second review). The sessions' Claude account must have none; the
  owner's is a Max plan (2026-12-01). `doctor`'s build-user half, inside its unit, reads `claude
  doctor`'s remote managed settings line, and a new row, `organisation policy`, passes only on the exact
  wording seen with the owner's real token for "no remote settings", and fails on anything else (a
  failed or skipped fetch included). It is checked before every run and after every session (the
  login check), so a token replaced during a run is checked before the next session. The wording is
  read with the version under test first; if it cannot tell "none" from "not fetched", the owner is
  told before this is built.
- **The same-file check proves where the file is, not that its hook runs (A4).** The proof is a real
  session, before each release: the guard refuses a forbidden action, and the `organisation policy`
  row passes (the plan's Task 13).
- **`init settings` checks the merged text before it writes,** and writes its temporary file outside
  the build's folder, so a crash never leaves a second entry there.

### The session's unit

The session unit gets these lines, always, with no config key to turn them off:

```
BindReadOnlyPaths=/etc/factoryctl/claude-code/<build>:/etc/claude-code
RestrictNamespaces=~user
TemporaryFileSystem=/run/user:ro
InaccessiblePaths=-/run/dbus
PrivatePIDs=yes
```

- The mount has no `-` prefix: a missing source must fail.
- `RestrictNamespaces=~user` stops a session covering the folder (point 5, the plan's Task 10).
- **The last three (added 2026-12-01, the plan's Task 17)** keep a session away from every user manager,
  from the system bus, and from every process outside its unit. The review found, and tests confirmed,
  that without them a session could turn lingering on for its own user, and a later session could
  start, through that user manager, a process that outlived it, outside the unit; and that with only
  `/run/user` and the bus's socket hidden, another process of the build user still opened both through
  `/proc/<pid>/root`, and the socket's hiding was lost when the socket was made again (below). The
  whole `/run/dbus` folder is hidden for that reason; the `-` only allows a server with no system bus.
  With `PrivatePIDs=yes`, `factoryctl session` handles being process 1 (signals, and reaping orphans).

A `[home]` bind must not cover `/etc/claude-code` or `/etc/factoryctl`; a read-only bind's source must
not be `/`, or be, hold or be inside `/run`, `/var/run`, `/proc`, `/sys`, `/dev`, `/tmp`,
`/etc/factoryctl` or `/etc/claude-code`, since it would bring back what the unit hides; a build home
at or above either settings folder is refused too: the config check refuses these if it does not
already.

### The guard and the build's config (added 2026-12-01)

The guard applies the rules of every installed config together, so moving the running build's config
out would leave its session guarded by another build's rules. It reads `FACTORYCTL_BUILD`, which the
unit sets, and refuses every call unless exactly one config is installed and it is that build's (one
build per server for now). Whether Claude Code passes the session's environment to the hook is checked
first; if it does not, the owner is told.

### The checks before Claude starts

All three use one function: the folder and every folder above it are real folders, root's, and
writable only by root; the folder's only entry is `managed-settings.json`, a regular root-owned file
(not a link) that only root can write to; it is valid JSON, and `managed_settings_problems` finds
nothing with this build's plugins.

1. **`run`'s checks (the driver user, before the run).** They replace the `settings drop-ins` check.
   A problem stops the run, naming `sudo factoryctl init settings <build>`.
2. **The root step (`ExecStartPre=+`, before every session).** It checks the source, and that the
   build user can read it (as `doctor` does today). A problem is a refusal. The
   session's mounts apply to this step too (docs/07, plan 3c), so a missing source probably stops
   the unit (`226`) **before** it can print its refusal. That still starts nothing, but says less, so
   check 1 must catch a missing source first. *To verify* in the container, with what the driver
   then reports.
3. **The wrapper (inside the session, as the build user).** This is the check that counts: it sees
   what Claude Code will see. It runs before any `claude` process, for `session` and `doctor`
   requests alike, and before the home is filled or any credential is placed. It checks
   `/etc/claude-code` itself, and that its `managed-settings.json` is **the same file** (device and
   inode) as the build's own. So a stale unit without the mount is refused, even when the server has
   a valid file of its own. An error of any kind is a refusal, never a skip.

Why check 3 is needed: Claude Code **skips** a managed file it cannot read
(`reference/claude-code-notes.md`), and the probe's session started with an unreadable source. The
file is root's, so nothing in the session can change it after the check.

### The commands

| Command | Change |
|---|---|
| `init settings <build>` | the build is now **required**: it writes that build's file only, from its own plugins. It needs that build's config to load. It still shows a diff and asks. **It refuses a key that is not on the reviewed list** (it no longer keeps keys it does not own), and when the folder has any other entry |
| `init units <build>` | writes the lines |
| `doctor <build>` | `managed settings` checks the build's own file; `settings drop-ins` becomes `settings folder` (no other entry); `units` already fails on an old unit. A new `old settings` row is a `!` when the server's `/etc/claude-code/managed-settings.json` still has factoryctl's hook: it says how to look and what to remove, and nothing is removed automatically |
| `info` | lists each build's file and whether it has the guard's hook; in `--json`, `managed_settings` becomes a list with one entry per build |
| `setup` | step 11 uses `init settings <build>` and no longer warns about other accounts; step 10 (the units) moves after it, so the socket never opens before the settings exist |

### Upgrading from 0.1.0

On the owner's server, step 11 has not been run, so **there is nothing to move, if 0.2.0 is installed
first: do not run step 11 on 0.1.0.** Any other 0.1.0 server needs these, with no build running:

1. `sudo factoryctl init settings <build>` for each build.
2. `sudo factoryctl init units <build>` for each build, then `sudo systemctl daemon-reload`.
3. `sudo factoryctl doctor <build>`.
4. By hand, remove factoryctl's keys from `/etc/claude-code/managed-settings.json`, keeping any of
   the admin's own.

Until steps 1 and 2 are done, sessions are refused, never unguarded. The changelog says this.

## What gets weaker, and what does not

- **Weaker (Decided by the choice):** Claude Code started **outside** a session no longer has
  factoryctl's guard, even as the build user by hand. Do not run it as a build or driver user.
- **The owner's own account** must not be a build or driver user, must not be in
  `factoryctl-drivers`, must have no access to the builds' files, and should have no `sudo`.
  factoryctl's guard does not protect it. It shares the server, and the usage limits too if it uses
  the same Claude subscription.
- **A session that starts something outside its unit** matters more than before, because the outside
  no longer has the guard's hook. Re-check every way in docs/06 when building this: cron and `at`,
  SSH (Task 3 removes it for build users), `sudo`, the session socket and systemd's other sockets.
  One that is open stops the work until the owner decides.
- **A user service manager and the system bus were open (review A2, tested 2026-12-01).** With the
  server's polkit and its defaults (`set-self-linger` allowed for any user, no local rules), a
  session ran `loginctl enable-linger <builder>`; the build user's `systemd --user` started outside
  the unit, without `NoNewPrivileges`, and lived on. The next session reached it through
  `/run/user/<uid>` and started a process that outlived the session. A user manager started by a
  login (`pam_systemd`) was reachable the same way, and so was any other build-user process, through
  its `/proc/<pid>/root`. **Closed by the unit's last three lines,** tested the same day (below);
  `doctor`, `run` and the root step also fail while the build user lingers or has a user manager.
- **Not new: covering the file.** In the probe, a session user could make a user namespace and mount
  an empty folder over `/etc/claude-code`, **both with the mount and with today's server-wide file**.
  A second `claude` started there would see no managed settings. It depends on the server: Ubuntu can
  restrict user namespaces (`kernel.apparmor_restrict_unprivileged_userns`). **On the build server it
  is `1`, so the restriction is on** (read by the owner, 2026-11-30). That does not prove the cover
  fails there: an AppArmor profile can still allow namespaces to the programs it names. *To verify*
  on the server, from inside a real session. Any code a session runs is already outside the guard's checks, so the users, the GitHub
  tokens, the gate and the rulesets remain the main protection (docs/06). **The fix is the plan's Task 10** (point 5,
  as changed): `RestrictNamespaces=~user` in the session unit. It closes this one way, not every way
  to start an unguarded Claude. It was probed on 2026-11-30: with that line, the cover
  failed in the container (`unshare`: not permitted). On the laptop, Chromium's headless shell (build
  1234) still worked with `--no-sandbox`, and stopped with "No usable sandbox" when using its own
  sandbox. docs/06 records the
  weakness, docs/07 has the check of the server's setting, and `setup` prints it (the 0.1.1 plan's
  Task 9). **Built and tested 2026-12-02 (Task 10, rows N0 to N3):** the line is in the unit; the cover worked
  without it and failed with it, and git and a signed commit still worked.

## Tested so far

A throwaway Ubuntu 26.04 container with systemd 259, on the laptop's kernel, 2026-11-30. It used
plain commands, **not Claude Code**.

| Test | Result |
|---|---|
| the server has its own file and a drop-in | the session saw only the mounted file; another account saw the server's |
| the session writes to the file, or unmounts the folder | both refused |
| no `/etc/claude-code` on the server | it worked; systemd left an empty folder there |
| the source is missing | the unit did not start (`226`) |
| **the source is unreadable** | **the session started**, so check 3 is needed |
| two builds at once, with different build users | each saw its own file |
| the same-file check | the mounted file and the build's own had the same device and inode; the other build's and the server's had different inodes |
| the file is replaced by a rename during a session | the session saw the new file |
| a user namespace covers the folder | it worked, with the mount and without it (above) |

**2026-12-01,** the same kind of container with the server's `polkitd 127-2ubuntu1.1`, `libpam-systemd`
and `systemd 259.9-0ubuntu0.1` and `dbus-user-session 1.16.2-2ubuntu4`, 0.1.0's real session unit, a
stub `claude`, privileged, no network:

| Test | Result |
|---|---|
| a session runs `loginctl enable-linger <builder>` | **it worked**: the build user's manager started outside the unit and outlived the session |
| the next session uses that manager (`systemd-run --user`) | **it worked**: the process outlived the session, outside the unit |
| a session's `gpg` with a user manager started by a login | its agent ran in that manager, outside the unit |
| `/run/user` and the bus's socket hidden (two lines, as a drop-in) | lingering refused; no `/run/user/<uid>`, no user bus; `gpg` signing worked, its agent inside the unit |
| the same, with a job in the build user's manager (the second review, a probe unit) | **open:** through that process's `/proc/<pid>/root`, `systemd-run --user` escaped and `enable-linger` worked |
| the same, with the socket made again mid-session (the second review) | **open:** the socket's hiding was lost, and `enable-linger` worked |
| **the three lines** (`/run/user`, the whole `/run/dbus`, `PrivatePIDs=yes`), as a drop-in on the real unit, the whole container suite | **closed:** the session saw only its own processes and no bus, with a job outside and with the socket made again; nothing outlived it; the stop, abort and hang-up rows passed |
| systemd's other sockets (`/run/systemd/io.systemd.*`) | still visible; in the second review's probe, `io.systemd.Login`'s two methods and `io.systemd.Manager`'s changes were refused. Checked again on the real unit (Task 17, row L8, 2026-12-02): `CreateSession` with pam_systemd's parameters `Permission denied`, `Manager.Reload` `InteractiveAuthenticationRequired`, `systemctl --machine=<builder>@.host --user` refused; no linger file, user manager or logind session after |

## Tests to add (the steps come with the plan)

- **Table tests of the shared check:** missing, a link, the wrong owner, writable by others,
  unreadable, not JSON, no hook, a weakened key, another build's plugins, any extra entry, a key or
  `env` name not on the reviewed lists, `policyHelper`, another hook. Each is refused.
- **The wrapper:** every row above is a refusal with no tool run and no credential placed, for
  `session` and `doctor`; a valid file that is not the build's own (a stale unit) is refused too.
- **The root step and `run`'s checks:** each refuses the rows it can see.
- **Units:** the lines are there for every build; a `[home]` bind over either folder, a read-only
  bind from under `/etc/factoryctl` and a home at or above either folder are refused.
- **The user manager (Task 17):** from a session, lingering is refused, and neither a user manager nor
  another process started outside (before or during the session) can be reached; the bus's socket
  made again stays out of reach; `doctor`, `run` and the root step fail while a manager exists; a copy
  of the unit without the three lines shows the test can fail.
- **`init settings`, `doctor`, `info`, `setup`:** each change in the table above. (Two builds with different plugins move to the later release, with several builds at once.)
- **The container:** the probe's rows on the real units; each refusal starts no `claude`; another
  account sees none of factoryctl's settings; the upgrade from a 0.1.0 unit and server-wide file is
  refused until the steps are done.
- **The package:** the new folder, and that purge treats it like the rest of `/etc/factoryctl`.
- **The real Claude Code, before the release** (needs the owner's go-ahead and a token): inside a
  session the guard refuses a forbidden action, Claude Code's report of its settings names this file
  and no organisation policy, and a second account's Claude Code is not affected. If this cannot be
  done before the release, the owner decides whether it waits.

## Docs to change

docs/04, 05, 06, 07, 08, 10 (question 18: one hook for the whole server), `docs/guard-hook.md`,
`reference/claude-code-notes.md` and `reference/systemd-notes.md` (what was tested, with dates), the
changelog, and `tests/container/README.md`. `docs/guard-hook.md`'s own checks of the guard must be
run inside a session, because outside one there is no hook any more.

## Approved by the owner (2026-11-30)

1. **One settings folder per build,** and `init settings <build>` needs the build's name.
2. **Any other file in that folder is refused.**
3. **The same-file check inside every session,** so an old unit is refused after the upgrade.
4. **Nothing is removed automatically** from the server's `/etc/claude-code`.
5. **Covering the file** is recorded and checked on the server. **Changed by the owner the same day:**
   it is also fixed in 0.1.1, with `RestrictNamespaces=~user` in the session unit (the plan's Task
   10). It was first approved as "not fixed here".
6. **The order:** 0.1.1 is built and released first; step 11 is never run on 0.1.0; then fctest runs
   on 0.1.1 once M39 has finished, and what it finds goes into 0.1.2.

## Changed after the review (the owner, 2026-12-01)

7. **Only reviewed keys** in a build's managed settings; `policyHelper` refused by name; the
   sessions' Claude account has no organisation policy, and a real session shows this file is the one
   used (decision 5).
8. **No user manager from a session:** the unit hides `/run/user` and the system bus, and `doctor`,
   `run` and the root step fail while the build user lingers or has a user manager (decision 4, the
   way chosen by the tests of 2026-12-01).
9. **One build's config per server for now;** several builds at once moves to a later release
   (decision 2).
10. **The release is 0.2.0** (decision 1). Points 5 and 6 above say 0.1.1 and 0.1.2: read them as
    0.2.0 and the release after it.
11. **Each session sees only its own processes** (`PrivatePIDs=yes`), and the whole `/run/dbus` is
    hidden (the second review's decision A), tested on the real unit.
12. **The organisation policy is checked before every run and after every session** (decision E).
13. **The guard refuses everything unless the session's own build has the only installed config**
    (decision F).

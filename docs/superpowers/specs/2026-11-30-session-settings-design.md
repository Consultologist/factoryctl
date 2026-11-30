# Session-only managed settings, one set per build: design

**Status: the six points at the end were approved by the owner on 2026-11-30**, so every point marked
**Proposed** here is now decided. It has had no independent review. It replaces Task 7 of the 0.1.1
plan, which has its steps and tests. What is still unknown is marked *to verify*.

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
| Other managed keys the admin adds | the build's `managed-settings.json` | **yes, new:** `init settings <build>` keeps keys it does not own, as it does today |
| The guard's hook, `allowManagedHooksOnly`, the MCP limits, auto memory and connectors off, no updates | the build's `managed-settings.json` | **no.** They are the same for every build and are checked |

A managed key overrides the same key in the template, so the model stays in the template. The guard
still reads **every** build's config, so one build's session cannot change another's files.

### The session's unit

The session unit gets one new line, always, with no config key to turn it off and no `-` prefix (a
missing source must fail):

```
BindReadOnlyPaths=/etc/factoryctl/claude-code/<build>:/etc/claude-code
```

A `[home]` bind must not cover `/etc/claude-code` or `/etc/factoryctl`: the config check refuses it
if it does not already.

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
| `init settings <build>` | the build is now **required**: it writes that build's file only, from its own plugins. It needs that build's config to load. It still shows a diff and asks, and still keeps the keys it does not own. It refuses when the folder has any other entry |
| `init units <build>` | writes the new line |
| `doctor <build>` | `managed settings` checks the build's own file; `settings drop-ins` becomes `settings folder` (no other entry); `units` already fails on an old unit. A new `old settings` row is a `!` when the server's `/etc/claude-code/managed-settings.json` still has factoryctl's hook: it says how to look and what to remove, and nothing is removed automatically |
| `info` | lists each build's file and whether it has the guard's hook; in `--json`, `managed_settings` becomes a list with one entry per build |
| `setup` | step 11 uses `init settings <build>` and no longer warns about other accounts; step 10 (the units) moves after it, so the socket never opens before the settings exist |

### Upgrading from 0.1.0

On the owner's server, step 11 has not been run, so **there is nothing to move, if 0.1.1 is installed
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
  no longer has the guard's hook. Re-check every way in docs/06 when building this: a user service
  manager, cron and `at`, SSH (Task 3 removes it for build users), `sudo`, the session socket, and
  system services reached over D-Bus. One that is open stops the work until the owner decides.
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
  Task 9).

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

## Tests to add (the steps come with the plan)

- **Table tests of the shared check:** missing, a link, the wrong owner, writable by others,
  unreadable, not JSON, no hook, a weakened key, another build's plugins, any extra entry. Each is
  refused.
- **The wrapper:** every row above is a refusal with no tool run and no credential placed, for
  `session` and `doctor`; a valid file that is not the build's own (a stale unit) is refused too.
- **The root step and `run`'s checks:** each refuses the rows it can see.
- **Units:** the line is there for every build, and a `[home]` bind over either folder is refused.
- **`init settings`, `doctor`, `info`, `setup`:** each change in the table above. Two builds with
  different plugins get different files, and writing one leaves the other unchanged.
- **The container:** the probe's rows on the real units; each refusal starts no `claude`; another
  account sees none of factoryctl's settings; the upgrade from a 0.1.0 unit and server-wide file is
  refused until the steps are done. Task 8's two builds run with different settings.
- **The package:** the new folder, and that purge treats it like the rest of `/etc/factoryctl`.
- **The real Claude Code, before the release** (needs the owner's go-ahead and a token): inside a
  session the guard refuses a forbidden action, and a second account's Claude Code is not affected.
  If this cannot be done before 0.1.1, the owner decides whether it waits.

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

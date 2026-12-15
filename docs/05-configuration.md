# 05 Configuration

**Decided:** every build-specific value lives in a per-build config file; the structure below was
agreed. **Decided (2026-11-21 review, C3, C4, C6):** only extra protected paths are configurable;
the config names the build user; a setting has a default only where it follows from the build's
name, and every other setting is required (an empty list is a choice, a missing key is refused).
**Proposed:** the format (TOML), the location, the exact keys.

**One build per server in this release (Decided, the owner, 2026-12-01, decision 2; 0.2.0's
Task 8).** `/etc/factoryctl/builds` holds **one** config, counted as every loader counts
them: each `*.toml` (a `.bak` file or a `README` is not a config; a hidden `*.toml` is refused).
With a second, valid or not, `run` stops before any session (exit 3, `several_builds`), the root
step refuses every session, the guard refuses every call, `doctor` fails its `one build` row, and
`init` refuses to work on a build beside another's config ([04](04-commands.md#factoryctl-init-config-askfile-units-credentials-settings)).
**A config changes only when no build runs:** the guard applies the running session's own build's
config alone, so a config moved out, swapped or added under a running session refuses its every
call, and the driver stops for the owner before its next session. **The accounts across configs
(E3):** an account is the driver user of one config or a build user of one, never both, and a build
user is one build's alone; `init accounts` refuses otherwise, reading every config in the folder,
so the rule holds when several builds return. Several builds on one server are a later release's
(question 11, [`TODO/2026-12-01-several-builds.md`](../TODO/2026-12-01-several-builds.md)).

## Where the files live

| File | Owner and mode | Holds |
|---|---|---|
| `/etc/factoryctl/builds/<build>.toml` | root, `0644` | the build's config, the folder's only one (one build per server in this release); written by `factoryctl init config ask` or `init config file` (plan 4b) |
| `/etc/factoryctl/claude-code/` | root, `0755` | the builds' managed settings folders; made by the package (a creation-only `tmpfiles.d` line, 0.2.0) |
| `/etc/factoryctl/claude-code/<build>/managed-settings.json` | root, `0644`, its folder root `0755` and **its folder's only entry** | the build's own Claude Code managed settings: the `PreToolUse` hook running `/usr/bin/factoryctl guard`, the reviewed keys and this build's `[guard] plugins`. The build's session unit mounts the folder read-only over `/etc/claude-code`, so only its sessions see it ([06](06-safety.md#5-the-sessions-read-only-trusted-settings); 0.2.0, Task 7). Written by `factoryctl init settings <build>`, which keeps the key order of a file it merges into; numbers may still be reformatted (a number is written as the JSON library prints it) |
| `/etc/claude-code/managed-settings.json` | the server's, not factoryctl's | every other account's Claude Code reads it; factoryctl's sessions never see it. `doctor`'s `old settings` row warns while it still holds the guard's hook (0.1.0 wrote it), and nothing removes it for the admin |
| `<state>/<build>/driver.log` | driver user | the events, one JSON object per line ([04](04-commands.md#factoryctl-events-build)) |
| `<state>/<build>/driver.json` | driver user | what the driver is doing: the run, its mode, the area and session, `last_exit`; from 0.2.0 (Task 11) `waiting` (why it is waiting out a failed session: `usage_limit`, `service`, `account`, from Task 15 `github`; or `null`) and `wait_until` (when that wait ends, or `null`), both optional in an older file |
| `<state>/<build>/logs/area-<area>-<YYYYMMDDTHHMMSSZ>.jsonl` | driver user | one session's log |
| `<state>/<build>/stop` | driver user | the stop file |
| `<state>/<build>/sessions.toml` | driver user | sessions used **and granted** per area, across runs (B2); from 0.2.0 (Task 11) also `waited_minutes` (the minutes charged to the area's waits on limits, outages and sign-in retries) and `wait_granted_minutes` (`grant wait`'s), each omitted when 0, so a 0.1.0 file still loads |
| `<state>/<build>/sessions.toml.lock` | driver user | held while the driver, `grant sessions` or `grant wait` updates the counts |
| `<state>/<build>/accept-config` | driver user | `accept config`'s request (`nonce <hex>`, and `staged <hash>` when it accepts a staged copy), removed after the next session |
| `<state>/<build>/home-next/` | driver user, `0700` | the staged copy of the template, made by `stage config` for the owner to edit, removed by the driver once the root step installed it ([04](04-commands.md#factoryctl-stage-config-build)) |
| `<state>/<build>/from` | driver user | `run background --from`'s area, read and removed by the service |
| `<state>/<build>/comments.json` | driver user, `0600` | **0.2.0, Task 14:** per unbuilt area, its issue's number and the owner's comments as last seen (id, full text, `lastEditedAt`, edit ids, read or not), and the deletion events the owner accepted ([06](06-safety.md#rulings)). **It must not be lost:** without it every owner comment is unread again and every edit and deletion in GitHub's history is checked anew (a long history may then pass Task 16's limit). A file that cannot be read or saved stops the run for the owner. A build is not upgraded in the middle of an area |
| `<state>/<build>/after-session.json` | driver user, `0600` | **0.2.0, Task 14:** the snapshot of the owner's comments taken before a session and that session's exit, for the step after it ([03](03-build-model.md#after-a-session)); cleared once the step is done, kept when the driver ended the session or died |
| `/run/user/<driver uid>/factoryctl/<build>.lock` | driver user | held while a driver runs, so a second `run` of the same build refuses (B5). **Decided (2026-11-23):** in the driver user's runtime folder (the place `XDG_RUNTIME_DIR` names), not in `<state>`; see below |
| `/etc/systemd/system/factoryctl-session-<build>.socket` and `factoryctl-session-<build>@.service` | root, `0644` | the build's session socket and service, written by `factoryctl init units` (plan 4b), rendered from the config as `doctor` renders them ([07](07-build-server.md#the-session-service)); the admin then runs `daemon-reload` and enables the socket (printed by `setup`, plan 4c) |
| `/var/lib/factoryctl/<build>/` | root, `0700` | the folder of the build's baseline, made by the root step if missing |
| `/var/lib/factoryctl/<build>/baseline.json` | root, `0600` | the baseline fingerprint of the build user's configuration (the template, and the `.git` of every repository in the persistent folders) and the nonce of the accept request it was accepted with, format 3 (since 0.2.1), written atomically by the session service's root step ([06](06-safety.md#the-root-steps-decision)) |
| `/etc/factoryctl/templates/<build>/` | root; folders `0755`, files `0644` (`0755` where executable) | the template every session's home is filled from: a home folder's contents, no secret; installed by the root step from a staged copy, or edited by an admin ([06](06-safety.md#the-template-and-its-checks)); **not written by `init`** (**Decided**, the owner, 2026-11-26): `setup` (plan 4c) prints `stage config` then `accept config` |
| `/etc/factoryctl/credentials/<build>/` | root:`factoryctl-drivers`, `0710`; files `0600` root (**Decided**, D10, the owner, 2026-11-26, replacing `0700`: [06](06-safety.md#8-secrets-stay-out-of-the-sessions-reach)) | `claude-token`, `gh-token`, `signing-key`, `ssh/<host-alias>`: loaded into each session by systemd (`LoadCredential=`, [07](07-build-server.md#the-sessions-home-and-its-credentials)); no other kind, and no alias ssh reads in `~/.ssh` by name (`id_rsa`, `id_ecdsa`, `id_ecdsa_sk`, `id_ed25519`, `id_ed25519_sk`, `id_dsa`, `config`, `known_hosts`, `known_hosts2`, `authorized_keys`, `authorized_keys2`, `rc`, `environment`) (**Decided**, plan 3c build, 2026-11-24). `init credentials` makes the folders: `/etc/factoryctl/credentials/` (the parent), this folder and `ssh/`, all root `0710`, group `factoryctl-drivers` (D10), and never a file; an existing folder with another mode or group is changed only after it asks (the ids are the config's `[home] credentials`) |

`<state>` is `[paths] state`, in the driver user's home. State folders are `0700`, files `0600`,
every write atomic (a temporary file in the same folder, then a rename), except the appends to
`driver.log` and the session logs.

**Why root-owned:** the config names the protected paths and the rules the gate applies. If the
build user could edit it, so could an agent session, and the protection would be advisory (an
anti-goal in [01](01-intent.md)). `factoryctl init` writes these files with `sudo` (root only). The
build user and the driver user need only to read them; `run` refuses a config either of them can
write (B6).

**Why the state is the driver user's:** a session runs as the build user and cannot write there. It
cannot clear the owner's stop, reset an area's session count, or start a second driver
([06](06-safety.md#1-two-users-the-driver-and-the-sessions)).

(In M39 the equivalent values were hard-coded in protected files of the app repository, and a tamper
check compared them with `main`. Root ownership replaces that for factoryctl's own config.)

### Which convention each file follows

**Decided (2026-11-23, approved by the owner).** The XDG Base Directory specification covers a user's own files; the
Filesystem Hierarchy Standard (FHS) covers system files. factoryctl follows XDG for the driver
user's own files and FHS for everything root-owned. It never reads an XDG environment variable to
find a file: every path is either fixed in the code, a setting in the root-owned config, or built
from the user's id, so a process with a different environment cannot look in a different place
(the reason the state folder is a setting, not `XDG_STATE_HOME`, [below](#paths)). The driver's
unit sets `FACTORYCTL_MODE=background`; it names a mode, never a path, and is the only variable
`run` reads besides the API-key check.

| File | Convention | Where |
|---|---|---|
| Stop file, session counts, `driver.log`, session logs | XDG state (the spec puts logs and history under state) | `<state>/<build>/`; `init` suggests the XDG default, `<driver home>/.local/state/factoryctl` |
| The lock | XDG runtime | `/run/user/<driver uid>/factoryctl/<build>.lock`, built from the uid, not from `XDG_RUNTIME_DIR` |
| A cache, if one is ever needed | XDG cache | `~/.cache/factoryctl/` (none today) |
| Build configs | FHS, `/etc/<package>/` | `/etc/factoryctl/builds/` (not `/etc/xdg`, which is found through `XDG_CONFIG_DIRS`, an environment variable) |
| Root step baselines | FHS, system state | `/var/lib/factoryctl/<build>/` |
| The session home's template and the credentials | FHS, `/etc/<package>/` | `/etc/factoryctl/templates/<build>/`, `/etc/factoryctl/credentials/<build>/` |
| Pre-filled package caches, if any | FHS, system cache | for example `/var/cache/factoryctl/<build>/` (root's, read-only to sessions) |
| Session sockets | FHS, system runtime | `/run/factoryctl/` |
| Session service units | systemd, written by an administrator | `/etc/systemd/system/` |
| The driver's user service unit | systemd, shipped by a package | `/usr/lib/systemd/user/factoryctl-driver@.service` |
| The binary, docs, completions, man pages | FHS, packaged | `/usr/bin/`, `/usr/share/doc/factoryctl/`, `/usr/share/bash-completion/`, `/usr/share/man/man1/` |
| Reference copies of the session unit templates | packaged; `init units` does not read them (it renders from templates compiled into the binary) | `/usr/share/doc/factoryctl/examples/` |
| The guard's hook | Claude Code reads `/etc/claude-code/managed-settings.json`; each build's unit shows its own folder there | `/etc/factoryctl/claude-code/<build>/managed-settings.json` |

**Why the lock is in the runtime folder:** the runtime folder is emptied at every reboot, so a lock
can never outlive the machine's uptime. The driver also holds it as an advisory lock (`flock`),
which the kernel releases when the driver exits for any reason, so a crash cannot leave a lock that
stops the next `run`. The folder exists while the driver user's service manager runs, which
lingering keeps up (*to verify* on the server: that `/run/user/<uid>` exists at boot for a
lingering user with nobody logged in); if it does not exist, `run` refuses (exit 5) and says why.

## Format

**Proposed: TOML.** Readable, comments allowed, the Rust ecosystem's usual config format (`serde` +
`toml`). Unknown keys are refused, so a misspelt key never silently falls back to a default.

## Settings

`{build}` and `{area}` are filled in wherever a pattern allows them. "Required" means the key must be
present; for a list, an empty list is a valid answer.

| Key (top level) | What it is | Default |
|---|---|---|
| `format` | the config format | required, must be `1` (a v2 config is never misread) |

### `[accounts]`

**Decided (the owner, 2026-11-27; D12 of plan 4d).** The accounts the build uses, each with its
home, declared in the config itself. The loader reads no account from the system, so the config
can be installed before its accounts exist (`init accounts <build>` then creates them from it).
A table of roles, so a second version can add roles by entries, not by new keys.

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `build` | `{ user = "<builder>", home = "/home/<builder>" }`: the account the sessions run as, and its home | required | `{ user = "builder", home = "/home/builder" }` |
| `driver` | the same for the account the driver runs as (M39 had one user for both) | required | `{ user = "driver", home = "/home/driver" }` |

Both entries are required and no other role is accepted. Each `user` is a valid user name (lower
case letters, digits, `_` and `-`, starting with a letter or `_`, at most 32 characters) and not
`root`; each `home` is an absolute path, not `/` or `/root`; the two users differ, and the two homes
differ and neither lies inside the other. The commands that need the account look it up where they need it and refuse when it is
missing or its home is not the declared one (`run`, `doctor`'s `users` row, `init units`, the
session service and the root step):

- `the build account <user> does not exist: run sudo factoryctl init accounts <build>`;
- `<user>'s home is <actual>, but the config declares <declared>`.

`build_user` and `driver_user` of `[build]` no longer exist: a config that holds one is refused,
and the message says `[accounts]` replaces it.

### `[build]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `title` | a human name, used in notifications | the build name | `"Milestone 39: specVersion 31"` |
| `repository` | `owner/name` on GitHub | required | `"Consultologist/Consultologist-Blazor"` |
| `checkout` | the main checkout on the server, the build user's (absolute) | required | `"/home/builder/Projects/Consultologist-Blazor"` |
| `worktrees` | where area worktrees go (the runbook tells sessions; the guard, the tamper check, `doctor` and `status` read it) | required | `"/home/builder/Projects/worktrees"` |
| `base_branch` | the branch the integration branch starts from, and which the owner merges into | required | `"main"` |
| `integration_branch` | where areas merge | `"{build}-build"` | `"m39-build"` |
| `runbook` | path in the repository | required | `"docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md"` |

### `[areas]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `ids` | the areas, in order | required | `["00", "01", …, "13"]` |
| `branch` | an area's branch | `"{build}-area-{area}"` | `"m39-area-{area}"` |
| `issue_title_prefix` | an area issue's title starts with this; the character after `{area}` must be there and not a letter, digit, `_` or `-`, and no area's prefix may begin another's (0.2.0, decision 17: one issue per area) | required | `"M39 build, area {area}:"` |

### `[labels]`

| Key | Default | M39 |
|---|---|---|
| `area` | `"{build}-area"` | `"m39-area"` |
| `parent` | `"{build}-build-parent"` | `"m39-build-parent"` |
| `built` | `"{build}-built"` | `"m39-built"` |
| `needs_decision` | required | `"needs-decision"` |

### `[gate]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `owner` | the GitHub account whose comments are rulings: the gate holds a merge until a finished session has read each, exactly as it stands, and sessions follow only this account's comments ([06](06-safety.md#rulings)) | required | `"<owner>"` |
| `session_account` | **0.2.0, Task 14:** the GitHub login of the sessions' token (`gh-token`): only a receipt it posted counts, and the build user's `gh login` doctor row requires it. Never the owner's (refused in any letters); the driver cannot learn it from its own token, which may be another account's | required, no default | `"<session-account>"` |
| `required_checks` | check runs that must exist on the PR's head and conclude `success` | required, not empty | `["test"]` |
| `accepted_conclusions` | conclusions that count as passing for the **other** check runs | required | `["success", "skipped", "neutral"]` |
| `merge_method` | `merge`, `squash` or `rebase` | required | `"merge"` |
| `check_minutes` | how long to wait for checks to finish | required | `120` |

### `[tamper]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `folder_links` | a link to a folder that is not in GitHub's tree: `"inside-checkout"` accepts it when its target is inside the same checkout (not in a `.git`), its own path is not protected and no root-anchored protected pattern lies under it; `"refuse"` stops the build ([06](06-safety.md#6-the-tamper-check-before-every-session)) | required | `"refuse"` |
| `submodules` | a protected file inside a submodule: `"refuse"` stops the build; the only value for now (`"compare"`, against the submodule's own tree at its commit, if a build needs it) | required | `"refuse"` |

**Decided** (question 24, 2026-11-23: the choice is explicit, per build; the keys approved by the owner). The run log lists
every folder link the check accepted. Links to files follow fixed rules, not this setting
([06](06-safety.md#6-the-tamper-check-before-every-session)).

### `[protected]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `extra` | path patterns protected in addition to the fixed set | required | `[]` |

**The fixed set** (always protected; the config can add to it, never remove from it): `.github/`,
`.claude/` at any depth, `AGENTS.md`, `CLAUDE.md` and `CLAUDE.local.md` at any depth, `.mcp.json` at
any depth (a project's MCP servers, which `claude -p` connects; new from the 2026-11-21 checks), and
the build's runbook. These are the CI, the agent's settings and the agent's instructions; a build that needs to
change one is done by the owner, not a session. M39 also protected `scripts/m39-build/`, the driver;
factoryctl's own code is outside the repository, so it no longer needs to be listed.

**Pattern rules (proposed):** a pattern ending in `/` matches a directory and everything under it; a
leading `**/` matches at any depth; otherwise a pattern is a path from the repository root. The
same list serves the guard, the gate and the tamper check, so the three can never disagree (in M39
they were three hand-kept copies of one list). How the guard turns a tool's path into a repository
path, and matches shell text, is in [06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook).

### `[guard]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `forbid_commands` | commands a session may not run at all (cloud CLIs) | required | `["az"]` |
| `plugins` | the runbook's Claude Code plugins, each `<plugin>@<marketplace>` (letters, digits, `._-`); `doctor` and every session check that the build's own managed settings force-enable exactly this list, and `init settings <build>` writes it (0.2.0: per build, no longer the union of every build's) | required (may be empty) | `["superpowers@claude-plugins-official"]` (*to verify* against the plugin installed on the M39 server) |

### `[sessions]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `max_sessions` | sessions per area before giving up (exit 4), **counted across runs** (B2): a restart does not reset it | required | `8` (counted per run) |
| `wait_minutes` | pause after a failed session that named no limit, outage or sign-in failure; the fallback wait after one is `max(wait_minutes, 15)` minutes (0.2.0, Task 11) | required | `60` (30 was the script's default; 60 was used) |
| `limit_wait_hours` | **0.2.0 (Task 11):** the most one area may wait on usage limits, outages and sign-in retries, **in all, across every run**, counted sessions' waits included: a whole number of hours from 1 to 720 ([03](03-build-model.md), point 4; [06](06-safety.md#failed-sessions-and-the-cap-on-waiting)) | required | `192` (8 days: a weekly limit, with room) |
| `claude_args` | extra arguments for `claude -p` (for example a model) | required | `[]` |

`max_sessions` is counted in the driver's state. To give an area more sessions after exit 4, the
owner runs `factoryctl grant sessions <build> <area> --count <n>` (**Decided**, question 20, in the sentence form of 2026-11-22), so the extra sessions are a deliberate
choice that the log records. What an area may still wait is `limit_wait_hours × 60 +
wait_granted_minutes − waited_minutes` minutes, never below 0, in whole minutes (a part of a minute
is charged as a whole one); after an exit 4 with `wait_used_up`, `factoryctl grant wait <build>
<area> --hours <n>` gives it more, and `grant sessions` does not change it.

### `[content_repositories]`

Repositories the build also changes, each with its checkout (the build user's). Sessions push their
own integration branch there directly (M39: `m39-build` in three contract repositories). factoryctl
does not gate them; the guard and `doctor` know them ([06](06-safety.md)). Required: an empty table
means none.

| Key | M39 |
|---|---|
| `"Consultologist/consultologist-package-format"` | `"/home/builder/Projects/consultologist-package-format"` |
| `"Consultologist/consultologist-agents"` | `"/home/builder/Projects/consultologist-agents"` |
| `"Consultologist/consultologist-provenance"` | `"/home/builder/Projects/consultologist-provenance"` |

### `[home]`

**Decided (plan 3c, 2026-11-24; the direct-child rule plan 3c build).** What a session's home keeps:
everything else a session writes there vanishes when it ends
([06](06-safety.md#the-sessions-home-plan-3c)). Every key is required, with no default.

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `binds` | the folders that persist, bound writable into every session's home (`BindPaths=`). The checkout, the worktrees folder and every content repository must lie inside one; every git repository in them has its `.git` fingerprinted | required | `["/home/builder/Projects"]` |
| `credentials` | the credential ids a session loads, one `LoadCredential=` line each: `claude-token`, `gh-token` and `signing-key` (all required) and at least one `ssh-<alias>` (one per content repository's deploy key); each valid, none twice. **Decided** (the owner, 2026-11-26): the config is the one statement of them; `init units` renders the service from it, and `doctor` checks the files against it | required | `["claude-token", "gh-token", "signing-key", "ssh-<alias>"]` |
| `deploy_keys` | `"<owner>/<repo>" = "<alias>"`: the deploy key of each repository of the build, and the host alias its git remote and the template's `.ssh/config` use. **Decided** (the owner, 2026-11-26): exactly one key per repository (the build's and each `[content_repositories]` one, compared exactly, case included); an alias serves one repository only, since GitHub accepts a deploy key on one repository only; the `ssh-<alias>` entries of `credentials` are exactly these aliases. `setup` fills in every key's commands from it, and `doctor`'s `deploy key <repo>` row connects through the alias named here | required | the four repositories, aliases `blazor`, `package-format`, `agents`, `provenance` |
| `read_only_binds` | `"<target>" = "<source>"`, the target absolute: root-owned folders bound read-only into the home (`BindReadOnlyPaths=`), for a tool that insists on finding something in the home | required (may be empty) | `{}` |
| `playwright_browsers_path` | the root-owned folder of Playwright's browsers, set as `PLAYWRIGHT_BROWSERS_PATH` in the session's unit (an `Environment=` line), so every process of the session sees it. **Decided** (the owner, 2026-12-02): it left the template's `env`, which holds no `env` name. Absolute and clean, only letters, digits and `. _ / -`, outside the build user's home and outside what the session's unit hides (`/run`, `/tmp`, …). The root step at every session and `doctor`'s `playwright browsers` row refuse it unless the folder, every folder above it and everything in it are root's and not writable by group or others, so no session can plant a browser binary a later one runs; a link in it passes only when its text stays inside the folder (an absolute text starting with it, with no `.` or `..`; a relative one holding `..` only as its leading parts, which never climb above it; `a/../b` is refused even when it resolves inside) and it resolves inside the folder. `init config ask` asks whether the build runs Playwright (yes or no, no default) and, on yes, this path | optional: absent, the variable is not set at all | `"/opt/ms-playwright"` |

- **Each `binds` folder and each `read_only_binds` target must be a folder directly in the build
  user's home** (`/home/builder/Projects`, not `/home/builder/Projects/x` or `/home/builder/.cache/x`), **not starting with `.`**.
  systemd makes the folders on the way to a mount point in the session's empty home `root:root
  0755`, where the session could write nothing (seen in the container test, 2026-11-24), and
  configuration lives in dot folders, which must never persist.
- `binds` must not nest; read-only targets must not nest or overlap a bind. A read-only source must
  be absolute, without `.` or `..`, and outside the build user's home; the root step checks at each
  session that it, and every folder above it, is root's, not writable by group or others, and not a
  link.
- **No template link may reach a persistent folder** (**Decided**, plan 3c build, 2026-11-24): a link in the template whose
  text leads into a `binds` folder or a read-only target, or to a folder above one, is refused
  ([06](06-safety.md#the-template-and-its-checks)).
- **Caches and toolchains** are pointed at root-owned folders outside the home, not bound under
  `~/.cache`: Playwright's browsers through `playwright_browsers_path` above (**Decided** (the owner, 2026-12-02): never in the
  template's `.claude/settings.json` `env`, which holds no `env` name since 0.2.0,
  [06](06-safety.md#the-template-and-its-checks)), or NuGet's fallback folder in the template's
  `NuGet.Config` (the setting's name is *to verify*). A session's own cache in its home is writable and vanishes.

### `[notify]`

**Decided (B4):** notifications are a required choice: a topic, or none on purpose.

| Key | Meaning | Default |
|---|---|---|
| `method` | `"ntfy"` or `"none"` | required |
| `ntfy_topic` | the topic, when `method = "ntfy"` | required then |
| `ntfy_server` | the ntfy server, when `method = "ntfy"` | required then (`"https://ntfy.sh"` for the public one) |
| `silent_hours` | a notification when the driver has written no log line for this many hours (**Decided**, 2026-11-23, [04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area)); a positive whole number, when `method = "ntfy"`; not while the driver waits out a failed session it announced (`driver.json`'s `waiting`; 0.2.0, Task 11), the silence counting again from the wait's end | required then |

The topic is a shared secret: anyone who knows it can read the notifications. The file is readable
by the build user, which is acceptable; notifications carry no secrets.

### `[doctor]`

| Key | Meaning | Default |
|---|---|---|
| `checks` | extra checks for this build: each a `name`, a `command` run as the build user through `/usr/bin/sh -c`, in the session's fresh home, within 15 seconds (exit 0 passes), and a `fix` to print when it fails ([04](04-commands.md#factoryctl-session)). Since 0.2.0 (Task 15, review C9) the driver reads the names back after each session ([the login check](04-commands.md#the-login-check)), and they reach events and notices, so a `name` is 1 to 40 characters of `a-z`, `0-9` and `-`, unique, and never one of factoryctl's own rows (`signing`, say); a `fix` is one line, with no control character | required (may be empty) |

M39 would list the Playwright browser here: the server cannot download it, so a missing browser
blocks step 6 of the runbook ([m39-run-lessons](../reference/m39-run-lessons.md#verification-on-the-server)).
Since plan 3c the browser is a root-owned folder outside the home (`/opt/ms-playwright` below);
since 0.2.0 `[home] playwright_browsers_path` names it, and the session's unit sets it as
`PLAYWRIGHT_BROWSERS_PATH` (**Decided** (the owner, 2026-12-02)), so a `[doctor] checks` command, which runs with the
service's environment, sees it too. The check below names the folder itself.

### `[paths]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `state` | the driver's state folder, in the driver user's home | required, absolute, inside the driver user's home | `"/home/driver/.local/state/factoryctl"` (M39: `~/m39-build-logs` and `~/m39-build.stop`) |

**Decided (2026-11-23): the state folder is this setting, not `XDG_STATE_HOME`.** Every command
(`run`, `stop`, `log`, `watch`, `status`) and the driver's systemd service read the same answer
from the root-owned config, whatever shell or service runs them. An environment variable is set
per process, and services do not read `~/.profile` or `~/.bashrc`: a `stop` typed in a shell whose
`XDG_STATE_HOME` differed from the service's would write a stop file the driver never sees. To stay
in line with XDG, `init` suggests the XDG default under the driver's declared home (`/home/driver/.local/state/factoryctl`), and `doctor` warns
when the driver user's `XDG_STATE_HOME` is set and the configured folder is not under it
([04](04-commands.md#factoryctl-doctor-build)).

## The M39 build as a config

```toml
# /etc/factoryctl/builds/m39.toml
format = 2

[accounts]
build = { user = "builder", home = "/home/builder" }
driver = { user = "driver", home = "/home/driver" }

[build]
title = "Milestone 39: specVersion 31"
repository = "Consultologist/Consultologist-Blazor"
checkout = "/home/builder/Projects/Consultologist-Blazor"
worktrees = "/home/builder/Projects/worktrees"
base_branch = "main"
runbook = "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md"

[areas]
ids = ["00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13"]
issue_title_prefix = "M39 build, area {area}:"

[labels]
needs_decision = "needs-decision"

[gate]
owner = "<owner>"
session_account = "<session-account>"
required_checks = ["test"]
accepted_conclusions = ["success", "skipped", "neutral"]
merge_method = "merge"
check_minutes = 120

[tamper]
folder_links = "refuse"
submodules = "refuse"

[protected]
extra = []

[guard]
forbid_commands = ["az"]
plugins = ["superpowers@claude-plugins-official"]

[sessions]
max_sessions = 8
wait_minutes = 60
limit_wait_hours = 192
claude_args = []

[home]
credentials = ["claude-token", "gh-token", "signing-key", "ssh-blazor", "ssh-package-format", "ssh-agents", "ssh-provenance"]
deploy_keys = { "Consultologist/Consultologist-Blazor" = "blazor", "Consultologist/consultologist-package-format" = "package-format", "Consultologist/consultologist-agents" = "agents", "Consultologist/consultologist-provenance" = "provenance" }
binds = ["/home/builder/Projects"]
read_only_binds = {}
playwright_browsers_path = "/opt/ms-playwright"

[content_repositories]
"Consultologist/consultologist-package-format" = "/home/builder/Projects/consultologist-package-format"
"Consultologist/consultologist-agents" = "/home/builder/Projects/consultologist-agents"
"Consultologist/consultologist-provenance" = "/home/builder/Projects/consultologist-provenance"

[notify]
method = "ntfy"
ntfy_topic = "<a topic nobody can guess>"
ntfy_server = "https://ntfy.sh"
silent_hours = 6

[doctor]
checks = [
  { name = "playwright-browser", command = "ls -d /opt/ms-playwright/chromium_headless_shell-*", fix = "copy it from the laptop into /opt/ms-playwright, root-owned ([home] playwright_browsers_path): scripts/copy-playwright-browsers.sh in vps-setup" },
]

[paths]
state = "/home/driver/.local/state/factoryctl"
```

The integration branch, the area branches and the three derived labels take their defaults.

## Validation (proposed)

- Required keys present, unknown keys refused.
- `format = 2` (since 0.2.0, which added `[sessions] limit_wait_hours` and `[gate]
  session_account`). A `format = 1` config, 0.1.0's, is refused with one message naming those two
  keys and `format = 2` ([08](08-distribution.md#upgrading-from-010-to-020)).
- `[areas] ids` not empty; each id and the build name match `[A-Za-z0-9][A-Za-z0-9._-]*` (they
  become file names).
- An area id does not end in `.lock`, hold `..`, or equal `HEAD`: git renames such a worktree's
  admin folder.
- Area ids unique; `--from` must name one of them.
- Every pattern that should hold `{area}` does.
- One issue per area (0.2.0, decision 17): the character after each `{area}` of
  `issue_title_prefix` is there and is not a letter, digit, `_` or `-`; and no area's expanded prefix
  is a prefix of another's (area `1`'s `Area 1` and area `10`'s `Area 10`).
- `[gate] session_account` is a GitHub login (1 to 39 letters, digits and single hyphens, neither
  first nor last) and not `[gate] owner` in any letters.
- The integration branch is not the base branch.
- `required_checks` is not empty: a gate that requires no check would merge on an empty list.
- `[accounts]` has `build` and `driver` and no other role; the users are valid names, different,
  and neither is root; the homes are absolute, different, neither inside the other, and neither is
  `/` or `/root`.
- `claude_args` refuses anything that would override the safety flags (B8): `--bare` (0.2.0, Task
  12: by the plan, bare mode does not read `CLAUDE_CODE_OAUTH_TOKEN`, *to verify*; refused either
  way), `--settings`,
  `--setting-sources`, `--permission-mode`, `--dangerously-skip-permissions`,
  `--allowedTools`/`--disallowedTools`, `--mcp-config`, `--strict-mcp-config`, `--add-dir`, `-p`,
  `--output-format` and `--input-format` (0.2.0, Task 16, B11: the owner's unread rulings come on
  `claude`'s standard input as text), in any spelling (`--x=y` and `--x y`).
- `ntfy_topic` and `ntfy_server` are set exactly when `method = "ntfy"`.
- `silent_hours` at least 1, required with `ntfy`, refused with `none`.
- `checkout` and `worktrees` not inside one another, either way, nor equal.
- `checkout` and `worktrees` should be real paths: no component a link. The config loader does
  not refuse a link there; `doctor`'s `checkout paths` row reports it. A link there may make the
  tamper check refuse every session after the first worktree is made (*to verify*).
- `[home]` as above: each bind and read-only target directly in the home, not a dot folder, none
  nesting; `checkout`, `worktrees` and the content repositories inside a bind.
- Each `[guard] plugins` entry is `<plugin>@<marketplace>`, both parts non-empty, letters, digits
  and `._-` only.
- `[home] credentials` holds `claude-token`, `gh-token`, `signing-key` and at least one
  `ssh-<alias>`, every id is a valid credential id, and none appears twice.
- A config written before plan 4c does not load until it gains `[home] deploy_keys` (and the
  matching `ssh-<alias>` entries in `[home] credentials`).
- `[home] deploy_keys` names exactly the build's repositories, one key each (**Decided**, plan 4c
  build; `check_deploy_keys`). Each alias is a valid `ssh-<alias>` credential id (letters, digits
  and `._-`, not starting with `.`, not a name ssh reads in `~/.ssh`) and serves one repository;
  and `credentials` holds exactly the `ssh-<alias>` ids of those aliases. The refusals say, in turn:
  - `home.deploy_keys: "<repo>" is not the build's repository or one of [content_repositories]; remove it`;
  - `home.deploy_keys: "<alias>" (for "<repo>") is not a host alias: letters, digits and ._- only, not starting with ., and not a name ssh reads in ~/.ssh`;
  - `home.deploy_keys: "<alias>" serves both "<other>" and "<repo>"; GitHub accepts a deploy key on one repository only`;
  - `home.deploy_keys has no key for "<repo>": add "<repo>" = "<alias>", one deploy key per repository`;
  - `home.credentials: "ssh-<alias>" is no home.deploy_keys alias; add its repository there, or remove it`;
  - `home.credentials lacks "ssh-<alias>", the deploy key of "<repo>"`.
- Every path is absolute: `checkout`, `worktrees`, the content repositories, `binds`, the
  read-only targets and sources, and `state`. A value starting `~` is refused (`<key>: "~/x"
  starts with ~; write the absolute path`), and so is a relative one. The rules above that
  used a home use the declared one: `binds` and the read-only targets directly in the build
  account's home, `checkout`, `worktrees` and the content repositories inside a bind, `state`
  inside the driver account's home. (Commands in `[doctor] checks` are shell commands run in a
  session, not config paths: `~` stays valid there.)

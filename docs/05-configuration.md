# 05 Configuration

**Decided:** every build-specific value lives in a per-build config file; the structure below was
agreed. **Decided (2026-11-21 review, C3, C4, C6):** only extra protected paths are configurable;
the config names the build user; a setting has a default only where it follows from the build's
name, and every other setting is required (an empty list is a choice, a missing key is refused).
**Proposed:** the format (TOML), the location, the exact keys.

**Format 3 (0.3.0). Decided (owner, 2026-12-17, 0.3.0).** The format changes once, with every new
setting of 0.3.0 in it: each repository's deploy key sits beside the repository (`[build]
deploy_key`, and `deploy_key` in each `[content_repositories]` table), `[home] credentials` and
`[home] deploy_keys` are gone, and seven settings are new. A config of format 1 or 2 is refused, with
one message that names every change; **it is converted by hand**, in the steps of
[Converting a format 2 config](#converting-a-format-2-config). The three commands that edit a
config, `add area`, `add plan` and `add protected`, are in
[04](04-commands.md#factoryctl-add-areaplanprotected-build).

Every setting of format 3 acts from 0.3.0 on. The settings on approved plans, the owner's issues
and the base branch (`[build] stop_on_base_change`, `[areas] issues_by`, `plans_by`,
`stop_on_plan_change` and `[areas.plans]`) act as their rows below say
([03](03-build-model.md#one-area-start-to-finish), [06](06-safety.md#approved-plans));
`factoryctl runbook` prints the steps that fit `issues_by` and `plans_by`, and `doctor` has the rows
`plans`, `area issues` and `base changes` ([04](04-commands.md#factoryctl-doctor-build)). The guard
refuses a `Skill` call naming one of `[guard] skills_refused`, and the prompt's paragraph on a
skill's choices comes from `[sessions] stop_on_skill_choice`
([06](06-safety.md)). factoryctl's own settings, the same for every build, are in a file of their
own ([below](#the-tools-own-settings)).

**Several builds installed, one running at a time (Decided, the owner, 2026-12-22, 0.4.0, #80,
#85; 0.2.0 to 0.3.0 allowed one config per server).** `/etc/factoryctl/builds` may hold several
configs, counted as every loader counts them: each `*.toml` (a `.bak` file or a `README` is not a
config; a hidden `*.toml` is refused). One build runs at a time, through a server lock
([04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area)).

**Builds apart (choice 8).** Two builds share no account, no group between one's build user and the
other's driver user, no folder and no repository. Refused across configs: a build user or driver
user shared by two builds; one build's driver user as another's build user (by name, and by user id
where the accounts can be looked up); a build user sharing a group with another build's driver user,
`factoryctl-drivers` included; overlapping folders (one inside the other: the checkout, the worktrees
folder, the content checkouts, the template, the home's binds); the same main repository; and a
repository shared by two builds, main or content (GitHub's names, letter case ignored). `run`, the
root step, `doctor` (row `builds apart`) and `init accounts` refuse with the same words, naming both
configs and the keys, never a user name: "the configs A.toml and B.toml clash: … change one of the
two configs".

**Every config must be readable, and load.** `run`, the root step, the session's wrapper, `doctor`,
`init` and `add` read every config in the folder to keep the builds apart, so another build's config
that cannot be read or does not load stops every other build: `run` exits 3, a running driver stops
before its next session with `builds_clash`, naming the file. Configs are installed `0644` by
`init`; one made unreadable to the driver user or the build user (`0600 root`, for one) does this.
**The guard is the exception (choice 2):** it reads only its own build's config, so another build's
config, bad or new, never changes a running session's guard.

**A config changes only when no build runs:** the guard applies the running session's own build's
config alone, so that build's config moved out or swapped under a running session refuses its every
call, and the driver stops for the owner before its next session. A config is not added, removed or
changed while another build runs either: a clash or an unreadable config found mid-run stops the
running build (`builds_clash`).

**A release that drops a tested Claude Code version** makes every config naming it fail to load:
that build's guard refuses every call, and every other build stops with `builds_clash`, naming the
config, until it names a version the release lists ([`[sessions]`](#sessions)). Read the release's
notes before an upgrade. A warning before that happens is a later release's
([`TODO/2026-12-25-0.4.0-plan-3-carried.md`](../TODO/2026-12-25-0.4.0-plan-3-carried.md)).

## Where the files live

| File | Owner and mode | Holds |
|---|---|---|
| `/etc/factoryctl/builds/<build>.toml` | root, `0644`, readable by every build's driver user and build user (each reads every config, as said above) | one build's config; several may be installed (0.4.0); written by `factoryctl init config ask` or `init config file` (plan 4b) |
| `/etc/factoryctl/factoryctl.toml` | root, `0644`, not writable by group or others, nor its folders | **0.3.0, #94:** factoryctl's own settings, the same for every build: the session logs' limits and the journal's ([below](#the-tools-own-settings)); written by `sudo factoryctl init tool`. Read by `run` (before each clean-up again), the root step and `doctor`, so the driver user must be able to read it |
| `/etc/systemd/journald@factoryctl.conf` | root, `0644` | **0.3.0, #94:** the journal namespace `factoryctl`'s settings, the stricter of `[journal]` and the server's own limits, written by `init tool` ([07](07-build-server.md#the-root-steps-record)) |
| `/usr/lib/systemd/system/systemd-journald@factoryctl.socket.d/factoryctl.conf` | root, `0644`; the package's | **0.3.0, #94:** the namespace's sockets root's alone (`SocketMode=0600`) and kept open (`StopWhenUnneeded=no`) |
| `/usr/lib/systemd/system/systemd-journald-varlink@factoryctl.socket.d/factoryctl.conf` | root, `0644`; the package's | **0.4.0, #130:** the namespace's varlink socket root's alone (`SocketMode=0600`) |
| `/var/log/journal/<machine-id>.factoryctl/` | systemd's | **0.3.0, #94:** the root step's decisions, the official record (`sudo journalctl --namespace=factoryctl`; a plain `journalctl` does not show them) |
| `/etc/factoryctl/claude-code/` | root, `0755` | the builds' managed settings folders; made by the package (a creation-only `tmpfiles.d` line, 0.2.0) |
| `/etc/factoryctl/claude-code/<build>/managed-settings.json` | root, `0644`, its folder root `0755` and **its folder's only entry** | the build's own Claude Code managed settings: the `PreToolUse` hook running `/usr/bin/factoryctl guard <build>` (naming the build, 0.4.0), the reviewed keys and this build's `[guard] plugins`. The build's session unit mounts the folder read-only over `/etc/claude-code`, so only its sessions see it ([06](06-safety.md#5-the-sessions-read-only-trusted-settings); 0.2.0, Task 7). Written by `factoryctl init settings <build>`, which keeps the key order of a file it merges into; numbers may still be reformatted (a number is written as the JSON library prints it) |
| `/etc/claude-code/managed-settings.json` | the server's, not factoryctl's | every other account's Claude Code reads it; factoryctl's sessions never see it. `doctor`'s `old settings` row warns while it still holds the guard's hook (0.1.0 wrote it), and nothing removes it for the admin |
| `<state>/<build>/driver.log` | driver user | the events, one JSON object per line ([04](04-commands.md#factoryctl-events-build)) |
| `<state>/<build>/driver.json` | driver user | what the driver is doing: the run, its mode, the area and session, `last_exit`; from 0.2.0 (Task 11) `waiting` (why it is waiting out a failed session: `usage_limit`, `service`, `account`, from Task 15 `github`; or `null`) and `wait_until` (when that wait ends, or `null`), both optional in an older file |
| `<state>/<build>/logs/area-<area>-<YYYYMMDDTHHMMSSZ>.jsonl` | driver user | one session's log |
| `<state>/<build>/stop` | driver user | the stop file |
| `<state>/<build>/sessions.toml` | driver user | sessions used **and granted** per area, across runs (B2); from 0.2.0 (Task 11) also `waited_minutes` (the minutes charged to the area's waits on limits, outages and sign-in retries) and `wait_granted_minutes` (`grant wait`'s), each omitted when 0, so a 0.1.0 file still loads; from 0.3.0 also `integration_at_start`, the integration branch's newest commit recorded before the area's first session, which bounds how far behind its worktree may be ([06](06-safety.md#6-the-tamper-check-before-every-session)), and at the top `starts_recorded = true` once any area has one (an area with sessions from before then is marked `"unrecorded"` and recorded at its next session) |
| `<state>/<build>/usage.json` | driver user, `0600` | **0.3.0, #82:** each session's tokens and cost, one entry per session as it ends, with its area, number and run, `null` when unknown ([04](04-commands.md#tokens-and-cost)). Beside `sessions.toml`, never in `logs/`, so the figures stay when the logs are deleted. Advisory: a file that cannot be read or written is noted and stops nothing |
| `<state>/<build>/sessions.toml.lock` | driver user | held while the driver, `grant sessions` or `grant wait` updates the counts |
| `<state>/<build>/accept-config` | driver user | `accept config`'s request (`nonce <hex>`, and `staged <hash>` when it accepts a staged copy), removed after the next session |
| `<state>/<build>/home-next/` | driver user, `0700` | the staged copy of the template, made by `stage config` for the owner to edit, removed by the driver once the root step installed it ([04](04-commands.md#factoryctl-stage-config-build)) |
| `<state>/<build>/from` | driver user | `run background --from`'s area, read and removed by the service |
| `<state>/<build>/comments.json` | driver user, `0600` | **0.2.0, Task 14:** per unbuilt area, its issue's number and the owner's comments as last seen (id, full text, `lastEditedAt`, edit ids, read or not), and the deletion events the owner accepted ([06](06-safety.md#rulings)). **It must not be lost:** without it every owner comment is unread again and every edit and deletion in GitHub's history is checked anew (a long history may then pass Task 16's limit). A file that cannot be read or saved stops the run for the owner. A build is not upgraded in the middle of an area |
| `<state>/<build>/plans.json` | driver user, `0600` | **0.3.0, with `plans_by = "owner"`:** per area, by SHA-256, the approved plan last given to a session (saved before that session is counted, with the session's number), last read (from a receipt), and last accepted with `accept plan`, and whether a plan given since a replacement is still unread ([06](06-safety.md#approved-plans)). A file that cannot be read stops the run, and the gate merges nothing. Without it, an area that already had sessions counts its plan as replaced, and nothing counts as read |
| `<state>/<build>/after-session.json` | driver user, `0600` | **0.2.0, Task 14:** the snapshot of the owner's comments taken before a session and that session's exit, for the step after it ([03](03-build-model.md#after-a-session)); cleared once the step is done, kept when the driver ended the session or died |
| `/run/user/<driver uid>/factoryctl/<build>.lock` | driver user | held while a driver runs, so a second `run` of the same build refuses (B5). **Decided (2026-11-23):** in the driver user's runtime folder (the place `XDG_RUNTIME_DIR` names), not in `<state>`; see below |
| `/run/factoryctl-drivers/server.lock` | root, `0660`, group `factoryctl-drivers`, in a root folder `1770` of that group | **0.4.0, #80:** the server lock, held by the running build's `run`, so one build runs at a time; made at every boot and every `systemd-tmpfiles --create` by the package's `tmpfiles.d`. The build name written in it is for display only ([04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area)) |
| `/opt/factoryctl/claude/<version>/usr/bin/claude` | root, `0755`, every folder root's and not writable by group or others | **0.4.0, #86:** a Claude Code version unpacked from Anthropic's package, one per version the installed builds name in `[sessions] claude_version`; each build's session unit binds its own over `/usr/bin/claude`; `factoryctl setup <build>` prints how to unpack it ([07](07-build-server.md#claude-code)) |
| `/etc/systemd/system/factoryctl-session-<build>.socket` and `factoryctl-session-<build>@.service` | root, `0644` | the build's session socket and service, written by `factoryctl init units` (plan 4b), rendered from the config as `doctor` renders them ([07](07-build-server.md#the-session-service)); the admin then runs `daemon-reload` and enables the socket (printed by `setup`, plan 4c) |
| `/var/lib/factoryctl/<build>/` | root, `0700` | the folder of the build's baseline, made by the root step if missing |
| `/var/lib/factoryctl/<build>/baseline.json` | root, `0600` | the baseline fingerprint of the build user's configuration (the template, and the `.git` of every repository in the persistent folders) and the nonce of the accept request it was accepted with, format 3 (since 0.2.1), written atomically by the session service's root step ([06](06-safety.md#the-root-steps-decision)) |
| `/etc/factoryctl/templates/<build>/` | root; folders `0755`, files `0644` (`0755` where executable) | the template every session's home is filled from: a home folder's contents, no secret; installed by the root step from a staged copy, or edited by an admin ([06](06-safety.md#the-template-and-its-checks)); **not written by `init`** (**Decided**, the owner, 2026-11-26): `setup` (plan 4c) prints `stage config` then `accept config` |
| `/etc/factoryctl/credentials/<build>/` | root:`factoryctl-drivers`, `0710`; files `0600` root (**Decided**, D10, the owner, 2026-11-26, replacing `0700`: [06](06-safety.md#8-secrets-stay-out-of-the-sessions-reach)) | `claude-token`, `gh-token`, `signing-key`, `ssh/<host-alias>`: loaded into each session by systemd (`LoadCredential=`, [07](07-build-server.md#the-sessions-home-and-its-credentials)); no other kind, and no alias ssh reads in `~/.ssh` by name (`id_rsa`, `id_ecdsa`, `id_ecdsa_sk`, `id_ed25519`, `id_ed25519_sk`, `id_dsa`, `config`, `known_hosts`, `known_hosts2`, `authorized_keys`, `authorized_keys2`, `rc`, `environment`) (**Decided**, plan 3c build, 2026-11-24). `init credentials` makes the folders: `/etc/factoryctl/credentials/` (the parent), this folder and `ssh/`, all root `0710`, group `factoryctl-drivers` (D10), and never a file; an existing folder with another mode or group is changed only after it asks (the ids are worked out from the config's deploy keys, [below](#home)) |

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
| `format` | the config format | required, must be `3` (0.3.0). A format 1 or 2 config is refused, never misread: see [Converting a format 2 config](#converting-a-format-2-config) |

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
| `deploy_key` | **0.3.0.** The host alias of this repository's deploy key: the file `ssh/<alias>` of the build's credentials, `IdentityFile ~/.ssh/<alias>` in the template's `.ssh/config`, and the host the checkout's `origin` uses. It moved here from `[home] deploy_keys` | required | `"blazor"` |
| `worktrees` | where area worktrees go (the runbook tells sessions; the guard, the tamper check, `doctor` and `status` read it) | required | `"/home/builder/Projects/worktrees"` |
| `base_branch` | the branch the integration branch starts from, and which the owner merges into | required | `"main"` |
| `stop_on_base_change` | **0.3.0.** A boolean. Before an area's first session (none counted for it yet), the driver looks for protected files that changed on the base branch since the commit where the two branches meet (their merge base, on GitHub) and that differ now between the base and the integration branch; the files named in `[areas.plans]` are left out. `true`: the run stops (`base_changed`) until the owner brings the base branch in ([03](03-build-model.md#bringing-the-base-branch-into-the-integration-branch)); `false`: the files are logged (`base_changed`, notified), and the run goes on. An area is never stopped in the middle. The name says what `true` does | required | `false` |
| `integration_branch` | where areas merge | `"{build}-build"` | `"m39-build"` |
| `runbook` | path in the repository | required | `"docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md"` |

### `[areas]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `ids` | the areas, in order | required | `["00", "01", …, "13"]` |
| `branch` | an area's branch; it must hold `{area}`, and since 0.4.0 (#121) no `/`: it names the area's worktree folder, one level under `[build] worktrees`, where its sessions start, and git names a worktree's admin folder after the last part of its path | `"{build}-area-{area}"` | `"m39-area-{area}"` |
| `issue_title_prefix` | an area issue's title starts with this; the character after `{area}` must be there and not a letter, digit, `_` or `-`, and no area's prefix may begin another's (0.2.0, decision 17: one issue per area) | required | `"M39 build, area {area}:"` |
| `issues_by` | **0.3.0.** Who files the areas' issues: `"owner"` (an unbuilt area starts, and merges, only when `[gate] owner` created its issue: without one the run stops before a session is counted, `issue_missing`) or `"session"` (as in 0.2.2). The words name who acts, so they are not a boolean | required | `"session"` |
| `plans_by` | **0.3.0.** Who writes the areas' plans: `"owner"` (each session of an area is handed the plan the owner approved for it, in `[areas.plans]`, leaves a receipt naming its hash, and the gate merges only once a session read it, [06](06-safety.md#approved-plans)) or `"session"` (each session writes its own, as in 0.2.2) | required | `"session"` |
| `stop_on_plan_change` | **0.3.0.** A boolean: `true`, the run stops (`plan_changed`) when the owner replaces a plan after its area's sessions began, until `factoryctl accept plan`; `false`, the next session is given the new plan and told that it changed (`plan_changed`, an event) | **only with `plans_by = "owner"`**, where it is required; refused with `"session"` | (not set) |

**Decided (owner, 2026-12-17, 0.3.0).** `issues_by` and `plans_by` are words because they name who
acts; the three `stop_on_…` settings (`[build] stop_on_base_change`, `[areas] stop_on_plan_change`,
`[sessions] stop_on_skill_choice`) are booleans because their name says what `true` does. The older
`folder_links` and `submodules` keep their words (decided 2026-11-23), since `true` would not say
what happens. The author never decides whether an area is built: that stays the built label with a
merged pull request, whoever filed the issue.

### `[areas.plans]`

**Decided (owner, 2026-12-17, 0.3.0).** The plans the owner approved,
one entry per area, **only with `plans_by = "owner"`**: the table is required then (it may be empty:
the plans are added later, with `add plan`, as areas come up) and refused with `"session"`. Only an
unbuilt area needs an entry, so a build may start while later plans are still being written.

```toml
[areas.plans]
"02" = { path = "docs/plans/area-02.md", sha256 = "<64 hex digits>", commit = "<40 hex digits, optional>" }
```

| Key | Rule |
|---|---|
| the entry's name | one of `[areas] ids` |
| `path` | the plan's file on the base branch, relative to the repository's root: no empty, `.` or `..` part, no `/` at either end, no `*`, no control character; not the build's runbook; **no other area's plan** (each area has its own file) |
| `sha256` | the SHA-256 of the file's bytes, 64 lower-case hex digits, as `sha256sum` prints them |
| `commit` | optional: the base branch's commit the plan was read at, 40 lower-case hex digits. `add plan` records it |

The loader does not read GitHub, so it cannot tell that the path is a file; `add plan` does (it
refuses a folder, a symbolic link, a submodule, an empty or non-UTF-8 file, and one too large to send
to a session). Every path here joins the build's protected paths, so the guard, the gate and the
tamper check cover it, with nothing to list in `[protected] extra`.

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
| `skills_refused` | **0.3.0.** Skills a session may not use: the guard refuses a `Skill` call naming one ([06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook)), each a name as Claude Code gives it: `<plugin>:<skill>`, `<skill>`, or `<folder>/<folder>:<skill>` for a skill of a folder in the repository (one or more folders before the `:`); each part letters, digits and `._-` only, and no part `.` or `..` (the guard refuses a skill so named whatever the list holds, so such an entry could never act; 0.3.0, final review); none twice. Matched with letter case folded; a bare name that equals the part after the `:` of a listed skill is refused too, in case Claude Code accepts the short form, and a listed bare name refuses that skill of every plugin and folder | required (may be empty) | `[]` |

### `[sessions]`

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `max_sessions` | sessions per area before giving up (exit 4), **counted across runs** (B2): a restart does not reset it | required | `8` (counted per run) |
| `wait_minutes` | pause after a failed session that named no limit, outage or sign-in failure; the fallback wait after one is `max(wait_minutes, 15)` minutes (0.2.0, Task 11) | required | `60` (30 was the script's default; 60 was used) |
| `limit_wait_hours` | **0.2.0 (Task 11):** the most one area may wait on usage limits, outages and sign-in retries, **in all, across every run**, counted sessions' waits included: a whole number of hours from 1 to 720 ([03](03-build-model.md), point 4; [06](06-safety.md#failed-sessions-and-the-cap-on-waiting)) | required | `192` (8 days: a weekly limit, with room) |
| `claude_args` | extra arguments for `claude -p` (for example a model); never `--effort` (below) nor a bare `--` | required | `[]` |
| `effort` | **0.4.0 (#123).** The sessions' effort level, passed as `claude -p … --effort <level>` with factoryctl's own flags, before `claude_args` (which may hold neither `--effort` nor a bare `--`): `"low"`, `"medium"`, `"high"`, `"xhigh"` or `"max"` (the levels `claude --help` lists on 2.1.330). Left out, the server's `[sessions] effort` in [factoryctl's own settings](#the-tools-own-settings) applies; the build's wins when both are set. With neither, `run` and `doctor` (`config`) refuse, naming both keys, and the session service refuses every session; no level is filled in | the server's | not set (M39's driver passed no `--effort`) |
| `claude_version` | **0.4.0 (#86, choices 4 to 7).** The Claude Code version the build's sessions run, exactly as `claude --version` reports it and as `factoryctl version` lists it: only a version this factoryctl was tested with loads, equal as a string (`2.1.330`; not `2.1`, `2.1.330-1`, `latest` or `2.1.331`). That version is unpacked from Anthropic's package into `/opt/factoryctl/claude/<version>/` (`factoryctl setup <build>` prints how; [07](07-build-server.md#claude-code)), and the build's session unit binds its program, `/opt/factoryctl/claude/<version>/usr/bin/claude`, read-only over `/usr/bin/claude`, so every `claude` a session runs, a nested one too, is that version. `run`, the driver before every session, `doctor` and the session's wrapper check it, and each `session_started` names it. Two builds may name different versions. **No default** (choice 7), not even from factoryctl's own settings: a format 3 config with `[sessions]` but no `claude_version` is refused by name, pointing at [08's upgrade step](08-distribution.md#upgrading-from-030-to-040). An untested version makes the config fail to load, so its guard refuses every call and every other build stops with `builds_clash` until it is changed (the top of this page). **Changing it** (choice 6) is a config edit, the new version unpacked, then `sudo factoryctl init units <build>` and `sudo systemctl daemon-reload`, between runs, before the next `run` ([08](08-distribution.md#upgrading-from-030-to-040)) | required, no default | not set (M39 ran the server's one Claude Code) |
| `stop_on_skill_choice` | **0.3.0.** A boolean, the prompt's last paragraph ([04](04-commands.md#factoryctl-session)). When a skill asks a session for a choice or an approval, the session first follows the rulings, the plan and the runbook; where they say to stop it records a block; otherwise `false`: it takes the skill's recommended choice and records it in the pull request, and `true`: it records a block | required | `false` |

`max_sessions` is counted in the driver's state. To give an area more sessions after exit 4, the
owner runs `factoryctl grant sessions <build> <area> --count <n>` (**Decided**, question 20, in the sentence form of 2026-11-22), so the extra sessions are a deliberate
choice that the log records. What an area may still wait is `limit_wait_hours × 60 +
wait_granted_minutes − waited_minutes` minutes, never below 0, in whole minutes (a part of a minute
is charged as a whole one); after an exit 4 with `wait_used_up`, `factoryctl grant wait <build>
<area> --hours <n>` gives it more, and `grant sessions` does not change it.

### `[content_repositories]`

**Changed in 0.3.0 (Decided (owner, 2026-12-17, 0.3.0)): a table per repository,** holding its
checkout and its deploy key's alias together. Repositories the build also changes, each with its
checkout (the build user's, absolute) and the host alias of its deploy key. Sessions push their own
integration branch there directly (M39: `m39-build` in three contract repositories). factoryctl
does not gate them; the guard and `doctor` know them ([06](06-safety.md)). Required: an empty table
means none.

```toml
[content_repositories]
"<owner>/<name>" = { checkout = "/home/<builder>/Projects/<name>", deploy_key = "<alias>" }
```

| Key | Rule |
|---|---|
| the entry's name | `owner/name`, each part letters, digits and `._-`. **Not the build's own repository**, which has `[build] deploy_key`; and two names that differ only in letter case are one repository on GitHub, so they are refused |
| `checkout` | absolute, inside a `[home] binds` folder |
| `deploy_key` | a host alias, by the rules below |

**Deploy keys, one per repository (Decided, 2026-11-26; moved with its repository in 0.3.0).** The
build's `deploy_key` and each content repository's are host aliases: letters, digits and `._-`, not
starting with `.`, not a name ssh reads in `~/.ssh` by name (`id_rsa`, `id_ecdsa`, `id_ecdsa_sk`,
`id_ed25519`, `id_ed25519_sk`, `id_dsa`, `config`, `known_hosts`, `known_hosts2`, `authorized_keys`,
`authorized_keys2`, `rc`, `environment`), and **no alias serves two repositories**, since GitHub
accepts a deploy key on one repository only. `setup` fills in each repository's commands from its
alias, and `doctor`'s `deploy key <repo>` row connects through it.

| Name | M39 checkout | M39 `deploy_key` |
|---|---|---|
| `"Consultologist/consultologist-package-format"` | `"/home/builder/Projects/consultologist-package-format"` | `"package-format"` |
| `"Consultologist/consultologist-agents"` | `"/home/builder/Projects/consultologist-agents"` | `"agents"` |
| `"Consultologist/consultologist-provenance"` | `"/home/builder/Projects/consultologist-provenance"` | `"provenance"` |

### `[home]`

**Decided (plan 3c, 2026-11-24; the direct-child rule plan 3c build).** What a session's home keeps:
everything else a session writes there vanishes when it ends
([06](06-safety.md#the-sessions-home-plan-3c)). Every key but `playwright_browsers_path` is required,
with no default. **`credentials` and `deploy_keys` are gone in format 3 (Decided (owner, 2026-12-17,
0.3.0)):** a config that still holds one is refused, and the message says what replaces it.

**The credentials a session loads are worked out,** never listed. In this order: `claude-token`,
`gh-token`, `signing-key`, then `ssh-<alias>` for `[build] deploy_key`, then one for each
`[content_repositories]` entry, by the repositories' names, in the order the table is sorted (byte by
byte, so capitals come before lower case). The config stays the only statement of them, as the decision of 2026-11-26 asked:
`init units` renders the service's `LoadCredential=` lines in this order, `init credentials` lists
the files, and `doctor`'s `credential files` and `units` rows check them against it.

| Key | Meaning | Default | M39 |
|---|---|---|---|
| `binds` | the folders that persist, bound writable into every session's home (`BindPaths=`). The checkout, the worktrees folder and every content repository must lie inside one; every git repository in them has its `.git` fingerprinted | required | `["/home/builder/Projects"]` |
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

## The tool's own settings

**Decided (the owner, 2026-12-17; 0.3.0, #94).** These settings describe the server, not a build, so
they are in a file of their own, `/etc/factoryctl/factoryctl.toml`, root's, checked as a build's
config is: a plain file (not a link), root's and writable by neither its group nor others, nor its
folder or that folder's parent, at most 64 KiB of UTF-8, unknown keys refused. **Required:** without
it `run` refuses to start and the root step refuses every request, each naming `sudo factoryctl
init tool`, which writes it ([04](04-commands.md#factoryctl-init-tool)); no value is filled in.
`format` is this file's own number, apart from the build config's (`factoryctl version --json`
shows it as `tool_config_format`). A limit that is not wanted is left out, since TOML has no
`null`.

```toml
# /etc/factoryctl/factoryctl.toml
format = 1

[logs]                  # session logs
keep_days = 90          # example values
max_megabytes = 1024

[journal]               # the root step's decisions
keep_days = 365
max_megabytes = 64
stop_on_write_failure = false

[sessions]              # 0.4.0, #123; may be left out
effort = "high"
```

| Key | Meaning | Default |
|---|---|---|
| `format` | `1` | required |
| `[logs] keep_days` | a session log is deleted once older than this many days; `0`: none is kept once the whole build is finished (every area in `ids` built), and until then this limit deletes nothing | at least one of the two |
| `[logs] max_megabytes` | the oldest session logs are deleted while a build's logs (`driver.log` counted, never deleted) pass this many megabytes (1024² bytes); `0` as for `keep_days` | at least one of the two |
| `[journal] keep_days` | the journal namespace keeps entries this many days, or the server's limit if that is shorter; `0` is refused (systemd reads an age of `0` as no limit) | left out: the server's alone |
| `[journal] max_megabytes` | the namespace uses at most this many megabytes, or the server's `SystemMaxUse=` if that is smaller; at least 4; `0` is refused (systemd reads a size of `0` as a limit of nothing) | left out: the server's alone |
| `[journal] stop_on_write_failure` | when the journal did not keep the root step's entry: `true` refuses the request (`journal`, the run stops before the session is counted), `false` lets it go on and notifies the owner (`journal_missed`) | required |
| `[sessions] effort` | **0.4.0 (#123).** The effort level of the sessions of every build whose config sets no `[sessions] effort` (the build's wins): `"low"`, `"medium"`, `"high"`, `"xhigh"` or `"max"`. New keys are optional, so `format` stays `1` | left out: each build's config must set its own |

The logs' limits apply to each build apart, as [04](04-commands.md#old-session-logs) says, with
what is never deleted. The journal's limits become `/etc/systemd/journald@factoryctl.conf`, as
[07](07-build-server.md#the-root-steps-record) says: a namespace does not follow the server's
`journald.conf`, so `init tool` takes the stricter of each pair, and since systemd deletes whole
files and starts one a day, an age is right to about a day. A refusal of this file names the file,
the line and column and the kind of error, never a value of it (ruling R21).

## The M39 build as a config

In format 3, the form 0.3.0 reads. `stop_on_base_change`, `issues_by` and `plans_by` are set to what
M39 did (nothing stops for the base branch, and the sessions file their issues and write their
plans); no skill is refused, and a skill's choice is taken and recorded in the pull request.

```toml
# /etc/factoryctl/builds/m39.toml
format = 3

[accounts]
build = { user = "builder", home = "/home/builder" }
driver = { user = "driver", home = "/home/driver" }

[build]
title = "Milestone 39: specVersion 31"
repository = "Consultologist/Consultologist-Blazor"
checkout = "/home/builder/Projects/Consultologist-Blazor"
deploy_key = "blazor"
worktrees = "/home/builder/Projects/worktrees"
base_branch = "main"
stop_on_base_change = false
runbook = "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md"

[areas]
ids = ["00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13"]
issue_title_prefix = "M39 build, area {area}:"
issues_by = "session"
plans_by = "session"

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
skills_refused = []

[sessions]
max_sessions = 8
wait_minutes = 60
limit_wait_hours = 192
claude_args = []
stop_on_skill_choice = false
claude_version = "2.1.330"

[home]
binds = ["/home/builder/Projects"]
read_only_binds = {}
playwright_browsers_path = "/opt/ms-playwright"

[content_repositories]
"Consultologist/consultologist-package-format" = { checkout = "/home/builder/Projects/consultologist-package-format", deploy_key = "package-format" }
"Consultologist/consultologist-agents" = { checkout = "/home/builder/Projects/consultologist-agents", deploy_key = "agents" }
"Consultologist/consultologist-provenance" = { checkout = "/home/builder/Projects/consultologist-provenance", deploy_key = "provenance" }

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

The integration branch, the area branches and the three derived labels take their defaults. The
credentials a session loads are worked out from the three `deploy_key`s: `claude-token`, `gh-token`,
`signing-key`, `ssh-blazor`, `ssh-agents`, `ssh-package-format` and `ssh-provenance`. Note that the order differs from the format 2 example's `[home] credentials`, which listed `ssh-package-format` before `ssh-agents`: that is the case step 3 of the conversion covers.

## A build with the owner's plans

**Decided (owner, 2026-12-17, 0.3.0).** The test build's
shape: the owner files each area's issue and approves each area's plan. `stop_on_plan_change` and
`[areas.plans]` are there because `plans_by` is `"owner"`; the plan's hash and commit are an example,
not a real file's. Areas 00 and 01 are built, so only area 02 has a plan.

```toml
# /etc/factoryctl/builds/fctest.toml
format = 3

[accounts]
build = { user = "builder", home = "/home/builder" }
driver = { user = "driver", home = "/home/driver" }

[build]
title = "factoryctl test build"
repository = "Consultologist/fctest-sandbox"
checkout = "/home/builder/Projects/fctest-sandbox"
deploy_key = "sandbox"
worktrees = "/home/builder/Projects/fctest-sandbox-worktrees"
base_branch = "main"
stop_on_base_change = true
runbook = "docs/BUILD-RUNBOOK.md"

[areas]
ids = ["00", "01", "02"]
issue_title_prefix = "fctest build, area {area}:"
issues_by = "owner"
plans_by = "owner"
stop_on_plan_change = false

[areas.plans]
"02" = { path = "docs/plans/area-02.md", sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", commit = "0123456789abcdef0123456789abcdef01234567" }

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
forbid_commands = []
plugins = ["superpowers@claude-plugins-official"]
skills_refused = ["superpowers:brainstorming"]

[sessions]
max_sessions = 3
wait_minutes = 30
limit_wait_hours = 192
claude_args = []
stop_on_skill_choice = false
claude_version = "2.1.330"

[home]
binds = ["/home/builder/Projects"]
read_only_binds = {}

[content_repositories]
"Consultologist/fctest-content" = { checkout = "/home/builder/Projects/fctest-content", deploy_key = "content" }

[notify]
method = "none"

[doctor]
checks = []

[paths]
state = "/home/driver/.local/state/factoryctl"
```

## Converting a format 2 config

**Decided (owner, 2026-12-17, 0.3.0): by hand.** A `format = 1` or `format = 2` config is refused
before any key is read, with one message that names every change below. Nothing is filled in for
you: each new setting is the owner's to choose. (A converter would be used once and still have to
ask for the new settings; reading both formats would keep two versions of the safety settings.)
`init config file <build> <file>` shows the difference between the installed config and the new
file and asks before it replaces it, and `init config ask` asks the new questions from the start.
A format 1 config also needs the two settings 0.2.0 added (`[sessions] limit_wait_hours` and `[gate]
session_account`, [08](08-distribution.md#upgrading-from-010-to-020)).

Here is a format 2 config, 0.2.2's, as `m39.toml`:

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

Its format 3 form is [the M39 example above](#the-m39-build-as-a-config). The steps, with **no build
running** (a config changes only when no build runs):

1. **Copy the installed config** to a file you can edit, and make these changes in the copy.
   - **`[build]`:** add `deploy_key`, the alias that `[home] deploy_keys` gives the build's own
     repository (`"blazor"` above), and `stop_on_base_change` (`true` or `false`).
   - **`[content_repositories]`:** write each entry as a table, `"<owner>/<name>" = { checkout =
     "<absolute path>", deploy_key = "<alias>" }`, with the alias that `[home] deploy_keys` gave that
     repository.
   - **`[home]`:** remove `deploy_keys` and `credentials`.
   - **`[areas]`:** add `issues_by` and `plans_by` (`"owner"` or `"session"`). With `plans_by =
     "owner"` only, also add `stop_on_plan_change` (`true` or `false`) and the table `[areas.plans]`
     (it may be empty). With `"session"`, leave both out: they are refused.
   - **`[guard]`:** add `skills_refused`, a list of skill names (it may be empty).
   - **`[sessions]`:** add `stop_on_skill_choice` (`true` or `false`) and, for 0.4.0 or later,
     `claude_version` (a version `factoryctl version` lists, [above](#sessions)).
   - Set `format = 3`.
2. **Install it:** `sudo factoryctl init config file <build> <file>` shows the difference and asks
   `Replace <path>? [y/N]`. The file is checked by the same loader `run` uses, so a mistake is named
   before anything is written.
3. **Render the units again if the credentials were listed in another order.** The credentials now
   load in a fixed order: `claude-token`, `gh-token`, `signing-key`, the build's alias, then the content
   repositories' by name. A server whose `[home] credentials` listed them in another order has
   service units that differ from what factoryctl now renders, and `doctor`'s `units` row fails: run
   `sudo factoryctl init units <build>` (it shows the difference and asks), then what it prints
   (`sudo systemctl daemon-reload`).
4. **Check:** `sudo factoryctl doctor <build>`.

The baseline's format does not change (it stays 3), so there is no `accept config`. The
upgrade as a whole, with the package, is in
[08](08-distribution.md#upgrading-from-022-to-030).

## Validation (proposed)

**A refusal repeats nothing of the file (0.3.0, final review I1; ruling R21's rule, as for the tool's
own settings).** Wherever it is written (the root step's refusal and its journal entry,
`driver.log`, the `session_refused` event, `doctor`, `run`, the guard, `init`, `add`), a refusal of
a build config names the file and either the line and column and the kind of error (`not valid
TOML`, `an unknown key`, `a missing key, <key>`, `a value of the wrong type for <key>`, `a value that
is not allowed`, `a key given twice`, with what was expected when that is factoryctl's own text,
such as `expected one of merge, squash, rebase`) or the key and the rule broken. It never quotes a
line or a value of the file, which could be a secret written there by mistake: a path, a user name,
a login, a pattern, a plan's hash are found by their key. A list's entry is named by its place,
counted from 1 (`home.binds entry 2`), and a table's entry by its place in the order of its keys
(`home.read_only_binds entry 1`, `content_repositories entry 3 (in name order)`), except where the
key has passed its own rule and is a name factoryctl shows elsewhere anyway: an area id that is one
of `ids` (`areas.plans."07"`) and a repository that is `owner/name`
(`content_repositories."<owner>/<name>".deploy_key`). The account checks against the system name
the keys too (`accounts.build.home is not the home the system gives the build account
(accounts.build.user), which is <the system's home>`), and the same for two builds' accounts.

- Required keys present, unknown keys refused.
- `format = 3` (0.3.0). A `format = 1` config (0.1.0's) or a `format = 2` config (0.2.x's) is
  refused before any other key is read, with one message that names every change to make, in the
  words of [Converting a format 2 config](#converting-a-format-2-config) (a format 1 config is also
  told to add `[sessions] limit_wait_hours` and `[gate] session_account`,
  [08](08-distribution.md#upgrading-from-010-to-020)). A config of format 3 that still holds
  `[home] credentials` or `[home] deploy_keys` is refused, naming what replaces it; so is one that
  holds `[build] build_user` or `driver_user` (`[accounts]` replaces them).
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
  `claude`'s standard input as text), in any spelling (`--x=y` and `--x y`); and, since 0.4.0
  (#123), `--effort` in either spelling, since `[sessions] effort` is the one place the level is
  set.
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
- **Deploy keys (0.3.0).** `[build] deploy_key` and each `[content_repositories]` entry's
  `deploy_key` are valid `ssh-<alias>` credential ids (letters, digits and `._-`, not starting with
  `.`, not a name ssh reads in `~/.ssh`), and **no alias serves two repositories**. The refusals name
  the key, never the alias: `build.deploy_key is not a host alias: …`, and
  `content_repositories."<repo>".deploy_key is build.deploy_key's alias too; GitHub accepts a
  deploy key on one repository only, so give each its own`. A content
  repository's entry that is not a table `{ checkout = "…", deploy_key = "…" }` is refused saying so.
- **`[content_repositories]` names** are `owner/name`; the build's own repository is refused there
  (its key is `[build] deploy_key`), and so are two names that differ only in letter case.
- **`[areas]` (0.3.0).** `issues_by` and `plans_by` are `"owner"` or `"session"`. With `plans_by =
  "owner"`, `stop_on_plan_change` and `[areas.plans]` are required; with `"session"` each is refused
  (`areas.stop_on_plan_change must not be set when plans_by = "session": remove it`). Each key of
  `[areas.plans]` is one of `ids`; each `path` follows the rules of
  [`[areas.plans]`](#areasplans), none is the runbook or another area's; `sha256` is 64 and `commit`,
  when given, 40 lower-case hex digits.
- **`[guard] skills_refused` (0.3.0)** is required (it may be empty); each name is `<plugin>:<skill>`,
  `<skill>` or `<folder>/<folder>:<skill>`, each part letters, digits and `._-` only; none is listed
  twice.
- **`[build] stop_on_base_change` and `[sessions] stop_on_skill_choice`** are required booleans; a
  word such as `"yes"` is refused.
- Every path is absolute: `checkout`, `worktrees`, the content repositories, `binds`, the
  read-only targets and sources, and `state`. A value starting `~` is refused (`<key>: "~/x"
  starts with ~; write the absolute path`), and so is a relative one. The rules above that
  used a home use the declared one: `binds` and the read-only targets directly in the build
  account's home, `checkout`, `worktrees` and the content repositories inside a bind, `state`
  inside the driver account's home. (Commands in `[doctor] checks` are shell commands run in a
  session, not config paths: `~` stays valid there.)

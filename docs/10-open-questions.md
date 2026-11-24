# 10 Open questions

Everything still to decide, most important first, each with a proposal; and, below, what the
2026-11-21 design review decided.

| # | Question | Proposal |
|---|---|---|
| 1 | **The name.** | **Decided (2026-11-21): `factoryctl`** for the repository (`Consultologist/factoryctl`), the command, the `.deb` package and the crate. Checked in throwaway containers: free as a Debian (sid) and Ubuntu 26.04 package name and as a `/usr/bin` command; free on crates.io (plain `factory` is taken there). |
| 2 | **Hosting the apt repository.** | GitHub Pages at `apt.consultologist.ai`, signed with a dedicated key ([08](08-distribution.md)). |
| 3 | **Config format and location.** | TOML, in `/etc/factoryctl/builds/`, root-owned ([05](05-configuration.md)). |
| 4 | **Does `init` also write a runbook skeleton?** The runbook must use the build's exact names (branches, titles, labels) and steps the gate relies on ([03](03-build-model.md#the-runbooks-contract)). | Yes: `factoryctl init` offers to write a skeleton with the names filled in and the steps the gate needs, for the owner to complete with the build's areas and rules. It includes the rule that only the owner's comments are followed ([06](06-safety.md#9-comments-from-strangers)). The M39 runbook is the model. |
| 5 | **How factoryctl calls GitHub.** | `gh api` as a child process for the first version ([02](02-approaches.md#calling-github)), with the driver's token or the session token as each call needs. |
| 6 | **When M39 moves over.** | **Decided:** finish M39 on bash; factoryctl starts with the next build ([09](09-m39-handover.md)). |
| 7 | **Target architectures.** | `x86_64` Linux only, until an ARM server is used. |
| 8 | **Versioning.** | Semantic versioning, `v0.y.z` until the config format settles. |
| 9 | **`factoryctl status`.** | Add it: the owner checks the same things on GitHub every morning ([04](04-commands.md#factoryctl-status-build---json)). |
| 10 | **A configurable list of forbidden CLIs in the guard** (M39 refused `az` only). | A `[guard] forbid_commands` list, required like every setting without a derived default ([05](05-configuration.md#guard)); M39's value `["az"]`. |
| 11 | **Running several builds on one server at once.** Each build has its own logs, stop file, lock, session counts and worktrees, but sessions share the subscription's usage limits. | Allowed, with `list` showing which drivers run; the owner decides. |
| 12 | **How the driver survives a reboot.** **Decided (B3):** a reboot must not end a build silently (it did in M39). | **Decided (2026-11-22):** `factoryctl run background` starts the driver as a systemd user service of the driver user, under lingering, and returns; `run foreground` keeps M39's behaviour. **Decided (2026-11-23):** the service is enabled for start-up while the run lasts, so systemd starts it again after a reboot and the driver resumes and notifies; the driver disables it when it ends, and it never restarts in a loop; a notification when the driver has been silent for `[notify] silent_hours`; a run whose checks fail (after a reboot, say) writes `run_ended` (`setup`) and notifies, and a background run's checks retry transient failures for up to ten minutes first ([04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area)). |
| 13 | **Licence.** | MIT or Apache-2.0, the Rust ecosystem's usual choice. |
| 14 | **Which checks `doctor` makes fatal and which are warnings.** | Fatal: anything `run` would refuse. Warnings: server hardening (lingering, disk, reboots), interaction limits, and expiry dates. |
| 15 | **Claude Code version drift.** The hook's event format and the `-p` flags belong to Claude Code and can change. | `factoryctl version` records the tested version; `doctor` warns when the installed one is newer and fails when Claude Code's auto-update is on (B7); the guard refuses events it cannot parse. |
| 16 | **When `stop` takes effect.** M39's driver stops before the next session, which can leave an area half done; its owner expected it to finish the area. | **Decided:** two modes and no default: `factoryctl stop session <build>` and `factoryctl stop area <build>`, plus `clear` and `status`; a later `abort` noted ([04](04-commands.md#factoryctl-stop-mode-build)). |
| 17 | **How the driver user starts work as the build user.** Since the 2026-11-21 review the driver and the sessions are different users ([06](06-safety.md#1-two-users-the-driver-and-the-sessions)), so the driver must start sessions as the build user, without the build user gaining anything of the driver's. | **Decided (2026-11-21), revised the same day:** a **socket-activated systemd service**, with no sudo rule: a root-owned socket only the `factoryctl-drivers` group can open, and a service that runs `factoryctl session` as the build user, one instance per connection ([07](07-build-server.md#the-session-service), [04](04-commands.md#factoryctl-session)). It gives a clean environment, stops every process a session leaves when it ends, and can sandbox the session (the mechanisms *confirmed* in the systemd docs, and **tested** in an Ubuntu 26.04 container on 2026-11-21). One socket and service per build, written by `init`. The build user no longer lingers. **No safety check runs as the build user:** the driver compares the build user's checkouts with GitHub's copy through the API, and a root step in the session service fingerprints the build user's configuration (question 22) ([06](06-safety.md#6-the-tamper-check-before-every-session)). (Not chosen: a sudo rule for `factoryctl session`, decided first and replaced; SSH to localhost with a forced command. Neither stops processes a session leaves behind.) |
| 18 | **How the guard knows which build a session belongs to.** The hook in managed settings is one for the whole server. | **Decided (2026-11-21):** from the event's working directory (the checkout, a worktree or a content repository of exactly one build); when it cannot tell, it applies every build's protected paths ([06](06-safety.md#5-the-sessions-read-only-trusted-settings)). |
| 19 | **Checking the build user's Claude Code configuration between sessions.** Plugins (the runbook's skills) update themselves. | **Decided (2026-11-21), revised by question 22:** the session service's root step fingerprints the build user's configuration before each session and refuses on a change; the baseline changes only when the owner runs `factoryctl accept config <build>` (first written as `run --accept-config-changes`) (not at every run start, which would accept a change made in the run before); plugin auto-update is off (`DISABLE_AUTOUPDATER=1`), and updating a plugin is a step between runs ([06](06-safety.md#6-the-tamper-check-before-every-session)). |
| 20 | **More sessions for an area after exit 4,** now that the count survives restarts. | **Decided (2026-11-21), revised 2026-11-22:** `factoryctl grant sessions <build> <area> --count <n>` (first `run --more-sessions <n>`), so extra sessions are a deliberate choice, for a named area, that the log records ([04](04-commands.md#factoryctl-grant-sessions-build-area---count-n), [05](05-configuration.md#sessions)). |
| 21 | **GitHub permissions for `doctor`'s checks** (checked 2026-11-21): reading interaction limits needs Administration: read, listing secrets Secrets: read, listing environments Actions: read; and no token can report its own permissions. | **Decided (2026-11-21):** the **driver token** gets read-only Administration, Secrets and Actions (Secrets: read lists names only); the session token gets none. The rule is now that neither token has **write** on Administration, Workflows, Secrets or Actions: a setup step, which `doctor` reminds of but cannot prove. `doctor` warns a month before the interaction limit (six months at most) expires ([06](06-safety.md#10-the-accounts), [07](07-build-server.md#github-access)). |
| 23 | **The form of the commands.** `stop` already named its mode as a word, with no default; `run`, `log`, `watch` and `init` had flags with defaults. | **Decided (2026-11-22):** the sentence form throughout ([04](04-commands.md#04-commands)): a command with more than one mode names it (`run background\|foreground`, `log show\|follow`, `watch text\|raw`, `init ask\|file`, `stop …`), with no default; the build after the mode; value options as long flags only (`--from`, `--lines`, `--count`), no short flags; a verb with several objects takes them after a space (`accept config`, later `accept claude-version`; `grant sessions`). `accept config` replaces `run --accept-config-changes`, `grant sessions` replaces `run --more-sessions`, and `log show\|follow` is new: the driver's own events, which M39 printed only in its terminal. |
| 22 | **Files the driver cannot read** (checked 2026-11-21): Claude Code writes `~/.claude.json` as `0600` and `~/.claude/plugins/` as `700`, and such modes cancel an ACL entry, so the driver's fingerprint would fail every run. | **Decided (2026-11-21):** a root step in the session service (`ExecStartPre=+`, *confirmed*: it runs with full privileges, without `User=`) fingerprints the build user's configuration before each session, against a root-owned baseline, and refuses on a change. It only reads files. The driver's ACL covers the checkouts only ([06](06-safety.md#6-the-tamper-check-before-every-session), [07](07-build-server.md#the-session-service)). |
| 24 | **Links to folders and protected submodules in the tamper check.** A folder link not on GitHub (a venv's `lib64 -> lib`, pnpm and workspace links in `node_modules`) and any protected file inside a submodule stop the build. | **Decided** (2026-11-23): an explicit per-build choice in the config, `[tamper]`, both keys required ([05](05-configuration.md#tamper)). `folder_links = "inside-checkout"` accepts a folder link not on GitHub when its target is inside the same checkout (not in a `.git`), its path is not protected and no root-anchored pattern lies under it; `"refuse"` refuses every such link. `submodules = "refuse"` (the only value for now; `"compare"`, against the submodule's own tree, if a build needs it). The run log lists every folder link accepted ([06](06-safety.md#6-the-tamper-check-before-every-session)). |
| 25 | **Which GitHub account holds each token.** The gate holds a merge when `[gate] owner` comments after a session started; the runbook has each session comment on its area issue. If the session token (or the driver token) is the owner's account, every merge is held, and a session could write "rulings" the next one follows. | **Decided** (2026-11-23): both tokens belong to machine accounts, not the owner's; `run` and `doctor` refuse a driver token whose login (`GET /user`) is the owner. |
| 26 | **Short-lived credentials through a GitHub App.** Instead of personal tokens on machine accounts (question 25), an organisation-owned App acts as `<app>[bot]`, and its installation tokens expire within an hour and can be narrowed per session. It costs factoryctl three things the design does not have: minting tokens (a JWT signed with the App's private key, *to verify*), refreshing a session's token during a session longer than an hour (`gh` reads `GH_TOKEN` once), and handing a token to a session through the session service. The private key is as valuable as the driver token, and commit signing still needs a GPG key on a person's account (a bot cannot hold one, *to verify*). | **Open**, for later (2026-11-23): machine accounts first; the owner may choose an App once factoryctl runs real builds. |
| 27 | **A review session over a merged pull request** (`factoryctl review <build> <area>`): a read-only Claude Code session with a fixed prompt that checks the rulings landed in code and sorts the PR's "decisions made during build" for the owner, writing a report file (`TODO/2026-11-23-check-github-proposal.md`, item 4). It needs its own locked-down session (reading tools only, no posting, under the guard and the managed settings) and adds a model call to the tool. | **Open**, for after the first factoryctl build (2026-11-23): until then the owner's agent does it in conversation, as in M39. |

## Decided in the 2026-11-21 design review

The review is in `TODO/2026-11-21-design-review.md`. The owner agreed to every recommended answer
on 2026-11-21. Each is now written into the design:

| Item | Decision | Where |
|---|---|---|
| A1 | The driver and the sessions run as two users with two tokens; only the driver's token can merge. Three accounts on the server: the admin, the driver user (new) and the build user | [06](06-safety.md#1-two-users-the-driver-and-the-sessions), question 17 |
| A2 | The hook lives in Claude Code's managed settings; the build user's `~/.claude/` is guarded and tamper-checked | [06](06-safety.md#5-the-sessions-read-only-trusted-settings) |
| A3 | The guard exits 2 on every failure, including a panic; the hook command is the absolute path | [06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook) |
| A4 | Every tool goes through the guard; unknown tools and MCP write tools are refused | [06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook) |
| A5 | Secrets only in environments limited to `main`; `doctor` checks there are no repository-level secrets | [06](06-safety.md#8-secrets-stay-out-of-the-sessions-reach) |
| A6 | `run` requires the `deletion` rule and a tag ruleset; the guard refuses deletes, `--mirror` and pushes to the integration branch | [06](06-safety.md#2-branch-and-tag-rulesets-github) |
| A7 | Required checks must be `success`; a file list shorter than `changed_files` stops the build; "built" needs a merged PR | [06](06-safety.md#3-the-gate-factoryctl) |
| A8 | Sessions follow only the owner's comments; `doctor` checks interaction limits | [06](06-safety.md#9-comments-from-strangers) |
| B1 | The gate holds the merge while the area issue has an owner comment newer than the last session's start | [06](06-safety.md#3-the-gate-factoryctl) |
| B2 | `max_sessions` counts per area across runs, in the driver's state | [05](05-configuration.md#sessions) |
| B3 | A reboot must not end a build silently | question 12 |
| B4 | Notifications are a required choice (a topic, or none) | [05](05-configuration.md#notify) |
| B5 | A lock stops two drivers on one build | [05](05-configuration.md#where-the-files-live) |
| B6 | `run` refuses `ANTHROPIC_API_KEY` and a config either user can write | [04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area) |
| B7 | Claude Code's auto-update is off for the build user; `doctor` checks it | [04](04-commands.md#factoryctl-doctor-build), question 15 |
| B8 | `claude_args` refuses arguments that override the safety flags | [05](05-configuration.md#validation-proposed) |
| B9 | `doctor` gains `check-server.sh`'s missing checks, build-specific checks, and checks that the tokens lack dangerous permissions | [04](04-commands.md#factoryctl-doctor-build) |
| B10 | The guard's path handling is defined; the area's worktree is tamper-checked | [06](06-safety.md#4-the-guard-factoryctl-guard-a-claude-code-hook) |
| C1–C6 | Placeholders only; stale marks and text fixed; only `extra` protected paths; a `build_user` key; defaults only where derived from the build name | [README](README.md), [05](05-configuration.md), [07](07-build-server.md) |

## Still to test

The 2026-11-21 checks found these left open by the docs. Each is settled by running it, before the
plan relies on it. **Done on the laptop the same day** (Claude Code 2.1.330, recorded in
`reference/claude-code-notes.md`): a hook's deny holds under `--dangerously-skip-permissions`;
`onFailure: "block"` blocks on a missing binary, a bad exit, a kill and a timeout;
`--setting-sources user` keeps a project's `.mcp.json` out; auto memory is turned off by
`autoMemoryEnabled: false`; the systemd `+` prefix runs a command with full privileges; the
claude.ai connectors are turned off by `disableClaudeAiConnectors: true` (looked up 2026-11-22);
managed hooks fire under `--setting-sources user`, survive the user's `disableAllHooks`, and with
`allowManagedHooksOnly` are the only hooks that run (tested 2026-11-22 in a container, with a setup
token). **Done on
a throwaway public repository the same day** (recorded in `reference/github-notes.md`): a pushed
workflow runs as in the pushed commit, with repository secrets; a deploy key cannot add or change a
workflow file, but can push a branch to an existing one; an environment limited to `main` keeps
its secrets from other branches; branch and tag rulesets hold on the Free plan. **Done in an Ubuntu
26.04 container the same day** (systemd 259, recorded in `reference/systemd-notes.md`): the session
socket admits only `factoryctl-drivers`; the driver's environment does not reach the session;
leftover processes are stopped; a session cannot leave its cgroup or start a user service; the
sandbox holds; the root step runs as root and a refusal stops the session. **Done on a throwaway public repository
on 2026-11-23** (recorded in `reference/github-notes.md`): after a re-run the default check-run list
drops the failed attempt; a workflow's `GITHUB_TOKEN` with `checks: write` can post a run under a
required check's name (every run counts, so it cannot hide a failure); an `evaluate` ruleset's rules
are not listed by `rules/branches`; a branch name with `/` works encoded and unencoded. **Done in an
Ubuntu 26.04 container on 2026-11-24** (systemd 259, git 2.53.0, recorded in
`reference/systemd-notes.md`; `tests/container/run.sh`): the real `factoryctl session` under the
units it renders; `ExecStopPost=+` writes the final `exit <n>` line to the socket after the
session ends (`exit -1` after a refusal by the root step, whose first line decides), and no
process of the build user is left; the root step refuses with no baseline, a changed
configuration, an instruction file above the checkout, an API key in the unit or a link out of its
item, accepts on the owner's request and never twice, and takes a new standard worktree as no
change; a connection that sends nothing is refused after 30 s; the git configs `git init` and `git
worktree add` write pass the allow list. Still to run:

| What | How |
|---|---|
| the session sandbox with a real build: .NET, Playwright, Claude Code and git under `ProtectSystem=strict` | the server, or the test container with the toolchain, during the build |
| an organisation ruleset read through `repos/<repo>/rulesets?includes_parents=true` and `repos/<repo>/rulesets/<id>` | an organisation on GitHub Enterprise (organisation rulesets need it; not testable on the Free plan; a ruleset the code cannot read fails the check) |
| that Claude Code reads `CLAUDE.md` and `CLAUDE.local.md` from the folders above its working folder | the laptop, current Claude Code version |
| the tamper walk's time on a real checkout with `node_modules`, `bin/` and `obj/` | the server |
| herdr, for its adapter: `pane report-agent` for a pane the adapter opened running `factoryctl watch`, and the herdr socket's permissions (readable only by its own user) | the server, herdr's current version, when the adapter is written |
| `git/ref/heads/<branch>` with a `/` in the branch (each segment encoded, the slashes kept) | a throwaway repository |
| `compare/<a>...<b>` with a `/` in a branch name (the same form) | a throwaway repository |
| GitHub refusing to create a label that differs from an existing one only in case (the code compares names case-insensitively) | a throwaway repository |
| the stream-json field names `end_reason` relies on (`type`, `subtype`, `is_error`, `result`, `system`/`api_retry`, `error`) and Claude Code's wording for a usage limit | the laptop, current Claude Code version, a session that hits a limit |
| that `/run/user/<uid>` exists at boot for a lingering user with nobody logged in | the server, or the test container |
| a lingering user unit at boot against network availability (the driver's first GitHub calls) | the server, a reboot during a run |
| `systemctl --user` from `sudo -u <driver>` (without the user's own session) | the server |
| whether Claude Code adds a `projects.<path>` to `~/.claude.json` the first time it runs in each new worktree, or refreshes caches such as `cachedGrowthBookFeatures` at every start: either would refuse every session until the root step's list of keys it leaves out grows ([06](06-safety.md#6-the-tamper-check-before-every-session); *to verify*) | the build server, real Claude Code, two sessions in two new worktrees, comparing the file's key paths before and after |
| whether the server's real git config, the build user's and the checkout's, passes the root step's allow list, including a branch whose remote is defined in another file (refused today) (*to verify*) | the build server: the root step against the real files |
| whether `extensions.worktreeConfig` makes `git worktree add` write `config.worktree`: a new worktree would then not be of the standard shape, and every area would stop for the owner (fails closed; *to verify*) | the build server, or the test container with `extensions.worktreeConfig` set |
| whether `claude auth status` exits 0 when logged in (`doctor` requires exit 0 and `loggedIn`, `authMethod` `claude.ai`; *to verify*) | the build server, real Claude Code, logged in |
| `doctor`'s signing check under the service's `PrivateTmp=` (a fresh repository in the private `/tmp`, the build user's key with no prompt; *to verify*) | the build server, a `doctor` request over the socket |
| whether the root step's `~/.claude/` list covers every file Claude Code reads there (*to verify*, against Claude Code's docs, naming the version checked) | Claude Code's docs, then the build server's Claude Code |
| (I3) whether an `@path` import in `~/.claude/CLAUDE.md`, a rule or a skill can load a home file the root step does not fingerprint, and whether a local-path marketplace or a `command`-source or link-mode plugin loads from outside `~/.claude/plugins` (*to verify*). A possible rule: refuse an import or a source outside the fingerprinted items | Claude Code's docs (memory, plugins, marketplaces), then the laptop: an import and a local marketplace outside the fingerprinted items, and whether a session loads them |
| (I4) whether Claude Code honours a `~/.claude/remote-settings.json` or `~/.claude/policy-limits.json` the build user wrote, when the fetch fails or finds no organisation settings (*to verify*). If it does, the root step must fingerprint them or require them absent | Claude Code's docs, then the laptop or the container: a hand-written file, the network cut, and whether a session applies it |


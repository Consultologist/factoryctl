# factoryctl: design

**Status (2026-11-23): partly built.** These documents record what was decided while brainstorming
(2026-11-20), in the owner's design review (2026-11-21, `TODO/2026-11-21-design-review.md`) and
since, and what is still proposed or open. Plans 1 and 2 are built (the config, the protected
paths, the guard, the GitHub client, the gate and the tamper check); the driver, the session
service and the commands are next (plans 3a, 3b, 4 and 5, `docs/superpowers/plans/`). Each document
marks its points as **Decided** (agreed with the owner), **Proposed** (a recommendation not yet
confirmed) or **Open**.

## What factoryctl is

`factoryctl` is one command-line program, written in Rust, for running **unattended agent builds**
on a GitHub repository. A build is a list of **areas** (units of work) done in order. Claude Code
sessions do the work of each area on its own branch and open a pull request into an
**integration branch**. factoryctl merges that pull request only when its **gate** holds, and stops
for a person whenever the work needs one.

It replaces the bash tooling that ran the Milestone 39 build of Consultologist-Blazor:

| Today (M39) | In factoryctl |
|---|---|
| `scripts/m39-build/run-areas.sh`, the driver and its merge gate | `factoryctl run` |
| `scripts/m39-build/guard-protected-paths.sh`, the Claude Code hook | `factoryctl guard` |
| `scripts/m39-build/vps-claude-settings.json` | Claude Code's managed settings, written by `factoryctl init`, pointing at `factoryctl guard` |
| `build-run`, `build-stop`, `build-watch`, `build-list` in `.bashrc` | `factoryctl run background\|foreground`, `stop`, `log`, `watch`, `list` |
| `~/.config/factory-builds/<name>.conf` | `/etc/factoryctl/builds/<name>.toml` |
| `clone-consultologist-repos.sh` and the manual server setup | `factoryctl setup` (instructions) and `factoryctl doctor` (checks) |

## The documents

| Document | What it covers |
|---|---|
| [01 Intent](01-intent.md) | why factoryctl exists, goals, non-goals, anti-goals, what success looks like |
| [02 Approaches](02-approaches.md) | the choices weighed: language, scope of setup, package hosting |
| [03 The build model](03-build-model.md) | builds, areas, branches, issues, labels, sessions, blocks, and who does what |
| [04 Commands](04-commands.md) | every subcommand: what it does, its output, its exit codes |
| [05 Configuration](05-configuration.md) | the per-build config file: every setting, its default, an example |
| [06 Safety](06-safety.md) | what an agent must never be able to do, and each layer that prevents it |
| [07 The build server](07-build-server.md) | the reference server setup that `setup` describes and `doctor` checks |
| [08 Distribution](08-distribution.md) | the repo, CI, releases, the `.deb`, the apt repository |
| [09 Moving M39 over](09-m39-handover.md) | how the running M39 build relates to factoryctl, and the parity checklist |
| [10 Open questions](10-open-questions.md) | everything still to decide, each with a proposal |

## Words used throughout

| Word | Meaning |
|---|---|
| **build** | one run of work on one repository, named (for example `m39`), with its own config |
| **area** | one unit of a build, numbered (`00`, `01`, …), done in order; one branch, one issue, one pull request |
| **integration branch** | the branch every area merges into (`m39-build`); the owner merges it into `main` |
| **runbook** | the document in the repository that tells each session how to work an area |
| **session** | one unattended Claude Code run (`claude -p`) on one area |
| **gate** | the checks factoryctl runs on an area's pull request before it merges it |
| **block** | a point where a session needs the owner; it labels the issue `needs-decision` and stops |
| **driver** | the loop that runs sessions and the gate (`factoryctl run`) |
| **build user** | the unprivileged account the sessions run as (`<builder>`) |
| **driver user** | the unprivileged account the driver runs as (`<driver>`), holding the token that can merge; a session cannot reach it ([06](06-safety.md#1-two-users-the-driver-and-the-sessions)). M39 had one user for both |
| **admin user** | the account with sudo (`<admin>`) |
| **owner** | the person the build works for: merges the integration branch, tags, releases |

## Notes for review

**How to read them:** every point is marked **Decided** (you agreed to it), **Proposed** (my
recommendation) or **Open**.

**Kept out on purpose,** since the repo will be public: account names, email addresses, IP
addresses and key ids. The server setup uses placeholders like `<admin>`, `<builder>` and
`<driver>`.

**Checked against the docs (2026-11-21):** the Claude Code, GitHub and systemd details the design
relies on were checked against their official docs (Claude Code 2.1.330, systemd 257); what they
confirmed is marked *confirmed*, with the sources in `reference/`. Two marks remain:
- *to test*: the docs leave it open, so it is settled by running it before it is built on (for
  example what a pushed workflow file can reach). The Claude Code ones that can run on a laptop were
  run on 2026-11-21 and are marked *tested*;
- *to verify*: a detail not yet looked up (a setting's exact name).

**The 2026-11-21 review** found routes by which a session could merge, tag or reach secrets around
the gate, and the owner agreed to every recommended answer. The biggest change: **the driver and the
sessions run as two users**, so only the driver holds a token that can merge
([06](06-safety.md#1-two-users-the-driver-and-the-sessions)). The decisions are listed in
[10](10-open-questions.md#decided-in-the-2026-11-21-design-review).

**Also decided that day:** the mechanisms the decisions needed (questions 17 to 20): the driver acts
as the build user through a socket-activated systemd service (no sudo rule), and makes every safety check itself; the guard finds the build from the
working directory; `run` fingerprints the build user's `~/.claude/`; extra sessions for an area (now `grant sessions`).

**Decided 2026-11-22:** `run background` (the driver as a service; the terminal is free) and `run
foreground`; `log show|follow` for the driver's events; `accept config` and `grant sessions`; and
every command in the sentence form (question 23).

**After the checks (questions 21 and 22):** the driver token gets read-only Administration, Secrets
and Actions for `doctor`'s checks; a root step in the session service fingerprints the build user's
configuration, which the driver cannot read; the guard keeps its own deadline, since a hook that
times out does not block; auto memory is off and `.mcp.json` is protected.

**Before the plan:** the Claude Code, GitHub, session-service and managed-hook tests were run on
2026-11-21 and 2026-11-22, and the claude.ai connectors setting looked up. One remains
([10](10-open-questions.md#still-to-test)): the session sandbox with a real build, tried during the
build.

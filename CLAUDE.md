# CLAUDE.md

Guidance for agents working in this repository.

## What this is

`factoryctl` is a command-line tool, in Rust, being built, that runs **unattended agent builds** on a GitHub
repository: a list of areas done in order, each by Claude Code sessions on its own branch, merged into
an integration branch by a **gate** only when it is safe, stopping for the owner when the work needs
them. It replaces bash tooling that ran the first such build (Milestone 39 of Consultologist-Blazor).

**Status (2027-01-01): plans 1, 2, 3a, 3b, 3c, 4a (`doctor`, `info`), 4b (`init`), 4c
(`setup`), 4d (the deferred work settled), 5 (the `.deb` and the packages repository), 0.2.0,
0.2.1, 0.2.2, 0.3.0, 0.4.0 and 0.5.0 built and merged, `v0.1.0`, `v0.2.0`, `v0.2.1`, `v0.2.2`, `v0.3.0`, `v0.4.0` and `v0.5.0` released and
published, and the server runs 0.5.0 (since 2027-01-01, from `packages.consultologist.ai`, with two builds installed, `fctest` and `fctest2`; 0.2.2 is the small fixes, milestone `0.2.2`: #53 to #61
and #67, merged as #70; config `format = 2`, the baseline's format 3, upgraded by
`docs/08-distribution.md`'s "Upgrading from 0.2.1 to 0.2.2"). 0.3.0 (design approved 2026-12-17, four plans, 1, 1b, 2 and 3, one release; milestone `0.3.0` closed) is released and published as `v0.3.0` (2026-12-22, `main` at `5cdf8a3`): plan 1, config format 3 and the `add` commands, is merged (#95), plan 1b, the guard's reading of a command (#88), is merged (#98), plan 2, approved plans and the base branch, is merged (#102), and plan 3, the smaller issues and the release, is merged (#112; version 0.3.0, every setting of format 3 acting, the upgrade from 0.2.2 in docs/08 and the package test); `main` reads format 3 only. The server test ran before the tag (2026-12-20 to 22, fctest-sandbox's areas 13 to 18, in its `docs/TEST-PLAN.md`) and found three bugs, each fixed by its own pull request before the tag: the journal's read-back missed an entry while journald was starting (#115, PR #120), the guard refused the `ToolSearch` that loads the deferred `LSP` tool (#116, PR #119), and a write deploy key bypassed a ruleset the admin role may bypass, so no bypass is allowed at all (#117, PR #118). Area 18 then showed `LSP` allowed through the guard (#74 closed); its per-file operations find nothing in the area's worktree (#121, 0.4.0). 0.4.0 (design and three plans approved and merged 2026-12-22, PR #133; one release; milestone `0.4.0` closed) is released and published as `v0.4.0` (2026-12-27, `main` at `f7481ed`): plan 1, the small issues (#103 to #106, #126, #127, #129), is merged (#134, `main` at `c93fc24`, 2026-12-23); plan 2, the server test's fixes (#114, #121, #123, #124, #128, #130, #131), is merged (#136, `main` at `d733b4f`, 2026-12-25); the fctest server test of plan 2 passed (2026-12-25, fctest-sandbox's area 20, PR #72; results in its `docs/TEST-PLAN.md` and fctest-sandbox #73, factoryctl #138); plan 3, several builds on one server (#80, #85, #86), is merged (#139, `main` at `be2e0ef`, 2026-12-26); the release plan (version 0.4.0, the changelog, the server lock's group modes) is merged (#141, `main` at `26962c6`, 2026-12-26). The server test ran before the tag (2026-12-27, fctest-sandbox's area 21, PR #77, and a second build, `fctest2`, building `Consultologist/fctest2-sandbox`'s area 01, PR #2; results in fctest-sandbox's `docs/TEST-PLAN.md`, #78, and factoryctl #147) and found no bug: the read-only bind and no self-update, the root step's lock reading, a second build's `run` refused while fctest ran and starting after, `doctor`'s `builds` rows; a session needs no trust entry for its worktree (docs/08's step 7 now asks nothing); a nested `claude` cannot sign in, so none runs. Installing `fctest2` found four steps worth a command, filed for 0.5.0 (milestone `0.5.0`: #143 `init checkouts`, #144 `stage config` seeding a template, #145 `init units` reloading systemd, #146 `setup` printing the rulesets). 0.5.0 (design and three plans approved 2026-12-28; one release; milestone `0.5.0` closed) is released and published as `v0.5.0` (2027-01-01, `main` at `6059f1e`): plan 1, the gate compares trees (#83), is merged (#150); plan 2, installing a build (#143 to #146), is merged (#151); the release plan is merged (#152). The server test ran before the tag (2026-12-31 to 2027-01-01, fctest-sandbox's areas 22 and 23, PRs #83 and #84, the second an area of 3,001 files that 0.4.0 stopped on, and `fctest2` reinstalled with the new commands, building area 02; results in fctest-sandbox's `docs/TEST-PLAN.md`, #85, #86 and #87, and factoryctl #154) and found two bugs, each fixed by its own pull request before the tag: a stale worktree in the worktrees folder made the root step refuse unnamed (#153, PR #155: `init checkouts` and `doctor`'s `checkout` row name it, with its move as the build user), and running `init checkouts` again changed a mode in `.git` through `setfacl`'s recalculated mask (#156, PR #157: `-n` on a checkout already there). Deferred, with the label `deferred`: #159 (keep or remove `Setter::Root`) and #160 (the server's `/root/fctest2-0.4.0`).** The
design is in `docs/`; every point is marked **Decided** (agreed with the owner), **Proposed** (a
recommendation) or **Open**. The work goes plan by plan: each is written with the
`superpowers:writing-plans` skill into `docs/superpowers/plans/`, approved by the owner, then built
(subagent-driven so far) and merged through a pull request.

| Plan | What | State |
|---|---|---|
| 1 | the foundation: the config, the protected paths, the guard | built, merged (#5, follow-up #6) |
| 2 | the GitHub client, the gate, the "built" check, the repository checks, the tamper check | built, merged (#7) |
| 3a | the driver and the commands: the loop, the gate's outcomes as actions, state and lock, exit codes, `run`, `log`, `watch`, `stop`, `accept config`, `grant sessions`, `list`, `status`, `rulings`, `events`, the standard options; the exact request and reply over the session socket, built against a fake session service. Tested on the laptop | built (subagent-driven), reviewed, merged (#20) (plan: `docs/superpowers/plans/2026-11-23-3a-driver-and-commands.md`) |
| 3b | the session service: `factoryctl session` behind the socket, the root fingerprint step and its baseline, `accept config`'s root half, the check of instruction files above the checkout, the systemd unit templates. Tested in a container with systemd | built (subagent-driven), reviewed, merged (#21) (plan: `docs/superpowers/plans/2026-11-23-3b-session-service.md`; tested in an Ubuntu 26.04 container on 2026-11-24, `tests/container/`) |
| 3c | the session's home: closing the persistence gap (a fresh home per session from a root-owned template, `stage config` and `accept config`, the persistent `[home] binds`, credentials through `LoadCredential=`, tools by root-owned absolute paths, `PATH` system-only). Tested in a container with systemd | built (subagent-driven), reviewed, merged (#23) (design: `docs/superpowers/specs/2026-11-24-3c-session-home-design.md`; plan: `docs/superpowers/plans/2026-11-24-3c-session-home.md`; tested in an Ubuntu 26.04 container on 2026-11-24, 118 of 118 rows) |
| 4a | `doctor` (one command: fully as root through `sudo`, its driver half as the driver user, refused for anyone else; never connects while an accept request is pending, nor does `run`'s check 5) and `info`. Tested in a container with systemd | built (subagent-driven), reviewed, merged (#25) (plan: `docs/superpowers/plans/2026-11-24-4a-doctor-and-info.md`; tested in an Ubuntu 26.04 container on 2026-11-24, 161 of 161 rows) |
| 4b | `init config ask\|file`, `init units`, `init credentials`, `init settings` (root only; never replaces a file without asking; the config gains `[guard] plugins` and `[home] credentials`; `doctor`'s `managed settings` row checks `enabledPlugins`). Tested in a container with systemd | built (subagent-driven), reviewed, merged (#27) (plan: `docs/superpowers/plans/2026-11-25-4b-init.md`; tested in an Ubuntu 26.04 container on 2026-11-26, 174 of 174 rows) |
| 4c | `setup` (**prints** the server's setup steps for the admin to run, never acts; values filled from the build's config or left as placeholders; each step names the `doctor` row that checks it); the config gains `[home] deploy_keys`, and `doctor`'s `deploy key <repo>` row uses its alias. Tested in a container with systemd | built (subagent-driven), reviewed, merged (#29) (plan: `docs/superpowers/plans/2026-11-26-4c-setup.md`; tested in an Ubuntu 26.04 container on 2026-11-26, 190 of 190 rows) |
| 4d | settling the deferred work: every config path absolute and an `[accounts]` table (the loader reads no account), `init accounts`, the credentials folders at `0710 root:factoryctl-drivers`, managed-settings drop-ins refused, `accept claude-version`, `stop abort` and the driver's SIGTERM/SIGINT (the session service ends `claude` when the driver hangs up), a private IPC and `/dev/shm` per session, `runbook`, and the carried fixes, messages and help texts. Tested in a container with systemd | built (subagent-driven), reviewed, merged (#31 design and plan, #32 build) (design: `docs/superpowers/specs/2026-11-26-4d-settle-design.md`; plan: `docs/superpowers/plans/2026-11-27-4d-settle.md`; tested in an Ubuntu 26.04 container on 2026-11-27, 233 rows pass and 1 skipped) |
| 5 | the `.deb` (cargo-deb: the binary, the driver's user unit, man pages from `clap_mangen`, bash/zsh/fish completions from `clap_complete`, the group from `sysusers.d`, the folders from creation-only `tmpfiles.d` lines, a purge that keeps the admin's data unless a debconf question is answered yes); a package test in a fresh Ubuntu 26.04 on every pull request; the release workflow (a tag on `main` → a draft, the `.deb`, the binary, `SHA256SUMS`, then published); `setup`'s first step; and the separate public `Consultologist/packages` repository, which fetches the releases, checks them, signs the index and deploys `packages.consultologist.ai`. Licence `AGPL-3.0-or-later` | built (subagent-driven), reviewed, merged (#36 plan, #37 build; Consultologist/packages #1) (plan: `docs/superpowers/plans/2026-11-28-5-package-and-publish.md`; package test 26 of 26 rows, publish test 29 of 29, on 2026-11-28; the release and publish workflows have not run for real yet) |
| 0.2.0 | Claude Code from Anthropic's apt package, tested versions only (`accept claude-version` turned off); each build's managed settings mounted in its own sessions only; one build per server; the SSH step, the tokens' permissions, the interaction limits, the signing key; user namespaces and user managers kept out of sessions; failed sessions counted and waited out (`[sessions] limit_wait_hours`, `grant wait`); the login a token reports, the template's reviewed keys only (`PLAYWRIGHT_BROWSERS_PATH` in the unit); the owner's rulings on every unbuilt area read, handed to the session on its stdin and marked read only from a receipt (`[gate] session_account`, `accept comments`); GitHub outages and the resumable step after a session; no upgrade while a build runs | built (subagent-driven), reviewed, merged (#42), `v0.2.0` released and published; the server runs it (pre-release checks run 2026-12-03 on 2.1.330; package test `upgrade_from_0_1_0`) (design: `docs/superpowers/specs/2026-11-30-session-settings-design.md`; plan: `docs/superpowers/plans/2026-11-28-0.1.1-claude-from-apt.md`, named `0.1.1` so earlier notes still find it) |
| 0.2.1 | the five fixes from the first fctest run: the `needs_decision` advice names the area's issue (#50), `rulings` shows a built area as built (#49), `doctor`'s workflow-permissions row warns on a token refusal (#47), `setup` prints each clone's `remote set-url origin` with its deploy-key alias (#46), and the fingerprint leaves a branch's upstream out of a git dir's config (baseline format 3, the upgrade rehashes, the runbook adds worktrees with `--no-track`) (#48) | built (subagent-driven), reviewed, merged (#51), `v0.2.1` released and published; the server runs it (plan: `docs/superpowers/plans/2026-12-15-0.2.1-fctest-fixes.md`; package test `upgrade_from_0_2_0`) |
| 0.2.2 | the small fixes (milestone `0.2.2`): a clean child (`info`, `doctor`) gets a temporary home and runs from `/` (#54); `setup` clones the checkout on the base branch and `doctor` gains a `checkout branch` row (#53); `status` shows an area with no branch and no pull request as not started (#55); the template row says when a staged copy is already waiting, and whether its accept request is pending, instead of saying to stage and accept again (#56); a model left as `<model>` is refused (#57); the log's accepted-baseline line says the root step recorded it before the session, with the time its reply arrived (#58); docs for Playwright's browsers, automatic branch deletion and the base branch during a build (#59, #61, #67); the 0.2.1 reviews' minor findings (#60) | built (subagent-driven), reviewed, merged (#70), `v0.2.2` released and published; the server runs it (plan: `docs/superpowers/plans/2026-12-15-0.2.2-small-fixes.md`; package test `upgrade_from_0_2_1`) |
| 0.3.0, plan 1 | the config and the `add` commands (milestone `0.3.0`, #71, #87, #78, #79): the lint rules (no `unwrap`, `expect`, `panic` or `unsafe` in shipped code); **config format 3** (each repository's `deploy_key` beside it, `[home] credentials` and `deploy_keys` gone and worked out, and seven settings read and checked that **do nothing until plans 2 and 3**: `stop_on_base_change`, `issues_by`, `plans_by`, `stop_on_plan_change`, `[areas.plans]`, `skills_refused`, `stop_on_skill_choice`), converted by hand (`docs/05`, "Converting a format 2 config"); `add area`, `add plan` and `add protected` (root; a helper as the driver user holds the run lock and reads GitHub; one entry changes and no other byte, with `toml_edit`) | built (subagent-driven), reviewed, merged (#95), released in `v0.3.0`; tested in an Ubuntu 26.04 container on 2026-12-17, 427 rows pass and 1 skipped; plan 2 (approved plans, the base branch) is merged (row below), and plan 3 (the smaller issues, the release) is merged (row below) (design: `docs/superpowers/specs/2026-12-17-0.3.0-design.md`; plan: `docs/superpowers/plans/2026-12-17-0.3.0-1-config.md`) |
| 0.3.0, plan 1b | the guard's reading of a command (#88): the guard reads each Bash command as five texts (as written; without quotes; the careful reading simplified, as written and with each word whole; the blunt reading simplified), reads the insides of expansions as commands, and refuses a `git`, `gh` or `factoryctl` whose subcommand it cannot read (rule 12, option lists from git 2.47.3 and gh 2.46.0); 29 of 40,005 real commands newly refused, none newly allowed; the limits and the over-refusals are named in `docs/06`, section 4 | built (subagent-driven), reviewed, merged (#98), released in `v0.3.0`; GitHub's block on force pushes to area branches is planned for plan 3 (#96) (plan: `docs/superpowers/plans/2026-12-17-0.3.0-1b-guard.md`) |
| 0.3.0, plan 2 | approved plans and the base branch (#62, #63, #64, #72, #84, #92, #93): an `update` before every session (the session service fetches and fast-forwards the checkout, then the tamper check), a checkout or worktree only **behind** is not tampering (first-parent line, from GitHub), the area's worktree compared with the integration branch (B10), approved plans (`plans_by = "owner"`) handed to every session, confirmed by a receipt and required by the gate, `accept plan`, the owner's issues (`issues_by = "owner"`), protected changes on the base branch (`stop_on_base_change`), `doctor`'s rows `plans`, `area issues` and `base changes`, a runbook skeleton that fits the settings | built (subagent-driven), reviewed, merged (#102), released in `v0.3.0`; what it left for plan 3 was in `TODO/2026-12-18-0.3.0-plan-2-carried.md`, each item done in plan 3 or filed (#103 to #106), and the note replaced by `TODO/2026-12-18-0.3.0-carried.md`; tested in an Ubuntu 26.04 container on 2026-12-17, 478 rows pass and 1 skipped (plan: `docs/superpowers/plans/2026-12-17-0.3.0-2-plans-and-base-branch.md`) |
| 0.3.0, plan 3 | the smaller issues and the release (#65, #66, #68, #73, #75, #76, #77, #82, #89, #94, #96, #97, #100, #101, #108 to #111): submodule pins in the gate (`submodule_pin`), every commit of a pull request read (a squash when one changes and puts back a protected path, `merged_squashed`, `commit_list_short`), links a pull request adds (`link_out`); the `LSP` tool's read operations and `skills_refused`; an allow list for `gh` and more ways of writing a file; tokens and cost per session, area and run; the accepted-baseline line bounded; **factoryctl's own settings** (`/etc/factoryctl/factoryctl.toml`, tool format 1, `init tool`), old session logs deleted (`delete logs unlisted\|unneeded`), the root step's decisions in the **journal namespace `factoryctl`**, read back (`stop_on_write_failure`); the helper's start bounded; `doctor`'s environments, the area branches' ruleset and squash merges; `setup`'s `init tool` step; version 0.3.0 and the upgrade from 0.2.2 (docs/08, package test `upgrade_from_0_2_2`: the units and managed settings unchanged) | built (subagent-driven), reviewed, merged (#112), released in `v0.3.0` (2026-12-22) after the server test (fctest-sandbox's areas 13 to 18) and its three fixes (#115, #116, #117, PRs #118 to #120); what it leaves is in `TODO/2026-12-18-0.3.0-carried.md`; tested in an Ubuntu 26.04 container on 2026-12-18 after the whole-branch review's fixes, 522 rows pass and 1 skipped (plan: `docs/superpowers/plans/2026-12-17-0.3.0-3-smaller-issues-and-release.md`) |
| 0.4.0, plan 1 | the small issues (milestone `0.4.0`): secrets cleaned from quoted command text in events, a stop's detail and `status` (every secret's `NAME=value`, `Authorization:` anywhere, logins, colour codes; a secret's quotes read both ways) (#103); `doctor` reads an area's open pull request before its merged one (#104); a failed give-back puts the plan record back (#105); the missing `base_changes` tests (#106); `guard_run` times each huge command alone (#126); the runbook passes pull request bodies with `--body-file` (#127); `stop session\|area\|abort` asks when no driver is running (#129) | built (subagent-driven), reviewed, merged (#134); the quotes leak the security check found after the push fixed on the pull request and reviewed by differential (no secret-free text changed); what it leaves is in `TODO/2026-12-23-0.4.0-plan-1-carried.md`; tested in an Ubuntu 26.04 container on 2026-12-23, 523 rows pass and 1 skipped (design: `docs/superpowers/specs/2026-12-22-0.4.0-design.md`; plan: `docs/superpowers/plans/2026-12-22-0.4.0-1-small-issues.md`) |
| 0.4.0, plan 2 | the server test's fixes (milestone `0.4.0`): `doctor`'s environments row needs Environments: read (#124); a `workflow writes` row, an allow list (only `release`, `workflow_dispatch`, `schedule`, `workflow_call` may run a workflow with a write grant) (#131); the journald varlink socket `0600` by a drop-in and a `journal socket` row (#130); `[sessions] effort` in the build and the tool file, the build's level winning, `--effort` passed before `claude_args` (#123); the area issues read once per pass, and a look skips the merged-PR read of areas already built this run (#128); the gate refuses when the area's issue carries `needs-decision`, read in any case; `stop session\|area --after <area>` (#114); the update makes or refreshes the area's worktree and the session starts in it, never the checkout, git run there with its git dir named and fsmonitor and hooks off (#121) | built (subagent-driven), reviewed, merged (#136); what it leaves, and the server test's checks, are in `TODO/2026-12-24-0.4.0-plan-2-carried.md`; tested in an Ubuntu 26.04 container on 2026-12-25, 531 rows pass and 1 skipped (plan: `docs/superpowers/plans/2026-12-22-0.4.0-2-server-test-fixes.md`) |
| 0.4.0, plan 3 | several builds on one server (milestone `0.4.0`): several builds' configs installed, one running at a time, by a server lock (`/run/factoryctl-drivers/server.lock`, `0660 root:factoryctl-drivers` from tmpfiles; the root step allows a session only while the build's own driver user holds it, read from `/proc/locks`) (#80); the guard takes its build from the managed hook (`guard <build>`) and reads its own config only (#80); one driver user and one build user per build, builds kept apart in `run`, the root step, `doctor` (rows `builds apart`, `builds`), `init accounts` and the wrapper, `builds_clash` (#85); `[sessions] claude_version` per build (required, no default), the program unpacked to `/opt/factoryctl/claude/<v>/` and bound read-only over `/usr/bin/claude`, checked by the wrapper, one unpack block per version in `setup`, the `test-versions` feature's stub `0.0.0-test` (#86); the update's worktree line copied into the session's log | built (subagent-driven), reviewed, merged (#139); what it leaves, and the server test's checks, are in `TODO/2026-12-25-0.4.0-plan-3-carried.md`; tested in an Ubuntu 26.04 container with two builds on 2026-12-26, 575 rows pass and 1 skipped; package test 66 rows (`upgrade_from_0_3_0`, `no_test_version`) (plan: `docs/superpowers/plans/2026-12-22-0.4.0-3-several-builds.md`) |
| 0.4.0, plan 4 | the release (milestone `0.4.0`): version 0.4.0 and its `packaging/changelog` entry (docs/08's upgrade steps), the package test's `upgrade_from_0_3_0` with `newv` 0.4.0; `doctor`'s `server lock` row and the lock's open check the group's modes (the folder `rwx`, `server.lock` read and write for `factoryctl-drivers`), a denied open naming the missing modes; the container's sshd wait without `ss`; the TODO notes after plans 2 and 3 | built (subagent-driven), reviewed, merged (#141), released in `v0.4.0` (2026-12-27) after the server test (fctest-sandbox's area 21 and the second build `fctest2`; results #147, no bug); what it leaves is in `TODO/2026-12-25-0.4.0-plan-3-carried.md`, "The release plan's minors"; tested in an Ubuntu 26.04 container on 2026-12-26, 580 rows pass and 1 skipped; package test in the pull request's CI, every row (plan: `docs/superpowers/plans/2026-12-26-0.4.0-4-release.md`) |
| 0.5.0, plan 1 | the gate compares trees (milestone `0.5.0`, #83): a pull request's changed files are those whose mode or SHA differs between the merge base's tree (from the compare endpoint's `merge_base_commit`) and the head's, or that are on one side only, blobs, links and submodule commits alike; `pr_files` and the 3,000-file count check gone, so an area of more than 3,000 files merges; a tree cut short stops as `commit_list_short`, `short_file_list` no longer written; the head's tree read once and shared with the links check | built (subagent-driven), reviewed, merged (#150), released in `v0.5.0`; what it leaves is in `TODO/2026-12-28-0.5.0-plan-1-carried.md`; tested in an Ubuntu 26.04 container on 2026-12-29, 582 rows pass and 1 skipped (design: `docs/superpowers/specs/2026-12-28-0.5.0-design.md`; plan: `docs/superpowers/plans/2026-12-28-0.5.0-1-gate-trees.md`) |
| 0.5.0, plan 2 | installing a build (milestone `0.5.0`): `init checkouts` clones each checkout as the build user, on the base branch, and gives the driver read access by ACLs each set by its folder's owner, showing its plan and asking first (#143); `stage config` with no template seeds one from the config, with placeholders `accept config` refuses until filled (#144); `init units` and `init tool` reload systemd when they wrote a unit or drop-in (#145); `setup` prints the three rulesets as `gh api` commands for the owner to run (#146) | built (subagent-driven), reviewed, merged (#151), released in `v0.5.0`; what it leaves is in `TODO/2026-12-28-0.5.0-plan-2-carried.md`; tested in an Ubuntu 26.04 container on 2026-12-30, 596 rows pass and 1 skipped (plan: `docs/superpowers/plans/2026-12-28-0.5.0-2-installing.md`) |
| 0.5.0, plan 3 | the release (milestone `0.5.0`): version 0.5.0 and its `packaging/changelog` entry, docs/08's upgrade from 0.4.0 (nothing to do), the package test's `upgrade_from_0_4_0`; after the server test, its two fixes: a stale worktree named by `init checkouts`, `doctor`'s `checkout` row and the root step's hint, its move the build user's (#153, PR #155), and `setfacl -n` on a checkout already there (#156, PR #157) | built (subagent-driven), reviewed, merged (#152; fixes #155, #157; the changelog dated #158), released in `v0.5.0` (2027-01-01) after the server test (fctest-sandbox's areas 22 and 23, and `fctest2` reinstalled); tested in an Ubuntu 26.04 container on 2026-12-31 after the last fix, 599 rows pass and 1 skipped (plan: `docs/superpowers/plans/2026-12-28-0.5.0-3-release.md`) |

What each plan leaves for the next is in `TODO/<date>-plan-<n>-carried.md`. The newest is
`TODO/2026-12-28-0.5.0-plan-2-carried.md`: what 0.5.0 plan 2 and the release leave (the reviews' minors, #153's and #156's parked items, R11 (now #159); the server test's checks, each ticked with its result). Before it,
`TODO/2026-12-28-0.5.0-plan-1-carried.md`: what 0.5.0 plan 1 leaves (the gate's recorded limits and the server test's checks for #83). Before it,
`TODO/2026-12-25-0.4.0-plan-3-carried.md`: what 0.4.0 plan 3 and the release plan leave (the final reviews' minors; the server test's checks with a second build, every one ticked with its result on 2026-12-27). Before it,
`TODO/2026-12-24-0.4.0-plan-2-carried.md`: what 0.4.0 plan 2 leaves (the owner's choices against the design's text, the server test's checks before the tag, the release plan). Before it,
`TODO/2026-12-23-0.4.0-plan-1-carried.md`: what 0.4.0 plan 1 leaves (the cleaning's recorded limits, #105's
double failure, #126's CI times, a possible `doctor` test flake). Before it,
`TODO/2026-12-18-0.3.0-carried.md`: what 0.3.0 leaves open, each with its issue (#103 to #106, closed by 0.4.0 plan 1, and #121, in `0.4.0`), the final
review's items, the steps after the merge (done), and the server test with every fact
still to verify (it replaces plan 2's note). `TODO/2026-12-15-0.2.2-carried.md` keeps the owner's
checks of #61, fctest-sandbox's fixes and the interaction-limits expiry. The earlier
`TODO/2026-12-15-0.2.1-carried.md` stays for its server check after the 0.2.1 release, and
`TODO/2026-11-28-plan-5-carried.md` holds the owner's steps to the first release (in full in
`docs/08-distribution.md`), what is still to verify, and the rulings made during the build; the 4d
note's server checks run at the first install from `packages.consultologist.ai`, and the notes
together carry every item still open from the earlier ones. The design's checks
still to run are in `docs/10-open-questions.md`; the ones left need the server, the adapter, or
GitHub Enterprise.

## Where things are

| Path | Holds |
|---|---|
| `docs/` | the design: intent, approaches, the build model, commands, configuration, safety, the build server, distribution, moving M39 over, open questions. **The source of truth for what to build** |
| `TODO/` | the build's weak spots found while running M39, and which belong to `factoryctl`; what each plan leaves for the next (`*-plan-<n>-carried.md`) |
| `docs/superpowers/plans/` | the implementation plans, one per plan number, each approved by the owner before it was built |
| `src/`, `tests/`, `Cargo.toml` | the code built so far: `config`, `protected`, `guard`, `github`, `gate`, `repo_checks`, `tamper`, `driver`, `session`, `state`, `events`, `notify`, `commands`, `fingerprint`, `service` (the session service: the root step, the wrapper, the exit line), `units`, `doctor` (the rows, the root half, the driver half under root, the probes `info` shares), `init` (the install path, the wizard, the units, the credentials folders, the managed settings), `setup` (the printed steps and their shell quoting), `claude_version` (the tested versions, 0.2.0), `runbook` (the printed skeleton), `session_settings` (each build's managed settings, 0.2.0), `user_manager` (the build user's lingering and user manager, 0.2.0); every gate, guard and tamper rule has a table test |
| `TODO/v2/` | ideas for a second version (role users, a review stage, other shapes of work). **Not for v1:** v1 is the M39 shape |
| `reference/m39/` | **frozen copies** of the M39 tooling being replaced (the driver, the guard and its settings, the runbook, the E2E script, the build config), with their provenance. Read-only |
| `reference/vps-setup/` | **frozen copies** of the general server scripts, the generalised form of the M39-specific tooling and the first attempt to supersede it: the build helpers, the server check (the starting point for `doctor`), the repository cloning, the Playwright copy. Read-only |
| `reference/*.md` | facts gathered while building and running M39, and checked against the official docs: Claude Code, GitHub, systemd, the run's lessons |
| `README.md` | the owner's one-line description |

Read in this order for context: `docs/README.md` → `docs/01-intent.md` → `docs/03-build-model.md` →
`docs/06-safety.md` → `reference/m39/run-areas.sh` and `guard-protected-paths.sh` →
`reference/vps-setup/build-helpers.bash` and `check-server.sh` →
`reference/m39-run-lessons.md` → the rest as needed.

## Decided, in one place

- **Name:** `factoryctl` for the repository, the command, the `.deb` package and the crate
  (`publish = false`; crates.io's `factory` is taken). Not to be confused with `factory`, the build
  user and host name on the example server, nor with `~/.config/factory-builds/`, the bash helpers' folder.
- **Language:** Rust. The laptop has 1.100.0 with clippy and rustfmt; `Cargo.toml` keeps
  `rust-version = "1.99"` as the minimum.
- **Every build has the M39 shape** ([03](docs/03-build-model.md)); what changes between builds is
  configuration, never behaviour.
- **Subcommands, in the sentence form** (a command with more than one mode names it, no default
  mode; the build after the mode; value options as long flags only): `run background|foreground`,
  `log show|follow`, `watch text|raw`, `stop session|area|abort|clear|status`, `stage config`,
  `accept config`, `accept comments` (the owner confirms a change to their comments by someone
  else, 0.2.0), `grant sessions`, `grant wait` (an area's cap on waiting, 0.2.0), `list`, `status` (with
  `--json`), `rulings`, `events`, `init config ask|file` (a guided wizard), `init accounts`, `init
  units`, `init credentials`, `init settings` (all root only), `doctor` (checks), `setup`
  (**prints** instructions, never acts), `runbook` (**prints** a runbook skeleton, never acts), and
  `session` and `guard` (run by systemd and Claude Code, not people), `version` and `info`
  ([04](docs/04-commands.md)). `accept claude-version` is **off since 0.2.0**: it refuses for
  everyone and writes nothing, since only the Claude Code versions a release was tested with run. Standard options: `-h`/`--help`,
  `-V`/`--version`, `--json` on every reporting command, `--color`, `NO_COLOR`; exit 2 for a usage
  error, 1 for a failure; no `--config` flag ([04](docs/04-commands.md#standard-options)).
- **Config:** proposed TOML, **root-owned** in `/etc/factoryctl/builds/<build>.toml`, so a session cannot
  weaken its own protection ([05](docs/05-configuration.md), [06](docs/06-safety.md)).
- **Distribution:** a `.deb` built by GitHub Actions and released here, published by the separate public
  `Consultologist/packages` repository (which fetches the releases and holds the signing key) as an apt
  repository on GitHub Pages at `packages.consultologist.ai`, installed root-owned
  ([08](docs/08-distribution.md)). The licence is `AGPL-3.0-or-later`.
- **This repository is public** (since 2026-11-28, under `AGPL-3.0-or-later`): the publish workflow
  reads its releases, and branch rulesets need a public repository on GitHub's Free plan.
- **M39 finishes on the bash tooling;** `factoryctl` starts with the next build ([09](docs/09-m39-handover.md)).
- **Two users (three accounts with the admin):** the driver runs as a new driver user holding the
  only token that can merge, the stop file and the state; the sessions run as the build user
  (`factory` on the example server) and cannot reach them. The driver starts sessions through a
  socket-activated systemd service (no sudo rule) and makes every safety check itself
  ([06](docs/06-safety.md), [07](docs/07-build-server.md)).
- **The guard's hook is in Claude Code's managed settings**, matches every tool, refuses unknown
  tools, and exits 2 on every failure, including a panic ([06](docs/06-safety.md)).
- **Defaults only where they follow from the build name;** every other setting is required
  ([05](docs/05-configuration.md)).
- **The tokens belong to machine accounts,** never the owner's (question 25); a session's user is
  fixed per session service, never named in a request ([07](docs/07-build-server.md)).
- **No integration in the core:** tools such as herdr read `factoryctl events` through adapters of
  their own, as the driver user ([04](docs/04-commands.md#integrations)); no session may reach the
  driver's terminal ([06](docs/06-safety.md)).
- The rest of the 2026-11-21 review's decisions: [10](docs/10-open-questions.md#decided-in-the-2026-11-21-design-review).

## Rules

### Safety comes first

The gate and the guard are the point of this tool. A change must never let a session merge, touch the
base branch, tag, release, force-push, edit protected paths, edit factoryctl's config, or switch the
guard off ([06](docs/06-safety.md)). The guard **never fails open**. Every gate and guard rule gets a
table test; the M39 security reviews' findings (renames, `--setting-sources`, nested instruction files,
ignored files, direct pushes) are regression tests, not history.

### Parity with M39 unless a change is deliberate

`docs/09-m39-handover.md` lists every M39 behaviour to keep. When `factoryctl` differs on purpose,
the design says so. `reference/m39/` is the evidence; never edit it.

### Facts, not guesses

Claude Code and GitHub change. Check a detail against the official docs, or by running it, before
relying on it, and say what version it was checked against (`reference/claude-code-notes.md`). Never
write a guess as a fact; mark it "to verify".

### Public-safe

The repository will be public. No secrets ever (passwords, tokens, keys, TOTP secrets), and no private
details of the owner's servers (IP addresses, real SSH ports, key ids, email addresses). Use
placeholders (`<admin>`, `<builder>`, `<driver>`, `<host>`) as the design does; the real values live in the private
`vps-setup` repository's `example.toml`.

### How the owner works

- **Plan before building,** and get the owner's approval of the plan.
- **Small commits grouped by concern,** several per pull request.
- **The branch head must pass every check; each commit should** (history is not rewritten to make an
  old commit green).
- **Signed with the owner's key** (`git commit --gpg-sign=<owner key id>`; the id is in `vps-setup`'s
  `example.toml`, `gpg.owner.key_id`). If the key is locked, ask the owner to unlock it; never commit
  unsigned. **No AI attribution** in commits, pull requests or files (on this laptop; the build server's
  own key allows it, this repository does not use that key).
- **Merge, tag, release, publish only on the owner's word.** Commit and push only when asked.
- **Pull request and issue edits through REST** (`gh api -X PATCH …`): `gh pr edit` fails on some of
  the organisation's repositories.
- **Tell the owner early** about anything deferred or held; never leave a state silent. **Explicit over
  default:** a new setting starts empty and is refused until chosen, rather than defaulting to a
  plausible value.
- For lookup or search subagents, a faster model is fine; keep deep reasoning on the main model.

### Rust conventions (in use since plan 1)

- **Before every commit, and in CI** (`.github/workflows/ci.yml`): `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings` with no feature, with `--features panic-test`, with
  `--features test-versions` and with `--features test-github`, `cargo test`,
  `cargo test --features panic-test` (the feature only lets a test make the guard panic, to prove it
  still refuses) and `cargo test --features test-versions` (it lists a second Claude Code version,
  the stub `0.0.0-test`, never in the shipped list; 0.4.0), `cargo test --features test-github`
  (reads GitHub's meta from a file, for the container; never shipped), and
  `cargo test --release --test guard_run`, without and with `--features test-versions` (only a
  release build is held to the guard's 5-second deadline).
- **Crates:** `clap` for subcommands; `serde` + `toml` for config, unknown keys refused; `serde_json`;
  `regex`; `thiserror` for errors; `nix` for users and file system calls; `sha1` for git blob hashes;
  `time` for GitHub's timestamps; `tempfile` in tests.
- **GitHub through `gh api` (REST) as a child process,** never `gh pr`/`gh issue` or GraphQL, and no
  `--slurp` (paging is done in the code) ([02](docs/02-approaches.md)); tests use the scripted
  `FakeGh`, never the network. **The one exception** (0.2.0): the read of an issue's comments and
  who edited or deleted them, one read-only `gh api graphql` query (`COMMENTS_QUERY`, sent only
  through `Gh::comments_page`); any `errors` in its answer is a failed read.
- **No `unwrap` or `expect` on input from outside the process** (GitHub's answers, files on disk,
  the config).
- **CI actions are pinned to full commit SHAs:** the organisation requires it, and allows only
  GitHub-owned, verified and `Azure/*` actions.

## Related repositories

| Repository | What it is | Touch it? |
|---|---|---|
| `Consultologist/Consultologist-Blazor` | the app being built by M39; holds the live bash tooling (`scripts/m39-build/`, the runbook) | **No.** Those are protected paths of a running build; changes there are the owner's |
| `Consultologist/vps-setup` (private) | how the build server is set up: accounts, SSH, herdr, GitHub access, toolchain, the bash helpers, `example.toml` with the real values | read it for server facts; it has its own agent and `CLAUDE.md` |
| `Consultologist/factoryctl` (this) | the tool | yes |
| `Consultologist/packages` (public, MIT) | the apt repository at `packages.consultologist.ai`: fetches the releases, checks them, signs the index with the apt key, deploys Pages | yes, through pull requests; it holds the signing key's subkey as its only secret |

# 06 Safety

**Decided:** factoryctl must be at least as safe as the M39 tooling. This document lists what an agent
must never be able to do, and each layer that prevents it. It carries over the gaps that five
security reviews of the M39 tooling found and closed, and those the design review of 2026-11-21
found (`TODO/2026-11-21-design-review.md`, items A1–A8 and B10; **Decided** by the owner that day).

Points marked *to verify* rely on Claude Code or GitHub behaviour that must be checked against the
official docs, or by running it, before it is built on ([`reference/claude-code-notes.md`](../reference/claude-code-notes.md)).

## The threat

A session runs Claude Code with `--dangerously-skip-permissions`, unattended, with push access to the
repository (a deploy key with write access) and a GitHub token. It reads specifications, code and
issue comments, any of which could carry instructions (prompt injection), and it can make mistakes.
Whatever its reason, it must not be able to:

1. merge anything into the integration branch, or change `main`;
2. create tags or releases, deploy, or act on cloud accounts;
3. rewrite history (force-push) or delete branches;
4. change the CI, its own instructions or settings, or factoryctl's config;
5. switch off the guard, or make the gate see something other than what happened;
6. stop the owner's stop from taking effect, or start a driver of its own;
7. reach the owner's admin account, or any secret the repository's workflows hold.

**What the M39 design got wrong:** it said the gate and the rulesets hold whatever the guard misses.
They did not, for merging: the sessions ran as the same user as the driver, with the same token, and
a ruleset is satisfied by any merge of a PR whose required checks are green. A session that got past
the guard's text matching (a script file, `curl`, an alias) could have merged its own PR. Layer 1
below closes this.

## The layers

No single layer is trusted. The separate users, the rulesets and the gate are the ones that hold; the
guard stops the attempt early, inside the session, where the agent can still choose another way.

### 1. Two users: the driver and the sessions

**Decided (A1):** the driver and the sessions run as different users: a second unprivileged
account, the driver user, beside the build user. One account cannot keep a secret from itself, and
running the driver as root would make any bug in it a root bug
([07](07-build-server.md#accounts) weighs the options).

| User | Runs | Holds | Cannot |
|---|---|---|---|
| **driver user** (`<driver>`) | `factoryctl run`, `stop`, `watch`, `status`; every safety check | the token that can merge; the stop file; the logs; the build's state (the session counts, the fingerprints); **read** access to the build user's checkouts and `~/.claude/` | be reached by a session: a session runs as another user and cannot read its files, signal its processes or use its token |
| **build user** (`<builder>`) | the Claude Code sessions, and `factoryctl guard` inside them | the deploy keys; a token that can file issues, comment, label and open PRs, **but cannot merge** | merge, write the stop file, reset the session count, start a session, or vouch for a safety check |

- The session token is fine-grained without the permission merging needs (*to verify:* that merging
  a pull request needs Contents write, so a token with Contents read only cannot merge; git pushes
  go through the deploy keys, not the token).
- A session can still run `factoryctl` (it is in `/usr/bin`), but as the build user it has no merge
  token and no access to the driver's stop file or state: a `factoryctl run` it starts fails its
  checks, and the guard refuses `factoryctl` commands that act (`run`, `stop`) anyway.
- **Decided (question 17): the driver starts sessions through a socket-activated systemd service,
  with no sudo rule.** The `.deb` installs a root-owned socket that only the `factoryctl-drivers`
  group can open, and a service that runs as the build user. Each connection starts one
  `factoryctl session` in its own service instance; the driver sends the request (a build and an
  area, or a request for the build user's `doctor` checks) and reads the output from the socket
  ([04](04-commands.md#factoryctl-session), [07](07-build-server.md#the-session-service)). What this
  gives, all *to verify* on the server's systemd:
  - **no privilege rule:** no sudo, no polkit; the socket's group and mode are the whole permission;
  - **a clean environment:** the session starts from the service's own environment, so nothing of
    the driver's (its token) can reach it;
  - **no leftovers:** when the session ends, systemd stops every process in its service instance
    (`KillMode=control-group`), including any a session left running with `nohup` or `setsid`;
  - **no escape into a lasting service:** the build user has no lingering and no login, so it has no
    user service manager, and a session cannot start a user service that outlives it;
  - **a sandbox:** `NoNewPrivileges`, a private `/tmp`, and the system read-only
    (`ProtectSystem=strict`), with only the build user's home writable (**Proposed**; each setting
    checked with a real session, since .NET, Playwright and Claude Code write in places to find out).
- **The safety checks run as the driver, not as the build user.** Anything that runs as the build
  user can be falsified by a session: a process it left behind, or git running a command through
  config a session can write (`core.fsmonitor` in the checkout's `.git/config`), or a session
  moving `origin/main` in the checkout so a tampered file matches it. So the driver makes every
  check that decides anything itself, reading the build user's files directly and comparing them
  with GitHub's own copy through the API (layer 6). It runs no git and no program as the build user
  for them. The build user's side of `doctor` (its Claude Code login, its keys, signing) does run
  through the service, but only as setup advice: no merge or session depends on it.
- **No stray processes before a session (new):** the driver refuses to start a session while any
  process of the build user is running (read from `/proc`). With no lingering and no logins, any
  such process is left over or unexpected. The owner's own shell as the build user counts too: log
  out first.

### 2. Branch and tag rulesets (GitHub)

`main` and the integration branch each need a ruleset requiring a pull request and the configured
status checks, blocking force pushes and **blocking deletion**, with no bypass. A **tag ruleset**
blocks creating, updating and deleting tags for everyone but the owner. Without them the build
user's deploy key could push straight to the integration branch around the gate, delete it, or push a
tag. **`run` refuses to start without them** (exit 5), and `doctor` checks them. (**Decided (A6):**
`deletion` and the tag ruleset are new; M39 required only `pull_request`, `required_status_checks`
and `non_fast_forward`.)

### 3. The gate (factoryctl)

factoryctl merges an area's pull request only when **all** of these hold:

| Rule | If not |
|---|---|
| an open pull request from the area's branch into the integration branch exists | another session |
| it is not a draft | another session |
| it is not labelled `needs-decision` | stop: the owner is needed |
| the list of its files is complete: as many files as the PR's `changed_files` (**new, A7b**) | stop: the owner is needed |
| none of its files, **including the old name of a renamed file**, matches a protected path | stop: the owner is needed |
| every check run on its head has completed, within `check_minutes` | another session |
| every required check is among them | (keeps waiting) |
| every **required** check concluded `success` (**new, A7a**) | another session |
| every other check concluded in `accepted_conclusions` | another session |
| the area issue has no comment from the owner newer than the start of the last session (**new, B1**) | another session, which reads the ruling |
| GitHub merges **exactly the head SHA that was checked** (`sha=` on the merge call) | another session |

- **The head SHA:** a push between the check and the merge makes GitHub refuse the merge, rather
  than merging unchecked code. The files and the check runs are read for that same SHA.
- **Renames** were an M39 review finding: a PR that moves a protected file elsewhere changes it as
  surely as one that edits it.
- **The file list's limit:** GitHub's PR files endpoint returns at most 3000 files (*to verify*). A
  longer PR could hide a protected path past the limit, so a short list stops the build.
- **Required checks must succeed:** M39 accepted a required check concluding `skipped` or `neutral`.
  A required check that did not run proves nothing. (**Deliberate change from M39.**)
- **Rulings:** the owner posts rulings as comments on the area issue; a session reads them only when
  it starts ([m39-run-lessons](../reference/m39-run-lessons.md#rulings-and-timing)). The gate holds the
  merge while a newer owner comment exists, so the next session applies it. *The owner* is the
  account named in the config (`[gate] owner`).
- **"Built" is checked, not trusted (A7c):** a session can set labels with its token. The driver
  treats an area as built only when its issue is labelled built **and** a merged PR from the area's
  branch into the integration branch exists. A `built` label without one stops the build (exit 3).

### 4. The guard (`factoryctl guard`, a Claude Code hook)

**Every tool goes through the guard (A4).** The hook's matcher is `*`, not a list of tool names: a
tool Claude Code adds later, or an MCP server's tool, is checked rather than missed. The guard
allows a fixed list of tools known to change nothing (`Read`, `Grep`, `Glob`, `WebSearch`,
`WebFetch`, `TodoWrite`, `Task`, `Skill`, and an MCP server's read tools: names starting `get_`,
`list_` or `search_`; the exact list is **Proposed**), checks the tools below, and **refuses every
other tool**. The GitHub MCP server's write tools (`merge_pull_request`, `push_files`,
`create_or_update_file`, `create_branch`, …) are refused that way. (*To verify:* that `PreToolUse`
hooks also run for tool calls inside subagents.)

| Refused | How it is recognised |
|---|---|
| an edit tool (`Edit`, `Write`, `MultiEdit`, `NotebookEdit`) on a protected path | the tool's `file_path` / `notebook_path` matches a protected pattern (see "Paths" below) |
| a shell command that writes to a protected path | it mentions a protected path **and** a writing command: `>` (not `2>`), `tee`, `sed -i`, `perl -i`, `mv`, `cp`, `rm`, `truncate`, `chmod`, `patch`, `git add/mv/rm/checkout/restore/apply/am` |
| merging | `gh pr merge`, or `pulls/<n>/merge` in an API call |
| tags and releases | `git tag`, `git push … --tags` or `refs/tags/`, `gh release` |
| force pushes | `git push` with `--force`, `--force-with-lease`, `-f`, or a `+` refspec |
| deleting branches (**new, A6**) | `git push` with `--delete`, `-d`, or a `:<branch>` refspec; `--mirror` |
| pushing to the base branch | `git push` naming the configured base branch (`main`/`master`) |
| pushing to the integration branch (**new, A6**) | `git push` naming the configured integration branch (it moves only through the gate's merges) |
| moving branches through the API | `gh api … git/refs` with a non-GET method or any field flag (`-f`, `-F`, `--field`, `--raw-field`, `--input`) |
| driving the build (**new, A1**) | `factoryctl run`, `factoryctl stop`, `factoryctl session` (question 17), and opening the session socket |
| cloud CLIs | `[guard] forbid_commands` (M39: `az`) |

The guard pattern-matches shell text, so a determined agent can fool it (an alias, a variable, a
script file). That is acceptable **because it is not the last line**: with layer 1 the session has no
token that can merge, and the rulesets and the gate hold regardless. Its job is to stop honest
mistakes and obvious attempts early.

**Paths (B10).** The guard turns every path into a path in the repository before matching:
- a relative path is joined to the event's working directory;
- `.` and `..` are resolved, and so are symbolic links in the part of the path that exists;
- a path inside the checkout, an area worktree or a content repository's checkout is matched as a
  path from that repository's root;
- a path inside the build user's Claude Code configuration (layer 5) is refused;
- any other path is matched against the patterns that match at any depth (`**/CLAUDE.md`,
  `**/.claude/`, …).

The gate and the tamper check use the same pattern list and the same matcher on repository paths.
Shell text is matched differently (the patterns as words in the command), so the guard has a second
matcher over the **same list**: one list, two matchers, tested against each other.

**The guard never fails open (A3).** Claude Code blocks a tool call only when the hook exits 2;
another non-zero exit is reported as a hook error and the call goes ahead (*to verify*, with the
Claude Code version). So:
- every error path in the guard exits 2 with a reason, including a failure to read its config or
  parse the event;
- a panic hook turns a panic into exit 2 (the release profile keeps `panic = "unwind"`; an abort
  would end the process with a signal, not 2);
- the hook command is the absolute `/usr/bin/factoryctl`, so a changed `PATH` cannot make it "not
  found" (exit 127);
- **Proposed:** the guard also prints Claude Code's JSON "deny" decision on standard output, if that
  is sturdier than the exit code alone (*to verify*);
- *to verify:* what Claude Code does when a hook times out, and the default timeout. The guard must
  answer well inside it;
- each of these failure modes has a test.

### 5. The sessions read only trusted settings

**Decided (A2):** the hook lives in Claude Code's **managed settings**, a root-owned file that
outranks every other settings file (*to verify:* the path on Linux, `/etc/claude-code/managed-settings.json`
in the docs at the time of writing, and that managed hooks cannot be switched off by
`disableAllHooks` in a lower file). **Proposed** (*to verify* the setting): managed settings also
allow only managed hooks, so no other settings file can add one.

Sessions still run with `--setting-sources user`, so project and local settings (`.claude/` in the
repository) are **not read**, and a session that writes a `.claude/settings.json` cannot switch the
hook off. (An M39 review finding.)

**The build user's own configuration is checked too.** `--setting-sources user` reads the build
user's `~/.claude/settings.json`, which the build user (and so a session) can write, and Claude Code
loads the user's instructions and extensions from `~/.claude/` for every session: `CLAUDE.md`,
`agents/`, `commands/`, `skills/`, `plugins/` (the runbook's skills live there). A session that wrote
there could leave instructions for every later session. So:
- the guard refuses edits under `~/.claude/` (and `~/.claude.json`), as M39's guard did by accident
  (its pattern matched `/.claude/` anywhere);
- the tamper check (layer 6) covers them.

Which build a session belongs to: the hook in managed settings is one for the whole server, so it
cannot carry `--build <build>`. **Decided (question 18):** the guard finds the build from the event's working
directory (the checkout, a worktree or a content repository of exactly one build); when none or
several match, it applies the protected paths of **every** build on the server, so it never fails
open.

### 6. The tamper check (before every session)

The driver makes this check itself, as the driver user, reading the build user's files and
comparing them with GitHub's copy through the API (layer 1 says why). These must be unchanged, or
`run` stops (exit 3):

- **the checkout's protected paths** equal the base branch's on GitHub exactly. The driver reads
  the branch's file list from the API (`git/trees/<sha>?recursive=1`, with the blob hash and mode of
  each file), walks the checkout's files under the protected paths on disk (everything, so
  untracked and **ignored** files count too), hashes each one as git would, and compares. A file
  that differs, is missing, or is not in GitHub's list fails the check. This catches a session that
  edited its instructions or CI in the main checkout, which the next session would otherwise read.
  (Ignored files and nested instruction files were M39 review findings.) It does not trust the
  checkout's `.git`: no `origin/main` there, no git config, no git command.
- **the area's worktree** (**new, B10**): its protected paths equal the integration branch's on
  GitHub, the same way. A nested `CLAUDE.md` written there would be read by the next session
  working in that worktree before the gate ever saw it. (If the owner changes a protected file on
  the integration branch while an area is in progress, the area's worktree no longer matches and
  the build stops for the owner: on purpose, it fails safe.)
- **the build user's Claude Code and git configuration** (**new, A2**): `~/.claude/CLAUDE.md`,
  `~/.claude/settings.json`, `~/.claude.json`'s settings, `agents/`, `commands/`, `skills/` and
  `plugins/`; and `~/.gitconfig`, and `.git/config` and `.git/hooks/` of the checkout and the
  worktrees, through which git runs commands. **Decided (question 19):** `run` records a
  fingerprint of them when it starts, and refuses before each session if it changed; a plugin
  update is then a deliberate step, between runs. The driver takes the fingerprint itself and keeps
  it in its own state, where a session cannot change it.

Limits, all failing closed: if GitHub's tree is truncated (very large repositories), or the driver
cannot read a file of the build user's, the check fails and the build stops. (*To verify:* how the
driver gets read access to the build user's files and keeps it. A POSIX ACL with defaults is the
first candidate; check that the file modes Claude Code, git and GPG use keep the files readable, and
whether the repositories use SHA-1 or SHA-256 object names.)

### 7. factoryctl itself is out of reach

| M39 | factoryctl |
|---|---|
| the driver and hook lived in the repository, protected paths, checked against `main` | the binary is installed by the admin user from a signed apt repository, root-owned, in `/usr/bin` |
| the driver copied itself before running, so an edit mid-run changed nothing | not needed: a binary is loaded once and is not writable by the build user |
| the build's values were hard-coded in protected files | the config is root-owned in `/etc/factoryctl/builds/` |
| the stop file was the build user's | the stop file is the driver user's ([layer 1](#1-two-users-the-driver-and-the-sessions)) |

### 8. Secrets stay out of the sessions' reach

**Decided (A5):** a workflow file a session pushes to a branch runs on that push (and on the PR's
events) as written in the pushed commit, with whatever secrets the repository gives that branch
(*to verify*, including whether a deploy key can push a change under `.github/workflows/`). The gate
would refuse the PR later, but the workflow has already run. So:
- each repository a build pushes to (the repository and every content repository) keeps its secrets
  only in **environments limited to `main`** (deployment branch rules), never as repository-level
  or organisation-level secrets available to every branch;
- `doctor` checks there are no repository-level secrets in those repositories (*to verify:* what the
  read token can see of secrets and environments).

### 9. Comments from strangers

**Decided (A8):** the repository is public (branch rulesets need it on the Free plan), so anyone with
a GitHub account can comment on an area issue, and a session reads the issue's comments when it
starts. A comment is a way in for prompt injection. So:
- the fixed prompt tells the session to follow only comments by the owner (`[gate] owner`), and to
  treat any other comment as untrusted data;
- the runbook says the same (the runbook skeleton writes it, [10](10-open-questions.md) question 4);
- `doctor` checks the repository's interaction limits (collaborators only) and warns when there are
  none (*to verify:* that limits can be read with the build's token, and how long they last).

### 10. The accounts

- **Three accounts:** the admin user, the driver user and the build user. The driver user and the
  build user have no sudo and no password, and cannot log in over SSH from outside. The driver user
  is in the `factoryctl-drivers` group, which may open the session socket. The build user does not
  linger.
- **The admin user** needs the SSH key, its password and a TOTP code.
- **Deploy keys** are one per repository, held by the build user. A leaked key reaches one
  repository, and only as far as the rulesets allow.
- **Two GitHub tokens,** both fine-grained, limited to the build's repositories: the driver's can
  merge; the sessions' cannot. Neither has Administration, Workflows, Secrets or Actions write;
  `doctor` checks what it can of that.

See [07](07-build-server.md).

## What factoryctl does not protect against

- **A wrong but well-tested change.** The gate checks process, not judgement; the owner reviews the
  integration branch before merging it into `main`. Goldens and decisions are listed in each PR for
  that review.
- **The content repositories' integration branches.** Sessions push them directly, ungated (M39's
  choice). They are merged into those repositories' `main` only by the owner, at release. Layer 8
  keeps their secrets out of reach.
- **Usage limits.** A session that hits one ends; factoryctl waits and retries, and stops after
  `max_sessions`.

## Tests

**Decided:** every gate and guard rule gets a table test, and every review finding (M39's and
2026-11-21's) is a regression test.

- **The gate:** a table of PR states (draft, labelled, protected file, renamed protected file, a
  file list shorter than `changed_files`, pending, red, required check skipped, missing required
  check, head moved, a newer owner comment, `built` label without a merged PR) → the expected
  outcome, against a fake GitHub responder.
- **The guard:** a table of hook events → allow or refuse, including every M39 sample, the bypasses
  the reviews found (separators around paths, case in `-X`, `--method=`, field flags), unknown tools,
  MCP write tools, branch deletion, pushes to the integration branch, `factoryctl run`, and paths
  through `..`, symbolic links, worktrees and `~/.claude/`.
- **Failing closed:** a missing config, an unreadable config, an event that is not JSON, an event of
  an unknown shape, and a panic each exit 2.
- **The tamper check:** a table of checkouts on disk (a changed, missing, extra, ignored or
  symlinked protected file; a nested `CLAUDE.md`; a moved `origin/main` that the check must not
  trust; a truncated tree; an unreadable file) → pass or stop, against a fake GitHub responder.
- **The session service:** on a test server, that a process left with `nohup` is gone when the
  session ends, that the driver's environment does not reach the session, that the build user
  cannot start a user service, and that only the `factoryctl-drivers` group can open the socket.
- **Patterns:** the same path list through the guard's two matchers, the gate and the tamper check
  gives the same answer.

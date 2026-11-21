# 06 Safety

**Decided:** factoryctl must be at least as safe as the M39 tooling. This document lists what an agent
must never be able to do, and each layer that prevents it. It carries over the gaps that five
security reviews of the M39 tooling found and closed.

## The threat

A session runs Claude Code with `--dangerously-skip-permissions`, unattended, as the build user,
with push access to the repository (a deploy key with write access) and a GitHub token. It reads
specifications, code and issue comments, any of which could carry instructions (prompt injection),
and it can make mistakes. Whatever its reason, it must not be able to:

1. merge anything into the integration branch, or change `main`;
2. create tags or releases, deploy, or act on cloud accounts;
3. rewrite history (force-push);
4. change the CI, its own instructions or settings, or factoryctl's config;
5. switch off the guard, or make the gate see something other than what happened;
6. reach the owner's admin account.

## The layers

No single layer is trusted. The gate and the rulesets are the ones that hold; the guard stops the
attempt early, inside the session, where the agent can still choose another way.

### 1. Branch rulesets (GitHub)

`main` and the integration branch each need a ruleset requiring a pull request and the configured
status checks, and blocking force pushes, with no bypass. Without them the build user's key could
push straight to the integration branch around the gate. **`run` refuses to start without them**
(exit 5), and `doctor` checks them.

### 2. The gate (factoryctl)

factoryctl merges an area's pull request only when **all** of these hold:

| Rule | If not |
|---|---|
| an open pull request from the area's branch into the integration branch exists | another session |
| it is not a draft | another session |
| it is not labelled `needs-decision` | stop: the owner is needed |
| none of its files, **including the old name of a renamed file**, matches a protected path | stop: the owner is needed |
| every check run on its head has completed, within `check_minutes` | another session |
| every required check is among them | (keeps waiting) |
| every conclusion is in `accepted_conclusions` | another session |
| GitHub merges **exactly the head SHA that was checked** (`sha=` on the merge call) | another session |

The last rule means a push between the check and the merge makes GitHub refuse the merge, rather
than merging unchecked code. The rename rule was a review finding: a PR that moves a protected file
elsewhere changes it as surely as one that edits it.

### 3. The guard (`factoryctl guard`, a Claude Code hook)

Runs before every `Edit`, `Write`, `MultiEdit`, `NotebookEdit` and `Bash` call, and refuses (exit
2, with a reason Claude reads):

| Refused | How it is recognised |
|---|---|
| an edit tool on a protected path | the tool's `file_path` / `notebook_path` matches a protected pattern |
| a shell command that writes to a protected path | it mentions a protected path **and** a writing command: `>` (not `2>`), `tee`, `sed -i`, `perl -i`, `mv`, `cp`, `rm`, `truncate`, `chmod`, `patch`, `git add/mv/rm/checkout/restore/apply/am` |
| merging | `gh pr merge`, or `pulls/<n>/merge` in an API call |
| tags and releases | `git tag`, `git push … --tags` or `refs/tags/`, `gh release` |
| force pushes | `git push` with `--force`, `--force-with-lease`, `-f`, or a `+` refspec |
| pushing to the base branch | `git push` naming `main`/`master` (the configured base branch) |
| moving branches through the API | `gh api … git/refs` with a non-GET method or any field flag (`-f`, `-F`, `--field`, `--raw-field`, `--input`) |
| cloud CLIs | `az` (proposed: a configurable list) |

The guard pattern-matches shell text, so it can be fooled by a determined agent (an alias, a
variable, a script file). That is acceptable **because it is not the last line**: the rulesets and
the gate hold regardless. Its job is to stop honest mistakes and obvious attempts early.

**The guard never fails open:** if it cannot read its config or parse the event, it refuses.

### 4. The sessions read only trusted settings

Sessions run with `--setting-sources user --settings <the build's settings file>`. Project and
local settings (`.claude/` in the repository) are **not read**, so a session that writes a
`.claude/settings.json` cannot switch the hook off. (A review finding.) The build's settings file
is root-owned.

### 5. The tamper check (before every session)

The checkout's protected paths must equal `origin/<base branch>` exactly: no modified, untracked or
**ignored** files under them (`git status --porcelain --ignored --untracked-files=all`). Otherwise
`run` stops (exit 3). This catches a session that edited its instructions or CI in the main
checkout, which the next session would otherwise read. (Ignored files and nested instruction files
were review findings.)

### 6. factoryctl itself is out of reach

| M39 | factoryctl |
|---|---|
| the driver and hook lived in the repository, protected paths, checked against `main` | the binary is installed by the admin user from a signed apt repository, root-owned, in `/usr/bin` |
| the driver copied itself before running, so an edit mid-run changed nothing | not needed: a binary is loaded once and is not writable by the build user |
| the build's values were hard-coded in protected files | the config is root-owned in `/etc/factoryctl/builds/` |

### 7. The accounts

- **The build user has no sudo and no password,** and cannot log in over SSH from outside.
- **The admin user** needs the SSH key, its password and a TOTP code.
- **Deploy keys** are one per repository. A leaked key reaches one repository, and only as far as
  the rulesets allow.
- **The GitHub token** is fine-grained, limited to the organisation's repositories and the
  permissions the build needs.

See [07](07-build-server.md).

## What factoryctl does not protect against

- **A wrong but well-tested change.** The gate checks process, not judgement; the owner reviews the
  integration branch before merging it into `main`. Goldens and decisions are listed in each PR for
  that review.
- **The content repositories' integration branches.** Sessions push them directly, ungated (M39's
  choice). They are merged into those repositories' `main` only by the owner, at release.
- **Usage limits.** A session that hits one ends; factoryctl waits and retries, and stops after
  `max_sessions`.

## Tests (proposed)

- **The gate:** a table of PR states (draft, labelled, protected file, renamed protected file,
  pending, red, missing required check, head moved) → the expected outcome, against a fake GitHub
  responder.
- **The guard:** a table of hook events → allow or refuse, including every M39 sample and the
  bypasses the reviews found (separators around paths, case in `-X`, `--method=`, field flags).
- **Patterns:** the same path list through the guard, the gate and the tamper check gives the same
  answer.

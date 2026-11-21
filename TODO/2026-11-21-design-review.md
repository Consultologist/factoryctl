# Design review (2026-11-21)

**Decided (2026-11-21):** the owner agreed to every recommended answer below (A1–A8, B1–B10,
C1–C6, D1–D4). The decisions are written into `docs/`; the list of what went where is in
`docs/10-open-questions.md`, "Decided in the 2026-11-21 design review". New open questions raised by
the decisions: 17 (how the driver runs things as the build user), 18 and 19.

A review of `docs/` (01–10) against the M39 evidence in `reference/` and `TODO/`. Nothing in `docs/`
has been changed yet. Items marked *to verify* are claims about Claude Code or GitHub to check
against the official docs before relying on them.

**Verdict:** the build model, the commands and the config structure hold up. The two stop modes,
`run` refusing a stale stop file, the single protected-path list and refusing unknown config keys
all fix real M39 problems. But `06-safety.md` claims more than the design delivers: there are routes
by which a session could merge, tag or reach secrets without passing the gate. Most already exist in
M39, but the design says they are closed.

## The issues at a glance

Each issue in one line, with the recommended answer. The sections after this give the detail.

### A. Safety (settle before planning)

| # | Issue | Recommended answer |
|---|---|---|
| A1 | Sessions hold the same token and user as the driver, so they can merge a green PR themselves, delete the owner's stop file, or run `factoryctl` | Run the driver and the sessions as **two users with two tokens**. The driver user holds the merge token, the stop file and the state. The session token can't merge (*to verify:* which permission merging needs) |
| A2 | `~/.claude/` is writable by the session user. A session could switch hooks off or leave instructions for later sessions | Put the hook in **root-owned managed settings**. Add `~/.claude/` (instruction files, agents, plugins) to the tamper check |
| A3 | The guard lets the tool call through if it crashes: Claude Code blocks only on exit 2 (*to verify*) | A panic hook that exits 2; the absolute `/usr/bin/factoryctl` in the hook command; a test for each failure mode; consider a JSON deny decision |
| A4 | The guard's matcher misses MCP tools, and the GitHub MCP server can merge and push | Match **every** tool: allow a list of known read-only tools and refuse the rest, or run sessions with no MCP servers or a read-only one |
| A5 | A pushed workflow file runs with the repository's secrets before the gate ever sees the PR (*to verify*) | Keep secrets only in **environments limited to `main`**. `doctor` checks there are no repository-level secrets in any repository the build pushes to |
| A6 | Nothing blocks deleting branches or creating tags with the deploy key | `run` also requires the **`deletion` rule and a tag ruleset**. The guard also refuses deletes, `--mirror`, and pushes straight to the integration branch |
| A7a | A *required* check passes the gate when it's `skipped` | Required checks must be **`success`**; other checks may be `skipped` or `neutral` (a deliberate change from M39) |
| A7b | GitHub's PR file list stops at 3000 files (*to verify*), so the protected-path check could miss a file | Refuse when fewer files are listed than the PR's `changed_files` |
| A7c | The driver trusts the `built` label, which a session can set | Confirm "built" against the merged PR, not the label alone |
| A8 | The repository is public, so anyone can comment on area issues, and sessions read every comment | The prompt or runbook trusts **only the owner's comments**. `doctor` checks the repository's interaction limits |

### B. What the M39 evidence shows that the design leaves out

| # | Issue | Recommended answer |
|---|---|---|
| B1 | Rulings posted after a session starts miss that session | A gate rule: **hold the merge** while the area issue has an owner comment newer than the session's start |
| B2 | The session limit resets when the driver restarts | Count sessions **per area across runs**, with the count kept where sessions can't write it (needs A1) |
| B3 | A reboot ends the build, and the dead driver can't notify anyone | A systemd user service that restarts the driver, or at least a heartbeat that notifies when the driver goes quiet |
| B4 | Notifications are off by default | `init` **requires a choice** (a topic, or "none") |
| B5 | Nothing stops two drivers running the same build | A lock file in the build's state folder |
| B6 | `run` doesn't refuse when `ANTHROPIC_API_KEY` is set or the config is writable by the session user | `run` refuses in both cases, not only `doctor` |
| B7 | Claude Code updates itself mid-build | Auto-updates off for the session user (*to verify:* the setting); `doctor` checks it |
| B8 | `claude_args` could override the safety flags | Refuse `--settings`, `--setting-sources` and permission-mode arguments |
| B9 | `doctor` has fewer checks than `check-server.sh` | Add: signing without a passphrase prompt, `gh` using SSH for git, a stale stop file, disk space, extra checks per build (the Playwright browser), and that the token **lacks** Administration, Workflows and Secrets |
| B10 | The guard's handling of paths isn't defined, and worktrees aren't checked for tampering | Define how absolute paths, worktrees, symlinks and `..` are handled: one path list, plus a separate matcher for command text. Run the tamper check on the area's worktree too |

### C. Inconsistencies and stale text

| # | Issue | Recommended answer |
|---|---|---|
| C1 | The build user is called `factoryctl` in `docs/README.md:54` and `07:5`, but `factory` elsewhere; the real admin account is named | Use `<builder>` / `<admin>` placeholders only |
| C2 | The README's review notes and the Decided/Proposed marks are stale (name, M39 handover, stop modes, keeping the repository private) | Mark them **Decided** to match `CLAUDE.md`; move question 1 out of `10` |
| C3 | Protected paths come from both `paths` and `extra`, and `paths` could replace the fixed set | Keep **only `extra`**; the fixed set always applies |
| C4 | `init` asks for the build user, but `05` has no key for it | Add a `build_user` key to `[build]`, required |
| C5 | `07:146` says E2E tests don't run on the server | Update it: since #1518, sessions run E2E at the runbook's step 6 |
| C6 | Many defaults in `05` clash with the owner's "explicit over default" rule | A default only where it follows from the build name (branches, labels); everything else is required |

### D. Decisions for the owner

| # | Decision | Recommendation |
|---|---|---|
| D1 | Two users and two tokens (A1)? | **Yes.** Most of A depends on it |
| D2 | The hook in managed settings (A2)? | **Yes**, once the behaviour is checked |
| D3 | Required checks must be `success` (A7a)? | **Yes** |
| D4 | Add section B to the open questions as 17 onward? | **Yes** |

## A. Safety: settle before planning

1. **The gate doesn't stop a session merging, because the session holds the same credentials as the
   driver.** `06-safety.md:23` says the gate and the rulesets hold. The token (`07-build-server.md:111`)
   has Pull requests and Contents write, and sessions run as the same user as the driver. A session
   that gets past the guard's text matching (a script file, `curl`, an alias) can merge its own green
   PR, even one touching `.github/`; the rulesets are satisfied by any PR merge with green required
   checks. The same goes for the stop file (`05-configuration.md:20`): a session can delete the
   owner's stop, or run `factoryctl stop clear` / `factoryctl run` itself (the M39 helpers hid
   themselves from sessions through `CLAUDECODE`; a binary in `/usr/bin` doesn't).
   **Proposal:** run the driver and the sessions as different users. The driver user holds the merge
   token, the stop file and the state; the session user gets a token that can't merge (*to verify:*
   whether merging needs Contents write on a fine-grained token).
2. **The settings and instructions in the session user's home are unprotected.**
   `--setting-sources user` still reads `~/.claude/settings.json`, which the session user can write: a
   session could set `disableAllHooks` there (*to verify* that it overrides `--settings`), or write
   lasting instructions into `~/.claude/CLAUDE.md`, agents, or the plugin the runbook depends on. The
   tamper check covers only the checkout. The M39 guard protected `~/.claude/` by accident (its
   regex matched `/.claude/` anywhere); the design's repository-relative patterns
   (`05-configuration.md:86`) would lose that.
   **Proposal:** put the hook in Claude Code's root-owned managed settings (*to verify:* the path, and
   whether it can stop other hooks being added), and add the user-level instruction and plugin
   folders to the tamper check.
3. **The guard fails open on a crash.** Claude Code blocks only on exit 2; another non-zero exit is a
   non-blocking error and the tool call goes ahead (*to verify*). That includes a Rust panic (101),
   an abort, a missing binary (127), perhaps a timeout.
   **Proposal:** a panic hook that exits 2, `panic = "unwind"`, the absolute `/usr/bin/factoryctl` in
   the hook command, and a test for each failure mode. A JSON deny decision may be sturdier than exit
   codes (*to verify*).
4. **The guard's matcher misses MCP tools.** It lists only `Edit|Write|MultiEdit|NotebookEdit|Bash`.
   The GitHub MCP server in sessions offers `merge_pull_request`, `push_files`,
   `create_or_update_file`; "MCP for reading only" is a runbook line, not enforced
   (`reference/github-notes.md:51`).
   **Proposal:** match every tool, allow a list of known read-only tools and refuse the rest; or run
   sessions with no MCP servers, or with MCP on a read-only token.
5. **A pushed workflow file runs before the gate sees it.** Push-triggered and same-repository PR
   workflows run from the pushed commit's own workflow file, with the repository's secrets (*to
   verify*, including whether deploy keys can push workflow files). A session could push
   `.github/workflows/x.yml` to its area branch, or to a content repository's ungated `m39-build`.
   That reaches threat 2 (cloud accounts); only the guard's text matching stands in the way.
   **Proposal:** secrets only in environments limited to `main`; `doctor` checks that there are no
   repository-level secrets in each repository the build pushes to.
6. **The rulesets `run` requires leave gaps.** Nothing blocks deleting branches
   (`git push origin :m39-build`) or creating tags with the deploy key.
   **Proposal:** also require the `deletion` rule and a tag ruleset; the guard also refuses deletes,
   `--mirror`, and direct pushes to the integration branch.
7. **Gate details:**
   - `accepted_conclusions` (`05-configuration.md:69`) lets a *required* check pass as `skipped`.
     **Proposal:** required checks must be `success`; others may be `skipped` or `neutral` (a
     deliberate change from M39).
   - GitHub's PR files list caps at 3000 files (*to verify*); past that the protected-path check
     could miss a file. Refuse when the list is shorter than the PR's `changed_files`.
   - The driver trusts labels a session can set: adding `<build>-built` to its own issue skips the
     area with no merge. Confirm "built" against the merged PR.
8. **Sessions read untrusted comments.** The repository is public (rulesets need it on the Free
   plan), so anyone can comment on an area issue, and the runbook's step 1 reads every comment.
   **Proposal:** the prompt or runbook trusts only the owner's comments; `doctor` checks the
   repository's interaction limits.

## B. What the evidence shows that the design leaves out

- **Rulings posted after a session starts** (`reference/m39-run-lessons.md:41-56`) are not an open
  question yet. One proposal: a gate rule that holds the merge while the area issue has an owner
  comment newer than the session's start.
- **The session counter** is per run in M39 (a restart gives 8 more). In `TODO/`, not in `10`.
- **A reboot ends the build silently.** `TODO/` calls it a factoryctl item; question 12 says not in
  the first version. A dead driver can't notify, which conflicts with the "silent stops" anti-goal:
  at least a heartbeat or a systemd restart.
- **Notifications default to off** (`05-configuration.md:115`); `TODO/` says on by default, and the
  owner's rule is explicit over default. **Proposal:** `init` requires a choice, which may be "none".
- **No lock against two drivers** on the same build.
- **`run` doesn't check `ANTHROPIC_API_KEY`;** only `doctor` does, and `doctor` is optional. `run`
  should also refuse a config the session user can write.
- **Claude Code updates itself,** so the hook's event format could change mid-build. `doctor` could
  check auto-updates are off (*to verify:* the setting).
- **`claude_args`** should refuse anything overriding the safety flags (`--settings`,
  `--setting-sources`, the permission mode).
- **`doctor` has fewer checks than `check-server.sh`:** signing without a passphrase prompt, `gh`
  using SSH for git, a stale stop file, disk space, the Playwright browser (as build-specific extra
  checks). It should also check the token *lacks* Administration, Workflows and Secrets.
- **How the guard handles paths is unspecified:** absolute paths, worktrees outside the checkout,
  content repository checkouts, symlinks, `..`. "The same patterns serve all three"
  (`05-configuration.md:87`) needs refining: the guard matches command text, so it needs its own
  matcher over the same list. Nothing checks the worktrees for tampering, only the main checkout.

## C. Inconsistencies and stale text

- **The build user's name:** `docs/README.md:54` and `07-build-server.md:5` say `factoryctl`;
  `CLAUDE.md` and `check-server.sh` say `factory`. Those lines also name the real admin account,
  against the placeholders rule.
- **The README's review notes are stale** (`docs/README.md:71-75`): the name is decided (question 1);
  "finish M39 on bash" is decided in `CLAUDE.md` but "proposed" in `09` and `10`. The stop modes and
  keeping the repository private are decided in `CLAUDE.md` but proposed in `04` and `08`.
- **Protected paths are defined two ways:** the fixed set is "always protected, whatever the config
  says", yet `paths` defaults to the fixed set and could replace it. Keep only `extra`.
- **`init` asks for "the build user",** but `05`'s `[build]` table has no such key, and the `~/` rule
  needs it.
- **The E2E note is stale:** `07-build-server.md:146` says E2E doesn't run on the server; since #1518
  sessions run it at the runbook's step 6.
- **Defaults versus the owner's rule:** "a new setting starts empty and is refused until chosen"
  clashes with `05`'s many defaults. Decide which keep a default (for example label names derived
  from the build name).

## D. Decisions for the owner

1. Split the driver and the sessions into two users and two tokens (A1)? Most of A depends on it.
2. The hook in managed settings rather than `--settings` (A2)?
3. Required checks must be `success`, a deliberate change from M39 (A7)?
4. The items in B become open questions 17 onward?

## Next

Either write these into `docs/` (the C fixes, the B items as new open questions, the A findings as
**Open** items in `06`), or go through D one decision at a time first.

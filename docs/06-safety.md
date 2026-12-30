# 06 Safety

**Decided:** factoryctl must be at least as safe as the M39 tooling. This document lists what an agent
must never be able to do, and each layer that prevents it. It carries over the gaps that five
security reviews of the M39 tooling found and closed, and those the design review of 2026-11-21
found (`TODO/2026-11-21-design-review.md`, items A1–A8 and B10; **Decided** by the owner that day).

Points marked *to verify* rely on Claude Code, GitHub or systemd behaviour that must be checked
against the official docs, or by running it, before it is built on. The docs were checked on
2026-11-21 (Claude Code 2.1.330, GitHub's REST and Actions docs, systemd 257); what they confirmed
is marked *confirmed*, and the facts with their sources are in
[`reference/claude-code-notes.md`](../reference/claude-code-notes.md),
[`reference/github-notes.md`](../reference/github-notes.md) and
[`reference/systemd-notes.md`](../reference/systemd-notes.md). What the docs leave open is marked
*to test*: it is settled by running it before it is built on.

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
| **driver user** (`<driver>`) | `factoryctl run`, `stop`, `grant`, `stage`, `accept`, `log`, `watch`, `events`, `status`, `rulings`; every safety check (`stop`, `grant`, `stage` and `accept` refuse any other user) | the token that can merge; the stop file; the logs; the build's state (the session counts, the fingerprints); **read** access to the build user's checkouts, and to the root-owned template; the staged copy of it | be reached by a session: a session runs as another user and cannot read its files, signal its processes or use its token |
| **build user** (`<builder>`) | the Claude Code sessions, and `factoryctl guard` inside them | the deploy keys; a token that can file issues, comment, label and open PRs, **but cannot merge** | merge, write the stop file, reset the session count, start a session, or vouch for a safety check |

- The session token is fine-grained without the permission merging needs: merging a pull request
  needs Contents write (*confirmed*), and the session token has Contents read only; git pushes go
  through the deploy keys, not the token.
- A session can still run `factoryctl` (it is in `/usr/bin`), but as the build user it has no merge
  token and no access to the driver's stop file or state: a `factoryctl run` it starts fails its
  checks, and the guard refuses `factoryctl` commands that act (`run`, `stop`) anyway.
- **Decided (question 17): the driver starts sessions through a socket-activated systemd service,
  with no sudo rule.** Each build has a root-owned socket that only the `factoryctl-drivers` group
  can open, and a service that runs as the build user (`factoryctl init` writes both from templates
  compiled into the binary). Each connection starts one
  `factoryctl session` in its own service instance; the driver sends the request (a build and an
  area, or a request for the build user's `doctor` checks) and reads the output from the socket
  ([04](04-commands.md#factoryctl-session), [07](07-build-server.md#the-session-service)). What this
  gives (the systemd docs *confirm* the mechanisms, and each was **tested** on 2026-11-21 in an
  Ubuntu 26.04 container running systemd 259, [07](07-build-server.md#the-session-service)):
  - **no privilege rule:** no sudo, no polkit; the socket's group and mode decide who may open it
    (`SocketMode=` defaults to `0666`, so `0660` is set explicitly);
  - **only the build's own driver** (**Decided**, 0.2.0, Task 16): every build's driver user is in
    `factoryctl-drivers`, so the mode alone lets one build's driver open another build's socket.
    The service reads who connected (`SO_PEERCRED`) and allows only the build's `[accounts] driver`
    user, or root for `doctor`: the root step before it acts on anything (a pending accept request
    included, review B4), the wrapper before it reads a byte of the request, and a `session`
    request from the driver user only. **Observed** on 2026-12-02 (Ubuntu 26.04, systemd 259.9),
    in the unit with all its settings: the connecting user's id, in the root step
    (`ExecStartPre=+`) and in the wrapper alike, root's included ([07](07-build-server.md#the-session-service));
  - **a clean environment:** the session starts from the service's own environment (`HOME`,
    `USER`, `LOGNAME`, `SHELL`, and a fixed system `PATH`), so nothing of the driver's (its token) can
    reach it;
  - **no leftovers:** when the session's main process exits, the unit stops and systemd kills every
    process left in its control group (`KillMode=control-group`), including any a session left
    running with `nohup` or `setsid` (tested: three such processes, all gone when the session ended;
    a session's attempt to move itself to another cgroup was refused);
  - **no escape into a lasting service** (**Decided**, the owner, 2026-12-01, 0.2.0's Task 17): the
    unit hides every user manager, the system bus and every process outside it
    (`TemporaryFileSystem=/run/user:ro`, `InaccessiblePaths=-/run/dbus`, `PrivatePIDs=yes`), and
    `doctor`, `run` and the root step refuse while the build user lingers or has a user manager.
    **The earlier sentence here was wrong:** it said that with no lingering and no login a session
    could not leave a lasting service behind, but a session could turn its own user's lingering on
    over the system bus, and use a user manager a login started
    ([below](#no-user-manager-no-system-bus-no-other-process-020-task-17));
  - **a sandbox:** `NoNewPrivileges`, a private `/tmp`, and the system read-only
    (`ProtectSystem=strict`, which makes `/home` read-only too), with only the persistent folders
    (`[home] binds`) made writable again by `ReadWritePaths=` (**Proposed**; each setting checked
    with a real session, since .NET, Playwright and Claude Code write in places to find out);
  - **a fresh home per session** (**Decided**, plan 3c): an empty private tmpfs filled from a
    root-owned template, so nothing a session writes there outlives it
    ([the session's home](#the-sessions-home-plan-3c)).
- **The safety checks never run as the build user.** Anything that runs as the build
  user can be falsified by a session: a process it left behind, or git running a command through
  config a session can write (`core.fsmonitor` in the checkout's `.git/config`), or a session
  moving `origin/main` in the checkout so a tampered file matches it. So every check that decides
  anything is made by the driver (comparing the build user's repository files with GitHub's copy
  through the API) or by a root step that only reads files (the template of the session's home and
  the persistent folders' git repositories), never by a program running as the build user (layer
  6). The build user's side of `doctor` (the Claude Code token, the keys, signing) does run
  through the service, but only as setup advice: no merge or session depends on it.
- **A session never reaches the driver's terminal (Decided, 2026-11-23).** A terminal
  multiplexer (herdr, tmux, …) usually has a socket that can send input to its panes and read them
  (herdr's does: [socket API](https://herdr.dev/tui/docs/socket-api/)). A session that could open
  it could type commands into the driver's own terminal, as the driver: the boundary this layer
  exists for. So the multiplexer, and every integration adapter
  ([04](04-commands.md#integrations)), runs as the driver user, never the build user; its
  socket is in that user's home or runtime folder, which the build user cannot read; and a session
  starts from the service's environment, so no `HERDR_*`, `TMUX` or similar variable reaches it.
  `doctor` checks that no multiplexer runs as the build user and that the build user cannot open the
  driver user's multiplexer sockets. *To verify*: herdr's socket permissions.
- **No stray processes before a session (new):** the driver refuses to start a session while any
  process of the build user is running (read from `/proc`), or while the build user lingers or has
  a user manager (`user_manager`, 0.2.0). With no lingering and no logins, any
  such process is left over or unexpected. The owner's own shell as the build user counts too: log
  out first. A check that cannot tell (`/proc` mounted `hidepid=`, so pid 1's status is unreadable;
  an unreadable status; an unknown build user) counts as stray processes (`stray_process`).

### 2. Branch and tag rulesets (GitHub)

`main` and the integration branch each need a ruleset requiring a pull request and the configured
status checks, blocking force pushes and **blocking deletion**, with no bypass. A **tag ruleset**
blocks creating, updating and deleting tags for everyone, with no bypass either (#117). Without them the build
user's deploy key could push straight to the integration branch around the gate, delete it, or push a
tag. **`run` refuses to start without them** (exit 5), and `doctor` checks them. A rule counts only
when its ruleset's `enforcement` is `active` (an `evaluate` ruleset enforces nothing); each ruleset
is read on its own to tell. **Accepted limit:** a ruleset's `bypass_actors` are visible only to an
admin, so `run` cannot see a bypass; that no ruleset here has one is a step `setup` prints. Since
0.3.0 (ruling R30, amended by #117), `doctor` reads `bypass_actors` where a ruleset's answer has
them, for the tag ruleset an environment's tag rule relies on (#68) and for the area branches'
ruleset (#96): only an empty list passes; any actor is a `✗` naming it, the repository admin role
and `[gate] owner`'s own user included; a list it cannot read is a `✗`; and with no `bypass_actors`
in the answer (a token that is not an admin's) a `!` says the owner checks by hand that the list is
empty. **Why no bypass at all (#117, seen on the server, 2026-12-21):** a write deploy key counts as
the repository admin role. With the admin role as the area branches' ruleset's only bypass actor,
the sessions' own deploy key force-pushed an area branch, and GitHub answered `Bypassed rule
violations … Cannot force-push to this branch`; with the bypass list emptied, the same key's force
push and tag push were each refused with `GH013`. A bypass for the owner's own user was not tried,
so it is not allowed either; the owner, an admin, edits or disables a ruleset when they must. (**Decided (A6):** `deletion` and the tag ruleset
are new; M39 required only `pull_request`, `required_status_checks` and `non_fast_forward`.)

**Tested** on a throwaway public repository on the Free plan (2026-11-21): with a branch ruleset
(`deletion`, `non_fast_forward`, `pull_request`) and a tag ruleset (`creation`, `update`, `deletion`,
all tags), a write deploy key was refused a tag, deleting the branch, a direct push and a force
push, each with `GH013: Repository rule violations`. Without a ruleset, the same key deleted a
branch. **Area branches** have, since 0.3.0, **a ruleset that blocks force pushes and nothing else**
(**Decided (the owner, 2026-12-17)**, #96): one ruleset on the build's own repository, for `[areas]
branch` with `{area}` as `*` (for example `refs/heads/<build>-area-*`), enforcement active, with no
one in its bypass list (#117), with only `non_fast_forward`. So a
force push that got past the guard is refused by GitHub. **Deleting the branch and pushing it again
is not:** the ruleset has no `deletion` rule, or GitHub could not delete a merged area's branch
("Automatically delete head branches", [07](07-build-server.md#github-access)), and no `creation`
rule, nor a required pull request or checks (nor `update`), or sessions could not push, their first
push included. So a command that got past the guard could still delete an area branch and push a
rewritten one under the same name: the area's unmerged work on it can be lost that way (an open
pull request from it is closed), though no merged work (the integration branch is protected). It is
an accepted limit ([section 4](#4-the-guard-factoryctl-guard-a-claude-code-hook)'s accepted limits): the gate still
judges whatever pull request is opened, every commit of it included (#100), and the guard refuses
branch deletion (`git push --delete`, a `:<branch>` refspec) as far as it reads the command. Content repositories need nothing new: sessions push their
integration branches there, which have a ruleset already. `setup` prints the ruleset; `doctor`'s
`area branches` row checks it for the branch of each area still to build, with the bypass rule above
(ruling R30); **`run` does not refuse to start without it**: the base and integration branches keep
their own checks, and an area's work is still held by the gate.

### 3. The gate (factoryctl)

factoryctl merges an area's pull request only when **all** of these hold:

| Rule | If not |
|---|---|
| an open pull request from the area's branch into the integration branch exists | another session |
| it is not a draft | another session |
| it is not labelled `needs-decision` | stop: the owner is needed |
| the area's one issue is not labelled `needs-decision`, as read with its comments (**0.4.0**: the owner may add it while the gate waits) | stop: the owner is needed |
| what it changes is read whole: GitHub's trees of its head and of its merge base with the integration branch, neither cut short (**0.5.0, #83**, below; until 0.5.0, A7b: GitHub's list of its files, as many as the PR's `changed_files`) | stop: the owner is needed (`commit_list_short`); any other failed read is read again, or waited out |
| no path that differs between those two trees (added, removed, or changed in content or mode), **so both names of a renamed file**, matches a protected path | stop: the owner is needed |
| every check run on its head (GitHub's latest runs, `filter=latest`), all of them listed once, has completed, within `check_minutes` | another session |
| every required check is among them | (keeps waiting) |
| every **required** check concluded `success` (**new, A7a**) | another session |
| every other check concluded in `accepted_conclusions` | another session |
| the area's one issue (decision 17) has no comment of the owner's changed or removed by anyone else (**0.2.0, Task 14**) | stop: the owner is needed (`comments_changed`, `issue_ambiguous`) |
| every comment of the owner's on the area issue is **the same**, exactly, as one a session that finished has read (**0.2.0, Task 14**, replacing B1's "no owner comment newer than the last session's start") | another session, which reads the ruling |
| with `plans_by = "owner"`, the area's plan **approved now** is one a session that finished read and confirmed with its receipt, and no plan given since a replacement is still unread (**0.3.0, #63**, [below](#approved-plans)); read from `plans.json` again just before the merge | another session (`plan_unread`); a record that cannot be read stops (`config`) |
| no symbolic link it adds or changes (mode `120000`, its net files, read from GitHub's tree of its head, each target the blob's text) leads outside the project: an absolute target, one above the repository's root counted from the link's own folder, one into a `.git` or a packages folder, to a protected path or a folder that is the root, protected or holding one, one with a `..` after a named part, one through another link of the head's tree, or a link with a protected path under it; a link the base branch's newest commit holds at the same path with the same target passes (**0.3.0, #101**, below); checked only when every rule above would merge, before the pins | stop: the owner is needed (`link_out`); an outage is waited out |
| none of its own commits (those the integration branch's newest commit, told by its id, cannot reach, listed by GitHub's comparison) changes a protected path, or adds or changes a symbolic link that leads outside the project by the rules above, or a submodule entry (added, removed or moved) to something the head does not hold (R12), against every one of its parents (a merge commit counts for what it changes against all its parents, so what a session merged in from the integration branch is the owner's); the net change holds none, so such a change was put back (**0.3.0, #100**, below); checked only when every rule above would merge, after the links and before the pins; not made with `merge_method = "squash"` | merged **with a squash**, whatever `merge_method` says, and `merged_squashed` names each commit and path; a list GitHub cuts short, of more than 250 commits, or a commit's tree GitHub cuts short, stops (`commit_list_short`); a squash GitHub refuses, for any reason, stops at once (`merge_refused`, naming the commits); an outage is waited out |
| every submodule pin it moves (mode `160000`, its head against its merge base with the integration branch, from GitHub's trees) is of a repository in `[content_repositories]`, read from `.gitmodules` at the head, its new commit on that repository's branch of the integration branch's name and its old commit an ancestor of the new one; the same for a submodule whose `.gitmodules` address or path changed; no submodule removed or moved (**0.3.0, #65**, below); checked last, only when every rule above would merge | stop: the owner is needed (`submodule_pin`); an outage is waited out |
| GitHub merges **exactly the head SHA that was checked** (`sha=` on the merge call) | another session |

- **The head SHA:** a push between the check and the merge makes GitHub refuse the merge, rather
  than merging unchecked code. The trees and the check runs are read for that same SHA.
- **One head per reading:** the owner's comments are read per PR, not per head, so
  the gate reads the PR before and after them and uses what it read only if the head SHA, the base
  and the head branch are the same both times; otherwise it reads again, within `check_minutes`.
  Just before merging it reads the PR once more and re-applies the draft and `needs-decision`
  rules. The area's issue is not read again then: a label added to it after the last reading is
  not seen. A head forced away and back between two reads is not seen: the guard refuses force pushes
  (layer 4). An owner comment posted in the seconds between the last reading and the merge is not
  seen either; since 0.2.0 the driver looks at the comments once more when it marks the area built
  and reports any owner comment not marked read in a notified `rulings_after_merge` event (R3-7). A PR retargeted to another base is not found by the lookup, which filters on base
  and head, and counts as no open PR.
- **Submodule pins (0.3.0, #65, #66):** sessions push to the content
  repositories directly, ungated, and the build's repository pins those commits. A pin to a commit
  never pushed, to one on another branch only (gone when that branch is), or to one older than the
  pin it replaces (dropping an earlier area's work) is caught by no other check. An address in
  `.gitmodules` is understood as `https://github.com/<owner>/<name>`, `git@github.com:<owner>/<name>`,
  `ssh://git@github.com/<owner>/<name>` or `../<name>` (the build's owner), with or without `.git`,
  the name compared with `[content_repositories]` whatever its letter case; any other form stops,
  and so does a `.gitmodules` the gate cannot read exactly as git does (a quoted or escaped value, a
  continued line, two values for one key, whitespace other than a space or a tab). A changed
  address or path in `.gitmodules` with the pin unchanged is checked as a moved pin; a submodule
  removed, or moved to another path, stops. "On the integration branch" is told by that branch's
  newest commit's id, read first, never by its name, so a tag of the same name changes nothing. The
  integration branch's own `.gitmodules` is read too: where it gives a submodule another address,
  that repository must pass the same checks. `area_built` names each pin the merge moved, with
  GitHub's compare link; for a merge found afterwards they are read from the merge commit's first
  parent and recorded, not checked (`pins_unknown` when they cannot be read, `pins_refused` when they
  were read and do not pass the gate's rules). *To verify:* that the driver token can compare commits in every
  content repository.
- **Links a pull request adds (0.3.0, #101):** the tamper check stops before a session on a link in
  the area's worktree that leads out of it, unless the base branch holds that same link; but a link
  the gate merged is in the integration branch's history for good, and in the base branch's after
  the final merge, where the tamper check takes it as the owner's. So the gate judges each link the
  pull request adds or changes by its target's text, with the worktree's rules for a link to
  nothing, from one function (`tamper::by_its_text`), so the two judge a link's text alike. Seeing
  only the text, never the disk where sessions run, and judging only the links the pull request
  changes, the gate adds rules of its own: every absolute target stops (`/usr` and `/opt` too, which
  the worktree accepts); so does a target above the root (the worktree passes a link to nothing
  outside it); a `..` after a named part (`a/../b`), which on disk climbs from wherever that part
  leads, so that a later pull request making the part a link would turn a link already merged
  outward without the gate judging it again (a target's leading `..` climb through the link's own
  folders, which git keeps real); a way through another link of the head's tree, which the gate
  cannot follow; a target that is not UTF-8, empty or holds a NUL byte; and a link with a
  protected path under it wherever it leads. The detail names each path, its target and why,
  escaped, at most 300 bytes each and 20 links. **Limits:** a link added in one commit and removed
  in a later one is not in the net files (the check of the pull request's own commits, below, finds
  it, #100); and links inside a submodule's own repository are
  not seen by this check, which reads only the build's repository (the pins' rules cover which of
  its commits is used). Each link is judged against the head's tree, while GitHub merges into the
  integration branch, which can hold a link the head does not (the owner's, brought in after the
  area's branch was made): a session's link through it (`y -> o/sub`, with the owner's `o -> docs`)
  passes here and reaches only what the owner's link already reaches; the tamper check of the
  area's worktree against the integration branch resolves it on disk and stops before the next
  session. Paths are compared letter for letter, as on the server's file systems: on a clone whose
  file system folds letter case (macOS, Windows), which runs no sessions, `.GIT` would be `.git`
  and a link `A` would lead the folder `a/`, which this check takes as other names.
- **A pull request's own commits (0.3.0, #100):** the rules above read the net change, so a session
  can change a protected file, or plant a link that leads out, in one commit and put it back in a
  later one. With a merge commit or a rebase both commits would enter the integration branch's
  history for good, and the base branch's after the final merge, where anything that trusts "this
  commit is in the branch's history" (a checkout of an old commit, a `git bisect`, a revert) can be
  handed it. So, last but the pins, the gate reads the integration branch's newest commit's id, lists
  the commits the head has and that commit has not (`compare/<id>...<head>`, 100 a page), and compares
  each one's tree on GitHub with each of its parents' trees: a path whose entry differs from every
  parent's is the commit's own change. Such a change to a protected path, a submodule entry it adds,
  removes or moves to something the head does not hold (R12: a pin moved to a commit the session
  chose and moved back, which the pins' check of the net change never sees; a pin moved once and
  left is the net change's, checked by the pins' rules, and is no reason to squash), or a link it adds or
  changes that leads outside the project by [the links' rules](#3-the-gate-factoryctl) (a link the
  base branch holds at the same path with the same target is the owner's), makes the gate merge the
  pull request with a **squash**, whatever `merge_method` says: the single commits never reach the
  branch, and the build does not stop for a mistake the session put right. The session cannot remove
  such a commit itself: that takes a force push, which the guard refuses. `merged_squashed` names
  each commit and path, before `area_built`, once the merge is known made (also for a squash whose
  answer was lost and that was found made afterwards). With `merge_method = "squash"` nothing is read.
  A list shorter than GitHub's `total_commits`, of more than 250 commits (GitHub's own limit for a
  pull request's list; the gate reads no more one by one), or a commit's tree GitHub cuts short
  (`truncated`: too many files for one answer; also the head's tree the links' check reads, and the
  trees the pins' check reads, final review M2), stops for the owner (`commit_list_short`), whose
  advice is to read the commits and merge the pull request by hand with a squash, or to split the
  area's work into smaller pull requests (for too many commits or a short list only: a tree cut
  short is the whole repository's, so splitting does not help, and the owner reads the pull request
  and merges it);
  an answer that cannot be used (no total, a commit listed twice, the head missing, an id that is not
  a commit's) is a failed read, never "nothing found". When GitHub refuses the squash (the repository
  does not allow squash merging, or a ruleset's allowed merge methods leave it out) the run stops at
  once (`merge_refused`, the detail naming the commits): another pass would only squash again, and
  nothing is merged another way. This holds for every refusal that is not a moved head or a refused
  login, including a 405 that only means GitHub has not finished working out whether the pull request
  can be merged: the owner then runs the build again. `doctor`'s `squash merges` row warns when squash merging is not
  allowed, and `setup` prints the setting. **Limits:** a merge found afterwards (a merge whose answer
  was lost in an earlier run, or the owner's) has no `merged_squashed` line, since which commits it
  squashed is not recorded. **Cost:** two reads per distinct commit, listed or a parent outside the
  list (the commit, then its whole tree), each once: about 500 for a pull request of 250 commits,
  made only when every other check would merge, on each such pass. A tree is held only while a
  commit not yet looked at still needs it, as itself or as a parent, and the head's throughout: in a
  line of commits that is the head's, the commit's and its parent's, about three whole trees of the
  repository at once; a commit that many others name as a parent is held until the last of them.
- **Renames** were an M39 review finding: a PR that moves a protected file elsewhere changes it as
  surely as one that edits it.
- **What a pull request changes, from the trees (0.5.0, #83; *deliberate change from M39*,
  [09](09-m39-handover.md)):** until 0.5.0 the gate read GitHub's list of the pull request's files,
  which returns at most 3,000 (*confirmed*), so a longer pull request stopped the build. Now each
  pass reads the integration branch's newest commit, the merge base of the pull request's head with
  it (`compare/<newest>...<head>`, `merge_base_commit.sha`), and the recursive trees of the merge
  base and of the head (`git/commits/<sha>`, `git/trees/<tree>?recursive=1`), each tree once per
  commit id across the polls of one gate run. What the pull request changes is every path in only
  one of the two trees, and every path whose mode or blob differs: a rename is its old path and its new
  one. The protected-path rule and the links' check judge that list, which has no limit of its own.
  Measuring from the merge base leaves out what the integration branch gained since the area branch
  left it. **The limit:** GitHub cuts a recursive tree short (`truncated`) at about 100,000 entries
  or 7 MB; the limit is on the whole repository, not on the change. A tree cut short stops for the
  owner at once (`commit_list_short`), since no later read would be whole. A failed read, or a
  comparison that names no merge base, is read again or waited out, never "nothing changed". *To
  verify* in the server test: `merge_base_commit.sha` in a live answer
  ([github-notes](../reference/github-notes.md)).
- **Required checks must succeed:** M39 accepted a required check concluding `skipped` or `neutral`.
  A required check that did not run proves nothing. (**Deliberate change from M39.**)
- **Every run counts:** every check run GitHub returns for the head counts, as M39 did: a later
  success does not hide an earlier failure of the same name, so a run created by a workflow cannot
  hide a failed one. The gate also compares the distinct run ids listed with the answer's
  `total_count`, and waits while they differ: a run created while the pages are read can shift
  them, so one run is listed twice and another not at all.
  GitHub's default list (`filter=latest`) drops a failed attempt once its job is re-run, so a re-run
  that passes still merges; a workflow's `GITHUB_TOKEN` with `checks: write` can post a run under a
  required check's name, beside the real one (both *tested* 2026-11-23). So no workflow in a build's
  repositories grants `checks: write` (a step `setup` prints). Nor should a workflow that runs a
  session's code hold `pull-requests: write` or `contents: write`: with it, that code could change
  a pull request's base, or merge, while the gate is not looking (final review I3).
- **The merge pins the head, not the base (final review I3, ruling R36).** GitHub's merge call takes
  the head the gate checked (`sha`), but nothing names the base: a pull request retargeted in the
  time between the gate's last read of it and its merge call (one GitHub round trip) is merged into
  its new base. A session cannot do it (none runs during the gate, and the guard refuses a base
  change); anything else holding pull-request write could (a person, or a workflow running a
  session's code with `pull-requests: write`). So after every merge GitHub reports, the gate reads
  the pull request again: a base that is not the integration branch stops the run for the owner
  at once (`merged_elsewhere`), naming the branch and the merge commit, and the area is not marked
  built; a read that fails stops it too (`github_error`), and a later run marks the area built only
  from a pull request merged into the integration branch. A merge whose answer was lost is read
  back the same way. **Accepted limit:** this detects the merge; it does not prevent it, since the
  merge API has nothing to pin a base with. The base branch's ruleset
  ([2](#2-branch-and-tag-rulesets-github)) still holds: a merge into it must come through a pull
  request with its required checks passed. It requires no approving review (`doctor`'s
  `approving reviews` row warns when a rule on the base or the integration branch does), so it
  does not stop the driver's token from merging a pull request
  retargeted to `main` in that window; what does is that nothing but a person or such a workflow
  can retarget it, and the stop above tells the owner at once. Undoing such a merge is the
  owner's.
- **Workflows that could retarget or merge (0.4.0, #131; **Decided**, the owner, 2026-12-22):**
  keep the `merged_elsewhere` stop (detection), and have `doctor` look for the one unattended way
  to retarget an area's pull request. Its `workflow writes` row is advisory: `doctor` only, not
  `run`. It reads the workflows of the build's repository on the base branch, the integration
  branch when it exists, and the repository's default branch, since GitHub runs events such as
  `issue_comment`, `workflow_run`, `issues` and `create` from that branch's files. A default branch
  that cannot be read is a `✗`.

  The triggers are an **allow list** (**Decided**, the owner, 2026-12-24, tightening the trigger
  list of 2026-12-22): a workflow passes only when every event it runs on is `release`,
  `workflow_dispatch`, `schedule` or `workflow_call`. With any other event, known today or not, it
  is a `✗` when it grants `pull-requests: write`, `contents: write`, `actions: write` (it can then
  start a `workflow_dispatch` workflow that has `contents: write`) or `write-all`, and any
  `pull_request_target` is a `✗`. A job with no `permissions:` key, under none at the top, gets the
  repository's default: a `✗` when that is write, a `!` when the driver token may not read it. The
  row reads the files as text, not as YAML. A form of `on:` or `permissions:` it does not read is a
  `✗`, and so is an entry named `.yml` or `.yaml` that is not a plain file.

  **Rejected:** a ruleset on the base branch restricting updates, with an owner bypass (it reopens
  #117's no-bypass rule, and whether a user's bypass lets a write deploy key through is untested);
  a required approving review on the base branch (GitHub refuses an author's own approval, so the
  owner's own pull requests would need a second account); a required check that the owner wrote the
  pull request (checks belong to commits, not to base branches); the driver pushing the merge itself
  (it needs a bypass of the integration branch's pull request rule). If GitHub's merge call ever
  takes the base, the gate uses it.
- **Rulings:** the owner posts rulings as comments on the area issue; a session reads them only when
  it starts ([m39-run-lessons](../reference/m39-run-lessons.md#rulings-and-timing)). The gate holds the
  merge until every owner comment is the same as one a finished session read, so the next session
  applies it ([Rulings](#rulings) below). *The owner* is the account named in the config (`[gate]
  owner`).
  The tokens belong to machine accounts, never the owner's (**Decided**, question 25): a session's
  own comment (the runbook has it post the PR's link on the issue) would otherwise count as a ruling
  and hold every merge, and a session could write rulings the next session follows. `run` refuses a
  driver token whose login is the owner.
- **"Built" is checked, not trusted (A7c):** a session can set labels with its token. The driver
  treats an area as built only when its issue is labelled built **and** a merged PR from the area's
  branch into the integration branch exists. A `built` label without one stops the build (exit 3).
- **GitHub errors:** a read is never taken as "built", "no PR" or "not yet". The gate reads again at
  the next poll within `check_minutes`; the driver's own lookups, the tamper check's tree read and
  the `built` label are tried three times, a minute apart. A PR found merged without the `built`
  label is labelled then (repaired) and logged as `area_built`.
- **GitHub outages (0.2.0, Task 15; decisions 1, 10 and 12 of 2026-12-01).** Each failed `gh` call
  has a kind, set where the error is made ([github-notes](../reference/github-notes.md#how-gh-fails-2026-12-01)):

  | Kind | When |
  |---|---|
  | `unreachable` | no HTTP status, and stderr's first line is `error connecting to <host>` (no DNS, seen), or `<Method> "https://…": ` followed by `dial tcp` (seen), `i/o timeout`, `TLS handshake timeout`, `connection reset` or `EOF`; a read that passed its time limit |
  | `busy` | HTTP 500, 502, 503, 504 or 429, in either form `gh` prints (`(HTTP 502)`, `gh: HTTP 502`), whether or not the body can be read; a 403 whose message says `rate limit`; an answer cut off before its end (`gh`'s exit not 0) |
  | `rejected` | HTTP 401 (`Bad credentials`, seen), any other 403 |
  | (GraphQL) | the answer's `errors` decide, whatever the status: `RATE_LIMITED`, a message saying `rate limit`, or `Something went wrong while executing your query` (seen) are `busy`; `FORBIDDEN`, `NOT_FOUND` (seen) and `INSUFFICIENT_SCOPES` are `rejected`; any other is `other`; with several, the first of `rejected`, `other`, `busy` |
  | `other` | everything else: a whole HTTP 200 answer that cannot be read or is not the one asked for, `gh` missing, another status, a certificate error, an unknown message |

  Every `gh` call has a time limit (a read 60 s, a write 120 s): `gh` is killed when it passes it.
  Only `unreachable` and `busy` wait: in the area pass's reads, the looks at the comments (and the
  receipt's), the tamper check's read of GitHub's tree, and the gate's reads, each first uses its
  present tries (three, or `check_minutes`), and the last error decides. Then the driver waits the
  fallback wait (`session_wait_started`, `why` `github`), charged to the area's `limit_wait_hours`
  like any other, and starts again **at the top of the loop**: the stop file, then every read and
  check afresh. Nothing read before the wait is used after it, so a PR that changed during an
  outage is never merged on old facts. A `rejected` or `other` error still stops for the owner
  (`github_error`). `run`'s own checks at the start are unchanged.
- **Merges after an outage (decision 12).** A merge call whose error is `unreachable` or `busy`, or
  that passed its time limit, has an unknown result (`gate_waiting`, `merge_unknown`), and is never
  sent again as it is. The driver keeps the head the gate approved, waits, then starts at the top
  and reads the pull request back first: merged with that head, it is marked built as the gate's
  merge (its checks were made before the call); merged with another head, the run stops
  (`github_error`: someone else merged it); not merged, the gate makes **every** check again before
  any new merge call. A merge answer that does not say `"merged": true` stops for the owner
  (`github_error`): whether it merged is not known.
- **Refused merges (decision 18).** A `rejected` merge call (a 401, or a 403 that is not a rate
  limit) stops for the owner at once (`github_error`, naming the merge). Any other refusal (a 405, a
  409 that is not a moved head) gets one fresh pass with no session; if the gate decides to merge
  the same head again and it is refused again, the run stops (`merge_refused`, with GitHub's message,
  escaped); a squash the gate needed for the pull request's own commits (#100) that is refused stops
  at once. A 409 because the head moved is the gate's `changed`, then one fresh pass. **No session
  starts because a merge failed.**
- **Marking built after an outage (R3-9).** The label keeps its three tries (adding it twice changes
  nothing); the `Built:` comment is never posted again blindly: after a marking outage the driver
  waits, reads the issue's labels and comments, writes only what is missing, then writes
  `area_built`.

### Rulings

**Decided (the owner, 2026-12-01; 0.2.0, Task 14).** 0.1.0 held a merge for an owner comment newer
than the area's newest session log. Any session makes a log, so one that failed, was aborted or died
with the driver counted as having read the rulings before it; the rule also compared the server's
clock with GitHub's. And GitHub's docs say the Write role, and a token with Issues: write, can **edit
and delete anyone's comments**: the driver's own token did both to the owner's comments on
2026-12-01 ([github-notes](../reference/github-notes.md#comments-edits-and-deletions-2026-12-01)).
So:

1. **Only a session that finished can mark rulings read.** No times are compared: exact comments
   are. A comment is the same only when its id, text, `lastEditedAt` and edit ids all match.
2. **With a ruling unread, the session must also leave a receipt** ([03](03-build-model.md#after-a-session)).
   And the sessions' logins must pass the check after the session (0.2.0, Task 15,
   [04](04-commands.md#the-login-check)): a token or key refused during a session that still
   exits 0 stops the run (`session_login`) before anything is marked read, merged or started. Only
   exit 0 marks; after any other end the check still runs before the next session, and nothing is
   marked.
3. **GitHub's record of who made a change decides** (one read-only GraphQL query, the one exception
   to REST, [02](02-approaches.md#calling-github)). The owner's own **edit** makes an unread ruling
   and does not stop the run (`comments_updated`, notified once). A change to the owner's comment by
   **anyone else, or by someone GitHub does not name,** stops the run before the next session or
   merge (`comments_changed`), until the owner confirms it with `factoryctl accept comments`.
4. **A recorded comment of the owner's that has gone stops the run, whoever deleted it:** GitHub kept
   no event when the owner deleted their own comment (Step 0), and a missing event proves nothing.
   To withdraw a ruling without a stop, the owner **edits** it to say so: an unread ruling like any
   other.
5. **Every unbuilt area is watched (decision 7).** The first session files every area's issue, so a
   later area's issue, with a ruling on it, could be retitled and replaced before its area is
   reached. Every unbuilt area's issue and its owner comments are recorded at the start of a run and
   at every look, after failed sessions too; a recorded issue that is replaced, closed or no longer
   the area's stops the run, at every look, whatever `run --from` names.
6. **One issue per area (decision 17).** More than one issue matching an area, open or closed,
   stops the run (`issue_ambiguous`) at every look and in the gate; the config refuses title
   prefixes where one area's could begin another's ([05](05-configuration.md#validation-proposed)).
7. **The session is given the exact text of each unread ruling with its prompt** (**Decided**, the
   owner, 2026-12-01; 0.2.0, Task 16), so it does not depend on fetching them. What is sent is the
   snapshot of the look just before the session (all the owner's, every edit the owner's or
   accepted), unread comments only, by rising id, each with its recorded text; a ruling of spaces
   only (one blanked as a withdrawal) is sent too, and must be named in the receipt like any other.
   The JSON body, with the approved plan when the area has one, is at most 131072 bytes: over that,
   nothing is cut, and the run stops for the owner before the session is counted
   (`request_too_long`; 0.2.0 named it `rulings_too_long`). The one retry after an unreachable
   socket looks again and sends its own snapshot's rulings, never the old one's (B7). They reach
   `claude` on its standard input, from a `0600` file in the unit's private `/tmp`, never in an
   argument, the environment, an event, a notice or factoryctl's messages, and never through a
   shell ([04](04-commands.md#factoryctl-session)). Nothing is weakened: the guard, the gate and
   the fixed arguments are the same, and `--input-format` is refused in `claude_args`. This
   proves **delivery, not understanding**: whether Claude understood or followed a ruling needs a
   separate review session, which stays in v2 ([`TODO/v2/review-session.md`](../TODO/v2/review-session.md)).
   In a long session the text may be summarised away, so the prompt still asks for the comments to
   be read again before finishing. A driver user is trusted with its own build's rulings; another
   build's driver cannot send them ([only the build's own driver](#1-two-users-the-driver-and-the-sessions)).
   **The driver never loses the answer (B3):** it asks for a send buffer of 196608 bytes, writes
   with a 60-second limit, and on a write that fails or times out still reads what the service sent
   (a refusal, or an accept request acted on) before deciding; only a service that sent nothing at
   all is a socket not reached.

The record is `comments.json` in the driver's state ([05](05-configuration.md#where-the-files-live)):

| Found | Then |
|---|---|
| a new comment with no edits, or only the owner's | added, unread |
| a recorded comment with new edits, all by the owner | the new version replaces it, **unread** |
| an edit by anyone else or not named, not accepted, on a new **or** a recorded comment, even if the owner edited it afterwards | **stops** |
| **a recorded comment is missing,** with or without a deletion event, whoever an event names | **stops** |
| a deletion event, not accepted, of the owner's comment **or one whose author is not named**, by anyone else or not named, even if the comment was never recorded | **stops** |
| any other deletion event, by itself (someone else's comment, or the owner as the one who deleted it) | nothing |
| **unexplained:** a recorded comment differs with no new edit, or `lastEditedAt` is set with no edits | **stops** |
| 100 edits or more, or fewer listed than `totalCount` | **stops**, and cannot be accepted: the owner posts a new comment, deletes that one, and accepts that it has gone |
| another issue for the area (or none, once one is recorded), or the recorded one closed, retitled or gone | **stops** |

- **When it is looked at:** every unbuilt area, each time: at the start of a run; in each area pass,
  before anything else; just before each session is counted; and after **every** session, finished
  or not. Every look that does not stop is saved before anything counts it or acts on it; a stop
  found in any area wins over everything else in that look and saves nothing. A missing comment, an
  unexplained change or an issue in doubt is read again twice, a minute apart, first (GitHub's answer
  may be late); any other stop is at once. A re-read can be cut short by `stop abort` or a signal: it
  saves nothing and the run obeys the stop.
- **The stop** (`comments_changed`) names the area, the ids, what was found, who did it if known, and
  `factoryctl accept comments <build> <area>`. An event names no comment, so the events and the
  missing comments are listed apart, never matched; with no event it says that GitHub keeps none
  when an author deletes their own comment.
- **No `comments.json`:** every owner comment is unread, and every edit and deletion in GitHub's
  history is checked. A file that cannot be read or saved stops the run for the owner.
- **The gate** reads the comments itself on each poll, never writes the record, and merges only when
  every owner comment is the same as one marked read (`ruling_unread` otherwise); whatever stops in
  the table stops the gate too. `factoryctl rulings` uses the same comparison.

**What this does not catch:**
- A receipt cannot prove that the ruling was understood or followed, or that all the work was
  committed. It does not cover the content repositories' pushes.
- A changed or forged text that a session reads before the next look: the run stops before the next
  session or merge, but that session has already followed it.
- Anyone who can use the owner's own account. And it trusts GitHub's record (the edit history, the
  deletion events) to be complete; GitHub keeps at most 100 edits of a comment.
- An issue made, ruled on and replaced inside one session is never recorded (decision 7).
- **A session that fakes a clean exit or a receipt on purpose (decision 9).** The session runs as
  the same user as the wrapper, so it can write the final exit line, and its token can post a
  receipt. Accepted: these checks catch honest failures (a crash, a limit, a lost login), not a
  session set on cheating, which the gate's other checks and the owner's review still face. From
  0.2.0, marking rulings read relies on the exit line's `exit 0`.

### Approved plans

**Decided (owner, 2026-12-17, 0.3.0; #62, #63); built in plan 2.** With `plans_by = "owner"` the plan
of each area is the owner's, approved by its SHA-256 in the root-owned config (`[areas.plans]`, written
by `add plan`, [05](05-configuration.md#areasplans)). With `"session"`, sessions, receipts and the gate
behave as in 0.2.2.

1. **Checked before every session**, right after the tamper check compared the checkout with the base
   branch: the area reached has an entry (`plan_missing`; later areas are not checked, so a build may
   start while their plans are written); the file at its path in the checkout, read once, one part at
   a time following no link, a plain file of at most 131072 bytes, has the SHA-256 the config
   approves and is UTF-8 (`plan_mismatch`, naming the hashes); it was not replaced since a session of
   the area was given a plan (point 4); and the plan and the unread rulings fit in one request
   (`request_too_long`). The bytes hashed are the bytes sent. An entry with a `commit` is checked at
   `run`'s start, and by `doctor`'s `plans` row, against the file at that commit on GitHub; not per
   session.
2. **Given to every session of the area**, in full, since each starts with no memory: in the
   request's body, then on `claude`'s standard input, as rulings are ([Rulings](#rulings), point 7),
   never in an argument, the environment, an event, a notice or factoryctl's messages, which carry
   its path and SHA-256 only. The prompt says to carry it out, that the same file is in the checkout
   to read again, never to change it, and which one wins where they differ: the runbook's standing
   rules and the guard, then the owner's rulings, then the plan, then a skill's advice
   ([04](04-commands.md#factoryctl-session)). Which plan each session is given is saved in
   `plans.json` before the session is counted, with the session's number.
3. **Read only with a receipt.** A session given a plan owes a receipt after every session, with or
   without rulings, naming the plan's SHA-256 ([03](03-build-model.md#after-a-session)). The plan
   counts as read by the rule for rulings: a session that exited 0 and left a right receipt. The
   gate holds the merge (`plan_unread`) until the plan approved now is the one read.
4. **A plan replaced after its area started.** When the config's plan is not the one the area's last
   counted session was given, or which plan that was cannot be told (no record, the file lost, or
   sessions ran under `plans_by = "session"` in between), the plan counts as replaced. With
   `stop_on_plan_change = true` the run stops (`plan_changed`) until `factoryctl accept plan`, whose
   acceptance is spent by the next plan given; with `false` the session is given the new plan and
   told, and `plan_changed` is written (at least once for each replacement). A plan given after a
   replacement stays marked replaced until a session has read it, so every session until then is
   told, and a plan read once, replaced, then put back must be read again. Neither applies to an area
   with no session counted, or one already built. A session given back (not counted, [03, point
   4](03-build-model.md#one-area-start-to-finish)) lowers the recorded session number with it.
5. **Protected by being named.** Every path in `[areas.plans]` joins the build's protected paths, so
   the guard refuses a session's edit of it, the gate stops a pull request that touches it
   (`protected_path`), and the tamper check compares it; nothing is listed in `[protected] extra`.
   It is left out of the base branch's protected changes (#84), since the driver hands it over
   itself.

**State.** `plans.json`, beside `comments.json` in the driver's state
([05](05-configuration.md#where-the-files-live)): per area, the plan last given (and to which
session), last read, last accepted, and whether one given since a replacement is unread. A file that
cannot be read stops the run, and the gate merges nothing. With no record for an area, nothing counts
as read, and if sessions were already counted for it, the plan counts as replaced.

**What this does not prove:** that the session followed the plan. A receipt proves that the session
was handed the plan and confirmed it, as for rulings: delivery, not understanding. The plan's own
tests, the required checks and the owner's review before the final merge do that work; a review
session is #69. **What is left, accepted:**
- A session can fake its exit line and post a receipt, as for rulings (decision 9).
- An older session's receipt can count when GitHub lists the area's first issue late: same head,
  same hash, and the older session had read that very plan (decided with the owner). Telling them apart needs
  times, which the design avoids.
- A session given back whose lowered count cannot be saved after `plans.json` was saved has the
  plan's record put back as it was (0.4.0, #105), so nothing is given back. Only when that write
  fails too (said on the driver's stderr) does the lowered session number stay: with
  `stop_on_plan_change = true` the next run then asks for one `accept plan` too many.
- A driver that crashes between saving the plan given and counting the session, together with two
  config changes before the next session, can leave a session's "may have changed" unsaid.

### 4. The guard (`factoryctl guard`, a Claude Code hook)

**Every tool goes through the guard (A4).** The hook's matcher is `*`, not a list of tool names: a
tool Claude Code adds later, or an MCP server's tool, is checked rather than missed (`*` matches
every tool, MCP tools included: *confirmed*). The guard
allows a fixed list of tools known to change nothing (`Read`, `Grep`, `Glob`, `WebSearch`,
`WebFetch`, `TodoWrite`, `Task`, `Skill` unless its skill is refused (below), `LSP` for its nine
reading operations only, matched by
name (`goToDefinition`, `findReferences`, `hover`, `documentSymbol`, `workspaceSymbol`,
`goToImplementation`, `prepareCallHierarchy`, `incomingCalls`, `outgoingCalls`; a missing,
empty, unknown or non-string `operation`, and `rename`, are refused), `ToolSearch` with a
non-empty `query` and, if given, a number `max_results`, and no other key (#116: on Claude Code
2.1.330 `LSP` is a deferred tool, whose schema `ToolSearch` must load before it can be called; it
runs nothing itself, and every tool it loads is judged when called; the server test of 2026-12-21
found `LSP` unusable while it was refused), and an MCP server's read
tools: names starting `get_`, `list_` or `search_`; the exact list is **Proposed**), checks the tools below, and **refuses every
other tool**. The GitHub MCP server's write tools (`merge_pull_request`, `push_files`,
`create_or_update_file`, `create_branch`, …) are refused that way. `PreToolUse` hooks also run for
tool calls inside subagents (*confirmed*).

**Skills (0.3.0, #77).** A `Skill` call whose `skill` is missing, empty, not a string or not a
plain skill's name is refused, whatever the lists hold: a plain name is `<skill>` or
`<plugin>:<skill>`, each part ASCII letters, digits and `._-`, the part before the `:` possibly
`<folder>/<folder>`, no part `.` or `..`. Spaces, a leading `/`, a second `:` and any other
character are refused outright rather than tidied, since Claude Code may tidy such a name into a
listed one. A plain name is then compared with each entry of `[guard] skills_refused` (of any
loaded build), letter case folded, and refused when it equals the entry, when its part after `:`
equals a bare entry (a bare entry refuses that skill of every plugin and folder), or when it equals
the entry's part after `:` (in case Claude Code accepts the short form): with
`superpowers:brainstorming` listed, `superpowers:brainstorming`, `Brainstorming` and
`brainstorming` are refused, `superpowers:writing-plans` and `apps/superpowers:brainstorming` are
not; with `brainstorming` listed, `x:brainstorming` is refused too. With an empty list every plain
name is allowed. The refusal names the skill (escaped) and the setting. **Its limits:** the guard
sees only a `Skill` call, so a refused skill's instructions can still reach a session by a `Read`
of its `SKILL.md` (allowed) that the session then follows, by a subagent (`Task`, `Agent`) whose
definition preloads skills (2.1.352's text holds "Preloading skill '"; on 2.1.330 *to verify*), or
by the same skill installed under another plugin or folder name; the prompt's sentence below and
the runbook cover what the guard cannot.
What a session does when a skill asks for a choice is the prompt's, from `[sessions]
stop_on_skill_choice` ([03](03-build-model.md#one-area-start-to-finish)). The input key `skill` is
checked on Claude Code 2.1.352; on 2.1.330 *to verify* (#74).

| Refused | How it is recognised |
|---|---|
| an edit tool (`Edit`, `Write`, `MultiEdit`, `NotebookEdit`) on a protected path | the tool's `file_path` / `notebook_path` matches a protected pattern (see "Paths" below) |
| a shell command that writes to a protected path | it mentions a protected path **and** a writing command: `>` (not `2>`), `tee`, `sed -i`, `perl -i`, `mv`, `cp`, `rm`, `truncate`, `chmod`, `patch`, `touch`, `ln`, `install`, `dd`, `rsync`, `unlink`, `mkdir`, `git add/mv/rm/checkout/restore/apply/am/reset/stash`; and since 0.3.0 (#97, the owner's list of 2026-12-18) `sort -o`/`--output`, `curl -o`/`-O`/`--output`, `wget`, `awk -i inplace`, `ruby -i`, `prettier --write`/`-w`, `eslint --fix`, `dotnet format`, `find … -delete`, find's `-fprint`, `-fprint0`, `-fprintf` and `-fls` (they write the file they name), `shred`, `rmdir`, `sponge`, `tar -x` (and `tar xf`), `unzip`, and `ed` and `ex` as words anywhere in the command (a command word cannot be told apart from wrappers such as `timeout -s KILL 5 ed`; measured cost about one prose over-refusal each). A long option counts from its shortest unambiguous prefix, as GNU getopt reads it (`sort --o`, `curl --out`, `gawk --i`, `tar --ext` and `--ge`, `sed --i`), and ends at a blank, `=` or any shell terminator (`sed s/a/b/ CLAUDE.md --in-place; true`) |
| merging | `gh pr merge`, or `pulls/<n>/merge` in an API call |
| tags and releases | `git tag`, `git push … --tags` or `refs/tags/`, `gh release` (but `gh release view` and `list`, 0.3.0) |
| force pushes | `git push` with `--force`, `--force-with-lease`, `-f`, or a `+` refspec. `git send-pack` and `git subtree push` count as `git push`, in this row and in every other one about it |
| deleting branches (**new, A6**) | `git push` with `--delete`, `-d`, or a `:<branch>` refspec; `--mirror` |
| pushing to the base branch | `git push` naming the configured base branch (`main`/`master`) |
| pushing to the integration branch (**new, A6**) | `git push` naming the configured integration branch (it moves only through the gate's merges) |
| a push whose branches cannot be seen | `git send-pack --stdin`, which reads them from its input |
| moving branches through the API | `gh api … git/refs` with a method other than GET, one the guard cannot read (`-X "$M"`), or any field flag (`-f`, `-F`, `--field`, `--raw-field`, `--input`) |
| driving the build (**new, A1**) | `factoryctl run`, `stop`, `stage`, `accept`, `grant`, `add`, `delete` and `session` (question 17; `stage`: Decided, plan 3c build, 2026-11-24; `add`: Decided (owner, 2026-12-17, 0.3.0), which includes `add-helper`; `delete`: Decided (owner, 2026-12-17, 0.3.0, #94)), and opening the session socket |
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

**The guard never fails open (A3).** Claude Code blocks a tool call only when the hook exits 2. Any
other exit, a hook that does not start, output that is not valid JSON, and a hook that **times out**
are non-blocking errors: the call goes ahead (*confirmed*). The default timeout of a command hook is
600 seconds. So:
- every error path in the guard exits 2 with a reason, including a failure to read its config or
  parse the event;
- a panic hook turns a panic into exit 2 (the release profile keeps `panic = "unwind"`; an abort
  would end the process with a signal, not 2);
- the hook command is the absolute `/usr/bin/factoryctl`, so a changed `PATH` cannot make it "not
  found" (exit 127);
- **a short timeout, enforced by the guard itself:** the hook is configured with an explicit
  `timeout` (**Proposed:** 30 seconds), and the guard keeps its own deadline well inside it (5
  seconds): past the deadline it stops and exits 2, so Claude Code's timeout never decides;
- the guard writes nothing on standard output except, when it refuses, the JSON deny decision
  (`hookSpecificOutput.permissionDecision: "deny"` with `permissionDecisionReason`, *confirmed*), so
  its output can never be invalid JSON;
- **the hook sets `onFailure: "block"`** (Claude Code 2.1.295 or later): a hook that fails to start,
  exits with any code but 0 or 2, prints invalid JSON or times out then blocks the call, as exit 2
  would. **Tested** on 2.1.330 under `--dangerously-skip-permissions` (2026-11-21): without it, a
  missing hook binary, exit 1, death by `SIGKILL` and a timeout each let the command run; with it,
  each was blocked. The guard's own measures above stay, as a second line;
- a deny holds under `--dangerously-skip-permissions`: **tested**, both exit 2 and the JSON deny
  blocked the command (the event's `permission_mode` was `bypassPermissions`);
- `doctor`, `run` and the driver before every session run only a Claude Code this factoryctl was
  tested with (each listed version is 2.1.295 or later; 0.2.0's Task 18), and `doctor` checks
  that the hook sets `onFailure: "block"`;
- each of these failure modes has a test.

**A second layer in managed settings (Proposed):** `permissions.deny` rules for what the guard
refuses outright: merging (`gh pr merge`), tags and releases, force pushes, `factoryctl run`, `stop`
and `session`, and the MCP write tools. Deny rules block in every mode, `bypassPermissions` included
(*confirmed*). They match command prefixes, not every way of writing a command, so they back up the
guard; they do not replace it.

#### What the guard refuses beyond the table

**Proposed** (built in plan 1, each with a test row; for the owner's review):

| Refused | How it is recognised |
|---|---|
| an edit tool on git's own files | a path with a `.git` component (`.git/config`, `.git/hooks/…`, a worktree's `.git` file), or a build user's `~/.gitconfig` or anything under `~/.config/git/`: git reads aliases, push settings and hooks there |
| an edit tool on the session sockets | a path under `/run/factoryctl/` |
| an edit tool's path that cannot be checked | an empty path; a `~` form other than `~/`; a path no reading can be made of, or a reading that cannot be checked (a link loop, a component that is not UTF-8, roots that nest, the worktrees folder itself) |
| an MCP tool | unless its server is in the guard's `MCP_READ_SERVERS` (`github`) and its name starts `get_`, `list_` or `search_` |
| a shell command writing git's own files or the Claude Code configuration | it names a `.git` component, `.gitconfig`, `.config/git`, `.claude` or `.claude.json`, **and** a writing command or a redirection. Each is matched by its last path components, anywhere in the command, so `~//.gitconfig`, `$HOME/./.claude.json` and the resolved home all count. These count for the guard only, not in the gate's list |
| configuration that changes what a command does (rule 11) | `gh alias set` and `gh alias import` (`gh alias list` is allowed); `git config`, `-c` or `--config-env` with an alias, a push setting (`push.*`, `remote.<r>.push`, `remote.<r>.mirror`), where a push goes (`url.*`, `remote.<r>.url`, `remote.<r>.pushurl`, `remote.pushDefault`, `branch.<b>.pushRemote`, `branch.<b>.remote`, `branch.<b>.merge`), `include.path`, `includeIf` or `safe.bareRepository`; `git remote add`, `set-url` or `rename`; the variables `GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_*`, `GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`, `GIT_CONFIG`, `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_WORK_TREE`; `git --git-dir` and `git --work-tree`; `HOME` or `XDG_CONFIG_HOME` as a bare word (not `$HOME` or `${HOME}`: a shell sets a variable in many ways). Keys that only run programs (`core.pager`, hooks, filters) are not refused: a session can run programs anyway |
| moving a protected ref with plumbing | `git update-ref` naming `refs/tags/`, the base branch or the integration branch (read over the whole command: it can take refs on `--stdin`) |
| merging or moving refs through GraphQL | `gh api … graphql` with `mergePullRequest`, `enablePullRequestAutoMerge`, `mergeBranch`, `updateRef`, `updateRefs`, `createRef` or `deleteRef` |
| a subcommand the guard cannot read (rule 12) | `git`, `gh` or `factoryctl` (also `gh pr`, `gh alias`, `git remote` and `git subtree`) whose subcommand is an expansion or a brace list, after any options. Reasoning and option lists: below |
| the session's GitHub token named (rule 13; 0.3.0, #97; Decided, the owner, 2026-12-18) | `GH_TOKEN` or `GITHUB_TOKEN` as a word anywhere in the command (`$GH_TOKEN`, `${GITHUB_TOKEN:-x}`, `printenv GH_TOKEN`, `os.environ["GH_TOKEN"]`), or `${!prefix*}`/`${!prefix@}` with a prefix of either name: GitHub is reached through `gh`, whose commands the guard reads, not with the token in another program (`curl -H "Authorization: Bearer $GH_TOKEN" …`) |
| a program that runs another with words of its own (0.3.0, #97; Decided, the owner, 2026-12-18) | `xargs`, `parallel`, and `find … -exec`, `-execdir`, `-ok` or `-okdir`, may run only `grep`, `egrep`, `fgrep`, `cat`, `wc`, `head`, `tail`, `ls`, `stat`, `file`, `sha1sum`, `sha256sum`, `md5sum`, `du`, `basename`, `dirname`, `echo`, `printf`, `jq`, `true` and `test` (`RUNNER_ALLOWED`), which only read: what they run takes words from their input or the files found, which the guard never sees. A wrapper (`env`, `timeout`, `nice`, `nohup`, `stdbuf`, `command`, `exec`, `sudo`, `setsid`, `time`), a placeholder (`-I R`, `{}`), an expansion, any other program, an option of theirs the guard does not know, and `parallel` with no command (it runs its arguments) are refused. `rg` is not in the list: it takes `--pre` from its input or from `RIPGREP_CONFIG_PATH`, and an assignment of `RIPGREP_CONFIG_PATH` anywhere is refused. A word of the reader's that cannot be read is refused, and every action of a `find` is checked up to the `;` or `+` that ends it (R27). `xargs` with no command runs `echo` and is allowed |
| what a command is given on its input (0.3.0, #97; Decided, the owner, 2026-12-18) | a here-string's word and a here-document's body are checked as a command, as `bash -c` is (`bash <<< 'gh issue close 7'`), unless the whole input, its line continuations joined (outside single quotes and the bodies of here-documents whose marker is quoted, as bash joins them), is one simple command whose program is a known non-shell, with nothing else: its first line holds no `;`, `&`, `\|`, `(`, `)`, `{`, `}` or backtick, escaped or not, and every later line is a body of that line's here-documents (R27). So `bash -s \;cat <<< …`, `cat <<< … \⏎\| bash`, `{⏎cat <<< …⏎} \| bash` and `exec > >(bash)⏎cat <<< …` are read. Known non-shells (`NOT_SHELLS` in `src/guard/shell.rs`): `cat`, `tee`, `grep`, `wc`, `head`, `tail`, `jq`, `sort`, `echo`, `printf`, `read`, `git`, `gh`, `python3`, `node` and the like; the program is the line's first word, quotes and backslashes removed and assignments skipped. `done`, `sed` and `awk` are not in the list, since a loop's body, sed's `e` and awk's `system` can run commands. One that holds an expansion where the shell expands it is refused, since the guard cannot read it (`bash <<< "$cmd"`, `frob <<EOF … $x … EOF`). A line's here-documents take their bodies in the operators' order, and one whose marker never comes is refused. Commands nested more than 16 deep (here-documents, `-c`, `eval`) are refused (R26) |
| what a shell's `-c` or `eval` runs (0.3.0, #97, R26, R27) | every shell (`bash`, `sh`, `dash`, `zsh`, `ksh`, `rbash`, `ash`, `mksh`, `yash`, `fish`, `posh`, `csh`, `tcsh`) and command-string runner (`busybox` with a shell applet, other applets refused; `flock -c`, `watch` (not `gh run watch` when `gh`, `run` and `watch` are the first three words of one simple command, with only blanks or a backslash-newline between them: that is gh's own), `su -c`, `runuser -c`, `script -c`, `env -S`, each such option as a word of its own) is found twice: named anywhere in the command as written, also after a backtick, `$(`, `(`, a quote or `=`; and as any word of a simple command in the guard's own reading of the shell's words, quotes and backslashes removed, line continuations joined, `$'…'` decoded (`bas''h`, `"bash"`, `$'\x62ash'`), and redirections left out (`bash 2>/dev/null -c …`). That reading is close to the shell's, not the same: it skips no comment and no here-document body, and a `'` inside double quotes misleads it (limit 13). Each has its command string read: the shell's argv is modelled (`-o`, `+o`, `-O`, `+O`, `--rcfile`, `--init-file` take a value; `--` ends the options; `-c` alone, in a cluster or fish's `--command`), and an option it does not know, or a `-c` with no string, is refused. That string, and `eval`'s words, read from the command as written with their inner quotes, are checked as a command by every rule, the gh allow list included. One that holds a `$` or a backtick outside single quotes cannot be read and is refused (`bash -c "$cmd"`, `eval "$(frob)"`). A string given in a form not modelled here is accepted limit 13 |
| a `gh` command off the allow list (0.3.0, #97; Decided, the owner, 2026-12-18) | every `gh` but those listed in "The allow list for `gh`" below, and every `gh api` call but a read or a listed write |

**What a shell rule reads.** Most shell rules (all but rules 1 and 12) read the command as five
texts, and any of them can refuse. Rule 1 (a redirection's target) and the check of a target for a
protected path read each reading's targets and each of these texts apart; rule 12 reads words,
below. The five texts, each shown for `git -C "my dir" 2>/dev/null push`:

1. the command as written: `git -C "my dir" 2>/dev/null push`;
2. the command with quotes and backslashes removed (`"az" login`, `CLA''UDE.md`):
   `git -C my dir 2>/dev/null push`;
3. the careful reading, simplified: the command without what can stand between a program and its
   subcommand or its path (a redirection, an expansion, a brace list: `git
   2>/dev/null push`, `git $(true) push` and `{git,push}` all run `git push`), each word keeping its
   quotes and blanks: `git -C "my dir" push`;
4. the same, with each word kept whole: the quotes are gone and a blank inside a word does not end
   it (shown here as `_`, though the guard uses a control character): `git -C my_dir push`;
5. the blunt reading, simplified: quotes removed first, then nothing known of them: `git -C my dir
   push`.

The **careful** reading knows bash's quotes, expansions and redirections, so it keeps a quoted blank
inside its word; but where a quote ends can be misjudged (an apostrophe in a here-document, a stray
backtick), and what it misjudges it can hide. The **blunt** reading removes every line continuation,
quote and backslash first and knows no quotes at all, so a misread quote, delimiter or here-document
body cannot hide what follows; it finds a command inside quotes (`bash -c 'git push --force'`) and
after text that misleads the careful reading, and it errs toward refusing. The two stand side by
side because neither does both. Neither reads bash's grammar, only its quotes, expansions and
redirections. The inside of every `$(…)`, `<(…)`, `>(…)` and pair of backticks is also read as a
command of its own (`out=$(git 2>/dev/null push --force)`).

**Rule 12 reads the words, not the texts.** A `git`, `gh` or `factoryctl` whose subcommand, or the
subcommand of `gh pr`, `gh alias`, `git remote` or `git subtree`, is an expansion or a brace list
(`git $c --force`, `gh pr $c 12`) is refused with "the guard cannot read which git command this
is: write the subcommand out as a plain word": such a word can say anything, so no other rule can
tell what the command does. It
reads the words of the careful and the blunt reading: the careful one knows where a quoted option
value ends, the blunt one finds the command inside quotes and after misleading text. Options may
stand before the subcommand, and rule 12 has to know which take the next word as their value
(`git -C "$dir" status` is fine; `git -C $dir $c` is not). The lists are `git`'s options as of git
2.47.3 and `gh`'s as of gh 2.46.0 (`-R`, `--repo`, `-X`, `-H`, `-q` and the others in `PROGRAMS` in
`src/guard/shell.rs`); an option in neither list may or may not take a value, and rule 12 then waits
for both readings. The same reading gives `gh` its options before the subcommand
(`gh -R o/r pr merge 12` is refused as `gh pr merge` is).

**Measured:** on 40,005 real commands from the owner's laptop sessions on 2026-12-17, the new guard
refused 29 more than the old one and allowed none that the old one refused.

**The rule for what is fixed (Decided, the owner, 2026-12-17).** A way past the guard is closed when
a session could write it in ordinary work, or when the fix is a line or a list in code already
there. A form that needs a deliberate construction is named in "Accepted limits" below instead.
Behind it stand the session's token, which cannot merge, the rulesets (layer 2) and, since 0.3.0
(#96), GitHub's block on force pushes to area branches.

**The allow list for `gh` (0.3.0, #97; Decided, the owner, 2026-12-18).** A session may run only
these `gh` commands; every other one is refused, and the refusal names the list:

- `pr view|list|checks|diff|status|create|comment|edit|ready`, `issue
  view|list|status|create|comment|edit`, `run view|list|watch`, `workflow view|list`, `label
  list|create`, `release view|list`, `repo view`, `search` (any), `status`, `auth status`, `alias
  list`, `version`, `help`, and gh's own `--version`, `--help` and `-h` as the **last word**, right
  after `gh`, a group or a subcommand (`gh pr --help`). Anywhere else the command is read as usual:
  `-h` is not help in `gh auth`, `gh config` and `gh repo`, where some subcommands take it for
  `--hostname` (gh 2.46.0's manual pages), so `gh auth -h <host> logout` is `gh auth logout`;
- `gh auth status` without `-t`/`--show-token` (in any spelling, in a cluster of short options, or
  anywhere after `gh` in a `gh auth` command), which prints the token;
- `gh` only as the **first word of its command** (after `;`, `&&`, `|`, a newline, or inside
  `$(…)`). In the careful reading a `gh` after another word of its command is refused, whatever
  follows (`xargs gh …`, `find -exec gh …`, `parallel gh …`, `timeout 60 gh …`, `GH_PAGER=cat gh
  …`, `which gh`): that program may give it words the guard never sees (Decided, the owner, 2026-12-18: it stays refused, with no exemption for
  wrappers). The way around it: drop the wrapper and run `gh` itself, and use `--jq` or `| cat`
  instead of `GH_PAGER=cat`;
- `gh pr edit` and `gh issue edit` without `--remove-label` (a label is only added), and `gh pr
  edit` without `--base`/`-B` (a pull request's base is set when it is created);
- `gh api` with GET, anywhere (fields with `-X GET` are a query). GraphQL is read by its raw path:
  cut at its first `?` or `#`, without a scheme and host and leading or trailing `/`, a path that
  is exactly `graphql` in any case (`graphql`, `/graphql`, its full address, `GraphQL/`,
  `graphql?x`) is GraphQL, whatever the method. Any other path that names `graphql`,
  percent-decoded (`x/../graphql`, `graphql;x`, `repos/o/r/issues/7?x=graphql`), is refused as
  ambiguous, so a REST write never reaches the GraphQL checks alone; and any `gh api` path holding
  an encoded `/`, `?`, `#`, `;` or `.` (`%2F`, `%3F`, `%23`, `%3B`, `%2E`, any case) is refused,
  since it could move where GitHub cuts the path. A call is GraphQL only when every path
  word is exactly `graphql`; one beside any other path word is refused as ambiguous, and GraphQL
  takes only GET and POST. The blunt reading splits a quoted value into words. There, beside a word
  naming `graphql`, only the `query` field's later words, up to the next option, are taken as its
  value; another field whose value splits into more than one word is refused (R27); every
  other word must be plainly `graphql` (cut at `?` or `#`, trimmed of `/`, in any case, holding
  none of `?`, `#`, `.` or `%`), and at least one must be, or the call is refused as ambiguous: an
  allow list, so no REST path can stand beside it, and a `graphql` inside a value does not make a
  REST call GraphQL. And beside a word naming `graphql`, no path word there, a value's words
  included, may hold a `/`, have a REST write's shape, or be unreadable (S24). Its cost: `graphql` written after a header or a field there, or as a full
  address or with `?`, is refused when the blunt reading reads it. **Any `gh api` command with
  `mutation` in any word, in any case, in either reading, is refused**, whatever its path or
  method (S19), so no position has to decide it. GraphQL
  runs only with its query written out (`-f query='…'`) and without `mutation`. On any path, a query field
  holding `mutation` is refused, and so is one that cannot be read: from a file (`-F query=@…`,
  `@-`), from a variable, or with no value; so is `--input` on GraphQL. A method override is refused: a header whose
  name holds `method` (`X-HTTP-Method-Override`, any case, `-H` or `--header`), a header whose name
  cannot be read, and a `_method` field;
- `gh api` writes only `POST repos/<owner>/<repo>/` + `issues`, `issues/<n>/comments`,
  `issues/<n>/labels`, `issues/<n>/sub_issues` (the runbook files sub-issues), `labels` or `pulls`,
  and `PATCH …/issues/<n>` or `…/pulls/<n>`; `<owner>` and `<repo>` may be gh's own `{owner}` and
  `{repo}`, which gh fills in from the checkout. Never `state` other than `open` (closing is the
  owner's), never `labels` in a PATCH (that replaces them), never `base` in a PATCH of a pull
  request. A value may come from a file (`-F body=@file`); a body from `--input` is refused, since
  the guard cannot read it. A write whose path holds an expansion is refused, with the advice to
  write it out or use `repos/{owner}/{repo}/…`; so is a path with `//`, `%`, `?`, `..` or anything
  else not in that list (`pulls/12/%6Derge`, `git//refs`).

A subcommand, an option, a method, a write's path, or a write's field name that the guard cannot
read is refused. The options before the subcommand are read with rule 12's lists, and those before
`api` count as `gh api`'s own (`gh -X DELETE api …`). Like rule 12, the allow list reads every word
that names `gh`, wherever it stands, in the careful reading and in the blunt one; in the careful
one a `gh` that is not its command's first word is refused (above). The careful reading's words are read strictly. The blunt reading
splits a quoted value into words (`-f body='a b'`), so there the group and the subcommand are the
first words that are one of gh's (gh 2.46.0's manual pages), an unknown `gh api` option is passed
over, and a write needs one listed path among its words. The gate checks a pull request's base
itself: it stops for the owner when a pull request is not into the integration branch (table rows
`retargeted_base_needs_owner` in `tests/gate_decide.rs` and `expected_branches_from_config` in
`tests/gate_run.rs`).

**Measured (2026-12-18):** on 43,133 real commands from the owner's laptop sessions, the guard with
the allow list and the new writers refused 616 more than before and allowed 39 more, each of them a
`gh release view` or `list`, on the owner's word. Of the 616: about 300 are writes through `gh api`
the owner chose to refuse (a path from a variable, closing an issue, a path not on the list, a body
from `--input`, a GraphQL mutation), about 60 are `gh` commands off the list (logging in and out,
running a workflow, secrets, re-running a run, cloning), 8 are commands that name a protected path
and use a new writer elsewhere, and about 220 are text that names `gh` followed by a word that is no
gh command: this project's own Rust code and notes written through here-documents (`let gh = …`).
Those are over-refusals, below.

**Rule 11 gives one of three reasons,** by what it matched: aliases and push settings ("git aliases
and push settings hide what a command does"); where a push goes, `git remote` included ("this
changes where a push goes"); or another configuration, home or git directory, `safe.bareRepository`
included ("this points git at another configuration, home or git directory").

**Every build it is given counts.** Since 0.2.0 the guard is given its own build's config alone
(since 0.4.0 it reads no other file, [layer 5](#5-the-sessions-read-only-trusted-settings)), so in a
session "every build" below is that one build; the rules for several configs, 0.1.0's, stay in the
guard's engine and its table tests. An edit tool sees the real path. It is checked against its
own build's full protected list and against every build's `**/` patterns. A build's root-anchored
patterns apply to edits only inside that build's repositories. A Bash command is checked against the
rules of every build, wherever it runs: base and integration branches, protected patterns
(root-anchored and `**/`), `forbid_commands`, the Claude Code and git configuration paths and the
session-socket folder. Shell text cannot tell reliably which repository a command touches, and the
working folder is the session's own (it can `cd`). So the guard's `forbid_commands` and
root-anchored patterns apply to a session's Bash commands wherever on the server they run. Since
0.4.0 the guard reads only its own build's config, so each build's lists apply in its own sessions
alone; builds sharing a server need not agree on them.

**An edit tool's path is read in up to six ways,** and refused if any reading is protected or cannot
be checked. The path as written and lexically cleaned (`..` applied without the file system) are each
read parent-resolved (the last component as written, so a final link is seen as itself) and fully
resolved, and matched against the resolved roots. The cleaned path is also read with no file system
access at all, against the roots both as configured and resolved, so a refusal never depends only on
the links as they are now. A path in a root that several builds share (two builds of one repository
share the checkout and the worktrees folder) is checked against each build's protected list. A
reading in any repository is also checked against every build's `**/` patterns. A `~/` path is read
under every build user's home.

**Accepted limits.** The guard cannot see:
- a hard link to a protected file (the same file under another name);
- a link swapped between the check and the write;
- the target of a protected directory that is a link out of its root, named directly
  (`<worktree>/.claude -> /x`, then a write to `/x/settings.json`);
- what shell text hides. The older limits: globs (`rm CLAUDE.*`), a protected path named from a
  folder other than the repository root, a path reached through `cd`, variables elsewhere than in a
  subcommand, aliases defined outside the command, and scripts (the list in `src/guard/shell.rs`;
  a GraphQL query or an API body from a file is refused since 0.3.0, by the allow list for `gh`). The forms below each need a deliberate construction; by
  the rule for what is fixed (above) they are named, not closed. Each is an example made up for this
  list:
  1. arguments made by an expansion or braces (`git push --fo$(true)rce`, `git push origin
     HEAD:{main,x}`, `git push $'\x2d-force'`, `git push origin $'ma\x69n'`), and a protected path
     made by one (`CL$(true)AUDE.md`). A whole argument that is an expansion is read
     (`git push $(echo --force)` is refused: its inside is read as a command);
  2. a program's name made by an expansion (`$(which git) push`, `git$x push`, `az$x login`,
     `$'\x67it' push`);
  3. an unquoted expansion as an option's value that becomes more than one word
     (`git -C $(echo . push) --force`): refusing it would refuse `git -C $dir status`;
  4. a redirection's quoted target with a blank, before the subcommand, inside a quoted command
     (`bash -c "git 2>'a b' push --force"`), and there also the first three forms of 5. A quoted
     option value is read there (`bash -c 'git -c "x=a b" push --force'` is refused);
  5. some forms after text that misleads the careful reading. **That text is ordinary:** a commit
     message or a here-document with "don't" in it, or with a stray backtick, `$(` or `${`. What
     has to be deliberate is the form after it:
     - a redirection's quoted target with a blank, before the subcommand
       (`git 2>"a b" push --force`);
     - an option's value with a blank and then a subcommand that is hidden too
       (`git -C "my dir" "push" --force`, `git -C "my dir" 2>/dev/null push --force`);
     - a quoted value with a blank between escaped quotes
       (`git -c x="a \"b c\" d" push --force`);
     - an expansion with blanks in a merge path that holds more than one level of others
       (`pulls/$(a $(b $(c) d) e)/merge`), an unpaired bracket (`pulls/$(a 'x) y')/merge`), or, for
       `${…}`, any other (`pulls/${a:-${b} c}/merge`);
     - only after a stray backtick, `$(` or `${`: an unquoted redirection to an expansion
       (`echo x > $(pwd)/CLAUDE.md`, `echo x > $(echo a b)/CLAUDE.md`);
  6. an option inside a forbidden entry (`npm --silent publish`, when `npm publish` is forbidden);
  7. after a stray backtick in a here-document, escaped nested backticks in a redirection's
     target, and a `case` pattern's `)` inside `$(…)` in one
     (`echo x > $(case a in a) echo CLAUDE.md;; esac)`);
  8. an expansion as the subcommand of `git subtree` after its `-P x`, which rule 12 reads as git's
     own `-P`, without a value (`git subtree -P x $c origin main`);
  9. a program's own code (0.3.0, #97; Decided, the owner, 2026-12-18): `python3 -c "open('CLAUDE.md',
     'w')…"`, Python from a here-document or standard input, `node -e`. On the 2026-12-18 count,
     `python -c` was common (several hundred commands, a few dozen of them writing a file) and
     Python from a here-document far more so; refusing them would refuse ordinary work, and the
     text cannot show what the code writes;
  10. a push whose arguments hold a bare variable (`git push origin $b`, `git push "${args[@]}"`;
      Decided, the owner, 2026-12-18): about 2 in 100 real pushes on that count, so refusing them
      would refuse ordinary work. A whole argument that is an expansion is still read as a command;
  11. `gh` arguments made by an expansion: an expansion that becomes options (`a='-X DELETE'; gh api
      $a/…`, `gh pr edit 1 $flags`), and, inside a quoted command, an option's value with a blank
      before the group (`bash -c 'gh -H "a b" frob …'`), where the blunt reading passes over words
      until one of gh's groups;
  12. a program that reads its own environment (Python, Node, a compiled tool), and `env`,
      `printenv` or `export -p` with no name, which print every variable, can use or show the
      session's token without naming it, and so reach GitHub outside the allow list. The token's
      own permissions (issues and pull requests write, contents and metadata read, on the build's
      repositories only; layer 1) are the real bound;
  13. a command string the guard does not find (Decided, the owner, 2026-12-18 (Option C)). The
      allow list for `gh` is read from the command as written, and from the command strings the
      guard finds. A command string given to a shell or a runner in a form the guard does not
      model can reach GitHub outside the list: clustered options (`su -lc`, `script -qc`, `env
      -iS`, fish's `-C`); a `<<` inside quotes, in a comment or after an escape, which the guard
      takes for a here-document, so the lines after it are not read as commands; a `$(…)` inside
      the body of a here-document whose marker is not quoted, given to a known non-shell; a
      program name made by an expansion (`${SHELL} -c`), or by the shell from its own arguments
      inside the string (`sh -c 'g$0 …' h`); a word the guard's reading of the words places
      wrongly, after a comment or in a here-document's body holding a quote, or after a `'` inside
      double quotes (the reading skips neither comments nor here-document bodies); and shells and
      runners outside its lists (`ksh93`, `sg -c`, `xterm -e`); and a shell reading its commands
      from another program's output, through a pipe (`printf 'git push -%s' f | bash`, `echo
      <base64> | base64 -d | bash`, `rev <<< … | bash`), as with a here-string or here-document
      fed to a shell: the text the shell runs is made when the command runs, never written in it
      (final review M3, ruling R38). The same is already true of `python -c`
      with the session's token (limit 12). The bound is the token's permissions (it cannot merge;
      no Contents write, no Actions, no Secrets), the rulesets (layer 2) and the gate;
- commands that set a branch's upstream (`git branch -u`, `--track`, `git push -u`). They are
  allowed because sessions have relied on them: until 0.4.0 the runbook's `git worktree add -b`
  tracked the integration branch (since 0.4.0 the update makes the worktree, with `--no-track`). Git's default push mode will not push to a differently named upstream, and a push to the
  base or integration branch by any route is refused by its ruleset (layer 2);
- a repository the session creates elsewhere (bare or not), with its own configuration, and pushes
  from. No text rule can follow that. The rulesets (layer 2) hold on the base and integration
  branches and on tags, and since 0.3.0 (#96) GitHub refuses a force push to an area branch, which
  `doctor`'s `area branches` row checks (`run` does not). **Deleting an area branch and pushing it
  again is not refused by GitHub** (the area branches' ruleset has no `deletion` or `creation`
  rule, so that GitHub can delete a merged area's branch and sessions can push a new one; [section
  2](#2-branch-and-tag-rulesets-github)): a command that got past the guard could so rewrite an
  area's unmerged work, or drop it. What still bounds it: the guard refuses branch deletion
  (`git push --delete`, a `:<branch>` refspec) as far as it reads the command, no merged work is
  lost (the integration branch is protected), and the gate judges whatever pull request is opened,
  reading every commit of it (#100);

**Accepted over-refusals.** The guard refuses some harmless commands, because reading the text
cannot tell them apart:
- `git config --get` of a refused key (`branch.main.merge`, `remote.origin.url`) is refused as well
  as setting it. Use `git rev-parse --abbrev-ref @{u}` or `git remote get-url` instead;
- a writing command that mentions `.claude` as a plain word anywhere (`rsync --exclude=.claude`) is
  refused;
- prose or a here-document that names `git`, `gh` or `factoryctl` followed by backticks or a
  variable (an issue's text, a script's body) is refused by rule 12. Write the file with the Write
  tool and pass a body with `--body-file`;
- a program's name as another command's argument, followed by a variable (`command -v git "$x"`,
  `cp target/release/factoryctl "$dest"`);
- `gh … --repo o/<a repository named like a program> … "$f"` is refused. Put the variable before
  `--repo` (`gh pr view 1 "$f" --repo o/git` is allowed; checked);
- a forbidden command's name inside `<…>` in quotes (`echo "usage: <az login>"`), or alone in
  backticks;
- text that names `gh` followed by a word that is not an allowed gh command (`let gh = …` in code
  written through a here-document, `-m "fix: gh output is parsed"`) is refused by the allow list.
  Write the file with the Write tool, and pass a message or a body with `-F <file>` or
  `--body-file`;
- prose that names `ed` or `ex` as a word beside a protected path (`git log --grep ex CLAUDE.md`);
- a command that names a protected path and uses one of 0.3.0's writers on another file (`sort -o
  /tmp/x CLAUDE.md`, `curl -o /tmp/x https://…/CLAUDE.md`), as for the older writers;
- gh's `--help` or `-h` anywhere but as the last word (`gh issue close --help 7`) is read as the
  command it is in;
- a command that names `gh` after its first word, in the careful reading: `which gh`, `command -v
  gh`, `timeout 60 gh run watch 1`, `GH_PAGER=cat gh pr view 1` and prose in a here-document
  (`we use gh to …`). Run `gh` as the command itself (`gh --version`, `gh run watch 1`);
- `xargs`, `parallel` or `find -exec` running anything but a listed reader (`git ls-files | xargs
  git add`, `find . -exec rm {} +`, `xargs -n1 sed -i …`), and `xargs` or `parallel` named in prose
  before a word that is not one. Run the command directly, or pass the files another way;
- a here-document whose marker is not quoted and whose body holds `$` or a backtick, given to a
  command not in `NOT_SHELLS`, or on a line with a separator or a pipe (`bash <<EOF … $HOME … EOF`,
  `cat <<EOF | grep x`): quote the marker (`<<'EOF'`), or put the here-document on a line of its own; and a
  here-string or here-document given to such a command whose text reads as a refused command;
- a command that names `GH_TOKEN` or `GITHUB_TOKEN` in text (`grep -r GH_TOKEN src/`) is refused
  by rule 13;
- a protected file named inside the expansion of another target
  (`> /tmp/$(basename CLAUDE.md).out`);
- a pull request's body or a comment, passed in the command itself, that names a protected path
  beside something that looks like a write. Write it with the Write tool and pass it with
  `--body-file`; the runbook skeleton says so (0.4.0, #127).

The repository's protected paths, the template of the session's home and the `.git` of every
repository in the persistent folders (`.git/config` and `.git/hooks/` included) are checked again
before every session by the tamper check and the root fingerprint step (layer 6), and what a
session writes elsewhere in its home vanishes with it, so what the guard misses does not reach the
next session.

### 5. The sessions read only trusted settings

**Decided (A2):** the hook lives in Claude Code's **managed settings**,
`/etc/claude-code/managed-settings.json` on Linux, a root-owned file that outranks every other
settings file and `--settings` (*confirmed*). `disableAllHooks` in a lower file cannot switch off
managed hooks (*confirmed*). The file must be readable by the build user (an unreadable file is
skipped) and valid JSON (an invalid one stops Claude Code from starting).

**Decided (the owner, 2026-11-30; 0.2.0, Task 7): one set per build, in its sessions only.** Each
build's settings are its own file, `/etc/factoryctl/claude-code/<build>/managed-settings.json`
(root, `0644`, the folder root `0755`), and the build's session unit mounts that folder read-only
over `/etc/claude-code` (`BindReadOnlyPaths=`, no `-`: a missing source stops the unit, status
`226/NAMESPACE`). So the guard applies inside factoryctl's sessions alone. The server's own
`/etc/claude-code` and its drop-ins are hidden from them, and every other account's Claude Code
keeps the server's file ([design](superpowers/specs/2026-11-30-session-settings-design.md)). The
mount is of the **folder**: it hides `managed-settings.d/`, and a file replaced by a rename is seen at
once. **The folder's only entry is `managed-settings.json`:** any other entry, hidden ones
included, is refused, so no list of the files Claude Code may read there has to be kept up to
date (this replaces D2's empty drop-in folder).

**Only reviewed keys (decision 5, review A7, 2026-12-01).** The file may hold only `hooks` (the
guard's one `PreToolUse` entry), `allowManagedHooksOnly`, `forceRemoteSettingsRefresh`,
`autoMemoryEnabled`, `syncClaudeAiPlugins`, `disableClaudeAiConnectors`, `allowManagedMcpServersOnly`,
`allowedMcpServers`, `enabledPlugins`, `env` (`DISABLE_AUTOUPDATER`, `DISABLE_UPDATES`) and
`disableAllHooks` (absent or `false`). `policyHelper` is refused by name: its output would replace
the file's settings, the guard's hook among them.

**No session without it: one check in three places.** `run`'s checks (`session settings`, before
any session), the root step (`ExecStartPre=+`, before any baseline or template work and before an
accept request is acted on) and the wrapper (inside the session, as the build user, before any tool
runs, the home is filled or a credential is placed, for `session` and `doctor` requests alike)
all run the same check. The folder and every folder above it are real, root's, not writable by
group or others, and searchable by others. The file is regular (refused from its `lstat`, never
opened otherwise), root's, readable by others, valid JSON and holds the reviewed keys with this
build's plugins. The wrapper also checks that what Claude Code will read, `/etc/claude-code`, is
**the same file** (device and inode) as the build's own, so a stale unit without the mount is
refused even when the server has a valid file of its own. Any error is a refusal, never a skip. The
same-file check proves where the file is, not that its hook runs (review A4): that proof is a real
session before each release, where the guard refuses a forbidden action.

**Not guarded any more: Claude Code outside a session.** The owner's own Claude Code, or one started
by hand as the build user, no longer runs under factoryctl's guard. Do not run Claude Code as a
build or driver user outside a session.

**No organisation policy (decision 5, review A1; decision 19).** By Claude Code's docs (read
2026-12-02), a Team or Enterprise organisation's server-managed settings outrank this file. By
default, most of the file is then ignored, and hooks are not a listed exception: such a policy could
switch the guard off. It reaches a session through a `CLAUDE_CODE_OAUTH_TOKEN` authorised for the
organisation, so a later token could bring one. The sessions' Claude account must have none (the
owner's is a Max plan). So the build user's `doctor`, inside the build's unit with its own fresh
home, has a row `organisation policy`, checked before every run (`run`'s doctor request) and after
every session (the login check): `claude doctor` runs once with the sessions' token, and the row
passes only when the fetch it starts has written `~/.claude/remote-settings.json` as exactly `{}`
and `~/.claude/remote-settings.json.synced-at` as a time from that run, neither file there before
(**Decided**, the owner, 2026-12-02, option A; the rule in full in
[04](04-commands.md#factoryctl-session)). `claude doctor`'s own lines are not read: in a one-shot
run with a Max account's token its remote-settings line stayed `checking…` even after the fetch had
completed (Claude Code 2.1.330, [notes](../reference/claude-code-notes.md)). The row never waits
or tries again, so it never passes on what it could not see. When `claude doctor` wrote neither file,
the fetch did not happen (no network, or the service did not answer): the row is `unclear`, and the
driver treats it as Task 15 treats an outage (waited out within the cap, three in a row a stop).
Anything written but not exactly `{}` and a fresh time fails, and the run stops for the owner.
What Claude Code 2.1.330's `claude doctor` writes after a fetch that fails was checked before the
release (Task 13, 2026-12-03): neither file on no network, a 401, a 500, an unparseable answer or a
fetch that never answers; `{}` and a fresh time only on a 404 from the settings endpoint (no
organisation settings). So a failed fetch never passes the row
([notes](../reference/claude-code-notes.md#the-pre-release-checks-on-21330-2026-12-03-020-task-13)).

**Claude Code must load the organisation's settings, or not start (Decided, the owner, 2026-12-03,
Task 13, option A).** Checked before the release on 2.1.330, offline against a stand-in: Claude Code
applies a stored copy of the organisation's settings, `remote-settings.json` in `~/.claude` or
`$CLAUDE_CONFIG_DIR`, **written by anyone who can write there, until a fetch succeeds**. While the
fetch fails or stalls, a `disableAllHooks` in it turned the managed hooks off, its `hooks` ran and
its `model` was used; a fetch that succeeds (a 404 included) overwrites it before the first tool
call. The top-level session is not exposed (its home is fresh, and the root step refuses any other
JSON file in the template's `~/.claude/`), but a **nested `claude`** started from a session's Bash
is: it can be given another `HOME` or `CLAUDE_CONFIG_DIR` holding such a file, so binding read-only
files over the default paths would not be enough, and it runs without the guard if its fetch can be
made to fail while its requests for a model still work (a local proxy that stalls the first
connection, for example; not tried against the real service). So the managed settings set
**`forceRemoteSettingsRefresh: true`**: Claude Code then exits 1 before any request when the fetch
fails or stalls, the stored copy never used. `init settings` writes it, and `doctor`'s `managed
settings` row, the root step and the wrapper require it. **The cost:** an outage of that fetch ends
every session at once (exit 1, no result line); the driver reads that ending as an outage, skips
the login check's `doctor` after it, and waits it out within the area's cap, then stops at the cap
(`wait_used_up`) ([03](03-build-model.md), point 4; [04](04-commands.md#why-a-session-ended)). A
revoked Claude token gives the same ending, so it too is waited out up to the cap rather than
stopped as `authentication_failed`. **A session cannot use this to turn its failure into a free
wait:** no session ran to make it (Claude Code exits before any tool), and the fetch's failure at
the next session's start would need something outside the session to make it fail (a persistent
bind, say, which the root step fingerprints); even then the waits are charged to the cap, and each
such session gives back its count only within it (review Minor 4). The build user's `doctor` under
the key was checked against the stand-in the same day: `claude auth status` passes whatever the
fetch answers (it needs no settings), and `claude doctor` writes `{}` and a fresh time on a 404
(the row passes) and nothing on a 500 (exit 1 after about 17 s; the row is unclear, never a
pass) ([notes](../reference/claude-code-notes.md#the-pre-release-checks-on-21330-2026-12-03-020-task-13)).
An older race was found on the way, with or without the key: `claude auth status`, then run first in
the same home, may leave `remote-settings.json` there, which failed the row. Since fix round 2 the
doctor runs `claude doctor` first and `auth status` after it, the row's rules unchanged (12 of 12
passes on the stand-in, with and without the key; [10](10-open-questions.md)). **A session's own `~/.claude/settings.json`** (Task 12's
M5, a session writing it mid-session) **cannot turn managed hooks off**: checked the same day, its
`disableAllHooks`, `allowManagedHooksOnly: false` and `hooks` were all ignored, and only its `model`
was used, which `--setting-sources user` allows anyway. The variables
`CLAUDE_CODE_MANAGED_SETTINGS_PATH`, `CLAUDE_CODE_REMOTE_SETTINGS_PATH` and
`CLAUDE_CODE_MOCK_REMOTE_SETTINGS` were ignored too.
Managed hooks fire under `--setting-sources user`: **tested** (2026-11-22, Claude Code 2.1.330, in a
container with a managed settings file), and they still fired with `disableAllHooks: true` in the
user's own settings.

**Proposed:** managed settings also set `allowManagedHooksOnly: true` (*confirmed* to exist, and
**tested**: with it, a hook in the user's settings did not run, and without it, it did): only
managed hooks and those of plugins the managed settings force-enable (`enabledPlugins`) run; user,
project and other plugins' hooks, and hooks in agent frontmatter, are blocked. The runbook's plugins
(M39: superpowers) are then force-enabled in the managed settings, so their own hooks still run.

**What else the managed settings set (Decided; each build's file, 0.2.0):** `DISABLE_AUTOUPDATER=1` and `DISABLE_UPDATES=1` in their `env` (stop
Claude Code's and plugins' background updates, and block manual `claude update` and `claude install`, *confirmed* 2026-12-02); `syncClaudeAiPlugins: false` (no
plugins synced from claude.ai); `disableClaudeAiConnectors: true` and an `allowedMcpServers` list
(see "The account's claude.ai connectors" below); auto memory off (`autoMemoryEnabled: false`,
*confirmed*; see below); the deny rules above.

Sessions still run with `--setting-sources user`, so project and local settings (`.claude/` in the
repository) are **not read**, and a session that writes a `.claude/settings.json` cannot switch the
hook off. (An M39 review finding.)

**The build user's own configuration is checked too.** `--setting-sources user` reads the build
user's `~/.claude/settings.json`, which the build user (and so a session) can write, and Claude Code
loads the user's instructions and extensions for every session (*confirmed*): `~/.claude.json`,
`~/.claude/CLAUDE.md`, `rules/`, `agents/`, `commands/`, `skills/`, `output-styles/`, `workflows/`,
`plugins/` (the runbook's skills live there), and **auto memory**
(`~/.claude/projects/<project>/memory/`, loaded at the start of every session, and the subagents'
memory, `~/.claude/agent-memory/<agent>/` for a subagent with `memory: user`). A session that wrote
there could leave instructions for every later session. Auto memory is meant to be written by
sessions, so it cannot be fingerprinted; it is switched off instead (the same switch,
`autoMemoryEnabled: false` or `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`, turns off the subagents' memory:
Claude Code's sub-agents docs, checked 2026-11-24). So:
- the guard refuses edits under `~/.claude/` (and `~/.claude.json`), as M39's guard did by accident
  (its pattern matched `/.claude/` anywhere);
- auto memory is off, in managed settings;
- **since plan 3c,** this configuration is a root-owned template copied into each session's fresh
  home: what a session writes there vanishes when it ends, and the template changes only on the
  owner's word, fingerprinted by the root step (layer 6, [the session's
  home](#the-sessions-home-plan-3c)).

**A project's MCP servers.** In `-p` mode Claude Code connects the MCP servers of a project's
`.mcp.json`, even in a folder never trusted (*confirmed*). `--setting-sources user` does keep it out:
**tested** on 2.1.330, a project's `.mcp.json` server did not start with `user` and did start with
`user,project`. `.mcp.json` stays in the fixed protected set anyway, at any depth
([05](05-configuration.md#protected)), so the guard, the gate and the tamper check cover it if a
session's settings sources ever change.

**The account's claude.ai connectors (found 2026-11-21).** A `-p` session also connects the MCP
connectors of the claude.ai account it is logged in with (seen in the test sessions: `source:
claudeai`), and the user's own MCP servers from `~/.claude.json`. The guard covers their tools like
any other (layer 4: unknown tools refused), and the build user's account should have none that
write. **Proposed:** the managed settings turn them off with `disableClaudeAiConnectors: true`
(*confirmed*, Claude Code 2.1.273 or later; a `true` from any source wins), and allow only the MCP
servers the runbook needs: `allowManagedMcpServersOnly: true` with an `allowedMcpServers` list
(M39: the GitHub MCP server, for reading), so a server a session adds to `~/.claude.json` does not
load. The fingerprint (layer 6) still covers the template's `.claude.json`, and a session's own
changes to its copy vanish with it.

Which build a session belongs to: until 0.1.0 the hook in managed settings was one for the whole
server, so it could not carry `--build <build>`, and the guard applied the rules of **every**
installed config. From 0.2.0 (decision 20, review R2-6; Task 8) the guard read `FACTORYCTL_BUILD`,
which the session unit sets, and refused every call unless exactly one config was installed: one
build per server. **Decided (the owner, 2026-12-22, 0.4.0, choices 1 and 2):** the managed settings
are one file per build, mounted read-only in that build's sessions only (0.2.0, Task 7), so the
build comes from them: **the managed hook's command names it,** `/usr/bin/factoryctl guard
<build>` (written by `init settings <build>`, checked by the root step, `run` and `doctor`, which
refuse a hook naming no build, another build, or a second guard hook). The guard takes exactly that
one argument, a valid build name, and refuses (exit 2) before it reads the event when there is none,
more than one, or a bad one. `FACTORYCTL_BUILD`, when set, must equal it (a session controls its own
environment, so a valid name that differs is refused, and one that is not a valid name is refused
without being repeated); unset is fine. **The guard reads only its own build's config,**
`/etc/factoryctl/builds/<build>.toml` (`load_own`): it never lists the folder nor opens another
build's file, so another build's config, bad, new or a FIFO, never changes or blocks a running
session's guard (`other_builds_config_is_not_read`), and the read stays inside its 5-second deadline.
A session that writes another build's name into its own `settings.json`, or a nested `claude` run
under `env -u FACTORYCTL_BUILD`, does not change the guard's build: managed settings outrank the
rest, and with `allowManagedHooksOnly` no user hook runs at all (Claude Code 2.1.330 as tested,
[`reference/claude-code-notes.md`](../reference/claude-code-notes.md)). On the server (fctest area
21, 2026-12-27, 2.1.330) the session's `Write` of a `settings.json` naming another build was
refused (the file is in the build user's Claude Code configuration), and a nested `claude` started
from its Bash under `env -u FACTORYCTL_BUILD` ended at once with `Not logged in`: the session's
Claude token does not reach its Bash commands (the session's `gh` token does), so no nested session
runs at all, and the guard's build under one was not exercised. A nested `claude` whose prompt
names a refused command is refused by the session's own guard before it starts. The running build's config moved out, swapped or made
invalid under a running session refuses its every call, so a config changes only when no build runs
([05](05-configuration.md)). An untested `[sessions] claude_version` makes the config fail to load,
so the guard refuses every call: it fails closed.

**Builds kept apart (Decided, the owner, 2026-12-22, 0.4.0, choice 8, #85).** Several configs may
be installed. `run`, the root step, `doctor` and `init accounts` read every config and refuse, in
one wording naming both configs, two builds that share an account, a group between one's build user
and the other's driver user (`factoryctl-drivers` included), a folder or a repository; and one
build's driver user that is another's build user (E3), by name or by user id. Within a build the
build user is never in `factoryctl-drivers` nor shares a group with the driver user, which `run` and
the root step refuse at every session (R2-8). Another config that cannot be read refuses as well, so
an account clash is never missed: a session of build A stops before it starts, never in the middle
(`builds_clash`, [04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area)).

**One build runs at a time (Decided, the owner, 2026-12-22, 0.4.0, choice 3, #80).** The package's
`tmpfiles.d` makes `/run/factoryctl-drivers` `1770 root:factoryctl-drivers` (sticky, so no driver
user can unlink another's file) and `server.lock` in it `0660 root:factoryctl-drivers`, without the
creation-only `:`, so boot and every `systemd-tmpfiles --create` repair them. `run` takes the lock
after its build's own, opening it without creating it and without following a link, and checks the
folder by its path (a real folder, root's, sticky, nothing for others) and the file on the open
descriptor (a plain file, root's, nothing for others). The build
name it writes in the file is for display only. **The root step decides by the holder's user id:**
for a `session` request, or one it cannot see, it reads `/proc/locks` for the file's device and
inode and allows the session only while the build's own driver user's process holds the one
exclusive `FLOCK` on it; another user holding it, nobody holding it, a holder it cannot tell (a line
it cannot read that could be the file's, two holders, a pid it cannot read) or a lock not as the
package makes it all refuse (`builds_clash`). An `update` or `doctor` request passes. The `+` step
is not in the unit's private PID namespace, so it sees the holder's real process (seen in the
container, systemd 259.9; *to verify* on the server). **Driver users of different builds are not
trusted with each other:** each shares only the session sockets' group, in which each build's root
step serves its own driver user alone, and the lock's folder. A driver user that holds the lock, or
waits on it, can keep every other build from running: a denial of service, never a way into
another build's sessions, state or tokens.

### 6. The tamper check (before every session)

Two parts, neither run by the build user (layer 1 says why). These must be unchanged, or `run` stops
(exit 3). Since plan 3c, nothing else of the build user's home outlives a session
([the session's home](#the-sessions-home-plan-3c)).

**The repository's protected paths: the driver, against GitHub.** The driver reads the build user's
checkout and the area's worktree (through an ACL, [07](07-build-server.md#accounts); git writes these
files group-readable) and compares them with GitHub's copy:

- **the checkout's protected paths** equal the base branch's on GitHub exactly. The driver reads
  the branch's file list from the API (`git/trees/<sha>?recursive=1`, with the blob hash and mode of
  each file), walks the checkout's files under the protected paths on disk (everything, so
  untracked and **ignored** files count too), hashes each one as git would, and compares. A file
  that differs, is missing, or is not in GitHub's list fails the check. This catches a session that
  edited its instructions or CI in the main checkout, which the next session would otherwise read.
  (Ignored files and nested instruction files were M39 review findings.) It does not trust the
  checkout's `.git`: no `origin/main` there, no git config, no git command.
- **"Only behind" is not tampering (0.3.0, #72, #93).** A checkout that differs from the base
  branch's newest commit is **behind**, not changed, when all three hold: the commit its `.git`
  names as `HEAD` (read as a hint, never trusted) is on the base branch's **first-parent line** on
  GitHub (the branch's newest commit, its first parent, that one's first parent, and so on: the
  commits the branch itself once pointed at, at most 1,000 read; past that the check cannot tell, and
  stops, saying so); that commit is not the newest; and **the whole comparison passes against that
  commit's tree on GitHub**, the protected files and every symbolic link. Every commit id and hash
  is GitHub's, so a session that changed a protected file, planted a link or committed locally never
  gets "behind". Being in the branch's history is not enough: a session can change a protected file
  in one commit of its area branch and put it back in the next, the gate sees the pull request's net
  files only, and once merged that commit is in the base branch's history for good; the first-parent
  line holds only the commits the branch pointed at. A checkout that is behind passes at `run`'s
  start (`doctor` shows a `!`), and **never gets a session**: the update before it fast-forwards it
  ([04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area)). **What is left,
  accepted, since its cost is small** (no session starts on a checkout that is behind, so the next
  update undoes such a change, though without reporting it): integration commits brought into the
  base branch by a rebase are each on the line, a session's among them; and so are an area's single
  commits when the areas were merged with `[gate] merge_method = "rebase"` and the base branch was
  then fast-forwarded to the integration branch. **One case fails closed instead:** a merge on the
  base branch whose first parent is the owner's own commit (a plain `git pull` on the base branch,
  then a push), or a fast-forward of the base branch to an integration branch that had the base
  branch merged in, leaves the base branch's former newest commit as a second parent, off the line;
  a checkout still at it is only behind, but stops (`tamper`), and the advice says to bring it up
  to date and put right what kept it from moving. Both happen only when the owner pushes to the base
  branch past its ruleset.
- **the area's worktree** (**B10; built in 0.3.0, #92**), `<worktrees>/<area branch>`, its protected
  files read as the checkout's are. A nested `CLAUDE.md` written there would be read by the next
  session working in that worktree before the gate ever saw it. Its protected files must be, as a
  whole, those of one of two commits, both read from GitHub: the integration branch's newest, or the
  commit where the area's branch (as pushed) left it, their merge base, when that commit is on the
  integration branch's first-parent line (the worktree is **behind**: the owner merged into the
  integration branch during the area, [03](03-build-model.md#if-an-area-is-in-progress)). A
  session does start on a worktree that is behind, so the commits that count must be the owner's;
  the session's log says once per run that the worktree is behind, and the session reads the older
  protected files. With `[gate] merge_method = "rebase"` an area's single commits are on that line,
  so there only the newest commit counts; so it does when the area's branch is not on GitHub. Any
  other difference stops (`tamper`), naming what differs; GitHub failing once there are differences
  is tried again, then waited out or `github_error`. No worktree is nothing to check (the session's
  log says so when the area had a session before); the worktrees folder and each folder below it on
  the way must be a real folder, never a link. The unprotected files are the area's work and are not
  looked at. **What the walk passes over** (decided with the owner, #92), since sessions' tools
  leave these and none is read as instructions by its name:
  - **folders of installed packages**, `node_modules` and `site-packages`, at any depth, on both
    sides, unless the folder's own path is protected (`.claude/skills/node_modules`) or a protected
    pattern lies under it (`vendor/node_modules/x/CONFIG`, or `**/node_modules/x/CONFIG`): then it is
    walked whole. An instruction file planted in a passed-over folder is not caught (accepted). A path
    matching an owner's `**/a/node_modules/b` that lies inside another, outer packages folder
    (`node_modules/p/a/node_modules/b`) is not compared either, since the outer folder is passed over;
  - a fifo, socket or device at an unprotected path (at a protected path it stops; a name that is not
    UTF-8 stops anywhere, since a folder of that name could hold a protected file).

  **Links in the worktree.** At a protected path a link must be the commit's own. An unprotected link
  is judged by where it leads, followed one part and one link at a time: it stops when it leads to a
  folder outside the worktree (other than under `/usr` or `/opt`), into a `.git`, into a passed-over
  packages folder (file or folder), to a target the driver cannot read, or by a way through `/proc`,
  `/dev` or `/run`, which are not the same for a session as for the driver; one that leads to a
  protected path, or to a folder holding one, is compared where it lies. A link to nothing (only
  `ENOENT` and `ENOTDIR` count) is judged by where its text leads inside the worktree, and passes when
  that leads out of it: a session's home and `/tmp` are new each time. A link refused for where it
  leads still passes when the commit compared holds the same link, mode and target, and either it
  leads to a path compared where it lies (`GEMINI.md -> CLAUDE.md`) or the **base branch's** newest
  commit holds it too: the integration branch alone is no proof that a link is the owner's, since it
  also holds what areas merged, and the gate judges a link only by its text (since 0.3.0, #101, [above](#3-the-gate-factoryctl)). A worktree that is behind stops
  when it still holds such a link after the owner changed or removed it on the base branch. **What the
  owner accepts by committing such a link to the base branch** (a link out of the worktree, or into a
  packages folder): what is there now is never compared, and a folder link above a protected path
  makes that pattern protect nothing below it.

  **How far behind.** The session that creates an area's branch chooses the commit it starts from:
  a branch made from an older commit on the integration branch's first-parent line and pushed as
  usual (no force push, no deletion, nothing the guard refuses) would put every later session of the
  area on that commit's protected files, the owner's older instructions. So before an area's first
  session, with none counted, the driver records the integration branch's newest commit in the
  area's state (`sessions.toml`, `integration_at_start`), saved before the session is counted, and
  from then on a worktree is behind only when its merge base is that commit or comes after it on the
  first-parent line. The commit is read **before** the update request (since 0.3.0's plan 3, plan 2's
  carried C1), so an owner's merge into the integration branch while the update runs never makes the
  record newer than where the session starts, and with nothing recorded and none counted it bounds
  that check too, so a `sessions.toml` the admin deleted never lets a check run without a bound (an
  area whose worktree is then behind that commit stops once, as below). An older merge base stops
  (`tamper`), naming both commits and saying to rebase the area's branch onto the integration
  branch, or to delete it and its worktree. A record that is gone or is not a commit id stops the
  run (`config`) before the worktree is looked at, never "behind".
  An area that had sessions before the record was kept (an upgrade during an area) is recorded at its
  next session, whose worktree is not bounded, with a line in that session's log. **What it costs:**
  an area whose branch the owner deliberately based on an older commit stops once, and the owner
  rebases or deletes it; such an older area whose worktree is behind at that next session stops at
  the one after it, for the same reason. Within the bound a session still reads the owner's own
  older protected files, those of the commit where its branch left the integration branch, with the
  line in its log: what the owner brought into the integration branch since the area began. **What
  is left:** an area brought into the integration branch by hand with a rebase or a fast-forward, or
  while `merge_method` was `rebase`, put its single commits on the line too. A session that merged
  the integration branch into its worktree and did not push the merge stops the run once the owner
  changes a protected file on the integration branch again (the merge base on GitHub is then older
  than the worktree): it fails closed.

What a merge of the base branch into the integration branch during a build does to these checks, when
it is safe, and what the driver reports (or stops for) when a protected file changed on the base
branch:
[03, Bringing the base branch into the integration branch](03-build-model.md#bringing-the-base-branch-into-the-integration-branch)
(**Decided (owner, 2026-12-16, 0.2.2)**, #67; 0.3.0, #84).

Limits, all failing closed: GitHub's tree response holds at most 100,000 entries or 7 MB and says
when it is `truncated` (*confirmed*); a truncated tree, a file or folder the driver cannot read, a
fifo, socket or device, or a name that is not UTF-8 fails the check. A file is executable, as git
decides it, when its owner's execute bit is set. `.gitattributes` filters (end-of-line conversion,
LFS, `ident`, smudge) are not applied: a protected file git rewrites on checkout fails the check.
Files are hashed as SHA-1 git objects; `run` reads the repository's hash algorithm from the API
(`GET /repos/{owner}/{repo}/hash-algorithm`, *confirmed*) and refuses anything but `sha1`.

- **Symbolic links:** every link in the checkout, protected or not, must be in GitHub's tree as the
  same link (mode `120000`, same target). A link that is not fails the check, unless it is at an
  unprotected path and leads to a regular file inside the checkout that is not protected and not
  in a `.git` (`node_modules/.bin`), or under `/usr` or `/opt` (a venv's `python ->
  /usr/bin/python3`); a link to a folder, a missing target, anything but a regular file, a
  protected file or any other file outside the checkout fails. A link to a folder would show a
  session files the walk never sees, so it fails unless the build's `[tamper] folder_links` is
  `"inside-checkout"` and its target is inside the checkout (not in a `.git`), its own path is not
  protected and no root-anchored pattern lies under it (the walk already reads the target; the run
  log lists each link accepted; **Decided**, question 24); a link to a file outside would hand it the build user's own
  settings or another build's files. `inside-checkout` also refuses a folder link whose target is
  the checkout's root, a protected folder or inside one, a folder holding a root-anchored protected
  pattern (file or folder), or a folder whose last path segments are the leading segments of a
  multi-segment `**/` pattern; and a link whose own path ends with such leading segments. An
  accepted link is not walked through; its target is compared where it lies. A link GitHub has outside the protected paths may be missing
  from the checkout.
- **Submodules and nested repositories** are walked like any folder, their `.git` skipped: a
  protected file inside one (its own `CLAUDE.md` or `.claude/`) is not in GitHub's tree and fails
  the check, on purpose. A submodule at a protected path is compared by presence only, not by its
  commit. A repository whose submodules hold such files cannot be built: `[tamper] submodules` is
  `"refuse"`, its only value for now.
- **Worktrees lie outside the checkout:** one inside it would be walked as part of the checkout, and
  its protected files would fail the check.
- **When it runs (0.3.0, #72):** before every session, in this order: no process of the build user
  (layer 1); **the update**, the session service's `update <build> <area>` request (the area since
  0.4.0); no process of the build
  user again (an update with no answer may have left one); the check of the checkout; and, when the
  checkout is current, the check of the area's worktree. The walk resolves each folder by path, so
  it relies on no process of the build user running while it reads. The approved plan is read right
  after it, while no process of the build user can have changed the file it compared. A retried read
  of the base branch's protected changes, before an area's first session, can add up to 2 minutes
  between the process check and the session. At `run`'s start the check of the checkout runs alone,
  with no update.
- **What an update may run.** The update runs as the build user, in the session's fresh home with
  its credentials (the deploy key; git gets no token) and the system-only `PATH`: `git worktree
  prune`, `git fetch --prune origin`, `git branch --show-current`, `git status --porcelain`, `git
  rev-parse` of `HEAD`, and `git merge --ff-only refs/remotes/origin/<base>`, each from an argv with a
  time limit; then, since 0.4.0 (#121), only after a fetch that worked, the area's worktree made or
  refreshed: `git show-ref --verify --quiet` of the area branch's full refs, `git worktree add` (with
  `--no-track -b <area branch>` from `refs/remotes/origin/<area branch>` or
  `refs/remotes/origin/<integration>`, or on the local branch), and in a worktree already there `git
  branch --show-current`, `git status --porcelain`, `git rev-list --count`, `git rev-parse` and `git
  merge --ff-only refs/remotes/origin/<integration>`, all of it within 180 s. Before any git runs on
  a worktree already there, its shape is checked without following a link or resolving a path:
  the folder a real folder, its `.git` a regular file holding exactly `gitdir:
  <checkout>/.git/worktrees/<area branch>` (the fingerprint's rule), the admin folder a real folder
  whose `commondir` is `../..` and whose `gitdir` names the worktree's `.git`; anything else is
  `worktree-failed`. git then runs on it with `--git-dir=<admin folder>`, `--work-tree=<worktree>`,
  `-c core.fsmonitor=false` and `-c core.hooksPath=/dev/null`, so the session-writable `.git` file
  is never read and no hook or monitor runs; a new worktree is checked the same way after `git
  worktree add` (git names the admin folder `<branch>1` on a clash, which fails closed). `git worktree add` runs
  the checkout's `post-checkout` hook, as the update's merge runs hooks today, and the root step
  fingerprints the hooks before the update: no new exposure. The new worktree is of the standard
  shape ([below](#the-template-and-its-checks)), so the next root step does not count it as a change;
  an `[areas] branch` holding `/` is refused when the config is read, since git names a worktree's
  administrative folder after the last part of its path. systemd runs the root step before it, as before every session, so the checkout's git
  configuration and hooks, and those of every worktree and repository in the persistent folders, are
  compared with the baseline before any git command runs: a hook or a program git runs from its
  configuration is one the owner accepted. Which hooks these commands run (`reference-transaction`,
  `post-merge`) is git's to say, *to verify* on git 2.47.3. Nothing the update answers is trusted:
  it decides only what the driver logs and whether it tries again, and the tamper check decides. The
  driver gives the whole request 10 minutes (its git limits add up to 330 s, 510 s with the worktree
  since 0.4.0, and the root step comes first); an update with no answer whose root step outlasted those 10 minutes would not be seen by
  the second process check, but systemd's start timeout ends a unit's `ExecStartPre=` first (the
  default `DefaultTimeoutStartSec=`, 90 s unless the server changes it; the session unit sets none).
  The 600 s against the 510 s of git limits leaves 90 s for the root step: to watch in the server
  test.
- **Where the session starts (0.4.0, #121; the owner's choices, 2026-12-24).** In the area's
  worktree, which the update made or refreshed, after a fetch that worked (`updated`, `update
  current` or `not-moved`), never after `fetch-failed`. An update that could not make or refresh it
  (`worktree-failed`) stops the run for the owner (`worktree`) before the session is counted, and
  so does no worktree at the tamper check after a fetch that worked; after a failed fetch or no
  answer, with no worktree, the driver tries again as for a failed update, then waits it out as an
  outage. The session service starts `claude` only in a real folder (not a link) holding a `.git`
  file, and never falls back to the checkout. The prompt names the worktree and the runbook's path
  in the checkout (`<checkout>/<runbook>`), so the runbook read is always the checkout's, which the
  tamper check compared with the base branch. Checked on the server, on Claude Code 2.1.330 with
  the worktree as the working folder: the `LSP` tool finds the project and the guard's hook runs as
  before (fctest area 20, 2026-12-25), and the worktree needs no trust entry in the template's
  `.claude.json` (fctest area 21, 2026-12-27: the template trusted only the checkout). Still *to
  verify*: that the worktree's `CLAUDE.md` is read (the test repository has none).

**The build user's configuration: a root step in the session service.** The files that change what
a session does, listed in layer 5, were written in 3b by Claude Code itself with modes that shut the
driver out: `~/.claude.json` is `0600` and `~/.claude/plugins/` is `700` (seen on the owner's
laptop), and such modes cancel an ACL entry (*confirmed*, tested). **Decided (2026-11-21, question
22):** the session service runs one step as root before each session (`ExecStartPre=+`,
*confirmed*, and run as `factoryctl session --fingerprint` in an Ubuntu 26.04 container on
2026-11-24, [07](07-build-server.md#the-session-service)). **Since plan 3c** (Decided, 2026-11-24)
it never reads the build user's real home. It:

- fingerprints, as root, the whole template the session's home is filled from, and the `.git` of the
  checkout, its worktrees and every git repository in the persistent folders (below);
- refuses a `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md` or `.claude/` in any folder above the
  checkout, and in the worktrees folder itself and any folder above it, up to `/`, **as the session
  sees them** (below): Claude Code reads instruction files from every folder above its working
  folder (*to verify*; `AGENTS.md` and `.claude/AGENTS.md` from v2.1.277, per its memory docs,
  checked 2026-11-24), and neither the driver's walk nor the baseline covers them;
- checks that every `read_only_binds` source, and every folder above it up to `/`, is root's, not
  writable by group or others, and not a link; and the same of the template's path
  (`/etc/factoryctl/templates/<build>`, or with no template yet the nearest folder of it that
  exists) (**Decided**, plan 3c build, 2026-11-24);
- compares the fingerprint with the build's baseline, kept root-owned in
  `/var/lib/factoryctl/<build>/baseline.json` (where neither user can write);
- installs a staged template the owner accepted ([installing a staged
  template](#installing-a-staged-template));
- refuses to start the session when they differ, and reports the changed paths to the driver,
  which stops the build (exit 3) and names them;
- makes no network call, and runs nothing it reads.

**The root step's view (Decided, plan 3c build, 2026-11-24).** systemd 259 applies
`TemporaryFileSystem=`, `BindPaths=` and `BindReadOnlyPaths=` to a `+` command, although its manual
says file-system namespacing is not applied to one; it does not apply `PrivateTmp=`,
`ProtectSystem=` or `ProtectHome=` to it (observed in an Ubuntu 26.04.1 container, systemd
259.9, [`reference/systemd-notes.md`](../reference/systemd-notes.md)). This corrects the earlier
"confirmed" claim that a `+` step runs without the unit's file-system namespacing. So the root step
sees the session's mount view: the home is the empty tmpfs, and the bound folders are the host's
own (the same device and inode). It needs nothing else: the template is in `/etc`, outside the
home, the persistent folders are the real ones, and the folders above the home are the host's. It
can still write `/var/lib/factoryctl` and `/etc/factoryctl/templates`. **The risk:** a later
systemd that applied `ProtectSystem=` to `+` commands would break the install and the baseline's
write; the container test (`tests/container/run.sh`) would show it, and the step fails closed.

**Instruction files as the session sees them (Decided, plan 3c build).** Above the build user's
home the real folders count. At the home and below it, a level inside a bind is the real folder,
and any other level is the template's folder at the same path (the template's top and its
`Projects/`, when the checkout is `~/Projects/X`); `.claude` at the template's top is the
configuration, not an instruction file. The template must hold nothing at a bind's or read-only
bind's mount point, or below it: the bind would hide it, and it is refused naming the path.

#### The session's home (plan 3c)

**Decided (plan 3c design, 2026-11-24; approach 1 of the design round).** Each session gets a fresh
home, so nothing it writes there outlives it except the folders the config names as persistent.
This closes the persistence gap (below).

- **The unit** mounts an empty private home (`TemporaryFileSystem=` on the build user's home, owned
  by the build user, `0700`), binds each `[home] binds` folder in writable (`BindPaths=`) and each
  `read_only_binds` source read-only (`BindReadOnlyPaths=`), and loads the credentials from
  `/etc/factoryctl/credentials/<build>/` (`LoadCredential=`, one line per file); `PATH` is
  `/usr/local/bin:/usr/bin` ([07](07-build-server.md#the-session-service)).
- **The wrapper** copies the template into the home, places the credentials, then runs `claude`, or
  for an `update` request the checkout's update (0.3.0; until then housekeeping, before `claude`)
  ([the wrapper](#the-wrapper-plan-3c)).
- **What persists:** the `binds` folders, which hold the checkout, the worktrees folder and every
  content repository (the config refuses one outside them, [05](05-configuration.md#home)). Every
  git repository in them has its `.git` fingerprinted
  ([below](#the-repositories-in-the-persistent-folders)). Their other content is the work, and
  persists by design. Each bind and read-only target is a folder directly in the home, not starting
  with `.`: systemd makes the folders on the way to a mount point `root:root 0755`, where the
  session could write nothing (**Decided**, plan 3c build, from the container test), and
  configuration lives in dot folders.
- **Toolchains and caches** (.NET and its workloads, the Playwright browser, a pre-filled package
  cache) are root-owned and read-only to sessions, outside the home (for example under `/opt` or
  `/var/cache/factoryctl/<build>/`): Playwright's browsers through `[home]
  playwright_browsers_path`, which the session's unit sets as `PLAYWRIGHT_BROWSERS_PATH` (**Decided** (the owner, 2026-12-02);
  never the template's `env`, [below](#the-template-and-its-checks)); the root step at every
  session and `doctor` refuse it unless the folder, the folders above it and everything in it are
  root's and not writable by group or others, and every link in it stays inside it by its text,
  read without the file system (an absolute text starts with the folder and holds no `.` or `..`;
  a relative one holds `..` only as its leading parts, which never climb above the folder from
  the link's own folder, and then only descends: a `..` after another part, such as `a/../b`, is
  refused even when it resolves inside, because a link before it, such as `h -> .`, would make the
  kernel climb from where that link leads), so no hop lies on a path a session could change, and then resolves inside it (a link otherwise, dangling or in a loop is refused,
  naming the link and its text), so no session plants a
  browser binary a later one runs ([05](05-configuration.md#home)). Others through the template's settings (NuGet's fallback
  folder, whose setting's name is *to verify*). A
  session's own downloads go to a fresh writable cache in its home and vanish with it: a persistent
  writable cache would let a session plant a package the next session's build runs. Tools a session
  installs for itself (`pip --user`, `dotnet tool`, `npm -g`, `cargo install`) vanish too.
- **The build user's real home** stays, for interactive logins and setup; no session sees it.

#### The template and its checks

**Decided (plan 3c design and build, 2026-11-24).** The template is
`/etc/factoryctl/templates/<build>/`: a home folder's contents (`.claude/`, `.claude.json`,
`.gitconfig`, `.config/git/`, `.ssh/config` and `known_hosts`, the package managers' and gh's and
gpg's non-secret configuration). It holds no secret, so it is readable by all and its differences
are shown in full; it changes only through `stage config` and `accept config`
([04](04-commands.md#factoryctl-stage-config-build)), or an admin's direct edit, which the next
session refuses until accepted.

**What is fingerprinted.**

| Where | Items |
|---|---|
| the template | everything in it, its own folder included (keys shown as `~/…`) |
| each git dir (the checkout's `.git`, each worktree's, through its `.git` file's `gitdir:` line, and each repository's in the persistent folders, as the checkout's) | `config`, `config.worktree`, `hooks/`, `commondir`, `gitdir` |
| the checkout's `.git/worktrees/<n>/`, each | `config`, `config.worktree`, `commondir`, `gitdir` (git uses the common `hooks/`) |

The worktrees are the folders in the build's worktrees folder that hold a `.git`, listed without
following a link: the folder or an entry in it being a link is a refusal. An item that does not
exist is recorded as absent, so adding it later is a change. A new repository in a persistent folder
is a change, like any other addition, and needs an accept.

**How it reads (Decided, plan 3b build; the template's rules plan 3c build).** It runs as root over
files the build user, the driver user, or any session controls:

- **Nothing is followed.** Each entry is opened with `O_NOFOLLOW | O_NONBLOCK` and checked with
  `fstat`. A regular file is recorded with its permission bits, owner, group and SHA-256; a folder
  with its permission bits, owner and group, and everything below it. A FIFO, socket or device is a
  refusal, never a read that can hang. A name that is not UTF-8 is a refusal.
- **The template is root's.** Every entry of it, its own folder included, must be owned by root,
  with nothing writable by group or others; anything else is a refusal (the install always makes it
  so).
- **Links (the link rule):** root never resolves a link. A link is allowed only when its target is
  relative and stays, by its text alone, within its item (the template, or the listed file or
  folder it is in): its `..` are taken from the link's own folder, and a `..` that would reach the
  item's root or above is refused, whatever follows. An allowed link is recorded by its target
  text, and the target is fingerprinted where it lies. Any other link is refused, naming the link
  only: nothing of the target is read or shown. The wrapper copies the template with the same rule.
  A link where git reads a config, **or at any folder on the way to one** (`.config`,
  `.config/git`), is refused: the config check would not have parsed it. The checkout's `.git`
  being a link is refused.
- **No template link reaches a persistent folder** (**Decided**, plan 3c build, 2026-11-24): a link whose target, walked
  by its text from the link's folder, is ever at or below a `home.binds` folder or a
  `home.read_only_binds` target, or ends above one (the home itself, or a folder holding a mount
  point), is refused, naming the link and the folder: in the session it would read a bind's file,
  which no check of the template saw (`.claude/settings.json -> ../Projects/x/settings.json`). The
  root step, `accept config` and the wrapper's copy apply the one rule.
- **No chain of links in the template** (**Decided**, plan 3c build, 2026-11-24): every component of a link's target but the
  last that names an entry of the template must be a real folder, never another link, so the
  kernel walks exactly the path the text names. The root step, `accept config` and the wrapper's
  copy apply it.
- **Bounds:** at most 100,000 entries, folders 64 levels deep, 64 MiB a file (a larger file is
  refused, never hashed in part).
- **Git dirs.** `commondir`, `gitdir` and `config.worktree` are recorded in every git dir: git reads
  another repository's config and hooks through `commondir`. A `commondir` in the main `.git` is
  refused. A worktree's `commondir` must name the main checkout's `.git` itself (walked one
  component at a time without following a link, then compared by device and inode). A worktree's
  `.git` file must hold exactly `gitdir: <checkout>/.git/worktrees/<n>` and a newline, `<n>` being
  the worktree folder's name and `<checkout>` the checkout's path as configured: compared as text,
  never resolved (root, in `/`, and git, in the worktree, resolve `/proc/self/cwd`,
  `/proc/self/root` or `/dev/fd` differently), then opened from `/` one component at a time
  without following a link. A relative line, a `.` or `..`, a trailing `/`, a folder below the
  admin dir, another worktree's admin dir or a git dir inside the worktree is refused.
- **The template's `.claude.json` is fingerprinted as it is**, with no keys left out: a session's
  changes to its copy vanish, so Claude Code's own rewrites never churn the baseline (3b's list of
  skipped keys is gone).
- **The template's Claude Code settings hold only reviewed keys** (**Decided**, decision 21, review
  R3-5; 0.2.0, Task 12). A settings `env` value wins over the session's environment (as the plan
  states it; *to verify* against Claude Code's settings docs), so the template
  could set `CLAUDE_CODE_OAUTH_TOKEN` itself and run sessions under another account while `claude
  auth status` still says `oauth_token`; a deny-list keeps missing new names. So the walk refuses
  `.claude/settings.json` unless it is a JSON object whose every top-level key is on
  `TEMPLATE_ALLOWED_KEYS` (`model`, a string) and whose `env`, if any, names only
  `TEMPLATE_ALLOWED_ENV` (none); and `.claude.json` unless it is a JSON object holding only
  `hasCompletedOnboarding` (a boolean) and `projects`, each entry only `hasTrustDialogAccepted` (a
  boolean; the name *to verify*): the keys Claude Code writes for itself that name no login,
  provider or server, as a template made by `setup`'s steps holds them. Both lists are in
  `src/service/root_step.rs`; adding to one is a factoryctl change, reviewed like any other. A file
  that is not JSON or not an object is refused, and so is a folder or a link at either name, or
  `~/.claude` as a link (Claude Code would read where the check does not look). Any other JSON file
  directly in `~/.claude/` (a file, folder or link) is refused too (fix round 1 of Task 12): Claude
  Code's legacy `~/.claude/.config.json`, which it may read in place of `~/.claude.json` and which
  could start an MCP server, and `~/.claude/settings.local.json` (whether Claude Code reads either
  from the home is *to verify* on 2.1.330); files in its folders, such as the plugins' under
  `~/.claude/plugins/`, are not. A refusal names the file and the keys, never a value, and says to
  edit the staged copy down to the allowed keys; a plugin install adds `enabledPlugins`, which is
  not needed (the build's managed settings enable the plugins) and is not allowed (decision 21:
  additions need review). `~/.config/anthropic`, and anything in it, is refused as a login's folder
  (Claude Code's own `.credentials.json` is refused by name, above). The root step applies it at
  every session, so a template accepted under 0.1.0 whose baseline matches is refused too (R4-9);
  `accept config` and the root step apply it to a staged copy, and `doctor` sees the root step's
  refusal. `PLAYWRIGHT_BROWSERS_PATH` is not in the template: **Decided** (the owner, 2026-12-02), it is set in the
  session's unit from `[home] playwright_browsers_path` ([05](05-configuration.md#home)), and
  `TEMPLATE_ALLOWED_ENV` stays empty.
  `projects.<worktrees>.hasTrustDialogAccepted` may stay in `.claude.json`; the area's worktree,
  where each session starts, needs no trust entry (a `-p` session ran there with none, the 0.4.0
  server test).
- **No placeholder is left in the template** (0.5.0, #144). `stage config`, for a build with no
  template, seeds `.gitconfig` with `<name>`, `<email>` and `<signing key>`, and
  `.claude/settings.json` with the model `<model>`
  ([04](04-commands.md#factoryctl-stage-config-build)). A `.gitconfig` whose value is still one of
  the three, read as git reads it (a quoted one counts, a comment does not), is refused naming each;
  a model left as `<model>` was refused already. `accept config`, the root step and `doctor`'s
  `template` row (which runs the whole fingerprint walk) apply it.
- **Host keys are never trusted on first use** (0.5.0, #143, #144). GitHub's SSH host keys are read
  from `https://api.github.com/meta` over HTTPS (`curl --disable` first, so no `.curlrc` changes
  where they come from, and no token), and only `ssh-ed25519`, `ecdsa-sha2-nistp256` and `ssh-rsa`
  keys in standard base64 are taken; anything else refuses the whole answer. `stage config` writes
  them into the seeded `.ssh/known_hosts`, and `init checkouts` clones with
  `StrictHostKeyChecking=yes` against them.
- **Secret-looking files are refused** (the template must never hold one), naming the file, never
  showing it. The patterns are kept narrow: a line holding `-----BEGIN` and then `PRIVATE
  KEY-----` (a PEM private key of any kind); `-----BEGIN PGP PRIVATE KEY BLOCK-----` anywhere; a
  `hosts.yml` holding `oauth_token:` (gh's login); a file named `.credentials.json` (Claude Code's
  stored login) or `.git-credentials`, or `.config/git/credentials` (git's credential store); and
  **the build's own tokens** (**Decided**, plan 3c build, 2026-11-24): `sk-ant-` (a Claude Code or Anthropic token), `ghp_`,
  `gho_`, `ghs_`, `ghu_` and `github_pat_` (GitHub's), each at the start of a word and followed by at
  least 20 token characters (`[A-Za-z0-9_-]`), anywhere in any file, a JSON `env` included. **A
  link named like one** (`.credentials.json`, `hosts.yml`, the credential stores) is refused too:
  a tool reads it by its name.
- **Git configs** (the template's `.gitconfig` and `.config/git/config`, and each git dir's `config`
  and `config.worktree`) are read with a strict parser of git's syntax, not by running git as root,
  and checked against an **allow list**, below. A refusal's text never carries a URL's userinfo
  (`//user:pass@` is shown as `//…@`), so no token reaches the owner's terminal or the log.
- **An accepted risk** (owner, plan 3c build), **closed in 0.2.0** (Task 12): the template's
  `.claude/settings.json` `env` could set variables that point git at another file
  (`GIT_CONFIG_GLOBAL`, `XDG_CONFIG_HOME`), which the allow list then never parses. No `env` name
  is allowed there now (above).

**The git config allow list (Decided, plan 3b build).** A git config can make git run a program
(`core.fsmonitor`, `core.sshCommand`, `core.pager`, a filter, a credential helper, an alias with
`!`, `core.gitProxy`, `remote.*.uploadpack`, `protocol.*`, …) or read another file
(`include.path`). A refusal list was tried first and kept missing such keys, so the check allows
only what a build's git needs and refuses every other key, naming it ("not a git setting a
factoryctl build may use"):

| Section | Keys |
|---|---|
| `user` | `name`, `email`, `signingkey` |
| `commit`, `tag` | `gpgsign` |
| `gpg` | `format` (only `openpgp`) |
| `url.<x>` | `insteadOf` |
| `core` | `repositoryformatversion`, `filemode`, `bare`, `logallrefupdates`, `ignorecase`, `symlinks`, `precomposeunicode` |
| `remote.<x>` | `url`, `fetch` |
| `branch.<x>` | `remote`, `merge` |
| `init` | `defaultBranch` |
| `pull` | `ff`, `rebase` |
| `push` | `default` |
| `fetch` | `prune` |
| `safe` | `directory` |
| `extensions` | `worktreeConfig`, `objectFormat` |

- **URLs by allowed form,** not by forbidden prefix: `remote.<x>.url`, the `url.<x>` subsection
  (the rewrite's result) and the `insteadOf` value must each start with `https://` or `ssh://`, or
  be `user@host:…` (`[A-Za-z0-9._-]+@[A-Za-z0-9._-]+:`). A rewritten URL starts with the
  subsection, so no rewrite composes another transport (`ext::`, `fd::`, `file://`, a local path).
- **Remotes:** a branch's `remote` must be a plain name (`[A-Za-z0-9._-]+`, not `.` or `..`) naming
  a `remote.<name>` with a `url` in the same file; and every `remote.<name>` must have a `url` in
  that file. git reads a remote it does not know, or one without a `url`, as a path.
- **Values as git reads them:** no escapes but `\"` and `\\` in a value; no control character other
  than a tab on any line (so a CRLF file is refused); blanks trimmed only where git's own parser
  trims them, and a URL with a blank left at either end refused. A line the parser cannot read is a
  refusal.

The list is *to verify* against the build server's real config, the checkout's
([10](10-open-questions.md#still-to-test)): a key it misses is a refusal that names it, never a
silent pass. A real clone over ssh (`git@<alias>:<org>/<repo>.git`) passed it in the container on
2026-11-24.

**A git dir's config is hashed as its keys, a branch's upstream left out** (**Decided** (owner,
2026-12-15, 0.2.1), #48). On the first real build, a session's `git worktree add -b <area branch>
<path> origin/<integration>` (git's `branch.autoSetupMerge`) and `git push -u` wrote `[branch
"<area branch>"] remote = origin` and `merge = refs/heads/<area branch>` into the checkout's
`.git/config`, and the build stopped after every area's first session (`config_changed`): the
fingerprint hashed the file's bytes. So a git dir's `config` and `config.worktree` (the checkout's,
a worktree's, each `.git/worktrees/<n>/`, and a persistent folder's repository's) are hashed as the
list of keys the allow list's parser read, in the order written, every key but
`branch.<name>.remote` and `branch.<name>.merge`:

- **Why those two may change unseen:** git writes them for ordinary branch work; they are on the
  allow list; and they cannot run anything. A branch's `remote` can only name a remote already in
  the file, with its `url` there (a plain name, checked at every session as before), and every
  remote's `url` is hashed. `merge` names a ref: the one `git pull` takes, and, with `push.default
  = upstream` (itself hashed), the target ref of a bare `git push`; a ref the session could push to
  anyway with an explicit refspec, and the base and integration branches are kept by the rulesets
  and the gate, not by this hash. Every other key, its value, and their order (git's last value
  wins) still count, so a rewrite, a remote's `url`, `fetch.prune` or `pull.ff` added or changed is
  a change the owner accepts.
- **Canonical:** blanks, comments, a key's or section's case, how a section header is written and a
  header left with no key no longer count; a key written alone (`gpgsign`, true) and with an empty
  value (`gpgsign =`, false) differ. The hash is SHA-256 over `factoryctl git-dir-config 1\n` and,
  for each key, its section, whether it has a subsection, the subsection, the key, whether it has an
  `=`, and the value, each field as a 64-bit big-endian length and its bytes. The subsection is
  hashed as the bytes git reads, never as text: two subsections that differ only in bytes that are
  not UTF-8 hash differently (and are two remotes to the check that a remote has a `url`).
- **The template's** `.gitconfig` and `.config/git/config` are still hashed as their bytes, as is
  everything in the template: `accept config` shows their lines.
- **The baseline's format is 3; the upgrade from 0.2.0** (**Decided** (owner, 2026-12-15, 0.2.1)). A
  format-2 baseline (0.2.0 or earlier) hashed these configs as bytes, so without an accept request
  it is refused with `the baseline was recorded by factoryctl 0.2.0 or earlier: run factoryctl
  accept config <build>`. With one, it is read as strictly as a current baseline and compared as
  one. A git dir's config that is a file both then and now is moved to format 3 only if its bytes
  are unchanged: the walk that hashes it as its keys also hashes its bytes (the same read, through
  the same safe open; never stored in a baseline), and when that equals the hash the format-2
  baseline recorded, the config is taken as it is now and named `<path> (rehashed for format 3)`. A
  config whose bytes changed since keeps its old hash, so it is named `<path> (changed)` like any
  other change (a change of its mode or owner counts too, and one added or removed is named as
  usual). Every change is named as against a current baseline, and a staged accept is refused for
  any change outside the template, a git dir's config included. So after the upgrade, every build's
  next session waits for `factoryctl accept config <build>`. A format-1 baseline (before plan 3c,
  its template elsewhere) is replaced by an accept request as no baseline is: `first baseline
  (replacing a format-1 baseline)`.

#### The repositories in the persistent folders

**Decided (plan 3c build, 2026-11-24).** A persistent folder outlives every session, so a hook or a
config left in any git repository there would run in a later session. The root step finds them all:

- **A full-depth search** of each bind, the checkout and the worktrees included, reading folder
  listings only (names and kinds, never contents), never following a link (each folder opened with
  `O_NOFOLLOW` from its parent, held open). It has its own limit of **1,000,000 entries** listed
  (apart from the fingerprint's 100,000) and a **depth cap of 256**: going past either is a refusal
  naming the bind or the folder, never a folder passed over. Nested repositories inside the
  checkout or a worktree are found like any other. Measured in the container: 0.31 s with 100,000
  entries of `node_modules`.
- **Every folder holding a `.git` folder** is a repository, and its `.git` is fingerprinted as the
  checkout's. A `.git` that is a file, a link or anything else outside the worktrees folder is
  refused (a worktree's `.git` file lives only there).
- **A folder git could take for a git dir is refused, by names alone:** `HEAD` beside `objects`,
  `refs` or `commondir`, whatever their kinds (git's own test follows links and accepts `commondir`
  in place of `objects` and `refs`). This covers bare repositories, and applies inside every found
  `.git` too, except its top and its `worktrees/<n>` admin folders, which are git dirs by design,
  and its `logs/`, where git keeps `HEAD` and `refs/` (there only `objects` or `commondir` beside
  `HEAD` is refused). A branch or tag named `objects`, `refs` or `commondir` can cause it; still
  refused, failing closed.
- **A worktree admin folder** (`.git/worktrees/<n>`) must hold a regular-file `commondir`: without
  one, git would use it as a git dir of its own, hooks included. So an empty or leftover
  `.git/worktrees/<n>` (an interrupted `git worktree add`) is refused; remove it, or run `git
  worktree prune`.
- **A worktrees-folder child holding a `.git` folder** is a repository under the main checkout's
  rules, not a worktree.
- **A second line of defence:** `safe.bareRepository=explicit` in the system git config
  ([07](07-build-server.md#claude-code)), so git uses a bare repository only when named with
  `--git-dir` or `GIT_DIR`, which the guard refuses. `setup` (plan 4) sets it, and `doctor`
  checks it.

#### Installing a staged template

**Decided (plan 3c build, 2026-11-24).** When the accept request names a staged copy (`staged
<hash>`, [04](04-commands.md#factoryctl-accept-config-build)), the root step:

1. **reads the staged copy once,** opened from `/` one component at a time without following a
   link (the driver user owns the folders on its path), and checks it as the template is
   checked; besides, every entry of it must be the driver user's, and no file may have another
   hard link (its other name could change it), each refused naming the path only
   (**Decided**, plan 3c build, 2026-11-24);
2. **copies it** from that one descriptor into a root-owned temporary folder beside the template
   (`.<build>.new-<random>`), as root's (folders `0755`, files `0644`, or `0755` where executable);
3. **checks the copy there:** its hash, over a view with the modes normalised as the install makes
   them, must be the request's; then the secret-looking files, the git configs, the instruction
   files and the mount points. What the driver user changed after `accept config` is in the copy,
   and only the copy is installed: a copy that differs is removed, and the session refused ("the
   staged copy changed after accept config");
4. **swaps it in atomically** (`renameat2` with `RENAME_EXCHANGE`), syncs, collects the
   configuration again and checks the installed template's hash once more;
5. **records the baseline** (format 3), and names the changes against the earlier baseline, so an
   admin's direct edit of the template that rode along is still named to the owner.

**A staged accept takes the template's change alone** (**Decided**, plan 3c build, 2026-11-24); stricter than the
design's ride-along: the owner reviewed only the staged copy's differences, so any change outside
the template (a git config or hook in the checkout or a persistent folder; a standard new worktree
aside) refuses the session: `changes outside the template were not part of the staged copy:
<list>; accept them first with factoryctl accept config <build> (no staged copy)`. It is checked
at the decision and again after the install (then the baseline is not recorded). A nonce-only
accept takes them as in 3b.

A crash before the record leaves a template that differs from the baseline, which the next session
refuses. **A template whose own check fails** (a link out of it, a secret-looking file) **cannot be
repaired by a staged request**: the root step refuses before it decides anything. An admin must fix
the template, then the owner accepts it with `accept config` (no staged copy). The driver removes
the staged copy after a successful install, **only while it is still the copy accepted** (its
normalised hash the request's `staged` line) (**Decided**, plan 3c build, 2026-11-24); a copy changed since, or one it
cannot read, is kept and noted in the session log.

#### The wrapper (plan 3c)

**Decided (plan 3c build, 2026-11-24).** `factoryctl session`, as the build user, before anything
runs ([04](04-commands.md#factoryctl-session)):

- **checks every tool,** `claude`, `git`, `ssh`, `gh`, `gpg` and `/usr/bin/sh`, by its absolute path
  (`/usr/bin/claude`, from the `claude-code` package; the others `/usr/bin/…`): each, and every folder on its way up to `/`, root-owned
  and not writable by group or others; a tool that is a link must be root's, at most 8 hops, each
  target and its folders checked the same way. `PATH` is `/usr/local/bin:/usr/bin`, so nothing in
  the home is ever run by name. **A tool must be a compiled program:** a file starting with `#!` is
  refused, naming it, since its interpreter would run unchecked (**Decided**, plan 3c build, 2026-11-24). `claude` is
  root-owned outside the home: Anthropic's `claude-code` apt package installs it at `/usr/bin/claude`,
  pinned to a tested version and held (**Decided**, 2026-11-28; tested versions only, 2026-12-01;
  `setup`'s step 7), and `doctor`'s `tools` row shows a `!` while a copy is left at
  `/usr/local/bin/claude`, which `PATH` would find first;
- **checks the home is the unit's tmpfs** (its file system type) and holds only the mount points,
  so a wrongly rendered unit never fills or runs in the real home;
- **fills the home** from the template, by the link rule (no link into or above a persistent
  folder, no chain of links), keeping modes;
- **places the credentials:** each deploy key at `~/.ssh/<host-alias>` (`0600`, `~/.ssh` `0700`);
  the signing key imported into `~/.gnupg` (`0700`) with `gpg --batch --import`, **the key on
  standard input**, never an argument; and the two tokens, `CLAUDE_CODE_OAUTH_TOKEN` and `GH_TOKEN`,
  **given to `claude` only** (and to `doctor`'s login checks), never to the update's git. No
  credential is ever printed: errors name its id, never its content. **Only the known kinds**
  (**Decided**, plan 3c build, 2026-11-24): `claude-token`, `gh-token`, `signing-key` and `ssh-<host alias>`, the alias a plain
  name (`[A-Za-z0-9._-]`, not starting with `.`) and **not a file ssh reads in `~/.ssh` by name**
  (`id_rsa`, `id_ecdsa`, `id_ecdsa_sk`, `id_ed25519`, `id_ed25519_sk`, `id_dsa`, `config`, `known_hosts`, `known_hosts2`, `authorized_keys`, `authorized_keys2`, `rc`,
  `environment`); one rule for the unit and the wrapper.

**A session can read its tokens and keys.** gh runs as a child of `claude`'s Bash tool and inherits
its environment, and the keys are in the session's home. That is no worse than 3b, where the login
file and the keys in the home were readable by the session. The tokens belong to machine accounts
with the narrow permissions [layer 10](#10-the-accounts) requires.

#### The persistence gap (closed, except cron and `at`)

Found by the final review of plan 3b: a session runs as the build user, so in 3b it could write
anywhere in that home and leave behind things that run, or are read, after the root step's check:
a `git` or `claude` earlier on `PATH`, shell startup files (applied by Claude Code's Bash tool),
`~/.ssh/config` (`ProxyCommand`), `~/.gnupg/*.conf` (`pinentry-program`), the build user's crontab
and `at` jobs.

**Closed by plan 3c** ([10](10-open-questions.md), question 28): the home is fresh each session, so
none of these survives (tested in the container on 2026-11-24: a planted `~/.bashrc`,
`~/.local/bin/git`, `ProxyCommand`, gpg config and `settings.json` hook were all gone, and none
ran);
what persists is named in the root-owned config and its repositories fingerprinted; tools run by
root-owned absolute paths. **Except cron and `at`:** the stray-process check does not see a job that
has not started. Denying them to the build user is a `setup` step (plan 4c) and a `doctor` check
(the root half's `cron and at`, built in plan 4a); until they are denied, layer 6 does not protect
against a session that plants one.

#### The other ways out of the unit (re-checked 2026-12-02, 0.2.0 Task 7)

With the guard in each build's sessions only (layer 5), a process a session starts **outside** its
unit runs with no guard at all. Each way docs/06 names was tried again **from inside a session**, in
the container test (row W, `tests/container/`; Ubuntu 26.04.1, systemd 259.9, the real session unit,
a stub `claude`, no network), with the build user **not** in `/etc/cron.deny` or `/etc/at.deny`:

| Way out | What the session got | Why |
|---|---|---|
| cron (`crontab -`) | exit 1, `/var/spool/cron/: mkstemp: Permission denied`; no crontab of the build user left | most likely `NoNewPrivileges=yes`, under which `crontab`'s set-group-id does not apply (*to verify*: the message does not say) |
| `at` (`at now`) | exit 1, `You do not have permission to use at.`; no job queued, nothing ran | as above for `at`'s privileges (the same message as a deny file's: *to verify* on the server, where the build user is also in `/etc/at.deny`) |
| SSH to the server as the build user | exit 255, `builder@localhost: Permission denied (publickey,password).` | the build user has no key the server accepts; on the server, setup's SSH step admits the driver user alone (Task 3) |
| `sudo -n` | exit 1, `sudo: The "no new privileges" flag is set, which prevents sudo from running as root.` | the message names the flag `NoNewPrivileges=yes` sets; the build user also has no sudo rule in the container, so which of the two would refuse alone is *to verify* |
| the session socket | exit 1, `socat[…] E connect(, AF=1 "/run/factoryctl/session-m39.sock", 34): Permission denied` | the socket is `0660 root:factoryctl-drivers`; the build user is not in the group |
| `systemd-run` on the system manager | exit 1, `Failed to start transient service unit: Access denied` (Task 7, before Task 17); since Task 17, `Failed to connect to system scope bus via local transport: Operation not permitted` | before, most likely polkit's default, which does not let an unprivileged user start system units (*to verify*: the message did not say); now the session has no system bus at all (`InaccessiblePaths=-/run/dbus`) |

None started a process outside the unit, and no process of the build user was left after the
session. The container test asserts, for each way, that its program is installed, that it exited with
a code other than 0, 127 (not found) or 124 (timed out), and that its output holds the text quoted
above. Not re-checked here: the user manager, lingering and the system bus, closed by the session
unit's three lines of Task 17 ([below](#no-user-manager-no-system-bus-no-other-process-020-task-17));
covering `/etc/claude-code` with a user namespace, closed by the session unit too (below).

**A session could cover the managed settings' folder with a user namespace.** Where the kernel lets
an ordinary user make one, a session could make a user namespace, mount an empty folder over
`/etc/claude-code` and start a second `claude` there, which would not see the managed settings and so
would run without the guard (the container, plain commands, 2026-11-30). **Decided (the owner,
2026-11-30):** the session unit has `RestrictNamespaces=~user`, always, with no config key to turn it
off. systemd's filter stops new user namespaces for the session and everything it starts; the other
kinds need a privilege the session does not have. In the container test (rows N0 to N3, Ubuntu 26.04,
systemd 259.9): in a copy of the unit without the line the cover worked, in the session and in a
child process; with the line `unshare` failed with `Operation not permitted`, and the folder still
showed the build's own settings; git and a signed commit still worked.

**This closes this one way, not every way.** A session can run any code, so it could still start an
unguarded Claude some other way, such as a changed copy. The users, the tokens, the gate and the
rulesets remain the main protection. Ubuntu's `kernel.apparmor_restrict_unprivileged_userns = 1` stays
as a second layer: `setup` prints its check and `1` is expected, not proof. What the line costs:
programs that need a user namespace do not work in a session
([07](07-build-server.md#user-namespaces-stay-restricted)).

#### No user manager, no system bus, no other process (0.2.0, Task 17)

**What was found (review A2, then the second review's R2-1 and R2-2; tested 2026-12-01).** In a
container with the server's polkit (`polkitd 127-2ubuntu1.1`, `libpam-systemd` and `systemd
259.9-0ubuntu0.1`, `dbus-user-session 1.16.2-2ubuntu4`, the server's defaults: `set-self-linger`
allowed for any user, no local rules), 0.1.0's real session unit and a stub `claude`:

- a session ran `loginctl enable-linger <builder>` (exit 0). The build user's manager, `systemd
  --user`, started in `user@<uid>.service`, outside the unit, without `NoNewPrivileges`, and outlived
  the session; the next session reached it through `/run/user/<uid>/bus` and started `sleep 600`
  with `systemd-run --user`, which outlived it the same way;
- a user manager started by a login (`su <builder>`, through `pam_systemd`) was used the same way: a
  session's `gpg-agent` ran in it;
- with only `/run/user` and the system bus's socket hidden, another build-user process outside the
  unit still opened both through its `/proc/<pid>/root`, and the socket's hiding was lost when
  `dbus.socket` made the socket again during a session.

0.1.0's driver stops before a session while any build-user process runs, but a login made during a
session is not caught; and this page's old sentence, that a session cannot leave a lasting service
behind, was wrong.

**Decided (the owner, 2026-12-01, decisions 4 and 15), chosen by the tests.** The session unit has,
always, with no config key to change them:

    TemporaryFileSystem=/run/user:ro
    InaccessiblePaths=-/run/dbus
    PrivatePIDs=yes

- `/run/user` empty and read-only: no user's runtime folder, so no user bus and no agent's socket;
- the whole `/run/dbus` inaccessible, not only its socket, so a socket made again stays hidden (the
  `-` allows a server with no system bus); with it, `loginctl enable-linger` has no bus to ask;
- a PID namespace of its own: the session sees only its own processes, so no other process's
  `/proc/<pid>/root`, and when its first process ends, the kernel ends every other one in it.

`doctor` (its `user manager` row), `run` (before the loop and before each session, `user_manager`)
and the root step refuse while `/var/lib/systemd/linger/<builder>` exists (`sudo loginctl
disable-linger <builder>`) or `user@<uid>.service` is in any state but `inactive`, `failed` or not
loaded (log out the build user's logins, then `sudo loginctl terminate-user <builder>`), and when
either cannot be read. That check is a point in time; the unit's lines are what cover a login made
during a session. A polkit rule was considered and not added: the lines close the way whatever
polkit allows, and need no step on the server.

**`factoryctl session` is the namespace's process 1** (decision 15; seen in row L9). The kernel
ignores a signal sent to it with no handler, so it handles `SIGTERM`, `SIGINT` and `SIGHUP`: with
`claude` running, as the hang-up does (`SIGTERM` to its process group, the grace, then `SIGKILL`);
before, by ending at once. Orphans are given to it: it reaps them between its waits, peeking with
`waitid(P_ALL, WNOWAIT)` and reaping a pid only when it is not `claude`'s or a running git
capture's, so `claude`'s exit code, which decides what is marked, is never lost, and `claude`'s
leader stays a zombie until its group's last signal.

**Tested on the real unit (container rows L1 to L9, 2026-12-02; the raw lines in
[reference/systemd-notes.md](../reference/systemd-notes.md)).** L7, the control, is a copy of the
unit without the three lines: there lingering and the `/proc` route worked. With the lines: lingering
was refused, with and without the name (L1); with a user manager and a job in it started before
(L2, the root step replaced by a drop-in that only says ready, since it refuses that session) or
during (L3) the session, the session saw no process outside its unit, no `/run/user/<uid>`, and no
`/proc/<pid>/root` route, and nothing it started outlived it; with the bus's socket made again
mid-session it still could not reach it (L4); `doctor`, `run` and the root step failed with the
manager running and with the linger file, and passed once both were gone (L5); `gpg` signing worked,
its agent inside the unit, and `systemctl stop`, `stop abort` and a hang-up ended the session and
left no process (L6, X0 to X3); of systemd's other sockets (L8), logind's `CreateSession` with
pam_systemd's parameters was refused (`Permission denied`), and `io.systemd.Manager.Reload` needed
authentication; and a `SIGTERM` to process 1 alone ended `claude` and the session, an orphan given to
it was reaped (L9).

**What it costs:** nothing in a session can use the system bus or a user manager (`loginctl`,
`systemctl --user`, `busctl`, desktop notifications), or see processes outside it (`ps` shows only
the session's own). git, gh, ssh and gpg do not need them.

#### The root step's decision

**Decided (plan 3b build, 2026-11-23/24; plan 3c build, 2026-11-24).** It checks first that it
runs as root, that `FACTORYCTL_BUILD` is set and the build's config loads, that every other
installed config loads and is apart from it (0.4.0, `builds_clash`, before anything is acted on),
that factoryctl's own
settings (`/etc/factoryctl/factoryctl.toml`, root's, [05](05-configuration.md#the-tools-own-settings))
load (0.3.0, #94: otherwise `tool_config`, before anything is acted on), that whoever connected
is the build's driver user or root (`SO_PEERCRED`; 0.2.0, Task 16, review B4: before anything is
acted on, a pending accept request included), that the build user has a
home, shares no group with the driver user, and neither lingers nor has a user manager (0.2.0, Task
17, [above](#no-user-manager-no-system-bus-no-other-process-020-task-17)), that the builds are
still apart once the accounts are looked up by user id and group, that for a `session` request
the build's own driver user holds the server lock (0.4.0, [above](#5-the-sessions-read-only-trusted-settings);
both `builds_clash`), and that every `read_only_binds` source and the template's path are root's all the way up
(each a refusal naming it); then it decides, in this order, the first that applies:

| # | When | First line |
|---|---|---|
| 1 | `ANTHROPIC_API_KEY` is set in the service's environment | `refused` |
| 2 | anything cannot be read or fails its check: the template, the repositories in the persistent folders, the folders above, the baseline (a format-1 baseline: `the baseline was recorded before plan 3c: run factoryctl stage config <build> and factoryctl accept config <build>`; a format-2 one: `the baseline was recorded by factoryctl 0.2.0 or earlier: run factoryctl accept config <build>`; with an accept request, a sound format-2 baseline is compared, its git dir configs whose bytes are unchanged `rehashed for format 3` (compared as in rows 7 and 8 below; the rule is in [The template and its checks](#the-template-and-its-checks)), and a sound format-1 one is no baseline (row 6), **Decided** (owner, 2026-12-15, 0.2.1)), the accept request, the staged copy it names; or the accept request is not the driver user's (not owned by the driver account of `[accounts]`, writable by group or others, or in a folder that is a link or writable by group or others) | `refused`, naming every problem |
| 3 | the accept request's nonce is the one the baseline records | `refused this accept request was already used (the driver withdraws it when the session ends): run factoryctl accept config <build> again` |
| 4 | instruction files above the checkout, or in or above the worktrees folder, as the session sees them | `refused`, naming them |
| 5 | the request names a staged copy whose hash is not the request's | `refused the staged copy changed after accept config: run factoryctl accept config <build> again` |
| 6 | no baseline: with an accept request, it is recorded | `accepted <nonce> first baseline` (`first baseline (replacing a format-1 baseline)` for a format-1 baseline, its nonce checked as in row 3) |
| 6 | no baseline, no request | ``refused no baseline: run `factoryctl accept config <build>` `` |
| 7 | a change outside the template, with an accept request naming a staged copy (**Decided**, plan 3c build) | `refused changes outside the template were not part of the staged copy: <list>; accept them first with factoryctl accept config <build> (no staged copy)` |
| 7 | a change, with an accept request (a staged copy is installed first, [above](#installing-a-staged-template)) | `accepted <nonce> <the changed paths>` |
| 7 | a change, no request | `refused`, naming the changed paths |
| 8 | no change, with an accept request | `accepted <nonce> no change` |
| 9 | none of these | `ready` |

- **A used request is refused.** The baseline records the nonce of the request it was accepted
  with. A request left behind by a driver that died after the root step accepted it is never
  accepted twice.
- **No `doctor` connection while an accept request is pending** (**Decided**, the owner,
  2026-11-24; `run`'s check 5 too, plan 4a build): it would spend the request unlogged, so
  `doctor` prints a `✗` and does not connect ([04](04-commands.md#factoryctl-doctor-build)).
- **Reasons name the build** by its real name, so the owner can run the command as printed.
- **A new or removed worktree of the standard shape is not a change.** The update before each
  area's first session runs `git worktree add` (until 0.4.0, the session itself did,
  [03](03-build-model.md#one-area-start-to-finish)), so without this every
  area would stop for the owner. A worktree added or removed since the baseline counts as no change
  when its entries are exactly what `git worktree add` writes: the worktree's `.git` file (its
  line, above), its git dir's `commondir` holding `../..` and its `gitdir` pointing back to
  `<worktrees>/<n>/.git`, compared by content, and every other entry (`config`, `config.worktree`,
  `hooks/`) absent. Anything else under it, and any change to a worktree already in the baseline,
  still counts.
- **Instruction files above the checkout:** the folders from `/` down to the checkout's parent and
  down to the worktrees folder itself (a parent of every worktree) are looked at without following
  anything, as the session sees them ([above](#6-the-tamper-check-before-every-session)), and a
  `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md` or `.claude` there of any type counts. Only the
  template's own top `.claude` is skipped (it is the configuration, fingerprinted), but the
  template's `CLAUDE.md` and `CLAUDE.local.md` count. A link in any component of the checkout's or
  the worktrees folder's path, or of a template level on the way, is refused: Claude Code would see
  other parent folders than the path says.
- **The line.** The reason or the paths are escaped before they reach the owner's terminal: a byte
  below `0x20`, `0x7f`, `\` and a byte that is not UTF-8 as `\xNN`; every other character of
  Unicode general category Cc, Cf, Zl or Zp (the C1 controls, bidi marks, overrides and
  isolates, zero-width and tag characters, U+2028, U+2029; as of Unicode 15.1) as `\u{XXXX}`.
  The line is at most 4096 bytes with its `\n`, cut between two characters or escapes and ended
  with `…`. At most 20 paths or problems are named, then `and N more`. Paths in the
  home are shown as `~/…`.
- **The record (0.3.0, #94; Decided, the owner, 2026-12-17).** Each decision, on every request
  (`session`, `update`, `doctor`), is also written to the journal namespace `factoryctl`, the
  official record of what the root step decided: where it and `driver.log` disagree, the journal is
  right. Its sockets are root's alone (`0600`, the package's drop-in), so neither the driver user
  nor a session can add an entry or fill the journal to push others out; it holds no secret and no
  file content. Each entry is read back before it counts as written, and `stop_on_write_failure`
  decides what a missing one does. It is read with `sudo journalctl --namespace=factoryctl`; a
  plain `journalctl` does not show it. How it is sent, read back and limited is in
  [07](07-build-server.md#the-root-steps-record). The namespace's varlink socket
  `io.systemd.journal` is a unit of its own (`systemd-journald-varlink@.socket`, `0666` there), so
  the package has a second drop-in that makes it `0600` too (0.4.0, #130; seen in the container on
  systemd 259.9, also after a restart and `daemon-reload`; *to verify on the server*). The build
  user and the driver user cannot connect to it, so they cannot ask journald to sync or rotate.
  `doctor`'s `journal socket` row fails when others have any permission on it. The socket is made
  when the namespace's journald first starts, so the row passes while it is not there.
- **The baseline's folder and file.** `/var/lib/factoryctl/` must be a root-owned folder, not a
  link, mode `0700` (created so if missing, as the `.deb` creates it, [08](08-distribution.md));
  `/var/lib/factoryctl/<build>/` a root-owned folder, not a link, mode
  `0700` (created so if missing). `baseline.json` is read without following a link, must
  be a regular file owned by root that no one else can read or write, at most a bound derived from
  the 100,000 entries, and hold exactly `{"format": 3, "fingerprint": …, "nonce": "<32 hex>"}`
  (format 2 since plan 3c, 3 since 0.2.1; a format-1 or format-2 baseline with a valid nonce, a
  format-2 one otherwise exactly as strict, is refused with the message in row 2 without an accept
  request, and handled as above with one); anything else is a refusal, with an accept request or
  without. It is written atomically: a new temporary file in the same folder
  (never one that exists, never through a link; named with 16 random bytes from `/dev/urandom`,
  so a file a crashed run left behind never blocks a later one, and is left alone), `0600`,
  written and synced, renamed over the
  baseline, then the folder synced. The `accepted` line is printed only after that; if the write
  fails the line is a refusal, and if only the folder's sync fails it says the baseline may already
  be recorded.

**The baseline changes only on the owner's word (Decided, plan 3b build).** With no baseline, the
root step refuses; `accept config` records the first one, as it accepts a change. After that, a
change (a plugin update, a new skill) is accepted only by `factoryctl accept config
<build>`, which the owner runs as the driver user: the root step prints the changed
paths and records the new baseline. A session cannot run it (the guard refuses `factoryctl run` and `accept`, and
the build user cannot open the session socket). Taking a fresh baseline at every run start, as first
written (question 19), would have accepted a change a session made in the run before; this closes
that. The root step only reads an `accept config` request and echoes its nonce; the driver removes
it once the root step reports `accepted`, and logs and notifies the paths, so one request accepts
one change ([04](04-commands.md#factoryctl-accept-config-build)). `accept config` is refused while
a session runs; a request the root step did not use (for example one given in the moment a session
started) is withdrawn when the session ends, and the withdrawal is notified. Since plan 3c a change
to the template is made through `stage config` and `accept config`, and the template is installed
by the root step, never by the driver user.

### 7. factoryctl itself is out of reach

| M39 | factoryctl |
|---|---|
| the driver and hook lived in the repository, protected paths, checked against `main` | the binary is installed by the admin user from a signed apt repository, root-owned, in `/usr/bin` |
| the driver copied itself before running, so an edit mid-run changed nothing | not needed: a binary is loaded once and is not writable by the build user |
| the build's values were hard-coded in protected files | the config is root-owned in `/etc/factoryctl/builds/` |
| the stop file was the build user's | the stop file is the driver user's ([layer 1](#1-two-users-the-driver-and-the-sessions)) |

#### Editing the config: `add` and its helper

**Decided (owner, 2026-12-17, 0.3.0).** The config is the file that holds the safety settings, so
the commands that edit it are **root's** and a session cannot run them: the build user has no sudo
and is not root, and the guard refuses `factoryctl add` (and `add-helper`) as it refuses `run`, `stop`,
`stage`, `accept` and `grant` ([the guard's table](#4-the-guard-factoryctl-guard-a-claude-code-hook);
`tests/guard_shell.rs`). The guard is the early stop; root is the wall. `add area`, `add plan` and
`add protected` ([04](04-commands.md#factoryctl-add-areaplanprotected-build)) change one entry and
no other byte, show the change, and ask at a terminal before the file is replaced in one step.

**A config changes only while no build runs** ([05](05-configuration.md)), so `add` holds the
build's run lock from before the config is read until the file is written, and refuses a live
session unit of the build. A `run` that read the config before it held the lock loads it again once
it does, and refuses to start when it changed
([04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area)). Root cannot take the
lock itself (it lives in the driver user's runtime folder) and has no GitHub token, so a **helper**,
a child of root running as the driver user, takes the lock and reads GitHub (the plan on the base
branch; the two branches' trees for `add protected`).

**What root takes from the helper, and what it does not.** The helper's one line of JSON is outside
input to root: whatever is wrong with it (a second line, more than 1 MiB, no answer in 60 seconds,
another kind of answer than the one asked for, an unknown field) ends with no answer used and the
helper killed.
- **Root trusts it for** the plan's text and the commit that text was read at, and for the lock while
  the helper lives.
- **Root checks what it can.** The SHA-256 is worked out by root from the text, never taken from the
  helper. The commit must be a 40-digit commit id, the text not empty and no larger than a session
  request takes. The path's rules are the config's, and the whole new text goes through the loader. Files
  and reasons the helper names, which are only shown, have their control characters escaped. Just
  before the file is replaced, root checks that the helper still runs and that the file is still the
  text it edited.
- **What a wrong answer could do:** a plan's text that is not the base branch's would pin another
  hash than the file's, and the owner is shown the path and the hash, not the text. The driver
  compares the checkout's file with the hash before every session (since plan 2), so the
  mismatch stops the run (`plan_mismatch`). A wrong
  answer for `add protected` (the files that differ, or what the pattern names) changes what is shown,
  or refuses the edit because the pattern names a folder; root's own checks of the pattern stand
  whatever it says, and the owner is asked before the file is replaced.
- **Accepted limits, recorded in `src/commands/add_helper.rs`:** a process of the driver user that
  began to trace the helper before the helper made itself undumpable stays attached, and could hide
  the helper's end from root, so root's waits are bounded; and "the helper still runs" does not prove
  that the lock's path still names the file the helper locked, since the lock's folder is the driver
  user's. Root trusts the driver user as the account that holds the token that can merge and runs
  the driver; neither limit gives a session, which runs as the build user, any way in.

### 8. Secrets stay out of the sessions' reach

**Decided (A5).** **Tested** on a throwaway public repository in the organisation (2026-11-21,
[github-notes](../reference/github-notes.md#tested-on-a-throwaway-repository-2026-11-21)):
- a workflow file that exists only on a branch runs on a push to that branch, and on a pull request
  from it, with the repository's secrets: the workflow of the pushed commit is the one that runs;
- **a deploy key cannot add or change a workflow file**: GitHub refuses the push ("refusing to allow
  an OAuth App to create or update workflow … without `workflow` scope"), while the same key pushes
  any other change. The session token has no Workflows permission, so it cannot through the API
  either. So a session cannot write a workflow of its own;
- but a deploy key **can** push a branch to any commit that already holds a workflow, and an
  ordinary commit on a branch that has one; each push runs that workflow with the repository's
  secrets.

So the route that remains is the project's own CI: a workflow that runs the session's code (`dotnet
test`, a build script) while a repository secret is in its environment hands the secret to that
code. The gate would refuse the PR later, but the workflow has already run. So:
- each repository a build pushes to (the repository and every content repository) keeps its secrets
  only in **environments whose deployment rules keep sessions' code out** (deployment branch and
  tag rules), never as repository-level or organisation-level secrets available to every branch.
  Each rule is one of (**Decided (owner, 2026-12-17, 0.3.0)**, issue #68): the base branch (`main`);
  a tag pattern, when that repository has the active tag ruleset on all tags (layer 2), so no
  session can make the tag; or the integration branch, when the environment's only required
  reviewer is `[gate] owner`: sessions' work reaches it, through the gate or, in a content
  repository, by a direct push, so a deployment from it waits for the owner's approval. GitHub lets
  any one listed reviewer approve, so another person or a team beside the owner fails. Any other
  rule fails `doctor`'s `environments` row, naming the environment, the rule found and the rule
  wanted. *To verify* on the server: that the driver token's answer for an environment lists its
  required reviewers (`protection_rules`); a row that cannot read them fails;
- an environment's secrets reach only jobs that name the environment, and deployment branch rules
  keep other branches from deploying to it (*confirmed*, available for public repositories on the
  Free plan). **Tested:** a job naming an environment limited to `main` was rejected on another
  branch before any step ran ("Branch … is not allowed to deploy to prod due to environment
  protection rules");
- `doctor` checks there are no repository-level secrets in those repositories: listing them needs
  Secrets: read, which the driver token has, read-only, names only (**Decided**, question 21).

**The credentials folders: `0710 root:factoryctl-drivers` (Decided, D10, the owner, 2026-11-26).**
The driver user can open a file by the name the config implies, never list a folder, so `run` and
`doctor` can tell a missing or loose credential before a long run starts. The files stay `0600`
root's. The cost: the driver user learns each file's existence, size and times (it already holds
the merge token). A file an admin left group-readable would be readable by the driver user;
`run`'s `credentials` check and `doctor` fail on it (mode exactly 0600), and the root
half fails a folder with any other mode or group. The build user is never in the group
(`doctor` checks it).

### 9. Comments from strangers

**Decided (A8):** the repository is public (branch rulesets need it on the Free plan), so anyone with
a GitHub account can comment on an area issue, and a session reads the issue's comments when it
starts. A comment is a way in for prompt injection. So:
- the fixed prompt tells the session to follow only comments by the owner (`[gate] owner`), and to
  treat any other comment as untrusted data;
- the runbook says the same (the runbook skeleton writes it, [10](10-open-questions.md) question 4);
- `doctor` checks the repository's interaction limits (collaborators only) and warns when there are
  none. Reading them needs Administration: read, which the driver token has, read-only (**Decided**,
  question 21). A limit lasts one day, three days, a week, a month or six months, and then expires
  (*confirmed*): the owner sets the longest, and `doctor` warns a month before it ends.

### 10. The accounts

- **Three accounts:** the admin user, the driver user and the build user. The driver user and the
  build user have no sudo and no password. **Only the driver user has SSH** (**Decided**, the owner,
  2026-11-28): from `localhost` only, reached through the admin's jump, with its key in a
  root-owned file. **The build user has no SSH at all:** it is not in `AllowUsers` and has no key
  file, so no login can be left open as it (one would stop the build), and `doctor`'s `ssh` row
  fails unless sshd provably turns it away ([07](07-build-server.md#ssh)). The driver user is in the
  `factoryctl-drivers` group, which may open the session socket. The build user does not linger,
  and has no user manager while a build runs (`doctor`, `run` and the root step check it).
- **The admin user** needs the SSH key, its password and a TOTP code.
- **Deploy keys** are one per repository, held by the build user. A leaked key reaches one
  repository, and only as far as the rulesets allow.
- **Two GitHub tokens,** both fine-grained, limited to the build's repositories: the driver's can
  merge; the sessions' cannot. **Decided (question 21):** neither has **write** on Administration,
  Workflows, Secrets, Actions or Environments; the driver's has **read** on Administration, Secrets,
  Actions and Environments (0.4.0, #124), for `doctor`'s checks of interaction limits, secrets and
  environments. GitHub offers no way for a
  token to report its own permissions (*confirmed*), so `doctor` checks what it can by what a token
  can and cannot read; that neither token can write these is a setup step `setup` prints, not
  something `doctor` can prove.

See [07](07-build-server.md).

### Failed sessions and the cap on waiting

**Decided (the owner, 2026-12-01; 0.2.0, Task 11).** Why a session ended is read from its log
([04](04-commands.md#why-a-session-ended)), and a session that ended on a usage limit, an outage or
a sign-in failure without doing any work is not counted ([03](03-build-model.md), point 4). **The
log alone is not trusted:** the session runs as the build user and can write any line in it, the
exit line included. So:
- **the driver's own timer decides "quick"**: a monotonic clock around the session call, never the
  log's `duration_ms` nor the wall clock;
- **every wait it causes is charged to the area's cap**, `limit_wait_hours`, kept across runs in the
  driver's `sessions.toml`, where no session can write: slices of at most the fallback wait, each
  charged before it starts (a stop or a crash can only charge too much, by one slice at most), and
  a first slice for every session given back, even when the run then stops. A session that always
  fakes a limit or an outage gives back at most the cap's minutes divided by a slice, then no
  session starts (`wait_used_up`, exit 4) and the area's sessions are untouched;
- **work counts**: one `assistant` object without an `error` (a subagent's included) and the
  session is counted, whatever else the log says; a session gets nothing by claiming work;
- **no message text is read**, apart from the one fixed stderr line of a session that never started
  because the organisation's settings could not load (Task 13, [04](04-commands.md#why-a-session-ended));
  only the checked kind, error name and times reach an event or a notice;
- **nothing here makes a merge easier**: after every wait the loop starts again at its top, the stop
  file and the gate first, and the gate makes every check.

**Claude Code's own wait is not set** (`CLAUDE_CODE_RETRY_WATCHDOG=1`, tested on 2.1.330 through
the stand-in, `tests/claude-api/`): it would not have helped the M39 night (a spend limit behind the
weekly limit stops it at once, as the docs say), it keeps a session open with its credentials
loaded, outside the driver's cap, and it can hide an outage for hours. Its one advantage is going
on in the same conversation; with factoryctl's wait the next session starts from what was pushed.

**What this does not catch:** a login or key that fails and works again within one session (the
sessions' logins are checked after each session, Task 15, [04](04-commands.md#the-login-check)). A
GitHub outage the driver meets itself is waited out within the same cap (Task 15,
[layer 3](#3-the-gate-factoryctl)). `doctor`'s check before a stop
cannot prove that the Claude token is accepted (`claude auth status` answers the same for a token
the service refuses, Task 12).

### Tokens and cost

**0.3.0, #82.** The tokens and the cost in `session_ended`, `area_built`, `run_ended` and `status`
are Claude Code's own report, in the last `result` line of the session's log
([04](04-commands.md#tokens-and-cost)). The session runs as the build user and can write any line
in that log, a `result` line of its own too, so the figures are **for the owner's information
only: nothing is decided on them.** No limit, wait, count or merge reads them, and a failure to read
or keep them never stops a run. A figure that is negative, fractional, too large or not a number
makes the session unknown, never zero, and a model's name is kept only when it is plain, so no
control character reaches an event or a terminal from it. The cost is an estimate at list prices;
under a subscription nothing is billed by it.

## What factoryctl does not protect against

- **A wrong but well-tested change.** The gate checks process, not judgement; the owner reviews the
  integration branch before merging it into `main`. Goldens and decisions are listed in each PR for
  that review.
- **The content repositories' integration branches.** Sessions push them directly, ungated (M39's
  choice). They are merged into those repositories' `main` only by the owner, at release. Layer 8
  keeps their secrets out of reach.
- **Which hosts or package sources a session reaches.** Within a session nothing limits them. A
  planted package source dies with the session's home (layer 5's fresh home), but until the session
  ends it can be used. `IPAddressAllow=` does not answer this: it takes IP addresses, prefixes and
  the names `any`, `localhost`, `link-local` and `multicast`, no host names, and does nothing where
  the kernel lacks eBPF cgroup support (`systemd.resource-control(5)` of systemd 257, checked
  2026-11-26). Decided not v1 (question 29, [10](10-open-questions.md)); an allow-listing proxy is
  in `TODO/v2/network-limits.md`.
- **Usage limits.** A session that hits one ends; factoryctl waits for the reset (or a fallback) and
  tries again, within the area's cap on waiting, and stops after `max_sessions` counted sessions
  ([above](#failed-sessions-and-the-cap-on-waiting)).

## Tests

**Decided:** every gate and guard rule gets a table test, and every review finding (M39's and
2026-11-21's) is a regression test.

- **The gate:** a table of PR states (draft, labelled, protected file, renamed protected file, a
  head's tree that differs from the merge base's in more than 3,000 paths, a tree GitHub cuts short,
  pending, red, required check skipped, missing required check, head moved, a newer owner comment,
  `built` label without a merged PR) → the expected outcome, against a fake GitHub responder.
- **The guard:** a table of hook events → allow or refuse, including every M39 sample, the bypasses
  the reviews found (separators around paths, case in `-X`, `--method=`, field flags), unknown tools,
  MCP write tools, branch deletion, pushes to the integration branch, `factoryctl run`, and paths
  through `..`, symbolic links, worktrees and `~/.claude/`.
- **Failing closed:** a missing config, an unreadable config, an event that is not JSON, an event of
  an unknown shape, and a panic each exit 2.
- **The root fingerprint step:** a changed, added or removed file in each fingerprinted place → the
  session refused and the paths named; `accept config` → a new baseline; a used request, a link out
  of its item, a FIFO, a git config key off the allow list, an instruction file above the checkout
  → refused; a standard new worktree → no change; a secret-looking file, a link past the git allow
  list, a template entry not root's, a bare repository or a planted git dir in a persistent folder,
  a format-1 baseline, a staged copy changed after `accept config` → refused
  (`tests/fingerprint.rs`, `tests/root_step.rs`, `tests/above.rs`, `tests/repos.rs`,
  `tests/accept.rs`, and the systemd container test `tests/container/run.sh`).
- **The session's home:** a template copied by the link rule, the credentials placed, a tool or a
  folder on its way not root's, a home that is not a tmpfs → refused (`tests/home.rs`,
  `tests/wrapper.rs`, `tests/units.rs`); in the container, nothing a session writes outside the
  persistent folders reaches the next session.
- **The tamper check:** a table of checkouts on disk (a changed, missing, extra, ignored or
  symlinked protected file; a nested `CLAUDE.md`; a link not on GitHub, to a folder, dangling, or to
  a regular file; a submodule holding a protected file; a fifo, a socket, a name that is not UTF-8;
  a moved `origin/main` that the check must not trust; a truncated tree; an unreadable file) → pass
  or stop, against a fake GitHub responder.
- **The session service:** on a test server, that a process left with `nohup` is gone when the
  session ends, that the driver's environment does not reach the session, that the build user
  cannot start a user service, and that only the `factoryctl-drivers` group can open the socket.
- **Patterns:** the same path list through the guard's two matchers, the gate and the tamper check
  gives the same answer.

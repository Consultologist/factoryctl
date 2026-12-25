# 03 The build model

**Decided:** every build factoryctl runs has this shape, the one the Milestone 39 build proved.

## The pieces

```
main ──────────────────────────────────────────────────────────────▶   (the owner merges into main)
  │
  └─ integration branch  (m39-build) ◀── merge ── m39-area-00 ◀── session(s)
                                      ◀── merge ── m39-area-01 ◀── session(s)
                                      ◀── merge ── …
```

| Piece | What it is | Who creates it |
|---|---|---|
| **The repository** | one GitHub repository the build works in | exists |
| **Content repositories** | other repositories a build may also change (M39: the package-format, agents and provenance contracts) | exist |
| **The integration branch** | where every area's pull request merges; protected by a ruleset | factoryctl creates it from `main` if missing |
| **The runbook** | a document in the repository that tells each session how to work an area, step by step | the owner, before the build |
| **The specification** | whatever the runbook points the sessions at (M39: the v31 design) | the owner, before the build |
| **The parent issue** | one issue for the whole build, with the area issues as sub-issues | the first session |
| **Area issues** | one per area, titled by a fixed pattern | the first session; the owner with `issues_by = "owner"` (0.3.0) |
| **Approved plans** | with `plans_by = "owner"` (0.3.0): one file per area on the base branch, approved by its SHA-256 in the config (`[areas.plans]`) and handed to every session of the area ([below](#approved-plans-and-the-owners-issues)) | the owner, with `add plan`, before the area's first session |
| **Area branches** | one per area, from the integration branch | the update before the area's first session makes it locally, and the session pushes it (since 0.4.0, #121; until then the area's first session) |
| **Worktrees** | one per area, at `<worktrees>/<area branch>`, so sessions never share a working tree; the area's sessions start there (0.4.0, #121) | the update before each area's first session (since 0.4.0, #121; until then the session) |
| **Area pull requests** | one per area, into the integration branch, ready (not draft) | the area's last session |

## Names

Each name is a pattern in the config ([05](05-configuration.md)); `{build}` and `{area}` are filled
in. The M39 values:

| Thing | Pattern | M39 |
|---|---|---|
| integration branch | `{build}-build` | `m39-build` |
| area branch | `{build}-area-{area}` | `m39-area-03` |
| area issue title | `<prefix>, area {area}: <subject>` | `M39 build, area 03: types` |
| parent issue title | `<prefix>: <subject>` | `M39 build: specVersion 31` |
| worktree | `<worktrees>/{build}-area-{area}` | `~/Projects/worktrees/m39-area-03` |

The driver finds everything by these names, so they are exact. (The runbook must use the same
names; **Proposed:** `factoryctl init` writes them into a runbook skeleton, see
[10](10-open-questions.md).)

## Labels

| Label | Meaning | Set by |
|---|---|---|
| `<build>-area` | an area issue | the first session; the owner with `issues_by = "owner"` |
| `<build>-build-parent` | the parent issue | the first session |
| `<build>-built` | the area's pull request was merged into the integration branch | **factoryctl**, after a merge; trusted only with a merged PR behind it ([06](06-safety.md#3-the-gate-factoryctl)) |
| `needs-decision` | the session hit something only the owner can decide | the session (on the issue) |

The owner answers a block on the **area issue**, never on the pull request: the driver reads rulings
only from that issue's comments (**Decided (owner, 2026-12-15, 0.2.1)**, #50). Then they remove the
label and run the build again.

factoryctl creates the labels if they are missing. Area issues stay **open** until the owner merges
the integration branch into `main`.

## One area, start to finish

```
                  ┌───────────── stop file exists ──────────────▶ exit 0 (stopped)
                  │
  start area ──▶ checks ──▶ issue labelled built? ──yes──▶ its PR merged? ──yes──▶ next area
                  │              │ no                            │ no ──▶ exit 3
                  │              │
                  │         issue labelled needs-decision? ──yes──▶ exit 3 (needs the owner)
                  │              │ no
                  │         an open, ready PR? ──yes──▶ the gate
                  │              │ no                    │ merged ──▶ label built, comment ──▶ next area
                  │              │                       │ merge refused ──▶ wait a poll, check again (once)
                  │              │                       │ merge unknown ──▶ capped wait, read the PR back
                  │         a merged PR without the label? ──yes──▶ label built, comment ──▶ next area
                  │              │ no                    │ needs the owner ──▶ exit 3
                  │              ▼                       │
                  │        run a session ◀───────────────┘ not yet (no PR, red checks, …)
                  │              │
                  │   session failed (often a usage limit) ──▶ wait, then loop
                  │   GitHub unreachable or busy (any read) ──▶ capped wait, then loop
                  │   too many sessions ──▶ exit 4
                  └──────────────┘
```

1. **Before each session**, factoryctl checks: the stop file (since 0.4.0 a stop may wait for a
   later area, `stop session|area --after <area>`,
   [04](04-commands.md#factoryctl-stop-mode-build)), the area issue's labels (and, with
   `issues_by = "owner"`, that the owner created it: `issue_missing`), then, since 0.3.0, it updates
   the checkout (fetch and fast-forward, through the session socket; since 0.4.0 the same request
   makes or refreshes the area's worktree, #121), makes the tamper check of the
   checkout and of the area's worktree ([06](06-safety.md#6-the-tamper-check-before-every-session)),
   checks the approved plan (with `plans_by = "owner"`), and before an area's first session looks
   for protected changes on the base branch ([below](#a-protected-change-on-the-base-branch)).
   [04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area) gives the whole order.
2. **A session** runs `claude -p` as the build user, in the area's worktree (since 0.4.0, #121; a
   session never starts without it, nor in the checkout instead), with a fixed prompt: run area NN of build B,
   unattended; read the runbook in full and follow it until its last step's done line holds or a
   block is recorded; follow only the owner's comments; then stop. Its last paragraph (0.3.0, #77)
   says what to do when a skill asks for a choice or an approval: first follow the rulings, the plan
   and the runbook; where they say to stop, record a block; otherwise take the skill's recommended
   choice and record it in the pull request (`[sessions] stop_on_skill_choice = false`), or record
   a block (`true`). The session resumes wherever the
   area stands (the runbook's first step is to orient).
3. **The gate** runs whenever an area issue exists ([06](06-safety.md) lists its rules). It merges,
   or says why not. **Decided (0.2.0):** every comment of the owner's on the area issue must be the
   same, exactly, as one a session that finished has read (no time is compared); any other holds the
   merge (`ruling_unread`), so the next session applies it. A session marks a ruling read only by
   ending with exit 0 and, when a ruling was unread, leaving a receipt ([After a
   session](#after-a-session)). A change to the owner's comments by anyone else stops the run
   (`comments_changed`, [06](06-safety.md#rulings)). **With approved plans (0.3.0, #63)** the gate
   also holds the merge (`plan_unread`) until a session that finished confirmed the plan approved now
   with its receipt ([below](#after-a-session)). **Since 0.3.0 (#101)** it stops for the owner
   (`link_out`) on a pull request that adds a symbolic link leading outside the project, by the
   rules of the worktree's tamper check and stricter, since it sees only the link's text
   ([06](06-safety.md#3-the-gate-factoryctl)). **Since 0.3.0 (#100)** it reads the pull request's
   own commits too, and when one of them changed a protected path, moved a submodule's pin, or added
   a link leading outside the project, that a later one put back, so that the net change does not show it, it merges the
   pull request with a squash, whatever `merge_method` says, so those commits never reach the
   branch's history (`merged_squashed` names them); a squash GitHub refuses stops the run at once
   (`merge_refused`). With no open PR, a merged PR from the area's branch without the
   `built` label (a run that merged but did not mark it, or a merge call that timed out after
   merging) is labelled built then, and the area is done; with none, another session. **No session
   starts because a merge failed (0.2.0, Task 15):** a merge GitHub refused gets one fresh pass (the
   same head refused again stops the run, `merge_refused`; a squash the gate needed, at once); a merge call whose result is unknown (an
   outage, its time limit) is waited out, then the PR is read back before anything else, and the
   gate makes every check again before any new merge call
   ([06](06-safety.md#3-the-gate-factoryctl)). **A GitHub outage** (unreachable or busy, past a
   read's tries) is waited out within the area's cap, like a failed session's wait (point 4), and
   the loop starts again at its top, every read and check afresh; a refused login or an answer that
   cannot be read still stops for the owner (`github_error`).
4. **Sessions count** against `max_sessions`, across runs: restarting the driver does not reset
   the count. A session is counted before it starts. **Decided (the owner, 2026-12-01; 0.2.0,
   Task 11), changing "every session counts" (B2):** why a failed session ended is read from Claude
   Code's own events in its log ([04](04-commands.md#why-a-session-ended)), and one that ended on a
   usage limit, an outage or a sign-in failure without doing any work (no `assistant` object without
   an `error`) is given back. Its time is the driver's own, on a monotonic clock, from just before
   the session call until it returns:

   | Ended by | Not counted when | Then |
   |---|---|---|
   | a usage limit | under 3 minutes, and no work | wait until 2 minutes after the reset when Claude Code gives a believable one (later than now, at most 8 days ahead), else the fallback wait |
   | an outage (`service`) | no work, however long it took (a silent service can take many minutes before Claude Code gives up) | the fallback wait |
   | `authentication_failed` | under 3 minutes, and no work | the owner is notified; after the fallback wait, one more try, in case it was a brief fault; **the second in a row stops for the owner** (`claude_account`) |
   | any other account error | under 3 minutes, and no work | **stops for the owner at once** (`claude_account`) |
   | anything else | never | `wait_minutes`, as before; **the third in a row** that took under 3 minutes and did no work stops for the owner (`session_failing`), so the rest of the sessions are kept |

   The fallback wait is `max(wait_minutes, 15 minutes)`. A "row" is within one run and one area; a
   session that ends any other way starts it again. Since a session can write its own log, **every
   such wait is charged to the area's cap**, `[sessions] limit_wait_hours`, kept across runs, counted
   sessions' waits included: in slices of at most the fallback wait, each charged before it starts,
   and every session given back is charged a first slice (or what is left), even when the run then
   stops. A wait longer than what is left does not start, and with nothing left no session starts:
   the run ends (`wait_used_up`, exit 4), without using up the area's sessions; `grant wait` gives an
   area more. After every wait the loop starts again at its top: the stop file, the gate, then every
   check before a session. Before either stop for the owner, the driver asks the build user's
   `doctor` once what else is broken and names the checks that failed. No reset time is kept between
   runs: a new run tries at once. Claude Code's own wait (`CLAUDE_CODE_RETRY_WATCHDOG`) is not set
   ([06](06-safety.md#failed-sessions-and-the-cap-on-waiting)).

   **The organisation's settings not loaded is an outage (Decided, the owner, 2026-12-03, Task
   13).** The managed settings require Claude Code to load the organisation's settings
   (`forceRemoteSettingsRefresh`, [06](06-safety.md#5-the-sessions-read-only-trusted-settings)), so
   when that fetch fails or stalls a session exits 1 before any request (after about 17 s on a 500,
   80 s on a fetch that never answers, Claude Code 2.1.330), with no result line. It is read as an
   outage (`service`): no work, so not counted, and the fallback wait. **The step after such a
   session skips its login check's `doctor` request** (the process check still runs): that
   `doctor`'s `claude doctor` would meet the same failing fetch, write nothing, and leave
   `organisation policy` unclear, and three unclear checks would stop the run in about three
   minutes instead of waiting (fix round 1, 2026-12-03; [04](04-commands.md#the-login-check)). So
   each such session is followed by the fallback wait, charged to the area's cap, and once the cap
   is used up the run ends `wait_used_up` (exit 4), as for any outage. **A revoked token ends the
   same way:** a token refused at that fetch (a 401 from the stand-in) gives the same line, after
   0.3 s, so a revoked or expired Claude token is waited out up to `limit_wait_hours` and then
   stops at the cap (`wait_used_up`), not on the second `authentication_failed`; the owner learns
   of it from the wait notice and the cap's stop, which do not name the token. What the real service
   answers a revoked token at that fetch is *to verify*
   ([04](04-commands.md#why-a-session-ended)).

## After a session

**Decided (0.2.0, Task 14).** The look just before a session (every unbuilt area's issue and its
comments, [06](06-safety.md#rulings)) gives a snapshot: the owner's comments on the area's issue,
each as seen and whether read, and the ids of every comment there. It is saved in the state folder's
`after-session.json` before the session is counted, so a restart keeps it. The session's exit is
saved when its reply comes (`Some(code)` for an exit line; otherwise it stays unknown). Then the step
after it, which since 0.2.0 (Task 15, decision 2) **begins with the check of the sessions' logins**
([04](04-commands.md#the-login-check)) in every row that runs the look, the driver-died row
included: a session may have broken a login before the driver died. After exit 0 its order is the
login check, a fresh look, the receipt and the branch's head, then the marking; after any other end,
the login check and the look, and nothing is marked:

| The session ended | The login check and the look run | Can mark read | The file is cleared |
|---|---|---|---|
| exit 0 | yes | yes, by the receipt rule | when the step has finished |
| another exit, a late refusal, closed | yes | no | when the look has finished |
| refused by the root step, two unreachable sockets, a failure after connecting, an `accepted` line the driver did not give (a stop already decided) | no: the stop is emitted at once, with its own reason (0.2.0, Task 15, review I1) | no | no: the next run does the step first |
| ended by the driver (`stop abort`, a signal) | no | no | no: the next run does the step first |
| the driver died (found at the next start, with no exit saved) | yes | no | when the look has finished |
| a saved exit of 0 found at the next start | yes | yes, as for exit 0 | when the step has finished |

**Only exit 0 marks (R3-15).** After any other end the login check still runs before the next
session, but nothing is marked, and the gate decides any merge with every check, as always.

After exit 0 and a look that did not stop, the snapshot's comments that are still the same are marked
read when none was unread, or when the session left a valid **receipt**: one line of its own in a
new comment on the area's issue, posted by `[gate] session_account`,

    factoryctl receipt: area <area> head <40 hex, or none> rulings <id>,<id>

naming every ruling that was unread in the snapshot and the area branch's head on GitHub now
(`none` only when the branch does not exist). **A session given an approved plan** (0.3.0, #63)
always owes a receipt, with or without rulings, in the second form, which also names the plan's
SHA-256, and in which the rulings may be `none`:

    factoryctl receipt: area <area> head <40 hex, or none> rulings <ids, or none> plan <64 hex>

A receipt is valid only when its plan is the one the session was given (a receipt of the first form
for a session given a plan, or of the second for one given none, is not). Such a session's receipt is
looked for on the issue the area has after it (the session may have filed it); a valid one marks the
rulings read, then the plan, in `plans.json`. The newest such comment counts, alone. A missing or
wrong receipt is read again twice, a minute apart; then the rulings stay unread and the loop goes
on. Two finished sessions in a row (in one run and area) that left none although one was needed stop
the run where the next session would start (`no_receipt`). The session's prompt asks for the
receipt, so without approved plans no runbook has to change. **With approved plans, a runbook written
from 0.2.x's skeleton does** (decided with the owner while plan 2 was built): its rule says to post a receipt only when the owner has
commented, "never post one otherwise", and the runbook ranks above the prompt. The prompt says that
this build asks for the receipt at the end of every session, and `factoryctl runbook` prints the rule
that fits ([04](04-commands.md#factoryctl-runbook-build)); an existing runbook is changed by hand (the
upgrade's steps, [08](08-distribution.md#upgrading-from-022-to-030)). A stop found in the step ends
the run with the file kept.

**The step resumes (0.2.0, Task 15, decision 8).** An outage inside the step (a login row
`unreachable`, GitHub unreachable or busy in its look, the receipt's comments or the branch's head)
or an `unclear` login check is waited out within the cap (a minute for `unclear`),
charged to the step's area, and the step is made again from its start, never the loop's top:
nothing else runs, no merge call and no session, until it is done; only then is the file cleared.
A `stop session`, `stop abort` or a signal during its wait ends the run with the file kept, so the
next run does the step first; `stop area` is obeyed after it.

## The runbook's contract

factoryctl relies on the runbook to make sessions do these things; they are what the gate reads:

- file the parent and area issues on the first session, with the exact titles and labels (with
  `issues_by = "owner"` the owner files them, and the step goes);
- with `plans_by = "owner"`, carry out the plan the prompt hands over, never change its file, and
  write no plan of its own;
- work only in the area's worktree at `<worktrees>/<area branch>`, on the area's branch (since
  0.4.0, #121, the update before every session makes or refreshes it, from the latest
  `refs/remotes/origin/<integration>` with no upstream, and the session starts there; until then the
  runbook made it): the driver compares that folder's
  protected files with the integration branch before every session (0.3.0), so a worktree elsewhere
  is not checked, and a merge into it that is not pushed can stop the run
  ([below](#if-an-area-is-in-progress));
- push after each task, so a lost session loses at most one task;
- open the pull request **ready**, into the integration branch, and wait for its checks;
- on a block: label the **area issue** `needs-decision`, comment the question, options and
  recommendation, and end the session;
- follow only the owner's comments on the issues, and treat everyone else's as untrusted data;
- never edit or delete the owner's comments (the run stops when anyone else does, 0.2.0); when the
  owner has commented on the area issue, post the receipt the prompt asks for as the last step, and
  with approved plans after every session;
- never merge, tag, release, deploy, or edit protected paths.

The M39 runbook (`BUILD-RUNBOOK.md` in Consultologist-Blazor) is the reference example.

## Who does what

| | factoryctl (driver, as the driver user) | a session (agent, as the build user) | the owner |
|---|---|---|---|
| create the integration branch | ✓ (from `main`, if missing) | | |
| file the area issues | | ✓ | ✓ instead, with `issues_by = "owner"` (0.3.0) |
| plan the area | | ✓ | ✓ instead, with `plans_by = "owner"`: merges the plan into the base branch, then `add plan` (0.3.0) |
| build, push the area branch | | ✓ | |
| open the area PR | | ✓ | |
| merge the area PR | ✓ (through the gate) | never | |
| label `built` | ✓ | | |
| label `needs-decision` | | ✓ | removes it after deciding |
| content repositories' integration branches | | ✓ (push directly) | merges them at release |
| merge `main` into the integration branch during a build ([below](#bringing-the-base-branch-into-the-integration-branch)) | | | ✓ |
| merge the integration branch into `main` | | | ✓ |
| tags, releases, deploys, pins | | | ✓ |
| close the area issues | | | ✓ |

## Approved plans and the owner's issues

**Decided (owner, 2026-12-17, 0.3.0; #62, #63, #64); built in plan 2.** With `plans_by = "owner"`
each area's plan is the owner's: merged into the base branch, then approved by its SHA-256 with
`sudo factoryctl add plan <build> <area> <path>` while no build runs
([04](04-commands.md#factoryctl-add-areaplanprotected-build)). Before every session of the area, the
driver checks that the plan's file in the checkout, which the tamper check has just compared with the
base branch, has that SHA-256, and hands its full text to the session with its request, every
session, since each starts with no memory. The session confirms it with its receipt; the gate merges
only once a finished session read the plan approved now. Each plan's path is protected by being
named. [06](06-safety.md#approved-plans) has the rules; only the area reached needs an entry, so a
build may start while later plans are still being written.

**A plan replaced after its area started.** The owner changes the plan on the base branch, then its
hash (`add plan`). With `stop_on_plan_change = false` the next session gets the new plan and is told
that it changed (`plan_changed`, an event); with `true` the run stops before the next session
(`plan_changed`) until `factoryctl accept plan <build> <area>`. Either way the old receipt no longer
counts. Neither applies to an area that has had no session, or one already built.

**Switching an area in progress to `plans_by = "owner"`.** The driver cannot tell which plan its
earlier sessions had, so the plan counts as replaced: with `stop_on_plan_change = true` the run stops
until `accept plan`, which says that the earlier plan is not known; with `false` the next session is
told that the plan may have changed. The same holds when `plans.json` is lost.

**The owner's issues (#64).** With `issues_by = "owner"`, an unbuilt area starts, and is merged, only
when `[gate] owner` created its issue. Without one, the run stops before a session is counted
(`issue_missing`), naming the title and label the issue must have. Who created an issue never decides
whether an area is built: that stays the built label with a merged pull request, so an area a session
filed the issue of, merged but not marked, is still marked built. The rule of one issue per area
stays, whoever created them (`issue_ambiguous`).

**Switching to `issues_by = "owner"` with an area in progress.** The area's issue was filed by a
session, so the run stops (`issue_missing`) before its next session, naming that issue and its
creator. The owner retitles it or takes its area label off (a closed issue still counts as the
area's), creates the area's issue with the title and label the detail gives, and, since the old issue
is on record, runs `factoryctl accept comments <build> <area>`. The area's work stays: its pull request
and branch are found by the branch's name, not by their text, so a pull request that names the old
issue should name the new one instead. The built areas before it are not affected.

## Bringing the base branch into the integration branch

**Decided (owner, 2026-12-16, 0.2.2)**, issue #67; **changed in 0.3.0** (#72, #84, #92, #93): the
checkout is brought up to date before it is checked, the area's worktree is checked too, and the
driver says, or stops, when protected files changed on the base branch. A long build's base branch
moves: fixes are released, planning documents merged, and sometimes a protected file changes (a
workflow, the runbook). The owner brings those changes into the integration branch by a pull
request; factoryctl never merges the two branches, and never opens that pull request. Four checks
see the two branches, and each compares something different:

| Check | Compares | The owner's merge into the integration branch |
|---|---|---|
| **the update, then the tamper check of the checkout**, before every session; at `run`'s start the check alone (`driver::before_session`, `tamper::tamper_check`) | the checkout, first fast-forwarded to the base branch by the update, with the **base branch** on GitHub: its protected paths, and every symbolic link at any path ([06](06-safety.md#6-the-tamper-check-before-every-session)). A checkout only behind passes at `run`'s start, and before a session gets one more update | is not seen: the check never reads the integration branch. A change on the base branch is brought into the checkout by the next update |
| **the tamper check of the area's worktree**, before every session (`tamper::check_worktree`) | the worktree's protected paths with the **integration branch** on GitHub: its newest commit, or the commit where the area's branch left it ([06](06-safety.md#6-the-tamper-check-before-every-session)) | is seen: the worktree of an area in progress is then behind, which passes ([below](#if-an-area-is-in-progress)) |
| **the base branch's protected changes**, before an area's first session (`driver::base_change`) | the protected files that changed on the base branch since the commit where the two branches meet, and that differ now between them ([below](#a-protected-change-on-the-base-branch)) | ends what it reports: once merged, the integration branch has the changes |
| **the gate's protected-path rule** (`gate::decide`, rule 5) | the file list of the area's pull request ([06](06-safety.md#3-the-gate-factoryctl)) | is not seen: GitHub shows a pull request's diff as a three-dot comparison, from the merge base, so the changes the base branch brings in after the area branch left are not the area's (GitHub's "About comparing branches in pull requests", read 2026-12-16). That the REST file list (`pulls/<n>/files`) follows the same comparison when the base moves is *to verify* |

The root fingerprint step reads what git reads in the checkout and the worktrees (configuration,
hooks; since 0.2.1 not a branch's upstream), never a branch's files, so a merge changes nothing it
reads.

### When

- **Between runs:** safe, by the steps below.
- **During a run:** the merge itself stops nothing, but the clean moment is one where no area is in
  progress: no area pull request open, and no area branch with work not yet merged. The next area's
  session then has its worktree made from the latest `origin/<integration>` (by the update before
  it, since 0.4.0; until then the runbook's step that made the worktree) and starts on the merged code. The driver goes from one area's merge straight
  to the next area's session, so to have that moment, `factoryctl stop area <build>` first
  ([04](04-commands.md#factoryctl-stop-mode-build) names this use), merge, then `run` again. This is
  what the owner did on the test build on 2026-12-15 (fctest-sandbox #22, between areas, no area pull
  request open), and the next areas built normally. Milestone 39 did it twice (Consultologist-Blazor
  #1517, #1528), each time from a helper branch made from `main` (`m39-main-macro-fixes`,
  `m39-main-e2e`) rather than from `main` itself.
- **When it is needed:** a protected change on the base branch that the integration branch lacks is
  reported before the next area's first session; with `stop_on_base_change = true` the run stops
  there until the merge is made ([below](#a-protected-change-on-the-base-branch)).

### How

1. `factoryctl status <build>` says whether it is needed: "Integration branch `<integration>`: *n*
   behind and *m* ahead of `<base>`" (GitHub's compare of the two), and since 0.3.0 the protected
   files changed on `<base>` that `<integration>` does not have; `doctor`'s `base changes` row says
   the same ([04](04-commands.md#factoryctl-doctor-build)).
2. Open a pull request from `<base>` into `<integration>` (or from a helper branch made from
   `<base>`, as Milestone 39 did), settle there any file that changed on both sides, and merge it with
   **a merge commit**, not a squash or a rebase: only a merge commit makes the base branch's commits
   part of the integration branch. After a squash or a rebase, the compare still counts them as
   behind, and the final merge of the integration branch into the base branch meets the same changes
   twice. A merge commit also keeps the integration branch's first-parent line the commits it pointed
   at, which the worktree check relies on ([06](06-safety.md#6-the-tamper-check-before-every-session)).
3. The integration branch's ruleset needs nothing new. Its rules (a pull request, the required checks,
   no force push, no deletion) apply to this pull request as to any: the required checks must pass on
   it, and the ruleset's allowed merge methods must include merge (the test build's allowed all three,
   with the required checks not required to be up to date). "Automatically delete head branches" may
   be on: the base branch's ruleset's `deletion` rule keeps it when it is this pull request's head, as
   the integration branch's keeps it when the owner merges it into the base branch
   ([07](07-build-server.md#github-access); **Decided (owner, 2026-12-17, 0.3.0)**, issue #73). No
   caution is needed about merging either way in the middle of a build. Milestone 39 opened this pull
   request from a helper branch made from the base branch, before the rule was verified; that still
   works, and deleting the helper branch loses nothing.
4. Nothing to do for the checkout (0.3.0): the update before the next session fast-forwards it. Until
   0.2.2 a protected change on the base branch stopped the next session (`tamper`) until the checkout
   was fast-forwarded by hand; there is no such step now, and no `update checkout` command.
5. `factoryctl run`.

### A protected change on the base branch

**Since 0.3.0 the checkout follows the base branch.** Before every session the update fast-forwards
the checkout, and only then does the tamper check compare it with the base branch on GitHub
([04](04-commands.md#factoryctl-run-backgroundforeground-build---from-area)). So a change on the base
branch, to a protected path or to a symbolic link at any path, no longer stops the next session by
itself. The tamper check still stops (`tamper`) when the checkout cannot be brought up to date: a
fast-forward refused (the checkout not on the base branch, not clean, or diverged), the detail saying
why the checkout did not move; or a checkout still behind after two updates that said they worked. A
failed fetch is tried three times, a minute apart, then waited out as an outage. At `run`'s start a
checkout that is only behind passes (`doctor` shows a `!`): the update before the first session
brings it up to date.

**What the owner sees instead** (#84): before an area's first session, the driver reads three trees
from GitHub, the two branches' merge base, the base branch and the integration branch, and reports
each protected file that changed on the base branch since the merge base (changed, added or removed)
and that differs now between the two branches. The files named in `[areas.plans]` are left out, since
the driver hands those plans to the sessions itself; other files in the same folder are compared.

- With `stop_on_base_change = false`: `base_changed` is logged and notified, naming the files (at
  most 20 in the text, all of them in the event's JSON) and which of them changed on both sides; the
  run goes on. It is written again only when the files differ from the last time in the run.
- With `stop_on_base_change = true`: the run stops (`base_changed`, exit 3), with the steps
  [above](#how). The owner merges, then runs the build again.
- **An area is never stopped in the middle:** "first session" means none is counted for it. Its later
  sessions work in its worktree, on the integration branch as the area found it.
- A tree that cannot be read is tried three times, a minute apart, then waited out as the tamper
  check's is; one marked `truncated` stops. Neither is ever "no change". So a retried read can add up
  to 2 minutes between the process check and the session.

### If an area is in progress

Since 0.3.0 the area's worktree is compared with the integration branch before every session (#92).
After the owner's merge into the integration branch, the worktree of an area in progress is
**behind**: its protected files are those of the commit where the area's branch left the integration
branch (their merge base on GitHub, the area branch as pushed). That passes when the merge base is on
the integration branch's first-parent line (each merge the gate made, and the owner's merge commit),
and the session's log says once per run that the worktree is behind, so a session there reads the
older protected files. It stops (`tamper`) when:

- `[gate] merge_method` is `"rebase"`: an area's own commits are then on that line, so only the
  newest commit counts, and the detail says to bring the integration branch into the worktree or
  remove it;
- the area's branch is not on GitHub (never pushed, or deleted), so only the newest commit counts;
- the merge base is older than the integration branch's newest commit recorded before the area's
  first session (a session started the area's branch from an older commit): the detail names both
  and says to rebase the area's branch onto the integration branch or delete it
  ([06](06-safety.md#6-the-tamper-check-before-every-session), "How far behind");
- a session merged the integration branch into its worktree and did not push the merge: the
  worktree then holds the integration branch's files of that moment, the merge base on GitHub is
  older, and the run stops once the owner changes a protected file on the integration branch again
  (fails closed);
- a link in the worktree that is refused for where it leads, and that only the base branch made
  acceptable, has since been changed or removed there by the owner
  ([06](06-safety.md#6-the-tamper-check-before-every-session)).

Nothing else in factoryctl compares the area's branch with the integration branch. What can follow:

- **No conflict, and the branch ruleset does not require branches to be up to date before merging**
  (as the test build's did not; factoryctl neither checks nor requires that setting, `repo_checks`
  checks only that the rules exist): the gate merges the area's pull request when its checks are
  green, as usual. Its checks ran before the base branch's changes came in, so the two are first
  tested together by a later check run. To test them before the gate merges, bring the integration
  branch into the area branch (GitHub's "Update branch" on the pull request); a session working in the
  worktree then has to fetch that commit before it pushes.
- **No conflict, but the ruleset requires branches to be up to date:** GitHub refuses the gate's merge
  call until the area branch is updated, as for a conflict below.
- **A conflict, or a branch not up to date where the ruleset requires it:** the gate does not read
  whether the pull request can be merged; GitHub refuses the merge call. What the owner then sees
  depends on how GitHub answers (`gate::run::merge_failed`): a 405, or a 409 that is not "Head branch
  was modified", is a refused merge: the gate makes one fresh pass, and the same pull request at the
  same head refused again stops the run, `merge_refused` (`driver::run_area`), the detail holding
  GitHub's message; a 403 (not a rate limit) is read as a refused login and stops at once,
  `github_error`. Which status GitHub gives in each case, and whether the project's checks run while
  the pull request conflicts, is *to verify*. A new run refuses the same head again, so the head must
  change: update the area branch (GitHub's "Update branch", resolving any conflict, or a ruling on the
  area's issue asking the next session to merge `origin/<integration>` into its branch and push it),
  then `run`.
- **A protected path in the area's pull request:** if the area branch takes in the base branch's
  changes some other way than from the integration branch (merging `origin/<base>` directly, or
  resolving a conflict in a protected file), its file list holds protected paths and the gate stops,
  `protected_path` (`gate::decide`, rule 5). The update takes the integration branch once, when it
  makes the worktree, and again only into a worktree with no work yet (on its branch, clean, no commit
  the integration branch lacks, its branch not on GitHub), since 0.4.0 (#121; until then the
  runbook's step did, `runbook`); whether a session brings it in again unasked is not settled.

### Changes to no protected path

A merge into the integration branch that touches no protected path never stops a build: the worktree
check compares only protected paths and the worktree's links, the gate reads only the area's pull
request, and the fingerprint reads no branch's files. On the base branch, a change to no protected
path does not stop either: the update brings it into the checkout, and the tamper check compares
only protected paths and symbolic links (`tamper::compare`). A conflict with an area in progress, or
an area branch not up to date where the ruleset requires it, is not about protection: it stops as
`merge_refused` (or `github_error`, as above).

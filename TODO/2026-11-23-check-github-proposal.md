# Proposal: what "check GitHub" does, and what factoryctl could take over

**Status: taken into the design** (2026-11-23), with the owner: items 1 and 2 are `status` and
`rulings` in [04](../docs/04-commands.md) (proposed), built in plan 3; item 3 was already the gate's
rule (built in plan 2, [06](../docs/06-safety.md#3-the-gate-factoryctl)), and plan 3's driver starts
the next session; item 4 is question 27 in [10](../docs/10-open-questions.md) (open, after the first
factoryctl build); item 5 holds: factoryctl posts only its own `built` comment. Delete this note
when plan 3 is built.

Originally **Proposed** (2026-11-23), for factoryctl's agent to take into the design with the owner.
Written by the agent that watched the M39 build from the laptop, where the owner's "check GitHub"
was the main way of following the build. Nothing here is decided.

## What "check GitHub" did during M39

Four steps. The first two are mechanical; the last two need judgement.

| Step | What was done | Mechanical? |
|---|---|---|
| 1. Snapshot | `gh api` (REST): PRs into the integration branch (merged, open, labels); open `needs-decision` issues; each area branch's commits ahead of the integration branch and its last commit; the area plan's task headings and ticked steps (`git show origin/<area-branch>:<plan>`); new comments on the area issues | yes |
| 2. Late rulings | compare each ruling comment's time with when the area's plan was written or its session started; then search the plan for the ruling's text to see whether it was picked up | mostly (the times are mechanical, matching the text is not quite) |
| 3. Verify landed | for each ruling, find the code it should change on the integration branch and check that it did | no: reading code |
| 4. Triage | a subagent sorts a merged PR's "Decisions made during build" into "later areas depend on this", "safety/correctness" and "local", against the design and earlier rulings; the findings are spot-checked in code; the owner gets numbered questions with recommendations | no: judgement |

Then, after the owner approves, the rulings are posted: one comment per affected area issue (mechanical).

Why steps 3 and 4 mattered on M39:
- **Step 3:** area 09's PR listed `sentFormatHash` "before wrapping" as done. The docs were changed but the code was not.
- **Step 2:** rulings posted after a session started missed it four times (areas 05, 07, 08, 10); see `reference/m39-run-lessons.md`, "Rulings and timing".

## Proposed additions

1. **`factoryctl status <build>`** (already proposed in `docs/04-commands.md`): step 1's snapshot in one view, plus what the driver knows and GitHub does not:
   - whether the driver is running;
   - the stop file;
   - the session number, and when the current session started;
   - the last driver line.

   That would have answered "is it still running?" in one command. On 2026-11-22 the owner's pane went blank, and it took several `pgrep`/`ps` attempts to find out that a `build-stop` had ended the driver as asked. The driver runs as a `/tmp` copy, and Claude Code renames its process, so the obvious `pgrep` patterns miss both.
2. **`factoryctl rulings <build> [area]`** (new): lists the owner's comments on each area issue, and marks each posted after the current session started as **"not yet read"**, with when the session that will read it starts. Optionally, it searches the area's plan for each ruling's identifying text, as a hint that it was picked up.
3. **A gate rule** (an idea already in `reference/m39-run-lessons.md`): before merging, if the area issue has an owner comment newer than the last session's start, **don't merge**. Start one more session instead, so it reads the comment. That makes a late ruling impossible to miss, rather than only visible.
4. **`factoryctl review <build> <area>`** (optional, last): starts a **read-only** Claude Code session with a fixed triage prompt over the merged PR (steps 3 and 4).
   - Its tools are limited to reading: no Edit, Write, or posting.
   - It writes its report to a file for the owner.
5. **Posting stays the owner's.** Rulings are the owner's decisions, so factoryctl never posts on its own. At most, `factoryctl post <build> <area> <file>` posts a comment the owner wrote and approved.

## Recommended order

1. `status` and `rulings`: cheap, and they are the part that was re-derived by hand at every check.
2. The gate rule: it removes the problem instead of reporting it.
3. `review` last, if at all. An agent in conversation with the owner does it better, and it adds a model call to the tool.

## Facts to carry over

- **Comment times:** `GET repos/<repo>/issues/<n>/comments` gives `created_at` and `updated_at`. A corrected comment keeps its `created_at`, so compare both with the session's start.
- **Session start times:** the driver knows them; the session log's file name carries them (`area-NN-<UTC timestamp>.jsonl`).
- **Plans and ticks:** a session may tick its plan's steps only at the end (area 08 showed 0 ticked for hours), so a plan's ticks are not a progress measure. Commits are.
- **Integration and area branches:** an area branch is deleted when its PR merges, so `compare/<integration>...<area-branch>` answers 404 for a built area. That is normal, not an error.

# Carried from plan 2 (2026-11-23)

What plan 2 (the GitHub client, the gate, the "built" check, the repository checks and the tamper
check) leaves for later plans. Each item says where it lands. When the `factoryctl` repository is on
GitHub, each item becomes an issue there and this file is deleted.

## For the plan that writes the driver and the session service (plan 3)

- [ ] **The root step refuses instruction files above the checkout:** a `CLAUDE.md`,
      `CLAUDE.local.md` or `.claude/` in any folder above the checkout and the worktrees folder, up
      to `/` ([06, layer 6](../docs/06-safety.md#6-the-tamper-check-before-every-session)).
- [ ] **A merge that may have happened:** when the merge call fails without an answer (the PUT
      timed out), the gate reports `NotYet`, though GitHub may have merged. Before starting another
      session after a `NotYet` that followed a PUT, check `merged_area_pr`, or give the gate a
      `MergeUncertain` outcome.
- [ ] **Config validation refuses `worktrees` inside `checkout`:** the tamper walk would read a
      worktree as part of the checkout, and its protected files would fail the check.
- [ ] **One style for messages before `run` prints them:** the gate's reasons and the tamper
      messages are lowercase fragments; `repo_checks` writes sentences with advice.
- [ ] **The driver acts on `Built::LabelWithoutMerge`** (exit 3), and on questions 24 and 25 once
      the owner rules ([10](../docs/10-open-questions.md)).

## For the plan that writes `doctor` (plan 4)

- [ ] **`doctor` warns when the `pull_request` rule requires approving reviews**
      (`required_approving_review_count` above 0): the driver's merge would fail forever.

## For the owner's review

- [ ] **Question 24:** links to folders and protected submodules in the tamper check
      ([10](../docs/10-open-questions.md)).
- [ ] **Question 25:** which GitHub account holds each token ([10](../docs/10-open-questions.md)).

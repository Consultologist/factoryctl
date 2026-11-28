# Carried from plan 2 (2026-11-23)

What plan 2 (the GitHub client, the gate, the "built" check, the repository checks and the tamper
check) leaves for later plans. Each item says where it lands. When the `factoryctl` repository is on
GitHub, each item becomes an issue there and this file is deleted.

## For the plans that write the driver and the session service (plans 3a and 3b)

Plan 3 is split (decided 2026-11-23): **3a** the driver and the commands, tested on the laptop
against a fake session service; **3b** the session service and its root step, tested in a container.
Each item names the one that takes it.

- [x] (3b) **The root step refuses instruction files above the checkout:** a `CLAUDE.md`,
      `CLAUDE.local.md` or `.claude/` in any folder above the checkout and the worktrees folder, up
      to `/` ([06, layer 6](../docs/06-safety.md#6-the-tamper-check-before-every-session)). Done in
      3b (the build user's own `~/.claude` is skipped at the home folder).
- [x] (3a) **A merge that may have happened:** when the merge call fails without an answer (the PUT
      timed out), the gate reports `NotYet`, though GitHub may have merged. Before starting another
      session after a `NotYet` that followed a PUT, check `merged_area_pr`, or give the gate a
      `MergeUncertain` outcome.
- [x] (3a) **Config validation refuses `worktrees` inside `checkout`:** the tamper walk would read a
      worktree as part of the checkout, and its protected files would fail the check.
- [x] (3a) **One style for messages before `run` prints them:** the gate's reasons and the tamper
      messages are lowercase fragments; `repo_checks` writes sentences with advice. Settled as a
      rule in [04](../docs/04-commands.md#factoryctl-events-build): event `detail` texts are short
      lowercase fragments, messages printed to a terminal are sentences that say what to do; the
      existing texts are not all rewritten to it yet.
      Done (plan 4d: Task 10). The gate's and the tamper check's terminal texts are sentences that say what to do; event `detail` texts stay fragments.
- [x] (3a) **The driver acts on `Built::LabelWithoutMerge`** (exit 3).
- [x] (3a) **A ruling holds the merge, then starts a session:** when the gate answers `NotYet` because
      of an owner comment newer than the last session's start, the driver starts another session
      (which reads it), never stops; a table row for it in the driver's tests
      ([06, layer 3](../docs/06-safety.md#3-the-gate-factoryctl);
      `TODO/2026-11-23-check-github-proposal.md`, item 3).
- [x] (3a) **`format = 1` in each build's config**, refused if missing or another number, so a v2
      config is never misread ([v2](v2/2026-11-23-v2-plan.md), seam 1).
- [x] (3b) **The session service's user stays a setting of the service**, not baked into the request or
      the code, so a later role user is one more service ([v2](v2/2026-11-23-v2-plan.md), seam 3).
      Done in 3b: the rendered unit's `User=` is the config's `build_user`; the request names none.
- [x] (3a) **`events` and `status --json`** (decided 2026-11-23): the driver's log as a versioned JSON event
      stream for integration adapters ([04](../docs/04-commands.md#factoryctl-events-build)).
      No integration in the core; `doctor` (plan 4) checks that no multiplexer runs as the build user
      and the build user cannot open the driver user's multiplexer sockets
      ([06](../docs/06-safety.md#1-two-users-the-driver-and-the-sessions)).
- [ ] (after 3a, outside the core) **A herdr adapter** (optional, outside the core): a herdr plugin for the driver user that
      reads `events` and shows each running area as an agent
      ([04](../docs/04-commands.md#integrations)).
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md). It goes to `TODO/v2/network-limits.md`.
- [x] (3a) **The standard options** ([04](../docs/04-commands.md#standard-options)): `-V`/`--version` and
      `version [--json]`, `--json` on `status`, `list` and `version`, `--color` and `NO_COLOR`, exit 2
      for a usage error and 1 for a failure.
- [x] (3a) **`status` and `rulings`** ([04](../docs/04-commands.md)): build both from plan 2's lookups
      and the driver's state; `rulings` uses `owner_comment_since`'s rule (`updated_at` against the
      session's start).
- [x] (3a) **`[tamper]` in the config** (question 24, decided): `folder_links` (`"inside-checkout"` or
      `"refuse"`) and `submodules` (`"refuse"`), both required; build `"inside-checkout"` in the
      tamper check with table tests (a link to a folder in the checkout passes; one whose path is
      protected, whose target is in a `.git` or outside the checkout, or under which a root-anchored
      pattern lies, fails), and log each link accepted
      ([05](../docs/05-configuration.md#tamper)).
- [x] (3a) **The tokens are machine accounts** (question 25, decided): `run` refuses a driver token
      whose login (`GET /user`) is `[gate] owner`.

## For the plan that writes `doctor` (plan 4a; `setup` is 4c)

- [x] **`doctor` warns when the `pull_request` rule requires approving reviews**
      (`required_approving_review_count` above 0): the driver's merge would fail forever. Done
      (plan 4a): `approving reviews`, a warning, on the base and the integration branch.
- [x] **`doctor` checks the build user cannot write under `/usr` or `/opt`:** the tamper check
      accepts links to files there. Done (plan 4a, ruling R4): `system folders`, on the folders
      where a planted file matters, not a walk of the whole tree.
- [x] **`doctor` refuses a driver token whose login is `[gate] owner`** (question 25). Done (plan
      4a): `run`'s `token owner` row.
- [x] **`info` with `doctor`** (plan 4a): `factoryctl info [<build>] [--json]` reports what is
      installed and where, sharing `doctor`'s probes for versions and paths
      ([04](../docs/04-commands.md#factoryctl-info-build---json)).
- [x] **No workflow grants `checks: write`, `doctor`'s half** (tested 2026-11-23: a workflow's
      token can post a run under a required check's name): `doctor` warns when the repository's
      default workflow permissions are read and write, or a workflow on the base branch grants
      `checks: write` (plan 4a: `workflow permissions` and `checks: write`).
- [x] (4c) **No workflow grants `checks: write`, `setup`'s half:** `setup` prints the step. Done (plan 4c: step 14, GitHub: <owner>/<repo>).

## For the owner

- [ ] **Create the two machine accounts** and their tokens (question 25), and move the signing key
      to the account that pushes ([07](../docs/07-build-server.md)).
      Kept: see the 4d note (TODO/2026-11-27-plan-4d-carried.md).

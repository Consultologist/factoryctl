//! Running the gate: gather the facts from GitHub, wait for the checks, apply [`decide`], and
//! merge exactly the head that was checked.
//!
//! This is the only code in factoryctl that merges. It never merges on doubt. A GitHub read error
//! or unreadable answer is read again at the next poll, within the same `check_minutes`; when the
//! **last** poll's read fails at the end of `check_minutes`, the owner is needed
//! (`github_error`), even if earlier polls read. A PR that changed between the check and
//! the merge is `NotYet`. A merge call that fails is read by [`merge_failed`] (0.2.0, Task 15):
//! its result unknown, refused, or a moved head; one that answers without `"merged": true`
//! needs the owner. A read that failed on an outage at the last poll is `Unreachable`, for the
//! driver's capped wait. A merge is attempted at most once per pass.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use time::OffsetDateTime;

use super::changed::{changed_paths, merge_base};
use super::commits::{CommitsProblem, Squashed, protected_commits, squashed_names, tree_cut_short};
use super::links::{link_out_detail, links_out};
use super::pins::{Pin, PinProblem, moved_pins};
use super::{GateFacts, GateStep, PlanRead, Rulings, decide, plan_read, rulings_of};
use crate::config::{BuildConfig, MergeMethod};
use crate::events::{OwnerReason, WaitReason};
use crate::github::area::{
    AreaIssue, PrDetail, area_branch, area_issues, area_pr, check_runs, has_label, pr_detail,
};
use crate::github::comments::{IssueLook, look};
use crate::github::{Gh, Method};
use crate::protected::Protected;
use crate::session::{Interrupt, WATCH_EVERY};
use crate::state::StatePaths;
use crate::state::comments::AreaRecord;
use crate::tamper::{TRUNCATED, Tree, branch_head, commit_tree, head_commit, is_commit};

/// The time between two reads of the check runs (M39's).
const POLL: Duration = Duration::from_secs(60);

/// How many times a change to the owner's comments that may be GitHub's late answer (a comment
/// missing, a change with no edit, the issue in doubt) is read again, a poll apart, before the
/// gate stops for the owner.
const REREADS: u32 = 2;

/// The time, and waiting. Tests use a clock whose `sleep` advances `now`.
pub trait Clock {
    fn now(&self) -> OffsetDateTime;
    /// Time on a clock that never goes back nor jumps (0.2.0, Task 11): how long a session took
    /// is told by it, never by `now`, which the wall clock's changes move.
    fn monotonic(&self) -> Duration;
    fn sleep(&self, d: Duration);
    /// Whether the run is to end now (`stop abort`, a signal). Every waiting loop asks after
    /// each sleep and returns at once when it is `Some`. A clock that is not watched: never.
    fn interrupted(&self) -> Option<Interrupt> {
        None
    }
}

/// A clock that looks at `watch` while it waits: `sleep` sleeps `inner` in slices of at most
/// [`WATCH_EVERY`] and returns early once `watch()` is `Some`; `interrupted` is `watch()`. The
/// driver's clock in a real run, so an `abort` or a signal acts within `WATCH_EVERY` in any wait.
pub struct WatchedClock<'a> {
    pub inner: &'a dyn Clock,
    pub watch: &'a dyn Fn() -> Option<Interrupt>,
}

impl Clock for WatchedClock<'_> {
    fn now(&self) -> OffsetDateTime {
        self.inner.now()
    }

    fn monotonic(&self) -> Duration {
        self.inner.monotonic()
    }

    fn sleep(&self, d: Duration) {
        let mut left = d;
        while !left.is_zero() {
            if (self.watch)().is_some() {
                return;
            }
            let slice = left.min(WATCH_EVERY);
            self.inner.sleep(slice);
            left -= slice;
        }
    }

    fn interrupted(&self) -> Option<Interrupt> {
        (self.watch)()
    }
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }

    fn monotonic(&self) -> Duration {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed()
    }

    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// What the gate did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    /// PR `pr` was merged at head `head_sha` (the head that was checked), as merge commit
    /// `merge_sha` (GitHub's answer), moving the submodule pins `pins` (0.3.0, #66). `squashed`
    /// (0.3.0, #100): the changes of its own commits that put back what they changed, for which it
    /// was merged with a squash; empty for a merge with `merge_method`.
    Merged {
        pr: u64,
        merge_sha: String,
        head_sha: String,
        pins: Vec<Pin>,
        squashed: Vec<Squashed>,
    },
    /// Not merged now: another session.
    NotYet(WaitReason, String),
    /// Stop: the owner is needed.
    NeedsOwner(OwnerReason, String),
    /// GitHub could not be reached, or was busy, at the last poll of `check_minutes` (0.2.0,
    /// Task 15): nothing was merged; the driver waits it out within the area's cap.
    Unreachable(String),
    /// The merge call of PR `pr` at `head_sha` failed as unreachable or busy, or timed out: its
    /// result is unknown (the gate_waiting reason `merge_unknown`). Never sent again as it is:
    /// the driver waits, reads the PR, and the gate makes every check again before any new
    /// merge call. `squashed` as in [`GateOutcome::Merged`]: what a merge found afterwards
    /// squashed.
    MergeUnknown {
        pr: u64,
        head_sha: String,
        detail: String,
        squashed: Vec<Squashed>,
    },
    /// The merge call was refused because the head moved (a 409, `Head branch was modified`):
    /// the gate's `changed`, and one fresh pass, not a session.
    MovedAtMerge(String),
    /// GitHub refused the merge of PR `pr` at `head_sha` (a 405, a 409 that is not a moved
    /// head, another status): one fresh pass follows; the same head refused again stops the run
    /// (`merge_refused`).
    MergeRefused {
        pr: u64,
        head_sha: String,
        detail: String,
    },
}

/// A failed read of the gate's facts: what was being read, and whether it is waited out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFail {
    pub text: String,
    pub waits: bool,
}

impl ReadFail {
    /// `what` failed with `e`.
    pub(crate) fn of(what: String, e: &crate::github::GhError) -> ReadFail {
        ReadFail {
            text: format!("{what}: {e}"),
            waits: e.kind.waits(),
        }
    }

    /// A failure that never waits (an answer that is not the one asked for).
    pub(crate) fn other(text: String) -> ReadFail {
        ReadFail { text, waits: false }
    }
}

/// Runs the gate for `area`, against `record`, what the driver knows of the owner's comments on
/// the area's issue: it merges only when every owner comment is the same as one marked read. It
/// reads the comments itself on every poll and never writes the record. With approved plans, it
/// merges only when the state in `paths` says that a session read the plan approved now.
pub fn run_gate(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    protected: &Protected,
    area: &str,
    record: &AreaRecord,
    paths: &StatePaths,
) -> GateOutcome {
    let limit = time::Duration::minutes(i64::from(cfg.gate.check_minutes));
    let t0 = clock.now();
    let mut rereads = 0;
    // Each commit's tree, read once across the polls: a commit's tree never changes.
    let mut trees = Trees::default();
    loop {
        // The facts are gathered fresh each time, so a moved head is read at its new SHA. `t0`
        // stays: a head that keeps moving, like checks that never finish, ends in `NotYet`.
        let waiting = match gather(gh, cfg, area, record, paths, &mut trees) {
            Err(read) => Waiting::Read(read),
            Ok(Pass::Moved(n)) => Waiting::Gate(
                WaitReason::Changed,
                format!(
                    "PR #{n} kept changing while the gate was reading it for {}m",
                    cfg.gate.check_minutes
                ),
            ),
            // A tree GitHub cut short: reading it again would not make it whole.
            Ok(Pass::Stop(reason, text)) => return GateOutcome::NeedsOwner(reason, text),
            Ok(Pass::Read(facts)) => match decide(&facts, &cfg.gate, &cfg.labels, protected) {
                GateStep::Merge { pr, sha } => {
                    match last_checks(gh, cfg, protected, area, paths, &facts, (pr, &sha)) {
                        Ok(outcome) => return outcome,
                        // A read that failed, the re-read before the merge too: nothing was
                        // merged, read again at the next poll; an outage is waited out.
                        Err(read) => Waiting::Read(read),
                    }
                }
                GateStep::NotYet(r, s) => return GateOutcome::NotYet(r, s),
                // A change GitHub may only be late to show: everything is gathered afresh at the
                // next poll, twice, before it stops.
                GateStep::NeedsOwner(OwnerReason::CommentsChanged, s)
                    if matches!(facts.rulings, Rulings::Changed { rereads: true, .. })
                        && rereads < REREADS =>
                {
                    rereads += 1;
                    Waiting::Changed(s)
                }
                GateStep::NeedsOwner(r, s) => return GateOutcome::NeedsOwner(r, s),
                GateStep::WaitForChecks(_) => {
                    let n = facts.pr.as_ref().map_or(0, |p| p.number);
                    Waiting::Gate(
                        WaitReason::Checks,
                        format!(
                            "checks on PR #{n} did not finish in {}m",
                            cfg.gate.check_minutes
                        ),
                    )
                }
            },
        };
        if clock.now() - t0 >= limit {
            return waiting.outcome();
        }
        clock.sleep(POLL);
        // Interrupted during the wait: the outcome the wait has so far, as if the time ran out.
        // An interrupted re-read is its own result: no stop for the owner, the run obeys the
        // interrupt.
        if clock.interrupted().is_some() {
            if let Waiting::Changed(s) = waiting {
                return GateOutcome::NotYet(
                    WaitReason::RulingUnread,
                    format!("interrupted while reading the owner's comments again: {s}"),
                );
            }
            return waiting.outcome();
        }
    }
}

/// The last checks of PR `n` at `sha`, each made only when every check before it would merge, so no
/// pass that waits reads its commits' trees nor its pins (0.3.0, plan 3): the links it adds (#101),
/// judged in the head's tree [`gather`] read, then its own commits (#100, not with
/// `merge_method = "squash"`), then the submodule pins it moves (#65, #66), then the merge, with a
/// squash when one of its commits changed what the net change does not show. [`gather`] reads the
/// head's and the merge base's trees once per commit id across the polls (0.5.0, #83); the commits'
/// check and the pins' check read the trees they need themselves, the head's among them, on each
/// pass that reaches them. `Err` is a read that failed: nothing was merged.
fn last_checks(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    protected: &Protected,
    area: &str,
    paths: &StatePaths,
    facts: &GateFacts,
    (n, sha): (u64, &str),
) -> Result<GateOutcome, ReadFail> {
    let out = match links_out(gh, cfg, protected, sha, &facts.head_tree, &facts.changed) {
        Ok(out) => out,
        Err(CommitsProblem::Stop(reason, text)) => {
            return Ok(GateOutcome::NeedsOwner(reason, format!("PR #{n}: {text}")));
        }
        Err(CommitsProblem::Read(read)) => return Err(read),
    };
    if !out.is_empty() {
        return Ok(GateOutcome::NeedsOwner(
            OwnerReason::LinkOut,
            link_out_detail(n, &out),
        ));
    }
    let squashed = if cfg.gate.merge_method == MergeMethod::Squash {
        Vec::new()
    } else {
        match protected_commits(gh, cfg, protected, sha) {
            Ok(squashed) => squashed,
            Err(CommitsProblem::Stop(reason, text)) => {
                return Ok(GateOutcome::NeedsOwner(reason, format!("PR #{n}: {text}")));
            }
            Err(CommitsProblem::Read(read)) => return Err(read),
        }
    };
    let pins = match moved_pins(gh, cfg, sha) {
        Ok(pins) => pins,
        Err(PinProblem::Stop(text)) => {
            return Ok(GateOutcome::NeedsOwner(
                OwnerReason::SubmodulePin,
                format!("PR #{n}: {text}"),
            ));
        }
        Err(PinProblem::Read(read)) => return Err(read),
        Err(PinProblem::Short(text)) => {
            return Ok(GateOutcome::NeedsOwner(
                OwnerReason::CommitListShort,
                format!("PR #{n}: {text}"),
            ));
        }
    };
    merge(
        gh,
        cfg,
        area,
        paths,
        facts,
        (n, sha),
        Carried { pins, squashed },
    )
}

/// What a merge carries to its outcome: the submodule pins it moves, and the changes of its own
/// commits for which it is a squash.
struct Carried {
    pins: Vec<Pin>,
    squashed: Vec<Squashed>,
}

/// Why the gate is still waiting when a poll ends.
enum Waiting {
    /// The gate's own wait (checks running, a moving head): `NotYet` when the time runs out.
    Gate(WaitReason, String),
    /// A GitHub read failed (the text names it): when the time runs out, the owner is needed,
    /// or, for an outage, the driver's capped wait.
    Read(ReadFail),
    /// The owner's comments changed in a way read again before it stops (`comments_changed`).
    Changed(String),
}

impl Waiting {
    /// The gate's outcome when it stops waiting.
    fn outcome(self) -> GateOutcome {
        match self {
            Waiting::Gate(reason, text) => GateOutcome::NotYet(reason, text),
            Waiting::Read(read) if read.waits => GateOutcome::Unreachable(read.text),
            Waiting::Read(read) => GateOutcome::NeedsOwner(OwnerReason::GithubError, read.text),
            Waiting::Changed(text) => GateOutcome::NeedsOwner(OwnerReason::CommentsChanged, text),
        }
    }
}

/// One gathering pass.
enum Pass {
    /// Every fact, all read for one head.
    Read(Box<GateFacts>),
    /// PR `n` changed between the two reads of its detail: the facts may mix two heads.
    Moved(u64),
    /// The owner is needed at once: a tree GitHub cut short (`commit_list_short`), which no
    /// later poll would read whole.
    Stop(OwnerReason, String),
}

/// The trees read so far, by commit id (0.5.0, #83): a commit's tree never changes, so each is read
/// from GitHub once in a run of the gate, however many polls and heads it reads.
#[derive(Default)]
struct Trees(HashMap<String, Rc<Tree>>);

/// Why a tree was not read.
enum TreeFail {
    /// GitHub cut it short: the owner is needed (`commit_list_short`); the stop's text.
    Short(String),
    /// A read that failed: read again at the next poll; an outage is waited out.
    Read(ReadFail),
}

impl From<ReadFail> for TreeFail {
    fn from(read: ReadFail) -> Self {
        TreeFail::Read(read)
    }
}

impl Trees {
    /// The tree of `commit`, read from GitHub only the first time. `what` names it for a tree cut
    /// short, as [`tree_cut_short`] words it; `read` names it for a read that failed.
    fn of(
        &mut self,
        gh: &dyn Gh,
        repo: &str,
        commit: &str,
        (what, read): (&str, &str),
    ) -> Result<Rc<Tree>, TreeFail> {
        if let Some(tree) = self.0.get(commit) {
            return Ok(Rc::clone(tree));
        }
        let tree = Rc::new(commit_tree(gh, repo, commit).map_err(|(text, waits)| {
            if text.contains(TRUNCATED) {
                match tree_cut_short(what) {
                    CommitsProblem::Stop(_, text) => TreeFail::Short(text),
                    CommitsProblem::Read(read) => TreeFail::Read(read),
                }
            } else {
                TreeFail::Read(ReadFail {
                    text: format!("{read}: {text}"),
                    waits,
                })
            }
        })?);
        self.0.insert(commit.to_string(), Rc::clone(&tree));
        Ok(tree)
    }
}

/// Reads PR `n`'s detail; an answer for another PR is an error.
fn read_detail(gh: &dyn Gh, cfg: &BuildConfig, n: u64) -> Result<PrDetail, ReadFail> {
    let pr = pr_detail(gh, cfg, n).map_err(|e| ReadFail::of(format!("reading PR #{n}"), &e))?;
    if pr.number != n {
        return Err(ReadFail::other(format!(
            "reading PR #{n}: GitHub answered PR #{}",
            pr.number
        )));
    }
    Ok(pr)
}

/// Reads every fact `decide` needs. What the PR changes is the head's tree against its merge base's
/// with the integration branch's newest commit (0.5.0, #83): the merge base is read at every pass,
/// the trees from `trees`, once per commit id, which never changes. The comments are read per PR,
/// not per head, so the detail is read before and after them: only if both reads agree are the
/// facts one head's. The expected base and head come from the config, never from the PR. An error
/// names what was being read; a tree GitHub cut short is a [`Pass::Stop`].
fn gather(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    area: &str,
    record: &AreaRecord,
    paths: &StatePaths,
    trees: &mut Trees,
) -> Result<Pass, ReadFail> {
    let mut facts = GateFacts {
        pr: None,
        changed: Vec::new(),
        head_tree: Tree::new(),
        runs: Vec::new(),
        runs_total: 0,
        rulings: Rulings::Read,
        issue: None,
        plan: plan_read(cfg, paths, area),
        expected_base: cfg.integration_branch.clone(),
        expected_head: area_branch(cfg, area),
    };
    let Some(found) = area_pr(gh, cfg, area)
        .map_err(|e| ReadFail::of(format!("finding the PR of area {area}"), &e))?
    else {
        return Ok(Pass::Read(Box::new(facts)));
    };
    let n = found.number;
    let pr = read_detail(gh, cfg, n)?;
    let (base, head) = match changes(gh, cfg, n, &pr.head_sha, trees) {
        Ok(both) => both,
        Err(TreeFail::Short(text)) => return Ok(Pass::Stop(OwnerReason::CommitListShort, text)),
        Err(TreeFail::Read(read)) => return Err(read),
    };
    facts.changed = changed_paths(&base, &head);
    facts.head_tree = (*head).clone();
    let runs = check_runs(gh, cfg, &pr.head_sha).map_err(|e| {
        ReadFail::of(
            format!("reading the check runs of PR #{n} at {}", pr.head_sha),
            &e,
        )
    })?;
    facts.runs = runs.runs;
    facts.runs_total = runs.total;
    (facts.rulings, facts.issue) = read_rulings(gh, cfg, area, record)?;
    let after = read_detail(gh, cfg, n)?;
    if !unchanged(&pr, &after, &pr.head_sha) {
        return Ok(Pass::Moved(n));
    }
    facts.pr = Some(pr);
    Ok(Pass::Read(Box::new(facts)))
}

/// The trees of PR `n`'s merge base with the integration branch's newest commit, and of its head
/// `head`, for what it changes. A read that fails, or an answer without a commit id, is an error:
/// never "nothing changed"; so is a tree GitHub cut short, which stops.
fn changes(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    n: u64,
    head: &str,
    trees: &mut Trees,
) -> Result<(Rc<Tree>, Rc<Tree>), TreeFail> {
    let (repo, branch) = (&cfg.repository, &cfg.integration_branch);
    // The head goes into paths and is the cache's key: anything but a commit id is not used.
    if !is_commit(head) {
        let text = format!("PR #{n}: GitHub gave its head as {head:?}, not a commit id");
        return Err(ReadFail::other(text).into());
    }
    let answer = branch_head(gh, repo, branch).map_err(|e| {
        ReadFail::of(
            format!("reading branch {branch}, for the paths PR #{n} changes"),
            &e,
        )
    })?;
    let newest = head_commit(branch, &answer).map_err(ReadFail::other)?;
    let base = merge_base(gh, repo, &newest, head).map_err(|read| ReadFail {
        text: format!("PR #{n}: {}", read.text),
        waits: read.waits,
    })?;
    let base_tree = trees.of(
        gh,
        repo,
        &base,
        (
            &format!("the merge base {base} of PR #{n}"),
            &format!("reading the tree of the merge base {base} of PR #{n}"),
        ),
    )?;
    let head_tree = trees
        .of(
            gh,
            repo,
            head,
            (
                &format!("PR head {head}, for the files it changes"),
                &format!("reading the tree of PR #{n}'s head {head}"),
            ),
        )
        .map_err(|fail| match fail {
            TreeFail::Short(text) => TreeFail::Short(format!("PR #{n}: {text}")),
            read => read,
        })?;
    Ok((base_tree, head_tree))
}

/// The owner's comments on the area's issue against `record`, read now: the area's issues, then
/// the comments of the one there is (none: nothing to read). The one issue is returned too, for
/// its labels.
pub fn read_rulings(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    area: &str,
    record: &AreaRecord,
) -> Result<(Rulings, Option<AreaIssue>), ReadFail> {
    let issues = area_issues(gh, cfg, area)
        .map_err(|e| ReadFail::of(format!("finding the issue of area {area}"), &e))?;
    let now = match issues.as_slice() {
        [one] => look(gh, cfg, one.number).map_err(|e| {
            ReadFail::of(format!("reading the comments on issue #{}", one.number), &e)
        })?,
        _ => IssueLook::default(),
    };
    let rulings = rulings_of(record, &issues, &now, &cfg.gate.owner);
    let one = <[AreaIssue; 1]>::try_from(issues).ok().map(|[one]| one);
    Ok((rulings, one))
}

/// Merges PR `n` at `sha`, once, with `[gate] merge_method`, or with a squash when `carried` holds
/// changes of its own commits; `carried` goes to the outcome. The PR is
/// read again first: if its head or branches moved since the facts were read, or it became a draft
/// or was labelled needs-decision, nothing is merged. The plan read is looked at again too, in the
/// state files as they are then. If GitHub's read fails, nothing is merged either and the error is
/// returned, for the caller to read again at the next poll.
fn merge(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    area: &str,
    paths: &StatePaths,
    facts: &GateFacts,
    (n, sha): (u64, &str),
    carried: Carried,
) -> Result<GateOutcome, ReadFail> {
    // Unreachable: `decide` returns `Merge` only with a PR read. Never merged; the owner looks.
    let Some(approved) = &facts.pr else {
        return Ok(GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            format!("PR #{n} was to be merged, but it was not read"),
        ));
    };
    let now = read_detail(gh, cfg, n)?;
    let plan = plan_read(cfg, paths, area);
    let method = if carried.squashed.is_empty() {
        cfg.gate.merge_method.as_str()
    } else {
        MergeMethod::Squash.as_str()
    };
    Ok(merge_checked(
        gh,
        cfg,
        (approved, &now),
        plan,
        (n, sha),
        method,
        carried,
    ))
}

/// The merge with `method`, after the re-read `now` of PR `n`, approved as `approved` at `sha`,
/// and of whether the area's plan was read; `carried` goes to the outcome of a merge. A squash the
/// gate needed for `carried.squashed` that GitHub refuses stops at once, naming them: another pass
/// would only squash again, and nothing is merged another way.
fn merge_checked(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    (approved, now): (&PrDetail, &PrDetail),
    plan: PlanRead,
    (n, sha): (u64, &str),
    method: &str,
    carried: Carried,
) -> GateOutcome {
    let Carried { pins, squashed } = carried;
    if !unchanged(approved, now, sha) {
        return GateOutcome::NotYet(
            WaitReason::Changed,
            format!("PR #{n} changed while the gate was checking it"),
        );
    }
    // decide's draft rule and its needs-decision rule for the pull request, on what GitHub says
    // now (the issue's label is decide's alone: the issue is not read again here).
    if now.draft {
        return GateOutcome::NotYet(WaitReason::Draft, format!("PR #{n} is still a draft"));
    }
    if has_label(&now.labels, &cfg.labels.needs_decision) {
        return GateOutcome::NeedsOwner(
            OwnerReason::NeedsDecision,
            format!("PR #{n} is labelled {}", cfg.labels.needs_decision),
        );
    }
    match plan {
        PlanRead::Yes => {}
        PlanRead::No(text) => return GateOutcome::NotYet(WaitReason::PlanUnread, text),
        PlanRead::Unknown(text) => return GateOutcome::NeedsOwner(OwnerReason::Config, text),
    }
    let path = format!("repos/{}/pulls/{n}/merge", cfg.repository);
    let fields = [("merge_method", method), ("sha", sha)];
    match gh.call(Method::Put, &path, &fields) {
        Ok(answer) if answer.get("merged").and_then(|m| m.as_bool()) == Some(true) => {
            match answer
                .get("sha")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                Some(merge_sha) => match merged_into(gh, cfg, n) {
                    MergedInto::Integration => GateOutcome::Merged {
                        pr: n,
                        merge_sha: merge_sha.to_string(),
                        head_sha: sha.to_string(),
                        pins,
                        squashed,
                    },
                    MergedInto::Elsewhere(base) => GateOutcome::NeedsOwner(
                        OwnerReason::MergedElsewhere,
                        merged_elsewhere(n, sha, merge_sha, &base, &cfg.integration_branch),
                    ),
                    MergedInto::Unread(why) => GateOutcome::NeedsOwner(
                        OwnerReason::GithubError,
                        format!(
                            "PR #{n} was merged at head {sha} as {merge_sha}, but reading it \
                             again to see which branch it went into failed ({why}): look at the \
                             PR on GitHub; a run marks the area built only from a pull request \
                             merged into {}",
                            cfg.integration_branch
                        ),
                    ),
                },
                // Merged, but not said as what: never filled with a guess. The next run finds
                // the PR merged and marks it from its `merge_commit_sha`.
                None => GateOutcome::NeedsOwner(
                    OwnerReason::GithubError,
                    format!(
                        "PR #{n} was merged at head {sha}, but GitHub's answer named no merge \
                         commit; run again to mark it built"
                    ),
                ),
            }
        }
        // An answer that does not say what happened: whether it merged is not known, and it is
        // never sent again blindly. The owner looks (a next run finds a merged PR and marks it).
        Ok(_) => GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            format!(
                "merging PR #{n} at head {sha}: GitHub's answer did not say \"merged\": true, so \
                 whether it merged is not known; look at the PR, then run again"
            ),
        ),
        Err(e) => match merge_failed(n, sha, &e) {
            GateOutcome::MergeRefused { detail, .. } if !squashed.is_empty() => {
                GateOutcome::NeedsOwner(
                    OwnerReason::MergeRefused,
                    format!(
                        "{detail}; the gate merges PR #{n} only with a squash, since its own \
                         commits change what its net change does not show: {}",
                        squashed_names(&squashed)
                    ),
                )
            }
            GateOutcome::MergeUnknown {
                pr,
                head_sha,
                detail,
                ..
            } => GateOutcome::MergeUnknown {
                pr,
                head_sha,
                detail,
                squashed,
            },
            other => other,
        },
    }
}

/// The gate's outcome for a merge call of PR `n` at `sha` that failed with `e` (0.2.0, Task 15;
/// decisions 12 and 18): an outage or a time limit leaves the result unknown (`MergeUnknown`); a
/// refused login stops at once; a 409 for a moved head is `changed`; anything else is
/// `MergeRefused`, with GitHub's message escaped.
pub fn merge_failed(n: u64, sha: &str, e: &crate::github::GhError) -> GateOutcome {
    use crate::github::GhErrorKind;
    let said = shown_message(&e.message);
    let status = e.status.map(|s| format!(" (HTTP {s})")).unwrap_or_default();
    match e.kind {
        GhErrorKind::Unreachable | GhErrorKind::Busy => GateOutcome::MergeUnknown {
            pr: n,
            head_sha: sha.to_string(),
            detail: format!(
                "merging PR #{n} at head {sha} failed on GitHub's side, so whether it merged is \
                 not known{status}: {said}"
            ),
            squashed: Vec::new(),
        },
        GhErrorKind::Rejected => GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            format!("merging PR #{n} at head {sha} was refused{status}: {said}"),
        ),
        GhErrorKind::Other
            if e.status == Some(409) && e.message.contains("Head branch was modified") =>
        {
            GateOutcome::MovedAtMerge(format!(
                "PR #{n} changed as it was being merged at head {sha}{status}: {said}"
            ))
        }
        GhErrorKind::Other => GateOutcome::MergeRefused {
            pr: n,
            head_sha: sha.to_string(),
            detail: format!("GitHub refused to merge PR #{n} at head {sha}{status}: {said}"),
        },
    }
}

/// Where a merged pull request went, read after GitHub said it merged (final review I3, ruling
/// R36). GitHub's merge call pins the head (`sha`), never the base: a pull request retargeted in
/// the time between the gate's last read and its merge call is merged into its new base.
enum MergedInto {
    /// Its base is the integration branch, as the gate checked.
    Integration,
    /// Its base is this other branch.
    Elsewhere(String),
    /// It could not be read: why.
    Unread(String),
}

/// Reads PR `n` once more, after its merge, for its base.
fn merged_into(gh: &dyn Gh, cfg: &BuildConfig, n: u64) -> MergedInto {
    match read_detail(gh, cfg, n) {
        Ok(pr) if pr.base == cfg.integration_branch => MergedInto::Integration,
        Ok(pr) => MergedInto::Elsewhere(pr.base),
        Err(read) => MergedInto::Unread(read.text),
    }
}

/// The detail of a merge that went into `base`, not `integration` (`merged_elsewhere`): the area
/// is not marked built, and the owner looks at once.
pub(crate) fn merged_elsewhere(
    n: u64,
    sha: &str,
    merge_sha: &str,
    base: &str,
    integration: &str,
) -> String {
    format!(
        "PR #{n} was merged at head {sha} as {merge_sha} into {}, not into the integration branch \
         {integration}: it was retargeted after the gate's last read; the area is not marked built",
        shown_message(base)
    )
}

/// GitHub's message as it may be shown: every control character escaped, at most 300 bytes.
fn shown_message(message: &str) -> String {
    crate::service::shown(message)
}

/// Same head SHA (and that is `sha`), same base, same head branch.
fn unchanged(approved: &PrDetail, now: &PrDetail, sha: &str) -> bool {
    approved.head_sha == sha
        && now.head_sha == sha
        && now.base == approved.base
        && now.head_ref == approved.head_ref
}

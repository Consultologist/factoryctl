//! Running the gate: gather the facts from GitHub, wait for the checks, apply [`decide`], and
//! merge exactly the head that was checked.
//!
//! This is the only code in factoryctl that merges. It never merges on doubt. A GitHub read error
//! or unreadable answer is read again at the next poll, within the same `check_minutes`; when the
//! **last** poll's read fails at the end of `check_minutes`, the owner is needed
//! (`github_error`), even if earlier polls read. A PR that changed between the check and
//! the merge, or a merge call that fails or answers without `"merged": true`, is `NotYet`. A
//! merge is attempted at most once per run.

use std::time::Duration;

use time::OffsetDateTime;

use super::{GateFacts, GateStep, decide};
use crate::config::BuildConfig;
use crate::events::{OwnerReason, WaitReason};
use crate::github::area::{
    PrDetail, area_branch, area_pr, check_runs, owner_comment_since, pr_detail, pr_files,
};
use crate::github::{Gh, Method};
use crate::protected::Protected;
use crate::session::{Interrupt, WATCH_EVERY};

/// The time between two reads of the check runs (M39's).
const POLL: Duration = Duration::from_secs(60);

/// The time, and waiting. Tests use a clock whose `sleep` advances `now`.
pub trait Clock {
    fn now(&self) -> OffsetDateTime;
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

    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// What the gate did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    /// PR `pr` was merged at head `head_sha` (the head that was checked), as merge commit
    /// `merge_sha` (GitHub's answer).
    Merged {
        pr: u64,
        merge_sha: String,
        head_sha: String,
    },
    /// Not merged now: another session.
    NotYet(WaitReason, String),
    /// Stop: the owner is needed.
    NeedsOwner(OwnerReason, String),
}

/// Runs the gate for `area`, whose issue is `issue`, after a session that started at
/// `session_started`.
pub fn run_gate(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    protected: &Protected,
    area: &str,
    issue: u64,
    session_started: OffsetDateTime,
) -> GateOutcome {
    let limit = time::Duration::minutes(i64::from(cfg.gate.check_minutes));
    let t0 = clock.now();
    loop {
        // The facts are gathered fresh each time, so a moved head is read at its new SHA. `t0`
        // stays: a head that keeps moving, like checks that never finish, ends in `NotYet`.
        let waiting = match gather(gh, cfg, area, issue, session_started) {
            Err(read) => Waiting::Read(read),
            Ok(Pass::Moved(n)) => Waiting::Gate(
                WaitReason::Changed,
                format!(
                    "PR #{n} kept changing while the gate was reading it for {}m",
                    cfg.gate.check_minutes
                ),
            ),
            Ok(Pass::Read(facts)) => match decide(&facts, &cfg.gate, &cfg.labels, protected) {
                GateStep::Merge { pr, sha } => match merge(gh, cfg, &facts, pr, &sha) {
                    Ok(outcome) => return outcome,
                    // The re-read before the merge failed: nothing was merged, read again.
                    Err(read) => Waiting::Read(read),
                },
                GateStep::NotYet(r, s) => return GateOutcome::NotYet(r, s),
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
        if clock.interrupted().is_some() {
            return waiting.outcome();
        }
    }
}

/// Why the gate is still waiting when a poll ends.
enum Waiting {
    /// The gate's own wait (checks running, a moving head): `NotYet` when the time runs out.
    Gate(WaitReason, String),
    /// A GitHub read failed (the text names it): the owner is needed when the time runs out.
    Read(String),
}

impl Waiting {
    /// The gate's outcome when it stops waiting.
    fn outcome(self) -> GateOutcome {
        match self {
            Waiting::Gate(reason, text) => GateOutcome::NotYet(reason, text),
            Waiting::Read(read) => GateOutcome::NeedsOwner(OwnerReason::GithubError, read),
        }
    }
}

/// One gathering pass.
enum Pass {
    /// Every fact, all read for one head.
    Read(Box<GateFacts>),
    /// PR `n` changed between the two reads of its detail: the facts may mix two heads.
    Moved(u64),
}

/// Reads PR `n`'s detail; an answer for another PR is an error.
fn read_detail(gh: &dyn Gh, cfg: &BuildConfig, n: u64) -> Result<PrDetail, String> {
    let pr = pr_detail(gh, cfg, n).map_err(|e| format!("reading PR #{n}: {e}"))?;
    if pr.number != n {
        return Err(format!(
            "reading PR #{n}: GitHub answered PR #{}",
            pr.number
        ));
    }
    Ok(pr)
}

/// Reads every fact `decide` needs. The files and comments are read per PR, not per head, so the
/// detail is read before and after them: only if both reads agree are the facts one head's. The
/// expected base and head come from the config, never from the PR. An error names what was being
/// read.
fn gather(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    area: &str,
    issue: u64,
    session_started: OffsetDateTime,
) -> Result<Pass, String> {
    let mut facts = GateFacts {
        pr: None,
        files: Vec::new(),
        runs: Vec::new(),
        runs_total: 0,
        newer_owner_comment: false,
        expected_base: cfg.integration_branch.clone(),
        expected_head: area_branch(cfg, area),
    };
    let Some(found) =
        area_pr(gh, cfg, area).map_err(|e| format!("finding the PR of area {area}: {e}"))?
    else {
        return Ok(Pass::Read(Box::new(facts)));
    };
    let n = found.number;
    let pr = read_detail(gh, cfg, n)?;
    facts.files = pr_files(gh, cfg, n).map_err(|e| format!("reading the files of PR #{n}: {e}"))?;
    let runs = check_runs(gh, cfg, &pr.head_sha)
        .map_err(|e| format!("reading the check runs of PR #{n} at {}: {e}", pr.head_sha))?;
    facts.runs = runs.runs;
    facts.runs_total = runs.total;
    facts.newer_owner_comment = owner_comment_since(gh, cfg, issue, session_started)
        .map_err(|e| format!("reading the comments on issue #{issue}: {e}"))?;
    let after = read_detail(gh, cfg, n)?;
    if !unchanged(&pr, &after, &pr.head_sha) {
        return Ok(Pass::Moved(n));
    }
    facts.pr = Some(pr);
    Ok(Pass::Read(Box::new(facts)))
}

/// Merges PR `n` at `sha`, once. The PR is read again first: if its head or branches moved since
/// the facts were read, or it became a draft or was labelled needs-decision, nothing is merged.
/// If that read fails, nothing is merged either and the error is returned, for the caller to read
/// again at the next poll.
fn merge(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    facts: &GateFacts,
    n: u64,
    sha: &str,
) -> Result<GateOutcome, String> {
    // Unreachable: `decide` returns `Merge` only with a PR read. Never merged; the owner looks.
    let Some(approved) = &facts.pr else {
        return Ok(GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            format!("PR #{n} was to be merged, but it was not read"),
        ));
    };
    let now = read_detail(gh, cfg, n)?;
    Ok(merge_checked(gh, cfg, approved, &now, n, sha))
}

/// The merge after the re-read `now` of PR `n`, approved as `approved` at `sha`.
fn merge_checked(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    approved: &PrDetail,
    now: &PrDetail,
    n: u64,
    sha: &str,
) -> GateOutcome {
    if !unchanged(approved, now, sha) {
        return GateOutcome::NotYet(
            WaitReason::Changed,
            format!("PR #{n} changed while the gate was checking it"),
        );
    }
    // decide's draft and needs-decision rules, on what GitHub says now.
    if now.draft {
        return GateOutcome::NotYet(WaitReason::Draft, format!("PR #{n} is still a draft"));
    }
    if now.labels.contains(&cfg.labels.needs_decision) {
        return GateOutcome::NeedsOwner(
            OwnerReason::NeedsDecision,
            format!("PR #{n} is labelled {}", cfg.labels.needs_decision),
        );
    }
    let path = format!("repos/{}/pulls/{n}/merge", cfg.repository);
    let fields = [
        ("merge_method", cfg.gate.merge_method.as_str()),
        ("sha", sha),
    ];
    match gh.call(Method::Put, &path, &fields) {
        Ok(answer) if answer.get("merged").and_then(|m| m.as_bool()) == Some(true) => {
            match answer
                .get("sha")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                Some(merge_sha) => GateOutcome::Merged {
                    pr: n,
                    merge_sha: merge_sha.to_string(),
                    head_sha: sha.to_string(),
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
        Ok(_) => GateOutcome::NotYet(
            WaitReason::MergeFailed,
            format!("merging PR #{n} failed: GitHub's answer did not say \"merged\": true"),
        ),
        Err(e) => GateOutcome::NotYet(
            WaitReason::MergeFailed,
            format!("merging PR #{n} failed: {e}"),
        ),
    }
}

/// Same head SHA (and that is `sha`), same base, same head branch.
fn unchanged(approved: &PrDetail, now: &PrDetail, sha: &str) -> bool {
    approved.head_sha == sha
        && now.head_sha == sha
        && now.base == approved.base
        && now.head_ref == approved.head_ref
}

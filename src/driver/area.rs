//! One pass over one area: from GitHub's facts to the driver's next step (docs/03, "One area,
//! start to finish"; docs/06 layer 3).
//!
//! A GitHub error is never read as "built", "no PR" or "not yet": each lookup is tried
//! [`TRIES`] times, a minute apart, and an error that lasts needs the owner. Every "not yet" of
//! the gate means another session.

use std::time::Duration;

use serde_json::Value;

use crate::config::BuildConfig;
use crate::events::{OwnerReason, WaitReason};
use crate::gate::built::{Built, is_built};
use crate::gate::run::{Clock, GateOutcome, run_gate};
use crate::github::area::{
    area_branch, area_issues, area_pr, merged_area_pr, numbers, repo, str_of,
};
use crate::github::writes::mark_built;
use crate::github::{Gh, GhError, Method};
use crate::protected::Protected;
use crate::state::comments::AreaRecord;

/// How many times each of `area_pass`'s own lookups is tried before the owner is needed.
const TRIES: u32 = 3;

/// The wait between two tries.
const RETRY: Duration = Duration::from_secs(60);

/// `read`, tried up to [`TRIES`] times with [`RETRY`] between; the last error if all fail.
pub(super) fn tried<T>(
    clock: &dyn Clock,
    mut read: impl FnMut() -> Result<T, GhError>,
) -> Result<T, GhError> {
    let mut tries = 1;
    loop {
        match read() {
            Ok(v) => return Ok(v),
            Err(e) if tries >= TRIES => return Err(e),
            Err(e) => {
                clock.sleep(RETRY);
                // Interrupted during the wait: the last error, as if every try had failed.
                if clock.interrupted().is_some() {
                    return Err(e);
                }
                tries += 1;
            }
        }
    }
}

/// The merge commit and head of merged PR `n`; an answer for another PR, or without them, is an
/// error.
fn merge_commit(gh: &dyn Gh, cfg: &BuildConfig, n: u64) -> Result<(String, String), GhError> {
    let v: Value = gh.call(Method::Get, &format!("{}/pulls/{n}", repo(cfg)), &[])?;
    if v.get("number").and_then(Value::as_u64) != Some(n) {
        return Err(GhError {
            status: None,
            message: "GitHub answered another PR".to_string(),
        });
    }
    let merge = str_of(&v, "merge_commit_sha", "the answer")?.to_string();
    let head = v.get("head").ok_or_else(|| GhError {
        status: None,
        message: format!("PR #{n}'s answer has no head"),
    })?;
    Ok((merge, str_of(head, "sha", "the answer's head")?.to_string()))
}

/// What the driver does next for an area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The area was already built: PR `pr` is merged. Move on.
    Built { pr: u64 },
    /// The gate merged PR `pr` (head `head_sha`, as merge commit `merge_sha`) and the area's
    /// issue is marked built. Move on.
    Merged {
        pr: u64,
        merge_sha: String,
        head_sha: String,
    },
    /// PR `pr` was found merged (head `head_sha`, as merge commit `merge_sha`) without the built
    /// label, and is now marked built: a merge whose answer was lost, in this run or an earlier
    /// one. Move on.
    Repaired {
        pr: u64,
        merge_sha: String,
        head_sha: String,
    },
    /// Stop: the owner is needed; the PR concerned, when one is known.
    NeedsOwner(OwnerReason, Option<u64>, String),
    /// Stop: PR `pr` is merged (by the gate in this pass, or found merged without its label),
    /// but marking the area's issue built failed (`detail` names the merge). A `github_error`
    /// for the owner, kept apart so that no interrupt ever hides a merge.
    MergedNotMarked { pr: u64, detail: String },
    /// Another session; `Some` with the gate's reason and the PR it read (when there is one)
    /// when it said "not yet" (the `gate_waiting` event), `None` when there is no area issue yet.
    Session(Option<(WaitReason, Option<u64>, String)>),
}

/// One pass over `area`. `record` is what the driver knows of the owner's comments on the
/// area's issue (the look just before this pass saved it): the gate merges only when every owner
/// comment is the same as one marked read there.
pub fn area_pass(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    protected: &Protected,
    area: &str,
    record: &AreaRecord,
) -> Next {
    let github = |what: String| Next::NeedsOwner(OwnerReason::GithubError, None, what);

    // 1. no issue yet: the runbook's first session creates it, as in M39. More than one is the
    // owner's to settle (decision 17).
    let issue = match tried(clock, || area_issues(gh, cfg, area)) {
        Ok(found) if found.len() > 1 => {
            return Next::NeedsOwner(
                OwnerReason::IssueAmbiguous,
                None,
                format!(
                    "issues {} all match area {area}; close or retitle all but one, then run \
                     again",
                    numbers(&found)
                ),
            );
        }
        Ok(found) => match found.into_iter().next() {
            Some(issue) => issue,
            None => return Next::Session(None),
        },
        Err(e) => return github(format!("finding the issue of area {area}: {e}")),
    };
    let n = issue.number;

    // 2. built is checked, not trusted.
    match tried(clock, || is_built(gh, cfg, area, &issue)) {
        Ok(Built::Yes { pr }) => return Next::Built { pr },
        Ok(Built::LabelWithoutMerge) => {
            return Next::NeedsOwner(
                OwnerReason::LabelWithoutMerge,
                None,
                format!(
                    "issue #{n} is labelled {}, but no PR from {} into {} is merged",
                    cfg.labels.built,
                    area_branch(cfg, area),
                    cfg.integration_branch
                ),
            );
        }
        Ok(Built::No) => {}
        Err(e) => return github(format!("checking whether area {area} is built: {e}")),
    }

    // 3. the owner's decision is asked for on the issue.
    if issue.labels.contains(&cfg.labels.needs_decision) {
        return Next::NeedsOwner(
            OwnerReason::NeedsDecision,
            None,
            format!("issue #{n} is labelled {}", cfg.labels.needs_decision),
        );
    }

    // 4. no open PR: merged without the label (a run that failed to mark it, or a merge call
    // that timed out after merging) is repaired; otherwise another session.
    let open = match tried(clock, || area_pr(gh, cfg, area)) {
        Ok(Some(pr)) => pr.number,
        Ok(None) => return no_open_pr(gh, clock, cfg, area, n),
        Err(e) => return github(format!("finding the PR of area {area}: {e}")),
    };

    // 5. the gate.
    match run_gate(gh, clock, cfg, protected, area, record) {
        GateOutcome::Merged {
            pr,
            merge_sha,
            head_sha,
        } => match mark_built(gh, clock, cfg, n, pr, &merge_sha, &head_sha) {
            Ok(()) => Next::Merged {
                pr,
                merge_sha,
                head_sha,
            },
            // The merge stands; only the marking is the owner's to finish.
            Err(e) => Next::MergedNotMarked {
                pr,
                detail: format!(
                    "PR #{pr} merged as {merge_sha}, but marking issue #{n} built failed: {e}"
                ),
            },
        },
        // The gate reads the open PR again: a "no PR" from it names none.
        GateOutcome::NotYet(WaitReason::NoPr, text) => {
            Next::Session(Some((WaitReason::NoPr, None, text)))
        }
        GateOutcome::NotYet(r, text) => Next::Session(Some((r, Some(open), text))),
        GateOutcome::NeedsOwner(r, text) => Next::NeedsOwner(r, Some(open), text),
    }
}

/// No open PR for `area`, whose issue `issue` is not labelled built. A merged PR from the area's
/// branch means the area was built but not marked: it is marked now (the label, then the
/// comment with the merge commit). Without one, another session.
fn no_open_pr(gh: &dyn Gh, clock: &dyn Clock, cfg: &BuildConfig, area: &str, issue: u64) -> Next {
    let github =
        |pr: Option<u64>, what: String| Next::NeedsOwner(OwnerReason::GithubError, pr, what);
    let pr = match tried(clock, || merged_area_pr(gh, cfg, area)) {
        Ok(Some(pr)) => pr,
        Ok(None) => {
            return Next::Session(Some((WaitReason::NoPr, None, "no open PR".to_string())));
        }
        Err(e) => return github(None, format!("looking for a merged PR of area {area}: {e}")),
    };
    let (merge_sha, head_sha) = match tried(clock, || merge_commit(gh, cfg, pr)) {
        Ok(shas) => shas,
        Err(e) => return github(Some(pr), format!("reading PR #{pr}: {e}")),
    };
    match mark_built(gh, clock, cfg, issue, pr, &merge_sha, &head_sha) {
        Ok(()) => Next::Repaired {
            pr,
            merge_sha,
            head_sha,
        },
        Err(e) => Next::MergedNotMarked {
            pr,
            detail: format!(
                "PR #{pr} merged as {merge_sha}, but marking issue #{issue} built failed: {e}"
            ),
        },
    }
}

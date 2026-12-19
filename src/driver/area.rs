//! One pass over one area: from GitHub's facts to the driver's next step (docs/03, "One area,
//! start to finish"; docs/06 layer 3).
//!
//! A GitHub error is never read as "built", "no PR" or "not yet": each lookup is tried
//! [`TRIES`] times, a minute apart, and an error that lasts needs the owner. Every "not yet" of
//! the gate means another session.

use std::time::Duration;

use serde_json::Value;

use crate::config::{Author, BuildConfig};
use crate::events::{OwnerReason, WaitReason};
use crate::gate::built::{Built, is_built};
use crate::gate::commits::Squashed;
use crate::gate::pins::{Pin, merged_pins};
use crate::gate::run::{Clock, GateOutcome, run_gate};
use crate::github::area::{
    AreaIssue, area_branch, area_head, area_issues, area_pr, creator, merged_area_pr,
    numbers_and_creators, repo, str_of,
};
use crate::github::comments::is_owner;
use crate::github::writes::mark_built;
use crate::github::{Gh, GhError, Method};
use crate::protected::Protected;
use crate::state::StatePaths;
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
            kind: crate::github::GhErrorKind::Other,
        });
    }
    let merge = str_of(&v, "merge_commit_sha", "the answer")?.to_string();
    let head = v.get("head").ok_or_else(|| GhError {
        status: None,
        message: format!("PR #{n}'s answer has no head"),
        kind: crate::github::GhErrorKind::Other,
    })?;
    Ok((merge, str_of(head, "sha", "the answer's head")?.to_string()))
}

/// What the driver does next for an area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The area was already built: PR `pr` is merged. Move on.
    Built { pr: u64 },
    /// The gate merged PR `pr` (head `head_sha`, as merge commit `merge_sha`), moving the
    /// submodule pins `pins`, and the area's issue is marked built. Move on. `squashed` (0.3.0,
    /// #100): the changes of its own commits for which it was merged with a squash.
    Merged {
        pr: u64,
        merge_sha: String,
        head_sha: String,
        pins: Vec<Pin>,
        squashed: Vec<Squashed>,
    },
    /// PR `pr` was found merged (head `head_sha`, as merge commit `merge_sha`) without the built
    /// label, and is now marked built: a merge whose answer was lost, in this run or an earlier
    /// one. Move on. `pins` are the submodule pins the merge moved, read then; `pins_unknown`
    /// when they could not be read.
    Repaired {
        pr: u64,
        merge_sha: String,
        head_sha: String,
        pins: Vec<Pin>,
        pins_unknown: bool,
        pins_refused: bool,
    },
    /// Stop: the owner is needed; the PR concerned, when one is known.
    NeedsOwner(OwnerReason, Option<u64>, String),
    /// Stop: PR `pr` is merged (by the gate in this pass, or found merged without its label),
    /// but marking the area's issue built failed (`detail` names the merge). A `github_error`
    /// for the owner, kept apart so that no interrupt ever hides a merge.
    MergedNotMarked {
        pr: u64,
        detail: String,
        squashed: Vec<Squashed>,
    },
    /// Another session; `Some` with the gate's reason and the PR it read (when there is one)
    /// when it said "not yet" (the `gate_waiting` event), `None` when there is no area issue yet and
    /// the session files it (`issues_by = "session"`).
    Session(Option<(WaitReason, Option<u64>, String)>),
    /// GitHub could not be reached, or was busy, past every try (0.2.0, Task 15): no session,
    /// no merge; the driver waits it out within the area's cap, then starts again at the top.
    Outage(String),
    /// The merge call of PR `pr` at `head_sha` has an unknown result (an outage, or its time
    /// limit): the driver waits, then reads the PR before anything else. `squashed`: what the
    /// merge, if it was made, squashed.
    MergeUnknown {
        pr: u64,
        head_sha: String,
        detail: String,
        squashed: Vec<Squashed>,
    },
    /// The head of PR `pr` moved as it was merged (a 409): `changed`, then one fresh pass, no
    /// session.
    MovedAtMerge { pr: u64, detail: String },
    /// GitHub refused the merge of PR `pr` at `head_sha`: one fresh pass, no session.
    MergeRefused {
        pr: u64,
        head_sha: String,
        detail: String,
    },
    /// PR `pr` is merged (head `head_sha`, as `merge_sha`), but marking issue `issue` built
    /// failed on an outage: the driver waits, then writes only what is missing (R3-9).
    MarkOutage {
        issue: u64,
        pr: u64,
        merge_sha: String,
        head_sha: String,
        detail: String,
        squashed: Vec<Squashed>,
    },
}

/// A GitHub read that failed past its tries: an outage the driver waits out, or a
/// `github_error` for the owner (PR `pr`, when one is known).
fn read_failed(e: &GhError, pr: Option<u64>, what: String) -> Next {
    if e.kind.waits() {
        Next::Outage(what)
    } else {
        Next::NeedsOwner(OwnerReason::GithubError, pr, what)
    }
}

/// The marking of a merged PR that failed with `e`: an outage is waited out and finished later;
/// anything else is the owner's (`MergedNotMarked`).
fn marking_failed(
    e: &GhError,
    issue: u64,
    (pr, merge_sha, head_sha): (u64, String, String),
    squashed: Vec<Squashed>,
) -> Next {
    let detail =
        format!("PR #{pr} merged as {merge_sha}, but marking issue #{issue} built failed: {e}");
    if e.kind.waits() {
        Next::MarkOutage {
            issue,
            pr,
            merge_sha,
            head_sha,
            detail,
            squashed,
        }
    } else {
        Next::MergedNotMarked {
            pr,
            detail,
            squashed,
        }
    }
}

/// One pass over `area`. `record` is what the driver knows of the owner's comments on the
/// area's issue (the look just before this pass saved it): the gate merges only when every owner
/// comment is the same as one marked read there. `paths` is the driver's state, which says whether a
/// session read the area's approved plan.
pub fn area_pass(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    protected: &Protected,
    area: &str,
    record: &AreaRecord,
    paths: &StatePaths,
) -> Next {
    // 1. no issue yet: the runbook's first session creates it, as in M39, unless the owner files
    // the issues (0.3.0, #64). More than one is the owner's to settle (decision 17).
    let issue = match tried(clock, || area_issues(gh, cfg, area)) {
        Ok(found) if found.len() > 1 => {
            return Next::NeedsOwner(OwnerReason::IssueAmbiguous, None, ambiguous(area, &found));
        }
        Ok(found) => match found.into_iter().next() {
            Some(issue) => issue,
            None if cfg.areas.issues_by == Author::Owner => return no_issue(cfg, area),
            None => return Next::Session(None),
        },
        Err(e) => return read_failed(&e, None, format!("finding the issue of area {area}: {e}")),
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
        Err(e) => {
            return read_failed(
                &e,
                None,
                format!("checking whether area {area} is built: {e}"),
            );
        }
    }

    // An unbuilt area starts, and merges, only with an issue the owner created (0.3.0, #64). Asked
    // after the built check: who created its issue never decides whether an area is built.
    if cfg.areas.issues_by == Author::Owner && !owners(cfg, &issue) {
        return someone_elses(gh, clock, cfg, area, &issue);
    }

    // 3. the owner's decision is asked for on the issue.
    if let Some(stop) = needs_decision(cfg, &issue) {
        return stop;
    }

    // 4. no open PR: merged without the label (a run that failed to mark it, or a merge call
    // that timed out after merging) is repaired; otherwise another session.
    let open = match tried(clock, || area_pr(gh, cfg, area)) {
        Ok(Some(pr)) => pr.number,
        Ok(None) => return no_open_pr(gh, clock, cfg, area, n),
        Err(e) => return read_failed(&e, None, format!("finding the PR of area {area}: {e}")),
    };

    // 5. the gate.
    match run_gate(gh, clock, cfg, protected, area, record, paths) {
        GateOutcome::Merged {
            pr,
            merge_sha,
            head_sha,
            pins,
            squashed,
        } => match mark_built(gh, clock, cfg, n, pr, &merge_sha, &head_sha) {
            Ok(()) => Next::Merged {
                pr,
                merge_sha,
                head_sha,
                pins,
                squashed,
            },
            // The merge stands; only the marking is left: waited out, or the owner's.
            Err(e) => marking_failed(&e, n, (pr, merge_sha, head_sha), squashed),
        },
        // The gate reads the open PR again: a "no PR" from it names none.
        GateOutcome::NotYet(WaitReason::NoPr, text) => {
            Next::Session(Some((WaitReason::NoPr, None, text)))
        }
        GateOutcome::NotYet(r, text) => Next::Session(Some((r, Some(open), text))),
        GateOutcome::NeedsOwner(r, text) => Next::NeedsOwner(r, Some(open), text),
        GateOutcome::Unreachable(text) => Next::Outage(text),
        GateOutcome::MovedAtMerge(detail) => Next::MovedAtMerge { pr: open, detail },
        GateOutcome::MergeUnknown {
            pr,
            head_sha,
            detail,
            squashed,
        } => Next::MergeUnknown {
            pr,
            head_sha,
            detail,
            squashed,
        },
        GateOutcome::MergeRefused {
            pr,
            head_sha,
            detail,
        } => Next::MergeRefused {
            pr,
            head_sha,
            detail,
        },
    }
}

/// The stop for an issue labelled needs-decision; `None` without the label.
fn needs_decision(cfg: &BuildConfig, issue: &AreaIssue) -> Option<Next> {
    let label = &cfg.labels.needs_decision;
    issue.labels.contains(label).then(|| {
        Next::NeedsOwner(
            OwnerReason::NeedsDecision,
            None,
            format!("issue #{} is labelled {label}", issue.number),
        )
    })
}

/// The stop's detail for an area that more than one issue matches (`issue_ambiguous`). `doctor` says
/// the same.
pub(crate) fn ambiguous(area: &str, found: &[AreaIssue]) -> String {
    format!(
        "issues {} all match area {area}; retitle all but one, or take the area label off, then \
         run again",
        numbers_and_creators(found)
    )
}

/// Whether `issue` is one the owner created, which an unbuilt area needs with `issues_by = "owner"`.
pub(crate) fn owners(cfg: &BuildConfig, issue: &AreaIssue) -> bool {
    is_owner(&issue.author, &cfg.gate.owner)
}

/// What the owner's issue for `area` must have (`issues_by = "owner"`).
fn wanted_issue(cfg: &BuildConfig, area: &str) -> String {
    format!(
        "titled \"{} <subject>\", with the label {}",
        cfg.areas.issue_title_prefix.replace("{area}", area),
        cfg.labels.area
    )
}

/// What an area without any issue lacks (`issues_by = "owner"`). `doctor` says the same.
pub(crate) fn no_issue_detail(cfg: &BuildConfig, area: &str) -> String {
    format!(
        "area {area} has no issue, and areas.issues_by is \"owner\": {} creates it, {}",
        cfg.gate.owner,
        wanted_issue(cfg, area)
    )
}

/// The stop of an area without any issue (`issues_by = "owner"`).
fn no_issue(cfg: &BuildConfig, area: &str) -> Next {
    Next::NeedsOwner(
        OwnerReason::IssueMissing,
        None,
        format!(
            "{}; no session was started or counted",
            no_issue_detail(cfg, area)
        ),
    )
}

/// What an unbuilt area whose one issue `issue` is not the owner's lacks (`issues_by = "owner"`), and
/// what the owner does. `doctor` says the same; the driver adds what follows from its look.
pub(crate) fn someone_elses_detail(cfg: &BuildConfig, area: &str, issue: &AreaIssue) -> String {
    let n = issue.number;
    format!(
        "area {area}'s issue #{n} was created by {}, and areas.issues_by is \"owner\": retitle \
         #{n} or take its label {} off (closed, it would still count), then {} creates the area's \
         issue, {}",
        creator(issue),
        cfg.labels.area,
        cfg.gate.owner,
        wanted_issue(cfg, area),
    )
}

/// What an unbuilt `area` whose one issue `issue` is not the owner's comes to (`issues_by =
/// "owner"`): never a session, nor the gate. Merged without the built label, it is marked built as
/// with `issues_by = "session"`, on the same evidence: no open PR, a merged one from the area's
/// branch, and no needs-decision label. Otherwise it stops for the owner's issue (`issue_missing`).
fn someone_elses(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    area: &str,
    issue: &AreaIssue,
) -> Next {
    let (n, branch) = (issue.number, area_branch(cfg, area));
    let open = match tried(clock, || area_pr(gh, cfg, area)) {
        Ok(open) => open,
        Err(e) => return read_failed(&e, None, format!("finding the PR of area {area}: {e}")),
    };
    // The PR is found by its branch; its text is read by nothing here.
    let work = if let Some(pr) = open {
        format!(
            "; the area's work stays: PR #{} is found by its branch {branch}, not by its text, and \
             if that text names #{n}, name the new issue there instead",
            pr.number
        )
    } else {
        match tried(clock, || merged_area_pr(gh, cfg, area)) {
            Ok(Some(pr)) => {
                return needs_decision(cfg, issue).unwrap_or_else(|| repair(gh, clock, cfg, n, pr));
            }
            Ok(None) => {}
            Err(e) => return merged_unread(&e, area),
        }
        match tried(clock, || area_head(gh, cfg, area)) {
            Ok(Some(_)) => format!(
                "; the area's work stays on its branch {branch}, and its pull request should name \
                 the new issue, not #{n}"
            ),
            Ok(None) => String::new(),
            Err(e) => {
                return read_failed(&e, None, format!("finding the branch of area {area}: {e}"));
            }
        }
    };
    // A closed issue still counts as the area's, so this one has to lose its title or its label. The
    // look has recorded it, so its replacement is accepted as any replaced issue is.
    Next::NeedsOwner(
        OwnerReason::IssueMissing,
        None,
        format!(
            "{}; as #{n} is on record, then run `factoryctl accept comments {} {area}`{work}",
            someone_elses_detail(cfg, area, issue),
            cfg.name,
        ),
    )
}

/// No open PR for `area`, whose issue `issue` is not labelled built. A merged PR from the area's
/// branch means the area was built but not marked ([`repair`]). Without one, another session.
fn no_open_pr(gh: &dyn Gh, clock: &dyn Clock, cfg: &BuildConfig, area: &str, issue: u64) -> Next {
    match tried(clock, || merged_area_pr(gh, cfg, area)) {
        Ok(Some(pr)) => repair(gh, clock, cfg, issue, pr),
        Ok(None) => Next::Session(Some((WaitReason::NoPr, None, "no open PR".to_string()))),
        Err(e) => merged_unread(&e, area),
    }
}

/// Whether `area` has a merged PR could not be read.
fn merged_unread(e: &GhError, area: &str) -> Next {
    read_failed(
        e,
        None,
        format!("looking for a merged PR of area {area}: {e}"),
    )
}

/// PR `pr` from the area's branch is merged, but `issue` lacks the built label: it is marked built
/// now (the label, then the comment with the merge commit).
fn repair(gh: &dyn Gh, clock: &dyn Clock, cfg: &BuildConfig, issue: u64, pr: u64) -> Next {
    let (merge_sha, head_sha) = match tried(clock, || merge_commit(gh, cfg, pr)) {
        Ok(shas) => shas,
        Err(e) => return read_failed(&e, Some(pr), format!("reading PR #{pr}: {e}")),
    };
    match mark_built(gh, clock, cfg, issue, pr, &merge_sha, &head_sha) {
        Ok(()) => {
            // Recorded, never checked: the merge stands whatever it pinned.
            let read = merged_pins(gh, cfg, &merge_sha, &head_sha);
            Next::Repaired {
                pr,
                merge_sha,
                head_sha,
                pins: read.pins,
                pins_unknown: read.unknown,
                pins_refused: read.refused,
            }
        }
        Err(e) => marking_failed(&e, issue, (pr, merge_sha, head_sha), Vec::new()),
    }
}

/// What reading PR `pr` back after a merge call whose result is unknown found (decision 12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergedBack {
    /// It merged with the head the gate approved, as `merge_sha`: a merge the gate made.
    Ours { merge_sha: String },
    /// It merged with another head: someone else merged it.
    Another { head_sha: String },
    /// It has not merged: the gate makes every check again before any new merge call.
    NotMerged,
    /// It merged as `merge_sha`, but into `base`, not the integration branch: retargeted after
    /// the gate's last read (final review I3, ruling R36). Never marked built.
    Elsewhere { base: String, merge_sha: String },
}

/// Reads PR `pr` back (tried as every read is) after a merge call at `head_sha` whose result is
/// unknown. An answer for another PR, or without the fields needed, is an error.
pub fn merged_back(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    pr: u64,
    head_sha: &str,
) -> Result<MergedBack, GhError> {
    tried(clock, || {
        let v: Value = gh.call(Method::Get, &format!("{}/pulls/{pr}", repo(cfg)), &[])?;
        if v.get("number").and_then(Value::as_u64) != Some(pr) {
            return Err(GhError::other("GitHub answered another PR"));
        }
        let merged = v
            .get("merged")
            .and_then(Value::as_bool)
            .ok_or_else(|| GhError::other(format!("PR #{pr}'s answer has no \"merged\"")))?;
        if !merged {
            return Ok(MergedBack::NotMerged);
        }
        // The merge call pins the head, never the base: where it went is read, not assumed.
        let base = v
            .get("base")
            .ok_or_else(|| GhError::other(format!("PR #{pr}'s answer has no base")))?;
        let base = str_of(base, "ref", "the answer's base")?;
        if base != cfg.integration_branch {
            return Ok(MergedBack::Elsewhere {
                base: base.to_string(),
                merge_sha: str_of(&v, "merge_commit_sha", "the answer")?.to_string(),
            });
        }
        let head = v
            .get("head")
            .ok_or_else(|| GhError::other(format!("PR #{pr}'s answer has no head")))?;
        let head = str_of(head, "sha", "the answer's head")?;
        if head != head_sha {
            return Ok(MergedBack::Another {
                head_sha: head.to_string(),
            });
        }
        Ok(MergedBack::Ours {
            merge_sha: str_of(&v, "merge_commit_sha", "the answer")?.to_string(),
        })
    })
}

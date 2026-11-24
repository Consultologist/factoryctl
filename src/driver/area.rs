//! One pass over one area: from GitHub's facts to the driver's next step (docs/03, "One area,
//! start to finish"; docs/06 layer 3).
//!
//! A GitHub error is never read as "built", "no PR" or "not yet": it needs the owner. Every
//! "not yet" of the gate means another session.

use time::OffsetDateTime;

use crate::config::BuildConfig;
use crate::events::{OwnerReason, WaitReason};
use crate::gate::built::{Built, is_built};
use crate::gate::run::{Clock, GateOutcome, run_gate};
use crate::github::Gh;
use crate::github::area::{area_branch, area_issue, area_pr};
use crate::github::writes::mark_built;
use crate::protected::Protected;

/// What the driver does next for an area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The area was already built: PR `pr` is merged. Move on.
    Built { pr: u64 },
    /// The gate merged PR `pr` at `sha` and the area's issue is marked built. Move on.
    Merged { pr: u64, sha: String },
    /// Stop: the owner is needed.
    NeedsOwner(OwnerReason, String),
    /// Another session; `Some` with the gate's reason when it said "not yet" (the
    /// `gate_waiting` event), `None` when there is no area issue yet.
    Session(Option<(WaitReason, String)>),
}

/// One pass over `area`. `last_session_start` is when the area's last session started; `None`
/// (no session yet) is the Unix epoch, so every owner comment counts as an unread ruling.
pub fn area_pass(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    protected: &Protected,
    area: &str,
    last_session_start: Option<OffsetDateTime>,
) -> Next {
    let github = |what: String| Next::NeedsOwner(OwnerReason::GithubError, what);

    // 1. no issue yet: the runbook's first session creates it, as in M39.
    let issue = match area_issue(gh, cfg, area) {
        Ok(Some(issue)) => issue,
        Ok(None) => return Next::Session(None),
        Err(e) => return github(format!("finding the issue of area {area}: {e}")),
    };
    let n = issue.number;

    // 2. built is checked, not trusted.
    match is_built(gh, cfg, area, &issue) {
        Ok(Built::Yes { pr }) => return Next::Built { pr },
        Ok(Built::LabelWithoutMerge) => {
            return Next::NeedsOwner(
                OwnerReason::LabelWithoutMerge,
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
            format!("issue #{n} is labelled {}", cfg.labels.needs_decision),
        );
    }

    // 4. no PR yet: another session.
    match area_pr(gh, cfg, area) {
        Ok(Some(_)) => {}
        Ok(None) => return Next::Session(Some((WaitReason::NoPr, "no open PR".to_string()))),
        Err(e) => return github(format!("finding the PR of area {area}: {e}")),
    }

    // 5. the gate.
    let since = last_session_start.unwrap_or(OffsetDateTime::UNIX_EPOCH);
    match run_gate(gh, clock, cfg, protected, area, n, since) {
        GateOutcome::Merged { pr, sha } => match mark_built(gh, cfg, n, pr, &sha) {
            Ok(()) => Next::Merged { pr, sha },
            // The merge stands; only the marking is the owner's to finish.
            Err(e) => github(format!(
                "PR #{pr} merged at {sha}, but marking issue #{n} built failed: {e}"
            )),
        },
        GateOutcome::NotYet(r, text) => Next::Session(Some((r, text))),
        GateOutcome::NeedsOwner(r, text) => Next::NeedsOwner(r, text),
    }
}

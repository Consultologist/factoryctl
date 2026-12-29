//! The gate: whether an area's pull request is merged into the integration branch.
//!
//! [`decide`] is the rules of docs/06 layer 3 as a pure decision over facts already read from
//! GitHub. The first rule that applies decides; only when every rule is positively met does it
//! return [`GateStep::Merge`], carrying the head SHA the facts were read for.
//!
//! Every check run GitHub lists for the head counts, as in M39: all of them must be listed, each once,
//! (`total_count`) and completed, every run of a required check must succeed, and every other
//! run must conclude in `accepted_conclusions`. There is no "latest run per name": a failed run
//! stays failed until GitHub stops listing it.

#![deny(clippy::indexing_slicing)]

pub mod built;
pub mod changed;
pub mod commits;
pub mod links;
pub mod pins;
pub mod receipt;
pub mod run;

pub use receipt::{Receipt, parse_receipt, receipt_ok};

use crate::config::{BuildConfig, Gate, Labels, Plans};
use crate::events::{OwnerReason, WaitReason};
use crate::github::area::{AreaIssue, CheckRun, PrDetail, has_label, numbers_and_creators};
use crate::github::comments::IssueLook;
use crate::protected::Protected;
use crate::state::comments::{AreaRecord, Change, describe};
use crate::state::{Counts, PlansRecord, StateError, StatePaths};
use crate::tamper::Tree;

/// What the owner's comments on the area's issue say about a merge, against the record: the same
/// comparison the driver's looks and `factoryctl rulings` make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rulings {
    /// Every owner comment is the same as one marked read.
    Read,
    /// These owner comments are not marked read: new ones, or ones the owner edited.
    Unread(Vec<u64>),
    /// Changed or removed by someone else, or the issue replaced, gone or closed
    /// (`comments_changed`); `rereads` when every change is one read again before it stops.
    Changed { detail: String, rereads: bool },
    /// More than one issue is the area's (`issue_ambiguous`).
    Ambiguous(String),
}

/// The rulings of an area whose issues are `issues` (as GitHub lists them now) and whose first
/// issue's comments are `look`, against `record`.
pub fn rulings_of(
    record: &AreaRecord,
    issues: &[AreaIssue],
    look: &IssueLook,
    owner: &str,
) -> Rulings {
    if issues.len() > 1 {
        return Rulings::Ambiguous(format!(
            "issues {} all match the area; retitle all but one, or take the area label off, then \
             run again",
            numbers_and_creators(issues)
        ));
    }
    let issue = issues.first();
    if let Some(i) = issue
        && !i.open
    {
        let change = Change::IssueClosed { issue: i.number };
        return Rulings::Changed {
            detail: change.describe(),
            rereads: true,
        };
    }
    match record.compare(issue.map(|i| i.number), look, owner) {
        Ok(next) => match next.unread() {
            ids if ids.is_empty() => Rulings::Read,
            ids => Rulings::Unread(ids),
        },
        Err(changes) => Rulings::Changed {
            detail: describe(&changes),
            rereads: changes.iter().all(Change::rereads),
        },
    }
}

/// What the driver's state says of the plan the config approves for an area (0.3.0, #63).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanRead {
    /// A finished session read it, or the build has no approved plans.
    Yes,
    /// No finished session did: why a merge waits.
    No(String),
    /// The state cannot be read: never taken for either.
    Unknown(String),
}

/// Whether a finished session read the plan approved for `area` now, from the state files as they are
/// now. With `plans_by = "session"` no file is read.
pub fn plan_read(cfg: &BuildConfig, paths: &StatePaths, area: &str) -> PlanRead {
    let Plans::ByOwner { approved, .. } = &cfg.areas.plans else {
        return PlanRead::Yes;
    };
    let Some(plan) = approved.get(area) else {
        return PlanRead::No(format!("[areas.plans] has no plan for area {area}"));
    };
    let read = || -> Result<bool, StateError> {
        let record = PlansRecord::load(paths)?.area(area);
        Ok(record.is_read(&plan.sha256, Counts::load(paths)?.used(area)))
    };
    match read() {
        Ok(true) => PlanRead::Yes,
        Ok(false) => PlanRead::No(format!(
            "area {area}'s plan {}, as approved now (SHA-256 {}), is not read by a finished session",
            plan.path, plan.sha256
        )),
        Err(e) => PlanRead::Unknown(format!(
            "whether a session read area {area}'s approved plan cannot be told: {e}; nothing is \
             merged until it can"
        )),
    }
}

/// What the gate knows about an area's pull request, all read for one head SHA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateFacts {
    /// The open PR from the area's branch into the integration branch, if any.
    pub pr: Option<PrDetail>,
    /// Every path the PR changes, a rename as its old path and its new one; empty with no PR.
    pub changed: Vec<String>,
    /// The tree of the PR's head; empty with no PR.
    pub head_tree: Tree,
    /// How many files GitHub's list of the PR held, against its `changed_files`. Removed in 0.5.0
    /// Task 3, with the count rule.
    pub listed_files: u64,
    /// Every check run on the PR's head, all pages.
    pub runs: Vec<CheckRun>,
    /// How many check runs GitHub says the head has (`total_count`); more than `runs` holds
    /// means some were not listed.
    pub runs_total: u64,
    /// The owner's comments on the area's issue, against the record.
    pub rulings: Rulings,
    /// The area's issue, as read for `rulings`; `None` with none, or more than one.
    pub issue: Option<AreaIssue>,
    /// Whether a session read the area's approved plan.
    pub plan: PlanRead,
    /// The PR's base must be this: the build's integration branch.
    pub expected_base: String,
    /// The PR's head branch must be this: the area's branch.
    pub expected_head: String,
}

/// The gate's outcome. `NotYet` and `NeedsOwner` carry the event's reason word beside the text,
/// assigned where the rule decides, so nothing downstream has to read the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateStep {
    /// Merge PR `pr`, and only if its head is still `sha`.
    Merge { pr: u64, sha: String },
    /// Checks are still running or not yet reported: ask again later. Internal to `run_gate`,
    /// which turns a wait that runs out into `NotYet(Checks, …)`.
    WaitForChecks(String),
    /// Not mergeable now: another session.
    NotYet(WaitReason, String),
    /// Stop: the owner is needed.
    NeedsOwner(OwnerReason, String),
}

/// The rules of docs/06 layer 3, in order. Never returns `Merge` unless every rule is met.
pub fn decide(facts: &GateFacts, gate: &Gate, labels: &Labels, protected: &Protected) -> GateStep {
    // 1. an open PR
    let Some(pr) = &facts.pr else {
        return GateStep::NotYet(WaitReason::NoPr, "no open PR".to_string());
    };
    let n = pr.number;

    // 1b. still from the area's branch into the integration branch: a session can retarget its
    // own PR after the lookup, and that is suspicious, not just unready.
    if pr.base != facts.expected_base || pr.head_ref != facts.expected_head {
        return GateStep::NeedsOwner(
            OwnerReason::WrongBranches,
            format!(
                "PR #{n} is from {} into {}, expected from {} into {}",
                pr.head_ref, pr.base, facts.expected_head, facts.expected_base
            ),
        );
    }

    // 1c. the owner's comments changed by someone else, or the area's issue in doubt: the owner
    // first, before anything that would only wait.
    match &facts.rulings {
        Rulings::Ambiguous(text) => {
            return GateStep::NeedsOwner(OwnerReason::IssueAmbiguous, text.clone());
        }
        Rulings::Changed { detail, .. } => {
            return GateStep::NeedsOwner(OwnerReason::CommentsChanged, detail.clone());
        }
        Rulings::Read | Rulings::Unread(_) => {}
    }
    if let PlanRead::Unknown(text) = &facts.plan {
        return GateStep::NeedsOwner(OwnerReason::Config, text.clone());
    }

    // 2. not a draft
    if pr.draft {
        return GateStep::NotYet(WaitReason::Draft, format!("PR #{n} is still a draft"));
    }

    // 3. not labelled needs-decision
    if has_label(&pr.labels, &labels.needs_decision) {
        return GateStep::NeedsOwner(
            OwnerReason::NeedsDecision,
            format!("PR #{n} is labelled {}", labels.needs_decision),
        );
    }

    // 3b. nor the area's issue: the owner may label it while the gate waits
    if let Some(issue) = &facts.issue
        && has_label(&issue.labels, &labels.needs_decision)
    {
        return GateStep::NeedsOwner(
            OwnerReason::NeedsDecision,
            format!(
                "issue #{} is labelled {}",
                issue.number, labels.needs_decision
            ),
        );
    }

    // 4. the file list is complete
    if facts.listed_files < pr.changed_files {
        return GateStep::NeedsOwner(
            OwnerReason::ShortFileList,
            format!(
                "PR #{n} lists {} of {} files",
                facts.listed_files, pr.changed_files
            ),
        );
    }

    // 5. no protected path among the changed ones, both names of a rename included. A path the
    // matcher cannot judge (empty, absolute, `..`) is reported by `matches` as protected.
    let touched: Vec<&str> = facts
        .changed
        .iter()
        .map(String::as_str)
        .filter(|p| protected.matches(p).is_some())
        .collect();
    if !touched.is_empty() {
        // An empty path is shown as `""` so the reason still names it.
        let named: Vec<&str> = touched
            .iter()
            .map(|p| if p.is_empty() { "\"\"" } else { p })
            .collect();
        return GateStep::NeedsOwner(
            OwnerReason::ProtectedPath,
            format!("PR #{n} changes protected paths: {}", named.join(", ")),
        );
    }

    // An empty required list would let anything through; config refuses it, and so does the gate.
    if gate.required_checks.is_empty() {
        return GateStep::NeedsOwner(
            OwnerReason::Config,
            "no required checks are configured".to_string(),
        );
    }

    // 6. every check run listed, every run completed, and every required check reported. Every
    // run counts, as in M39: GitHub's latest runs (`filter=latest`) may still hold several of one
    // name, and a later success never hides a failure, so a run a workflow creates under a
    // required name cannot cover a red one.
    let listed = facts.runs.len() as u64;
    if listed < facts.runs_total {
        return GateStep::WaitForChecks(format!(
            "PR #{n} lists {listed} of {} check runs",
            facts.runs_total
        ));
    }
    // A run created while the pages are read can shift them, so one run is listed twice and
    // another not at all while the count still matches: the distinct ids must match the total.
    let distinct = facts
        .runs
        .iter()
        .map(|r| r.id)
        .collect::<std::collections::BTreeSet<u64>>()
        .len() as u64;
    if distinct != facts.runs_total {
        return GateStep::WaitForChecks(format!(
            "PR #{n} lists {distinct} distinct of {} check runs",
            facts.runs_total
        ));
    }
    if facts.runs.is_empty() {
        return GateStep::WaitForChecks(format!("no check runs on PR #{n} yet"));
    }
    let pending: Vec<String> = facts
        .runs
        .iter()
        .filter(|r| r.status != "completed")
        .map(|r| format!("{}={}", r.name, r.status))
        .collect();
    if !pending.is_empty() {
        return GateStep::WaitForChecks(format!(
            "checks on PR #{n} not finished: {}",
            pending.join(", ")
        ));
    }
    let absent: Vec<&str> = gate
        .required_checks
        .iter()
        .map(String::as_str)
        .filter(|c| !facts.runs.iter().any(|r| r.name == *c))
        .collect();
    if !absent.is_empty() {
        return GateStep::WaitForChecks(format!(
            "required checks on PR #{n} not reported: {}",
            absent.join(", ")
        ));
    }

    // 7. every run of a required check concluded success
    let red_required: Vec<String> = facts
        .runs
        .iter()
        .filter(|r| gate.required_checks.contains(&r.name))
        .filter(|r| r.conclusion.as_deref() != Some("success"))
        .map(outcome)
        .collect();
    if !red_required.is_empty() {
        return GateStep::NotYet(
            WaitReason::ChecksFailed,
            format!(
                "PR #{n} has required checks that did not succeed: {}",
                red_required.join(", ")
            ),
        );
    }

    // 8. every other run concluded in accepted_conclusions
    let red_other: Vec<String> = facts
        .runs
        .iter()
        .filter(|r| !gate.required_checks.contains(&r.name))
        .filter(|r| {
            !r.conclusion
                .as_ref()
                .is_some_and(|c| gate.accepted_conclusions.contains(c))
        })
        .map(outcome)
        .collect();
    if !red_other.is_empty() {
        return GateStep::NotYet(
            WaitReason::ChecksFailed,
            format!("PR #{n} has failing checks: {}", red_other.join(", ")),
        );
    }

    // 9. every owner comment is the same as one a finished session read: never by time
    if let Rulings::Unread(ids) = &facts.rulings {
        let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
        return GateStep::NotYet(
            WaitReason::RulingUnread,
            format!(
                "the owner's comment{} {} on the area's issue {} not read by a finished session",
                if ids.len() == 1 { "" } else { "s" },
                ids.join(", "),
                if ids.len() == 1 { "is" } else { "are" }
            ),
        );
    }

    // 10. the plan approved now is one a finished session read
    if let PlanRead::No(text) = &facts.plan {
        return GateStep::NotYet(WaitReason::PlanUnread, text.clone());
    }

    // 11. merge exactly the head that was checked
    GateStep::Merge {
        pr: n,
        sha: pr.head_sha.clone(),
    }
}

fn outcome(r: &CheckRun) -> String {
    format!(
        "{}={}",
        r.name,
        r.conclusion.as_deref().unwrap_or("no conclusion")
    )
}

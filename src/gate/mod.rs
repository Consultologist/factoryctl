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

pub mod built;
pub mod run;

use crate::config::{Gate, Labels};
use crate::events::{OwnerReason, WaitReason};
use crate::github::area::{CheckRun, PrDetail, PrFile};
use crate::protected::Protected;

/// What the gate knows about an area's pull request, all read for one head SHA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateFacts {
    /// The open PR from the area's branch into the integration branch, if any.
    pub pr: Option<PrDetail>,
    /// Every file of the PR, all pages.
    pub files: Vec<PrFile>,
    /// Every check run on the PR's head, all pages.
    pub runs: Vec<CheckRun>,
    /// How many check runs GitHub says the head has (`total_count`); more than `runs` holds
    /// means some were not listed.
    pub runs_total: u64,
    /// The owner commented on the area issue after the last session started.
    pub newer_owner_comment: bool,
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

    // 2. not a draft
    if pr.draft {
        return GateStep::NotYet(WaitReason::Draft, format!("PR #{n} is still a draft"));
    }

    // 3. not labelled needs-decision
    if pr.labels.contains(&labels.needs_decision) {
        return GateStep::NeedsOwner(
            OwnerReason::NeedsDecision,
            format!("PR #{n} is labelled {}", labels.needs_decision),
        );
    }

    // 4. the file list is complete
    let listed = facts.files.len() as u64;
    if listed < pr.changed_files {
        return GateStep::NeedsOwner(
            OwnerReason::ShortFileList,
            format!("PR #{n} lists {listed} of {} files", pr.changed_files),
        );
    }

    // 5. no protected path, old names of renamed files included. A path the matcher cannot
    // judge (empty, absolute, `..`) is reported by `matches` as protected.
    let touched: Vec<&str> = facts
        .files
        .iter()
        .flat_map(|f| std::iter::once(f.filename.as_str()).chain(f.previous_filename.as_deref()))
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

    // 9. no ruling newer than the last session
    if facts.newer_owner_comment {
        return GateStep::NotYet(
            WaitReason::RulingUnread,
            "a ruling was posted after the session started".to_string(),
        );
    }

    // 10. merge exactly the head that was checked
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

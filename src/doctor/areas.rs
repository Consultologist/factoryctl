//! The driver half's rows of the settings that act from 0.3.0 (docs/superpowers/specs/
//! 2026-12-17-0.3.0-design.md, sections 3 and 4): `plans` with `plans_by = "owner"`, `area issues`
//! with `issues_by = "owner"`, and `base changes` with `stop_on_base_change = true`. A row is there
//! only when its setting asks for it, so a build with none of them gets 0.2.2's report.
//!
//! Each check is the driver's own function, and says what the driver would stop for in the driver's
//! words. What is still to do before an area starts (a plan or an issue not there yet, a change to
//! bring in) is a `!`, since a build may start before every area is ready; a mistake is a `✗`. Every
//! call is a `GET`; a read that fails is a `✗`, never a pass.

use std::collections::BTreeMap;

use crate::config::{Author, BuildConfig, Plans};
use crate::doctor::report::Report;
use crate::driver::area::{ambiguous, no_issue_detail, owners, someone_elses_detail};
use crate::driver::base_change::stop_detail;
use crate::driver::base_changes;
use crate::driver::plan::{approved_text, check_plan_commits, no_entry, not_a_plan, too_long};
use crate::events::OwnerReason;
use crate::gate::built::{Built, is_built};
use crate::github::Gh;
use crate::github::area::{AreaIssue, issues_by_area};
use crate::protected::Protected;
use crate::session::{MAX_BODY, room_for_rulings};
use crate::tamper::{Entry, NotRead, branch_head, file_in, head_tree};

/// The rows, in order: `plans`, `area issues`, `base changes`. The first two share one read of the
/// area issues.
pub fn rows(gh: &dyn Gh, cfg: &BuildConfig, r: &mut Report) {
    let plans = matches!(cfg.areas.plans, Plans::ByOwner { .. });
    let issues = cfg.areas.issues_by == Author::Owner;
    if plans || issues {
        let areas = areas(gh, cfg);
        if plans {
            plans_row(gh, cfg, &areas, r);
        }
        if issues {
            issues_row(cfg, &areas, r);
        }
    }
    if cfg.stop_on_base_change {
        base_row(gh, cfg, r);
    }
}

/// What a listed area's issues say, as the driver reads them before an area's session.
enum Area {
    Built,
    NoIssue,
    /// More than one issue matches: the driver stops, whether or not the area is built.
    Ambiguous(Vec<AreaIssue>),
    /// One issue, the area not built (or labelled built with no merged pull request, which the driver
    /// stops for on its own).
    Unbuilt(AreaIssue),
    /// Whether it is built could not be read.
    Unread(String),
}

/// Each listed area, in the config's order; `Err` when the area issues cannot be read.
fn areas(gh: &dyn Gh, cfg: &BuildConfig) -> Result<Vec<(String, Area)>, String> {
    let mut by_area = issues_by_area(gh, cfg).map_err(|e| {
        format!(
            "which areas are built could not be read: the area issues: {e}. Check that the \
             driver user's gh login can read them (gh auth status), then run doctor again."
        )
    })?;
    Ok(cfg
        .areas
        .ids
        .iter()
        .map(|id| {
            let mut found = by_area.remove(id).unwrap_or_default();
            let area = if found.len() > 1 {
                Area::Ambiguous(found)
            } else if let Some(issue) = found.pop() {
                match is_built(gh, cfg, id, &issue) {
                    Ok(Built::Yes { .. }) => Area::Built,
                    Ok(Built::No | Built::LabelWithoutMerge) => Area::Unbuilt(issue),
                    Err(e) => Area::Unread(format!(
                        "whether area {id} is built could not be read: {e}. Run doctor again."
                    )),
                }
            } else {
                Area::NoIssue
            };
            (id.clone(), area)
        })
        .collect())
}

/// What a row found: failures (`✗`) and warnings (`!`); neither is a pass.
#[derive(Default)]
struct Found {
    fails: Vec<String>,
    warns: Vec<String>,
}

impl Found {
    fn write(self, name: &str, pass: &str, r: &mut Report) {
        if self.fails.is_empty() && self.warns.is_empty() {
            r.pass(name, pass);
        }
        for f in &self.fails {
            r.fail(name, f);
        }
        for w in &self.warns {
            r.warn(name, w);
        }
    }
}

/// `plans`: each unbuilt area's entry, and its file on the base branch's newest commit checked as the
/// driver checks the checkout's before each session; then each entry that names a commit, as `run`'s
/// start checks it.
fn plans_row(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    areas: &Result<Vec<(String, Area)>, String>,
    r: &mut Report,
) {
    let Plans::ByOwner { approved, .. } = &cfg.areas.plans else {
        return;
    };
    let base = &cfg.base_branch;
    let mut found = Found::default();
    match areas {
        Err(why) => found.fails.push(why.clone()),
        Ok(areas) => {
            // The base branch is read once, and only when an entry needs it.
            let mut files: Option<Result<BTreeMap<String, Entry>, String>> = None;
            for (area, state) in areas {
                match state {
                    Area::Built => continue,
                    Area::Unread(why) => {
                        found.fails.push(why.clone());
                        continue;
                    }
                    Area::NoIssue | Area::Ambiguous(_) | Area::Unbuilt(_) => {}
                }
                let Some(plan) = approved.get(area) else {
                    found.warns.push(format!(
                        "{}: merge its plan into {base}, then: sudo factoryctl add plan {} {area} \
                         <path>",
                        no_entry(area),
                        cfg.name
                    ));
                    continue;
                };
                let files = files.get_or_insert_with(|| base_files(gh, cfg));
                let files = match files {
                    Ok(files) => files,
                    Err(why) => {
                        found.fails.push(why.clone());
                        break;
                    }
                };
                if let Err(why) = check_plan(gh, cfg, files, area, plan) {
                    found.fails.push(why);
                }
            }
        }
    }
    for (problem, _) in check_plan_commits(gh, cfg) {
        found.fails.push(problem);
    }
    found.write(
        "plans",
        &format!("each unbuilt area's plan is on {base} as approved"),
        r,
    );
}

/// The files of the base branch's newest commit.
fn base_files(gh: &dyn Gh, cfg: &BuildConfig) -> Result<BTreeMap<String, Entry>, String> {
    let (repo, base) = (&cfg.repository, &cfg.base_branch);
    let could_not = |why: String| {
        format!(
            "the plans on {base} could not be read: {why}. Check that the driver user's gh login \
             can read them (gh auth status), then run doctor again."
        )
    };
    let head = branch_head(gh, repo, base)
        .map_err(|e| could_not(format!("cannot read branch {base}: {e}")))?;
    head_tree(gh, repo, base, &head).map_err(|(why, _)| could_not(why))
}

/// `area`'s plan on the base branch: there, a plain file, at most [`MAX_BODY`] bytes, the text the
/// config approves, and one a session request takes.
fn check_plan(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    files: &BTreeMap<String, Entry>,
    area: &str,
    plan: &crate::config::ApprovedPlan,
) -> Result<(), String> {
    let base = &cfg.base_branch;
    let what = format!("area {area}'s plan {} on {base}", plan.path);
    let bytes = match file_in(gh, &cfg.repository, files, &plan.path, base) {
        Ok(bytes) => bytes,
        Err(NotRead::Absent) => return Err(not_a_plan(cfg, plan, &what, "is not there").1),
        Err(NotRead::Why(why, _)) => return Err(format!("area {area}'s plan: {why}")),
    };
    if bytes.len() > MAX_BODY {
        return Err(too_long(&what, bytes.len() as u64).1);
    }
    let text = approved_text(cfg, area, plan, &what, bytes).map_err(|(_, why)| why)?;
    room_for_rulings(&cfg.name, area, &plan.path, &text).map_err(|too_long| {
        format!(
            "{what} cannot be sent to a session: {too_long}; nothing is cut, so no session starts. \
             Make the plan shorter"
        )
    })?;
    Ok(())
}

/// `area issues`: each unbuilt area has one issue, which the owner created.
fn issues_row(cfg: &BuildConfig, areas: &Result<Vec<(String, Area)>, String>, r: &mut Report) {
    let mut found = Found::default();
    match areas {
        Err(why) => found.fails.push(why.clone()),
        Ok(areas) => {
            for (area, state) in areas {
                match state {
                    Area::Built => {}
                    Area::NoIssue => found.warns.push(no_issue_detail(cfg, area)),
                    Area::Ambiguous(issues) => found.fails.push(ambiguous(area, issues)),
                    Area::Unbuilt(issue) if !owners(cfg, issue) => {
                        found.warns.push(someone_elses_detail(cfg, area, issue));
                    }
                    Area::Unbuilt(_) => {}
                    Area::Unread(why) => found.fails.push(why.clone()),
                }
            }
        }
    }
    found.write(
        "area issues",
        &format!("each unbuilt area has an issue {} created", cfg.gate.owner),
        r,
    );
}

/// `base changes`: the protected files the driver would report before an area's first session, and
/// stop for.
fn base_row(gh: &dyn Gh, cfg: &BuildConfig, r: &mut Report) {
    let name = "base changes";
    let protected = match Protected::for_build(cfg) {
        Ok(p) => p,
        Err(e) => {
            return r.fail(
                name,
                &format!("{e}. Correct the build's protected paths in its config."),
            );
        }
    };
    match base_changes(gh, cfg, &protected) {
        Ok(changes) if changes.is_empty() => r.pass(name, ""),
        Ok(changes) => r.warn(
            name,
            &format!(
                "{}; the run stops before the next area's first session (stop_on_base_change). {}",
                stop_detail(cfg, &changes),
                OwnerReason::BaseChanged.advice()
            ),
        ),
        Err((why, _)) => r.fail(
            name,
            &format!(
                "whether protected files changed on {} could not be read: {why}. Check that the \
                 driver user's gh login can read them (gh auth status), then run doctor again.",
                cfg.base_branch
            ),
        ),
    }
}

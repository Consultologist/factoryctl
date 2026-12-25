//! The driver half's rows of the settings that act from 0.3.0 (docs/superpowers/specs/
//! 2026-12-17-0.3.0-design.md, sections 3 and 4): `plans` with `plans_by = "owner"`, `area issues`
//! with `issues_by = "owner"`, and `base changes` always, since the driver reports those changes
//! whatever `stop_on_base_change` says (R28). The first two are there only when their setting asks for
//! them.
//!
//! Each check is the driver's own function, and says what the driver would stop for in the driver's
//! words. What is still to do before an area starts (a plan or an issue not there yet, a change to
//! bring in that does not stop the run) is a `!`, since a build may start before every area is ready;
//! a mistake, or a change the run stops for, is a `✗`. Every call is a `GET`; a read that fails is a
//! `✗`, never a pass.

use std::collections::BTreeMap;

use crate::config::{Author, BuildConfig, Plans};
use crate::doctor::report::Report;
use crate::driver::area::{ambiguous, no_issue_detail, owners, someone_elses_detail};
use crate::driver::base_change::{compared, stop_detail};
use crate::driver::plan::{approved_text, check_plan_commits, no_entry, not_a_plan, too_long};
use crate::events::OwnerReason;
use crate::gate::built::{Built, is_built};
use crate::github::area::{AreaIssue, area_pr, has_label, issues_by_area, merged_area_pr};
use crate::github::{Gh, GhError};
use crate::protected::Protected;
use crate::session::{MAX_BODY, room_for_rulings};
use crate::setup::shell::add_line;
use crate::tamper::{Entry, NotRead, branch_head, file_in, head_tree};

/// A tree entry's mode for a symbolic link, and the modes of a plain file.
const LINK: &str = "120000";
const PLAIN: [&str; 2] = ["100644", "100755"];

/// The rows, in order: `plans`, `area issues`, `base changes`. The first two share one read of the
/// area issues. Gives the areas still to build when it read them ([`still_to_build`]), so the
/// `area branches` row need not read them again.
pub fn rows(gh: &dyn Gh, cfg: &BuildConfig, r: &mut Report) -> Option<Result<Vec<String>, String>> {
    let plans = matches!(cfg.areas.plans, Plans::ByOwner { .. });
    let issues = cfg.areas.issues_by == Author::Owner;
    let mut read = None;
    if plans || issues {
        let areas = areas(gh, cfg);
        if plans {
            plans_row(gh, cfg, &areas, r);
        }
        if issues {
            issues_row(cfg, &areas, r);
        }
        read = Some(unbuilt(&areas));
    }
    base_row(gh, cfg, r);
    read
}

/// The areas still to build, in the config's order: every listed area but those the driver counts
/// as built (an area whose state cannot be read, or that two issues match, is still to build).
/// `Err` when the area issues cannot be read.
pub fn still_to_build(gh: &dyn Gh, cfg: &BuildConfig) -> Result<Vec<String>, String> {
    unbuilt(&areas(gh, cfg))
}

fn unbuilt(areas: &Result<Vec<(String, Area)>, String>) -> Result<Vec<String>, String> {
    match areas {
        Ok(a) => Ok(a
            .iter()
            .filter(|(_, state)| !matches!(state, Area::Built))
            .map(|(id, _)| id.clone())
            .collect()),
        Err(why) => Err(why.clone()),
    }
}

/// What a listed area's issues say, as the driver reads them before an area's session.
enum Area {
    Built,
    NoIssue,
    /// More than one issue matches: the driver stops, whether or not the area is built.
    Ambiguous(Vec<AreaIssue>),
    /// One issue, the area not built and not one the driver marks built (or labelled built with no
    /// merged pull request, which the driver stops for on its own).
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
                let built = match is_built(gh, cfg, id, &issue) {
                    Ok(Built::Yes { .. }) => Ok(true),
                    Ok(Built::No) => marked_by_the_driver(gh, cfg, id, &issue),
                    Ok(Built::LabelWithoutMerge) => Ok(false),
                    Err(e) => Err(e),
                };
                match built {
                    Ok(true) => Area::Built,
                    Ok(false) => Area::Unbuilt(issue),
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

/// Whether the driver marks `area` built on its next pass, though `issue` lacks the built label: no
/// needs-decision label, no open pull request from its branch, and a merged one, the evidence the
/// driver repairs it on, whoever filed the issue (R27). Read in the driver's order (`no_open_pr`
/// and `someone_elses` in `src/driver/area.rs`): the open pull request first, so with one open the
/// merged read is never made. [`still_to_build`], and so the `area branches` row, shares this.
fn marked_by_the_driver(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    area: &str,
    issue: &AreaIssue,
) -> Result<bool, GhError> {
    if has_label(&issue.labels, &cfg.labels.needs_decision) {
        return Ok(false);
    }
    if area_pr(gh, cfg, area)?.is_some() {
        return Ok(false);
    }
    Ok(merged_area_pr(gh, cfg, area)?.is_some())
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
                        "{}: merge its plan into {base}, then: `{}`",
                        no_entry(area),
                        add_line("add plan", &cfg.name, &[area, "<path>"])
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
    if let Some(why) = not_plain(files, &plan.path) {
        return Err(not_a_plan(cfg, plan, &what, &why).1);
    }
    let bytes = match file_in(gh, &cfg.repository, files, &plan.path, base) {
        Ok(bytes) => bytes,
        Err(NotRead::Absent) => return Err(not_a_plan(cfg, plan, &what, "is not there").1),
        // What is left is a blob that could not be read.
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

/// Why `path` in the tree `files` is no file a plan may be, in the words the driver uses for the
/// checkout (a folder or a submodule there is "not a plain file"); `None` for a plain file.
fn not_plain(files: &BTreeMap<String, Entry>, path: &str) -> Option<String> {
    let mut so_far = String::new();
    for part in path.split('/').collect::<Vec<_>>().split_last()?.1 {
        so_far.push_str(part);
        if files.get(&so_far).is_some_and(|e| e.mode == LINK) {
            return Some(format!("is behind a symbolic link ({so_far})"));
        }
        so_far.push('/');
    }
    match files.get(path) {
        Some(e) if e.mode == LINK => Some("is a symbolic link".to_string()),
        Some(e) if PLAIN.contains(&e.mode.as_str()) => None,
        Some(_) => Some("is not a plain file".to_string()),
        None if files.keys().any(|f| f.starts_with(&format!("{path}/"))) => {
            Some("is not a plain file".to_string())
        }
        None => Some("is not there".to_string()),
    }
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

/// `base changes`: the protected files the driver reports before an area's first session, and stops
/// for with `stop_on_base_change = true` (R28).
fn base_row(gh: &dyn Gh, cfg: &BuildConfig, r: &mut Report) {
    let name = "base changes";
    let (base, integration) = (&cfg.base_branch, &cfg.integration_branch);
    let protected = match Protected::for_build(cfg) {
        Ok(p) => p,
        Err(e) => {
            return r.fail(
                name,
                &format!("{e}. Correct the build's protected paths in its config."),
            );
        }
    };
    let found = match compared(gh, cfg, &protected) {
        Ok(found) => found,
        Err((why, _)) => {
            return r.fail(
                name,
                &format!(
                    "whether protected files changed on {base} could not be read: {why}. Check \
                     that the driver user's gh login can read them (gh auth status), then run \
                     doctor again."
                ),
            );
        }
    };
    let short = |sha: &str| sha.get(..7).unwrap_or(sha).to_string();
    let base_at = short(&found.base_at);
    if found.changes.is_empty() {
        let compared = match &found.integration_at {
            Some(at) => format!(
                "no protected file changed on {base} (at {base_at}) that {integration} (at {}) \
                 lacks",
                short(at)
            ),
            None => format!(
                "{integration} does not exist yet, so nothing on {base} (at {base_at}) is missing \
                 from it"
            ),
        };
        return r.pass(name, &compared);
    }
    let detail = stop_detail(cfg, &found.changes);
    let advice = OwnerReason::BaseChanged.advice();
    if cfg.stop_on_base_change {
        r.fail(
            name,
            &format!("{detail}; the run stops before the next area's first session. {advice}"),
        );
    } else {
        r.warn(
            name,
            &format!(
                "{detail}; the run goes on and logs them (stop_on_base_change = false). {advice}"
            ),
        );
    }
}

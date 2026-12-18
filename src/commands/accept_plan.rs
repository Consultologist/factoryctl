//! `factoryctl accept plan <build> <area>`: the owner confirms the plan that replaced an area's
//! approved one after its sessions began (`plan_changed`, with `stop_on_plan_change = true`) (0.3.0,
//! #63).
//!
//! As the driver user, at a terminal only, and refused while a driver runs: it holds the run lock
//! throughout. It shows the earlier plan's SHA-256, or that it is not known, and the one in the config,
//! asks, and records the latter as accepted: good for that plan only, until a session is given it.

use super::accept::Confirm;
use super::{Env, plain};
use crate::config::{ApprovedPlan, Plans};
use crate::events::Event;
use crate::gate::built::{Built, is_built};
use crate::github::Gh;
use crate::github::area::{area_issues, numbers};
use crate::state::{Counts, PlansRecord, RunLock, StateError};
use std::io::Write;

/// The config's plan for `area`, when the config is one where a replaced plan is accepted.
fn plan_of<'a>(env: &'a Env, area: &str) -> Result<&'a ApprovedPlan, String> {
    let build = &env.cfg.name;
    if !env.cfg.areas.ids.iter().any(|a| a == area) {
        return Err(format!(
            "build {build} has no area {area}; its areas are: {}",
            env.cfg.areas.ids.join(", ")
        ));
    }
    let Plans::ByOwner {
        stop_on_change,
        approved,
    } = &env.cfg.areas.plans
    else {
        return Err(format!(
            "build {build} has no approved plans (areas.plans_by is \"session\"): nothing to accept"
        ));
    };
    let Some(plan) = approved.get(area) else {
        return Err(format!(
            "[areas.plans] has no plan for area {area}: approve one first (`sudo factoryctl add plan \
             {build} {area} <path>`)"
        ));
    };
    if !stop_on_change {
        return Err(format!(
            "nothing to accept: areas.stop_on_plan_change is false in build {build}, so the area's \
             next session is given the plan in the config and told that it changed"
        ));
    }
    Ok(plan)
}

/// Refuses an area that is built: no session will be given its plan.
fn not_built(env: &Env, gh: &dyn Gh, area: &str) -> Result<(), String> {
    let issues = area_issues(gh, env.cfg, area)
        .map_err(|e| format!("finding the issue of area {area}: {e}; nothing was saved"))?;
    let issue = match issues.as_slice() {
        [] => return Ok(()),
        [one] => one,
        several => {
            return Err(format!(
                "issues {} all match area {area}, so whether it is built cannot be told; retitle \
                 all but one, or take the area label off, first (nothing was saved)",
                numbers(several)
            ));
        }
    };
    match is_built(gh, env.cfg, area, issue) {
        Ok(Built::Yes { pr }) => Err(format!(
            "area {area} is built (PR #{pr} is merged): no session will be given its plan, so there \
             is nothing to accept"
        )),
        Ok(Built::No | Built::LabelWithoutMerge) => Ok(()),
        Err(e) => Err(format!(
            "checking whether area {area} is built: {e}; nothing was saved"
        )),
    }
}

pub fn run(
    env: &Env,
    gh: &dyn Gh,
    area: &str,
    confirm: Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("accept plan {build} {area}"))?;
    let plan = plan_of(env, area)?;
    let Confirm::Ask(input) = confirm else {
        return Err(format!(
            "a replaced plan is accepted only on confirmation at a terminal: run `factoryctl accept \
             plan {build} {area}` on a terminal; nothing was saved"
        ));
    };
    // Held until the end, so no driver starts while the record is being changed.
    let _lock = match RunLock::acquire_in(env.lock_dir, build) {
        Ok(l) => l,
        Err(StateError::Locked { .. }) => {
            return Err(format!(
                "a driver of build {build} is running: stop it first (`factoryctl stop session \
                 {build}`), then accept; nothing was saved"
            ));
        }
        Err(e) => return Err(format!("the run lock: {e}; nothing was saved")),
    };
    not_built(env, gh, area)?;
    let state = |e: StateError| format!("{e}; nothing was saved");
    let mut record = PlansRecord::load(env.paths).map_err(state)?;
    let sessions = Counts::load(env.paths).map_err(state)?.used(area);
    let mut plans = record.area(area);
    let Some(replaced) = plans.replaced_by(&plan.sha256, sessions) else {
        return Err(format!(
            "nothing to accept: area {area}'s plan was not replaced since a session was given it, or \
             the area had no session"
        ));
    };
    if replaced.accepted {
        return Err(format!(
            "nothing to accept: area {area}'s plan, SHA-256 {}, is accepted already; run the build: \
             `factoryctl run background {build}`",
            plan.sha256
        ));
    }
    let w = |e: std::io::Error| e.to_string();
    let earlier = match &replaced.from {
        Some(from) => format!("SHA-256 {}", plain(from)),
        None => "not known (its record is lost, or sessions ran without an approved plan)".into(),
    };
    writeln!(
        out,
        "Area {area}'s approved plan was replaced, or may have been, after its sessions began:\n  \
         the plan its last session had: {earlier}\n  \
         the plan in the config now:    SHA-256 {}\n                                 {}\n\
         Once accepted, the next session is given the plan in the config, and told to compare the \
         earlier sessions' work with it.\n\
         If you did not replace it, do not accept it: find out who changed the config first.",
        plan.sha256,
        plain(&plan.path)
    )
    .map_err(w)?;
    write!(out, "Accept this plan? [y/N] ").map_err(w)?;
    out.flush().map_err(w)?;
    let mut answer = String::new();
    input.read_line(&mut answer).map_err(w)?;
    let answer = answer.trim();
    if !(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")) {
        return Err("not accepted: nothing was saved".into());
    }
    plans.accepted = Some(plan.sha256.clone());
    record.areas.insert(area.to_string(), plans);
    record.save(env.paths).map_err(|e| e.to_string())?;
    env.record(
        Event::PlanAccepted {
            area: area.to_string(),
            from: replaced.from,
            to: plan.sha256.clone(),
        },
        err,
    )
    .map_err(|e| {
        format!("the plan was accepted and saved, but the event could not be written: {e}")
    })?;
    writeln!(
        out,
        "Accepted. Run the build again: `factoryctl run background {build}`."
    )
    .map_err(w)
}

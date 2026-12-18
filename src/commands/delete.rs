//! `factoryctl delete logs unlisted|unneeded <build>` (0.3.0, #94): the owner deletes old session
//! logs by hand. `unlisted` deletes the logs of the areas no longer in `ids`, at once; `unneeded`
//! does that and also deletes what the limits of `/etc/factoryctl/factoryctl.toml` say now, as the
//! driver's clean-up would. Neither deletes the logs of an area in `ids` that is not built, nor
//! `driver.log`: with GitHub unreadable no area counts as built.
//!
//! As the driver user, at a terminal only, and refused while a driver runs: it holds the run lock
//! throughout. It lists the areas with the number of files and their size, asks `[y/N]`, then
//! deletes (only names factoryctl gives a session log, plain files directly in `logs/`, no link
//! followed) and writes `logs_removed`.

use super::Env;
use super::accept::Confirm;
use crate::config::BuildConfig;
use crate::config::tool::{load_tool_owned, refusal};
use crate::events::Event;
use crate::gate::built::{Built, is_built};
use crate::github::Gh;
use crate::github::area::issues_by_area;
use crate::state::prune::{
    LogFile, count_text, driver_log_bytes, log_files, remove, size_text, to_delete, unlisted,
};
use crate::state::{RunLock, StateError};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Which logs `delete logs` deletes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// The logs of the areas not in `ids`, at once.
    Unlisted,
    /// Those, and what the limits say now.
    Unneeded,
}

impl Which {
    /// The mode's word on the command line.
    pub fn word(self) -> &'static str {
        match self {
            Which::Unlisted => "unlisted",
            Which::Unneeded => "unneeded",
        }
    }
}

/// The listed areas that are built: one issue with the built label and a merged pull request
/// from the area's branch behind it ([`is_built`]). An area with no issue, several, or the label
/// alone is not. A read that fails is an `Err`, never "none built".
pub fn built_areas(gh: &dyn Gh, cfg: &BuildConfig) -> Result<BTreeSet<String>, String> {
    let mut by_area =
        issues_by_area(gh, cfg).map_err(|e| format!("reading the area issues: {e}"))?;
    let mut built = BTreeSet::new();
    for id in &cfg.areas.ids {
        let found = by_area.remove(id).unwrap_or_default();
        let [issue] = found.as_slice() else {
            continue;
        };
        match is_built(gh, cfg, id, issue) {
            Ok(Built::Yes { .. }) => {
                built.insert(id.clone());
            }
            Ok(Built::No | Built::LabelWithoutMerge) => {}
            Err(e) => return Err(format!("reading whether area {id} is built: {e}")),
        }
    }
    Ok(built)
}

/// `delete logs <which> <build>`. `tool` is the tool's own config and `tool_owner` who must own
/// it (0 but in tests); `gh` is read by `unneeded` only.
#[allow(clippy::too_many_arguments)]
pub fn logs(
    env: &Env,
    gh: &dyn Gh,
    tool: &Path,
    tool_owner: u32,
    which: Which,
    confirm: Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let cfg = env.cfg;
    let build = &cfg.name;
    let again = format!("delete logs {} {build}", which.word());
    env.require_driver_user(&again)?;
    let Confirm::Ask(input) = confirm else {
        return Err(format!(
            "old session logs are deleted only on confirmation at a terminal: run `factoryctl \
             {again}` on a terminal; nothing was deleted"
        ));
    };
    // Held until the end, so no driver starts, and no session writes a log, while they go.
    let _lock = match RunLock::acquire_in(env.lock_dir, build) {
        Ok(l) => l,
        Err(StateError::Locked { .. }) => {
            return Err(format!(
                "a driver of build {build} is running: stop it first (`factoryctl stop session \
                 {build}`), then delete; nothing was deleted"
            ));
        }
        Err(e) => return Err(format!("the run lock: {e}; nothing was deleted")),
    };
    let w = |e: std::io::Error| e.to_string();
    let found = log_files(env.paths).map_err(|e| {
        format!(
            "the session logs in {} cannot be read: {e}; nothing was deleted",
            env.paths.logs().display()
        )
    })?;
    let ids = &cfg.areas.ids;
    let mut gone: BTreeSet<PathBuf> = unlisted(&found, ids).into_iter().collect();
    if which == Which::Unneeded {
        let limits = load_tool_owned(tool, tool_owner)
            .map_err(|e| format!("{}; nothing was deleted", refusal(&e)))?;
        let built = match built_areas(gh, cfg) {
            Ok(b) => b,
            Err(e) => {
                writeln!(
                    out,
                    "Which areas are built could not be read ({}), so no log of an area in the \
                     build's config is deleted.",
                    crate::service::shown(&e)
                )
                .map_err(w)?;
                BTreeSet::new()
            }
        };
        let finished = ids.iter().all(|id| built.contains(id));
        let driver_log =
            driver_log_bytes(env.paths).map_err(|e| format!("{e}; nothing was deleted"))?;
        gone.extend(to_delete(
            &found, driver_log, ids, &built, finished, &limits, env.now,
        ));
    }
    let chosen: Vec<&LogFile> = found.iter().filter(|l| gone.contains(&l.path)).collect();
    if chosen.is_empty() {
        let what = match which {
            Which::Unlisted => {
                "no session log belongs to an area that is not in the build's config"
            }
            Which::Unneeded => {
                "no session log belongs to an area that is not in the build's config, and the \
                 limits in /etc/factoryctl/factoryctl.toml delete none now"
            }
        };
        writeln!(out, "Nothing to delete: {what}.").map_err(w)?;
        return Ok(());
    }
    show(ids, &chosen, out).map_err(w)?;
    let bytes = chosen.iter().fold(0u64, |t, l| t.saturating_add(l.bytes));
    write!(
        out,
        "Delete these {}, {}? [y/N] ",
        count_text(chosen.len() as u64, "file"),
        size_text(bytes)
    )
    .map_err(w)?;
    out.flush().map_err(w)?;
    let mut answer = String::new();
    input.read_line(&mut answer).map_err(w)?;
    let answer = answer.trim();
    if !(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")) {
        return Err("not deleted: nothing was deleted".into());
    }
    let paths: Vec<PathBuf> = chosen.iter().map(|l| l.path.clone()).collect();
    let done = remove(&env.paths.logs(), &paths);
    let failed = done.failed_text();
    env.record(
        Event::LogsRemoved {
            files: done.files,
            bytes: done.bytes,
            detail: failed.clone(),
        },
        err,
    )
    .map_err(|e| {
        format!(
            "{} ({}) deleted, but the event could not be written: {e}",
            count_text(done.files, "file"),
            size_text(done.bytes)
        )
    })?;
    writeln!(
        out,
        "Deleted {}, {}.",
        count_text(done.files, "file"),
        size_text(done.bytes)
    )
    .map_err(w)?;
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed)
    }
}

/// Each area's files and size, in the config's order, then the areas no longer in it by name.
fn show(ids: &[String], chosen: &[&LogFile], out: &mut dyn Write) -> std::io::Result<()> {
    let mut by_area: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for l in chosen {
        let e = by_area.entry(l.area.as_str()).or_default();
        e.0 += 1;
        e.1 = e.1.saturating_add(l.bytes);
    }
    writeln!(out, "These session logs would be deleted:")?;
    let listed = ids.iter().filter_map(|id| {
        by_area
            .get(id.as_str())
            .map(|n| (id.as_str(), *n, String::new()))
    });
    let not_listed = by_area
        .iter()
        .filter(|(a, _)| !ids.iter().any(|id| id == *a))
        .map(|(a, n)| (*a, *n, " (not in the build's config)".to_string()));
    for (area, (files, bytes), note) in listed.chain(not_listed) {
        writeln!(
            out,
            "  area {area}{note}: {}, {}",
            count_text(files, "file"),
            size_text(bytes)
        )?;
    }
    Ok(())
}

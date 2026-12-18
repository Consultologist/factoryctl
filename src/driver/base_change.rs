//! Protected files that changed on the base branch during the build (0.3.0, #84;
//! docs/superpowers/specs/2026-12-17-0.3.0-design.md, section 4).
//!
//! The integration branch was made from the base branch, so it has the owner's later change to a
//! protected file only once the owner brings it in (docs/03, "Bringing the base branch into the
//! integration branch"). Before an area's first session the driver says which files that is about,
//! or stops, as `stop_on_base_change` says. It never merges the branches itself.

use std::collections::{BTreeMap, BTreeSet};

use super::{Before, Driver, GITHUB_TRIES, RETRY, stop_before};
use crate::config::{BuildConfig, Plans};
pub use crate::events::BaseChange;
use crate::events::{OwnerReason, base_change_names};
use crate::github::history::merge_base;
use crate::github::{Gh, GhError};
use crate::protected::Protected;
use crate::tamper::{Entry, branch_head, commit_tree, head_commit};

/// The protected files that changed on the base branch since the commit where the two branches meet,
/// and that differ now between the base and the integration branch, by path. A change is in the mode
/// or the content; a link or a submodule counts as a file does.
///
/// The files named in `[areas.plans]` are left out, whatever pattern covers them: the driver hands
/// those to the sessions itself.
///
/// The two branches are read once, and then only fixed commits. An integration branch that is not
/// there yet has nothing to report, since `run` makes it from the base branch. Anything that cannot
/// be read, a truncated tree too, is an error, with whether it is an outage: never "no change".
pub fn base_changes(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    protected: &Protected,
) -> Result<Vec<BaseChange>, (String, bool)> {
    Ok(compared(gh, cfg, protected)?.changes)
}

/// What [`base_changes`] compared, for `doctor` to say.
pub(crate) struct Compared {
    /// The base branch's newest commit.
    pub(crate) base_at: String,
    /// The integration branch's, `None` when it is not there yet.
    pub(crate) integration_at: Option<String>,
    pub(crate) changes: Vec<BaseChange>,
}

/// [`base_changes`], with the commits it compared.
pub(crate) fn compared(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    protected: &Protected,
) -> Result<Compared, (String, bool)> {
    let repo = &cfg.repository;
    let cannot =
        |branch: &str, e: &GhError| (format!("cannot read branch {branch}: {e}"), e.kind.waits());
    // The base branch first: once it is read, a 404 is the integration branch's own, not the
    // repository's.
    let base = &cfg.base_branch;
    let head = branch_head(gh, repo, base).map_err(|e| cannot(base, &e))?;
    let base_at = head_commit(base, &head).map_err(|e| (e, false))?;
    let integration = &cfg.integration_branch;
    let nothing = |integration_at: Option<&String>| Compared {
        base_at: base_at.clone(),
        integration_at: integration_at.cloned(),
        changes: Vec::new(),
    };
    let head = match branch_head(gh, repo, integration) {
        Ok(head) => head,
        Err(e) if e.status == Some(404) && !e.kind.waits() => return Ok(nothing(None)),
        Err(e) => return Err(cannot(integration, &e)),
    };
    let integration_at = head_commit(integration, &head).map_err(|e| (e, false))?;
    if base_at == integration_at {
        return Ok(nothing(Some(&integration_at)));
    }
    let met_at = merge_base(gh, repo, &base_at, &integration_at).map_err(|e| {
        (
            format!("cannot tell where {base} and {integration} meet: {e}"),
            e.kind.waits(),
        )
    })?;
    // Nothing on the base branch that the integration branch does not have.
    if met_at == base_at {
        return Ok(nothing(Some(&integration_at)));
    }
    let met = commit_tree(gh, repo, &met_at)?;
    let base = commit_tree(gh, repo, &base_at)?;
    let integration = commit_tree(gh, repo, &integration_at)?;
    Ok(Compared {
        changes: changed(cfg, protected, &met, &base, &integration),
        base_at,
        integration_at: Some(integration_at),
    })
}

type Tree = BTreeMap<String, Entry>;

/// The rule of [`base_changes`], on the three trees.
fn changed(
    cfg: &BuildConfig,
    protected: &Protected,
    met: &Tree,
    base: &Tree,
    integration: &Tree,
) -> Vec<BaseChange> {
    let plans: BTreeSet<&str> = match &cfg.areas.plans {
        Plans::BySession => BTreeSet::new(),
        Plans::ByOwner { approved, .. } => approved.values().map(|p| p.path.as_str()).collect(),
    };
    let paths: BTreeSet<&String> = met.keys().chain(base.keys()).collect();
    paths
        .into_iter()
        .filter(|path| !plans.contains(path.as_str()) && protected.matches(path).is_some())
        .filter(|path| {
            let now = base.get(*path);
            now != met.get(*path) && now != integration.get(*path)
        })
        .map(|path| BaseChange {
            path: path.clone(),
            both_sides: integration.get(path) != met.get(path),
        })
        .collect()
}

/// [`base_changes`] before an area's first session, tried as the tamper check is: three times, a
/// minute apart, then an outage is waited out and anything else is the owner's. The stop file and an
/// interrupt are obeyed in between.
pub(super) fn before_first_session(d: &Driver) -> Result<Vec<BaseChange>, Before> {
    let mut tries = 0;
    loop {
        let (why, waits) = match base_changes(d.gh, d.cfg, d.protected) {
            Ok(changes) => return Ok(changes),
            Err(e) => e,
        };
        tries += 1;
        if tries >= GITHUB_TRIES {
            let why = format!(
                "whether protected files changed on {} could not be read: {why} ({tries} tries)",
                d.cfg.base_branch
            );
            if !waits {
                return Err(Before::Owner(OwnerReason::GithubError, why));
            }
            return Err(stop_before(d, None).unwrap_or(Before::Outage(why)));
        }
        if let Some(stop) = stop_before(d, Some(RETRY)) {
            return Err(stop);
        }
    }
}

/// The stop's detail, with `stop_on_base_change = true`. `doctor` says the same.
pub(crate) fn stop_detail(cfg: &BuildConfig, changes: &[BaseChange]) -> String {
    format!(
        "protected files changed on {}, and {} does not have the changes: {}",
        cfg.base_branch,
        cfg.integration_branch,
        base_change_names(changes)
    )
}

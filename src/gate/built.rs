//! "Built" is checked, not trusted: the built label counts only with a merged pull request from
//! the area's branch into the integration branch behind it. A session can add a label.

use crate::config::BuildConfig;
use crate::github::area::{AreaIssue, merged_area_pr};
use crate::github::{Gh, GhError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Built {
    /// Labelled, and PR `pr` is merged.
    Yes { pr: u64 },
    /// Not labelled: the area is not built.
    No,
    /// Labelled but no merged area PR: the driver stops (exit 3).
    LabelWithoutMerge,
}

/// The label must match `labels.built` exactly; without it no GitHub call is made.
pub fn is_built(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    area: &str,
    issue: &AreaIssue,
) -> Result<Built, GhError> {
    if !issue.labels.iter().any(|l| l == &cfg.labels.built) {
        return Ok(Built::No);
    }
    Ok(match merged_area_pr(gh, cfg, area)? {
        Some(pr) => Built::Yes { pr },
        None => Built::LabelWithoutMerge,
    })
}

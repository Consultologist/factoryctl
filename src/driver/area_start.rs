//! The commit an area started from (final review of 0.3.0's plan 2, I1).
//!
//! The session that creates an area's branch chooses the commit it starts from: a branch made from
//! an older commit on the integration branch's first-parent line, pushed as usual, would put every
//! later session of the area on the owner's older files. So before the area's first session the
//! driver records the integration branch's newest commit in `sessions.toml`, saved before the
//! session is counted, and the worktree check accepts "behind" only as far back as that
//! ([`crate::tamper::check_worktree`]). The commit is read before the update request, and with
//! nothing recorded and no session counted it bounds that first check too (plan 2's carried C1).

use super::{Before, Driver, GITHUB_TRIES, RETRY, stop_before};
use crate::events::OwnerReason;
use crate::state::{Counts, Start, StateError};
use crate::tamper::{branch_head, head_commit};

/// The commit `area`'s worktree check is bounded by: `None` before the area's first session, and
/// for an area that had sessions before records were kept (its next session records one). A
/// record that is gone or is not a commit id is the owner's: never unbounded.
pub(super) fn bound(d: &Driver, area: &str, start: Start) -> Result<Option<String>, String> {
    let file = d.paths.counts();
    let file = file.display();
    match start {
        Start::Recorded(commit) => Ok(Some(commit)),
        Start::NotYet | Start::Unrecorded => Ok(None),
        Start::Missing => Err(format!(
            "{file} has no record of the commit area {area} started from \
             (integration_at_start), though the area has had sessions: without it, how far \
             behind its worktree may be cannot be told. Check the area's branch, then put the \
             record back under [areas.\"{area}\"], or set it to \"unrecorded\" to record {}'s \
             newest commit at the next session",
            d.cfg.integration_branch
        )),
        Start::Unreadable(value) => Err(format!(
            "{file}: the commit area {area} started from (integration_at_start) is {value:?}, \
             not a commit id: without it, how far behind its worktree may be cannot be told. \
             Check the area's branch, then correct the record, or set it to \"unrecorded\" to \
             record {}'s newest commit at the next session",
            d.cfg.integration_branch
        )),
    }
}

/// Records `at`, the integration branch's newest commit read before the update ([`newest`]), as
/// the one `area` started from, saved before the session is counted.
pub(super) fn record(d: &Driver, area: &str, at: &str) -> Result<(), Before> {
    Counts::update(d.paths, |c| {
        c.record_start(area, at);
        Ok::<_, StateError>(())
    })
    .map_err(|e| {
        Before::Owner(
            OwnerReason::Config,
            format!("the commit area {area} starts from cannot be saved: {e}"),
        )
    })
}

/// The integration branch's newest commit, from GitHub, read before the update request (plan 2's
/// carried C1): the update fetches after it, so the commit the area's first session starts from is
/// this one or a later one on the branch, never an earlier one, even when the owner merges into
/// the branch during the update. Tried as the tamper check is: three times, a minute apart, then an
/// outage is waited out and anything else is the owner's. A read that fails is never "nothing".
pub(super) fn newest(d: &Driver) -> Result<String, Before> {
    let branch = &d.cfg.integration_branch;
    let mut tries = 0;
    loop {
        let (why, waits) = match branch_head(d.gh, &d.cfg.repository, branch) {
            Ok(head) => match head_commit(branch, &head) {
                Ok(at) => return Ok(at),
                Err(e) => (e, false),
            },
            Err(e) => (format!("cannot read branch {branch}: {e}"), e.kind.waits()),
        };
        tries += 1;
        if tries >= GITHUB_TRIES {
            let why = format!(
                "the commit the area starts from could not be recorded: {why} ({tries} tries)"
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

/// The line in the session's log of an area that had sessions before records were kept, once: the
/// session that records it.
pub(super) fn recorded_line(d: &Driver, area: &str, at: &str) -> String {
    let branch = &d.cfg.integration_branch;
    format!(
        "factoryctl-driver: area {area} had sessions before the commit it started from was \
         recorded, so this session's worktree was not bounded by one: {at}, {branch}'s newest \
         commit, is recorded now, and from the next session on the worktree may be behind \
         {branch} only as far as that"
    )
}

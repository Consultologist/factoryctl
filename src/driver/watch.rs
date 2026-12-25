//! The driver's looks at the owner's comments, and the step after a session (0.2.0, Task 14;
//! docs/03, "After a session"; docs/06, "Rulings").
//!
//! A look reads every unbuilt area's issue and its comments, compares them with `comments.json`
//! ([`AreaRecord::compare`]) and saves the record before anything counts it or acts on it. A stop
//! found in any area wins over everything else in that look; it saves nothing. A missing comment,
//! an unexplained change or an issue in doubt is read again twice, a minute apart, first.
//!
//! Only a session that finished (`Exited(0)`) can mark rulings and the approved plan it was given read,
//! and with a plan or a ruling unread only when it left a valid receipt: no time is ever compared.

use std::collections::BTreeMap;

use super::area::tried;
use super::failed::github_wait;
use super::{Driver, RETRY, Step, emit, interrupt, owner, owner_or_interrupt};
use crate::events::{Event, OwnerReason, WaitWhy};
use crate::gate::receipt_ok;
use crate::github::area::{
    AreaIssue, area_head, area_issues, issues_by_area, merged_area_pr, numbers_and_creators,
};
use crate::github::comments::{IssueLook, is_owner, look};
use crate::session::Interrupt;
use crate::state::DriverStatus;
use crate::state::after::{self, AfterSession, Snapshot};
use crate::state::comments::{AreaRecord, Change, Record, describe};

/// What a look found.
pub(super) enum Looked {
    /// Nothing stops: the record, as saved, and what was read of each watched area's issue (its
    /// number and comments).
    Clean {
        record: Record,
        looks: BTreeMap<String, (u64, IssueLook)>,
        /// The areas' issues as this look read them: the pass that follows reads them here,
        /// not again (0.4.0, #128).
        issues: BTreeMap<String, Vec<AreaIssue>>,
    },
    /// Stop for the owner, naming the area where it was found.
    Stop(String, OwnerReason, String),
    /// GitHub could not be reached, or was busy, past every try (0.2.0, Task 15): nothing
    /// saved; the caller waits it out within the area's cap and looks again.
    Outage(String),
    /// Interrupted while reading again: nothing saved; the run obeys the interrupt.
    Interrupted(Interrupt),
}

/// One read of every area, before any re-read.
enum Once {
    Clean {
        record: Record,
        looks: BTreeMap<String, (u64, IssueLook)>,
        /// The owner's edits per area: what `comments_updated` names.
        edited: Vec<(String, Vec<u64>)>,
        /// The listed areas found built (their label, with a merged PR behind it), for the
        /// clean-up of the session logs (0.3.0, #94).
        built: std::collections::BTreeSet<String>,
    },
    Stop {
        area: String,
        reason: OwnerReason,
        detail: String,
        /// Read again before it stops.
        rereads: bool,
    },
}

/// How many times a change that may be GitHub's late answer is read again before it stops.
const REREADS: u32 = 2;

/// A look at every unbuilt area of the config, whatever `run --from` names. `area` is the one
/// being built, named by a stop that belongs to no area (a record or GitHub that cannot be read).
/// What does not stop is saved before it is returned, and the owner's own edits are notified.
pub(super) fn look_all(d: &Driver, area: &str) -> Step<Looked> {
    let record = match Record::load(d.paths) {
        Ok(r) => r,
        Err(e) => {
            return Ok(Looked::Stop(
                area.to_string(),
                OwnerReason::Config,
                format!(
                    "the record of the owner's comments cannot be read: {e}; no session starts \
                     and no merge is made until it can"
                ),
            ));
        }
    };
    let mut rereads = 0;
    loop {
        // Read again with every try: a second look may be for a late answer about an issue.
        let issues = match tried(d.clock, || issues_by_area(d.gh, d.cfg)) {
            Ok(i) => i,
            Err(e) => {
                let (e, outage) = failed_read("finding the areas' issues".to_string(), &e);
                if outage {
                    return Ok(Looked::Outage(e));
                }
                return Ok(Looked::Stop(area.to_string(), OwnerReason::GithubError, e));
            }
        };
        match look_once(d, &record, &issues) {
            Err((e, true)) => return Ok(Looked::Outage(e)),
            Err((e, false)) => {
                return Ok(Looked::Stop(area.to_string(), OwnerReason::GithubError, e));
            }
            Ok(Once::Stop { rereads: true, .. }) if rereads < REREADS => {
                d.clock.sleep(RETRY);
                if let Some(i) = d.clock.interrupted() {
                    return Ok(Looked::Interrupted(i));
                }
                rereads += 1;
            }
            Ok(Once::Stop {
                area,
                reason,
                detail,
                ..
            }) => return Ok(Looked::Stop(area, reason, detail)),
            Ok(Once::Clean {
                record: next,
                looks,
                edited,
                built,
            }) => {
                if next != record
                    && let Err(e) = next.save(d.paths)
                {
                    return Ok(Looked::Stop(
                        area.to_string(),
                        OwnerReason::Config,
                        format!(
                            "the record of the owner's comments cannot be saved: {e}; no session \
                             starts and no merge is made until it can"
                        ),
                    ));
                }
                for (a, ids) in edited {
                    emit(d, Event::CommentsUpdated { area: a, ids })?;
                }
                d.built_seen.looked(built);
                return Ok(Looked::Clean {
                    record: next,
                    looks,
                    issues,
                });
            }
        }
    }
}

/// A failed GitHub read's text, and whether it is waited out.
fn failed_read(what: String, e: &crate::github::GhError) -> (String, bool) {
    (format!("{what}: {e}"), e.kind.waits())
}

/// One read of every area against `record`, its issues as `by_area` lists them. A GitHub read
/// that fails three times, a minute apart, is the `Err`, with whether it is an outage to wait
/// out.
fn look_once(
    d: &Driver,
    record: &Record,
    by_area: &BTreeMap<String, Vec<AreaIssue>>,
) -> Result<Once, (String, bool)> {
    let (gh, cfg, clock) = (d.gh, d.cfg, d.clock);
    let owner = &cfg.gate.owner;
    let mut next = Record::default();
    let mut looks = BTreeMap::new();
    let mut edited = Vec::new();
    let mut built = std::collections::BTreeSet::new();
    let mut ambiguous: Vec<(String, String)> = Vec::new();
    let mut changes: Vec<(String, Option<u64>, Vec<Change>)> = Vec::new();
    for area in &cfg.areas.ids {
        let found = by_area.get(area).map(Vec::as_slice).unwrap_or(&[]);
        if found.len() > 1 {
            ambiguous.push((area.clone(), numbers_and_creators(found)));
            continue;
        }
        let issue = found.first();
        // Built (its label, with its merged PR behind it): no longer watched, its record dropped.
        // One found built earlier in this run is not read again while labelled (0.4.0, #128):
        // its own pass still checks the PR, and stops the run if it is gone.
        if let Some(i) = issue
            && i.labels.contains(&cfg.labels.built)
            && (d.built_seen.has(area)
                || tried(clock, || merged_area_pr(gh, cfg, area))
                    .map_err(|e| {
                        failed_read(format!("looking for a merged PR of area {area}"), &e)
                    })?
                    .is_some())
        {
            built.insert(area.clone());
            continue;
        }
        let rec = record.area(area);
        if let Some(i) = issue
            && !i.open
        {
            changes.push((
                area.clone(),
                Some(i.number),
                vec![Change::IssueClosed { issue: i.number }],
            ));
            continue;
        }
        let now = match issue {
            Some(i) => tried(clock, || look(gh, cfg, i.number)).map_err(|e| {
                failed_read(format!("reading the comments on issue #{}", i.number), &e)
            })?,
            None => IssueLook::default(),
        };
        match rec.compare(issue.map(|i| i.number), &now, owner) {
            Ok(r) => {
                let e = rec.edited_in(&r);
                if !e.is_empty() {
                    edited.push((area.clone(), e));
                }
                if r != AreaRecord::default() {
                    next.areas.insert(area.clone(), r);
                }
                if let Some(i) = issue {
                    looks.insert(area.clone(), (i.number, now));
                }
            }
            Err(c) => changes.push((area.clone(), issue.map(|i| i.number), c)),
        }
    }
    // A stop in any area wins over everything else in this look.
    if let Some((first, _)) = ambiguous.first() {
        let text: Vec<String> = ambiguous
            .iter()
            .map(|(a, n)| format!("area {a}: issues {n} all match"))
            .collect();
        return Ok(Once::Stop {
            area: first.clone(),
            reason: OwnerReason::IssueAmbiguous,
            detail: format!(
                "{}; retitle all but one, or take the area label off, then run again",
                text.join("; ")
            ),
            rereads: false,
        });
    }
    if let Some((first, _, _)) = changes.first() {
        let rereads = changes
            .iter()
            .all(|(_, _, c)| c.iter().all(Change::rereads));
        let text: Vec<String> = changes
            .iter()
            .map(|(a, n, c)| {
                let on = n.map(|n| format!(" (issue #{n})")).unwrap_or_default();
                let accept = if c.iter().all(Change::acceptable) {
                    format!(
                        "; if you accept it: `factoryctl accept comments {} {a}`",
                        cfg.name
                    )
                } else {
                    String::new()
                };
                format!("area {a}{on}: {}{accept}", describe(c))
            })
            .collect();
        return Ok(Once::Stop {
            area: first.clone(),
            reason: OwnerReason::CommentsChanged,
            detail: text.join("; "),
            rereads,
        });
    }
    Ok(Once::Clean {
        record: next,
        looks,
        edited,
        built,
    })
}

/// The snapshot of `area` a look gives just before its session: the owner's comments as
/// recorded, and the ids of every comment on the issue.
pub(super) fn snapshot_of(
    record: &Record,
    looks: &BTreeMap<String, (u64, IssueLook)>,
    area: &str,
) -> Snapshot {
    let seen = looks.get(area);
    Snapshot {
        issue: seen.map(|(n, _)| *n),
        owner: record.area(area).comments,
        all_ids: seen
            .map(|(_, l)| l.comments.iter().map(|c| c.id).collect())
            .unwrap_or_default(),
    }
}

/// What the marking found, for the run's count of missing receipts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Marked {
    /// The session did not finish: nothing could be marked, and the count is unchanged.
    NotFinished,
    /// It finished, was given no approved plan, and no ruling was unread.
    NotNeeded,
    /// It finished and left a valid receipt: the rulings and the plan it was given are read.
    Valid,
    /// It finished and left none (or a wrong one), although one was needed.
    Missing,
}

/// The step after a session (or, at a run's start, after the last run's): the login check
/// ([`super::login::login_check`], as `login` says), then the look, every area; after an exit of 0, the receipt,
/// the branch's head and the marking; then `after-session.json` is cleared. A stop found in the step
/// ends the run with the file kept, so the next run does the step again. One step that resumes
/// (0.2.0, Task 15, decision 8): an outage anywhere in it is waited out within the cap (charged to
/// the step's area) and the step made again from its start, never the loop's top; nothing else
/// runs until it is done. A stop or a signal during its wait ends the run with the file kept.
pub(super) fn after_step(
    d: &Driver,
    after: &AfterSession,
    status: &mut DriverStatus,
    last_why: &mut Option<WaitWhy>,
    login: super::login::Login,
) -> Step<Marked> {
    let area = after.area.as_str();
    let marked = loop {
        // The sessions' logins first, in every row that runs the look (0.2.0, Task 15): a
        // session may have broken one, even when the driver died after it.
        super::login::login_check(d, area, after.session, status, last_why, login)?;
        let record = match look_all(d, area)? {
            Looked::Clean { record, looks, .. } => {
                if after.exit == Some(0) {
                    Some((record, looks))
                } else {
                    None
                }
            }
            Looked::Outage(detail) => {
                github_wait(d, area, last_why, status, detail)?;
                continue;
            }
            Looked::Stop(a, reason, detail) => return owner_or_interrupt(d, &a, reason, detail),
            Looked::Interrupted(i) => return interrupt(d, i),
        };
        match record {
            None => break Marked::NotFinished,
            Some((record, looks)) => match mark(d, after, record, looks)? {
                Ok(m) => break m,
                Err(detail) => github_wait(d, area, last_why, status, detail)?,
            },
        }
    };
    if let Err(e) = after::clear(d.paths) {
        return owner(
            d,
            area,
            OwnerReason::Config,
            format!("the step after the session is done, but its file cannot be removed: {e}"),
        );
    }
    Ok(marked)
}

/// After an exit of 0 and a look that did not stop: the snapshot's comments that are still the
/// same are marked read, when none was unread or the session left a valid receipt. A session given an
/// approved plan always owes one, on the issue the area has now when it had none before (the session
/// filed it), and that plan is then marked read.
///
/// The rulings are saved first, then the plan. After a crash between them the plan is still unread, so
/// the gate holds, and `after-session.json` is still there, so the next run makes the step again.
///
/// A missing or wrong receipt is read again twice, a minute apart (GitHub may be slow to show the
/// comment or the push), before it counts as missing. A read that failed on an outage is the inner
/// `Err`: the step waits and is made again.
fn mark(
    d: &Driver,
    after: &AfterSession,
    mut record: Record,
    looks: BTreeMap<String, (u64, IssueLook)>,
) -> Step<Result<Marked, String>> {
    let area = after.area.as_str();
    let plan = after.plan.as_ref().map(|p| p.sha256.as_str());
    let mut issue = after.snapshot.issue;
    if plan.is_none() && (after.snapshot.unread().is_empty() || issue.is_none()) {
        return Ok(Ok(Marked::NotNeeded));
    }
    let looked = looks.get(area);
    issue = issue.or(looked.map(|(n, _)| *n));
    let mut seen = looked
        .filter(|(n, _)| Some(*n) == issue)
        .map(|(_, l)| l.comments.clone());
    let mut tries = 0;
    loop {
        // No issue seen yet: GitHub may be slow to list the one the session filed.
        if issue.is_none() && tries > 0 {
            issue = match tried(d.clock, || area_issues(d.gh, d.cfg, area)) {
                // Several are the next look's to stop on.
                Ok(found) => match found.as_slice() {
                    [one] => Some(one.number),
                    _ => None,
                },
                Err(e) => {
                    let what = format!("finding the issue of area {area} for the receipt: {e}");
                    if e.kind.waits() {
                        return Ok(Err(what));
                    }
                    return owner_or_interrupt(d, area, OwnerReason::GithubError, what);
                }
            };
        }
        let comments = match (seen.take(), issue) {
            (Some(c), _) => c,
            (None, None) => Vec::new(),
            (None, Some(issue)) => match tried(d.clock, || look(d.gh, d.cfg, issue)) {
                Ok(l) => l.comments,
                Err(e) => {
                    let what =
                        format!("reading the comments on issue #{issue} for the receipt: {e}");
                    if e.kind.waits() {
                        return Ok(Err(what));
                    }
                    return owner_or_interrupt(d, area, OwnerReason::GithubError, what);
                }
            },
        };
        let head = match tried(d.clock, || area_head(d.gh, d.cfg, area)) {
            Ok(h) => h,
            Err(e) => {
                let what = format!("reading area {area}'s branch for the receipt: {e}");
                if e.kind.waits() {
                    return Ok(Err(what));
                }
                return owner_or_interrupt(d, area, OwnerReason::GithubError, what);
            }
        };
        if receipt_ok(
            &after.snapshot,
            &comments,
            &d.cfg.gate.session_account,
            area,
            head.as_deref(),
            plan,
        ) {
            if let Some(rec) = record.areas.get_mut(area) {
                for k in rec.comments.iter_mut() {
                    if after.snapshot.owner.iter().any(|s| s.same_version(k)) {
                        k.read = true;
                    }
                }
            }
            if let Err(e) = record.save(d.paths) {
                return owner(
                    d,
                    area,
                    OwnerReason::Config,
                    format!("the rulings read cannot be saved: {e}"),
                );
            }
            if let Some(sha256) = plan
                && let Err(e) = super::plan::mark_read(d.paths, area, sha256)
            {
                return owner(
                    d,
                    area,
                    OwnerReason::Config,
                    format!("that a session read the area's plan cannot be recorded: {e}"),
                );
            }
            return Ok(Ok(Marked::Valid));
        }
        tries += 1;
        if tries > REREADS {
            return Ok(Ok(Marked::Missing));
        }
        d.clock.sleep(RETRY);
        if let Some(i) = d.clock.interrupted() {
            return interrupt(d, i);
        }
    }
}

/// Once `area` is marked built: its comments looked at once more, and any owner comment not
/// marked read in `record` (posted after the gate's last read, or never read) reported in
/// `rulings_after_merge`, before the next look drops the area's record.
pub(super) fn rulings_after_merge(d: &Driver, area: &str, record: &AreaRecord) -> Step {
    let Some(issue) = record.issue else {
        return Ok(());
    };
    let (ids, detail) = match tried(d.clock, || look(d.gh, d.cfg, issue)) {
        Ok(now) => (
            now.comments
                .iter()
                .filter(|c| is_owner(&c.author, &d.cfg.gate.owner))
                .filter(|c| !record.comments.iter().any(|k| k.read && k.same(c)))
                .map(|c| c.id)
                .collect::<Vec<u64>>(),
            String::new(),
        ),
        Err(e) => (
            Vec::new(),
            format!("the comments on issue #{issue} could not be read: {e}"),
        ),
    };
    if ids.is_empty() && detail.is_empty() {
        return Ok(());
    }
    emit(
        d,
        Event::RulingsAfterMerge {
            area: area.to_string(),
            ids,
            detail,
        },
    )
}

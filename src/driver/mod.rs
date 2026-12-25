//! The driver: runs a build's areas in order, one pass at a time (docs/03, "One area, start to
//! finish"; docs/04 `run` and `stop`).
//!
//! It never moves on, merges or keeps going on doubt: an unreadable state file, a probe that
//! cannot tell, a failed tamper check or an event it cannot write stops the run for the owner.

pub(crate) mod area;
mod area_start;
pub(crate) mod base_change;
mod failed;
mod login;
pub(crate) mod plan;
mod preflight;
mod probe;
pub mod signals;
mod watch;
mod words;

pub use area::{Next, area_pass};
pub use base_change::{BaseChange, base_changes};
pub use failed::{QUICK, failed_checks, fallback_minutes, reset_wait};
pub use login::{LoginVerdict, ORGANISATION_POLICY, expected_rows, judge_login};
pub use plan::check_plan_commits;
pub use preflight::{
    ConfigMeta, FileFacts, FileKind, Lstat, Named, Preflight, READ_ONLY_CHECKS, Refusal,
    SystemLstat, SystemMeta, preflight, read_only_checks,
};
pub use probe::{ProcProbe, ProcessProbe, RealTamper, Tamper, claude_version_in, proc_processes};

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use time::OffsetDateTime;

use crate::config::effort_in_force;
use crate::config::{BuildConfig, Plans};
use crate::events::SessionEffort;
use crate::events::{
    Envelope, Event, EventLog, FORMAT, OwnerReason, RunEndReason, SessionEndReason, WaitReason,
    WaitWhy, render_text, rfc3339,
};
use crate::fingerprint::{collect_tree, content_hash, normalised};
use crate::gate::commits::Squashed;
use crate::gate::run::Clock;
use crate::github::Gh;
use crate::github::area::AreaIssue;
use crate::github::area::area_branch;
use crate::notify::{Notifier, notifies};
use crate::protected::Protected;
use crate::session::{
    Accepted, Body, Interrupt, Ruling, SessionEnd, SessionReply, SessionRun, SessionStarter,
    SessionStop, StartError, UpdateRun, Updated, reason_of, session_end, session_request,
    socket_path,
};
use crate::state::after::{self, AfterSession, Snapshot};
use crate::state::{
    AcceptRequest, Counts, DriverStatus, Mode, StateError, StatePaths, Stop, StopMode, clear_stop,
    read_accept_request, read_stop,
};
use crate::tamper::{Checked, TamperFailure, Worktree};
use area::tried;
use failed::{Rows, github_wait};
use login::Login;
use plan::Approved;
use watch::{Looked, Marked, after_step, look_all, rulings_after_merge, snapshot_of};

/// `session_ended`'s `exit_code` when the session gave none (refused, closed, not started).
pub const NO_EXIT_CODE: i32 = -1;

/// The wait after a failed merge before the area is looked at once more (one gate poll).
const MERGE_RETRY: Duration = Duration::from_secs(60);

/// The wait between two tries of something that may clear by itself (a GitHub read).
const RETRY: Duration = Duration::from_secs(60);

/// How many times the update and the tamper check are tried when GitHub fails one of them.
const GITHUB_TRIES: u32 = 3;

/// What the driver runs with. Every dependency is a reference, so tests pass fakes.
pub struct Driver<'a> {
    pub gh: &'a dyn Gh,
    pub clock: &'a dyn Clock,
    pub starter: &'a dyn SessionStarter,
    pub notifier: &'a dyn Notifier,
    pub probe: &'a dyn ProcessProbe,
    pub tamper: &'a dyn Tamper,
    pub cfg: &'a BuildConfig,
    pub protected: &'a Protected,
    pub paths: &'a StatePaths,
    pub log: &'a EventLog,
    /// How the driver was started, for `driver.json`.
    pub mode: Mode,
    /// The build configs' folder, `/etc/factoryctl/builds` in production: it must hold this
    /// build's config only, checked at the start of the run and before each session is counted.
    pub config_dir: &'a Path,
    /// The sessions of this run whose figures could not be kept in `usage.json`, by area: counted
    /// as unknown in the area's and the run's totals (0.3.0, #82, ruling R15). Start it empty.
    pub usage_missed: UsageMissed,
    /// The tool's own config, [`TOOL_CONFIG`](crate::config::tool::TOOL_CONFIG) in production, read
    /// again before each clean-up of the session logs (0.3.0, #94, ruling F19).
    pub tool_config: &'a Path,
    /// Who must own it: 0 but in tests.
    pub tool_config_owner: u32,
    /// The areas known built: the last look's, and those merged since (0.3.0, #94). A look does
    /// not read their merged PRs again (0.4.0, #128). Start it empty: nothing is kept across runs.
    pub built_seen: BuiltSeen,
    /// Whether a `journal_missed` was notified for the session under way, or the one about to
    /// start (0.3.0, #94): once per session. Start it empty.
    pub journal_told: JournalTold,
    /// What the run keeps for a stop naming an area (0.4.0, #114). Start it empty.
    pub named_stop: NamedStop,
}

/// What the run keeps for a stop naming an area (0.4.0, #114): `area after <a>` is obeyed when
/// the run starts an area after `a`, having gone through `a`; `session after <a>` at the end of
/// the next session of `a` that ends after it was given, or of a wait in `a`. One the run passes
/// without obeying is cleared, with `stop_cleared`.
#[derive(Debug, Default)]
pub struct NamedStop {
    /// The run's areas, from `--from` on.
    todo: std::cell::RefCell<Vec<String>>,
    /// A `session after <the running area>` stop was pending when the area's last session ended:
    /// the top of the next step obeys it.
    due: std::cell::Cell<bool>,
    /// The area the stop the run obeyed named, for `run_ended`.
    obeyed: std::cell::RefCell<Option<String>>,
}

impl NamedStop {
    /// The run ends on a stop naming `area`.
    pub(super) fn obeyed(&self, area: &str) {
        *self.obeyed.borrow_mut() = Some(area.to_string());
    }
}

/// The area whose next session, or the session under way, has notified a `journal_missed` (0.3.0,
/// #94): set when one is notified, cleared when a session that started ends. So a retry loop that
/// starts no session (an outage) notifies once, until a session starts or the area changes.
#[derive(Debug, Default)]
pub struct JournalTold(std::cell::RefCell<Option<String>>);

/// The areas known built, for the clean-up of the session logs (0.3.0, #94): `None` until a look
/// has read them, so no clean-up is made before one. The next look takes them on trust while
/// they keep the built label (0.4.0, #128); an area's pass never does.
#[derive(Debug, Default)]
pub struct BuiltSeen(std::cell::RefCell<Option<std::collections::BTreeSet<String>>>);

impl BuiltSeen {
    /// What a look found built: it replaces what was known.
    pub(crate) fn looked(&self, built: std::collections::BTreeSet<String>) {
        *self.0.borrow_mut() = Some(built);
    }

    /// `area` was merged in this run.
    fn merged(&self, area: &str) {
        if let Some(b) = self.0.borrow_mut().as_mut() {
            b.insert(area.to_string());
        }
    }

    /// Whether `area` is among them.
    fn has(&self, area: &str) -> bool {
        self.0.borrow().as_ref().is_some_and(|b| b.contains(area))
    }

    fn get(&self) -> Option<std::collections::BTreeSet<String>> {
        self.0.borrow().clone()
    }
}

/// The sessions of a run whose figures could not be kept, by area (ruling R15).
#[derive(Debug, Default)]
pub struct UsageMissed(std::cell::RefCell<std::collections::BTreeMap<String, u32>>);

impl UsageMissed {
    fn note(&self, area: &str) {
        let mut m = self.0.borrow_mut();
        let n = m.entry(area.to_string()).or_default();
        *n = n.saturating_add(1);
    }

    fn of(&self, area: &str) -> u32 {
        self.0.borrow().get(area).copied().unwrap_or(0)
    }

    fn all(&self) -> u32 {
        self.0
            .borrow()
            .values()
            .fold(0, |a, n| a.saturating_add(*n))
    }
}

/// How a run ended: its exit code and the `run_ended` reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEnd {
    pub code: u8,
    pub reason: RunEndReason,
}

impl RunEnd {
    /// 0 built or stopped on the stop file, 1 interrupted by a signal, 3 the owner, 4 sessions
    /// or the area's waiting used up, 5 setup.
    fn of(reason: RunEndReason) -> RunEnd {
        let code = match reason {
            RunEndReason::Built
            | RunEndReason::StopSession
            | RunEndReason::StopArea
            | RunEndReason::StopAbort => 0,
            RunEndReason::Interrupted => 1,
            RunEndReason::SessionsUsedUp | RunEndReason::WaitUsedUp => 4,
            RunEndReason::Setup => 5,
            // Never written; if it were, the owner.
            RunEndReason::Owner | RunEndReason::Unknown(_) => 3,
        };
        RunEnd { code, reason }
    }
}

/// Why the loop ended before every area was built.
enum Halt {
    /// With this reason; its `run_ended` is still to be written.
    End(RunEndReason),
    /// With this reason and the `run_ended` detail (`wait_used_up`'s).
    Ended(RunEndReason, String),
    /// Setup was wrong (exit 5), as the text says; its `run_ended` is still to be written.
    Setup(String),
    /// An event could not be written (the error is printed): the owner, exit 3.
    LogFailed,
}

type Step<T = ()> = Result<T, Halt>;

/// Runs the build's areas from `from` (the first area when `None`) to the last. `run_started`
/// is the first event and `run_ended` the last, on every path, except that a state folder that
/// cannot be made ends the run (exit 5) before `run_started`; `driver.json`'s `last_exit` is the
/// code returned.
pub fn run_driver(d: &Driver, from: Option<&str>) -> RunEnd {
    let mut status = DriverStatus {
        run: d.log.run().to_string(),
        mode: d.mode,
        area: None,
        session: None,
        session_started: None,
        last_exit: None,
        waiting: None,
        wait_until: None,
    };
    let (reason, detail) = match drive(d, from, &mut status) {
        Ok(()) => (RunEndReason::Built, String::new()),
        Err(Halt::End(r)) => (r, String::new()),
        Err(Halt::Ended(r, detail)) => (r, detail),
        Err(Halt::Setup(why)) => (RunEndReason::Setup, why),
        Err(Halt::LogFailed) => (RunEndReason::Owner, String::new()),
    };
    let end = RunEnd::of(reason);
    let after = match end.reason {
        RunEndReason::StopArea | RunEndReason::StopSession => d.named_stop.obeyed.take(),
        _ => None,
    };
    // Tried even after a failed write: the log then names the exit if it can.
    let _ = emit(
        d,
        Event::RunEnded {
            exit_code: i32::from(end.code),
            reason: end.reason.clone(),
            detail,
            totals: run_totals(d),
            after,
        },
    );
    status.last_exit = Some(i32::from(end.code));
    if let Err(e) = status.write(d.paths) {
        eprintln!("factoryctl: {e}");
    }
    end
}

fn drive(d: &Driver, from: Option<&str>, status: &mut DriverStatus) -> Step {
    if let Err(e) = d.paths.ensure() {
        let why = format!("{}: {e}", d.paths.dir.display());
        eprintln!(
            "factoryctl: Cannot make the state folder {}: {e}. Check that the folder above it is \
             the driver user's, then run again.",
            d.paths.dir.display()
        );
        return Err(Halt::Setup(why));
    }
    let ids = &d.cfg.areas.ids;
    let start = match from {
        None => Some(0),
        Some(a) => ids.iter().position(|id| id == a),
    };
    let Some(start) = start else {
        let a = from.unwrap_or_default();
        emit(
            d,
            Event::RunStarted {
                version: env!("CARGO_PKG_VERSION").to_string(),
                from_area: a.to_string(),
                areas: Vec::new(),
            },
        )?;
        let why = format!(
            "--from {a}: not an area of build {} (its areas: {})",
            d.cfg.name,
            ids.join(", ")
        );
        eprintln!(
            "factoryctl: {why}. Name one of the build's areas, or leave --from out to start at the \
             first."
        );
        return Err(Halt::Setup(why));
    };
    let todo = ids.get(start..).unwrap_or_default();
    *d.named_stop.todo.borrow_mut() = todo.to_vec();
    emit(
        d,
        Event::RunStarted {
            version: env!("CARGO_PKG_VERSION").to_string(),
            from_area: todo.first().cloned().unwrap_or_default(),
            areas: todo.to_vec(),
        },
    )?;
    // One build per server in this release: before GitHub is read or any session counted.
    if let Some(first) = todo.first()
        && let Err((reason, why)) = only_this_build(d)
    {
        return owner(d, first, reason, why);
    }
    // The owner's comments, at the start of a run: the step after the last run's session when
    // its file is still there (it was interrupted, or the driver died), else a look. The stop
    // file and an interrupt are obeyed first, as at the top of every step.
    if let Some(first) = todo.first() {
        top_of_step(d, first, true)?;
        // Why the run's waits so far were made, before its first area's loop has its own.
        let mut last_why = None;
        match after::load(d.paths) {
            Err(e) => {
                return owner(
                    d,
                    first,
                    OwnerReason::Config,
                    format!("the step after the last session cannot be read: {e}"),
                );
            }
            // The count of missing receipts starts again with each run.
            Ok(Some(last)) => {
                after_step(d, &last, status, &mut last_why, Login::Full)?;
            }
            Ok(None) => looked(d, first, status, &mut last_why)?,
        }
        // The session logs, once the look has said which areas are built (0.3.0, #94).
        clean_logs(d, &[])?;
    }
    for area in todo {
        run_area(d, area, status)?;
    }
    // A stop naming an area that is still there was never obeyed: the run built its last area.
    if let (Some(last), Ok(Some(stop @ Stop { after: Some(_), .. }))) =
        (todo.last(), read_stop(d.paths))
    {
        stop_cleared(
            d,
            last,
            &stop,
            "the run built its last area without the stop acting".to_string(),
        )?;
    }
    // The end of the run that built every area from `from` on: each of them is built.
    clean_logs(d, todo)?;
    Ok(())
}

/// The clean-up of the session logs (0.3.0, #94): at the start of a run, after each merge (`merged`
/// names the area) and at the end of the run (`merged` names every area it went through). Never with
/// a step after a session still owed, nor before a look has read which areas are built. The tool's
/// own config is read again first: one that cannot be used deletes nothing, and `driver.log` says
/// so. A file that cannot be deleted is named in `logs_removed`, and stops nothing; nothing deleted
/// and nothing failed writes nothing.
fn clean_logs(d: &Driver, merged: &[String]) -> Step {
    use crate::state::prune::{driver_log_bytes, log_files, remove, to_delete};
    if !matches!(after::load(d.paths), Ok(None)) {
        return Ok(());
    }
    let Some(mut built) = d.built_seen.get() else {
        return Ok(());
    };
    built.extend(merged.iter().cloned());
    let said = |detail: String| Event::LogsRemoved {
        files: 0,
        bytes: 0,
        detail,
    };
    let tool = match crate::config::tool::load_tool_owned(d.tool_config, d.tool_config_owner) {
        Ok(t) => t,
        Err(e) => {
            return emit(
                d,
                said(format!(
                    "no session log was deleted: {}",
                    crate::config::tool::refusal(&e)
                )),
            );
        }
    };
    let logs = match log_files(d.paths) {
        Ok(l) => l,
        Err(e) => {
            return emit(
                d,
                said(format!(
                    "no session log was deleted: {} cannot be read: {e}",
                    d.paths.logs().display()
                )),
            );
        }
    };
    let driver_log = match driver_log_bytes(d.paths) {
        Ok(b) => b,
        Err(e) => return emit(d, said(format!("no session log was deleted: {e}"))),
    };
    let ids = &d.cfg.areas.ids;
    let finished = ids.iter().all(|id| built.contains(id));
    let gone = to_delete(
        &logs,
        driver_log,
        ids,
        &built,
        finished,
        &tool,
        d.clock.now(),
    );
    if gone.is_empty() {
        return Ok(());
    }
    let done = remove(&d.paths.logs(), &gone);
    emit(
        d,
        Event::LogsRemoved {
            files: done.files,
            bytes: done.bytes,
            detail: done.failed_text(),
        },
    )
}

/// After `area` was merged in this run: it is known built, and the session logs are cleaned up.
fn after_merge(d: &Driver, area: &str) -> Step {
    d.built_seen.merged(area);
    clean_logs(d, &[])
}

/// The config folder holds this build's config and no other (one build per server in this
/// release): a config added, moved out or swapped while the run is under way stops it for the
/// owner (`several_builds`), since the guard would refuse every call of the next session.
fn only_this_build(d: &Driver) -> Result<(), (OwnerReason, String)> {
    use crate::config::ConfigError;
    match crate::config::only_this_build(d.config_dir, &d.cfg.name) {
        Ok(()) => Ok(()),
        Err(
            e @ (ConfigError::SeveralBuilds { .. }
            | ConfigError::NotThisBuild { .. }
            | ConfigError::NoBuilds { .. }),
        ) => Err((OwnerReason::SeveralBuilds, e.to_string())),
        Err(e) => Err((OwnerReason::Config, e.to_string())),
    }
}

/// A look at every unbuilt area: the record as saved, or the run ends. An outage is waited out
/// (charged to `area`) and the look made again, after the stop file.
fn looked(
    d: &Driver,
    area: &str,
    status: &mut DriverStatus,
    last_why: &mut Option<WaitWhy>,
) -> Step {
    loop {
        match look_record(d, area)? {
            Ok(_) => return Ok(()),
            Err(detail) => {
                github_wait(d, area, last_why, status, detail)?;
                top_of_step(d, area, true)?;
            }
        }
    }
}

/// What a pass takes from its look, for its area.
struct PassLook {
    record: crate::state::comments::AreaRecord,
    /// The area's issues (0.4.0, #128: read once per pass).
    issues: Vec<AreaIssue>,
}

/// A look at every unbuilt area: what it gives of `area`, an outage (`Err`, what failed: the
/// caller waits it out), or the run ends.
fn look_record(d: &Driver, area: &str) -> Step<Result<PassLook, String>> {
    match look_all(d, area)? {
        Looked::Clean {
            record, mut issues, ..
        } => Ok(Ok(PassLook {
            record: record.area(area),
            issues: issues.remove(area).unwrap_or_default(),
        })),
        Looked::Outage(detail) => Ok(Err(detail)),
        Looked::Stop(a, reason, detail) => owner_or_interrupt(d, &a, reason, detail),
        Looked::Interrupted(i) => interrupt(d, i),
    }
}

/// What is owed after a write whose result is unknown, kept across the capped wait (0.2.0, Task
/// 15): the first thing done when the loop comes round again, after the stop file and the look.
#[derive(Debug, Clone)]
enum Pending {
    /// The merge call of PR `pr` at the head the gate approved: read back first. `squashed`: what
    /// the merge, if it was made, squashed; written as `merged_squashed` once it is found made.
    Merge {
        pr: u64,
        head_sha: String,
        squashed: Vec<Squashed>,
    },
    /// PR `pr` merged (head `head_sha`, as `merge_sha`); the marking of `issue` is unfinished.
    Marking {
        issue: u64,
        pr: u64,
        merge_sha: String,
        head_sha: String,
    },
}

/// What came of what was owed.
enum Owed {
    /// The area is built: `area_built` is to be written.
    Built {
        pr: u64,
        merge_sha: String,
        head_sha: String,
    },
    /// The PR did not merge: a fresh pass, with every check of the gate.
    NotMerged,
    /// GitHub could not be reached again: the same is owed after another wait.
    Outage(Pending, String),
}

/// Settles `p` (decision 12, R3-9). A merge read back: merged with the approved head, it is
/// marked built as a merge the gate made (its checks were made before the call); merged with
/// another head, the owner (`github_error`: someone else merged); not merged, a fresh pass. A
/// marking: only what is missing is written.
fn settle_owed(d: &Driver, area: &str, p: Pending) -> Step<Owed> {
    use crate::github::writes::{mark_built, mark_missing};
    let (issue, pr, merge_sha, head_sha, fresh) = match p {
        Pending::Merge {
            pr,
            head_sha,
            squashed,
        } => {
            match area::merged_back(d.gh, d.clock, d.cfg, pr, &head_sha) {
                Ok(area::MergedBack::NotMerged) => return Ok(Owed::NotMerged),
                Ok(area::MergedBack::Elsewhere { base, merge_sha }) => {
                    return owner_pr(
                        d,
                        area,
                        OwnerReason::MergedElsewhere,
                        Some(pr),
                        crate::gate::run::merged_elsewhere(
                            pr,
                            &head_sha,
                            &merge_sha,
                            &base,
                            &d.cfg.integration_branch,
                        ),
                    );
                }
                Ok(area::MergedBack::Another { head_sha: other }) => {
                    return owner_pr(
                        d,
                        area,
                        OwnerReason::GithubError,
                        Some(pr),
                        format!(
                            "PR #{pr} was merged with head {other}, not with the head the gate \
                             approved ({head_sha}) before its merge call's answer was lost: \
                             someone else merged it"
                        ),
                    );
                }
                Ok(area::MergedBack::Ours { merge_sha }) => {
                    // The merge is made: what it squashed is said now, once.
                    squashed_event(d, area, pr, squashed)?;
                    let issue = match tried(d.clock, || {
                        crate::github::area::area_issues(d.gh, d.cfg, area)
                    }) {
                        Ok(found) if found.len() == 1 => found[0].number,
                        Ok(found) => {
                            return owner_pr(
                                d,
                                area,
                                OwnerReason::GithubError,
                                Some(pr),
                                format!(
                                    "PR #{pr} merged as {merge_sha}, but area {area} has {} \
                                     issues, so none was marked built",
                                    found.len()
                                ),
                            );
                        }
                        Err(e) if e.kind.waits() => {
                            return Ok(Owed::Outage(
                                Pending::Merge {
                                    pr,
                                    head_sha,
                                    squashed: Vec::new(),
                                },
                                format!("finding the issue of area {area}: {e}"),
                            ));
                        }
                        Err(e) => {
                            return owner_pr(
                                d,
                                area,
                                OwnerReason::GithubError,
                                Some(pr),
                                format!(
                                    "PR #{pr} merged as {merge_sha}, but finding the issue of area {area} failed: {e}"
                                ),
                            );
                        }
                    };
                    (issue, pr, merge_sha, head_sha, true)
                }
                Err(e) if e.kind.waits() => {
                    return Ok(Owed::Outage(
                        Pending::Merge {
                            pr,
                            head_sha: head_sha.clone(),
                            squashed,
                        },
                        format!("reading PR #{pr} back after its merge call: {e}"),
                    ));
                }
                Err(e) => {
                    return owner_pr(
                        d,
                        area,
                        OwnerReason::GithubError,
                        Some(pr),
                        format!(
                            "reading PR #{pr} back after a merge call whose answer was lost: {e}"
                        ),
                    );
                }
            }
        }
        Pending::Marking {
            issue,
            pr,
            merge_sha,
            head_sha,
        } => (issue, pr, merge_sha, head_sha, false),
    };
    // A merge read back has not been marked at all; an unfinished marking writes only what is
    // missing.
    let marked = if fresh {
        mark_built(d.gh, d.clock, d.cfg, issue, pr, &merge_sha, &head_sha)
    } else {
        mark_missing(d.gh, d.clock, d.cfg, issue, pr, &merge_sha, &head_sha)
    };
    match marked {
        Ok(()) => Ok(Owed::Built {
            pr,
            merge_sha,
            head_sha,
        }),
        Err(e) if e.kind.waits() => Ok(Owed::Outage(
            Pending::Marking {
                issue,
                pr,
                merge_sha: merge_sha.clone(),
                head_sha,
            },
            format!("PR #{pr} merged as {merge_sha}, but marking issue #{issue} built failed: {e}"),
        )),
        Err(e) => owner_pr(
            d,
            area,
            OwnerReason::GithubError,
            Some(pr),
            format!("PR #{pr} merged as {merge_sha}, but marking issue #{issue} built failed: {e}"),
        ),
    }
}

/// Writes `merged_squashed` (0.3.0, #100) for PR `pr`, merged with a squash for the changes
/// `squashed` of its own commits; nothing when there are none.
fn squashed_event(d: &Driver, area: &str, pr: u64, squashed: Vec<Squashed>) -> Step {
    if squashed.is_empty() {
        return Ok(());
    }
    emit(
        d,
        Event::MergedSquashed {
            area: area.to_string(),
            pr,
            commits: squashed,
        },
    )
}

/// Writes `area_built` for a merge settled after a wait, then the rulings left unread: the area is
/// done. Its submodule pins are read from the merge (0.3.0, #66), and said to be unknown when they
/// cannot be.
fn built(d: &Driver, area: &str, pr: u64, merge_sha: String, head_sha: String) -> Step {
    let read = crate::gate::pins::merged_pins(d.gh, d.cfg, &merge_sha, &head_sha);
    emit(
        d,
        Event::AreaBuilt {
            area: area.to_string(),
            pr,
            merge_sha,
            head_sha,
            pins: read.pins,
            pins_unknown: read.unknown,
            pins_refused: read.refused,
            totals: area_totals(d, area),
        },
    )?;
    // The record as the look left it: what was read before the merge.
    let record = match crate::state::comments::Record::load(d.paths) {
        Ok(r) => r.area(area),
        Err(e) => return owner(d, area, OwnerReason::Config, e.to_string()),
    };
    rulings_after_merge(d, area, &record)?;
    after_merge(d, area)
}

/// One area, until it is built (`Ok`) or the run ends.
fn run_area(d: &Driver, area: &str, status: &mut DriverStatus) -> Step {
    status.area = Some(area.to_string());
    let mut starting = true;
    // A head that moved as the gate merged it is given one fresh pass, no session.
    let mut moved_retried = false;
    // A write whose result is unknown, owed across the wait (0.2.0, Task 15).
    let mut pending: Option<Pending> = None;
    // The head whose merge GitHub refused in the last pass (decision 18): refused again, the
    // run stops (`merge_refused`).
    let mut refused: Option<(u64, String)> = None;
    // The sessions in a row, in this run and area, that ended the same way: finished without a
    // valid receipt although one was needed (at two, the run stops where the next session would
    // start), on a sign-in failure, or quickly without any work (Task 11).
    let mut rows = Rows::default();
    loop {
        top_of_step(d, area, starting)?;
        starting = false;
        // The look of each pass, every unbuilt area, before anything else.
        let PassLook { record, issues } = match look_record(d, area)? {
            Ok(l) => l,
            Err(detail) => {
                github_wait(d, area, &mut rows.last_why, status, detail)?;
                continue;
            }
        };
        // What a write whose result was lost left owed: settled before any new pass.
        if let Some(p) = pending.take() {
            match settle_owed(d, area, p)? {
                Owed::Built {
                    pr,
                    merge_sha,
                    head_sha,
                } => return built(d, area, pr, merge_sha, head_sha),
                Owed::NotMerged => {}
                Owed::Outage(p, detail) => {
                    pending = Some(p);
                    github_wait(d, area, &mut rows.last_why, status, detail)?;
                    continue;
                }
            }
        }
        let next = area_pass(
            d.gh,
            d.clock,
            d.cfg,
            d.protected,
            area,
            &issues,
            &record,
            d.paths,
        );
        // A wait cut short by an interrupt ends with what it had ("not yet", or a GitHub error
        // that might have cleared): the run ends on the interrupt instead. A merge whose marking
        // failed (`MergedNotMarked`) is never hidden so: it stays the owner's.
        if let Next::Session(_) | Next::Outage(_) | Next::NeedsOwner(OwnerReason::GithubError, ..) =
            next
            && let Some(i) = d.clock.interrupted()
        {
            return interrupt(d, i);
        }
        let wait = match next {
            // Built before this run: no event.
            Next::Built { .. } => return Ok(()),
            // Merged here, or found merged without its label and marked now (a merge whose
            // answer was lost): both are logged and notified.
            Next::Merged {
                pr,
                merge_sha,
                head_sha,
                pins,
                squashed,
            } => {
                squashed_event(d, area, pr, squashed)?;
                emit(
                    d,
                    Event::AreaBuilt {
                        area: area.to_string(),
                        pr,
                        merge_sha,
                        head_sha,
                        pins,
                        pins_unknown: false,
                        pins_refused: false,
                        totals: area_totals(d, area),
                    },
                )?;
                rulings_after_merge(d, area, &record)?;
                return after_merge(d, area);
            }
            Next::Repaired {
                pr,
                merge_sha,
                head_sha,
                pins,
                pins_unknown,
                pins_refused,
            } => {
                emit(
                    d,
                    Event::AreaBuilt {
                        area: area.to_string(),
                        pr,
                        merge_sha,
                        head_sha,
                        pins,
                        pins_unknown,
                        pins_refused,
                        totals: area_totals(d, area),
                    },
                )?;
                rulings_after_merge(d, area, &record)?;
                return after_merge(d, area);
            }
            Next::NeedsOwner(r, pr, text) => return owner_pr(d, area, r, pr, text),
            Next::MergedNotMarked {
                pr,
                detail,
                squashed,
            } => {
                squashed_event(d, area, pr, squashed)?;
                return owner_pr(d, area, OwnerReason::GithubError, Some(pr), detail);
            }
            // GitHub could not be reached: no session, no merge; every read again after the wait.
            Next::Outage(detail) => {
                github_wait(d, area, &mut rows.last_why, status, detail)?;
                continue;
            }
            // A merge whose result is unknown: the approved head is kept, and the PR read back
            // after the wait, before anything else. Never a session because a merge failed.
            Next::MergeUnknown {
                pr,
                head_sha,
                detail,
                squashed,
            } => {
                emit(
                    d,
                    Event::GateWaiting {
                        area: area.to_string(),
                        pr: Some(pr),
                        reason: WaitReason::MergeUnknown,
                        detail: detail.clone(),
                    },
                )?;
                pending = Some(Pending::Merge {
                    pr,
                    head_sha,
                    squashed,
                });
                refused = None;
                github_wait(d, area, &mut rows.last_why, status, detail)?;
                continue;
            }
            Next::MarkOutage {
                issue,
                pr,
                merge_sha,
                head_sha,
                detail,
                squashed,
            } => {
                // The merge is made: what it squashed is said now; only the marking is owed.
                squashed_event(d, area, pr, squashed)?;
                pending = Some(Pending::Marking {
                    issue,
                    pr,
                    merge_sha,
                    head_sha,
                });
                github_wait(d, area, &mut rows.last_why, status, detail)?;
                continue;
            }
            // Refused: one fresh pass, no session; the same head refused again stops.
            Next::MergeRefused {
                pr,
                head_sha,
                detail,
            } => {
                if refused.as_ref() == Some(&(pr, head_sha.clone())) {
                    return owner_pr(d, area, OwnerReason::MergeRefused, Some(pr), detail);
                }
                emit(
                    d,
                    Event::GateWaiting {
                        area: area.to_string(),
                        pr: Some(pr),
                        reason: WaitReason::MergeFailed,
                        detail,
                    },
                )?;
                refused = Some((pr, head_sha));
                d.clock.sleep(MERGE_RETRY);
                continue;
            }
            // The head moved as it was merged: `changed`, and one fresh pass before a session.
            Next::MovedAtMerge { pr, detail } => {
                emit(
                    d,
                    Event::GateWaiting {
                        area: area.to_string(),
                        pr: Some(pr),
                        reason: WaitReason::Changed,
                        detail: detail.clone(),
                    },
                )?;
                if !moved_retried {
                    moved_retried = true;
                    d.clock.sleep(MERGE_RETRY);
                    continue;
                }
                // Moved again in the fresh pass (review M1): the head keeps moving, as the
                // gate's `changed` always did, so the next session follows. No merge is sent
                // without every check: each pass's gate read the files, the checks and the
                // comments again for the head it then tried to merge.
                None
            }
            Next::Session(wait) => wait,
        };
        refused = None;
        if let Some((reason, pr, detail)) = wait {
            emit(
                d,
                Event::GateWaiting {
                    area: area.to_string(),
                    pr,
                    reason,
                    detail,
                },
            )?;
        }
        moved_retried = false;
        session(d, area, status, &mut rows)?;
    }
}

/// The top of every step: a signal, or an abort the watch saw (in a wait it cut short), then
/// the stop file, after a session and after every wait. An `area` stop waits for the area to be
/// merged (or to block), so it is obeyed only when `starting` an area. A stop naming an area
/// (0.4.0, #114): [`named_stop`].
fn top_of_step(d: &Driver, area: &str, starting: bool) -> Step {
    if let Some(i) = d.clock.interrupted() {
        return interrupt(d, i);
    }
    // Only the top right after the session that set it may use it.
    let due = d.named_stop.due.replace(false);
    match read_stop(d.paths).map(|s| s.map(|s| gone_is_plain(d, s))) {
        Ok(None) => Ok(()),
        Ok(Some(Stop {
            mode: StopMode::Abort,
            ..
        })) => obey(d, RunEndReason::StopAbort),
        Ok(Some(Stop { mode, after: None })) => match mode {
            StopMode::Area if !starting => Ok(()),
            StopMode::Area => obey(d, RunEndReason::StopArea),
            _ => obey(d, RunEndReason::StopSession),
        },
        Ok(Some(stop)) => named_stop(d, area, starting, due, stop),
        Err(e) => owner(d, area, OwnerReason::Config, e.to_string()),
    }
}

/// A stop naming an area at the top of a step in `area` (0.4.0, #114). When `starting` an area:
/// `area after <a>` is obeyed once the run has gone through `a`, and so is `session after <a>`
/// (as a session stop: its session's end was missed, so it fails closed); a stop naming an area
/// before the run's first (`--from`) is cleared ([`stop_cleared`], choice 8). Otherwise
/// `session after <area>` is obeyed when `due`: it was pending when the area's last session
/// ended. A stop naming an area no longer in the build never comes here ([`gone_is_plain`]).
fn named_stop(d: &Driver, area: &str, starting: bool, due: bool, stop: Stop) -> Step {
    let Some(named) = stop.after.clone() else {
        return Ok(());
    };
    if !starting {
        if stop.mode == StopMode::Session && named == area && due {
            d.named_stop.obeyed(&named);
            return obey(d, RunEndReason::StopSession);
        }
        return Ok(());
    }
    let (at_named, at_area) = {
        let todo = d.named_stop.todo.borrow();
        let at = |a: &str| todo.iter().position(|id| id == a);
        (at(&named), at(area))
    };
    let Some(at_area) = at_area else {
        return Ok(());
    };
    let detail = match at_named {
        Some(n) if n >= at_area => return Ok(()),
        Some(_) if stop.mode == StopMode::Area => {
            d.named_stop.obeyed(&named);
            return obey(d, RunEndReason::StopArea);
        }
        // A `session` stop whose area this run went through with no session of it ending after
        // the stop was read (one ended, but the run was then stopped before the step that obeys
        // it, say): obeyed now, before the next area's first session, never cleared (fail closed).
        Some(_) => {
            d.named_stop.obeyed(&named);
            return obey(d, RunEndReason::StopSession);
        }
        None => format!("the run started after area {named}, so it never goes through it"),
    };
    stop_cleared(d, area, &stop, detail)
}

/// A stop naming an area that is no longer one of the build's (the config changed since it was
/// written) acts as the stop of its mode naming none: it fails closed, never cleared. `run`
/// refuses to start with one.
pub(super) fn gone_is_plain(d: &Driver, stop: Stop) -> Stop {
    match &stop.after {
        Some(a) if !d.cfg.areas.ids.contains(a) => Stop {
            mode: stop.mode,
            after: None,
        },
        _ => stop,
    }
}

/// Clears a stop naming an area that the run will not obey (0.4.0, #114, choice 8), and says so
/// with `stop_cleared`. The file is read again first: one that changed since `stop` was read (the
/// owner wrote another in between) is left for the next step. One that cannot be removed stops
/// the run for the owner, since every step would meet it again.
fn stop_cleared(d: &Driver, area: &str, stop: &Stop, detail: String) -> Step {
    match read_stop(d.paths) {
        Ok(Some(now)) if now == *stop => {}
        // Gone, changed, or now unreadable: nothing is removed; the next read decides.
        _ => return Ok(()),
    }
    if let Err(e) = clear_stop(d.paths) {
        return owner(
            d,
            area,
            OwnerReason::Config,
            format!(
                "the stop `{}` cannot act ({detail}), and removing it failed: {e}",
                stop.text()
            ),
        );
    }
    emit(
        d,
        Event::StopCleared {
            stop: stop.text(),
            detail,
        },
    )
}

/// Stops on the stop file: removes it, so the next `run` starts cleanly. A signal is not the
/// stop file's: `Interrupted` leaves it as it is.
fn obey<T>(d: &Driver, reason: RunEndReason) -> Step<T> {
    if reason == RunEndReason::Interrupted {
        return Err(Halt::End(reason));
    }
    if let Err(e) = clear_stop(d.paths) {
        // The run stops anyway; the next `run` refuses the file it finds.
        eprintln!("factoryctl: the stop was obeyed, but removing it failed: {e}");
    }
    Err(Halt::End(reason))
}

/// The run's end for an interrupt: `stop_abort` (the stop file removed) or `interrupted`.
fn interrupt_reason(i: Interrupt) -> RunEndReason {
    match i {
        Interrupt::Abort => RunEndReason::StopAbort,
        Interrupt::Signal => RunEndReason::Interrupted,
    }
}

/// Ends the run on an interrupt.
fn interrupt<T>(d: &Driver, i: Interrupt) -> Step<T> {
    obey(d, interrupt_reason(i))
}

/// As [`owner`], except that a GitHub error found while an interrupt is pending (a wait cut
/// short ends with its last error) ends the run on the interrupt instead.
fn owner_or_interrupt<T>(d: &Driver, area: &str, reason: OwnerReason, detail: String) -> Step<T> {
    if reason == OwnerReason::GithubError
        && let Some(i) = d.clock.interrupted()
    {
        return interrupt(d, i);
    }
    owner(d, area, reason, detail)
}

/// Writes `stopped_for_owner` (no PR) and ends the run for the owner.
fn owner<T>(d: &Driver, area: &str, reason: OwnerReason, detail: String) -> Step<T> {
    owner_pr(d, area, reason, None, detail)
}

/// Writes `stopped_for_owner` for PR `pr` and ends the run for the owner.
fn owner_pr<T>(
    d: &Driver,
    area: &str,
    reason: OwnerReason,
    pr: Option<u64>,
    detail: String,
) -> Step<T> {
    emit(
        d,
        Event::StoppedForOwner {
            area: area.to_string(),
            pr,
            reason,
            detail,
        },
    )?;
    Err(Halt::End(RunEndReason::Owner))
}

/// One session of `area`, after its checks: `Ok` to go round again. `rows` counts the sessions
/// in a row of this run and area that ended the same way.
fn session(d: &Driver, area: &str, status: &mut DriverStatus, rows: &mut Rows) -> Step {
    // Two in a row: the run stops here, where the next session would start, so a label or a
    // built area is still seen first.
    if rows.missing >= 2 {
        let account = &d.cfg.gate.session_account;
        let left =
            "two finished sessions in a row left no valid receipt (`factoryctl receipt: area";
        let detail = match &d.cfg.areas.plans {
            Plans::BySession => format!(
                "{left} {area} head ... rulings ...`, posted by {account} on the area's issue) for \
                 the owner's unread rulings, so the rulings stay unread"
            ),
            Plans::ByOwner { .. } => format!(
                "{left} {area} head ... rulings ... plan ...`, posted by {account} on the area's \
                 issue) for the approved plan and the owner's unread rulings, if any, so they stay \
                 unread"
            ),
        };
        return owner(d, area, OwnerReason::NoReceipt, detail);
    }
    // 1. the limit, counted across runs, with grants (re-read: a grant may have come in).
    // Checked first, so a used-up area ends the run before the other checks; checked again
    // below, under the counts lock, where the session is recorded.
    let max = d.cfg.sessions.max_sessions;
    let (first, start) = match Counts::load(d.paths) {
        Ok(c) if c.allowed(area, max) => (c.used(area) == 0, c.start(area)),
        Ok(_) => return Err(Halt::End(RunEndReason::SessionsUsedUp)),
        Err(e) => return owner(d, area, OwnerReason::Config, e.to_string()),
    };
    // Nothing recorded and no session counted: the area's first session, or a `sessions.toml`
    // the admin deleted.
    let not_yet = start == crate::state::Start::NotYet;
    // How far behind the worktree may be (final review, I1): never unbounded where a record must
    // be, so a record that is gone or unreadable stops before the worktree is looked at.
    let since = match area_start::bound(d, area, start) {
        Ok(since) => since,
        Err(why) => return owner(d, area, OwnerReason::Config, why),
    };
    // Where the area starts, with nothing recorded yet: the integration branch's newest commit,
    // read before the update (plan 2's carried C1), so an owner's merge into it during the update
    // never makes the record newer than where the session starts. With nothing recorded and no
    // session counted, it bounds this check too, so a deleted `sessions.toml` never lets a check
    // run without its bound. An area with sessions from before records were kept stays unbounded
    // once, as before.
    let at_start = match since {
        Some(_) => None,
        None => match area_start::newest(d) {
            Ok(at) => Some(at),
            Err(why) => return not_started(d, area, why, status, rows),
        },
    };
    let bound = since
        .clone()
        .or_else(|| at_start.clone().filter(|_| not_yet));
    // 2 and 3: the build user's side, the update, the tamper check. GitHub not reached: waited
    // out, then the loop starts again at its top.
    let spent_in = d.paths.session_log(area, d.clock.now());
    let Ready {
        folder_links,
        update_said,
        not_updated,
        worktree,
    } = match before_session(d, area, &spent_in, bound.as_deref())? {
        Ok(ready) => ready,
        Err(why) => return not_started(d, area, why, status, rows),
    };
    // The approved plan, read while no process of the build user can have changed the file the
    // tamper check just compared (0.3.0, #62, #63).
    let plan = plan::approved(d, area);
    // Not counted, nor started, when the run is to end.
    if let Some(i) = d.clock.interrupted() {
        return interrupt(d, i);
    }
    // The config folder again (E5): a config added while the run was under way.
    if let Err((reason, why)) = only_this_build(d) {
        return owner(d, area, reason, why);
    }
    let plan = match plan {
        Ok(plan) => plan,
        Err((reason, why)) => return owner(d, area, reason, why),
    };
    // Protected files changed on the base branch (0.3.0, #84): before the area's first session
    // only, so an area is never stopped for them in the middle.
    if first {
        let changes = match base_change::before_first_session(d) {
            Ok(changes) => changes,
            Err(why) => return not_started(d, area, why, status, rows),
        };
        if let Some(i) = d.clock.interrupted() {
            return interrupt(d, i);
        }
        if !changes.is_empty() && d.cfg.stop_on_base_change {
            let detail = base_change::stop_detail(d.cfg, &changes);
            return owner(d, area, OwnerReason::BaseChanged, detail);
        }
        if !changes.is_empty() && changes != rows.base_told {
            emit(
                d,
                Event::BaseChanged {
                    area: area.to_string(),
                    files: changes.clone(),
                },
            )?;
            rows.base_told = changes;
        }
    }
    // The commit the area starts from, recorded before its first session is counted (final
    // review, I1), or before the next one of an area that had sessions before records were kept.
    let recorded_now = match at_start {
        None => None,
        Some(at) => match area_start::record(d, area, &at) {
            Ok(()) => (!first).then_some(at),
            Err(why) => return not_started(d, area, why, status, rows),
        },
    };
    if let Some(i) = d.clock.interrupted() {
        return interrupt(d, i);
    }
    // The look just before the session is counted: every unbuilt area, and the snapshot the step
    // after the session marks from.
    let snapshot = match look_all(d, area)? {
        Looked::Clean { record, looks, .. } => snapshot_of(&record, &looks, area),
        Looked::Outage(detail) => return github_wait(d, area, &mut rows.last_why, status, detail),
        Looked::Stop(a, reason, detail) => return owner_or_interrupt(d, &a, reason, detail),
        Looked::Interrupted(i) => return interrupt(d, i),
    };
    // Every check that can stop comes before the save below: the plan and the rulings too long
    // to send (0.2.0, Task 16), then Task 11 its cap check.
    if let Err(why) = request_fits(d, area, plan.as_ref(), &snapshot) {
        return owner(d, area, OwnerReason::RequestTooLong, why);
    }
    // The area's waiting on limits, outages and sign-in retries (Task 11): with nothing left, no
    // session starts, since one that is not counted is charged a slice of it.
    let counts = match Counts::load(d.paths) {
        Ok(c) => c,
        Err(e) => return owner(d, area, OwnerReason::Config, e.to_string()),
    };
    let left = counts.wait_left(area, d.cfg.sessions.limit_wait_hours);
    if left == 0 {
        return failed::used_up(d, area, None, 0, None, None);
    }
    let next_session = counts.used(area).saturating_add(1);
    let mut after = AfterSession {
        area: area.to_string(),
        session: next_session,
        snapshot,
        exit: None,
        plan: plan.as_ref().map(Approved::given),
    };
    if let Err(e) = after::save(d.paths, &after) {
        return owner(
            d,
            area,
            OwnerReason::Config,
            format!("the snapshot before the session cannot be saved: {e}"),
        );
    }
    // The plan given, before the session is counted: a driver that dies in between never forgets
    // which plan a counted session had.
    let was = match &plan {
        None => None,
        Some(p) => match plan::give(d, area, p, next_session)? {
            Ok(was) => Some(was),
            Err(why) => {
                unsaved(d.paths);
                return owner(d, area, OwnerReason::Config, why);
            }
        },
    };
    let uncounted = || {
        unsaved(d.paths);
        if let Some(was) = was {
            plan::put_back(d.paths, area, was);
        }
    };
    // 4. counted before it starts: a driver that dies mid-session has counted it. The limit
    // and the record are one update under the counts lock, so a grant written meanwhile is
    // kept.
    let take = Counts::update(d.paths, |c| {
        if !c.allowed(area, max) {
            return Err(Take::UsedUp);
        }
        c.record_session(area);
        Ok(c.used(area))
    });
    let n = match take {
        Ok(n) => n,
        Err(Take::UsedUp) => {
            uncounted();
            return Err(Halt::End(RunEndReason::SessionsUsedUp));
        }
        Err(Take::State(e)) => {
            uncounted();
            return owner(d, area, OwnerReason::Config, e.to_string());
        }
    };
    // The file holds the session's own number, once it is taken.
    after.session = n;
    if let Err(e) = after::save(d.paths, &after) {
        unsaved(d.paths);
        return owner(
            d,
            area,
            OwnerReason::Config,
            format!("the snapshot before the session cannot be saved: {e}"),
        );
    }
    let started = d.clock.now();
    let log = d.paths.session_log(area, started);
    // 5. driver.json. From here every path out, an event that cannot be written included,
    // leaves `driver.json` showing no session.
    status.session = Some(n);
    status.session_started = Some(rfc3339(started));
    // The update wrote its line in the log named at its own time: the session's log gets it too,
    // unless the two fell in one second and are one file.
    if let Some(said) = update_said.filter(|_| log != spent_in) {
        note(&log, &said);
    }
    if let Some(why) = not_updated {
        note(&log, &why);
    }
    note_worktree(d, area, &log, rows, worktree);
    if let Some(at) = recorded_now {
        note(&log, &area_start::recorded_line(d, area, &at));
    }
    let mut run = Run {
        area,
        n,
        log: &log,
        after: &mut after,
        plan,
        rows,
    };
    let out = announced(d, &mut run, folder_links, status);
    session_over(d, status);
    // The session started and ended: the next one's first `journal_missed` is notified again.
    d.journal_told.0.replace(None);
    out
}

/// No session starts, for `why`: an outage is waited out (`Ok`: the loop starts again at its top), and
/// anything else ends the run.
fn not_started(
    d: &Driver,
    area: &str,
    why: Before,
    status: &mut DriverStatus,
    rows: &mut Rows,
) -> Step {
    match why {
        Before::Outage(detail) => github_wait(d, area, &mut rows.last_why, status, detail),
        Before::Stop(reason) => obey(d, reason),
        Before::Owner(reason, why) => owner_or_interrupt(d, area, reason, why),
    }
}

/// The owner's unread rulings of `snapshot`, by rising id, each with its recorded text, as
/// handed to the session (0.2.0, Task 16). A blank one is sent too: a ruling blanked as a
/// withdrawal is still seen, and its id must be in the receipt.
pub fn rulings_of(snapshot: &Snapshot) -> Vec<Ruling> {
    let mut rulings: Vec<Ruling> = snapshot
        .owner
        .iter()
        .filter(|k| !k.read)
        .map(|k| Ruling {
            id: k.id,
            text: k.body.clone(),
        })
        .collect();
    rulings.sort_by_key(|r| r.id);
    rulings
}

/// What the session is handed with its request: the area's approved plan, if its build has them,
/// and `snapshot`'s unread rulings.
fn body_of(plan: Option<&Approved>, snapshot: &Snapshot) -> Body {
    Body {
        plan: plan.map(|p| p.sent.clone()),
        rulings: rulings_of(snapshot),
    }
}

/// The request of `area`'s session can be sent ([`session_request`]): nothing is ever cut.
/// Otherwise why, naming the plan's path, the rulings' ids and the sizes, never a text.
fn request_fits(
    d: &Driver,
    area: &str,
    plan: Option<&Approved>,
    snapshot: &Snapshot,
) -> Result<(), String> {
    let body = body_of(plan, snapshot);
    let Err(too_long) = session_request(&d.cfg.name, area, &body) else {
        return Ok(());
    };
    let ids: Vec<String> = body.rulings.iter().map(|r| r.id.to_string()).collect();
    let rulings = format!(
        "the unread rulings on the area's issue (comments {})",
        ids.join(", ")
    );
    let what = match &body.plan {
        None => rulings,
        Some(plan) if ids.is_empty() => format!("the area's plan {}", plan.path),
        Some(plan) => format!("the area's plan {} and {rulings}", plan.path),
    };
    Err(format!(
        "{what} cannot be sent: {too_long}; nothing is cut, so no session starts"
    ))
}

/// The snapshot saved for a session that is not counted after all: removed (a failure only
/// printed: the next run's step then looks, and marks nothing, as the exit is unknown).
fn unsaved(paths: &StatePaths) {
    if let Err(e) = after::clear(paths) {
        eprintln!("factoryctl: {e}");
    }
}

/// One counted session: its area and number, its log, its saved state for the step after it, the
/// approved plan it is handed, and the run's rows of sessions that ended the same way.
struct Run<'r> {
    area: &'r str,
    n: u32,
    log: &'r Path,
    after: &'r mut AfterSession,
    plan: Option<Approved>,
    rows: &'r mut Rows,
}

/// Steps 5 to 7 of a session: `driver.json` written, `session_started`, the session.
fn announced(
    d: &Driver,
    run: &mut Run,
    folder_links: Vec<String>,
    status: &mut DriverStatus,
) -> Step {
    let (area, n, log) = (run.area, run.n, run.log);
    if let Err(e) = status.write(d.paths) {
        unsaved(d.paths);
        return owner(d, area, OwnerReason::Config, e.to_string());
    }
    // 6. session_started, with the request's size and the send buffer when it has a body
    // (R3-10): a buffer smaller than the request is seen here.
    let body = body_of(run.plan.as_ref(), &run.after.snapshot);
    let (request_bytes, send_buffer) = if body.is_empty() {
        (None, None)
    } else {
        let size = session_request(&d.cfg.name, area, &body)
            .map(|r| r.len() as u64)
            .ok();
        (size, d.starter.send_buffer().map(|b| b as u64))
    };
    // The level the wrapper will work out from the same two files (#123). A tool config that
    // cannot be read here is refused by the root step, which says why.
    let effort = crate::config::tool::load_tool_owned(d.tool_config, d.tool_config_owner)
        .ok()
        .and_then(|tool| effort_in_force(d.cfg, &tool).ok())
        .map(|(level, from)| SessionEffort { level, from });
    emit(
        d,
        Event::SessionStarted {
            area: area.to_string(),
            session: n,
            log: log.display().to_string(),
            folder_links,
            handed: body.handed(),
            request_bytes,
            send_buffer,
            effort,
        },
    )?;
    // 7. the session.
    run_session(d, run, status)
}

/// The step after session `run` (docs/03, "After a session"): its exit saved at once (`Some`
/// for an exit line), then the look, and after an exit of 0 the marking; the count of missing
/// receipts follows a finished session only. `login` is whether its login check asks the build
/// user's `doctor` ([`Login`]).
fn after_session(
    d: &Driver,
    run: &mut Run,
    status: &mut DriverStatus,
    exit: Option<i32>,
    login: Login,
) -> Step {
    // A `session after <this area>` stop given before the session ended is obeyed at the top
    // of the next step (0.4.0, #114, choice 9); one given later waits for the next session.
    if let Ok(Some(Stop {
        mode: StopMode::Session,
        after: Some(a),
    })) = read_stop(d.paths)
        && a == run.area
    {
        d.named_stop.due.set(true);
    }
    if exit.is_some() && run.after.exit != exit {
        save_exit(d, run, exit)?;
    }
    match after_step(d, run.after, status, &mut run.rows.last_why, login)? {
        Marked::Missing => run.rows.missing += 1,
        Marked::Valid | Marked::NotNeeded => run.rows.missing = 0,
        Marked::NotFinished => {}
    }
    Ok(())
}

/// Saves the session's exit (from its exit line) at once, before anything else is done with it.
fn save_exit(d: &Driver, run: &mut Run, exit: Option<i32>) -> Step {
    run.after.exit = exit;
    if let Err(e) = after::save(d.paths, run.after) {
        return owner(
            d,
            run.area,
            OwnerReason::Config,
            format!("the session's exit cannot be saved: {e}"),
        );
    }
    Ok(())
}

/// What the stop file and the checks say before the one retry after an unreachable socket.
enum Retry {
    /// Try again.
    Go,
    /// The stop file says stop now (`session`).
    Stop(RunEndReason),
    /// The owner is needed, for the area named.
    Owner((String, OwnerReason, String)),
    /// GitHub could not be reached (0.2.0, Task 15): not tried again; waited out after the step
    /// after the session.
    Outage(String),
}

/// What asks the run to stop now, away from the top of the loop: an interrupt, then the stop
/// file (an `area` stop is not obeyed mid-area, nor one naming an area; `abort` is as
/// `session`). `Err`: the stop file cannot be read.
fn stop_asked(d: &Driver) -> Result<Option<RunEndReason>, String> {
    if let Some(i) = d.clock.interrupted() {
        return Ok(Some(interrupt_reason(i)));
    }
    // A stop naming an area acts only at the top of a step, or in a wait ([`named_stop`]); one
    // naming an area no longer in the build acts as the plain stop of its mode.
    match read_stop(d.paths).map(|s| s.map(|s| gone_is_plain(d, s))) {
        Ok(Some(Stop {
            mode: StopMode::Abort,
            ..
        })) => Ok(Some(RunEndReason::StopAbort)),
        Ok(Some(Stop {
            mode: StopMode::Session,
            after: None,
        })) => Ok(Some(RunEndReason::StopSession)),
        Ok(_) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Before the retry: an interrupt, then the stop file ([`stop_asked`]), then the whole order
/// before a session again ([`before_session`]), the approved plan read again, then a look, whose
/// snapshot replaces the saved one.
fn before_retry(d: &Driver, run: &mut Run) -> Step<Retry> {
    let area = run.area.to_string();
    match stop_asked(d) {
        Ok(None) => {}
        Ok(Some(reason)) => return Ok(Retry::Stop(reason)),
        Err(e) => return Ok(Retry::Owner((area, OwnerReason::Config, e))),
    }
    // The record made before the session was counted bounds the worktree from here on.
    let since = match Counts::load(d.paths)
        .map_err(|e| e.to_string())
        .and_then(|c| area_start::bound(d, &area, c.start(&area)))
    {
        Ok(since) => since,
        Err(why) => return Ok(Retry::Owner((area, OwnerReason::Config, why))),
    };
    match before_session(d, &area, run.log, since.as_deref())? {
        // `update_said` is in the session's log already: this update was given that log.
        Ok(ready) => {
            if let Some(why) = ready.not_updated {
                note(run.log, &why);
            }
            note_worktree(d, &area, run.log, run.rows, ready.worktree);
        }
        Err(Before::Owner(reason, why)) => return Ok(Retry::Owner((area, reason, why))),
        Err(Before::Stop(reason)) => return Ok(Retry::Stop(reason)),
        Err(Before::Outage(detail)) => return Ok(Retry::Outage(detail)),
    }
    if let Err((reason, why)) = plan_again(d, run)? {
        return Ok(Retry::Owner((area, reason, why)));
    }
    match look_all(d, &area)? {
        Looked::Clean { record, looks, .. } => {
            // The new snapshot replaces the old, and so do the rulings sent (B7): never an old
            // snapshot resent.
            run.after.snapshot = snapshot_of(&record, &looks, &area);
            if let Err(e) = after::save(d.paths, run.after) {
                return Ok(Retry::Owner((
                    area,
                    OwnerReason::Config,
                    format!("the snapshot before the session cannot be saved: {e}"),
                )));
            }
            if let Err(why) = request_fits(d, &area, run.plan.as_ref(), &run.after.snapshot) {
                return Ok(Retry::Owner((area, OwnerReason::RequestTooLong, why)));
            }
            Ok(Retry::Go)
        }
        Looked::Outage(detail) => Ok(Retry::Outage(detail)),
        Looked::Stop(a, reason, detail) => Ok(Retry::Owner((a, reason, detail))),
        Looked::Interrupted(i) => Ok(Retry::Stop(interrupt_reason(i))),
    }
}

/// The approved plan for the retry, read, checked and recorded as before the first try, for the same
/// session.
fn plan_again(d: &Driver, run: &mut Run) -> Step<Result<(), (OwnerReason, String)>> {
    let plan = match plan::approved(d, run.area) {
        Ok(plan) => plan,
        Err(stop) => return Ok(Err(stop)),
    };
    if let Some(p) = &plan
        && let Err(why) = plan::give(d, run.area, p, run.n)?
    {
        return Ok(Err((OwnerReason::Config, why)));
    }
    run.after.plan = plan.as_ref().map(Approved::given);
    run.plan = plan;
    Ok(Ok(()))
}

/// Session `n` of `area`, counted and announced: the call (and its one retry), the accept
/// request spent after each call, `session_ended`, and the step after it (none when the driver
/// ended the session: the file is kept for the next run).
fn run_session(d: &Driver, run: &mut Run, status: &mut DriverStatus) -> Step {
    let (area, n, log) = (run.area, run.n, run.log);
    // The session's figures are read from its log, and kept in `usage.json`, as its end is
    // written: once per session, after its last call (0.3.0, #82).
    let ended_with =
        |exit_code: i32, reason: SessionEndReason, detail: String| Event::SessionEnded {
            area: area.to_string(),
            session: n,
            exit_code,
            reason,
            detail,
            usage: keep_usage(d, area, n, log),
        };
    // The session watches the same as every wait: a signal, or the stop file saying `abort`.
    let watch = || d.clock.interrupted();
    // The approved plan and the owner's unread rulings go with the request, the rulings from the
    // snapshot just saved.
    let body = body_of(run.plan.as_ref(), &run.after.snapshot);
    // How long the session took, on the monotonic clock: from just before the call until it
    // returns (Task 11).
    let mut t0 = d.clock.monotonic();
    let mut result = d
        .starter
        .session(&d.cfg.name, area, &body, log, &watch, &|| now_text(d));
    let mut took = d.clock.monotonic().saturating_sub(t0);
    // Any accept request is spent by the call that just returned, before any retry.
    let spent = spend_request(d, log, accepted_in(&result), refused_in(&result))?;
    journal_missed(d, area, "session", unjournaled_in(&result), log)?;
    let mut withdrawn = match spent {
        Ok(w) => w,
        Err(e) => {
            session_over(d, status);
            let (code, reason) = result_end(&result, log);
            emit(d, ended_with(code, reason, String::new()))?;
            // A stop already decided (0.2.0, Task 15, review I1): emitted at once, the step
            // after the session kept owed for the next run.
            return owner(d, area, OwnerReason::Config, e);
        }
    };
    let socket = socket_path(&d.cfg.name);
    let after = |e: &str| {
        format!(
            "the session failed after connecting to {}: {e}; it may have run, so it is counted \
             and not tried again",
            socket.display()
        )
    };
    // Nothing reached the service: once more a minute later, after the stop file and the
    // checks again, still as this one session; twice is the owner's. A failure after
    // connecting may come from a session that ran: never retried.
    let mut stop: Option<(String, OwnerReason, String)> = None;
    match &result {
        Ok(_) => {}
        Err(StartError::AfterConnect(e) | StartError::Refused(e)) => {
            stop = Some((area.to_string(), OwnerReason::Config, after(e)));
        }
        Err(StartError::NotConnected(e)) => {
            note(
                log,
                &format!(
                    "factoryctl-driver: the session did not run: {e}; trying again in a minute"
                ),
            );
            d.clock.sleep(RETRY);
            match before_retry(d, run)? {
                Retry::Owner(why) => stop = Some(why),
                Retry::Outage(detail) => {
                    note(
                        log,
                        &format!(
                            "factoryctl-driver: GitHub could not be reached: not tried again: {detail}"
                        ),
                    );
                    session_over(d, status);
                    emit(
                        d,
                        ended_with(NO_EXIT_CODE, SessionEndReason::Failed, withdrawn),
                    )?;
                    after_session(d, run, status, None, Login::Full)?;
                    return github_wait(d, area, &mut run.rows.last_why, status, detail);
                }
                Retry::Stop(reason) => {
                    let why = if reason == RunEndReason::Interrupted {
                        "the driver received a signal"
                    } else {
                        "the stop file asks to stop"
                    };
                    note(log, &format!("factoryctl-driver: {why}: not tried again"));
                    session_over(d, status);
                    emit(
                        d,
                        ended_with(NO_EXIT_CODE, SessionEndReason::Failed, withdrawn),
                    )?;
                    return obey(d, reason);
                }
                Retry::Go => {
                    // The plan just read again, and the rulings of the look just made (B7).
                    let body = body_of(run.plan.as_ref(), &run.after.snapshot);
                    t0 = d.clock.monotonic();
                    result = d
                        .starter
                        .session(&d.cfg.name, area, &body, log, &watch, &|| now_text(d));
                    took = d.clock.monotonic().saturating_sub(t0);
                    let spent = spend_request(d, log, accepted_in(&result), refused_in(&result))?;
                    journal_missed(d, area, "session", unjournaled_in(&result), log)?;
                    match spent {
                        Ok(w) if w.is_empty() => {}
                        Ok(w) => withdrawn = w,
                        Err(e) => {
                            session_over(d, status);
                            let (code, reason) = result_end(&result, log);
                            emit(d, ended_with(code, reason, String::new()))?;
                            // Decided: the step is kept owed, as above.
                            return owner(d, area, OwnerReason::Config, e);
                        }
                    }
                    match &result {
                        Ok(_) => {}
                        Err(StartError::AfterConnect(e) | StartError::Refused(e)) => {
                            stop = Some((area.to_string(), OwnerReason::Config, after(e)));
                        }
                        Err(StartError::NotConnected(e)) => {
                            stop = Some((
                                area.to_string(),
                                OwnerReason::Config,
                                format!(
                                    "the session socket {} could not be reached, twice a minute \
                                     apart: {e}",
                                    socket.display()
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }
    session_over(d, status);
    let ended =
        |exit_code: i32, reason: SessionEndReason| ended_with(exit_code, reason, withdrawn.clone());
    let reply = match (result, stop) {
        (Ok(run), None) => run.reply,
        (result, stop) => {
            let mut detail = withdrawn.clone();
            if let Err(e) = &result {
                note(
                    log,
                    &format!("factoryctl-driver: the session did not run: {e}"),
                );
                if let StartError::AfterConnect(e) = e {
                    detail = join_detail(e, &withdrawn);
                }
            }
            emit(
                d,
                ended_with(NO_EXIT_CODE, SessionEndReason::Failed, detail),
            )?;
            // The stop is already decided (0.2.0, Task 15, review I1): emitted at once, with its
            // own reason, never held by the step after the session (its login check could not
            // reach a dead socket either, or wait on GitHub). The step's file is kept, so the
            // next run makes it first.
            let (a, reason, why) = stop.unwrap_or((
                area.to_string(),
                OwnerReason::Config,
                "the session did not run".to_string(),
            ));
            return owner_or_interrupt(d, &a, reason, why);
        }
    };
    match reply {
        // Refused by the root step: the stop is decided; the step is kept owed (I1), and the
        // reason is the refusal's word, or a changed configuration (M2).
        SessionReply::Refused(why) => {
            emit(d, ended(NO_EXIT_CODE, SessionEndReason::Failed))?;
            let reason = refusal_reason(&why);
            // Its decision not written to the journal with `stop_on_write_failure = true` (0.3.0,
            // #94, ruling R29): the session never started, so it is given back, and no step after
            // it is owed. The run stops as before the session was counted.
            if reason == OwnerReason::Journal {
                let given = failed::update_giving_back(d, area, |c, was| {
                    failed::give_back(d, c, area, was)
                });
                if let Err(e) = given {
                    return owner(
                        d,
                        area,
                        OwnerReason::Config,
                        format!("{why}; the session could not be given back: {e}"),
                    );
                }
                unsaved(d.paths);
            }
            owner(d, area, reason, why)
        }
        // Only a session that finished can mark rulings read (decision 9: it relies on the
        // exit line, which a session set on cheating could fake).
        SessionReply::Exited(0) => {
            save_exit(d, run, Some(0))?;
            emit(d, ended(0, SessionEndReason::Finished))?;
            run.rows.finished();
            after_session(d, run, status, Some(0), Login::Full)
        }
        // Ended by the driver (`stop abort`, a signal): counted, and no gate pass on its work;
        // the next run does the step after it first, then gates the area as usual.
        SessionReply::Interrupted(i) => {
            emit(d, ended(NO_EXIT_CODE, SessionEndReason::Aborted))?;
            interrupt(d, i)
        }
        // Advisory: the session could have written it. A failed session, then the wait.
        SessionReply::LateRefused(why) => {
            let said = format!("the service said refused: {why} (unverified)");
            note(log, &format!("factoryctl-driver: {said}"));
            let detail = join_detail(&said, &withdrawn);
            emit(
                d,
                ended_with(NO_EXIT_CODE, SessionEndReason::Failed, detail),
            )?;
            after_session(d, run, status, None, Login::Full)?;
            // `Other`, whatever the log says: its work still tells a quick failure.
            let end = SessionEnd {
                stop: SessionStop::Other,
                worked: session_end(&SessionReply::LateRefused(why), log).worked,
                settings_not_loaded: false,
            };
            failed::after_failure(d, run, status, &end, took)
        }
        other => {
            let exit = match other {
                SessionReply::Exited(c) => Some(c),
                _ => None,
            };
            if exit.is_some() {
                save_exit(d, run, exit)?;
            }
            let end = session_end(&other, log);
            let code = exit.unwrap_or(NO_EXIT_CODE);
            emit(d, ended(code, reason_of(&end.stop)))?;
            // Claude Code would not start without the organisation's settings (0.2.0, Task 13):
            // the build user's `doctor` would meet the same failing fetch (`organisation
            // policy` unclear, three times a stop), so only its process check is made, and the
            // outage is waited out within the cap.
            let login = if end.settings_not_loaded {
                Login::ProcessesOnly
            } else {
                Login::Full
            };
            after_session(d, run, status, exit, login)?;
            failed::after_failure(d, run, status, &end, took)
        }
    }
}

/// Session `n` of `area`'s tokens and cost, from the last `result` line of its `log`, appended to
/// `usage.json` with the run (0.3.0, #82). Advisory: a file that cannot be read or written is noted
/// in the session's log and on the driver's output, and stops nothing; the figures still go into
/// `session_ended`.
fn keep_usage(d: &Driver, area: &str, n: u32, log: &Path) -> Option<crate::state::Usage> {
    let usage = crate::session::usage_of(log);
    let entry = crate::state::SessionUsage {
        area: area.to_string(),
        session: n,
        run: d.log.run().to_string(),
        usage: usage.clone(),
    };
    if let Err(e) = crate::state::UsageRecord::append(d.paths, entry) {
        let line = format!(
            "the session's tokens and cost could not be kept in {}: {e}; the area's and the run's \
             totals count it as unknown",
            d.paths.usage().display()
        );
        note(log, &format!("factoryctl-driver: {line}"));
        eprintln!("factoryctl: area {area}, session {n}: {line}");
        d.usage_missed.note(area);
    }
    usage
}

/// The totals of the sessions in `usage.json` that `of` chooses (0.3.0, #82); `None`, printed, when
/// the file cannot be read.
fn usage_totals(
    d: &Driver,
    of: impl Fn(&crate::state::UsageRecord) -> crate::state::Totals,
) -> Option<crate::state::Totals> {
    match crate::state::UsageRecord::load(d.paths) {
        Ok(record) => Some(of(&record)),
        Err(e) => {
            eprintln!("factoryctl: the sessions' tokens and cost cannot be read: {e}");
            None
        }
    }
}

/// The area's totals across runs, for `area_built`, with its sessions of this run whose figures
/// could not be kept as unknown.
fn area_totals(d: &Driver, area: &str) -> Option<crate::state::Totals> {
    usage_totals(d, |r| {
        let mut t = r.area(area);
        t.add_unknown(d.usage_missed.of(area));
        t
    })
}

/// The run's totals, for `run_ended`, with its sessions whose figures could not be kept as unknown.
fn run_totals(d: &Driver) -> Option<crate::state::Totals> {
    usage_totals(d, |r| {
        let mut t = r.run(d.log.run());
        t.add_unknown(d.usage_missed.all());
        t
    })
}

/// The reason to stop on for a refusal by the root step (its first line, trusted): its word
/// ([`crate::session::refusal_word`]: `several_builds`, `user_manager`, `journal` (0.3.0, #94),
/// `groups` and `tool_config`, the last two as `config`), or else a changed configuration, as for a session (0.2.0, Task 15, review M2).
fn refusal_reason(text: &str) -> OwnerReason {
    match crate::session::refusal_word(text) {
        Some("several_builds") => OwnerReason::SeveralBuilds,
        Some("user_manager") => OwnerReason::UserManager,
        Some("journal") => OwnerReason::Journal,
        Some(_) => OwnerReason::Config,
        None => OwnerReason::ConfigChanged,
    }
}

/// The root step's decision on a `request` for `area` was not written to factoryctl's journal
/// (`why`, its `unjournaled` line; 0.3.0, #94): a line in `log`, and `journal_missed`, notified
/// for the first of a session only ([`JournalTold`]). Nothing when `why` is `None`. Called before
/// anything that can stop the run, so it is never lost (ruling R29).
fn journal_missed(d: &Driver, area: &str, request: &str, why: Option<&String>, log: &Path) -> Step {
    let Some(why) = why else {
        return Ok(());
    };
    note(
        log,
        &format!(
            "factoryctl-driver: the root step's decision on the {request} request was not \
             written to factoryctl's journal: {why}"
        ),
    );
    let first = d.journal_told.0.borrow().as_deref() != Some(area);
    let event = Event::JournalMissed {
        area: area.to_string(),
        request: request.to_string(),
        detail: why.clone(),
    };
    if emit_as(d, event, Some(first))? && first {
        d.journal_told.0.replace(Some(area.to_string()));
    }
    Ok(())
}

/// `first; second`, or `first` alone when `second` is empty.
fn join_detail(first: &str, second: &str) -> String {
    match second {
        "" => first.to_string(),
        s => format!("{first}; {s}"),
    }
}

/// The session has ended: `driver.json` no longer shows one running. Written once: a second
/// call finds nothing to clear. A failed write is only printed: the next session's write,
/// before it starts, stops the run if it fails too.
fn session_over(d: &Driver, status: &mut DriverStatus) {
    if status.session.is_none() && status.session_started.is_none() {
        return;
    }
    status.session = None;
    status.session_started = None;
    if let Err(e) = status.write(d.paths) {
        eprintln!("factoryctl: {e}");
    }
}

/// `session_ended`'s exit code and reason for a session call's result.
fn result_end(result: &Result<SessionRun, StartError>, log: &Path) -> (i32, SessionEndReason) {
    match result {
        Ok(run) => ended_as(&run.reply, log),
        Err(_) => (NO_EXIT_CODE, SessionEndReason::Failed),
    }
}

/// The root step's refusal on a session call's connection (its first line).
fn refused_in(result: &Result<SessionRun, StartError>) -> Option<&str> {
    match result {
        Ok(SessionRun {
            reply: SessionReply::Refused(why),
            ..
        }) => Some(why),
        _ => None,
    }
}

/// The root step's `unjournaled` note on a session call's connection.
fn unjournaled_in(result: &Result<SessionRun, StartError>) -> Option<&String> {
    result.as_ref().ok().and_then(|r| r.unjournaled.as_ref())
}

/// What the root step accepted on a session call's connection.
fn accepted_in(result: &Result<SessionRun, StartError>) -> Option<Accepted> {
    result.as_ref().ok().and_then(|r| r.accepted.clone())
}

/// The driver's clock, as the session client stamps the root step's `accepted` line with it
/// (RFC 3339, the format of the events' own times; 0.2.2, #58).
pub(crate) fn now_text(d: &Driver) -> String {
    rfc3339(d.clock.now())
}

/// Spends the accept request after a call of the session service (an update, a session, a
/// `doctor`), given what the root step `accepted` on it: any request there is now is removed,
/// whether it was there before the call or written during it, so one request accepts one
/// change. Its nonce is read before it is removed. The root step accepted, echoing the nonce
/// of the request removed: `config_accepted`, and an empty note. It accepted, but the request
/// removed holds another nonce, cannot be read, or there was none (a leftover request, a race):
/// the new baseline is already recorded with the paths it names, so the inner `Err`, naming
/// them, for the owner to check. Not used: withdrawn, noted in the session log,
/// `config_accept_withdrawn` (notified), and the note returned for `session_ended`. A removal
/// that fails is the inner `Err`, for the owner.
fn spend_request(
    d: &Driver,
    log: &Path,
    accepted: Option<Accepted>,
    refused: Option<&str>,
) -> Step<Result<String, String>> {
    let request = read_accept_request(&d.paths.accept_config());
    let existed = match remove_accept_request(d.paths) {
        Ok(existed) => existed,
        Err(e) => return Ok(Err(e)),
    };
    match accepted {
        Some(a) if matches!(&request, Ok(Some(r)) if r.nonce == a.nonce) => {
            emit(
                d,
                Event::ConfigAccepted {
                    paths: a.paths,
                    received: Some(a.received),
                },
            )?;
            // The root step installed the staged copy the request named: it is spent too.
            if let Ok(Some(AcceptRequest {
                staged: Some(hash), ..
            })) = &request
            {
                remove_staged_copy(d.paths, hash, log);
            }
            Ok(Ok(String::new()))
        }
        Some(a) => {
            // Why the request could not be read is the owner's to see: the event says only
            // that it was not the one given. The root step records the new baseline before it
            // replies, so the change is already accepted: the owner must check it.
            if let Err(e) = &request {
                note(log, &format!("factoryctl-driver: {e}"));
            }
            Ok(Err(format!(
                "the root step recorded a new baseline, accepting {}, for an accept request \
                 the driver did not give: the owner must check those paths",
                a.paths
            )))
        }
        // The root step used the request and recorded its baseline, then refused because its
        // entry could not be written to the journal (`stop_on_write_failure = true`; ruling R28):
        // spent, not withdrawn, and said so.
        None if existed
            && refused
                .and_then(crate::session::accept_used_unjournaled)
                .is_some_and(|used| matches!(&request, Ok(Some(r)) if r.nonce == used)) =>
        {
            note(
                log,
                "factoryctl-driver: the root step used the accept request and recorded the new \
                 baseline, but its decision was not written to factoryctl's journal, so it \
                 refused",
            );
            emit(d, Event::ConfigAcceptedUnjournaled {})?;
            if let Ok(Some(AcceptRequest {
                staged: Some(hash), ..
            })) = &request
            {
                remove_staged_copy(d.paths, hash, log);
            }
            Ok(Ok(String::new()))
        }
        None if existed => {
            let w = format!(
                "the accept request was not used and was withdrawn: run `factoryctl accept \
                 config {}` again",
                d.cfg.name
            );
            note(log, &format!("factoryctl-driver: {w}"));
            // Its own event, notified: the owner who gave the request learns it was not used.
            emit(d, Event::ConfigAcceptWithdrawn {})?;
            Ok(Ok(w))
        }
        None => Ok(Ok(String::new())),
    }
}

/// `session_ended`'s exit code and reason for a reply.
fn ended_as(reply: &SessionReply, log: &Path) -> (i32, SessionEndReason) {
    let code = match reply {
        SessionReply::Exited(c) => *c,
        _ => NO_EXIT_CODE,
    };
    (code, crate::session::end_reason(reply, log))
}

/// Removes the staged copy (`home-next`) after the root step installed it as the template, only
/// when it is still the copy accepted: its normalised hash is `hash`, the request's `staged` line
/// (as `accept config` and the root step compute it). A copy changed since, or one that cannot be
/// read, is kept and noted in the session log: the owner's to look at. Already gone is fine; a
/// removal that fails is noted too, not a failure: the template is installed, and the copy left
/// only blocks the next `stage config` until removed.
fn remove_staged_copy(paths: &StatePaths, hash: &str, log: &Path) {
    let dir = paths.home_next();
    let now = match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        _ => collect_tree(&dir).map(|fp| content_hash(&normalised(&fp))),
    };
    if now.as_deref() != Ok(hash) {
        note(
            log,
            &format!(
                "factoryctl-driver: the staged copy {} is not the copy accepted (it changed \
                 since, or cannot be read), so it is kept: look at it, and remove it before the \
                 next `factoryctl stage config`",
                dir.display()
            ),
        );
        return;
    }
    match std::fs::remove_dir_all(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => note(
            log,
            &format!(
                "factoryctl-driver: the staged copy {} was installed as the template, but could \
                 not be removed: {e}; remove it before the next `factoryctl stage config`",
                dir.display()
            ),
        ),
    }
}

/// Removes `accept config`'s request, if there is one: whether one was there. Already gone is
/// fine; any other failure is the owner's, since the request left would accept the next
/// change too.
fn remove_accept_request(paths: &StatePaths) -> Result<bool, String> {
    let file = paths.accept_config();
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!(
            "the accept request {} could not be removed: {e}; remove it, or the \
             next change is accepted too",
            file.display()
        )),
    }
}

/// Records a run whose checks failed after the lock was taken (`lock` is held by the caller):
/// `run_ended` (exit 5, `setup`, the problems as its `detail`), its notification and
/// `driver.json`'s `last_exit`, so a run that nobody watches never ends silently. `run` is the
/// run's start. Each failure is printed and the rest still tried.
pub fn record_setup_failure(
    cfg: &BuildConfig,
    paths: &StatePaths,
    notifier: &dyn Notifier,
    mode: Mode,
    run: OffsetDateTime,
    now: OffsetDateTime,
    problems: &[String],
) {
    let event = Event::RunEnded {
        exit_code: 5,
        reason: RunEndReason::Setup,
        detail: problems.join("; "),
        // The checks failed before any session.
        totals: Some(crate::state::Totals::default()),
        after: None,
    };
    let written = paths
        .ensure()
        .map_err(|e| format!("{}: {e}", paths.dir.display()))
        .and_then(|()| {
            EventLog::open(paths, &cfg.name, run)
                .and_then(|log| log.write_at(now, event.clone()))
                .map_err(|e| format!("cannot write {}: {e}", paths.driver_log().display()))
        });
    if let Err(e) = written {
        eprintln!("factoryctl: {e}");
    }
    let message = render_text(&Envelope {
        format: FORMAT,
        time: rfc3339(now),
        build: cfg.name.clone(),
        run: rfc3339(run),
        event,
    });
    if let Err(e) = notifier.notify(&format!("factoryctl {}", cfg.name), &message) {
        eprintln!("factoryctl: the notification failed: {e}");
    }
    let status = DriverStatus {
        run: rfc3339(run),
        mode,
        area: None,
        session: None,
        session_started: None,
        last_exit: Some(5),
        waiting: None,
        wait_until: None,
    };
    if let Err(e) = status.write(paths) {
        eprintln!("factoryctl: {e}");
    }
}

/// The installed Claude Code is one of the tested versions (docs/04): `Err` is the sentence for
/// the owner. A version that cannot be read fails too, with the same install line.
fn claude_version_ok(d: &Driver) -> Result<(), String> {
    let installed = match d.probe.claude_version() {
        Ok(Some(v)) => v,
        Ok(None) => {
            return Err(format!(
                "Claude Code's --version printed no version. Install a tested one: {}.",
                crate::claude_version::install_line()
            ));
        }
        Err(e) => {
            return Err(format!(
                "cannot tell Claude Code's version: {e}. Install a tested one: {}.",
                crate::claude_version::install_line()
            ));
        }
    };
    crate::claude_version::allowed(&installed)
}

/// The order before every session (0.3.0, #72): no user manager of the build user, the installed
/// Claude Code, no process of the build user, the update of the checkout (its accept request
/// spent, a note of that going to `log`), again no process, the tamper check of the checkout, then
/// of `area`'s worktree (#92). A session starts only when both pass; what the update answered is the
/// build user's side's own word, so it decides only whether to try again and what is logged.
///
/// Every other try starts at the process check, since a git of an update the driver gave up on
/// may still run:
/// - GitHub fails (the check cannot read it, or the update did not work and the checkout is
///   behind): three tries, a minute apart, then the capped wait, or `github_error` when the read
///   that failed is no outage;
/// - the checkout is behind after an update that worked: once more at once (the base branch moved
///   in between), then `tamper`;
/// - the session socket cannot be reached: once more a minute later, then `config`.
///
/// An interrupt and the stop file are obeyed after each update, after each minute's wait and before
/// the capped one. Nothing here is counted as a session.
fn before_session(
    d: &Driver,
    area: &str,
    log: &Path,
    since: Option<&str>,
) -> Step<Result<Ready, Before>> {
    // No user manager of the build user (0.2.0, Task 17): a login or lingering since the last
    // session stops the driver for the owner, before the version and the processes.
    let user = &d.cfg.build_user;
    let manager = crate::user_manager::problems(user, &d.probe.user_manager(user));
    if !manager.is_empty() {
        return Ok(Err(Before::Owner(
            OwnerReason::UserManager,
            manager.join("; "),
        )));
    }
    // The installed Claude Code, before every session (not only in `run`'s preflight): one
    // updated during the build stops the driver for the owner.
    if let Err(why) = claude_version_ok(d) {
        return Ok(Err(Before::Owner(OwnerReason::ClaudeVersion, why)));
    }
    let mut tries = 0;
    let mut unreached = false;
    let mut behind_once = false;
    loop {
        if let Err(stop) = no_processes(d) {
            return Ok(Err(stop));
        }
        let watch = || d.clock.interrupted();
        let sent = d.starter.update(&d.cfg.name, area, &watch, &|| now_text(d));
        // Any accept request is spent by the call that just returned, as after a session.
        let accepted = sent.as_ref().ok().and_then(|r| r.accepted.clone());
        let refused = match &sent {
            Err(StartError::Refused(why)) => Some(why.as_str()),
            _ => None,
        };
        let spent = spend_request(d, log, accepted, refused)?;
        let unjournaled = sent.as_ref().ok().and_then(|r| r.unjournaled.as_ref());
        journal_missed(d, area, "update", unjournaled, log)?;
        // What the update said it did to the worktree, the build user's side's word (final
        // review, item 4).
        let update_said = sent
            .as_ref()
            .ok()
            .and_then(|r| r.worktree.as_ref())
            .map(|said| format!("factoryctl-driver: the update said: {said}"));
        if let Some(line) = &update_said {
            note(log, line);
        }
        // Logged whatever stops the run next.
        if let Ok(UpdateRun {
            answer: Ok(Updated::Moved { from, to }),
            ..
        }) = &sent
        {
            emit(
                d,
                Event::CheckoutUpdated {
                    from: from.clone(),
                    to: to.clone(),
                },
            )?;
        }
        if let Err(e) = spent {
            return Ok(Err(Before::Owner(OwnerReason::Config, e)));
        }
        let answer = match sent {
            Ok(UpdateRun { answer, .. }) => answer,
            Err(StartError::AfterConnect(e)) => Err(e),
            Err(StartError::Refused(why)) => {
                return Ok(Err(Before::Owner(
                    refusal_reason(&why),
                    format!("the root step refused the update before the session: {why}"),
                )));
            }
            Err(StartError::NotConnected(e)) => {
                if unreached {
                    return Ok(Err(Before::Owner(
                        OwnerReason::Config,
                        format!(
                            "the session socket {} could not be reached for the update before \
                             the session, twice a minute apart: {e}",
                            socket_path(&d.cfg.name).display()
                        ),
                    )));
                }
                unreached = true;
                if let Some(stop) = stop_before(d, Some(RETRY)) {
                    return Ok(Err(stop));
                }
                continue;
            }
        };
        unreached = false;
        if let Some(stop) = stop_before(d, None) {
            return Ok(Err(stop));
        }
        // The area's worktree, where the session starts, could not be made (0.4.0, #121).
        if let Ok(Updated::WorktreeFailed(why)) = &answer {
            let path = worktree_path(d, area);
            eprintln!(
                "factoryctl: the update could not make or refresh the worktree {}; {}",
                path.display(),
                words::said_in_full(why)
            );
            return Ok(Err(Before::Owner(
                OwnerReason::Worktree,
                format!(
                    "the update could not make or refresh the worktree {}; {}",
                    path.display(),
                    words::said(why)
                ),
            )));
        }
        // Whatever the answer says (a session's leftover process could have written it): an
        // update that ended leaves no process, and one still running could change the checkout
        // during the check.
        if let Err(stop) = no_processes(d) {
            return Ok(Err(stop));
        }
        let failed = not_updated(&answer);
        let checked = match d.tamper.check() {
            Ok(Checked::Current { links }) => d
                .tamper
                .check_worktree(area, since)
                .map(|worktree| Passed::Both { links, worktree })
                .map_err(|e| (worktree_path(d, area), e)),
            Ok(Checked::Behind { head, .. }) => Ok(Passed::Behind { head }),
            Err(e) => Err((d.cfg.checkout.clone(), e)),
        };
        if let (Some(f), false) = (&failed, matches!(checked, Ok(Passed::Both { .. }))) {
            eprintln!("factoryctl: {}", f.in_full());
        }
        let not_updated = failed.as_ref().map(NotUpdated::shown);
        // Whether the update made or refreshed the worktree: only after a fetch that worked.
        let made = matches!(
            answer,
            Ok(Updated::Moved { .. } | Updated::Current | Updated::NotMoved(_))
        );
        let (why, waits) = match checked {
            // The session starts in the worktree (0.4.0, #121): none there is never a session.
            Ok(Passed::Both {
                worktree: Worktree::Absent,
                ..
            }) => {
                let path = worktree_path(d, area);
                match not_updated {
                    Some(why) if !made => (
                        format!("there is no worktree at {}, and {why}", path.display()),
                        true,
                    ),
                    _ => {
                        return Ok(Err(Before::Owner(
                            OwnerReason::Worktree,
                            format!(
                                "there is no worktree at {} after an update that said it made it",
                                path.display()
                            ),
                        )));
                    }
                }
            }
            Ok(Passed::Both { links, worktree }) => {
                return Ok(Ok(Ready {
                    folder_links: links,
                    worktree,
                    update_said,
                    not_updated: failed.map(|f| {
                        format!(
                            "factoryctl-driver: {}; the tamper check passed, so the session \
                             starts on the checkout as it is",
                            f.in_full()
                        )
                    }),
                }));
            }
            Ok(Passed::Behind { head }) => {
                let behind = format!(
                    "the checkout is behind {} (at {})",
                    d.cfg.base_branch,
                    head.get(..12).unwrap_or(&head)
                );
                match (&answer, not_updated) {
                    (Ok(Updated::NotMoved(_)), Some(why)) => {
                        return Ok(Err(Before::Owner(
                            OwnerReason::Tamper,
                            format!("{behind}, and {why}"),
                        )));
                    }
                    // Waited out as an outage is: the service may be slow, not gone. Said so,
                    // so the wait is not read as GitHub's (final review, M3).
                    (Err(_), Some(why)) => (
                        format!(
                            "{behind}, and {why}; waited out as an outage, though it was the \
                             update before the session gave no answer, not GitHub"
                        ),
                        true,
                    ),
                    (_, Some(why)) => (format!("{behind}, and {why}"), true),
                    (_, None) if behind_once => {
                        return Ok(Err(Before::Owner(
                            OwnerReason::Tamper,
                            format!("{behind} after two updates that said they worked"),
                        )));
                    }
                    (_, None) => {
                        behind_once = true;
                        continue;
                    }
                }
            }
            Err((folder, TamperFailure::Problems(problems))) => {
                let mut detail = format!("{}: {}", folder.display(), problems.join("; "));
                // About the checkout only.
                if let Some(why) = not_updated.filter(|_| folder == d.cfg.checkout) {
                    detail = format!("{detail}; {why}");
                }
                return Ok(Err(Before::Owner(OwnerReason::Tamper, detail)));
            }
            Err((folder, TamperFailure::Read(e))) => (not_read(&folder, &e), false),
            Err((folder, TamperFailure::Unreachable(e))) => (not_read(&folder, &e), true),
            Err((folder, TamperFailure::Undecided { why, waits })) => {
                (not_read(&folder, &why), waits)
            }
        };
        tries += 1;
        if tries >= GITHUB_TRIES {
            let why = format!("{why} ({tries} tries)");
            if !waits {
                return Ok(Err(Before::Owner(OwnerReason::GithubError, why)));
            }
            // A stop that came during the check: before the wait is charged and told.
            return Ok(Err(stop_before(d, None).unwrap_or(Before::Outage(why))));
        }
        if let Some(stop) = stop_before(d, Some(RETRY)) {
            return Ok(Err(stop));
        }
    }
}

/// No process of the build user; a probe that cannot tell fails closed.
fn no_processes(d: &Driver) -> Result<(), Before> {
    let user = &d.cfg.build_user;
    let why = match d.probe.build_user_processes(user) {
        Ok(pids) if pids.is_empty() => return Ok(()),
        Ok(pids) => {
            let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
            format!("processes of {user} are running: {}", pids.join(", "))
        }
        Err(e) => format!("cannot tell whether processes of {user} are running: {e}"),
    };
    Err(Before::Owner(OwnerReason::StrayProcess, why))
}

/// Why the update did not bring the checkout up to date: what it did not do, and the service's
/// own words for why, a hint ([`words`]).
struct NotUpdated {
    what: &'static str,
    words: String,
}

impl NotUpdated {
    /// For an event, a notice or a stop's detail.
    fn shown(&self) -> String {
        format!("{}; {}", self.what, words::said(&self.words))
    }

    /// For a session's log and the driver's own output.
    fn in_full(&self) -> String {
        format!("{}; {}", self.what, words::said_in_full(&self.words))
    }
}

/// `None` after an update that worked.
fn not_updated(answer: &Result<Updated, String>) -> Option<NotUpdated> {
    let (what, words) = match answer {
        Ok(Updated::Moved { .. } | Updated::Current) => return None,
        Ok(Updated::FetchFailed(why)) => ("the update's fetch failed", why),
        Ok(Updated::NotMoved(why)) => ("the update did not move it", why),
        Ok(Updated::WorktreeFailed(why)) => ("the update could not make the worktree", why),
        Err(why) => ("the update gave no answer", why),
    };
    Some(NotUpdated {
        what,
        words: words.clone(),
    })
}

/// `folder` is the checkout or worktree whose check it was.
fn not_read(folder: &Path, why: &str) -> String {
    format!(
        "the tamper check of {} could not read GitHub: {why}",
        folder.display()
    )
}

/// After `wait`, if one is given: what stops the run before a session ([`stop_asked`]).
fn stop_before(d: &Driver, wait: Option<Duration>) -> Option<Before> {
    if let Some(wait) = wait {
        d.clock.sleep(wait);
    }
    match stop_asked(d) {
        Ok(None) => None,
        Ok(Some(reason)) => Some(Before::Stop(reason)),
        Err(e) => Some(Before::Owner(OwnerReason::Config, e)),
    }
}

/// What the tamper checks before a session found, when no session changed anything.
enum Passed {
    /// The checkout is current, with the folder links accepted, and the worktree passed.
    Both {
        links: Vec<String>,
        worktree: Worktree,
    },
    /// The checkout is only behind, at `head`; the worktree was not looked at.
    Behind { head: String },
}

/// `<worktrees>/<area branch>`.
fn worktree_path(d: &Driver, area: &str) -> PathBuf {
    d.cfg.worktrees.join(area_branch(d.cfg, area))
}

/// Notes in the log of a session of `area` a worktree that is behind: once for the area and run,
/// and never an event. A worktree that is not there never gets a session (0.4.0, #121).
fn note_worktree(d: &Driver, area: &str, log: &Path, rows: &mut Rows, worktree: Worktree) {
    let path = worktree_path(d, area);
    let line = match worktree {
        Worktree::Current | Worktree::Absent => return,
        Worktree::Behind => format!(
            "the worktree {} is behind {branch}: its protected files are those of the commit \
             where the area's branch left {branch}, so a session there reads those, not the \
             newest",
            path.display(),
            branch = d.cfg.integration_branch
        ),
    };
    if !rows.worktree_noted.contains(&worktree) {
        note(log, &format!("factoryctl-driver: {line}"));
        rows.worktree_noted.push(worktree);
    }
}

/// A session may start: the tamper checks passed.
struct Ready {
    /// The folder links the check of the checkout accepted.
    folder_links: Vec<String>,
    /// What the area's worktree is.
    worktree: Worktree,
    /// The line saying what the last update did to the worktree, already in the log
    /// [`before_session`] was given.
    update_said: Option<String>,
    /// The line for the session's log when the update did not work.
    not_updated: Option<String>,
}

/// Why no session starts.
enum Before {
    /// The owner is needed.
    Owner(OwnerReason, String),
    /// An interrupt, or the stop file.
    Stop(RunEndReason),
    /// GitHub could not be reached: waited out within the cap.
    Outage(String),
}

/// Why a session could not be counted.
enum Take {
    UsedUp,
    State(StateError),
}

impl From<StateError> for Take {
    fn from(e: StateError) -> Self {
        Take::State(e)
    }
}

/// The wait after a failed session: `wait_minutes`.
fn wait(d: &Driver) {
    d.clock.sleep(Duration::from_secs(
        u64::from(d.cfg.sessions.wait_minutes) * 60,
    ));
}

/// Appends a line to a session log; a failure is printed.
fn note(log: &Path, line: &str) {
    let result = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(e) = result {
        eprintln!("factoryctl: {}: {e}", log.display());
    }
}

/// Writes one event, then notifies when it is one that notifies. A failed notification is
/// printed and the run goes on; a failed write ends the run, after the notification is still
/// sent (a run is never silent, even when its log cannot be written).
fn emit(d: &Driver, event: Event) -> Step {
    emit_as(d, event, None).map(|_| ())
}

/// [`emit`], notified when `notify` says (by [`notifies`] when `None`): whether the notification
/// went, or none was to go.
fn emit_as(d: &Driver, event: Event, notify: Option<bool>) -> Step<bool> {
    let time = d.clock.now();
    let message = notify.unwrap_or_else(|| notifies(&event)).then(|| {
        render_text(&Envelope {
            format: FORMAT,
            time: rfc3339(time),
            build: d.cfg.name.clone(),
            run: d.log.run().to_string(),
            event: event.clone(),
        })
    });
    let written = d.log.write_at(time, event);
    if let Err(e) = &written {
        eprintln!(
            "factoryctl: cannot write {}: {e}",
            d.paths.driver_log().display()
        );
    }
    let mut sent = true;
    if let Some(message) = message
        && let Err(e) = d
            .notifier
            .notify(&format!("factoryctl {}", d.cfg.name), &message)
    {
        eprintln!("factoryctl: the notification failed: {e}");
        sent = false;
    }
    written.map_err(|_| Halt::LogFailed)?;
    Ok(sent)
}

/// Sends `event`'s notification again, now (it is not written again): whether it went.
fn notify_only(d: &Driver, event: &Event) -> bool {
    let message = render_text(&Envelope {
        format: FORMAT,
        time: rfc3339(d.clock.now()),
        build: d.cfg.name.clone(),
        run: d.log.run().to_string(),
        event: event.clone(),
    });
    match d
        .notifier
        .notify(&format!("factoryctl {}", d.cfg.name), &message)
    {
        Ok(()) => true,
        Err(e) => {
            eprintln!("factoryctl: the notification failed again: {e}");
            false
        }
    }
}

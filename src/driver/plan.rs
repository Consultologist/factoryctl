//! The plan the owner approved for an area (`plans_by = "owner"`; 0.3.0, #62, #63;
//! docs/superpowers/specs/2026-12-17-0.3.0-design.md, section 3).
//!
//! Before every session: the area has an entry in `[areas.plans]`, the file in the checkout is the
//! very text its SHA-256 names, and a plan that replaced another is handled as `stop_on_plan_change`
//! says. The bytes hashed are the bytes sent: the file is read once. At `run`'s start, each entry
//! that names a commit is checked against GitHub. A plan's text is never in a message.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry as Slot;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use nix::fcntl::{OFlag, openat};
use nix::sys::stat::Mode;

use super::{Driver, Step, emit};
use crate::config::{ApprovedPlan, BuildConfig, Plans};
use crate::events::{Event, OwnerReason};
use crate::fingerprint::sha256_hex;
use crate::github::Gh;
use crate::session::{MAX_BODY, SentPlan};
use crate::setup::shell::add_line;
use crate::state::after::GivenPlan;
use crate::state::plans::{AreaPlans, PlansRecord, Replaced};
use crate::state::{Counts, StateError, StatePaths};
use crate::tamper::{NotRead, commit_tree, file_in};

/// An area's approved plan, checked: what its next session is handed.
pub(super) struct Approved {
    pub(super) sent: SentPlan,
    /// The plan it replaces with this session, when the area's earlier ones had another, or may have
    /// had.
    pub(super) replaced: Option<Replaced>,
}

impl Approved {
    /// What the step after the session is told of it.
    pub(super) fn given(&self) -> GivenPlan {
        GivenPlan {
            sha256: self.sent.sha256.clone(),
            changed: self.sent.changed,
        }
    }
}

/// Why no session starts: the stop's reason and its detail.
pub(crate) type Stop = (OwnerReason, String);

/// The stop's detail for an area without an entry in `[areas.plans]` (`plan_missing`). `doctor`
/// says the same.
pub(crate) fn no_entry(area: &str) -> String {
    format!("[areas.plans] has no plan for area {area}, so none of its sessions starts")
}

/// The plan `area`'s next session is handed, `None` with `plans_by = "session"`. Made right after
/// the tamper check, which compared the checkout with the base branch. In order: the entry, the
/// file, its hash, a plan replaced. Nothing is written.
pub(super) fn approved(d: &Driver, area: &str) -> Result<Option<Approved>, Stop> {
    let Plans::ByOwner {
        stop_on_change,
        approved,
    } = &d.cfg.areas.plans
    else {
        return Ok(None);
    };
    let Some(plan) = approved.get(area) else {
        return Err((OwnerReason::PlanMissing, no_entry(area)));
    };
    let text = read_approved(d.cfg, area, plan)?;
    let state = |e: StateError| {
        (
            OwnerReason::Config,
            format!(
                "which plan the area's sessions were given cannot be read: {e}; no session starts \
                 until it can"
            ),
        )
    };
    let record = PlansRecord::load(d.paths).map_err(state)?.area(area);
    let sessions = Counts::load(d.paths).map_err(state)?.used(area);
    let replaced = record.replaced_by(&plan.sha256, sessions);
    if let Some(r) = &replaced
        && *stop_on_change
        && !r.accepted
    {
        let earlier = match &r.from {
            Some(from) => format!("its sessions were given SHA-256 {from}"),
            None => "which plan its earlier sessions had is not known".to_string(),
        };
        return Err((
            OwnerReason::PlanChanged,
            format!(
                "area {area}'s plan {} is now SHA-256 {}, and {earlier}; to accept it: \
                 `factoryctl accept plan {} {area}`",
                plan.path, plan.sha256, d.cfg.name
            ),
        ));
    }
    Ok(Some(Approved {
        sent: SentPlan {
            path: plan.path.clone(),
            sha256: plan.sha256.clone(),
            text,
            changed: record.replaced || replaced.is_some(),
        },
        replaced,
    }))
}

/// The text of `area`'s plan in the checkout, when it is the one approved.
fn read_approved(cfg: &BuildConfig, area: &str, plan: &ApprovedPlan) -> Result<String, Stop> {
    let shown = cfg.checkout.join(&plan.path);
    let what = format!("area {area}'s plan {}", shown.display());
    let bytes = match read_plain(&cfg.checkout, &plan.path) {
        Ok(Plain::Bytes(bytes)) => bytes,
        Ok(Plain::Not(why)) => return Err(not_a_plan(cfg, plan, &what, &why)),
        Ok(Plain::TooLong(size)) => return Err(too_long(&what, size)),
        Err(e) => return Err((OwnerReason::Config, format!("{what} cannot be read: {e}"))),
    };
    approved_text(cfg, area, plan, &what, bytes)
}

/// The stop for a plan whose path holds no file a plan may be, and `why` (`plan_mismatch`). `what`
/// names the plan, as the caller read it.
pub(crate) fn not_a_plan(cfg: &BuildConfig, plan: &ApprovedPlan, what: &str, why: &str) -> Stop {
    (
        OwnerReason::PlanMismatch,
        format!(
            "{what} {why}; the config approves SHA-256 {}. Put the plan there on {} first, as a \
             plain file with no link on the way to it",
            plan.sha256, cfg.base_branch
        ),
    )
}

/// The stop for a plan of `size` bytes, over [`MAX_BODY`] (`request_too_long`).
pub(crate) fn too_long(what: &str, size: u64) -> Stop {
    (
        OwnerReason::RequestTooLong,
        format!(
            "{what} is {size} bytes, over the {MAX_BODY} a session request takes; nothing is cut, \
             so no session starts"
        ),
    )
}

/// `bytes`, read for `area`'s `plan` (`what` names where), as text, when they are the plan the config
/// approves: the SHA-256 it names, and UTF-8. `doctor` checks the base branch's file with it.
pub(crate) fn approved_text(
    cfg: &BuildConfig,
    area: &str,
    plan: &ApprovedPlan,
    what: &str,
    bytes: Vec<u8>,
) -> Result<String, Stop> {
    let base = &cfg.base_branch;
    let mismatch = |why: String| (OwnerReason::PlanMismatch, format!("{what} {why}"));
    let found = sha256_hex(&bytes);
    let text = String::from_utf8(bytes);
    if found != plan.sha256 {
        // `add plan` would refuse it.
        if text.is_err() {
            return Err(mismatch(format!(
                "has SHA-256 {found}, and the config approves {}; it is not UTF-8 either. Save it as \
                 UTF-8 text on {base} first, then approve that",
                plan.sha256
            )));
        }
        return Err(mismatch(format!(
            "has SHA-256 {found}, and the config approves {}. To approve it as it is on {base}: \
             `{}`",
            plan.sha256,
            add_line("add plan", &cfg.name, &[area, &plan.path])
        )));
    }
    text.map_err(|_| {
        mismatch(format!(
            "(SHA-256 {found}, as the config approves) is not UTF-8. Save it as UTF-8 text on \
             {base} first, then approve that"
        ))
    })
}

/// What stands at a plan's path in the checkout.
enum Plain {
    Bytes(Vec<u8>),
    /// No file a plan may be, and why.
    Not(String),
    /// A file of this many bytes, over [`MAX_BODY`].
    TooLong(u64),
}

/// Reads `path` under `root`, one part at a time and following no link: only a regular file of at
/// most [`MAX_BODY`] bytes is taken.
fn read_plain(root: &Path, path: &str) -> io::Result<Plain> {
    let mut dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_DIRECTORY | OFlag::O_CLOEXEC).bits())
        .open(root)?;
    let (folders, name) = match path.rsplit_once('/') {
        Some((folders, name)) => (Some(folders), name),
        None => (None, path),
    };
    // `O_PATH` opens the thing itself, a link too, so what it is can be told from the descriptor.
    let look = OFlag::O_PATH | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let open = |dir: &File, name: &str, flags: OFlag| -> io::Result<Option<File>> {
        match openat(dir, name, flags, Mode::empty()) {
            Ok(fd) => Ok(Some(File::from(fd))),
            Err(nix::errno::Errno::ENOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    };
    let not = |why: &str| Ok(Plain::Not(why.to_string()));
    let mut so_far = String::new();
    for part in folders.iter().flat_map(|f| f.split('/')) {
        so_far.push_str(part);
        let Some(next) = open(&dir, part, look)? else {
            return not("is not there");
        };
        let kind = next.metadata()?.file_type();
        if kind.is_symlink() {
            return Ok(Plain::Not(format!("is behind a symbolic link ({so_far})")));
        }
        if !kind.is_dir() {
            return not("is not there");
        }
        dir = next;
        so_far.push('/');
    }
    let Some(it) = open(&dir, name, look)? else {
        return not("is not there");
    };
    let kind = it.metadata()?.file_type();
    if kind.is_symlink() {
        return not("is a symbolic link");
    }
    if !kind.is_file() {
        return not("is not a plain file");
    }
    let read = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let Some(file) = open(&dir, name, read)? else {
        return not("is not there");
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return not("is not a plain file");
    }
    let mut bytes = Vec::new();
    file.take(MAX_BODY as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BODY {
        return Ok(Plain::TooLong(meta.len().max(bytes.len() as u64)));
    }
    Ok(Plain::Bytes(bytes))
}

/// Records that session number `session` of `area` is given `plan`, before that session is counted: the
/// area's record as it was, for [`put_back`], or why it could not be recorded.
///
/// A replacement's `plan_changed` is written first. Once recorded, nothing tells a later run that the
/// event is still owed, so a driver that dies in between writes it again: at least once for each
/// replacement.
pub(super) fn give(
    d: &Driver,
    area: &str,
    plan: &Approved,
    session: u32,
) -> Step<Result<AreaPlans, String>> {
    if let Some(replaced) = &plan.replaced {
        emit(
            d,
            Event::PlanChanged {
                area: area.to_string(),
                from: replaced.from.clone(),
                to: plan.sent.sha256.clone(),
            },
        )?;
    }
    let record = || -> Result<AreaPlans, StateError> {
        let mut record = PlansRecord::load(d.paths)?;
        let was = record.area(area);
        let now = was.after_giving(&plan.sent.sha256, plan.replaced.is_some(), session);
        if now != was {
            record.areas.insert(area.to_string(), now);
            record.save(d.paths)?;
        }
        Ok(was)
    };
    Ok(record().map_err(|e| format!("the plan given to the session cannot be recorded: {e}")))
}

/// Records that a session which finished read the plan `sha256` of `area`.
pub(super) fn mark_read(paths: &StatePaths, area: &str, sha256: &str) -> Result<(), StateError> {
    let mut record = PlansRecord::load(paths)?;
    let now = record.area(area).after_reading(sha256);
    record.areas.insert(area.to_string(), now);
    record.save(paths)
}

/// `area` has `sessions` sessions counted once its last one is given back: the plan given to that one
/// counts as given to the session before it, so a later session that takes its number without an
/// approved plan is still seen. Called before the lower count is saved: after a crash in between, the
/// plan looks replaced, never read. Nothing with `plans_by = "session"`. The area's record as it was
/// when it was lowered and saved, for [`put_back`] if the lower count cannot be saved (#105).
pub(super) fn give_back(
    d: &Driver,
    area: &str,
    sessions: u32,
) -> Result<Option<AreaPlans>, StateError> {
    if d.cfg.areas.plans == Plans::BySession {
        return Ok(None);
    }
    let mut record = PlansRecord::load(d.paths)?;
    let was = match record.areas.get_mut(area) {
        Some(plans) if plans.session > sessions => {
            let was = plans.clone();
            plans.session = sessions;
            was
        }
        _ => return Ok(None),
    };
    record.save(d.paths)?;
    Ok(Some(was))
}

/// Puts back `area`'s record as [`give`] found it, for a session that is not counted after all: the
/// next one is then still told that the plan was replaced. Also as [`give_back`] found it, when the
/// count given back cannot be saved. A failure is only printed, since the run stops already.
pub(super) fn put_back(paths: &StatePaths, area: &str, was: AreaPlans) {
    let put = || -> Result<(), StateError> {
        let mut record = PlansRecord::load(paths)?;
        if was == AreaPlans::default() {
            record.areas.remove(area);
        } else {
            record.areas.insert(area.to_string(), was);
        }
        record.save(paths)
    };
    if let Err(e) = put() {
        eprintln!("factoryctl: {e}");
    }
}

/// Each entry of `[areas.plans]` that names a commit, when the file there is not the one its SHA-256
/// names or cannot be read: the problem, and whether it is an outage, which may clear by itself. An
/// outage ends the checks. Nothing with `plans_by = "session"`.
pub fn check_plan_commits(gh: &dyn Gh, cfg: &BuildConfig) -> Vec<(String, bool)> {
    let Plans::ByOwner { approved, .. } = &cfg.areas.plans else {
        return Vec::new();
    };
    let mut trees = BTreeMap::new();
    let mut problems = Vec::new();
    for (area, plan) in approved {
        let Some(commit) = &plan.commit else { continue };
        let of = format!("The approved plan of area {area}");
        // A commit that cannot be read is said once, for the first area that names it.
        let files = match trees.entry(commit.as_str()) {
            Slot::Occupied(read) => read.into_mut(),
            Slot::Vacant(slot) => match commit_tree(gh, &cfg.repository, commit) {
                Ok(files) => slot.insert(Some(files)),
                Err((why, waits)) => {
                    problems.push((format!("{of} could not be checked: {why}."), waits));
                    if waits {
                        return problems;
                    }
                    slot.insert(None)
                }
            },
        };
        let Some(files) = files else { continue };
        match file_in(gh, &cfg.repository, files, &plan.path, commit) {
            Ok(bytes) => {
                let found = sha256_hex(&bytes);
                if found != plan.sha256 {
                    let approve = add_line("add plan", &cfg.name, &[area, &plan.path]);
                    problems.push((
                        format!(
                            "{of}, {} at commit {commit}, has SHA-256 {found}, and the config \
                             approves {}. Approve the one on {}: `{approve}`.",
                            plan.path, plan.sha256, cfg.base_branch
                        ),
                        false,
                    ));
                }
            }
            Err(NotRead::Absent) => problems.push((
                format!(
                    "{of} could not be checked: {} is not found at commit {commit}. Correct the \
                     entry's path or commit in the config.",
                    plan.path
                ),
                false,
            )),
            Err(NotRead::Why(why, waits)) => {
                problems.push((format!("{of} could not be checked: {why}."), waits));
                if waits {
                    return problems;
                }
            }
        }
    }
    problems
}

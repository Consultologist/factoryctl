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
use serde_json::Value;

use super::Driver;
use crate::commands::add::AddCommand;
use crate::config::{ApprovedPlan, BuildConfig, Plans};
use crate::doctor::github::base64_decode;
use crate::events::OwnerReason;
use crate::fingerprint::sha256_hex;
use crate::github::{Gh, Method, enc};
use crate::session::{MAX_BODY, SentPlan};
use crate::state::after::GivenPlan;
use crate::state::plans::{AreaPlans, PlansRecord, Replaced};
use crate::state::{Counts, StateError, StatePaths};
use crate::tamper::{Entry, SUBMODULE, SYMLINK, commit_tree, git_blob_sha};

/// An area's approved plan, checked: what its next session is handed.
pub(super) struct Approved {
    pub(super) sent: SentPlan,
    /// The plan it replaces, when the area's earlier sessions had another, or may have had.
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
type Stop = (OwnerReason, String);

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
        return Err((
            OwnerReason::PlanMissing,
            format!("[areas.plans] has no plan for area {area}, so none of its sessions starts"),
        ));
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
            None => "which plan its earlier sessions were given is not recorded".to_string(),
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
            changed: replaced.is_some(),
        },
        replaced,
    }))
}

/// The text of `area`'s plan in the checkout, when it is the one approved.
fn read_approved(cfg: &BuildConfig, area: &str, plan: &ApprovedPlan) -> Result<String, Stop> {
    let shown = cfg.checkout.join(&plan.path);
    let what = format!("area {area}'s plan {}", shown.display());
    let approve = AddCommand::Plan {
        build: cfg.name.clone(),
        area: area.to_string(),
        path: plan.path.clone(),
    }
    .line();
    let mismatch = |why: String| {
        (
            OwnerReason::PlanMismatch,
            format!(
                "{what} {why}. To approve it as it is on {}: `{approve}`",
                cfg.base_branch
            ),
        )
    };
    let bytes = match read_plain(&cfg.checkout, &plan.path) {
        Ok(Plain::Bytes(bytes)) => bytes,
        Ok(Plain::Not(why)) => {
            return Err(mismatch(format!(
                "{why}; the config approves SHA-256 {}",
                plan.sha256
            )));
        }
        Ok(Plain::TooLong(size)) => {
            return Err((
                OwnerReason::RequestTooLong,
                format!(
                    "{what} is {size} bytes, over the {MAX_BODY} a session request takes; nothing \
                     is cut, so no session starts"
                ),
            ));
        }
        Err(e) => return Err((OwnerReason::Config, format!("{what} cannot be read: {e}"))),
    };
    let found = sha256_hex(&bytes);
    if found != plan.sha256 {
        return Err(mismatch(format!(
            "has SHA-256 {found}, and the config approves {}",
            plan.sha256
        )));
    }
    String::from_utf8(bytes).map_err(|_| {
        mismatch(format!(
            "(SHA-256 {found}, as the config approves) is not UTF-8; save it as UTF-8 text on the \
             base branch first"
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

/// Records `sha256` as the plan last given to `area`, before its session is counted: the area's
/// record as it was, for [`put_back`].
pub(super) fn give(paths: &StatePaths, area: &str, sha256: &str) -> Result<AreaPlans, StateError> {
    let mut record = PlansRecord::load(paths)?;
    let was = record.area(area);
    if was.given.as_deref() != Some(sha256) {
        let now = AreaPlans {
            given: Some(sha256.to_string()),
            ..was.clone()
        };
        record.areas.insert(area.to_string(), now);
        record.save(paths)?;
    }
    Ok(was)
}

/// Puts back `area`'s record as [`give`] found it, for a session that is not counted after all: the
/// next one is then still told that the plan was replaced. A failure is only printed, since the run
/// stops already.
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

/// Why a file could not be taken from a tree on GitHub.
pub(crate) enum NotRead {
    /// The tree has no such path.
    Absent,
    /// Why, and whether it is an outage, waited out.
    Why(String, bool),
}

/// The bytes of the plain file `path` in `files`, the whole tree of `on` (a branch or a commit, as
/// messages name it). The tree tells a file from a link, which GitHub's contents endpoint does not.
pub(crate) fn file_in(
    gh: &dyn Gh,
    repo: &str,
    files: &BTreeMap<String, Entry>,
    path: &str,
    on: &str,
) -> Result<Vec<u8>, NotRead> {
    let why = |text: String| NotRead::Why(text, false);
    let Some(entry) = files.get(path) else {
        let under = format!("{path}/");
        return Err(if files.keys().any(|f| f.starts_with(&under)) {
            why(format!("{path} is a folder on {on}; name the plan's file"))
        } else {
            NotRead::Absent
        });
    };
    match entry.mode.as_str() {
        "100644" | "100755" => {}
        SYMLINK => {
            return Err(why(format!(
                "{path} is a symbolic link on {on}; name the file it leads to"
            )));
        }
        SUBMODULE => {
            return Err(why(format!(
                "{path} is a submodule on {on}; a plan is a file of the build's repository"
            )));
        }
        other => {
            return Err(why(format!(
                "{path} has the unknown mode {other} on {on}; a plan is a plain file"
            )));
        }
    }
    let blob = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/git/blobs/{}", enc(&entry.sha)),
            &[],
        )
        .map_err(|e| NotRead::Why(format!("cannot read {path} on {on}: {e}"), e.kind.waits()))?;
    let bytes = (blob.get("encoding").and_then(Value::as_str) == Some("base64"))
        .then(|| blob.get("content").and_then(Value::as_str))
        .flatten()
        .and_then(base64_decode)
        .ok_or_else(|| {
            why(format!(
                "GitHub gave no readable content for {path} on {on} (a file may be too large for \
                 it); make the plan shorter, or try again"
            ))
        })?;
    if git_blob_sha(&bytes) != entry.sha {
        return Err(why(format!(
            "what GitHub gave for {path} is not the file {on} names (its git hash differs); try \
             again"
        )));
    }
    Ok(bytes)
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
                    let approve = AddCommand::Plan {
                        build: cfg.name.clone(),
                        area: area.clone(),
                        path: plan.path.clone(),
                    }
                    .line();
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

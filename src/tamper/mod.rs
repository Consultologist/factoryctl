//! The tamper check (docs/06-safety.md, layer 6): the protected files of the build's checkout, and
//! of an area's worktree, against GitHub.

#![deny(clippy::indexing_slicing)]

mod disk;
mod head;
mod tree;
mod worktree;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::config::FolderLinks;
use crate::github::history::{LINE_COMMITS, Line, Place, on_first_parent_line, place_on};
use crate::github::{Gh, GhError};
use crate::protected::{Pattern, Protected};

use disk::Root;
pub use disk::{Disk, LinkTarget, by_its_text, disk_entries, git_blob_sha};
pub use head::head_hint;
pub use tree::{Entry, Tree, branch_tree};
pub(crate) use tree::{
    NotRead, TRUNCATED, branch_head, branch_tree_read, file_in, head_commit, head_tree, is_commit,
};
pub use tree::{commit_tree, tree_of};
pub use worktree::{Worktree, check_worktree};

/// What a checkout that no session changed is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// The base branch's newest commit, with the folder links accepted.
    Current { links: Vec<String> },
    /// An older commit the base branch itself pointed at, `head`, and nothing else: only behind.
    /// `links` are the folder links accepted.
    Behind { head: String, links: Vec<String> },
}

/// Why the tamper check did not pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TamperFailure {
    /// GitHub's tree of the branch's newest commit (the base branch's for the checkout, the
    /// integration branch's for a worktree) could not be read (an error, or an answer that
    /// is truncated or malformed): nothing was compared. Tried again, then `github_error`.
    Read(String),
    /// The same read, when GitHub could not be reached, or was busy (0.2.0, Task 15): nothing was
    /// compared. Tried again, then waited out within the area's cap.
    Unreachable(String),
    /// The checkout or worktree differs from the branch's newest commit, and GitHub failed before it
    /// could be told whether it is only behind, or whether a link in the worktree is the base
    /// branch's own. `why` says so, and names what differs or the link. Tried again, then waited out
    /// when `waits` (as `Unreachable`), else `github_error` (as `Read`).
    Undecided { why: String, waits: bool },
    /// The checkout or worktree differs from GitHub, or cannot be read: `tamper`.
    Problems(Vec<String>),
}

pub(crate) const SUBMODULE: &str = "160000";
pub(crate) const SYMLINK: &str = "120000";

/// GitHub's entries against the disk's, over the protected paths and every symlink on disk.
/// Each such path that is on one side only, or whose mode or blob id differs, is one message,
/// in path order. A symlink on disk must be on GitHub as the same link, with two exceptions for
/// a link GitHub does not have, at an unprotected path:
/// - one that leads to a regular file inside the checkout that is not protected and not in a
///   `.git` (`node_modules/.bin`), or under `/usr` or `/opt`, passes;
/// - with `folder_links` [`FolderLinks::InsideCheckout`], one that leads to a folder inside the
///   checkout (a venv's `lib64 -> lib`) passes, unless its target is refused (see
///   [`LinkTarget::FolderRefused`]), a root-anchored protected pattern (one without a leading
///   `**/`) is its path or lies under it, or a `**/` pattern's leading folders are its last
///   ones: such a protected path would lead through the link.
///
/// Any other link GitHub does not have is refused, naming why. On success, the folder links
/// accepted, by repository path, in path order, for the run log.
/// A symlink on GitHub outside the protected paths may be missing from the checkout. A
/// submodule (`160000` on both sides) is compared by presence only: its commit is not read
/// from the checkout.
pub fn compare(
    github: &BTreeMap<String, Entry>,
    disk: &Disk,
    protected: &Protected,
    branch: &str,
    folder_links: FolderLinks,
) -> Result<Vec<String>, Vec<String>> {
    let paths: BTreeSet<&String> = github.keys().chain(disk.entries.keys()).collect();
    let mut errors = Vec::new();
    let mut accepted = Vec::new();
    for path in paths {
        let is_protected = protected.matches(path).is_some();
        let disk_link = disk.entries.get(path).is_some_and(|d| d.mode == SYMLINK);
        if !is_protected && !disk_link {
            continue;
        }
        match (github.get(path), disk.entries.get(path)) {
            (None, Some(_)) if disk_link && !is_protected => {
                let why = match (disk.links.get(path), folder_links) {
                    (Some(LinkTarget::RegularFile | LinkTarget::Harmless), _) => continue,
                    (
                        Some(LinkTarget::Folder | LinkTarget::FolderRefused(_)),
                        FolderLinks::Refuse,
                    ) => "it leads to a directory".to_string(),
                    (Some(LinkTarget::Folder), FolderLinks::InsideCheckout) => {
                        let Some(why) = above_protected(protected, path) else {
                            accepted.push(path.clone());
                            continue;
                        };
                        why
                    }
                    (
                        Some(
                            LinkTarget::FolderRefused(why)
                            | LinkTarget::Compared(why)
                            | LinkTarget::Refused(why),
                        ),
                        _,
                    ) => why.clone(),
                    (None, _) => "its target was not followed".to_string(),
                };
                errors.push(format!(
                    "{path} is a symbolic link not in {branch} on GitHub, and {why}"
                ));
            }
            (g, d) => errors.extend(differs(path, g, d, branch, Root::Checkout)),
        }
    }
    if errors.is_empty() {
        Ok(accepted)
    } else {
        Err(errors)
    }
}

/// How `path` on disk (`d`, in `root`) differs from GitHub's (`g`), as one message; `None` when it
/// is the same. A submodule on both sides is.
fn differs(
    path: &str,
    g: Option<&Entry>,
    d: Option<&Entry>,
    branch: &str,
    root: Root,
) -> Option<String> {
    match (g, d) {
        (Some(_), None) => Some(format!("{path} is missing from the {}", root.name())),
        (None, Some(d)) if d.mode == SYMLINK => Some(format!(
            "{path} is a symbolic link not in {branch} on GitHub"
        )),
        (None, Some(_)) => Some(format!("{path} is not in {branch} on GitHub")),
        (Some(g), Some(d)) => {
            let same = g.mode == d.mode && (g.mode == SUBMODULE || g.sha == d.sha);
            (!same).then(|| format!("{path} differs from {branch} on GitHub"))
        }
        (None, None) => None,
    }
}

/// The submodules of a tree, by path.
fn submodules_of(github: &BTreeMap<String, Entry>) -> BTreeSet<String> {
    github
        .iter()
        .filter(|(_, e)| e.mode == SUBMODULE)
        .map(|(p, _)| p.clone())
        .collect()
}

/// Why a link to a folder at `link` is refused wherever it leads: a protected path would lead
/// through it ([`anchored_under`], [`any_depth_under`]).
pub(crate) fn above_protected(protected: &Protected, link: &str) -> Option<String> {
    if let Some(p) = anchored_under(protected, link) {
        return Some(format!("the protected pattern {} lies under it", p.text));
    }
    any_depth_under(protected, link)
        .map(|p| format!("a protected pattern lies under it: {}", p.text))
}

/// The first root-anchored protected pattern (no leading `**/`) whose body is `link` or lies
/// under `link/`.
fn anchored_under<'a>(protected: &'a Protected, link: &str) -> Option<&'a Pattern> {
    protected.patterns.iter().find(|p| {
        // `rest.is_empty()` is defensive: a body equal to `link` makes the link's own path
        // protected, which `compare` refuses before asking.
        !p.anywhere
            && p.body
                .strip_prefix(link)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// The first `**/` pattern of several segments `s1/../sn` whose leading segments `s1/../sk`
/// (`k < n`) are the whole last segments of `path` (a folder link's path, or its target's): its
/// protected path would lie, by name, under that folder. A one-segment `**/` pattern needs no
/// check here: it would match `path` itself, which is refused first.
fn any_depth_under<'a>(protected: &'a Protected, path: &str) -> Option<&'a Pattern> {
    let path: Vec<&str> = path.split('/').collect();
    protected.patterns.iter().find(|p| {
        let body: Vec<&str> = p.body.split('/').collect();
        p.anywhere && (1..body.len()).any(|k| body.get(..k).is_none_or(|head| path.ends_with(head)))
    })
}

/// The checkout at `root` holds exactly `branch`'s protected files on GitHub, byte for byte
/// and mode for mode: `branch_tree`, then `disk_entries` (with GitHub's submodule paths),
/// then `compare`. An error reading GitHub's side is [`TamperFailure::Read`]; one reading the
/// checkout is the one problem.
///
/// A checkout that differs from the branch's newest commit may be only behind it (#72, #93):
/// [`Checked::Behind`], when the commit its `.git` names ([`head_hint`], never trusted) is on the
/// branch's first-parent line on GitHub ([`on_first_parent_line`]), is not the newest, and **the
/// whole comparison passes against that commit's tree on GitHub**. Anything else is the newest
/// commit's differences; GitHub failing on the way is [`TamperFailure::Undecided`].
///
/// Being in the branch's history is not enough: a session can change a protected file in one
/// commit of its area branch and put it back in the next. The gate sees the pull request's net
/// files only, and once merged that commit is in the history for good. The first-parent line holds
/// only the commits the branch itself pointed at.
///
/// So a session that moved `HEAD` back to such a commit and checked it out cleanly is `Behind`
/// too, with the protected files the base branch had then; bringing the checkout up to date
/// replaces them. What is left: integration commits brought into the base branch by a rebase are
/// each on the line, a session's among them. No session starts on a checkout that is behind, so
/// the next update undoes such a change, without it being reported.
///
/// Every symbolic link in the checkout must be GitHub's, except one at an unprotected path that
/// leads to an unprotected regular file in the checkout, or one under `/usr` or `/opt`, and,
/// when `folder_links` allows it, one to a folder inside the checkout (see [`compare`]). A link
/// to any other directory would show a session files the walk never sees, so it, a dangling
/// link, a link to a fifo, socket or device, into a `.git`, to a protected file or to any other
/// file outside the checkout fail the check. An accepted folder link is not walked through: its
/// target, inside the checkout, is walked where it lies. On success, the folder links accepted
/// are named, by repository path, in path order.
///
/// A submodule's contents are walked like any directory: a submodule holding protected files
/// (its own `CLAUDE.md` or `.github/`, say, where those patterns match) is refused, on
/// purpose, since GitHub's tree does not list them and a session would read them.
///
/// Not handled: `.gitattributes` filters (end-of-line conversion, LFS, `ident`, smudge
/// filters) are not applied. A protected file that git rewrites on checkout hashes
/// differently from GitHub's blob and shows as differing: a false refusal, failing closed.
pub fn tamper_check(
    gh: &dyn Gh,
    repo: &str,
    branch: &str,
    root: &Path,
    protected: &Protected,
    folder_links: FolderLinks,
) -> Result<Checked, TamperFailure> {
    let (answer, github) = tree::branch_tree_read(gh, repo, branch).map_err(not_read)?;
    let against = |github: &BTreeMap<String, Entry>| {
        let disk = disk_entries(root, protected, &submodules_of(github)).map_err(|e| vec![e])?;
        compare(github, &disk, protected, branch, folder_links)
    };
    let problems = match against(&github) {
        Ok(links) => return Ok(Checked::Current { links }),
        Err(problems) => problems,
    };
    let Some(head) = head_hint(root) else {
        return Err(TamperFailure::Problems(problems));
    };
    let undecided = |(e, waits): (String, bool)| TamperFailure::Undecided {
        why: format!(
            "the checkout differs from {branch}'s newest commit on GitHub, and whether it is only \
             behind could not be read: {e}. What differs: {}",
            problems.join("; ")
        ),
        waits,
    };
    let placed = |e: GhError| {
        undecided((
            format!("cannot tell where commit {head} stands on {branch}: {e}"),
            e.kind.waits(),
        ))
    };
    let newest = head_commit(branch, &answer).map_err(|e| undecided((e, false)))?;
    if head == newest {
        return Err(TamperFailure::Problems(problems));
    }
    // The branch's newest commit by its id, not the branch by its name: the commit whose tree was
    // compared, and no tag of the same name can stand in for it.
    if place_on(gh, repo, &head, &newest).map_err(placed)? != Place::Behind {
        return Err(TamperFailure::Problems(problems));
    }
    match on_first_parent_line(gh, repo, &head, &newest).map_err(placed)? {
        Line::On => {}
        Line::Off => return Err(TamperFailure::Problems(problems)),
        Line::TooFar => {
            let mut problems = problems;
            problems.push(format!(
                "the checkout is too far behind {branch} to tell whether it is only behind: its \
                 commit {head} was not reached in the {LINE_COMMITS} commits read"
            ));
            return Err(TamperFailure::Problems(problems));
        }
    }
    let older = commit_tree(gh, repo, &head).map_err(undecided)?;
    match against(&older) {
        Ok(links) => Ok(Checked::Behind { head, links }),
        Err(_) => Err(TamperFailure::Problems(problems)),
    }
}

/// A failed read of GitHub, with whether it is waited out.
fn not_read((why, waits): (String, bool)) -> TamperFailure {
    if waits {
        TamperFailure::Unreachable(why)
    } else {
        TamperFailure::Read(why)
    }
}

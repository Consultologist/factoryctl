//! The tamper check (docs/06-safety.md, layer 6): a checkout's protected files against GitHub.

#![deny(clippy::indexing_slicing)]

mod disk;
mod head;
mod tree;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::config::FolderLinks;
use crate::github::Gh;
use crate::github::history::{Place, place_on};
use crate::protected::{Pattern, Protected};

pub use disk::{Disk, LinkTarget, disk_entries, git_blob_sha};
pub use head::head_hint;
pub use tree::{Entry, branch_tree};
pub(crate) use tree::{branch_head, head_commit, head_tree, is_commit};
pub use tree::{commit_tree, tree_of};

/// What a checkout that no session changed is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// The base branch's newest commit, with the folder links accepted.
    Current { links: Vec<String> },
    /// An older commit of the base branch, `head`, and nothing else: only behind. `links` are
    /// the folder links accepted.
    Behind { head: String, links: Vec<String> },
}

/// Why the tamper check did not pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TamperFailure {
    /// GitHub's tree of the branch could not be read (an error, or an answer that is
    /// truncated or malformed): nothing was compared. Tried again, then `github_error`.
    Read(String),
    /// GitHub could not be reached, or was busy (0.2.0, Task 15): nothing was compared. Tried
    /// again, then waited out within the area's cap.
    Unreachable(String),
    /// The checkout differs from GitHub, or cannot be read: `tamper`.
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
            (Some(_), None) => errors.push(format!("{path} is missing from the checkout")),
            (None, Some(_)) if disk_link && is_protected => errors.push(format!(
                "{path} is a symbolic link not in {branch} on GitHub"
            )),
            (None, Some(_)) if disk_link => {
                let why = match (disk.links.get(path), folder_links) {
                    (Some(LinkTarget::RegularFile), _) => continue,
                    (
                        Some(LinkTarget::Folder | LinkTarget::FolderRefused(_)),
                        FolderLinks::Refuse,
                    ) => "it leads to a directory".to_string(),
                    (Some(LinkTarget::Folder), FolderLinks::InsideCheckout) => {
                        if let Some(p) = anchored_under(protected, path) {
                            format!("the protected pattern {} lies under it", p.text)
                        } else if let Some(p) = any_depth_under(protected, path) {
                            format!("a protected pattern lies under it: {}", p.text)
                        } else {
                            accepted.push(path.clone());
                            continue;
                        }
                    }
                    (Some(LinkTarget::FolderRefused(why) | LinkTarget::Refused(why)), _) => {
                        why.clone()
                    }
                    (None, _) => "its target was not followed".to_string(),
                };
                errors.push(format!(
                    "{path} is a symbolic link not in {branch} on GitHub, and {why}"
                ));
            }
            (None, Some(_)) => errors.push(format!("{path} is not in {branch} on GitHub")),
            (Some(g), Some(d)) => {
                let same = g.mode == d.mode && (g.mode == SUBMODULE || g.sha == d.sha);
                if !same {
                    errors.push(format!("{path} differs from {branch} on GitHub"));
                }
            }
            (None, None) => {}
        }
    }
    if errors.is_empty() {
        Ok(accepted)
    } else {
        Err(errors)
    }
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
/// [`Checked::Behind`], when the commit its `.git` names ([`head_hint`], never trusted) is in the
/// branch's history on GitHub, is not the newest, and **the whole comparison passes against that
/// commit's tree on GitHub**. Anything else is the newest commit's differences; GitHub failing on
/// the way is a failed read, as ever.
///
/// So a session that moved `HEAD` back to an older commit of the base branch and checked it out
/// cleanly is `Behind` too, with that commit's protected files: each of them is the owner's own,
/// and bringing the checkout up to date replaces them.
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
        let submodules: BTreeSet<String> = github
            .iter()
            .filter(|(_, e)| e.mode == SUBMODULE)
            .map(|(p, _)| p.clone())
            .collect();
        let disk = disk_entries(root, protected, &submodules).map_err(|e| vec![e])?;
        compare(github, &disk, protected, branch, folder_links)
    };
    let problems = match against(&github) {
        Ok(links) => return Ok(Checked::Current { links }),
        Err(problems) => problems,
    };
    let changed = || TamperFailure::Problems(problems);
    let Some(head) = head_hint(root) else {
        return Err(changed());
    };
    let newest = head_commit(branch, &answer).map_err(TamperFailure::Read)?;
    if head == newest {
        return Err(changed());
    }
    // The branch's newest commit by its id, not the branch by its name: the commit whose tree was
    // compared, and no tag of the same name can stand in for it.
    match place_on(gh, repo, &head, &newest) {
        Ok(Place::Behind) => {}
        Ok(Place::Same | Place::NotOn) => return Err(changed()),
        Err(e) => {
            let waits = e.kind.waits();
            let why = format!("cannot tell where commit {head} stands on {branch}: {e}");
            return Err(not_read((why, waits)));
        }
    }
    let older = commit_tree(gh, repo, &head).map_err(not_read)?;
    match against(&older) {
        Ok(links) => Ok(Checked::Behind { head, links }),
        Err(_) => Err(changed()),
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

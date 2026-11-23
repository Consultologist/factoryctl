//! The tamper check (docs/06-safety.md, layer 6): a checkout's protected files against GitHub.

mod disk;
mod tree;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::github::Gh;
use crate::protected::Protected;

pub use disk::{Disk, LinkTarget, disk_entries, git_blob_sha};
pub use tree::{Entry, branch_tree};

const SUBMODULE: &str = "160000";
const SYMLINK: &str = "120000";

/// GitHub's entries against the disk's, over the protected paths and every symlink on disk.
/// Each such path that is on one side only, or whose mode or blob id differs, is one message,
/// in path order. A symlink on disk must be on GitHub as the same link, with one exception: a
/// link GitHub does not have, at an unprotected path, passes when it leads to a regular file
/// inside the checkout that is not protected and not in a `.git` (`node_modules/.bin`), or
/// under `/usr` or `/opt`; one leading anywhere else is refused, naming why.
/// A symlink on GitHub outside the protected paths may be missing from the checkout. A
/// submodule (`160000` on both sides) is compared by presence only: its commit is not read
/// from the checkout.
pub fn compare(
    github: &BTreeMap<String, Entry>,
    disk: &Disk,
    protected: &Protected,
    branch: &str,
) -> Result<(), Vec<String>> {
    let paths: BTreeSet<&String> = github.keys().chain(disk.entries.keys()).collect();
    let mut errors = Vec::new();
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
                let why = match disk.links.get(path) {
                    Some(LinkTarget::RegularFile) => continue,
                    Some(LinkTarget::Refused(why)) => why.as_str(),
                    None => "its target was not followed",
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
        Ok(())
    } else {
        Err(errors)
    }
}

/// The checkout at `root` holds exactly `branch`'s protected files on GitHub, byte for byte
/// and mode for mode: `branch_tree`, then `disk_entries` (with GitHub's submodule paths),
/// then `compare`. An error reading either side is the one message.
///
/// Every symbolic link in the checkout must be GitHub's, except one at an unprotected path that
/// leads to an unprotected regular file in the checkout, or one under `/usr` or `/opt` (see
/// [`compare`]): a link to a directory would show a session files the walk never sees, so it, a
/// dangling link, a link to a fifo, socket or device, into a `.git`, to a protected file or to
/// any other file outside the checkout fail the check.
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
) -> Result<(), Vec<String>> {
    let github = branch_tree(gh, repo, branch).map_err(|e| vec![e])?;
    let submodules: BTreeSet<String> = github
        .iter()
        .filter(|(_, e)| e.mode == SUBMODULE)
        .map(|(p, _)| p.clone())
        .collect();
    let disk = disk_entries(root, protected, &submodules).map_err(|e| vec![e])?;
    compare(&github, &disk, protected, branch)
}

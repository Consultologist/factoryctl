//! The tamper check (docs/06-safety.md, layer 6): a checkout's protected files against GitHub.

mod disk;
mod tree;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::github::Gh;
use crate::protected::Protected;

pub use disk::{disk_entries, git_blob_sha};
pub use tree::{Entry, branch_tree};

const SUBMODULE: &str = "160000";
const SYMLINK: &str = "120000";

/// GitHub's entries against the disk's, over the protected paths and every symlink on disk.
/// Each such path that is on one side only, or whose mode or blob id differs, is one message,
/// in path order. A symlink on disk must be on GitHub as the same link wherever it is; a
/// symlink on GitHub outside the protected paths may be missing from the checkout. A submodule
/// (`160000` on both sides) is compared by presence only: its commit is not read from the
/// checkout.
pub fn compare(
    github: &BTreeMap<String, Entry>,
    disk: &BTreeMap<String, Entry>,
    protected: &Protected,
    branch: &str,
) -> Result<(), Vec<String>> {
    let paths: BTreeSet<&String> = github.keys().chain(disk.keys()).collect();
    let mut errors = Vec::new();
    for path in paths {
        let disk_link = disk.get(path).is_some_and(|d| d.mode == SYMLINK);
        if protected.matches(path).is_none() && !disk_link {
            continue;
        }
        match (github.get(path), disk.get(path)) {
            (Some(_), None) => errors.push(format!("{path} is missing from the checkout")),
            (None, Some(_)) if disk_link => errors.push(format!(
                "{path} is a symbolic link not in {branch} on GitHub"
            )),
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

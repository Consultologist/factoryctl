//! Claude Code instruction files in the folders above the checkout and the worktrees.
//!
//! Claude Code reads `CLAUDE.md`, `CLAUDE.local.md` and `.claude` from every folder above its
//! working folder. Nothing else checks those folders, so the root step refuses a session when one
//! exists there. This runs as root over paths the build user may control: each candidate is
//! looked at with `symlink_metadata` only, never followed, opened or read, and anything present
//! counts, whatever its type. Paths are judged as configured, never canonicalised.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf, absolute};

const NAMES: [&str; 3] = ["CLAUDE.md", "CLAUDE.local.md", ".claude"];

/// The instruction files present in the ancestors of each folder in `dirs` (not the folders
/// themselves), up to and including `stop_at` (`/` in production), sorted, each listed once.
/// A folder not under `stop_at`, or a candidate that cannot be checked for a reason other than
/// being absent, is an error naming it.
pub fn instruction_files_above(
    dirs: &[PathBuf],
    stop_at: &Path,
) -> Result<Vec<PathBuf>, Vec<String>> {
    let mut found = BTreeSet::new();
    let mut errors = Vec::new();
    let stop = match absolute(stop_at) {
        Ok(s) => s,
        Err(e) => return Err(vec![format!("{}: {e}", stop_at.display())]),
    };
    let mut seen = BTreeSet::new();
    for dir in dirs {
        let dir = match absolute(dir) {
            Ok(d) => d,
            Err(e) => {
                errors.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        if !dir.starts_with(&stop) {
            errors.push(format!("{} is not under {}", dir.display(), stop.display()));
            continue;
        }
        for ancestor in dir.ancestors().skip(1) {
            if !ancestor.starts_with(&stop) {
                break;
            }
            if !seen.insert(ancestor.to_path_buf()) {
                continue;
            }
            for name in NAMES {
                let candidate = ancestor.join(name);
                match candidate.symlink_metadata() {
                    Ok(_) => {
                        found.insert(candidate);
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => errors.push(format!("{}: {e}", candidate.display())),
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(found.into_iter().collect())
    } else {
        Err(errors)
    }
}

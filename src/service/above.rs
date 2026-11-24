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
/// `home` is the build user's home: there `.claude` is not counted (it is fingerprinted
/// separately), but `CLAUDE.md` and `CLAUDE.local.md` are. A relative `stop_at` (or folder)
/// resolves against the current folder. Every component of each folder's path, from `stop_at`
/// down to the folder, must exist and not be a link, since a link would show Claude Code other
/// parent folders than the path text does.
/// A folder not under `stop_at`, or a candidate that cannot be checked for a reason other than
/// being absent, is an error naming it.
pub fn instruction_files_above(
    dirs: &[PathBuf],
    stop_at: &Path,
    home: &Path,
) -> Result<Vec<PathBuf>, Vec<String>> {
    let mut found = BTreeSet::new();
    let mut errors = Vec::new();
    let stop = match absolute(stop_at) {
        Ok(s) => s,
        Err(e) => return Err(vec![format!("{}: {e}", stop_at.display())]),
    };
    let home = absolute(home).ok();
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
        let before = errors.len();
        for component in dir.ancestors().take_while(|a| a.starts_with(&stop)) {
            match component.symlink_metadata() {
                Ok(m) if m.file_type().is_symlink() => errors.push(format!(
                    "a link in the path of {}: {}",
                    dir.display(),
                    component.display()
                )),
                Ok(_) => {}
                Err(e) => errors.push(format!(
                    "{}: {} (in the path of {})",
                    component.display(),
                    e,
                    dir.display()
                )),
            }
        }
        if errors.len() > before {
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
                if name == ".claude" && home.as_deref() == Some(ancestor) {
                    continue;
                }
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

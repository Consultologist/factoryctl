//! Claude Code instruction files in the folders above the checkout and the worktrees.
//!
//! Claude Code reads `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md` (v2.1.277 and later) and
//! `.claude` (`.claude/CLAUDE.md`, `.claude/AGENTS.md`, …) from every folder above its working
//! folder. Nothing else checks those folders, so the root step refuses a session when one exists
//! there. This runs as root over paths the build user may control: each candidate is
//! looked at with `symlink_metadata` only, never followed, opened or read, and anything present
//! counts, whatever its type. Paths are judged as configured, never canonicalised.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf, absolute};

const NAMES: [&str; 4] = ["CLAUDE.md", "CLAUDE.local.md", "AGENTS.md", ".claude"];

/// The instruction files present above `checkout` (not in the checkout itself: its content is the
/// repository's), and in `worktrees` itself and above it (the worktrees folder is a parent of
/// every worktree; inside a worktree the content is the repository's), up to and including
/// `stop_at` (`/` in production), sorted, each listed once.
///
/// Judged as the session sees them. Above `home` (the build user's real home) the real folders
/// count. At `home` and below, the session's home is an empty folder filled from `template`
/// (the root-owned template), with each of `binds` (real folders, absolute, under `home`) bound
/// in: so a level at or under a bind is read from the real folder, and any other level from the
/// template's folder at the same relative path. At the template's top `.claude` is the
/// configuration and is not counted. The template must hold nothing at a bind's mount point
/// (`<template>/<bind relative to home>`) or below it: that is an error naming the path.
///
/// A relative `stop_at` (or folder) resolves against the current folder. Every component of each
/// real folder's path, from `stop_at` down to the folder, must exist and not be a link, since a
/// link would show Claude Code other parent folders than the path text does. A folder not under
/// `stop_at`, or a candidate that cannot be checked for a reason other than being absent, is an
/// error naming it.
///
/// With `skipped` (`accept config`, run as the driver user), a real folder at or under one of
/// `binds` that cannot be looked at for lack of permission (`EACCES`: the build user's home is
/// closed to the driver user, as the container's `useradd` made it on Ubuntu 26.04) is not an
/// error: it is added to `skipped`, once, and not searched. The root step passes `None`: as root
/// it reads them all, and every such error stays an error. The template's levels are checked
/// either way.
#[allow(clippy::too_many_arguments)]
pub fn instruction_files_above(
    checkout: &Path,
    worktrees: Option<&Path>,
    home: &Path,
    template: &Path,
    binds: &[PathBuf],
    read_only_targets: &[PathBuf],
    stop_at: &Path,
    mut skipped: Option<&mut Vec<PathBuf>>,
) -> Result<Vec<PathBuf>, Vec<String>> {
    let mut dirs = vec![(checkout, 1)];
    dirs.extend(worktrees.map(|w| (w, 0)));
    let mut found = BTreeSet::new();
    let mut errors = Vec::new();
    let stop = match absolute(stop_at) {
        Ok(s) => s,
        Err(e) => return Err(vec![format!("{}: {e}", stop_at.display())]),
    };
    let home = match absolute(home) {
        Ok(h) => h,
        Err(e) => return Err(vec![format!("{}: {e}", home.display())]),
    };
    let mut binds_abs = Vec::new();
    for (bind, is_bind) in binds
        .iter()
        .map(|b| (b, true))
        .chain(read_only_targets.iter().map(|b| (b, false)))
    {
        if !bind.is_absolute() {
            errors.push(format!(
                "{}: a bind must be an absolute path (a relative one is refused, not resolved)",
                bind.display()
            ));
            continue;
        }
        match bind.strip_prefix(&home) {
            Ok(rel) => {
                // Anything at the mount point, or below it (which needs the mount point), is
                // refused: the bind would hide it, and the guard never relies on hiding.
                match template_level(template, rel) {
                    Ok(true) => push_once(
                        &mut errors,
                        format!(
                            "the template holds something at the mount point of the bind {}: {}",
                            bind.display(),
                            template.join(rel).display()
                        ),
                    ),
                    Ok(false) => {}
                    Err(e) => push_once(&mut errors, e),
                }
            }
            Err(_) => errors.push(format!(
                "the bind {} is not under the home {}",
                bind.display(),
                home.display()
            )),
        }
        if is_bind {
            binds_abs.push(bind.clone());
        }
    }
    let mut seen = BTreeSet::new();
    for (dir, skip) in dirs {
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
                Err(e) if denied_in_a_bind(&e, component, &binds_abs, &mut skipped) => {}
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
        for ancestor in dir.ancestors().skip(skip) {
            if !ancestor.starts_with(&stop) {
                break;
            }
            if !seen.insert(ancestor.to_path_buf()) {
                continue;
            }
            // (the folder to read, whether `.claude` counts there)
            let level = match ancestor.strip_prefix(&home) {
                Err(_) => Some((ancestor.to_path_buf(), true)),
                Ok(_) if binds_abs.iter().any(|b| ancestor.starts_with(b)) => {
                    Some((ancestor.to_path_buf(), true))
                }
                // A level of the session's own home: its content is the template's, and a
                // folder at a mount point is refused above.
                Ok(rel) => {
                    let at_top = rel.as_os_str().is_empty();
                    match template_level(template, rel) {
                        Ok(true) => {
                            scan(&template.join(rel), !at_top, false, &mut found, &mut errors);
                        }
                        Ok(false) => {}
                        Err(e) => push_once(&mut errors, e),
                    }
                    None
                }
            };
            if let Some((folder, claude)) = level {
                if let Some(s) = skipped.as_deref()
                    && s.iter().any(|p| folder.starts_with(p))
                {
                    continue;
                }
                // A candidate the driver user may not look at: the folder is skipped as a whole.
                let may_skip = skipped.is_some() && binds_abs.iter().any(|b| folder.starts_with(b));
                if scan(&folder, claude, may_skip, &mut found, &mut errors)
                    && let Some(s) = skipped.as_deref_mut()
                    && !s.contains(&folder)
                {
                    s.push(folder);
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

/// Whether `e`, met at `path`, is a lack of permission at or under one of `binds` while
/// `skipped` is given: then `path` is added to it (once).
fn denied_in_a_bind(
    e: &std::io::Error,
    path: &Path,
    binds: &[PathBuf],
    skipped: &mut Option<&mut Vec<PathBuf>>,
) -> bool {
    let Some(s) = skipped.as_deref_mut() else {
        return false;
    };
    if e.kind() != ErrorKind::PermissionDenied || !binds.iter().any(|b| path.starts_with(b)) {
        return false;
    }
    if !s.iter().any(|p| p == path) {
        s.push(path.to_path_buf());
    }
    true
}

fn push_once(errors: &mut Vec<String>, e: String) {
    if !errors.contains(&e) {
        errors.push(e);
    }
}

/// Whether the template holds anything at `template/rel`, walking each component from the
/// template's top with `symlink_metadata`: a link anywhere, or a non-folder before the last
/// component, is an error naming it; a not-found means nothing is there (`false`); a last
/// component that is not a folder is present (`true`). Nothing is followed.
fn template_level(template: &Path, rel: &Path) -> Result<bool, String> {
    let mut steps = vec![PathBuf::new()];
    let mut acc = PathBuf::new();
    for c in rel.components() {
        acc.push(c);
        steps.push(acc.clone());
    }
    let last = steps.len() - 1;
    for (i, step) in steps.iter().enumerate() {
        // Step 0 is the template itself: joining an empty path would add a trailing slash,
        // which `lstat` follows.
        let current = if step.as_os_str().is_empty() {
            template.to_path_buf()
        } else {
            template.join(step)
        };
        match current.symlink_metadata() {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!(
                    "a link in the template, which is read as the session's home: {}",
                    current.display()
                ));
            }
            Ok(m) if !m.is_dir() && i < last => {
                return Err(format!(
                    "not a folder in the template, which is read as the session's home: {}",
                    current.display()
                ));
            }
            Ok(m) if !m.is_dir() => {
                // Present, and not a folder: a mount point holds something; a level's scan would
                // not be a folder either.
                return Ok(true);
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("{}: {e}", current.display())),
        }
    }
    Ok(true)
}

/// Looks at each instruction file's name in `folder`: any present entry is found, an error other
/// than not-found is an error. Nothing is followed or opened. With `skip_denied`, a lack of
/// permission stops the scan and returns `true` (the folder is skipped), instead of an error.
fn scan(
    folder: &Path,
    count_dot_claude: bool,
    skip_denied: bool,
    found: &mut BTreeSet<PathBuf>,
    errors: &mut Vec<String>,
) -> bool {
    for name in NAMES {
        if name == ".claude" && !count_dot_claude {
            continue;
        }
        let candidate = folder.join(name);
        match candidate.symlink_metadata() {
            Ok(_) => {
                found.insert(candidate);
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) if skip_denied && e.kind() == ErrorKind::PermissionDenied => return true,
            Err(e) => errors.push(format!("{}: {e}", candidate.display())),
        }
    }
    false
}

//! The git repositories in a build's persistent folders (`[home] binds`): they outlive every
//! session, so the root step fingerprints each one's `.git` as it does the checkout's
//! ([`crate::fingerprint::Sources::repositories`]). Otherwise a session could leave a hook in one
//! that runs in a later session.
//!
//! Each bind is searched to its full depth, the checkout and the worktrees included, reading
//! folder listings only (names and types, never contents). Read as root on folders the build user
//! controls, so never following a link: every folder is opened with `O_NOFOLLOW` from its parent
//! (held open) and checked to be a folder, a link is never entered, and a `.git` that is a link
//! is an error.

use std::ffi::OsStr;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::fingerprint::{Kind, kind, list_at_most, open_dir, open_source};

/// The most entries the search lists in all the binds; more is an error naming the bind. Its own
/// limit, not the fingerprint's: the persistent folders hold the work, so far more entries than
/// the configuration fingerprinted.
pub const MAX_SEARCH_ENTRIES: usize = 1_000_000;

/// The deepest folder searched, counted from its bind. Each folder on the way is held open (never
/// reopened by its path, which a session could change), so this bounds the open files; a folder
/// deeper is an error naming it, never passed over.
pub const MAX_SEARCH_DEPTH: usize = 256;

/// The git repositories in the persistent folders `binds`, sorted ([`find_repositories_limited`]
/// with [`MAX_SEARCH_ENTRIES`]).
pub fn find_repositories(
    binds: &[PathBuf],
    checkout: &Path,
    worktrees: &Path,
) -> Result<Vec<PathBuf>, Vec<String>> {
    find_repositories_limited(binds, checkout, worktrees, MAX_SEARCH_ENTRIES)
}

/// The git repositories in the persistent folders `binds`, sorted: every folder, a bind itself
/// included, that holds a `.git` folder. Two `.git` entries are left to the checkout's rules
/// (docs: 3b) rather than found: the checkout's own, and the `.git` of each folder directly in
/// the worktrees folder (a worktree, or a full repository there). Everything else in the checkout
/// and the worktrees is searched like any folder, and so is the inside of every `.git` folder.
///
/// Errors, every one returned: any other `.git` that is not a folder (a file, a link, anything
/// else); a folder that git could take for a git dir ([`GIT_DIR_NAMES`]); a folder that cannot
/// be opened or listed; a folder deeper than [`MAX_SEARCH_DEPTH`]; more than `max_entries`
/// entries listed in all.
pub fn find_repositories_limited(
    binds: &[PathBuf],
    checkout: &Path,
    worktrees: &Path,
    max_entries: usize,
) -> Result<Vec<PathBuf>, Vec<String>> {
    let mut s = Search {
        checkout,
        worktrees,
        max_entries,
        found: Vec::new(),
        errors: Vec::new(),
        entries: 0,
        full: false,
    };
    for bind in binds {
        match open_source(bind) {
            Ok(fd) => s.folder(&fd, bind, bind, 0, Place::Work),
            Err(e) => s.errors.push(format!(
                "the persistent folder {}: cannot open it without following a link: {e}",
                bind.display()
            )),
        }
        if s.full {
            break;
        }
    }
    if s.errors.is_empty() {
        s.found.sort();
        Ok(s.found)
    } else {
        Err(s.errors)
    }
}

/// What makes a folder a git dir to git, by names alone: `HEAD` with any of these, whatever
/// the kinds of either (git's `is_git_directory` follows links and takes a `commondir` in place
/// of `objects` and `refs`, so no check of kinds is safe).
const GIT_DIR_NAMES: &[&str] = &["objects", "refs", "commondir"];

/// Where a folder is, for the git dir rule ([`GIT_DIR_NAMES`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Anywhere but the places below: the rule applies.
    Work,
    /// A `.git` folder itself: a git dir by design, fingerprinted by the checkout's rules.
    GitTop,
    /// A git dir's `worktrees/` folder: the rule applies.
    Admins,
    /// A folder of a git dir's `worktrees/` (`worktrees/<n>`): a git dir by design
    /// (`HEAD` with `commondir`), fingerprinted by the checkout's rules.
    Admin,
    /// A git dir's `logs/`: git keeps `HEAD` and `refs/` there, so only `objects` and
    /// `commondir` beside `HEAD` are refused.
    Logs,
}

impl Place {
    /// The place of the folder `name` in a folder at this place.
    fn child(self, name: &OsStr) -> Place {
        match (self, name.as_bytes()) {
            (Place::GitTop | Place::Admin, b"logs") => Place::Logs,
            (Place::GitTop, b"worktrees") => Place::Admins,
            (Place::Admins, _) => Place::Admin,
            _ => Place::Work,
        }
    }

    /// The names that, beside `HEAD`, make a folder here refused.
    fn refused_beside_head(self) -> &'static [&'static str] {
        match self {
            Place::GitTop | Place::Admin => &[],
            Place::Logs => &["objects", "commondir"],
            Place::Work | Place::Admins => GIT_DIR_NAMES,
        }
    }
}

struct Search<'a> {
    checkout: &'a Path,
    worktrees: &'a Path,
    max_entries: usize,
    found: Vec<PathBuf>,
    errors: Vec<String>,
    /// The entries listed so far, in every bind.
    entries: usize,
    /// Set once `max_entries` is passed: nothing more is searched.
    full: bool,
}

impl Search<'_> {
    /// The folder `fd`, at `path`, `depth` below `bind`, at `place`: a repository if it holds a
    /// `.git` folder, refused if git could take it for a git dir, and its folders (its `.git`
    /// folder included, never a link) searched in turn.
    fn folder(&mut self, fd: &OwnedFd, path: &Path, bind: &Path, depth: usize, place: Place) {
        if self.full {
            return;
        }
        if depth > MAX_SEARCH_DEPTH {
            return self.errors.push(format!(
                "{}: deeper than {MAX_SEARCH_DEPTH} folders below the persistent folder {}",
                path.display(),
                bind.display()
            ));
        }
        let names = match list_at_most(fd, self.max_entries) {
            Ok(names) => names,
            Err(e) => {
                return self.errors.push(format!(
                    "the persistent folder {}: {}: {e}",
                    bind.display(),
                    path.display()
                ));
            }
        };
        self.entries += names.len();
        if self.entries > self.max_entries {
            self.full = true;
            return self.errors.push(format!(
                "the persistent folder {}: more than {} entries to search for git repositories \
                 (at {})",
                bind.display(),
                self.max_entries,
                path.display()
            ));
        }
        let mut kinds = Vec::with_capacity(names.len());
        for name in names {
            match kind(fd, &name) {
                Ok(k) => kinds.push((name, k)),
                Err(e) => self
                    .errors
                    .push(format!("{}: cannot read: {e}", path.join(&name).display())),
            }
        }
        let has = |want: &str| kinds.iter().any(|(n, _)| n == want);
        let beside: Vec<&str> = place
            .refused_beside_head()
            .iter()
            .copied()
            .filter(|n| has(n))
            .collect();
        if has("HEAD") && !beside.is_empty() {
            // In `refs/` (or `logs/refs/`), the names are a branch's or a tag's.
            let in_refs = path.components().any(|c| c.as_os_str() == "refs");
            self.errors.push(format!(
                "{}: holds HEAD with {}, so git could take it for a git dir, which the root \
                 step does not fingerprint{}",
                path.display(),
                beside.join(", "),
                if in_refs {
                    " (a branch or tag named objects, refs or commondir can cause this)"
                } else {
                    ""
                }
            ));
        }
        // `git worktree add` always writes `commondir`: without one, git takes the admin folder
        // for a git dir of its own, with its own `hooks/`.
        if place == Place::Admin
            && !kinds
                .iter()
                .any(|(n, k)| n == "commondir" && matches!(k, Kind::File))
        {
            self.errors.push(format!(
                "{}: a worktree admin folder without a regular-file commondir, which git would \
                 use as a git dir of its own, hooks included",
                path.display()
            ));
        }
        for (name, k) in &kinds {
            let child = path.join(name);
            let mut sub_place = place.child(name);
            if name == ".git" {
                self.git_entry(path, &child, k);
                sub_place = Place::GitTop;
            }
            // A file is not a repository; a link is never entered.
            if let Kind::Dir(_) = k {
                match open_dir(fd, name) {
                    Ok(sub) => self.folder(&sub, &child, bind, depth + 1, sub_place),
                    Err(e) => self
                        .errors
                        .push(format!("{}: cannot open: {e}", child.display())),
                }
            }
        }
    }

    /// The `.git` entry `git` of the folder `path`, of kind `k`.
    fn git_entry(&mut self, path: &Path, git: &Path, k: &Kind) {
        // The checkout's own `.git`, and a worktree's: fingerprinted by the checkout's rules.
        if path == self.checkout || path.parent() == Some(self.worktrees) {
            return;
        }
        match k {
            Kind::Dir(_) => self.found.push(path.to_path_buf()),
            Kind::File => self.errors.push(format!(
                "{}: a file (a worktree's or a submodule's .git) that is not a worktree of the \
                 worktrees folder, which the root step does not fingerprint",
                git.display()
            )),
            Kind::Link => self.errors.push(format!(
                "{}: a link, which git would follow and the root step does not",
                git.display()
            )),
            Kind::Missing => self
                .errors
                .push(format!("{}: vanished while it was read", git.display())),
            Kind::Other(what) => self.errors.push(format!("{}: {what}", git.display())),
        }
    }
}

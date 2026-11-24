//! The git repositories in a build's persistent folders (`[home] binds`): they outlive every
//! session, so the root step fingerprints each one's `.git` as it does the checkout's
//! ([`crate::fingerprint::Sources::repositories`]). Otherwise a session could leave a hook in one
//! that runs in a later session.
//!
//! Read as root on folders the build user controls, so never following a link: every folder is
//! opened with `O_NOFOLLOW` from its parent and checked to be a folder, a link is never entered,
//! and a `.git` that is a link is an error.

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use crate::fingerprint::{Kind, MAX_ENTRIES, kind, list, open_dir, open_source};

/// How many folders below each persistent folder are searched: a repository at
/// `~/Projects/a/b/c` (depth 3) is found, one at `~/Projects/a/b/c/d` is not.
pub const MAX_DEPTH: usize = 3;

/// The git repositories in the persistent folders `binds`, sorted: each folder, the bind itself
/// included, at most [`MAX_DEPTH`] below a bind, that holds a `.git` folder. The folders in
/// `skip` (the checkout and the worktrees folder, fingerprinted as such) are neither counted nor
/// searched. A `.git` that is not a folder (a file, a link, anything else), a folder that cannot
/// be opened or listed, and more than [`MAX_ENTRIES`] entries in all are errors: every one is
/// returned.
pub fn find_repositories(binds: &[PathBuf], skip: &[PathBuf]) -> Result<Vec<PathBuf>, Vec<String>> {
    let mut s = Search {
        skip,
        found: Vec::new(),
        errors: Vec::new(),
        entries: 0,
        full: false,
    };
    for bind in binds {
        match open_source(bind) {
            Ok(fd) => s.folder(&fd, bind, 0),
            Err(e) => s.errors.push(format!(
                "the persistent folder {}: cannot open it without following a link: {e}",
                bind.display()
            )),
        }
    }
    if s.errors.is_empty() {
        s.found.sort();
        Ok(s.found)
    } else {
        Err(s.errors)
    }
}

struct Search<'a> {
    skip: &'a [PathBuf],
    found: Vec<PathBuf>,
    errors: Vec<String>,
    /// The entries listed so far, in every bind.
    entries: usize,
    /// Set once [`MAX_ENTRIES`] is passed: nothing more is searched.
    full: bool,
}

impl Search<'_> {
    /// The folder `fd`, at `path`, `depth` below its bind: a repository if it holds a `.git`
    /// folder, and its folders searched in turn (not its `.git`, not a link).
    fn folder(&mut self, fd: &OwnedFd, path: &Path, depth: usize) {
        if self.full || self.skip.iter().any(|s| s == path) {
            return;
        }
        let git = path.join(".git");
        match kind(fd, ".git") {
            Ok(Kind::Missing) => {}
            Ok(Kind::Dir(_)) => self.found.push(path.to_path_buf()),
            Ok(Kind::File) => self.errors.push(format!(
                "{}: a file (a worktree's or a submodule's .git) outside the worktrees folder, \
                 which the root step does not fingerprint",
                git.display()
            )),
            Ok(Kind::Link) => self.errors.push(format!(
                "{}: a link, which git would follow and the root step does not",
                git.display()
            )),
            Ok(Kind::Other(what)) => self.errors.push(format!("{}: {what}", git.display())),
            Err(e) => self
                .errors
                .push(format!("{}: cannot read: {e}", git.display())),
        }
        if depth >= MAX_DEPTH {
            return;
        }
        let names = match list(fd) {
            Ok(names) => names,
            Err(e) => return self.errors.push(format!("{}: {e}", path.display())),
        };
        self.entries += names.len();
        if self.entries > MAX_ENTRIES {
            self.full = true;
            return self.errors.push(format!(
                "more than {MAX_ENTRIES} entries in the persistent folders (at {})",
                path.display()
            ));
        }
        for name in names {
            if name == ".git" {
                continue;
            }
            let child = path.join(&name);
            match kind(fd, &name) {
                Ok(Kind::Dir(_)) => match open_dir(fd, &name) {
                    Ok(sub) => self.folder(&sub, &child, depth + 1),
                    Err(e) => self
                        .errors
                        .push(format!("{}: cannot open: {e}", child.display())),
                },
                // A file is not a repository; a link is never entered.
                Ok(_) => {}
                Err(e) => self
                    .errors
                    .push(format!("{}: cannot read: {e}", child.display())),
            }
        }
    }
}

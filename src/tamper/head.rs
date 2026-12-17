//! Which commit the checkout's `.git` says it is at: a hint, for GitHub to judge.

#![deny(clippy::indexing_slicing)]

use std::path::Path;

use super::is_commit;
use crate::fingerprint::{Kind, kind, open_dir, open_source, read_regular_in};

/// The most read of `HEAD` and of a loose ref.
const MAX_REF: u64 = 64 * 1024;
/// The most read of `packed-refs`: some hundred thousand refs.
const MAX_PACKED: u64 = 16 * 1024 * 1024;

/// The commit id the checkout's `.git` gives for the branch it is on: `.git/HEAD`, then the
/// branch's loose ref, or its line in `packed-refs` when there is no loose one.
///
/// A session can write every one of these files, so the answer is **never trusted**: it only
/// says which commit to ask GitHub about. They are read as data, never through git, each folder
/// and file opened without following a link. Anything out of the ordinary gives no hint, never
/// an error: a `.git` that is a link or a file, a `commondir`, a reftable repository, a detached
/// `HEAD`, a branch name [`plain_name`] refuses, a ref that is not a commit id (a loose one is
/// then not looked up in `packed-refs`), or a file too large.
pub fn head_hint(checkout: &Path) -> Option<String> {
    let git = open_source(&checkout.join(".git")).ok()?;
    for name in ["commondir", "reftable"] {
        if !matches!(kind(&git, name), Ok(Kind::Missing)) {
            return None;
        }
    }
    let head = read_regular_in(&git, "HEAD", MAX_REF).ok()?;
    let branch = one_line(&head)?.strip_prefix("ref: refs/heads/")?;
    if !plain_name(branch) {
        return None;
    }
    let full = format!("refs/heads/{branch}");
    let (folders, file) = full.rsplit_once('/')?;
    let from_packed = || {
        let content = read_regular_in(&git, "packed-refs", MAX_PACKED).ok()?;
        packed(&content, &full)
    };
    let mut dir = git.try_clone().ok()?;
    for folder in folders.split('/') {
        match kind(&dir, folder) {
            Ok(Kind::Dir(_)) => dir = open_dir(&dir, folder).ok()?,
            Ok(Kind::Missing) => return from_packed(),
            _ => return None,
        }
    }
    match kind(&dir, file) {
        Ok(Kind::File) => {
            let content = read_regular_in(&dir, file, MAX_REF).ok()?;
            one_line(&content)
                .filter(|s| is_commit(s))
                .map(str::to_string)
        }
        Ok(Kind::Missing) => from_packed(),
        _ => None,
    }
}

/// The one line of a small file, without its newline.
fn one_line(content: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(content).ok()?;
    let line = text.strip_suffix('\n').unwrap_or(text);
    (!line.contains('\n')).then_some(line)
}

/// Whether `name` is of printable ASCII without any of `~^:?*[\`, holds no `..`, and no segment of
/// it is empty, starts with a dot or ends with `.lock`: so none can lead out of its folder. Git
/// refuses a few more names (`@{`, a final dot), which do no harm here.
fn plain_name(name: &str) -> bool {
    !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"~^:?*[\\".contains(&b))
        && name
            .split('/')
            .all(|s| !s.is_empty() && !s.starts_with('.') && !s.ends_with(".lock"))
}

/// The commit id `packed-refs` gives for the ref `full`, when exactly one line names it.
fn packed(content: &[u8], full: &str) -> Option<String> {
    let mut found = content.split(|b| *b == b'\n').filter_map(|line| {
        let (id, name) = std::str::from_utf8(line).ok()?.split_once(' ')?;
        (name == full).then_some(id)
    });
    let id = found.next().filter(|id| is_commit(id))?;
    found.next().is_none().then(|| id.to_string())
}

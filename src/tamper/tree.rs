//! GitHub's full file tree for a branch. A truncated or malformed answer is an error, never a
//! partial map: the tamper check must not pass on a tree it only half saw.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{SUBMODULE, SYMLINK, git_blob_sha};
use crate::github::{Gh, GhError, Method, base64_decode, enc};

/// One file (or submodule) in a git tree: `mode` as git gives it (`100644`, `100755`,
/// `120000`, `160000`) and the object's SHA-1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub mode: String,
    pub sha: String,
}

/// The branch's files by path: `GET branches/<branch>` for the head's tree SHA, then the
/// recursive tree. Blobs (files, executables, symlinks) and submodule commits are kept; trees
/// are skipped. Any GitHub error, missing field, unknown type or `truncated` other than
/// exactly `false` is an error.
pub fn branch_tree(
    gh: &dyn Gh,
    repo: &str,
    branch: &str,
) -> Result<BTreeMap<String, Entry>, String> {
    branch_tree_read(gh, repo, branch)
        .map(|(_, files)| files)
        .map_err(|(e, _)| e)
}

/// [`branch_tree`] with the [`branch_head`] answer it was read from, each error with whether it
/// is waited out (a GitHub call that failed as unreachable or busy, 0.2.0, Task 15); an answer
/// that cannot be used never is.
pub(crate) fn branch_tree_read(
    gh: &dyn Gh,
    repo: &str,
    branch: &str,
) -> Result<(Value, BTreeMap<String, Entry>), (String, bool)> {
    let head = branch_head(gh, repo, branch)
        .map_err(|e| (format!("cannot read branch {branch}: {e}"), e.kind.waits()))?;
    let files = head_tree(gh, repo, branch, &head)?;
    Ok((head, files))
}

/// GitHub's answer for a branch, which [`head_commit`] and [`head_tree`] read: one read of the
/// branch, so the commit and the files are the same head's.
pub(crate) fn branch_head(gh: &dyn Gh, repo: &str, branch: &str) -> Result<Value, GhError> {
    gh.call(
        Method::Get,
        &format!("repos/{repo}/branches/{}", enc(branch)),
        &[],
    )
}

/// The head commit's SHA-1 in [`branch_head`]'s answer: 40 lower-case hex digits, or an error.
pub(crate) fn head_commit(branch: &str, head: &Value) -> Result<String, String> {
    head.pointer("/commit/sha")
        .and_then(Value::as_str)
        .filter(|s| is_commit(s))
        .map(str::to_string)
        .ok_or_else(|| format!("GitHub's answer for branch {branch} has no commit sha"))
}

/// The words of an error for a tree GitHub cut short (`truncated`), which a caller may tell apart.
pub(crate) const TRUNCATED: &str = "is truncated";

/// Whether `s` is a commit's SHA-1 as git writes it: 40 lower-case hex digits.
pub(crate) fn is_commit(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The files of the head in [`branch_head`]'s answer, as [`branch_tree`] gives them; each error
/// with whether it is waited out.
pub(crate) fn head_tree(
    gh: &dyn Gh,
    repo: &str,
    branch: &str,
    head: &Value,
) -> Result<BTreeMap<String, Entry>, (String, bool)> {
    let shape = |e: String| (e, false);
    let tree_sha = head
        .pointer("/commit/commit/tree/sha")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("GitHub's answer for branch {branch} has no tree sha"))
        .map_err(shape)?;
    tree_of(gh, repo, tree_sha, branch)
}

/// The files of the tree `tree_sha`, as [`branch_tree`] gives them; `what` names it in messages
/// (a branch, a commit). Each error with whether it is waited out.
pub fn tree_of(
    gh: &dyn Gh,
    repo: &str,
    tree_sha: &str,
    what: &str,
) -> Result<BTreeMap<String, Entry>, (String, bool)> {
    let shape = |e: String| (e, false);
    let tree = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/git/trees/{}?recursive=1", enc(tree_sha)),
            &[],
        )
        .map_err(|e| {
            (
                format!("cannot read the tree of {what}: {e}"),
                e.kind.waits(),
            )
        })?;
    // Only `true` is a tree cut short; a missing or non-boolean `truncated` is an answer that
    // cannot be used. Both are errors: never a tree read in part.
    match tree.get("truncated") {
        Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => {
            return Err(shape(format!("GitHub's tree of {what} {TRUNCATED}")));
        }
        _ => {
            return Err(shape(format!(
                "GitHub's tree of {what} has no boolean \"truncated\""
            )));
        }
    }
    let items = tree
        .get("tree")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("GitHub's tree of {what} has no tree array"))
        .map_err(shape)?;
    let mut map = BTreeMap::new();
    for item in items {
        let field = |name: &str| {
            item.get(name).and_then(Value::as_str).ok_or_else(|| {
                shape(format!(
                    "GitHub's tree of {what} has an entry without {name}"
                ))
            })
        };
        let (path, mode, kind, sha) = (
            field("path")?,
            field("mode")?,
            field("type")?,
            field("sha")?,
        );
        match kind {
            "tree" => {}
            "blob" | "commit" => {
                map.insert(
                    path.to_string(),
                    Entry {
                        mode: mode.to_string(),
                        sha: sha.to_string(),
                    },
                );
            }
            other => {
                return Err(shape(format!(
                    "GitHub's tree of {what} has an entry of unknown type {other:?} at {path}"
                )));
            }
        }
    }
    Ok(map)
}

/// The files of commit `commit`: `GET git/commits/<sha>` for its tree, then [`tree_of`]. Any
/// GitHub error, a commit without a tree sha, or a truncated tree is an error; each with whether
/// it is waited out.
pub fn commit_tree(
    gh: &dyn Gh,
    repo: &str,
    commit: &str,
) -> Result<BTreeMap<String, Entry>, (String, bool)> {
    let answer = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/git/commits/{}", enc(commit)),
            &[],
        )
        .map_err(|e| (format!("cannot read commit {commit}: {e}"), e.kind.waits()))?;
    let tree_sha = answer
        .pointer("/tree/sha")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            (
                format!("GitHub's answer for commit {commit} has no tree sha"),
                false,
            )
        })?;
    tree_of(gh, repo, tree_sha, commit)
}

/// Why a file could not be taken from a tree on GitHub.
pub(crate) enum NotRead {
    /// The tree has no such path.
    Absent,
    /// Why, and whether it is an outage, waited out.
    Why(String, bool),
}

/// The bytes of the plain file `path` in `files`, the whole tree of `on` (a branch or a commit, as
/// messages name it). The tree tells a file from a link, which GitHub's contents endpoint does not.
pub(crate) fn file_in(
    gh: &dyn Gh,
    repo: &str,
    files: &BTreeMap<String, Entry>,
    path: &str,
    on: &str,
) -> Result<Vec<u8>, NotRead> {
    let why = |text: String| NotRead::Why(text, false);
    let Some(entry) = files.get(path) else {
        let under = format!("{path}/");
        return Err(if files.keys().any(|f| f.starts_with(&under)) {
            why(format!("{path} is a folder on {on}; name the plan's file"))
        } else {
            NotRead::Absent
        });
    };
    match entry.mode.as_str() {
        "100644" | "100755" => {}
        SYMLINK => {
            return Err(why(format!(
                "{path} is a symbolic link on {on}; name the file it leads to"
            )));
        }
        SUBMODULE => {
            return Err(why(format!(
                "{path} is a submodule on {on}; a plan is a file of the build's repository"
            )));
        }
        other => {
            return Err(why(format!(
                "{path} has the unknown mode {other} on {on}; a plan is a plain file"
            )));
        }
    }
    let blob = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/git/blobs/{}", enc(&entry.sha)),
            &[],
        )
        .map_err(|e| NotRead::Why(format!("cannot read {path} on {on}: {e}"), e.kind.waits()))?;
    let bytes = (blob.get("encoding").and_then(Value::as_str) == Some("base64"))
        .then(|| blob.get("content").and_then(Value::as_str))
        .flatten()
        .and_then(base64_decode)
        .ok_or_else(|| {
            why(format!(
                "GitHub gave no readable content for {path} on {on} (a file may be too large for \
                 it); make the plan shorter, or try again"
            ))
        })?;
    if git_blob_sha(&bytes) != entry.sha {
        return Err(why(format!(
            "what GitHub gave for {path} is not the file {on} names (its git hash differs); try \
             again"
        )));
    }
    Ok(bytes)
}

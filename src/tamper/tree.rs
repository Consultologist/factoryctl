//! GitHub's full file tree for a branch. A truncated or malformed answer is an error, never a
//! partial map: the tamper check must not pass on a tree it only half saw.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::github::{Gh, Method, enc};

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
    branch_tree_read(gh, repo, branch).map_err(|(e, _)| e)
}

/// [`branch_tree`], each error with whether it is waited out (a GitHub call that failed as
/// unreachable or busy, 0.2.0, Task 15); an answer that cannot be used never is.
pub(super) fn branch_tree_read(
    gh: &dyn Gh,
    repo: &str,
    branch: &str,
) -> Result<BTreeMap<String, Entry>, (String, bool)> {
    let shape = |e: String| (e, false);
    let head = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/branches/{}", enc(branch)),
            &[],
        )
        .map_err(|e| (format!("cannot read branch {branch}: {e}"), e.kind.waits()))?;
    let tree_sha = head
        .pointer("/commit/commit/tree/sha")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("GitHub's answer for branch {branch} has no tree sha"))
        .map_err(shape)?;
    let tree = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/git/trees/{}?recursive=1", enc(tree_sha)),
            &[],
        )
        .map_err(|e| {
            (
                format!("cannot read the tree of {branch}: {e}"),
                e.kind.waits(),
            )
        })?;
    if tree.get("truncated") != Some(&Value::Bool(false)) {
        return Err(shape(format!("GitHub's tree of {branch} is truncated")));
    }
    let items = tree
        .get("tree")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("GitHub's tree of {branch} has no tree array"))
        .map_err(shape)?;
    let mut map = BTreeMap::new();
    for item in items {
        let field = |name: &str| {
            item.get(name).and_then(Value::as_str).ok_or_else(|| {
                shape(format!(
                    "GitHub's tree of {branch} has an entry without {name}"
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
                    "GitHub's tree of {branch} has an entry of unknown type {other:?} at {path}"
                )));
            }
        }
    }
    Ok(map)
}

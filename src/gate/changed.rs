//! What a pull request changes, from the trees (0.5.0, #83): its head against its merge base, so
//! the gate need not rely on GitHub's file list of a pull request, which stops at 3,000 files.

use crate::github::Gh;
use crate::github::history::merge_base_sha;
use crate::tamper::Tree;

use super::run::ReadFail;

/// Every path in only one of the two trees, and every path whose mode or SHA differs, in byte
/// order. A rename is its old path and its new one.
pub fn changed_paths(base: &Tree, head: &Tree) -> Vec<String> {
    let mut changed: Vec<String> = base
        .keys()
        .chain(head.keys().filter(|p| !base.contains_key(*p)))
        .filter(|p| base.get(*p) != head.get(*p))
        .cloned()
        .collect();
    changed.sort_unstable();
    changed
}

/// The commit where `head` and `newest` (commit ids) meet, from GitHub's comparison. A failed
/// read, or an answer without a commit id, is an error: never "nothing changed".
pub fn merge_base(gh: &dyn Gh, repo: &str, newest: &str, head: &str) -> Result<String, ReadFail> {
    let what = || format!("reading the merge base of {head} and {newest}");
    match merge_base_sha(gh, repo, newest, head) {
        Ok(Some(sha)) => Ok(sha),
        Ok(None) => Err(ReadFail::other(format!(
            "{}: GitHub's answer has no commit sha \"merge_base_commit.sha\"",
            what()
        ))),
        Err(e) => Err(ReadFail::of(what(), &e)),
    }
}

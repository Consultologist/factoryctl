//! Where a commit stands on a branch, and where two branches meet: `compare`, asked for no
//! commits (`per_page=1`), only for its status and numbers.

use serde_json::Value;

use super::{Gh, GhError, Method, enc};
use crate::tamper::is_commit;

/// Where a commit stands on a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The commit is the branch's head.
    Same,
    /// The commit is in the branch's history, the branch is ahead of it.
    Behind,
    /// Anything else: the commit is ahead of the branch, apart from it, or GitHub does not know
    /// it. A repository or a branch that is gone gives this too (the same 404), so it means
    /// "changed or unknown", never "a foreign commit".
    NotOn,
}

/// `repos/<repo>/compare/<base>...<head>`: `/` stays between a branch's segments, each segment is
/// encoded.
pub(crate) fn compare_path(repo: &str, base: &str, head: &str) -> String {
    let segs = |b: &str| b.split('/').map(enc).collect::<Vec<_>>().join("/");
    format!("repos/{repo}/compare/{}...{}", segs(base), segs(head))
}

/// Where `commit` stands on `branch`, from `compare/<commit>...<branch>`: `identical` is
/// [`Place::Same`]; `ahead` with `behind_by` 0 is [`Place::Behind`]; any other status, or a 404,
/// is [`Place::NotOn`]. Any other failure is returned with its kind, so an outage can be waited
/// out; an answer without a status (or an `ahead` without `behind_by`) is an error.
pub fn place_on(gh: &dyn Gh, repo: &str, commit: &str, branch: &str) -> Result<Place, GhError> {
    let path = format!("{}?per_page=1", compare_path(repo, commit, branch));
    let answer = match gh.call(Method::Get, &path, &[]) {
        Ok(v) => v,
        Err(e) if e.status == Some(404) && !e.kind.waits() => return Ok(Place::NotOn),
        Err(e) => return Err(e),
    };
    let status = answer
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            GhError::other(format!(
                "GitHub's comparison of {commit} and {branch} has no status"
            ))
        })?;
    match status {
        "identical" => Ok(Place::Same),
        "ahead" => match answer.get("behind_by").and_then(Value::as_u64) {
            Some(0) => Ok(Place::Behind),
            Some(_) => Ok(Place::NotOn),
            None => Err(GhError::other(format!(
                "GitHub's comparison of {commit} and {branch} has no number \"behind_by\""
            ))),
        },
        _ => Ok(Place::NotOn),
    }
}

/// The commit where `a` and `b` (branch names or commits) meet, from the comparison's
/// `merge_base_commit.sha`; anything but a commit id is an error.
pub fn merge_base(gh: &dyn Gh, repo: &str, a: &str, b: &str) -> Result<String, GhError> {
    let path = format!("{}?per_page=1", compare_path(repo, a, b));
    let answer = gh.call(Method::Get, &path, &[])?;
    answer
        .pointer("/merge_base_commit/sha")
        .and_then(Value::as_str)
        .filter(|s| is_commit(s))
        .map(str::to_string)
        .ok_or_else(|| {
            GhError::other(format!(
                "GitHub's comparison of {a} and {b} has no merge base commit id"
            ))
        })
}

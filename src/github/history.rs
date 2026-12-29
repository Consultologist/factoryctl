//! Where a commit stands on a branch, and where two branches meet: `compare`, asked for no
//! commits (`per_page=1`), only for its status and numbers. And whether a branch itself once
//! pointed at a commit: its first-parent line, from the list of commits.

use std::collections::HashMap;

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
    merge_base_sha(gh, repo, a, b)?.ok_or_else(|| {
        GhError::other(format!(
            "GitHub's comparison of {a} and {b} has no merge base commit id"
        ))
    })
}

/// [`merge_base`]'s read, for a caller with its own words for an answer without a commit id:
/// `None` then, and only then.
pub(crate) fn merge_base_sha(
    gh: &dyn Gh,
    repo: &str,
    a: &str,
    b: &str,
) -> Result<Option<String>, GhError> {
    let path = format!("{}?per_page=1", compare_path(repo, a, b));
    let answer = gh.call(Method::Get, &path, &[])?;
    Ok(answer
        .pointer("/merge_base_commit/sha")
        .and_then(Value::as_str)
        .filter(|s| is_commit(s))
        .map(str::to_string))
}

/// Whether a commit is on a branch's first-parent line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// The branch's newest commit, its first parent, that one's first parent, and so on.
    On,
    /// The line ends, at a commit with no parent, without it.
    Off,
    /// Not found within the [`LINE_COMMITS`] commits read: it cannot be told.
    TooFar,
}

const LINE_PAGE: usize = 100;
const LINE_PAGES: usize = 10;

/// How many commits [`on_first_parent_line`] reads before it gives up.
pub const LINE_COMMITS: usize = LINE_PAGE * LINE_PAGES;

/// Whether `commit` is on the first-parent line of the commit `newest`, from
/// `commits?sha=<newest>`, page by page, at most [`LINE_COMMITS`] commits.
///
/// These are the commits the branch itself once pointed at. A commit that came in by a merge is
/// in the branch's history ([`place_on`]), but not on this line: the branch never pointed at it.
///
/// The list is in GitHub's order, not the line's, so a commit not read yet is looked for on the
/// next page. An item without its id or its parents, a first page without `newest`, or a list
/// that ends before the line does, is an error: never [`Line::On`].
pub fn on_first_parent_line(
    gh: &dyn Gh,
    repo: &str,
    commit: &str,
    newest: &str,
) -> Result<Line, GhError> {
    let odd =
        |what: &str| GhError::other(format!("GitHub's list of the commits of {newest} {what}"));
    // Each commit read and not passed yet, with its first parent.
    let mut first_parents: HashMap<String, Option<String>> = HashMap::new();
    let mut at = newest.to_string();
    for page in 1..=LINE_PAGES {
        let path = format!(
            "repos/{repo}/commits?sha={}&per_page={LINE_PAGE}&page={page}",
            enc(newest)
        );
        let answer = gh.call(Method::Get, &path, &[])?;
        let items = answer.as_array().ok_or_else(|| odd("is not a list"))?;
        for item in items {
            let (id, parent) = id_and_first_parent(item)
                .ok_or_else(|| odd("has an entry without its id or its parents"))?;
            first_parents.insert(id, parent);
        }
        if page == 1 && !first_parents.contains_key(newest) {
            return Err(odd("does not start with it"));
        }
        loop {
            if at == commit {
                return Ok(Line::On);
            }
            // Taken out, so a list that leads in a circle ends as one that does not go on.
            match first_parents.remove(&at) {
                Some(Some(parent)) => at = parent,
                Some(None) => return Ok(Line::Off),
                None => break,
            }
        }
        if items.len() < LINE_PAGE {
            return Err(odd(&format!("ends without commit {at}")));
        }
    }
    Ok(Line::TooFar)
}

/// A listed commit's id and its first parent's (`None`: it has no parent). `None` when either
/// cannot be read.
fn id_and_first_parent(item: &Value) -> Option<(String, Option<String>)> {
    let id = |v: &Value| {
        v.get("sha")
            .and_then(Value::as_str)
            .filter(|s| is_commit(s))
            .map(str::to_string)
    };
    let parent = match item.get("parents")?.as_array()?.first() {
        Some(p) => Some(id(p)?),
        None => None,
    };
    Some((id(item)?, parent))
}

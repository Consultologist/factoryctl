//! A pull request's own commits (0.3.0, #100): one of the gate's last checks, made only when every
//! check before it would merge, after the links and before the pins, and not at all with
//! `merge_method = "squash"`.
//!
//! The gate reads a pull request's net change, so a session can change a protected file in one
//! commit and put it back in a later one: the net change holds nothing protected, and with a merge
//! commit or a rebase both commits would enter the integration branch's history, and the base
//! branch's after the final merge. So the gate lists the commits the head has and the integration
//! branch's newest commit has not (`compare/<that commit's id>...<head>`, by ids, never a
//! branch's name), and compares each one's tree on GitHub with its parents' trees. A path whose
//! entry differs from every parent's is the commit's own change: a merge commit counts for what it
//! changes against all its parents, so what a session merged in from the integration branch, the
//! owner's, is nothing. Such a change to a protected path, a submodule entry it adds, removes or
//! moves to something the head does not hold (R12: a pin the session chose and moved back, which
//! the net change's pin check never sees), or a symbolic link it adds or changes that leads outside
//! the project, judged as the links of the net change are ([`leads_out`]) whatever the entry was
//! before (a submodule turned into a link too), is returned; the gate then merges the pull request
//! with a squash, so those commits never reach the branch.
//!
//! Each tree is read once (two reads: the commit, then its tree) and held only while a commit not
//! yet looked at still needs it, as itself or as a parent; the head's is held throughout.
//!
//! A list GitHub cuts short, of more than [`MAX_COMMITS`] commits, or a commit's tree GitHub cuts
//! short (`truncated: true`), stops for the owner (`commit_list_short`). A read that fails is read
//! again, and an outage waited out, as every read of the gate is; an answer that cannot be used (a
//! tree without a boolean `truncated` among them) is a failed read. Never "nothing found".

#![deny(clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use serde_json::Value;

use super::links::{leads_out, target_of};
use super::run::ReadFail;
use crate::config::BuildConfig;
use crate::events::OwnerReason;
pub use crate::events::Squashed;
use crate::github::history::compare_path;
use crate::github::{Gh, GhError, Method};
use crate::protected::Protected;
use crate::service::root_step::named;
use crate::service::shown;
use crate::tamper::{
    Entry, SUBMODULE, SYMLINK, TRUNCATED, branch_head, branch_tree_read, commit_tree, head_commit,
    is_commit,
};

/// The most commits the gate reads one by one: GitHub's own limit for a pull request's list.
pub const MAX_COMMITS: u64 = 250;

/// A commit's files, as GitHub's tree gives them.
type Tree = BTreeMap<String, Entry>;

/// The tree of `commit`, one of the commits of the PR head `head` or a parent of one, from `trees`
/// when it is held there, else read and held. A tree GitHub cuts short stops for the owner
/// (`commit_list_short`): the gate cannot read that commit's own change.
fn tree_once(
    gh: &dyn Gh,
    (repo, head): (&str, &str),
    commit: &str,
    trees: &mut HashMap<String, Rc<Tree>>,
) -> Result<Rc<Tree>, CommitsProblem> {
    if let Some(t) = trees.get(commit) {
        return Ok(Rc::clone(t));
    }
    let tree = match commit_tree(gh, repo, commit) {
        Ok(t) => Rc::new(t),
        Err((text, _)) if text.contains(TRUNCATED) => {
            return Err(CommitsProblem::Stop(
                OwnerReason::CommitListShort,
                format!(
                    "GitHub's tree of {commit} is truncated (too many files for GitHub to give in \
                     one answer), so the gate cannot read that commit's own change; split the \
                     area's work into smaller pull requests, or read its commits and merge it \
                     yourself"
                ),
            ));
        }
        Err((text, waits)) => {
            return Err(CommitsProblem::Read(ReadFail {
                text: format!("reading the commits of PR head {head}: {text}"),
                waits,
            }));
        }
    };
    trees.insert(commit.to_string(), Rc::clone(&tree));
    Ok(tree)
}

/// Commits on one page of the comparison.
const PAGE: usize = 100;

/// Pages of the comparison read at most: enough for [`MAX_COMMITS`].
const PAGES: usize = (MAX_COMMITS as usize).div_ceil(PAGE);

/// Why the commits do not let a merge through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitsProblem {
    /// The owner is needed (`commit_list_short`); the text says why.
    Stop(OwnerReason, String),
    /// A read that failed: read again at the next poll; an outage is waited out.
    Read(ReadFail),
}

impl From<ReadFail> for CommitsProblem {
    fn from(read: ReadFail) -> Self {
        CommitsProblem::Read(read)
    }
}

/// The stop for a tree GitHub cut short (`truncated`): the gate cannot read it whole, so it stops
/// for the owner (`commit_list_short`) rather than read it again until its time runs out (final
/// review M2). `what` says which tree and why the gate reads it.
pub(crate) fn tree_cut_short(what: &str) -> CommitsProblem {
    CommitsProblem::Stop(
        OwnerReason::CommitListShort,
        format!(
            "GitHub's tree of {what} is truncated (too many files for GitHub to give in one \
             answer), so the gate cannot read it whole; split the area's work into smaller pull \
             requests, or read the pull request and merge it yourself"
        ),
    )
}

/// One commit of the pull request's own: its id and its parents' ids.
struct Listed {
    id: String,
    parents: Vec<String>,
}

/// Every change of a pull request's own commits, at its head `head`, to a protected path, to a
/// submodule entry that the head does not hold (R12), and every symbolic link one adds or changes
/// that leads outside the project, in the order GitHub lists the
/// commits, then by path; empty when there is none.
pub fn protected_commits(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    protected: &Protected,
    head: &str,
) -> Result<Vec<Squashed>, CommitsProblem> {
    let (repo, branch) = (&cfg.repository, &cfg.integration_branch);
    let answer = branch_head(gh, repo, branch).map_err(|e| {
        read(
            format!("reading branch {branch}, for the commits of PR head {head}"),
            &e,
        )
    })?;
    let newest =
        head_commit(branch, &answer).map_err(|t| CommitsProblem::Read(ReadFail::other(t)))?;
    if newest == head {
        return Ok(Vec::new());
    }
    let commits = listed(gh, repo, &newest, head)?;

    // Each tree is read once, and held only while a commit not yet looked at still needs it: as a
    // listed commit, or as a parent of one. The head's is held throughout: what a submodule entry
    // is at the head decides whether a commit's change to it stayed (R12).
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for c in &commits {
        for id in std::iter::once(&c.id).chain(c.parents.iter()) {
            *uses.entry(id.as_str()).or_default() += 1;
        }
    }
    let mut trees: HashMap<String, Rc<Tree>> = HashMap::new();
    let at_head = tree_once(gh, (repo, head), head, &mut trees)?;

    let empty = Rc::new(Tree::new());
    let mut found: Vec<(usize, Squashed)> = Vec::new();
    // Links that lead out: the commit's place, the path, the link's blob and the commit.
    let mut out_links: Vec<(usize, String, String, &str)> = Vec::new();
    let mut targets: HashMap<String, Vec<u8>> = HashMap::new();
    for (at, commit) in commits.iter().enumerate() {
        let tree = tree_once(gh, (repo, head), &commit.id, &mut trees)?;
        let parents = if commit.parents.is_empty() {
            vec![Rc::clone(&empty)]
        } else {
            commit
                .parents
                .iter()
                .map(|p| tree_once(gh, (repo, head), p, &mut trees))
                .collect::<Result<Vec<_>, _>>()?
        };
        let paths: BTreeSet<&String> = std::iter::once(&tree)
            .chain(parents.iter())
            .flat_map(|t| t.keys())
            .collect();
        for path in paths {
            let now = tree.get(path);
            if parents.iter().any(|p| p.get(path) == now) {
                continue;
            }
            let submodule = now
                .into_iter()
                .chain(parents.iter().filter_map(|p| p.get(path)))
                .any(|e| e.mode == SUBMODULE);
            if protected.matches(path).is_some() {
                found.push((at, squashed(&commit.id, path)));
                continue;
            }
            // A submodule entry the commit added, removed or moved: only one the head does not
            // hold leaves a pin in the history that the net change's check never sees (R12).
            if submodule && now != at_head.get(path) {
                found.push((at, squashed(&commit.id, path)));
                continue;
            }
            // Apart from the pins' rule, not instead of it: a submodule the commit turns into a
            // link is judged as a link too.
            if let Some(entry) = now.filter(|e| e.mode == SYMLINK) {
                let target = match targets.get(&entry.sha) {
                    Some(t) => t.clone(),
                    None => {
                        let t = target_of(gh, repo, path, entry, &commit.id)
                            .map_err(CommitsProblem::Read)?;
                        targets.insert(entry.sha.clone(), t.clone());
                        t
                    }
                };
                if leads_out(path, &target, &tree, protected).is_some() {
                    out_links.push((at, path.clone(), entry.sha.clone(), &commit.id));
                }
            }
        }
        // Done with this commit: a tree no later commit needs is let go.
        for id in std::iter::once(&commit.id).chain(commit.parents.iter()) {
            if let Some(n) = uses.get_mut(id.as_str()) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    trees.remove(id);
                }
            }
        }
    }

    if !out_links.is_empty() {
        // A link the base branch holds at the same path with the same target is the owner's.
        let base = &cfg.base_branch;
        let (_, owners) = branch_tree_read(gh, repo, base).map_err(|(text, waits)| {
            CommitsProblem::Read(ReadFail {
                text: format!(
                    "reading {base}, for the links the commits of PR head {head} add: {text}"
                ),
                waits,
            })
        })?;
        for (at, path, sha, id) in out_links {
            let owners_own = owners
                .get(&path)
                .is_some_and(|e| e.mode == SYMLINK && e.sha == sha);
            if !owners_own {
                found.push((at, squashed(id, &path)));
            }
        }
    }
    found.sort_by(|a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
    Ok(found.into_iter().map(|(_, s)| s).collect())
}

/// The commits the head `head` has and the commit `newest` has not, from GitHub's comparison, page
/// by page; every one listed exactly once, as many as GitHub says there are, the head among them.
fn listed(
    gh: &dyn Gh,
    repo: &str,
    newest: &str,
    head: &str,
) -> Result<Vec<Listed>, CommitsProblem> {
    let what = || format!("reading the commits of PR head {head} past {newest}");
    let odd = |why: &str| {
        CommitsProblem::Read(ReadFail::other(format!(
            "{}: GitHub's answer {why}",
            what()
        )))
    };
    let mut all: Vec<Listed> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total: Option<u64> = None;
    for page in 1..=PAGES {
        let path = format!(
            "{}?per_page={PAGE}&page={page}",
            compare_path(repo, newest, head)
        );
        let answer = gh
            .call(Method::Get, &path, &[])
            .map_err(|e| read(what(), &e))?;
        let count = answer
            .get("total_commits")
            .and_then(Value::as_u64)
            .ok_or_else(|| odd("has no number \"total_commits\""))?;
        if total.is_some_and(|t| t != count) {
            return Err(odd("changed its number of commits between pages"));
        }
        total = Some(count);
        if count > MAX_COMMITS {
            return Err(CommitsProblem::Stop(
                OwnerReason::CommitListShort,
                format!(
                    "PR head {head} has {count} commits the integration branch has not; the gate \
                     reads at most {MAX_COMMITS} one by one"
                ),
            ));
        }
        let items = answer
            .get("commits")
            .and_then(Value::as_array)
            .ok_or_else(|| odd("has no list \"commits\""))?;
        for item in items {
            let commit =
                one(item).ok_or_else(|| odd("has a commit without its id or its parents' ids"))?;
            if !seen.insert(commit.id.clone()) {
                return Err(odd(&format!("lists commit {} twice", commit.id)));
            }
            all.push(commit);
        }
        if items.len() < PAGE || all.len() as u64 >= count {
            break;
        }
    }
    let total = total.unwrap_or(0);
    let n = all.len() as u64;
    if n > total {
        return Err(odd(&format!(
            "lists {n} commits, more than the {total} it says there are"
        )));
    }
    if n < total {
        return Err(CommitsProblem::Stop(
            OwnerReason::CommitListShort,
            format!(
                "GitHub listed {n} of its {total} commits for PR head {head}, so the gate cannot \
                 read each one"
            ),
        ));
    }
    if total > 0 && !all.iter().any(|c| c.id == head) {
        return Err(odd("does not list the head itself"));
    }
    Ok(all)
}

/// A listed commit's id and its parents' ids, each a commit id; `None` when any cannot be read.
fn one(item: &Value) -> Option<Listed> {
    let id = |v: &Value| {
        v.get("sha")
            .and_then(Value::as_str)
            .filter(|s| is_commit(s))
            .map(str::to_string)
    };
    let parents = item
        .get("parents")?
        .as_array()?
        .iter()
        .map(id)
        .collect::<Option<Vec<_>>>()?;
    Some(Listed {
        id: id(item)?,
        parents,
    })
}

/// A read that failed with `e`: waited out when it is an outage.
fn read(what: String, e: &GhError) -> CommitsProblem {
    CommitsProblem::Read(ReadFail::of(what, e))
}

fn squashed(commit: &str, path: &str) -> Squashed {
    Squashed {
        commit: commit.to_string(),
        path: path.to_string(),
    }
}

/// The squashed changes `squashed` as a stop's detail or an event's text names them: at most 20,
/// each `<path> in <commit>`, the path escaped and at most 300 bytes.
pub fn squashed_names(squashed: &[Squashed]) -> String {
    let names: Vec<String> = squashed
        .iter()
        .map(|s| format!("{} in {}", shown(&s.path), shown(&s.commit)))
        .collect();
    named(&names, ", ")
}

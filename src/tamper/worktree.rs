//! The tamper check of an area's worktree (#92): what its sessions left there, before the next one
//! reads it.

#![deny(clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::disk::{Root, in_packages, worktree_entries};
use super::{
    Disk, Entry, LinkTarget, SUBMODULE, SYMLINK, TamperFailure, above_protected, commit_tree,
    differs, head_commit, is_commit, not_read, submodules_of, tree,
};
use crate::config::{BuildConfig, MergeMethod};
use crate::github::area::{area_branch, area_head};
use crate::github::history::{LINE_COMMITS, Line, merge_base, on_first_parent_line};
use crate::github::{Gh, GhError};
use crate::protected::Protected;

/// What an area's worktree is, when every protected file in it is the owner's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Worktree {
    /// There is none.
    Absent,
    /// Its protected files are those of the integration branch's newest commit.
    Current,
    /// Its protected files are those of the commit where the area's branch left the integration
    /// branch: the owner changed some there since.
    Behind,
}

/// The protected files of `area`'s worktree, `<worktrees>/<area branch>`, are as a whole those of
/// one of two commits, both read from GitHub: the integration branch's newest, or the merge base
/// of that branch and the area's. Anything else is the newest commit's differences; GitHub
/// failing once there are some is [`TamperFailure::Undecided`].
///
/// A session does start on a worktree that is [`Worktree::Behind`], so every commit that counts
/// must be the owner's. A session steers where its area branch points, and with it the merge base:
/// it could be a commit in which an earlier area changed a protected file and put it back in the
/// next, which the gate, seeing the net files only, merged. So the merge base counts only on the
/// integration branch's first-parent line ([`on_first_parent_line`]): the commits that branch
/// itself pointed at. With `merge_method = "rebase"` an area's single commits are on that line,
/// so there only the newest commit counts.
///
/// What is left: an area brought into the integration branch by hand with a rebase or a
/// fast-forward, or while `merge_method` was `rebase`, put its single commits on the line too.
///
/// The files are walked on disk as the checkout's are (untracked and ignored ones count), but for
/// folders named `node_modules` or `site-packages`, which are left out on both sides. For links
/// see [`compare`].
pub fn check_worktree(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    protected: &Protected,
    area: &str,
) -> Result<Worktree, TamperFailure> {
    let (repo, branch) = (cfg.repository.as_str(), cfg.integration_branch.as_str());
    let area_branch = area_branch(cfg, area);
    let root = match folder(&cfg.worktrees, &area_branch) {
        Ok(Some(root)) => root,
        Ok(None) => return Ok(Worktree::Absent),
        Err(why) => return Err(TamperFailure::Problems(vec![why])),
    };
    let (answer, newest_tree) = tree::branch_tree_read(gh, repo, branch).map_err(not_read)?;
    let against = |github: &BTreeMap<String, Entry>| {
        let disk =
            worktree_entries(&root, protected, &submodules_of(github)).map_err(|e| vec![e])?;
        compare(github, &disk, protected, branch)
    };
    let Err(problems) = against(&newest_tree) else {
        return Ok(Worktree::Current);
    };
    let undecided = |(e, waits): (String, bool)| TamperFailure::Undecided {
        why: format!(
            "the worktree {} differs from {branch}'s newest commit on GitHub, and whether it is \
             only behind could not be read: {e}. What differs: {}",
            root.display(),
            problems.join("; ")
        ),
        waits,
    };
    let failed = |what: &str, e: GhError| undecided((format!("{what}: {e}"), e.kind.waits()));
    // The newest commit's differences, and why no other commit counts.
    let changed = |why: String| {
        let mut all = problems.clone();
        all.push(why);
        Err(TamperFailure::Problems(all))
    };
    if cfg.gate.merge_method == MergeMethod::Rebase {
        return changed(format!(
            "only {branch}'s newest commit counts, since with [gate] merge_method = \"rebase\" \
             the areas' own commits are on {branch} too: if the worktree is only behind, bring \
             {branch} into it, or remove it"
        ));
    }
    let newest = head_commit(branch, &answer).map_err(|e| undecided((e, false)))?;
    let head = match area_head(gh, cfg, area) {
        Ok(Some(head)) if is_commit(&head) => head,
        Ok(Some(_)) => {
            let odd = format!("GitHub's answer for branch {area_branch} has no commit sha");
            return Err(undecided((odd, false)));
        }
        Ok(None) => {
            return changed(format!(
                "the area's branch {area_branch} is not on GitHub, so only {branch}'s newest \
                 commit counts: push the branch, or remove the worktree"
            ));
        }
        Err(e) => return Err(failed(&format!("cannot read branch {area_branch}"), e)),
    };
    // Both by their ids, so no tag of the same name can stand in for a branch.
    let base = match merge_base(gh, repo, &newest, &head) {
        Ok(base) => base,
        // Both commits were just read: GitHub's answer for two histories that never meet.
        Err(e) if e.status == Some(404) && !e.kind.waits() => {
            return changed(format!(
                "the area's branch {area_branch} has no commit in common with {branch}"
            ));
        }
        Err(e) => {
            let what = format!("cannot tell where {area_branch} left {branch}");
            return Err(failed(&what, e));
        }
    };
    if base == newest {
        return Err(TamperFailure::Problems(problems));
    }
    let line = on_first_parent_line(gh, repo, &base, &newest).map_err(|e| {
        failed(
            &format!("cannot tell where commit {base} stands on {branch}"),
            e,
        )
    })?;
    match line {
        Line::On => {}
        Line::Off => {
            return changed(format!(
                "the commit where {area_branch} left {branch}, {base}, does not count: {branch} \
                 itself never pointed at it, it came in with a merge"
            ));
        }
        Line::TooFar => {
            return changed(format!(
                "the worktree is too far behind {branch} to tell whether it is only behind: the \
                 commit where {area_branch} left it, {base}, was not reached in the \
                 {LINE_COMMITS} commits read"
            ));
        }
    }
    let older = commit_tree(gh, repo, &base).map_err(undecided)?;
    match against(&older) {
        Ok(()) => Ok(Worktree::Behind),
        Err(_) => Err(TamperFailure::Problems(problems)),
    }
}

/// The folder `<worktrees>/<area branch>`, whose name gives nested folders when it holds a `/`;
/// `None` when it, or one above it, is not there. The worktrees folder and each one below it must
/// be a real folder: a link is never followed.
fn folder(worktrees: &Path, area_branch: &str) -> Result<Option<PathBuf>, String> {
    if area_branch
        .split('/')
        .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(format!(
            "the area's branch {area_branch} does not name a folder in the worktrees folder"
        ));
    }
    let mut at = worktrees.to_path_buf();
    if !is_folder(&at)? {
        return Ok(None);
    }
    for part in area_branch.split('/') {
        at.push(part);
        if !is_folder(&at)? {
            return Ok(None);
        }
    }
    Ok(Some(at))
}

/// Whether the folder `path` is there; anything else of that name is an error.
fn is_folder(path: &Path) -> Result<bool, String> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => Ok(true),
        Ok(m) if m.is_symlink() => Err(format!("{} is a symbolic link", path.display())),
        Ok(_) => Err(format!("{} is not a folder", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// GitHub's entries of one commit against the worktree's, each difference one message, in path
/// order. At a protected path the two must be the same, links included. An unprotected file is the
/// area's work and is not looked at. An unprotected link is refused when it leads to a folder
/// outside the worktree, into a `.git` or to a protected path ([`LinkTarget`]), and one to a folder
/// when a protected path would lead through it ([`above_protected`]).
///
/// One exception: a link to a protected path that the commit compared holds too (`GEMINI.md ->
/// CLAUDE.md`) is the repository's own, and what it leads to is compared where it lies.
fn compare(
    github: &BTreeMap<String, Entry>,
    disk: &Disk,
    protected: &Protected,
    branch: &str,
) -> Result<(), Vec<String>> {
    let paths: BTreeSet<&String> = github.keys().chain(disk.entries.keys()).collect();
    let mut errors = Vec::new();
    for path in paths {
        let d = disk.entries.get(path);
        // What the walk leaves out is not missing.
        let g = github.get(path).filter(|g| !left_out(path, g));
        if protected.matches(path).is_some() {
            errors.extend(differs(path, g, d, branch, Root::Worktree));
        } else if d.is_some_and(|d| d.mode == SYMLINK) {
            let why = match disk.links.get(path) {
                Some(LinkTarget::Harmless | LinkTarget::RegularFile) => None,
                Some(LinkTarget::Folder) => above_protected(protected, path),
                Some(LinkTarget::Protected(why)) => {
                    above_protected(protected, path).or_else(|| (g != d).then(|| why.clone()))
                }
                Some(LinkTarget::FolderRefused(why) | LinkTarget::Refused(why)) => {
                    Some(why.clone())
                }
                None => Some("its target was not followed".to_string()),
            };
            errors.extend(why.map(|why| format!("{path} is a symbolic link, and {why}")));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Whether the walk of a worktree leaves out GitHub's `entry` at `path`: it lies in a folder of
/// installed packages, or is a submodule that is one.
fn left_out(path: &str, entry: &Entry) -> bool {
    let folders = match path.rsplit_once('/') {
        _ if entry.mode == SUBMODULE => path,
        Some((folders, _)) => folders,
        None => "",
    };
    in_packages(folders)
}

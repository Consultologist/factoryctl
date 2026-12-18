//! The tamper check of an area's worktree (#92): what its sessions left there, before the next one
//! reads it.

#![deny(clippy::indexing_slicing)]

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::disk::{Root, passed_over, worktree_entries};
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
/// How far back the worktree may be is bounded by `since`, the integration branch's newest commit
/// that the driver records before the area's first session (final review, I1): the session that
/// creates the area's branch chooses the commit it starts from, and a normal push of a branch made
/// from an older commit on the line would otherwise put every later session of the area on the
/// owner's older files. So the merge base counts only when it is `since` or comes after it on the
/// line; an older one stops, naming both. `None` (an area with no record yet) is bounded by the
/// [`LINE_COMMITS`] read alone.
///
/// What is left: an area brought into the integration branch by hand with a rebase or a
/// fast-forward, or while `merge_method` was `rebase`, put its single commits on the line too. And
/// a worktree may still be behind by what the owner brought into the integration branch since the
/// area's first session: its own older files, with a line in the session's log.
///
/// The files are walked on disk as the checkout's are (untracked and ignored ones count), but for
/// folders of installed packages, passed over on both sides ([`passed_over`]), and fifos, sockets
/// and devices at unprotected paths. For links see [`compare`].
pub fn check_worktree(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    protected: &Protected,
    area: &str,
    since: Option<&str>,
) -> Result<Worktree, TamperFailure> {
    let (repo, branch) = (cfg.repository.as_str(), cfg.integration_branch.as_str());
    let area_branch = area_branch(cfg, area);
    let root = match folder(&cfg.worktrees, &area_branch) {
        Ok(Some(root)) => root,
        Ok(None) => return Ok(Worktree::Absent),
        Err(why) => return Err(TamperFailure::Problems(vec![why])),
    };
    let (answer, newest_tree) = tree::branch_tree_read(gh, repo, branch).map_err(not_read)?;
    // The base branch's newest files, read when a link first needs them.
    let base_tree: OnceCell<BTreeMap<String, Entry>> = OnceCell::new();
    let on_base = |path: &str, link: &Entry| {
        let files = match base_tree.get() {
            Some(files) => files,
            None => {
                let (_, files) = tree::branch_tree_read(gh, repo, &cfg.base_branch)?;
                base_tree.get_or_init(|| files)
            }
        };
        Ok(files.get(path) == Some(link))
    };
    let against = |github: &BTreeMap<String, Entry>| match worktree_entries(
        &root,
        protected,
        &submodules_of(github),
    ) {
        Ok(disk) => compare(github, &disk, protected, cfg, &on_base),
        Err(e) => Ok(Err(vec![e])),
    };
    let first =
        against(&newest_tree).map_err(|(why, waits)| TamperFailure::Undecided { why, waits })?;
    let Err(problems) = first else {
        return Ok(Worktree::Current);
    };
    let undecided = |(e, waits): (String, bool)| TamperFailure::Undecided {
        why: format!(
            "the worktree differs from {branch}'s newest commit on GitHub, and whether it is \
             only behind could not be read: {e}. What differs: {}",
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
    if let Some(since) = since.filter(|since| *since != base) {
        let at_or_after = on_first_parent_line(gh, repo, since, &base).map_err(|e| {
            failed(
                &format!(
                    "cannot tell whether commit {base} comes after commit {since} on {branch}"
                ),
                e,
            )
        })?;
        let older = match at_or_after {
            Line::On => None,
            Line::Off => Some("it is older"),
            Line::TooFar => {
                Some("whether it is older could not be told within the commits read from it")
            }
        };
        if let Some(older) = older {
            return changed(format!(
                "the commit where {area_branch} left {branch}, {base}, does not count: {older} \
                 than {since}, {branch}'s newest commit when the area's first session started, \
                 and a worktree may be behind only as far as that. Rebase {area_branch} onto \
                 {branch}, or delete it and its worktree"
            ));
        }
    }
    let older = commit_tree(gh, repo, &base).map_err(undecided)?;
    match against(&older).map_err(undecided)? {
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

/// Whether the base branch's newest commit holds this link at this path, or why that could not be
/// read and whether it is waited out.
type OnBase<'a> = &'a dyn Fn(&str, &Entry) -> Result<bool, (String, bool)>;

/// GitHub's entries of one commit against the worktree's, each difference one message, in path
/// order. At a protected path the two must be the same, links included. An unprotected file is the
/// area's work and is not looked at.
///
/// An unprotected link is judged by where it leads ([`LinkTarget`]), and one to a folder also by
/// whether a protected path would lead through it ([`above_protected`]). One that is refused still
/// passes when the commit compared holds the same link, mode and target, and:
/// - it leads to a path that is compared where it lies (`GEMINI.md -> CLAUDE.md`); or
/// - the base branch's newest commit holds it too (`on_base`). The integration branch alone is no
///   proof that a link is the owner's: it also holds what areas merged, and the gate does not look
///   at links.
///
/// The outer error is a failed read of the base branch, which is asked about such links only; it
/// names the differences found before that link too.
fn compare(
    github: &BTreeMap<String, Entry>,
    disk: &Disk,
    protected: &Protected,
    cfg: &BuildConfig,
    on_base: OnBase,
) -> Result<Result<(), Vec<String>>, (String, bool)> {
    let (branch, base) = (&cfg.integration_branch, &cfg.base_branch);
    let paths: BTreeSet<&String> = github.keys().chain(disk.entries.keys()).collect();
    let mut errors = Vec::new();
    for path in paths {
        let d = disk.entries.get(path);
        // What the walk passes over is not missing.
        let g = github
            .get(path)
            .filter(|g| !passed_over(protected, folder_of(path, g)));
        if protected.matches(path).is_some() {
            errors.extend(differs(path, g, d, branch, Root::Worktree));
            continue;
        }
        let Some(link) = d.filter(|d| d.mode == SYMLINK) else {
            continue;
        };
        let committed = g == d;
        let why = match disk.links.get(path) {
            Some(LinkTarget::Harmless | LinkTarget::RegularFile) => continue,
            Some(LinkTarget::Folder) => match above_protected(protected, path) {
                Some(why) => why,
                None => continue,
            },
            // What would be read below such a link is compared nowhere.
            Some(LinkTarget::Compared(why)) => match above_protected(protected, path) {
                Some(above) => above,
                None if committed => continue,
                None => why.clone(),
            },
            Some(LinkTarget::FolderRefused(why) | LinkTarget::Refused(why)) => why.clone(),
            None => "its target was not followed".to_string(),
        };
        let mut error = format!("{path} is a symbolic link, and {why}");
        if committed {
            let held = on_base(path, link).map_err(|(e, waits)| {
                // What was found before this link is kept.
                let mut all = errors.clone();
                all.push(format!(
                    "{error}; whether it is {base}'s own could not be read: {e}"
                ));
                (all.join("; "), waits)
            })?;
            if held {
                continue;
            }
            error.push_str(&format!(
                "; {branch} has the same link, but it is not in {base}, so an area may have \
                 brought it"
            ));
        }
        errors.push(error);
    }
    Ok(if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    })
}

/// The folder that GitHub's `entry` at `path` lies in; a submodule is a folder itself.
fn folder_of<'a>(path: &'a str, entry: &Entry) -> &'a str {
    if entry.mode == SUBMODULE {
        return path;
    }
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

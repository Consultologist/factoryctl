//! Submodule pins (0.3.0, #65, #66): the gate's last check before a merge, and the record of the pins
//! a merge moved.
//!
//! The gate compares the submodule entries (mode `160000`) of the pull request's head with those of
//! its merge base with the integration branch, from GitHub's trees, and `.gitmodules` at both. A
//! submodule is checked when its pin changed, or when its address or path in `.gitmodules` changed
//! with the pin unchanged (R6). For each: its repository, from `.gitmodules` at the head, must be one
//! of `[content_repositories]`; the new commit must be on that repository's branch of the build's
//! integration branch's name, told by that branch's newest commit's id, never its name (R9); the old
//! commit must be an ancestor of the new one (a new submodule has none). Where the integration
//! branch's own `.gitmodules` gives the submodule another address, that repository is checked the same
//! way. A removed or moved submodule, an address of a form not understood, and anything that cannot
//! be told, stops for the owner (`submodule_pin`); a GitHub read that fails is read again, and an
//! outage waited out, as every read of the gate is.
//!
//! Paths and addresses are names, not file content: they are shown escaped, at most 300 bytes.

#![deny(clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::config::BuildConfig;
use crate::github::history::{Place, merge_base, place_on};
use crate::github::{Gh, GhError, Method, base64_decode, enc};
use crate::service::shown;
use crate::tamper::{Entry, SUBMODULE, SYMLINK, commit_tree, git_blob_sha, head_commit, is_commit};

pub use crate::events::Pin;

use super::run::ReadFail;

/// Why the pins do not let a merge through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinProblem {
    /// A pin the gate does not accept, or cannot tell: the owner is needed. The text names the
    /// path and both commits.
    Stop(String),
    /// A read that failed: read again at the next poll; an outage is waited out.
    Read(ReadFail),
    /// A tree GitHub cut short (`truncated`): the owner is needed (`commit_list_short`, final
    /// review M2); the text says which.
    Short(String),
}

/// The pins the pull request at `head` moves, each checked; `Err` when one may not merge. With no
/// submodule and no `.gitmodules` changed, only the merge base and the two trees are read.
pub fn moved_pins(gh: &dyn Gh, cfg: &BuildConfig, head: &str) -> Result<Vec<Pin>, PinProblem> {
    let branch = &cfg.integration_branch;
    let base = merge_base(gh, &cfg.repository, branch, head).map_err(|e| {
        read(
            format!("reading the merge base of {head} and {branch}, for its submodule pins"),
            &e,
        )
    })?;
    let pins = listed(gh, cfg, &base, head)?;
    if pins.is_empty() {
        return Ok(pins);
    }
    let theirs = integration_modules(gh, cfg)?;
    for pin in &pins {
        check(gh, cfg, pin)?;
        // The merge keeps the integration branch's address when only it changed one: that
        // repository must hold the pin too.
        let Some(address) = theirs.get(&pin.path) else {
            continue;
        };
        let on_branch = |why: &str| {
            stop(
                &pin.path,
                &pin.from,
                &pin.to,
                &format!("{why} (the address .gitmodules gives it on the integration branch)"),
            )
        };
        let Some(other) = repository_of(address, &cfg.repository) else {
            return Err(on_branch(&format!(
                "its address {} is not of a form the gate understands",
                shown(address)
            )));
        };
        let other = listed_spelling(cfg, other);
        if other != pin.repository {
            let theirs = Pin {
                repository: other,
                ..pin.clone()
            };
            check(gh, cfg, &theirs).map_err(|p| match p {
                PinProblem::Stop(t) => PinProblem::Stop(format!(
                    "{t} (the address .gitmodules gives it on the integration branch)"
                )),
                read => read,
            })?;
        }
    }
    Ok(pins)
}

/// What was read of a merge's pins for `area_built`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPins {
    /// The pins it moved; empty when none did, or when either flag is set.
    pub pins: Vec<Pin>,
    /// They could not be read.
    pub unknown: bool,
    /// They were read and do not pass the gate's rules (a removed or moved submodule, an address
    /// of another form, a `.gitmodules` the gate does not read).
    pub refused: bool,
}

/// The pins the merge `merge_sha` of the head `head` moved, for `area_built`, recorded as they are,
/// never checked. They are listed from `head` against its merge base with the merge commit's first
/// parent: for a merge or a squash that parent is the integration branch before the merge; for a
/// rebase of several commits it is the second-last rebased commit, whose merge base with `head` is
/// the same commit, since the rebased commits are copies, not `head`'s own.
pub fn merged_pins(gh: &dyn Gh, cfg: &BuildConfig, merge_sha: &str, head: &str) -> MergedPins {
    let unknown = MergedPins {
        pins: Vec::new(),
        unknown: true,
        refused: false,
    };
    let repo = &cfg.repository;
    let Ok(commit) = gh.call(
        Method::Get,
        &format!("repos/{repo}/git/commits/{}", enc(merge_sha)),
        &[],
    ) else {
        return unknown;
    };
    let Some(parent) = commit
        .pointer("/parents/0/sha")
        .and_then(Value::as_str)
        .filter(|s| is_commit(s))
    else {
        return unknown;
    };
    let Ok(base) = merge_base(gh, repo, parent, head) else {
        return unknown;
    };
    match listed(gh, cfg, &base, head) {
        Ok(pins) => MergedPins {
            pins,
            unknown: false,
            refused: false,
        },
        Err(PinProblem::Stop(_)) => MergedPins {
            pins: Vec::new(),
            unknown: false,
            refused: true,
        },
        // A tree cut short: which pins it moved is not known.
        Err(PinProblem::Read(_) | PinProblem::Short(_)) => unknown,
    }
}

/// A read that failed with `e`: waited out when it is an outage.
fn read(what: String, e: &GhError) -> PinProblem {
    PinProblem::Read(ReadFail::of(what, e))
}

/// A tree that could not be read: waited out when it is an outage, otherwise (an answer that
/// cannot be used, a truncated tree) never "nothing moved".
fn tree(gh: &dyn Gh, repo: &str, commit: &str) -> Result<BTreeMap<String, Entry>, PinProblem> {
    commit_tree(gh, repo, commit).map_err(|(text, waits)| {
        if text.contains(crate::tamper::TRUNCATED) {
            match super::commits::tree_cut_short(&format!("{commit}, for the submodule pins")) {
                super::commits::CommitsProblem::Stop(_, text) => PinProblem::Short(text),
                super::commits::CommitsProblem::Read(read) => PinProblem::Read(read),
            }
        } else {
            PinProblem::Read(ReadFail {
                text: format!("reading the submodule pins: {text}"),
                waits,
            })
        }
    })
}

/// The submodule's commit in `entry`, when it is a submodule.
fn pinned(entry: Option<&Entry>) -> Option<&str> {
    entry
        .filter(|e| e.mode == SUBMODULE)
        .map(|e| e.sha.as_str())
}

/// A listed repository's own spelling in the config, for `repository` in any letter case: GitHub's
/// names are the same whatever their case.
fn listed_spelling(cfg: &BuildConfig, repository: String) -> String {
    cfg.content_repositories
        .iter()
        .map(|(r, _)| r)
        .find(|r| r.eq_ignore_ascii_case(&repository))
        .cloned()
        .unwrap_or(repository)
}

/// One submodule to check: its path, its pin before (`None` for a new one) and now.
type Touched = (String, Option<String>, String);

/// Every submodule between the trees of `base` and `head` whose pin changed, or whose address or
/// path in `.gitmodules` changed with the pin unchanged, with its repository from `.gitmodules` at
/// `head`; a removed or moved one, or one whose repository cannot be told, stops.
fn listed(gh: &dyn Gh, cfg: &BuildConfig, base: &str, head: &str) -> Result<Vec<Pin>, PinProblem> {
    let repo = &cfg.repository;
    let before = tree(gh, repo, base)?;
    let after = tree(gh, repo, head)?;
    let mut touched: BTreeMap<String, (Option<String>, String)> = BTreeMap::new();
    let paths: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for path in paths {
        let (from, to) = (pinned(before.get(path)), pinned(after.get(path)));
        match (from, to) {
            (Some(f), None) => {
                return Err(PinProblem::Stop(format!(
                    "submodule {} was removed (its pin was {}), or moved elsewhere; the gate merges \
                     no removal or move of a submodule",
                    shown(path),
                    shown(f)
                )));
            }
            (from, Some(t)) if from != Some(t) => {
                touched.insert(path.clone(), (from.map(str::to_string), t.to_string()));
            }
            _ => {}
        }
    }
    let modules_changed = before.get(GITMODULES) != after.get(GITMODULES);
    if touched.is_empty() && !modules_changed {
        return Ok(Vec::new());
    }
    let first = |touched: &BTreeMap<String, (Option<String>, String)>, why: String| match touched
        .iter()
        .next()
    {
        Some((path, (from, to))) => stop(path, from, to, &why),
        None => PinProblem::Stop(why),
    };
    let now = gitmodules(gh, repo, &after, head).map_err(|p| match p {
        PinProblem::Stop(why) => first(&touched, why),
        read => read,
    })?;
    if modules_changed {
        // The base's addresses; one that the gate cannot read leaves every submodule to check.
        let then = match gitmodules(gh, repo, &before, base) {
            Ok(m) => Some(m.unwrap_or_default()),
            Err(PinProblem::Stop(_)) => None,
            Err(read) => return Err(read),
        };
        let now_map = now.clone().unwrap_or_default();
        for (path, entry) in &after {
            if entry.mode != SUBMODULE || touched.contains_key(path) {
                continue;
            }
            let same = then
                .as_ref()
                .is_some_and(|then| then.get(path) == now_map.get(path));
            if !same {
                touched.insert(path.clone(), (Some(entry.sha.clone()), entry.sha.clone()));
            }
        }
    }
    if touched.is_empty() {
        return Ok(Vec::new());
    }
    let moved: Vec<Touched> = touched
        .into_iter()
        .map(|(path, (from, to))| (path, from, to))
        .collect();
    for (path, from, to) in &moved {
        for commit in from.iter().chain(std::iter::once(to)) {
            if !is_commit(commit) {
                return Err(stop(path, from, to, "a pin is not a commit id"));
            }
        }
    }
    let at = shown(head);
    let Some(modules) = now else {
        return Err(match moved.first() {
            Some((path, from, to)) => stop(
                path,
                from,
                to,
                &format!("there is no .gitmodules at {at}, so its repository cannot be told"),
            ),
            None => PinProblem::Stop(format!("there is no .gitmodules at {at}")),
        });
    };
    moved
        .into_iter()
        .map(|(path, from, to)| {
            let address = modules.get(&path).ok_or_else(|| {
                stop(
                    &path,
                    &from,
                    &to,
                    &format!(".gitmodules at {at} names no submodule at this path"),
                )
            })?;
            let repository = repository_of(address, repo).ok_or_else(|| {
                stop(
                    &path,
                    &from,
                    &to,
                    &format!(
                        "its address in .gitmodules, {}, is not of a form the gate understands \
                         (https://github.com/<owner>/<name>, git@github.com:<owner>/<name>, \
                         ssh://git@github.com/<owner>/<name> or ../<name>, with or without .git)",
                        shown(address)
                    ),
                )
            })?;
            Ok(Pin {
                path,
                repository: listed_spelling(cfg, repository),
                from,
                to,
            })
        })
        .collect()
}

const GITMODULES: &str = ".gitmodules";

/// The stop for the submodule at `path` moved from `from` to `to`: `why`.
fn stop(path: &str, from: &Option<String>, to: &str, why: &str) -> PinProblem {
    let from = match from {
        Some(f) if f == to => format!(
            "{} (its pin unchanged, its .gitmodules entry changed)",
            shown(f)
        ),
        Some(f) => shown(f),
        None => "nothing (a new submodule)".to_string(),
    };
    PinProblem::Stop(format!(
        "submodule {} moved from {from} to {}: {why}",
        shown(path),
        shown(to)
    ))
}

/// `.gitmodules` in `files`, the tree of `on`, as submodule path → address; `None` when there is
/// none. Not a plain file, not readable, or not read as git reads it: a stop (its text names
/// `.gitmodules`, never a path); a GitHub read that fails is a read failure.
fn gitmodules(
    gh: &dyn Gh,
    repo: &str,
    files: &BTreeMap<String, Entry>,
    on: &str,
) -> Result<Option<BTreeMap<String, String>>, PinProblem> {
    let at = shown(on);
    let not_plain = |what: &str| {
        PinProblem::Stop(format!(
            ".gitmodules at {at} is {what}; it must be a plain file"
        ))
    };
    let Some(entry) = files.get(GITMODULES) else {
        if files.keys().any(|f| f.starts_with(".gitmodules/")) {
            return Err(not_plain("a folder"));
        }
        return Ok(None);
    };
    match entry.mode.as_str() {
        "100644" | "100755" => {}
        SYMLINK => return Err(not_plain("a symbolic link")),
        SUBMODULE => return Err(not_plain("a submodule")),
        other => return Err(not_plain(&format!("of the unknown mode {}", shown(other)))),
    }
    let blob = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/git/blobs/{}", enc(&entry.sha)),
            &[],
        )
        .map_err(|e| read(format!("reading .gitmodules at {at}"), &e))?;
    let bytes = (blob.get("encoding").and_then(Value::as_str) == Some("base64"))
        .then(|| blob.get("content").and_then(Value::as_str))
        .flatten()
        .and_then(base64_decode)
        .ok_or_else(|| {
            PinProblem::Stop(format!(
                "GitHub gave no readable content for .gitmodules at {at}"
            ))
        })?;
    if git_blob_sha(&bytes) != entry.sha {
        return Err(PinProblem::Stop(format!(
            "what GitHub gave for .gitmodules at {at} is not the file its tree names"
        )));
    }
    parse_gitmodules(&bytes).map(Some).map_err(|why| {
        PinProblem::Stop(format!(
            ".gitmodules at {at} cannot be read as git reads it: {why}"
        ))
    })
}

/// The integration branch's own `.gitmodules`, read at its newest commit: path → address, empty when
/// it has none.
fn integration_modules(
    gh: &dyn Gh,
    cfg: &BuildConfig,
) -> Result<BTreeMap<String, String>, PinProblem> {
    let (repo, branch) = (&cfg.repository, &cfg.integration_branch);
    let answer = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/branches/{}", enc(branch)),
            &[],
        )
        .map_err(|e| read(format!("reading branch {branch}, for its .gitmodules"), &e))?;
    let newest = head_commit(branch, &answer).map_err(|t| PinProblem::Read(ReadFail::other(t)))?;
    let files = tree(gh, repo, &newest)?;
    Ok(gitmodules(gh, repo, &files, branch)?.unwrap_or_default())
}

/// The submodule paths and their addresses in `.gitmodules`, read strictly: anything git could read
/// another way (a quoted or escaped value, a continued line, a key on a section's line, an
/// old-style section, two values for one key, two submodules at one path, a path with no address)
/// is an error, never a guess.
pub(crate) fn parse_gitmodules(bytes: &[u8]) -> Result<BTreeMap<String, String>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "it is not UTF-8".to_string())?;
    // Per submodule name: its path and its address.
    let mut by_name: BTreeMap<String, (Option<String>, Option<String>)> = BTreeMap::new();
    let mut current: Option<String> = None;
    for (n, raw) in text.lines().enumerate() {
        let line_no = n + 1;
        let line = git_trim(raw);
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.contains('\\') || (line.contains('"') && !line.starts_with('[')) {
            return Err(format!("line {line_no} holds a quote or a backslash"));
        }
        if let Some(rest) = line.strip_prefix('[') {
            current = Some(section(rest, line_no)?).flatten();
            if let Some(name) = &current {
                by_name.entry(name.clone()).or_default();
            }
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some((k, v)) => (git_trim(k), uncomment(v)),
            None => (uncomment(line), ""),
        };
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(format!("line {line_no} is not a key and a value"));
        }
        let Some(name) = &current else {
            continue;
        };
        let slot = match key.to_ascii_lowercase().as_str() {
            "path" => 0,
            "url" => 1,
            _ => continue,
        };
        if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!(
                "line {line_no}'s {key} is empty or holds a space or a control character"
            ));
        }
        let entry = by_name.entry(name.clone()).or_default();
        let field = if slot == 0 {
            &mut entry.0
        } else {
            &mut entry.1
        };
        if field.is_some() {
            return Err(format!(
                "submodule {} has two values for {key}",
                shown(name)
            ));
        }
        *field = Some(value.to_string());
    }
    let mut by_path = BTreeMap::new();
    for (name, (path, url)) in by_name {
        let Some(path) = path else {
            continue;
        };
        let Some(url) = url else {
            return Err(format!("submodule {} has a path but no url", shown(&name)));
        };
        if by_path.insert(path.clone(), url).is_some() {
            return Err(format!("two submodules have the path {}", shown(&path)));
        }
    }
    Ok(by_path)
}

/// The submodule name of a section's line after its `[`: `Some(name)` for `[submodule "name"]`,
/// `None` for another section; an error for anything else, a key after the `]` included.
fn section(rest: &str, line_no: usize) -> Result<Option<String>, String> {
    let bad = || format!("line {line_no} is not a section git and the gate read alike");
    let (inside, after) = rest.split_once(']').ok_or_else(bad)?;
    let after = git_trim(after);
    if !(after.is_empty() || after.starts_with('#') || after.starts_with(';')) {
        return Err(bad());
    }
    let is_submodule = inside
        .get(..9)
        .is_some_and(|s| s.eq_ignore_ascii_case("submodule"));
    if !is_submodule {
        // Another section: its keys are not read.
        return Ok(None);
    }
    let name = inside
        .get(9..)
        .and_then(|s| s.strip_prefix([' ', '\t']))
        .map(|s| s.trim_start_matches([' ', '\t']))
        .and_then(|s| s.strip_prefix('"'))
        .and_then(|s| s.strip_suffix('"'))
        .filter(|n| !n.is_empty() && !n.contains('"') && !n.chars().any(char::is_control))
        .ok_or_else(bad)?;
    Ok(Some(name.to_string()))
}

/// A value without a comment after it (`#` or `;`, as git reads an unquoted value), trimmed.
fn uncomment(v: &str) -> &str {
    git_trim(v.split(['#', ';']).next().unwrap_or(""))
}

/// `s` without the space, tab and carriage return git's config reader trims; any other whitespace
/// stays, and the key and value checks refuse it.
fn git_trim(s: &str) -> &str {
    s.trim_matches([' ', '\t', '\r'])
}

/// The repository (`owner/name`) an address in `.gitmodules` names, of the build's repository
/// `build` for `../<name>`; `None` for any form not understood.
pub(crate) fn repository_of(address: &str, build: &str) -> Option<String> {
    let owner_name = if let Some(name) = address.strip_prefix("../") {
        let owner = build.split_once('/')?.0;
        format!("{owner}/{}", without_git(name)?)
    } else {
        let rest = [
            "https://github.com/",
            "git@github.com:",
            "ssh://git@github.com/",
        ]
        .iter()
        .find_map(|p| address.strip_prefix(p))?;
        let (owner, name) = rest.split_once('/')?;
        format!("{owner}/{}", without_git(name)?)
    };
    let (owner, name) = owner_name.split_once('/')?;
    (word(owner) && word(name)).then_some(owner_name)
}

/// `name` without a final `.git`.
fn without_git(name: &str) -> Option<&str> {
    Some(name.strip_suffix(".git").unwrap_or(name))
}

/// A GitHub owner's or repository's name: letters, digits, `.`, `_` and `-`, not `.` or `..`.
fn word(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The checks of one pin: its repository is listed, its new commit is on that repository's
/// integration branch (told by the branch's newest commit's id, read first, never by its name), and
/// its old commit is an ancestor of the new one. A read that fails keeps its kind.
fn check(gh: &dyn Gh, cfg: &BuildConfig, pin: &Pin) -> Result<(), PinProblem> {
    let (path, from, to, content) = (&pin.path, &pin.from, &pin.to, &pin.repository);
    let branch = &cfg.integration_branch;
    if !cfg.content_repositories.iter().any(|(r, _)| r == content) {
        return Err(stop(
            path,
            from,
            to,
            &format!("{} is not one of [content_repositories]", shown(content)),
        ));
    }
    let failed =
        |what: &str, e: &GhError| read(format!("{what}, for submodule {}", shown(path)), e);
    let missing = |e: &GhError| e.status == Some(404) && !e.kind.waits();
    let newest = match gh.call(
        Method::Get,
        &format!("repos/{content}/branches/{}", enc(branch)),
        &[],
    ) {
        Ok(answer) => head_commit(branch, &answer)
            .map_err(|t| PinProblem::Read(ReadFail::other(format!("{t}, in {content}"))))?,
        Err(e) if missing(&e) => {
            return Err(stop(
                path,
                from,
                to,
                &format!("{content} has no branch {branch}"),
            ));
        }
        Err(e) => return Err(failed(&format!("reading {content}'s branch {branch}"), &e)),
    };
    match place_on(gh, content, to, &newest) {
        Ok(Place::Same | Place::Behind) => {}
        Ok(Place::NotOn) => {
            let why = match gh.call(
                Method::Get,
                &format!("repos/{content}/git/commits/{}", enc(to)),
                &[],
            ) {
                Err(e) if missing(&e) => format!("GitHub does not have commit {to} in {content}"),
                Err(e) => return Err(failed(&format!("reading commit {to} in {content}"), &e)),
                Ok(_) => format!(
                    "{to} is not on {content}'s branch {branch} (at {newest}; it is on another \
                     branch only, or ahead of it)"
                ),
            };
            return Err(stop(path, from, to, &why));
        }
        Err(e) => {
            return Err(failed(
                &format!("comparing {to} with {content}'s branch {branch} at {newest}"),
                &e,
            ));
        }
    }
    let Some(from) = from else {
        return Ok(());
    };
    if from == to {
        // Its `.gitmodules` entry changed, not its pin: nothing to go back from.
        return Ok(());
    }
    match place_on(gh, content, from, to) {
        Ok(Place::Behind) => Ok(()),
        // Moved and the same: not possible; never taken for "forward".
        Ok(Place::Same) => Err(stop(path, &pin.from, to, "the two commits are the same")),
        Ok(Place::NotOn) => {
            let older = match place_on(gh, content, to, from) {
                Ok(p) => p == Place::Behind,
                Err(e) => {
                    return Err(failed(
                        &format!("comparing {to} with {from} in {content}"),
                        &e,
                    ));
                }
            };
            let why = if older {
                format!("{to} is older than {from}, the pin it replaces")
            } else {
                format!("{from} is not an ancestor of {to}")
            };
            Err(stop(path, &pin.from, to, &why))
        }
        Err(e) => Err(failed(
            &format!("comparing {from} with {to} in {content}"),
            &e,
        )),
    }
}

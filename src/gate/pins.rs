//! Submodule pins (0.3.0, #65, #66): the gate's last check before a merge, and the record of the pins
//! a merge moved.
//!
//! The gate compares the submodule entries (mode `160000`) of the pull request's head with those of
//! its merge base with the integration branch, from GitHub's trees. For each that changed: its
//! repository, from `.gitmodules` at the head, must be one of `[content_repositories]`; the new
//! commit must be on that repository's branch of the build's integration branch's name; the old
//! commit must be an ancestor of the new one (a new submodule has none). A removed submodule, an
//! address of a form not understood, and anything that cannot be read or told, stops for the owner
//! (`submodule_pin`); a GitHub outage is waited out as every read of the gate is.
//!
//! Paths and addresses are names, not file content: they are shown escaped, at most 300 bytes.

#![deny(clippy::indexing_slicing)]

use std::collections::BTreeMap;

use serde_json::Value;

use crate::config::BuildConfig;
use crate::github::history::{Place, merge_base, place_on};
use crate::github::{Gh, GhError, Method, enc};
use crate::service::shown;
use crate::tamper::{Entry, NotRead, SUBMODULE, commit_tree, file_in, is_commit};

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
}

impl PinProblem {
    /// The text, whichever it is.
    fn text(&self) -> &str {
        match self {
            PinProblem::Stop(t) => t,
            PinProblem::Read(r) => &r.text,
        }
    }
}

/// The pins the pull request at `head` moves, each checked; `Err` when one may not merge. With no
/// submodule changed, only the merge base and the two trees are read.
pub fn moved_pins(gh: &dyn Gh, cfg: &BuildConfig, head: &str) -> Result<Vec<Pin>, PinProblem> {
    let branch = &cfg.integration_branch;
    let base = merge_base(gh, &cfg.repository, branch, head).map_err(|e| {
        read(
            format!("reading the merge base of {head} and {branch}, for its submodule pins"),
            &e,
        )
    })?;
    let pins = listed(gh, cfg, &base, head)?;
    for pin in &pins {
        check(gh, cfg, pin)?;
    }
    Ok(pins)
}

/// The pins the merge `merge_sha` of the head `head` moved, for `area_built`: from the merge
/// commit's first parent (the integration branch before it, whatever the merge method) and `head`,
/// recorded as they are, never checked. `true` when they could not be read: the list is then empty
/// without meaning that none moved.
pub fn merged_pins(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    merge_sha: &str,
    head: &str,
) -> (Vec<Pin>, bool) {
    let reading = || -> Result<Vec<Pin>, String> {
        let repo = &cfg.repository;
        let commit = gh
            .call(
                Method::Get,
                &format!("repos/{repo}/git/commits/{}", enc(merge_sha)),
                &[],
            )
            .map_err(|e| format!("reading merge commit {merge_sha}: {e}"))?;
        let parent = commit
            .pointer("/parents/0/sha")
            .and_then(Value::as_str)
            .filter(|s| is_commit(s))
            .ok_or_else(|| format!("GitHub's answer for merge commit {merge_sha} has no parent"))?;
        let base = merge_base(gh, repo, parent, head)
            .map_err(|e| format!("reading the merge base of {parent} and {head}: {e}"))?;
        listed(gh, cfg, &base, head).map_err(|p| p.text().to_string())
    };
    match reading() {
        Ok(pins) => (pins, false),
        Err(_) => (Vec::new(), true),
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
        PinProblem::Read(ReadFail {
            text: format!("reading the submodule pins: {text}"),
            waits,
        })
    })
}

/// The submodule's commit in `entry`, when it is a submodule.
fn pinned(entry: Option<&Entry>) -> Option<&str> {
    entry
        .filter(|e| e.mode == SUBMODULE)
        .map(|e| e.sha.as_str())
}

/// Every submodule changed between the trees of `base` and `head`, with its repository from
/// `.gitmodules` at `head`; a removed one, or one whose repository cannot be told, stops.
fn listed(gh: &dyn Gh, cfg: &BuildConfig, base: &str, head: &str) -> Result<Vec<Pin>, PinProblem> {
    let repo = &cfg.repository;
    let before = tree(gh, repo, base)?;
    let after = tree(gh, repo, head)?;
    let mut moved: Vec<(String, Option<String>, String)> = Vec::new();
    let paths: std::collections::BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for path in paths {
        let (from, to) = (pinned(before.get(path)), pinned(after.get(path)));
        match (from, to) {
            (Some(f), None) => {
                return Err(PinProblem::Stop(format!(
                    "submodule {} was removed (its pin was {}); the gate merges no removal of a \
                     submodule",
                    shown(path),
                    shown(f)
                )));
            }
            (from, Some(t)) if from != Some(t) => {
                moved.push((path.clone(), from.map(str::to_string), t.to_string()));
            }
            _ => {}
        }
    }
    if moved.is_empty() {
        return Ok(Vec::new());
    }
    for (path, from, to) in &moved {
        for commit in from.iter().chain(std::iter::once(to)) {
            if !is_commit(commit) {
                return Err(stop(path, from, to, "a pin is not a commit id"));
            }
        }
    }
    let modules = gitmodules(gh, repo, &after, head, &moved)?;
    moved
        .into_iter()
        .map(|(path, from, to)| {
            let address = modules.get(&path).ok_or_else(|| {
                stop(
                    &path,
                    &from,
                    &to,
                    &format!(
                        ".gitmodules at {} names no submodule at this path",
                        shown(head)
                    ),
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
            // The config's own spelling of a listed repository: GitHub's names are the same
            // whatever their letter case.
            let repository = cfg
                .content_repositories
                .iter()
                .map(|(r, _)| r)
                .find(|r| r.eq_ignore_ascii_case(&repository))
                .cloned()
                .unwrap_or(repository);
            Ok(Pin {
                path,
                repository,
                from,
                to,
            })
        })
        .collect()
}

/// The stop for the submodule at `path` moved from `from` to `to`: `why`.
fn stop(path: &str, from: &Option<String>, to: &str, why: &str) -> PinProblem {
    let from = match from {
        Some(f) => shown(f),
        None => "nothing (a new submodule)".to_string(),
    };
    PinProblem::Stop(format!(
        "submodule {} moved from {from} to {}: {why}",
        shown(path),
        shown(to)
    ))
}

/// `.gitmodules` at `head` (whose files are `files`), as submodule path → address. Missing, not
/// a plain file, or not read as git reads it: a stop naming the first moved pin.
fn gitmodules(
    gh: &dyn Gh,
    repo: &str,
    files: &BTreeMap<String, Entry>,
    head: &str,
    moved: &[(String, Option<String>, String)],
) -> Result<BTreeMap<String, String>, PinProblem> {
    let first = |why: String| match moved.first() {
        Some((path, from, to)) => stop(path, from, to, &why),
        None => PinProblem::Stop(why),
    };
    let at = shown(head);
    let bytes = match file_in(gh, repo, files, ".gitmodules", head) {
        Ok(b) => b,
        Err(NotRead::Absent) => {
            return Err(first(format!(
                "there is no .gitmodules at {at}, so its repository cannot be told"
            )));
        }
        Err(NotRead::Why(text, true)) => {
            return Err(PinProblem::Read(ReadFail {
                text: format!("reading .gitmodules at {at}: {text}"),
                waits: true,
            }));
        }
        Err(NotRead::Why(text, false)) => {
            return Err(first(format!(".gitmodules at {at} cannot be read: {text}")));
        }
    };
    parse_gitmodules(&bytes).map_err(|why| {
        first(format!(
            ".gitmodules at {at} cannot be read as git reads it: {why}"
        ))
    })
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
        let line = raw.trim();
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
            Some((k, v)) => (k.trim(), uncomment(v)),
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
        if value.is_empty() || value.chars().any(char::is_whitespace) {
            return Err(format!("line {line_no}'s {key} is empty or holds a space"));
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
    let after = after.trim();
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
        .and_then(|s| s.strip_prefix(char::is_whitespace))
        .map(str::trim_start)
        .and_then(|s| s.strip_prefix('"'))
        .and_then(|s| s.strip_suffix('"'))
        .filter(|n| !n.is_empty() && !n.contains('"'))
        .ok_or_else(bad)?;
    Ok(Some(name.to_string()))
}

/// A value without a comment after it (`#` or `;`, as git reads an unquoted value), trimmed.
fn uncomment(v: &str) -> &str {
    v.split(['#', ';']).next().unwrap_or("").trim()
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

/// The checks of one moved pin: its repository is listed, its new commit is on that repository's
/// integration branch, and its old commit is an ancestor of the new one.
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
    match place_on(gh, content, to, branch) {
        Ok(Place::Same | Place::Behind) => {}
        Ok(Place::NotOn) => return Err(not_on(gh, pin, branch)?),
        Err(e) => {
            return Err(failed(
                &format!("comparing {to} with {content}'s branch {branch}"),
                &e,
            ));
        }
    }
    let Some(from) = from else {
        return Ok(());
    };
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

/// Why `pin.to` is not on the content repository's `branch`: the repository has no such branch,
/// GitHub does not have the commit, or it is on another branch only (or ahead of the branch).
fn not_on(gh: &dyn Gh, pin: &Pin, branch: &str) -> Result<PinProblem, PinProblem> {
    let (content, to) = (&pin.repository, &pin.to);
    let missing = |e: &GhError| e.status == Some(404) && !e.kind.waits();
    let failed = |what: String, e: &GhError| {
        if e.kind.waits() {
            Err(read(
                format!("{what}, for submodule {}", shown(&pin.path)),
                e,
            ))
        } else {
            Ok(())
        }
    };
    let why = match gh.call(
        Method::Get,
        &format!("repos/{content}/branches/{}", enc(branch)),
        &[],
    ) {
        Err(e) if missing(&e) => format!("{content} has no branch {branch}"),
        Err(e) => {
            failed(format!("reading {content}'s branch {branch}"), &e)?;
            format!("{to} is not on {content}'s branch {branch}, or that cannot be told ({e})")
        }
        Ok(_) => match gh.call(
            Method::Get,
            &format!("repos/{content}/git/commits/{}", enc(to)),
            &[],
        ) {
            Err(e) if missing(&e) => format!("GitHub does not have commit {to} in {content}"),
            Err(e) => {
                failed(format!("reading commit {to} in {content}"), &e)?;
                format!("{to} is not on {content}'s branch {branch}, or that cannot be told ({e})")
            }
            Ok(_) => format!(
                "{to} is not on {content}'s branch {branch} (it is on another branch only, or \
                 ahead of it)"
            ),
        },
    };
    Ok(stop(&pin.path, &pin.from, to, &why))
}

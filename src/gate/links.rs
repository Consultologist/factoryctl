//! The links a pull request adds (0.3.0, #101): one of the gate's last checks, made only when every
//! check before it would merge, and before the pins.
//!
//! The tamper check stops before a session on a symbolic link in the area's worktree that leads out
//! of it, unless the base branch holds that same link; but once the gate has merged such a link it
//! is in the integration branch's history, and in the base branch's after the final merge, where the
//! tamper check takes it as the owner's. So the gate reads the pull request's added and changed
//! entries of mode `120000` from GitHub's tree of its head, and each one's target, the blob's text,
//! and stops for the owner (`link_out`) on one that leads out of the project.
//!
//! The judgement from a link's text is the worktree's tamper check's, from one function
//! ([`by_its_text`]), so the two cannot disagree: into a `.git` or a packages folder, to a protected
//! path, or to a folder that is the root, protected or holding a protected path. The gate sees only
//! the text, never the disk where sessions run, so it is stricter on purpose (R2): every absolute
//! target stops (`/usr` and `/opt` too), so does a target above the repository's root counted from
//! the link's own folder, a `..` after a named part, which on disk climbs from wherever that part
//! leads and so changes meaning when a later pull request makes the part a link (R11), a way
//! through another link of the head's tree, which it cannot follow,
//! and a link with a protected path under it, wherever it leads. A link the base branch's newest
//! commit holds at the same path with the same target is the owner's and passes.
//!
//! Only the pull request's net files are read: a link added and removed in two of its commits is
//! #100's. A read that fails is read again, and an outage waited out, as every read of the gate is;
//! never "no link leads out". Paths and targets are names, not file content: they are shown
//! escaped, at most 300 bytes each.

#![deny(clippy::indexing_slicing)]

use std::collections::BTreeMap;

use serde_json::Value;

use super::commits::{CommitsProblem, tree_cut_short};
use super::run::ReadFail;
use crate::config::BuildConfig;
use crate::github::area::PrFile;
use crate::github::{Gh, Method, base64_decode, enc};
use crate::protected::Protected;
use crate::service::root_step::named;
use crate::service::{escape_into, shown};
use crate::tamper::TRUNCATED;
use crate::tamper::{
    Entry, LinkTarget, SYMLINK, above_protected, branch_tree_read, by_its_text, commit_tree,
    git_blob_sha,
};

/// A link a pull request adds or changes that leads out of the project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkOut {
    /// Its path in the repository.
    pub path: String,
    /// Its target, the blob's bytes as git keeps them.
    pub target: Vec<u8>,
    /// Why it leads out.
    pub why: String,
}

impl LinkOut {
    /// `<path> -> <target> (<why>)`, each escaped and at most 300 bytes.
    pub fn shown(&self) -> String {
        format!(
            "{} -> {} ({})",
            shown(&self.path),
            shown_bytes(&self.target),
            shown(&self.why)
        )
    }
}

/// The stop's detail for the links `out` of PR `n`: at most 20 named, in path order.
pub fn link_out_detail(n: u64, out: &[LinkOut]) -> String {
    let (what, lead) = if out.len() == 1 {
        ("a symbolic link", "leads")
    } else {
        ("symbolic links", "lead")
    };
    let names: Vec<String> = out.iter().map(LinkOut::shown).collect();
    format!(
        "PR #{n} adds {what} that {lead} outside the project: {}",
        named(&names, "; ")
    )
}

/// Every link among the pull request's `files` that, at its head `head`, leads out of the project,
/// in path order; empty when none does. The head's tree is read once; a link's blob only when the
/// pull request lists it; the base branch only when a link leads out.
pub fn links_out(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    protected: &Protected,
    head: &str,
    files: &[PrFile],
) -> Result<Vec<LinkOut>, CommitsProblem> {
    let repo = &cfg.repository;
    let tree = commit_tree(gh, repo, head).map_err(|(text, waits)| {
        if text.contains(TRUNCATED) {
            tree_cut_short(&format!("PR head {head}, for the links it adds"))
        } else {
            CommitsProblem::Read(ReadFail {
                text: format!("reading the links PR head {head} adds: {text}"),
                waits,
            })
        }
    })?;
    let mut out = Vec::new();
    for path in files.iter().map(|f| f.filename.as_str()) {
        let Some(entry) = tree.get(path).filter(|e| e.mode == SYMLINK) else {
            continue;
        };
        let target = target_of(gh, repo, path, entry, head)?;
        if let Some(why) = leads_out(path, &target, &tree, protected) {
            out.push(LinkOut {
                path: path.to_string(),
                target,
                why,
            });
        }
    }
    if out.is_empty() {
        return Ok(out);
    }
    let base = &cfg.base_branch;
    let (_, owners) = branch_tree_read(gh, repo, base).map_err(|(text, waits)| ReadFail {
        text: format!("reading {base}, for the links PR head {head} adds: {text}"),
        waits,
    })?;
    out.retain(|link| {
        let same = owners.get(&link.path).is_some_and(|e| {
            e.mode == SYMLINK && tree.get(&link.path).is_some_and(|ours| ours.sha == e.sha)
        });
        !same
    });
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Why the gate stops a target with a `..` after a named part (R11).
const DOWN_AND_UP: &str =
    "`..` after a named part: on disk it climbs from wherever that part leads";

/// Why the link at `path` whose text is `target`, in the head's tree `tree`, leads out of the
/// project; `None` when it does not. The gate's own rules first (the text, the root, other links, a
/// protected path under the link), then [`by_its_text`], the tamper check's.
pub fn leads_out(
    path: &str,
    target: &[u8],
    tree: &BTreeMap<String, Entry>,
    protected: &Protected,
) -> Option<String> {
    let Ok(text) = std::str::from_utf8(target) else {
        return Some("its target is not UTF-8".to_string());
    };
    if text.is_empty() {
        return Some("its target is empty".to_string());
    }
    if text.contains('\0') {
        return Some("its target holds a NUL byte".to_string());
    }
    if text.starts_with('/') {
        return Some("its target is absolute".to_string());
    }
    // The way from the link's own folder, one part at a time. Its leading `..` climb through the
    // link's own folders, which are real: git keeps no file below a link. A `..` after a named part
    // climbs from wherever that part leads on disk, which a later pull request can change by making
    // it a link, and the gate never judges this link again (R11).
    let mut at: Vec<&str> = path.split('/').collect();
    at.pop();
    let mut named = false;
    for part in text.split('/') {
        match part {
            "" | "." => {}
            ".." if named => return Some(DOWN_AND_UP.to_string()),
            ".." => {
                if at.pop().is_none() {
                    return Some("it leads above the repository's root".to_string());
                }
            }
            name => {
                named = true;
                at.push(name);
                let so_far = at.join("/");
                if tree.get(&so_far).is_some_and(|e| e.mode == SYMLINK) {
                    return Some(format!(
                        "it leads through the symbolic link {so_far}, which the gate does not \
                         follow"
                    ));
                }
            }
        }
    }
    if let Some(why) = above_protected(protected, path) {
        return Some(why);
    }
    match by_its_text(&at.join("/"), protected, "repository") {
        LinkTarget::Harmless => None,
        LinkTarget::Compared(why) | LinkTarget::Refused(why) | LinkTarget::FolderRefused(why) => {
            Some(why)
        }
        // Not given by a judgement from text; never let through.
        LinkTarget::RegularFile | LinkTarget::Folder => {
            Some("its target could not be judged".to_string())
        }
    }
}

/// The target of the link at `path`, its blob `entry` in the tree of `head`: the blob's bytes, which
/// must hash to the entry's id.
pub(crate) fn target_of(
    gh: &dyn Gh,
    repo: &str,
    path: &str,
    entry: &Entry,
    head: &str,
) -> Result<Vec<u8>, ReadFail> {
    let what = || format!("reading the target of the link {} at {head}", shown(path));
    let blob = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/git/blobs/{}", enc(&entry.sha)),
            &[],
        )
        .map_err(|e| ReadFail::of(what(), &e))?;
    let bytes = (blob.get("encoding").and_then(Value::as_str) == Some("base64"))
        .then(|| blob.get("content").and_then(Value::as_str))
        .flatten()
        .and_then(base64_decode)
        .ok_or_else(|| ReadFail::other(format!("{}: GitHub gave no readable content", what())))?;
    if git_blob_sha(&bytes) != entry.sha {
        return Err(ReadFail::other(format!(
            "{}: what GitHub gave is not the blob the tree names",
            what()
        )));
    }
    Ok(bytes)
}

/// Bytes from outside as they may be shown: escaped, at most 300 bytes, `…` when cut.
fn shown_bytes(bytes: &[u8]) -> String {
    let mut out = String::new();
    if !escape_into(&mut out, bytes, 300) {
        out.push('…');
    }
    out
}

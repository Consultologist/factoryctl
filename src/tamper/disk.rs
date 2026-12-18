//! A checkout's or a worktree's protected files as git would see them: walked on disk, never
//! through git. Nothing in its `.git` is read or trusted.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nix::fcntl::OFlag;
use sha1::{Digest, Sha1};

use super::{Entry, SUBMODULE, SYMLINK, anchored_under, any_depth_under};
use crate::protected::Protected;

/// Folders of installed packages, which the walk of a worktree leaves out at any depth (decided
/// with the owner, #92): an instruction file planted in one is not caught.
const PACKAGES: [&str; 2] = ["node_modules", "site-packages"];

/// Whether the check of a worktree passes over `folder` (by its path in the repository) and all
/// that is in it: it, or a folder above it, is one of [`PACKAGES`]. Not when that folder's own path
/// is protected (`.claude/skills/node_modules`), nor when a protected pattern lies under it
/// (`vendor/node_modules/x/CONFIG`, or `**/node_modules/x/CONFIG`). The walk, GitHub's side and the links all ask this,
/// so none leaves out what another relies on.
pub(super) fn passed_over(protected: &Protected, folder: &str) -> bool {
    let ends = folder.match_indices('/').map(|(i, _)| i);
    ends.chain([folder.len()]).any(|end| {
        folder.get(..end).is_some_and(|path| {
            let name = path.rsplit('/').next().unwrap_or(path);
            PACKAGES.contains(&name)
                && protected.matches(path).is_none()
                && anchored_under(protected, path).is_none()
                && any_depth_under(protected, path).is_none()
        })
    })
}

/// Which folder is walked: the build's checkout, or an area's worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Root {
    Checkout,
    Worktree,
}

impl Root {
    /// Its name in messages.
    pub(super) fn name(self) -> &'static str {
        match self {
            Root::Checkout => "checkout",
            Root::Worktree => "worktree",
        }
    }
}

/// The git blob id of `content`: SHA-1 of `blob <len>\0<content>`, lower-case hex.
pub fn git_blob_sha(content: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", content.len()).as_bytes());
    hasher.update(content);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Where a symbolic link on disk leads, followed to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A regular file the link may lead to: in the checkout, unprotected and outside any `.git`,
    /// or under `/usr` or `/opt`.
    RegularFile,
    /// A directory inside the checkout and outside any `.git`: accepted only when the build's
    /// `[tamper] folder_links` allows it (in a worktree always, and one under `/usr` or `/opt`
    /// too), and no root-anchored protected pattern lies under the
    /// link (see [`super::compare`]).
    Folder,
    /// A directory no build accepts a link to, and why: one that cannot be resolved, outside the
    /// checkout, in a `.git`, the checkout itself, a protected folder or one inside it, one
    /// holding a root-anchored protected path, or one a multi-folder `**/` pattern lies under.
    FolderRefused(String),
    /// Only in a worktree: a link to a file that is neither protected, nor in a `.git`, nor among
    /// the worktree's installed packages, or to nothing at all.
    Harmless,
    /// Only in a worktree, and why it is refused unless the commit compared holds the same link: it
    /// leads to a protected path of the worktree or a folder holding one, which are compared where
    /// they lie.
    Compared(String),
    /// Anything else, and why: a missing or unreadable target, a fifo, a socket, a device, a
    /// file inside a `.git` directory, a protected file, or any other file outside the checkout.
    Refused(String),
}

/// A checkout as [`disk_entries`] saw it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Disk {
    /// The entries git would give the protected files, submodules and every symlink.
    pub entries: BTreeMap<String, Entry>,
    /// Where every symlink in `entries` leads.
    pub links: BTreeMap<String, LinkTarget>,
}

/// Every protected file and submodule, and **every** symlink (protected or not), under
/// `root`, by repository path, with the mode and blob id git would give it.
///
/// The walk covers the whole checkout (a `**/CLAUDE.md` may be anywhere), ignores
/// `.gitignore`, never follows a symlink, and skips any entry named exactly `.git`. A regular
/// file is `100755` if its owner execute bit is set (as git decides it), else `100644`; a
/// symlink is `120000` with the blob id of its target path, kept even outside the protected
/// paths because a link can lead a session to protected-looking files the walk never sees;
/// each link's target is also followed, to tell a link to a regular file or to a folder inside
/// the checkout from anything else. A directory below the root that holds a `.git` entry and
/// whose path is in `submodules` (GitHub's `commit` entries) is `160000` with an empty sha if
/// protected. Every directory is walked, submodules and nested repositories included. An
/// unreadable file or directory, a `.git` whose presence cannot be read, a name that is not
/// UTF-8, or any other file type (fifo, socket, device) is an error naming the path.
pub fn disk_entries(
    root: &Path,
    protected: &Protected,
    submodules: &BTreeSet<String>,
) -> Result<Disk, String> {
    entries_of(Root::Checkout, root, protected, submodules)
}

/// [`disk_entries`] of an area's worktree, with three differences: folders of installed packages
/// are not walked ([`passed_over`]), each link is judged by [`worktree_link`], and a fifo, socket
/// or device at an unprotected path, which tools leave behind, is no error.
pub(super) fn worktree_entries(
    root: &Path,
    protected: &Protected,
    submodules: &BTreeSet<String>,
) -> Result<Disk, String> {
    entries_of(Root::Worktree, root, protected, submodules)
}

fn entries_of(
    kind: Root,
    root: &Path,
    protected: &Protected,
    submodules: &BTreeSet<String>,
) -> Result<Disk, String> {
    let real_root =
        fs::canonicalize(root).map_err(|e| format!("cannot resolve the {}: {e}", kind.name()))?;
    let ctx = Walk {
        kind,
        real_root: &real_root,
        protected,
        submodules,
    };
    let mut disk = Disk::default();
    walk(&ctx, root, "", &mut disk)?;
    Ok(disk)
}

/// What every step of the walk needs.
struct Walk<'a> {
    kind: Root,
    /// The root of the checkout or worktree, resolved: where a link's target is judged from.
    real_root: &'a Path,
    protected: &'a Protected,
    submodules: &'a BTreeSet<String>,
}

fn walk(ctx: &Walk, dir: &Path, prefix: &str, disk: &mut Disk) -> Result<(), String> {
    let (protected, submodules) = (ctx.protected, ctx.submodules);
    let shown = |p: &str| {
        if p.is_empty() {
            ".".to_string()
        } else {
            p.to_string()
        }
    };
    let entries = fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", shown(prefix)))?;
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", shown(prefix)))?;
        names.push(entry.file_name());
    }
    names.sort();
    for name in names {
        if name.as_bytes() == b".git" {
            continue;
        }
        let Some(name_str) = name.to_str() else {
            return Err(format!(
                "{prefix}{} has a name that is not UTF-8",
                name.to_string_lossy()
            ));
        };
        let path = format!("{prefix}{name_str}");
        let full = dir.join(&name);
        let meta = fs::symlink_metadata(&full).map_err(|e| format!("cannot read {path}: {e}"))?;
        let kind = meta.file_type();
        if kind.is_symlink() {
            let target = fs::read_link(&full).map_err(|e| format!("cannot read {path}: {e}"))?;
            let leads = match ctx.kind {
                Root::Checkout => link_target(&full, ctx),
                Root::Worktree => worktree_link(&full, ctx),
            };
            disk.links.insert(path.clone(), leads);
            disk.entries
                .insert(path, entry(SYMLINK, target.as_os_str().as_bytes()));
        } else if kind.is_file() {
            if protected.matches(&path).is_some() {
                let (mode, content) = read_regular(&full, &path)?;
                let git_mode = if mode & 0o100 != 0 {
                    "100755"
                } else {
                    "100644"
                };
                disk.entries.insert(path, entry(git_mode, &content));
            }
        } else if kind.is_dir() {
            if ctx.kind == Root::Worktree && passed_over(protected, &path) {
                continue;
            }
            let holds_git = match fs::symlink_metadata(full.join(".git")) {
                Ok(_) => true,
                Err(e) if e.kind() == ErrorKind::NotFound => false,
                Err(e) => return Err(format!("cannot read {path}/.git: {e}")),
            };
            if holds_git && submodules.contains(&path) && protected.matches(&path).is_some() {
                disk.entries.insert(
                    path.clone(),
                    Entry {
                        mode: SUBMODULE.to_string(),
                        sha: String::new(),
                    },
                );
            }
            walk(ctx, &full, &format!("{path}/"), disk)?;
        } else if ctx.kind == Root::Checkout || protected.matches(&path).is_some() {
            return Err(format!(
                "{path} is neither a file, a symlink nor a directory"
            ));
        }
    }
    Ok(())
}

/// Follows the link at `full` to its end. Never an error: what cannot be followed is refused,
/// with why. A regular file passes only inside the checkout, unprotected and outside any
/// `.git`, or under `/usr/` or `/opt/` (a venv's `python -> /usr/bin/python3`): a link to the
/// build user's own settings, another build's checkout or a protected file under an unprotected
/// name is refused.
fn link_target(full: &Path, ctx: &Walk) -> LinkTarget {
    let refused = |why: String| LinkTarget::Refused(why);
    let meta = match fs::metadata(full) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return refused("its target does not exist".to_string());
        }
        Err(e) => return refused(format!("its target cannot be read: {e}")),
    };
    let kind = meta.file_type();
    if kind.is_dir() {
        return folder_target(full, ctx);
    }
    let what = if kind.is_file() {
        None
    } else if kind.is_fifo() {
        Some("a fifo")
    } else if kind.is_socket() {
        Some("a socket")
    } else if kind.is_block_device() || kind.is_char_device() {
        Some("a device")
    } else {
        Some("something that is not a regular file")
    };
    if let Some(what) = what {
        return refused(format!("it leads to {what}"));
    }
    let real = match fs::canonicalize(full) {
        Ok(r) => r,
        Err(e) => return refused(format!("its target cannot be read: {e}")),
    };
    if real.components().any(|c| c.as_os_str() == ".git") {
        return refused("it leads into a .git directory".to_string());
    }
    let Ok(rel) = real.strip_prefix(ctx.real_root) else {
        return if real.starts_with("/usr") || real.starts_with("/opt") {
            LinkTarget::RegularFile
        } else {
            refused("it leads outside the checkout".to_string())
        };
    };
    let Some(rel) = rel.to_str() else {
        return refused("its target has a name that is not UTF-8".to_string());
    };
    if ctx.protected.matches(rel).is_some() {
        return refused(format!("it leads to the protected file {rel}"));
    }
    LinkTarget::RegularFile
}

/// A link whose target is a directory: [`LinkTarget::Folder`] only when its canonical target is
/// inside the canonical root, is not the root itself, has no `.git` component, is not protected
/// nor inside a protected folder, holds no root-anchored protected path, and does not end with
/// a multi-folder `**/` pattern's leading folders. Anything else is
/// [`LinkTarget::FolderRefused`], so that `refuse` names every folder link the same way.
fn folder_target(full: &Path, ctx: &Walk) -> LinkTarget {
    let refused = |why: String| LinkTarget::FolderRefused(why);
    let real = match fs::canonicalize(full) {
        Ok(r) => r,
        Err(e) => return refused(format!("its target cannot be read: {e}")),
    };
    if real.components().any(|c| c.as_os_str() == ".git") {
        return refused("it leads into a .git directory".to_string());
    }
    let Ok(rel) = real.strip_prefix(ctx.real_root) else {
        return refused("it leads to a directory outside the checkout".to_string());
    };
    let Some(rel) = rel.to_str() else {
        return refused("its target has a name that is not UTF-8".to_string());
    };
    match protected_folder(rel, ctx.protected, ctx.kind.name()) {
        Some(why) => refused(why),
        None => LinkTarget::Folder,
    }
}

/// Why the folder `rel`, by its path from the root (`root` in messages), is one that no unprotected
/// link may lead to: the root itself, protected, or holding a protected path.
fn protected_folder(rel: &str, protected: &Protected, root: &str) -> Option<String> {
    if rel.is_empty() {
        return Some(format!("it leads to the {root} itself"));
    }
    if protected.matches(rel).is_some() {
        return Some(format!("it leads to the protected folder {rel}"));
    }
    if let Some(p) = any_depth_under(protected, rel) {
        return Some(format!(
            "a protected pattern lies under its target: {}",
            p.text
        ));
    }
    let held = protected.patterns.iter().find(|p| {
        !p.anywhere
            && p.body
                .strip_prefix(rel)
                .is_some_and(|rest| rest.starts_with('/'))
    });
    held.map(|p| format!("it leads to a folder holding the protected path {}", p.text))
}

/// Follows the link at `full` in a worktree to its end (decided with the owner, #92). Refused are
/// a folder outside the worktree (other than under `/usr` or `/opt`), anything in a `.git`,
/// anything in a folder [`passed_over`], which nothing walks, a target that cannot be read, and a
/// way there through one of [`PER_PROCESS`]. A protected path, or a folder holding one, is
/// [`LinkTarget::Compared`].
///
/// A link to nothing is judged the same way by where its text leads, when that is in the worktree.
/// One that leads out of it passes: a session's home and `/tmp` are new each time, and what is in a
/// folder that persists is there for the driver to see too.
fn worktree_link(full: &Path, ctx: &Walk) -> LinkTarget {
    let refused = |why: &str| LinkTarget::Refused(why.to_string());
    let unread = |e: std::io::Error| LinkTarget::Refused(format!("its target cannot be read: {e}"));
    let by_text = match way(full) {
        Ok(end) => end,
        Err(why) => return LinkTarget::Refused(why),
    };
    let meta = match fs::metadata(full) {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return nothing_there(&by_text, ctx);
        }
        Err(e) => return unread(e),
    };
    let real = match fs::canonicalize(full) {
        Ok(r) => r,
        Err(e) => return unread(e),
    };
    if real.components().any(|c| c.as_os_str() == ".git") {
        return refused("it leads into a .git directory");
    }
    let Ok(rel) = real.strip_prefix(ctx.real_root) else {
        return if !meta.is_dir() {
            LinkTarget::Harmless
        } else if real.starts_with("/usr") || real.starts_with("/opt") {
            LinkTarget::Folder
        } else {
            refused("it leads to a directory outside the worktree")
        };
    };
    let Some(rel) = rel.to_str() else {
        return refused("its target has a name that is not UTF-8");
    };
    let folder = if meta.is_dir() {
        rel
    } else {
        rel.rsplit_once('/').map_or("", |(folder, _)| folder)
    };
    if passed_over(ctx.protected, folder) {
        return into_packages(folder);
    }
    if meta.is_dir() {
        return protected_folder(rel, ctx.protected, ctx.kind.name())
            .map_or(LinkTarget::Folder, LinkTarget::Compared);
    }
    if ctx.protected.matches(rel).is_some() {
        return LinkTarget::Compared(format!("it leads to the protected file {rel}"));
    }
    LinkTarget::Harmless
}

/// [`worktree_link`] of a link to nothing, whose way ends at `end` by its text: [`by_its_text`]
/// when that is in the worktree.
fn nothing_there(end: &Path, ctx: &Walk) -> LinkTarget {
    let Ok(rel) = end.strip_prefix(ctx.real_root) else {
        return LinkTarget::Harmless;
    };
    if rel.components().any(|c| c.as_os_str() == GIT) {
        return into_git();
    }
    let Some(rel) = rel.to_str() else {
        return LinkTarget::Refused("its target has a name that is not UTF-8".to_string());
    };
    by_its_text(rel, ctx.protected, ctx.kind.name())
}

/// Where a link leads when its way, by its text, ends at `rel`, a path from the root (`root` in
/// messages) with no `.` or `..` part, empty for the root itself (0.3.0, #101, R2). Refused: into a
/// `.git`, or into a folder [`passed_over`]. Compared: a protected path, or a folder that is the root,
/// protected or holding a protected path. Anything else is [`LinkTarget::Harmless`].
///
/// The one judgement made from a link's text: the worktree's tamper check makes it of a link to
/// nothing, and the gate of every link a pull request adds, so the two cannot disagree. The gate is
/// stricter where it cannot see the disk: see `gate::links`.
pub fn by_its_text(rel: &str, protected: &Protected, root: &str) -> LinkTarget {
    if rel.split('/').any(|part| part == GIT) {
        return into_git();
    }
    if passed_over(protected, rel) {
        return into_packages(rel);
    }
    if !rel.is_empty() && protected.matches(rel).is_some() {
        return LinkTarget::Compared(format!("it leads to the protected path {rel}"));
    }
    protected_folder(rel, protected, root).map_or(LinkTarget::Harmless, LinkTarget::Compared)
}

/// A folder's name that holds git's own files.
const GIT: &str = ".git";

fn into_git() -> LinkTarget {
    LinkTarget::Refused("it leads into a .git directory".to_string())
}

fn into_packages(folder: &str) -> LinkTarget {
    LinkTarget::Refused(format!(
        "it leads into {folder}, among installed packages, which are not compared"
    ))
}

/// Folders that are not the same for a session as for the driver: a path through one says nothing
/// about where it leads there.
const PER_PROCESS: [&str; 3] = ["/proc", "/dev", "/run"];

/// The most links followed from one: more than Linux follows (40).
const MAX_LINKS: usize = 64;

/// Where the link at `full` leads, gone through one part and one link at a time; or why that cannot
/// be judged from here: through one of [`PER_PROCESS`], or over too many links. What is not there, or cannot
/// be looked at, is taken as a plain folder and the way goes on by its text, since it may be there
/// for a session.
fn way(full: &Path) -> Result<PathBuf, String> {
    let unread = |why: &str| format!("its target cannot be read: {why}");
    let name = full.file_name().ok_or_else(|| unread("no name"))?;
    // The walk reached the folder without a link below the root; the root's own path is resolved.
    let folder = full.parent().ok_or_else(|| unread("no folder"))?;
    let mut at = fs::canonicalize(folder).map_err(|e| unread(&e.to_string()))?;
    let mut left = vec![name.to_os_string()];
    let mut links = 0;
    while let Some(part) = left.pop() {
        match part.as_bytes() {
            b"." => continue,
            b".." => {
                at.pop();
                continue;
            }
            b"/" => at = PathBuf::from("/"),
            _ => at.push(&part),
        }
        if let Some(of) = PER_PROCESS.iter().find(|p| at.starts_with(p)) {
            return Err(format!(
                "it leads through {of}, which is not the same for a session"
            ));
        }
        if let Ok(target) = fs::read_link(&at) {
            links += 1;
            if links > MAX_LINKS {
                return Err(unread("too many links"));
            }
            at.pop();
            let parts = target.components().map(|c| c.as_os_str().to_os_string());
            left.extend(parts.rev());
        }
    }
    Ok(at)
}

fn entry(mode: &str, content: &[u8]) -> Entry {
    Entry {
        mode: mode.to_string(),
        sha: git_blob_sha(content),
    }
}

/// Opens without following a symlink and without blocking on a fifo, and reads the file only
/// if what was opened is still a regular file: a swap after the walk's `lstat` is an error.
fn read_regular(full: &Path, path: &str) -> Result<(u32, Vec<u8>), String> {
    let mut file: File = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(full)
        .map_err(|e| format!("cannot read {path}: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot read {path}: {e}"))?;
    if !meta.file_type().is_file() {
        return Err(format!("{path} changed while it was read"));
    }
    let mut content = Vec::new();
    file.read_to_end(&mut content)
        .map_err(|e| format!("cannot read {path}: {e}"))?;
    Ok((meta.permissions().mode(), content))
}

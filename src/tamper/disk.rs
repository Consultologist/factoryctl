//! A checkout's or a worktree's protected files as git would see them: walked on disk, never
//! through git. Nothing in its `.git` is read or trusted.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use nix::errno::Errno;
use nix::fcntl::OFlag;
use sha1::{Digest, Sha1};

use super::{Entry, SUBMODULE, SYMLINK, any_depth_under};
use crate::protected::Protected;

/// Folders of installed packages, which the walk of a worktree leaves out at any depth (decided
/// with the owner, #92): an instruction file planted in one is not caught.
const PACKAGES: [&str; 2] = ["node_modules", "site-packages"];

/// Whether one of the folders of `path` is of installed packages.
pub(super) fn in_packages(path: &str) -> bool {
    path.split('/').any(|f| PACKAGES.contains(&f))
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
    /// Only in a worktree: a link that shows a session nothing the walk should have seen. A file
    /// that is neither protected nor in a `.git`, wherever it is, or nothing at all.
    Harmless,
    /// Only in a worktree, and why it is refused unless the owner's commit holds the same link: a
    /// protected file or folder of it, or a folder holding a protected path. What it leads to is
    /// walked where it lies, so it is compared.
    Protected(String),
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

/// [`disk_entries`] of an area's worktree, with two differences: the folders of [`PACKAGES`] are
/// not walked, and each link is judged by [`worktree_link`].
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
            if ctx.kind == Root::Worktree && PACKAGES.contains(&name_str) {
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
        } else {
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
    match protected_folder(rel, ctx) {
        Some(why) => refused(why),
        None => LinkTarget::Folder,
    }
}

/// Why the folder `rel`, by its path from the root, is one that no unprotected link may lead to:
/// the root itself, protected, or holding a protected path.
fn protected_folder(rel: &str, ctx: &Walk) -> Option<String> {
    if rel.is_empty() {
        return Some(format!("it leads to the {} itself", ctx.kind.name()));
    }
    if ctx.protected.matches(rel).is_some() {
        return Some(format!("it leads to the protected folder {rel}"));
    }
    if let Some(p) = any_depth_under(ctx.protected, rel) {
        return Some(format!(
            "a protected pattern lies under its target: {}",
            p.text
        ));
    }
    let held = ctx.protected.patterns.iter().find(|p| {
        !p.anywhere
            && p.body
                .strip_prefix(rel)
                .is_some_and(|rest| rest.starts_with('/'))
    });
    held.map(|p| format!("it leads to a folder holding the protected path {}", p.text))
}

/// Follows the link at `full` in a worktree to its end (decided with the owner, #92). Refused are
/// a folder outside the worktree (other than under `/usr` or `/opt`), anything in a `.git`, what
/// cannot be read, and a protected path among installed packages, which nothing compares;
/// [`LinkTarget::Protected`] is any other protected path, or a folder holding one.
fn worktree_link(full: &Path, ctx: &Walk) -> LinkTarget {
    let refused = |why: &str| LinkTarget::Refused(why.to_string());
    let unread = |e: std::io::Error| LinkTarget::Refused(format!("its target cannot be read: {e}"));
    let meta = match fs::metadata(full) {
        Ok(m) => m,
        // It leads nowhere, for a session too.
        Err(e) if leads_nowhere(&e) => return LinkTarget::Harmless,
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
    let (passes, why) = if meta.is_dir() {
        (LinkTarget::Folder, protected_folder(rel, ctx))
    } else {
        let held = ctx.protected.matches(rel);
        let why = held.map(|_| format!("it leads to the protected file {rel}"));
        (LinkTarget::Harmless, why)
    };
    match why {
        None => passes,
        Some(why) if in_packages(rel) => LinkTarget::Refused(why),
        Some(why) => LinkTarget::Protected(why),
    }
}

/// Whether following a link failed because nothing is there: no such file, a file where a folder
/// should be, or links that lead in a circle.
fn leads_nowhere(e: &std::io::Error) -> bool {
    let code = e.raw_os_error().map(Errno::from_raw);
    matches!(code, Some(Errno::ENOENT | Errno::ENOTDIR | Errno::ELOOP))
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

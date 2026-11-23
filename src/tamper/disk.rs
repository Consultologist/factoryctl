//! A checkout's protected files as git would see them: walked on disk, never through git.
//! Nothing in the checkout's `.git` is read or trusted.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use nix::fcntl::OFlag;
use sha1::{Digest, Sha1};

use super::{Entry, SYMLINK};
use crate::protected::Protected;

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

/// Every protected file and submodule, and **every** symlink (protected or not), under
/// `root`, by repository path, with the mode and blob id git would give it.
///
/// The walk covers the whole checkout (a `**/CLAUDE.md` may be anywhere), ignores
/// `.gitignore`, never follows a symlink, and skips any entry named exactly `.git`. A regular
/// file is `100755` if its owner execute bit is set (as git decides it), else `100644`; a
/// symlink is `120000` with the blob id of its target path, kept even outside the protected
/// paths because a link can lead a session to protected-looking files the walk never sees. A
/// directory below the root that holds a `.git` entry and whose path is in `submodules`
/// (GitHub's `commit` entries) is `160000` with an empty sha if protected. Every directory is
/// walked, submodules and nested repositories included. An unreadable file or directory, a
/// `.git` whose presence cannot be read, a name that is not UTF-8, or any other file type
/// (fifo, socket, device) is an error naming the path.
pub fn disk_entries(
    root: &Path,
    protected: &Protected,
    submodules: &BTreeSet<String>,
) -> Result<BTreeMap<String, Entry>, String> {
    let mut map = BTreeMap::new();
    walk(root, "", protected, submodules, &mut map)?;
    Ok(map)
}

fn walk(
    dir: &Path,
    prefix: &str,
    protected: &Protected,
    submodules: &BTreeSet<String>,
    map: &mut BTreeMap<String, Entry>,
) -> Result<(), String> {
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
            map.insert(path, entry(SYMLINK, target.as_os_str().as_bytes()));
        } else if kind.is_file() {
            if protected.matches(&path).is_some() {
                let (mode, content) = read_regular(&full, &path)?;
                let git_mode = if mode & 0o100 != 0 {
                    "100755"
                } else {
                    "100644"
                };
                map.insert(path, entry(git_mode, &content));
            }
        } else if kind.is_dir() {
            let holds_git = match fs::symlink_metadata(full.join(".git")) {
                Ok(_) => true,
                Err(e) if e.kind() == ErrorKind::NotFound => false,
                Err(e) => return Err(format!("cannot read {path}/.git: {e}")),
            };
            if holds_git && submodules.contains(&path) && protected.matches(&path).is_some() {
                map.insert(
                    path.clone(),
                    Entry {
                        mode: "160000".to_string(),
                        sha: String::new(),
                    },
                );
            }
            walk(&full, &format!("{path}/"), protected, submodules, map)?;
        } else {
            return Err(format!(
                "{path} is neither a file, a symlink nor a directory"
            ));
        }
    }
    Ok(())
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

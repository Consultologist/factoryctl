//! Each build's own Claude Code managed settings, mounted read-only over `/etc/claude-code` in
//! that build's sessions only (docs/superpowers/specs/2026-11-30-session-settings-design.md).
//! [`check`] is the one check of them: `run`, the root step and the wrapper all use it, and the
//! guard never fails open, so a missing, wrong or stale file means no session starts.

use crate::doctor::probe::{MAX_SYSTEM_FILE, managed_settings_problems};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

/// Where each build's folder is: `<SETTINGS_ROOT>/<build>/`.
pub const SETTINGS_ROOT: &str = "/etc/factoryctl/claude-code";
/// Where Claude Code reads its managed settings, and where a session sees its build's folder.
pub const SESSION_DIR: &str = "/etc/claude-code";
/// The folder's only entry.
pub const SETTINGS_FILE: &str = "managed-settings.json";

/// `<root>/<build>`: the build's own settings folder.
pub fn source_dir(root: &Path, build: &str) -> PathBuf {
    root.join(build)
}

/// The file a check read: its device and inode, from the open descriptor, so it is the file
/// whose text was checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
}

fn whose(uid: u32) -> String {
    if uid == 0 {
        "root".to_string()
    } else {
        format!("user id {uid}")
    }
}

/// Check the build's managed settings in the folder `dir`, for this build's `[guard] plugins`
/// and its name, `build`, which the guard's hook must name.
/// `owner` and `stop` mean what they do in `check_tool_owned_by` (root and `/` in production).
/// In order: [`check_folders`] (`dir` and every folder above it up to `stop` are real folders,
/// `owner`'s, not writable by group or others, and `dir` is readable and searchable by others);
/// [`check_entries`] (its only entry, hidden ones included, is [`SETTINGS_FILE`]);
/// [`read_file`] (that file, never followed and never opened unless regular, is `owner`'s, not
/// writable by group or others, readable by others, at most [`MAX_SYSTEM_FILE`] bytes, UTF-8 and
/// JSON); and `managed_settings_problems` finds nothing. Any failure is an `Err` naming the path;
/// nothing missing is ever fine.
pub fn check(
    dir: &Path,
    owner: u32,
    stop: &Path,
    plugins: &BTreeSet<String>,
    build: &str,
) -> Result<FileId, String> {
    check_folders(dir, owner, stop)?;
    check_entries(dir)?;
    let (id, v) = read_file(dir, owner)?;
    let problems = managed_settings_problems(&v, plugins, build);
    if !problems.is_empty() {
        return Err(format!(
            "{} is not what factoryctl writes:\n{}",
            dir.join(SETTINGS_FILE).display(),
            problems
                .iter()
                .map(|p| format!("- {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    Ok(id)
}

/// `dir` is an absolute path without `..`, under `stop`; it and every folder above it up to
/// `stop` are real folders (not links), `owner`'s, not writable by group or others; `dir` is
/// also readable and searchable by others.
pub fn check_folders(dir: &Path, owner: u32, stop: &Path) -> Result<(), String> {
    let shown = dir.display();
    if !dir.is_absolute() || dir.components().any(|c| c == Component::ParentDir) {
        return Err(format!(
            "The managed settings' folder {shown} is not an absolute path without \"..\"."
        ));
    }
    if !dir.starts_with(stop) {
        return Err(format!(
            "The managed settings' folder {shown} is not under {}.",
            stop.display()
        ));
    }
    for folder in folders_from(dir, stop) {
        let f = folder.display();
        let m = match fs::symlink_metadata(folder) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("{f} does not exist."));
            }
            Err(e) => return Err(format!("{f} cannot be examined: {e}.")),
        };
        if m.file_type().is_symlink() {
            return Err(format!("{f} is a link, which is never followed."));
        }
        if !m.is_dir() {
            return Err(format!("{f} is not a folder."));
        }
        if m.uid() != owner {
            return Err(format!(
                "{f} is owned by {}: it must be {}'s.",
                whose(m.uid()),
                whose(owner)
            ));
        }
        if m.mode() & 0o022 != 0 {
            return Err(format!(
                "{f} is writable by its group or others (mode {:04o}).",
                m.mode() & 0o7777
            ));
        }
        if folder == dir && m.mode() & 0o005 != 0o005 {
            return Err(format!(
                "{f} is not readable and searchable by others (mode {:04o}), so the build user \
                 cannot read it: it must be 0755.",
                m.mode() & 0o7777
            ));
        }
    }
    Ok(())
}

/// `stop`, then every folder below it down to `dir`.
fn folders_from<'a>(dir: &'a Path, stop: &Path) -> Vec<&'a Path> {
    let mut folders: Vec<&Path> = dir
        .ancestors()
        .take_while(|a| a.starts_with(stop))
        .collect();
    folders.reverse();
    folders
}

/// Every entry of `dir` other than [`SETTINGS_FILE`], hidden ones included, sorted.
pub fn other_entries(dir: &Path) -> Result<Vec<String>, String> {
    let shown = dir.display();
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{shown} cannot be listed: {e}."))? {
        let entry = entry.map_err(|e| format!("{shown} cannot be listed: {e}."))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != SETTINGS_FILE {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The refusal for a folder that holds `others` beside the file.
pub fn other_entries_message(dir: &Path, others: &[String]) -> String {
    format!(
        "{} holds {}: its only entry must be {SETTINGS_FILE}, since Claude Code may read any \
         other file there (managed-settings.d, managed-mcp.json, CLAUDE.md, ...). Move them out.",
        dir.display(),
        others.join(", ")
    )
}

/// `dir`'s only entry is [`SETTINGS_FILE`].
pub fn check_entries(dir: &Path) -> Result<(), String> {
    let others = other_entries(dir)?;
    if !others.is_empty() {
        return Err(other_entries_message(dir, &others));
    }
    Ok(())
}

/// The file in `dir`, read: refused from its `lstat` unless it is a regular file (so a link, a
/// FIFO, a socket or a device is never opened), then opened without following a link and checked
/// again on the descriptor: `owner`'s, not writable by group or others, readable by others, at
/// most [`MAX_SYSTEM_FILE`] bytes, UTF-8 and JSON. Its id is the descriptor's.
pub fn read_file(dir: &Path, owner: u32) -> Result<(FileId, Value), String> {
    let path = dir.join(SETTINGS_FILE);
    let file = path.display();
    let m = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("{file} does not exist."));
        }
        Err(e) => return Err(format!("{file} cannot be examined: {e}.")),
    };
    if m.file_type().is_symlink() {
        return Err(format!("{file} is a link, which is never followed."));
    }
    if !m.is_file() {
        return Err(format!("{file} is not a regular file."));
    }
    use nix::fcntl::OFlag;
    // Not following a link, and not blocking on a FIFO swapped in after the lstat.
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC).bits())
        .open(&path)
        .map_err(|e| format!("{file} cannot be opened: {e}."))?;
    let m = f
        .metadata()
        .map_err(|e| format!("{file} cannot be examined: {e}."))?;
    if !m.is_file() {
        return Err(format!("{file} is not a regular file."));
    }
    if m.uid() != owner {
        return Err(format!(
            "{file} is owned by {}: it must be {}'s.",
            whose(m.uid()),
            whose(owner)
        ));
    }
    if m.mode() & 0o022 != 0 {
        return Err(format!(
            "{file} is writable by its group or others (mode {:04o}).",
            m.mode() & 0o7777
        ));
    }
    if m.mode() & 0o004 == 0 {
        return Err(format!(
            "{file} is not readable by others (mode {:04o}), so the build user cannot read it \
             and Claude Code would skip it: it must be 0644.",
            m.mode() & 0o7777
        ));
    }
    let id = FileId {
        dev: m.dev(),
        ino: m.ino(),
    };
    let mut bytes = Vec::new();
    (&mut f)
        .take(MAX_SYSTEM_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{file} cannot be read: {e}."))?;
    if bytes.len() as u64 > MAX_SYSTEM_FILE {
        return Err(format!(
            "{file} is larger than {} MiB, more than it can hold.",
            MAX_SYSTEM_FILE / (1024 * 1024)
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("{file} is not text (UTF-8)."))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{file} is not JSON ({e})."))?;
    Ok((id, v))
}

/// Every folder from `stop` down to `dir` is searchable by others, so the build user (who owns
/// none of them) can reach the file: Claude Code skips a managed file it cannot read. The root
/// step's rule, and doctor's, so the two never disagree. Stricter than the kernel where the build
/// user could search a folder through its group only.
pub fn searchable_by_others(dir: &Path, stop: &Path) -> Result<(), String> {
    for folder in folders_from(dir, stop) {
        let m = fs::symlink_metadata(folder)
            .map_err(|e| format!("{} cannot be examined: {e}.", folder.display()))?;
        if m.mode() & 0o001 == 0 {
            return Err(format!(
                "{} cannot be searched by others (mode {:04o}), so the build user cannot reach \
                 the build's managed settings and Claude Code would skip them: it must be 0755.",
                folder.display(),
                m.mode() & 0o7777
            ));
        }
    }
    Ok(())
}

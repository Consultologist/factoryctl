//! Which Claude Code versions a build accepts (docs/04 `accept claude-version`): the version this
//! factoryctl was tested with, or a newer one the owner accepted for the build. The record is a
//! root-owned file, so a session cannot write it.

use std::cmp::Ordering;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use crate::commands::version::TESTED_CLAUDE_CODE;

/// The folder of the records, one file per build, each `<version>\n`.
pub const ACCEPTED_ROOT: &str = "/etc/factoryctl/claude-version";

/// The most the record may hold.
const MAX_RECORD: u64 = 256;

/// Compares dotted numeric versions; `None` when either is not one.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    crate::doctor::probe::compare_versions(a, b)
}

/// Whether `m` is owned by `owner` and writable by neither its group nor others.
fn root_only(m: &std::fs::Metadata, owner: u32) -> bool {
    m.uid() == owner && m.mode() & 0o022 == 0
}

/// The version accepted for `build`: `Ok(None)` when there is no record; `Err` for a record that
/// cannot be read, is a link or not a regular file, is not one version line, or whose file or
/// folder is not `owner`'s (root in production) or can be written by group or others: whoever
/// could write it could accept any version. A link is never followed.
pub fn accepted(root: &Path, build: &str, owner: u32) -> Result<Option<String>, String> {
    let path = root.join(build);
    let shown = path.display();
    let fix = |what: &Path| {
        format!(
            "{0} is not root's alone (owner or mode). Fix it: sudo chown root:root {0} and sudo \
             chmod go-w {0}, or remove the record and run sudo factoryctl accept \
             claude-version {build} again.",
            what.display()
        )
    };
    match std::fs::symlink_metadata(root) {
        Ok(m) if m.file_type().is_dir() && root_only(&m, owner) => {}
        Ok(m) if m.file_type().is_dir() => return Err(fix(root)),
        Ok(_) => {
            return Err(format!(
                "{0} is not a folder: move it away (`sudo mv {0} {0}.old`), then run this again.",
                root.display()
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", root.display())),
    }
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {shown}: {e}")),
    };
    if !meta.file_type().is_file() {
        return Err(format!(
            "{shown} is not a regular file (a link is never followed). Remove it, then run \
             sudo factoryctl accept claude-version {build} again."
        ));
    }
    if !root_only(&meta, owner) {
        return Err(fix(&path));
    }
    if meta.len() > MAX_RECORD {
        return Err(format!("{shown} is too large to be a version record"));
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| format!("cannot read {shown}: {e}"))?;
    let opened = file
        .metadata()
        .map_err(|e| format!("cannot read {shown}: {e}"))?;
    if !opened.is_file() || !root_only(&opened, owner) {
        return Err(fix(&path));
    }
    let mut text = String::new();
    Read::take(&mut file, MAX_RECORD + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("cannot read {shown}: {e}"))?;
    let bad = || {
        format!(
            "{shown} is not one version line. Remove it, then run sudo factoryctl accept \
             claude-version {build} again."
        )
    };
    let version = text.strip_suffix('\n').ok_or_else(bad)?;
    if version.contains('\n') || compare(version, version).is_none() {
        return Err(bad());
    }
    Ok(Some(version.to_string()))
}

/// `Ok` when `installed` is no newer than the larger of the tested version and `accepted`.
pub fn allowed(installed: &str, accepted: Option<&str>) -> Result<(), String> {
    let unparsable = |v: &str| format!("Claude Code's version {v:?} is not a dotted number.");
    let mut max = TESTED_CLAUDE_CODE;
    if let Some(a) = accepted {
        match compare(a, max) {
            Some(Ordering::Greater) => max = a,
            Some(_) => {}
            None => return Err(unparsable(a)),
        }
    }
    match compare(installed, max) {
        Some(Ordering::Greater) => Err(format!(
            "Claude Code {installed} is newer than {max}, the newest this build accepts. Check \
             the guard still refuses (docs/guard-hook.md), then sudo factoryctl accept \
             claude-version <build>, or install {max}."
        )),
        Some(_) => Ok(()),
        None => Err(unparsable(installed)),
    }
}

/// Records `version` as accepted for `build`: the folder `0755`, the file `0644`, written to a
/// temporary file and renamed, so a reader sees the old record or the new one.
pub fn write_accepted(root: &Path, build: &str, version: &str, owner: u32) -> Result<(), String> {
    if build.is_empty() || build.starts_with('.') || build.contains('/') {
        return Err(format!("{build:?} is not a build name"));
    }
    if compare(version, version).is_none() {
        return Err(format!("{version:?} is not a dotted number"));
    }
    let w = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    match std::fs::symlink_metadata(root) {
        Ok(m) if m.file_type().is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "{0} is not a folder: move it away (`sudo mv {0} {0}.old`), then run this again.",
                root.display()
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            std::fs::create_dir_all(root).map_err(|e| w(root, e))?;
        }
        Err(e) => return Err(w(root, e)),
    }
    let want = std::fs::symlink_metadata(root).map_err(|e| w(root, e))?;
    if want.uid() != owner {
        return Err(format!(
            "{} is owned by uid {}, not {owner}: nothing was written. Fix it: sudo chown \
             root:root {0}.",
            root.display(),
            want.uid()
        ));
    }
    if want.mode() & 0o7777 != 0o755 {
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| w(root, e))?;
    }
    let tmp = root.join(format!(".{build}.new"));
    let _ = std::fs::remove_file(&tmp);
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(&tmp)?;
        f.write_all(format!("{version}\n").as_bytes())?;
        f.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        f.sync_all()?;
        std::fs::rename(&tmp, root.join(build))
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(w(&root.join(build), e));
    }
    Ok(())
}

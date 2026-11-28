//! `init credentials <build>`: the build's empty credentials folders (root's, exactly `0710`, group
//! `factoryctl-drivers`: the driver user opens a file by name, never lists the folder) and
//! a list of which credential files are present. A credential is only ever looked at with
//! `lstat`: never opened, never sized, never shown (R9).

use super::install::{Confirm, Target, check_folders};
use crate::config::{BuildConfig, CREDENTIALS_MODE, DRIVERS_GROUP};
use crate::doctor::sys::Users;
use crate::units::credential_file;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// What one folder needs.
enum Folder {
    Missing,
    Right,
    /// Exists, as a folder of the owner's, with another mode or group.
    Change,
}

/// Looks at one folder: an existing one must be a folder (not a link) of `t.owner`. Its mode and
/// group (`0710`, `gid`) are compared, never changed here.
fn inspect(t: &Target, path: &Path, gid: u32) -> Result<Folder, String> {
    let shown = path.display();
    match fs::symlink_metadata(path) {
        Ok(m) => {
            if m.file_type().is_symlink() {
                return Err(format!(
                    "{shown} is a link: init never follows or writes through a link. Replace it \
                     with a real folder (`sudo rm {shown}`, then run this again)."
                ));
            }
            if !m.is_dir() {
                return Err(format!(
                    "{shown} is not a folder: move it away (`sudo mv {shown} {shown}.old`), then \
                     run this again."
                ));
            }
            if m.uid() != t.owner {
                return Err(format!(
                    "{shown} is owned by uid {}, not {}: it holds credentials. Make it root's: \
                     `sudo chown root:root {shown}`.",
                    m.uid(),
                    t.owner
                ));
            }
            if m.mode() & 0o7777 == CREDENTIALS_MODE && m.gid() == gid {
                Ok(Folder::Right)
            } else {
                Ok(Folder::Change)
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Folder::Missing),
        Err(e) => Err(format!(
            "Cannot read {shown}: {e}. Check it and the folders above it."
        )),
    }
}

/// Sets exactly `0710` and the group on one descriptor opened as a folder without following a
/// link (`O_DIRECTORY | O_NOFOLLOW`) and checked to be the owner's: the mode first, then the
/// group, so a path swapped for a link after the look is never followed.
fn set_mode_and_group(t: &Target, path: &Path, gid: u32) -> Result<(), String> {
    let shown = path.display();
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| {
            format!("Cannot open the folder {shown} (a link or not a folder is refused): {e}.")
        })?;
    let m = f
        .metadata()
        .map_err(|e| format!("Cannot read {shown}: {e}."))?;
    if !m.is_dir() || m.uid() != t.owner {
        return Err(format!(
            "{shown} is not a folder of uid {}: it holds credentials, nothing was changed.",
            t.owner
        ));
    }
    f.set_permissions(fs::Permissions::from_mode(CREDENTIALS_MODE))
        .map_err(|e| format!("Cannot set the mode of {shown}: {e}. `sudo chmod 0710 {shown}`."))?;
    std::os::unix::fs::fchown(&f, None, Some(gid)).map_err(|e| {
        format!("Cannot set the group of {shown}: {e}. `sudo chgrp {DRIVERS_GROUP} {shown}`.")
    })
}

/// Another build's folder `dir` (or its `ssh/`, when `top`): root's, no group or other bit beyond
/// group search (`0700` or `0710`), and every entry by the same rules as the build's own: a link,
/// another owner, a group or other bit, or an unexpected folder is named.
fn sibling(t: &Target, dir: &Path, top: bool, bad: &mut Vec<String>) -> Result<(), String> {
    let shown = dir.display();
    let m = fs::symlink_metadata(dir).map_err(|e| format!("Cannot read {shown}: {e}."))?;
    if m.uid() != t.owner {
        bad.push(format!(
            "{shown} is owned by uid {}: `sudo chown root:root {shown}`",
            m.uid()
        ));
    }
    if m.mode() & 0o067 != 0 {
        bad.push(format!(
            "{shown} has mode {:04o}, which would let the driver user or others in: `sudo chmod \
             700 {shown}`",
            m.mode() & 0o7777
        ));
    }
    for entry in fs::read_dir(dir).map_err(|e| format!("Cannot list {shown}: {e}."))? {
        let p = entry
            .map_err(|e| format!("Cannot list {shown}: {e}."))?
            .path();
        let es = p.display();
        let em = fs::symlink_metadata(&p).map_err(|e| format!("Cannot read {es}: {e}."))?;
        if em.file_type().is_symlink() {
            bad.push(format!("{es} is a link: `sudo rm {es}`"));
        } else if em.is_dir() && top && p.file_name().is_some_and(|n| n == "ssh") {
            sibling(t, &p, false, bad)?;
        } else if !em.is_file() {
            bad.push(format!("{es} is not a regular file: move it away"));
        } else if em.uid() != t.owner {
            bad.push(format!(
                "{es} is owned by uid {}: `sudo chown root:root {es}`",
                em.uid()
            ));
        } else if em.mode() & 0o077 != 0 {
            bad.push(format!(
                "{es} has mode {:04o}: `sudo chmod 600 {es}`",
                em.mode() & 0o7777
            ));
        }
    }
    Ok(())
}

/// Before a folder is opened to the drivers' group, every entry in the existing ones (this runs as
/// root, which may list): a link, an entry of another owner, or a file with a group or other bit
/// would become reachable by the driver user. Each is named; the folders this command handles are the
/// only folders allowed among the entries.
fn check_entries(t: &Target, folders: &[PathBuf]) -> Result<(), String> {
    let mut bad = Vec::new();
    for f in folders {
        let rd = match fs::read_dir(f) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Cannot list {}: {e}.", f.display())),
        };
        for entry in rd {
            let entry = entry.map_err(|e| format!("Cannot list {}: {e}.", f.display()))?;
            let p = entry.path();
            let shown = p.display();
            let m = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(e) => return Err(format!("Cannot read {shown}: {e}.")),
            };
            if m.file_type().is_symlink() {
                bad.push(format!("{shown} is a link: `sudo rm {shown}`"));
            } else if m.is_dir() && folders.contains(&p) {
                // a folder this command handles: looked at in its turn
            } else if m.is_dir() && f == &folders[0] {
                // another build's folder in the parent: it becomes reachable too
                sibling(t, &p, true, &mut bad)?;
            } else if !m.is_file() {
                bad.push(format!("{shown} is not a regular file: move it away"));
            } else if m.uid() != t.owner {
                bad.push(format!(
                    "{shown} is owned by uid {}: `sudo chown root:root {shown}`",
                    m.uid()
                ));
            } else if m.mode() & 0o077 != 0 {
                bad.push(format!(
                    "{shown} has mode {:04o}: `sudo chmod 600 {shown}`",
                    m.mode() & 0o7777
                ));
            }
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "an entry in the credentials folders would become reachable by the driver user; fix \
             each, then run this again. Nothing was changed:\n  - {}",
            bad.join("\n  - ")
        ))
    }
}

/// Where a credential comes from, for the line of a missing one.
pub(crate) fn source(id: &str) -> String {
    match id {
        "claude-token" => {
            "the token `claude setup-token` prints, run as the build's machine account".to_string()
        }
        "gh-token" => "the session's GitHub token".to_string(),
        "signing-key" => "the signing key, ASCII-armoured, with no passphrase".to_string(),
        _ => match id.strip_prefix("ssh-") {
            Some(alias) => format!(
                "the deploy key the template's .ssh/config names as {alias}, a private key file"
            ),
            None => "the credential".to_string(),
        },
    }
}

/// Make the build's credentials folders (D10: root's, `0710`, group `factoryctl-drivers`), then
/// list every credential the config names. A folder that exists with another mode or group is
/// changed only after one `[y/N]` naming them; without a terminal that is refused.
pub fn init_credentials(
    t: &Target,
    cfg: &BuildConfig,
    users: &dyn Users,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let werr = |e: std::io::Error| format!("Cannot write to the terminal: {e}.");
    let Some(gid) = users.group_gid(DRIVERS_GROUP) else {
        return Err(format!(
            "the group {DRIVERS_GROUP} does not exist: run sudo factoryctl init accounts {} first.",
            cfg.name
        ));
    };
    let dir = cfg.credentials_dir();
    let rel = dir.strip_prefix("/").unwrap_or(&dir).to_path_buf();
    let build_dir = t.base.join(&rel);
    // /etc and /etc/factoryctl are ordinary root folders (made 0755 when missing).
    let above = rel.parent().and_then(Path::parent).unwrap_or(Path::new(""));
    check_folders(t, above, Some(0o755))?;
    let mut folders = vec![
        t.base.join(rel.parent().unwrap_or(Path::new(""))),
        build_dir.clone(),
    ];
    let ssh = cfg
        .home
        .credentials
        .iter()
        .any(|id| credential_file(id).contains('/'));
    if ssh {
        folders.push(build_dir.join("ssh"));
    }
    let mut states = Vec::new();
    for f in &folders {
        states.push(inspect(t, f, gid)?);
    }
    if states.iter().any(|s| matches!(s, Folder::Change)) {
        check_entries(t, &folders)?;
    }
    let changing: Vec<String> = folders
        .iter()
        .zip(&states)
        .filter(|(_, s)| matches!(s, Folder::Change))
        .map(|(f, _)| f.display().to_string())
        .collect();
    if !changing.is_empty() {
        match confirm {
            Confirm::NoTerminal => {
                return Err(format!(
                    "these folders exist with another mode or group, and changing them needs a \
                     terminal to ask at ({}): run this at a terminal. Nothing was changed.",
                    changing.join(", ")
                ));
            }
            Confirm::Ask(input) => {
                writeln!(
                    out,
                    "These folders exist; they would become root's, mode 0710, group \
                     {DRIVERS_GROUP}:"
                )
                .map_err(werr)?;
                for c in &changing {
                    writeln!(out, "  - {c}").map_err(werr)?;
                }
                write!(out, "Change them? [y/N] ").map_err(werr)?;
                out.flush().map_err(werr)?;
                let mut line = String::new();
                let n = input
                    .read_line(&mut line)
                    .map_err(|e| format!("Cannot read the answer: {e}."))?;
                if n == 0 {
                    writeln!(out).map_err(werr)?;
                }
                if !(n > 0 && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")) {
                    return Err("nothing was changed".to_string());
                }
            }
        }
    }
    for (f, state) in folders.iter().zip(&states) {
        let shown = f.display();
        let what = match state {
            Folder::Right => "unchanged",
            Folder::Change => {
                set_mode_and_group(t, f, gid)?;
                "changed to 0710"
            }
            Folder::Missing => {
                fs::DirBuilder::new()
                    .mode(CREDENTIALS_MODE)
                    .create(f)
                    .map_err(|e| {
                        format!("Cannot make the folder {shown}: {e}. Check the folder above it.")
                    })?;
                set_mode_and_group(t, f, gid)?;
                "made"
            }
        };
        writeln!(out, "{shown}: {what}").map_err(werr)?;
    }
    writeln!(out, "Credentials (a file is only looked at, never opened):").map_err(werr)?;
    for id in &cfg.home.credentials {
        let path = build_dir.join(credential_file(id));
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_symlink() => writeln!(
                out,
                "  {id}: present (a link) ({shown}). A link is never followed: replace it with a \
                 regular file (`sudo rm {shown}`, then install the credential).",
                shown = path.display()
            )
            .map_err(werr)?,
            Ok(_) => writeln!(out, "  {id}: present ({})", path.display()).map_err(werr)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => writeln!(
                out,
                "  {id}: missing. Put {} there, from the machine that holds it:\n    sudo \
                     install -m 0600 -o root -g root /dev/stdin {}",
                source(id),
                path.display()
            )
            .map_err(werr)?,
            Err(e) => {
                return Err(format!(
                    "Cannot read {}: {e}. Check it and the folders above it, then run this again.",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of another owner than the one the install expects (the test user's own folder,
    /// the expected owner being the next uid) is refused with the owner named; one of the
    /// expected owner is not. (As a stranger's folder cannot be made without root, the expected
    /// owner is the one that changes.)
    #[test]
    fn a_folder_of_another_owner_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let ssh = tmp.path().join("ssh");
        fs::create_dir(&ssh).unwrap();
        let me = nix::unistd::getuid().as_raw();
        let ours = Target {
            base: tmp.path(),
            owner: me,
        };
        assert!(inspect(&ours, &ssh, 0).is_ok());
        let theirs = Target {
            base: tmp.path(),
            owner: me + 1,
        };
        let e = inspect(&theirs, &ssh, 0).err().expect("refused");
        assert!(
            e.contains(&format!("is owned by uid {me}, not {}", me + 1)),
            "{e}"
        );
        assert!(e.contains(&ssh.display().to_string()), "{e}");
    }

    /// A sibling build's folder holding a file that is not the expected owner's is named, and so
    /// is one it holds in its `ssh/`.
    #[test]
    fn an_entry_of_another_owner_in_a_sibling_is_named() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("other");
        fs::create_dir_all(other.join("ssh")).unwrap();
        for d in [other.clone(), other.join("ssh")] {
            fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
        }
        for f in ["gh-token", "ssh/key"] {
            fs::write(other.join(f), "x").unwrap();
            fs::set_permissions(other.join(f), fs::Permissions::from_mode(0o600)).unwrap();
        }
        let me = nix::unistd::getuid().as_raw();
        let t = Target {
            base: tmp.path(),
            owner: me,
        };
        let mut bad = Vec::new();
        sibling(&t, &other, true, &mut bad).unwrap();
        assert!(bad.is_empty(), "{bad:?}");
        let t = Target {
            base: tmp.path(),
            owner: me + 1,
        };
        sibling(&t, &other, true, &mut bad).unwrap();
        for f in ["other", "other/gh-token", "other/ssh", "other/ssh/key"] {
            let p = tmp.path().join(f).display().to_string();
            assert!(
                bad.iter()
                    .any(|b| b.starts_with(&p) && b.contains("is owned by uid")),
                "{f}: {bad:?}"
            );
        }
    }
}

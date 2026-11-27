//! `init credentials <build>`: the build's empty credentials folders (root's, exactly `0700`) and
//! a list of which credential files are present. A credential is only ever looked at with
//! `lstat`: never opened, never sized, never shown (R9).

use super::install::{Target, check_folders};
use crate::config::BuildConfig;
use crate::units::credential_file;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::Path;

const MODE: u32 = 0o700;

/// One folder. An existing one must be a folder (not a link) of `t.owner`, exactly `0700`, and is
/// never changed; a missing one is made `0700` at creation. `Ok(true)` when it was made.
fn credentials_folder(t: &Target, path: &Path) -> Result<bool, String> {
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
            let mode = m.mode() & 0o7777;
            if mode != MODE {
                return Err(format!(
                    "{shown} has mode {mode:04o}, not 0700: it holds credentials, and init never \
                     changes an existing folder. `sudo chmod 0700 {shown}`."
                ));
            }
            Ok(false)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(MODE).create(path).map_err(|e| {
                format!("Cannot make the folder {shown}: {e}. Check the folder above it.")
            })?;
            // Exactly 0700, whatever the umask took away.
            fs::set_permissions(path, fs::Permissions::from_mode(MODE)).map_err(|e| {
                format!("Cannot set the mode of {shown}: {e}. `sudo chmod 0700 {shown}`.")
            })?;
            Ok(true)
        }
        Err(e) => Err(format!(
            "Cannot read {shown}: {e}. Check it and the folders above it."
        )),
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

/// Make (or check) the build's credentials folders, then list every credential the config names.
pub fn init_credentials(t: &Target, cfg: &BuildConfig, out: &mut dyn Write) -> Result<(), String> {
    let werr = |e: std::io::Error| format!("Cannot write to the terminal: {e}.");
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
    for f in &folders {
        let made = credentials_folder(t, f)?;
        writeln!(
            out,
            "{}: {}",
            f.display(),
            if made { "made" } else { "unchanged" }
        )
        .map_err(werr)?;
    }
    writeln!(out, "Credentials (a file is only looked at, never opened):").map_err(werr)?;
    for id in &cfg.home.credentials {
        let path = build_dir.join(credential_file(id));
        match fs::symlink_metadata(&path) {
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
                return Err(format!("Cannot read {}: {e}.", path.display()));
            }
        }
    }
    Ok(())
}

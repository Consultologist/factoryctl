//! `factoryctl stage config <build>`.

use super::Env;
use super::seed::seed;
use crate::fingerprint::{
    TEMPLATE_DIR_MODE, open_canonical_dir, open_dir, open_source, template_file_mode,
};
use crate::github::meta::known_hosts;
use crate::service::root_step::copy_tree;
use crate::state::random_hex;
use nix::errno::Errno;
use std::fs::{File, Permissions};
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

/// Copies the template (`template`, `/etc/factoryctl/templates/<build>` in production) into the
/// staging folder `<state>/<build>/home-next` (the driver user's, `0700`), for the owner to edit
/// and then give to `accept config`. Links are copied as links, with their text, never followed;
/// files keep their mode as the template has it (`0644`, or `0755` when executable); folders are
/// `0755`. With no template yet, the staging folder gets the seed files of the build's config
/// ([`seed`], 0.5.0, #144), with the same modes and GitHub's host keys read from its `meta`
/// (`meta`, not called when there is a template); the output names what is left to fill.
///
/// Refused, with nothing changed, when a staging folder already exists (it may hold the owner's
/// edits). The copy is made under a temporary name and renamed into place only when complete, so
/// a failed copy leaves no staging folder. The host keys are read before anything is made.
pub fn config(
    env: &Env,
    template: &Path,
    meta: &dyn Fn() -> Result<String, String>,
    out: &mut dyn Write,
) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("stage config {build}"))?;
    let staged = env.paths.home_next();
    let exists = || {
        format!(
            "a staged copy already exists: edit it, or remove it ({}); then run `factoryctl \
             accept config {build}`",
            staged.display()
        )
    };
    match std::fs::symlink_metadata(&staged) {
        Ok(_) => return Err(exists()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", staged.display())),
    }
    // The template, opened from `/` one component at a time without following a link.
    let src = match open_canonical_dir(template) {
        Ok(fd) => Some(fd),
        Err(Errno::ENOENT) => None,
        Err(e) => {
            return Err(format!(
                "the template {}: cannot open it without following a link: {e}",
                template.display()
            ));
        }
    };
    let files = match &src {
        Some(_) => Vec::new(),
        None => seed(env.cfg, &known_hosts(&meta()?)?),
    };
    env.paths
        .ensure()
        .map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
    let state =
        open_source(&env.paths.dir).map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
    let suffix =
        random_hex().map_err(|e| format!("reading /dev/urandom for a temporary name: {e}"))?;
    let tmp_name = format!(".home-next.new-{suffix}");
    let tmp_path = env.paths.dir.join(&tmp_name);
    let private = nix::sys::stat::Mode::from_bits_truncate(0o700);
    nix::sys::stat::mkdirat(&state, tmp_name.as_str(), private)
        .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
    let made = (|| {
        let dst = open_dir(&state, tmp_name.as_str())
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        nix::sys::stat::fchmod(&dst, private)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        if let Some(src) = &src {
            let mut count = 0;
            copy_tree(src, &dst, template, 1, &mut count)
                .map_err(|e| format!("copying the template: {e}"))?;
        }
        for (path, text) in &files {
            write_file(&dst, path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        use nix::fcntl::{RenameFlags, renameat2};
        match renameat2(
            &state,
            tmp_name.as_str(),
            &state,
            "home-next",
            RenameFlags::RENAME_NOREPLACE,
        ) {
            Ok(()) => Ok(()),
            Err(Errno::EEXIST) | Err(Errno::ENOTEMPTY) => Err(exists()),
            Err(e) => Err(format!("{}: {e}", staged.display())),
        }
    })();
    if let Err(e) = made {
        let _ = std::fs::remove_dir_all(&tmp_path);
        return Err(e);
    }
    let said = match src {
        Some(_) => writeln!(
            out,
            "Staged the template {} of build {build} in {}. Edit it there, then run \
             `factoryctl accept config {build}`.",
            template.display(),
            staged.display()
        ),
        None => writeln!(
            out,
            "There is no template of build {build} yet ({}): staged the files of this build's \
             config in {}. Fill in <name>, <email> and <signing key> in .gitconfig and <model> \
             in .claude/settings.json there{}, then run `factoryctl accept config {build}`.",
            template.display(),
            staged.display(),
            install_plugins(&env.cfg.plugins)
        ),
    };
    said.map_err(|e| e.to_string())
}

/// What the seeded message says about `[guard] plugins`, which no seed file holds.
fn install_plugins(plugins: &[String]) -> String {
    if plugins.is_empty() {
        return String::new();
    }
    format!(
        ", and install the plugins {} in it (then remove the enabledPlugins and other keys the \
         install adds to .claude/settings.json and .claude.json)",
        plugins.join(", ")
    )
}

/// Writes `text` to the new file `path` (relative, plain names only) below the folder open as
/// `root`, making its folders: folders `0755` and the file `0644`, as a copied template has
/// them, synced; nothing is followed.
fn write_file(root: &OwnedFd, path: &Path, text: &str) -> Result<(), String> {
    use nix::fcntl::{OFlag, openat};
    use nix::sys::stat::{Mode, fchmod, mkdirat};
    let err = |e: Errno| e.to_string();
    let parts: Vec<Component> = path.components().collect();
    let Some((Component::Normal(name), folders)) = parts.split_last() else {
        return Err("not a file's name".to_string());
    };
    let mut dir = root.try_clone().map_err(|e| e.to_string())?;
    let mut made: PathBuf = PathBuf::new();
    for folder in folders {
        let Component::Normal(folder) = folder else {
            return Err("not a plain folder's name".to_string());
        };
        made.push(folder);
        let mode = Mode::from_bits_truncate(TEMPLATE_DIR_MODE);
        match mkdirat(&dir, *folder, mode) {
            Ok(()) | Err(Errno::EEXIST) => {}
            Err(e) => return Err(format!("{}: {e}", made.display())),
        }
        let next = open_dir(&dir, *folder).map_err(err)?;
        // Whatever the umask left.
        fchmod(&next, mode).map_err(err)?;
        nix::unistd::fsync(&dir).map_err(err)?;
        dir = next;
    }
    let out = openat(
        &dir,
        *name,
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .map_err(err)?;
    let mut out = File::from(out);
    out.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    out.set_permissions(Permissions::from_mode(template_file_mode(0o644)))
        .map_err(|e| e.to_string())?;
    out.sync_all().map_err(|e| e.to_string())?;
    nix::unistd::fsync(&dir).map_err(err)
}

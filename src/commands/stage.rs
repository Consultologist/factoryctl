//! `factoryctl stage config <build>`.

use super::Env;
use crate::fingerprint::{open_canonical_dir, open_source};
use crate::service::root_step::copy_tree;
use crate::state::random_hex;
use nix::errno::Errno;
use std::io::Write;
use std::path::Path;

/// Copies the template (`template`, `/etc/factoryctl/templates/<build>` in production) into the
/// staging folder `<state>/<build>/home-next` (the driver user's, `0700`), for the owner to edit
/// and then give to `accept config`. Links are copied as links, with their text, never followed;
/// files keep their mode as the template has it (`0644`, or `0755` when executable); folders are
/// `0755`. With no template yet, the staging folder is made empty, and the output says so.
///
/// Refused, with nothing changed, when a staging folder already exists (it may hold the owner's
/// edits). The copy is made under a temporary name and renamed into place only when complete, so
/// a failed copy leaves no staging folder.
pub fn config(env: &Env, template: &Path, out: &mut dyn Write) -> Result<(), String> {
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
        let dst = crate::fingerprint::open_dir(&state, tmp_name.as_str())
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        nix::sys::stat::fchmod(&dst, private)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        if let Some(src) = &src {
            let mut count = 0;
            copy_tree(src, &dst, template, 1, &mut count)
                .map_err(|e| format!("copying the template: {e}"))?;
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
            "There is no template of build {build} yet ({}): made an empty staged copy in {}. \
             Fill it, then run `factoryctl accept config {build}`.",
            template.display(),
            staged.display()
        ),
    };
    said.map_err(|e| e.to_string())
}

//! `init units <build>`: the session socket and the service template, rendered exactly as
//! `doctor` renders them, installed through the one install path.

use super::install::{Confirm, Installed, Target, install_file};
use crate::config::{self, BuildConfig, HomeLookup};
use crate::doctor::probe::{UNIT_DIR, service_unit, socket_unit};
use crate::doctor::sys::Users;
use crate::units::{render_service, render_socket};
use std::io::Write;
use std::path::Path;

/// Load the installed config of `build` (`<base>/etc/factoryctl/builds`), then [`init_units`].
pub fn init_units_installed(
    t: &Target,
    homes: &dyn HomeLookup,
    users: &dyn Users,
    build: &str,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let dir = t.base.join("etc/factoryctl/builds");
    let cfg = config::load_build(&dir, build, homes).map_err(|e| {
        format!(
            "Cannot load the config of {build}: {e}. Install it first: sudo factoryctl init \
             config file|ask {build}."
        )
    })?;
    init_units(t, build, &cfg, users, confirm, out)
}

/// Write the socket, then the service, each asked about once. A "no" for one leaves the other as
/// answered, and the result is an error naming what was not written.
pub fn init_units(
    t: &Target,
    build: &str,
    cfg: &BuildConfig,
    users: &dyn Users,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let b = users.user(&cfg.build_user).ok_or_else(|| {
        format!(
            "The build user {} does not exist, so the service cannot be rendered. Create the \
             account, or correct `build_user` in the build's config; nothing was written.",
            cfg.build_user
        )
    })?;
    let socket_text = render_socket(cfg).map_err(|e| {
        format!("The socket cannot be rendered for this config ({e}). Correct the config.")
    })?;
    let service_text =
        render_service(cfg, &b.home, b.uid, b.gid, &cfg.home.credentials).map_err(|e| {
            format!("The service cannot be rendered for this config ({e}). Correct the config.")
        })?;
    let unit_dir = UNIT_DIR.trim_start_matches('/');
    let mut declined = Vec::new();
    let mut written = false;
    for (name, text) in [
        (socket_unit(build), socket_text),
        (service_unit(build), service_text),
    ] {
        let rel = Path::new(unit_dir).join(&name);
        match install_file(t, &rel, &text, None, confirm, out)? {
            Installed::Written => written = true,
            Installed::Unchanged => {}
            Installed::Declined => declined.push(name),
        }
    }
    if written {
        writeln!(
            out,
            "Next: sudo systemctl daemon-reload, then sudo systemctl enable --now \
             {}",
            socket_unit(build)
        )
        .map_err(|e| format!("Cannot write to the terminal: {e}."))?;
    }
    if declined.is_empty() {
        Ok(())
    } else {
        Err(format!("Not written: {}.", declined.join(", ")))
    }
}

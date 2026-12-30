//! `init units <build>`: the session socket and the service template, rendered exactly as
//! `doctor` renders them, installed through the one install path.

use super::install::{Confirm, Installed, Target, install_file, load_installed_build};
use crate::config::{BuildConfig, check_accounts};
use crate::doctor::probe::{UNIT_DIR, service_unit, socket_unit};
use crate::doctor::sys::{Runner, Users, UsersHomes};
use crate::units::{render_service, render_socket};
use std::io::Write;
use std::path::Path;

/// Load the installed config of `build` (`<base>/etc/factoryctl/builds`), then [`init_units`].
pub fn init_units_installed(
    t: &Target,
    users: &dyn Users,
    build: &str,
    runner: &dyn Runner,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let cfg = load_installed_build(t, build)?;
    init_units(t, build, &cfg, users, runner, confirm, out)
}

/// Write the socket, then the service, each asked about once. A "no" for one leaves the other as
/// answered, and the result is an error naming what was not written. When a unit was written,
/// systemd is reloaded through `runner`; a failed reload is an error too.
pub fn init_units(
    t: &Target,
    build: &str,
    cfg: &BuildConfig,
    users: &dyn Users,
    runner: &dyn Runner,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    check_accounts(cfg, &UsersHomes(users)).map_err(|e| format!("{e}; nothing was written."))?;
    let b = users.user(&cfg.build_user).ok_or_else(|| {
        format!(
            "The build account {} does not exist: run sudo factoryctl init accounts {build}; \
             nothing was written.",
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
    let mut written = Vec::new();
    let mut not_written = Vec::new();
    let mut errors = Vec::new();
    for (name, text) in [
        (socket_unit(build), socket_text),
        (service_unit(build), service_text),
    ] {
        let rel = Path::new(unit_dir).join(&name);
        match install_file(t, &rel, &text, None, confirm, out) {
            Ok(Installed::Written) => written.push(name),
            Ok(Installed::Unchanged) => {}
            Ok(Installed::Declined) => not_written.push(name),
            Err(e) => {
                errors.push(e);
                not_written.push(name);
            }
        }
    }
    let mut reload_failed = None;
    if !written.is_empty() {
        reload_failed = super::reload(runner, out).err();
        writeln!(
            out,
            "Next: sudo systemctl enable --now {}",
            socket_unit(build)
        )
        .map_err(|e| format!("Cannot write to the terminal: {e}."))?;
    }
    if not_written.is_empty() {
        return reload_failed.map_or(Ok(()), Err);
    }
    // Say what was and what was not written: a first file may have been written before the
    // second was refused.
    let mut msg = errors.join("\n");
    if !msg.is_empty() {
        msg.push('\n');
    }
    let list = |names: &[String], verb: &str| {
        names
            .iter()
            .map(|n| format!("{n} was {verb}."))
            .collect::<Vec<_>>()
            .join(" ")
    };
    msg.push_str(&list(&not_written, "not written"));
    if !written.is_empty() {
        msg.push(' ');
        msg.push_str(&list(&written, "written"));
    }
    if let Some(failed) = reload_failed {
        msg.push('\n');
        msg.push_str(&failed);
    }
    Err(msg)
}

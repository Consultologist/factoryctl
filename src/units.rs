//! The two systemd units of a build (socket and service), rendered from the templates in
//! `packaging/systemd/`. systemd reads `%`, `\`, quotes and whitespace in unit files, so every
//! value is checked before it is put in.

use crate::config::{BuildConfig, valid_name};
use std::path::Path;

const SOCKET: &str = include_str!("../packaging/systemd/factoryctl-session@.socket.in");
const SERVICE: &str = include_str!("../packaging/systemd/factoryctl-session@.service.in");

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UnitError {
    #[error("cannot put {what} \"{value}\" in a unit: {why}")]
    BadValue {
        what: &'static str,
        value: String,
        why: &'static str,
    },
}

fn bad(what: &'static str, value: &str, why: &'static str) -> UnitError {
    UnitError::BadValue {
        what,
        value: value.to_string(),
        why,
    }
}

fn check_build(name: &str) -> Result<(), UnitError> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(bad("the build name", name, "not a valid build name"))
    }
}

/// `[a-z_][a-z0-9_-]*`, at most 32 characters.
fn check_user(user: &str) -> Result<(), UnitError> {
    let mut chars = user.chars();
    let ok = user.len() <= 32
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(bad("the build user", user, "not a plain user name"))
    }
}

/// Absolute, only `[A-Za-z0-9._/-]`, no `..` component.
fn check_home(home: &Path) -> Result<&str, UnitError> {
    let s = home.to_str().unwrap_or("");
    let ok = s.starts_with('/')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
        && !s.split('/').any(|p| p == "..");
    if ok {
        Ok(s)
    } else {
        Err(bad(
            "the build user's home",
            &home.to_string_lossy(),
            "must be absolute, use only letters, digits and . _ / -, and have no \"..\"",
        ))
    }
}

pub fn render_socket(cfg: &BuildConfig) -> Result<String, UnitError> {
    check_build(&cfg.name)?;
    check_user(&cfg.build_user)?;
    Ok(SOCKET
        .replace("@BUILD_USER@", &cfg.build_user)
        .replace("@BUILD@", &cfg.name))
}

/// `home` is the build user's home directory.
pub fn render_service(cfg: &BuildConfig, home: &Path) -> Result<String, UnitError> {
    check_build(&cfg.name)?;
    check_user(&cfg.build_user)?;
    let home = check_home(home)?;
    Ok(SERVICE
        .replace("@BUILD_USER@", &cfg.build_user)
        .replace("@BUILD@", &cfg.name)
        .replace("@HOME@", home))
}

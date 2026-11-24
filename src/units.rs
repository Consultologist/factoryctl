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

/// Absolute and clean (no empty, `.` or `..` component, no trailing `/`), only `[A-Za-z0-9._/-]`.
fn check_path<'a>(what: &'static str, path: &'a Path) -> Result<&'a str, UnitError> {
    let s = path.to_str().unwrap_or("");
    let clean = s.starts_with('/')
        && (s == "/" || s.split('/').skip(1).all(|p| !matches!(p, "" | "." | "..")));
    let chars = s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
    if clean && chars {
        Ok(s)
    } else {
        Err(bad(
            what,
            &path.to_string_lossy(),
            "must be absolute and clean, and use only letters, digits and . _ / -",
        ))
    }
}

/// `[a-z0-9-]+`.
fn check_credential_id(id: &str) -> Result<(), UnitError> {
    if !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        Ok(())
    } else {
        Err(bad(
            "a credential id",
            id,
            "must be lower-case letters, digits and -",
        ))
    }
}

/// The file a credential id names under the build's credentials folder: `ssh-<alias>` is
/// `ssh/<alias>`, any other id is the file of that name.
fn credential_file(id: &str) -> String {
    match id.strip_prefix("ssh-") {
        Some(alias) if !alias.is_empty() => format!("ssh/{alias}"),
        _ => id.to_string(),
    }
}

/// `home` is the build user's home directory; `uid` and `gid` own the session's tmpfs home;
/// `credentials` are the ids to load, one `LoadCredential=` each.
pub fn render_service(
    cfg: &BuildConfig,
    home: &Path,
    uid: u32,
    gid: u32,
    credentials: &[String],
) -> Result<String, UnitError> {
    check_build(&cfg.name)?;
    check_user(&cfg.build_user)?;
    let home = check_home(home)?;
    let mut lines = vec![format!(
        "TemporaryFileSystem={home}:mode=0700,uid={uid},gid={gid}"
    )];
    let mut writable = Vec::new();
    for bind in &cfg.home.binds {
        let b = check_path("a bind path", bind)?;
        lines.push(format!("BindPaths={b}"));
        writable.push(format!("ReadWritePaths={b}"));
    }
    for (target, source) in &cfg.home.read_only_binds {
        let t = check_path("a read-only bind target", target)?;
        let s = check_path("a read-only bind source", source)?;
        lines.push(format!("BindReadOnlyPaths={s}:{t}"));
    }
    let dir = cfg.credentials_dir();
    let dir = check_path("the credentials folder", &dir)?;
    for id in credentials {
        check_credential_id(id)?;
        let file = credential_file(id);
        let path = format!("{dir}/{file}");
        check_path("a credential path", Path::new(&path))?;
        lines.push(format!("LoadCredential={id}:{path}"));
    }
    lines.push("# only the binds are writable".to_string());
    lines.extend(writable);
    let settings = lines.join("\n");
    Ok(SERVICE
        .replace("@BUILD_USER@", &cfg.build_user)
        .replace("@BUILD@", &cfg.name)
        .replace("@HOME_SETTINGS@", &settings))
}

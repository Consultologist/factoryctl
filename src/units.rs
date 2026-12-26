//! The two systemd units of a build (socket and service), rendered from the templates in
//! `packaging/systemd/`. systemd reads `%`, `\`, quotes and whitespace in unit files, so every
//! value is checked before it is put in.

use crate::config::{BuildConfig, valid_credential_id, valid_name};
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

/// The build user's home: an absolute, clean path, not `/`.
fn check_home(home: &Path) -> Result<&str, UnitError> {
    check_path("the build user's home", home)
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
    let clean = s.starts_with('/') && s.split('/').skip(1).all(|p| !matches!(p, "" | "." | ".."));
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

/// The shared rule, [`valid_credential_id`].
fn check_credential_id(id: &str) -> Result<(), UnitError> {
    if valid_credential_id(id) {
        Ok(())
    } else {
        Err(bad(
            "a credential id",
            id,
            "must be claude-token, gh-token, signing-key or ssh-<host alias> (letters, digits and \
             . _ -, not starting with '.', not a name ssh reads in ~/.ssh such as config), at \
             most 255 long",
        ))
    }
}

/// The file a credential id names under the build's credentials folder: `ssh-<alias>` is
/// `ssh/<alias>`, any other id is the file of that name. Shared with the doctor's root half.
pub fn credential_file(id: &str) -> String {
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
    if uid == 0 || gid == 0 {
        return Err(bad(
            "the session home's owner",
            &format!("{uid}:{gid}"),
            "must not be root",
        ));
    }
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
    for (n, id) in credentials.iter().enumerate() {
        check_credential_id(id)?;
        if credentials[..n].contains(id) {
            return Err(bad("a credential id", id, "is given twice"));
        }
        let file = credential_file(id);
        let path = format!("{dir}/{file}");
        check_path("a credential path", Path::new(&path))?;
        lines.push(format!("LoadCredential={id}:{path}"));
    }
    if let Some(browsers) = &cfg.home.playwright_browsers_path {
        let b = check_path("the Playwright browsers folder", browsers)?;
        lines.push(
            "# Playwright's browsers, root's and read-only to the session (home.playwright_browsers_path)"
                .to_string(),
        );
        lines.push(format!("Environment=PLAYWRIGHT_BROWSERS_PATH={b}"));
    }
    lines.push("# only the binds are writable".to_string());
    lines.extend(writable);
    let settings = lines.join("\n");
    // The build's own Claude Code (0.4.0, #86): a tested version (the loader refuses any other),
    // so one plain word; checked here all the same, then the program's path as every path is.
    let version = &cfg.sessions.claude_version;
    if version.is_empty() || version.contains('/') {
        return Err(bad(
            "the Claude Code version",
            version,
            "must be one word, a tested version",
        ));
    }
    let program = crate::claude_version::claude_program(version);
    let program = check_path("the build's Claude Code program", &program)?;
    Ok(SERVICE
        .replace("@CLAUDE_PROGRAM@", program)
        .replace("@BUILD_USER@", &cfg.build_user)
        .replace("@BUILD@", &cfg.name)
        .replace("@HOME_SETTINGS@", &settings))
}

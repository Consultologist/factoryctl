//! The session's home, its credentials and its tools: what the wrapper (`factoryctl session`)
//! does after the request's checks and before anything runs.
//!
//! - [`check_tool_owned_by`]: every tool the session runs, and every folder on its way, is
//!   root's and writable only by root.
//! - [`home_is_private`]: the home is the unit's private tmpfs.
//! - [`fill_home`]: the empty home is filled from the root-owned template.
//! - [`place_credentials`]: the credentials systemd loaded are placed for the session.
//!
//! No credential is ever printed: errors name the credential's id, never its content; gpg's
//! output is never shown; and what holds a token prints only its name when debugged.

use crate::config::{CREDENTIAL_IDS, valid_credential_id};
use crate::fingerprint::{
    MAX_DEPTH, MAX_ENTRIES, MAX_FILE, template_link_into, template_link_within,
};
use crate::service::wrapper::{Captured, ChildEnv, Runner, open_regular, words};
use nix::fcntl::{OFlag, open};
use nix::sys::stat::Mode;
use nix::sys::statfs::{TMPFS_MAGIC, statfs};
use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// The credentials' ids in `$CREDENTIALS_DIRECTORY` (one `LoadCredential=` line each), besides
/// `ssh-<host alias>`.
pub(crate) const CLAUDE_TOKEN_ID: &str = CREDENTIAL_IDS[0];
pub(crate) const GH_TOKEN_ID: &str = CREDENTIAL_IDS[1];
pub(crate) const SIGNING_KEY_ID: &str = CREDENTIAL_IDS[2];
const SSH_PREFIX: &str = "ssh-";

/// The most bytes a credential file holds (a token, an SSH key, an armoured signing key).
const MAX_CREDENTIAL: u64 = 64 * 1024;

/// gpg's import of the signing key: bounded like a doctor check.
const GPG_IMPORT_TIMEOUT: Duration = Duration::from_secs(15);

/// The most links a tool's path is followed through.
const MAX_TOOL_LINKS: usize = 8;

/// The programs the wrapper and its children run, by absolute path, and who must own them and
/// every folder above them ([`check_tool_owned_by`]).
#[derive(Debug, Clone, Copy)]
pub struct Tools<'a> {
    /// The user id that must own each tool and its folders: root ([`SYSTEM_TOOLS`]); another
    /// only in tests.
    pub owner: u32,
    /// Where the folders' check starts: `/` ([`SYSTEM_TOOLS`]); a test's folder only in tests,
    /// as the root step's check of the read-only bind sources.
    pub stop: &'a str,
    pub claude: &'a str,
    pub git: &'a str,
    pub ssh: &'a str,
    pub gh: &'a str,
    /// Run by the wrapper to import the signing key, and by git for `-S`.
    pub gpg: &'a str,
    /// `doctor`'s shell, for the `[doctor] checks`.
    pub sh: &'a str,
}

impl Tools<'_> {
    /// Every tool, checked on every run before anything else.
    pub fn all(&self) -> [&str; 6] {
        [self.claude, self.git, self.ssh, self.gh, self.gpg, self.sh]
    }
}

/// The tools the session service runs. `/usr/bin/sh`, not `/bin/sh`: on a merged-`/usr`
/// system `/bin` is a link, which the check refuses on a tool's way. `claude` is `/usr/bin/claude`
/// as the session unit shows it: the build's own program bound read-only over the package's (0.4.0,
/// #86), whose version the wrapper checks before any `claude` runs.
pub const SYSTEM_TOOLS: Tools<'static> = Tools {
    owner: 0,
    stop: "/",
    claude: crate::doctor::probe::CLAUDE,
    git: "/usr/bin/git",
    ssh: "/usr/bin/ssh",
    gh: "/usr/bin/gh",
    gpg: "/usr/bin/gpg",
    sh: "/usr/bin/sh",
};

/// The tokens a session's `claude` gets in its environment. Its `Debug` shows no token.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionEnv {
    pub claude_token: String,
    pub gh_token: String,
}

impl fmt::Debug for SessionEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionEnv { claude_token: <hidden>, gh_token: <hidden> }")
    }
}

/// Fills the session's empty `home` from `template`, before anything runs in it.
///
/// - The home must hold nothing but the bind mount points (`mount_points`, absolute paths in
///   `home`) and the folders on their way, as systemd makes them in a fresh tmpfs: anything
///   else means the mounts are wrong, and is refused.
/// - The template is copied without following a link: folders, regular files and links, each
///   with its mode (the permission bits). A link is copied as its text, and only if that text
///   is relative and stays strictly inside the template, `..` only before the first name (3b's
///   rule, judged by the text).
/// - Nothing of the template may be at or below a mount point; a folder on the way to one is
///   kept as the home has it, and filled with the rest of the template's.
///
/// The template is root's and not the build user's to change, so it is read with plain calls;
/// an entry of any other kind, or past the fingerprint's limits, is refused.
pub fn fill_home(template: &Path, home: &Path, mount_points: &[PathBuf]) -> Result<(), String> {
    let points = mount_points
        .iter()
        .map(|m| {
            m.strip_prefix(home)
                .ok()
                .filter(|r| !r.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .ok_or_else(|| {
                    format!(
                        "the mount point {} is not inside the home {}",
                        m.display(),
                        home.display()
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    home_is_empty(home, Path::new(""), &points)?;
    let meta = fs::symlink_metadata(template)
        .map_err(|e| format!("cannot read the template {}: {e}", template.display()))?;
    if !meta.is_dir() {
        return Err(format!(
            "the template {} is not a folder",
            template.display()
        ));
    }
    Fill {
        template,
        home,
        points: &points,
        entries: 0,
    }
    .folder(Path::new(""), 0)
}

/// The home at `rel` holds only the mount points and the folders on their way.
fn home_is_empty(home: &Path, rel: &Path, points: &[PathBuf]) -> Result<(), String> {
    let dir = home.join(rel);
    let entries = fs::read_dir(&dir)
        .map_err(|e| format!("cannot read the session's home {}: {e}", dir.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("cannot read the session's home {}: {e}", dir.display()))?;
        let r = rel.join(entry.file_name());
        if points.contains(&r) {
            continue;
        }
        if points.iter().any(|p| p.starts_with(&r)) {
            // `DirEntry::metadata` does not follow a link.
            let meta = entry
                .metadata()
                .map_err(|e| format!("cannot read ~/{}: {e}", r.display()))?;
            if meta.is_dir() {
                home_is_empty(home, &r, points)?;
                continue;
            }
        }
        return Err(format!(
            "the session's home already holds ~/{} before the template is copied: under the unit \
             it is a fresh tmpfs holding only the mount points of home.binds and \
             home.read_only_binds (check the unit's TemporaryFileSystem=, BindPaths= and \
             BindReadOnlyPaths= lines)",
            r.display()
        ));
    }
    Ok(())
}

/// The copy of a template into a home.
struct Fill<'a> {
    template: &'a Path,
    home: &'a Path,
    /// The mount points, relative to the home.
    points: &'a [PathBuf],
    entries: usize,
}

impl Fill<'_> {
    /// The fingerprint's link rule ([`template_link_within`]), the one the root step judged the
    /// template by, so a template it accepted copies: the link at `rel` whose text is `target`.
    fn link_within(&self, rel: &Path, target: &Path) -> Result<bool, String> {
        let shown = rel.display();
        let (Some(rel_text), Some(target)) = (rel.to_str(), target.to_str()) else {
            return Err(format!(
                "the template's link {shown}: a name or a text that is not UTF-8"
            ));
        };
        let folder = self.template.join(rel.parent().unwrap_or(Path::new("")));
        let dir = open(
            &folder,
            OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| format!("cannot read the folder of the template's link {shown}: {e}"))?;
        Ok(template_link_within(&dir, rel_text, target))
    }

    fn folder(&mut self, rel: &Path, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(format!(
                "the template is deeper than {MAX_DEPTH} folders, at {}",
                rel.display()
            ));
        }
        let src = self.template.join(rel);
        let cannot = |e: io::Error| format!("cannot read the template's {}: {e}", src.display());
        let mut names = Vec::new();
        for entry in fs::read_dir(&src).map_err(cannot)? {
            names.push(entry.map_err(cannot)?.file_name());
        }
        names.sort();
        for name in names {
            self.entries += 1;
            if self.entries > MAX_ENTRIES {
                return Err(format!(
                    "the template holds more than {MAX_ENTRIES} entries"
                ));
            }
            self.entry(&rel.join(name), depth)?;
        }
        Ok(())
    }

    fn entry(&mut self, rel: &Path, depth: usize) -> Result<(), String> {
        let shown = rel.display();
        if let Some(p) = self.points.iter().find(|p| rel.starts_with(p)) {
            return Err(format!(
                "the template holds {shown}, at or in the mount point ~/{}: the template must \
                 hold nothing where a persistent folder is bound",
                p.display()
            ));
        }
        let src = self.template.join(rel);
        let dst = self.home.join(rel);
        let meta = fs::symlink_metadata(&src)
            .map_err(|e| format!("cannot read the template's {shown}: {e}"))?;
        let mode = meta.mode() & 0o777;
        let kind = meta.file_type();
        let on_the_way = self.points.iter().any(|p| p.starts_with(rel));
        if on_the_way && !kind.is_dir() {
            return Err(format!(
                "the template's {shown} is not a folder, but a mount point is inside it"
            ));
        }
        let cannot = |e: io::Error| format!("cannot copy the template's {shown} to the home: {e}");
        if kind.is_dir() {
            let kept = on_the_way && fs::symlink_metadata(&dst).is_ok_and(|m| m.is_dir());
            if !kept {
                DirBuilder::new().mode(0o700).create(&dst).map_err(cannot)?;
            }
            self.folder(rel, depth + 1)?;
            if !kept {
                fs::set_permissions(&dst, fs::Permissions::from_mode(mode)).map_err(cannot)?;
            }
        } else if kind.is_file() {
            let mut from = open_regular(&src).map_err(cannot)?;
            let mut to = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(OFlag::O_NOFOLLOW.bits())
                .open(&dst)
                .map_err(cannot)?;
            let copied = io::copy(&mut (&mut from).take(MAX_FILE + 1), &mut to).map_err(cannot)?;
            if copied > MAX_FILE {
                return Err(format!(
                    "the template's {shown} is larger than {MAX_FILE} bytes"
                ));
            }
            fs::set_permissions(&dst, fs::Permissions::from_mode(mode)).map_err(cannot)?;
        } else if kind.is_symlink() {
            let target = fs::read_link(&src)
                .map_err(|e| format!("cannot read the template's link {shown}: {e}"))?;
            if !self.link_within(rel, &target)? {
                return Err(format!(
                    "the template's {shown}: a link in the template may point only within it, by \
                     its relative text"
                ));
            }
            // Both UTF-8 here: `link_within` refused any other.
            if let (Some(r), Some(t)) = (rel.to_str(), target.to_str())
                && let Some(p) = template_link_into(r, t, self.points)
            {
                return Err(format!(
                    "the template's {shown}: a link in the template that reaches the persistent folder \
                     ~/{}, whose files no check of the template sees",
                    p.display()
                ));
            }
            std::os::unix::fs::symlink(&target, &dst).map_err(cannot)?;
        } else {
            return Err(format!(
                "the template's {shown} is not a file, a folder or a link"
            ));
        }
        Ok(())
    }
}

/// Reads the credential `id` from `dir`: a regular file (not a link), at most
/// [`MAX_CREDENTIAL`] bytes. An error names the credential, never its content.
fn read_credential(dir: &Path, id: &str) -> Result<Vec<u8>, String> {
    let path = dir.join(id);
    let mut file = open_regular(&path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            format!(
                "the credential {id} is missing from {} (its file in the build's credentials \
                 folder, and the unit's LoadCredential= line)",
                dir.display()
            )
        } else {
            format!("the credential {id} cannot be read: {e}")
        }
    })?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_CREDENTIAL + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the credential {id} cannot be read: {e}"))?;
    if bytes.len() as u64 > MAX_CREDENTIAL {
        return Err(format!(
            "the credential {id} is longer than {MAX_CREDENTIAL} bytes"
        ));
    }
    Ok(bytes)
}

/// A token credential: one word of printable ASCII, surrounding whitespace dropped.
fn read_token(dir: &Path, id: &str) -> Result<String, String> {
    let bytes = read_credential(dir, id)?;
    let token = bytes.trim_ascii();
    if token.is_empty() {
        return Err(format!("the credential {id} is empty"));
    }
    if !token.iter().all(u8::is_ascii_graphic) {
        return Err(format!(
            "the credential {id} is not a token: it must be one word of printable ASCII"
        ));
    }
    // Printable ASCII only: this is UTF-8.
    Ok(String::from_utf8_lossy(token).into_owned())
}

/// `path` (shown as `shown`) is a folder of the build user's own, `0700`: made when missing,
/// its mode set when the template made it. A link or a file there is refused.
fn private_folder(path: &Path, shown: &str) -> Result<(), String> {
    let cannot = |e: io::Error| format!("cannot make {shown} a private folder: {e}");
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "{shown} is not a folder (the template made it a link or a file)"
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            DirBuilder::new().mode(0o700).create(path).map_err(cannot)?;
        }
        Err(e) => return Err(cannot(e)),
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(cannot)
}

/// Places the credentials systemd loaded into `dir` (`$CREDENTIALS_DIRECTORY`) for the session
/// whose home is `home`, and returns the tokens for `claude`'s environment.
///
/// - `claude-token` and `gh-token` are required, each one word of printable ASCII;
/// - each `ssh-<alias>` is written to `~/.ssh/<alias>`, `0600` (`~/.ssh` made `0700`);
/// - `signing-key`, when present, is imported by `gpg --batch --import` (`tools.gpg`, which the
///   wrapper checked with every tool before this) from stdin, into `~/.gnupg` (`0700`), bounded
///   in time;
/// - any other credential is refused.
///
/// No error quotes a credential's content, nor gpg's output (it could echo key material): only
/// the credential's id and gpg's exit status.
pub fn place_credentials(
    dir: &Path,
    home: &Path,
    r: &dyn Runner,
    tools: &Tools,
) -> Result<SessionEnv, String> {
    let cannot = |e: io::Error| format!("cannot read the credentials {}: {e}", dir.display());
    let mut ids = Vec::new();
    for entry in fs::read_dir(dir).map_err(cannot)? {
        let name = entry.map_err(cannot)?.file_name();
        let Some(id) = name.to_str() else {
            return Err(format!(
                "the credentials hold {}, a name that is not UTF-8",
                name.to_string_lossy()
            ));
        };
        ids.push(id.to_string());
    }
    ids.sort();
    // The unit's rule ([`valid_credential_id`]): the kinds known, an alias a plain name and not
    // one of the files ssh reads in `~/.ssh`.
    if let Some(id) = ids.iter().find(|id| !valid_credential_id(id)) {
        return Err(format!(
            "the credential {id} is of no known kind: only {CLAUDE_TOKEN_ID}, {GH_TOKEN_ID}, \
             {SIGNING_KEY_ID} and {SSH_PREFIX}<host alias> (a plain name, not one ssh reads in \
             ~/.ssh such as config or known_hosts)"
        ));
    }
    let session = SessionEnv {
        claude_token: read_token(dir, CLAUDE_TOKEN_ID)?,
        gh_token: read_token(dir, GH_TOKEN_ID)?,
    };

    let keys: Vec<&String> = ids.iter().filter(|i| i.starts_with(SSH_PREFIX)).collect();
    if !keys.is_empty() {
        let ssh = home.join(".ssh");
        private_folder(&ssh, "~/.ssh")?;
        for id in keys {
            // Checked above: a plain name, not one ssh reads by name.
            let alias = &id[SSH_PREFIX.len()..];
            let key = read_credential(dir, id)?;
            let place = |e: io::Error| {
                format!("the credential {id} cannot be placed at ~/.ssh/{alias}: {e}")
            };
            let path = ssh.join(alias);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(OFlag::O_NOFOLLOW.bits())
                .open(&path)
                .map_err(place)?;
            file.write_all(&key).map_err(place)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(place)?;
        }
    }

    if ids.iter().any(|i| i == SIGNING_KEY_ID) {
        let key = dir.join(SIGNING_KEY_ID);
        open_regular(&key)
            .map_err(|e| format!("cannot open the credential {SIGNING_KEY_ID}: {e}"))?;
        let gnupg = home.join(".gnupg");
        private_folder(&gnupg, "~/.gnupg")?;
        // The key on stdin from its file, never as an argument.
        let env = ChildEnv {
            stdin: Some(key),
            ..ChildEnv::system().with("GNUPGHOME", gnupg.as_os_str())
        };
        let argv = words(&[tools.gpg, "--batch", "--import"]);
        let failed =
            |why: String| format!("the credential {SIGNING_KEY_ID} could not be imported: {why}");
        match r.capture(home, &argv, &env, GPG_IMPORT_TIMEOUT) {
            Ok(Captured::Exited { code: 0, .. }) => {}
            // gpg's output is not shown: it could echo key material.
            Ok(Captured::Exited { code, .. }) => {
                return Err(failed(format!(
                    "gpg --batch --import failed (exit {code}; its output is not shown)"
                )));
            }
            Ok(Captured::TimedOut) => {
                return Err(failed(format!(
                    "gpg --batch --import timed out after {} s",
                    GPG_IMPORT_TIMEOUT.as_secs()
                )));
            }
            Err(e) => return Err(failed(format!("cannot run {}: {e}", tools.gpg))),
        }
    }
    Ok(session)
}

/// [`check_tool_owned_by`] root, from `/`.
pub fn check_tool(path: &Path) -> Result<(), String> {
    check_tool_owned_by(path, 0, Path::new("/"))
}

/// The tool at `path` is safe to run: it, every folder from `stop` (`/`, but in tests) down to it,
/// and — when it is a link — the link's target with every one of its folders, are owned by
/// `owner` (root, but in tests) and not writable by group or others, read without following a
/// link. No folder on the way may be a link; the tool itself may be a link (owned by `owner`),
/// followed up to [`MAX_TOOL_LINKS`] times. A link's text may hold `..` only before its first
/// name, so the folders checked are the ones the kernel walks. Everything checked must be under
/// `stop`. The same rule as the root step's for the read-only bind sources. The file it leads to
/// must not be a script (`#!` first): its interpreter would run unchecked.
pub fn check_tool_owned_by(path: &Path, owner: u32, stop: &Path) -> Result<(), String> {
    let whose = |uid: u32| {
        if uid == 0 {
            "root".to_string()
        } else {
            format!("user id {uid}")
        }
    };
    let tool = path.display();
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(format!(
            "the tool {tool} is not an absolute path without .."
        ));
    }
    let mut at = path.to_path_buf();
    for _ in 0..=MAX_TOOL_LINKS {
        let here = if at == path {
            String::new()
        } else {
            format!(" (through its link, {})", at.display())
        };
        let folder = match at.parent() {
            Some(f) if at.starts_with(stop) && at != stop => f.to_path_buf(),
            _ => {
                return Err(format!(
                    "the tool {tool}{here} is not under {}",
                    stop.display()
                ));
            }
        };
        let mut parts: Vec<&Path> = folder
            .ancestors()
            .take_while(|a| a.starts_with(stop))
            .collect();
        parts.reverse();
        for part in parts {
            let shown = part.display();
            let m = fs::symlink_metadata(part)
                .map_err(|e| format!("the tool {tool}{here}: cannot read {shown}: {e}"))?;
            if m.file_type().is_symlink() {
                return Err(format!(
                    "the tool {tool}{here}: the folder {shown} on its way is a link"
                ));
            }
            if !m.is_dir() {
                return Err(format!("the tool {tool}{here}: {shown} is not a folder"));
            }
            if m.uid() != owner || m.mode() & 0o022 != 0 {
                return Err(format!(
                    "the tool {tool}{here}: the folder {shown} is owned by {} with mode {:04o}: \
                     every folder on a tool's way must be {}'s and not writable by group or \
                     others",
                    whose(m.uid()),
                    m.mode() & 0o7777,
                    whose(owner)
                ));
            }
        }
        let m = fs::symlink_metadata(&at)
            .map_err(|e| format!("the tool {tool}{here} cannot be read: {e}"))?;
        if m.uid() != owner {
            return Err(format!(
                "the tool {tool}{here} is owned by {}: it must be {}'s",
                whose(m.uid()),
                whose(owner)
            ));
        }
        if m.file_type().is_symlink() {
            let target = fs::read_link(&at)
                .map_err(|e| format!("the tool {tool}{here}: cannot read the link: {e}"))?;
            at = follow(&folder, &target).ok_or_else(|| {
                format!(
                    "the tool {tool}{here}: its link's text {} holds .. after a name",
                    target.display()
                )
            })?;
            continue;
        }
        if !m.is_file() {
            return Err(format!("the tool {tool}{here} is not a regular file"));
        }
        if m.mode() & 0o022 != 0 {
            return Err(format!(
                "the tool {tool}{here} is writable by group or others (mode {:04o}): it must be \
                 writable only by {}",
                m.mode() & 0o7777,
                whose(owner)
            ));
        }
        // A script's interpreter, named on its first line, would run unchecked: a tool must be a
        // compiled program.
        let mut start = [0u8; 2];
        let read = open_regular(&at)
            .and_then(|mut f| {
                let mut n = 0;
                while n < start.len() {
                    let Some(room) = start.get_mut(n..) else {
                        return Err(io::Error::other("a read went past the start buffer"));
                    };
                    match f.read(room)? {
                        0 => break,
                        k => n += k,
                    }
                }
                Ok(n)
            })
            .map_err(|e| format!("the tool {tool}{here} cannot be read: {e}"))?;
        let Some(first) = start.get(..read) else {
            return Err(format!(
                "the tool {tool}{here} cannot be read: a read went past the start buffer"
            ));
        };
        if first == b"#!" {
            return Err(format!(
                "the tool {tool}{here} is a script (it starts with #!): its interpreter would not \
                 be checked, so a tool must be a compiled program"
            ));
        }
        return Ok(());
    }
    Err(format!(
        "the tool {tool} goes through more than {MAX_TOOL_LINKS} links"
    ))
}

/// Where a link in `folder` (absolute, without `..`) with the text `target` leads, as a path
/// without `.` or `..`: `None` when the text holds `..` after a name (it would be taken from
/// wherever that name leads). A `..` at `/` stays there, as the kernel's.
fn follow(folder: &Path, target: &Path) -> Option<PathBuf> {
    let mut at = if target.is_absolute() {
        PathBuf::from("/")
    } else {
        folder.to_path_buf()
    };
    let mut named = false;
    for part in target.components() {
        match part {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir if named => return None,
            Component::ParentDir => {
                at.pop();
            }
            Component::Normal(name) => {
                named = true;
                at.push(name);
            }
            Component::Prefix(_) => return None,
        }
    }
    Some(at)
}

/// The session's home is the unit's private home: a tmpfs (`TemporaryFileSystem=`), which
/// [`fill_home`] then finds empty. Anything else (the real home, a mount gone wrong) is refused.
pub fn home_is_private(home: &Path) -> Result<(), String> {
    let st = statfs(home)
        .map_err(|e| format!("cannot check the session's home {}: {e}", home.display()))?;
    if st.filesystem_type() != TMPFS_MAGIC {
        return Err(format!(
            "the session's home {} is not the unit's private home: it is not a tmpfs (check the \
             unit's TemporaryFileSystem= line)",
            home.display()
        ));
    }
    Ok(())
}

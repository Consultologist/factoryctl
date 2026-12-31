//! The fingerprint of a build's configuration: the whole template every session's home is filled
//! from, and what git reads in the checkout, its worktrees and every git repository of the
//! persistent folders, hashed so that the session service's root step can refuse a session whose
//! configuration changed since the owner accepted it (docs/06-safety.md, layer 6). The build
//! user's real home is never read.
//!
//! It runs as root on files the build user, and so any session, controls. So it never follows a
//! link (a link must point, by its text alone, within its item, and is recorded by its target
//! text; a link where git reads a config is refused), never opens anything but a regular file or a
//! folder (a fifo, socket or device is an error, never a read that can hang), reads within bounds,
//! and reports every problem rather than passing what it could not read.

#![deny(clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use crate::service::root_step::{
    check_template_claude_file, check_template_gitconfig, template_entry_refused,
};
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, open, openat, readlinkat};
use nix::sys::stat::{FileStat, Mode, SFlag, fstat, fstatat};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The most entries one fingerprint holds.
pub const MAX_ENTRIES: usize = 100_000;
/// The deepest a folder is walked, counted from the item's folder.
pub const MAX_DEPTH: usize = 64;
/// The largest file hashed. A larger one is an error, never hashed in part.
pub const MAX_FILE: u64 = 64 * 1024 * 1024;
/// The largest `.git` file (a worktree's `gitdir:` line) read.
pub const MAX_GITDIR_FILE: u64 = 4096;

/// Where the configuration is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    /// The build's template (`/etc/factoryctl/templates/<build>`), walked whole: the session's
    /// home is filled from it.
    pub template: PathBuf,
    /// Who must own every entry of the template, its folder included: root (0), or the test's
    /// user in tests. No entry of it may be writable by group or others.
    pub template_owner: u32,
    /// The checkout first, then every worktree folder found under the worktrees folder (each
    /// holding a `.git`).
    pub checkouts: Vec<PathBuf>,
    /// The build user's home. Never read: a repository's key is its path below it
    /// (`repo:Projects/x/.git/…`).
    pub home: PathBuf,
    /// The git repositories found in the persistent folders (`binds`,
    /// [`crate::service::repos::find_repositories`]): each repository's `.git` is read as the
    /// main checkout's is, as its own item.
    pub repositories: Vec<PathBuf>,
}

/// Every entry fingerprinted, by key: a path relative to its source, prefixed by where it came
/// from (`template` itself and `template/<path>`, `checkout/`, `worktree:<name>/`,
/// `repo:<path below the home>/`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint(pub BTreeMap<String, Entry>);

/// One entry, as read without following it.
///
/// Written as JSON tagged by `kind` (`{"kind":"file","mode":420,"uid":0,"gid":0,"sha256":"…"}`); read back
/// strictly: an unknown kind, a missing field or a field the kind does not have is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", try_from = "RawEntry")]
pub enum Entry {
    /// A regular file: its permission bits (`mode & 0o7777`), its owner and group, and the hex
    /// SHA-256 of its contents.
    File {
        mode: u32,
        uid: u32,
        gid: u32,
        sha256: String,
    },
    /// A symbolic link whose relative target stays, by its text alone, inside its item: the text
    /// of its target. The target is never resolved; it is fingerprinted where it lies.
    Link { target: String },
    /// A folder: its permission bits, its owner and group.
    Dir { mode: u32, uid: u32, gid: u32 },
    /// An item that does not exist, so that adding it later is a change.
    Absent,
}

/// An [`Entry`] as written, before its fields are checked against its kind. (A unit variant of an
/// internally tagged enum would accept any extra field: this refuses them.)
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    kind: RawKind,
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
    sha256: Option<String>,
    target: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawKind {
    File,
    Link,
    Dir,
    Absent,
}

impl TryFrom<RawEntry> for Entry {
    type Error = String;

    fn try_from(raw: RawEntry) -> Result<Self, String> {
        let wrong = || "an entry's fields do not match its kind".to_string();
        let owner = raw.uid.zip(raw.gid);
        match (raw.kind, raw.mode, owner, raw.sha256, raw.target) {
            (RawKind::File, Some(mode), Some((uid, gid)), Some(sha256), None) => Ok(Entry::File {
                mode,
                uid,
                gid,
                sha256,
            }),
            (RawKind::Link, None, None, None, Some(target))
                if raw.uid.is_none() && raw.gid.is_none() =>
            {
                Ok(Entry::Link { target })
            }
            (RawKind::Dir, Some(mode), Some((uid, gid)), None, None) => {
                Ok(Entry::Dir { mode, uid, gid })
            }
            (RawKind::Absent, None, None, None, None) if raw.uid.is_none() && raw.gid.is_none() => {
                Ok(Entry::Absent)
            }
            _ => Err(wrong()),
        }
    }
}

/// The SHA-256 (lower-case hex) of each git dir's config's bytes ([`hashed_as_keys`]), by key, as
/// read in the walk that hashed it as its keys: what a format-2 baseline recorded for it, so the
/// root step can tell an unchanged file from a changed one when it moves a format-2 baseline to
/// format 3. Never stored in a baseline.
pub type RawHashes = BTreeMap<String, String>;

/// The fingerprint of everything in `s`, or every problem met, each naming the key and why.
pub fn collect(s: &Sources) -> Result<Fingerprint, Vec<String>> {
    collect_with_raw(s).map(|(fp, _)| fp)
}

/// [`collect`], with the bytes' hash of each git dir's config ([`RawHashes`]).
pub fn collect_with_raw(s: &Sources) -> Result<(Fingerprint, RawHashes), Vec<String>> {
    let mut w = Walker {
        template_owner: Some(s.template_owner),
        ..Walker::default()
    };
    w.tree(&s.template);
    w.checkouts(&s.checkouts);
    w.repositories(&s.home, &s.repositories);
    w.finish_with_raw()
}

/// The fingerprint of everything in `s` but the template, which does not exist yet: recorded
/// as absent (`template`), for the root step installing the first template.
pub fn collect_template_absent(s: &Sources) -> Result<Fingerprint, Vec<String>> {
    collect_template_absent_with_raw(s).map(|(fp, _)| fp)
}

/// [`collect_template_absent`], with the bytes' hash of each git dir's config ([`RawHashes`]).
pub fn collect_template_absent_with_raw(
    s: &Sources,
) -> Result<(Fingerprint, RawHashes), Vec<String>> {
    let mut w = Walker::default();
    w.record(TEMPLATE.to_string(), Entry::Absent);
    w.checkouts(&s.checkouts);
    w.repositories(&s.home, &s.repositories);
    w.finish_with_raw()
}

/// The fingerprint of the folder `root` walked as the template is (same keys, `template/…`, and
/// same checks): for a staged copy of the template.
pub fn collect_tree(root: &Path) -> Result<Fingerprint, Vec<String>> {
    let mut w = Walker::default();
    w.tree(root);
    w.finish()
}

/// [`collect_tree`] of the folder already open as `dir` (shown as `path`): walked from that
/// descriptor, so that what its path leads to now does not matter.
pub(crate) fn collect_tree_in(dir: &OwnedFd, path: &Path) -> Result<Fingerprint, Vec<String>> {
    let mut w = Walker::default();
    match dir
        .try_clone()
        .map_err(|e| e.to_string())
        .and_then(|fd| fstat(&fd).map(|st| (fd, st)).map_err(|e| e.to_string()))
    {
        Ok((fd, st)) => w.tree_in(
            Folder {
                fd,
                path: path.to_path_buf(),
            },
            &st,
        ),
        Err(e) => w.fail(format!("the template: cannot open {}: {e}", path.display())),
    }
    w.finish()
}

/// The key of the template's own folder; its entries are `template/<path>`.
const TEMPLATE: &str = "template";

/// A key as shown to people: the template is the session's home, so `template/<path>` is
/// `~/<path>` and `template` is `~`; any other key as it is. Every error that names a key names
/// it this way, as the root step's change list does.
pub fn shown(key: &str) -> String {
    if key == TEMPLATE {
        return "~".to_string();
    }
    match key.strip_prefix("template/") {
        Some(rest) => format!("~/{rest}"),
        None => key.to_string(),
    }
}

/// The hex SHA-256 of `fp`'s canonical form (keys sorted, no spacing) with every owner and group
/// left out: what a staged copy holds, whoever owns it, so it can be compared with the template
/// it is installed as. Modes, contents, link targets and the keys themselves all count.
pub fn content_hash(fp: &Fingerprint) -> String {
    use serde_json::{Map, Value, json};
    let mut map = Map::new();
    for (key, entry) in &fp.0 {
        let value = match entry {
            Entry::File { mode, sha256, .. } => {
                json!({"kind": "file", "mode": mode, "sha256": sha256})
            }
            Entry::Link { target } => json!({"kind": "link", "target": target}),
            Entry::Dir { mode, .. } => json!({"kind": "dir", "mode": mode}),
            Entry::Absent => json!({"kind": "absent"}),
        };
        map.insert(key.clone(), value);
    }
    let mut out = Vec::new();
    write_canonical(&Value::Object(map), &mut out);
    sha256_hex(&out)
}

/// The mode a folder is installed with in the template.
pub const TEMPLATE_DIR_MODE: u32 = 0o755;

/// The mode a file of mode `mode` is installed with in the template: `0755` with any execute
/// bit, else `0644`.
pub fn template_file_mode(mode: u32) -> u32 {
    if mode & 0o111 != 0 { 0o755 } else { 0o644 }
}

/// `fp` with every mode as the install makes it (folders, the top one included,
/// [`TEMPLATE_DIR_MODE`]; files [`template_file_mode`]): what a staged copy is hashed as, by
/// `accept config` and the root step alike, so that the modes the driver user's umask left in it
/// do not count, and the template it is installed as hashes the same.
pub fn normalised(fp: &Fingerprint) -> Fingerprint {
    let entries = fp.0.iter().map(|(key, entry)| {
        let entry = match entry {
            Entry::File {
                mode,
                uid,
                gid,
                sha256,
            } => Entry::File {
                mode: template_file_mode(*mode),
                uid: *uid,
                gid: *gid,
                sha256: sha256.clone(),
            },
            Entry::Dir { uid, gid, .. } => Entry::Dir {
                mode: TEMPLATE_DIR_MODE,
                uid: *uid,
                gid: *gid,
            },
            other => other.clone(),
        };
        (key.clone(), entry)
    });
    Fingerprint(entries.collect())
}

/// What makes a file look like a secret, so that the template, readable by all and copied into
/// every session, is refused while it holds one. Kept narrow, and listed in the docs: a match
/// is a refusal naming the file, never showing it.
const SECRET_PATTERNS: &[SecretPattern] = &[
    // A PEM private key of any kind: RSA, EC, OpenSSH, PKCS#8, encrypted.
    SecretPattern::OnOneLine("-----BEGIN", "PRIVATE KEY-----"),
    // An armoured gpg secret key.
    SecretPattern::Contains("-----BEGIN PGP PRIVATE KEY BLOCK-----"),
    // gh's hosts file holding a token.
    SecretPattern::NamedContaining("hosts.yml", "oauth_token:"),
    // Claude Code's stored login.
    SecretPattern::Named(".credentials.json"),
    // git's credential store, in its two places (`~/.git-credentials`, `~/.config/git/credentials`).
    SecretPattern::Named(".git-credentials"),
    SecretPattern::At(".config/git/credentials"),
    // The tokens the build itself hands out (its credentials): a Claude Code or Anthropic API
    // token, and GitHub's personal, OAuth, app server, app user and fine-grained tokens.
    SecretPattern::Token("sk-ant-"),
    SecretPattern::Token("ghp_"),
    SecretPattern::Token("gho_"),
    SecretPattern::Token("ghs_"),
    SecretPattern::Token("ghu_"),
    SecretPattern::Token("github_pat_"),
];

/// The fewest token characters ([`token_byte`]) after a [`SecretPattern::Token`] prefix for the
/// text to count as a token: every real one has many more (GitHub's 36 or more, Anthropic's
/// over 90), so that prose naming a prefix is left alone.
const MIN_TOKEN_BODY: usize = 20;

/// A byte a token is made of: `[A-Za-z0-9_-]`.
fn token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

/// Whether `bytes` holds `prefix` at the start of a word (the file's start, or after a byte
/// that is not a [`token_byte`]), followed by at least [`MIN_TOKEN_BODY`] token bytes.
fn holds_token(bytes: &[u8], prefix: &[u8]) -> bool {
    let mut from = 0;
    loop {
        // A range that does not exist counts as a token found: a secret is never passed over.
        let Some(tail) = bytes.get(from..) else {
            return true;
        };
        let Some(at) = find(tail, prefix).map(|a| a + from) else {
            return false;
        };
        let starts_word = match at.checked_sub(1).and_then(|i| bytes.get(i)) {
            None => true,
            Some(before) => !token_byte(*before),
        };
        let Some(after) = bytes.get(at + prefix.len()..) else {
            return true;
        };
        let body = after.iter().take_while(|b| token_byte(**b)).count();
        if starts_word && body >= MIN_TOKEN_BODY {
            return true;
        }
        from = at + 1;
    }
}

/// One of [`SECRET_PATTERNS`].
enum SecretPattern {
    /// A line holding the first text, then (later on the same line) the second.
    OnOneLine(&'static str, &'static str),
    /// The text anywhere in the file.
    Contains(&'static str),
    /// A file of this name holding the text.
    NamedContaining(&'static str, &'static str),
    /// A file of this name, whatever it holds.
    Named(&'static str),
    /// The file at this path below the template, whatever it holds.
    At(&'static str),
    /// A token: this prefix, at a word's start, then a token's characters ([`holds_token`]).
    Token(&'static str),
}

/// Whether the file at `path` (below the template, as `.config/gh/hosts.yml`; a bare file name
/// serves the patterns by name) holding `bytes` looks like a secret, by [`SECRET_PATTERNS`].
pub fn secret_looking(path: &str, bytes: &[u8]) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    SECRET_PATTERNS.iter().any(|p| match p {
        SecretPattern::OnOneLine(first, then) => bytes.split(|b| *b == b'\n').any(|line| {
            find(line, first.as_bytes()).is_some_and(|at| {
                line.get(at + first.len()..)
                    .is_none_or(|after| find(after, then.as_bytes()).is_some())
            })
        }),
        SecretPattern::Contains(text) => find(bytes, text.as_bytes()).is_some(),
        SecretPattern::NamedContaining(file, text) => {
            name == *file && find(bytes, text.as_bytes()).is_some()
        }
        SecretPattern::Named(file) => name == *file,
        SecretPattern::At(at) => path == *at,
        SecretPattern::Token(prefix) => holds_token(bytes, prefix.as_bytes()),
    })
}

/// Whether the entry at `path` (below the template) is named as a secret by
/// [`SECRET_PATTERNS`], whatever it holds: a link of that name is refused, since a tool reads it
/// by its name.
fn secret_named(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    SECRET_PATTERNS.iter().any(|p| match p {
        SecretPattern::NamedContaining(file, _) | SecretPattern::Named(file) => name == *file,
        SecretPattern::At(at) => path == *at,
        SecretPattern::OnOneLine(..) | SecretPattern::Contains(_) | SecretPattern::Token(_) => {
            false
        }
    })
}

/// The path of a key below the template (`template/a/b` is `a/b`), or `None` for any other key.
fn below_template(key: &str) -> Option<&str> {
    key.strip_prefix("template/")
}

/// Where `needle` first starts in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The keys that differ from `baseline` in `now`, sorted: `"<key> (added)"`, `"(removed)"` or
/// `"(changed)"`. An absent item that appears is added; one that disappears is removed.
pub fn compare(baseline: &Fingerprint, now: &Fingerprint) -> Vec<String> {
    let keys: BTreeSet<&String> = baseline.0.keys().chain(now.0.keys()).collect();
    let absent = |e: Option<&Entry>| matches!(e, None | Some(Entry::Absent));
    let mut changes = Vec::new();
    for key in keys {
        let (before, after) = (baseline.0.get(key), now.0.get(key));
        let what = match (absent(before), absent(after)) {
            (true, true) => continue,
            (true, false) => "added",
            (false, true) => "removed",
            (false, false) if before == after => continue,
            (false, false) => "changed",
        };
        changes.push(format!("{key} ({what})"));
    }
    changes
}

/// An entry's permission bits, owner and group.
#[derive(Clone, Copy)]
pub(crate) struct Meta {
    mode: u32,
    uid: u32,
    gid: u32,
}

impl Meta {
    fn of(st: &FileStat) -> Meta {
        Meta {
            mode: st.st_mode & 0o7777,
            uid: st.st_uid,
            gid: st.st_gid,
        }
    }
}

/// What a file system entry is, read with `lstat`.
pub(crate) enum Kind {
    Missing,
    Link,
    File,
    Dir(Meta),
    Other(&'static str),
}

/// An open folder and the path it was opened at (where a link in it is resolved from).
struct Folder {
    fd: OwnedFd,
    path: PathBuf,
}

impl Folder {
    /// The folder `name` in this one, opened without following a link.
    fn open(&self, name: &OsStr) -> Result<Folder, Errno> {
        Ok(Folder {
            fd: open_dir(&self.fd, name)?,
            path: self.path.join(name),
        })
    }
}

#[derive(Default)]
struct Walker {
    entries: BTreeMap<String, Entry>,
    /// The bytes' hash of each git dir's config recorded in `entries` ([`RawHashes`]).
    raw: RawHashes,
    errors: Vec<String>,
    /// Set once the entry limit is passed: nothing more is recorded.
    full: bool,
    /// The main checkout's `.git` as configured (the checkout's path, clean and absolute,
    /// joined with `.git`): the only common dir a worktree may name, and the start of the only
    /// `gitdir:` line a worktree's `.git` file may hold.
    main_git: Option<PathBuf>,
    /// Who must own every entry of the template, none writable by group or others; `None` for a
    /// staged copy, which is the driver user's.
    template_owner: Option<u32>,
}

impl Walker {
    fn fail(&mut self, error: String) {
        self.errors.push(error);
    }

    fn record(&mut self, key: String, entry: Entry) {
        if self.full {
            return;
        }
        if self.entries.len() >= MAX_ENTRIES && !self.entries.contains_key(&key) {
            self.full = true;
            self.fail(format!(
                "more than {MAX_ENTRIES} entries to fingerprint (at {})",
                shown(&key)
            ));
            return;
        }
        self.entries.insert(key, entry);
    }

    /// An entry of the template, when the template's owner is checked: owned by that owner, and
    /// not writable by group or others. Anything outside the template is left alone.
    fn check_owned(&mut self, key: &str, uid: u32, mode: u32) {
        let Some(owner) = self.template_owner else {
            return;
        };
        if key != TEMPLATE && below_template(key).is_none() {
            return;
        }
        if uid != owner {
            self.fail(format!("{}: owned by user id {uid}, not root", shown(key)));
        }
        if mode & 0o022 != 0 {
            self.fail(format!("{}: writable by group or others", shown(key)));
        }
    }

    fn finish(self) -> Result<Fingerprint, Vec<String>> {
        self.finish_with_raw().map(|(fp, _)| fp)
    }

    fn finish_with_raw(self) -> Result<(Fingerprint, RawHashes), Vec<String>> {
        if self.errors.is_empty() {
            Ok((Fingerprint(self.entries), self.raw))
        } else {
            Err(self.errors)
        }
    }

    /// The whole folder `path` as the template: the folder itself as `template`, everything in
    /// it as `template/<path>`, one item for the link rule.
    fn tree(&mut self, path: &Path) {
        let (root, st) = match open_source(path).and_then(|fd| fstat(&fd).map(|st| (fd, st))) {
            Ok((fd, st)) => (
                Folder {
                    fd,
                    path: path.to_path_buf(),
                },
                st,
            ),
            Err(e) => {
                return self.fail(format!("the template: cannot open {}: {e}", path.display()));
            }
        };
        self.tree_in(root, &st);
    }

    /// [`Walker::tree`] of the folder `root`, already open, its `lstat` being `st`.
    fn tree_in(&mut self, root: Folder, st: &FileStat) {
        let meta = Meta::of(st);
        self.check_owned(TEMPLATE, meta.uid, meta.mode);
        self.record(
            TEMPLATE.to_string(),
            Entry::Dir {
                mode: meta.mode,
                uid: meta.uid,
                gid: meta.gid,
            },
        );
        let names = match list(&root.fd) {
            Ok(names) => names,
            Err(e) => return self.fail(format!("{}: {e}", shown(TEMPLATE))),
        };
        for child in names {
            let Some(text) = child.to_str() else {
                self.fail(format!(
                    "{}/{}: a name that is not UTF-8",
                    shown(TEMPLATE),
                    child.to_string_lossy()
                ));
                continue;
            };
            let key = format!("{TEMPLATE}/{text}");
            self.node(&root, &child, key, TEMPLATE, 1);
        }
    }

    fn checkouts(&mut self, checkouts: &[PathBuf]) {
        let Some((main, worktrees)) = checkouts.split_first() else {
            return self.fail("no checkout to fingerprint".to_string());
        };
        if is_clean_absolute(main) {
            self.main_git = Some(main.join(".git"));
        } else {
            self.fail(format!(
                "checkout {}: not a clean absolute path (no `.`, `..`, `//` or trailing `/`)",
                main.display()
            ));
        }
        self.checkout(main, "checkout", None);
        let mut seen = BTreeSet::new();
        for folder in worktrees {
            let Some(name) = folder.file_name().and_then(OsStr::to_str) else {
                self.fail(format!(
                    "worktree {}: its name is missing or not UTF-8",
                    folder.display()
                ));
                continue;
            };
            let prefix = format!("worktree:{name}");
            if !seen.insert(name.to_string()) {
                self.fail(format!("{}: named twice", shown(&prefix)));
                continue;
            }
            self.checkout(folder, &prefix, Some(name));
        }
    }

    /// Each repository's `.git`, as the main checkout's is (config, hooks, `config.worktree`, no
    /// `commondir`, its own `.git/worktrees/<n>/` naming it as their common dir), keyed
    /// `repo:<path below home>`.
    fn repositories(&mut self, home: &Path, repos: &[PathBuf]) {
        let mut seen = BTreeSet::new();
        for repo in repos {
            let below = match repo.strip_prefix(home) {
                Ok(below) if is_clean_absolute(repo) && below.as_os_str() != "" => below,
                _ => {
                    self.fail(format!(
                        "repository {}: not inside the build user's home {} as a clean absolute \
                         path",
                        repo.display(),
                        home.display()
                    ));
                    continue;
                }
            };
            let Some(below) = below.to_str() else {
                self.fail(format!("repository {}: not UTF-8", repo.display()));
                continue;
            };
            let prefix = format!("repo:{below}");
            if !seen.insert(prefix.clone()) {
                self.fail(format!("{prefix}: named twice"));
                continue;
            }
            // Opened from `/` one component at a time: a folder on the way swapped for a link is
            // refused, not followed.
            let root = match open_canonical_dir(repo) {
                Ok(fd) => Folder {
                    fd,
                    path: repo.clone(),
                },
                Err(e) => {
                    self.fail(format!(
                        "{prefix}: cannot open {} without following a link: {e}",
                        repo.display()
                    ));
                    continue;
                }
            };
            // Its own worktrees' `commondir` must name this repository's `.git`: the main
            // `.git` for the time of this repository, then the checkout's again.
            let checkout_git = self.main_git.replace(repo.join(".git"));
            self.checkout_in(&root, &prefix, None);
            self.main_git = checkout_git;
        }
    }

    /// A checkout's `.git/config` and `.git/hooks/` (through a `.git` file's `gitdir:` line when
    /// it is one), and for a `.git` folder (the main checkout's, `worktree` `None`; or a worktree
    /// folder's, named `worktree`, which is then a full repository) every
    /// `.git/worktrees/<n>/config`.
    fn checkout(&mut self, folder: &Path, prefix: &str, worktree: Option<&str>) {
        let root = match open_source(folder) {
            Ok(fd) => Folder {
                fd,
                path: folder.to_path_buf(),
            },
            Err(e) => {
                return self.fail(format!(
                    "{}: cannot open {}: {e}",
                    shown(prefix),
                    folder.display()
                ));
            }
        };
        self.checkout_in(&root, prefix, worktree);
    }

    /// [`Walker::checkout`] in the folder `root`, already open.
    fn checkout_in(&mut self, root: &Folder, prefix: &str, worktree: Option<&str>) {
        let main = worktree.is_none();
        let git_key = format!("{prefix}/.git");
        match kind(&root.fd, ".git") {
            Err(e) => self.fail(format!("{}: cannot read: {e}", shown(&git_key))),
            Ok(Kind::Missing) => {
                self.fail(format!("{}: missing, so not a checkout", shown(&git_key)))
            }
            Ok(Kind::Link) => self.fail(format!(
                "{}: a symbolic link, which git would follow",
                shown(&git_key)
            )),
            Ok(Kind::Other(what)) => self.fail(format!("{}: {what}", shown(&git_key))),
            Ok(Kind::Dir(_)) => {
                let git = match root.open(OsStr::new(".git")) {
                    Ok(fd) => fd,
                    Err(e) => return self.fail(format!("{}: cannot open: {e}", shown(&git_key))),
                };
                // A worktree folder holding a `.git` folder is a full repository, not a worktree:
                // read with the main checkout's rules, its own `worktrees/<n>` naming it as their
                // common dir for the time of it.
                let own = if main {
                    None
                } else if is_clean_absolute(&root.path) {
                    Some(self.main_git.replace(root.path.join(".git")))
                } else {
                    return self.fail(format!(
                        "{}: not a clean absolute path (no `.`, `..`, `//` or trailing `/`)",
                        shown(prefix)
                    ));
                };
                self.git_dir(&git, &git_key, true);
                self.main_worktrees(&git, &git_key);
                if let Some(checkout_git) = own {
                    self.main_git = checkout_git;
                }
            }
            Ok(Kind::File) => {
                let Some(name) = worktree else {
                    return self.fail(format!(
                        "{}: a file, but the main checkout's .git must be a folder",
                        shown(&git_key)
                    ));
                };
                let git = match self.gitdir(root, &git_key, name) {
                    Ok(fd) => fd,
                    Err(e) => return self.fail(format!("{}: {e}", shown(&git_key))),
                };
                self.git_dir(&git, &git_key, false);
            }
        }
    }

    /// The `config` of every folder in the main checkout's `.git/worktrees/`, if there is one.
    fn main_worktrees(&mut self, git: &Folder, git_key: &str) {
        let key = format!("{git_key}/worktrees");
        match kind(&git.fd, "worktrees") {
            Err(e) => self.fail(format!("{}: cannot read: {e}", shown(&key))),
            Ok(Kind::Missing) => {}
            Ok(Kind::Dir(_)) => {
                let dir = match git.open(OsStr::new("worktrees")) {
                    Ok(fd) => fd,
                    Err(e) => return self.fail(format!("{}: cannot open: {e}", shown(&key))),
                };
                let names = match list(&dir.fd) {
                    Ok(names) => names,
                    Err(e) => return self.fail(format!("{}: {e}", shown(&key))),
                };
                for name in names {
                    match name.to_str() {
                        Some(n) => self.worktree_git_dir(&dir, &key, n),
                        None => self.fail(format!(
                            "{}/{}: a name that is not UTF-8",
                            shown(&key),
                            name.to_string_lossy()
                        )),
                    }
                }
            }
            // A file is recorded as what it is; a link (it is the item itself) and anything else
            // are refused.
            Ok(_) => self.item(git, git_key, &["worktrees"]),
        }
    }

    /// What git reads from a git dir: `config`, `hooks/`, `config.worktree`, `commondir` and
    /// `gitdir`. A `commondir` is refused in the main `.git`, and elsewhere must name the main
    /// checkout's `.git` (whose `config` and `hooks/` git then uses, fingerprinted already).
    fn git_dir(&mut self, git: &Folder, git_key: &str, main: bool) {
        for name in GIT_DIR_ITEMS {
            self.item(git, git_key, &[name]);
        }
        self.check_commondir(git, git_key, main, false);
    }

    /// A folder of the main checkout's `.git/worktrees/`: what git reads from it, but its `hooks/`
    /// (git uses the common dir's).
    fn worktree_git_dir(&mut self, worktrees: &Folder, key: &str, name: &str) {
        for item in GIT_DIR_ITEMS.iter().filter(|i| **i != "hooks") {
            self.item(worktrees, key, &[name, item]);
        }
        let dir_key = format!("{key}/{name}");
        // Anything but a folder was recorded, or refused, by `item`.
        if let Ok(Kind::Dir(_)) = kind(&worktrees.fd, name) {
            match worktrees.open(OsStr::new(name)) {
                Ok(dir) => self.check_commondir(&dir, &dir_key, false, true),
                Err(e) => self.fail(format!("{}: cannot open: {e}", shown(&dir_key))),
            }
        }
    }

    /// A git dir's `commondir`, if there is one (`required` for a `.git/worktrees/<n>` admin
    /// folder: without one git uses it as a git dir of its own, hooks included): one line,
    /// naming (relative to the git dir, with no link on the way) the main checkout's `.git`, and
    /// never in the main `.git` itself.
    fn check_commondir(&mut self, git: &Folder, git_key: &str, main: bool, required: bool) {
        let key = format!("{git_key}/commondir");
        match kind(&git.fd, "commondir") {
            Err(e) => return self.fail(format!("{}: cannot read: {e}", shown(&key))),
            Ok(Kind::Missing) if required => {
                return self.fail(format!(
                    "{}: missing, so git would use the worktree admin folder as a git dir of \
                     its own, hooks included",
                    shown(&key)
                ));
            }
            Ok(Kind::Missing) => return,
            Ok(Kind::File) => {}
            Ok(_) => return self.fail(format!("{}: not a regular file", shown(&key))),
        }
        if main {
            return self.fail(format!(
                "{}: the main .git names another common dir",
                shown(&key)
            ));
        }
        if let Err(e) = self.commondir_target(git) {
            self.fail(format!("{}: {e}", shown(&key)));
        }
    }

    /// Walks the `commondir` line from the git dir (or `/`) one component at a time, never
    /// following a link (`..` is the physical parent, as the kernel takes it), and checks that it
    /// ends at the main checkout's `.git` itself (same device and inode).
    fn commondir_target(&self, git: &Folder) -> Result<(), String> {
        let content = read_small(&git.fd, "commondir")?;
        let line = content.strip_suffix(b"\n").unwrap_or(&content);
        if line.is_empty() || line.contains(&b'\n') || line.contains(&0) {
            return Err("not one path".to_string());
        }
        let line = Path::new(OsStr::from_bytes(line));
        let shown = line.display();
        let Some(main_git) = &self.main_git else {
            return Err("the main checkout's .git is not known".to_string());
        };
        let main = open_canonical_dir(main_git)
            .and_then(fstat)
            .map_err(|e| format!("cannot open the main checkout's .git: {e}"))?;
        let start = if line.is_absolute() {
            open_source(Path::new("/")).map_err(|e| e.to_string())
        } else {
            git.fd.try_clone().map_err(|e| e.to_string())
        };
        let mut fd = start.map_err(|e| format!("cannot walk {shown}: {e}"))?;
        for part in line.components() {
            let name = match part {
                Component::RootDir | Component::CurDir => continue,
                Component::ParentDir => OsStr::new(".."),
                Component::Normal(n) => n,
                Component::Prefix(_) => return Err(format!("cannot walk {shown}")),
            };
            fd = open_dir(&fd, name).map_err(|e| {
                format!(
                    "cannot walk {shown} without following a link, at {}: {e}",
                    name.display()
                )
            })?;
        }
        let end = fstat(&fd).map_err(|e| format!("cannot walk {shown}: {e}"))?;
        if (end.st_dev, end.st_ino) != (main.st_dev, main.st_ino) {
            return Err(format!("names {shown}, not the main checkout's .git"));
        }
        Ok(())
    }

    /// Reads a worktree's `.git` file (recording the file itself) and opens the git dir it names.
    /// The file must hold exactly `gitdir: <main .git>/worktrees/<name>\n`, `<name>` being the
    /// worktree folder's name, as `git worktree add` writes it: compared as text and never
    /// resolved (root resolves `/proc/self/cwd`, `/proc/self/root` or `/dev/fd` differently from
    /// git in the worktree), then opened from `/` one component at a time, never following a link.
    fn gitdir(&mut self, root: &Folder, git_key: &str, name: &str) -> Result<Folder, String> {
        let (content, st) = read_small_stat(&root.fd, ".git")?;
        self.record(
            git_key.to_string(),
            Entry::File {
                mode: st.st_mode & 0o7777,
                uid: st.st_uid,
                gid: st.st_gid,
                sha256: hex(&Sha256::digest(&content)),
            },
        );
        let Some(main_git) = &self.main_git else {
            return Err("the main checkout's .git is not known".to_string());
        };
        let admin = main_git.join("worktrees").join(name);
        if content != worktree_git_file(main_git, name) {
            return Err(format!(
                "it must hold exactly the line `gitdir: {}`, as git worktree add writes it",
                admin.display()
            ));
        }
        match open_canonical_dir(&admin) {
            Ok(fd) => Ok(Folder { fd, path: admin }),
            // A worktree left from a checkout that was moved or cloned again (#153).
            Err(Errno::ENOENT) => Err(format!(
                "cannot open {} without following a link: ENOENT: No such file or directory \
                 (a worktree left from a checkout that was moved or cloned again? `factoryctl \
                 doctor` names it, and how to move it away)",
                admin.display()
            )),
            Err(e) => Err(format!(
                "cannot open {} without following a link: {e}",
                admin.display()
            )),
        }
    }

    /// One item of a source: `rel` is its path below `root`. Folders on the way that are missing
    /// make the item absent; a link on the way is recorded as a link and not entered.
    fn item(&mut self, root: &Folder, prefix: &str, rel: &[&str]) {
        let Some((last, parents)) = rel.split_last() else {
            return;
        };
        let mut key = prefix.to_string();
        let mut owned: Option<Folder> = None;
        for part in parents {
            key = format!("{key}/{part}");
            let dir = owned.as_ref().unwrap_or(root);
            match kind(&dir.fd, part) {
                Err(e) => return self.fail(format!("{}: cannot read: {e}", shown(&key))),
                Ok(Kind::Missing) => {
                    return self.record(format!("{prefix}/{}", rel.join("/")), Entry::Absent);
                }
                Ok(Kind::Link) => {
                    let item = format!("{prefix}/{}", rel.join("/"));
                    return self.link(dir, part, key, &item);
                }
                Ok(Kind::Dir(_)) => match dir.open(OsStr::new(part)) {
                    Ok(fd) => owned = Some(fd),
                    Err(e) => return self.fail(format!("{}: cannot open: {e}", shown(&key))),
                },
                Ok(Kind::File) => {
                    return self.fail(format!("{}: a file, not a folder", shown(&key)));
                }
                Ok(Kind::Other(what)) => return self.fail(format!("{}: {what}", shown(&key))),
            }
        }
        let dir = owned.as_ref().unwrap_or(root);
        let item = format!("{key}/{last}");
        self.node(dir, OsStr::new(last), item.clone(), &item, 0);
    }

    /// The entry `name` in `dir`, and everything below it if it is a folder.
    fn node(&mut self, dir: &Folder, name: &OsStr, key: String, item: &str, depth: usize) {
        let top = depth == 0;
        if self.full {
            return;
        }
        let found = kind(&dir.fd, name);
        // A folder in the template where none may be (a login's folder; a folder at a name
        // Claude Code reads), refused before it is entered. A file there: after its secret
        // check, below; a link: in `link`, after the link rules.
        if let (Some(path), Ok(k)) = (below_template(&key), &found)
            && matches!(k, Kind::Dir(_))
            && let Some(why) = template_entry_refused(path, false, false)
        {
            return self.fail(why);
        }
        match found {
            Err(e) => self.fail(format!("{}: cannot read: {e}", shown(&key))),
            Ok(Kind::Missing) if top => self.record(key, Entry::Absent),
            Ok(Kind::Missing) => self.fail(format!("{}: vanished while it was read", shown(&key))),
            Ok(Kind::Link) => self.link(dir, name, key, item),
            Ok(Kind::Other(what)) => self.fail(format!("{}: {what}, never read", shown(&key))),
            Ok(Kind::File) => match hash_regular(&dir.fd, name, Treat::of(&key)) {
                Ok((entry, bytes, raw)) => {
                    // Kept only with the entry: `record` may refuse it (past the limit), and an
                    // error ends the walk with no fingerprint at all.
                    if let Some(raw) = raw
                        && !self.full
                    {
                        self.raw.insert(key.clone(), raw);
                    }
                    if let Entry::File { mode, uid, .. } = &entry {
                        self.check_owned(&key, *uid, *mode);
                    }
                    match below_template(&key) {
                        Some(path) if secret_looking(path, &bytes) => self.fail(format!(
                            "{}: looks like a secret (a private key, a Claude or GitHub token, \
                             a stored git, gh or Claude Code login), which the template must \
                             never hold",
                            shown(&key)
                        )),
                        // A file where none may be (after the secret check, whose message
                        // wins); Claude Code's settings in the template: only reviewed keys.
                        Some(path) => match template_entry_refused(path, true, false).map_or_else(
                            || {
                                check_template_claude_file(path, &bytes)
                                    .and_then(|()| check_template_gitconfig(path, &bytes))
                            },
                            Err,
                        ) {
                            Ok(()) => self.record(key, entry),
                            Err(why) => self.fail(why),
                        },
                        None => self.record(key, entry),
                    }
                }
                Err(e) => self.fail(format!("{}: {e}", shown(&key))),
            },
            Ok(Kind::Dir(meta)) => {
                if depth >= MAX_DEPTH {
                    return self.fail(format!("{}: deeper than {MAX_DEPTH} levels", shown(&key)));
                }
                self.check_owned(&key, meta.uid, meta.mode);
                let sub = match dir.open(name) {
                    Ok(fd) => fd,
                    Err(e) => return self.fail(format!("{}: cannot open: {e}", shown(&key))),
                };
                self.record(
                    key.clone(),
                    Entry::Dir {
                        mode: meta.mode,
                        uid: meta.uid,
                        gid: meta.gid,
                    },
                );
                let names = match list(&sub.fd) {
                    Ok(names) => names,
                    Err(e) => return self.fail(format!("{}: {e}", shown(&key))),
                };
                for child in names {
                    let Some(text) = child.to_str() else {
                        self.fail(format!(
                            "{}/{}: a name that is not UTF-8",
                            shown(&key),
                            child.to_string_lossy()
                        ));
                        continue;
                    };
                    let child_key = format!("{key}/{text}");
                    self.node(&sub, &child, child_key, item, depth + 1);
                }
            }
        }
    }

    /// A link inside the item `item` (a key): accepted only when its target text is relative and
    /// stays strictly inside `item` ([`lexically_within`]). Nothing outside the item is read and
    /// the target is never resolved: a refusal names only the link.
    fn link<P: AsRef<OsStr> + ?Sized>(&mut self, dir: &Folder, name: &P, key: String, item: &str) {
        let below = below_template(&key);
        let place = if below.is_some() {
            "the template"
        } else {
            "a git dir"
        };
        let refused = |key: &str| {
            format!(
                "{}: a link in {place} may point only within {}",
                shown(key),
                shown(item)
            )
        };
        if below.is_some() {
            match fstatat(
                dir.fd.as_fd(),
                Path::new(name.as_ref()),
                AtFlags::AT_SYMLINK_NOFOLLOW,
            ) {
                // A link's own mode means nothing: only its owner is checked.
                Ok(st) => self.check_owned(&key, st.st_uid, 0),
                Err(e) => return self.fail(format!("{}: cannot read: {e}", shown(&key))),
            }
        }
        if below.is_some_and(secret_named) {
            return self.fail(format!(
                "{}: looks like a secret by its name (a stored git, gh or Claude Code login), \
                 which the template must never hold, even as a link",
                shown(&key)
            ));
        }
        let target = match readlinkat(dir.fd.as_fd(), Path::new(name.as_ref())) {
            Ok(target) => target,
            Err(e) => return self.fail(format!("{}: cannot read the link: {e}", shown(&key))),
        };
        let Ok(target) = target.into_string() else {
            return self.fail(refused(&key));
        };
        if is_git_config(&key) {
            return self.fail(format!(
                "{}: a link where git reads a config, which the check would not have parsed",
                shown(&key)
            ));
        }
        if GIT_CONFIG_PARENTS.contains(&key.as_str()) {
            return self.fail(format!(
                "{}: a link on the way to where git reads a config, which the check would not \
                 have parsed",
                shown(&key)
            ));
        }
        if !lexically_within(&dir.fd, &key, &target, item) {
            return self.fail(refused(&key));
        }
        if below.is_some() && !no_link_chain(&dir.fd, &target) {
            return self.fail(format!(
                "{}: a link in the template through another of its links, which the kernel \
                 would follow where no check looked",
                shown(&key)
            ));
        }
        if let Some(why) = below.and_then(|p| template_entry_refused(p, false, true)) {
            return self.fail(why);
        }
        self.record(key, Entry::Link { target });
    }
}

/// The template's link rule, as the fingerprint judges it, for a copy of the template made after
/// it: whether the link at `rel` (its `/`-separated path in the template), in the folder open as
/// `dir`, whose text is `target`, stays strictly inside the template ([`lexically_within`]),
/// through no other link ([`no_link_chain`]).
pub(crate) fn template_link_within(dir: &OwnedFd, rel: &str, target: &str) -> bool {
    lexically_within(dir, &format!("{TEMPLATE}/{rel}"), target, TEMPLATE)
        && no_link_chain(dir, target)
}

/// The persistent folder (one of `points`: the mount points of `home.binds` and
/// `home.read_only_binds`, relative to the home) that the template's link at `rel` (its
/// `/`-separated path in the template, the session's home), whose text is `target`, reaches:
/// one its walk is ever at or below, `.` and `..` taken by the text on a stack of names from the
/// link's folder ([`lexically_within`]'s walk), or one its end is above (the home itself, or a
/// folder holding a mount point, through which a path reaches the bind). A session would read a
/// bind's file through such a link, which no check of the template saw. `None` for a link that
/// reaches none, and for one the link rule refuses anyway (absolute, or out of the home).
pub fn template_link_into<'p>(
    rel: &str,
    target: &str,
    points: &'p [PathBuf],
) -> Option<&'p PathBuf> {
    if target.starts_with('/') {
        return None;
    }
    let mut stack: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    stack.pop(); // the link's own name: the stack is its folder
    let path = |stack: &[&str]| stack.iter().collect::<PathBuf>();
    let into = |stack: &[&str]| {
        let at = path(stack);
        points
            .iter()
            .find(|p| !stack.is_empty() && at.starts_with(p))
    };
    if let Some(p) = into(&stack) {
        return Some(p);
    }
    for part in target.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                stack.pop()?;
            }
            name => stack.push(name),
        }
        if let Some(p) = into(&stack) {
            return Some(p);
        }
    }
    // The end, above a point: the home (an empty stack) holds every one.
    let end = path(&stack);
    points
        .iter()
        .find(|p| stack.is_empty() || (p.starts_with(&end) && **p != end))
}

/// Whether the link's text `target`, from its folder open as `dir` in the template, goes through
/// no other link: every component but the last that names an entry is a real folder, so the
/// kernel walks exactly the path the text names (a chain of links would be resolved where no
/// check looked). A missing entry ends the walk (nothing further exists to be followed). Run
/// after [`lexically_within`], so the walk stays in the template.
fn no_link_chain(dir: &OwnedFd, target: &str) -> bool {
    let parts: Vec<&str> = target.split('/').filter(|p| !p.is_empty()).collect();
    let Some((_, walked)) = parts.split_last() else {
        return true;
    };
    let mut at: Vec<&str> = Vec::new();
    for part in walked {
        at.push(part);
        if matches!(*part, "." | "..") {
            continue;
        }
        match kind(dir, &at.join("/")) {
            Ok(Kind::Dir(_)) => {}
            Ok(Kind::Missing) => return true,
            Ok(_) | Err(_) => return false,
        }
    }
    true
}

/// Whether the link at `key` (in the folder `dir`) whose text is `target` stays strictly inside
/// the item `item`, by its text alone: it must be relative, and its `.` and `..` are taken on a
/// stack of the folders **below the item root** only, starting at the link's own folder; a `..`
/// that would pop from an empty stack refuses the link, whatever follows. A `..` that undoes a
/// name the target itself added is allowed only when every such name so far is a real folder
/// (checked in the item, without following): otherwise the kernel would take the `..` from where
/// a link leads.
fn lexically_within(dir: &OwnedFd, key: &str, target: &str, item: &str) -> bool {
    if target.is_empty() || target.starts_with('/') {
        return false;
    }
    let Some(below) = key.strip_prefix(item).and_then(|r| r.strip_prefix('/')) else {
        return false;
    };
    let mut stack: Vec<&str> = below.split('/').collect();
    stack.pop(); // the link's own name: the stack is its folder
    // The target's path from the link's folder as the kernel walks it: `ups` leading `..`
    // (physical parents of real folders), then the names it added.
    let mut ups = 0;
    let mut own: Vec<&str> = Vec::new();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if own.is_empty() {
                    ups += 1;
                } else {
                    let real = (1..=own.len()).all(|n| {
                        let Some(names) = own.get(..n) else {
                            return false;
                        };
                        let mut path = vec![".."; ups];
                        path.extend_from_slice(names);
                        matches!(kind(dir, &path.join("/")), Ok(Kind::Dir(_)))
                    });
                    if !real {
                        return false;
                    }
                    own.pop();
                }
                if stack.pop().is_none() {
                    return false;
                }
            }
            name => {
                stack.push(name);
                own.push(name);
            }
        }
    }
    !stack.is_empty()
}

/// The files and folders of a git dir that git reads.
const GIT_DIR_ITEMS: &[&str] = &["config", "config.worktree", "hooks", "commondir", "gitdir"];

/// A small file (a `.git` file, a `commondir`) read whole: a regular file of at most
/// [`MAX_GITDIR_FILE`] bytes, opened without following a link.
fn read_small(dir: &OwnedFd, name: &str) -> Result<Vec<u8>, String> {
    read_small_stat(dir, name).map(|(content, _)| content)
}

fn read_small_stat(dir: &OwnedFd, name: &str) -> Result<(Vec<u8>, FileStat), String> {
    let (file, st) = open_regular(dir, name).map_err(|e| format!("cannot open: {e}"))?;
    let too_large = || format!("larger than {MAX_GITDIR_FILE} bytes");
    if st.st_size as u64 > MAX_GITDIR_FILE {
        return Err(too_large());
    }
    let mut content = Vec::new();
    file.take(MAX_GITDIR_FILE + 1)
        .read_to_end(&mut content)
        .map_err(|e| format!("cannot read: {e}"))?;
    if content.len() as u64 > MAX_GITDIR_FILE {
        return Err(too_large());
    }
    Ok((content, st))
}

/// The regular file `name` in `dir`, at most `max` bytes, opened without following a link or
/// blocking on a fifo (what was opened is checked, not what a look found). `Err` says why not.
pub(crate) fn read_regular_in(dir: &OwnedFd, name: &str, max: u64) -> Result<Vec<u8>, String> {
    let (file, st) = open_regular(dir, name)?;
    if st.st_size as u64 > max {
        return Err(format!("larger than {max} bytes"));
    }
    let mut content = Vec::new();
    file.take(max + 1)
        .read_to_end(&mut content)
        .map_err(|e| format!("cannot read: {e}"))?;
    if content.len() as u64 > max {
        return Err(format!("larger than {max} bytes"));
    }
    Ok(content)
}

/// What `name` in `dir` is, without following it.
pub(crate) fn kind<P: AsRef<OsStr> + ?Sized>(dir: &OwnedFd, name: &P) -> Result<Kind, Errno> {
    let st = match fstatat(
        dir.as_fd(),
        Path::new(name.as_ref()),
        AtFlags::AT_SYMLINK_NOFOLLOW,
    ) {
        Ok(st) => st,
        Err(Errno::ENOENT) => return Ok(Kind::Missing),
        Err(e) => return Err(e),
    };
    Ok(kind_of(&st))
}

fn kind_of(st: &FileStat) -> Kind {
    match SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT {
        SFlag::S_IFLNK => Kind::Link,
        SFlag::S_IFREG => Kind::File,
        SFlag::S_IFDIR => Kind::Dir(Meta::of(st)),
        SFlag::S_IFIFO => Kind::Other("a fifo"),
        SFlag::S_IFSOCK => Kind::Other("a socket"),
        SFlag::S_IFCHR | SFlag::S_IFBLK => Kind::Other("a device"),
        _ => Kind::Other("not a file, a link nor a folder"),
    }
}

/// Opens a source folder (the template, a checkout or a worktree folder), refusing a link.
pub(crate) fn open_source(path: &Path) -> Result<OwnedFd, Errno> {
    let fd = open(
        path,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    if !matches!(kind_of(&fstat(&fd)?), Kind::Dir(_)) {
        return Err(Errno::ENOTDIR);
    }
    Ok(fd)
}

/// Opens the folder at a clean absolute path one component at a time from `/`, never following
/// a link: a link anywhere on the path is an error.
pub(crate) fn open_canonical_dir(path: &Path) -> Result<OwnedFd, Errno> {
    let mut fd = open_source(Path::new("/"))?;
    for part in path.components() {
        match part {
            Component::RootDir => {}
            Component::Normal(name) => fd = open_dir(&fd, name)?,
            _ => return Err(Errno::EINVAL),
        }
    }
    Ok(fd)
}

/// Opens the folder `name` in `dir` without following a link.
pub(crate) fn open_dir<P: AsRef<OsStr> + ?Sized>(
    dir: &OwnedFd,
    name: &P,
) -> Result<OwnedFd, Errno> {
    let fd = openat(
        dir.as_fd(),
        Path::new(name.as_ref()),
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    if !matches!(kind_of(&fstat(&fd)?), Kind::Dir(_)) {
        return Err(Errno::ENOTDIR);
    }
    Ok(fd)
}

/// Opens `name` in `dir` without following a link and without blocking on a fifo, and keeps it
/// only if what was opened is a regular file.
fn open_regular<P: AsRef<OsStr> + ?Sized>(
    dir: &OwnedFd,
    name: &P,
) -> Result<(File, FileStat), String> {
    let fd = openat(
        dir.as_fd(),
        Path::new(name.as_ref()),
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| e.to_string())?;
    let st = fstat(&fd).map_err(|e| e.to_string())?;
    if !matches!(kind_of(&st), Kind::File) {
        return Err("changed while it was read".to_string());
    }
    Ok((File::from(fd), st))
}

/// How a file's contents are taken. Every file is hashed as it is, but a git dir's config.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Treat {
    /// Hashed only.
    Plain,
    /// In the template: also kept, to be checked for a secret ([`secret_looking`]).
    Template,
    /// The template's git config (`~/.gitconfig`, `~/.config/git/config`): also refused if it
    /// sets a key a build may not use ([`git_config_check`]), and kept.
    GitConfig,
    /// A git dir's `config` or `config.worktree` (the checkout's, a worktree's, a persistent
    /// repository's): refused as [`Treat::GitConfig`] is, and hashed as its parsed keys
    /// ([`git_dir_config_digest`]), a branch's upstream left out (#48; decided by the owner,
    /// 2026-12-15, 0.2.1).
    GitDirConfig,
}

impl Treat {
    fn of(key: &str) -> Treat {
        if hashed_as_keys(key) {
            Treat::GitDirConfig
        } else if is_git_config(key) {
            Treat::GitConfig
        } else if key.starts_with("template/") {
            Treat::Template
        } else {
            Treat::Plain
        }
    }
}

/// Whether the file at `key` is a git dir's config, hashed as its keys
/// ([`git_dir_config_digest`]) since baseline format 3 (0.2.1): every git config but the
/// template's. Everything in the template is hashed as its bytes: `accept config` shows a template
/// file's lines only while they still hash to its entry.
pub fn hashed_as_keys(key: &str) -> bool {
    is_git_config(key) && !key.starts_with("template/")
}

/// The folders of the template on the way to a config git reads (`~/.config/git/config`): a link
/// at any of them is refused, as a link at the config itself is, since git would follow it to a
/// file the check never parsed.
const GIT_CONFIG_PARENTS: &[&str] = &["template/.config", "template/.config/git"];

/// Whether the file at `key` is a git config git reads: the template's `.gitconfig` and
/// `.config/git/config` (the session's `~/.gitconfig` and `~/.config/git/config`), and a git
/// dir's `config` and `config.worktree` (the main `.git`, a worktree's, and each of the main
/// `.git/worktrees/<n>/`).
fn is_git_config(key: &str) -> bool {
    if key == "template/.gitconfig" || key == "template/.config/git/config" {
        return true;
    }
    if key.ends_with("/.git/config") || key.ends_with("/.git/config.worktree") {
        return true;
    }
    match key.split_once("/.git/worktrees/") {
        Some((_, rest)) => matches!(
            rest.split_once('/'),
            Some((_, file)) if file == "config" || file == "config.worktree"
        ),
        None => false,
    }
}

/// The entry of the regular file `name` in `dir`, its contents hashed as they are read (a git
/// dir's config: its checked keys, [`git_dir_config_digest`]); and, for a file `treat` must look
/// into, its contents (read whole within the same bound; a git config checked), otherwise
/// nothing; and, for a git dir's config, the SHA-256 of the same bytes ([`RawHashes`]).
fn hash_regular(
    dir: &OwnedFd,
    name: &OsStr,
    treat: Treat,
) -> Result<(Entry, Vec<u8>, Option<String>), String> {
    let (file, st) = open_regular(dir, name).map_err(|e| format!("cannot open: {e}"))?;
    let too_large = || format!("too large to fingerprint (over {MAX_FILE} bytes)");
    if st.st_size as u64 > MAX_FILE {
        return Err(too_large());
    }
    let mut hasher = Sha256::new();
    let mut kept = Vec::new();
    let mut reader = file.take(MAX_FILE + 1);
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("cannot read: {e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_FILE {
            return Err(too_large());
        }
        let Some(chunk) = buf.get(..n) else {
            return Err("cannot read: a read returned more than the buffer".to_string());
        };
        hasher.update(chunk);
        if treat != Treat::Plain {
            kept.extend_from_slice(chunk);
        }
    }
    let (sha256, raw) = match treat {
        Treat::GitDirConfig => (
            git_dir_config_digest(&git_config_check(&kept)?),
            Some(hex(&hasher.finalize())),
        ),
        Treat::GitConfig => {
            git_config_check(&kept)?;
            (hex(&hasher.finalize()), None)
        }
        Treat::Plain | Treat::Template => (hex(&hasher.finalize()), None),
    };
    let entry = Entry::File {
        mode: st.st_mode & 0o7777,
        uid: st.st_uid,
        gid: st.st_gid,
        sha256,
    };
    Ok((entry, kept, raw))
}

/// JSON with every object's keys sorted, whatever order the map keeps them in.
fn write_canonical(value: &serde_json::Value, out: &mut Vec<u8>) {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push(b'{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend(serde_json::Value::from(k.as_str()).to_string().as_bytes());
                out.push(b':');
                write_canonical(&map[k.as_str()], out);
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(v, out);
            }
            out.push(b']');
        }
        leaf => out.extend(leaf.to_string().as_bytes()),
    }
}

/// Whether an allowed key has a subsection: `[user] name`, or `[remote "origin"] url`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sub {
    None,
    Any,
}

/// The git config keys a factoryctl build may set, as (section, subsection, key), lower case;
/// every other key is refused, naming it. An allow list, because a refusal list kept missing
/// keys that run programs (`core.gitProxy`, `remote.*.uploadpack`, `pager.*`, `protocol.*`, …).
/// The list is what a factoryctl build's git needs: identity and signing, the server's
/// per-repository deploy-key aliases (`url.*.insteadOf`), and what `git clone`, `git init` and
/// `git worktree` write. It is *to verify* against the build server's real config; a key it
/// misses is a refusal that names it, never a silent pass. Three keys also have their value
/// checked ([`git_value_allowed`]).
const GIT_ALLOWED: &[(&str, Sub, &str)] = &[
    ("user", Sub::None, "name"),
    ("user", Sub::None, "email"),
    ("user", Sub::None, "signingkey"),
    ("commit", Sub::None, "gpgsign"),
    ("tag", Sub::None, "gpgsign"),
    ("gpg", Sub::None, "format"),
    ("url", Sub::Any, "insteadof"),
    ("core", Sub::None, "repositoryformatversion"),
    ("core", Sub::None, "filemode"),
    ("core", Sub::None, "bare"),
    ("core", Sub::None, "logallrefupdates"),
    ("core", Sub::None, "ignorecase"),
    ("core", Sub::None, "symlinks"),
    ("core", Sub::None, "precomposeunicode"),
    ("remote", Sub::Any, "url"),
    ("remote", Sub::Any, "fetch"),
    ("branch", Sub::Any, "remote"),
    ("branch", Sub::Any, "merge"),
    ("init", Sub::None, "defaultbranch"),
    ("pull", Sub::None, "ff"),
    ("pull", Sub::None, "rebase"),
    ("push", Sub::None, "default"),
    ("fetch", Sub::None, "prune"),
    ("safe", Sub::None, "directory"),
    ("extensions", Sub::None, "worktreeconfig"),
    ("extensions", Sub::None, "objectformat"),
];

/// Whether `section[.sub].key` (section and key lower case) is on [`GIT_ALLOWED`].
fn git_key_allowed(section: &str, sub: Option<&str>, key: &str) -> bool {
    let has_sub = if sub.is_some() { Sub::Any } else { Sub::None };
    GIT_ALLOWED
        .iter()
        .any(|(s, h, k)| *s == section && *h == has_sub && *k == key)
}

/// The value checks of the allowed keys, by allowed form rather than forbidden prefix:
/// `gpg.format` only `openpgp`; `remote.<x>.url`, and both the `url.<x>` subsection (the
/// rewrite's result, which a rewritten URL starts with) and its `insteadOf` value, a
/// [`plain_url`]; `branch.<x>.remote` a plain remote name, never `.` or `..` (and, checked
/// by [`git_config_check`] once the file is read, a remote with a `url` in the same file). So
/// no rewrite or remote can compose another transport (`ext::`, `fd::`, `file://`, a local
/// path).
///
/// `value` is the value exactly as git reads it ([`ValueState`]) and `sub` the subsection as
/// written: neither is trimmed here, since git trims neither further, and a URL with a blank
/// at either end is refused.
fn git_value_allowed(section: &str, sub: Option<&str>, key: &str, value: &[u8]) -> bool {
    match (section, key) {
        ("gpg", "format") => value == b"openpgp",
        ("remote", "url") => plain_url(value),
        ("url", "insteadof") => plain_url(value) && plain_url(sub.unwrap_or_default().as_bytes()),
        ("branch", "remote") => {
            !value.is_empty()
                && value != b"."
                && value != b".."
                && value.iter().all(|b| name_char(*b))
        }
        _ => true,
    }
}

fn name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-'
}

/// A URL a build's git may use: `https://…`, `ssh://…`, or `user@host:…` (`^[A-Za-z0-9._-]+@
/// [A-Za-z0-9._-]+:`), with no blank at either end. Anything else, empty included, is refused.
fn plain_url(url: &[u8]) -> bool {
    if url.first().is_some_and(u8::is_ascii_whitespace)
        || url.last().is_some_and(u8::is_ascii_whitespace)
    {
        return false;
    }
    if url.starts_with(b"https://") || url.starts_with(b"ssh://") {
        return true;
    }
    let Some(at) = url.iter().position(|b| *b == b'@') else {
        return false;
    };
    let Some(colon) = url
        .get(at + 1..)
        .and_then(|after| after.iter().position(|b| *b == b':'))
    else {
        return false;
    };
    let (Some(user), Some(host)) = (url.get(..at), url.get(at + 1..at + 1 + colon)) else {
        return false;
    };
    !user.is_empty()
        && !host.is_empty()
        && user.iter().all(|b| name_char(*b))
        && host.iter().all(|b| name_char(*b))
}

/// A key being read: its name as an error shows it, and what [`git_value_allowed`] needs.
struct PendingKey {
    shown: String,
    section: String,
    sub: Option<String>,
    sub_bytes: Option<Vec<u8>>,
    key: String,
}

/// Reads a git config with a strict parser of git's syntax (sections `[name]`, `[name "sub"]`
/// and `[name.sub]`; `key`, `key = value` with quotes, escapes and `\` continuations; `#` and
/// `;` comments) and refuses every key not on [`GIT_ALLOWED`] (or whose value is refused), a
/// control character other than a tab, and a line it cannot parse (rather than run git as root
/// to read it). A `branch.<x>.remote` must name a `remote.<name>` with a `url` in the same file:
/// git reads a name it does not know as a URL or a path. And every `remote.<name>` with a key
/// must have a `url` in the same file: git reads a remote without one as a path of its own name.
/// The keys it checked, in the order written, when it refuses none.
fn git_config_check(content: &[u8]) -> Result<Vec<GitConfigKey>, String> {
    let mut found = Vec::new();
    let mut remotes = BTreeSet::new();
    let mut named_remotes = BTreeSet::new();
    let mut branch_remotes = Vec::new();
    let keys = parse_git_config(content)?;
    for k in &keys {
        let allowed = git_key_allowed(&k.section, k.sub.as_deref(), &k.key)
            && git_value_allowed(&k.section, k.sub.as_deref(), &k.key, &k.value);
        // Remotes by their bytes, as git tells them apart: two names that differ only in bytes
        // that are not UTF-8 are two remotes.
        if k.section == "remote"
            && let Some(sub) = &k.sub_bytes
        {
            named_remotes.insert(sub.clone());
        }
        if !allowed {
            found.push(not_allowed(&k.shown));
        } else if let Some(sub) = &k.sub_bytes {
            match (k.section.as_str(), k.key.as_str()) {
                ("remote", "url") => {
                    remotes.insert(sub.clone());
                }
                ("branch", "remote") => branch_remotes.push((k.shown.clone(), k.value.clone())),
                _ => {}
            }
        }
    }
    for (shown, name) in branch_remotes {
        if !remotes.contains(&name) {
            found.push(not_allowed(&shown));
        }
    }
    for name in named_remotes.difference(&remotes) {
        found.push(format!(
            "remote.{} has no url in this file, so git would use its name as a path",
            without_userinfo(&String::from_utf8_lossy(name))
        ));
    }
    if found.is_empty() {
        Ok(keys)
    } else {
        Err(found.join("; "))
    }
}

/// What a git dir's config is hashed as (lower-case hex SHA-256): its keys, as
/// [`git_config_check`] read them, in the order written (git's last value wins, so order counts),
/// each key but a branch's upstream (`branch.<name>.remote` and `branch.<name>.merge`, which git
/// writes for ordinary branch work: `git worktree add` from a remote branch, `git push -u`). So
/// blanks, comments, a key's case and how a section is written do not count, nor a section
/// header left with no key.
///
/// SHA-256 over `factoryctl git-dir-config 1\n`, then, for each key, these fields, each a u64
/// big-endian length followed by its bytes: the section; `0` or `1` (no subsection or a
/// subsection); the subsection's bytes as git reads them (empty when there is none; never the
/// lossy text, which would make `\xff` and `\xfe` the same); the key; `0` or `1` (written with no
/// `=` or with one: git reads `key` alone as true, `key =` as an empty value, so the two differ);
/// the value.
fn git_dir_config_digest(keys: &[GitConfigKey]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"factoryctl git-dir-config 1\n");
    let mut field = |bytes: &[u8]| {
        hasher.update((bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
    };
    for k in keys {
        if k.section == "branch" && k.sub.is_some() && matches!(k.key.as_str(), "remote" | "merge")
        {
            continue;
        }
        field(k.section.as_bytes());
        field(if k.sub.is_some() { b"1" } else { b"0" });
        field(k.sub_bytes.as_deref().unwrap_or_default());
        field(k.key.as_bytes());
        field(if k.assigned { b"1" } else { b"0" });
        field(&k.value);
    }
    hex(&hasher.finalize())
}

/// One key of a git config, as [`parse_git_config`] reads it.
pub struct GitConfigKey {
    /// `section.subsection.key` as an error may show it (a URL's userinfo hidden).
    pub shown: String,
    /// The section, lower case.
    pub section: String,
    /// The subsection, as written for `[name "sub"]` (escapes taken away), shown as UTF-8 (a
    /// byte that is not, as U+FFFD): for checks and messages.
    pub sub: Option<String>,
    /// The subsection's bytes exactly as git reads them (escapes taken away; lower case for the
    /// dotted `[name.sub]`): what [`git_dir_config_digest`] hashes, so two subsections git tells
    /// apart never hash the same.
    pub sub_bytes: Option<Vec<u8>>,
    /// The key, lower case.
    pub key: String,
    /// Whether the key was written with an `=`: git reads `key` alone as true, and `key =` as
    /// an empty value. Without one, `value` is empty.
    pub assigned: bool,
    /// The value, quotes and escapes taken away.
    pub value: Vec<u8>,
}

/// The keys of a git config in the order written, read with the strict parser of
/// [`git_config_check`]: nothing is executed or followed. An error names the line that cannot be
/// parsed, a control character other than a tab, or a value left open.
pub fn parse_git_config(content: &[u8]) -> Result<Vec<GitConfigKey>, String> {
    let content = content.strip_prefix(b"\xef\xbb\xbf").unwrap_or(content);
    let mut section: Option<(String, Option<String>, Option<Vec<u8>>)> = None;
    let mut value = ValueState::default();
    let mut pending: Option<PendingKey> = None;
    let mut assigned = false;
    let mut keys = Vec::new();
    for (n, line) in content.split(|b| *b == b'\n').enumerate() {
        let bad = || format!("line {} cannot be parsed as git config", n + 1);
        if line
            .iter()
            .any(|b| (*b < 0x20 && *b != b'\t') || *b == 0x7f)
        {
            return Err(format!("line {} holds a control character", n + 1));
        }
        if value.continued {
            value.read(line).map_err(|_| bad())?;
        } else {
            let line = trim_start(line);
            match line.first() {
                None | Some(b'#') | Some(b';') => {}
                Some(b'[') => section = Some(section_header(line).ok_or_else(bad)?),
                Some(_) => {
                    let Some((sec, sub, sub_bytes)) = &section else {
                        return Err(bad());
                    };
                    let (key, rest) = key_name(line).ok_or_else(bad)?;
                    let rest = trim_start(rest);
                    value = ValueState::default();
                    assigned = false;
                    match rest.split_first() {
                        None | Some((b'#' | b';', _)) => {}
                        Some((b'=', after)) => {
                            assigned = true;
                            value.read(after).map_err(|_| bad())?
                        }
                        Some(_) => return Err(bad()),
                    }
                    let shown = match sub {
                        Some(sub) => format!("{sec}.{}.{key}", without_userinfo(sub)),
                        None => format!("{sec}.{key}"),
                    };
                    pending = Some(PendingKey {
                        shown,
                        section: sec.clone(),
                        sub: sub.clone(),
                        sub_bytes: sub_bytes.clone(),
                        key,
                    });
                }
            }
        }
        if !value.continued
            && let Some(k) = pending.take()
        {
            keys.push(GitConfigKey {
                shown: k.shown,
                section: k.section,
                sub: k.sub,
                sub_bytes: k.sub_bytes,
                key: k.key,
                assigned,
                value: value.text.clone(),
            });
        }
    }
    if value.continued || value.quoted {
        return Err("its last value is not closed".to_string());
    }
    Ok(keys)
}

/// A subsection as an error may show it: a `scheme://` URL's user and password (before the last
/// `@` of its host part) become `…`, so a refusal never prints a token. The scp-like form has the
/// same rule: `user:SECRET@host:path` loses everything before its last `@`, while `user@host:path`
/// (no `:` before the `@`) names a user, never a password, and is shown as it is.
pub(crate) fn without_userinfo(sub: &str) -> String {
    let Some(start) = sub.find("://").map(|at| at + 3) else {
        return match sub.rfind('@') {
            Some(at) if sub[..at].contains(':') => format!("…{}", &sub[at..]),
            _ => sub.to_string(),
        };
    };
    // The host starts after the last `@`: a password may hold a `/`, a `:` or an `@` itself, and
    // none of it is shown. (A path with an `@` hides more than it must; only a name is shown.)
    match sub[start..].rfind('@') {
        Some(at) => format!("{}…{}", &sub[..start], &sub[start + at..]),
        None => sub.to_string(),
    }
}

fn not_allowed(key: &str) -> String {
    format!("{key} is not a git setting a factoryctl build may use")
}

/// Where a value stands at the end of a line: inside quotes, continued on the next line, and
/// its text so far (quotes taken away; `\"` and `\\` the only escapes allowed).
///
/// Blanks are kept or dropped as git's `parse_value` (config.c, git 2.47) does: unquoted blanks
/// before the value are dropped, unquoted blanks at its end (before a comment or the end of
/// the line) are dropped, and every other blank, inside quotes or between words, is kept.
#[derive(Default)]
struct ValueState {
    quoted: bool,
    continued: bool,
    text: Vec<u8>,
    /// Where the text ends if only unquoted blanks follow (git's `trim_len`); 0 for none.
    trim_len: usize,
}

impl ValueState {
    /// Reads the rest of a value from `bytes` (one line, without its newline).
    fn read(&mut self, bytes: &[u8]) -> Result<(), ()> {
        self.continued = false;
        let mut i = 0;
        while let Some(&b) = bytes.get(i) {
            if (b == b' ' || b == b'\t') && !self.quoted {
                if self.trim_len == 0 {
                    self.trim_len = self.text.len();
                }
                if !self.text.is_empty() {
                    self.text.push(b);
                }
                i += 1;
                continue;
            }
            if !(b == b'#' || b == b';') || self.quoted {
                self.trim_len = 0;
            }
            match b {
                b'\\' => {
                    if i + 1 == bytes.len() {
                        self.continued = true;
                        return Ok(());
                    }
                    // Only `\"` and `\\`: git reads `\n`, `\t` and `\b` as other characters,
                    // and refuses the rest, so the value read here is what git reads.
                    let Some(&escaped) = bytes.get(i + 1) else {
                        return Err(());
                    };
                    if !matches!(escaped, b'"' | b'\\') {
                        return Err(());
                    }
                    self.text.push(escaped);
                    i += 2;
                    continue;
                }
                b'"' => self.quoted = !self.quoted,
                b'#' | b';' if !self.quoted => break,
                b => self.text.push(b),
            }
            i += 1;
        }
        if self.quoted {
            // git ends a value at the end of a line: an open quote there is an error.
            return Err(());
        }
        if self.trim_len != 0 {
            self.text.truncate(self.trim_len);
            self.trim_len = 0;
        }
        Ok(())
    }
}

fn trim_start(line: &[u8]) -> &[u8] {
    let mut rest = line;
    while let Some((b' ' | b'\t', tail)) = rest.split_first() {
        rest = tail;
    }
    rest
}

/// The section of a `[...]` line, lower case, and its subsection: as written for
/// `[name "sub"]` (escapes taken away), lower case for the dotted `[name.sub]`. Only blanks or a
/// comment may follow the `]`.
fn section_header(line: &[u8]) -> Option<(String, Option<String>, Option<Vec<u8>>)> {
    let rest = line.strip_prefix(b"[")?;
    let end = rest
        .iter()
        .position(|b| !(b.is_ascii_alphanumeric() || *b == b'-' || *b == b'.'))?;
    let (name, mut rest) = rest.split_at(end);
    if name.is_empty() || name.starts_with(b".") || name.ends_with(b".") {
        return None;
    }
    let lower = String::from_utf8_lossy(name).to_ascii_lowercase();
    let (base, mut sub) = match lower.split_once('.') {
        Some((base, sub)) => (base.to_string(), Some(sub.to_string())),
        None => (lower, None),
    };
    // The dotted name is ASCII (letters, digits, `-`, `.`), so its text is its bytes.
    let mut sub_bytes = sub.as_ref().map(|s| s.as_bytes().to_vec());
    if rest.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
        // `[name "subsection"]`: the dotted form takes no quoted subsection.
        if sub.is_some() {
            return None;
        }
        rest = trim_start(rest).strip_prefix(b"\"")?;
        let mut text = Vec::new();
        let mut i = 0;
        loop {
            match rest.get(i)? {
                b'\\' => {
                    text.push(*rest.get(i + 1)?);
                    i += 2;
                }
                b'"' => break,
                b => {
                    text.push(*b);
                    i += 1;
                }
            }
        }
        sub = Some(String::from_utf8_lossy(&text).into_owned());
        sub_bytes = Some(text);
        rest = rest.get(i + 1..)?;
    }
    let rest = trim_start(rest.strip_prefix(b"]")?);
    if !matches!(rest.first(), None | Some(b'#') | Some(b';')) {
        return None;
    }
    Some((base, sub, sub_bytes))
}

/// A key's name, lower case, and what follows it: a letter, then letters, digits and `-`.
fn key_name(line: &[u8]) -> Option<(String, &[u8])> {
    if !line.first()?.is_ascii_alphabetic() {
        return None;
    }
    let end = line
        .iter()
        .position(|b| !(b.is_ascii_alphanumeric() || *b == b'-'))
        .unwrap_or(line.len());
    let (name, rest) = line.split_at(end);
    Some((String::from_utf8_lossy(name).to_ascii_lowercase(), rest))
}

/// The names in the folder `dir`, sorted, without `.` and `..`; an error past [`MAX_ENTRIES`]
/// names ([`list_at_most`]).
pub(crate) fn list(dir: &OwnedFd) -> Result<Vec<OsString>, String> {
    list_at_most(dir, MAX_ENTRIES)
}

/// The names in the folder `dir`, sorted, without `.` and `..`; an error past `max` names, so a
/// huge folder is never held in memory. The folder is opened anew (`.`), not
/// duplicated: a duplicate would share the caller's file offset, so a second listing would
/// depend on the first having rewound it.
pub(crate) fn list_at_most(dir: &OwnedFd, max: usize) -> Result<Vec<OsString>, String> {
    let own = open_dir(dir, ".").map_err(|e| format!("cannot list: {e}"))?;
    let mut d = nix::dir::Dir::from_fd(own).map_err(|e| format!("cannot list: {e}"))?;
    let mut names = Vec::new();
    for entry in d.iter() {
        let entry = entry.map_err(|e| format!("cannot list: {e}"))?;
        let name: &CStr = entry.file_name();
        let bytes = name.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        if names.len() >= max {
            return Err(format!("holds more than {max} entries"));
        }
        names.push(OsStr::from_bytes(bytes).to_os_string());
    }
    names.sort();
    Ok(names)
}

/// The contents of the `.git` file `git worktree add` writes in the worktree `name` of the
/// checkout whose `.git` is `main_git`: `gitdir: <main_git>/worktrees/<name>\n`.
pub fn worktree_git_file(main_git: &Path, name: &str) -> Vec<u8> {
    let mut line = b"gitdir: ".to_vec();
    line.extend_from_slice(main_git.join("worktrees").join(name).as_os_str().as_bytes());
    line.push(b'\n');
    line
}

/// Opens the folder at the clean absolute `path` never following a link, needing only search
/// permission on the folders above it: each is opened `O_PATH` (with `O_DIRECTORY` and
/// `O_NOFOLLOW`, so a link anywhere is refused). The folder itself is opened for reading when
/// `read` (to list it), else `O_PATH` too (to show it is there).
fn open_searched_dir(path: &Path, read: bool) -> Result<OwnedFd, Errno> {
    let parts: Vec<&OsStr> = path
        .components()
        .map(|c| match c {
            Component::RootDir => Ok(None),
            Component::Normal(name) => Ok(Some(name)),
            _ => Err(Errno::EINVAL),
        })
        .filter_map(Result::transpose)
        .collect::<Result<_, _>>()?;
    let search = OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let mut fd = open(
        Path::new("/"),
        OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    let Some((last, above)) = parts.split_last() else {
        return if read {
            open_source(Path::new("/"))
        } else {
            Ok(fd)
        };
    };
    for name in above {
        fd = openat(fd.as_fd(), Path::new(name), search, Mode::empty())?;
    }
    if read {
        open_dir(&fd, *last)
    } else {
        openat(fd.as_fd(), Path::new(last), search, Mode::empty())
    }
}

/// A worktree in the worktrees folder whose git dir is not in the checkout (#153): the root
/// step's walk refuses it, so the next session would not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleWorktree {
    /// The worktree's folder, as configured (the worktrees folder joined with its name).
    pub path: PathBuf,
    /// What was found, in words: the text read from its `.git` is not in it, so a caller that
    /// prints it need escape only the path.
    pub why: String,
    /// It is a link in the worktrees folder, not a folder: removed, never moved.
    pub link: bool,
}

/// The worktrees in the worktrees folder `worktrees` whose git dir is not in `checkout` (both
/// as configured, each read under `base`: `/`, or a test's folder), as the root step's walk
/// would find them: a folder whose `.git` is a file that is not exactly the line `git worktree
/// add` writes ([`worktree_git_file`], naming `<checkout>/.git/worktrees/<name>`), or whose git
/// dir cannot be opened without following a link; and an entry that is a link, which the root
/// step refuses too. Everything is opened by fd without following a link and read as data;
/// nothing is changed. Only what is found is named: an entry the reader may not read
/// (`EACCES`, `EPERM`; `run` and `doctor` read as the driver user) is left to the root step. A folder with no `.git`, or whose `.git` is a
/// folder (a full repository), and anything that is not a folder are not worktrees here. A
/// worktrees folder that is missing or cannot be opened or listed names none: `checkout paths`
/// and the root step name that.
pub fn stale_worktrees(base: &Path, checkout: &Path, worktrees: &Path) -> Vec<StaleWorktree> {
    let under = |p: &Path| base.join(p.strip_prefix("/").unwrap_or(p));
    // The driver user may only search the folders above (`--x` on the build user's home).
    let Ok(folder) = open_searched_dir(&under(worktrees), true) else {
        return Vec::new();
    };
    let Ok(names) = list(&folder) else {
        return Vec::new();
    };
    let main_git = checkout.join(".git");
    let mut stale = Vec::new();
    for name in names {
        let path = worktrees.join(&name);
        let mut found = |why: String| {
            stale.push(StaleWorktree {
                path: path.clone(),
                why,
                link: false,
            })
        };
        match kind(&folder, &name) {
            Ok(Kind::Dir(_)) => {}
            // The root step's `find_worktrees` refuses a link in the worktrees folder.
            Ok(Kind::Link) => {
                stale.push(StaleWorktree {
                    path: path.clone(),
                    why: "it is a link, and a link in the worktrees folder is never followed"
                        .into(),
                    link: true,
                });
                continue;
            }
            _ => continue,
        }
        let Ok(wt) = open_dir(&folder, &name) else {
            continue;
        };
        // Only what is found is named: what the reader (the driver user, for `run` and
        // `doctor`) may not read is left to the root step, which reads as root.
        match kind(&wt, ".git") {
            Ok(Kind::Missing) | Ok(Kind::Dir(_)) => continue,
            Ok(Kind::File) => {}
            Ok(Kind::Link) => {
                found("its .git is a link, never followed".to_string());
                continue;
            }
            Ok(Kind::Other(what)) => {
                found(format!("its .git is {what}"));
                continue;
            }
            Err(_) => continue,
        }
        match openat(
            wt.as_fd(),
            Path::new(".git"),
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(_) => {}
            Err(Errno::EACCES | Errno::EPERM) => continue,
            Err(e) => {
                found(format!("its .git cannot be opened: {e}"));
                continue;
            }
        }
        let Some(text) = name.to_str() else {
            found("its name is not UTF-8".to_string());
            continue;
        };
        let admin = main_git.join("worktrees").join(text);
        match read_small_stat(&wt, ".git") {
            Err(e) => found(format!("its .git: {e}")),
            Ok((content, _)) if content != worktree_git_file(&main_git, text) => found(format!(
                "its .git does not hold the line `gitdir: {}` that names the checkout's git dir \
                 for it",
                admin.display()
            )),
            Ok(_) => match open_searched_dir(&under(&admin), false) {
                Ok(_) => {}
                Err(Errno::ENOENT) => found(format!(
                    "its git dir {} is not there (was the checkout moved or cloned again?)",
                    admin.display()
                )),
                Err(Errno::EACCES | Errno::EPERM) => {}
                Err(e) => found(format!(
                    "its git dir {} cannot be opened without following a link: {e}",
                    admin.display()
                )),
            },
        }
    }
    stale
}

/// The hex SHA-256 of `bytes`, as a file's entry records it.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Is `path` absolute, its text exactly its components (no `.`, `..`, `//` or trailing `/`)?
fn is_clean_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_twice_lists_the_same() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(tmp.path().join(name), "").unwrap();
        }
        let fd = open_source(tmp.path()).unwrap();
        let first = list(&fd).unwrap();
        let second = list(&fd).unwrap();
        assert_eq!(first, vec!["a", "b", "c"]);
        assert_eq!(second, first);
    }

    /// A base folder holding the checkout `/c` (with `.git/worktrees/`) and the worktrees
    /// folder `/w`, as configured paths read under the base.
    fn stale_fixture() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("c/.git/worktrees")).unwrap();
        std::fs::create_dir_all(tmp.path().join("w")).unwrap();
        tmp
    }

    fn worktree(base: &Path, name: &str, git: &[u8], admin: bool) {
        let wt = base.join("w").join(name);
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), git).unwrap();
        if admin {
            std::fs::create_dir_all(base.join("c/.git/worktrees").join(name)).unwrap();
        }
    }

    fn stale_in(base: &Path) -> Vec<(String, String)> {
        stale_worktrees(base, Path::new("/c"), Path::new("/w"))
            .into_iter()
            .map(|s| (s.path.display().to_string(), s.why))
            .collect()
    }

    #[test]
    fn stale_worktrees_passes_a_worktree_of_the_checkout() {
        let tmp = stale_fixture();
        worktree(
            tmp.path(),
            "a-01",
            b"gitdir: /c/.git/worktrees/a-01\n",
            true,
        );
        assert_eq!(stale_in(tmp.path()), vec![]);
    }

    #[test]
    fn stale_worktrees_names_one_whose_git_dir_is_gone() {
        // The server's case (#153): the checkout was moved and cloned again, its
        // .git/worktrees/<name> went with the old one.
        let tmp = stale_fixture();
        worktree(
            tmp.path(),
            "a-01",
            b"gitdir: /c/.git/worktrees/a-01\n",
            false,
        );
        let found = stale_in(tmp.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "/w/a-01");
        assert!(
            found[0]
                .1
                .contains("its git dir /c/.git/worktrees/a-01 is not there"),
            "{found:?}"
        );
    }

    #[test]
    fn stale_worktrees_names_one_that_names_another_checkout() {
        let tmp = stale_fixture();
        worktree(
            tmp.path(),
            "a-01",
            b"gitdir: /old/.git/worktrees/a-01\n",
            true,
        );
        let found = stale_in(tmp.path());
        assert_eq!(found.len(), 1);
        assert!(
            found[0]
                .1
                .contains("does not hold the line `gitdir: /c/.git/worktrees/a-01`"),
            "{found:?}"
        );
        // What the file held is not repeated: the caller prints the reason unescaped.
        assert!(!found[0].1.contains("/old"), "{found:?}");
    }

    #[test]
    fn stale_worktrees_names_a_git_link_and_a_large_git_file() {
        let tmp = stale_fixture();
        let wt = tmp.path().join("w/a-01");
        std::fs::create_dir_all(&wt).unwrap();
        std::os::unix::fs::symlink("/c/.git", wt.join(".git")).unwrap();
        worktree(
            tmp.path(),
            "a-02",
            &vec![b'x'; MAX_GITDIR_FILE as usize + 1],
            true,
        );
        let found = stale_in(tmp.path());
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].1.contains("a link, never followed"), "{found:?}");
        assert!(found[1].1.contains("larger than"), "{found:?}");
    }

    #[test]
    fn stale_worktrees_leaves_what_is_not_a_worktree() {
        let tmp = stale_fixture();
        // A full repository, a folder with no .git, a file.
        std::fs::create_dir_all(tmp.path().join("w/repo/.git")).unwrap();
        std::fs::create_dir_all(tmp.path().join("w/empty")).unwrap();
        std::fs::write(tmp.path().join("w/notes"), "").unwrap();
        assert_eq!(stale_in(tmp.path()), vec![]);
    }

    #[test]
    fn stale_worktrees_names_a_link_in_the_worktrees_folder() {
        // The root step's find_worktrees refuses it, whatever it points at.
        let tmp = stale_fixture();
        std::fs::create_dir_all(tmp.path().join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("elsewhere"), tmp.path().join("w/a-01"))
            .unwrap();
        let found = stale_in(tmp.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].1.contains("a link"), "{found:?}");
    }

    #[test]
    fn stale_worktrees_leaves_what_it_may_not_read() {
        // run and doctor read as the driver user: a .git it may not open is the root step's
        // to judge, never called stale.
        use std::os::unix::fs::PermissionsExt;
        if nix::unistd::geteuid().is_root() {
            return; // root opens it anyway
        }
        let tmp = stale_fixture();
        worktree(
            tmp.path(),
            "a-01",
            b"gitdir: /old/.git/worktrees/a-01\n",
            true,
        );
        let git = tmp.path().join("w/a-01/.git");
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(stale_in(tmp.path()), vec![]);
    }

    #[test]
    fn stale_worktrees_reads_past_a_folder_it_may_only_search() {
        // The driver user has only `--x` on the build user's home: the check must still see
        // the worktrees folder (rX) and the checkout's git dirs below it.
        use std::os::unix::fs::PermissionsExt;
        if nix::unistd::geteuid().is_root() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("h");
        std::fs::create_dir_all(home.join("c/.git/worktrees/a-02")).unwrap();
        for name in ["a-01", "a-02"] {
            let wt = home.join("w").join(name);
            std::fs::create_dir_all(&wt).unwrap();
            std::fs::write(
                wt.join(".git"),
                format!("gitdir: /h/c/.git/worktrees/{name}\n"),
            )
            .unwrap();
        }
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o111)).unwrap();
        let found = stale_worktrees(tmp.path(), Path::new("/h/c"), Path::new("/h/w"));
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let names: Vec<String> = found.iter().map(|w| w.path.display().to_string()).collect();
        assert_eq!(names, vec!["/h/w/a-01"], "{found:?}");
        assert!(found[0].why.contains("is not there"), "{found:?}");
    }

    #[test]
    fn stale_worktrees_names_none_without_a_worktrees_folder() {
        let tmp = stale_fixture();
        std::fs::remove_dir(tmp.path().join("w")).unwrap();
        assert_eq!(stale_in(tmp.path()), vec![]);
    }
}

//! The fingerprint of the build user's configuration: the files through which Claude Code and git
//! change what a session does, hashed so that the session service's root step can refuse a session
//! whose configuration changed since the owner accepted it (docs/06-safety.md, layer 6).
//!
//! It runs as root on files the build user, and so any session, controls. So it never follows a
//! link (a link is recorded by its target text), never opens anything but a regular file or a
//! folder (a fifo, socket or device is an error, never a read that can hang), reads within bounds,
//! and reports every problem rather than passing what it could not read.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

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

/// The items of the build user's home fingerprinted, as path components below the home. A folder
/// item records the folder and everything below it.
const HOME_ITEMS: &[&[&str]] = &[
    &[".claude.json"],
    &[".claude", "CLAUDE.md"],
    &[".claude", "settings.json"],
    &[".claude", "settings.local.json"],
    &[".claude", "rules"],
    &[".claude", "agents"],
    &[".claude", "commands"],
    &[".claude", "skills"],
    &[".claude", "output-styles"],
    &[".claude", "workflows"],
    &[".claude", "plugins"],
    &[".gitconfig"],
    &[".config", "git"],
];

/// Where the configuration is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    /// The build user's home.
    pub home: PathBuf,
    /// The checkout first, then every worktree folder found under the worktrees folder (each
    /// holding a `.git`).
    pub checkouts: Vec<PathBuf>,
}

/// Every entry fingerprinted, by key: a path relative to its source, prefixed by where it came
/// from (`home/`, `checkout/`, `worktree:<name>/`).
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
    /// A symbolic link to a file out of the build user's reach: the text of its target, and the
    /// final target's permission bits, owner and group. The target is never opened.
    Link {
        target: String,
        mode: u32,
        uid: u32,
        gid: u32,
    },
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
            (RawKind::Link, Some(mode), Some((uid, gid)), None, Some(target)) => Ok(Entry::Link {
                target,
                mode,
                uid,
                gid,
            }),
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

/// The fingerprint of everything in `s`, or every problem met, each naming the key and why.
pub fn collect(s: &Sources) -> Result<Fingerprint, Vec<String>> {
    let mut w = Walker::default();
    w.home(&s.home);
    w.checkouts(&s.checkouts);
    if w.errors.is_empty() {
        Ok(Fingerprint(w.entries))
    } else {
        Err(w.errors)
    }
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
struct Meta {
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
enum Kind {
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
    errors: Vec<String>,
    /// Set once the entry limit is passed: nothing more is recorded.
    full: bool,
    /// The main checkout's `.git`, resolved: the only common dir a worktree may name.
    main_git: Option<PathBuf>,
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
                "more than {MAX_ENTRIES} entries to fingerprint (at {key})"
            ));
            return;
        }
        self.entries.insert(key, entry);
    }

    fn home(&mut self, home: &Path) {
        let root = match open_source(home) {
            Ok(fd) => Folder {
                fd,
                path: home.to_path_buf(),
            },
            Err(e) => return self.fail(format!("home: cannot open {}: {e}", home.display())),
        };
        for item in HOME_ITEMS {
            self.item(&root, "home", item);
        }
    }

    fn checkouts(&mut self, checkouts: &[PathBuf]) {
        let Some((main, worktrees)) = checkouts.split_first() else {
            return self.fail("no checkout to fingerprint".to_string());
        };
        let main_git = fs_canonical(main).map(|m| m.join(".git"));
        self.main_git = main_git.clone();
        let main_worktrees = main_git.map(|g| g.join("worktrees"));
        self.checkout(main, "checkout", true, main_worktrees.as_deref());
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
                self.fail(format!("{prefix}: named twice"));
                continue;
            }
            self.checkout(folder, &prefix, false, main_worktrees.as_deref());
        }
    }

    /// A checkout's `.git/config` and `.git/hooks/` (through a `.git` file's `gitdir:` line when
    /// it is one), and for the main checkout every `.git/worktrees/<n>/config`.
    fn checkout(&mut self, folder: &Path, prefix: &str, main: bool, main_worktrees: Option<&Path>) {
        let root = match open_source(folder) {
            Ok(fd) => Folder {
                fd,
                path: folder.to_path_buf(),
            },
            Err(e) => return self.fail(format!("{prefix}: cannot open {}: {e}", folder.display())),
        };
        let git_key = format!("{prefix}/.git");
        match kind(&root.fd, ".git") {
            Err(e) => self.fail(format!("{git_key}: cannot read: {e}")),
            Ok(Kind::Missing) => self.fail(format!("{git_key}: missing, so not a checkout")),
            Ok(Kind::Link) => self.fail(format!(
                "{git_key}: a symbolic link, which git would follow"
            )),
            Ok(Kind::Other(what)) => self.fail(format!("{git_key}: {what}")),
            Ok(Kind::Dir(_)) => {
                let git = match root.open(OsStr::new(".git")) {
                    Ok(fd) => fd,
                    Err(e) => return self.fail(format!("{git_key}: cannot open: {e}")),
                };
                self.git_dir(&git, &git_key, main);
                if main {
                    self.main_worktrees(&git, &git_key);
                }
            }
            Ok(Kind::File) => {
                let git = match self.gitdir(&root, folder, &git_key, main_worktrees) {
                    Ok(fd) => fd,
                    Err(e) => return self.fail(format!("{git_key}: {e}")),
                };
                self.git_dir(&git, &git_key, false);
            }
        }
    }

    /// The `config` of every folder in the main checkout's `.git/worktrees/`, if there is one.
    fn main_worktrees(&mut self, git: &Folder, git_key: &str) {
        let key = format!("{git_key}/worktrees");
        match kind(&git.fd, "worktrees") {
            Err(e) => self.fail(format!("{key}: cannot read: {e}")),
            Ok(Kind::Missing) => {}
            Ok(Kind::Dir(_)) => {
                let dir = match git.open(OsStr::new("worktrees")) {
                    Ok(fd) => fd,
                    Err(e) => return self.fail(format!("{key}: cannot open: {e}")),
                };
                let names = match list(&dir.fd) {
                    Ok(names) => names,
                    Err(e) => return self.fail(format!("{key}: {e}")),
                };
                for name in names {
                    match name.to_str() {
                        Some(n) => self.worktree_git_dir(&dir, &key, n),
                        None => self.fail(format!(
                            "{key}/{}: a name that is not UTF-8",
                            name.to_string_lossy()
                        )),
                    }
                }
            }
            // A link or a file is recorded as what it is; anything else is an error.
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
        self.check_commondir(git, git_key, main);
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
                Ok(dir) => self.check_commondir(&dir, &dir_key, false),
                Err(e) => self.fail(format!("{dir_key}: cannot open: {e}")),
            }
        }
    }

    /// A git dir's `commondir`, if there is one: one line, naming (relative to the git dir, with
    /// no link on the way) the main checkout's `.git`, and never in the main `.git` itself.
    fn check_commondir(&mut self, git: &Folder, git_key: &str, main: bool) {
        let key = format!("{git_key}/commondir");
        match kind(&git.fd, "commondir") {
            Err(e) => return self.fail(format!("{key}: cannot read: {e}")),
            Ok(Kind::Missing) => return,
            Ok(Kind::File) => {}
            Ok(_) => return self.fail(format!("{key}: not a regular file")),
        }
        if main {
            return self.fail(format!("{key}: the main .git names another common dir"));
        }
        if let Err(e) = self.commondir_target(git) {
            self.fail(format!("{key}: {e}"));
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
            return Err("the main checkout's .git cannot be resolved".to_string());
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

    /// Reads a `.git` file's `gitdir:` line (recording the file itself) and opens the git dir it
    /// names, only if it resolves inside the main checkout's `.git/worktrees/` or inside `folder`.
    fn gitdir(
        &mut self,
        root: &Folder,
        folder: &Path,
        git_key: &str,
        main_worktrees: Option<&Path>,
    ) -> Result<Folder, String> {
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
        let line = content.strip_suffix(b"\n").unwrap_or(&content);
        let Some(target) = line.strip_prefix(b"gitdir: ") else {
            return Err("no `gitdir: <path>` line".to_string());
        };
        if target.is_empty() || target.contains(&b'\n') || target.contains(&0) {
            return Err("its `gitdir:` line is not one path".to_string());
        }
        let target = Path::new(OsStr::from_bytes(target));
        let joined = folder.join(target);
        let real = std::fs::canonicalize(&joined)
            .map_err(|e| format!("cannot resolve its git dir {}: {e}", joined.display()))?;
        let own = fs_canonical(folder);
        let in_worktrees = main_worktrees.is_some_and(|w| real.starts_with(w) && real != w);
        let in_folder = own.as_deref().is_some_and(|o| real.starts_with(o));
        if !in_worktrees && !in_folder {
            return Err(format!(
                "its git dir {} is outside the checkout's .git/worktrees and the folder itself",
                real.display()
            ));
        }
        match open_canonical_dir(&real) {
            Ok(fd) => Ok(Folder { fd, path: real }),
            Err(e) => Err(format!("cannot open {}: {e}", real.display())),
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
                Err(e) => return self.fail(format!("{key}: cannot read: {e}")),
                Ok(Kind::Missing) => {
                    return self.record(format!("{prefix}/{}", rel.join("/")), Entry::Absent);
                }
                Ok(Kind::Link) => return self.link(dir, part, key),
                Ok(Kind::Dir(_)) => match dir.open(OsStr::new(part)) {
                    Ok(fd) => owned = Some(fd),
                    Err(e) => return self.fail(format!("{key}: cannot open: {e}")),
                },
                Ok(Kind::File) => return self.fail(format!("{key}: a file, not a folder")),
                Ok(Kind::Other(what)) => return self.fail(format!("{key}: {what}")),
            }
        }
        let dir = owned.as_ref().unwrap_or(root);
        self.node(dir, OsStr::new(last), format!("{key}/{last}"), 0, true);
    }

    /// The entry `name` in `dir`, and everything below it if it is a folder.
    fn node(&mut self, dir: &Folder, name: &OsStr, key: String, depth: usize, top: bool) {
        if self.full {
            return;
        }
        match kind(&dir.fd, name) {
            Err(e) => self.fail(format!("{key}: cannot read: {e}")),
            Ok(Kind::Missing) if top => self.record(key, Entry::Absent),
            Ok(Kind::Missing) => self.fail(format!("{key}: vanished while it was read")),
            Ok(Kind::Link) => self.link(dir, name, key),
            Ok(Kind::Other(what)) => self.fail(format!("{key}: {what}, never read")),
            Ok(Kind::File) => match hash_regular(&dir.fd, name) {
                Ok(entry) => self.record(key, entry),
                Err(e) => self.fail(format!("{key}: {e}")),
            },
            Ok(Kind::Dir(meta)) => {
                if depth >= MAX_DEPTH {
                    return self.fail(format!("{key}: deeper than {MAX_DEPTH} levels"));
                }
                let sub = match dir.open(name) {
                    Ok(fd) => fd,
                    Err(e) => return self.fail(format!("{key}: cannot open: {e}")),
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
                    Err(e) => return self.fail(format!("{key}: {e}")),
                };
                for child in names {
                    let Some(text) = child.to_str() else {
                        self.fail(format!(
                            "{key}/{}: a name that is not UTF-8",
                            child.to_string_lossy()
                        ));
                        continue;
                    };
                    let child_key = format!("{key}/{text}");
                    self.node(&sub, &child, child_key, depth + 1, false);
                }
            }
        }
    }

    /// A link is accepted only when what it leads to is out of the build user's reach (see
    /// [`resolve_link`]); it is recorded by its target text and that target's mode and owner.
    fn link<P: AsRef<OsStr> + ?Sized>(&mut self, dir: &Folder, name: &P, key: String) {
        let target = match readlinkat(dir.fd.as_fd(), Path::new(name.as_ref())) {
            Ok(target) => target,
            Err(e) => return self.fail(format!("{key}: cannot read the link: {e}")),
        };
        let meta = match resolve_link(&dir.path, Path::new(&target), trusted_owner) {
            Ok(meta) => meta,
            Err(e) => return self.fail(format!("{key}: a link refused: {e}")),
        };
        match target.into_string() {
            Ok(target) => self.record(
                key,
                Entry::Link {
                    target,
                    mode: meta.mode,
                    uid: meta.uid,
                    gid: meta.gid,
                },
            ),
            Err(_) => self.fail(format!("{key}: a link whose target is not UTF-8")),
        }
    }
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

/// The most links followed resolving one link (as Linux's `MAXSYMLINKS`).
pub const MAX_LINKS: usize = 40;

/// Whether an entry with this owner and mode is out of the build user's reach: root's, and not
/// writable by its group or others. A link is accepted only when its final target and every
/// folder on the way to it pass.
pub fn trusted_owner(uid: u32, mode: u32) -> bool {
    uid == 0 && mode & 0o022 == 0
}

/// Resolves, as root and without opening anything, the link found in the folder `dir` whose
/// text is `target`: every folder entered on the way (from `/`, the link's own folder included
/// for a relative target) and the final target must pass `trusted`, and the final target must be
/// a regular file. Every further link on the way is followed the same way, at most
/// [`MAX_LINKS`]. The final target's mode and owner, or why the link is refused.
fn resolve_link(dir: &Path, target: &Path, trusted: fn(u32, u32) -> bool) -> Result<Meta, String> {
    use std::collections::VecDeque;
    use std::os::unix::fs::MetadataExt;
    fn parts(p: &Path) -> Vec<OsString> {
        p.components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_os_string()),
                Component::ParentDir => Some(OsString::from("..")),
                _ => None,
            })
            .collect()
    }
    let start = if target.is_absolute() {
        target.to_path_buf()
    } else {
        dir.join(target)
    };
    let mut pending: VecDeque<OsString> = parts(&start).into();
    let mut real = PathBuf::from("/");
    let check_dir = |p: &Path| -> Result<(), String> {
        let m = std::fs::symlink_metadata(p)
            .map_err(|e| format!("its way through {} cannot be read: {e}", p.display()))?;
        if trusted(m.uid(), m.mode() & 0o7777) {
            Ok(())
        } else {
            Err(format!(
                "its way passes through {}, which is not root's alone",
                p.display()
            ))
        }
    };
    check_dir(&real)?;
    let mut hops = 1;
    while let Some(part) = pending.pop_front() {
        if part == ".." {
            real.pop();
            continue;
        }
        let next = real.join(&part);
        let m = std::fs::symlink_metadata(&next)
            .map_err(|e| format!("its target {} cannot be read: {e}", next.display()))?;
        let kind = m.file_type();
        if kind.is_symlink() {
            hops += 1;
            if hops > MAX_LINKS {
                return Err(format!("more than {MAX_LINKS} links to follow"));
            }
            let t = std::fs::read_link(&next)
                .map_err(|e| format!("its target {} cannot be read: {e}", next.display()))?;
            if t.is_absolute() {
                real = PathBuf::from("/");
            }
            for p in parts(&t).into_iter().rev() {
                pending.push_front(p);
            }
        } else if kind.is_dir() {
            check_dir(&next)?;
            real = next;
        } else if !pending.is_empty() {
            return Err(format!(
                "its way passes through {}, not a folder",
                next.display()
            ));
        } else {
            let what = kind_of_meta(&m);
            if what != "a regular file" {
                return Err(format!("it leads to {what}: {}", next.display()));
            }
            if !trusted(m.uid(), m.mode() & 0o7777) {
                return Err(format!(
                    "it leads to {}, which is not root's alone",
                    next.display()
                ));
            }
            return Ok(Meta {
                mode: m.mode() & 0o7777,
                uid: m.uid(),
                gid: m.gid(),
            });
        }
    }
    Err(format!("it leads to a folder: {}", real.display()))
}

/// What a resolved target is, for a refusal.
fn kind_of_meta(m: &std::fs::Metadata) -> &'static str {
    use std::os::unix::fs::FileTypeExt;
    let t = m.file_type();
    if t.is_file() {
        "a regular file"
    } else if t.is_fifo() {
        "a fifo"
    } else if t.is_socket() {
        "a socket"
    } else if t.is_block_device() || t.is_char_device() {
        "a device"
    } else {
        "something that is not a regular file"
    }
}

/// What `name` in `dir` is, without following it.
fn kind<P: AsRef<OsStr> + ?Sized>(dir: &OwnedFd, name: &P) -> Result<Kind, Errno> {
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

/// Opens a source folder (the home, a checkout or a worktree folder), refusing a link.
fn open_source(path: &Path) -> Result<OwnedFd, Errno> {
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

/// Opens the folder at a canonical path one component at a time from `/`, never following a
/// link: one that appeared since the path was resolved is an error.
fn open_canonical_dir(path: &Path) -> Result<OwnedFd, Errno> {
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
fn open_dir<P: AsRef<OsStr> + ?Sized>(dir: &OwnedFd, name: &P) -> Result<OwnedFd, Errno> {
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

/// The entry of the regular file `name` in `dir`, its contents hashed as they are read.
fn hash_regular(dir: &OwnedFd, name: &OsStr) -> Result<Entry, String> {
    let (file, st) = open_regular(dir, name).map_err(|e| format!("cannot open: {e}"))?;
    let too_large = || format!("too large to fingerprint (over {MAX_FILE} bytes)");
    if st.st_size as u64 > MAX_FILE {
        return Err(too_large());
    }
    let mut hasher = Sha256::new();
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
        hasher.update(&buf[..n]);
    }
    Ok(Entry::File {
        mode: st.st_mode & 0o7777,
        uid: st.st_uid,
        gid: st.st_gid,
        sha256: hex(&hasher.finalize()),
    })
}

/// The names in the folder `dir`, sorted, without `.` and `..`; an error past [`MAX_ENTRIES`]
/// names, so a huge folder is never held in memory.
fn list(dir: &OwnedFd) -> Result<Vec<OsString>, String> {
    let dup = dir.try_clone().map_err(|e| format!("cannot list: {e}"))?;
    let mut d = nix::dir::Dir::from_fd(dup).map_err(|e| format!("cannot list: {e}"))?;
    let mut names = Vec::new();
    for entry in d.iter() {
        let entry = entry.map_err(|e| format!("cannot list: {e}"))?;
        let name: &CStr = entry.file_name();
        let bytes = name.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        if names.len() >= MAX_ENTRIES {
            return Err(format!("holds more than {MAX_ENTRIES} entries"));
        }
        names.push(OsStr::from_bytes(bytes).to_os_string());
    }
    names.sort();
    Ok(names)
}

/// `path` resolved, or `None` if it cannot be.
fn fs_canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

//! The run lock: an advisory exclusive `flock` held for the driver's whole run.
//! The kernel releases it when the holder exits, so a crashed driver frees it too.

use super::StateError;
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct RunLock {
    /// The server lock `run` takes after this one (choice 3, #80), released with it; declared
    /// first, so it is released first.
    _server: Option<ServerLock>,
    _lock: Flock<File>,
}

/// `/run/user/<uid>/factoryctl`, where a driver user's locks live.
pub fn dir_for(uid: u32) -> PathBuf {
    PathBuf::from(format!("/run/user/{uid}/factoryctl"))
}

/// How to give `user` (uid `uid`) its runtime folder, `/run/user/<uid>`: what a refusal adds
/// when `systemctl --user` or the run lock fails for want of it.
pub fn runtime_folder_hint(user: &str, uid: u32) -> String {
    format!(
        " The driver user's runtime folder /run/user/{uid} is needed (for `systemctl --user` and \
         the run lock): run this from {user}'s own session (`sudo machinectl shell {user}@`), or \
         with `XDG_RUNTIME_DIR=/run/user/{uid}` set, and make sure {user} lingers \
         (`sudo loginctl enable-linger {user}`)."
    )
}

/// Whether the runtime folder that holds lock folder `dir` (its parent) is missing, not a
/// folder or not writable: then the run lock cannot be taken, and the runtime hint applies.
pub fn runtime_folder_unusable(dir: &Path) -> bool {
    match dir.parent() {
        Some(parent) => {
            nix::unistd::access(
                parent,
                nix::unistd::AccessFlags::W_OK | nix::unistd::AccessFlags::X_OK,
            )
            .is_err()
                || !parent.is_dir()
        }
        None => true,
    }
}

fn file_in(dir: &Path, build: &str) -> PathBuf {
    dir.join(format!("{build}.lock"))
}

impl RunLock {
    /// Non-blocking; held elsewhere gives `StateError::Locked`.
    pub fn acquire(build: &str, uid: u32) -> Result<RunLock, StateError> {
        RunLock::acquire_in(&dir_for(uid), build)
    }

    pub fn is_held(build: &str, uid: u32) -> Result<bool, StateError> {
        RunLock::is_held_in(&dir_for(uid), build)
    }

    pub fn acquire_in(dir: &Path, build: &str) -> Result<RunLock, StateError> {
        let path = file_in(dir, build);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| StateError::io(dir, e))?;
        let f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| StateError::io(&path, e))?;
        match Flock::lock(f, FlockArg::LockExclusiveNonblock) {
            Ok(lock) => Ok(RunLock {
                _server: None,
                _lock: lock,
            }),
            Err((_, Errno::EWOULDBLOCK)) => Err(StateError::Locked { file: path }),
            Err((_, e)) => Err(StateError::io(&path, e.into())),
        }
    }

    /// This lock, carrying `server` too: both are held until it is dropped (`run`'s whole run).
    pub fn with_server(mut self, server: ServerLock) -> RunLock {
        self._server = Some(server);
        self
    }

    /// Tries the lock without blocking and releases it at once. No lock file: not held.
    pub fn is_held_in(dir: &Path, build: &str) -> Result<bool, StateError> {
        let path = file_in(dir, build);
        let f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(StateError::io(&path, e)),
        };
        match Flock::lock(f, FlockArg::LockExclusiveNonblock) {
            Ok(_released_on_drop) => Ok(false),
            Err((_, Errno::EWOULDBLOCK)) => Ok(true),
            Err((_, e)) => Err(StateError::io(&path, e.into())),
        }
    }
}

/// The server lock (choice 3, #80): one build running at a time on the server. `run` takes it
/// after its build's lock and holds it for the whole run; the root step refuses a `session`
/// request while another build holds it. Made by root, through the package's tmpfiles.d, in a
/// folder `1770 root:factoryctl-drivers` (sticky, so no driver can unlink another's file): `run`
/// never creates it and never follows a link to it.
pub const SERVER_LOCK: &str = "/run/factoryctl-drivers/server.lock";

/// How many times a take of the server lock is tried again before it is refused, and how far
/// apart: a `list`, `status`, `doctor` or root step probe holds it for a moment.
const SERVER_RETRIES: u32 = 3;
const SERVER_RETRY_GAP: std::time::Duration = std::time::Duration::from_millis(100);

/// The most of the holder's name that is read: a build name is far shorter.
const MAX_HOLDER: u64 = 256;

/// The server lock, held: released when dropped (or when the process ends).
#[derive(Debug)]
pub struct ServerLock {
    _lock: Flock<File>,
}

/// Another build holds the server lock. `build` is the name it wrote, for display only; `None`
/// when that is not a build name (shown as `?`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub build: Option<String>,
}

impl Held {
    /// The holder's name as shown: the build's, or `?`.
    pub fn shown(&self) -> &str {
        self.build.as_deref().unwrap_or("?")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerLockError {
    /// Another build holds it.
    Held(Held),
    /// The folder or the file is not as the package makes them, or cannot be opened: what is
    /// wrong, with the path and how to make them again.
    Unusable(String),
}

/// Where the server lock is, and whom its folder and file must belong to.
#[derive(Debug, Clone, Copy)]
pub struct ServerLockAt<'a> {
    /// [`SERVER_LOCK`] in production.
    pub path: &'a Path,
    /// Who must own the folder and the file: root (0) in production, the test user in tests.
    pub owner: u32,
    /// The group the folder and the file must have, `factoryctl-drivers`'s gid, when the caller
    /// can tell (`doctor`, as root); `None` leaves it to the kernel (a driver user not let in
    /// cannot open the file).
    pub group: Option<u32>,
}

/// How to make the folder and the file again, as the package does.
fn tmpfiles_hint() -> &'static str {
    "Make them again as the package does: sudo systemd-tmpfiles --create factoryctl.conf (it \
     makes /run/factoryctl-drivers 1770 root:factoryctl-drivers and server.lock in it 0660 \
     root:factoryctl-drivers)."
}

/// The holder's name, as written: a build name, or `None`.
fn read_holder(f: &File) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let mut r = f;
    std::io::Seek::seek(&mut r, std::io::SeekFrom::Start(0)).ok()?;
    r.take(MAX_HOLDER).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let name = text.strip_suffix('\n').unwrap_or(&text);
    crate::config::valid_name(name).then(|| name.to_string())
}

impl ServerLock {
    /// Takes the server lock at `path` (root's, as in production) for `build`.
    pub fn acquire_at(path: &Path, build: &str) -> Result<ServerLock, ServerLockError> {
        ServerLockAt {
            path,
            owner: 0,
            group: None,
        }
        .acquire(build)
    }

    /// The build holding the server lock at `path` (root's, as in production): its name, or `?`
    /// when the name in the file is not a build name. `None` while nobody holds it, and when it
    /// cannot be read or is not as the package makes it.
    pub fn holder_at(path: &Path) -> Option<String> {
        ServerLockAt {
            path,
            owner: 0,
            group: None,
        }
        .probe()
        .ok()
        .flatten()
    }
}

impl ServerLockAt<'_> {
    /// The installed server lock, root's.
    pub fn installed() -> ServerLockAt<'static> {
        ServerLockAt {
            path: Path::new(SERVER_LOCK),
            owner: 0,
            group: None,
        }
    }

    fn unusable(&self, what: &str) -> String {
        format!(
            "The server lock {} {what}. {}",
            self.path.display(),
            tmpfiles_hint()
        )
    }

    /// Permission denied: most often a user not (yet) in the group the package makes for the
    /// drivers, so making the file again would not help.
    fn denied(&self, e: &std::io::Error) -> String {
        let uid = nix::unistd::getuid();
        format!(
            "The server lock {} cannot be opened: {e}. The driver user must be in the group \
             factoryctl-drivers (`sudo usermod -aG factoryctl-drivers <driver>`) and must log in \
             again after being added, since its running processes, its user manager included, \
             keep their old groups (`sudo systemctl restart user@{uid}.service`). If it is in \
             the group already, check the file with `factoryctl doctor`.",
            self.path.display()
        )
    }

    /// What an open refused with permission denied says: the group's modes, when the file is
    /// there without them (the user that runs as the driver never gets as far as `check_file`),
    /// else [`Self::denied`].
    fn refused(&self, e: &std::io::Error) -> String {
        use std::os::unix::fs::MetadataExt;
        match std::fs::symlink_metadata(self.path) {
            Ok(m) if m.is_file() && m.mode() & 0o060 != 0o060 => {
                self.unusable("is not readable and writable by its group")
            }
            _ => self.denied(e),
        }
    }

    /// The folder: a real folder (not a link), `owner`'s, sticky, the group's in full (a driver
    /// reaches the file through it), nothing for others, and the group when given.
    fn check_folder(&self) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let Some(dir) = self.path.parent() else {
            return Err(self.unusable("has no folder"));
        };
        let shown = dir.display();
        let m = std::fs::symlink_metadata(dir)
            .map_err(|e| self.unusable(&format!("cannot be used: its folder {shown}: {e}")))?;
        let wrong =
            |what: &str| self.unusable(&format!("cannot be used: its folder {shown} {what}"));
        if m.file_type().is_symlink() {
            return Err(wrong("is a link"));
        }
        if !m.is_dir() {
            return Err(wrong("is not a folder"));
        }
        if m.uid() != self.owner {
            return Err(wrong(&format!("belongs to user id {}, not root", m.uid())));
        }
        if let Some(g) = self.group
            && m.gid() != g
        {
            return Err(wrong(&format!(
                "has the group id {}, not factoryctl-drivers",
                m.gid()
            )));
        }
        if m.mode() & 0o1000 == 0 {
            return Err(wrong(
                "lacks the sticky bit, so any driver could remove another's file",
            ));
        }
        if m.mode() & 0o070 != 0o070 {
            return Err(wrong("is not usable by its group"));
        }
        if m.mode() & 0o007 != 0 {
            return Err(wrong("is open to others"));
        }
        Ok(())
    }

    /// The file, opened: a plain file, `owner`'s, readable and writable by its group (a driver
    /// opens it so), nothing for others, and the group when given.
    fn check_file(&self, f: &File) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let m = f
            .metadata()
            .map_err(|e| self.unusable(&format!("cannot be read: {e}")))?;
        if !m.is_file() {
            return Err(self.unusable("is not a plain file"));
        }
        if m.uid() != self.owner {
            return Err(self.unusable(&format!("belongs to user id {}, not root", m.uid())));
        }
        if let Some(g) = self.group
            && m.gid() != g
        {
            return Err(self.unusable(&format!(
                "has the group id {}, not factoryctl-drivers",
                m.gid()
            )));
        }
        if m.mode() & 0o060 != 0o060 {
            return Err(self.unusable("is not readable and writable by its group"));
        }
        if m.mode() & 0o007 != 0 {
            return Err(self.unusable("is open to others"));
        }
        Ok(())
    }

    /// Opens the file without creating it, without following a link and without blocking (a
    /// FIFO in its place), then checks it and its folder.
    fn open(&self, write: bool) -> Result<File, String> {
        self.check_folder()?;
        let f = OpenOptions::new()
            .read(true)
            .write(write)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(self.path)
            .map_err(|e| match e.raw_os_error() {
                Some(nix::libc::ENOENT) => self.unusable("does not exist"),
                Some(nix::libc::ELOOP) => self.unusable("is a link"),
                Some(nix::libc::ENXIO) => self.unusable("is not a plain file"),
                Some(nix::libc::EACCES) => self.refused(&e),
                _ => self.unusable(&format!("cannot be opened: {e}")),
            })?;
        self.check_file(&f)?;
        Ok(f)
    }

    /// The file's device and inode, through the same checks as a take: how the kernel names it
    /// in `/proc/locks` (the root step's [`holder_uid`]). Takes no lock.
    pub fn identity(&self) -> Result<(u64, u64), String> {
        use std::os::unix::fs::MetadataExt;
        let f = self.open(false)?;
        let m = f
            .metadata()
            .map_err(|e| self.unusable(&format!("cannot be read: {e}")))?;
        Ok((m.dev(), m.ino()))
    }

    /// Whether the folder and the file are as the package makes them (`doctor`): what is wrong,
    /// otherwise. Takes no lock.
    pub fn check(&self) -> Result<(), String> {
        self.open(false).map(drop)
    }

    /// Takes the lock for `build`, trying a held one again [`SERVER_RETRIES`] times
    /// [`SERVER_RETRY_GAP`] apart, then writes `build` in it (for display only).
    pub fn acquire(&self, build: &str) -> Result<ServerLock, ServerLockError> {
        let mut f = self.open(true).map_err(ServerLockError::Unusable)?;
        let mut tries = 0;
        loop {
            match Flock::lock(f, FlockArg::LockExclusiveNonblock) {
                Ok(lock) => {
                    // The name is for display only: a failure to write it leaves the old one,
                    // which a reader shows (or `?`), and the lock is held all the same.
                    let _ = lock.set_len(0).and_then(|()| {
                        std::os::unix::fs::FileExt::write_all_at(&*lock, build.as_bytes(), 0)
                    });
                    return Ok(ServerLock { _lock: lock });
                }
                Err((back, Errno::EWOULDBLOCK)) if tries < SERVER_RETRIES => {
                    tries += 1;
                    f = back;
                    std::thread::sleep(SERVER_RETRY_GAP);
                }
                Err((back, Errno::EWOULDBLOCK)) => {
                    return Err(ServerLockError::Held(Held {
                        build: read_holder(&back),
                    }));
                }
                Err((_, e)) => {
                    return Err(ServerLockError::Unusable(
                        self.unusable(&format!("cannot be locked: {e}")),
                    ));
                }
            }
        }
    }

    /// Who holds the lock: `Ok(None)` while nobody does (a name left by a build that ended is
    /// stale), else the holder's name, or `?` when it is not a build name. Holds the lock for a
    /// moment when it is free. `Err` when the folder or the file is not as the package makes
    /// them, or cannot be read.
    pub fn probe(&self) -> Result<Option<String>, String> {
        let f = self.open(false)?;
        match Flock::lock(f, FlockArg::LockExclusiveNonblock) {
            Ok(_released_on_drop) => Ok(None),
            Err((back, Errno::EWOULDBLOCK)) => {
                Ok(Some(read_holder(&back).unwrap_or_else(|| "?".to_string())))
            }
            Err((_, e)) => Err(self.unusable(&format!("cannot be locked: {e}"))),
        }
    }
}

/// The pid holding the lock `run` takes (an exclusive `FLOCK`, access `WRITE`) on the file with
/// device `major`:`minor` and inode `ino`, read from the text of `/proc/locks` (proc(5) and the
/// kernel's fs/locks.c: `<n>: [-> ]<kind> <mode> <access> <pid> <major>:<minor>:<inode> <start>
/// <end>`, major and minor in hex, the inode in decimal; `<pid> <none>:0` for a lock with no
/// inode; an OFD lock's pid is -1). `Ok(None)` when no holder of that lock names the file.
///
/// Lines for other files are never refused, whatever else they hold; waiters (`->`) and other
/// kinds of lock on the file are not holders. Refused (`Err`), so that the caller refuses too: a
/// line too broken to tell whether it is the file's, an entry of the file's that cannot be read,
/// more than one holder, and a holder's pid of 0 or less (not visible from here).
pub fn lock_holder_pid(
    locks: &str,
    major: u64,
    minor: u64,
    ino: u64,
) -> Result<Option<u32>, String> {
    let hex = |t: &str| {
        (!t.is_empty() && t.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u64::from_str_radix(t, 16).ok())
            .flatten()
    };
    let dec = |t: &str| {
        (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
            .then(|| t.parse::<u64>().ok())
            .flatten()
    };
    let mut found: Option<u32> = None;
    for line in locks.lines() {
        let bad = || format!("/proc/locks has a line that cannot be read: {line:?}");
        let words: Vec<&str> = line.split_whitespace().collect();
        let (Some(index), rest) = (words.first(), words.get(1..).unwrap_or_default()) else {
            return Err(bad());
        };
        if index.strip_suffix(':').and_then(dec).is_none() {
            return Err(bad());
        }
        // A waiter, not a holder, whatever its file.
        if rest.first() == Some(&"->") {
            continue;
        }
        // kind, mode, access, pid, then the device and inode
        let [kind, _mode, access, pid, file, ..] = rest else {
            return Err(bad());
        };
        if file.starts_with("<none>") {
            continue;
        }
        let parts: Vec<&str> = file.split(':').collect();
        let [maj, min, inode] = parts[..] else {
            return Err(bad());
        };
        let (Some(maj), Some(min), Some(inode)) = (hex(maj), hex(min), dec(inode)) else {
            return Err(bad());
        };
        if (maj, min, inode) != (major, minor, ino) || *kind != "FLOCK" || *access != "WRITE" {
            continue;
        }
        let pid: i64 = pid.parse().map_err(|_| bad())?;
        let pid = u32::try_from(pid).ok().filter(|p| *p > 0).ok_or_else(|| {
            format!("/proc/locks names the server lock's holder as pid {pid}: not visible here")
        })?;
        if found.is_some() {
            return Err("/proc/locks has more than one holder of the server lock".into());
        }
        found = Some(pid);
    }
    Ok(found)
}

/// The user id in a process's status text (`/proc/<pid>/status`): its one `Uid:` line, whose
/// real, effective, saved and file-system ids must agree.
pub fn uid_of_status(status: &str) -> Result<u32, String> {
    let mut lines = status.lines().filter_map(|l| l.strip_prefix("Uid:"));
    let (Some(line), None) = (lines.next(), lines.next()) else {
        return Err("the process's status has not exactly one Uid line".into());
    };
    let ids: Vec<u32> = line
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .map_err(|_| format!("the process's Uid line cannot be read: {line:?}"))?;
    match ids[..] {
        [real, effective, saved, fs] if [effective, saved, fs].iter().all(|i| *i == real) => {
            Ok(real)
        }
        _ => Err(format!(
            "the process's user ids differ or are missing: {line:?}"
        )),
    }
}

/// The user id of the process holding a lock on the file with device `dev` and inode `ino`, by
/// the kernel's word (`/proc/locks`, then `/proc/<pid>/status`): `Ok(None)` while nobody holds
/// it. Anything that cannot be read or told is an `Err`.
pub fn holder_uid(dev: u64, ino: u64) -> Result<Option<u32>, String> {
    let locks = std::fs::read_to_string("/proc/locks")
        .map_err(|e| format!("/proc/locks cannot be read: {e}"))?;
    let major = nix::sys::stat::major(dev);
    let minor = nix::sys::stat::minor(dev);
    let Some(pid) = lock_holder_pid(&locks, major, minor, ino)? else {
        return Ok(None);
    };
    let path = format!("/proc/{pid}/status");
    let status = std::fs::read_to_string(&path)
        .map_err(|e| format!("{path} (the server lock's holder) cannot be read: {e}"))?;
    uid_of_status(&status).map(Some)
}

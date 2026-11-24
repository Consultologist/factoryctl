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
    _lock: Flock<File>,
}

/// `/run/user/<uid>/factoryctl`, where a driver user's locks live.
pub fn dir_for(uid: u32) -> PathBuf {
    PathBuf::from(format!("/run/user/{uid}/factoryctl"))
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
            Ok(lock) => Ok(RunLock { _lock: lock }),
            Err((_, Errno::EWOULDBLOCK)) => Err(StateError::Locked { file: path }),
            Err((_, e)) => Err(StateError::io(&path, e.into())),
        }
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

//! The driver's state under `<state>/<build>/`. A session (the build user) cannot write here.
//! Every write is atomic; a state file that cannot be read stops the driver, it never reads as empty.

pub mod after;
pub mod comments;
pub mod counts;
pub mod lock;
pub mod plans;
pub mod prune;
pub mod status;
pub mod stop;
pub mod usage;

pub use counts::{Counts, Start};
pub use lock::RunLock;
pub use plans::{AreaPlans, PlansRecord};
pub use status::{DriverStatus, Mode};
pub use stop::{Stop, StopMode, clear_stop, read_stop, write_stop};
pub use usage::{SessionUsage, Totals, Usage, UsageRecord};

use crate::config::BuildConfig;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("{}: {source}", file.display())]
    Io { file: PathBuf, source: io::Error },
    #[error("{}: {reason}", file.display())]
    Corrupt { file: PathBuf, reason: String },
    #[error("{}: another driver of this build holds the lock", file.display())]
    Locked { file: PathBuf },
}

impl StateError {
    pub(crate) fn io(file: &Path, source: io::Error) -> StateError {
        StateError::Io {
            file: file.to_path_buf(),
            source,
        }
    }
    pub(crate) fn corrupt(file: &Path, reason: impl Into<String>) -> StateError {
        StateError::Corrupt {
            file: file.to_path_buf(),
            reason: reason.into(),
        }
    }
}

/// The paths of one build's state folder.
#[derive(Debug, Clone)]
pub struct StatePaths {
    pub dir: PathBuf,
}

impl StatePaths {
    pub fn for_build(cfg: &BuildConfig) -> StatePaths {
        StatePaths {
            dir: cfg.state.join(&cfg.name),
        }
    }
    pub fn driver_log(&self) -> PathBuf {
        self.dir.join("driver.log")
    }
    pub fn logs(&self) -> PathBuf {
        self.dir.join("logs")
    }
    pub fn stop(&self) -> PathBuf {
        self.dir.join("stop")
    }
    pub fn counts(&self) -> PathBuf {
        self.dir.join("sessions.toml")
    }
    pub fn status(&self) -> PathBuf {
        self.dir.join("driver.json")
    }
    /// The staged copy of the template, before `accept config` installs it.
    pub fn home_next(&self) -> PathBuf {
        self.dir.join("home-next")
    }
    pub fn accept_config(&self) -> PathBuf {
        self.dir.join("accept-config")
    }
    /// The owner's comments as last seen (0.2.0, Task 14).
    pub fn comments(&self) -> PathBuf {
        self.dir.join("comments.json")
    }
    /// The approved plans each area's sessions were given (0.3.0, #63).
    pub fn plans(&self) -> PathBuf {
        self.dir.join("plans.json")
    }
    /// Each session's tokens and cost (0.3.0, #82): beside `sessions.toml`, never in `logs/`, so
    /// no clean-up of the logs removes it.
    pub fn usage(&self) -> PathBuf {
        self.dir.join("usage.json")
    }
    /// What the step after a session needs (0.2.0, Task 14).
    pub fn after_session(&self) -> PathBuf {
        self.dir.join("after-session.json")
    }

    /// `logs/area-<area>-<YYYYMMDDTHHMMSSZ>.jsonl`
    pub fn session_log(&self, area: &str, started: OffsetDateTime) -> PathBuf {
        self.logs()
            .join(format!("area-{area}-{}.jsonl", stamp(started)))
    }

    /// The session logs, oldest first, each with the start time its name holds: this area's, or
    /// every area's (`None`). Files whose names do not hold a start time are not listed. A
    /// missing `logs/` folder is no logs; a folder that cannot be read is an error, never "none".
    pub fn session_logs(&self, area: Option<&str>) -> io::Result<Vec<(OffsetDateTime, PathBuf)>> {
        let entries = match std::fs::read_dir(self.logs()) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(rest) = name
                .strip_prefix("area-")
                .and_then(|r| r.strip_suffix(".jsonl"))
            else {
                continue;
            };
            let Some((id, ts)) = rest.rsplit_once('-') else {
                continue;
            };
            if area.is_some_and(|a| a != id) {
                continue;
            }
            let Some(t) = parse_stamp(ts) else { continue };
            found.push((t, entry.path()));
        }
        found.sort();
        Ok(found)
    }

    /// Creates `<state>/<build>/` and `logs/`, mode `0700`.
    pub fn ensure(&self) -> io::Result<()> {
        for d in [&self.dir, &self.logs()] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(d)?;
        }
        Ok(())
    }
}

fn stamp(t: OffsetDateTime) -> String {
    let t = t.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

fn parse_stamp(s: &str) -> Option<OffsetDateTime> {
    let b = s.as_bytes();
    if b.len() != 16 || b[8] != b'T' || b[15] != b'Z' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let part = s.get(r)?;
        if part.bytes().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let month = time::Month::try_from(u8::try_from(num(4..6)?).ok()?).ok()?;
    let date = time::Date::from_calendar_date(
        i32::try_from(num(0..4)?).ok()?,
        month,
        u8::try_from(num(6..8)?).ok()?,
    )
    .ok()?;
    let t = time::Time::from_hms(
        u8::try_from(num(9..11)?).ok()?,
        u8::try_from(num(11..13)?).ok()?,
        u8::try_from(num(13..15)?).ok()?,
    )
    .ok()?;
    Some(time::PrimitiveDateTime::new(date, t).assume_utc())
}

/// Writes `<name>.tmp-<pid>` in the same folder, syncs it, renames it over `path`, syncs the folder.
/// No temporary file is left on success or on error.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?
        .to_os_string();
    name.push(format!(".tmp-{}", std::process::id()));
    let tmp = path.with_file_name(name);
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        // The rename itself is made durable by syncing the folder.
        match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => std::fs::File::open(p)?.sync_all(),
            _ => std::fs::File::open(".")?.sync_all(),
        }
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// 16 bytes from `/dev/urandom`, as 32 lowercase hex characters: a nonce, or a name no one can
/// have taken before.
pub fn random_hex() -> io::Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The most bytes `read_accept_request` reads of the accept request.
const ACCEPT_REQUEST_BYTES: u64 = 256;

/// Is `s` a nonce: 32 lowercase hex characters (16 bytes)?
pub fn is_nonce(s: &str) -> bool {
    is_lower_hex(s, 32)
}

/// Is `s` exactly `len` lowercase hex characters?
fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `accept config`'s request: its nonce, and the hash of the staged copy it accepts, if any
/// ([`crate::fingerprint::content_hash`] of the copy's [`crate::fingerprint::normalised`]
/// fingerprint, 64 lowercase hex characters).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptRequest {
    pub nonce: String,
    pub staged: Option<String>,
}

/// The accept request at `path`, as `accept config` writes it: the line `nonce <32 lowercase
/// hex>`, then optionally the line `staged <64 lowercase hex>`, each ending in `\n`, nothing
/// else. No file is `None`. A link (never followed), anything but a regular file (never read, so
/// a FIFO cannot hang), more than 256 bytes or any other content is an `Err` naming the file.
pub fn read_accept_request(path: &Path) -> Result<Option<AcceptRequest>, String> {
    use nix::fcntl::OFlag;
    use std::io::Read;
    let err = |why: String| format!("the accept request {}: {why}", path.display());
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(e.to_string())),
    };
    let meta = file.metadata().map_err(|e| err(e.to_string()))?;
    if !meta.is_file() {
        return Err(err("not a regular file".into()));
    }
    let mut bytes = Vec::new();
    file.take(ACCEPT_REQUEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| err(e.to_string()))?;
    if bytes.len() as u64 > ACCEPT_REQUEST_BYTES {
        return Err(err(format!("more than {ACCEPT_REQUEST_BYTES} bytes")));
    }
    parse_accept_request(&bytes)
        .ok_or_else(|| {
            err(
                "it does not hold the line `nonce <32 lowercase hex>`, then optionally the line \
             `staged <64 lowercase hex>`, and nothing else"
                    .into(),
            )
        })
        .map(Some)
}

fn parse_accept_request(bytes: &[u8]) -> Option<AcceptRequest> {
    let text = std::str::from_utf8(bytes).ok()?.strip_suffix('\n')?;
    let mut lines = text.split('\n');
    let nonce = lines
        .next()?
        .strip_prefix("nonce ")
        .filter(|n| is_nonce(n))?;
    let staged = match lines.next() {
        None => None,
        Some(line) => Some(
            line.strip_prefix("staged ")
                .filter(|h| is_lower_hex(h, 64))?
                .to_string(),
        ),
    };
    if lines.next().is_some() {
        return None;
    }
    Some(AcceptRequest {
        nonce: nonce.to_string(),
        staged,
    })
}

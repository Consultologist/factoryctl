//! Old session logs (0.3.0, #94): which go, by age or by size, and their removal.
//!
//! A session log goes once it is older than `[logs] keep_days`, or, oldest first, when the build's
//! session logs pass `max_megabytes`, whichever is reached first. `0` for either keeps none once the
//! whole build is finished, every area in `ids` built; until then `0` deletes nothing and the other
//! limit applies. The logs of an area that is in `ids` and not built are never deleted; an area no
//! longer in `ids` follows the limits as a built one does. `driver.log`, `usage.json` and
//! `sessions.toml` are never candidates: only names factoryctl gives a session log, plain files
//! directly in `logs/`, are listed or removed, and no link is followed.

use super::{StatePaths, parse_stamp, stamp};
use crate::config::tool::ToolConfig;
use nix::fcntl::AtFlags;
use nix::sys::stat::{SFlag, fstatat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use time::{Duration, OffsetDateTime};

/// A megabyte of `max_megabytes`: 1024², as journald reads `M`.
pub const MIB: u64 = 1024 * 1024;

/// One session log: its area, the start time its name holds, where it is and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFile {
    pub area: String,
    pub started: OffsetDateTime,
    pub path: PathBuf,
    pub bytes: u64,
}

/// The area and start time of a name factoryctl gives a session log,
/// `area-<area>-<YYYYMMDDTHHMMSSZ>.jsonl`, the area a valid area id and the time written exactly
/// as factoryctl writes it; `None` for any other name.
pub fn log_name(name: &str) -> Option<(String, OffsetDateTime)> {
    let rest = name.strip_prefix("area-")?.strip_suffix(".jsonl")?;
    let (id, ts) = rest.rsplit_once('-')?;
    crate::config::check_area_id(id).ok()?;
    let t = parse_stamp(ts)?;
    (stamp(t) == ts).then(|| (id.to_string(), t))
}

/// The build's session logs, oldest first: each name factoryctl gives a session log, directly in
/// `logs/`, that is a plain file (`lstat`: a link, a folder or a pipe is never listed). No `logs/`
/// folder is no logs; one that cannot be read is an error, never "none".
pub fn log_files(paths: &StatePaths) -> io::Result<Vec<LogFile>> {
    let mut found = Vec::new();
    for (_, path) in paths.session_logs(None)? {
        let Some((area, started)) = path.file_name().and_then(|n| n.to_str()).and_then(log_name)
        else {
            continue;
        };
        let m = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        };
        if !m.file_type().is_file() {
            continue;
        }
        found.push(LogFile {
            area,
            started,
            path,
            bytes: m.len(),
        });
    }
    found.sort_by(|a, b| (a.started, &a.path).cmp(&(b.started, &b.path)));
    Ok(found)
}

/// `driver.log`'s size, which counts toward the size limit (ruling R20): 0 when there is none, or
/// it is not a plain file (`lstat`: a link is never followed). One that cannot be read is an error.
pub fn driver_log_bytes(paths: &StatePaths) -> io::Result<u64> {
    let p = paths.driver_log();
    match std::fs::symlink_metadata(&p) {
        Ok(m) if m.file_type().is_file() => Ok(m.len()),
        Ok(_) => Ok(0),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(io::Error::new(e.kind(), format!("{}: {e}", p.display()))),
    }
}

/// The logs that go now, oldest first; it touches no disk. `driver_log` is `driver.log`'s size: it
/// counts toward the size limit's total (ruling R20), though `driver.log` is never deleted. `ids` are the config's areas, `built`
/// those known built (a name not in `ids` changes nothing), `finished` whether every area in `ids`
/// is built. The logs of an area in `ids` and not in `built` never go; the others go once older
/// than `keep_days`, then, oldest first, while the logs left (all of them, those kept included)
/// and `driver.log` pass `max_megabytes`, stopping as soon as they fit. `0` for either: every log that may go, once
/// `finished`; until then nothing by that limit.
pub fn to_delete(
    logs: &[LogFile],
    driver_log: u64,
    ids: &[String],
    built: &BTreeSet<String>,
    finished: bool,
    cfg: &ToolConfig,
    now: OffsetDateTime,
) -> Vec<PathBuf> {
    let limits = cfg.logs;
    let may_go = |l: &LogFile| !ids.contains(&l.area) || built.contains(&l.area);
    let mut sorted: Vec<&LogFile> = logs.iter().collect();
    sorted.sort_by(|a, b| (a.started, &a.path).cmp(&(b.started, &b.path)));
    if finished && (limits.keep_days == Some(0) || limits.max_megabytes == Some(0)) {
        return sorted
            .into_iter()
            .filter(|l| may_go(l))
            .map(|l| l.path.clone())
            .collect();
    }
    let mut gone = vec![false; sorted.len()];
    if let Some(days) = limits.keep_days.filter(|d| *d > 0) {
        let cutoff = now - Duration::days(i64::from(days));
        for (g, l) in gone.iter_mut().zip(&sorted) {
            if may_go(l) && l.started < cutoff {
                *g = true;
            }
        }
    }
    if let Some(mb) = limits.max_megabytes.filter(|m| *m > 0) {
        let limit = u64::from(mb).saturating_mul(MIB);
        let mut total = sorted
            .iter()
            .zip(&gone)
            .filter(|(_, g)| !**g)
            .fold(driver_log, |t, (l, _)| t.saturating_add(l.bytes));
        for (g, l) in gone.iter_mut().zip(&sorted) {
            if total <= limit {
                break;
            }
            if !*g && may_go(l) {
                *g = true;
                total = total.saturating_sub(l.bytes);
            }
        }
    }
    sorted
        .into_iter()
        .zip(gone)
        .filter(|(_, g)| *g)
        .map(|(l, _)| l.path.clone())
        .collect()
}

/// The logs of the areas not in `ids`, oldest first: `delete logs unlisted` deletes them at once.
pub fn unlisted(logs: &[LogFile], ids: &[String]) -> Vec<PathBuf> {
    let mut sorted: Vec<&LogFile> = logs.iter().filter(|l| !ids.contains(&l.area)).collect();
    sorted.sort_by(|a, b| (a.started, &a.path).cmp(&(b.started, &b.path)));
    sorted.into_iter().map(|l| l.path.clone()).collect()
}

/// What a removal did: the files deleted and their bytes, and each file it did not delete with why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removed {
    pub files: u64,
    pub bytes: u64,
    pub failed: Vec<(PathBuf, String)>,
}

impl Removed {
    /// The files not deleted, in words for an event's detail or a message: empty when none.
    pub fn failed_text(&self) -> String {
        if self.failed.is_empty() {
            return String::new();
        }
        let named: Vec<String> = self
            .failed
            .iter()
            .take(MAX_NAMED)
            .map(|(p, why)| {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                format!("{} ({why})", crate::service::shown(&name))
            })
            .collect();
        let more = self.failed.len().saturating_sub(MAX_NAMED);
        let more = if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        };
        format!(
            "{} could not be deleted: {}{more}",
            count_text(self.failed.len() as u64, "file"),
            named.join(", ")
        )
    }
}

/// The most files a failure's text names.
const MAX_NAMED: usize = 20;

/// Deletes each of `files` that is directly in `logs_dir`, has a name factoryctl gives a session
/// log, and is a plain file, through the folder opened once without following a link (`unlinkat`,
/// `fstatat` with `AT_SYMLINK_NOFOLLOW`): a link is never followed and never deleted. A file it
/// cannot delete is named in `failed`, and the others are still deleted.
pub fn remove(logs_dir: &Path, files: &[PathBuf]) -> Removed {
    let mut done = Removed::default();
    let dir = match crate::fingerprint::open_source(logs_dir) {
        Ok(fd) => fd,
        Err(e) => {
            let why = format!(
                "the folder {} cannot be opened as a folder (a link is never followed): {e}",
                logs_dir.display()
            );
            done.failed = files.iter().map(|f| (f.clone(), why.clone())).collect();
            return done;
        }
    };
    for f in files {
        let mut fail = |why: String| done.failed.push((f.clone(), why));
        if f.parent() != Some(logs_dir) {
            fail(format!("not directly in {}", logs_dir.display()));
            continue;
        }
        let Some(name) = f.file_name().and_then(|n| n.to_str()) else {
            fail("not a name factoryctl gives a session log".into());
            continue;
        };
        if log_name(name).is_none() {
            fail("not a name factoryctl gives a session log".into());
            continue;
        }
        let size = match fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(st) if SFlag::from_bits_truncate(st.st_mode) & SFlag::S_IFMT == SFlag::S_IFREG => {
                u64::try_from(st.st_size).unwrap_or(0)
            }
            Ok(_) => {
                fail("not a plain file (a link is never followed)".into());
                continue;
            }
            Err(e) => {
                fail(e.to_string());
                continue;
            }
        };
        match unlinkat(&dir, name, UnlinkatFlags::NoRemoveDir) {
            Ok(()) => {
                done.files += 1;
                done.bytes = done.bytes.saturating_add(size);
            }
            Err(e) => fail(e.to_string()),
        }
    }
    done
}

/// `<n> <what>`, with an `s` unless `n` is 1.
pub fn count_text(n: u64, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// A size in words: bytes under 1 KiB, else KiB, MiB or GiB with one decimal.
pub fn size_text(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const GIB: u64 = 1024 * MIB;
    let one = |unit: u64, name: &str| {
        let tenths = bytes.saturating_mul(10) / unit;
        format!("{}.{} {name}", tenths / 10, tenths % 10)
    };
    if bytes < KIB {
        count_text(bytes, "byte")
    } else if bytes < MIB {
        one(KIB, "KiB")
    } else if bytes < GIB {
        one(MIB, "MiB")
    } else {
        one(GIB, "GiB")
    }
}

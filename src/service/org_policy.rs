//! The `organisation policy` row of the build user's `doctor` (0.2.0, Task 7; decision 19, the
//! owner's option A of 2026-12-02): the sessions' Claude account brings no organisation policy.
//!
//! By Claude Code's docs (read 2026-12-02), a Team or Enterprise organisation's server-managed
//! settings outrank the managed settings file, and a session authenticated with an OAuth token in
//! `CLAUDE_CODE_OAUTH_TOKEN` fetches them. `claude doctor`'s "Managed settings (remote)" line
//! cannot be relied on: with a Max account's token, Claude Code 2.1.330 printed `checking…
//! (fetch in progress; re-run in a moment)` on every one-shot run, though its fetch had by then
//! written `~/.claude/remote-settings.json` (`{}`) and `~/.claude/remote-settings.json.synced-at`
//! (milliseconds since the epoch), about a second after start. So the row reads those two files,
//! never the line: it passes only when, in the doctor's own fresh home, neither file was there
//! before `claude doctor` ran, and afterwards the settings are exactly an empty JSON object and
//! the time is from just before the run to a minute after it. Nothing of either file is ever
//! printed beyond "an empty object" or "not an empty object".

use nix::fcntl::OFlag;
use nix::sys::stat::{SFlag, fstat};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// The file Claude Code's fetch writes the organisation's settings to, under the home.
pub const REMOTE_SETTINGS: &str = ".claude/remote-settings.json";
/// The file Claude Code's fetch writes its time to (milliseconds since the epoch).
pub const REMOTE_SYNCED_AT: &str = ".claude/remote-settings.json.synced-at";

/// The most bytes read of either file; a larger one fails.
pub const MAX_FILE: u64 = 64 * 1024;

/// How far before the moment `claude doctor` was started the time may be (the clock's
/// granularity), in milliseconds.
pub const SLACK_BEFORE_MS: u128 = 1_000;
/// How far after the check the time may be, in milliseconds.
pub const SLACK_AFTER_MS: u128 = 60_000;

/// What the check found, apart from a pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// The row fails: what was found (never a file's content).
    Fails(String),
    /// Nothing can be told (a file that cannot be looked at).
    CannotCheck(String),
    /// `claude doctor` ran but neither file was written (nor `~/.claude`): the fetch did not
    /// happen (no network, or the service did not answer). `unclear`, never a pass (Task 7's fix
    /// round 1: an outage is waited out as Task 15 waits, not a stop).
    NothingWritten,
}

/// The one wording for a path that cannot be looked at: `~/<rel> cannot be checked: <why>`.
fn cannot_check(rel: &str, e: &dyn std::fmt::Display) -> String {
    format!("~/{rel} cannot be checked: {e}")
}

/// Neither file is in `home` before `claude doctor` runs.
pub fn absent_before(home: &Path) -> Result<(), Finding> {
    for rel in [REMOTE_SETTINGS, REMOTE_SYNCED_AT] {
        match fs::symlink_metadata(home.join(rel)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(Finding::Fails(format!(
                    "~/{rel} was there before claude doctor ran"
                )));
            }
            Err(e) => {
                return Err(Finding::CannotCheck(cannot_check(rel, &e)));
            }
        }
    }
    Ok(())
}

/// `rel` under `home`, read whole: a regular file (never through a link, never blocking), at
/// most [`MAX_FILE`] bytes.
fn read_bounded(home: &Path, rel: &str) -> Result<Vec<u8>, Finding> {
    let path = home.join(rel);
    let fails = |what: &str| Finding::Fails(format!("~/{rel} {what}"));
    let unreadable = |e: &dyn std::fmt::Display| Finding::Fails(cannot_check(rel, e));
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(fails("is missing")),
        Err(e) => return Err(unreadable(&e)),
        Ok(m) if m.file_type().is_symlink() => return Err(fails("is a link")),
        Ok(m) if !m.file_type().is_file() => return Err(fails("is not a regular file")),
        Ok(_) => {}
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC).bits())
        .open(&path)
        .map_err(|e| unreadable(&e))?;
    let st = fstat(&file).map_err(|e| unreadable(&e))?;
    if SFlag::from_bits_truncate(st.st_mode & SFlag::S_IFMT.bits()) != SFlag::S_IFREG {
        return Err(fails("is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| unreadable(&e))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(fails(&format!("is larger than {} KiB", MAX_FILE / 1024)));
    }
    Ok(bytes)
}

/// The milliseconds since the epoch, now; `None` for a clock before it.
pub fn now_ms() -> Option<u128> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis())
}

/// Whether `claude doctor` wrote anything: [`Finding::NothingWritten`] when `~/.claude` is
/// missing, or is a real folder holding neither file; a `~/.claude` that is not a real folder
/// (a link) fails; a path that cannot be looked at fails, with [`cannot_check`]'s words.
pub fn written(home: &Path) -> Result<(), Finding> {
    match fs::symlink_metadata(home.join(".claude")) {
        Ok(m) if m.file_type().is_dir() => {}
        Ok(_) => {
            return Err(Finding::Fails(
                "~/.claude is not a folder (a link, or another kind of file)".to_string(),
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Finding::NothingWritten),
        Err(e) => return Err(Finding::Fails(cannot_check(".claude", &e))),
    }
    let mut any = false;
    for rel in [REMOTE_SETTINGS, REMOTE_SYNCED_AT] {
        match fs::symlink_metadata(home.join(rel)) {
            Ok(_) => any = true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(Finding::Fails(cannot_check(rel, &e))),
        }
    }
    if any {
        Ok(())
    } else {
        Err(Finding::NothingWritten)
    }
}

/// After `claude doctor` ran (started at `before_ms`; `now_ms` is now): first [`written`]; then
/// [`REMOTE_SETTINGS`] is exactly an empty JSON object (whitespace around it allowed), a regular
/// file; [`REMOTE_SYNCED_AT`] a regular file holding one decimal integer (whitespace around it
/// allowed), no earlier than [`SLACK_BEFORE_MS`] before `before_ms` and no later than
/// [`SLACK_AFTER_MS`] after `now_ms`. Only one of the two written fails.
pub fn judge_files(home: &Path, before_ms: u128, now_ms: u128) -> Result<(), Finding> {
    written(home)?;
    let settings = read_bounded(home, REMOTE_SETTINGS)?;
    match serde_json::from_slice::<serde_json::Value>(&settings) {
        Ok(serde_json::Value::Object(m)) if m.is_empty() => {}
        _ => {
            return Err(Finding::Fails(format!(
                "~/{REMOTE_SETTINGS} is not an empty object"
            )));
        }
    }
    let synced = read_bounded(home, REMOTE_SYNCED_AT)?;
    let no_time = || {
        Finding::Fails(format!(
            "~/{REMOTE_SYNCED_AT} does not hold a time in milliseconds"
        ))
    };
    let text = std::str::from_utf8(&synced).map_err(|_| no_time())?;
    let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(no_time());
    }
    let at: u128 = text.parse().map_err(|_| no_time())?;
    if at.saturating_add(SLACK_BEFORE_MS) < before_ms {
        return Err(Finding::Fails(format!(
            "~/{REMOTE_SYNCED_AT} holds a time from before claude doctor ran"
        )));
    }
    if at > now_ms.saturating_add(SLACK_AFTER_MS) {
        return Err(Finding::Fails(format!(
            "~/{REMOTE_SYNCED_AT} holds a time more than a minute ahead"
        )));
    }
    Ok(())
}

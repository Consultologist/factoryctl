//! The tool's own config, `/etc/factoryctl/factoryctl.toml` (0.3.0, #94): settings that describe
//! the server, not a build. Root's, checked as a build's config is (owner, mode, unknown keys),
//! written by `sudo factoryctl init tool`. Without a valid one `run` refuses to start, the root
//! step refuses every session and `doctor` fails, each naming that command.
//!
//! `format` is this file's own number, apart from the build config's. A limit that is not wanted
//! is left out (TOML has no `null`); no value is ever filled in.

use super::ConfigError;
use serde::Deserialize;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Where the tool's config is.
pub const TOOL_CONFIG: &str = "/etc/factoryctl/factoryctl.toml";
/// The only `format` this factoryctl reads.
pub const TOOL_FORMAT: i64 = 1;
/// The command that writes the file, named in every refusal.
pub const INIT_TOOL: &str = "sudo factoryctl init tool";
/// The smallest `[journal] max_megabytes`. journald.conf(5) of systemd 257 names no minimum.
/// To verify on the server's systemd 259, recalled from systemd's source and not read: a journal
/// file is at least 512 KiB, and an eighth of `SystemMaxUse=` by default, so 4 MiB is where an
/// eighth reaches that minimum (reference/systemd-notes.md).
pub const MIN_JOURNAL_MEGABYTES: u32 = 4;
/// Why `[journal] keep_days = 0` is refused: `MaxRetentionSec=0` turns the age limit off
/// (journald.conf(5), systemd 257).
pub const ZERO_DAYS_WHY: &str = "systemd reads an age of 0 as no limit";
/// Why `[journal] max_megabytes = 0` is refused: `SystemMaxUse=0` is a limit of nothing, not "no
/// limit" (seen on systemd 259.9 in the container test: `max 0B`; ruling R32).
pub const ZERO_MEGABYTES_WHY: &str =
    "systemd reads a size of 0 as a limit of nothing, so the journal would keep no entry";
/// The most the file may hold: it is a few lines.
const MAX_BYTES: u64 = 64 * 1024;

/// A pair of limits; either may be left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub keep_days: Option<u32>,
    pub max_megabytes: Option<u32>,
}

/// The tool's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolConfig {
    /// The session logs' limits: at least one is set; `0` means none is kept once the whole
    /// build is finished.
    pub logs: Limits,
    /// The journal namespace's limits: unset follows the server's; never `0`.
    pub journal: Limits,
    /// What an entry the journal did not keep does: stop the run (`true`) or notify the owner.
    pub stop_on_write_failure: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    format: Option<i64>,
    logs: Option<RawLogs>,
    journal: Option<RawJournal>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLogs {
    keep_days: Option<i64>,
    max_megabytes: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJournal {
    keep_days: Option<i64>,
    max_megabytes: Option<i64>,
    stop_on_write_failure: Option<bool>,
}

/// The sentence for a tool config that cannot be used: what is wrong, and the command that makes
/// a good one.
pub fn refusal(e: &ConfigError) -> String {
    format!("factoryctl's own config cannot be used: {e}. Write it with {INIT_TOOL}")
}

/// `<section> <key>` as a whole number from 0 to `u32::MAX`.
fn whole(section: &str, key: &str, v: Option<i64>) -> Result<Option<u32>, String> {
    match v {
        None => Ok(None),
        Some(n) if n < 0 => Err(format!(
            "[{section}] {key} = {n} is negative: give a whole number of 0 or more, or leave it out"
        )),
        Some(n) => u32::try_from(n).map(Some).map_err(|_| {
            format!(
                "[{section}] {key} = {n} is too large: give at most {}",
                u32::MAX
            )
        }),
    }
}

/// A parse error in words that carry nothing of the file (ruling R21): the line and column, and
/// the kind of error. toml's own text quotes the line, and its messages name the key or the value,
/// so neither is used; where they are written (an event, `driver.log`, the root step's refusal, the
/// journal, `doctor`, `run`) a value that should not have been there could be a secret.
/// The keys of the tool config, which a parse error may name.
const KEYS: [&str; 4] = [
    "format",
    "keep_days",
    "max_megabytes",
    "stop_on_write_failure",
];

fn parse_error(text: &str, e: &toml::de::Error) -> String {
    let message = e.message();
    let kind = if message.starts_with("invalid type") {
        "a value of the wrong type"
    } else if message.starts_with("invalid value") || message.starts_with("invalid length") {
        "a value that is not allowed"
    } else if message.starts_with("unknown field") || message.starts_with("unknown variant") {
        "an unknown key"
    } else if message.starts_with("missing field") {
        "a missing key"
    } else if message.contains("duplicate key") {
        "a key given twice"
    } else {
        "not valid TOML"
    };
    let before = e.span().and_then(|span| text.get(..span.start));
    let at = before
        .map(|before| {
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
            format!("line {line}, column {column}: ")
        })
        .unwrap_or_default();
    // The key a wrong value was given to, only when it is one of this file's own keys: a word of
    // factoryctl's, never one of the file's.
    let key = before
        .and_then(|b| b.rsplit('\n').next())
        .and_then(|l| l.trim_end().strip_suffix('='))
        .map(str::trim)
        .filter(|k| KEYS.contains(k))
        .map(|k| format!(" for {k}"))
        .unwrap_or_default();
    format!("{at}{kind}{key} (the line is not shown, so no value from the file is repeated)")
}

/// Check the text of a tool config. `shown` is the path named in errors.
pub fn parse_tool(text: &str, shown: &Path) -> Result<ToolConfig, ConfigError> {
    let invalid = |problem: String| ConfigError::Invalid {
        path: shown.to_path_buf(),
        problem,
    };
    let raw: Raw = toml::from_str(text).map_err(|e| ConfigError::Parse {
        path: shown.to_path_buf(),
        message: parse_error(text, &e),
    })?;
    match raw.format {
        Some(TOOL_FORMAT) => {}
        Some(n) => {
            return Err(invalid(format!(
                "format = {n} is not one this factoryctl reads: it reads format {TOOL_FORMAT}"
            )));
        }
        None => {
            return Err(invalid(format!(
                "format is missing: the file begins with format = {TOOL_FORMAT}"
            )));
        }
    }
    let Some(logs) = raw.logs else {
        return Err(invalid(
            "[logs] is missing: set keep_days, max_megabytes or both for the session logs".into(),
        ));
    };
    let logs = Limits {
        keep_days: whole("logs", "keep_days", logs.keep_days).map_err(invalid)?,
        max_megabytes: whole("logs", "max_megabytes", logs.max_megabytes).map_err(invalid)?,
    };
    if logs.keep_days.is_none() && logs.max_megabytes.is_none() {
        return Err(invalid(
            "[logs] needs at least one limit: keep_days, max_megabytes or both".into(),
        ));
    }
    let Some(journal) = raw.journal else {
        return Err(invalid(
            "[journal] is missing: it holds stop_on_write_failure, and the journal's limits".into(),
        ));
    };
    let journal_limits = Limits {
        keep_days: whole("journal", "keep_days", journal.keep_days).map_err(invalid)?,
        max_megabytes: whole("journal", "max_megabytes", journal.max_megabytes).map_err(invalid)?,
    };
    for (key, v, why) in [
        ("keep_days", journal_limits.keep_days, ZERO_DAYS_WHY),
        (
            "max_megabytes",
            journal_limits.max_megabytes,
            ZERO_MEGABYTES_WHY,
        ),
    ] {
        if v == Some(0) {
            return Err(invalid(format!(
                "[journal] {key} = 0 is refused, since {why}: give a number, or leave it out to \
                 follow the server's limit"
            )));
        }
    }
    if let Some(mb) = journal_limits.max_megabytes
        && mb < MIN_JOURNAL_MEGABYTES
    {
        return Err(invalid(format!(
            "[journal] max_megabytes = {mb} is too small for systemd to keep its journal files \
             in: give at least {MIN_JOURNAL_MEGABYTES}"
        )));
    }
    let Some(stop_on_write_failure) = journal.stop_on_write_failure else {
        return Err(invalid(
            "[journal] stop_on_write_failure is missing: true stops the run when the journal did \
             not keep an entry, false lets it run and notifies the owner"
                .into(),
        ));
    };
    Ok(ToolConfig {
        logs,
        journal: journal_limits,
        stop_on_write_failure,
    })
}

/// [`load_tool_owned`] with root as the owner: what `run`, the root step and `doctor` read.
pub fn load_tool(path: &Path) -> Result<ToolConfig, ConfigError> {
    load_tool_owned(path, 0)
}

/// Read and check the tool config at `path`: a plain file (not a link), `owner`'s and writable by
/// neither its group nor others, in a folder and a parent folder that are the same, at most
/// 64 KiB of UTF-8; then [`parse_tool`]. `owner` is 0 but in tests.
pub fn load_tool_owned(path: &Path, owner: u32) -> Result<ToolConfig, ConfigError> {
    let invalid = |problem: String| ConfigError::Invalid {
        path: path.to_path_buf(),
        problem,
    };
    let read = |source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    };
    let m = fs::symlink_metadata(path).map_err(read)?;
    if m.file_type().is_symlink() {
        return Err(invalid(
            "it is a symbolic link; it must be a plain file owned by root".into(),
        ));
    }
    // The folder and its parent: whoever could write them could put another file in its place.
    let folder = path.parent();
    let parent = folder.and_then(Path::parent);
    for f in [folder, parent].into_iter().flatten() {
        if f.as_os_str().is_empty() {
            continue;
        }
        let fm = fs::symlink_metadata(f).map_err(|source| ConfigError::Read {
            path: f.to_path_buf(),
            source,
        })?;
        root_only(f, &fm, owner, true)?;
    }
    // O_NOFOLLOW and O_NONBLOCK: a file swapped for a link or a pipe after the look above
    // neither redirects nor blocks the read; the open file is checked again.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK | nix::libc::O_CLOEXEC)
        .open(path)
        .map_err(read)?;
    let m = file.metadata().map_err(read)?;
    root_only(path, &m, owner, false)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(read)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid(format!(
            "it is larger than {} KiB, which a file of a few lines never is",
            MAX_BYTES / 1024
        )));
    }
    let text = String::from_utf8(bytes).map_err(|_| invalid("it is not UTF-8 text".into()))?;
    parse_tool(&text, path)
}

/// `p` (with metadata `m`) is a plain file (or a folder, for `folder`), `owner`'s and writable by
/// neither its group nor others.
fn root_only(p: &Path, m: &fs::Metadata, owner: u32, folder: bool) -> Result<(), ConfigError> {
    let invalid = |problem: String| ConfigError::Invalid {
        path: PathBuf::from(p),
        problem,
    };
    let shown = p.display();
    if folder && !m.is_dir() {
        return Err(invalid(
            "it is not a folder (a link is never followed): make it a folder owned by root".into(),
        ));
    }
    if !folder && !m.is_file() {
        return Err(invalid(
            "it is not a regular file: it must be a plain file owned by root".into(),
        ));
    }
    if m.uid() != owner {
        return Err(invalid(format!(
            "it is owned by uid {}, not root: whoever owns it could change factoryctl's own \
             settings. Make it root's: sudo chown root:root {shown}",
            m.uid()
        )));
    }
    if m.mode() & 0o022 != 0 {
        return Err(invalid(format!(
            "it can be written by its group or by others (mode {:04o}): sudo chmod go-w {shown}",
            m.mode() & 0o7777
        )));
    }
    Ok(())
}

/// The file's text for `cfg`, as `init tool` writes it: every value set, every limit left out
/// absent.
pub fn render_tool(cfg: &ToolConfig) -> String {
    let mut s = format!(
        "# factoryctl's own settings, written by {INIT_TOOL}.\nformat = {TOOL_FORMAT}\n\n\
         # The session logs: deleted once older than keep_days, or oldest first when a build's logs\n\
         # pass max_megabytes. 0 keeps none once the whole build is finished.\n[logs]\n"
    );
    let line = |s: &mut String, key: &str, v: Option<u32>| {
        if let Some(n) = v {
            s.push_str(&format!("{key} = {n}\n"));
        }
    };
    line(&mut s, "keep_days", cfg.logs.keep_days);
    line(&mut s, "max_megabytes", cfg.logs.max_megabytes);
    s.push_str(
        "\n# The root step's decisions, in the journal namespace factoryctl. A limit left out \
         follows the\n# server's journald.conf; the stricter of the two counts.\n[journal]\n",
    );
    line(&mut s, "keep_days", cfg.journal.keep_days);
    line(&mut s, "max_megabytes", cfg.journal.max_megabytes);
    s.push_str(&format!(
        "stop_on_write_failure = {}\n",
        cfg.stop_on_write_failure
    ));
    s
}

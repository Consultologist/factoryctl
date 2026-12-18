//! The journal namespace `factoryctl` (0.3.0, #94): the root step's decisions go there, to a
//! socket only root can write to. A namespace does not follow the server's `journald.conf`, so its
//! limits are worked out here: the stricter of the tool config's `[journal]` and the server's own,
//! read with `systemd-analyze cat-config` (drop-ins included). A limit set in one place only
//! counts. The result is `/etc/systemd/journald@factoryctl.conf`, kept on disk with a new file
//! each day, since systemd deletes whole files.
//!
//! The setting names and value forms are journald.conf(5)'s and systemd.time(7)'s, read in
//! systemd 257's man pages on the laptop; the server runs Ubuntu 26.04's systemd (to verify there:
//! a size or an age of `0` as no limit, and `cat-config`'s output).

use crate::config::tool::{INIT_TOOL, Limits, TOOL_CONFIG};
use crate::doctor::sys::Runner;
use std::path::Path;

/// The namespace's name.
pub const NAMESPACE: &str = "factoryctl";
/// The namespace's settings, which `init tool` writes.
pub const NAMESPACE_CONF: &str = "/etc/systemd/journald@factoryctl.conf";
/// Where a drop-in could change the namespace's settings (journald.conf(5)); factoryctl writes
/// none, and `doctor` fails on any.
pub const DROP_IN_DIRS: [&str; 4] = [
    "/etc/systemd/journald@factoryctl.conf.d",
    "/run/systemd/journald@factoryctl.conf.d",
    "/usr/local/lib/systemd/journald@factoryctl.conf.d",
    "/usr/lib/systemd/journald@factoryctl.conf.d",
];
/// The namespace's sockets' folder, from `systemd-journald@.socket`.
pub const SOCKET_DIR: &str = "/run/systemd/journal.factoryctl";
/// The namespace's sockets in [`SOCKET_DIR`] (`systemd-journald@.socket`, systemd 257): the
/// package's drop-in makes them `0600`, root's alone.
pub const SOCKETS: [&str; 3] = ["socket", "stdout", "dev-log"];
/// The namespace's socket unit and service.
pub const SOCKET_UNIT: &str = "systemd-journald@factoryctl.socket";
pub const SERVICE_UNIT: &str = "systemd-journald@factoryctl.service";
/// How the server's journal settings are read, its drop-ins included.
pub const CAT_CONFIG: [&str; 4] = [
    "/usr/bin/systemd-analyze",
    "--no-pager",
    "cat-config",
    "systemd/journald.conf",
];
/// A new journal file each day: an age is then right to about a day.
pub const MAX_FILE_SEC: u64 = DAY;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const DAY: u64 = 86_400;

/// The server's limits, from its `journald.conf` and drop-ins. `None`: not set, or set to no
/// limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerLimits {
    /// `SystemMaxUse=`, in bytes.
    pub max_use: Option<u64>,
    /// `MaxRetentionSec=`, in seconds.
    pub retention_secs: Option<u64>,
    /// `SystemKeepFree=`, in bytes.
    pub keep_free: Option<u64>,
}

/// The namespace's limits, as `journald@factoryctl.conf` holds them. `None`: no line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JournalLimits {
    /// `SystemMaxUse=`, in bytes.
    pub max_use: Option<u64>,
    /// `MaxRetentionSec=`, in seconds.
    pub retention_secs: Option<u64>,
    /// `SystemKeepFree=`, in bytes: the server's, the tool having none.
    pub keep_free: Option<u64>,
}

/// What the namespace's file holds, as `doctor` reads it back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamespaceSettings {
    pub storage: Option<String>,
    pub max_file_sec: Option<u64>,
    pub limits: JournalLimits,
}

/// The smaller of two limits, either of which may be unset: a limit set in one place only
/// counts.
fn smaller(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, None) => a,
        (None, b) => b,
    }
}

/// The stricter of each pair: the smaller size and the shorter age; the room kept free is the
/// server's alone.
pub fn stricter(tool: &Limits, server: &ServerLimits) -> JournalLimits {
    JournalLimits {
        max_use: smaller(
            tool.max_megabytes.map(|mb| u64::from(mb) * MIB),
            server.max_use,
        ),
        retention_secs: smaller(
            tool.keep_days.map(|d| u64::from(d) * DAY),
            server.retention_secs,
        ),
        keep_free: server.keep_free,
    }
}

/// A number with an optional fraction at the start of `s`: (whole part, fraction digits, rest).
fn number(s: &str) -> Option<(&str, &str, &str)> {
    let whole_end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let whole = &s[..whole_end];
    let rest = &s[whole_end..];
    let (frac, rest) = match rest.strip_prefix('.') {
        Some(r) => {
            let end = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
            if end == 0 {
                return None;
            }
            (&r[..end], &r[end..])
        }
        None => ("", rest),
    };
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    Some((whole, frac, rest))
}

/// `whole.frac × unit`, exactly in whole units of the result, rounded down; `None` on overflow.
fn scaled(whole: &str, frac: &str, unit: u128) -> Option<u128> {
    let w: u128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let mut total = w.checked_mul(unit)?;
    if !frac.is_empty() {
        // At most 18 digits of fraction are kept: past that they do not change a byte or a
        // microsecond.
        let frac = &frac[..frac.len().min(18)];
        let f: u128 = frac.parse().ok()?;
        let scale = 10u128.checked_pow(u32::try_from(frac.len()).ok()?)?;
        total = total.checked_add(f.checked_mul(unit)? / scale)?;
    }
    Some(total)
}

/// A size as journald reads it (journald.conf(5): bytes, or K, M, G, T, P, E for 1024, 1024², …).
/// `Ok(None)` for an empty value (the setting reset) and for `0` (no limit).
pub fn parse_size(v: &str) -> Result<Option<u64>, String> {
    let v = v.trim();
    if v.is_empty() {
        return Ok(None);
    }
    let bad = || format!("\"{v}\" is not a size (bytes, or a number with K, M, G, T, P or E)");
    let (whole, frac, rest) = number(v).ok_or_else(bad)?;
    let unit: u128 = match rest.trim_start() {
        "" | "B" => 1,
        "K" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        "T" => 1 << 40,
        "P" => 1 << 50,
        "E" => 1 << 60,
        _ => return Err(bad()),
    };
    let n = scaled(whole, frac, unit).ok_or_else(bad)?;
    let n = u64::try_from(n).map_err(|_| bad())?;
    Ok((n > 0).then_some(n))
}

/// A time span as systemd reads it (systemd.time(7)): numbers each with an optional unit, seconds
/// when none, added up. In whole seconds; `Ok(None)` for an empty value, `0` and `infinity` (no
/// limit).
pub fn parse_timespan(v: &str) -> Result<Option<u64>, String> {
    let v = v.trim();
    if v.is_empty() || v == "infinity" {
        return Ok(None);
    }
    let bad = || format!("\"{v}\" is not a time span (such as 30day, 1month or 1d 12h)");
    // In microseconds.
    const US: u128 = 1_000_000;
    let mut total: u128 = 0;
    let mut rest = v;
    while !rest.is_empty() {
        let (whole, frac, after) = number(rest).ok_or_else(bad)?;
        let after = after.trim_start();
        let unit_end = after
            .find(|c: char| !(c.is_alphabetic() || c == 'µ'))
            .unwrap_or(after.len());
        let unit: u128 = match &after[..unit_end] {
            "" | "s" | "sec" | "second" | "seconds" => US,
            "ms" | "msec" => 1_000,
            "us" | "usec" | "µs" | "μs" => 1,
            "ns" | "nsec" => 0,
            "m" | "min" | "minute" | "minutes" => 60 * US,
            "h" | "hr" | "hour" | "hours" => 3_600 * US,
            "d" | "day" | "days" => 86_400 * US,
            "w" | "week" | "weeks" => 604_800 * US,
            "M" | "month" | "months" => 2_629_800 * US,
            "y" | "year" | "years" => 31_557_600 * US,
            _ => return Err(bad()),
        };
        total = total
            .checked_add(scaled(whole, frac, unit).ok_or_else(bad)?)
            .ok_or_else(bad)?;
        rest = after[unit_end..].trim_start();
    }
    if total == 0 {
        return Ok(None);
    }
    // At least a second: a limit this short is still a limit.
    let secs = (total / US).max(1);
    u64::try_from(secs).map(Some).map_err(|_| bad())
}

/// The `[Journal]` assignments of `text` (one file, or `cat-config`'s files one after another),
/// in order: (key, value, the file named by the last `# /<path>` line before it, if any).
fn journal_assignments(text: &str) -> Vec<(String, String, String)> {
    let mut file = String::new();
    let mut in_journal = false;
    let mut found = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some(path) = l.strip_prefix("# /") {
            file = format!("/{path}");
            in_journal = false;
            continue;
        }
        if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
            continue;
        }
        if l.starts_with('[') {
            in_journal = l == "[Journal]";
            continue;
        }
        if in_journal && let Some((k, v)) = l.split_once('=') {
            found.push((k.trim().to_string(), v.trim().to_string(), file.clone()));
        }
    }
    found
}

/// The server's limits from `systemd-analyze cat-config systemd/journald.conf`'s output: the last
/// assignment of each wins, as for journald. A value that cannot be read is named, with its file.
pub fn server_limits(cat_config: &str) -> Result<ServerLimits, String> {
    let mut s = ServerLimits::default();
    for (key, value, file) in journal_assignments(cat_config) {
        let named = |e: String| {
            let from = if file.is_empty() {
                String::new()
            } else {
                format!(" in {file}")
            };
            format!("the server's journal setting {key}={value}{from} cannot be read: {e}")
        };
        match key.as_str() {
            "SystemMaxUse" => s.max_use = parse_size(&value).map_err(named)?,
            "SystemKeepFree" => s.keep_free = parse_size(&value).map_err(named)?,
            "MaxRetentionSec" => s.retention_secs = parse_timespan(&value).map_err(named)?,
            _ => {}
        }
    }
    Ok(s)
}

/// The settings `journald@factoryctl.conf`'s text holds, read back.
pub fn namespace_settings(text: &str) -> Result<NamespaceSettings, String> {
    let mut s = NamespaceSettings::default();
    for (key, value, _) in journal_assignments(text) {
        let named = |e: String| format!("{key}={value} cannot be read: {e}");
        match key.as_str() {
            "Storage" => s.storage = (!value.is_empty()).then_some(value),
            "MaxFileSec" => s.max_file_sec = parse_timespan(&value).map_err(named)?,
            "SystemMaxUse" => s.limits.max_use = parse_size(&value).map_err(named)?,
            "SystemKeepFree" => s.limits.keep_free = parse_size(&value).map_err(named)?,
            "MaxRetentionSec" => s.limits.retention_secs = parse_timespan(&value).map_err(named)?,
            _ => {}
        }
    }
    Ok(s)
}

fn size_value(n: u64) -> String {
    if n.is_multiple_of(MIB) {
        format!("{}M", n / MIB)
    } else if n.is_multiple_of(KIB) {
        format!("{}K", n / KIB)
    } else {
        n.to_string()
    }
}

fn time_value(secs: u64) -> String {
    if secs.is_multiple_of(DAY) {
        format!("{}day", secs / DAY)
    } else {
        format!("{secs}s")
    }
}

/// The text of `journald@factoryctl.conf` for `limits`: kept on disk, a new file each day, and a
/// line for each limit that is set.
pub fn render(limits: &JournalLimits) -> String {
    let mut s = format!(
        "# The journal namespace {NAMESPACE}, which holds the root step's decisions. Written by\n\
         # {INIT_TOOL}: each limit is the stricter of {TOOL_CONFIG}'s [journal]\n\
         # and the server's journald.conf. Run it again when either changes.\n\
         [Journal]\nStorage=persistent\nMaxFileSec={}\n",
        time_value(MAX_FILE_SEC)
    );
    if let Some(n) = limits.max_use {
        s.push_str(&format!("SystemMaxUse={}\n", size_value(n)));
    }
    if let Some(n) = limits.retention_secs {
        s.push_str(&format!("MaxRetentionSec={}\n", time_value(n)));
    }
    if let Some(n) = limits.keep_free {
        s.push_str(&format!("SystemKeepFree={}\n", size_value(n)));
    }
    s
}

fn size_shown(n: Option<u64>) -> String {
    match n {
        None => "none".into(),
        Some(n) if n.is_multiple_of(MIB) => format!("{} MiB", n / MIB),
        Some(n) => format!("{n} bytes"),
    }
}

fn age_shown(n: Option<u64>) -> String {
    match n {
        None => "none".into(),
        Some(n) if n.is_multiple_of(DAY) => format!("{} days", n / DAY),
        Some(n) => format!("{n} seconds"),
    }
}

/// What `init tool` shows before it writes the namespace's file: each pair and its result.
pub fn summary(tool: &Limits, server: &ServerLimits, result: &JournalLimits) -> String {
    format!(
        "The journal namespace {NAMESPACE} gets the stricter of each pair of limits:\n  \
         size: {} (factoryctl.toml: {}; the server: {})\n  \
         age: {} (factoryctl.toml: {}; the server: {})\n  \
         room kept free: {} (the server's)\n",
        size_shown(result.max_use),
        size_shown(tool.max_megabytes.map(|m| u64::from(m) * MIB)),
        size_shown(server.max_use),
        age_shown(result.retention_secs),
        age_shown(tool.keep_days.map(|d| u64::from(d) * DAY)),
        age_shown(server.retention_secs),
        size_shown(result.keep_free),
    )
}

/// The server's limits, read with [`CAT_CONFIG`] through `runner`, after the program was checked
/// (it, and every folder above it from `root`, `owner`'s and writable by no one else): one that
/// fails the check is not run. `Err` says why, with nothing read.
pub fn read_server_limits(
    runner: &dyn Runner,
    root: &Path,
    owner: u32,
) -> Result<ServerLimits, String> {
    let prog = CAT_CONFIG[0];
    let at = root.join(prog.trim_start_matches('/'));
    crate::service::home::check_tool_owned_by(&at, owner, root)
        .map_err(|why| format!("{prog} was not run: {why}"))?;
    let shown = CAT_CONFIG.join(" ");
    let ran = runner.run(&CAT_CONFIG)?;
    if ran.code != Some(0) {
        let why = ran.stderr.lines().next().unwrap_or("").trim().to_string();
        return Err(match ran.code {
            Some(c) => format!("{shown} exited {c}: {why}"),
            None => format!("{shown} was killed: {why}"),
        });
    }
    server_limits(&ran.stdout)
}

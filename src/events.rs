//! The driver's events: one JSON object per line in `<state>/<build>/driver.log`, `format` 1.
//! `log`, `events`, `status` and adapters read this file, so the shape is a public interface
//! (docs/04, "The events and their fields").

use crate::state::StatePaths;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Mutex;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason {
    Finished,
    UsageLimit,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    NoPr,
    Draft,
    Checks,
    RulingUnread,
    Changed,
    ChecksFailed,
    MergeFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerReason {
    NeedsDecision,
    WrongBranches,
    ShortFileList,
    ProtectedPath,
    LabelWithoutMerge,
    ConfigChanged,
    Tamper,
    StrayProcess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEndReason {
    Built,
    StopSession,
    StopArea,
    Owner,
    SessionsUsedUp,
    Setup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    RunStarted {
        version: String,
        from_area: String,
        areas: Vec<String>,
    },
    SessionStarted {
        area: String,
        session: u32,
        log: String,
    },
    SessionEnded {
        area: String,
        session: u32,
        exit_code: i32,
        reason: SessionEndReason,
    },
    GateWaiting {
        area: String,
        pr: Option<u64>,
        reason: WaitReason,
        detail: String,
    },
    AreaBuilt {
        area: String,
        pr: u64,
        merge_sha: String,
    },
    StoppedForOwner {
        area: String,
        pr: Option<u64>,
        reason: OwnerReason,
        detail: String,
    },
    RunEnded {
        exit_code: i32,
        reason: RunEndReason,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub format: u32,
    pub time: String,
    pub build: String,
    pub run: String,
    #[serde(flatten)]
    pub event: Event,
}

fn rfc3339(t: OffsetDateTime) -> String {
    // Formatting a valid UTC time as RFC 3339 does not fail; the fallback keeps this total.
    t.to_offset(time::UtcOffset::UTC)
        .format(&Rfc3339)
        .unwrap_or_default()
}

/// The writer of `driver.log`.
pub struct EventLog {
    file: Mutex<File>,
    build: String,
    run: String,
    last: Mutex<Option<OffsetDateTime>>,
}

impl EventLog {
    /// Opens the log for appending, creating it with mode 0600. `run` is the run's start time.
    pub fn open(paths: &StatePaths, build: &str, run: OffsetDateTime) -> io::Result<EventLog> {
        let path = paths.driver_log();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        Ok(EventLog {
            file: Mutex::new(file),
            build: build.to_string(),
            run: rfc3339(run),
            last: Mutex::new(None),
        })
    }

    pub fn write(&self, event: Event) -> io::Result<()> {
        self.write_at(OffsetDateTime::now_utc(), event)
    }

    pub fn write_at(&self, time: OffsetDateTime, event: Event) -> io::Result<()> {
        let env = Envelope {
            format: FORMAT,
            time: rfc3339(time),
            build: self.build.clone(),
            run: self.run.clone(),
            event,
        };
        let mut line = serde_json::to_string(&env).map_err(io::Error::other)?;
        line.push('\n');
        let mut file = self
            .file
            .lock()
            .map_err(|_| io::Error::other("driver log lock poisoned"))?;
        file.write_all(line.as_bytes())?;
        file.flush()?;
        if let Ok(mut last) = self.last.lock() {
            *last = Some(time);
        }
        Ok(())
    }

    /// The time of the last event this writer wrote.
    pub fn last_time(&self) -> Option<OffsetDateTime> {
        self.last.lock().ok().and_then(|l| *l)
    }
}

/// Reads the events; lines that do not parse are skipped and counted.
pub fn read_events(path: &Path) -> io::Result<(Vec<Envelope>, usize)> {
    let reader = BufReader::new(File::open(path)?);
    let mut events = Vec::new();
    let mut skipped = 0;
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Envelope>(&line) {
            Ok(e) => events.push(e),
            Err(_) => skipped += 1,
        }
    }
    Ok((events, skipped))
}

fn word<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn pr_text(pr: Option<u64>) -> String {
    pr.map(|n| format!(" (PR #{n})")).unwrap_or_default()
}

fn detail_text(detail: &str) -> String {
    if detail.is_empty() {
        String::new()
    } else {
        format!(": {detail}")
    }
}

/// One line of text for an event.
pub fn render_text(e: &Envelope) -> String {
    let when = OffsetDateTime::parse(&e.time, &Rfc3339)
        .ok()
        .and_then(|t| {
            let t = t.to_offset(time::UtcOffset::UTC);
            time::format_description::parse_borrowed::<2>(
                "[year]-[month]-[day] [hour]:[minute]:[second]Z",
            )
            .ok()
            .and_then(|f| t.format(&f).ok())
        })
        .unwrap_or_else(|| e.time.clone());
    let what = match &e.event {
        Event::RunStarted {
            version,
            from_area,
            areas,
        } => format!(
            "run started (factoryctl {version}), from area {from_area}, areas: {}",
            areas.join(", ")
        ),
        Event::SessionStarted { area, session, log } => {
            format!("area {area}: session {session} started ({log})")
        }
        Event::SessionEnded {
            area,
            session,
            exit_code,
            reason,
        } => format!(
            "area {area}: session {session} ended, exit {exit_code}, {}",
            word(reason)
        ),
        Event::GateWaiting {
            area,
            pr,
            reason,
            detail,
        } => format!(
            "area {area}: gate waiting{}, {}{}",
            pr_text(*pr),
            word(reason),
            detail_text(detail)
        ),
        Event::AreaBuilt {
            area,
            pr,
            merge_sha,
        } => format!("area {area}: built, PR #{pr} merged as {merge_sha}"),
        Event::StoppedForOwner {
            area,
            pr,
            reason,
            detail,
        } => format!(
            "area {area}: stopped for the owner{}, {}{}",
            pr_text(*pr),
            word(reason),
            detail_text(detail)
        ),
        Event::RunEnded { exit_code, reason } => {
            format!("run ended, exit {exit_code}, {}", word(reason))
        }
    };
    format!("{when}  {what}")
}

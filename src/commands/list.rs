//! `factoryctl list [--json]`: every configured build, with whether its driver runs, its last
//! exit and any pending stop. Read-only; what this user cannot read says so. A config that
//! cannot be read is listed by its name and its error, beside the others (0.4.0, #80).

use super::{Read, Style, not_readable};
use crate::config::{BuildConfig, ConfigError, config_files, load_build};
use crate::state::lock::ServerLockAt;
use crate::state::{DriverStatus, Mode, RunLock, StatePaths, Stop, read_stop};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

/// One build's row. A field that could not be read is `None` and named in `unreadable`.
struct Row {
    build: String,
    /// `None` when the config cannot be read (`unreadable`'s `config` says why).
    repository: Option<String>,
    running: Option<bool>,
    /// How the last driver was started (`driver.json`), when there is one.
    mode: Option<Option<String>>,
    last_exit: Option<Option<i32>>,
    /// Why the driver is waiting out a failed session, and until when (`driver.json`).
    waiting: Option<Option<(String, Option<String>)>>,
    stop: Option<Option<Stop>>,
    unreadable: Vec<(&'static str, String)>,
}

fn note<T>(
    r: Read<T>,
    field: &'static str,
    user: &str,
    into: &mut Vec<(&'static str, String)>,
) -> Option<T> {
    r.or_note(user, |why| into.push((field, why)))
}

fn row(cfg: &BuildConfig, lock_dir: Result<PathBuf, String>, user: &str) -> Row {
    let paths = StatePaths::for_build(cfg);
    let mut unreadable = Vec::new();
    let running = match lock_dir {
        Ok(dir) => note(
            Read::from_state(RunLock::is_held_in(&dir, &cfg.name)),
            "driver_running",
            user,
            &mut unreadable,
        ),
        Err(why) => {
            unreadable.push(("driver_running", why));
            None
        }
    };
    let status = note(
        Read::from_state(DriverStatus::read(&paths)),
        "last_exit",
        user,
        &mut unreadable,
    );
    let last_exit = status
        .as_ref()
        .map(|s| s.as_ref().and_then(|s| s.last_exit));
    let waiting = status.as_ref().map(|s| {
        s.as_ref().and_then(|s| {
            s.waiting
                .as_ref()
                .map(|w| (w.as_str().to_string(), s.wait_until.clone()))
        })
    });
    let mode = status.map(|s| {
        s.map(|s| match s.mode {
            Mode::Background => "background".to_string(),
            Mode::Foreground => "foreground".to_string(),
        })
    });
    let stop = note(
        Read::from_state(read_stop(&paths)),
        "stop",
        user,
        &mut unreadable,
    );
    Row {
        build: cfg.name.clone(),
        repository: Some(cfg.repository.clone()),
        running,
        mode,
        last_exit,
        waiting,
        stop,
        unreadable,
    }
}

/// The row of a config that cannot be read: its name and why, nothing else known.
fn bad_row(build: &str, e: &ConfigError) -> Row {
    Row {
        build: build.to_string(),
        repository: None,
        running: None,
        mode: None,
        last_exit: None,
        waiting: None,
        stop: None,
        unreadable: vec![("config", e.to_string())],
    }
}

impl Row {
    fn json(&self) -> Value {
        let unreadable: Map<String, Value> = self
            .unreadable
            .iter()
            .map(|(k, v)| ((*k).to_string(), json!(v)))
            .collect();
        let mut row = json!({
            "build": self.build,
            "repository": self.repository,
            "driver_running": self.running,
            "mode": self.mode.clone().flatten(),
            "last_exit": self.last_exit.flatten(),
            "waiting": self.waiting.clone().flatten().map(|w| w.0),
            "wait_until": self.waiting.clone().flatten().and_then(|w| w.1),
            "stop": self.stop.clone().flatten().map(|s| s.mode.as_str()),
            "unreadable": unreadable,
        });
        // The area a pending stop names (0.4.0, #114): omitted when it names none.
        if let Some(a) = self.stop.clone().flatten().and_then(|s| s.after)
            && let Some(map) = row.as_object_mut()
        {
            map.insert("stop_after".into(), json!(a));
        }
        row
    }

    fn why(&self, field: &str) -> Option<&str> {
        self.unreadable
            .iter()
            .find(|(k, _)| *k == field)
            .map(|(_, v)| v.as_str())
    }
}

/// Lists the builds in `dir`. `lock_dir_of` gives each build's lock folder (its driver user's);
/// `server` is the server lock (choice 3, #80), whose holder is the build running on the server.
pub fn run(
    dir: &Path,
    lock_dir_of: &dyn Fn(&BuildConfig) -> Result<PathBuf, String>,
    server: ServerLockAt,
    user: &str,
    json: bool,
    style: Style,
    out: &mut dyn Write,
) -> Result<(), String> {
    let files = config_files(dir).map_err(|e| e.to_string())?;
    if files.is_empty() {
        return Err(ConfigError::NoBuilds {
            dir: dir.to_path_buf(),
        }
        .to_string());
    }
    // A result per file: one that cannot be read never hides the others.
    let rows: Vec<Row> = files
        .iter()
        .map(|(name, _)| match load_build(dir, name) {
            Ok(c) => row(&c, lock_dir_of(&c), user),
            Err(e) => bad_row(name, &e),
        })
        .collect();
    // Looked at once, for every row: the build running on the server, if any.
    let held = server.probe();
    let io = |e: std::io::Error| e.to_string();
    if json {
        let all: Vec<Value> = rows
            .iter()
            .map(|r| {
                let mut v = r.json();
                if let Some(map) = v.as_object_mut() {
                    match &held {
                        Ok(holder) => {
                            map.insert("server_lock_held_by".into(), json!(holder));
                        }
                        Err(why) => {
                            map.insert("server_lock_held_by".into(), Value::Null);
                            if let Some(Value::Object(u)) = map.get_mut("unreadable") {
                                u.insert("server_lock".into(), json!(why));
                            }
                        }
                    }
                }
                v
            })
            .collect();
        let text = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
        return writeln!(out, "{text}").map_err(io);
    }
    let said = |row: &Row, field: &str, v: Option<String>| match (v, row.why(field)) {
        (Some(v), _) => v,
        (None, Some(why)) => style.yellow(why),
        (None, None) => style.yellow(&not_readable(user)),
    };
    for r in &rows {
        let Some(repository) = &r.repository else {
            let why = r.why("config").unwrap_or_default();
            writeln!(
                out,
                "{}  {}",
                r.build,
                style.yellow(&format!("the config cannot be read: {}", super::plain(why)))
            )
            .map_err(io)?;
            continue;
        };
        writeln!(out, "{}  {repository}", r.build).map_err(io)?;
        let running = said(
            r,
            "driver_running",
            r.running.map(|b| {
                if b {
                    match r.mode.clone().flatten() {
                        Some(m) => format!("{} ({m})", style.green("running")),
                        None => style.green("running"),
                    }
                } else {
                    "not running".to_string()
                }
            }),
        );
        let last = said(
            r,
            "last_exit",
            r.last_exit
                .map(|e| e.map_or("none yet".to_string(), |c| c.to_string())),
        );
        let stop = said(
            r,
            "stop",
            r.stop.clone().map(|s| {
                s.map_or("none pending".to_string(), |s| {
                    style.yellow(&format!("{} pending", super::plain(&s.text())))
                })
            }),
        );
        writeln!(out, "  driver: {running}").map_err(io)?;
        writeln!(out, "  last exit: {last}").map_err(io)?;
        if let Some(Some((why, until))) = &r.waiting {
            let until = until
                .as_ref()
                .map(|u| format!(" until {}", super::plain(u)))
                .unwrap_or_default();
            writeln!(
                out,
                "  waiting: {}",
                style.yellow(&format!("after {}{until}", super::plain(why)))
            )
            .map_err(io)?;
        }
        writeln!(out, "  stop: {stop}").map_err(io)?;
    }
    let server = match &held {
        Ok(None) => "no build is running".to_string(),
        Ok(Some(holder)) => style.green(&format!(
            "build {holder} is running; any other build's run is refused until it ends"
        )),
        Err(why) => style.yellow(&super::plain(why)),
    };
    writeln!(out, "server: {server}").map_err(io)?;
    Ok(())
}

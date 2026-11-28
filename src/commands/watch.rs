//! `factoryctl watch text|raw <build> [<area>]`: follows the newest session log. Read-only.

use super::log::{Tail, unreadable, wrote};
use super::plain;
use crate::gate::run::Clock;
use crate::state::StatePaths;
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How many entries a watch starts with.
pub const START_ENTRIES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchMode {
    Text,
    Raw,
}

fn one_line(s: &str) -> String {
    plain(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// What a tool call is about: `command`, else `file_path`, else `description`, else the first
/// text field of its input.
fn tool_detail(input: &Value) -> Option<String> {
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    let first = || {
        input
            .as_object()
            .and_then(|o| o.values().find_map(Value::as_str))
    };
    text("command")
        .or_else(|| text("file_path"))
        .or_else(|| text("description"))
        .or_else(first)
        .map(one_line)
}

/// The entries one line of the session log shows in text mode: an assistant message's text
/// blocks, and `→ <tool>: <what>` for each tool call. Anything else, and anything that is not
/// JSON (error output goes to the same file), shows nothing.
pub fn render_line(line: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    if v.get("type").and_then(Value::as_str) != Some("assistant") {
        return Vec::new();
    }
    let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for b in blocks {
        match b.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = b.get("text").and_then(Value::as_str)
                    && !t.trim().is_empty()
                {
                    entries.push(plain(t.trim_end()));
                }
            }
            Some("tool_use") => {
                let name = one_line(b.get("name").and_then(Value::as_str).unwrap_or("?"));
                let entry = match b.get("input").and_then(tool_detail) {
                    Some(d) => format!("→ {name}: {d}"),
                    None => format!("→ {name}"),
                };
                entries.push(entry);
            }
            _ => {}
        }
    }
    entries
}

/// `raw` passes the bytes unchanged only when the output is not a terminal; to a terminal its
/// control characters are made visible, as in every other view.
fn entries(mode: WatchMode, terminal: bool, line: &str) -> Vec<String> {
    match mode {
        WatchMode::Raw if terminal => vec![plain(line)],
        WatchMode::Raw => vec![line.to_string()],
        WatchMode::Text => render_line(line),
    }
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| plain(&n.to_string_lossy()))
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    paths: &StatePaths,
    user: &str,
    mode: WatchMode,
    terminal: bool,
    area: Option<&str>,
    clock: &dyn Clock,
    stop: &dyn Fn() -> bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let newest = || -> std::io::Result<Option<PathBuf>> {
        Ok(paths.session_logs(area)?.pop().map(|(_, p)| p))
    };
    let mut current = match newest() {
        Ok(c) => c,
        Err(e) => return unreadable(&paths.logs(), user, &e, err),
    };
    let mut tail = current.as_deref().map(Tail::new);
    if let (Some(path), Some(t)) = (&current, &mut tail) {
        let lines = match t.poll() {
            Ok(l) => l,
            Err(e) => return unreadable(path, user, &e, err),
        };
        let all: Vec<String> = lines
            .iter()
            .flat_map(|l| entries(mode, terminal, l))
            .collect();
        for e in &all[all.len().saturating_sub(START_ENTRIES)..] {
            if !wrote(writeln!(out, "{e}"))? {
                return Ok(());
            }
        }
        wrote(out.flush())?;
    }
    loop {
        // Look for a newer log first, then read the current one: whatever the old log held
        // when the newer one was seen is printed before the switch.
        let latest = newest().map_err(|e| format!("{}: {e}", paths.logs().display()))?;
        if let Some(t) = &mut tail {
            let path = current.clone().unwrap_or_default();
            let mut closed = false;
            follow_once(t, &path, mode, terminal, out, &mut closed)?;
            if closed {
                return Ok(());
            }
        }
        if latest != current
            && let Some(path) = &latest
        {
            // The old log's last line, if it had no newline yet, is not lost at the switch.
            if let Some(old) = &mut tail {
                for l in old.finish() {
                    for e in entries(mode, terminal, &l) {
                        if !wrote(writeln!(out, "{e}"))? {
                            return Ok(());
                        }
                    }
                }
            }
            if !wrote(writeln!(out, "=== {} ===", file_name(path)))? {
                return Ok(());
            }
            tail = Some(Tail::new(path));
            current = latest;
            continue;
        }
        if stop() {
            return Ok(());
        }
        clock.sleep(Duration::from_secs(1));
    }
}

/// Prints what is new in the current log; `closed` is set when the output is gone.
fn follow_once(
    tail: &mut Tail,
    path: &Path,
    mode: WatchMode,
    terminal: bool,
    out: &mut dyn Write,
    closed: &mut bool,
) -> Result<(), String> {
    let lines = tail
        .poll()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    for l in lines {
        for e in entries(mode, terminal, &l) {
            if !wrote(writeln!(out, "{e}"))? {
                *closed = true;
                return Ok(());
            }
        }
    }
    wrote(out.flush())?;
    Ok(())
}

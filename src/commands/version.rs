//! `factoryctl version [--json]`: reads nothing but the binary itself.

use crate::events::FORMAT as EVENT_FORMAT;
use std::io::{self, Write};

/// The newest Claude Code version `reference/claude-code-notes.md` records as tested.
pub const TESTED_CLAUDE_CODE: &str = "2.1.330";
/// The config file format this version reads (`format = 1`).
pub const CONFIG_FORMAT: u32 = 1;

pub const COMMIT: &str = env!("FACTORYCTL_COMMIT");
pub const DATE: &str = env!("FACTORYCTL_DATE");

/// The one line: `factoryctl 0.1.0 (<commit>, built <date>; tested with Claude Code <version>)`.
pub fn line() -> String {
    format!(
        "factoryctl {} ({COMMIT}, built {DATE}; tested with Claude Code {TESTED_CLAUDE_CODE})",
        env!("CARGO_PKG_VERSION")
    )
}

pub fn json() -> serde_json::Value {
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commit": COMMIT,
        "date": DATE,
        "tested_claude_code": TESTED_CLAUDE_CODE,
        "config_format": CONFIG_FORMAT,
        "event_format": EVENT_FORMAT,
    })
}

pub fn run(as_json: bool, out: &mut dyn Write) -> io::Result<()> {
    if as_json {
        writeln!(out, "{}", json())
    } else {
        writeln!(out, "{}", line())
    }
}

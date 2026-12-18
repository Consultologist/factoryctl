//! `factoryctl version [--json]`: reads nothing but the binary itself.

use crate::events::FORMAT as EVENT_FORMAT;
use std::io::{self, Write};

/// A Claude Code version factoryctl was tested with: what `claude --version` reports, and the
/// version of Anthropic's apt package that installs it (the string `apt install` takes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestedClaude {
    pub version: &'static str,
    pub apt: &'static str,
}

/// The Claude Code versions this factoryctl runs, oldest to newest: the ones the pre-release
/// checks ran on (0.2.0 Task 13 replaces the container stub's below), and nothing else.
pub const TESTED_CLAUDE_CODE: &[TestedClaude] = &[TestedClaude {
    version: "2.1.330",
    apt: "2.1.330-1",
}];
// The list is never empty: `claude_version::newest` is its last entry.
const _: () = assert!(!TESTED_CLAUDE_CODE.is_empty());
/// The config file format this version reads (`format = 3` since 0.3.0, which put each deploy key
/// with its repository and added the settings on plans, issues, skills and the base branch; an
/// older config is refused with every change to make).
pub const CONFIG_FORMAT: u32 = 3;

pub const COMMIT: &str = env!("FACTORYCTL_COMMIT");
pub const DATE: &str = env!("FACTORYCTL_DATE");

/// The one line: `factoryctl 0.2.2 (<commit>, built <date>; tested with Claude Code <a>, <b>)`.
pub fn line() -> String {
    format!(
        "factoryctl {} ({COMMIT}, built {DATE}; tested with Claude Code {})",
        env!("CARGO_PKG_VERSION"),
        crate::claude_version::tested_list()
    )
}

pub fn json() -> serde_json::Value {
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commit": COMMIT,
        "date": DATE,
        "tested_claude_code": crate::claude_version::newest().version,
        "tested_claude_codes": TESTED_CLAUDE_CODE.iter().map(|t| t.version).collect::<Vec<_>>(),
        "config_format": CONFIG_FORMAT,
        "tool_config_format": crate::config::tool::TOOL_FORMAT,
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

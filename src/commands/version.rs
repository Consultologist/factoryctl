//! `factoryctl version [--json]`: reads nothing but the binary itself.

use crate::events::FORMAT as EVENT_FORMAT;
use std::io::{self, Write};

/// A Claude Code version factoryctl was tested with: what `claude --version` reports, the
/// version of Anthropic's apt package that holds it (the string `apt install` and `apt-get
/// download` take), and the effort levels its `--effort` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestedClaude {
    pub version: &'static str,
    pub apt: &'static str,
    /// The words `claude --effort` takes, from its `--help`: every tested version must take
    /// [`crate::config::Effort::WORDS`] (a test), since a build's level does not change with its
    /// version.
    pub efforts: &'static [&'static str],
}

/// 2.1.330's `--effort` levels (its `--help`, reference/claude-code-notes.md).
const EFFORTS_2_1_330: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// The stub tested version of `--features test-versions` (0.4.0, choice 4): never in a release.
/// Oldest, so the newest tested version stays the real one.
#[cfg(feature = "test-versions")]
const TEST_VERSION: TestedClaude = TestedClaude {
    version: "0.0.0-test",
    apt: "0.0.0-test-1",
    efforts: EFFORTS_2_1_330,
};

const V2_1_330: TestedClaude = TestedClaude {
    version: "2.1.330",
    apt: "2.1.330-1",
    efforts: EFFORTS_2_1_330,
};

/// The Claude Code versions this factoryctl runs, oldest to newest: the ones the pre-release
/// checks ran on, and nothing else. A build names one (`[sessions] claude_version`).
#[cfg(not(feature = "test-versions"))]
pub const TESTED_CLAUDE_CODE: &[TestedClaude] = &[V2_1_330];
/// With `--features test-versions`: the stub `0.0.0-test` too, so two builds on two versions
/// can be tested (0.4.0, choice 4).
#[cfg(feature = "test-versions")]
pub const TESTED_CLAUDE_CODE: &[TestedClaude] = &[TEST_VERSION, V2_1_330];

/// [`TESTED_CLAUDE_CODE`]'s versions alone, in the same order (a test checks they match): the
/// words the wizard offers for `[sessions] claude_version`.
#[cfg(not(feature = "test-versions"))]
pub const TESTED_CLAUDE_VERSIONS: &[&str] = &[V2_1_330.version];
#[cfg(feature = "test-versions")]
pub const TESTED_CLAUDE_VERSIONS: &[&str] = &[TEST_VERSION.version, V2_1_330.version];

// The list is never empty: `claude_version::newest` is its last entry.
const _: () = assert!(!TESTED_CLAUDE_CODE.is_empty());
// At most two tested versions (0.4.0, choice 4): the newest and the one before, each with the
// pre-release checks.
const _: () = assert!(TESTED_CLAUDE_CODE.len() <= 2);
const _: () = assert!(TESTED_CLAUDE_VERSIONS.len() == TESTED_CLAUDE_CODE.len());
/// The config file format this version reads (`format = 3` since 0.3.0, which put each deploy key
/// with its repository and added the settings on plans, issues, skills and the base branch; an
/// older config is refused with every change to make).
pub const CONFIG_FORMAT: u32 = 3;

pub const COMMIT: &str = env!("FACTORYCTL_COMMIT");
pub const DATE: &str = env!("FACTORYCTL_DATE");

/// The one line: `factoryctl 0.3.0 (<commit>, built <date>; tested with Claude Code <a>, <b>)`.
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

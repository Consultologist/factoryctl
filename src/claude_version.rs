//! Which Claude Code versions a build runs (docs/04, `claude version`): only those this factoryctl
//! was tested with (`TESTED_CLAUDE_CODE`), equal as a string. Anything else, newer or older, stops
//! for the owner with the line that installs the newest tested one. 0.1.0's acceptance records
//! (`accept claude-version`, now turned off) are ignored; `doctor` only warns that one is there.

use std::path::Path;

use crate::commands::version::{TESTED_CLAUDE_CODE, TestedClaude};

/// The folder of 0.1.0's acceptance records, one file per build. Nothing reads them any more:
/// `doctor` only says one is left over.
pub const ACCEPTED_ROOT: &str = "/etc/factoryctl/claude-version";

/// The newest tested pair: the list's last entry (the list runs oldest to newest).
pub fn newest() -> &'static TestedClaude {
    // The list is a non-empty constant; a test asserts it.
    &TESTED_CLAUDE_CODE[TESTED_CLAUDE_CODE.len() - 1]
}

/// The tested versions as `claude --version` reports them, joined with `, `.
pub fn tested_list() -> String {
    TESTED_CLAUDE_CODE
        .iter()
        .map(|t| t.version)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The lines that install the newest tested Claude Code and hold it there.
pub fn install_line() -> String {
    format!(
        "sudo apt install claude-code={} then sudo apt-mark hold claude-code",
        newest().apt
    )
}

/// `Ok` only when `installed` is, as a string, one of the tested versions (`2.1` is not `2.1.0`);
/// else the sentence for the owner, naming the installed version, the list and the install line.
pub fn allowed(installed: &str) -> Result<(), String> {
    if TESTED_CLAUDE_CODE.iter().any(|t| t.version == installed) {
        return Ok(());
    }
    Err(format!(
        "Claude Code {installed:?} is not a version this factoryctl was tested with ({}): only \
         tested versions run. Install the newest tested one: {}.",
        tested_list(),
        install_line()
    ))
}

/// The warning `doctor` shows when 0.1.0 left an acceptance record for `build` under `root`
/// (`ACCEPTED_ROOT` in production): `None` when there is none. The record is never read.
pub fn left_over_record(root: &Path, build: &str) -> Option<String> {
    let path = root.join(build);
    std::fs::symlink_metadata(&path).ok()?;
    Some(format!(
        "{} was left by factoryctl 0.1.0's accept claude-version and is ignored: only tested \
         versions run. Remove it: sudo rm {0}.",
        path.display()
    ))
}

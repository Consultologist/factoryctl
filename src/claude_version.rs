//! Which Claude Code versions a build runs (docs/04, `claude version`): only those this factoryctl
//! was tested with (`TESTED_CLAUDE_CODE`), equal as a string. Anything else, newer or older, stops
//! for the owner with the line that installs the newest tested one. 0.1.0's acceptance records
//! (`accept claude-version`, now turned off) are ignored; `doctor` only warns that one is there.

use std::path::{Path, PathBuf};

use crate::commands::version::{TESTED_CLAUDE_CODE, TestedClaude};

/// The folder of 0.1.0's acceptance records, one file per build. Nothing reads them any more:
/// `doctor` only says one is left over.
pub const ACCEPTED_ROOT: &str = "/etc/factoryctl/claude-version";

/// Where each tested version a build names is unpacked, one folder per version (0.4.0, #86):
/// `<it>/<version>/` holds the package's tree as `dpkg-deb -x` unpacks it, root-owned.
pub const CLAUDE_VERSIONS_ROOT: &str = "/opt/factoryctl/claude";

/// The program of `version` (Step 0, the server on 2026-12-25: `claude-code=2.1.330-1` holds one
/// program, `usr/bin/claude`, a regular file, and its copyright file; no link). The session unit
/// binds it read-only over `/usr/bin/claude`.
pub fn claude_program(version: &str) -> PathBuf {
    Path::new(CLAUDE_VERSIONS_ROOT)
        .join(version)
        .join("usr/bin/claude")
}

/// The tested entry of `version`, equal as a string; `None` for any other.
pub fn tested(version: &str) -> Option<&'static TestedClaude> {
    TESTED_CLAUDE_CODE.iter().find(|t| t.version == version)
}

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

/// What to do about a build's program that is missing, unsafe or another version: unpack the
/// build's version there, as `setup` prints (0.4.0, #86).
pub fn unpack_hint(build: &str, version: &str) -> String {
    format!(
        "Unpack Claude Code {version} at {}: factoryctl setup {build} prints the commands",
        claude_program(version).display()
    )
}

/// The build's own Claude Code, as the driver's probe answered for its program
/// ([`claude_program`] of `version`, `[sessions] claude_version`): `Ok` only when it reports that
/// version, equal as a string; else the sentence for the owner, naming the program, what it
/// reported and [`unpack_hint`]. Shared by `run`'s check and the driver's before each session.
pub fn build_program_ok(
    build: &str,
    version: &str,
    probed: Result<Option<String>, String>,
) -> Result<(), String> {
    let program = claude_program(version);
    let program = program.display();
    let hint = unpack_hint(build, version);
    match probed {
        Ok(Some(v)) if v == version => Ok(()),
        Ok(Some(v)) => Err(format!(
            "the build's Claude Code at {program} reports {v:?}, not its [sessions] \
             claude_version {version:?}: only that version runs. {hint}."
        )),
        Ok(None) => Err(format!("{program} --version printed no version. {hint}.")),
        Err(e) => Err(format!(
            "cannot tell the version of the build's Claude Code at {program}: {e}. {hint}."
        )),
    }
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

//! `factoryctl accept claude-version <build>`: turned off since 0.2.0 (docs/04). Only the Claude
//! Code versions this factoryctl was tested with run, so there is nothing to accept: the command
//! stays, so scripts get a clear answer, refuses for anyone and writes nothing.

/// The refusal, for any user and any build: nothing is read or written.
pub fn run(_build: &str) -> Result<(), String> {
    Err(format!(
        "not available in this release: only tested versions run; install claude-code={} ({})",
        crate::claude_version::newest().apt,
        crate::claude_version::install_line()
    ))
}

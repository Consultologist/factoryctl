//! `factoryctl accept claude-version <build>`: record the installed Claude Code as accepted for
//! the build (docs/04). Root only: the record is root-owned, so a session cannot write it.

use super::accept::Confirm;
use crate::claude_version::{ACCEPTED_ROOT, accepted, compare, write_accepted};
use crate::commands::version::TESTED_CLAUDE_CODE;
use crate::driver::{ProcProbe, ProcessProbe};
use std::cmp::Ordering;
use std::io::Write;
use std::path::Path;

/// The command, as `main` runs it: root only, the build's config loaded (so the build exists),
/// the real probe and records.
pub fn run(build: &str, confirm: Confirm, out: &mut dyn Write) -> Result<(), String> {
    if !nix::unistd::geteuid().is_root() {
        return Err(format!(
            "accept claude-version writes {ACCEPTED_ROOT}, which is root's: run it with sudo: \
             sudo factoryctl accept claude-version {build}."
        ));
    }
    super::load(build)?;
    claude_version(build, Path::new(ACCEPTED_ROOT), &ProcProbe, confirm, out)
}

/// The command with its seams: the records' folder, the probe and the confirmation. Prints the
/// installed, tested and accepted versions; with nothing newer than both, says so and writes
/// nothing; else asks, and on `y` writes the record.
pub fn claude_version(
    build: &str,
    root: &Path,
    probe: &dyn ProcessProbe,
    confirm: Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let w = |e: std::io::Error| e.to_string();
    let installed = probe
        .claude_version()?
        .ok_or("the installed Claude Code printed no version")?;
    let current = accepted(root, build)?;
    let mut max = TESTED_CLAUDE_CODE;
    if let Some(a) = current.as_deref() {
        match compare(a, max) {
            Some(Ordering::Greater) => max = a,
            Some(_) => {}
            None => return Err(format!("the accepted version {a:?} is not a version")),
        }
    }
    match compare(&installed, max) {
        Some(Ordering::Greater) => {}
        Some(_) => {
            return writeln!(
                out,
                "nothing to accept: Claude Code {installed} is not newer than {max}, the newest \
                 build {build} accepts."
            )
            .map_err(w);
        }
        None => {
            return Err(format!(
                "the installed version {installed:?} is not a version"
            ));
        }
    }
    writeln!(out, "Installed Claude Code: {installed}").map_err(w)?;
    writeln!(out, "Tested with:           {TESTED_CLAUDE_CODE}").map_err(w)?;
    writeln!(
        out,
        "Accepted for {build}:  {}",
        current.as_deref().unwrap_or("none")
    )
    .map_err(w)?;
    writeln!(
        out,
        "Before accepting: check the guard still refuses (docs/guard-hook.md, the managed-hook \
         test), then run sudo factoryctl doctor {build}."
    )
    .map_err(w)?;
    match confirm {
        Confirm::Ask(input) => {
            write!(out, "Accept Claude Code {installed} for {build}? [y/N] ").map_err(w)?;
            out.flush().map_err(w)?;
            let mut answer = String::new();
            input.read_line(&mut answer).map_err(w)?;
            let answer = answer.trim();
            if !(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")) {
                return Err("not accepted: nothing was written".into());
            }
        }
        Confirm::NoTerminal => {
            return Err(format!(
                "a version is accepted only on confirmation at a terminal: run sudo factoryctl \
                 accept claude-version {build} on a terminal; nothing was written"
            ));
        }
    }
    write_accepted(root, build, &installed)?;
    writeln!(out, "Accepted Claude Code {installed} for {build}.").map_err(w)
}

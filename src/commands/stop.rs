//! `factoryctl stop session|area|abort|clear|status <build>`.

use super::accept::Confirm;
use super::{Env, Style};
use crate::state::{DriverStatus, StopMode, clear_stop, read_stop, write_stop};
use std::io::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopCmd {
    Session,
    Area,
    Abort,
    Clear,
    Status,
}

impl StopCmd {
    pub fn word(self) -> &'static str {
        match self {
            StopCmd::Session => "session",
            StopCmd::Area => "area",
            StopCmd::Abort => "abort",
            StopCmd::Clear => "clear",
            StopCmd::Status => "status",
        }
    }
}

fn when(mode: StopMode) -> &'static str {
    match mode {
        StopMode::Session => {
            "the driver stops when the running session ends, before the next session or gate pass"
        }
        StopMode::Area => {
            "the driver stops once the current area is merged (or blocks), before the next area starts"
        }
        StopMode::Abort => "the driver ends the running session now, then stops",
    }
}

/// What `stop abort` says it does, as a sentence of its own.
const ABORT_SAYS: &str = "The running session is ended now, then the driver stops. Only the task \
                          in progress is lost; the next run resumes from what was pushed.";

/// With no driver of `build` running, asks at the terminal whether to set the stop anyway: `y`
/// or `yes` (trimmed, any case) goes on; any other answer, end of input or no terminal sets
/// nothing and is an error.
fn confirm_no_driver(
    build: &str,
    cmd: StopCmd,
    confirm: Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    let Confirm::Ask(input) = confirm else {
        return Err(format!(
            "a stop with no driver running is set only on confirmation at a terminal: run \
             `factoryctl stop {} {build}` on a terminal; no stop was written",
            cmd.word()
        ));
    };
    write!(
        out,
        "No driver of build {build} is running now: a stop set now ends your next run before it \
         starts. Set the stop anyway? [y/N] "
    )
    .map_err(io)?;
    out.flush().map_err(io)?;
    let mut answer = String::new();
    input.read_line(&mut answer).map_err(io)?;
    let answer = answer.trim();
    if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
        Ok(())
    } else {
        Err("not set: no stop was written".into())
    }
}

pub fn run(
    env: &Env,
    cmd: StopCmd,
    confirm: Confirm,
    style: Style,
    out: &mut dyn Write,
) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("stop {} {build}", cmd.word()))?;
    let io = |e: std::io::Error| e.to_string();
    match cmd {
        StopCmd::Session | StopCmd::Area | StopCmd::Abort => {
            let mode = match cmd {
                StopCmd::Session => StopMode::Session,
                StopCmd::Area => StopMode::Area,
                _ => StopMode::Abort,
            };
            // Asked before anything is written: with no driver running, a stop ends the next
            // run before it starts (#129).
            let running = env.driver_running()?;
            if !running {
                confirm_no_driver(build, cmd, confirm, out)?;
            }
            env.paths
                .ensure()
                .map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
            write_stop(env.paths, mode).map_err(|e| e.to_string())?;
            writeln!(
                out,
                "Stop {} set for build {build}: {}.",
                mode.as_str(),
                when(mode)
            )
            .map_err(io)?;
            if mode == StopMode::Abort {
                writeln!(out, "{ABORT_SAYS}").map_err(io)?;
            }
            if !running {
                writeln!(
                    out,
                    "`run` refuses to start while a stop file exists; withdraw it with \
                     `factoryctl stop clear {build}`."
                )
                .map_err(io)?;
            } else {
                writeln!(out, "Withdraw it with `factoryctl stop clear {build}`.").map_err(io)?;
            }
        }
        StopCmd::Clear => match read_stop(env.paths).map_err(|e| e.to_string())? {
            None => writeln!(out, "No stop is pending for build {build}.").map_err(io)?,
            Some(mode) => {
                clear_stop(env.paths).map_err(|e| e.to_string())?;
                writeln!(
                    out,
                    "The {} stop of build {build} is withdrawn.",
                    mode.as_str()
                )
                .map_err(io)?;
            }
        },
        StopCmd::Status => {
            match read_stop(env.paths).map_err(|e| e.to_string())? {
                None => writeln!(out, "Stop: none pending").map_err(io)?,
                Some(mode) => writeln!(
                    out,
                    "Stop: {} pending: {}",
                    style.yellow(mode.as_str()),
                    when(mode)
                )
                .map_err(io)?,
            }
            if env.driver_running()? {
                writeln!(out, "Driver: {}", style.green("running")).map_err(io)?;
                match DriverStatus::read(env.paths) {
                    Ok(Some(s)) => {
                        let what = match (&s.area, s.session) {
                            (Some(a), Some(n)) => format!(", area {a}, session {n}"),
                            (Some(a), None) => format!(", area {a}"),
                            _ => String::new(),
                        };
                        writeln!(out, "Run: started {}{what}", s.run).map_err(io)?;
                    }
                    Ok(None) => {}
                    Err(e) => writeln!(out, "Run: unreadable ({e})").map_err(io)?,
                }
            } else {
                writeln!(out, "Driver: not running").map_err(io)?;
            }
        }
    }
    Ok(())
}

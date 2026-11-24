//! `factoryctl stop session|area|clear|status <build>`.

use super::{Env, Style};
use crate::state::{DriverStatus, StopMode, clear_stop, read_stop, write_stop};
use std::io::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopCmd {
    Session,
    Area,
    Clear,
    Status,
}

impl StopCmd {
    pub fn word(self) -> &'static str {
        match self {
            StopCmd::Session => "session",
            StopCmd::Area => "area",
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
    }
}

pub fn run(env: &Env, cmd: StopCmd, style: Style, out: &mut dyn Write) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("stop {} {build}", cmd.word()))?;
    let io = |e: std::io::Error| e.to_string();
    match cmd {
        StopCmd::Session | StopCmd::Area => {
            let mode = if cmd == StopCmd::Session {
                StopMode::Session
            } else {
                StopMode::Area
            };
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
            if !env.driver_running()? {
                writeln!(
                    out,
                    "No driver of build {build} is running now. `run` refuses to start while a \
                     stop file exists; withdraw it with `factoryctl stop clear {build}`."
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

//! `factoryctl stop session|area|abort|clear|status <build>`; `session` and `area` take
//! `--after <area>` (0.4.0, #114).

use super::accept::Confirm;
use super::{Env, Style};
use crate::config::BuildConfig;
use crate::gate::built::{Built, is_built};
use crate::github::Gh;
use crate::github::area::area_issues;
use crate::state::{DriverStatus, Stop, StopMode, clear_stop, read_stop, write_stop};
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

fn when(stop: &Stop) -> String {
    match (stop.mode, &stop.after) {
        (StopMode::Session, None) => {
            "the driver stops when the running session ends, before the next session or gate pass"
                .to_string()
        }
        (StopMode::Area, None) => {
            "the driver stops once the current area is merged (or blocks), before the next area \
             starts"
                .to_string()
        }
        (StopMode::Abort, _) => "the driver ends the running session now, then stops".to_string(),
        (StopMode::Session, Some(a)) => format!(
            "the driver stops when the next session of area {a} ends (or a wait in it), before \
             the next session or gate pass"
        ),
        (StopMode::Area, Some(a)) => {
            format!("the driver stops once area {a} is built, before the next area's first session")
        }
    }
}

/// What `stop abort` says it does, as a sentence of its own.
const ABORT_SAYS: &str = "The running session is ended now, then the driver stops. Only the task \
                          in progress is lost; the next run resumes from what was pushed.";

/// The command line that sets `stop`, for a message.
fn command_of(build: &str, stop: &Stop) -> String {
    match &stop.after {
        None => format!("factoryctl stop {} {build}", stop.mode.as_str()),
        Some(a) => format!("factoryctl stop {} {build} --after {a}", stop.mode.as_str()),
    }
}

/// With no driver of `build` running, asks at the terminal whether to set the stop anyway: `y`
/// or `yes` (trimmed, any case) goes on; any other answer, end of input or no terminal sets
/// nothing and is an error.
fn confirm_no_driver(
    build: &str,
    stop: &Stop,
    confirm: Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    let Confirm::Ask(input) = confirm else {
        return Err(format!(
            "a stop with no driver running is set only on confirmation at a terminal: run \
             `{}` on a terminal; no stop was written",
            command_of(build, stop)
        ));
    };
    match &stop.after {
        None => write!(
            out,
            "No driver of build {build} is running now: a stop set now ends your next run before \
             it starts. Set the stop anyway? [y/N] "
        ),
        Some(a) => write!(
            out,
            "No driver of build {build} is running now: a stop set now is kept for your next \
             run, which stops at area {a}. Set the stop anyway? [y/N] "
        ),
    }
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

/// Whether `area` is built, from GitHub ([`is_built`]): one issue with the built label and a
/// merged pull request behind it. A read that fails is an `Err`.
fn built_on_github(gh: &dyn Gh, cfg: &BuildConfig, area: &str) -> Result<bool, String> {
    let found = area_issues(gh, cfg, area).map_err(|e| e.to_string())?;
    let [issue] = found.as_slice() else {
        return Ok(false);
    };
    match is_built(gh, cfg, area, issue).map_err(|e| e.to_string())? {
        Built::Yes { .. } => Ok(true),
        Built::No | Built::LabelWithoutMerge => Ok(false),
    }
}

/// A stop naming `area` (0.4.0, #114) is refused for an area not in `ids`, one already built, or
/// one before the area running now. With a driver running, "built" is told by the running area
/// and the order of `ids` (no GitHub read); with none, by GitHub, and a read that fails sets the
/// stop with a warning, on `out`.
fn check_after(
    env: &Env,
    gh: &dyn Gh,
    area: &str,
    running: bool,
    out: &mut dyn Write,
) -> Result<(), String> {
    let cfg = env.cfg;
    let build = &cfg.name;
    let io = |e: std::io::Error| e.to_string();
    let ids = &cfg.areas.ids;
    let Some(at) = ids.iter().position(|id| id == area) else {
        return Err(format!(
            "area {area} is not an area of build {build} (its areas: {}); no stop was written",
            ids.join(", ")
        ));
    };
    if running {
        match DriverStatus::read(env.paths) {
            Ok(Some(DriverStatus {
                area: Some(now), ..
            })) => {
                if let Some(now_at) = ids.iter().position(|id| *id == now)
                    && at < now_at
                {
                    return Err(format!(
                        "area {area} comes before area {now}, the one running now, so the run \
                         has passed it; no stop was written"
                    ));
                }
            }
            Ok(_) => {}
            Err(e) => writeln!(
                out,
                "Warning: which area runs now could not be read ({e}); the stop is set all the \
                 same."
            )
            .map_err(io)?,
        }
        return Ok(());
    }
    match built_on_github(gh, cfg, area) {
        Ok(true) => Err(format!("area {area} is already built; no stop was written")),
        Ok(false) => Ok(()),
        Err(e) => writeln!(
            out,
            "Warning: whether area {area} is built could not be read from GitHub ({}); the stop \
             is set all the same.",
            crate::service::shown(&e)
        )
        .map_err(io),
    }
}

/// `stop <cmd> <build>`, `--after <area>` given as `after` (`session` and `area` only). `gh` is
/// read only for a stop naming an area with no driver running.
pub fn run(
    env: &Env,
    gh: &dyn Gh,
    cmd: StopCmd,
    after: Option<&str>,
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
            if mode == StopMode::Abort && after.is_some() {
                return Err("`stop abort` names no area; no stop was written".into());
            }
            let stop = Stop {
                mode,
                after: after.map(str::to_string),
            };
            let running = env.driver_running()?;
            if let Some(a) = after {
                check_after(env, gh, a, running, out)?;
            }
            // Asked before anything is written: with no driver running, a stop ends the next
            // run before it starts (#129), or waits in the file for it.
            if !running {
                confirm_no_driver(build, &stop, confirm, out)?;
            }
            env.paths
                .ensure()
                .map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
            let before = read_stop(env.paths);
            write_stop(env.paths, stop.clone()).map_err(|e| e.to_string())?;
            writeln!(
                out,
                "Stop {} set for build {build}: {}.",
                stop.text(),
                when(&stop)
            )
            .map_err(io)?;
            match before {
                Ok(Some(old)) if old != stop => {
                    writeln!(out, "It replaces the pending {} stop.", old.text()).map_err(io)?
                }
                Ok(_) => {}
                Err(e) => writeln!(
                    out,
                    "It replaces the stop file, which could not be read ({e})."
                )
                .map_err(io)?,
            }
            if mode == StopMode::Abort {
                writeln!(out, "{ABORT_SAYS}").map_err(io)?;
            }
            if running {
                writeln!(out, "Withdraw it with `factoryctl stop clear {build}`.").map_err(io)?;
            } else if stop.after.is_some() {
                writeln!(
                    out,
                    "A run started now goes on, and obeys it; withdraw it with `factoryctl stop \
                     clear {build}`."
                )
                .map_err(io)?;
            } else {
                writeln!(
                    out,
                    "`run` refuses to start while a stop file exists; withdraw it with \
                     `factoryctl stop clear {build}`."
                )
                .map_err(io)?;
            }
        }
        StopCmd::Clear => match read_stop(env.paths).map_err(|e| e.to_string())? {
            None => writeln!(out, "No stop is pending for build {build}.").map_err(io)?,
            Some(stop) => {
                clear_stop(env.paths).map_err(|e| e.to_string())?;
                writeln!(
                    out,
                    "The {} stop of build {build} is withdrawn.",
                    stop.text()
                )
                .map_err(io)?;
            }
        },
        StopCmd::Status => {
            match read_stop(env.paths).map_err(|e| e.to_string())? {
                None => writeln!(out, "Stop: none pending").map_err(io)?,
                Some(stop) => writeln!(
                    out,
                    "Stop: {} pending: {}",
                    style.yellow(&stop.text()),
                    when(&stop)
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

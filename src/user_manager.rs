//! The build user's lingering and user manager (0.2.0, Task 17; docs/06). A user manager
//! (`systemd --user`, in `user@<uid>.service`) runs outside every session's unit and without its
//! sandbox, so a session that reached one could start a process that outlives it. The session
//! unit keeps every session away from it (`TemporaryFileSystem=/run/user:ro`,
//! `InaccessiblePaths=-/run/dbus`, `PrivatePIDs=yes`); this check, made by `doctor` (its `user
//! manager` row), by `run` before the loop and before each session, and by the root step, stops
//! the build while one runs or lingering would start one. It is a point in time: the unit's
//! lines are what covers a login made during a session.
//!
//! The driver user's own lingering is expected (its runtime folder holds the run lock) and is
//! not checked here.

use crate::doctor::probe::{SYSTEMCTL, not_run, verified};
use crate::doctor::sys::{CHILD_TIMEOUT, Sys, SystemRunner, SystemUsers};
use std::path::Path;

/// systemd-logind's lingering files: `<it>/<user>` exists while the user lingers.
pub const LINGER_DIR: &str = "/var/lib/systemd/linger";

/// `user@<uid>.service`'s states, as `systemctl show` prints them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitState {
    /// `LoadState` (`loaded`, `not-found`, `masked`, …).
    pub load: String,
    /// `ActiveState` (`active`, `inactive`, `failed`, …).
    pub active: String,
}

/// What was read about the build user; each `Err` is why it could not be told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// `<LINGER_DIR>/<user>` exists.
    pub linger: Result<bool, String>,
    /// `user@<uid>.service`, named in the messages.
    pub unit_name: String,
    pub unit: Result<UnitState, String>,
}

/// The active states in which no user manager runs. Every other one fails, `activating`,
/// `deactivating`, `reloading` and any state systemd adds later included; a unit whose file is
/// gone (`not-found`) is judged by its active state too, since one can still run.
const STOPPED: [&str; 2] = ["inactive", "failed"];

/// Each problem found, naming its fix; empty when the build user neither lingers nor has a user
/// manager running. Anything that could not be told is a problem: the check never passes on
/// doubt.
pub fn problems(user: &str, f: &Facts) -> Vec<String> {
    let mut found = Vec::new();
    match &f.linger {
        Ok(false) => {}
        Ok(true) => found.push(format!(
            "the build user {user} lingers ({LINGER_DIR}/{user}): systemd starts its user \
             manager, outside every session, at boot and keeps it. Run: sudo loginctl \
             disable-linger {user}"
        )),
        Err(e) => found.push(format!(
            "whether the build user {user} lingers cannot be told: {e}. Fix that, then check \
             again"
        )),
    }
    let unit = &f.unit_name;
    match &f.unit {
        Ok(s) if STOPPED.contains(&s.active.as_str()) => {}
        Ok(s) => found.push(format!(
            "the build user {user} has a user manager: {unit} is {}. It runs outside every \
             session, and a login (or lingering) started it: log out the build user's logins, \
             then run: sudo loginctl terminate-user {user}",
            s.active
        )),
        Err(e) => found.push(format!(
            "whether the build user {user} has a user manager ({unit}) cannot be told: {e}"
        )),
    }
    found
}

/// `systemctl show -p LoadState -p ActiveState`'s lines: each property exactly once.
pub fn parse_show(text: &str) -> Result<UnitState, String> {
    let mut load = None;
    let mut active = None;
    for line in text.lines() {
        let (slot, value) = if let Some(v) = line.strip_prefix("LoadState=") {
            (&mut load, v)
        } else if let Some(v) = line.strip_prefix("ActiveState=") {
            (&mut active, v)
        } else {
            continue;
        };
        if slot.replace(value.to_string()).is_some() {
            return Err(format!("systemctl show printed {line:?} twice"));
        }
    }
    match (load, active) {
        (Some(load), Some(active)) => Ok(UnitState { load, active }),
        _ => Err("systemctl show did not print both LoadState and ActiveState".to_string()),
    }
}

/// Reads the facts under `sys.root`: the linger file by `lstat` (whatever it is, a link or a
/// folder, it counts), and the unit's states from `systemctl show` through `sys.runner`. The
/// program is not checked here ([`read_system`] does).
pub fn read(sys: &Sys, user: &str) -> Facts {
    let shown = format!("{LINGER_DIR}/{user}");
    let linger = match std::fs::symlink_metadata(sys.at(&shown)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{shown} cannot be read ({e})")),
    };
    let Some(uid) = sys.users.user(user).map(|u| u.uid) else {
        return Facts {
            linger,
            unit_name: format!("user@<uid of {user}>.service"),
            unit: Err(format!("there is no user {user}")),
        };
    };
    let unit_name = format!("user@{uid}.service");
    let unit = show(sys, &unit_name);
    Facts {
        linger,
        unit_name,
        unit,
    }
}

fn show(sys: &Sys, unit: &str) -> Result<UnitState, String> {
    let argv = [
        SYSTEMCTL,
        "show",
        "-p",
        "LoadState",
        "-p",
        "ActiveState",
        "--",
        unit,
    ];
    let ran = sys.runner.run(&argv)?;
    if ran.code != Some(0) {
        return Err(format!(
            "systemctl show {unit} exited {}: {}",
            ran.code
                .map_or("by a signal".to_string(), |c| c.to_string()),
            ran.stderr.trim()
        ));
    }
    parse_show(&ran.stdout)
}

/// [`read`] on this system, `systemctl` run only if it passes `doctor`'s program check (root's,
/// all the way up), bounded by `doctor`'s child timeout. `run`, `doctor` and the root step use
/// it.
pub fn read_system(user: &str) -> Facts {
    let runner = SystemRunner {
        timeout: CHILD_TIMEOUT,
    };
    let env = |k: &str| std::env::var(k).ok();
    let sys = Sys {
        root: Path::new("/"),
        owner: 0,
        users: &SystemUsers,
        runner: &runner,
        env: &env,
        now: time::OffsetDateTime::now_utc(),
        uid: nix::unistd::getuid().as_raw(),
    };
    if let Err(why) = verified(&sys, SYSTEMCTL) {
        let mut facts = read(
            &Sys {
                runner: &NotRun,
                ..sys
            },
            user,
        );
        facts.unit = Err(not_run(SYSTEMCTL, &why));
        return facts;
    }
    read(&sys, user)
}

/// A runner that runs nothing: `systemctl` did not pass the program check.
struct NotRun;

impl crate::doctor::sys::Runner for NotRun {
    fn run(&self, _: &[&str]) -> Result<crate::doctor::sys::Ran, String> {
        Err("not run".to_string())
    }
}

//! `doctor` run as root: the root half's rows, then the driver half in a child that runs as the
//! driver user (its uid, gid and supplementary groups, a clean environment), one report and one
//! exit code for both.

use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use nix::unistd::{Gid, Uid};

use super::report::Report;
use super::root::root_rows;
use super::sys::{Sys, UserInfo, Users};
use crate::config::BuildConfig;

/// The group whose members may reach the session socket; the driver user must be in it.
const DRIVERS_GROUP: &str = "factoryctl-drivers";

/// The exit code of a child that could still become root after the drop: it never execs.
const STILL_ROOT: i32 = 126;

/// The driver half's whole environment: nothing of root's reaches it.
pub fn driver_env(driver: &UserInfo) -> Vec<(String, String)> {
    vec![
        ("HOME".into(), driver.home.to_string_lossy().into_owned()),
        ("USER".into(), driver.name.clone()),
        ("LOGNAME".into(), driver.name.clone()),
        ("PATH".into(), "/usr/local/bin:/usr/bin".into()),
        ("LANG".into(), "C.UTF-8".into()),
    ]
}

/// The child that runs the driver half: `<exe> --color <when> doctor <build> --after-root`,
/// with the environment cleared and set to HOME=<driver home>, USER and LOGNAME=<driver>,
/// PATH=/usr/local/bin:/usr/bin, LANG=C.UTF-8; current folder the driver's home; stdin
/// /dev/null; stdout and stderr inherited. The privilege drop is installed by `drop_to`.
pub fn driver_command(exe: &Path, build: &str, color: &str, driver: &UserInfo) -> Command {
    let mut cmd = Command::new(exe);
    cmd.args(["--color", color, "doctor", build, "--after-root"])
        .env_clear()
        .envs(driver_env(driver))
        .current_dir(&driver.home)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    cmd
}

/// Installs, through `pre_exec`, in this order: setgroups(groups), setgid(gid),
/// setuid(uid); then a check that setuid(0) now fails, else the child exits 126 before exec.
/// `groups` is computed by the caller before the fork (getgrouplist allocates).
pub fn drop_to(cmd: &mut Command, driver: &UserInfo, groups: &[u32]) {
    // Every value the child needs is built here, before the fork.
    let groups: Vec<Gid> = groups.iter().map(|g| Gid::from_raw(*g)).collect();
    let gid = Gid::from_raw(driver.gid);
    let uid = Uid::from_raw(driver.uid);
    let root = Uid::from_raw(0);
    // SAFETY: the closure runs in the forked child before exec. It calls only async-signal-safe
    // functions (`setgroups`, `setgid`, `setuid`, `_exit`) on values built before the fork, and
    // allocates nothing: an error becomes an `io::Error` from its raw errno, with no allocation.
    unsafe {
        cmd.pre_exec(move || {
            nix::unistd::setgroups(&groups).map_err(io::Error::from)?;
            nix::unistd::setgid(gid).map_err(io::Error::from)?;
            nix::unistd::setuid(uid).map_err(io::Error::from)?;
            if nix::unistd::setuid(root).is_ok() {
                nix::libc::_exit(STILL_ROOT);
            }
            Ok(())
        });
    }
}

/// The driver half, run as root: looks up the driver user and its groups, then (when the binary
/// passed its check, `exe`) spawns `driver_command` with `drop_to` through `spawn` and folds the
/// child's exit into the report. A missing account means no spawn and a `✗`.
pub fn driver_half(
    users: &dyn Users,
    cfg: &BuildConfig,
    exe: Result<&Path, &str>,
    color: &str,
    spawn: &dyn Fn(Command) -> io::Result<ExitStatus>,
    r: &mut Report,
) {
    let name = &cfg.driver_user;
    let not_run = "the driver user's checks were not run";
    let Some(driver) = users.user(name) else {
        r.fail(
            "driver half",
            &format!(
                "there is no user {name}; create the driver user the build's config names. \
                 {not_run}"
            ),
        );
        return;
    };
    if users.group_gid(DRIVERS_GROUP).is_none() {
        r.fail(
            "driver half",
            &format!(
                "there is no group {DRIVERS_GROUP}; create it and add {name} to it. {not_run}"
            ),
        );
        return;
    }
    let groups = users.groups_of(&driver);
    r.heading(&format!(
        "factoryctl doctor {}: the driver user's checks (as {name})",
        cfg.name
    ));
    let exe = match exe {
        Ok(p) => p,
        Err(why) => {
            r.fail(
                "factoryctl binary",
                &format!("{why}. Install factoryctl root-owned (the package does). {not_run}"),
            );
            return;
        }
    };
    let mut cmd = driver_command(exe, &cfg.name, color, &driver);
    drop_to(&mut cmd, &driver, &groups);
    match spawn(cmd) {
        Ok(status) => match (status.code(), status.signal()) {
            (Some(0), _) => {}
            // The child wrote its own `✗` lines.
            (Some(1), _) => r.mark_failed(),
            (Some(code), _) => r.fail(
                "driver half",
                &format!("it ended with code {code}; run it again, and report it if it repeats"),
            ),
            (None, Some(sig)) => r.fail(
                "driver half",
                &format!("it ended with signal {sig}; run it again, and report it if it repeats"),
            ),
            (None, None) => r.fail(
                "driver half",
                "it ended with no code and no signal; run it again",
            ),
        },
        Err(e) => r.fail(
            "driver half",
            &format!("it could not be started as {name}: {e}. {not_run}"),
        ),
    }
}

/// `doctor` as root: the heading, the root half's rows, then the driver half.
pub fn root_then_driver(
    sys: &Sys,
    cfg: &BuildConfig,
    users: &dyn Users,
    exe: Result<&Path, &str>,
    color: &str,
    spawn: &dyn Fn(Command) -> io::Result<ExitStatus>,
    r: &mut Report,
) {
    r.heading(&format!(
        "factoryctl doctor {}: the checks only root can make",
        cfg.name
    ));
    root_rows(sys, cfg, r);
    driver_half(users, cfg, exe, color, spawn, r);
}

//! `doctor` run as root: the root half's rows, then the driver half in a child that runs as the
//! driver user (its uid, gid and supplementary groups, a clean environment), one report and one
//! exit code for both.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nix::unistd::{Gid, Uid};

use super::report::Report;
use super::root::root_rows;
use super::sys::{GroupEnd, SpawnFail, Sys, UserInfo, Users, spawn_within, wait_group};
use crate::commands::Style;
use crate::config::{BuildConfig, DRIVERS_GROUP};
use crate::service::escape_controls;

/// The exit code of a child that could still become root after the drop: it never execs.
const STILL_ROOT: i32 = 126;

/// How long the driver half may take, all its checks together, before its process group is
/// killed.
pub const DRIVER_HALF_TIMEOUT: Duration = Duration::from_secs(600);

/// The longest line copied from the child as one; a longer one is cut into several.
const LINE_MAX: u64 = 64 * 1024;

/// How the driver half's child ended.
#[derive(Debug)]
pub enum ChildEnd {
    /// It exited; `true` when it wrote a `✗ ` line (an exit 1 without one ended before its
    /// checks).
    Exited(ExitStatus, bool),
    /// Not finished at this deadline: killed, with its process group; or, when its spawn had not
    /// returned by then (a child held before it started its program), left to the thread that
    /// spawns it, which ends its group and reaps it if and when the spawn returns
    /// ([`super::sys::spawn_within`]).
    TimedOut(Duration),
    NotStarted(io::Error),
    /// Started, but waiting for it failed; its process group was killed.
    Lost(io::Error),
}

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
/// /dev/null; stdout and stderr pipes (`run_child` copies them), so the child never holds
/// root's terminal. The privilege drop is installed by `drop_to`.
pub fn driver_command(exe: &Path, build: &str, color: &str, driver: &UserInfo) -> Command {
    let mut cmd = clean_command(exe, driver);
    cmd.args(["--color", color, "doctor", build, "--after-root"]);
    cmd
}

/// What every child run as the driver user starts from: `exe` with [`driver_env`] as its whole
/// environment, in the driver's home, stdin `/dev/null`, stdout and stderr pipes.
pub fn clean_command(exe: &Path, driver: &UserInfo) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env_clear()
        .envs(driver_env(driver))
        .current_dir(&driver.home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// Installs, through `pre_exec`, in this order: setsid() (a new session with no controlling
/// terminal, the child its process group's leader), setgroups(groups), setgid(gid),
/// setuid(uid); then a check that setuid(0) and setgid(0) now fail, else the child exits 126
/// before exec. Last, `SIGINT`, `SIGTERM` and `SIGHUP` are unblocked, so a child started while
/// `init checkouts` blocks them ([`super::sys::Interrupts`]) does not inherit the block.
/// `groups` is computed by the caller before the fork (getgrouplist allocates).
pub fn drop_to(cmd: &mut Command, driver: &UserInfo, groups: &[u32]) {
    // Every value the child needs is built here, before the fork.
    let groups: Vec<Gid> = groups.iter().map(|g| Gid::from_raw(*g)).collect();
    let gid = Gid::from_raw(driver.gid);
    let uid = Uid::from_raw(driver.uid);
    let root = Uid::from_raw(0);
    let root_gid = Gid::from_raw(0);
    let interrupts = super::sys::interrupt_signals();
    // SAFETY: the closure runs in the forked child before exec. It calls only async-signal-safe
    // functions (`setsid`, `setgroups`, `setgid`, `setuid`, `_exit`, `pthread_sigmask`) on
    // values built before the fork, and allocates nothing: an error becomes an `io::Error` from its raw errno, with no
    // allocation.
    #[allow(unsafe_code)]
    unsafe {
        cmd.pre_exec(move || {
            nix::unistd::setsid().map_err(io::Error::from)?;
            nix::unistd::setgroups(&groups).map_err(io::Error::from)?;
            nix::unistd::setgid(gid).map_err(io::Error::from)?;
            nix::unistd::setuid(uid).map_err(io::Error::from)?;
            if nix::unistd::setuid(root).is_ok() || nix::unistd::setgid(root_gid).is_ok() {
                nix::libc::_exit(STILL_ROOT);
            }
            interrupts.thread_unblock().map_err(io::Error::from)?;
            Ok(())
        });
    }
}

/// Copies `from` to `to` line by line as the lines arrive, each with its control characters
/// escaped (no control character but the tab reaches the terminal; a backslash is left as it
/// is, since the child's own lines are already escaped once, so a line reads as it does run
/// without sudo) and ended with a line break, a last unterminated one too. With `style`, a
/// line's leading mark (`✓`, `✗`, `!`) is painted in it. Sends, when `from` closes, whether a
/// line began `✗ `.
fn copy_lines(
    from: impl Read + Send + 'static,
    mut to: impl Write + Send + 'static,
    style: Option<Style>,
) -> mpsc::Receiver<bool> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut from = BufReader::new(from);
        let mut buf = Vec::new();
        let mut failed = false;
        loop {
            buf.clear();
            match (&mut from).take(LINE_MAX).read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if buf.last() == Some(&b'\n') {
                buf.pop();
            }
            let line = escape_controls(&String::from_utf8_lossy(&buf));
            failed |= line.starts_with("✗ ");
            let line = match style {
                Some(st) => paint_mark(st, &line),
                None => line,
            };
            if to
                .write_all(format!("{line}\n").as_bytes())
                .and_then(|()| to.flush())
                .is_err()
            {
                break;
            }
        }
        let _ = tx.send(failed);
    });
    rx
}

/// `line` with its leading report mark painted in `style`.
fn paint_mark(style: Style, line: &str) -> String {
    for (mark, paint) in [
        ("✓", Style::green as fn(Style, &str) -> String),
        ("✗", Style::red),
        ("!", Style::yellow),
    ] {
        if let Some(rest) = line.strip_prefix(mark)
            && rest.starts_with(' ')
        {
            return format!("{}{rest}", paint(style, mark));
        }
    }
    line.to_string()
}

/// Runs the driver half's child: its stdout and stderr through pipes, copied to `out` and
/// `err` line by line (escaped, the marks painted in `style`), so it never holds a terminal.
/// The child must lead its own process group (`drop_to`'s `setsid`). At `timeout` the group is
/// killed and the child reaped, unless its end is not seen soon after (`wait_group`); a
/// grandchild holding a pipe past it is killed the same way.
pub fn run_child(
    mut cmd: Command,
    style: Style,
    out: impl Write + Send + 'static,
    err: impl Write + Send + 'static,
    timeout: Duration,
) -> ChildEnd {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    // The start counts in the limit: a child stopped before it runs its program holds the spawn.
    let start = Instant::now();
    let mut child = match spawn_within(cmd, timeout) {
        Ok(c) => c,
        Err(SpawnFail::Failed(e)) => return ChildEnd::NotStarted(e),
        Err(SpawnFail::TimedOut) => return ChildEnd::TimedOut(timeout),
    };
    let copied: Vec<_> = [
        child.stdout.take().map(|r| copy_lines(r, out, Some(style))),
        child.stderr.take().map(|r| copy_lines(r, err, None)),
    ]
    .into_iter()
    .flatten()
    .collect();
    // The shared wait: the group is killed (at the deadline, or when a grandchild still holds a
    // pipe) only while the child is unreaped, and the child is reaped after.
    match wait_group(&mut child, start, timeout, copied) {
        // The first reader is stdout's, where the check lines are.
        Ok(GroupEnd::Done(status, failed)) => {
            ChildEnd::Exited(status, failed.first().copied().unwrap_or(false))
        }
        Ok(GroupEnd::TimedOut) => ChildEnd::TimedOut(timeout),
        Err(e) => ChildEnd::Lost(e),
    }
}

/// A duration as the report says it: whole minutes when it is some, else seconds.
fn say(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 && s.is_multiple_of(60) {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// This process's own binary, when it is safe to run as another user: root's, as every folder on
/// its way, and not writable by group or others. `Err` is the reason.
pub fn own_exe() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("its own path is unknown: {e}"))?;
    crate::service::home::check_tool(&exe)?;
    Ok(exe)
}

/// The build's driver user and every gid it is in, when root may start a child as it: it exists,
/// is not privileged (uid, gid or a group 0), and is in `factoryctl-drivers`. `Err` is the
/// problem and what to do, ended with its `.` or `;`: the caller adds what was not done.
pub fn driver_account(
    users: &dyn Users,
    cfg: &BuildConfig,
) -> Result<(UserInfo, Vec<u32>), String> {
    let name = &cfg.driver_user;
    let Some(driver) = users.user(name) else {
        return Err(format!(
            "there is no user {name}; create the driver user the build's config names."
        ));
    };
    if driver.uid == 0 || driver.gid == 0 {
        return Err(format!(
            "the driver user {name} has uid/gid 0; it must be an unprivileged account."
        ));
    }
    let Some(drivers_gid) = users.group_gid(DRIVERS_GROUP) else {
        return Err(format!(
            "there is no group {DRIVERS_GROUP}; create it and add {name} to it."
        ));
    };
    let groups = users.groups_of(&driver);
    if groups.contains(&0) {
        return Err(format!(
            "the driver user {name} is in the root group (gid 0); it must be an unprivileged \
             account."
        ));
    }
    if !groups.contains(&drivers_gid) {
        return Err(format!(
            "{name} is not in {DRIVERS_GROUP} (sudo usermod -aG {DRIVERS_GROUP} {name});"
        ));
    }
    Ok((driver, groups))
}

/// The driver half, run as root: looks up the driver user and its groups, refuses a
/// privileged driver or one outside `factoryctl-drivers`, then (when the binary passed its
/// check, `exe`) runs `driver_command` with `drop_to` through `spawn` and folds the child's end
/// into the report. Every refusal means no spawn and a `✗`. The child is always told
/// `--color never`: its lines are painted again by `run_child` in the parent's style.
pub fn driver_half(
    users: &dyn Users,
    cfg: &BuildConfig,
    exe: Result<&Path, &str>,
    spawn: &dyn Fn(Command) -> ChildEnd,
    r: &mut Report,
) {
    let name = &cfg.driver_user;
    let not_run = "the driver user's checks were not run";
    let (driver, groups) = match driver_account(users, cfg) {
        Ok(found) => found,
        Err(problem) => {
            r.fail("driver half", &format!("{problem} {not_run}"));
            return;
        }
    };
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
    let mut cmd = driver_command(exe, &cfg.name, "never", &driver);
    drop_to(&mut cmd, &driver, &groups);
    let again = "run it again, and report it if it repeats";
    match spawn(cmd) {
        ChildEnd::Exited(status, wrote_fail) => match (status.code(), status.signal()) {
            (Some(0), _) => {}
            // The child wrote its own `✗` lines.
            (Some(1), _) if wrote_fail => r.mark_failed(),
            // It failed before any check (its error went to standard error).
            (Some(1), _) => r.fail(
                "driver half",
                "it ended before its checks; see the error above",
            ),
            (Some(code), _) => r.fail(
                "driver half",
                &format!("it ended with code {code}; {again}"),
            ),
            (None, Some(sig)) => r.fail(
                "driver half",
                &format!("it ended with signal {sig}; {again}"),
            ),
            (None, None) => r.fail(
                "driver half",
                "it ended with no code and no signal; run it again",
            ),
        },
        ChildEnd::TimedOut(d) => r.fail(
            "driver half",
            &format!("did not finish in {}; {again}", say(d)),
        ),
        ChildEnd::NotStarted(e) => r.fail(
            "driver half",
            &format!("it could not be started as {name}: {e}. {not_run}"),
        ),
        ChildEnd::Lost(e) => r.fail(
            "driver half",
            &format!("it could not be waited for: {e}; it was killed. {again}"),
        ),
    }
}

/// `doctor` as root: the heading, the root half's rows, then the driver half.
pub fn root_then_driver(
    sys: &Sys,
    cfg: &BuildConfig,
    users: &dyn Users,
    exe: Result<&Path, &str>,
    spawn: &dyn Fn(Command) -> ChildEnd,
    r: &mut Report,
) {
    r.heading(&format!(
        "factoryctl doctor {}: the checks only root can make",
        cfg.name
    ));
    root_rows(sys, cfg, r);
    driver_half(users, cfg, exe, spawn, r);
}

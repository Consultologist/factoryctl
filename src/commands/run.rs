//! `factoryctl run foreground|background <build> [--from <area>]`.
//!
//! Wiring only: the real dependencies go into the driver here, and the loop, the checks and
//! the events live elsewhere. `run background` is `run foreground` under the driver user's
//! systemd service, which sets `FACTORYCTL_MODE=background`; that variable is the only thing
//! `run foreground` reads from the environment besides the key check, and it never names a path.

use super::{notifier_for, plain};
use crate::config::{BuildConfig, Notify};
use crate::doctor::sys::BoundedGh;
use crate::driver::{
    ConfigMeta, Driver, Preflight, ProcProbe, RealTamper, Refusal, RunEnd, SystemMeta, preflight,
    record_setup_failure, run_driver,
    signals::{self, Watch},
};
use crate::events::{EventLog, rfc3339};
use crate::gate::run::{Clock, SystemClock, WatchedClock};
use crate::github::Gh;
use crate::guard::CONFIG_DIR;
use crate::notify::{Notifier, Ntfy, SilenceWatch};
use crate::protected::Protected;
use crate::session::SocketStarter;
use crate::state::{DriverStatus, Mode, RunLock, StatePaths, lock, write_atomic};
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

/// The variable the unit sets.
pub const MODE_VAR: &str = "FACTORYCTL_MODE";

/// The wait between two tries of the checks in a background run whose failures may clear by
/// themselves (GitHub, the session socket).
pub const SETUP_RETRY: Duration = Duration::from_secs(60);

/// How long a background run keeps trying those checks, in all, before it gives up.
pub const SETUP_RETRY_FOR: Duration = Duration::from_secs(10 * 60);

/// The driver's user service, from the build's name.
pub fn unit(build: &str) -> String {
    format!("factoryctl-driver@{build}.service")
}

/// The arguments of `systemctl` for `enable` (which also starts the unit) or `disable`.
pub fn systemctl_args(action: &str, build: &str) -> Vec<String> {
    let mut args = vec!["--user".to_string(), action.to_string()];
    if action == "enable" {
        args.push("--now".to_string());
    }
    args.push(unit(build));
    args
}

/// The text of an environment value; bytes that are not UTF-8 become U+FFFD, the value is kept.
pub fn env_text(v: OsString) -> String {
    v.to_string_lossy().into_owned()
}

/// The production lookup `preflight` gets.
pub fn real_env(k: &str) -> Option<String> {
    std::env::var_os(k).map(env_text)
}

/// `--from` must name a configured area; otherwise the usage error clap would print (exit 2).
pub fn check_from(cfg: &BuildConfig, from: Option<&str>) -> Result<(), String> {
    match from {
        Some(a) if !cfg.areas.ids.iter().any(|id| id == a) => Err(format!(
            "error: invalid value '{a}' for '--from <AREA>': not an area of build {} (its areas: {})\n\n\
             For more information, try '--help'.",
            cfg.name,
            cfg.areas.ids.join(", ")
        )),
        _ => Ok(()),
    }
}

/// Where `run background` leaves `--from` for the service.
pub fn from_file(paths: &StatePaths) -> PathBuf {
    paths.dir.join("from")
}

/// The area `run background --from` left, read and deleted; `None` when there is none.
pub fn take_from(paths: &StatePaths) -> Result<Option<String>, String> {
    let file = from_file(paths);
    match std::fs::read_to_string(&file) {
        Ok(text) => {
            std::fs::remove_file(&file).map_err(|e| from_problem(&file, &e))?;
            Ok(Some(text.trim().to_string()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(from_problem(&file, &e)),
    }
}

/// The sentence for a `--from` file that cannot be read or removed.
fn from_problem(file: &Path, e: &std::io::Error) -> String {
    format!(
        "Cannot use {}: {e}. It is the driver user's file in the state folder: check its owner \
         and mode, remove it, then run again.",
        file.display()
    )
}

/// The part of `run foreground` after the checks: runs the driver, holding `lock` until the
/// run ends. Returns the exit code.
pub fn run_with(d: &Driver, from: Option<&str>, lock: RunLock) -> u8 {
    let end: RunEnd = run_driver(d, from);
    drop(lock);
    end.code
}

/// Runs `body`, then, in a background run, disables the service whatever the body returned,
/// and also when it panics (a drop guard; a failure is printed, never fatal): the service must
/// not start again at the next boot.
pub fn with_disable(
    background: bool,
    disable: &dyn Fn() -> Result<(), String>,
    err: &mut dyn std::io::Write,
    body: impl FnOnce(&mut dyn std::io::Write) -> u8,
) -> u8 {
    /// Disables on drop while armed: only reached armed when a panic unwinds through `body`.
    struct Disable<'a> {
        armed: bool,
        disable: &'a dyn Fn() -> Result<(), String>,
    }
    impl Drop for Disable<'_> {
        fn drop(&mut self) {
            if self.armed
                && let Err(e) = (self.disable)()
            {
                eprintln!("factoryctl: {e}");
            }
        }
    }
    let mut guard = Disable {
        armed: background,
        disable,
    };
    let code = body(err);
    // Returned normally: disabled here, so a failure goes to `err`.
    guard.armed = false;
    if background && let Err(e) = disable() {
        let _ = writeln!(err, "factoryctl: {e}");
    }
    code
}

/// What to add to a `systemctl --user` failure that comes from a missing runtime folder (no
/// user bus): how to run it from the driver user's own session. Empty for any other failure.
pub fn runtime_hint(stderr: &str, user: &str, uid: u32) -> String {
    let s = stderr.to_lowercase();
    let no_bus = s.contains("bus") || s.contains("xdg_runtime_dir") || s.contains("/run/user");
    if !no_bus {
        return String::new();
    }
    crate::state::lock::runtime_folder_hint(user, uid)
}

fn systemctl(action: &str, build: &str) -> Result<(), String> {
    let args = systemctl_args(action, build);
    let shown = format!("systemctl {}", args.join(" "));
    let uid = nix::unistd::getuid().as_raw();
    let runtime = Path::new("/run/user").join(uid.to_string());
    match Command::new("systemctl").args(&args).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr);
            let mut hint = runtime_hint(&stderr, &super::current_user(), uid);
            if hint.is_empty() && !runtime.exists() {
                hint = runtime_hint("/run/user", &super::current_user(), uid);
            }
            Err(format!(
                "`{shown}` failed ({}): {}.{hint}",
                o.status,
                plain(stderr.trim())
            ))
        }
        Err(e) => Err(format!(
            "Cannot run `{shown}`: {e}. Check that systemd is installed and `systemctl` is on \
             the driver user's path."
        )),
    }
}

/// Builds `Preflight` with the real system (the session socket, the process probe, the tamper
/// check, the lock folder and config path of the current user and build) and hands it to `f`.
/// `run`'s preflight and `doctor`'s read-only checks both build it here, so they check the same
/// things.
///
/// `others` are the other builds' configs, which `preflight` checks this build's apart from
/// (`doctor`'s read-only checks do not use them: its `builds apart` row reads them itself).
pub(crate) fn with_real_preflight<T>(
    cfg: &BuildConfig,
    others: &[BuildConfig],
    paths: &StatePaths,
    gh: &dyn Gh,
    protected: &Protected,
    f: impl FnOnce(&Preflight) -> T,
) -> T {
    let starter = SocketStarter::for_build(&cfg.name);
    let tamper = RealTamper { gh, cfg, protected };
    let lock_dir = lock::dir_for(nix::unistd::getuid().as_raw());
    let config_path = Path::new(CONFIG_DIR).join(format!("{}.toml", cfg.name));
    let p = Preflight {
        gh,
        starter: &starter,
        probe: &ProcProbe,
        tamper: &tamper,
        cfg,
        paths,
        config_path: &config_path,
        lock_dir: &lock_dir,
        files: &crate::driver::SystemLstat,
        settings_root: std::path::Path::new(crate::session_settings::SETTINGS_ROOT),
        gh_program: Path::new("/usr/bin/gh"),
        tool_root: Path::new("/"),
        tool_owner: 0,
        users: &crate::doctor::sys::SystemUsers,
        tool_config: Path::new(crate::config::tool::TOOL_CONFIG),
        tool_config_owner: 0,
        others,
        server_lock: lock::ServerLockAt::installed(),
    };
    f(&p)
}

/// Checks (exit 5 and every problem printed, or the lock held), with the real system.
fn real_preflight(
    cfg: &BuildConfig,
    paths: &StatePaths,
    gh: &dyn Gh,
    protected: &Protected,
    unchanged: Unchanged,
) -> Result<RunLock, Refusal> {
    // The other builds' configs, for the builds kept apart (choice 8, #85): one that cannot be
    // read refuses, naming it.
    let dir = Path::new(CONFIG_DIR);
    let others = crate::config::load_others(dir, &cfg.name).map_err(|e| Refusal {
        problems: vec![crate::config::other_unreadable(dir, &e)],
        lock: None,
        transient: false,
    })?;
    with_real_preflight(cfg, &others, paths, gh, protected, |p| {
        preflight(p, &real_env, &SystemMeta as &dyn ConfigMeta, unchanged)
    })
}

fn print_problems(err: &mut dyn std::io::Write, problems: &[String]) {
    for p in problems {
        let _ = writeln!(err, "factoryctl: {}", plain(p));
    }
}

type Loader<'a> = &'a dyn Fn(&str) -> Result<(BuildConfig, StatePaths), String>;
/// The checks before the loop, on a config and what was worked out from it. A `Checker` asks the
/// [`Unchanged`] it is given once it holds the lock, before any other check.
type Checker<'a> = &'a dyn Fn(
    &BuildConfig,
    &StatePaths,
    &dyn Gh,
    &Protected,
    Unchanged,
) -> Result<RunLock, Refusal>;

/// Whether the installed config is still the one the run read before it held the lock; `Err` is
/// the problem the run is refused with.
pub type Unchanged<'a> = &'a dyn Fn() -> Result<(), String>;

/// What the checks before the loop are run with.
pub struct Setup<'a> {
    pub cfg: &'a BuildConfig,
    pub paths: &'a StatePaths,
    pub clock: &'a dyn Clock,
    pub notifier: &'a dyn Notifier,
    /// How the run was asked for, for `driver.json`.
    pub mode: Mode,
    /// Run by the driver's service: nobody is at a terminal, so a refusal before the lock is
    /// notified and transient failures are tried again.
    pub unattended: bool,
}

/// Runs `check` (preflight) until it passes, returning the lock, or gives up with exit 5.
///
/// A refusal before the lock (check 1, the lock itself) is only printed, and also notified in a
/// background run; nothing is written. A refusal after the lock writes `run_ended` (`setup`,
/// the problems), notifies and sets `last_exit`, under the lock. A background run first tries
/// again a refusal whose every problem may clear by itself, a minute apart, for up to
/// [`SETUP_RETRY_FOR`] in all.
pub fn checked(
    s: &Setup,
    check: &mut dyn FnMut() -> Result<RunLock, Refusal>,
    err: &mut dyn std::io::Write,
) -> Result<RunLock, u8> {
    let run = s.clock.now();
    let limit = time::Duration::try_from(SETUP_RETRY_FOR).unwrap_or(time::Duration::ZERO);
    loop {
        let refusal = match check() {
            Ok(lock) => return Ok(lock),
            Err(r) => r,
        };
        print_problems(err, &refusal.problems);
        let Some(lock) = refusal.lock else {
            notify_early(s, &refusal.problems, err);
            return Err(5);
        };
        if s.unattended && refusal.transient && s.clock.now() - run < limit {
            let _ = writeln!(
                err,
                "factoryctl: these may pass by themselves (GitHub, the session socket): the \
                 checks run again in {} seconds.",
                SETUP_RETRY.as_secs()
            );
            // The next try takes the lock again.
            drop(lock);
            s.clock.sleep(SETUP_RETRY);
            continue;
        }
        record_setup_failure(
            s.cfg,
            s.paths,
            s.notifier,
            s.mode,
            run,
            s.clock.now(),
            &refusal.problems,
        );
        drop(lock);
        return Err(5);
    }
}

/// A background run that ends before the lock is taken writes nothing, but notifies: nobody is
/// at a terminal to read what it printed.
fn notify_early(s: &Setup, problems: &[String], err: &mut dyn std::io::Write) {
    if !s.unattended {
        return;
    }
    let b = &s.cfg.name;
    let text = format!("build {b} did not start: {}", problems.join("; "));
    if let Err(e) = s.notifier.notify(&format!("factoryctl {b}"), &text) {
        let _ = writeln!(err, "factoryctl: the notification failed: {e}");
    }
}

/// `run foreground`. The exit code.
pub fn foreground(build: &str, from_arg: Option<&str>) -> u8 {
    let background = std::env::var_os(MODE_VAR).is_some_and(|v| v == "background");
    foreground_with(
        build,
        from_arg,
        background,
        &real_wiring(),
        &|| systemctl("disable", build),
        &mut std::io::stderr(),
    )
}

/// The system parts of `run`, passed in so tests use fakes.
pub struct Wiring<'a> {
    pub load: Loader<'a>,
    pub check: Checker<'a>,
    /// Every other installed config read and kept apart from the build's (0.4.0, choices 2, 8
    /// and 9): `Err` names the file and what to do.
    pub builds_apart: &'a dyn Fn(&str) -> Result<(), String>,
    /// The build's notifier.
    pub notifier: &'a dyn Fn(&BuildConfig) -> Box<dyn Notifier>,
    /// The clock of the checks' retries.
    pub clock: &'a dyn Clock,
}

fn real_wiring() -> Wiring<'static> {
    Wiring {
        load: &|b| super::load(b),
        check: &real_preflight,
        builds_apart: &|b| builds_apart_in(Path::new(CONFIG_DIR), b),
        notifier: &notifier_for,
        clock: &SystemClock,
    }
}

/// [`Unchanged`] for `cfg`: loads the config again and compares. An `add` may have written it
/// between the run's first read and the lock, in a background run's wait between two tries of the
/// checks above all. Everything the run works with (the paths, the protected list, the tamper
/// check) comes from `cfg`, so a run that passes here uses the installed config throughout.
fn unchanged(w: &Wiring, build: &str, cfg: &BuildConfig) -> Result<(), String> {
    const CHANGED: &str =
        "the config changed while the run started; nothing was started: run again";
    match (w.load)(build) {
        Ok((now, _)) if now == *cfg => Ok(()),
        Ok(_) => Err(CHANGED.to_string()),
        Err(e) => Err(format!("{CHANGED} once the config loads. {e}")),
    }
}

/// `build`'s config and every other one in `dir` read and kept apart
/// ([`load_with_others`](crate::config::load_with_others)), so that any installed build runs
/// while the others stay installed. `Err` is the problem (`builds_clash`, naming the file) and
/// what to do.
pub fn builds_apart_in(dir: &Path, build: &str) -> Result<(), String> {
    crate::config::load_with_others(dir, build)
        .map(|_| ())
        .map_err(|e| {
            format!("{e}.\nChange a config only when no build runs, then run the build again.")
        })
}

/// Exit 3 for the owner (`builds_clash`): the run stops before any check that could reach a
/// session.
const BUILDS_CLASH_EXIT: u8 = 3;

/// `run foreground` with its system parts passed in. In a background run the service is
/// disabled (`disable`) on every path out, including every early one.
pub fn foreground_with(
    build: &str,
    from_arg: Option<&str>,
    background: bool,
    w: &Wiring,
    disable: &dyn Fn() -> Result<(), String>,
    err: &mut dyn std::io::Write,
) -> u8 {
    with_disable(background, disable, err, |err| {
        foreground_inner(build, from_arg, background, w, err)
    })
}

fn foreground_inner(
    build: &str,
    from_arg: Option<&str>,
    background: bool,
    w: &Wiring,
    err: &mut dyn std::io::Write,
) -> u8 {
    let (cfg, paths) = match (w.load)(build) {
        Ok(x) => x,
        Err(e) => {
            let _ = writeln!(err, "factoryctl: {e}");
            return 5;
        }
    };
    if let Err(e) = check_from(&cfg, from_arg) {
        let _ = writeln!(err, "{e}");
        return 2;
    }
    let notifier = (w.notifier)(&cfg);
    let setup = Setup {
        cfg: &cfg,
        paths: &paths,
        clock: w.clock,
        notifier: notifier.as_ref(),
        mode: if background {
            Mode::Background
        } else {
            Mode::Foreground
        },
        unattended: background,
    };
    // Before the checks: nothing may be written, but a background run is not silent.
    let early = |err: &mut dyn std::io::Write, problem: String| {
        let problems = [problem];
        print_problems(err, &problems);
        notify_early(&setup, &problems, err);
        5
    };
    // The other builds' configs read and kept apart: before any check, so no session (not
    // even preflight's doctor session) is asked for beside a config that cannot be read or
    // clashes.
    if let Err(e) = (w.builds_apart)(build) {
        let problems = [e];
        print_problems(err, &problems);
        notify_early(&setup, &problems, err);
        return BUILDS_CLASH_EXIT;
    }
    let from = match (from_arg, background) {
        (Some(a), _) => Some(a.to_string()),
        (None, true) => match take_from(&paths) {
            Ok(f) => f,
            Err(e) => return early(err, e),
        },
        (None, false) => None,
    };
    let protected = match Protected::for_build(&cfg) {
        Ok(p) => p,
        Err(e) => return early(err, e.to_string()),
    };
    let gh = BoundedGh::new();
    let lock = match checked(
        &setup,
        &mut || (w.check)(&cfg, &paths, &gh, &protected, &|| unchanged(w, build, &cfg)),
        err,
    ) {
        Ok(l) => l,
        Err(code) => return code,
    };
    let started = time::OffsetDateTime::now_utc();
    let log = match EventLog::open(&paths, &cfg.name, started) {
        // A closed pipe is not an error of the build: the line is dropped.
        Ok(l) => l.with_echo(|line| {
            let _ = writeln!(std::io::stdout(), "{}", plain(line));
        }),
        // No log to write `run_ended` to: printed, and notified in a background run, which
        // nobody watches, so it is never silent. The lock is released on return.
        Err(e) => {
            let problems = [format!(
                "Cannot write {}: {e}. Check that the state folder is the driver user's and has \
                 free space, then run again.",
                paths.driver_log().display()
            )];
            print_problems(err, &problems);
            notify_early(&setup, &problems, err);
            // Best effort, for `status`: a failure here is ignored (the error is out already).
            if background {
                let _ = DriverStatus {
                    run: rfc3339(started),
                    mode: Mode::Background,
                    area: None,
                    session: None,
                    session_started: None,
                    last_exit: Some(5),
                    waiting: None,
                    wait_until: None,
                }
                .write(&paths);
            }
            return 5;
        }
    };
    let log = Arc::new(log);
    let _watch = match &cfg.notify {
        Notify::None => None,
        Notify::Ntfy {
            topic,
            server,
            silent_hours,
        } => {
            let last = Arc::clone(&log);
            let state = paths.clone();
            Some(SilenceWatch::start(
                &cfg.name,
                Arc::new(Ntfy {
                    server: server.clone(),
                    topic: topic.clone(),
                }) as Arc<dyn Notifier>,
                // No silence while `driver.json` says the driver is waiting out a failed session.
                Arc::new(move || {
                    let waiting = DriverStatus::read(&state)
                        .ok()
                        .flatten()
                        .is_some_and(|s| s.waiting.is_some());
                    crate::notify::silent_since(
                        last.last_time(),
                        waiting,
                        time::OffsetDateTime::now_utc(),
                    )
                }),
                *silent_hours,
                Arc::new(SystemClock) as Arc<dyn Clock + Send + Sync>,
                Arc::new(|e| eprintln!("factoryctl: the notification failed: {e}")),
            ))
        }
    };
    let starter = SocketStarter::for_build(&cfg.name);
    // The driver's own GitHub: a read within a minute, a write within two (0.2.0, Task 15).
    let gh = BoundedGh::for_driver();
    let tamper = RealTamper {
        gh: &gh,
        cfg: &cfg,
        protected: &protected,
    };
    // From here SIGTERM and SIGINT end the run through the driver's watch, which also reads
    // the stop file for `abort`, in every wait and while a session runs.
    if let Err(e) = signals::install() {
        let problems = [e];
        print_problems(err, &problems);
        record_setup_failure(
            &cfg,
            &paths,
            notifier.as_ref(),
            setup.mode,
            started,
            time::OffsetDateTime::now_utc(),
            &problems,
        );
        return 5;
    }
    let watch = Watch::new(&paths);
    let watch_fn = || watch.check();
    let clock = WatchedClock {
        inner: &SystemClock,
        watch: &watch_fn,
    };
    let d = Driver {
        gh: &gh,
        clock: &clock,
        starter: &starter,
        notifier: notifier.as_ref(),
        probe: &ProcProbe,
        tamper: &tamper,
        cfg: &cfg,
        protected: &protected,
        paths: &paths,
        log: &log,
        mode: if background {
            Mode::Background
        } else {
            Mode::Foreground
        },
        config_dir: Path::new(CONFIG_DIR),
        usage_missed: Default::default(),
        tool_config: Path::new(crate::config::tool::TOOL_CONFIG),
        tool_config_owner: 0,
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
    };
    run_with(&d, from.as_deref(), lock)
}

/// `run background`. The exit code.
pub fn background(build: &str, from_arg: Option<&str>) -> u8 {
    background_with(
        build,
        from_arg,
        &real_wiring(),
        &|| systemctl("enable", build),
        &mut std::io::stderr(),
    )
}

/// `run background` with its system parts passed in. It runs the checks at the terminal first
/// (no retries: someone is there to read them), then enables the service, which runs them
/// again.
pub fn background_with(
    build: &str,
    from_arg: Option<&str>,
    w: &Wiring,
    enable: &dyn Fn() -> Result<(), String>,
    err: &mut dyn std::io::Write,
) -> u8 {
    let (cfg, paths) = match (w.load)(build) {
        Ok(x) => x,
        Err(e) => {
            let _ = writeln!(err, "factoryctl: {e}");
            return 5;
        }
    };
    if let Err(e) = check_from(&cfg, from_arg) {
        let _ = writeln!(err, "{e}");
        return 2;
    }
    if let Err(e) = (w.builds_apart)(build) {
        print_problems(err, &[e]);
        return BUILDS_CLASH_EXIT;
    }
    let protected = match Protected::for_build(&cfg) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "factoryctl: {e}");
            return 5;
        }
    };
    let gh = BoundedGh::new();
    let notifier = (w.notifier)(&cfg);
    let setup = Setup {
        cfg: &cfg,
        paths: &paths,
        clock: w.clock,
        notifier: notifier.as_ref(),
        mode: Mode::Background,
        unattended: false,
    };
    let lock = match checked(
        &setup,
        &mut || (w.check)(&cfg, &paths, &gh, &protected, &|| unchanged(w, build, &cfg)),
        err,
    ) {
        Ok(l) => l,
        Err(code) => return code,
    };
    // The service takes the lock itself: release it first.
    drop(lock);
    // A first run has no state folder yet, and `from` is written into it.
    if let Err(e) = paths.ensure() {
        let _ = writeln!(
            err,
            "factoryctl: Cannot make the state folder {}: {e}. Check that the folder above it is \
             the driver user's, then run again.",
            paths.dir.display()
        );
        return 5;
    }
    let file = from_file(&paths);
    let left = match from_arg {
        Some(a) => write_atomic(&file, a.as_bytes()),
        None => match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    };
    if let Err(e) = left {
        let _ = writeln!(err, "factoryctl: {}", from_problem(&file, &e));
        return 5;
    }
    if let Err(e) = enable() {
        let _ = writeln!(err, "factoryctl: {e}");
        let _ = std::fs::remove_file(&file);
        return 5;
    }
    println!("{build} started as {}.", unit(build));
    println!("Follow it:  factoryctl log follow {build}");
    println!("Its state:  factoryctl status {build}");
    0
}

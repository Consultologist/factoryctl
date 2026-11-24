//! `factoryctl run foreground|background <build> [--from <area>]`.
//!
//! Wiring only: the real dependencies go into the driver here, and the loop, the checks and
//! the events live elsewhere. `run background` is `run foreground` under the driver user's
//! systemd service, which sets `FACTORYCTL_MODE=background`; that variable is the only thing
//! `run foreground` reads from the environment besides the key check, and it never names a path.

use super::{notifier_for, plain};
use crate::config::{BuildConfig, Notify};
use crate::driver::{
    ConfigMeta, Driver, Preflight, ProcProbe, RealTamper, RunEnd, SystemMeta, preflight, run_driver,
};
use crate::events::EventLog;
use crate::gate::run::{Clock, SystemClock};
use crate::github::cli::GhCli;
use crate::guard::CONFIG_DIR;
use crate::notify::{Notifier, Ntfy, SilenceWatch};
use crate::protected::Protected;
use crate::session::SocketStarter;
use crate::state::{Mode, RunLock, StatePaths, lock, write_atomic};
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

/// The variable the unit sets.
pub const MODE_VAR: &str = "FACTORYCTL_MODE";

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

/// An environment lookup for `preflight` over `get` (`std::env::var_os` in production). A value
/// that is not UTF-8 still counts as set, so a key hidden that way is refused all the same.
pub fn env_with(get: impl Fn(&str) -> Option<OsString>) -> impl Fn(&str) -> Option<String> {
    move |k| get(k).map(env_text)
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
            std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            Ok(Some(text.trim().to_string()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// The part of `run foreground` after the checks: runs the driver, holding `lock` until the
/// run ends. Returns the exit code.
pub fn run_with(d: &Driver, from: Option<&str>, lock: RunLock) -> u8 {
    let end: RunEnd = run_driver(d, from);
    drop(lock);
    end.code
}

/// Runs `body`, then, in a background run, disables the service whatever the body returned
/// (a failure is printed, never fatal): the service must not start again at the next boot.
pub fn with_disable(
    background: bool,
    disable: &dyn Fn() -> Result<(), String>,
    err: &mut dyn std::io::Write,
    body: impl FnOnce() -> u8,
) -> u8 {
    let code = body();
    if background && let Err(e) = disable() {
        let _ = writeln!(err, "factoryctl: {e}");
    }
    code
}

fn systemctl(action: &str, build: &str) -> Result<(), String> {
    let args = systemctl_args(action, build);
    let shown = format!("systemctl {}", args.join(" "));
    match Command::new("systemctl").args(&args).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!(
            "`{shown}` failed ({}): {}",
            o.status,
            plain(String::from_utf8_lossy(&o.stderr).trim())
        )),
        Err(e) => Err(format!("cannot run `{shown}`: {e}")),
    }
}

/// Checks (exit 5 and every problem printed, or the lock held), with the real system.
fn real_preflight(
    cfg: &BuildConfig,
    paths: &StatePaths,
    gh: &GhCli,
    protected: &Protected,
) -> Result<RunLock, Vec<String>> {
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
    };
    preflight(&p, &real_env, &SystemMeta as &dyn ConfigMeta)
}

fn print_problems(problems: &[String]) {
    for p in problems {
        eprintln!("factoryctl: {}", plain(p));
    }
}

type Loader<'a> = &'a dyn Fn(&str) -> Result<(BuildConfig, StatePaths), String>;
type Checker<'a> =
    &'a dyn Fn(&BuildConfig, &StatePaths, &GhCli, &Protected) -> Result<RunLock, Vec<String>>;

/// `run foreground`. The exit code.
pub fn foreground(build: &str, from_arg: Option<&str>) -> u8 {
    let background = std::env::var_os(MODE_VAR).is_some_and(|v| v == "background");
    foreground_with(
        build,
        from_arg,
        background,
        &|b| super::load(b),
        &real_preflight,
        &|| systemctl("disable", build),
        &mut std::io::stderr(),
    )
}

/// `run foreground` with its system parts passed in. In a background run the service is
/// disabled on every path out, including every early one.
pub fn foreground_with(
    build: &str,
    from_arg: Option<&str>,
    background: bool,
    load: Loader,
    check: Checker,
    disable: &dyn Fn() -> Result<(), String>,
    err: &mut dyn std::io::Write,
) -> u8 {
    with_disable(background, disable, err, || {
        foreground_inner(build, from_arg, background, load, check)
    })
}

fn foreground_inner(
    build: &str,
    from_arg: Option<&str>,
    background: bool,
    load: Loader,
    check: Checker,
) -> u8 {
    let (cfg, paths) = match load(build) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("factoryctl: {e}");
            return 5;
        }
    };
    if let Err(e) = check_from(&cfg, from_arg) {
        eprintln!("{e}");
        return 2;
    }
    let from = match (from_arg, background) {
        (Some(a), _) => Some(a.to_string()),
        (None, true) => match take_from(&paths) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("factoryctl: {e}");
                return 5;
            }
        },
        (None, false) => None,
    };
    let protected = match Protected::for_build(&cfg) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("factoryctl: {e}");
            return 5;
        }
    };
    let gh = GhCli;
    let lock = match check(&cfg, &paths, &gh, &protected) {
        Ok(l) => l,
        Err(problems) => {
            print_problems(&problems);
            return 5;
        }
    };
    let log = match EventLog::open(&paths, &cfg.name, time::OffsetDateTime::now_utc()) {
        // A closed pipe is not an error of the build: the line is dropped.
        Ok(l) => l.with_echo(|line| {
            let _ = writeln!(std::io::stdout(), "{}", plain(line));
        }),
        Err(e) => {
            eprintln!("factoryctl: {}: {e}", paths.driver_log().display());
            return 5;
        }
    };
    let log = Arc::new(log);
    let notifier = notifier_for(&cfg);
    let _watch = match &cfg.notify {
        Notify::None => None,
        Notify::Ntfy {
            topic,
            server,
            silent_hours,
        } => {
            let last = Arc::clone(&log);
            Some(SilenceWatch::start(
                Arc::new(Ntfy {
                    server: server.clone(),
                    topic: topic.clone(),
                }) as Arc<dyn Notifier>,
                Arc::new(move || last.last_time()),
                *silent_hours,
                Arc::new(SystemClock) as Arc<dyn Clock + Send + Sync>,
                Arc::new(|e| eprintln!("factoryctl: the notification failed: {e}")),
            ))
        }
    };
    let starter = SocketStarter::for_build(&cfg.name);
    let tamper = RealTamper {
        gh: &gh,
        cfg: &cfg,
        protected: &protected,
    };
    let d = Driver {
        gh: &gh,
        clock: &SystemClock,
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
    };
    run_with(&d, from.as_deref(), lock)
}

/// `run background`. The exit code.
pub fn background(build: &str, from_arg: Option<&str>) -> u8 {
    background_with(
        build,
        from_arg,
        &|b| super::load(b),
        &real_preflight,
        &|| systemctl("enable", build),
    )
}

/// `run background` with its system parts passed in.
pub fn background_with(
    build: &str,
    from_arg: Option<&str>,
    load: Loader,
    check: Checker,
    enable: &dyn Fn() -> Result<(), String>,
) -> u8 {
    let (cfg, paths) = match load(build) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("factoryctl: {e}");
            return 5;
        }
    };
    if let Err(e) = check_from(&cfg, from_arg) {
        eprintln!("{e}");
        return 2;
    }
    let protected = match Protected::for_build(&cfg) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("factoryctl: {e}");
            return 5;
        }
    };
    let gh = GhCli;
    let lock = match check(&cfg, &paths, &gh, &protected) {
        Ok(l) => l,
        Err(problems) => {
            print_problems(&problems);
            return 5;
        }
    };
    // The service takes the lock itself: release it first.
    drop(lock);
    // A first run has no state folder yet, and `from` is written into it.
    if let Err(e) = paths.ensure() {
        eprintln!("factoryctl: {}: {e}", paths.dir.display());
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
        eprintln!("factoryctl: {}: {e}", file.display());
        return 5;
    }
    if let Err(e) = enable() {
        eprintln!("factoryctl: {e}");
        let _ = std::fs::remove_file(&file);
        return 5;
    }
    println!("{build} started as {}.", unit(build));
    println!("Follow it:  factoryctl log follow {build}");
    println!("Its state:  factoryctl status {build}");
    0
}

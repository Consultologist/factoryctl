//! `factoryctl doctor <build>`: checks everything the build depends on. Fully as root; the
//! driver user's half alone as the driver user; anyone else is told how to run it.

pub mod areas;
pub mod drop;
pub mod github;
pub mod journal;
pub mod local;
pub mod probe;
pub mod remote;
pub mod report;
pub mod root;
pub mod service;
pub mod sys;

use crate::commands::run::{real_env, with_real_preflight};
use crate::commands::{ColorChoice, Style};
use crate::driver::{ConfigMeta, Preflight, READ_ONLY_CHECKS, SystemMeta, read_only_checks};
use crate::protected::Protected;
use crate::session::SocketStarter;
use report::Report;
use std::process::ExitCode;
use sys::{BoundedGh, CHILD_TIMEOUT, DoctorGh, Sys, SystemRunner, SystemUsers, Users};

/// `run`'s read-only checks, one line each in `READ_ONLY_CHECKS` order: `✓ <name>`, or one
/// `✗ <name>: <problem>` per problem (a build user's process too, as for `run`), and one
/// `! <name>: <warning>` per warning, which fails nothing. A problem under a name not in the
/// list is still written, after them, never dropped.
pub fn run_rows(
    p: &Preflight,
    env: &dyn Fn(&str) -> Option<String>,
    meta: &dyn ConfigMeta,
    r: &mut Report,
) {
    let found = read_only_checks(p, env, meta);
    for name in READ_ONLY_CHECKS {
        let (detail, mine): (Vec<_>, Vec<_>) = found
            .iter()
            .filter(|n| n.check == *name)
            .partition(|n| n.pass);
        if mine.is_empty() {
            r.pass(name, detail.first().map_or("", |n| n.problem.as_str()));
        }
        for n in mine {
            if n.warning {
                r.warn(name, &n.problem);
            } else {
                r.fail(name, &n.problem);
            }
        }
    }
    for n in found
        .iter()
        .filter(|n| !READ_ONLY_CHECKS.contains(&n.check))
    {
        r.fail(n.check, &n.problem);
    }
}

/// The driver half's `run` section, with `Preflight` built as `run` builds it (but with the
/// bounded `gh`).
fn run_section(
    cfg: &crate::config::BuildConfig,
    paths: &crate::state::StatePaths,
    gh: &dyn crate::github::Gh,
    r: &mut Report,
) {
    let protected = match Protected::for_build(cfg) {
        Ok(p) => p,
        Err(e) => {
            r.fail(
                "protected paths",
                &format!("{e}. Correct the build's protected paths in its config."),
            );
            return;
        }
    };
    with_real_preflight(cfg, &[], paths, gh, &protected, |p| {
        run_rows(p, &real_env, &SystemMeta, r)
    });
}

/// Who `doctor` runs as, and so what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunAs {
    /// Root: the root half, then the driver half as the driver user.
    Root,
    /// Root with `--after-root`, the flag of the child root starts: refused, nothing run.
    RefuseAfterRoot,
    /// The driver user: the driver half.
    Driver,
    /// Anyone else: refused.
    Other,
}

pub fn run_as(uid: u32, driver_uid: Option<u32>, after_root: bool) -> RunAs {
    if uid == 0 {
        if after_root {
            RunAs::RefuseAfterRoot
        } else {
            RunAs::Root
        }
    } else if driver_uid == Some(uid) {
        RunAs::Driver
    } else {
        RunAs::Other
    }
}

/// What `doctor` adds when the build's config does not load: for a user other than root who
/// is denied it, how `doctor` is run. Without the config the driver user cannot be named, so it
/// is named generically. `None` for root, and for any other failure (the error says it).
pub fn unloaded_config_advice(
    uid: u32,
    build: &str,
    e: &crate::config::ConfigError,
) -> Option<String> {
    let denied = matches!(
        e,
        crate::config::ConfigError::Read { source, .. }
            if source.kind() == std::io::ErrorKind::PermissionDenied
    );
    (uid != 0 && denied).then(|| {
        format!(
            "doctor runs as the build's driver user (sudo -u <driver> factoryctl doctor {build}, \
             with the driver user the build's config names), or fully as root (sudo factoryctl \
             doctor {build})."
        )
    })
}

pub fn doctor_main(build: &str, after_root: bool, choice: ColorChoice) -> ExitCode {
    let uid = nix::unistd::getuid().as_raw();
    // Root is told apart before the config is read; the driver user needs it (its uid).
    if run_as(uid, None, after_root) == RunAs::RefuseAfterRoot {
        eprintln!(
            "{} --after-root is for the child doctor starts as the driver user, never for root; \
             run sudo factoryctl doctor {build}.",
            Style::for_stderr(choice).red("factoryctl: error:")
        );
        return ExitCode::from(1);
    }
    let (cfg, paths) =
        match crate::config::load_build(std::path::Path::new(crate::guard::CONFIG_DIR), build) {
            Ok(cfg) => {
                let paths = crate::state::StatePaths::for_build(&cfg);
                (cfg, paths)
            }
            Err(e) => {
                let red = Style::for_stderr(choice).red("factoryctl: error:");
                eprintln!("{red} {e}");
                if let Some(advice) = unloaded_config_advice(uid, build, &e) {
                    eprintln!("{red} {advice}");
                }
                return ExitCode::from(1);
            }
        };
    let driver = &cfg.driver_user;
    let driver_uid = SystemUsers.user(driver).map(|u| u.uid);
    let mut stdout = std::io::stdout();
    let style = Style::for_stdout(choice);
    let mut report = Report::new(&mut stdout, style);
    let run = run_as(uid, driver_uid, after_root);
    if run == RunAs::Root {
        let runner = SystemRunner {
            timeout: CHILD_TIMEOUT,
        };
        let sys = Sys {
            root: std::path::Path::new("/"),
            owner: 0,
            users: &SystemUsers,
            runner: &runner,
            env: &real_env,
            now: time::OffsetDateTime::now_utc(),
            uid,
        };
        let exe = drop::own_exe();
        // The child is told `--color never` and holds no terminal; its lines come back through
        // pipes, escaped, with their marks painted in this process's style.
        drop::root_then_driver(
            &sys,
            &cfg,
            &SystemUsers,
            exe.as_deref().map_err(String::as_str),
            &|c| {
                drop::run_child(
                    c,
                    style,
                    std::io::stdout(),
                    std::io::stderr(),
                    drop::DRIVER_HALF_TIMEOUT,
                )
            },
            &mut report,
        );
    } else if run == RunAs::Driver {
        // The driver half's sections, in order; later tasks add theirs around `run`'s.
        let runner = SystemRunner {
            timeout: CHILD_TIMEOUT,
        };
        let sys = Sys {
            root: std::path::Path::new("/"),
            owner: 0,
            users: &SystemUsers,
            runner: &runner,
            env: &real_env,
            now: time::OffsetDateTime::now_utc(),
            uid,
        };
        // `gh` is verified once, before the sections that run it.
        let gh = DoctorGh::checked(&sys, BoundedGh::new());
        // Which areas are built is read from GitHub: for the `builds` row (0.4.0, #80) and the
        // logs' space (0.3.0, #94).
        let built = || crate::commands::delete::built_areas(&gh, &cfg);
        local::driver_rows(&sys, &cfg, &paths, &mut report);
        service::builds_row(
            &sys,
            &cfg,
            &|| service::area_in_progress(&paths, &built),
            &mut report,
        );
        service::driver_rows(&sys, &cfg, &mut report);
        local::logs_row(&sys, &cfg, &paths, &built, &mut report);
        run_section(&cfg, &paths, &gh, &mut report);
        github::section(&gh, &cfg, sys.now, &mut report);
        remote::driver_rows(&cfg, &paths, &SocketStarter::for_build(build), &mut report);
        if !after_root {
            for name in root::ROOT_ROWS {
                report.needs_root(name);
            }
            report.finish_reminder(build);
        }
    } else {
        eprintln!(
            "{} doctor runs as the driver user {driver} (sudo -u {driver} factoryctl doctor \
             {build}), or fully as root (sudo factoryctl doctor {build}).",
            Style::for_stderr(choice).red("factoryctl: error:")
        );
        return ExitCode::from(1);
    }
    if report.failed() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigError;
    use std::path::PathBuf;

    fn read_error(kind: std::io::ErrorKind) -> ConfigError {
        ConfigError::Read {
            path: PathBuf::from("/etc/factoryctl/builds/m39.toml"),
            source: std::io::Error::from(kind),
        }
    }

    /// A user other than root denied the config is told how doctor is run, with the driver
    /// user named generically (it is in the config); root, and other failures, get no advice.
    #[test]
    fn unloaded_config_advice_for_another_user_denied() {
        let denied = read_error(std::io::ErrorKind::PermissionDenied);
        let advice = unloaded_config_advice(1500, "m39", &denied).unwrap();
        assert!(
            advice.contains("sudo -u <driver> factoryctl doctor m39")
                && advice.contains("sudo factoryctl doctor m39"),
            "{advice}"
        );
        assert_eq!(unloaded_config_advice(0, "m39", &denied), None);
        let missing = read_error(std::io::ErrorKind::NotFound);
        assert_eq!(unloaded_config_advice(1500, "m39", &missing), None);
    }

    /// Root, and root with the child's flag, are told apart without the config.
    #[test]
    fn root_is_told_apart_without_the_config() {
        assert_eq!(run_as(0, None, true), RunAs::RefuseAfterRoot);
        assert_eq!(run_as(0, None, false), RunAs::Root);
        assert_eq!(run_as(1500, None, false), RunAs::Other);
    }
}

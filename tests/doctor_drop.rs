//! Running `doctor` as root: the child that runs the driver half as the driver user, and the
//! combining of the two halves. The real privilege drop runs only under root: it is tested in
//! the container.

mod common;

use common::{FakeUsers, ScriptedRunner, healthy_users};
use factoryctl::commands::{ColorChoice, Style};
use factoryctl::doctor::drop::{driver_command, driver_env, driver_half, root_then_driver};
use factoryctl::doctor::report::Report;
use factoryctl::doctor::sys::{Sys, UserInfo};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

fn driver() -> UserInfo {
    UserInfo {
        name: "driver".into(),
        uid: 1001,
        gid: 1001,
        home: PathBuf::from("/home/driver"),
    }
}

fn plain() -> Style {
    Style::resolve(ColorChoice::Never, false, None)
}

const EXE: &str = "/usr/bin/factoryctl";

#[test]
fn command_args() {
    let cmd = driver_command(Path::new(EXE), "m39", "never", &driver());
    assert_eq!(cmd.get_program(), OsStr::new(EXE));
    let args: Vec<_> = cmd.get_args().collect();
    assert_eq!(args, ["--color", "never", "doctor", "m39", "--after-root"]);
}

#[test]
fn driver_env_is_the_fixed_set() {
    let want: Vec<(String, String)> = [
        ("HOME", "/home/driver"),
        ("USER", "driver"),
        ("LOGNAME", "driver"),
        ("PATH", "/usr/local/bin:/usr/bin"),
        ("LANG", "C.UTF-8"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert_eq!(driver_env(&driver()), want);
}

#[test]
fn command_env_is_clean() {
    let cmd = driver_command(Path::new(EXE), "m39", "never", &driver());
    let mut got: Vec<(String, String)> = cmd
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.expect("set, not removed").to_string_lossy().into_owned(),
            )
        })
        .collect();
    let mut want = driver_env(&driver());
    got.sort();
    want.sort();
    assert_eq!(got, want);
    // That `env_clear` was called (nothing else leaks) is proven in the container.
}

#[test]
fn command_cwd_is_driver_home() {
    let cmd = driver_command(Path::new(EXE), "m39", "never", &driver());
    assert_eq!(cmd.get_current_dir(), Some(Path::new("/home/driver")));
}

/// A spawn that records the command it was given and answers `status`.
struct FakeSpawn {
    status: io::Result<ExitStatus>,
    calls: RefCell<Vec<Vec<String>>>,
}

impl FakeSpawn {
    fn exits(raw: i32) -> FakeSpawn {
        FakeSpawn {
            status: Ok(ExitStatus::from_raw(raw)),
            calls: RefCell::new(Vec::new()),
        }
    }
    fn spawn(&self, cmd: Command) -> io::Result<ExitStatus> {
        let mut argv = vec![cmd.get_program().to_string_lossy().into_owned()];
        argv.extend(cmd.get_args().map(|a| a.to_string_lossy().into_owned()));
        self.calls.borrow_mut().push(argv);
        match &self.status {
            Ok(s) => Ok(*s),
            Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
        }
    }
}

/// The driver half alone, with `users`, the binary check's result `exe` and `spawn`.
fn half(users: &FakeUsers, exe: Result<&Path, &str>, spawn: &FakeSpawn) -> (String, bool) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut buf = Vec::new();
    let failed;
    {
        let mut r = Report::new(&mut buf, plain());
        driver_half(users, &cfg, exe, "never", &|c| spawn.spawn(c), &mut r);
        failed = r.failed();
    }
    (String::from_utf8(buf).unwrap(), failed)
}

fn exe() -> Result<&'static Path, &'static str> {
    Ok(Path::new(EXE))
}

#[test]
fn child_exit_0_passes_with_heading() {
    let spawn = FakeSpawn::exits(0);
    let (out, failed) = half(&healthy_users(), exe(), &spawn);
    assert_eq!(
        out,
        "factoryctl doctor m39: the driver user's checks (as driver)\n"
    );
    assert!(!failed);
    assert_eq!(
        spawn.calls.borrow().as_slice(),
        [vec![
            EXE.to_string(),
            "--color".into(),
            "never".into(),
            "doctor".into(),
            "m39".into(),
            "--after-root".into()
        ]]
    );
}

#[test]
fn child_exit_1_fails_overall() {
    let spawn = FakeSpawn::exits(1 << 8);
    let (out, failed) = half(&healthy_users(), exe(), &spawn);
    assert!(failed);
    // The child wrote its own lines; the parent adds none.
    assert_eq!(
        out,
        "factoryctl doctor m39: the driver user's checks (as driver)\n"
    );
}

#[test]
fn child_signal_fails_naming_it() {
    let spawn = FakeSpawn::exits(9);
    let (out, failed) = half(&healthy_users(), exe(), &spawn);
    assert!(failed);
    assert!(
        out.contains("✗ driver half: it ended with signal 9"),
        "{out}"
    );
}

#[test]
fn child_other_code_fails_naming_it() {
    let spawn = FakeSpawn::exits(126 << 8);
    let (out, failed) = half(&healthy_users(), exe(), &spawn);
    assert!(failed);
    assert!(
        out.contains("✗ driver half: it ended with code 126"),
        "{out}"
    );
}

#[test]
fn spawn_error_fails() {
    let spawn = FakeSpawn {
        status: Err(io::Error::from_raw_os_error(1)),
        calls: RefCell::new(Vec::new()),
    };
    let (out, failed) = half(&healthy_users(), exe(), &spawn);
    assert!(failed);
    assert!(out.contains("✗ driver half: "), "{out}");
}

#[test]
fn missing_driver_user_fails_without_spawning() {
    let mut users = healthy_users();
    users.users.retain(|u| u.name != "driver");
    let spawn = FakeSpawn::exits(0);
    let (out, failed) = half(&users, exe(), &spawn);
    assert!(failed);
    assert!(spawn.calls.borrow().is_empty());
    assert!(
        out.starts_with("✗ driver half: ") && out.contains("driver"),
        "{out}"
    );
    assert!(
        out.contains("the driver user's checks were not run"),
        "{out}"
    );
}

#[test]
fn missing_drivers_group_fails_without_spawning() {
    let mut users = healthy_users();
    users.groups.retain(|g| g.0 != "factoryctl-drivers");
    let spawn = FakeSpawn::exits(0);
    let (out, failed) = half(&users, exe(), &spawn);
    assert!(failed);
    assert!(spawn.calls.borrow().is_empty());
    assert!(
        out.starts_with("✗ driver half: ") && out.contains("factoryctl-drivers"),
        "{out}"
    );
    assert!(
        out.contains("the driver user's checks were not run"),
        "{out}"
    );
}

#[test]
fn unsafe_binary_fails_without_spawning() {
    let spawn = FakeSpawn::exits(0);
    let (out, failed) = half(&healthy_users(), Err("the tool /x is not root's"), &spawn);
    assert!(failed);
    assert!(spawn.calls.borrow().is_empty());
    assert!(
        out.contains("✗ factoryctl binary: the tool /x is not root's"),
        "{out}"
    );
}

#[test]
fn root_then_driver_writes_root_heading_first_and_skips_spawn_without_driver() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let root = tempfile::tempdir().unwrap();
    let mut users = healthy_users();
    users.users.retain(|u| u.name != "driver");
    let runner = ScriptedRunner::new();
    let env = |_: &str| None;
    let sys = Sys {
        root: root.path(),
        owner: nix::unistd::getuid().as_raw(),
        users: &users,
        runner: &runner,
        env: &env,
        now: time::OffsetDateTime::now_utc(),
        uid: 0,
    };
    let spawn = FakeSpawn::exits(0);
    let mut buf = Vec::new();
    let failed;
    {
        let mut r = Report::new(&mut buf, plain());
        root_then_driver(
            &sys,
            &cfg,
            &users,
            exe(),
            "never",
            &|c| spawn.spawn(c),
            &mut r,
        );
        failed = r.failed();
    }
    let out = String::from_utf8(buf).unwrap();
    assert!(failed);
    assert!(spawn.calls.borrow().is_empty());
    assert!(
        out.starts_with("factoryctl doctor m39: the checks only root can make\n"),
        "{out}"
    );
    let last = out.lines().last().unwrap();
    assert!(last.starts_with("✗ driver half: "), "{out}");
    assert!(!out.contains("the driver user's checks (as"), "{out}");
}

#[test]
fn root_then_driver_spawns_after_the_root_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let root = tempfile::tempdir().unwrap();
    let users = healthy_users();
    let runner = ScriptedRunner::new();
    let env = |_: &str| None;
    let sys = Sys {
        root: root.path(),
        owner: nix::unistd::getuid().as_raw(),
        users: &users,
        runner: &runner,
        env: &env,
        now: time::OffsetDateTime::now_utc(),
        uid: 0,
    };
    let spawn = FakeSpawn::exits(0);
    let mut buf = Vec::new();
    {
        let mut r = Report::new(&mut buf, plain());
        root_then_driver(
            &sys,
            &cfg,
            &users,
            exe(),
            "never",
            &|c| spawn.spawn(c),
            &mut r,
        );
    }
    let out = String::from_utf8(buf).unwrap();
    assert_eq!(spawn.calls.borrow().len(), 1);
    assert!(
        out.starts_with("factoryctl doctor m39: the checks only root can make\n"),
        "{out}"
    );
    assert!(
        out.ends_with("factoryctl doctor m39: the driver user's checks (as driver)\n"),
        "{out}"
    );
}

#[test]
fn heading_is_escaped_and_does_not_fail() {
    let mut buf = Vec::new();
    let failed;
    {
        let mut r = Report::new(&mut buf, plain());
        r.heading("a\x1b[31mb");
        failed = r.failed();
    }
    let out = String::from_utf8(buf).unwrap();
    assert!(!out.contains('\x1b'), "{out:?}");
    assert!(!failed);
}

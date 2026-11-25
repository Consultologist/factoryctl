//! Running `doctor` as root: the child that runs the driver half as the driver user, and the
//! combining of the two halves. The real privilege drop runs only under root: it is tested in
//! the container.

mod common;

use common::{FakeUsers, ScriptedRunner, healthy_users};
use factoryctl::commands::{ColorChoice, Style};
use factoryctl::doctor::drop::{
    ChildEnd, DRIVER_HALF_TIMEOUT, driver_command, driver_env, driver_half, root_then_driver,
    run_child,
};
use factoryctl::doctor::report::Report;
use factoryctl::doctor::sys::{Sys, UserInfo};
use factoryctl::doctor::{RunAs, run_as};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

/// A spawn that records the command it was given and answers with `end`.
struct FakeSpawn {
    end: RefCell<Option<ChildEnd>>,
    calls: RefCell<Vec<Vec<String>>>,
}

impl FakeSpawn {
    fn ends(end: ChildEnd) -> FakeSpawn {
        FakeSpawn {
            end: RefCell::new(Some(end)),
            calls: RefCell::new(Vec::new()),
        }
    }
    /// Exits with the raw status; a `✗ ` line was written when it is an exit 1.
    fn exits(raw: i32) -> FakeSpawn {
        let status = ExitStatus::from_raw(raw);
        FakeSpawn::ends(ChildEnd::Exited(status, status.code() == Some(1)))
    }
    fn spawn(&self, cmd: Command) -> ChildEnd {
        let mut argv = vec![cmd.get_program().to_string_lossy().into_owned()];
        argv.extend(cmd.get_args().map(|a| a.to_string_lossy().into_owned()));
        self.calls.borrow_mut().push(argv);
        self.end.borrow_mut().take().expect("spawned once")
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
        driver_half(users, &cfg, exe, &|c| spawn.spawn(c), &mut r);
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

/// An exit 1 with no `✗ ` line copied (the child failed before its checks, its error on
/// standard error): the parent says so, never a silent failure.
#[test]
fn child_exit_1_without_a_fail_line_says_so() {
    let spawn = FakeSpawn::ends(ChildEnd::Exited(ExitStatus::from_raw(1 << 8), false));
    let (out, failed) = half(&healthy_users(), exe(), &spawn);
    assert!(failed);
    assert!(
        out.contains("✗ driver half: it ended before its checks; see the error above"),
        "{out}"
    );
}

#[test]
fn run_child_tells_whether_a_fail_line_was_copied() {
    let end = run_child(
        stand_in(r"printf '\342\234\223 a\n\342\234\227 b: fix\n'; exit 1"),
        plain(),
        Shared::default(),
        Shared::default(),
        Duration::from_secs(10),
    );
    assert!(matches!(end, ChildEnd::Exited(s, true) if s.code() == Some(1)));
    // On standard error, a `✗ ` line does not count: the checks write to standard output.
    let end = run_child(
        stand_in(r"printf '\342\234\227 b: fix\n' >&2; exit 1"),
        plain(),
        Shared::default(),
        Shared::default(),
        Duration::from_secs(10),
    );
    assert!(matches!(end, ChildEnd::Exited(s, false) if s.code() == Some(1)));
}

/// The child's lines are already escaped once: a backslash passes through as it is (the line
/// reads as it does without sudo), and a raw control byte is still escaped.
#[test]
fn run_child_passes_a_backslash_once() {
    let out = Shared::default();
    let end = run_child(
        stand_in(r"printf '\342\234\227 a: C:\\x5c and \\x1b\n'; printf 'raw \033\n'"),
        plain(),
        out.clone(),
        Shared::default(),
        Duration::from_secs(10),
    );
    assert!(matches!(end, ChildEnd::Exited(_, true)));
    let o = String::from_utf8(out.bytes()).unwrap();
    assert_eq!(o, "✗ a: C:\\x5c and \\x1b\nraw \\x1b\n");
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
    let spawn = FakeSpawn::ends(ChildEnd::NotStarted(io::Error::from_raw_os_error(1)));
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
        root_then_driver(&sys, &cfg, &users, exe(), &|c| spawn.spawn(c), &mut r);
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
        root_then_driver(&sys, &cfg, &users, exe(), &|c| spawn.spawn(c), &mut r);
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

#[test]
fn child_timeout_fails_naming_the_limit() {
    let spawn = FakeSpawn::ends(ChildEnd::TimedOut(DRIVER_HALF_TIMEOUT));
    let (out, failed) = half(&healthy_users(), exe(), &spawn);
    assert!(failed);
    assert!(
        out.contains("✗ driver half: did not finish in 10 min"),
        "{out}"
    );
}

#[test]
fn driver_half_timeout_is_ten_minutes() {
    assert_eq!(DRIVER_HALF_TIMEOUT, Duration::from_secs(600));
}

fn refused(users: FakeUsers, want: &str) {
    let spawn = FakeSpawn::exits(0);
    let (out, failed) = half(&users, exe(), &spawn);
    assert!(failed);
    assert!(spawn.calls.borrow().is_empty(), "{out}");
    assert!(out.starts_with("✗ driver half: "), "{out}");
    assert!(out.contains(want), "{out}");
    assert!(
        out.contains("the driver user's checks were not run"),
        "{out}"
    );
}

#[test]
fn driver_with_uid_0_is_refused() {
    let mut users = healthy_users();
    users
        .users
        .iter_mut()
        .find(|u| u.name == "driver")
        .unwrap()
        .uid = 0;
    refused(
        users,
        "the driver user driver has uid/gid 0; it must be an unprivileged account",
    );
}

#[test]
fn driver_with_gid_0_is_refused() {
    let mut users = healthy_users();
    users
        .users
        .iter_mut()
        .find(|u| u.name == "driver")
        .unwrap()
        .gid = 0;
    refused(
        users,
        "the driver user driver has uid/gid 0; it must be an unprivileged account",
    );
}

#[test]
fn driver_outside_drivers_group_is_refused() {
    let mut users = healthy_users();
    for g in users.groups.iter_mut() {
        g.2.retain(|m| m != "driver");
    }
    refused(
        users,
        "driver is not in factoryctl-drivers (sudo usermod -aG factoryctl-drivers driver)",
    );
}

#[test]
fn after_root_as_root_is_refused() {
    assert_eq!(run_as(0, Some(1001), true), RunAs::RefuseAfterRoot);
    assert_eq!(run_as(0, Some(1001), false), RunAs::Root);
    assert_eq!(run_as(0, None, false), RunAs::Root);
    assert_eq!(run_as(1001, Some(1001), true), RunAs::Driver);
    assert_eq!(run_as(1001, Some(1001), false), RunAs::Driver);
    assert_eq!(run_as(1002, Some(1001), false), RunAs::Other);
    assert_eq!(run_as(1002, None, true), RunAs::Other);
}

/// A writer the test reads after the copier threads are done.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl io::Write for Shared {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
}

/// A stand-in child (no drop: that needs root) in its own process group, as `setsid` makes it.
fn stand_in(script: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new("/usr/bin/sh");
    c.args(["-c", script]).process_group(0);
    c
}

#[test]
fn run_child_copies_escaped_lines_and_the_last_unterminated_one() {
    let (out, err) = (Shared::default(), Shared::default());
    let end = run_child(
        stand_in(r"printf '\033[31mX\n\342\234\223 ok\nlast'; printf 'e\033\n' >&2"),
        plain(),
        out.clone(),
        err.clone(),
        Duration::from_secs(10),
    );
    assert!(matches!(end, ChildEnd::Exited(s, false) if s.code() == Some(0)));
    let o = out.bytes();
    let e = err.bytes();
    assert!(!o.contains(&0x1b), "{o:?}");
    assert!(!e.contains(&0x1b), "{e:?}");
    let o = String::from_utf8(o).unwrap();
    assert_eq!(o, "\\x1b[31mX\n✓ ok\nlast\n");
    assert_eq!(String::from_utf8(e).unwrap(), "e\\x1b\n");
}

#[test]
fn run_child_paints_the_marks_with_the_parents_style() {
    let out = Shared::default();
    let end = run_child(
        stand_in(r"printf '\342\234\223 a\n\342\234\227 b: fix\n! c: w\n'"),
        Style::resolve(ColorChoice::Always, false, None),
        out.clone(),
        Shared::default(),
        Duration::from_secs(10),
    );
    assert!(matches!(end, ChildEnd::Exited(_, true)));
    let o = String::from_utf8(out.bytes()).unwrap();
    assert_eq!(
        o,
        "\x1b[32m✓\x1b[0m a\n\x1b[31m✗\x1b[0m b: fix\n\x1b[33m!\x1b[0m c: w\n"
    );
}

#[test]
fn run_child_passes_the_exit_code() {
    let end = run_child(
        stand_in("exit 1"),
        plain(),
        Shared::default(),
        Shared::default(),
        Duration::from_secs(10),
    );
    assert!(matches!(end, ChildEnd::Exited(s, false) if s.code() == Some(1)));
}

#[test]
fn run_child_kills_the_group_at_the_deadline() {
    let start = Instant::now();
    // A grandchild holds the pipes too: the group is killed, not only the child.
    let end = run_child(
        stand_in("/usr/bin/sleep 30 & /usr/bin/sleep 30"),
        plain(),
        Shared::default(),
        Shared::default(),
        Duration::from_millis(300),
    );
    assert!(matches!(end, ChildEnd::TimedOut(_)));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn run_child_bounds_a_grandchild_holding_the_pipe() {
    let start = Instant::now();
    // The child exits at once; its grandchild keeps the pipe open past the deadline.
    let end = run_child(
        stand_in("/usr/bin/sleep 30 &"),
        plain(),
        Shared::default(),
        Shared::default(),
        Duration::from_millis(300),
    );
    assert!(matches!(end, ChildEnd::TimedOut(_)));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn run_child_not_started() {
    let end = run_child(
        Command::new("/nonexistent/factoryctl"),
        plain(),
        Shared::default(),
        Shared::default(),
        Duration::from_secs(1),
    );
    assert!(matches!(end, ChildEnd::NotStarted(_)));
}

#[test]
fn driver_in_root_group_is_refused() {
    let mut users = healthy_users();
    users.groups.push(("root".into(), 0, vec!["driver".into()]));
    refused(
        users,
        "the driver user driver is in the root group (gid 0); it must be an unprivileged account",
    );
}

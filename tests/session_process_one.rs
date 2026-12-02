//! `factoryctl session` as its PID namespace's process 1 (0.2.0, Task 17): with `PrivatePIDs=yes`
//! every orphan of the session is given to it. It reaps them, but never takes the exit of
//! `claude` or of a running capture, which it waits for by pid.
//!
//! Its own test binary, with its one test running the rows in order: the binary makes itself a
//! child subreaper (so orphans come to it, as to a process 1), and reaping in it must reach no
//! other test's children; and the stop flag the last row sets is never cleared.

use factoryctl::service::wrapper::{
    Captured, ChildEnv, Look, Runner, SystemRunner, Watch, note_stop, reap_orphans, run_watched_by,
};
use std::path::Path;
use std::time::{Duration, Instant};

/// Quiet every 50 ms: the driver says nothing.
struct Quiet;

impl Watch for Quiet {
    fn look(&mut self) -> Look {
        std::thread::sleep(Duration::from_millis(50));
        Look::Quiet
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn pid_in(file: &Path) -> i32 {
    std::fs::read_to_string(file)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// The process is gone: reaped (a zombie still has its `/proc` entry).
fn reaped(pid: i32) -> bool {
    !Path::new(&format!("/proc/{pid}")).exists()
}

/// Whether `pid`, a child, has exited (it stays a zombie: `WNOWAIT`).
fn exited(pid: i32) -> bool {
    use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
    !matches!(
        waitid(
            Id::Pid(nix::unistd::Pid::from_raw(pid)),
            WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
        ),
        Ok(WaitStatus::StillAlive)
    )
}

fn wait_for(what: &str, cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A child that leaves an orphan (`sleep <orphan>`, its pid written to `file`), then waits
/// `wait` seconds and exits `code`.
fn leaves_orphan(file: &Path, orphan: &str, wait: &str, code: i32) -> Vec<String> {
    let script = format!(
        "/bin/sh -c 'sleep {orphan} & echo $! > {}'; sleep {wait}; exit {code}",
        file.display()
    );
    s(&["/bin/sh", "-c", &script])
}

#[test]
fn orphans_never_take_a_tracked_exit() {
    nix::sys::prctl::set_child_subreaper(true).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let env = ChildEnv::default();
    let mut err = Vec::new();

    // An orphan that exits before `claude`: `claude`'s code is its own, and the orphan is reaped
    // while `claude` still runs.
    let file = dir.join("orphan-claude");
    let argv = leaves_orphan(&file, "0.2", "1.5", 42);
    let got = run_watched_by(dir, &argv, &env, || Ok(Some(Quiet)), &mut err);
    assert_eq!(got.unwrap(), 42);
    assert!(reaped(pid_in(&file)), "the orphan was not reaped");

    // One that exits during a git capture: the capture's code is its own, the orphan reaped.
    let file = dir.join("orphan-capture");
    let argv = leaves_orphan(&file, "0.2", "1.5", 3);
    let got = SystemRunner
        .capture(dir, &argv, &env, Duration::from_secs(20))
        .unwrap();
    assert!(matches!(got, Captured::Exited { code: 3, .. }), "{got:?}");
    assert!(reaped(pid_in(&file)), "the orphan was not reaped");

    // The reaper called while the tracked child has already exited, an orphan too (as in
    // `end_group`, which holds `claude`'s leader a zombie): whichever it sees first, the tracked
    // exit is still there for its owner, and the orphan is reaped once the owner has taken it.
    for n in 0..20 {
        let file = dir.join(format!("zombie-{n}"));
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "/bin/sh -c 'true & echo $! > {}'; exit 9",
                file.display()
            ))
            .spawn()
            .unwrap();
        let tracked = nix::unistd::Pid::from_raw(child.id() as i32);
        wait_for("the child exits", || exited(tracked.as_raw()));
        let orphan = pid_in(&file);
        wait_for("the orphan exits", || {
            std::fs::read_to_string(format!("/proc/{orphan}/stat"))
                .map_or(true, |s| s.contains(") Z "))
        });
        reap_orphans(&[tracked]);
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(9), "row {n}");
        reap_orphans(&[]);
        assert!(reaped(orphan), "row {n}: the orphan was not reaped");
    }

    // Exits at the same moment, many times: whichever is seen first, the tracked exit is never
    // taken.
    for n in 0..40 {
        let file = dir.join(format!("race-{n}"));
        let argv = leaves_orphan(&file, "0", "0", 7);
        let got = run_watched_by(dir, &argv, &env, || Ok(Some(Quiet)), &mut err);
        assert_eq!(got.unwrap(), 7, "run {n}");
        let got = SystemRunner
            .capture(dir, &argv, &env, Duration::from_secs(20))
            .unwrap();
        assert!(
            matches!(got, Captured::Exited { code: 7, .. }),
            "capture {n}: {got:?}"
        );
    }
    assert!(err.is_empty(), "{}", String::from_utf8_lossy(&err));

    // Last (the flag stays): a stop signal while `claude` runs ends it as the hang-up does,
    // SIGTERM to its group, within the poll; and the code is 128 + the signal even when `claude`
    // catches it and exits 0, so a stopped session never reads as finished (fix round 1, I1).
    let start = Instant::now();
    let argv = s(&["/bin/sh", "-c", "trap 'exit 0' TERM; sleep 30 & wait"]);
    let stopper = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(300));
        note_stop(nix::libc::SIGTERM);
    });
    let got = run_watched_by(dir, &argv, &env, || Ok(Some(Quiet)), &mut err);
    stopper.join().unwrap();
    assert_eq!(got.unwrap(), 128 + 15);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    // And once stopped, no `claude` is started at all.
    let start = Instant::now();
    let got = run_watched_by(dir, &argv, &env, || Ok(Some(Quiet)), &mut err);
    assert_eq!(got.unwrap(), 128 + 15);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
}

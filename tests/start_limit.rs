//! The limit on starting a child (#89): a spawn that never returns is given up, in `hold` (the
//! helper of `add`) and in `run_child` (`doctor`'s driver half). One test function runs the cases
//! one after the other: a child that sleeps before its exec holds copies of every pipe another
//! thread has open, which would keep a neighbour's child from seeing its input end.

use factoryctl::commands::add_helper::{Ask, hold};
use factoryctl::commands::{ColorChoice, Style};
use factoryctl::doctor::drop::{ChildEnd, run_child};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

/// A command whose spawn does not return for `secs`: its `pre_exec` sleeps, as a child stopped
/// between the fork and the exec would hold its parent. It leads its own process group.
fn frozen_spawn(script: &str, secs: u32) -> Command {
    let mut c = Command::new("/usr/bin/sh");
    c.args(["-c", script]).process_group(0);
    // SAFETY: only `sleep`, which is async-signal-safe, runs between the fork and the exec.
    #[allow(unsafe_code)]
    unsafe {
        c.pre_exec(move || {
            nix::libc::sleep(secs);
            Ok(())
        });
    }
    c
}

const LOCKED: &str = "echo '\"locked\"'; cat";

#[test]
fn a_spawn_that_never_returns_is_given_up() {
    // The helper: given up at the limit, and nothing was changed.
    let start = Instant::now();
    let err = hold(
        frozen_spawn(LOCKED, 3),
        &Ask::Lock,
        Duration::from_millis(400),
    )
    .unwrap_err();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert!(err.contains("could not be started"), "{err}");
    assert!(err.contains("Nothing was changed"), "{err}");

    // The start counts in the limit as the wait does: a start of 1 s fits in 1.5 s with its
    // answer, and does not fit in 0.9 s.
    let held = hold(
        frozen_spawn(LOCKED, 1),
        &Ask::Lock,
        Duration::from_millis(2500),
    );
    assert!(held.is_ok(), "{:?}", held.err());
    drop(held);
    let err = hold(
        frozen_spawn(LOCKED, 1),
        &Ask::Lock,
        Duration::from_millis(900),
    )
    .unwrap_err();
    assert!(err.contains("Nothing was changed"), "{err}");

    // `doctor`'s driver half: the same limit, the start in it.
    let start = Instant::now();
    let end = run_child(
        frozen_spawn("echo hi", 3),
        Style::resolve(ColorChoice::Never, false, None),
        std::io::sink(),
        std::io::sink(),
        Duration::from_millis(400),
    );
    assert!(matches!(end, ChildEnd::TimedOut(d) if d == Duration::from_millis(400)));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

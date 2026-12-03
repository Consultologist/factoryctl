//! `accept claude-version <build>` is turned off (0.2.0, decision 6): it refuses for anyone and
//! any build, exit 1, and writes nothing.

use factoryctl::claude_version::newest;

#[test]
fn accept_claude_version_is_off() {
    let want = format!(
        "not available in this release: only tested versions run; install claude-code={}",
        newest().apt
    );
    for build in ["m39", "no-such-build", ""] {
        let e = factoryctl::commands::accept_version::run(build).unwrap_err();
        assert!(e.starts_with(&want), "{e}");
    }
    // Through the binary, as whoever runs the tests: refused the same way, before anything is
    // read (the build need not exist) or written.
    let home = tempfile::tempdir().unwrap();
    for build in ["m39", "no-such-build"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_factoryctl"))
            .args(["accept", "claude-version", build])
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{build}");
        assert!(out.stdout.is_empty(), "{build}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(&want), "{build}: {err}");
    }
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}

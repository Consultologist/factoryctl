//! The gpg home of the root half's signing key check never comes from `TMPDIR`. Its own test
//! binary, with one test, because it sets the process's environment.

mod common;

use common::{ScriptedRunner, healthy_users};
use factoryctl::commands::{ColorChoice, Style};
use factoryctl::doctor::report::Report;
use factoryctl::doctor::root::root_rows;
use factoryctl::doctor::sys::{Ran, Runner, Sys};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Mutex;

const KEY: &str = "etc/factoryctl/credentials/m39/signing-key";

/// Records gpg's `--homedir`; every other command is the scripted runner's (nothing scripted).
struct GpgRecorder {
    inner: ScriptedRunner,
    homedirs: Mutex<Vec<PathBuf>>,
}

impl Runner for GpgRecorder {
    fn run(&self, argv: &[&str]) -> Result<Ran, String> {
        if argv.first() == Some(&"/usr/bin/gpg") {
            assert_eq!(argv[4], "--homedir");
            self.homedirs.lock().unwrap().push(PathBuf::from(argv[5]));
            return Ok(Ran {
                code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            });
        }
        self.inner.run(argv)
    }
}

#[test]
fn gpg_homedir_ignores_tmpdir() {
    let cfg_dir = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(cfg_dir.path());
    let root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join(KEY).parent().unwrap()).unwrap();
    fs::write(root.path().join(KEY), "key").unwrap();
    for (dir, mode) in [("root", 0o700), ("tmp", 0o1777)] {
        fs::create_dir(root.path().join(dir)).unwrap();
        fs::set_permissions(root.path().join(dir), fs::Permissions::from_mode(mode)).unwrap();
    }
    // SAFETY: this binary's only test; nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("TMPDIR", elsewhere.path()) };
    assert_eq!(std::env::temp_dir(), elsewhere.path());
    let users = healthy_users();
    let runner = GpgRecorder {
        inner: ScriptedRunner::new(),
        homedirs: Mutex::new(Vec::new()),
    };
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
    let mut buf = Vec::new();
    root_rows(
        &sys,
        &cfg,
        &mut Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None)),
    );
    let dirs = runner.homedirs.lock().unwrap().clone();
    assert_eq!(dirs.len(), 1, "{}", String::from_utf8_lossy(&buf));
    assert!(!dirs[0].starts_with(elsewhere.path()), "{dirs:?}");
    assert_eq!(dirs[0].parent().unwrap(), root.path().join("root"));
    assert!(fs::read_dir(elsewhere.path()).unwrap().next().is_none());
}

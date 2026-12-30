//! `init units`, `init credentials` and `init settings` read the installed config only through
//! the guarded path: the folders are checked first, and "not installed" is told from "invalid".

mod common;

use common::{FIXTURE, FakeUsers, ScriptedRunner, healthy_users};
use factoryctl::init::init_credentials_installed;
use factoryctl::init::install::{Confirm, Target};
use factoryctl::init::settings::init_settings;
use factoryctl::init::units::init_units_installed;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

fn uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

struct Env {
    tmp: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        Env {
            tmp: tempfile::tempdir().unwrap(),
        }
    }
    fn base(&self) -> PathBuf {
        let b = self.tmp.path().join("root");
        fs::create_dir_all(&b).unwrap();
        b
    }
    fn builds(&self, base: &Path, mode: u32, text: Option<&str>) -> PathBuf {
        let d = base.join("etc/factoryctl/builds");
        fs::create_dir_all(&d).unwrap();
        if let Some(t) = text {
            fs::write(d.join("m39.toml"), t).unwrap();
        }
        for f in [base.join("etc"), base.join("etc/factoryctl")] {
            fs::set_permissions(f, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::set_permissions(&d, fs::Permissions::from_mode(mode)).unwrap();
        d
    }
}

/// Each subcommand, run against `base`; the error it gave and whether anything was written.
fn all_three(base: &Path) -> Vec<(&'static str, Result<(), String>)> {
    let t = Target { base, owner: uid() };
    let users: FakeUsers = healthy_users();
    let mut out = Vec::new();
    vec![
        (
            "units",
            init_units_installed(
                &t,
                &users,
                "m39",
                &ScriptedRunner::new(),
                &mut Confirm::NoTerminal,
                &mut out,
            ),
        ),
        (
            "credentials",
            init_credentials_installed(&t, "m39", &users, &mut Confirm::NoTerminal, &mut out),
        ),
        (
            "settings",
            init_settings(&t, "m39", &mut Confirm::NoTerminal, &mut out),
        ),
    ]
}

fn nothing_written(base: &Path) {
    for p in [
        "etc/systemd",
        "etc/claude-code",
        "etc/factoryctl/claude-code",
        "etc/factoryctl/credentials",
    ] {
        assert!(!base.join(p).exists(), "{p} was made");
    }
}

#[test]
fn group_writable_builds_folder_refused_by_all() {
    let env = Env::new();
    let base = env.base();
    env.builds(&base, 0o775, Some(FIXTURE));
    for (name, r) in all_three(&base) {
        let e = r.expect_err(name);
        assert!(e.contains("can be written by its group"), "{name}: {e:?}");
    }
    nothing_written(&base);
}

#[test]
fn linked_builds_folder_refused_by_all() {
    let env = Env::new();
    let base = env.base();
    let real = base.join("elsewhere");
    fs::create_dir_all(&real).unwrap();
    fs::write(real.join("m39.toml"), FIXTURE).unwrap();
    fs::create_dir_all(base.join("etc/factoryctl")).unwrap();
    for f in [base.join("etc"), base.join("etc/factoryctl")] {
        fs::set_permissions(f, fs::Permissions::from_mode(0o755)).unwrap();
    }
    symlink(&real, base.join("etc/factoryctl/builds")).unwrap();
    for (name, r) in all_three(&base) {
        let e = r.expect_err(name);
        assert!(e.contains("is a link"), "{name}: {e:?}");
    }
    nothing_written(&base);
}

#[test]
fn not_installed_is_told_from_invalid() {
    let env = Env::new();
    let base = env.base();
    env.builds(&base, 0o755, None);
    let t = Target {
        base: &base,
        owner: uid(),
    };
    let mut out = Vec::new();
    let users = healthy_users();
    let e = init_credentials_installed(&t, "m39", &users, &mut Confirm::NoTerminal, &mut out)
        .unwrap_err();
    assert!(e.contains("not installed"), "{e:?}");
    assert!(e.contains("sudo factoryctl init config"), "{e:?}");
    let e = init_units_installed(
        &t,
        &healthy_users(),
        "m39",
        &ScriptedRunner::new(),
        &mut Confirm::NoTerminal,
        &mut out,
    )
    .unwrap_err();
    assert!(e.contains("not installed"), "{e:?}");
    let e = init_settings(&t, "m39", &mut Confirm::NoTerminal, &mut out).unwrap_err();
    assert!(e.contains("not installed"), "{e:?}");

    fs::write(base.join("etc/factoryctl/builds/m39.toml"), "not = [toml").unwrap();
    let e = init_credentials_installed(&t, "m39", &users, &mut Confirm::NoTerminal, &mut out)
        .unwrap_err();
    assert!(!e.contains("not installed"), "{e:?}");
    assert!(e.contains("is installed but invalid"), "{e:?}");
    assert!(e.contains("m39.toml"), "{e:?}");
    assert!(e.contains("Correct it"), "{e:?}");
    let e = init_settings(&t, "m39", &mut Confirm::NoTerminal, &mut out).unwrap_err();
    assert!(e.contains("is installed but invalid"), "{e:?}");
    nothing_written(&base);
}

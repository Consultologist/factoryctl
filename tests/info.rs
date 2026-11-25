//! `info` under a temporary root with a scripted runner.

mod common;

use common::{ScriptedRunner, healthy_users};
use factoryctl::commands::info;
use factoryctl::doctor::sys::Sys;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn scripted() -> ScriptedRunner {
    let mut r = ScriptedRunner::new();
    r.answer(
        "/usr/local/bin/claude --version",
        0,
        "2.1.330 (Claude Code)\n",
    );
    r.answer(
        "/usr/bin/gh --version",
        0,
        "gh version 2.80.0 (2026-01-01)\n",
    );
    r.answer("/usr/bin/git --version", 0, "git version 2.50.0\n");
    r.answer(
        "/usr/bin/systemctl --version",
        0,
        "systemd 257 (257.1)\n+PAM\n",
    );
    r.answer(
        "/usr/bin/systemctl is-enabled factoryctl-session-m39.socket",
        0,
        "enabled\n",
    );
    r
}

fn root_with_config() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("etc/factoryctl/builds");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("m39.toml"), common::FIXTURE).unwrap();
    root
}

fn report(
    root: &Path,
    runner: &ScriptedRunner,
    build: Option<&str>,
    json: bool,
) -> (Result<(), String>, String) {
    let users = healthy_users();
    let env = |_: &str| None;
    let sys = Sys {
        root,
        owner: nix::unistd::getuid().as_raw(),
        users: &users,
        runner,
        env: &env,
        now: time::OffsetDateTime::now_utc(),
        uid: nix::unistd::getuid().as_raw(),
    };
    let mut out = Vec::new();
    let r = info::run(&sys, build, json, &mut out);
    (r, String::from_utf8(out).unwrap())
}

#[test]
fn text_lists_tools() {
    let root = root_with_config();
    let (r, out) = report(root.path(), &scripted(), None, false);
    r.unwrap();
    assert!(
        out.contains("claude: /usr/local/bin/claude 2.1.330\n"),
        "{out}"
    );
    for h in ["factoryctl\n", "tools\n", "where things are\n"] {
        assert!(out.contains(h), "{out}");
    }
}

#[test]
fn json_shape() {
    let root = root_with_config();
    let (r, out) = report(root.path(), &scripted(), Some("m39"), true);
    r.unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    for k in ["version", "commit", "date", "rust", "path", "root_owned"] {
        assert!(v["factoryctl"].get(k).is_some(), "{k}");
    }
    for t in ["claude", "gh", "git", "systemd"] {
        assert!(v["tools"][t]["path"].is_string() && v["tools"][t]["version"].is_string());
    }
    assert_eq!(v["tools"]["claude"]["version"], "2.1.330");
    assert_eq!(v["where"]["config_dir"], "/etc/factoryctl/builds");
    assert_eq!(v["where"]["builds"][0], "m39");
    assert!(v["where"]["user"]["runtime_dir"].is_string());
    for k in [
        "name",
        "checkout",
        "worktrees",
        "base_branch",
        "integration_branch",
        "socket",
        "service",
        "socket_enabled",
        "state",
    ] {
        assert!(v["build"].get(k).is_some(), "{k}");
    }
    assert_eq!(v["build"]["socket_enabled"], true);
    assert_eq!(v["build"]["socket"], "/run/factoryctl/session-m39.sock");
}

#[test]
fn unreadable_is_noted() {
    let root = root_with_config();
    let dir = root.path().join("etc/claude-code");
    fs::create_dir_all(&dir).unwrap();
    let f = dir.join("managed-settings.json");
    fs::write(&f, "{}").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
    let (r, out) = report(root.path(), &scripted(), None, true);
    r.unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let who = factoryctl::commands::current_user();
    assert_eq!(
        v["where"]["managed_settings"]["guard_hook"],
        format!("not readable as {who}")
    );
}

#[test]
fn with_build_names_units() {
    let root = root_with_config();
    let (r, out) = report(root.path(), &scripted(), Some("m39"), false);
    r.unwrap();
    assert!(out.contains("build m39\n"), "{out}");
    assert!(out.contains("factoryctl-session-m39.socket"), "{out}");
    assert!(out.contains("factoryctl-session-m39@.service"), "{out}");
}

#[test]
fn unknown_build_is_an_error() {
    let root = root_with_config();
    let (r, _) = report(root.path(), &scripted(), Some("nope"), false);
    assert!(r.is_err());
}

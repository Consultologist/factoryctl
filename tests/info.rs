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
    r.answer("/usr/bin/claude --version", 0, "2.1.330 (Claude Code)\n");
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

/// The fixture build's own managed settings, under the test's root.
const M39_SETTINGS: &str = "etc/factoryctl/claude-code/m39/managed-settings.json";

/// The programs `info` runs, each checked before it runs.
const PROGRAMS: [&str; 4] = [
    "/usr/bin/claude",
    "/usr/bin/gh",
    "/usr/bin/git",
    "/usr/bin/systemctl",
];

/// Every missing folder of `rel` under `root` made 0755, whatever the umask.
fn dirs(root: &Path, rel: &str) {
    let mut cur = root.to_path_buf();
    for part in rel.split('/') {
        cur.push(part);
        if !cur.exists() {
            fs::create_dir(&cur).unwrap();
            fs::set_permissions(&cur, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

/// A stand-in for the program `p` under `root` with `mode` (never run: the runner is scripted).
fn program(root: &Path, p: &str, mode: u32) {
    let at = root.join(p.trim_start_matches('/'));
    dirs(
        root,
        at.parent()
            .unwrap()
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .unwrap(),
    );
    fs::write(&at, "\x7fELF").unwrap();
    fs::set_permissions(&at, fs::Permissions::from_mode(mode)).unwrap();
}

fn root_with_config() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
    dirs(root.path(), "etc/factoryctl/builds");
    let dir = root.path().join("etc/factoryctl/builds");
    fs::write(dir.join("m39.toml"), common::FIXTURE).unwrap();
    for p in PROGRAMS {
        program(root.path(), p, 0o755);
    }
    root
}

fn report(
    root: &Path,
    runner: &ScriptedRunner,
    build: Option<&str>,
    json: bool,
) -> (Result<(), String>, String) {
    report_owned_by(root, runner, build, json, nix::unistd::getuid().as_raw())
}

fn report_owned_by(
    root: &Path,
    runner: &ScriptedRunner,
    build: Option<&str>,
    json: bool,
    owner: u32,
) -> (Result<(), String>, String) {
    let users = healthy_users();
    let env = |_: &str| None;
    let sys = Sys {
        root,
        owner,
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
    assert!(out.contains("claude: /usr/bin/claude 2.1.330\n"), "{out}");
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
    if nix::unistd::getuid().is_root() {
        return;
    }
    let root = root_with_config();
    dirs(root.path(), "etc/factoryctl/claude-code/m39");
    let f = root.path().join(M39_SETTINGS);
    fs::write(&f, "{}").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
    let (r, out) = report(root.path(), &scripted(), None, true);
    r.unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let who = factoryctl::commands::current_user();
    assert_eq!(
        v["where"]["managed_settings"][0]["guard_hook"],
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

/// Several builds installed (0.4.0, #80): `info` takes either build and names its own units, and
/// lists both.
#[test]
fn either_of_two_builds() {
    let root = root_with_config();
    let dir = root.path().join("etc/factoryctl/builds");
    fs::write(
        dir.join("par.toml"),
        common::par_text_beside(common::FIXTURE, Path::new("/home")),
    )
    .unwrap();
    let mut runner = scripted();
    runner.answer(
        "/usr/bin/systemctl is-enabled factoryctl-session-par.socket",
        0,
        "enabled\n",
    );
    for build in ["m39", "par"] {
        let (r, out) = report(root.path(), &runner, Some(build), true);
        r.unwrap();
        let v = as_json(&out);
        assert_eq!(v["build"]["name"], build, "{out}");
        assert_eq!(
            v["build"]["socket_unit"],
            format!("factoryctl-session-{build}.socket"),
            "{out}"
        );
        assert_eq!(
            v["where"]["builds"],
            serde_json::json!(["m39", "par"]),
            "{out}"
        );
    }
}

#[test]
fn unknown_build_is_an_error() {
    let root = root_with_config();
    let (r, _) = report(root.path(), &scripted(), Some("nope"), false);
    assert!(r.is_err());
}

fn settings(root: &Path, body: &str) {
    dirs(root, "etc/factoryctl/claude-code/m39");
    let f = root.join(M39_SETTINGS);
    fs::write(&f, body).unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
}

fn as_json(out: &str) -> serde_json::Value {
    serde_json::from_str(out).unwrap()
}

#[test]
fn wrong_owner_is_unknown_not_unreadable() {
    let root = root_with_config();
    settings(root.path(), "{}");
    let other = nix::unistd::getuid().as_raw() + 1;
    let (r, out) = report_owned_by(root.path(), &scripted(), None, true, other);
    r.unwrap();
    let g = as_json(&out)["where"]["managed_settings"][0]["guard_hook"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(g.starts_with("unknown ("), "{g}");
    assert!(!g.contains("not readable"), "{g}");
}

#[test]
fn systemctl_failure_is_unknown() {
    let root = root_with_config();
    let mut r = scripted();
    r.error(
        "/usr/bin/systemctl is-enabled factoryctl-session-m39.socket",
        "did not finish in 15 s",
    );
    let (res, out) = report(root.path(), &r, Some("m39"), true);
    res.unwrap();
    let e = as_json(&out)["build"]["socket_enabled"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(e.starts_with("unknown (") && e.contains("15 s"), "{e}");
}

#[test]
fn corrupt_managed_settings_is_unknown() {
    let root = root_with_config();
    settings(root.path(), "{ not json");
    let (r, out) = report(root.path(), &scripted(), None, true);
    r.unwrap();
    assert_eq!(
        as_json(&out)["where"]["managed_settings"][0]["guard_hook"],
        "unknown (not valid JSON)"
    );
}

#[test]
fn missing_config_folder_is_none() {
    let root = tempfile::tempdir().unwrap();
    let (r, out) = report(root.path(), &scripted(), None, true);
    r.unwrap();
    assert_eq!(
        as_json(&out)["where"]["builds"],
        "none (/etc/factoryctl/builds does not exist)"
    );
}

/// A program the build user could have replaced (here group-writable) is never run, even to
/// ask its version: `info` may run as root.
#[test]
fn unverified_programs_are_not_run() {
    for p in PROGRAMS {
        let root = root_with_config();
        program(root.path(), p, 0o775);
        let runner = scripted();
        let (r, out) = report(root.path(), &runner, Some("m39"), true);
        r.unwrap();
        assert!(
            !runner
                .calls()
                .iter()
                .any(|c| c.starts_with(&format!("{p} "))),
            "{p} was run: {:?}",
            runner.calls()
        );
        let v = as_json(&out);
        let key = match p {
            "/usr/bin/claude" => "claude",
            "/usr/bin/gh" => "gh",
            "/usr/bin/git" => "git",
            _ => "systemd",
        };
        let version = v["tools"][key]["version"].as_str().unwrap().to_string();
        assert!(
            version.starts_with("unknown (not run: ") && version.contains("mode 0775"),
            "{version}"
        );
        if key == "systemd" {
            let e = v["build"]["socket_enabled"].as_str().unwrap().to_string();
            assert!(e.starts_with("unknown (not run: "), "{e}");
        }
    }
}

/// The managed settings as a FIFO: `info` neither blocks opening it nor reads it; it says what
/// it is. (Before, a plain open waited for a writer.)
#[test]
fn managed_settings_fifo_does_not_block() {
    let root = root_with_config();
    dirs(root.path(), "etc/factoryctl/claude-code/m39");
    let f = root.path().join(M39_SETTINGS);
    nix::unistd::mkfifo(&f, nix::sys::stat::Mode::from_bits_truncate(0o644)).unwrap();
    let (r, out) = report(root.path(), &scripted(), None, true);
    r.unwrap();
    let g = as_json(&out)["where"]["managed_settings"][0]["guard_hook"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        g.starts_with("unknown (") && g.contains("not a regular file"),
        "{g}"
    );
}

/// A link at the managed settings is never followed, by the pre-probe either.
#[test]
fn managed_settings_link_is_unknown() {
    let root = root_with_config();
    settings(root.path(), "{}");
    let f = root.path().join(M39_SETTINGS);
    let real = root.path().join("etc/factoryctl/claude-code/m39/real.json");
    fs::rename(&f, &real).unwrap();
    std::os::unix::fs::symlink(&real, &f).unwrap();
    let (r, out) = report(root.path(), &scripted(), None, true);
    r.unwrap();
    let g = as_json(&out)["where"]["managed_settings"][0]["guard_hook"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(g.starts_with("unknown (") && g.contains("is a link"), "{g}");
}

/// `managed_settings` lists each installed build's own file and whether it has the guard's hook;
/// the server's `/etc/claude-code` is not one of them.
#[test]
fn managed_settings_one_per_build() {
    let root = root_with_config();
    fs::write(
        root.path().join("etc/factoryctl/builds/m40.toml"),
        common::FIXTURE,
    )
    .unwrap();
    let hooked = factoryctl::init::settings::merge(None, &Default::default(), "m39").unwrap();
    settings(root.path(), &hooked);
    // The server's own file, with the hook: not reported.
    dirs(root.path(), "etc/claude-code");
    fs::write(
        root.path().join("etc/claude-code/managed-settings.json"),
        &hooked,
    )
    .unwrap();
    let (r, out) = report(root.path(), &scripted(), None, true);
    r.unwrap();
    assert_eq!(
        as_json(&out)["where"]["managed_settings"],
        serde_json::json!([
            {"build": "m39", "path": "/etc/factoryctl/claude-code/m39/managed-settings.json", "guard_hook": true},
            {"build": "m40", "path": "/etc/factoryctl/claude-code/m40/managed-settings.json", "guard_hook": false},
        ])
    );
    let (r, out) = report(root.path(), &scripted(), None, false);
    r.unwrap();
    assert!(
        out.contains(
            "  managed settings of m39: /etc/factoryctl/claude-code/m39/managed-settings.json (guard hook: true)\n"
        ),
        "{out}"
    );
    assert!(
        out.contains(
            "  managed settings of m40: /etc/factoryctl/claude-code/m40/managed-settings.json (guard hook: false)\n"
        ),
        "{out}"
    );
}

/// The config folder cannot be read: there is no build to list, so `managed_settings` is empty.
#[test]
fn managed_settings_empty_when_the_builds_cannot_be_read() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let root = root_with_config();
    settings(root.path(), "{}");
    let builds = root.path().join("etc/factoryctl/builds");
    fs::set_permissions(&builds, fs::Permissions::from_mode(0o000)).unwrap();
    let (r, out) = report(root.path(), &scripted(), None, true);
    fs::set_permissions(&builds, fs::Permissions::from_mode(0o755)).unwrap();
    r.unwrap();
    let v = as_json(&out);
    assert!(
        v["where"]["builds"]
            .as_str()
            .is_some_and(|b| b.starts_with("not readable as")),
        "{v}"
    );
    assert_eq!(v["where"]["managed_settings"], serde_json::json!([]));
}

/// 0.4.0, #86: with a build, `info` names its Claude Code version and its own program, with what
/// that program says (checked before it runs, as every program is); missing, it says so.
#[test]
fn the_builds_claude_program() {
    const PROGRAM: &str = "/opt/factoryctl/claude/2.1.330/usr/bin/claude";
    let root = root_with_config();
    program(root.path(), PROGRAM, 0o755);
    let mut r = scripted();
    r.answer(
        &format!("{PROGRAM} --version"),
        0,
        "2.1.330 (Claude Code)\n",
    );
    let (res, out) = report(root.path(), &r, Some("m39"), true);
    res.unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["build"]["claude_version"], "2.1.330");
    assert_eq!(v["build"]["claude"]["path"], PROGRAM);
    assert_eq!(v["build"]["claude"]["version"], "2.1.330");
    let (res, out) = report(root.path(), &r, Some("m39"), false);
    res.unwrap();
    assert!(
        out.contains(&format!(
            "  claude ([sessions] claude_version 2.1.330): {PROGRAM} 2.1.330\n"
        )),
        "{out}"
    );

    fs::remove_file(root.path().join(PROGRAM.trim_start_matches('/'))).unwrap();
    let (res, out) = report(root.path(), &r, Some("m39"), true);
    res.unwrap();
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let got = v["build"]["claude"]["version"].as_str().unwrap();
    assert!(got.starts_with("unknown (not run: "), "{got}");
}

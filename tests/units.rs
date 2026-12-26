mod common;

use common::fixture_build;
use factoryctl::units::{render_service, render_socket};
use std::path::Path;

const SOCKET: &str = "\
[Unit]
Description=factoryctl: start sessions of build m39 as builder

[Socket]
ListenStream=/run/factoryctl/session-m39.sock
SocketUser=root
SocketGroup=factoryctl-drivers
# the default is 0666: set it
SocketMode=0660
# one service instance per connection
Accept=yes

[Install]
WantedBy=sockets.target
";

const SERVICE: &str = "\
[Unit]
Description=factoryctl session of build m39
CollectMode=inactive-or-failed

[Service]
User=builder
Environment=FACTORYCTL_BUILD=m39
# the system's tools alone: nothing of the home is on the PATH
Environment=PATH=/usr/local/bin:/usr/bin
# as root (\"+\"): fingerprint the build user's configuration, refuse on a change
ExecStartPre=+/usr/bin/factoryctl session --fingerprint
ExecStart=/usr/bin/factoryctl session
# as root (\"+\"), after the session's processes are stopped: the final advisory exit line
ExecStopPost=+/usr/bin/factoryctl session --report-exit
StandardInput=socket
StandardOutput=socket
StandardError=socket
# when the session ends, stop every process it started
KillMode=control-group
NoNewPrivileges=yes
# a session cannot make a user namespace: it could cover the managed settings folder with an
# empty one and start a second claude that does not see them. systemd's filter stops new user
# namespaces for the session and everything it starts (0.2.0, Task 10)
RestrictNamespaces=~user
# no user manager, no system bus and no other process (0.2.0, Task 17): a session could turn its
# user's lingering on over the system bus, or use a user manager a login started, and leave a
# process outside this unit that outlives it. /run/user hides every user's runtime folder (the
# user bus, the agents' sockets); the whole of /run/dbus, so a socket made again is hidden too
# (\"-\": a server with no system bus); and a PID namespace of its own, so no process outside the
# unit is seen, nor its /proc/<pid>/root. factoryctl session is that namespace's process 1: it
# handles SIGTERM, SIGINT and SIGHUP, and reaps the orphans given to it
TemporaryFileSystem=/run/user:ro
InaccessiblePaths=-/run/dbus
PrivatePIDs=yes
PrivateTmp=yes
# System V and POSIX IPC of the session's own, removed when it ends; a private /dev, so its own
# /dev/shm (plan 4d, D8)
PrivateIPC=yes
RemoveIPC=yes
PrivateDevices=yes
# the whole system read-only, /home included; the session's home is its own empty tmpfs
ProtectSystem=strict
# this build's own Claude Code managed settings, read-only over Claude Code's folder; no \"-\": a
# missing source stops the session
BindReadOnlyPaths=/etc/factoryctl/claude-code/m39:/etc/claude-code
# this build's own Claude Code (sessions.claude_version), read-only over the package's program, so
# a nested claude is the same; no \"-\": a missing program stops the session
BindReadOnlyPaths=/opt/factoryctl/claude/2.1.330/usr/bin/claude:/usr/bin/claude
TemporaryFileSystem=/home/builder:mode=0700,uid=1001,gid=1002
BindPaths=/home/builder/Projects
BindReadOnlyPaths=/opt/m39-ro:/home/builder/.cache/ro
LoadCredential=claude-token:/etc/factoryctl/credentials/m39/claude-token
LoadCredential=ssh-example-one:/etc/factoryctl/credentials/m39/ssh/example-one
# only the binds are writable
ReadWritePaths=/home/builder/Projects
";

const IDS: &[&str] = &["claude-token", "ssh-example-one"];

fn ids() -> Vec<String> {
    IDS.iter().map(|s| s.to_string()).collect()
}

fn with_home(c: &mut factoryctl::config::BuildConfig, binds: &[&str], ro: &[(&str, &str)]) {
    c.home.binds = binds.iter().map(std::path::PathBuf::from).collect();
    c.home.read_only_binds = ro
        .iter()
        .map(|(t, s)| (std::path::PathBuf::from(t), std::path::PathBuf::from(s)))
        .collect();
}

fn service_cfg() -> factoryctl::config::BuildConfig {
    let mut c = cfg_as("builder", "m39");
    with_home(
        &mut c,
        &["/home/builder/Projects"],
        &[("/home/builder/.cache/ro", "/opt/m39-ro")],
    );
    c
}

fn cfg_as(user: &str, name: &str) -> factoryctl::config::BuildConfig {
    let t = tempfile::tempdir().unwrap();
    let mut c = fixture_build(t.path());
    c.build_user = user.into();
    c.name = name.into();
    c
}

#[test]
fn socket_unit_exact() {
    let c = cfg_as("builder", "m39");
    assert_eq!(render_socket(&c).unwrap(), SOCKET);
}

/// D8: a session's IPC and `/dev/shm` are its own, and gone when it ends (ruling R7: a private
/// `/dev`, `PrivateDevices=yes`, kept as the container showed).
#[test]
fn service_has_private_ipc_and_shm() {
    let got = render_service(
        &service_cfg(),
        Path::new("/home/builder"),
        1001,
        1002,
        &ids(),
    )
    .unwrap();
    for line in ["PrivateIPC=yes", "RemoveIPC=yes", "PrivateDevices=yes"] {
        assert_eq!(got.lines().filter(|l| *l == line).count(), 1, "{line}");
    }
}

#[test]
fn service_unit_exact() {
    let c = service_cfg();
    let got = render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).unwrap();
    assert_eq!(got, SERVICE);
    assert!(!got.contains('@'), "an unreplaced placeholder");
    // no secret in the unit: credential paths only
    assert!(!got.contains("ANTHROPIC_API_KEY"));
}

/// Each build's service shows that build's own settings folder as `/etc/claude-code`, exactly
/// once, with no `-`: a missing source must stop the session.
#[test]
fn service_mounts_the_builds_settings() {
    for build in ["m39", "fctest"] {
        let mut c = service_cfg();
        c.name = build.into();
        let got = render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).unwrap();
        let want =
            format!("BindReadOnlyPaths=/etc/factoryctl/claude-code/{build}:/etc/claude-code");
        let mounts: Vec<&str> = got
            .lines()
            .filter(|l| l.contains("/etc/claude-code"))
            .collect();
        assert_eq!(mounts, [want.as_str()], "{build}");
        assert!(!got.contains("BindReadOnlyPaths=-"), "{build}");
    }
}

/// Task 10: no session can make a user namespace, whatever the build's config.
#[test]
fn service_blocks_user_namespaces() {
    for build in ["m39", "fctest"] {
        let mut c = service_cfg();
        c.name = build.into();
        let got = render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).unwrap();
        let lines: Vec<&str> = got
            .lines()
            .filter(|l| l.starts_with("RestrictNamespaces="))
            .collect();
        assert_eq!(lines, ["RestrictNamespaces=~user"], "{build}");
    }
}

/// Task 17: no session reaches a user manager, the system bus or a process outside its unit,
/// whatever the build's config: every rendered service has exactly these three lines.
#[test]
fn service_hides_user_managers() {
    for build in ["m39", "fctest"] {
        let mut c = service_cfg();
        c.name = build.into();
        with_home(
            &mut c,
            &["/home/builder/Projects"],
            &[("/home/builder/x", "/opt/x")],
        );
        let got = render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).unwrap();
        let lines = |prefix: &str| -> Vec<String> {
            got.lines()
                .filter(|l| l.starts_with(prefix))
                .map(str::to_string)
                .collect()
        };
        assert_eq!(
            lines("TemporaryFileSystem=/run"),
            ["TemporaryFileSystem=/run/user:ro"],
            "{build}"
        );
        assert_eq!(
            lines("InaccessiblePaths="),
            ["InaccessiblePaths=-/run/dbus"],
            "{build}"
        );
        assert_eq!(lines("PrivatePIDs="), ["PrivatePIDs=yes"], "{build}");
        // The home's own tmpfs is still there, beside them.
        assert_eq!(lines("TemporaryFileSystem=").len(), 2, "{build}");
    }
}

#[test]
fn no_home_local_bin_in_path() {
    let c = service_cfg();
    let got = render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).unwrap();
    assert!(!got.contains(".local/bin"));
    let paths: Vec<&str> = got.lines().filter(|l| l.contains("PATH=")).collect();
    assert_eq!(paths, ["Environment=PATH=/usr/local/bin:/usr/bin"]);
}

#[test]
fn render_refuses_bad_bind() {
    let bad = [
        "relative/x",
        "/home/b/a b",
        "/home/b/a%h",
        "/home/b/a\\b",
        "/home/b/\"x\"",
        "/home/b/../etc",
        "/home/b//x",
        "/home/b/./x",
        "/home/b/x/",
        "/home/b/a\nb",
        "/home/b/é",
        "",
    ];
    let mut failures = Vec::new();
    for b in bad {
        let mut c = service_cfg();
        with_home(&mut c, &[b], &[]);
        if render_service(&c, Path::new("/home/builder"), 1, 2, &[]).is_ok() {
            failures.push(format!("bind {b:?}"));
        }
        let mut c = service_cfg();
        with_home(&mut c, &[], &[("/home/builder/.cache/ro", b)]);
        if render_service(&c, Path::new("/home/builder"), 1, 2, &[]).is_ok() {
            failures.push(format!("read-only source {b:?}"));
        }
        let mut c = service_cfg();
        with_home(&mut c, &[], &[(b, "/opt/ro")]);
        if render_service(&c, Path::new("/home/builder"), 1, 2, &[]).is_ok() {
            failures.push(format!("read-only target {b:?}"));
        }
    }
    assert!(failures.is_empty(), "rendered:\n{}", failures.join("\n"));
}

#[test]
fn render_refuses_bad_credential_id() {
    let mut failures = Vec::new();
    let long = format!("ssh-{}", "a".repeat(252));
    let refused: Vec<&str> = vec![
        "",
        ".x",
        &long,
        "ssh-a b",
        "ssh-a%b",
        "ssh-a:b",
        "ssh-a/b",
        "ssh-a\\b",
        "ssh-a\"b",
        "ssh-a\nb",
        "ssh-é",
        "ssh-",
        "ssh-.x",
        "ssh-..",
        // Only the kinds the wrapper knows (claude-token, gh-token, signing-key, ssh-<alias>).
        "ssh",
        "aws-token",
        "a.b",
        "A_b",
        "claude-token2",
        "Gh-token",
        // The files ssh reads in ~/.ssh by name, never a host alias.
        "ssh-config",
        "ssh-known_hosts",
        "ssh-known_hosts2",
        "ssh-authorized_keys",
        "ssh-authorized_keys2",
        "ssh-rc",
        "ssh-environment",
    ];
    for id in refused {
        let c = service_cfg();
        let r = render_service(&c, Path::new("/home/builder"), 1, 2, &[id.to_string()]);
        if r.is_ok() {
            failures.push(format!("rendered id {id:?}"));
        }
    }
    let long_ok = format!("ssh-{}", "a".repeat(251));
    for id in [
        "claude-token",
        "gh-token",
        "signing-key",
        "ssh-host.example.invalid",
        "ssh-github-Repo",
        "ssh-config.x",
        "ssh-rc2",
        &long_ok,
    ] {
        let c = service_cfg();
        let r = render_service(&c, Path::new("/home/builder"), 1, 2, &[id.to_string()]);
        if r.is_err() {
            failures.push(format!("refused id {id:?}"));
        }
    }
    // the unit and the wrapper accept the same set
    for id in [
        "a.b", ".x", "ssh-.x", "ssh-", "A_b", "a b", "ssh", "ssh-rc", "gh-token", "ssh-x",
    ] {
        let c = service_cfg();
        let unit = render_service(&c, Path::new("/home/builder"), 1, 2, &[id.to_string()]);
        if unit.is_ok() != factoryctl::config::valid_credential_id(id) {
            failures.push(format!("unit and shared check differ on {id:?}"));
        }
    }
    assert!(failures.is_empty(), "failing:\n{}", failures.join("\n"));
}

#[test]
fn dotted_alias_exact() {
    let c = service_cfg();
    let got = render_service(
        &c,
        Path::new("/home/builder"),
        1001,
        1002,
        &["ssh-host.example.invalid".to_string()],
    )
    .unwrap();
    assert!(got.contains(
        "\nLoadCredential=ssh-host.example.invalid:/etc/factoryctl/credentials/m39/ssh/host.example.invalid\n"
    ));
}

#[test]
fn no_binds_exact() {
    let mut c = service_cfg();
    with_home(&mut c, &[], &[]);
    let got = render_service(&c, Path::new("/home/builder"), 1001, 1002, &[]).unwrap();
    let want = SERVICE
        .replace("BindPaths=/home/builder/Projects\n", "")
        .replace(
            "BindReadOnlyPaths=/opt/m39-ro:/home/builder/.cache/ro\n",
            "",
        )
        .replace(
            "LoadCredential=claude-token:/etc/factoryctl/credentials/m39/claude-token\n",
            "",
        )
        .replace(
            "LoadCredential=ssh-example-one:/etc/factoryctl/credentials/m39/ssh/example-one\n",
            "",
        )
        .replace("ReadWritePaths=/home/builder/Projects\n", "");
    assert_eq!(got, want);
}

#[test]
fn render_refuses_duplicates_and_root_ids() {
    let c = service_cfg();
    let h = Path::new("/home/builder");
    let dup = vec!["a".to_string(), "a".to_string()];
    assert!(render_service(&c, h, 1, 2, &dup).is_err());
    assert!(render_service(&c, h, 0, 2, &[]).is_err());
    assert!(render_service(&c, h, 1, 0, &[]).is_err());
}
#[test]
fn render_refuses_bad_values() {
    let mut failures = Vec::new();
    let ok_home = "/home/builder";
    let rows: &[(&str, &str, &str, &str)] = &[
        ("name with %", "builder", "m%i", ok_home),
        ("name with space", "builder", "m 39", ok_home),
        ("name with newline", "builder", "m\nExecStart=x", ok_home),
        ("name empty", "builder", "", ok_home),
        ("name leading dot", "builder", ".m39", ok_home),
        ("user with %", "bu%n", "m39", ok_home),
        ("user upper", "Builder", "m39", ok_home),
        ("user space", "a b", "m39", ok_home),
        ("user leading digit", "1abc", "m39", ok_home),
        ("user empty", "", "m39", ok_home),
        (
            "user 33 chars",
            "abcdefghijklmnopqrstuvwxyzabcdefg",
            "m39",
            ok_home,
        ),
        ("home relative", "builder", "m39", "home/builder"),
        ("home with %", "builder", "m39", "/home/b%h"),
        ("home with space", "builder", "m39", "/home/my user"),
        ("home with quote", "builder", "m39", "/home/\"x\""),
        ("home with backslash", "builder", "m39", "/home/a\\b"),
        ("home with ..", "builder", "m39", "/home/../etc"),
        ("home with newline", "builder", "m39", "/home/a\nb"),
        ("home empty", "builder", "m39", ""),
        ("home is /", "builder", "m39", "/"),
        ("home trailing /", "builder", "m39", "/home/builder/"),
        ("home //", "builder", "m39", "/home//builder"),
        ("home with .", "builder", "m39", "/home/./x"),
    ];
    for (name, user, build, home) in rows {
        let c = cfg_as(user, build);
        if render_service(&c, Path::new(home), 1001, 1002, &[]).is_ok() {
            failures.push(format!("{name}: service rendered"));
        }
        if home == &ok_home && render_socket(&c).is_ok() {
            failures.push(format!("{name}: socket rendered"));
        }
    }
    // Good values pass.
    let c = cfg_as("_b-1", "m3.9_x-y");
    if render_service(&c, Path::new("/home/_b-1/a.b"), 1001, 1002, &[]).is_err() {
        failures.push("good values refused".into());
    }
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

/// `home.playwright_browsers_path` (the owner, 2026-12-02): the unit sets
/// `PLAYWRIGHT_BROWSERS_PATH` when the config names the folder, and nothing otherwise.
#[test]
fn playwright_browsers_path_in_the_unit() {
    let line = "Environment=PLAYWRIGHT_BROWSERS_PATH=/opt/ms-playwright";
    let mut c = service_cfg();
    let without = render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).unwrap();
    assert!(!without.contains("PLAYWRIGHT"), "{without}");
    c.home.playwright_browsers_path = Some("/opt/ms-playwright".into());
    let with = render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).unwrap();
    assert_eq!(with.lines().filter(|l| *l == line).count(), 1, "{with}");
    // Only that line (and its comment) differs.
    let added: Vec<&str> = with.lines().filter(|l| !without.contains(l)).collect();
    assert_eq!(added.len(), 2, "{added:?}");
    for name in ["ANTHROPIC_", "CLAUDE_CODE_USE_", "CLAUDE_CODE_OAUTH_TOKEN"] {
        assert!(!with.contains(name), "{name} in the unit");
    }
    c.home.playwright_browsers_path = Some("/opt/ms playwright".into());
    assert!(render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).is_err());
}

/// 0.4.0, #86: each build's service binds its own version's program over `/usr/bin/claude`,
/// exactly once, read-only, with no `-`; two builds on two versions bind two programs.
#[test]
fn service_binds_the_builds_claude() {
    let versions: Vec<&str> = factoryctl::commands::version::TESTED_CLAUDE_VERSIONS.to_vec();
    for (build, version) in [
        ("m39", versions[0]),
        ("fctest", versions[versions.len() - 1]),
    ] {
        let mut c = service_cfg();
        c.name = build.into();
        c.sessions.claude_version = version.into();
        let got = render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).unwrap();
        let want = format!(
            "BindReadOnlyPaths=/opt/factoryctl/claude/{version}/usr/bin/claude:/usr/bin/claude"
        );
        let binds: Vec<&str> = got
            .lines()
            .filter(|l| !l.starts_with('#') && l.contains("/usr/bin/claude"))
            .collect();
        assert_eq!(binds, [want.as_str()], "{build}");
    }
}

/// With `--features test-versions`, two builds on the two tested versions: their units differ in
/// the program bound, and only there (besides the build's name).
#[cfg(feature = "test-versions")]
#[test]
fn two_builds_on_two_versions() {
    let mut a = service_cfg();
    a.sessions.claude_version = "2.1.330".into();
    let mut b = service_cfg();
    b.sessions.claude_version = "0.0.0-test".into();
    let home = Path::new("/home/builder");
    let ua = render_service(&a, home, 1001, 1002, &ids()).unwrap();
    let ub = render_service(&b, home, 1001, 1002, &ids()).unwrap();
    let differ: Vec<(&str, &str)> = ua.lines().zip(ub.lines()).filter(|(x, y)| x != y).collect();
    assert_eq!(
        differ,
        [(
            "BindReadOnlyPaths=/opt/factoryctl/claude/2.1.330/usr/bin/claude:/usr/bin/claude",
            "BindReadOnlyPaths=/opt/factoryctl/claude/0.0.0-test/usr/bin/claude:/usr/bin/claude"
        )]
    );
}

/// A version that is not a plain path word never reaches a unit (the loader refuses it first;
/// the renderer checks the path too).
#[test]
fn a_bad_version_is_not_put_in_a_unit() {
    for v in ["../x", "a b", "%n", "x\ny"] {
        let mut c = service_cfg();
        c.sessions.claude_version = v.into();
        assert!(
            render_service(&c, Path::new("/home/builder"), 1001, 1002, &ids()).is_err(),
            "{v:?}"
        );
    }
}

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
# the system PATH does not include ~/.local/bin, where claude is installed
Environment=PATH=/home/builder/.local/bin:/usr/local/bin:/usr/bin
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
PrivateTmp=yes
# the whole system read-only, /home included; then the build user's home writable again
ProtectSystem=strict
ReadWritePaths=/home/builder
";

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

#[test]
fn service_unit_exact() {
    let c = cfg_as("builder", "m39");
    let got = render_service(&c, Path::new("/home/builder")).unwrap();
    assert_eq!(got, SERVICE);
    assert!(!got.contains('@'), "an unreplaced placeholder");
    // U4: no secrets named in the unit.
    assert!(!got.contains("ANTHROPIC_API_KEY"));
    assert!(!got.to_lowercase().contains("token"));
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
    ];
    for (name, user, build, home) in rows {
        let c = cfg_as(user, build);
        if render_service(&c, Path::new(home)).is_ok() {
            failures.push(format!("{name}: service rendered"));
        }
        if home == &ok_home && render_socket(&c).is_ok() {
            failures.push(format!("{name}: socket rendered"));
        }
    }
    // Good values pass.
    let c = cfg_as("_b-1", "m3.9_x-y");
    if render_service(&c, Path::new("/home/_b-1/a.b")).is_err() {
        failures.push("good values refused".into());
    }
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

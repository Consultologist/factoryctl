//! `setup` as a process. Relies on no such build being installed on the machine.

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_factoryctl"))
        .arg("setup")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn setup_without_build_exits_0() {
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.starts_with("factoryctl setup <build>: the one-time steps"),
        "{text}"
    );
}

#[test]
fn setup_unknown_build_exits_1() {
    let out = run(&["no-such-build-4c"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("/etc/factoryctl/builds/no-such-build-4c.toml"),
        "{err}"
    );
    assert!(
        err.contains("Run factoryctl setup without a build"),
        "{err}"
    );
}

#[test]
fn setup_bad_name_exits_1() {
    assert_eq!(run(&["../x"]).status.code(), Some(1));
}

#[test]
fn setup_extra_arg_exits_2() {
    assert_eq!(run(&["a", "b"]).status.code(), Some(2));
}

#[test]
fn setup_without_build_lists_all_titles() {
    let out = run(&[]);
    let text = String::from_utf8(out.stdout).unwrap();
    let mut at = 0;
    for title in [
        "The accounts",
        "SSH",
        "The build's config",
        "The credentials: tokens and keys",
        "The session units",
        "The managed settings",
        "The template, and its first baseline",
        "GitHub: <owner>/<repo>",
        "Notifications",
        "The runbook's names",
        "The full check, then the first run",
    ] {
        let pos = text[at..].find(title);
        assert!(pos.is_some(), "{title} after {at}");
        at += pos.unwrap();
    }
}

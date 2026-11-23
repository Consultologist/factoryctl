use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_factoryctl"))
}

#[test]
fn version_prints_name_and_version() {
    let out = bin().arg("version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("factoryctl 0.1.0"), "got {stdout:?}");
}

#[test]
fn unknown_command_fails() {
    let out = bin().arg("frobnicate").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn guard_refuses_empty_stdin() {
    let mut child = bin()
        .arg("guard")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take().unwrap().flush());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PreToolUse", "got {stdout:?}");
    assert_eq!(h["permissionDecision"], "deny", "got {stdout:?}");
    assert!(h["permissionDecisionReason"].is_string(), "got {stdout:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("Refused by factoryctl guard:"),
        "got {stderr:?}"
    );
}

#[test]
fn guard_help_refuses() {
    let cases: [&[&str]; 5] = [&["--help"], &["-h"], &["--version"], &["extra"], &["--"]];
    for extra in cases {
        let out = bin()
            .arg("guard")
            .args(extra)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "guard {extra:?}: {out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1, "guard {extra:?}: {stdout:?}");
        let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let h = &v["hookSpecificOutput"];
        assert_eq!(h["hookEventName"], "PreToolUse", "guard {extra:?}");
        assert_eq!(h["permissionDecision"], "deny", "guard {extra:?}");
        assert_eq!(
            h["permissionDecisionReason"], "factoryctl guard takes no arguments",
            "guard {extra:?}"
        );
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(
            stderr, "Refused by factoryctl guard: factoryctl guard takes no arguments\n",
            "guard {extra:?}"
        );
    }
}

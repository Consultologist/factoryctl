//! The built binary, which reads its config from `/etc/factoryctl/builds`: absent on a
//! development machine and in CI, so every event is refused. Skipped where it exists.

use serde_json::Value;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const READ_EVENT: &str = r#"{"session_id":"s","hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{"file_path":"a"},"cwd":"/tmp"}"#;

/// True (and a note printed) when the machine has a real config folder.
fn skip() -> bool {
    let present = Path::new("/etc/factoryctl/builds").exists();
    if present {
        eprintln!("note: /etc/factoryctl/builds exists on this machine; guard binary test skipped");
    }
    present
}

fn spawn() -> Child {
    spawn_as(Some("m39"))
}

/// The guard as the managed hook runs it, `guard m39`, with `FACTORYCTL_BUILD` set to `build`,
/// or removed (`None`).
fn spawn_as(build: Option<&str>) -> Child {
    spawn_with(&["m39"], build)
}

/// The guard given `args`, with `FACTORYCTL_BUILD` set to `build`, or removed (`None`).
fn spawn_with(args: &[&str], build: Option<&str>) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_factoryctl"));
    match build {
        Some(b) => cmd.env("FACTORYCTL_BUILD", b),
        None => cmd.env_remove("FACTORYCTL_BUILD"),
    };
    cmd.arg("guard")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Write `input` on a separate thread (errors ignored: the guard may stop reading),
/// close stdin, and wait for the output.
fn run(input: Vec<u8>) -> Output {
    run_as(Some("m39"), input)
}

fn run_as(build: Option<&str>, input: Vec<u8>) -> Output {
    let mut child = spawn_as(build);
    let mut stdin = child.stdin.take().unwrap();
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    out
}

/// Exit 2, one deny line on stdout, the refusal on stderr.
fn assert_refusal(out: &Output) {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    assert_eq!(stdout.lines().count(), 1, "got {stdout:?}");
    let v: Value = serde_json::from_str(&stdout).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PreToolUse");
    assert_eq!(h["permissionDecision"], "deny");
    let reason = h["permissionDecisionReason"].as_str().unwrap();
    let stderr = String::from_utf8(out.stderr.clone()).unwrap();
    assert_eq!(stderr, format!("Refused by factoryctl guard: {reason}\n"));
}

#[test]
fn binary_refuses_without_config() {
    if skip() {
        return;
    }
    let out = run(READ_EVENT.as_bytes().to_vec());
    assert_refusal(&out);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("Refused by factoryctl guard: cannot load the build config: "),
        "got {stderr:?}"
    );
}

#[test]
fn binary_refuses_garbage() {
    if skip() {
        return;
    }
    assert_refusal(&run(b"not json".to_vec()));
}

#[test]
fn binary_refuses_huge_input() {
    if skip() {
        return;
    }
    let start = Instant::now();
    let out = run(vec![b'a'; 5 * 1024 * 1024]);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_refusal(&out);
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("the hook event is too large"),
    );
}

#[test]
fn binary_refuses_stdin_left_open() {
    if skip() {
        return;
    }
    let mut child = spawn();
    let stdin = child.stdin.take().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(6) {
            let _ = child.kill();
            panic!("the guard did not exit within 6 s with stdin left open");
        }
        thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    drop(stdin);
    assert_refusal(&out);
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("the guard did not decide within 5 s"),
    );
}

/// The hook runs before every tool call: the slowest of 20 runs must stay under 500 ms.
/// Runs in debug and release alike (measured: about 10 ms and 1.4 ms at worst).
#[test]
fn binary_is_fast() {
    if skip() {
        return;
    }
    let mut slowest = Duration::ZERO;
    for _ in 0..20 {
        let start = Instant::now();
        let out = run(READ_EVENT.as_bytes().to_vec());
        slowest = slowest.max(start.elapsed());
        assert_refusal(&out);
    }
    eprintln!("slowest of 20 runs: {slowest:?}");
    assert!(
        slowest < Duration::from_millis(500),
        "slowest run {slowest:?}"
    );
}

#[cfg(feature = "panic-test")]
#[test]
fn binary_refuses_on_panic() {
    if skip() {
        return;
    }
    let ev = READ_EVENT.replace("\"Read\"", "\"__panic__\"");
    let out = run(ev.into_bytes());
    assert_refusal(&out);
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("the guard failed unexpectedly"),
    );
}

/// Choice 1 (0.4.0): the guard takes exactly one argument, a valid build name. None, two, or
/// one that is not a name is refused, exit 2, before stdin is read: with stdin left open it
/// still answers at once, not at the 5 s deadline. Whatever is installed.
#[test]
fn binary_refuses_a_bad_argument_before_reading_stdin() {
    let cases: [&[&str]; 5] = [&[], &["a;b"], &[""], &["m39", "par"], &["--", "m39"]];
    for args in cases {
        let mut child = spawn_with(args, None);
        let stdin = child.stdin.take().unwrap();
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if start.elapsed() > Duration::from_secs(2) {
                let _ = child.kill();
                panic!("guard {args:?}: still running after 2 s, so it read stdin");
            }
            thread::sleep(Duration::from_millis(20));
        }
        let out = child.wait_with_output().unwrap();
        drop(stdin);
        assert_refusal(&out);
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.starts_with("Refused by factoryctl guard: factoryctl guard"),
            "guard {args:?}: {stderr:?}"
        );
    }
}

/// A `FACTORYCTL_BUILD` that is not the hook's build is refused (a session that set it to
/// another build's name), whatever is installed.
#[test]
fn binary_refuses_a_variable_naming_another_build() {
    let out = run_as(Some("par"), READ_EVENT.as_bytes().to_vec());
    assert_refusal(&out);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("FACTORYCTL_BUILD is par, but the managed hook names m39"),
        "got {stderr:?}"
    );
}

/// Unset, the variable is not needed (a nested `claude` under `env -u FACTORYCTL_BUILD`): the
/// guard goes on to its build's config, absent here.
#[test]
fn binary_needs_no_variable() {
    if skip() {
        return;
    }
    let out = run_as(None, READ_EVENT.as_bytes().to_vec());
    assert_refusal(&out);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("Refused by factoryctl guard: cannot load the build config: "),
        "got {stderr:?}"
    );
}

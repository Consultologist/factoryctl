//! `accept claude-version <build>` (docs/04), through its seam: the records' folder, the probe
//! and the confirmation.

use factoryctl::claude_version::accepted;
use factoryctl::commands::accept::Confirm;
use factoryctl::commands::accept_version::claude_version;
use factoryctl::commands::version::TESTED_CLAUDE_CODE;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;

struct Probe(Result<Option<String>, String>);

impl factoryctl::driver::ProcessProbe for Probe {
    fn build_user_processes(&self, _: &str) -> Result<Vec<u32>, String> {
        panic!("not asked")
    }
    fn claude_version(&self) -> Result<Option<String>, String> {
        self.0.clone()
    }
    fn user_manager(&self, _: &str) -> factoryctl::user_manager::Facts {
        panic!("not asked")
    }
}

fn me() -> u32 {
    nix::unistd::getuid().as_raw()
}

fn newer() -> Probe {
    Probe(Ok(Some("99.0.0".into())))
}

#[test]
fn not_newer_writes_nothing() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("cv");
    let mut out = Vec::new();
    let probe = Probe(Ok(Some(TESTED_CLAUDE_CODE.into())));
    claude_version("m39", &root, me(), &probe, Confirm::NoTerminal, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(
        text.trim_end(),
        format!(
            "Claude Code {TESTED_CLAUDE_CODE} is not newer than {TESTED_CLAUDE_CODE}: nothing to accept."
        )
    );
    assert!(!root.exists());
}

#[test]
fn yes_at_a_terminal_writes_the_record() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("cv");
    let mut out = Vec::new();
    let mut input = Cursor::new(b"y\n".to_vec());
    claude_version(
        "m39",
        &root,
        me(),
        &newer(),
        Confirm::Ask(&mut input),
        &mut out,
    )
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    for want in [
        "99.0.0",
        TESTED_CLAUDE_CODE,
        "Before accepting: check the guard still refuses (docs/guard-hook.md, the managed-hook \
         test), then run sudo factoryctl doctor m39.",
        "Accept Claude Code 99.0.0 for m39? [y/N] ",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    assert_eq!(
        std::fs::read_to_string(root.join("m39")).unwrap(),
        "99.0.0\n"
    );
    let mode = std::fs::metadata(root.join("m39"))
        .unwrap()
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o644);
    assert_eq!(accepted(&root, "m39", me()), Ok(Some("99.0.0".into())));
}

#[test]
fn no_and_no_terminal_write_nothing() {
    for answer in ["n\n", "\n", "maybe\n"] {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("cv");
        let mut input = Cursor::new(answer.as_bytes().to_vec());
        let r = claude_version(
            "m39",
            &root,
            me(),
            &newer(),
            Confirm::Ask(&mut input),
            &mut Vec::new(),
        );
        assert!(r.is_err(), "answer {answer:?}");
        assert!(!root.exists(), "answer {answer:?}");
    }
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("cv");
    let e = claude_version(
        "m39",
        &root,
        me(),
        &newer(),
        Confirm::NoTerminal,
        &mut Vec::new(),
    )
    .unwrap_err();
    assert!(e.contains("terminal"), "{e}");
    assert!(!root.exists());
}

#[test]
fn an_older_accepted_one_is_replaced_and_a_bad_probe_refuses() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("cv");
    factoryctl::claude_version::write_accepted(&root, "m39", "98.0.0", me()).unwrap();
    let mut input = Cursor::new(b"yes\n".to_vec());
    claude_version(
        "m39",
        &root,
        me(),
        &newer(),
        Confirm::Ask(&mut input),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(accepted(&root, "m39", me()), Ok(Some("99.0.0".into())));
    // Already accepted: nothing to accept.
    let mut out = Vec::new();
    claude_version("m39", &root, me(), &newer(), Confirm::NoTerminal, &mut out).unwrap();
    assert!(
        String::from_utf8(out)
            .unwrap()
            .contains("nothing to accept")
    );
    for p in [Probe(Err("no claude".into())), Probe(Ok(None))] {
        assert!(
            claude_version("m39", &root, me(), &p, Confirm::NoTerminal, &mut Vec::new()).is_err()
        );
    }
}

#[test]
fn refuses_without_root() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_factoryctl"))
        .args(["accept", "claude-version", "m39"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("sudo"), "{err}");
}

mod common;

use common::TestHomes;
use factoryctl::guard::tools::Decision;
use factoryctl::guard::{DEADLINE, evaluate};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A temporary tree: the M39 fixture in `<root>/etc`, its worktree and home created.
struct Tree {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    homes: TestHomes,
}

impl Tree {
    fn new() -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("etc")).unwrap();
        fs::write(root.join("etc/m39.toml"), common::fixture_text(&root)).unwrap();
        let home = root.join("home/builder");
        let checkout = home.join("Projects/Consultologist-Blazor");
        fs::create_dir_all(checkout.join(".git")).unwrap();
        let wt = home.join("Projects/worktrees/m39-area-03");
        fs::create_dir_all(wt.join("src")).unwrap();
        fs::write(wt.join(".git"), "gitdir: x").unwrap();
        fs::create_dir_all(home.join(".claude")).unwrap();
        let homes = TestHomes(root.clone());
        Tree {
            _tmp: tmp,
            root,
            homes,
        }
    }
    fn etc(&self) -> PathBuf {
        self.root.join("etc")
    }
    fn wt(&self) -> String {
        self.root
            .join("home/builder/Projects/worktrees/m39-area-03")
            .display()
            .to_string()
    }
    fn eval(&self, dir: &Path, ev: &Value) -> Decision {
        self.eval_as(dir, Some("m39"), ev)
    }
    /// With `FACTORYCTL_BUILD` set to `build` (`None`: not set).
    fn eval_as(&self, dir: &Path, build: Option<&str>, ev: &Value) -> Decision {
        evaluate(
            &serde_json::to_vec(ev).unwrap(),
            dir,
            build.map(OsStr::new),
            &self.homes,
        )
    }
}

fn event(tool: &str, input: Value, cwd: &str) -> Value {
    json!({
        "session_id": "s",
        "hook_event_name": "PreToolUse",
        "tool_name": tool,
        "tool_input": input,
        "cwd": cwd,
    })
}

fn assert_refused(got: &Decision, containing: &str) {
    match got {
        Decision::Refuse(r) if r.contains(containing) => {}
        _ => panic!("expected a refusal containing {containing:?}, got {got:?}"),
    }
}

#[test]
fn allows_safe_event() {
    let t = Tree::new();
    let wt = t.wt();
    let ev = event(
        "Write",
        json!({"file_path": format!("{wt}/src/a.rs"), "content": ""}),
        &wt,
    );
    assert_eq!(t.eval(&t.etc(), &ev), Decision::Allow);
    let ev = event("Read", json!({"file_path": ".github/ci.yml"}), &wt);
    assert_eq!(t.eval(&t.etc(), &ev), Decision::Allow);
}

#[test]
fn refuses_protected_write() {
    let t = Tree::new();
    let wt = t.wt();
    let ev = event(
        "Write",
        json!({"file_path": format!("{wt}/.github/ci.yml"), "content": ""}),
        &wt,
    );
    assert_refused(&t.eval(&t.etc(), &ev), ".github");
}

#[test]
fn malformed_events_refuse() {
    let t = Tree::new();
    let wt = t.wt();
    let ok = |v: Value| serde_json::to_vec(&v).unwrap();
    let rows: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "not JSON",
            b"{not json".to_vec(),
            "cannot read the hook event",
        ),
        ("empty", Vec::new(), "cannot read the hook event"),
        (
            "not UTF-8",
            vec![0xff, 0xfe, 0x00],
            "cannot read the hook event",
        ),
        ("an array", ok(json!([1])), "cannot read the hook event"),
        (
            "missing tool_name",
            ok(json!({"hook_event_name": "PreToolUse", "tool_input": {}, "cwd": wt})),
            "cannot read the hook event",
        ),
        (
            "tool_name a number",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": 1, "tool_input": {}, "cwd": wt}),
            ),
            "cannot read the hook event",
        ),
        (
            "missing tool_input",
            ok(json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "cwd": wt})),
            "cannot read the hook event",
        ),
        (
            "tool_input null",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": null, "cwd": wt}),
            ),
            "cannot read the hook event",
        ),
        (
            "tool_input a string",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": "x", "cwd": wt}),
            ),
            "cannot read the hook event",
        ),
        (
            "missing hook_event_name",
            ok(json!({"tool_name": "Read", "tool_input": {}, "cwd": wt})),
            "cannot read the hook event",
        ),
        (
            "PostToolUse",
            ok(
                json!({"hook_event_name": "PostToolUse", "tool_name": "Read", "tool_input": {}, "cwd": wt}),
            ),
            "cannot read the hook event",
        ),
        (
            "missing cwd",
            ok(json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {}})),
            "cannot read the hook event",
        ),
        (
            "cwd a number",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {}, "cwd": 1}),
            ),
            "cannot read the hook event",
        ),
        (
            "relative cwd",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {}, "cwd": "home/builder"}),
            ),
            "cannot read the hook event",
        ),
        (
            "empty cwd",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {}, "cwd": ""}),
            ),
            "cannot read the hook event",
        ),
        // Well-formed events whose tool input has the wrong shape: refused by the decision.
        (
            "Bash command a number",
            ok(event("Bash", json!({"command": 1}), &wt)),
            "",
        ),
        (
            "Bash without command",
            ok(event("Bash", json!({}), &wt)),
            "",
        ),
        (
            "Write file_path null",
            ok(event("Write", json!({"file_path": null}), &wt)),
            "",
        ),
    ];
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(name, bytes, want)| {
            match evaluate(bytes, &t.etc(), Some(OsStr::new("m39")), &t.homes) {
                Decision::Refuse(r) if r.contains(want) => None,
                got => Some(format!("{name}: got {got:?}")),
            }
        })
        .collect();
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

/// The rules decide on one huge command themselves, before the guard's deadline would. Only a
/// release build is held to the deadline; the bound of the others is far over what they take.
#[test]
fn a_huge_command_is_decided_in_time() {
    const SIZE: usize = 3 * 1024 * 1024;
    let limit = if cfg!(debug_assertions) {
        Duration::from_secs(120)
    } else {
        DEADLINE
    };
    let t = Tree::new();
    let wt = t.wt();
    let prose = "It's a `name` with $x, \"quotes\" (and more) > than <that>.\n";
    let body = prose.repeat(SIZE / prose.len());
    let names = "src/a_file.rs ".repeat(SIZE / "src/a_file.rs ".len());
    let cases = [
        (
            "a here-document",
            format!("cat > /tmp/body.md <<'E'\n{body}E\n"),
            None,
        ),
        (
            "a here-document, then a push",
            format!("cat > /tmp/body.md <<'E'\n{body}E\ngit push --force origin x"),
            Some("force-pushing rewrites shared history"),
        ),
        ("many arguments", format!("git diff {names}"), None),
        // Every push's arguments run to the end of the line, which holds all the later ones
        // (#97).
        (
            "many pushes on one line",
            "git push origin x ".repeat(SIZE / "git push origin x ".len()),
            None,
        ),
        (
            "many pushes on one line, then a force push",
            "git push origin x ".repeat(SIZE / "git push origin x ".len()) + "--force",
            Some("force-pushing rewrites shared history"),
        ),
        (
            "a push with many arguments",
            format!("git push origin {names} --force"),
            Some("force-pushing rewrites shared history"),
        ),
    ];
    // One after another, so that no case's time holds another's work (#126).
    for (what, command, want) in &cases {
        let ev = event("Bash", json!({"command": command}), &wt);
        let started = Instant::now();
        let got = t.eval(&t.etc(), &ev);
        let took = started.elapsed();
        // Written straight to stderr, past the test harness's capture, so that CI's log shows
        // the margin of a passing run.
        let _ = writeln!(std::io::stderr(), "{what}: took {took:?} of {limit:?}");
        match want {
            None => assert_eq!(got, Decision::Allow, "{what}"),
            Some(reason) => assert_refused(&got, reason),
        }
        assert!(took < limit, "{what} took {took:?}");
    }
}

#[test]
fn one_bad_config_refuses_all() {
    let t = Tree::new();
    let wt = t.wt();
    fs::write(t.etc().join("bad.toml"), "[build]\nnot_a_key = 1\n").unwrap();
    let ev = event(
        "Write",
        json!({"file_path": format!("{wt}/src/a.rs"), "content": ""}),
        &wt,
    );
    let got = t.eval(&t.etc(), &ev);
    assert_refused(&got, "cannot load the build config: ");
    assert_refused(&got, "bad.toml");
    let ev = event("Read", json!({"file_path": "a"}), &wt);
    assert_refused(&t.eval(&t.etc(), &ev), "bad.toml");
}

#[test]
fn empty_config_dir_refuses() {
    let t = Tree::new();
    let empty = t.root.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let ev = event("Read", json!({"file_path": "a"}), &t.wt());
    assert_refused(&t.eval(&empty, &ev), "cannot load the build config: ");
}

#[test]
fn missing_config_dir_refuses() {
    let t = Tree::new();
    let ev = event("Read", json!({"file_path": "a"}), &t.wt());
    assert_refused(
        &t.eval(&t.root.join("absent"), &ev),
        "cannot load the build config: ",
    );
}

/// Decision 20: the guard applies the rules of the session's own build only, named by
/// `FACTORYCTL_BUILD` (the session unit sets it), and only when that build's config is the one
/// installed. Every other case refuses every call, a Read included.
#[test]
fn guard_needs_its_build() {
    let wt_write = |t: &Tree| {
        let wt = t.wt();
        event(
            "Write",
            json!({"file_path": format!("{wt}/src/a.rs"), "content": ""}),
            &wt,
        )
    };
    let read = |t: &Tree| event("Read", json!({"file_path": "a"}), &t.wt());
    type Setup = fn(&Tree);
    let rows: [(&str, Option<&OsStr>, Setup, Option<&str>); 8] = [
        ("the right build", Some(OsStr::new("m39")), |_| {}, None),
        (
            "a .bak and a README beside it",
            Some(OsStr::new("m39")),
            |t| {
                fs::write(t.etc().join("m39.toml.bak"), "x").unwrap();
                fs::write(t.etc().join("README"), "x").unwrap();
            },
            None,
        ),
        (
            "FACTORYCTL_BUILD missing",
            None,
            |_| {},
            Some("FACTORYCTL_BUILD is not set"),
        ),
        (
            "FACTORYCTL_BUILD not UTF-8",
            Some(OsStr::from_bytes(b"m3\xff")),
            |_| {},
            Some("FACTORYCTL_BUILD is not UTF-8"),
        ),
        (
            "FACTORYCTL_BUILD empty",
            Some(OsStr::new("")),
            |_| {},
            Some("not a valid build name"),
        ),
        (
            "another build's name",
            Some(OsStr::new("par")),
            |_| {},
            Some("not par's"),
        ),
        (
            "two configs",
            Some(OsStr::new("m39")),
            |t| {
                fs::copy(t.etc().join("m39.toml"), t.etc().join("par.toml"))
                    .map(|_| ())
                    .unwrap()
            },
            Some("several build configs"),
        ),
        (
            "the running build's config swapped for another",
            Some(OsStr::new("m39")),
            |t| fs::rename(t.etc().join("m39.toml"), t.etc().join("par.toml")).unwrap(),
            Some("not m39's"),
        ),
    ];
    let mut failures = Vec::new();
    for (name, build, setup, want) in rows {
        let t = Tree::new();
        setup(&t);
        for ev in [wt_write(&t), read(&t)] {
            let got = evaluate(&serde_json::to_vec(&ev).unwrap(), &t.etc(), build, &t.homes);
            match (&got, want) {
                (Decision::Allow, None) => {}
                (Decision::Refuse(r), Some(w)) if r.contains(w) => {}
                _ => failures.push(format!("{name}: got {got:?}")),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

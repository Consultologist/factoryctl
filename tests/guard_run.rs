mod common;

use common::TestHomes;
use factoryctl::guard::evaluate;
use factoryctl::guard::tools::Decision;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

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
        evaluate(&serde_json::to_vec(ev).unwrap(), dir, &self.homes)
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
        .filter_map(
            |(name, bytes, want)| match evaluate(bytes, &t.etc(), &t.homes) {
                Decision::Refuse(r) if r.contains(want) => None,
                got => Some(format!("{name}: got {got:?}")),
            },
        )
        .collect();
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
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
    assert_refused(&got, "cannot load the build configs: ");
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
    assert_refused(&t.eval(&empty, &ev), "cannot load the build configs: ");
}

#[test]
fn missing_config_dir_refuses() {
    let t = Tree::new();
    let ev = event("Read", json!({"file_path": "a"}), &t.wt());
    assert_refused(
        &t.eval(&t.root.join("absent"), &ev),
        "cannot load the build configs: ",
    );
}

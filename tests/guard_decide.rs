mod common;

use common::{TestHomes, fixture_build};
use factoryctl::config::BuildConfig;
use factoryctl::guard::event::HookEvent;
use factoryctl::guard::tools::{Decision, decide};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

struct Tree {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    build: BuildConfig,
    homes: TestHomes,
}

impl Tree {
    fn new() -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let build = fixture_build(&root);
        fs::create_dir_all(build.checkout.join(".claude")).unwrap();
        fs::create_dir_all(build.checkout.join(".git/hooks")).unwrap();
        fs::write(build.checkout.join(".git/config"), "").unwrap();
        fs::create_dir_all(build.worktrees.join("m39-area-03/src")).unwrap();
        fs::create_dir_all(build.worktrees.join("m39-area-03/docs")).unwrap();
        fs::write(build.worktrees.join("m39-area-03/.git"), "gitdir: x").unwrap();
        fs::create_dir_all(root.join("home/builder/.claude")).unwrap();
        let homes = TestHomes(root.clone());
        Tree {
            _tmp: tmp,
            root,
            build,
            homes,
        }
    }
    fn wt(&self) -> String {
        self.build
            .worktrees
            .join("m39-area-03")
            .display()
            .to_string()
    }
    fn checkout(&self) -> String {
        self.build.checkout.display().to_string()
    }
    fn home(&self) -> String {
        self.root.join("home/builder").display().to_string()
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

enum Expect {
    Allow,
    /// Refused, the reason containing this text.
    Refuse(&'static str),
}

fn run(
    name: &str,
    ev: &Value,
    builds: &[BuildConfig],
    homes: &TestHomes,
    want: &Expect,
) -> Option<String> {
    let bytes = serde_json::to_vec(ev).unwrap();
    let parsed = match HookEvent::parse(&bytes) {
        Ok(e) => e,
        Err(e) => return Some(format!("{name}: parse failed: {e}")),
    };
    let got = decide(&parsed, builds, homes);
    match (want, &got) {
        (Expect::Allow, Decision::Allow) => None,
        (Expect::Refuse(s), Decision::Refuse(r)) if r.contains(s) => None,
        _ => Some(format!("{name}: got {got:?}")),
    }
}

#[test]
fn decide_table() {
    let t = Tree::new();
    let wt = t.wt();
    let co = t.checkout();
    let home = t.home();
    let rows: Vec<(&str, Value, Expect)> = vec![
        // Allowed.
        (
            "read protected",
            event("Read", json!({"file_path": ".github/ci.yml"}), &wt),
            Expect::Allow,
        ),
        (
            "grep",
            event("Grep", json!({"pattern": "x"}), &wt),
            Expect::Allow,
        ),
        (
            "agent",
            event("Agent", json!({"prompt": "x"}), &wt),
            Expect::Allow,
        ),
        (
            "write src",
            event(
                "Write",
                json!({"file_path": format!("{wt}/src/a.rs"), "content": ""}),
                &wt,
            ),
            Expect::Allow,
        ),
        (
            "edit tmp",
            event("Edit", json!({"file_path": "/tmp/x"}), &wt),
            Expect::Allow,
        ),
        (
            "multiedit relative src",
            event("MultiEdit", json!({"file_path": "src/a.rs"}), &wt),
            Expect::Allow,
        ),
        (
            "mcp get",
            event("mcp__github__get_pull_request", json!({}), &wt),
            Expect::Allow,
        ),
        (
            "mcp list",
            event("mcp__github__list_commits", json!({}), &wt),
            Expect::Allow,
        ),
        (
            "mcp search",
            event("mcp__github__search_code", json!({}), &wt),
            Expect::Allow,
        ),
        (
            "bash cargo test",
            event("Bash", json!({"command": "cargo test"}), &wt),
            Expect::Allow,
        ),
        // Refused: edit tools on protected paths.
        (
            "write .github",
            event(
                "Write",
                json!({"file_path": format!("{wt}/.github/ci.yml")}),
                &wt,
            ),
            Expect::Refuse(".github/ci.yml is a protected path (.github/)"),
        ),
        (
            "edit CLAUDE.md relative",
            event(
                "Edit",
                json!({"file_path": "CLAUDE.md"}),
                &format!("{wt}/docs"),
            ),
            Expect::Refuse("docs/CLAUDE.md is a protected path (**/CLAUDE.md)"),
        ),
        (
            "notebook .claude in checkout",
            event(
                "NotebookEdit",
                json!({"notebook_path": format!("{co}/.claude/n.ipynb")}),
                &wt,
            ),
            Expect::Refuse("(**/.claude/)"),
        ),
        (
            "write runbook",
            event(
                "Write",
                json!({"file_path": format!("{wt}/docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md")}),
                &wt,
            ),
            Expect::Refuse("BUILD-RUNBOOK.md is a protected path"),
        ),
        (
            "write repo root",
            event("Write", json!({"file_path": wt}), &wt),
            Expect::Refuse("protected path"),
        ),
        (
            "write home .claude",
            event(
                "Write",
                json!({"file_path": format!("{home}/.claude/CLAUDE.md")}),
                &wt,
            ),
            Expect::Refuse("Claude Code configuration"),
        ),
        (
            "write ~/.claude",
            event(
                "Write",
                json!({"file_path": "~/.claude/settings.json"}),
                &wt,
            ),
            Expect::Refuse("Claude Code configuration"),
        ),
        (
            "write ~/.claude.json",
            event("Edit", json!({"file_path": "~/.claude.json"}), &wt),
            Expect::Refuse("Claude Code configuration"),
        ),
        (
            "write elsewhere CLAUDE.md",
            event(
                "Write",
                json!({"file_path": "/tmp/elsewhere/CLAUDE.md"}),
                &wt,
            ),
            Expect::Refuse("/tmp/elsewhere/CLAUDE.md is a protected path (**/CLAUDE.md)"),
        ),
        (
            "write elsewhere .claude dir",
            event(
                "Write",
                json!({"file_path": "/tmp/elsewhere/.claude/x"}),
                &wt,
            ),
            Expect::Refuse("(**/.claude/)"),
        ),
        (
            "write unexpandable ~",
            event("Write", json!({"file_path": "~other/x"}), &wt),
            Expect::Refuse("cannot be expanded"),
        ),
        // Refused: tools the guard does not know to be safe.
        (
            "mcp merge",
            event("mcp__github__merge_pull_request", json!({}), &wt),
            Expect::Refuse(
                "mcp__github__merge_pull_request is not a tool the guard knows to be safe",
            ),
        ),
        (
            "mcp push_files",
            event("mcp__github__push_files", json!({}), &wt),
            Expect::Refuse("not a tool the guard knows to be safe"),
        ),
        (
            "mcp create_or_update_file",
            event("mcp__github__create_or_update_file", json!({}), &wt),
            Expect::Refuse("not a tool the guard knows to be safe"),
        ),
        (
            "mcp no server",
            event("mcp____get_x", json!({}), &wt),
            Expect::Refuse("not a tool the guard knows to be safe"),
        ),
        (
            "mcp ambiguous name",
            event("mcp__github__get_x__merge", json!({}), &wt),
            Expect::Refuse("not a tool the guard knows to be safe"),
        ),
        (
            "mcp bare prefix",
            event("mcp__github__get_", json!({}), &wt),
            Expect::Refuse("not a tool the guard knows to be safe"),
        ),
        (
            "future tool",
            event("SomeFutureTool", json!({}), &wt),
            Expect::Refuse("SomeFutureTool is not a tool the guard knows to be safe"),
        ),
        (
            "lower-case read",
            event("read", json!({}), &wt),
            Expect::Refuse("not a tool the guard knows to be safe"),
        ),
        // Refused: inputs of the wrong shape.
        (
            "write no file_path",
            event("Write", json!({"content": "x"}), &wt),
            Expect::Refuse("Write: it has no file_path"),
        ),
        (
            "write file_path number",
            event("Write", json!({"file_path": 3}), &wt),
            Expect::Refuse("Write: its file_path is not a string"),
        ),
        (
            "write empty file_path",
            event("Write", json!({"file_path": ""}), &wt),
            Expect::Refuse("Write: its file_path is empty"),
        ),
        (
            "notebook with file_path only",
            event(
                "NotebookEdit",
                json!({"file_path": format!("{wt}/src/n.ipynb")}),
                &wt,
            ),
            Expect::Refuse("notebook_path"),
        ),
        (
            "bash no command",
            event("Bash", json!({}), &wt),
            Expect::Refuse("Bash: it has no command"),
        ),
        (
            "bash command number",
            event("Bash", json!({"command": 3}), &wt),
            Expect::Refuse("Bash: its command is not a string"),
        ),
        // Fix round 1: MCP servers, the session sockets, .git.
        (
            "mcp evil get",
            event("mcp__evil__get_secrets", json!({}), &wt),
            Expect::Refuse("mcp__evil__get_secrets is not a tool the guard knows to be safe"),
        ),
        (
            "mcp connector search",
            event("mcp__claude_ai_Google_Drive__search_files", json!({}), &wt),
            Expect::Refuse(
                "mcp__claude_ai_Google_Drive__search_files is not a tool the guard knows to be safe",
            ),
        ),
        (
            "write session socket",
            event(
                "Write",
                json!({"file_path": "/run/factoryctl/session-m39.sock"}),
                &wt,
            ),
            Expect::Refuse("/run/factoryctl/session-m39.sock is in /run/factoryctl"),
        ),
        (
            "write worktree .git file",
            event("Write", json!({"file_path": format!("{wt}/.git")}), &wt),
            Expect::Refuse(".git is in a .git directory or file"),
        ),
        (
            "edit checkout .git/config",
            event(
                "Edit",
                json!({"file_path": format!("{co}/.git/config")}),
                &wt,
            ),
            Expect::Refuse(".git/config is in a .git directory or file"),
        ),
        (
            "write checkout pre-push hook",
            event(
                "Write",
                json!({"file_path": format!("{co}/.git/hooks/pre-push")}),
                &wt,
            ),
            Expect::Refuse(".git/hooks/pre-push is in a .git directory or file"),
        ),
        (
            "write relative .git/config",
            event("Write", json!({"file_path": ".git/config"}), &co),
            Expect::Refuse("is in a .git directory or file"),
        ),
        (
            "write elsewhere .git",
            event(
                "Write",
                json!({"file_path": "/tmp/elsewhere/.git/config"}),
                &wt,
            ),
            Expect::Refuse("/tmp/elsewhere/.git/config is in a .git directory or file"),
        ),
        (
            "write .gitignore",
            event(
                "Write",
                json!({"file_path": format!("{wt}/src/.gitignore")}),
                &wt,
            ),
            Expect::Allow,
        ),
        (
            "write notes.git.md",
            event(
                "Write",
                json!({"file_path": format!("{wt}/notes.git.md")}),
                &wt,
            ),
            Expect::Allow,
        ),
        // Refused: shell rules.
        (
            "bash push main",
            event("Bash", json!({"command": "git push origin main"}), &wt),
            Expect::Refuse("main"),
        ),
        (
            "bash write .github",
            event("Bash", json!({"command": "echo x > .github/a"}), &wt),
            Expect::Refuse(".github"),
        ),
    ];
    let builds = std::slice::from_ref(&t.build);
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(name, ev, want)| run(name, ev, builds, &t.homes, want))
        .collect();
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

#[test]
fn no_builds_refuses_everything() {
    let t = Tree::new();
    let wt = t.wt();
    let rows: Vec<(&str, Value, Expect)> = vec![
        (
            "read",
            event("Read", json!({"file_path": "a"}), &wt),
            Expect::Refuse(""),
        ),
        (
            "mcp get",
            event("mcp__github__get_pull_request", json!({}), &wt),
            Expect::Refuse(""),
        ),
        (
            "write tmp",
            event("Write", json!({"file_path": "/tmp/x"}), &wt),
            Expect::Refuse(""),
        ),
        (
            "bash",
            event("Bash", json!({"command": "ls"}), &wt),
            Expect::Refuse(""),
        ),
    ];
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(name, ev, want)| run(name, ev, &[], &t.homes, want))
        .collect();
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

#[test]
fn parse_table() {
    let ok = |v: Value| serde_json::to_vec(&v).unwrap();
    let rows: Vec<(&str, Vec<u8>)> = vec![
        ("not JSON", b"{not json".to_vec()),
        ("empty", Vec::new()),
        ("an array", ok(json!([1]))),
        (
            "missing tool_name",
            ok(json!({"hook_event_name": "PreToolUse", "tool_input": {}, "cwd": "/"})),
        ),
        (
            "tool_name a number",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": 1, "tool_input": {}, "cwd": "/"}),
            ),
        ),
        (
            "missing tool_input",
            ok(json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "cwd": "/"})),
        ),
        (
            "tool_input null",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": null, "cwd": "/"}),
            ),
        ),
        (
            "tool_input a string",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": "x", "cwd": "/"}),
            ),
        ),
        (
            "missing hook_event_name",
            ok(json!({"tool_name": "Read", "tool_input": {}, "cwd": "/"})),
        ),
        (
            "PostToolUse",
            ok(
                json!({"hook_event_name": "PostToolUse", "tool_name": "Read", "tool_input": {}, "cwd": "/"}),
            ),
        ),
        (
            "missing cwd",
            ok(json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {}})),
        ),
        (
            "cwd a number",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {}, "cwd": 1}),
            ),
        ),
        (
            "relative cwd",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {}, "cwd": "home/builder"}),
            ),
        ),
        (
            "empty cwd",
            ok(
                json!({"hook_event_name": "PreToolUse", "tool_name": "Read", "tool_input": {}, "cwd": ""}),
            ),
        ),
    ];
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(name, bytes)| match HookEvent::parse(bytes) {
            Ok(e) => Some(format!("{name}: parsed as {e:?}")),
            Err(_) => None,
        })
        .collect();
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );

    let e = HookEvent::parse(&ok(json!({
        "session_id": "s", "hook_event_name": "PreToolUse", "tool_name": "Bash",
        "tool_input": {"command": "ls"}, "cwd": "/home/builder"
    })))
    .unwrap();
    assert_eq!(e.tool_name, "Bash");
    assert_eq!(e.cwd, PathBuf::from("/home/builder"));
    assert_eq!(e.tool_input.get("command"), Some(&json!("ls")));
}

/// A second build of the same repository: same checkout and worktrees folder,
/// its own runbook.
fn sibling_build(t: &Tree) -> BuildConfig {
    let mut b = t.build.clone();
    b.name = "m40".into();
    b.runbook = "docs/m40-runbook.md".into();
    b
}

#[test]
fn roots_shared_or_nested_check_every_build() {
    let t = Tree::new();
    let wt = t.wt();
    let co = t.checkout();
    let m40 = sibling_build(&t);
    // A build whose content repository lies inside m39's checkout.
    let mut nested = t.build.clone();
    nested.name = "nested".into();
    nested.checkout = t.root.join("nested/checkout");
    nested.worktrees = t.root.join("nested/worktrees");
    nested.content_repositories = vec![("o/pkg".into(), t.build.checkout.join("vendor/pkg"))];
    fs::create_dir_all(t.build.checkout.join("vendor/pkg")).unwrap();
    let mut m39 = t.build.clone();
    m39.protected_extra = vec!["vendor/".into()];
    let write = |p: String| event("Write", json!({"file_path": p, "content": ""}), &wt);
    let cases: Vec<(&str, Vec<BuildConfig>, Value, Expect)> = vec![
        (
            "shared checkout, m40's runbook, m40 alone",
            vec![m40.clone()],
            write(format!("{co}/docs/m40-runbook.md")),
            Expect::Refuse("protected"),
        ),
        (
            "shared checkout, m40's runbook, m39 and m40",
            vec![t.build.clone(), m40.clone()],
            write(format!("{co}/docs/m40-runbook.md")),
            Expect::Refuse("protected"),
        ),
        (
            "shared checkout, m40's runbook, m40 and m39",
            vec![m40.clone(), t.build.clone()],
            write(format!("{co}/docs/m40-runbook.md")),
            Expect::Refuse("protected"),
        ),
        (
            "shared worktrees folder, m40's runbook",
            vec![t.build.clone(), m40.clone()],
            write(format!("{wt}/docs/m40-runbook.md")),
            Expect::Refuse("protected"),
        ),
        (
            "shared worktrees folder, m39's runbook",
            vec![m40.clone(), t.build.clone()],
            write(format!(
                "{wt}/docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md"
            )),
            Expect::Refuse("protected"),
        ),
        (
            "content repository nested in another build's checkout",
            vec![m39.clone(), nested.clone()],
            write(format!("{co}/vendor/pkg/a.txt")),
            Expect::Refuse("vendor/"),
        ),
        (
            "content repository nested, the other order",
            vec![nested.clone(), m39.clone()],
            write(format!("{co}/vendor/pkg/a.txt")),
            Expect::Refuse("vendor/"),
        ),
        (
            "shared checkout, an ordinary file",
            vec![t.build.clone(), m40.clone()],
            write(format!("{co}/src/a.rs")),
            Expect::Allow,
        ),
    ];
    let failures: Vec<String> = cases
        .iter()
        .filter_map(|(name, builds, ev, want)| run(name, ev, builds, &t.homes, want))
        .collect();
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

#[test]
fn git_config_in_a_build_users_home() {
    let t = Tree::new();
    let wt = t.wt();
    let home = t.home();
    // A second build whose build user is `driver`: its home counts too.
    let mut other = t.build.clone();
    other.name = "other".into();
    other.build_user = "driver".into();
    let driver = t.root.join("home/driver").display().to_string();
    // A home folder reached through a symbolic link.
    let real = t.root.join("dotfiles/git");
    fs::create_dir_all(&real).unwrap();
    fs::create_dir_all(t.root.join("home/builder/.config")).unwrap();
    std::os::unix::fs::symlink(&real, t.root.join("home/builder/.config/git")).unwrap();
    let write = |p: String| event("Write", json!({"file_path": p, "content": ""}), &wt);
    let rows: Vec<(&str, Value, Expect)> = vec![
        (
            "~/.gitconfig",
            write("~/.gitconfig".into()),
            Expect::Refuse("git configuration"),
        ),
        (
            "home .gitconfig",
            write(format!("{home}/.gitconfig")),
            Expect::Refuse("git configuration"),
        ),
        (
            "home .config/git/config",
            write(format!("{home}/.config/git/config")),
            Expect::Refuse("git configuration"),
        ),
        (
            "~/.config/git/attributes",
            write("~/.config/git/attributes".into()),
            Expect::Refuse("git configuration"),
        ),
        (
            "the target of a symlinked ~/.config/git",
            write(format!("{}/config", real.display())),
            Expect::Refuse("git configuration"),
        ),
        (
            "another build user's .gitconfig",
            write(format!("{driver}/.gitconfig")),
            Expect::Refuse("git configuration"),
        ),
        (
            "home notes",
            write(format!("{home}/notes.md")),
            Expect::Allow,
        ),
        (
            "home .gitconfig.bak",
            write(format!("{home}/.gitconfig.bak")),
            Expect::Allow,
        ),
        (
            "home .config/gitx",
            write(format!("{home}/.config/gitx")),
            Expect::Allow,
        ),
    ];
    let builds = [t.build.clone(), other];
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(name, ev, want)| run(name, ev, &builds, &t.homes, want))
        .collect();
    assert!(
        failures.is_empty(),
        "failing rows:\n{}",
        failures.join("\n")
    );
}

/// A build whose protected pattern does not parse (set on a loaded config, past
/// validation): the edit tools and Bash refuse rather than skip its list.
#[test]
fn an_unparseable_pattern_refuses() {
    let t = Tree::new();
    let wt = t.wt();
    let mut bad = t.build.clone();
    bad.protected_extra = vec!["src/*.rs".into()];
    let rows: Vec<(&str, Value, Expect)> = vec![
        (
            "write src",
            event(
                "Write",
                json!({"file_path": format!("{wt}/src/a.rs"), "content": ""}),
                &wt,
            ),
            Expect::Refuse("src/*.rs"),
        ),
        (
            "edit elsewhere",
            event("Edit", json!({"file_path": "/tmp/x"}), &wt),
            Expect::Refuse("src/*.rs"),
        ),
        (
            "bash ls",
            event("Bash", json!({"command": "ls"}), &wt),
            Expect::Refuse("src/*.rs"),
        ),
        (
            "read still allowed",
            event("Read", json!({"file_path": "src/a.rs"}), &wt),
            Expect::Allow,
        ),
    ];
    for builds in [vec![bad.clone()], vec![t.build.clone(), bad.clone()]] {
        let failures: Vec<String> = rows
            .iter()
            .filter_map(|(name, ev, want)| run(name, ev, &builds, &t.homes, want))
            .collect();
        assert!(
            failures.is_empty(),
            "failing rows:\n{}",
            failures.join("\n")
        );
    }
}

/// A second build of another repository, in its own checkout and worktrees
/// folder, with its own integration branch and an extra pattern at any depth.
fn other_repository_build(t: &Tree) -> BuildConfig {
    let mut b = t.build.clone();
    b.name = "m40".into();
    b.checkout = t.root.join("other/checkout");
    b.worktrees = t.root.join("other/worktrees");
    b.content_repositories = Vec::new();
    b.integration_branch = "m40-build".into();
    b.protected_extra = vec!["**/SECRET.md".into(), "scripts/".into()];
    b.forbid_commands = vec!["npm".into()];
    fs::create_dir_all(&b.checkout).unwrap();
    fs::create_dir_all(&b.worktrees).unwrap();
    b
}

/// One build's rules count in another build's folders: its any-depth patterns
/// for the edit tools, and all its shell rules for Bash (shell text cannot tell
/// which repository a command touches, and the working folder is the session's).
#[test]
fn another_builds_rules_apply() {
    let t = Tree::new();
    let co = t.checkout();
    let m40 = other_repository_build(&t);
    let write = |p: String| event("Write", json!({"file_path": p, "content": ""}), &co);
    let bash = |c: &str| event("Bash", json!({"command": c}), &co);
    let m40_co = m40.checkout.display().to_string();
    let cases: Vec<(&str, Value, Expect)> = vec![
        (
            "m40's any-depth pattern in m39's checkout",
            write(format!("{co}/docs/SECRET.md")),
            Expect::Refuse("**/SECRET.md"),
        ),
        (
            "an ordinary file in m39's checkout",
            write(format!("{co}/docs/notes.md")),
            Expect::Allow,
        ),
        (
            "m40's rooted pattern does not apply in m39's checkout",
            write(format!("{co}/scripts/a.sh")),
            Expect::Allow,
        ),
        (
            "Bash in m39's checkout pushing to m40's integration branch",
            bash("git push origin HEAD:m40-build"),
            Expect::Refuse("m40-build moves only through the gate's merges"),
        ),
        (
            "Bash in m39's checkout writing m40's any-depth pattern",
            bash("echo x > docs/SECRET.md"),
            Expect::Refuse("docs/SECRET.md is a protected path"),
        ),
        (
            "Bash in m39's checkout writing m40's extra pattern",
            bash("echo x > scripts/a.sh"),
            Expect::Refuse("scripts/a.sh is a protected path"),
        ),
        (
            "Bash in m39's checkout removing a file of m40's by its absolute path",
            bash(&format!("rm {m40_co}/scripts/x")),
            Expect::Refuse("scripts/ is a protected path"),
        ),
        (
            "Bash in m39's checkout running m40's forbidden command",
            bash("npm install"),
            Expect::Refuse("npm is out of scope for the build"),
        ),
        (
            "Bash running m40's forbidden command after cd elsewhere",
            bash("cd /tmp && npm install"),
            Expect::Refuse("npm is out of scope for the build"),
        ),
        (
            "Bash in m39's checkout pushing an area branch",
            bash("git push -u origin HEAD:m39-area-03"),
            Expect::Allow,
        ),
    ];
    for builds in [
        vec![t.build.clone(), m40.clone()],
        vec![m40.clone(), t.build.clone()],
    ] {
        let failures: Vec<String> = cases
            .iter()
            .filter_map(|(name, ev, want)| run(name, ev, &builds, &t.homes, want))
            .collect();
        assert!(
            failures.is_empty(),
            "failing rows:\n{}",
            failures.join("\n")
        );
    }
}

#[test]
fn lsp_tool_allows_read_operations_by_name_only() {
    let t = Tree::new();
    let wt = t.wt();
    let mut rows: Vec<(String, Value, Expect)> = Vec::new();
    for op in [
        "goToDefinition",
        "findReferences",
        "hover",
        "documentSymbol",
        "workspaceSymbol",
        "goToImplementation",
        "prepareCallHierarchy",
        "incomingCalls",
        "outgoingCalls",
    ] {
        rows.push((
            format!("LSP {op}"),
            event(
                "LSP",
                json!({"operation": op, "filePath": "src/a.rs", "line": 1, "character": 1}),
                &wt,
            ),
            Expect::Allow,
        ));
    }
    let refused: Vec<(&str, Value, &'static str)> = vec![
        (
            "rename",
            json!({"operation": "rename"}),
            "not a read operation",
        ),
        (
            "unknown",
            json!({"operation": "format"}),
            "not a read operation",
        ),
        (
            "other case",
            json!({"operation": "GoToDefinition"}),
            "not a read operation",
        ),
        (
            "lower case",
            json!({"operation": "hover "}),
            "not a read operation",
        ),
        ("empty", json!({"operation": ""}), "is empty"),
        ("number", json!({"operation": 3}), "not a string"),
        ("null", json!({"operation": null}), "not a string"),
        ("array", json!({"operation": ["hover"]}), "not a string"),
        ("missing", json!({"filePath": "x"}), "no operation"),
        ("empty input", json!({}), "no operation"),
    ];
    for (name, input, why) in refused {
        rows.push((
            format!("LSP {name}"),
            event("LSP", input, &wt),
            Expect::Refuse(why),
        ));
    }
    // Names that only look like the tool.
    for tool in ["lsp", "LSP ", "LSPTool", "mcp__github__LSP"] {
        rows.push((
            format!("tool {tool:?}"),
            event(tool, json!({"operation": "hover"}), &wt),
            Expect::Refuse("not a tool the guard knows"),
        ));
    }
    let builds = [t.build.clone()];
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(n, ev, want)| run(n, ev, &builds, &t.homes, want))
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// #116: `ToolSearch` only loads deferred tools' schemas, so it is allowed with a plain `query`
/// (and `max_results`); a tool it loads is still checked when it is called.
#[test]
fn tool_search_loads_schemas_and_the_tools_it_loads_are_still_checked() {
    let t = Tree::new();
    let wt = t.wt();
    let mut rows: Vec<(String, Value, Expect)> = Vec::new();
    for input in [
        json!({"query": "select:LSP"}),
        json!({"query": "select:LSP,WebSearch", "max_results": 2}),
        json!({"query": "language server"}),
        json!({"query": "select:Workflow"}),
    ] {
        rows.push((
            format!("ToolSearch {input}"),
            event("ToolSearch", input, &wt),
            Expect::Allow,
        ));
    }
    let refused: Vec<(&str, Value, &'static str)> = vec![
        ("no query", json!({"max_results": 5}), "no query"),
        ("empty", json!({}), "no query"),
        ("empty query", json!({"query": ""}), "is empty"),
        ("number", json!({"query": 3}), "not a string"),
        (
            "max_results not a number",
            json!({"query": "select:LSP", "max_results": "5"}),
            "max_results is not a number",
        ),
        (
            "another key",
            json!({"query": "select:LSP", "run": true}),
            "unknown input run",
        ),
    ];
    for (name, input, why) in refused {
        rows.push((
            format!("ToolSearch {name}"),
            event("ToolSearch", input, &wt),
            Expect::Refuse(why),
        ));
    }
    // What it loads is judged when called: an LSP edit and an unknown tool stay refused.
    rows.push((
        "LSP rename after loading".to_string(),
        event("LSP", json!({"operation": "rename"}), &wt),
        Expect::Refuse("not a read operation"),
    ));
    rows.push((
        "Workflow after loading".to_string(),
        event("Workflow", json!({"script": "x"}), &wt),
        Expect::Refuse("not a tool the guard knows"),
    ));
    for tool in ["toolsearch", "ToolSearch ", "mcp__x__ToolSearch"] {
        rows.push((
            format!("tool {tool:?}"),
            event(tool, json!({"query": "select:LSP"}), &wt),
            Expect::Refuse("not a tool the guard knows"),
        ));
    }
    let builds = [t.build.clone()];
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(n, ev, want)| run(n, ev, &builds, &t.homes, want))
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// `t`'s build, refusing these skills.
fn refusing(t: &Tree, skills: &[&str]) -> BuildConfig {
    let mut b = t.build.clone();
    b.skills_refused = skills.iter().map(|s| s.to_string()).collect();
    b
}

/// `Skill` (#77, Ruling R13): refused when its `skill` cannot be read or is not a plain skill's
/// name (letters, digits and `. _ -`, one `:` at most, `/` only between folders before it; spaces
/// and a leading `/` are refused outright, as Claude Code may tidy them away), whatever the list;
/// and, letter case folded, when it equals a listed name, its part after `:` equals a listed bare
/// name, or it equals a listed name's part after `:`. Every other plain name is allowed. The
/// refusal names the setting and the skill, escaped.
#[test]
fn skill_tool_refuses_listed_skills_by_name() {
    let t = Tree::new();
    let wt = t.wt();
    let one = [refusing(&t, &["superpowers:brainstorming"])];
    let two = [refusing(
        &t,
        &["superpowers:brainstorming", "apps/web:deploy"],
    )];
    let bare = [refusing(&t, &["brainstorming"])];
    let none = [refusing(&t, &[])];
    let skill = |name: Value| event("Skill", json!({"skill": name}), &wt);
    let listed = "is in [guard] skills_refused";
    let mut rows: Vec<(String, Value, &[BuildConfig], Expect)> = Vec::new();
    for (name, builds, want) in [
        // The listed name, and its skill alone.
        (
            "superpowers:brainstorming",
            &one[..],
            Expect::Refuse(listed),
        ),
        ("brainstorming", &one[..], Expect::Refuse(listed)),
        // Another skill of the same plugin, alone or not.
        ("superpowers:writing-plans", &one[..], Expect::Allow),
        ("writing-plans", &one[..], Expect::Allow),
        // A skill of a folder is told apart from the plugin's, both ways.
        ("apps/superpowers:brainstorming", &one[..], Expect::Allow),
        ("superpowers/apps:brainstorming", &one[..], Expect::Allow),
        ("apps/web:deploy", &two[..], Expect::Refuse(listed)),
        ("deploy", &two[..], Expect::Refuse(listed)),
        ("web:deploy", &two[..], Expect::Allow),
        ("apps:deploy", &two[..], Expect::Allow),
        ("superpowers", &two[..], Expect::Allow),
        (
            "superpowers:brainstorming",
            &two[..],
            Expect::Refuse(listed),
        ),
        // Letter case is folded; a name with more to it is another name.
        (
            "Superpowers:Brainstorming",
            &one[..],
            Expect::Refuse(listed),
        ),
        (
            "superpowers:Brainstorming",
            &one[..],
            Expect::Refuse(listed),
        ),
        ("BRAINSTORMING", &one[..], Expect::Refuse(listed)),
        ("APPS/WEB:DEPLOY", &two[..], Expect::Refuse(listed)),
        ("superpowers:brainstorming2", &one[..], Expect::Allow),
        ("xsuperpowers:brainstorming", &one[..], Expect::Allow),
        // A bare listed name refuses that skill of any plugin or folder.
        ("brainstorming", &bare[..], Expect::Refuse(listed)),
        ("x:brainstorming", &bare[..], Expect::Refuse(listed)),
        (
            "superpowers:Brainstorming",
            &bare[..],
            Expect::Refuse(listed),
        ),
        ("apps/web:brainstorming", &bare[..], Expect::Refuse(listed)),
        ("brainstorming:x", &bare[..], Expect::Allow),
        ("superpowers:writing-plans", &bare[..], Expect::Allow),
        // An empty list allows every plain name.
        ("superpowers:brainstorming", &none[..], Expect::Allow),
        ("brainstorming", &none[..], Expect::Allow),
        ("apps/web:deploy", &none[..], Expect::Allow),
        ("a_b.c-1:D_e.f-2", &none[..], Expect::Allow),
    ] {
        rows.push((
            format!("skill {name:?} ({} listed)", builds[0].skills_refused.len()),
            skill(json!(name)),
            builds,
            want,
        ));
    }
    // A name that is not plain is refused, whatever the list: Claude Code may tidy it into a
    // listed one (spaces, a leading `/`), or it is no skill's name.
    let plain = "is not a plain skill's name";
    for builds in [&one[..], &bare[..], &none[..]] {
        for name in [
            " brainstorming",
            "brainstorming ",
            "/brainstorming",
            "/superpowers:brainstorming",
            "superpowers: brainstorming",
            "\tbrainstorming",
            "brainstorming\n",
            "brain\nstorming",
            "brain\u{0}storming",
            "superpowers::brainstorming",
            "a:b:brainstorming",
            ":brainstorming",
            "superpowers:",
            "superpowers:apps/brainstorming",
            "apps/web",
            "apps//web:deploy",
            "apps/:deploy",
            "/apps/web:deploy",
            "../brainstorming",
            "../web:deploy",
            "apps/./web:deploy",
            "brainstorming\u{202e}",
            "brainstorming\u{e9}",
            "odd \u{202e}\n name",
        ] {
            rows.push((
                format!("skill {name:?} ({} listed)", builds[0].skills_refused.len()),
                skill(json!(name)),
                builds,
                Expect::Refuse(plain),
            ));
        }
    }
    // A `skill` that cannot be read is refused, whatever the list.
    for builds in [&one[..], &none[..]] {
        let n = builds[0].skills_refused.len();
        for (name, input, why) in [
            ("missing", json!({"args": "x"}), "Skill: it has no skill"),
            ("empty input", json!({}), "Skill: it has no skill"),
            ("empty", json!({"skill": ""}), "Skill: its skill is empty"),
            (
                "number",
                json!({"skill": 3}),
                "Skill: its skill is not a string",
            ),
            (
                "null",
                json!({"skill": null}),
                "Skill: its skill is not a string",
            ),
            (
                "list",
                json!({"skill": ["superpowers:brainstorming"]}),
                "Skill: its skill is not a string",
            ),
            (
                "object",
                json!({"skill": {"name": "brainstorming"}}),
                "Skill: its skill is not a string",
            ),
        ] {
            rows.push((
                format!("skill {name} ({n} listed)"),
                event("Skill", input, &wt),
                builds,
                Expect::Refuse(why),
            ));
        }
    }
    // Names that only look like the tool.
    for tool in [
        "skill",
        "Skill ",
        "SkillTool",
        "mcp__github__Skill",
        "SlashCommand",
        "Workflow",
    ] {
        rows.push((
            format!("tool {tool:?}"),
            event(tool, json!({"skill": "writing-plans"}), &wt),
            &none[..],
            Expect::Refuse("not a tool the guard knows"),
        ));
    }
    let failures: Vec<String> = rows
        .iter()
        .filter_map(|(n, ev, builds, want)| run(n, ev, builds, &t.homes, want))
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The refusal of a listed skill, word for word: the skill as the call names it, escaped, the
/// build and the listed name; any build's list refuses, as every loaded build's rules apply.
#[test]
fn skill_refusal_names_the_setting() {
    let t = Tree::new();
    let wt = t.wt();
    let mut other = other_repository_build(&t);
    other.skills_refused = vec!["superpowers:brainstorming".into()];
    let builds = [refusing(&t, &[]), other];
    let parse = |name: &str| {
        let ev = event("Skill", json!({"skill": name}), &wt);
        HookEvent::parse(&serde_json::to_vec(&ev).unwrap()).unwrap()
    };
    assert_eq!(
        decide(&parse("brainstorming"), &builds, &t.homes),
        Decision::Refuse(format!(
            "Skill: \"brainstorming\" is in [guard] skills_refused of build {} \
             (superpowers:brainstorming)",
            builds[1].name
        ))
    );
    assert_eq!(
        decide(&parse("superpowers:brainstorming"), &builds, &t.homes),
        Decision::Refuse(format!(
            "Skill: \"superpowers:brainstorming\" is in [guard] skills_refused of build {} \
             (superpowers:brainstorming)",
            builds[1].name
        ))
    );
    assert_eq!(
        decide(&parse("writing-plans"), &builds, &t.homes),
        Decision::Allow
    );
    // A name that is not plain, escaped in the refusal.
    assert_eq!(
        decide(&parse("/brain\nstorming\u{0}"), &builds, &t.homes),
        Decision::Refuse(
            "Skill: \"/brain\\nstorming\\0\" is not a plain skill's name (letters, digits and \
             . _ - only, one : at most, / only between folders before it)"
                .into()
        )
    );
}

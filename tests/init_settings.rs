mod common;

use common::FIXTURE;
use factoryctl::doctor::probe::managed_settings_problems;
use factoryctl::init::install::{Confirm, Target};
use factoryctl::init::settings::{init_settings, merge};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn plugins(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn parse(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

#[test]
fn from_nothing_passes_doctor() {
    let p = plugins(&["a@m"]);
    let text = merge(None, &p).unwrap();
    assert!(text.ends_with("}\n"));
    assert_eq!(
        managed_settings_problems(&parse(&text), &p),
        Vec::<String>::new()
    );
}

/// `v` without the keys R10 owns (the guard's entry is removed from `PreToolUse` separately).
fn without_r10_keys(v: &Value) -> Value {
    let mut v = v.clone();
    let root = v.as_object_mut().unwrap();
    for k in [
        "allowManagedHooksOnly",
        "autoMemoryEnabled",
        "syncClaudeAiPlugins",
        "disableClaudeAiConnectors",
        "allowManagedMcpServersOnly",
        "disableAllHooks",
        "allowedMcpServers",
        "enabledPlugins",
    ] {
        root.remove(k);
    }
    if let Some(env) = root.get_mut("env").and_then(Value::as_object_mut) {
        env.remove("DISABLE_AUTOUPDATER");
    }
    v
}

fn guard_hooks_dropped(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(list) = v["hooks"]["PreToolUse"].as_array_mut() {
        list.retain(|e| {
            e["matcher"] != "*"
                || e["hooks"].as_array().is_none_or(|h| {
                    h.iter()
                        .any(|h| h["command"] != "/usr/bin/factoryctl guard")
                })
        });
    }
    v
}

#[test]
fn owner_keys_kept() {
    let p = plugins(&["a@m"]);
    let old = json!({
        "permissions": {"deny": ["Read(./secrets/**)"], "allow": ["Bash(ls)"]},
        "env": {"FOO": "bar"},
        "model": "opus",
        "hooks": {"PreToolUse": [
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "/usr/local/bin/mine"}]}
        ], "PostToolUse": [{"matcher": "*", "hooks": []}]},
        "autoMemoryEnabled": true,
        "disableAllHooks": true,
        "enabledPlugins": {"blocked@m": false}
    });
    let new = parse(&merge(Some(&old.to_string()), &p).unwrap());
    // Everything but R10's keys is exactly as it was.
    let mut want = without_r10_keys(&old);
    let mut got = without_r10_keys(&new);
    let list = got["hooks"]["PreToolUse"].as_array().unwrap().clone();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["matcher"], "*", "the guard's entry is first");
    got["hooks"]["PreToolUse"] = json!(list[1..].to_vec());
    want["hooks"]["PreToolUse"] = old["hooks"]["PreToolUse"].clone();
    assert_eq!(got, want);
    assert_eq!(new["env"]["DISABLE_AUTOUPDATER"], "1");
    // The owner's keys are not reviewed ones: the check names each.
    let problems = managed_settings_problems(&new, &p).join("\n");
    for key in [
        "\"permissions\"",
        "\"model\"",
        "env.FOO",
        "hooks.PostToolUse",
        "hooks.PreToolUse holds 2 entries",
    ] {
        assert!(problems.contains(key), "{key}: {problems}");
    }
}

#[test]
fn guard_hook_beside_an_owner_hook_keeps_the_owner_hook() {
    let p = plugins(&[]);
    let mine = json!({"type": "command", "command": "/usr/local/bin/mine"});
    let old = json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [
        {"type": "command", "command": "/usr/bin/factoryctl guard", "timeout": 5},
        mine,
    ]}]}});
    let once = merge(Some(&old.to_string()), &p).unwrap();
    let new = parse(&once);
    let list = new["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["hooks"][0]["command"], "/usr/bin/factoryctl guard");
    assert_eq!(list[0]["hooks"][0]["onFailure"], "block");
    assert_eq!(list[1], json!({"matcher": "*", "hooks": [mine]}));
    assert_eq!(
        guard_hooks_dropped(&new)["hooks"]["PreToolUse"],
        json!([list[1]])
    );
    // A second run changes nothing.
    assert_eq!(merge(Some(&once), &p).unwrap(), once);
    // A second entry is not the reviewed shape: the check names it.
    let problems = managed_settings_problems(&new, &p).join("\n");
    assert!(
        problems.contains("hooks.PreToolUse holds 2 entries"),
        "{problems}"
    );
}

#[test]
fn old_guard_entry_replaced() {
    let p = plugins(&[]);
    let old = json!({"hooks": {"PreToolUse": [
        {"matcher": "*", "hooks": [
            {"type": "command", "command": "/usr/bin/factoryctl guard", "timeout": 5}
        ]}
    ]}});
    let new = parse(&merge(Some(&old.to_string()), &p).unwrap());
    let list = new["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0],
        json!({"matcher": "*", "hooks": [{
            "type": "command", "command": "/usr/bin/factoryctl guard",
            "timeout": 30, "onFailure": "block"
        }]})
    );
}

#[test]
fn extra_mcp_server_removed() {
    let p = plugins(&[]);
    let old = json!({"allowedMcpServers": [{"serverName": "github"}, {"serverName": "evil"}]});
    let new = parse(&merge(Some(&old.to_string()), &p).unwrap());
    assert_eq!(new["allowedMcpServers"], json!([{"serverName": "github"}]));
}

#[test]
fn absent_allowed_mcp_servers_is_empty_list() {
    let new = parse(&merge(None, &plugins(&[])).unwrap());
    assert_eq!(new["allowedMcpServers"], json!([]));
}

#[test]
fn disable_all_hooks_removed() {
    let p = plugins(&[]);
    for old in [
        json!({"disableAllHooks": true}),
        json!({"disableAllHooks": "yes"}),
    ] {
        let new = parse(&merge(Some(&old.to_string()), &p).unwrap());
        assert!(new.get("disableAllHooks").is_none());
    }
    let kept = parse(&merge(Some(r#"{"disableAllHooks": false}"#), &p).unwrap());
    assert_eq!(kept["disableAllHooks"], false);
}

#[test]
fn plugins_exactly_the_union() {
    let p = plugins(&["a@m", "b@m"]);
    let old = json!({"enabledPlugins": {"old@m": true, "a@m": false}});
    let new = parse(&merge(Some(&old.to_string()), &p).unwrap());
    assert_eq!(new["enabledPlugins"], json!({"a@m": true, "b@m": true}));
    // A non-object enabledPlugins is replaced by the union.
    let new = parse(&merge(Some(r#"{"enabledPlugins": 3}"#), &p).unwrap());
    assert_eq!(new["enabledPlugins"], json!({"a@m": true, "b@m": true}));
}

#[test]
fn false_plugin_blocks_kept() {
    let p = plugins(&["a@m"]);
    let old = json!({"enabledPlugins": {
        "old@m": true, "blocked@m": false, "a@m": false, "weird@m": "yes"}});
    let new = parse(&merge(Some(&old.to_string()), &p).unwrap());
    assert_eq!(
        new["enabledPlugins"],
        json!({"a@m": true, "blocked@m": false})
    );
    assert_eq!(managed_settings_problems(&new, &p), Vec::<String>::new());
}

/// A `hooks` that is not an object, a `PreToolUse` that is not a list and an `env` that is not an
/// object each stop the merge, naming the key, with the entries to add by hand.
#[test]
fn wrong_shapes_of_owned_keys_refused_naming_the_key() {
    for (old, key) in [
        (r#"{"hooks": []}"#, "\"hooks\" that is not an object"),
        (r#"{"hooks": "x"}"#, "\"hooks\" that is not an object"),
        (
            r#"{"hooks": {"PreToolUse": {}}}"#,
            "\"hooks.PreToolUse\" that is not a list",
        ),
        (
            r#"{"hooks": {"PreToolUse": "x"}}"#,
            "\"hooks.PreToolUse\" that is not a list",
        ),
        (r#"{"env": []}"#, "\"env\" that is not an object"),
        (r#"{"env": "x"}"#, "\"env\" that is not an object"),
    ] {
        let e = merge(Some(old), &plugins(&[])).unwrap_err();
        assert!(e.contains(key), "{old}: {e}");
        assert!(e.contains("it was not changed"), "{old}: {e}");
        assert!(e.contains("allowManagedHooksOnly"), "{old}: {e}");
    }
}

#[test]
fn not_an_object_refused() {
    for old in ["[]", "\"x\"", "not json"] {
        let e = merge(Some(old), &plugins(&[])).unwrap_err();
        assert!(e.contains("allowManagedHooksOnly"), "got {e:?}");
        assert!(e.contains("/usr/bin/factoryctl guard"), "got {e:?}");
    }
}

#[test]
fn idempotent() {
    let p = plugins(&["a@m"]);
    let once = merge(None, &p).unwrap();
    assert_eq!(merge(Some(&once), &p).unwrap(), once);
}

struct Env {
    tmp: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        Env {
            tmp: tempfile::tempdir().unwrap(),
        }
    }
    fn base(&self) -> PathBuf {
        let b = self.tmp.path().join("root");
        fs::create_dir_all(&b).unwrap();
        b
    }
    fn configs(&self, base: &Path, files: &[(&str, &str)]) -> PathBuf {
        let d = base.join("etc/factoryctl/builds");
        fs::create_dir_all(&d).unwrap();
        for (n, t) in files {
            fs::write(d.join(n), t).unwrap();
        }
        for f in [base.join("etc"), base.join("etc/factoryctl"), d.clone()] {
            fs::set_permissions(f, fs::Permissions::from_mode(0o755)).unwrap();
        }
        d
    }
}

fn uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

fn run(_env: &Env, base: &Path, dir: &Path, confirm: &mut Confirm) -> (Result<(), String>, String) {
    let t = Target { base, owner: uid() };
    let mut out = Vec::new();
    let r = init_settings(&t, dir, confirm, &mut out);
    (r, String::from_utf8(out).unwrap())
}

#[test]
fn writes_and_second_run_unchanged_and_doctor_passes() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
    let (r, out) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
    r.unwrap();
    assert!(
        out.contains("Next: sudo factoryctl doctor m39 checks them.\n"),
        "got {out:?}"
    );
    let path = base.join("etc/claude-code/managed-settings.json");
    let v = parse(&fs::read_to_string(&path).unwrap());
    let cfgs = factoryctl::config::load_all(&dir).unwrap();
    let p: BTreeSet<String> = cfgs.into_iter().flat_map(|b| b.plugins).collect();
    assert_eq!(managed_settings_problems(&v, &p), Vec::<String>::new());
    let (r, out) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
    r.unwrap();
    assert!(out.contains("unchanged"), "got {out:?}");
    assert!(
        out.contains("Next: sudo factoryctl doctor m39 checks them.\n"),
        "got {out:?}"
    );
}

#[test]
fn a_bad_config_refuses() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE), ("bad.toml", "not toml [")]);
    let (r, _) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains("bad.toml"), "got {e:?}");
    assert!(!base.join("etc/claude-code/managed-settings.json").exists());
}

#[test]
fn no_builds_refused() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[]);
    let (r, _) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains("install a build's config first"), "got {e:?}");
    assert!(!base.join("etc/claude-code").exists());
}

#[test]
fn change_needs_terminal() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
    let cc = base.join("etc/claude-code");
    fs::create_dir_all(&cc).unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    let file = cc.join("managed-settings.json");
    fs::write(&file, "{\"model\": \"opus\"}\n").unwrap();
    let (r, _) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains("terminal"), "{e}");
    assert!(e.contains("managed-settings.json"), "{e}");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "{\"model\": \"opus\"}\n"
    );
}

#[test]
fn change_with_terminal_asks_and_keeps_owner_keys() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
    let cc = base.join("etc/claude-code");
    fs::create_dir_all(&cc).unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    let file = cc.join("managed-settings.json");
    fs::write(&file, "{\"model\": \"opus\"}\n").unwrap();
    let mut cur = Cursor::new(b"y\n".to_vec());
    let (r, out) = run(&env, &base, &dir, &mut Confirm::Ask(&mut cur));
    r.unwrap();
    assert!(out.contains("allowManagedHooksOnly"), "got {out:?}");
    assert_eq!(parse(&fs::read_to_string(&file).unwrap())["model"], "opus");
}

#[test]
fn invalid_existing_file_refused_untouched() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
    let cc = base.join("etc/claude-code");
    fs::create_dir_all(&cc).unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    let file = cc.join("managed-settings.json");
    fs::write(&file, "[1]").unwrap();
    let mut cur = Cursor::new(b"y\n".to_vec());
    let (r, _) = run(&env, &base, &dir, &mut Confirm::Ask(&mut cur));
    assert!(r.is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "[1]");
}

#[test]
fn declined_prints_no_next_step() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
    let cc = base.join("etc/claude-code");
    fs::create_dir_all(&cc).unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(cc.join("managed-settings.json"), "{}\n").unwrap();
    let mut cur = Cursor::new(b"n\n".to_vec());
    let (r, out) = run(&env, &base, &dir, &mut Confirm::Ask(&mut cur));
    let e = r.unwrap_err();
    assert!(
        e.contains("managed-settings.json") && e.contains("was not written."),
        "{e}"
    );
    assert!(!out.contains("Next:"), "got {out:?}");
}

#[test]
fn init_settings_refuses_drop_ins() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
    let d = base.join("etc/claude-code/managed-settings.d");
    fs::create_dir_all(&d).unwrap();
    for f in [base.join("etc/claude-code"), d.clone()] {
        fs::set_permissions(f, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(d.join("10-x.json"), "{}").unwrap();
    fs::write(d.join(".hidden"), "").unwrap();
    let (r, out) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains(".hidden, 10-x.json"), "got {e}");
    assert!(e.contains("move them out") && e.contains("Nothing was written."));
    assert!(out.is_empty(), "got {out:?}");
    assert!(!base.join("etc/claude-code/managed-settings.json").exists());
    // An empty folder passes.
    fs::remove_file(d.join("10-x.json")).unwrap();
    fs::remove_file(d.join(".hidden")).unwrap();
    let (r, _) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
    r.unwrap();
}

/// The owner's key order is kept, at the top and below it; the keys init adds come after.
#[test]
fn keeps_key_order() {
    let p = plugins(&["a@m"]);
    let old = r#"{"z": 1, "a": {"y": 1, "b": 2}, "m": [3, 1], "disableAllHooks": true, "k": 0, "enabledPlugins": {"q@m": false, "c@m": false}}"#;
    let text = merge(Some(old), &p).unwrap();
    let keys = |v: &Value| -> Vec<String> { v.as_object().unwrap().keys().cloned().collect() };
    let v: Value = parse(&text);
    let top = keys(&v);
    let position = |k: &str| top.iter().position(|t| t == k).unwrap();
    assert!(
        position("z") < position("a") && position("a") < position("m"),
        "{top:?}"
    );
    assert_eq!(keys(&v["a"]), ["y", "b"], "{text}");
    assert_eq!(keys(&v["enabledPlugins"]), ["q@m", "c@m", "a@m"], "{text}");
    // A removed key does not move the others (`k` was after `disableAllHooks`).
    assert!(
        position("z") < position("k") && position("m") < position("k"),
        "{top:?}"
    );
}

/// The drop-in folder's path as a link, as a file, or as a folder that cannot be listed: each
/// stops `init settings` before it writes, with the folder named.
#[test]
fn init_settings_refuses_a_drop_in_folder_that_is_not_a_plain_folder() {
    type Make = fn(&Path, &Path);
    let mut rows: Vec<(&str, Make, &str)> = vec![
        (
            "a link",
            |d, elsewhere| std::os::unix::fs::symlink(elsewhere, d).unwrap(),
            "is a link",
        ),
        (
            "a file",
            |d, _| fs::write(d, "x").unwrap(),
            "is not a folder",
        ),
    ];
    // Root lists any folder, so the unlistable one is only a test as another user.
    if nix::unistd::getuid().as_raw() != 0 {
        rows.push((
            "an unlistable folder",
            |d, _| {
                fs::create_dir(d).unwrap();
                fs::set_permissions(d, fs::Permissions::from_mode(0o000)).unwrap();
            },
            "cannot be listed",
        ));
    }
    for (name, make, want) in rows {
        let env = Env::new();
        let base = env.base();
        let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
        let cc = base.join("etc/claude-code");
        fs::create_dir_all(&cc).unwrap();
        fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
        let d = cc.join("managed-settings.d");
        let elsewhere = env.tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        make(&d, &elsewhere);
        let (r, out) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
        let e = r.expect_err(name);
        assert!(
            e.contains(want)
                && e.contains("managed-settings.d")
                && e.contains("nothing was written"),
            "{name}: {e}"
        );
        assert!(out.is_empty(), "{name}: {out:?}");
        assert!(!cc.join("managed-settings.json").exists(), "{name}");
        // Let the folder be removed with the temporary tree.
        let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o700));
    }
}

/// Two installed builds: one `Next:` line for each.
#[test]
fn two_builds_give_two_next_lines() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE), ("m40.toml", FIXTURE)]);
    let (r, out) = run(&env, &base, &dir, &mut Confirm::NoTerminal);
    r.unwrap();
    let next: Vec<&str> = out.lines().filter(|l| l.starts_with("Next:")).collect();
    assert_eq!(next.len(), 2, "{out}");
    assert!(next.iter().any(|l| l.contains("doctor m39")), "{out}");
    assert!(next.iter().any(|l| l.contains("doctor m40")), "{out}");
}

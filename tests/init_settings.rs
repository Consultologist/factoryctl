mod common;

use common::FIXTURE;
use factoryctl::doctor::probe::{guard_command, has_guard_hook, managed_settings_problems};
use factoryctl::init::install::{Confirm, Target};
use factoryctl::init::settings::{init_settings, merge};
use factoryctl::session_settings::check;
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
    let text = merge(None, &p, "m39").unwrap();
    assert!(text.ends_with("}\n"));
    assert_eq!(
        managed_settings_problems(&parse(&text), &p, "m39"),
        Vec::<String>::new()
    );
}

/// `v` without the keys R10 owns (the guard's entry is removed from `PreToolUse` separately).
fn without_r10_keys(v: &Value) -> Value {
    let mut v = v.clone();
    let root = v.as_object_mut().unwrap();
    for k in [
        "allowManagedHooksOnly",
        "forceRemoteSettingsRefresh",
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
        env.remove("DISABLE_UPDATES");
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
                        .any(|h| h["command"] != "/usr/bin/factoryctl guard m39")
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
    let new = parse(&merge(Some(&old.to_string()), &p, "m39").unwrap());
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
    let problems = managed_settings_problems(&new, &p, "m39").join("\n");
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
    let once = merge(Some(&old.to_string()), &p, "m39").unwrap();
    let new = parse(&once);
    let list = new["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(
        list[0]["hooks"][0]["command"],
        "/usr/bin/factoryctl guard m39"
    );
    assert_eq!(list[0]["hooks"][0]["onFailure"], "block");
    assert_eq!(list[1], json!({"matcher": "*", "hooks": [mine]}));
    assert_eq!(
        guard_hooks_dropped(&new)["hooks"]["PreToolUse"],
        json!([list[1]])
    );
    // A second run changes nothing.
    assert_eq!(merge(Some(&once), &p, "m39").unwrap(), once);
    // A second entry is not the reviewed shape: the check names it.
    let problems = managed_settings_problems(&new, &p, "m39").join("\n");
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
    let new = parse(&merge(Some(&old.to_string()), &p, "m39").unwrap());
    let list = new["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        list[0],
        json!({"matcher": "*", "hooks": [{
            "type": "command", "command": "/usr/bin/factoryctl guard m39",
            "timeout": 30, "onFailure": "block"
        }]})
    );
}

/// Choice 1 (0.4.0): `init settings` on a 0.3.0 file, whose hook names no build, or on one whose
/// hook names another build, leaves exactly one guard hook, the new one naming this build; and
/// the result passes the check for this build only.
#[test]
fn a_0_3_0_hook_becomes_the_build_s() {
    let p = plugins(&[]);
    let full =
        |cmd: &str| json!({"type": "command", "command": cmd, "timeout": 30, "onFailure": "block"});
    for old in [
        json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard")]}]}}),
        json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard par")]}]}}),
        json!({"hooks": {"PreToolUse": [
            {"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard")]},
            {"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard m39")]},
        ]}}),
        json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [
            full("/usr/bin/factoryctl guard"), full("/usr/bin/factoryctl guard par"),
        ]}]}}),
    ] {
        let new = parse(&merge(Some(&old.to_string()), &p, "m39").unwrap());
        assert_eq!(
            new["hooks"]["PreToolUse"],
            json!([{"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard m39")]}]),
            "{old}"
        );
        assert_eq!(
            managed_settings_problems(&new, &p, "m39"),
            Vec::<String>::new()
        );
        let other = managed_settings_problems(&new, &p, "par").join("\n");
        assert!(
            other.contains("\"/usr/bin/factoryctl guard par\""),
            "{other}"
        );
    }
}

/// The check refuses a second guard hook (the old form, or one naming another build) beside the
/// build's own, and a hook naming another build or no build.
#[test]
fn a_second_or_wrong_guard_hook_refused() {
    let p = plugins(&[]);
    let full =
        |cmd: &str| json!({"type": "command", "command": cmd, "timeout": 30, "onFailure": "block"});
    let base = parse(&merge(None, &p, "m39").unwrap());
    let with = |hooks: Value| {
        let mut v = base.clone();
        v["hooks"]["PreToolUse"] = hooks;
        v
    };
    let rows = [
        (
            "the old form beside the build's",
            with(
                json!([{"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard m39"), full("/usr/bin/factoryctl guard")]}]),
            ),
            "\"/usr/bin/factoryctl guard\"",
        ),
        (
            "another build's beside the build's",
            with(
                json!([{"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard m39"), full("/usr/bin/factoryctl guard par")]}]),
            ),
            "\"/usr/bin/factoryctl guard par\"",
        ),
        (
            "another build's in a second entry",
            with(json!([
                {"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard m39")]},
                {"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard par")]},
            ])),
            "\"/usr/bin/factoryctl guard par\"",
        ),
        (
            "another build's alone",
            with(json!([{"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard par")]}])),
            "\"/usr/bin/factoryctl guard par\"",
        ),
        (
            "the old form alone",
            with(json!([{"matcher": "*", "hooks": [full("/usr/bin/factoryctl guard")]}])),
            "\"/usr/bin/factoryctl guard\"",
        ),
    ];
    for (name, v, needle) in rows {
        let problems = managed_settings_problems(&v, &p, "m39").join("\n");
        assert!(problems.contains(needle), "{name}: {problems}");
        assert!(
            problems.contains("\"/usr/bin/factoryctl guard m39\""),
            "{name}: {problems}"
        );
    }
}

/// `has_guard_hook`, for the server's own `/etc/claude-code`: either form, any build.
#[test]
fn has_guard_hook_sees_both_forms() {
    let full =
        |cmd: &str| json!({"type": "command", "command": cmd, "timeout": 30, "onFailure": "block"});
    for cmd in [
        "/usr/bin/factoryctl guard",
        "/usr/bin/factoryctl guard m39",
        "/usr/bin/factoryctl guard par",
    ] {
        let v = json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [full(cmd)]}]}});
        assert!(has_guard_hook(&v), "{cmd}");
    }
    for v in [
        json!({}),
        json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [full("/usr/local/bin/mine")]}]}}),
        json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [full("/usr/bin/factoryctl guardian")]}]}}),
    ] {
        assert!(!has_guard_hook(&v), "{v}");
    }
}

#[test]
fn extra_mcp_server_removed() {
    let p = plugins(&[]);
    let old = json!({"allowedMcpServers": [{"serverName": "github"}, {"serverName": "evil"}]});
    let new = parse(&merge(Some(&old.to_string()), &p, "m39").unwrap());
    assert_eq!(new["allowedMcpServers"], json!([{"serverName": "github"}]));
}

#[test]
fn absent_allowed_mcp_servers_is_empty_list() {
    let new = parse(&merge(None, &plugins(&[]), "m39").unwrap());
    assert_eq!(new["allowedMcpServers"], json!([]));
}

#[test]
fn disable_all_hooks_removed() {
    let p = plugins(&[]);
    for old in [
        json!({"disableAllHooks": true}),
        json!({"disableAllHooks": "yes"}),
    ] {
        let new = parse(&merge(Some(&old.to_string()), &p, "m39").unwrap());
        assert!(new.get("disableAllHooks").is_none());
    }
    let kept = parse(&merge(Some(r#"{"disableAllHooks": false}"#), &p, "m39").unwrap());
    assert_eq!(kept["disableAllHooks"], false);
}

#[test]
fn plugins_exactly_the_union() {
    let p = plugins(&["a@m", "b@m"]);
    let old = json!({"enabledPlugins": {"old@m": true, "a@m": false}});
    let new = parse(&merge(Some(&old.to_string()), &p, "m39").unwrap());
    assert_eq!(new["enabledPlugins"], json!({"a@m": true, "b@m": true}));
    // A non-object enabledPlugins is replaced by the union.
    let new = parse(&merge(Some(r#"{"enabledPlugins": 3}"#), &p, "m39").unwrap());
    assert_eq!(new["enabledPlugins"], json!({"a@m": true, "b@m": true}));
}

#[test]
fn false_plugin_blocks_kept() {
    let p = plugins(&["a@m"]);
    let old = json!({"enabledPlugins": {
        "old@m": true, "blocked@m": false, "a@m": false, "weird@m": "yes"}});
    let new = parse(&merge(Some(&old.to_string()), &p, "m39").unwrap());
    assert_eq!(
        new["enabledPlugins"],
        json!({"a@m": true, "blocked@m": false})
    );
    assert_eq!(
        managed_settings_problems(&new, &p, "m39"),
        Vec::<String>::new()
    );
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
        let e = merge(Some(old), &plugins(&[]), "m39").unwrap_err();
        assert!(e.contains(key), "{old}: {e}");
        assert!(e.contains("it was not changed"), "{old}: {e}");
        assert!(e.contains("allowManagedHooksOnly"), "{old}: {e}");
    }
}

#[test]
fn not_an_object_refused() {
    for old in ["[]", "\"x\"", "not json"] {
        let e = merge(Some(old), &plugins(&[]), "m39").unwrap_err();
        assert!(e.contains("allowManagedHooksOnly"), "got {e:?}");
        assert!(e.contains("/usr/bin/factoryctl guard"), "got {e:?}");
    }
}

#[test]
fn idempotent() {
    let p = plugins(&["a@m"]);
    let once = merge(None, &p, "m39").unwrap();
    assert_eq!(merge(Some(&once), &p, "m39").unwrap(), once);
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
    /// The test's `/`: `0755`, ours (the tests' stand-in for root).
    fn base(&self) -> PathBuf {
        let b = self.tmp.path().join("root");
        fs::create_dir_all(&b).unwrap();
        fs::set_permissions(&b, fs::Permissions::from_mode(0o755)).unwrap();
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

fn chmod(p: &Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}

fn run(base: &Path, build: &str, confirm: &mut Confirm) -> (Result<(), String>, String) {
    let t = Target { base, owner: uid() };
    let mut out = Vec::new();
    let r = init_settings(&t, build, confirm, &mut out);
    (r, String::from_utf8(out).unwrap())
}

/// The settings root under `base`, `0755`.
fn root_dir(base: &Path) -> PathBuf {
    let r = base.join("etc/factoryctl/claude-code");
    fs::create_dir_all(&r).unwrap();
    chmod(&r, 0o755);
    r
}

/// The build's folder under `base`, `0755`.
fn build_dir(base: &Path) -> PathBuf {
    let d = root_dir(base).join("m39");
    fs::create_dir_all(&d).unwrap();
    chmod(&d, 0o755);
    d
}

fn settings_file(base: &Path) -> PathBuf {
    base.join("etc/factoryctl/claude-code/m39/managed-settings.json")
}

/// The m39 fixture's `[guard] plugins`.
fn m39_plugins(dir: &Path) -> BTreeSet<String> {
    factoryctl::config::load_build(dir, "m39")
        .unwrap()
        .plugins
        .into_iter()
        .collect()
}

/// Every entry of `dir`, sorted.
fn entries(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// `init settings` without a build is a usage error.
#[test]
fn init_settings_needs_a_build() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_factoryctl"))
        .args(["init", "settings"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

/// The build's own file is written from its own plugins, passes the session check, and a second
/// run changes nothing. The server's `/etc/claude-code` is never read or written.
#[test]
fn writes_its_build() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
    let (r, out) = run(&base, "m39", &mut Confirm::NoTerminal);
    r.unwrap();
    assert!(
        out.contains("Next: sudo factoryctl doctor m39 checks them.\n"),
        "got {out:?}"
    );
    let folder = base.join("etc/factoryctl/claude-code/m39");
    assert_eq!(entries(&folder), ["managed-settings.json"]);
    assert_eq!(
        fs::metadata(&folder).unwrap().permissions().mode() & 0o7777,
        0o755
    );
    let p = m39_plugins(&dir);
    let v = parse(&fs::read_to_string(settings_file(&base)).unwrap());
    assert_eq!(
        managed_settings_problems(&v, &p, "m39"),
        Vec::<String>::new()
    );
    check(&folder, uid(), &base, &p, "m39").unwrap();
    assert!(!base.join("etc/claude-code").exists());
    let (r, out) = run(&base, "m39", &mut Confirm::NoTerminal);
    r.unwrap();
    assert!(out.contains("unchanged"), "got {out:?}");
    assert!(
        out.contains("Next: sudo factoryctl doctor m39 checks them.\n"),
        "got {out:?}"
    );
}

/// The server's own `/etc/claude-code`, invalid and with a drop-in, is neither read nor changed.
#[test]
fn the_servers_settings_are_not_touched() {
    let env = Env::new();
    let base = env.base();
    env.configs(&base, &[("m39.toml", FIXTURE)]);
    let cc = base.join("etc/claude-code");
    fs::create_dir_all(cc.join("managed-settings.d")).unwrap();
    fs::write(cc.join("managed-settings.json"), "[1]").unwrap();
    fs::write(cc.join("managed-settings.d/10-x.json"), "{}").unwrap();
    let (r, _) = run(&base, "m39", &mut Confirm::NoTerminal);
    r.unwrap();
    assert_eq!(
        fs::read_to_string(cc.join("managed-settings.json")).unwrap(),
        "[1]"
    );
    assert_eq!(
        entries(&cc),
        ["managed-settings.d", "managed-settings.json"]
    );
    assert_eq!(entries(&cc.join("managed-settings.d")), ["10-x.json"]);
}

/// This build's config is not installed, or is invalid: refused, nothing written.
#[test]
fn a_missing_or_bad_config_refuses() {
    let env = Env::new();
    let base = env.base();
    env.configs(&base, &[]);
    let (r, _) = run(&base, "m39", &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains("init config file|ask m39"), "got {e:?}");
    assert!(!base.join("etc/factoryctl/claude-code").exists());
    env.configs(&base, &[("m39.toml", "not toml [")]);
    let (r, _) = run(&base, "m39", &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains("m39.toml"), "got {e:?}");
    assert!(!base.join("etc/factoryctl/claude-code").exists());
}

#[test]
fn change_needs_terminal() {
    let env = Env::new();
    let base = env.base();
    env.configs(&base, &[("m39.toml", FIXTURE)]);
    let old = merge(None, &plugins(&[]), "m39").unwrap();
    let file = build_dir(&base).join("managed-settings.json");
    fs::write(&file, &old).unwrap();
    let (r, _) = run(&base, "m39", &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains("terminal"), "{e}");
    assert!(e.contains("managed-settings.json"), "{e}");
    assert_eq!(fs::read_to_string(&file).unwrap(), old);
}

#[test]
fn change_with_terminal_asks() {
    let env = Env::new();
    let base = env.base();
    let dir = env.configs(&base, &[("m39.toml", FIXTURE)]);
    let file = build_dir(&base).join("managed-settings.json");
    fs::write(&file, merge(None, &plugins(&[]), "m39").unwrap()).unwrap();
    chmod(&file, 0o644);
    let mut cur = Cursor::new(b"y\n".to_vec());
    let (r, out) = run(&base, "m39", &mut Confirm::Ask(&mut cur));
    r.unwrap();
    assert!(
        out.contains("superpowers@claude-plugins-official"),
        "got {out:?}"
    );
    let v = parse(&fs::read_to_string(&file).unwrap());
    assert_eq!(
        managed_settings_problems(&v, &m39_plugins(&dir), "m39"),
        Vec::<String>::new()
    );
}

/// A new file gets `DISABLE_UPDATES` beside `DISABLE_AUTOUPDATER`; an existing file without it is
/// changed only after `[y/N]`, and refused without a terminal.
#[test]
fn init_settings_adds_disable_updates() {
    let p = plugins(&[]);
    let new = parse(&merge(None, &p, "m39").unwrap());
    assert_eq!(new["env"]["DISABLE_AUTOUPDATER"], "1");
    assert_eq!(new["env"]["DISABLE_UPDATES"], "1");

    let env = Env::new();
    let base = env.base();
    env.configs(&base, &[("m39.toml", FIXTURE)]);
    let mut old = parse(&merge(None, &plugins(&[]), "m39").unwrap());
    old["env"]
        .as_object_mut()
        .unwrap()
        .remove("DISABLE_UPDATES");
    let old = serde_json::to_string_pretty(&old).unwrap() + "\n";
    let file = build_dir(&base).join("managed-settings.json");
    fs::write(&file, &old).unwrap();
    chmod(&file, 0o644);
    let (r, _) = run(&base, "m39", &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains("terminal"), "{e}");
    assert_eq!(fs::read_to_string(&file).unwrap(), old);
    let mut cur = Cursor::new(b"y\n".to_vec());
    let (r, _) = run(&base, "m39", &mut Confirm::Ask(&mut cur));
    r.unwrap();
    let v = parse(&fs::read_to_string(&file).unwrap());
    assert_eq!(v["env"]["DISABLE_UPDATES"], "1");
}

#[test]
fn invalid_existing_file_refused_untouched() {
    let env = Env::new();
    let base = env.base();
    env.configs(&base, &[("m39.toml", FIXTURE)]);
    let file = build_dir(&base).join("managed-settings.json");
    fs::write(&file, "[1]").unwrap();
    let mut cur = Cursor::new(b"y\n".to_vec());
    let (r, _) = run(&base, "m39", &mut Confirm::Ask(&mut cur));
    assert!(r.is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "[1]");
}

#[test]
fn declined_prints_no_next_step() {
    let env = Env::new();
    let base = env.base();
    env.configs(&base, &[("m39.toml", FIXTURE)]);
    fs::write(build_dir(&base).join("managed-settings.json"), "{}\n").unwrap();
    let mut cur = Cursor::new(b"n\n".to_vec());
    let (r, out) = run(&base, "m39", &mut Confirm::Ask(&mut cur));
    let e = r.unwrap_err();
    assert!(
        e.contains("managed-settings.json") && e.contains("was not written."),
        "{e}"
    );
    assert!(!out.contains("Next:"), "got {out:?}");
}

/// A key or an entry that is not a reviewed one is named, and nothing is written: the old file
/// stays as it was, even when the admin would say yes.
#[test]
fn unknown_key_refused_before_writing() {
    let base_text = merge(
        None,
        &plugins(&["superpowers@claude-plugins-official"]),
        "m39",
    )
    .unwrap();
    let mut rows: Vec<(&str, Value)> = Vec::new();
    let mut v = parse(&base_text);
    v["model"] = json!("opus");
    rows.push(("\"model\"", v));
    let mut v = parse(&base_text);
    v["policyHelper"] = json!("/usr/bin/true");
    rows.push(("policyHelper", v));
    let mut v = parse(&base_text);
    v["env"]["ANTHROPIC_BASE_URL"] = json!("https://example.invalid");
    rows.push(("env.ANTHROPIC_BASE_URL", v));
    let mut v = parse(&base_text);
    v["hooks"]["PostToolUse"] = json!([{"matcher": "*", "hooks": []}]);
    rows.push(("hooks.PostToolUse", v));
    for (named, old) in rows {
        let env = Env::new();
        let base = env.base();
        env.configs(&base, &[("m39.toml", FIXTURE)]);
        let file = build_dir(&base).join("managed-settings.json");
        let old = serde_json::to_string_pretty(&old).unwrap();
        fs::write(&file, &old).unwrap();
        let mut cur = Cursor::new(b"y\n".to_vec());
        let (r, out) = run(&base, "m39", &mut Confirm::Ask(&mut cur));
        let e = r.expect_err(named);
        assert!(e.contains(named), "{named}: {e}");
        assert!(e.contains("nothing was written"), "{named}: {e}");
        assert!(!out.contains("Wrote"), "{named}: {out}");
        assert_eq!(fs::read_to_string(&file).unwrap(), old, "{named}");
        assert_eq!(entries(file.parent().unwrap()), ["managed-settings.json"]);
    }
}

/// A second `PreToolUse` entry, or a second hook beside the guard's, is refused; nothing is
/// written.
#[test]
fn extra_entry_refused() {
    let guard = json!({"type": "command", "command": guard_command("m39"), "timeout": 30, "onFailure": "block"});
    let mine = json!({"type": "command", "command": "/usr/local/bin/mine"});
    for old in [
        json!({"hooks": {"PreToolUse": [
            {"matcher": "*", "hooks": [guard.clone()]},
            {"matcher": "Bash", "hooks": [mine.clone()]},
        ]}}),
        json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [guard.clone(), mine.clone()]}]}}),
    ] {
        let env = Env::new();
        let base = env.base();
        env.configs(&base, &[("m39.toml", FIXTURE)]);
        let file = build_dir(&base).join("managed-settings.json");
        let old = old.to_string();
        fs::write(&file, &old).unwrap();
        let mut cur = Cursor::new(b"y\n".to_vec());
        let (r, _) = run(&base, "m39", &mut Confirm::Ask(&mut cur));
        let e = r.unwrap_err();
        assert!(
            e.contains("hooks.PreToolUse holds 2 entries") && e.contains("nothing was written"),
            "{old}: {e}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), old);
    }
}

/// Any other entry in the build's folder, hidden ones included, stops `init settings` before it
/// writes, naming each.
#[test]
fn another_entry_in_the_folder_refused() {
    for (name, make) in [
        (
            "managed-settings.d",
            (|d: &Path| fs::create_dir(d.join("managed-settings.d")).unwrap()) as fn(&Path),
        ),
        ("managed-mcp.json", |d| {
            fs::write(d.join("managed-mcp.json"), "{}").unwrap()
        }),
        ("CLAUDE.md", |d| {
            fs::write(d.join("CLAUDE.md"), "x").unwrap()
        }),
        (".hidden", |d| fs::write(d.join(".hidden"), "").unwrap()),
    ] {
        let env = Env::new();
        let base = env.base();
        env.configs(&base, &[("m39.toml", FIXTURE)]);
        let d = build_dir(&base);
        make(&d);
        let (r, out) = run(&base, "m39", &mut Confirm::NoTerminal);
        let e = r.expect_err(name);
        assert!(
            e.contains(name) && e.contains("nothing was written"),
            "{name}: {e}"
        );
        assert!(out.is_empty(), "{name}: {out:?}");
        assert!(!d.join("managed-settings.json").exists(), "{name}");
    }
}

/// The build's folder as a link or a file: refused before anything is written.
#[test]
fn a_build_folder_that_is_not_a_plain_folder_refused() {
    type Make = fn(&Path, &Path);
    let rows: Vec<(&str, Make, &str)> = vec![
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
    for (name, make, want) in rows {
        let env = Env::new();
        let base = env.base();
        env.configs(&base, &[("m39.toml", FIXTURE)]);
        let d = root_dir(&base).join("m39");
        let elsewhere = env.tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        make(&d, &elsewhere);
        let (r, out) = run(&base, "m39", &mut Confirm::NoTerminal);
        let e = r.expect_err(name);
        assert!(e.contains(want) && e.contains("m39"), "{name}: {e}");
        assert!(out.is_empty(), "{name}: {out:?}");
        assert_eq!(entries(&elsewhere), Vec::<String>::new(), "{name}");
    }
}

/// A write that fails half-way (the rename into the build's folder refused) leaves the build's
/// folder with only its file, unchanged, and no temporary file anywhere.
#[test]
fn no_temporary_file_left() {
    if uid() == 0 {
        eprintln!("no_temporary_file_left: skipped, root writes into a 0555 folder");
        return;
    }
    let env = Env::new();
    let base = env.base();
    env.configs(&base, &[("m39.toml", FIXTURE)]);
    let d = build_dir(&base);
    let file = d.join("managed-settings.json");
    let old = merge(None, &plugins(&[]), "m39").unwrap();
    fs::write(&file, &old).unwrap();
    chmod(&file, 0o644);
    chmod(&d, 0o555);
    let mut cur = Cursor::new(b"y\n".to_vec());
    let (r, _) = run(&base, "m39", &mut Confirm::Ask(&mut cur));
    chmod(&d, 0o755);
    r.unwrap_err();
    assert_eq!(entries(&d), ["managed-settings.json"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), old);
    assert_eq!(entries(&root_dir(&base)), ["m39"]);
}

/// After writing, the session check runs; a problem it finds is named (here the folder is not
/// readable by the build user).
#[test]
fn a_problem_left_after_writing_is_named() {
    let env = Env::new();
    let base = env.base();
    env.configs(&base, &[("m39.toml", FIXTURE)]);
    let d = build_dir(&base);
    chmod(&d, 0o700);
    let (r, out) = run(&base, "m39", &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(out.contains("Wrote"), "{out}");
    assert!(
        e.contains("readable and searchable by others") && e.contains(&*d.to_string_lossy()),
        "{e}"
    );
}

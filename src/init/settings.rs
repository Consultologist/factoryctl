//! `init settings <build>`: merge the guard's entries into that build's own managed settings,
//! `/etc/factoryctl/claude-code/<build>/managed-settings.json` (mounted over `/etc/claude-code`
//! in its sessions only), check the result before it is written, and install it through the one
//! install path. Only the reviewed keys may be there: any other is named and nothing is written.

use super::install::{
    Confirm, Installed, Target, check_folders, install_file_in, load_installed_build,
    read_installed,
};
use crate::doctor::probe::{guard_command, is_guard_command, managed_settings_problems};
use crate::guard::tools::MCP_READ_SERVERS;
use crate::session_settings::{SETTINGS_FILE, SETTINGS_ROOT, check};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

/// What the owner must add by hand when the file cannot be merged into.
fn entries_to_add(plugins: &BTreeSet<String>, build: &str) -> String {
    let enabled: Map<String, Value> = plugins.iter().map(|p| (p.clone(), json!(true))).collect();
    let servers: Vec<Value> = MCP_READ_SERVERS
        .iter()
        .map(|s| json!({ "serverName": s }))
        .collect();
    let v = json!({
        "hooks": {"PreToolUse": [guard_entry(build)]},
        "allowManagedHooksOnly": true,
        "forceRemoteSettingsRefresh": true,
        "autoMemoryEnabled": false,
        "syncClaudeAiPlugins": false,
        "disableClaudeAiConnectors": true,
        "allowManagedMcpServersOnly": true,
        "allowedMcpServers": servers,
        "enabledPlugins": enabled,
        "env": {"DISABLE_AUTOUPDATER": "1", "DISABLE_UPDATES": "1"},
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// docs/guard-hook.md's entry, its command naming `build` (0.4.0, choice 1).
fn guard_entry(build: &str) -> Value {
    json!({"matcher": "*", "hooks": [{
        "type": "command",
        "command": guard_command(build),
        "timeout": 30,
        "onFailure": "block",
    }]})
}

fn refuse(why: &str, plugins: &BTreeSet<String>, build: &str) -> String {
    format!(
        "The installed managed settings {why}, so there is nothing to merge into safely; it was \
         not changed. \
         Make it a JSON object (or move it aside), or add these entries by hand:\n{}",
        entries_to_add(plugins, build)
    )
}

/// R10's merge: `old` (None when absent) with the keys factoryctl owns set for `plugins`, and
/// the guard's hook naming `build`. Every guard hook already there, in any form (0.3.0's without
/// a build, or another build's), is replaced by this one. Err when `old` is not a JSON object.
pub fn merge(old: Option<&str>, plugins: &BTreeSet<String>, build: &str) -> Result<String, String> {
    let mut root = match old {
        None => Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(m)) => m,
            Ok(_) => return Err(refuse("is not a JSON object", plugins, build)),
            Err(e) => return Err(refuse(&format!("is not valid JSON ({e})"), plugins, build)),
        },
    };
    // The hooks: the guard's entry first; other entries kept, minus any guard hook of ours, in
    // any form.
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else {
        return Err(refuse(
            "holds a \"hooks\" that is not an object",
            plugins,
            build,
        ));
    };
    let pre = hooks.entry("PreToolUse").or_insert_with(|| json!([]));
    let Some(pre) = pre.as_array_mut() else {
        return Err(refuse(
            "holds a \"hooks.PreToolUse\" that is not a list",
            plugins,
            build,
        ));
    };
    let mut kept = vec![guard_entry(build)];
    for mut entry in std::mem::take(pre) {
        if entry.get("matcher").and_then(Value::as_str) == Some("*")
            && let Some(list) = entry.get_mut("hooks").and_then(Value::as_array_mut)
        {
            let before = list.len();
            list.retain(|h| {
                !h.get("command")
                    .and_then(Value::as_str)
                    .is_some_and(is_guard_command)
            });
            if list.len() != before && list.is_empty() {
                continue;
            }
        }
        kept.push(entry);
    }
    *pre = kept;
    for (k, v) in [
        ("allowManagedHooksOnly", true),
        // Claude Code honours a stored copy of the organisation's settings (any
        // remote-settings.json the build user wrote, in any CLAUDE_CONFIG_DIR or HOME) until its
        // fetch succeeds, its disableAllHooks included: a nested claude whose fetch fails would
        // run without the guard. With this key it refuses to start instead (2.1.330, Task 13).
        ("forceRemoteSettingsRefresh", true),
        ("autoMemoryEnabled", false),
        ("syncClaudeAiPlugins", false),
        ("disableClaudeAiConnectors", true),
        ("allowManagedMcpServersOnly", true),
    ] {
        root.insert(k.to_string(), Value::Bool(v));
    }
    let env = root.entry("env").or_insert_with(|| json!({}));
    let Some(env) = env.as_object_mut() else {
        return Err(refuse(
            "holds an \"env\" that is not an object",
            plugins,
            build,
        ));
    };
    env.insert("DISABLE_AUTOUPDATER".into(), json!("1"));
    env.insert("DISABLE_UPDATES".into(), json!("1"));
    if !matches!(root.get("disableAllHooks"), None | Some(Value::Bool(false))) {
        root.shift_remove("disableAllHooks");
    }
    let servers: Vec<Value> = match root.get("allowedMcpServers") {
        Some(Value::Array(list)) => list
            .iter()
            .filter(|e| {
                e.get("serverName")
                    .and_then(Value::as_str)
                    .is_some_and(|n| MCP_READ_SERVERS.contains(&n))
            })
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    root.insert("allowedMcpServers".into(), Value::Array(servers));
    // The owner's `false` entries block a plugin at every scope: kept, unless the plugin is in
    // the union (then `true`). Every other entry goes.
    let mut enabled: Map<String, Value> = match root.get("enabledPlugins") {
        Some(Value::Object(m)) => m
            .iter()
            .filter(|(k, v)| !plugins.contains(*k) && **v == Value::Bool(false))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        _ => Map::new(),
    };
    for p in plugins {
        enabled.insert(p.clone(), json!(true));
    }
    root.insert("enabledPlugins".into(), Value::Object(enabled));
    let mut text = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|e| format!("Cannot write the settings as JSON: {e}."))?;
    text.push('\n');
    Ok(text)
}

/// `init settings <build>`: load that build's config alone, merge into its installed managed
/// settings, check the merged text, and install it (R2: a diff and `[y/N]` for a change). Its
/// folder is made `0755` when missing; any other entry there, a key that is not a reviewed one or
/// a second hook entry is refused with nothing written. The temporary file is written in the
/// settings root and renamed into the build's folder. After writing, the session check runs and
/// names any problem left.
pub fn init_settings(
    t: &Target,
    build: &str,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let cfg = load_installed_build(t, build)?;
    let plugins: BTreeSet<String> = cfg.plugins.iter().cloned().collect();
    let root_rel = Path::new(SETTINGS_ROOT.trim_start_matches('/'));
    let dir_rel = root_rel.join(build);
    let rel = dir_rel.join(SETTINGS_FILE);
    let dir = t.base.join(&dir_rel);
    let shown = t.base.join(&rel).display().to_string();
    // The folder holds the file alone: Claude Code may read any other entry there.
    if check_folders(t, &dir_rel, None)? {
        let mut others = Vec::new();
        let list = std::fs::read_dir(&dir)
            .map_err(|e| format!("Cannot list {}: {e}; nothing was written.", dir.display()))?;
        for entry in list {
            let entry = entry
                .map_err(|e| format!("Cannot list {}: {e}; nothing was written.", dir.display()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != SETTINGS_FILE {
                others.push(name);
            }
        }
        others.sort();
        if !others.is_empty() {
            return Err(format!(
                "{} holds {}: its only entry must be {SETTINGS_FILE}, since Claude Code may read \
                 any other file there. Move them out; nothing was written.",
                dir.display(),
                others.join(", ")
            ));
        }
    }
    let old = read_installed(t, &rel)?;
    let text = merge(old.as_deref(), &plugins, build).map_err(|e| format!("{shown}: {e}"))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| format!("Cannot read back the merged settings: {e}; nothing was written."))?;
    let problems = managed_settings_problems(&v, &plugins, build);
    if !problems.is_empty() {
        return Err(format!(
            "{shown} holds what factoryctl has not reviewed, so nothing was written. Remove it \
             by hand, then run this again:\n{}",
            problems
                .iter()
                .map(|p| format!("- {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    match install_file_in(t, &rel, &text, None, confirm, out, Some(root_rel))? {
        Installed::Declined => Err(format!("{shown} was not written.")),
        _ => {
            check(&dir, t.owner, t.base, &plugins, build).map_err(|e| {
                format!(
                    "{shown} is in place, but the sessions' check refuses it, so no session of \
                     {build} starts until it is fixed: {e}"
                )
            })?;
            writeln!(out, "Next: sudo factoryctl doctor {build} checks them.")
                .map_err(|e| format!("Cannot write to the terminal: {e}."))?;
            Ok(())
        }
    }
}

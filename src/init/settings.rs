//! `init settings`: merge the guard's entries into Claude Code's managed settings (R10), keeping
//! every key factoryctl does not own, and install the result through the one install path.

use super::install::{Confirm, Installed, Target, check_folders, install_file, read_installed};
use crate::config;
use crate::doctor::probe::{
    GUARD_COMMAND, MANAGED_DROP_INS, MANAGED_SETTINGS, drop_ins, drop_ins_message,
};
use crate::guard::tools::MCP_READ_SERVERS;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

/// What the owner must add by hand when the file cannot be merged into.
fn entries_to_add(plugins: &BTreeSet<String>) -> String {
    let enabled: Map<String, Value> = plugins.iter().map(|p| (p.clone(), json!(true))).collect();
    let servers: Vec<Value> = MCP_READ_SERVERS
        .iter()
        .map(|s| json!({ "serverName": s }))
        .collect();
    let v = json!({
        "hooks": {"PreToolUse": [guard_entry()]},
        "allowManagedHooksOnly": true,
        "autoMemoryEnabled": false,
        "syncClaudeAiPlugins": false,
        "disableClaudeAiConnectors": true,
        "allowManagedMcpServersOnly": true,
        "allowedMcpServers": servers,
        "enabledPlugins": enabled,
        "env": {"DISABLE_AUTOUPDATER": "1"},
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// docs/guard-hook.md's entry.
fn guard_entry() -> Value {
    json!({"matcher": "*", "hooks": [{
        "type": "command",
        "command": GUARD_COMMAND,
        "timeout": 30,
        "onFailure": "block",
    }]})
}

fn refuse(why: &str, plugins: &BTreeSet<String>) -> String {
    format!(
        "{MANAGED_SETTINGS} {why}, so there is nothing to merge into safely; it was not changed. \
         Make it a JSON object (or move it aside), or add these entries by hand:\n{}",
        entries_to_add(plugins)
    )
}

/// R10's merge: `old` (None when absent) with the keys factoryctl owns set for `plugins`.
/// Err when `old` is not a JSON object.
pub fn merge(old: Option<&str>, plugins: &BTreeSet<String>) -> Result<String, String> {
    let mut root = match old {
        None => Map::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(m)) => m,
            Ok(_) => return Err(refuse("is not a JSON object", plugins)),
            Err(e) => return Err(refuse(&format!("is not valid JSON ({e})"), plugins)),
        },
    };
    // The hooks: the guard's entry first; other entries kept, minus any guard hook of ours.
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else {
        return Err(refuse("holds a \"hooks\" that is not an object", plugins));
    };
    let pre = hooks.entry("PreToolUse").or_insert_with(|| json!([]));
    let Some(pre) = pre.as_array_mut() else {
        return Err(refuse(
            "holds a \"hooks.PreToolUse\" that is not a list",
            plugins,
        ));
    };
    let mut kept = vec![guard_entry()];
    for mut entry in std::mem::take(pre) {
        if entry.get("matcher").and_then(Value::as_str) == Some("*")
            && let Some(list) = entry.get_mut("hooks").and_then(Value::as_array_mut)
        {
            let before = list.len();
            list.retain(|h| h.get("command").and_then(Value::as_str) != Some(GUARD_COMMAND));
            if list.len() != before && list.is_empty() {
                continue;
            }
        }
        kept.push(entry);
    }
    *pre = kept;
    for (k, v) in [
        ("allowManagedHooksOnly", true),
        ("autoMemoryEnabled", false),
        ("syncClaudeAiPlugins", false),
        ("disableClaudeAiConnectors", true),
        ("allowManagedMcpServersOnly", true),
    ] {
        root.insert(k.to_string(), Value::Bool(v));
    }
    let env = root.entry("env").or_insert_with(|| json!({}));
    let Some(env) = env.as_object_mut() else {
        return Err(refuse("holds an \"env\" that is not an object", plugins));
    };
    env.insert("DISABLE_AUTOUPDATER".into(), json!("1"));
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

/// `init settings`: render from every installed config under `configs_dir`, merge into the
/// installed managed settings, and install the result (R2: a diff and `[y/N]` for a change).
pub fn init_settings(
    t: &Target,
    configs_dir: &Path,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    // The folders on the way are checked as for every other read (not a link, root's, not
    // writable by others); a missing one means no build is installed.
    let rel_dir = configs_dir.strip_prefix(t.base).unwrap_or(configs_dir);
    if !check_folders(t, rel_dir, None)? {
        return Err(format!(
            "No build is installed in {}: install a build's config first (sudo factoryctl init \
             config file|ask <build>).",
            configs_dir.display()
        ));
    }
    let builds = config::load_all(configs_dir).map_err(|e| {
        format!(
            "Cannot load the installed configs: {e}. Correct them, or install a build's config \
             first (sudo factoryctl init config file|ask <build>); nothing was written."
        )
    })?;
    if builds.is_empty() {
        return Err(format!(
            "No build is installed in {}: install a build's config first (sudo factoryctl init \
             config file|ask <build>).",
            configs_dir.display()
        ));
    }
    // D2: a drop-in could weaken what is written, so nothing is written while one exists.
    let dir = t.base.join(MANAGED_DROP_INS.trim_start_matches('/'));
    match drop_ins(&dir) {
        Ok(found) if found.is_empty() => {}
        Ok(found) => {
            return Err(format!(
                "{} Nothing was written.",
                drop_ins_message(MANAGED_DROP_INS, &found)
            ));
        }
        Err(e) => {
            return Err(format!(
                "{e} Claude Code reads drop-ins there, so the folder must be absent or empty; \
                 nothing was written."
            ));
        }
    }
    let names: Vec<String> = builds.iter().map(|b| b.name.clone()).collect();
    let plugins: BTreeSet<String> = builds.into_iter().flat_map(|b| b.plugins).collect();
    let rel = Path::new(MANAGED_SETTINGS.trim_start_matches('/'));
    let old = read_installed(t, rel)?;
    let text = merge(old.as_deref(), &plugins)?;
    match install_file(t, rel, &text, None, confirm, out)? {
        Installed::Declined => Err(format!("{MANAGED_SETTINGS} was not written.")),
        _ => {
            for name in names {
                writeln!(out, "Next: sudo factoryctl doctor {name} checks them.")
                    .map_err(|e| format!("Cannot write to the terminal: {e}."))?;
            }
            Ok(())
        }
    }
}

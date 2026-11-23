//! The decision for each tool: allow a tool known to change nothing, check an
//! edit tool's path and a shell command, refuse every other tool.
//! See docs/06-safety.md, "4. The guard".

use crate::config::{BuildConfig, HomeLookup};
use crate::guard::event::HookEvent;
use crate::guard::paths::{Location, builds_for_cwd, locate};
use crate::guard::shell::ShellRules;
use crate::protected::Protected;
use serde_json::Value;
use std::path::Path;

/// Tools that change nothing. Changing this list is a reviewed change.
pub const READ_ONLY_TOOLS: &[&str] = &[
    "Read",
    "Grep",
    "Glob",
    "WebSearch",
    "WebFetch",
    "TodoWrite",
    "Task",
    "Agent",
    "Skill",
];

/// An MCP tool whose name starts with one of these only reads.
pub const MCP_READ_PREFIXES: &[&str] = &["get_", "list_", "search_"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Refuse(String),
}

/// `mcp__<server>__<name>` with a read prefix. A name that cannot be split one way
/// only (an empty server or name, or `__` in the name) is not a read tool.
fn is_mcp_read(tool: &str) -> bool {
    let Some((server, name)) = tool
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    else {
        return false;
    };
    !server.is_empty()
        && !name.contains("__")
        && MCP_READ_PREFIXES
            .iter()
            .any(|p| name.len() > p.len() && name.starts_with(p))
}

/// The input key holding an edit tool's path.
fn edit_path_key(tool: &str) -> Option<&'static str> {
    match tool {
        "Edit" | "Write" | "MultiEdit" => Some("file_path"),
        "NotebookEdit" => Some("notebook_path"),
        _ => None,
    }
}

fn string_input<'a>(event: &'a HookEvent, key: &str) -> Result<&'a str, String> {
    let tool = &event.tool_name;
    match event.tool_input.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s),
        Some(Value::String(_)) => Err(format!("{tool}: its {key} is empty")),
        Some(_) => Err(format!("{tool}: its {key} is not a string")),
        None => Err(format!("{tool}: it has no {key}")),
    }
}

/// The first any-depth pattern of any build that a path outside every repository
/// falls under: its file name or one of its directories.
fn elsewhere_match(path: &Path, protected: &[(&str, Protected)]) -> Option<String> {
    let text = path.to_string_lossy();
    let rel = text.trim_start_matches('/');
    protected
        .iter()
        .flat_map(|(_, p)| p.patterns.iter())
        .find(|p| p.anywhere && p.matches(rel))
        .map(|p| p.text.clone())
}

fn check_edit(
    event: &HookEvent,
    key: &str,
    builds: &[BuildConfig],
    homes: &dyn HomeLookup,
) -> Result<(), String> {
    let tool = &event.tool_name;
    let path = string_input(event, key)?;
    let mut protected = Vec::new();
    for b in builds {
        let p = Protected::for_build(b).map_err(|e| format!("{tool}: build {}: {e}", b.name))?;
        protected.push((b.name.as_str(), p));
    }
    for loc in locate(path, &event.cwd, builds, homes) {
        match loc {
            Location::ClaudeConfig => {
                return Err(format!(
                    "{tool}: {path} is in the build user's Claude Code configuration"
                ));
            }
            Location::Unchecked(why) => return Err(format!("{tool}: {path}: {why}")),
            Location::Repo { build, root, rel } => {
                let Some((_, p)) = protected.iter().find(|(name, _)| *name == build) else {
                    return Err(format!(
                        "{tool}: {path}: no build named {build} to check it against"
                    ));
                };
                if let Some(pat) = p.matches(&rel) {
                    let shown = if rel.is_empty() {
                        root.display().to_string()
                    } else {
                        rel
                    };
                    return Err(format!(
                        "{tool}: {shown} is a protected path ({})",
                        pat.text
                    ));
                }
            }
            Location::Elsewhere(p) => {
                if let Some(pat) = elsewhere_match(&p, &protected) {
                    return Err(format!(
                        "{tool}: {} is a protected path ({pat})",
                        p.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

fn check_bash(
    event: &HookEvent,
    builds: &[BuildConfig],
    homes: &dyn HomeLookup,
) -> Result<(), String> {
    let command = string_input(event, "command")?;
    ShellRules::for_builds(&builds_for_cwd(&event.cwd, builds), homes)?.check(command)
}

/// The guard's decision on one event. With no builds at all, everything is refused.
pub fn decide(event: &HookEvent, builds: &[BuildConfig], homes: &dyn HomeLookup) -> Decision {
    let tool = event.tool_name.as_str();
    if builds.is_empty() {
        return Decision::Refuse(format!(
            "{tool}: no build configuration to check the tool against"
        ));
    }
    let result = if READ_ONLY_TOOLS.contains(&tool) || is_mcp_read(tool) {
        Ok(())
    } else if let Some(key) = edit_path_key(tool) {
        check_edit(event, key, builds, homes)
    } else if tool == "Bash" {
        check_bash(event, builds, homes)
    } else {
        Err(format!("{tool} is not a tool the guard knows to be safe"))
    };
    match result {
        Ok(()) => Decision::Allow,
        Err(why) => Decision::Refuse(why),
    }
}

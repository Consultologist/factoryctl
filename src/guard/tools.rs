//! The decision for each tool: allow a tool known to change nothing, check an
//! edit tool's path and a shell command, refuse every other tool.
//! See docs/06-safety.md, "4. The guard".

use crate::config::{BuildConfig, HomeLookup};
use crate::guard::event::HookEvent;
use crate::guard::paths::{Location, locate};
use crate::guard::shell::{RUN_DIR, ShellRules};
use crate::protected::Protected;
use serde_json::Value;
use std::path::{Path, PathBuf};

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
];

/// The `LSP` tool's operations that only read (code navigation). Checked on Claude Code 2.1.352;
/// there is no `rename` among them, and any other operation is refused.
/// Changing this list is a reviewed change.
pub const LSP_READ_OPERATIONS: &[&str] = &[
    "goToDefinition",
    "findReferences",
    "hover",
    "documentSymbol",
    "workspaceSymbol",
    "goToImplementation",
    "prepareCallHierarchy",
    "incomingCalls",
    "outgoingCalls",
];

/// The MCP servers whose read tools are allowed (M39: the GitHub MCP server,
/// for reading). Extending this list is a reviewed change.
pub const MCP_READ_SERVERS: &[&str] = &["github"];

/// An MCP tool of a listed server whose name starts with one of these only reads.
pub const MCP_READ_PREFIXES: &[&str] = &["get_", "list_", "search_"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Refuse(String),
}

/// `mcp__<server>__<name>` of a listed server, with a read prefix. A name that cannot be split one way
/// only (an empty server or name, or `__` in the name) is not a read tool.
fn is_mcp_read(tool: &str) -> bool {
    let Some((server, name)) = tool
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    else {
        return false;
    };
    MCP_READ_SERVERS.contains(&server)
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

/// The first any-depth pattern of any build that `rel` falls under: its file name
/// or one of its directories.
fn anywhere_match(rel: &str, protected: &[(&str, Protected)]) -> Option<String> {
    protected
        .iter()
        .flat_map(|(_, p)| p.patterns.iter())
        .find(|p| p.anywhere && p.matches(rel))
        .map(|p| p.text.clone())
}

/// The first any-depth pattern of any build that a path outside every repository
/// falls under.
fn elsewhere_match(path: &Path, protected: &[(&str, Protected)]) -> Option<String> {
    let text = path.to_string_lossy();
    anywhere_match(text.trim_start_matches('/'), protected)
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
    check_readings(
        tool,
        path,
        locate(path, &event.cwd, builds, homes),
        &protected,
    )
}

/// A git directory, or a worktree's `.git` file: config, hooks and refs live there.
fn in_git_dir(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == ".git")
}

/// The decision on an edit tool's path from its readings: refused if any reading
/// is protected or cannot be checked, or if there is no reading at all.
fn check_readings(
    tool: &str,
    path: &str,
    readings: Vec<Location>,
    protected: &[(&str, Protected)],
) -> Result<(), String> {
    if readings.is_empty() {
        return Err(format!("{tool}: {path}: the path could not be located"));
    }
    for loc in readings {
        let full = match &loc {
            Location::Repo { root, rel, .. } => root.join(rel),
            Location::Elsewhere(p) => p.clone(),
            _ => PathBuf::new(),
        };
        if full.starts_with(RUN_DIR) {
            return Err(format!(
                "{tool}: {} is in {RUN_DIR}, the build's session sockets",
                full.display()
            ));
        }
        match loc {
            Location::ClaudeConfig => {
                return Err(format!(
                    "{tool}: {path} is in the build user's Claude Code configuration"
                ));
            }
            Location::GitConfig => {
                return Err(format!(
                    "{tool}: {path} is in the build user's git configuration"
                ));
            }
            Location::Unchecked(why) => return Err(format!("{tool}: {path}: {why}")),
            Location::Repo { build, root, rel } => {
                if in_git_dir(Path::new(&rel)) {
                    return Err(format!(
                        "{tool}: {rel} is in a .git directory or file (git config, hooks and refs)"
                    ));
                }
                let Some((_, p)) = protected.iter().find(|(name, _)| *name == build) else {
                    return Err(format!(
                        "{tool}: {path}: no build named {build} to check it against"
                    ));
                };
                // Its own build's list, and every build's any-depth patterns.
                let pat = p
                    .matches(&rel)
                    .map(|pat| pat.text.clone())
                    .or_else(|| anywhere_match(&rel, protected));
                if let Some(pat) = pat {
                    let shown = if rel.is_empty() {
                        root.display().to_string()
                    } else {
                        rel
                    };
                    return Err(format!("{tool}: {shown} is a protected path ({pat})"));
                }
            }
            Location::Elsewhere(p) => {
                if in_git_dir(&p) {
                    return Err(format!(
                        "{tool}: {} is in a .git directory or file (git config, hooks and refs)",
                        p.display()
                    ));
                }
                if let Some(pat) = elsewhere_match(&p, protected) {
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

/// A command is checked against every loaded build's rules, wherever it runs: a
/// command run in one build's folder can reach another build's repository.
fn check_bash(
    event: &HookEvent,
    builds: &[BuildConfig],
    homes: &dyn HomeLookup,
) -> Result<(), String> {
    let command = string_input(event, "command")?;
    let all: Vec<&BuildConfig> = builds.iter().collect();
    ShellRules::for_builds(&all, homes)?.check(command)
}

/// An `LSP` call is allowed only for an `operation` named in `LSP_READ_OPERATIONS`, matched exactly.
fn check_lsp(event: &HookEvent) -> Result<(), String> {
    let op = string_input(event, "operation")?;
    if LSP_READ_OPERATIONS.contains(&op) {
        Ok(())
    } else {
        Err(format!(
            "LSP: {op:?} is not a read operation the guard allows"
        ))
    }
}

/// A `ToolSearch` call (#116) only loads deferred tools' schemas into the session, so a tool it
/// loads can be called, and is then judged as any other call; it runs nothing itself. Checked on
/// Claude Code 2.1.354 (the strings of the laptop's install): its input is a `query` ("Query to find
/// deferred tools. Use \"select:<tool_name>\" for direct selection, or keywords to search.") and
/// `max_results` (default 5); 2.1.330, the server's version, lists `ToolSearch` among its tools.
/// Allowed with a non-empty string `query` and, if given, a number `max_results`; any other key
/// is refused, so an input the guard has not read never passes.
fn check_tool_search(event: &HookEvent) -> Result<(), String> {
    string_input(event, "query")?;
    for (key, value) in &event.tool_input {
        match key.as_str() {
            "query" => {}
            "max_results" if value.is_number() => {}
            "max_results" => return Err("ToolSearch: its max_results is not a number".to_string()),
            other => return Err(format!("ToolSearch: unknown input {other}")),
        }
    }
    Ok(())
}

/// A skill's name the guard can compare (Ruling R13): `<skill>` or `<plugin>:<skill>`, each part
/// ASCII letters, digits and `. _ -`, the part before the `:` possibly `<folder>/<folder>`, none
/// of `.` or `..`. Anything else (spaces, a leading `/`, a second `:`, a control character,
/// another letter) is refused outright rather than tidied: Claude Code may tidy it into a listed
/// name.
fn plain_skill(name: &str) -> bool {
    let part_ok = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    match name.split_once(':') {
        Some((plugin, skill)) => plugin.split('/').all(part_ok) && part_ok(skill),
        None => part_ok(name),
    }
}

/// A `Skill` call (#77, Ruling R13) is refused when its `skill` cannot be read or is not
/// [`plain_skill`], whatever the lists hold; and, letter case folded, when for an entry of any
/// loaded build's `[guard] skills_refused` it equals the entry, its part after `:` equals the entry
/// (a bare entry refuses that skill of every plugin and folder), or it equals the entry's part
/// after `:` (in case Claude Code accepts the short form).
fn check_skill(event: &HookEvent, builds: &[BuildConfig]) -> Result<(), String> {
    let name = string_input(event, "skill")?;
    if !plain_skill(name) {
        return Err(format!(
            "Skill: {name:?} is not a plain skill's name (letters, digits and . _ - only, one : at \
             most, / only between folders before it)"
        ));
    }
    let called = name.to_ascii_lowercase();
    let called_skill = called.split_once(':').map(|(_, s)| s);
    for b in builds {
        let hit = b.skills_refused.iter().find(|entry| {
            let entry = entry.to_ascii_lowercase();
            let entry_skill = entry.split_once(':').map(|(_, s)| s);
            called == entry
                || called_skill == Some(entry.as_str())
                || entry_skill == Some(called.as_str())
        });
        if let Some(listed) = hit {
            return Err(format!(
                "Skill: {name:?} is in [guard] skills_refused of build {} ({listed})",
                b.name
            ));
        }
    }
    Ok(())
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
    } else if tool == "LSP" {
        check_lsp(event)
    } else if tool == "ToolSearch" {
        check_tool_search(event)
    } else if tool == "Skill" {
        check_skill(event, builds)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_reading_is_refused() {
        let got = check_readings("Write", "/x", Vec::new(), &[]);
        assert_eq!(
            got,
            Err("Write: /x: the path could not be located".to_string())
        );
    }
}

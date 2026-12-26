//! Probes shared by `doctor` and `info`: tool versions, the installed units' credential ids,
//! `systemctl is-enabled`, a root-owned file read without following a link, and the managed
//! settings' rules. They report what they find; the rows judge it.

use super::sys::Sys;
use crate::guard::tools::MCP_READ_SERVERS;
use crate::service::home::check_tool_owned_by;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

pub const UNIT_DIR: &str = "/etc/systemd/system";
pub const SYSTEMCTL: &str = "/usr/bin/systemctl";
/// Claude Code from Anthropic's `claude-code` apt package: the one place the path lives.
pub const CLAUDE: &str = "/usr/bin/claude";
/// The server's own managed settings, which factoryctl's sessions no longer see (each build's
/// own folder is mounted over `/etc/claude-code`): only doctor's `old settings` row reads it.
pub const SERVER_MANAGED_SETTINGS: &str = "/etc/claude-code/managed-settings.json";
/// The most a unit or the managed settings may hold.
pub const MAX_SYSTEM_FILE: u64 = 1024 * 1024;
/// The guard's command without its build: 0.3.0's managed hook, and the start of every guard
/// hook. Since 0.4.0 the hook names its build: [`guard_command`].
pub const GUARD_COMMAND: &str = "/usr/bin/factoryctl guard";

/// The managed hook's command for `build` (0.4.0, choice 1): the guard takes its build from this
/// argument alone, never from the session's environment.
pub fn guard_command(build: &str) -> String {
    format!("{GUARD_COMMAND} {build}")
}

/// Whether `cmd` runs the guard, in any form: 0.3.0's [`GUARD_COMMAND`] alone, or followed by
/// anything after a space (any build's hook). For `init settings`, which replaces each such hook
/// with this build's, and for finding a guard hook that is not this build's.
pub fn is_guard_command(cmd: &str) -> bool {
    let cmd = cmd.trim();
    cmd == GUARD_COMMAND
        || cmd
            .strip_prefix(GUARD_COMMAND)
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}
/// The least hook timeout accepted, in seconds: well above the guard's own 5 s.
pub const MIN_HOOK_TIMEOUT: f64 = 10.0;
/// The only keys the guard's hook object may hold (docs/guard-hook.md's entry).
pub const GUARD_HOOK_KEYS: &[&str] = &["type", "command", "timeout", "onFailure"];
/// The only top-level keys a build's managed settings may hold (decision 5, review A7). Adding
/// one is a factoryctl change, reviewed like any other.
pub const ALLOWED_KEYS: &[&str] = &[
    "hooks",
    "allowManagedHooksOnly",
    "forceRemoteSettingsRefresh",
    "autoMemoryEnabled",
    "syncClaudeAiPlugins",
    "disableClaudeAiConnectors",
    "allowManagedMcpServersOnly",
    "allowedMcpServers",
    "enabledPlugins",
    "env",
    "disableAllHooks",
];
/// The only `env` names a build's managed settings may hold.
pub const ALLOWED_ENV: &[&str] = &["DISABLE_AUTOUPDATER", "DISABLE_UPDATES"];
/// The only keys the guard's `PreToolUse` entry may hold.
pub const GUARD_ENTRY_KEYS: &[&str] = &["matcher", "hooks"];

/// `factoryctl-session-<build>.socket`.
pub fn socket_unit(build: &str) -> String {
    format!("factoryctl-session-{build}.socket")
}

/// `factoryctl-session-<build>@.service`.
pub fn service_unit(build: &str) -> String {
    format!("factoryctl-session-{build}@.service")
}

/// Whether the program at `path` (absolute) may be run by `doctor` or `info`: it, every folder
/// on its way from `sys.root`, and any link it is, are `sys.owner`'s and not writable by group or
/// others, and it is not a script (`check_tool_owned_by`, the rule every session's tools meet).
/// Called before every program either runs, so a program the build user could have replaced is
/// never run as the driver user or root. `Err` is the reason; [`not_run`] makes the sentence.
pub fn verified(sys: &Sys, path: &str) -> Result<(), String> {
    check_tool_owned_by(&sys.at(path), sys.owner, sys.root)
}

/// `<path> was not run: <reason>`, for a program [`verified`] refused.
pub fn not_run(path: &str, why: &str) -> String {
    format!("{path} was not run: {why}")
}

/// The first line of a command's output, or why there is none: the program did not pass
/// [`verified`] (and so was not run), could not be run, exited with another code than 0, or
/// printed nothing.
fn first_line(sys: &Sys, argv: &[&str], ok_codes: &[i32]) -> Result<String, String> {
    let shown = argv.join(" ");
    let prog = argv.first().copied().unwrap_or("");
    verified(sys, prog).map_err(|why| not_run(prog, &why))?;
    let ran = sys.runner.run(argv)?;
    let line = ran.stdout.lines().next().unwrap_or("").trim().to_string();
    let code_ok = ran.code.is_some_and(|c| ok_codes.contains(&c));
    if !code_ok || line.is_empty() {
        let code = ran
            .code
            .map_or("was killed".to_string(), |c| format!("exited {c}"));
        let why = ran.stderr.lines().next().unwrap_or("").trim();
        return Err(if why.is_empty() {
            format!("{shown} {code} and printed nothing")
        } else {
            format!("{shown} {code}: {why}")
        });
    }
    Ok(line)
}

/// The first line of `<tool> --version`.
pub fn tool_version(sys: &Sys, tool: &str) -> Result<String, String> {
    first_line(sys, &[tool, "--version"], &[0])
}

/// The first word of `claude --version`'s first line ("2.1.330" from "2.1.330 (Claude Code)"),
/// as printed: whether it is a version factoryctl runs is judged by the exact match against the
/// tested list (`claude_version::allowed`), so a pre-release such as `2.1.331-beta` is named, not
/// lost. None when the line holds no word.
pub fn claude_version(sys: &Sys) -> Result<Option<String>, String> {
    claude_version_at(sys, CLAUDE)
}

/// [`claude_version`] of the program at `program` (a build's own, 0.4.0, #86).
pub fn claude_version_at(sys: &Sys, program: &str) -> Result<Option<String>, String> {
    let line = tool_version(sys, program)?;
    Ok(line.split_whitespace().next().map(str::to_string))
}

/// Why `/usr/bin/claude` cannot be the mount point of a build's program (`why`, from
/// [`verified`]), and what to do: the session unit binds the build's own program over it, and
/// systemd would make a missing one (0.4.0, choice 5).
pub fn usr_bin_claude_missing(why: &str) -> String {
    format!(
        "{CLAUDE} is not right ({why}): the session unit binds the build's own Claude Code over \
         it, so it must be there, root's: install the claude-code package as factoryctl setup \
         prints (sudo apt install claude-code=<version>, then sudo apt-mark hold claude-code)"
    )
}

/// The numbers of a dotted numeric version; None when it is not one.
fn parts(v: &str) -> Option<Vec<u64>> {
    v.split('.')
        .map(|p| {
            // No leading zero: "02" is refused, so no two spellings of one version.
            let plain = p.len() == 1 || !p.starts_with('0');
            if !p.is_empty() && plain && p.bytes().all(|b| b.is_ascii_digit()) {
                p.parse().ok()
            } else {
                None
            }
        })
        .collect()
}

/// Compares dotted numeric versions: Less, Equal, Greater; None when either is not one. A
/// missing part counts as 0 ("2.1" equals "2.1.0").
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let (mut a, mut b) = (parts(a)?, parts(b)?);
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    Some(a.cmp(&b))
}

/// `systemctl is-enabled <unit>`'s first word ("enabled", "disabled", …). It exits non-zero for
/// most states but `enabled`, so its code is not judged; output it does not print is an `Err`.
pub fn unit_enabled(sys: &Sys, unit: &str) -> Result<String, String> {
    let line = first_line(sys, &[SYSTEMCTL, "is-enabled", unit], &[0, 1])?;
    Ok(line.split_whitespace().next().unwrap_or("").to_string())
}

/// A system file read as `doctor` reads every root-owned one: `shown` (absolute) under
/// `sys.root`, never followed if it is a link, a regular file, owned by `sys.owner`, not
/// writable by group or others, at most `limit` bytes, and text. `Ok(None)` only when it does
/// not exist; `Err` is the sentence saying what is wrong and what to do.
pub fn read_root_file(sys: &Sys, shown: &str, limit: u64) -> Result<Option<String>, String> {
    Ok(read_root_file_meta(sys, shown, limit)?.map(|(text, _)| text))
}

/// [`read_root_file`], with the metadata of the file read (from the open descriptor, so it is
/// the file whose text is returned).
pub fn read_root_file_meta(
    sys: &Sys,
    shown: &str,
    limit: u64,
) -> Result<Option<(String, std::fs::Metadata)>, String> {
    let real = sys.at(shown);
    let m = match std::fs::symlink_metadata(&real) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "{shown} cannot be read ({e}), so this check could not be made. Fix its \
                 permissions."
            ));
        }
    };
    if m.file_type().is_symlink() {
        return Err(format!(
            "{shown} is a link, which is never followed. Replace it with a root-owned file."
        ));
    }
    if !m.is_file() {
        return Err(format!(
            "{shown} is not a regular file. Replace it with a root-owned file."
        ));
    }
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc_flags())
        .open(&real)
        .map_err(|e| {
            format!(
                "{shown} cannot be read ({e}), so this check could not be made. Fix its \
                 permissions."
            )
        })?;
    let m = f
        .metadata()
        .map_err(|e| format!("{shown} cannot be read ({e})."))?;
    if !m.is_file() {
        return Err(format!(
            "{shown} is not a regular file. Replace it with a root-owned file."
        ));
    }
    file_meta_ok(sys, shown, &m)?;
    let mut bytes = Vec::new();
    f.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{shown} cannot be read ({e})."))?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "{shown} is larger than {} MiB, more than it can hold. Rewrite it.",
            limit / (1024 * 1024)
        ));
    }
    String::from_utf8(bytes)
        .map(|text| Some((text, m)))
        .map_err(|_| format!("{shown} is not text (UTF-8). Rewrite it."))
}

fn libc_flags() -> i32 {
    use nix::fcntl::OFlag;
    (OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC).bits()
}

/// `shown`'s metadata `m`: owned by `sys.owner`, not writable by group or others.
pub fn file_meta_ok(sys: &Sys, shown: &str, m: &std::fs::Metadata) -> Result<(), String> {
    if m.uid() != sys.owner {
        return Err(format!(
            "{shown} is owned by user id {}, not root. Run: sudo chown root:root {shown}",
            m.uid()
        ));
    }
    if m.mode() & 0o022 != 0 {
        return Err(format!(
            "{shown} is writable by its group or others (mode {:04o}). Run: sudo chmod go-w \
             {shown}",
            m.mode() & 0o7777
        ));
    }
    Ok(())
}

/// What the managed settings `v` get wrong: one sentence per key, naming the key and the value
/// expected. Empty when every rule holds. Only the reviewed keys ([`ALLOWED_KEYS`],
/// [`ALLOWED_ENV`]) may be there, `policyHelper` named on its own line, and `hooks` holds only the
/// guard's one `PreToolUse` entry, running [`guard_command`] of `build` and no other guard hook.
/// `plugins` is the build's `[guard] plugins` (every build's,
/// where a caller still checks the server-wide file): `enabledPlugins` must force-enable exactly
/// those, each `true` (an object of
/// `plugin@marketplace` to a Boolean, checked against the docs on 2026-11-26, see
/// reference/claude-code-notes.md).
pub fn managed_settings_problems(
    v: &Value,
    plugins: &BTreeSet<String>,
    build: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    out.extend(reviewed_keys_problems(v));
    if let Err(e) = guard_hook(v, build) {
        out.push(e);
    }
    let want = |out: &mut Vec<String>, key: &str, got: Option<&Value>, expected: Value| {
        if got != Some(&expected) {
            out.push(format!(
                "{key} must be {expected}. Set it in the managed settings."
            ));
        }
    };
    want(
        &mut out,
        "allowManagedHooksOnly",
        v.get("allowManagedHooksOnly"),
        Value::Bool(true),
    );
    want(
        &mut out,
        "forceRemoteSettingsRefresh",
        v.get("forceRemoteSettingsRefresh"),
        Value::Bool(true),
    );
    want(
        &mut out,
        "autoMemoryEnabled",
        v.get("autoMemoryEnabled"),
        Value::Bool(false),
    );
    want(
        &mut out,
        "syncClaudeAiPlugins",
        v.get("syncClaudeAiPlugins"),
        Value::Bool(false),
    );
    want(
        &mut out,
        "disableClaudeAiConnectors",
        v.get("disableClaudeAiConnectors"),
        Value::Bool(true),
    );
    want(
        &mut out,
        "env.DISABLE_AUTOUPDATER",
        v.get("env").and_then(|e| e.get("DISABLE_AUTOUPDATER")),
        Value::String("1".into()),
    );
    want(
        &mut out,
        "env.DISABLE_UPDATES",
        v.get("env").and_then(|e| e.get("DISABLE_UPDATES")),
        Value::String("1".into()),
    );
    want(
        &mut out,
        "allowManagedMcpServersOnly",
        v.get("allowManagedMcpServersOnly"),
        Value::Bool(true),
    );
    out.extend(enabled_plugins_problems(v.get("enabledPlugins"), plugins));
    if !matches!(v.get("disableAllHooks"), None | Some(Value::Bool(false))) {
        out.push(
            "disableAllHooks must be absent or false: in the managed settings it turns the \
             guard's hook off. Remove it."
                .to_string(),
        );
    }
    let allowed = MCP_READ_SERVERS.join(", ");
    match v.get("allowedMcpServers") {
        None => out.push(format!(
            "allowedMcpServers must be present with allowManagedMcpServersOnly: a list of \
             {{\"serverName\": …}} naming only {allowed} (an empty list allows none). Add it."
        )),
        Some(Value::Array(list)) => {
            for entry in list {
                match entry.get("serverName").and_then(Value::as_str) {
                    Some(name) if MCP_READ_SERVERS.contains(&name) => {}
                    Some(name) => out.push(format!(
                        "allowedMcpServers names the server \"{name}\": every serverName must be \
                         one the guard reads from ({allowed}). Remove it."
                    )),
                    None => out.push(format!(
                        "allowedMcpServers holds an entry without a serverName ({entry}): every \
                         entry must be {{\"serverName\": …}} naming one of {allowed}. Remove it."
                    )),
                }
            }
        }
        Some(_) => out.push(format!(
            "allowedMcpServers must be a list of {{\"serverName\": …}} naming only {allowed}."
        )),
    }
    out
}

/// The keys outside the reviewed lists, one sentence each; `hooks` with anything but the guard's
/// one `PreToolUse` entry holding one hook.
fn reviewed_keys_problems(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(root) = v.as_object() else {
        out.push("The managed settings must be a JSON object. Rewrite them.".to_string());
        return out;
    };
    let allowed = ALLOWED_KEYS.join(", ");
    for key in root.keys() {
        if key == "policyHelper" {
            out.push(
                "policyHelper must not be set: Claude Code runs it at start-up and its output \
                 would replace these managed settings, the guard's hook among them. Remove it."
                    .to_string(),
            );
        } else if !ALLOWED_KEYS.contains(&key.as_str()) {
            out.push(format!(
                "The key \"{key}\" is not one factoryctl has reviewed for a build's managed \
                 settings (only {allowed}). Remove it."
            ));
        }
    }
    match root.get("env") {
        None => {}
        Some(Value::Object(env)) => {
            let names = ALLOWED_ENV.join(", ");
            for name in env.keys() {
                if !ALLOWED_ENV.contains(&name.as_str()) {
                    out.push(format!(
                        "env.{name} is not a variable factoryctl has reviewed for a build's \
                         managed settings (only {names}). Remove it."
                    ));
                }
            }
        }
        Some(_) => out.push("env must be an object. Rewrite it.".to_string()),
    }
    match root.get("hooks") {
        None => {}
        Some(Value::Object(hooks)) => {
            for event in hooks.keys().filter(|k| k.as_str() != "PreToolUse") {
                out.push(format!(
                    "hooks.{event} must not be set: the hooks hold only PreToolUse, whose only \
                     entry is the guard's. Remove it."
                ));
            }
            match hooks.get("PreToolUse") {
                Some(Value::Array(list)) if list.len() > 1 => out.push(format!(
                    "hooks.PreToolUse holds {} entries: it holds only the guard's. Remove the \
                     others.",
                    list.len()
                )),
                Some(Value::Array(list)) => {
                    for entry in list {
                        if let Some(obj) = entry.as_object() {
                            for key in obj.keys() {
                                if !GUARD_ENTRY_KEYS.contains(&key.as_str()) {
                                    out.push(format!(
                                        "hooks.PreToolUse's entry holds the key \"{key}\": it \
                                         holds only matcher and hooks. Remove it."
                                    ));
                                }
                            }
                        }
                        if let Some(list) = entry.get("hooks").and_then(Value::as_array)
                            && list.len() != 1
                        {
                            out.push(format!(
                                "hooks.PreToolUse's entry holds {} hooks: it holds one hook, \
                                 the guard's. Remove the others.",
                                list.len()
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        Some(_) => out.push("hooks must be an object. Rewrite it.".to_string()),
    }
    out
}

/// Whether the managed settings `v` hold a guard hook in any form ([`is_guard_command`]: 0.3.0's
/// without a build, or naming any build), in any `PreToolUse` entry: for the server's own
/// `/etc/claude-code`, which no session reads.
pub fn has_guard_hook(v: &Value) -> bool {
    v.get("hooks")
        .and_then(|h| h.get("PreToolUse"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("hooks").and_then(Value::as_array))
        .flatten()
        .any(|h| {
            h.get("command")
                .and_then(Value::as_str)
                .is_some_and(is_guard_command)
        })
}

/// Whether the managed settings `v` hold `build`'s guard hook as docs/guard-hook.md writes it,
/// and no other guard hook.
pub fn has_build_guard_hook(v: &Value, build: &str) -> bool {
    guard_hook(v, build).is_ok()
}

/// `Ok` when `hooks.PreToolUse` holds an entry with `matcher` `"*"` whose `hooks` hold one
/// running `build`'s guard ([`guard_command`]) as docs/guard-hook.md writes it, and no other
/// guard hook (0.3.0's without a build, another build's, or a second one); else what is wrong.
fn guard_hook(v: &Value, build: &str) -> Result<(), String> {
    let want = guard_command(build);
    let guards: Vec<&Value> = v
        .get("hooks")
        .and_then(|h| h.get("PreToolUse"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| e.get("matcher").and_then(Value::as_str) == Some("*"))
        .filter_map(|e| e.get("hooks").and_then(Value::as_array))
        .flatten()
        .filter(|h| {
            h.get("command")
                .and_then(Value::as_str)
                .is_some_and(is_guard_command)
        })
        .collect();
    if guards.is_empty() {
        return Err(format!(
            "hooks.PreToolUse must hold an entry with matcher \"*\" whose hooks run the command \
             \"{want}\" (type \"command\", onFailure \"block\", timeout 30). Write it as \
             /usr/share/doc/factoryctl/docs/guard-hook.md shows."
        ));
    }
    if let Some(other) = guards
        .iter()
        .filter_map(|h| h.get("command").and_then(Value::as_str))
        .find(|c| *c != want)
    {
        return Err(format!(
            "hooks.PreToolUse runs the guard as \"{other}\": the only guard hook runs \
             \"{want}\", which names this build, so its sessions are judged by its own config. \
             Write it as /usr/share/doc/factoryctl/docs/guard-hook.md shows."
        ));
    }
    if guards.len() > 1 {
        return Err(format!(
            "hooks.PreToolUse runs \"{want}\" {} times: it runs it once. Write it as \
             /usr/share/doc/factoryctl/docs/guard-hook.md shows.",
            guards.len()
        ));
    }
    let mut first_problem = None;
    for h in guards {
        let mut problems = Vec::new();
        // Any other key (`async`, `if`, …) could keep the guard from seeing or blocking a call.
        if let Some(obj) = h.as_object() {
            for key in obj.keys() {
                if !GUARD_HOOK_KEYS.contains(&key.as_str()) {
                    problems.push(format!(
                        "it holds the key \"{key}\", which could keep the guard from deciding \
                         every call: remove it (the entry holds only type, command, timeout and \
                         onFailure)"
                    ));
                }
            }
        }
        if h.get("type").and_then(Value::as_str) != Some("command") {
            problems.push("its type must be \"command\"".to_string());
        }
        if h.get("onFailure").and_then(Value::as_str) != Some("block") {
            problems.push(
                "its onFailure must be \"block\" (Claude Code 2.1.295 or later), or a guard that \
                 fails to start lets the call through"
                    .to_string(),
            );
        }
        if !h
            .get("timeout")
            .and_then(Value::as_f64)
            .is_some_and(|t| t >= MIN_HOOK_TIMEOUT)
        {
            problems.push(
                "its timeout must be a number of at least 10 (seconds, well above the guard's \
                 own 5 s; /usr/share/doc/factoryctl/docs/guard-hook.md uses 30)"
                    .to_string(),
            );
        }
        if problems.is_empty() {
            return Ok(());
        }
        first_problem.get_or_insert(problems);
    }
    Err(format!(
        "hooks.PreToolUse's entry running \"{want}\": {}. Write it as \
         /usr/share/doc/factoryctl/docs/guard-hook.md shows.",
        first_problem.unwrap_or_default().join("; ")
    ))
}

/// What is wrong with `enabledPlugins` against the plugins the builds name.
fn enabled_plugins_problems(got: Option<&Value>, plugins: &BTreeSet<String>) -> Vec<String> {
    let list = || plugins.iter().cloned().collect::<Vec<_>>().join(", ");
    let want_all = || {
        if plugins.is_empty() {
            "absent or empty".to_string()
        } else {
            format!("{{{}}}, each true", list())
        }
    };
    let mut out = Vec::new();
    let map = match got {
        None if plugins.is_empty() => return out,
        None => {
            out.push(format!(
                "enabledPlugins must force-enable the builds' plugins ({}), each true. Add it \
                 to the managed settings.",
                list()
            ));
            return out;
        }
        Some(Value::Object(m)) => m,
        Some(_) => {
            out.push(format!(
                "enabledPlugins must be an object of plugin@marketplace to true: {}.",
                want_all()
            ));
            return out;
        }
    };
    for p in plugins {
        match map.get(p) {
            Some(Value::Bool(true)) => {}
            Some(other) => out.push(format!(
                "enabledPlugins has {p} as {other}: it must be true, since a build's [guard] \
                 plugins names it. Set it to true."
            )),
            None => out.push(format!(
                "enabledPlugins is missing {p}, which a build's [guard] plugins names. Add it \
                 as true."
            )),
        }
    }
    // A `false` outside the union blocks that plugin at every scope: the owner's choice, kept.
    for (k, _) in map
        .iter()
        .filter(|(k, v)| !plugins.contains(*k) && **v != Value::Bool(false))
    {
        out.push(format!(
            "enabledPlugins names {k}, which no build's [guard] plugins lists: the managed \
             settings must force-enable exactly the builds' plugins (a plugin outside them may \
             only be false, which blocks it). Remove it, set it to false, or add it to a \
             build's plugins."
        ));
    }
    out
}

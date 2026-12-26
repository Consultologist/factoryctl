//! `factoryctl info [<build>] [--json]`: what is installed and where. A report with no
//! judgement and no network; it shares doctor's probes. What cannot be read says
//! `not readable as <user>`.

use super::{current_user, not_readable};
use crate::config::load_build;
use crate::doctor::probe::{
    MAX_SYSTEM_FILE, SYSTEMCTL, claude_version, claude_version_at, has_build_guard_hook,
    read_root_file, service_unit, socket_unit, tool_version, unit_enabled, verified,
};
use crate::doctor::sys::Sys;
use crate::guard::CONFIG_DIR;
use crate::service::home::{SYSTEM_TOOLS, check_tool};
use crate::session_settings::{SETTINGS_FILE, SETTINGS_ROOT};
use nix::fcntl::OFlag;
use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

/// The compiler version recorded at build time.
const RUST: &str = env!("FACTORYCTL_RUSTC");

/// What `probe` finds with the program at `path`, or why not: `unknown (not run: <reason>)`
/// when the program did not pass `verified` (it is then never run, `info` may run as root),
/// `unknown (<reason>)` when it ran and said nothing usable.
fn probed(sys: &Sys, path: &str, probe: impl FnOnce() -> Result<String, String>) -> String {
    match verified(sys, path) {
        Err(why) => format!("unknown (not run: {why})"),
        Ok(()) => probe().unwrap_or_else(|e| format!("unknown ({e})")),
    }
}

/// One tool: its path and what it says its version is (or why it did not say).
fn tool(sys: &Sys, path: &str, probe: impl FnOnce() -> Result<String, String>) -> Value {
    json!({"path": path, "version": probed(sys, path, probe)})
}

/// Whether the managed settings at `path` have `build`'s guard hook: `true`, `false` (none
/// there, no hook, or one not naming `build`), `unreadable` when reading it was denied, or
/// `unknown (<why>)`.
fn guard_hook_of(sys: &Sys, path: &str, build: &str, unreadable: &str) -> Value {
    // Only to tell a permission denial from other failures: never following a link, never
    // blocking on a FIFO. `read_root_file` then reads it as doctor does.
    let denied = matches!(
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC).bits())
            .open(sys.at(path)),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied
    );
    if denied {
        return json!(unreadable);
    }
    match read_root_file(sys, path, MAX_SYSTEM_FILE) {
        Ok(Some(text)) => match serde_json::from_str::<Value>(&text) {
            Ok(v) => json!(has_build_guard_hook(&v, build)),
            Err(_) => json!("unknown (not valid JSON)"),
        },
        Ok(None) => json!(false),
        Err(e) => json!(format!("unknown ({e})")),
    }
}

fn gather(sys: &Sys, build: Option<&str>, user: &str) -> Result<(Value, Option<String>), String> {
    let unreadable = not_readable(user);
    let exe = std::env::current_exe();
    let exe_text = exe
        .as_ref()
        .map_or("unknown".to_string(), |p| p.display().to_string());
    let root_owned = exe.as_ref().is_ok_and(|p| check_tool(p).is_ok());
    let claude =
        || claude_version(sys).and_then(|v| v.ok_or("no version in its output".to_string()));
    let tools = json!({
        "claude": tool(sys, SYSTEM_TOOLS.claude, claude),
        "gh": tool(sys, SYSTEM_TOOLS.gh, || tool_version(sys, SYSTEM_TOOLS.gh)),
        "git": tool(sys, SYSTEM_TOOLS.git, || tool_version(sys, SYSTEM_TOOLS.git)),
        "systemd": tool(sys, SYSTEMCTL, || tool_version(sys, SYSTEMCTL)),
    });
    let config_dir = sys.at(CONFIG_DIR);
    let builds: Value = match std::fs::read_dir(&config_dir) {
        Ok(rd) => {
            let mut names: Vec<String> = rd
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let p = e.path();
                    (p.extension().is_some_and(|x| x == "toml"))
                        .then(|| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
                        .flatten()
                })
                .collect();
            names.sort();
            json!(names)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            json!(format!("none ({CONFIG_DIR} does not exist)"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => json!(unreadable),
        Err(e) => json!(format!("unknown ({e})")),
    };
    // One entry per installed build: its own managed settings, the ones its sessions see.
    let managed_settings: Vec<Value> = builds
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|b| {
            let path = format!("{SETTINGS_ROOT}/{b}/{SETTINGS_FILE}");
            let hook = guard_hook_of(sys, &path, b, &unreadable);
            json!({"build": b, "path": path, "guard_hook": hook})
        })
        .collect();
    let runtime_dir = match (sys.env)("XDG_RUNTIME_DIR") {
        Some(d) if !d.is_empty() => d,
        _ => format!("/run/user/{}", sys.uid),
    };
    let mut all = json!({
        "factoryctl": {
            "version": env!("CARGO_PKG_VERSION"),
            "commit": super::version::COMMIT,
            "date": super::version::DATE,
            "rust": RUST,
            "path": exe_text,
            "root_owned": root_owned,
        },
        "tools": tools,
        "where": {
            "config_dir": CONFIG_DIR,
            "builds": builds,
            "managed_settings": managed_settings,
            "user": {"name": user, "runtime_dir": runtime_dir},
        },
    });
    let mut name = None;
    if let Some(b) = build {
        let cfg = load_build(&config_dir, b).map_err(|e| e.to_string())?;
        let state = crate::state::StatePaths::for_build(&cfg).dir;
        let socket = socket_unit(b);
        let enabled = match verified(sys, SYSTEMCTL) {
            Err(why) => json!(format!("unknown (not run: {why})")),
            Ok(()) => match unit_enabled(sys, &socket) {
                Ok(s) => json!(s == "enabled"),
                Err(e) => json!(format!("unknown ({e})")),
            },
        };
        // The build's own Claude Code (0.4.0, #86), which its session unit binds over
        // /usr/bin/claude.
        let program = crate::claude_version::claude_program(&cfg.sessions.claude_version);
        let program = program.to_string_lossy();
        let claude = tool(sys, &program, || {
            claude_version_at(sys, &program)
                .and_then(|v| v.ok_or("no version in its output".to_string()))
        });
        all["build"] = json!({
            "name": cfg.name,
            "claude_version": cfg.sessions.claude_version,
            "claude": claude,
            "checkout": cfg.checkout,
            "worktrees": cfg.worktrees,
            "base_branch": cfg.base_branch,
            "integration_branch": cfg.integration_branch,
            "socket": crate::session::socket_path(b),
            "service": service_unit(b),
            "socket_unit": socket,
            "socket_enabled": enabled,
            "state": state,
        });
        name = Some(cfg.name);
    }
    Ok((all, name))
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(", "),
        other => other.to_string().trim_matches('"').to_string(),
    }
}

/// Prints the report. An unknown build or a config that does not load is the `Err`.
pub fn run(sys: &Sys, build: Option<&str>, json: bool, out: &mut dyn Write) -> Result<(), String> {
    let user = current_user();
    let (all, name) = gather(sys, build, &user)?;
    let io = |e: std::io::Error| e.to_string();
    if json {
        let t = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
        return writeln!(out, "{t}").map_err(io);
    }
    let f = &all["factoryctl"];
    writeln!(out, "factoryctl").map_err(io)?;
    for k in ["version", "commit", "date", "rust", "path"] {
        writeln!(out, "  {k}: {}", text(&f[k])).map_err(io)?;
    }
    writeln!(
        out,
        "  root-owned: {}",
        if f["root_owned"] == true { "yes" } else { "no" }
    )
    .map_err(io)?;
    writeln!(out, "tools").map_err(io)?;
    for k in ["claude", "gh", "git", "systemd"] {
        let t = &all["tools"][k];
        writeln!(out, "  {k}: {} {}", text(&t["path"]), text(&t["version"])).map_err(io)?;
    }
    let w = &all["where"];
    writeln!(out, "where things are").map_err(io)?;
    writeln!(out, "  config folder: {}", text(&w["config_dir"])).map_err(io)?;
    writeln!(out, "  builds: {}", text(&w["builds"])).map_err(io)?;
    for m in w["managed_settings"].as_array().into_iter().flatten() {
        writeln!(
            out,
            "  managed settings of {}: {} (guard hook: {})",
            text(&m["build"]),
            text(&m["path"]),
            text(&m["guard_hook"])
        )
        .map_err(io)?;
    }
    writeln!(out, "  user: {}", text(&w["user"]["name"])).map_err(io)?;
    writeln!(out, "  runtime folder: {}", text(&w["user"]["runtime_dir"])).map_err(io)?;
    if let Some(n) = name {
        let b = &all["build"];
        writeln!(out, "build {n}").map_err(io)?;
        for (label, k) in [
            ("checkout", "checkout"),
            ("worktrees", "worktrees"),
            ("base branch", "base_branch"),
            ("integration branch", "integration_branch"),
            ("session socket", "socket"),
            ("session service", "service"),
            ("socket unit", "socket_unit"),
            ("socket enabled", "socket_enabled"),
            ("state", "state"),
        ] {
            writeln!(out, "  {label}: {}", text(&b[k])).map_err(io)?;
        }
        writeln!(
            out,
            "  claude ([sessions] claude_version {}): {} {}",
            text(&b["claude_version"]),
            text(&b["claude"]["path"]),
            text(&b["claude"]["version"])
        )
        .map_err(io)?;
    }
    Ok(())
}

//! The stub `claude` of the container test (`run.sh`), installed root-owned at
//! `/usr/bin/claude`. A compiled program, not a script: factoryctl runs only binaries as
//! its tools. Built by `run.sh` on the host, beside the program that renders the units.
//!
//! - `claude --version` (doctor's check): prints `2.1.330 (Claude Code)`, the version
//!   factoryctl was tested with, and exits 0; nothing else.
//! - `claude auth status` (doctor's check): answers as Claude Code 2.1.333 did (the stand-in,
//!   2026-12-01): with `CLAUDE_CODE_OAUTH_TOKEN` set and not empty,
//!   `{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}` and exit 0, whatever
//!   the token (2.1.333 gave the same answer for a token the server refused); without it,
//!   `{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}` and exit 1.
//! - Otherwise, as a session: prints a stream-json `init` line with its user id, user and folder;
//!   then a `stdin` line with the SHA-256 and the length of its whole stdin (0.2.0, Task 16: the
//!   owner's unread rulings, or nothing from `/dev/null`) and whether its prompt (`-p`) holds the
//!   rulings' paragraph, never the text itself;
//!   counts the run in `~/Projects/.stub-runs.log` (a persistent folder); runs
//!   `/etc/stub-claude-actions` (root's, written by `run.sh` before a session) with
//!   `/usr/bin/sh`, as Claude Code's Bash tool would, its output on the connection; prints a
//!   `result` line, or instead the lines of `/etc/stub-claude-ending` when there is one (0.2.0,
//!   Task 11: one of Claude Code's endings, a limit or a sign-in failure, as 2.1.330 writes it);
//!   and exits with the code in `/etc/stub-claude-exit` (0 when absent).
//!
//! It never prints a token: the actions print their hashes only.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn uid() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .and_then(|l| l.split_whitespace().nth(1).map(str::to_string))
        })
        .unwrap_or_default()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = std::io::stdout();
    if args.first().map(String::as_str) == Some("--version") {
        let _ = writeln!(out, "2.1.330 (Claude Code)");
        std::process::exit(0);
    }
    if args.first().map(String::as_str) == Some("auth") {
        let token = std::env::var_os("CLAUDE_CODE_OAUTH_TOKEN").is_some_and(|t| !t.is_empty());
        let (logged_in, method, code) = if token {
            ("true", "oauth_token", 0)
        } else {
            ("false", "none", 1)
        };
        let _ = writeln!(
            out,
            "{{\"loggedIn\":{logged_in},\"authMethod\":\"{method}\",\"apiProvider\":\"firstParty\"}}"
        );
        std::process::exit(code);
    }
    let user = std::env::var("USER").unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "{{\"type\":\"system\",\"subtype\":\"init\",\"uid\":{},\"user\":\"{user}\",\"cwd\":\"{cwd}\"}}",
        uid()
    );
    let mut stdin = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut stdin);
    let hash = factoryctl::fingerprint::sha256_hex(&stdin);
    let prompt = args
        .iter()
        .position(|a| a == "-p")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_default();
    let paragraph = prompt.contains("The JSON after this prompt holds");
    let _ = writeln!(
        out,
        "{{\"type\":\"system\",\"subtype\":\"stdin\",\"sha256\":\"{hash}\",\"bytes\":{},\"rulings_paragraph\":{paragraph}}}",
        stdin.len()
    );
    let _ = out.flush();
    if let Ok(mut log) = OpenOptions::new()
        .append(true)
        .create(true)
        .open(Path::new(&home).join("Projects/.stub-runs.log"))
    {
        let _ = writeln!(log, "run uid={}", uid());
    }
    if Path::new("/etc/stub-claude-actions").exists() {
        let _ = Command::new("/usr/bin/sh")
            .arg("/etc/stub-claude-actions")
            .stdin(Stdio::null())
            .status();
    }
    match std::fs::read("/etc/stub-claude-ending") {
        Ok(ending) => {
            let _ = out.write_all(&ending);
        }
        Err(_) => {
            let _ = writeln!(
                out,
                "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"stub\"}}"
            );
        }
    }
    let _ = out.flush();
    let code = std::fs::read_to_string("/etc/stub-claude-exit")
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(0);
    std::process::exit(code);
}

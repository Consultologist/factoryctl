//! The stub `claude` of the container test (`run.sh`), installed root-owned at
//! `/usr/bin/claude`. A compiled program, not a script: factoryctl runs only binaries as
//! its tools. Built by `run.sh` on the host, beside the program that renders the units.
//!
//! - `claude --version` (doctor's check, the wrapper's before any `claude`): prints `2.1.330
//!   (Claude Code)`, the version factoryctl was tested with, and exits 0; nothing else. Built with
//!   `CLAUDE_STUB_VERSION` set, it prints that version instead: `run.sh` builds one at 2.1.200
//!   for `/usr/bin/claude` (the package's, which the session unit covers) and the default for the
//!   build's own program, `/opt/factoryctl/claude/2.1.330/usr/bin/claude` (0.4.0, #86).
//! - `claude auth status` (doctor's check): answers as Claude Code 2.1.333 did (the stand-in,
//!   2026-12-01): with `CLAUDE_CODE_OAUTH_TOKEN` set and not empty,
//!   `{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}` and exit 0, whatever
//!   the token (2.1.333 gave the same answer for a token the server refused); without it,
//!   `{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}` and exit 1.
//! - `claude doctor` (the `organisation policy` row, 0.2.0, Task 7): does as Claude Code 2.1.330
//!   did with a Max account's token (2026-12-02): prints `Managed settings (remote): checking…
//!   (fetch in progress; re-run in a moment)`, writes `~/.claude/remote-settings.json` as `{}` and
//!   `~/.claude/remote-settings.json.synced-at` as the time in milliseconds, and exits 0. The word
//!   in `/etc/stub-claude-doctor` (root's, written by `run.sh`) changes that: `object` writes
//!   `{"x":1}`; `none` writes neither file (a fetch that did not happen) and prints `Organization policy: Loaded from
//!   api.anthropic.com`; `stale` writes a time an hour old; `link` makes `remote-settings.json` a
//!   link to a file holding `{}`.
//! - Otherwise, as a session: prints a stream-json `init` line with its user id, user and folder;
//!   then a `stdin` line with the SHA-256 and the length of its whole stdin (the request's body,
//!   one JSON object: the approved plan and the owner's unread rulings, 0.3.0; or nothing from
//!   `/dev/null`), whether its prompt (`-p`) holds the rulings' paragraph and the plan's, whether the
//!   body's plan is marked `changed` and whether the prompt says it was replaced, never a text
//!   itself;
//!   counts the run in `~/Projects/.stub-runs.log` (a persistent folder); runs
//!   `/etc/stub-claude-actions` (root's, written by `run.sh` before a session) with
//!   `/usr/bin/sh`, as Claude Code's Bash tool would, its output on the connection; with a plan in
//!   its body, posts the receipt the prompt asks of every such session (below); prints a
//!   `result` line, or instead the lines of `/etc/stub-claude-ending` when there is one (0.2.0,
//!   Task 11: one of Claude Code's endings, a limit or a sign-in failure, as 2.1.330 writes it);
//!   and exits with the code in `/etc/stub-claude-exit` (0 when absent).
//! - The receipt (0.3.0, plan 2): `factoryctl receipt: area <area> head <head> rulings <ids, or
//!   none> plan <sha256>`, the area from the prompt, the ids and the plan's SHA-256 from the body
//!   it was handed, posted with `gh api --method POST repos/<repository>/issues/<n>/comments -f
//!   body=<line>` (`gh` is GitHub's stand-in in these rows), the repository from the prompt. The
//!   issue's number and the area branch's head, which a real session reads from GitHub, are in
//!   `/etc/stub-claude-receipt` (root's, `<n> <head>`, written by `run.sh`); without that file no
//!   receipt is posted, as by a session that never got to it. A third word in it is posted as the
//!   plan's SHA-256 in place of the body's: a session that names the wrong plan. A `receipt` line
//!   says what was posted and `gh`'s exit code.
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
        let version = option_env!("CLAUDE_STUB_VERSION").unwrap_or("2.1.330");
        let _ = writeln!(out, "{version} (Claude Code)");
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
    if args.first().map(String::as_str) == Some("doctor") {
        org_doctor(&mut out);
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
    // The two forms of the rulings' paragraph: alone (0.2.0), or after the plan's (0.3.0).
    let rulings_paragraph = prompt.contains("unread rulings on this area's issue, exactly as written");
    let plan_paragraph = prompt.contains("holds, as `plan`, the plan");
    let replaced = prompt.contains("The plan was replaced, or may have been");
    // The body is serde's compact JSON: a quote inside a text is escaped, so these bytes are found
    // only where the body's own keys are.
    let body = String::from_utf8_lossy(&stdin);
    let changed = body.contains("\"changed\":true");
    let _ = writeln!(
        out,
        "{{\"type\":\"system\",\"subtype\":\"stdin\",\"sha256\":\"{hash}\",\"bytes\":{},\"rulings_paragraph\":{rulings_paragraph},\"plan_paragraph\":{plan_paragraph},\"plan_changed\":{changed},\"replaced_sentence\":{replaced}}}",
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
    if let Some(plan) = between(&body, "\"plan\":{", "}")
        .and_then(|p| between(p, "\"sha256\":\"", "\""))
    {
        receipt(&mut out, &prompt, &body, plan);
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

/// The text of `s` after the first `start`, up to the next `end`.
fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let rest = &s[s.find(start)? + start.len()..];
    Some(&rest[..rest.find(end)?])
}

/// The receipt the prompt asks for at the end of a session that was given a plan: built from the
/// prompt (the area, the repository) and the body (the rulings' ids, the plan's SHA-256), and posted
/// on the issue `/etc/stub-claude-receipt` names, with the head it names.
fn receipt(out: &mut std::io::Stdout, prompt: &str, body: &str, plan: &str) {
    let facts = std::fs::read_to_string("/etc/stub-claude-receipt").unwrap_or_default();
    let facts: Vec<&str> = facts.split_whitespace().collect();
    let (issue, head, plan) = match facts.as_slice() {
        [issue, head] => (*issue, *head, plan),
        [issue, head, wrong] => (*issue, *head, *wrong),
        _ => ("", "", plan),
    };
    let (Some(area), Some(repository), false) = (
        between(prompt, "You are running area ", " "),
        between(prompt, "gh api --paginate repos/", "/issues/"),
        issue.is_empty(),
    ) else {
        let _ = writeln!(out, "{{\"type\":\"system\",\"subtype\":\"receipt\",\"posted\":\"no\"}}");
        return;
    };
    // Each ruling is `{"id":<n>,"text":…}`; a text cannot hold `{"id":` unescaped.
    let ids: Vec<&str> = body
        .split("{\"id\":")
        .skip(1)
        .filter_map(|r| r.split(',').next())
        .collect();
    let ids = if ids.is_empty() {
        "none".to_string()
    } else {
        ids.join(",")
    };
    let line = format!("factoryctl receipt: area {area} head {head} rulings {ids} plan {plan}");
    let code = Command::new("/usr/bin/gh")
        .args(["api", "--method", "POST"])
        .arg(format!("repos/{repository}/issues/{issue}/comments"))
        .arg("-f")
        .arg(format!("body={line}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .ok()
        .and_then(|s| s.code())
        .unwrap_or(-1);
    let _ = writeln!(
        out,
        "{{\"type\":\"system\",\"subtype\":\"receipt\",\"line\":\"{line}\",\"gh_exit\":{code}}}"
    );
}

/// `claude doctor`: the files of the remote settings' fetch, as the word in
/// `/etc/stub-claude-doctor` says (none: Claude Code's own with no organisation policy).
fn org_doctor(out: &mut std::io::Stdout) -> ! {
    let word = std::fs::read_to_string("/etc/stub-claude-doctor").unwrap_or_default();
    let word = word.trim();
    let home = std::env::var("HOME").unwrap_or_default();
    let dir = Path::new(&home).join(".claude");
    let _ = std::fs::create_dir_all(&dir);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let settings = dir.join("remote-settings.json");
    let synced = dir.join("remote-settings.json.synced-at");
    match word {
        "none" => {
            let _ = writeln!(
                out,
                "Managed settings (remote): checking… (fetch in progress; re-run in a moment)"
            );
            let _ = writeln!(out, "Organization policy: Loaded from api.anthropic.com");
        }
        _ => {
            let _ = writeln!(
                out,
                "Managed settings (remote): checking… (fetch in progress; re-run in a moment)"
            );
            let (body, at) = match word {
                "object" => ("{\"x\":1}", now),
                "stale" => ("{}", now.saturating_sub(3_600_000)),
                _ => ("{}", now),
            };
            if word == "link" {
                let _ = std::fs::write(dir.join("elsewhere.json"), body);
                let _ = std::os::unix::fs::symlink("elsewhere.json", &settings);
            } else {
                let _ = std::fs::write(&settings, body);
            }
            let _ = std::fs::write(&synced, at.to_string());
        }
    }
    let _ = out.flush();
    std::process::exit(0);
}

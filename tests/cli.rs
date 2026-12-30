use std::io::Write;
use std::process::{Command, Stdio};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_factoryctl"))
}

#[test]
fn version_prints_name_and_version() {
    let out = bin().arg("version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.starts_with("factoryctl 0.5.0"), "got {stdout:?}");
}

#[test]
fn unknown_command_fails() {
    let out = bin().arg("frobnicate").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn guard_refuses_empty_stdin() {
    let mut child = bin()
        .args(["guard", "m39"])
        .env_remove("FACTORYCTL_BUILD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take().unwrap().flush());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PreToolUse", "got {stdout:?}");
    assert_eq!(h["permissionDecision"], "deny", "got {stdout:?}");
    assert!(h["permissionDecisionReason"].is_string(), "got {stdout:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("Refused by factoryctl guard:"),
        "got {stderr:?}"
    );
}

#[test]
fn guard_help_refuses() {
    // The guard takes one argument, a build name: none of these is one, and two are too many.
    let cases: [&[&str]; 7] = [
        &["--help"],
        &["-h"],
        &["--version"],
        &["--"],
        &[],
        &["m39", "--help"],
        &["m39", "extra"],
    ];
    for extra in cases {
        let out = bin()
            .arg("guard")
            .args(extra)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "guard {extra:?}: {out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1, "guard {extra:?}: {stdout:?}");
        let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let h = &v["hookSpecificOutput"];
        assert_eq!(h["hookEventName"], "PreToolUse", "guard {extra:?}");
        assert_eq!(h["permissionDecision"], "deny", "guard {extra:?}");
        let reason = h["permissionDecisionReason"].as_str().unwrap();
        assert!(
            reason.starts_with("factoryctl guard takes one argument")
                || reason.starts_with("factoryctl guard's argument is not a valid build name"),
            "guard {extra:?}: {reason:?}"
        );
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(
            stderr,
            format!("Refused by factoryctl guard: {reason}\n"),
            "guard {extra:?}"
        );
    }
}

/// The stub of `--features test-versions` (0.4.0, choice 4) is first when built with it.
#[test]
fn version_line_shape() {
    let out = bin().arg("version").output().unwrap();
    assert!(out.status.success());
    let line = String::from_utf8(out.stdout).unwrap();
    let re = regex::Regex::new(
        r"^factoryctl 0\.5\.0 \((unknown|[0-9a-f]{7,}), built (unknown|\d{4}-\d{2}-\d{2}); tested with Claude Code (0\.0\.0-test, )?\d+\.\d+\.\d+(, \d+\.\d+\.\d+)*\)\n$",
    )
    .unwrap();
    assert!(re.is_match(&line), "got {line:?}");
}

/// The text line names every tested Claude Code, oldest to newest; `--json` keeps
/// `tested_claude_code` as the newest, a string, and lists them all in `tested_claude_codes`.
#[test]
fn version_lines() {
    use factoryctl::commands::version::TESTED_CLAUDE_CODE;
    let all: Vec<&str> = TESTED_CLAUDE_CODE.iter().map(|t| t.version).collect();
    let out = bin().arg("version").output().unwrap();
    let line = String::from_utf8(out.stdout).unwrap();
    assert!(
        line.ends_with(&format!("; tested with Claude Code {})\n", all.join(", "))),
        "{line:?}"
    );
    let out = bin().args(["version", "--json"]).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["tested_claude_code"], all[all.len() - 1]);
    assert_eq!(v["tested_claude_codes"], serde_json::json!(all));
}

#[test]
fn version_json_has_formats() {
    let out = bin().args(["version", "--json"]).output().unwrap();
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["version"], "0.5.0");
    assert!(v["commit"].is_string() && v["date"].is_string());
    assert!(v["tested_claude_code"].is_string());
    assert_eq!(v["config_format"], 3);
    // The tool's own config, /etc/factoryctl/factoryctl.toml, has a format of its own (0.3.0, #94).
    assert_eq!(v["tool_config_format"], 1);
    assert_eq!(v["event_format"], 1);
}

#[test]
fn dash_v_equals_version() {
    let want = bin().arg("version").output().unwrap().stdout;
    for flag in ["-V", "--version"] {
        let out = bin().arg(flag).output().unwrap();
        assert!(out.status.success(), "{flag}");
        assert_eq!(out.stdout, want, "{flag}");
    }
}

#[test]
fn unknown_command_exits_2() {
    for args in [
        &["frobnicate"][..],
        &["stop", "frobnicate", "m39"],
        &["--bogus"],
    ] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn no_arguments_prints_help_and_exits_2() {
    let out = bin().output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn help_exits_0() {
    let out = bin().arg("--help").output().unwrap();
    assert!(out.status.success());
}

#[test]
fn stop_without_mode_exits_2() {
    for args in [
        &["stop"][..],
        &["stop", "m39"],
        &["grant"],
        &["accept"],
        &["stage"],
    ] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

/// 0.4.0, #114: `--after <area>` is an option of `stop session` and `stop area` only; `abort`,
/// `clear` and `status` refuse it, and it needs its area.
#[test]
fn stop_after_only_on_session_and_area() {
    for args in [
        &["stop", "abort", "m39", "--after", "14"][..],
        &["stop", "clear", "m39", "--after", "14"],
        &["stop", "status", "m39", "--after", "14"],
        &["stop", "area", "m39", "--after"],
    ] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    for mode in ["session", "area"] {
        let (ok, help) = help_of(&["stop".to_string(), mode.to_string()]);
        assert!(ok, "{mode}");
        assert!(help.contains("--after <AREA>"), "{mode}: {help}");
        // Parsed: the build is then looked for, and is not there (1, not 2).
        let out = bin()
            .args(["stop", mode, "no-such-build", "--after", "14"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{mode}");
    }
}

/// There is no `--yes`: every acceptance of a staged copy is confirmed at a terminal.
#[test]
fn accept_config_yes_is_a_usage_error() {
    let out = bin()
        .args(["accept", "config", "m39", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn grant_without_count_exits_2() {
    let out = bin()
        .args(["grant", "sessions", "m39", "03"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn unknown_build_exits_1_with_the_problem_on_stderr() {
    let out = bin()
        .args(["stop", "status", "no-such-build"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("no-such-build"), "{err}");
    assert!(!err.contains('\x1b'), "piped stderr has no colour");
}

#[test]
fn reading_commands_without_a_mode_exit_2() {
    for cmd in ["log", "watch"] {
        let out = bin().arg(cmd).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "row {cmd}");
    }
    for args in [["log", "show"], ["watch", "text"]] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "row {args:?}: the build is required"
        );
    }
}

#[test]
fn run_alone_prints_its_modes_and_exits_2() {
    let out = bin().arg("run").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8(out.stderr).unwrap();
    assert!(
        text.contains("background") && text.contains("foreground"),
        "{text}"
    );
}

#[test]
fn doctor_needs_a_build_and_hides_after_root() {
    let out = bin().arg("doctor").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let out = bin().args(["doctor", "--help"]).output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("after-root"), "{text}");
}

#[test]
fn info_json_runs() {
    let out = bin().args(["info", "--json"]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["factoryctl"]["version"], "0.5.0");
}

#[test]
fn info_unknown_build_exits_1() {
    let out = bin().args(["info", "no-such-build"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn init_alone_lists_its_subcommands() {
    let out = bin().arg("init").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let text =
        String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("config"), "got {text:?}");
    assert!(text.contains("units"), "got {text:?}");
    assert!(text.contains("credentials"), "got {text:?}");
    assert!(text.contains("settings"), "got {text:?}");
    assert!(text.contains("tool"), "got {text:?}");
    assert!(text.contains("checkouts"), "got {text:?}");
}

/// `init checkouts` (0.5.0, #143): its help says what it does and who runs it, and it takes
/// exactly one build.
#[test]
fn init_checkouts_help() {
    let (ok, help) = help_of(&["init".to_string(), "checkouts".to_string()]);
    assert!(ok);
    assert_eq!(
        help.lines().next().unwrap_or(""),
        "Clone the build's repositories as the build user with their deploy keys, and give the \
         driver user read access; run as root, at a terminal"
    );
    for args in [&["init", "checkouts"][..], &["init", "checkouts", "a", "b"]] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn init_config_alone_lists_its_modes() {
    let out = bin().args(["init", "config"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let text =
        String::from_utf8_lossy(&out.stderr).to_string() + &String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("file"), "got {text:?}");
    assert!(text.contains("ask"), "got {text:?}");
}

#[test]
fn init_config_file_as_non_root_says_sudo() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let out = bin()
        .args(["init", "config", "file", "m39", "/dev/null"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("run it with sudo"), "got {err:?}");
}

#[test]
fn init_config_file_refuses_a_bad_build_name() {
    let out = bin()
        .args(["init", "config", "file", "../x", "/dev/null"])
        .output()
        .unwrap();
    let code = out.status.code();
    assert!(code == Some(1) || code == Some(2), "got {code:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("build name"), "got {err:?}");
}

#[test]
fn init_units_as_non_root_says_sudo() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let out = bin().args(["init", "units", "m39"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("run it with sudo"), "got {err:?}");
    assert!(
        err.contains("/etc/systemd/system/factoryctl-session-m39.socket")
            && err.contains("factoryctl-session-m39@.service"),
        "got {err:?}"
    );
}

#[test]
fn init_credentials_as_non_root_says_sudo() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let out = bin().args(["init", "credentials", "m39"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("run it with sudo"), "got {err:?}");
    assert!(
        err.contains("/etc/factoryctl/credentials/m39"),
        "got {err:?}"
    );
}

#[test]
fn init_settings_as_non_root_says_sudo() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let out = bin().args(["init", "settings", "m39"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("run it with sudo"), "got {err:?}");
    assert!(
        err.contains("/etc/factoryctl/claude-code/m39/managed-settings.json"),
        "got {err:?}"
    );
}

/// `init tool` (0.3.0, #94): root only, with the run-as-root wording naming both files.
#[test]
fn init_tool_as_non_root_says_sudo() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let out = bin().args(["init", "tool"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("run it with sudo"), "got {err:?}");
    assert!(
        err.contains("/etc/factoryctl/factoryctl.toml")
            && err.contains("/etc/systemd/journald@factoryctl.conf"),
        "got {err:?}"
    );
}

/// `init tool` takes no build: one is a usage error.
#[test]
fn init_tool_takes_no_build() {
    let out = bin().args(["init", "tool", "m39"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let (ok, help) = help_of(&["init".to_string()]);
    assert!(ok);
    assert!(
        help.lines().any(|l| l.trim_start().starts_with("tool ")),
        "{help}"
    );
}

/// `init settings` takes exactly one build: none, or two, is a usage error.
#[test]
fn init_settings_takes_one_build() {
    for args in [
        &["init", "settings"][..],
        &["init", "settings", "m39", "m40"],
    ] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

/// The refusal is the rule, then the command to copy; nothing is read (no such build is said).
#[test]
fn add_as_non_root_gives_the_command_to_copy() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    for (args, name) in [
        (&["add", "area", "fctest", "13"][..], "add area"),
        (
            &["add", "plan", "fctest", "13", "docs/p.md"][..],
            "add plan",
        ),
        (
            &["add", "protected", "fctest", "spec/"][..],
            "add protected",
        ),
    ] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!(
                "factoryctl: error: {name} must be run as root: sudo factoryctl {}\n",
                args.join(" ")
            )
        );
    }
}

#[test]
fn add_usage_errors_exit_2_and_help_says_run_as_root() {
    for args in [
        &["add"][..],
        &["add", "area", "fctest"],
        &["add", "plan", "fctest", "13"],
        &["add", "protected", "fctest"],
        &["add", "protected", "fctest", "a", "b"],
    ] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    for mode in ["area", "plan", "protected"] {
        let (ok, help) = help_of(&["add".to_string(), mode.to_string()]);
        assert!(ok);
        let first = help.lines().next().unwrap_or("");
        assert!(first.ends_with("(run as root)"), "{help}");
    }
}

/// The command paths of docs/04's command table: `run background`, `init config file`, ...
fn documented_commands() -> Vec<Vec<String>> {
    let doc = include_str!("../docs/04-commands.md");
    let mut paths: Vec<Vec<String>> = Vec::new();
    for line in doc.lines() {
        let Some(rest) = line.strip_prefix("| `factoryctl ") else {
            continue;
        };
        let Some((cmd, _)) = rest.split_once('`') else {
            continue;
        };
        let words: Vec<String> = cmd
            .split_whitespace()
            .take_while(|w| !w.starts_with(['<', '[', '-']))
            .map(str::to_string)
            .collect();
        if !words.is_empty() && !paths.contains(&words) {
            paths.push(words);
        }
    }
    paths
}

fn help_of(path: &[String]) -> (bool, String) {
    let out = bin().args(path).arg("--help").output().unwrap();
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

/// Every command of docs/04's table is named in the help, and each one's `--help` exits 0.
/// `session` and `guard` are run by systemd and Claude Code, so their `--help` is refused on
/// purpose (it must never answer for them): the tool's help names them instead.
#[test]
fn help_names_every_command() {
    let commands = documented_commands();
    assert!(commands.len() >= 30, "the table was not read: {commands:?}");
    let (ok, top) = help_of(&[]);
    assert!(ok);
    for path in &commands {
        let name = path.join(" ");
        if path[0] == "session" || path[0] == "guard" {
            assert!(top.contains(&format!("`factoryctl {name}`")), "{name}");
            continue;
        }
        assert!(
            top.lines()
                .any(|l| l.trim_start().starts_with(&format!("{} ", path[0]))),
            "`{name}` is not in factoryctl --help:\n{top}"
        );
        if path.len() > 1 {
            let (ok, parent) = help_of(&path[..path.len() - 1]);
            assert!(ok, "{name}");
            assert!(
                parent.lines().any(|l| l
                    .trim_start()
                    .starts_with(&format!("{} ", path[path.len() - 1]))),
                "`{name}` is not in the help of its parent:\n{parent}"
            );
        }
        let (ok, help) = help_of(path);
        assert!(ok, "`factoryctl {name} --help` failed");
        assert!(help.contains("Usage: factoryctl"), "{name}: {help}");
    }
}

/// The exact words that end each command's first help line, saying who may run it.
fn who_may_run(name: &str) -> Option<&'static str> {
    const DRIVER: &str = "(run as the driver user)";
    Some(match name {
        "run background" | "run foreground" | "log show" | "log follow" | "watch text"
        | "watch raw" | "stop clear" | "stop status" | "stage config" | "grant sessions"
        | "grant wait" => DRIVER,
        "stop session" | "stop area" | "stop abort" => {
            "(run as the driver user; asks first when no driver is running)"
        }
        "accept config" => "(run as the driver user, at a terminal when a staged copy exists)",
        "accept comments" | "accept plan" | "delete logs unlisted" | "delete logs unneeded" => {
            "(run as the driver user, at a terminal, with no driver running)"
        }
        "init units" | "init credentials" | "init settings" | "add area" | "add plan"
        | "add protected" => "(run as root)",
        "init tool" => "(run as root, at a terminal)",
        "init config ask" | "init config file" | "init accounts" => "run as root",
        "init checkouts" => "run as root, at a terminal",
        "status" => "run as the driver user (the GitHub part needs only gh)",
        "rulings" => "run as the driver user (it needs only gh)",
        "events" => "run as the driver user",
        "doctor" => "run with sudo for the full check, or as the driver user for its part",
        "list" | "version" | "info" | "setup" | "runbook" | "accept claude-version" => {
            "anyone may run it"
        }
        _ => return None,
    })
}

/// Each command's help says who may run it, in the words of the table above, at the end of its
/// first line. A command the table does not know fails, so a new one must be added to it.
#[test]
fn help_names_who_may_run_each_command() {
    let mut checked = 0;
    for path in documented_commands() {
        if path[0] == "session" || path[0] == "guard" {
            continue;
        }
        let name = path.join(" ");
        let (_, help) = help_of(&path);
        let first = help.lines().next().unwrap_or("");
        match who_may_run(&name) {
            Some(who) => {
                assert!(
                    first.ends_with(who),
                    "`{name}` help should end its first line with {who:?}:\n{help}"
                );
                checked += 1;
            }
            // A command with modes is a heading: each mode's own help names who runs it.
            None => assert!(
                documented_commands()
                    .iter()
                    .any(|p| p.len() > path.len() && p[..path.len()] == path[..]),
                "`{name}` has no who-may-run phrase in the table:\n{help}"
            ),
        }
    }
    assert!(checked >= 28, "only {checked} commands were checked");
}

/// `accept plan`'s help says who may run it and what it needs; without its area it is a usage error.
#[test]
fn accept_plan_help_and_usage() {
    let words = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let (ok, help) = help_of(&words(&["accept", "plan"]));
    assert!(ok && help.contains("<BUILD> <AREA>"), "{help}");
    let first = help.lines().next().unwrap();
    assert!(
        first.ends_with(who_may_run("accept plan").unwrap()),
        "{first}"
    );
    let out = bin().args(["accept", "plan", "m39"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
}

/// `delete logs unlisted|unneeded <build>` (0.3.0, #94): the first three-word commands, each
/// taking exactly one build; `delete` and `delete logs` alone are usage errors.
#[test]
fn delete_logs_takes_one_build() {
    for args in [
        &["delete"][..],
        &["delete", "logs"],
        &["delete", "logs", "unlisted"],
        &["delete", "logs", "unneeded"],
        &["delete", "logs", "unlisted", "m39", "m40"],
        &["delete", "logs", "all", "m39"],
    ] {
        let out = bin().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    assert!(
        documented_commands()
            .iter()
            .any(|p| p == &["delete", "logs", "unlisted"] || p == &["delete", "logs", "unneeded"]),
        "docs/04's table has no delete logs"
    );
}

//! `setup` as a process. Relies on no such build being installed on the machine.

mod common;

use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_factoryctl"))
        .arg("setup")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn setup_without_build_exits_0() {
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.starts_with("factoryctl setup <build>: the one-time steps"),
        "{text}"
    );
}

#[test]
fn setup_unknown_build_exits_1() {
    let out = run(&["no-such-build-4c"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("/etc/factoryctl/builds/no-such-build-4c.toml"),
        "{err}"
    );
    assert!(
        err.contains("Run factoryctl setup without a build"),
        "{err}"
    );
}

#[test]
fn setup_bad_name_exits_1() {
    assert_eq!(run(&["../x"]).status.code(), Some(1));
}

#[test]
fn setup_extra_arg_exits_2() {
    assert_eq!(run(&["a", "b"]).status.code(), Some(2));
}

#[test]
fn setup_without_build_lists_all_titles() {
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    let titles = [
        "factoryctl itself",
        "The build's config",
        "The accounts",
        "The admin's sudo",
        "SSH",
        "Git ignores bare repositories",
        "Claude Code, from Anthropic's apt package",
        "The credentials: tokens and keys",
        "The checkouts, and the driver user's read access",
        "The managed settings",
        "The session units",
        "factoryctl's own settings, and its journal",
        "Caches and toolchains, root-owned",
        "The template, and its first baseline",
        "GitHub: <owner>/<repo>",
        "Notifications",
        "The runbook",
        "The full check, then the first run",
    ];
    let mut lines = text.lines();
    for (i, title) in titles.iter().enumerate() {
        let want = format!("{}. {title}", i + 1);
        assert!(lines.any(|l| l == want), "{want}");
    }
}

/// The rulesets are printed as commands, each here-document ended at the first column so that a
/// pasted block ends (#146).
#[test]
fn setup_prints_the_ruleset_commands() {
    let out = run(&[]);
    let text = String::from_utf8(out.stdout).unwrap();
    let posts = text
        .lines()
        .filter(|l| {
            l.trim_start() == "gh api -X POST repos/<owner>/<repo>/rulesets --input - <<'EOF'"
        })
        .count();
    assert_eq!(posts, 3, "{text}");
    assert_eq!(text.lines().filter(|l| *l == "EOF").count(), 3, "{text}");
}

/// The deploy keys moved to the config (0.5.0): the same ones, in the same order.
#[test]
fn deploy_keys_order_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build_declared(tmp.path());
    let values = factoryctl::setup::Values::from_config(&cfg);
    assert_eq!(values.deploy_keys, factoryctl::config::deploy_keys(&cfg));
    let aliases: Vec<&str> = values
        .deploy_keys
        .iter()
        .map(|k| k.alias.as_str())
        .collect();
    assert_eq!(
        aliases,
        ["blazor", "agents", "package-format", "provenance"]
    );
}

/// Step 9 is one command (0.5.0, #143): `init checkouts`, no clone, key or ACL line of its own.
#[test]
fn checkouts_step_is_one_command() {
    let out = run(&[]);
    let text = String::from_utf8(out.stdout).unwrap();
    let step: Vec<&str> = text
        .lines()
        .skip_while(|l| *l != "9. The checkouts, and the driver user's read access")
        .take_while(|l| !l.starts_with("10. "))
        .collect();
    assert!(!step.is_empty(), "{text}");
    let commands: Vec<&str> = step
        .iter()
        .filter(|l| l.starts_with("      "))
        .map(|l| l.trim())
        .collect();
    assert_eq!(
        commands,
        ["sudo factoryctl init checkouts <build>"],
        "{step:?}"
    );
    let all = step.join("\n");
    assert!(
        all.contains("never trusts a host key on first use"),
        "{all}"
    );
    assert!(
        all.contains("checkout, checkout paths, checkout branch, remote, tamper."),
        "{all}"
    );
    for gone in ["git clone", "setfacl", "known_hosts", "mktemp"] {
        assert!(!all.contains(gone), "{gone}: {all}");
    }
}

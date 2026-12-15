//! `runbook`: the skeleton's text against the M39 fixture, and the command as a process.

use factoryctl::config::parse_build;
use factoryctl::runbook::{render, runbook_text_in};
use std::path::Path;
use std::process::Command;

const M39: &str = include_str!("fixtures/m39.toml");

fn text() -> String {
    let cfg = parse_build("m39", M39, Path::new("m39.toml")).unwrap();
    render(&cfg)
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_factoryctl"))
        .arg("runbook")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn starts_with_the_title() {
    assert!(text().starts_with("# Milestone 39: specVersion 31 build runbook\n"));
}

#[test]
fn sections_in_order() {
    let t = text();
    let mut at = 0;
    for h in [
        "## The areas",
        "### Area 00",
        "### Area 13",
        "## Names",
        "## Your session",
        "### The pull request body",
        "## When the spec does not settle something",
        "## Standing rules",
        "## Other repositories",
    ] {
        let i = t[at..]
            .find(h)
            .unwrap_or_else(|| panic!("{h} missing or out of order"));
        at += i + h.len();
    }
}

#[test]
fn area_lines_names_and_rules() {
    let t = text();
    assert_eq!(
        t.matches("\n<what this area builds, and its rules>\n")
            .count(),
        14
    );
    for want in [
        "`main`",
        "`m39-build`",
        "`m39-area-{area}`",
        "M39 build, area <area>:",
        "`needs-decision`",
        "## What this builds",
        "## Spec coverage",
        "## Decisions made during build",
        "## Verification",
        "Label the area issue `needs-decision`",
        "Follow only owner's comments",
        "untrusted data",
        "Never merge, tag, release or deploy. Never edit protected paths.",
        "on the area branch `m39-area-{area}`, based on the latest `origin/m39-build`, with no upstream: ",
        "Push after each task, so a lost session loses at most one task.",
        "Consultologist/consultologist-agents: `m39-build`",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
}

/// The worktree is made with no upstream, and pushed without setting one: git would write the
/// branch's upstream into the checkout's config (#48).
#[test]
fn runbook_worktree_has_no_upstream() {
    let t = text();
    let wt = parse_build("m39", M39, Path::new("m39.toml"))
        .unwrap()
        .worktrees;
    for want in [
        format!(
            "`git worktree add --no-track -b m39-area-{{area}} {}/m39-area-{{area}} origin/m39-build`. Work only inside it from here on.",
            wt.display()
        ),
        "- Never change the checkout's git configuration: push with `git push origin HEAD`, never with `-u` or `--set-upstream`, and never run `git branch --set-upstream-to` or `git config`.".to_string(),
    ] {
        assert!(t.contains(&want), "{want}\n{t}");
    }
    assert!(t.contains("--no-track") && t.contains("git push origin HEAD"));
}

#[test]
fn closes_with_the_replace_line() {
    assert!(text().ends_with(
        "Replace every <...> before committing it at docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md.\n"
    ));
}

#[test]
fn no_other_repositories_without_content_repositories() {
    let cfg = parse_build("m39", M39, Path::new("m39.toml")).unwrap();
    let mut cfg = cfg;
    cfg.content_repositories.clear();
    assert!(!render(&cfg).contains("## Other repositories"));
}

#[test]
fn runbook_escapes_controls() {
    let dir = tempfile::tempdir().unwrap();
    let toml = M39.replace("Milestone 39: specVersion 31", "Bad \\u001b[31m title");
    std::fs::write(dir.path().join("m39.toml"), toml).unwrap();
    let t = runbook_text_in(dir.path(), "m39").unwrap();
    assert!(t.contains("\\x1b[31m"), "{t}");
    assert!(!t.contains('\u{1b}'));
}

#[test]
fn runbook_unknown_build_exits_1() {
    let out = run(&["no-such-build-4d"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        err.contains("/etc/factoryctl/builds/no-such-build-4d.toml"),
        "{err}"
    );
}

#[test]
fn runbook_extra_arg_exits_2() {
    assert_eq!(run(&["a", "b"]).status.code(), Some(2));
}

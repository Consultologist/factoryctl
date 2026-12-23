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

/// The M39 fixture with `issues_by` and `plans_by` as given ("session" or "owner").
fn with(issues_by: &str, plans_by: &str) -> String {
    let cfg = M39
        .replace(
            "issues_by = \"session\"",
            &format!("issues_by = \"{issues_by}\""),
        )
        .replace(
            "plans_by = \"session\"\n",
            &if plans_by == "owner" {
                "plans_by = \"owner\"\nstop_on_plan_change = false\n\n[areas.plans]\n".to_string()
            } else {
                "plans_by = \"session\"\n".to_string()
            },
        );
    let cfg = parse_build("m39", &cfg, Path::new("m39.toml")).unwrap();
    render(&cfg)
}

/// With both settings at "session" the skeleton is 0.2.2's, byte for byte.
#[test]
fn sessions_that_plan_and_file_get_the_same_skeleton() {
    assert_eq!(
        with("session", "session"),
        include_str!("fixtures/runbook-m39.md")
    );
}

/// With `plans_by = "owner"` the planning step carries out the plan given, and the receipt is posted
/// at the end of every session (R24): a runbook ranks above the prompt.
#[test]
fn approved_plans_are_carried_out_and_every_session_posts_its_receipt() {
    let t = with("session", "owner");
    for want in [
        "4. **Carry out the plan you were given.** Your prompt hands you the plan owner approved for \
         this area, in full, and names its file in the checkout. Never change that file, and write \
         no plan of your own. If the prompt says the plan was replaced since an earlier session, \
         compare the branch's work with it and correct it. Build it task by task, and push after \
         each task, so a lost session loses at most one task.\n5. **Verify**",
        "- **A ruling by owner differs from the approved plan:** follow the ruling, and name the \
         difference under *Decisions made during build* in the pull request. A ruling that \
         conflicts with the standing rules, the guard or another ruling is a **block**.\n",
        "- Never edit or delete a comment of owner's: the driver stops the build when anyone else \
         changes one. At the end of every session, as its last step, post the receipt line your \
         prompt gives (`factoryctl receipt: ...`) on the area issue, whether or not owner has \
         commented.\n",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    for gone in [
        "**Plan** the area",
        "**Build** the plan",
        "never post one otherwise",
    ] {
        assert!(!t.contains(gone), "{gone}\n{t}");
    }
    // The issues are still the session's to file.
    assert!(t.contains("2. **File the issues**"), "{t}");
}

/// With `issues_by = "owner"` the step that files the issues goes, and the steps after it move up.
#[test]
fn issues_filed_by_the_owner_are_not_filed_again() {
    let t = with("owner", "session");
    assert!(!t.contains("File the issues"), "{t}");
    assert!(!t.contains("Create the labels"), "{t}");
    for want in [
        "1. **Orient.**",
        "\n2. **Make the worktree**",
        "\n3. **Plan** the area",
        "\n4. **Build** the plan.",
        "\n5. **Verify**",
        "\n6. **Open the pull request**",
        "never post one otherwise",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    assert!(!t.contains("\n7. "), "{t}");

    let t = with("owner", "owner");
    for want in [
        "\n2. **Make the worktree**",
        "\n3. **Carry out the plan you were given.**",
        "\n4. **Verify**",
        "\n5. **Open the pull request**",
    ] {
        assert!(t.contains(want), "{want}\n{t}");
    }
    assert!(!t.contains("\n6. "), "{t}");
    // Without approved plans there is nothing to differ from.
    assert!(!with("owner", "session").contains("differs from the approved plan"));
}

/// Both refusals on the server test (#127): the guard reads a command as text, so a body goes in a
/// file, and the template holds no `->` (its `>` reads as a redirect).
#[test]
fn pr_body_is_passed_from_a_file() {
    let t = text();
    let step = t
        .lines()
        .find(|l| l.contains("**Open the pull request**"))
        .unwrap();
    for want in [
        "Write tool",
        "gh pr create --body-file <file>",
        "gh issue comment --body-file",
    ] {
        assert!(step.contains(want), "{want}\n{step}");
    }
    let body = t.split("```markdown\n").nth(1).unwrap();
    let body = body.split("```").next().unwrap();
    assert!(!body.contains("->"), "{body}");
}

//! The gate's table: every rule of docs/06 layer 3, in order, as a pure decision.

mod common;

use factoryctl::config::BuildConfig;
use factoryctl::events::{OwnerReason as O, WaitReason as W};
use factoryctl::gate::{GateFacts, GateStep, PlanRead, Rulings, decide};
use factoryctl::github::area::{AreaIssue, CheckRun, PrDetail};
use factoryctl::protected::Protected;
use factoryctl::tamper::Tree;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn pr() -> PrDetail {
    PrDetail {
        number: 12,
        draft: false,
        head_sha: HEAD.to_string(),
        labels: vec!["m39-area".to_string()],
        changed_files: 2,
        base: "m39-integration".to_string(),
        head_ref: "m39/area-03".to_string(),
    }
}

/// The area's issue, #5.
fn issue() -> AreaIssue {
    AreaIssue {
        number: 5,
        labels: vec!["m39-area".to_string()],
        open: true,
        author: None,
    }
}

/// One changed path.
fn file(name: &str) -> String {
    name.to_string()
}

/// A rename, as the two trees show it: the old path and the new one.
fn renamed(from: &str, to: &str) -> Vec<String> {
    vec![from.to_string(), to.to_string()]
}

fn run(id: u64, name: &str, status: &str, conclusion: Option<&str>) -> CheckRun {
    CheckRun {
        id,
        name: name.to_string(),
        status: status.to_string(),
        conclusion: conclusion.map(str::to_string),
    }
}

fn done(id: u64, name: &str, conclusion: &str) -> CheckRun {
    run(id, name, "completed", Some(conclusion))
}

/// A PR that passes every rule: two ordinary changed paths, `test` and `lint` green.
fn good() -> GateFacts {
    GateFacts {
        pr: Some(pr()),
        changed: vec![file("src/a.rs"), file("src/b.rs")],
        head_tree: Tree::new(),
        listed_files: 2,
        runs: vec![done(1, "test", "success"), done(2, "lint", "success")],
        runs_total: 2,
        rulings: Rulings::Read,
        issue: Some(issue()),
        plan: PlanRead::Yes,
        expected_base: "m39-integration".to_string(),
        expected_head: "m39/area-03".to_string(),
    }
}

#[derive(Debug)]
enum Want {
    Merge,
    Wait,
    NotYet(W),
    Owner(O),
}

struct Row {
    name: &'static str,
    facts: GateFacts,
    want: Want,
    reason: &'static str,
}

fn row(
    name: &'static str,
    want: Want,
    reason: &'static str,
    edit: impl FnOnce(&mut GateFacts),
) -> Row {
    let mut facts = good();
    edit(&mut facts);
    Row {
        name,
        facts,
        want,
        reason,
    }
}

fn with_pr(edit: impl FnOnce(&mut PrDetail)) -> impl FnOnce(&mut GateFacts) {
    move |f: &mut GateFacts| {
        if let Some(p) = f.pr.as_mut() {
            edit(p);
        }
    }
}

fn rows() -> Vec<Row> {
    vec![
        row("no_pr", Want::NotYet(W::NoPr), "no open PR", |f| {
            f.pr = None
        }),
        row(
            "retargeted_base_needs_owner",
            Want::Owner(O::WrongBranches),
            "PR #12 is from m39/area-03 into main, expected from m39/area-03 into m39-integration",
            with_pr(|p| p.base = "main".to_string()),
        ),
        row(
            "wrong_head_needs_owner",
            Want::Owner(O::WrongBranches),
            "PR #12 is from m39/area-04 into m39-integration, expected from m39/area-03 into m39-integration",
            with_pr(|p| p.head_ref = "m39/area-04".to_string()),
        ),
        row(
            "order_retargeted_before_draft",
            Want::Owner(O::WrongBranches),
            "into main",
            with_pr(|p| {
                p.base = "main".to_string();
                p.draft = true;
            }),
        ),
        row(
            "draft",
            Want::NotYet(W::Draft),
            "PR #12 is still a draft",
            with_pr(|p| p.draft = true),
        ),
        row(
            "needs_decision_label",
            Want::Owner(O::NeedsDecision),
            "PR #12 is labelled needs-decision",
            with_pr(|p| p.labels.push("needs-decision".to_string())),
        ),
        // GitHub's label names are case-insensitive: a hand-made `Needs-Decision` still holds
        // the merge (final review, item 2).
        row(
            "needs_decision_label_any_case",
            Want::Owner(O::NeedsDecision),
            "PR #12 is labelled needs-decision",
            with_pr(|p| p.labels.push("Needs-Decision".to_string())),
        ),
        row(
            "short_file_list",
            Want::Owner(O::ShortFileList),
            "PR #12 lists 2 of 3001 files",
            with_pr(|p| p.changed_files = 3001),
        ),
        row(
            "protected_file",
            Want::Owner(O::ProtectedPath),
            "PR #12 changes protected paths: .github/workflows/ci.yml",
            |f| f.changed[1] = file(".github/workflows/ci.yml"),
        ),
        row(
            "protected_paths_all_named",
            Want::Owner(O::ProtectedPath),
            "PR #12 changes protected paths: CLAUDE.md, docs/AGENTS.md",
            |f| f.changed = vec![file("CLAUDE.md"), file("docs/AGENTS.md")],
        ),
        row(
            "renamed_from_protected",
            Want::Owner(O::ProtectedPath),
            ".github/x",
            |f| f.changed = renamed(".github/x", "src/x"),
        ),
        row(
            "renamed_to_protected",
            Want::Owner(O::ProtectedPath),
            "src/.claude/settings.json",
            |f| f.changed = renamed("src/settings.json", "src/.claude/settings.json"),
        ),
        row(
            "protected_path_with_space",
            Want::Owner(O::ProtectedPath),
            "PR #12 changes protected paths: .github/a b.yml",
            |f| f.changed[1] = file(".github/a b.yml"),
        ),
        row(
            "unjudgeable_path_is_protected",
            Want::Owner(O::ProtectedPath),
            "../x",
            |f| f.changed[1] = file("../x"),
        ),
        row(
            "unjudgeable_previous_path_is_protected",
            Want::Owner(O::ProtectedPath),
            "/etc/x",
            |f| f.changed = renamed("/etc/x", "src/x"),
        ),
        row(
            "empty_path_is_protected",
            Want::Owner(O::ProtectedPath),
            "PR #12 changes protected paths: \"\"",
            |f| f.changed[1] = file(""),
        ),
        row(
            "no_runs_waits",
            Want::Wait,
            "no check runs on PR #12",
            |f| {
                f.runs.clear();
                f.runs_total = 0;
            },
        ),
        row(
            "runs_incomplete_waits",
            Want::Wait,
            "PR #12 lists 2 of 3 check runs",
            |f| f.runs_total = 3,
        ),
        // A run created while the pages are read can shift them: one run is listed twice and
        // another not at all, though the count still matches. Distinct ids must match the total.
        row(
            "run_listed_twice_waits",
            Want::Wait,
            "PR #12 lists 2 distinct of 3 check runs",
            |f| {
                let dup = f.runs[0].clone();
                f.runs.push(dup);
                f.runs_total = 3;
            },
        ),
        row(
            "more_distinct_runs_than_total_waits",
            Want::Wait,
            "PR #12 lists 3 distinct of 2 check runs",
            |f| f.runs.push(run(3, "lint", "completed", Some("success"))),
        ),
        row(
            "no_runs_listed_of_some_waits",
            Want::Wait,
            "PR #12 lists 0 of 2 check runs",
            |f| f.runs.clear(),
        ),
        row("pending_waits", Want::Wait, "lint", |f| {
            f.runs[1] = run(2, "lint", "in_progress", None)
        }),
        row("queued_rerun_waits", Want::Wait, "test", |f| {
            f.runs.push(run(3, "test", "queued", None));
            f.runs_total = 3;
        }),
        row("required_absent_waits", Want::Wait, "test", |f| {
            f.runs = vec![done(2, "lint", "success")];
            f.runs_total = 1;
        }),
        row(
            "required_skipped_not_yet",
            Want::NotYet(W::ChecksFailed),
            "test=skipped",
            |f| f.runs[0] = done(1, "test", "skipped"),
        ),
        row(
            "required_neutral_not_yet",
            Want::NotYet(W::ChecksFailed),
            "test=neutral",
            |f| f.runs[0] = done(1, "test", "neutral"),
        ),
        row(
            "required_failure_not_yet",
            Want::NotYet(W::ChecksFailed),
            "test=failure",
            |f| f.runs[0] = done(1, "test", "failure"),
        ),
        row(
            "required_no_conclusion_not_yet",
            Want::NotYet(W::ChecksFailed),
            "test",
            |f| f.runs[0] = run(1, "test", "completed", None),
        ),
        row("other_skipped_merges", Want::Merge, HEAD, |f| {
            f.runs[1] = done(2, "lint", "skipped")
        }),
        row("other_neutral_merges", Want::Merge, HEAD, |f| {
            f.runs[1] = done(2, "lint", "neutral")
        }),
        row(
            "other_failure_not_yet",
            Want::NotYet(W::ChecksFailed),
            "lint=failure",
            |f| f.runs[1] = done(2, "lint", "failure"),
        ),
        row(
            "other_no_conclusion_not_yet",
            Want::NotYet(W::ChecksFailed),
            "lint",
            |f| f.runs[1] = run(2, "lint", "completed", None),
        ),
        // Every run counts, as in M39: a later success does not hide an earlier failure.
        row(
            "two_runs_one_failed_not_yet",
            Want::NotYet(W::ChecksFailed),
            "test=failure",
            |f| {
                f.runs = vec![
                    done(1, "test", "failure"),
                    done(2, "test", "success"),
                    done(3, "lint", "success"),
                ];
                f.runs_total = 3;
            },
        ),
        row(
            "two_runs_one_failed_any_order_not_yet",
            Want::NotYet(W::ChecksFailed),
            "test=failure",
            |f| {
                f.runs = vec![
                    done(3, "lint", "success"),
                    done(2, "test", "success"),
                    done(1, "test", "failure"),
                ];
                f.runs_total = 3;
            },
        ),
        row(
            "other_two_runs_one_failed_not_yet",
            Want::NotYet(W::ChecksFailed),
            "lint=failure",
            |f| {
                f.runs.push(done(3, "lint", "failure"));
                f.runs_total = 3;
            },
        ),
        row(
            "older_run_pending_waits",
            Want::Wait,
            "test=in_progress",
            |f| {
                f.runs.push(run(0, "test", "in_progress", None));
                f.runs_total = 3;
            },
        ),
        row(
            "rerun_newer_failure",
            Want::NotYet(W::ChecksFailed),
            "test=failure",
            |f| {
                f.runs = vec![
                    done(1, "test", "success"),
                    done(2, "test", "failure"),
                    done(3, "lint", "success"),
                ];
                f.runs_total = 3;
            },
        ),
        row(
            "unread_ruling_not_yet",
            Want::NotYet(W::RulingUnread),
            "comments 11, 12 on the area's issue are not read by a finished session",
            |f| f.rulings = Rulings::Unread(vec![11, 12]),
        ),
        row(
            "unread_plan_not_yet",
            Want::NotYet(W::PlanUnread),
            "the plan is not read",
            |f| f.plan = PlanRead::No("the plan is not read".into()),
        ),
        row(
            "unread_plan_after_red_checks",
            Want::NotYet(W::ChecksFailed),
            "test=failure",
            |f| {
                f.plan = PlanRead::No("the plan is not read".into());
                f.runs = vec![done(1, "test", "failure"), done(2, "lint", "success")];
            },
        ),
        row(
            "unknown_plan_stops",
            Want::Owner(O::Config),
            "plans.json",
            |f| f.plan = PlanRead::Unknown("plans.json: cut".into()),
        ),
        row(
            "comments_changed_stops",
            Want::Owner(O::CommentsChanged),
            "comment 11 was edited by bot",
            |f| {
                f.rulings = Rulings::Changed {
                    detail: "comment 11 was edited by bot".into(),
                    rereads: false,
                }
            },
        ),
        row(
            "issue_ambiguous_stops",
            Want::Owner(O::IssueAmbiguous),
            "#5, #9",
            |f| f.rulings = Rulings::Ambiguous("issues #5, #9 all match".into()),
        ),
        row(
            "order_changed_before_draft_and_checks",
            Want::Owner(O::CommentsChanged),
            "gone",
            |f| {
                f.rulings = Rulings::Changed {
                    detail: "comment 11 is gone".into(),
                    rereads: true,
                };
                f.runs.clear();
                if let Some(p) = f.pr.as_mut() {
                    p.draft = true;
                }
            },
        ),
        row(
            "order_branches_before_changed",
            Want::Owner(O::WrongBranches),
            "expected",
            |f| {
                f.rulings = Rulings::Ambiguous("issues #5, #9 all match".into());
                if let Some(p) = f.pr.as_mut() {
                    p.base = "main".into();
                }
            },
        ),
        row("all_good_merges", Want::Merge, HEAD, |_| {}),
        row(
            "order_draft_before_label",
            Want::NotYet(W::Draft),
            "draft",
            with_pr(|p| {
                p.draft = true;
                p.labels.push("needs-decision".to_string());
            }),
        ),
        row(
            "needs_decision_issue_label",
            Want::Owner(O::NeedsDecision),
            "issue #5 is labelled needs-decision",
            |f| {
                f.issue
                    .iter_mut()
                    .for_each(|i| i.labels.push("needs-decision".to_string()))
            },
        ),
        row(
            "needs_decision_issue_label_any_case",
            Want::Owner(O::NeedsDecision),
            "issue #5 is labelled needs-decision",
            |f| {
                f.issue
                    .iter_mut()
                    .for_each(|i| i.labels.push("NEEDS-DECISION".to_string()))
            },
        ),
        row("no_issue_merges", Want::Merge, HEAD, |f| f.issue = None),
        row(
            "order_draft_before_issue_label",
            Want::NotYet(W::Draft),
            "draft",
            |f| {
                f.issue
                    .iter_mut()
                    .for_each(|i| i.labels.push("needs-decision".to_string()));
                if let Some(p) = f.pr.as_mut() {
                    p.draft = true;
                }
            },
        ),
        row(
            "order_issue_label_before_protected",
            Want::Owner(O::NeedsDecision),
            "issue #5",
            |f| {
                f.changed[1] = file(".github/x");
                f.issue
                    .iter_mut()
                    .for_each(|i| i.labels.push("needs-decision".to_string()));
            },
        ),
        row(
            "order_label_before_protected",
            Want::Owner(O::NeedsDecision),
            "needs-decision",
            |f| {
                f.changed[1] = file(".github/x");
                if let Some(p) = f.pr.as_mut() {
                    p.labels.push("needs-decision".to_string());
                }
            },
        ),
        row(
            "order_protected_before_checks",
            Want::Owner(O::ProtectedPath),
            ".github/x",
            |f| {
                f.changed[1] = file(".github/x");
                f.runs.clear();
            },
        ),
        row("order_wait_before_red", Want::Wait, "lint", |f| {
            f.runs = vec![done(1, "test", "failure"), run(2, "lint", "queued", None)];
        }),
        row(
            "order_red_before_ruling",
            Want::NotYet(W::ChecksFailed),
            "test=failure",
            |f| {
                f.runs[0] = done(1, "test", "failure");
                f.rulings = Rulings::Unread(vec![11]);
            },
        ),
    ]
}

fn m39() -> (BuildConfig, Protected) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let protected = Protected::for_build(&cfg).unwrap();
    (cfg, protected)
}

#[test]
fn decide_table() {
    let (cfg, protected) = m39();
    let mut failures = Vec::new();
    for r in rows() {
        let got = decide(&r.facts, &cfg.gate, &cfg.labels, &protected);
        let (ok, text) = match (&r.want, &got) {
            (Want::Merge, GateStep::Merge { pr, sha }) => (*pr == 12 && sha == HEAD, sha.clone()),
            (Want::Wait, GateStep::WaitForChecks(s)) => (true, s.clone()),
            (Want::NotYet(w), GateStep::NotYet(r, s)) => (w == r, s.clone()),
            (Want::Owner(w), GateStep::NeedsOwner(r, s)) => (w == r, s.clone()),
            _ => (false, String::new()),
        };
        if !ok || !text.contains(r.reason) {
            failures.push(format!(
                "{}: want {:?} containing {:?}, got {:?}",
                r.name, r.want, r.reason, got
            ));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn empty_required_checks_never_merges() {
    let (mut cfg, protected) = m39();
    cfg.gate.required_checks.clear();
    let got = decide(&good(), &cfg.gate, &cfg.labels, &protected);
    assert!(
        matches!(&got, GateStep::NeedsOwner(O::Config, r) if r.contains("no required checks are configured")),
        "got {got:?}"
    );
}

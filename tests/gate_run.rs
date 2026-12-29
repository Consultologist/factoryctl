//! The gate run through `FakeGh` and a fake clock: gathering, waiting for checks, merging exactly
//! the checked head, and never merging on doubt.

mod common;

use std::cell::{Cell, RefCell};
use std::time::Duration;

use factoryctl::config::{BuildConfig, MergeMethod};
use factoryctl::events::{OwnerReason, WaitReason};
use factoryctl::gate::run::{Clock, GateOutcome, run_gate};
use factoryctl::github::fake::{FakeGh, comment, comments_answer, edited, first_page};
use factoryctl::github::{GhError, Method, parse_time};
use factoryctl::protected::Protected;
use factoryctl::state::StatePaths;
use factoryctl::state::comments::{AreaRecord, Known};
use serde_json::{Value, json};
use time::OffsetDateTime;

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const HEAD2: &str = "89abcdef0123456789abcdef0123456789abcdef";
const AREA: &str = "03";
const ISSUE: u64 = 5;

/// A clock whose `sleep` advances `now` and is logged.
struct FakeClock {
    now: Cell<OffsetDateTime>,
    sleeps: RefCell<Vec<Duration>>,
}

impl FakeClock {
    fn new() -> FakeClock {
        FakeClock {
            now: Cell::new(parse_time("2026-11-20T12:00:00Z").unwrap()),
            sleeps: RefCell::new(Vec::new()),
        }
    }

    fn sleeps(&self) -> Vec<Duration> {
        self.sleeps.borrow().clone()
    }
}

impl Clock for FakeClock {
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn now(&self) -> OffsetDateTime {
        self.now.get()
    }

    fn sleep(&self, d: Duration) {
        self.sleeps.borrow_mut().push(d);
        let step = time::Duration::try_from(d).unwrap();
        self.now.set(self.now.get() + step);
    }
}

fn m39() -> (tempfile::TempDir, BuildConfig, Protected) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let protected = Protected::for_build(&cfg).unwrap();
    (tmp, cfg, protected)
}

fn pulls_path(cfg: &BuildConfig) -> String {
    format!(
        "{R}/pulls?state=open&base={}&head=Consultologist%3Am39-area-03&per_page=100&page=1",
        cfg.integration_branch
    )
}

const DETAIL: &str = "repos/Consultologist/Consultologist-Blazor/pulls/12";
const MERGE: &str = "repos/Consultologist/Consultologist-Blazor/pulls/12/merge";
const ISSUES: &str = "repos/Consultologist/Consultologist-Blazor/issues?labels=m39-area&state=all&per_page=100&page=1";

/// Area 03's issue, #5.
fn issue(n: u64, open: bool) -> Value {
    json!({"number": n, "title": "M39 build, area 03: the thing", "labels": [{"name": "m39-area"}],
           "state": if open { "open" } else { "closed" }})
}

/// What the driver knows: issue #5, with the owner's comment 11 read.
fn record() -> AreaRecord {
    AreaRecord {
        issue: Some(ISSUE),
        comments: vec![Known {
            id: 11,
            body: "ruling".into(),
            last_edited_at: None,
            edits: vec![],
            read: true,
        }],
        accepted_deletions: vec![],
    }
}

/// The owner's comment 11, as recorded.
fn ruling() -> Value {
    comment(11, Some("owner"), "ruling")
}

fn runs_path(sha: &str) -> String {
    format!("{R}/commits/{sha}/check-runs?per_page=100&page=1")
}

fn detail(cfg: &BuildConfig, sha: &str) -> Value {
    json!({
        "number": 12,
        "draft": false,
        "head": {"sha": sha, "ref": "m39-area-03"},
        "base": {"ref": cfg.integration_branch},
        "labels": [{"name": "m39-area"}]
    })
}

fn runs(status: &str, conclusion: Option<&str>) -> Value {
    json!({"total_count": 1, "check_runs": [
        {"id": 1, "name": "test", "status": status, "conclusion": conclusion}
    ]})
}

fn green() -> Value {
    runs("completed", Some("success"))
}

fn pending() -> Value {
    runs("in_progress", None)
}

fn merged() -> Value {
    json!({"sha": "merge-commit", "merged": true, "message": "Pull Request successfully merged"})
}

type Answer = Result<Value, GhError>;

/// The comparison the gate reads for the merge base of `head` and the integration branch's newest
/// commit (0.5.0, #83).
fn gather_compare(head: &str) -> String {
    format!(
        "{R}/compare/{}...{head}?per_page=1",
        common::pins::INTEGRATION_HEAD
    )
}

/// What FakeGh answers, path by path; answers for one path are served in order, the last repeats.
struct Script {
    prs: Answer,
    details: Vec<Answer>,
    /// The comparison of the integration branch's newest commit with `HEAD`, which names the
    /// merge base whose tree the gate compares with the head's (0.5.0, #83).
    merge_base: Answer,
    runs: Vec<(String, Answer)>,
    issues: Vec<Answer>,
    comments: Vec<Answer>,
    merge: Vec<Answer>,
}

impl Script {
    /// A PR that passes every rule, checks green, merge succeeds.
    fn good(cfg: &BuildConfig) -> Script {
        Script {
            prs: Ok(json!([{"number": 12}])),
            details: vec![Ok(detail(cfg, HEAD))],
            merge_base: Ok(json!({"merge_base_commit": {"sha": PIN_BASE}})),
            runs: vec![(runs_path(HEAD), Ok(green()))],
            issues: vec![Ok(json!([issue(ISSUE, true)]))],
            comments: vec![Ok(comments_answer(vec![ruling()], vec![]))],
            merge: vec![Ok(merged())],
        }
    }

    /// The script, with no submodule at either head nor at its merge base.
    fn fake(self, cfg: &BuildConfig) -> FakeGh {
        let mut gh = self.bare(cfg);
        common::pins::no_pins(&mut gh, cfg, HEAD);
        common::pins::no_pins(&mut gh, cfg, HEAD2);
        gh
    }

    /// The script, without the pins' check's answers; each head's commits are one, the head
    /// itself, on the pins' merge base.
    fn bare(self, cfg: &BuildConfig) -> FakeGh {
        let mut gh = self.bare_after(cfg, FakeGh::new());
        common::commits::one_commit(&mut gh, cfg, HEAD);
        common::commits::one_commit(&mut gh, cfg, HEAD2);
        gh
    }

    /// The script, added to `gh` after what it holds, without the pins' check's answers nor a list
    /// of commits: only the integration branch's newest commit, which the commits' check reads.
    fn bare_after(self, cfg: &BuildConfig, gh: FakeGh) -> FakeGh {
        let mut gh = gh;
        branch_at(
            &mut gh,
            &cfg.repository,
            &cfg.integration_branch,
            common::pins::INTEGRATION_HEAD,
        );
        gh.on(Method::Get, &pulls_path(cfg), self.prs);
        for d in self.details {
            gh.on(Method::Get, DETAIL, d);
        }
        gh.on(Method::Get, &gather_compare(HEAD), self.merge_base);
        gh.on(
            Method::Get,
            &gather_compare(HEAD2),
            Ok(json!({"merge_base_commit": {"sha": PIN_BASE}})),
        );
        for (path, r) in self.runs {
            gh.on(Method::Get, &path, r);
        }
        for i in self.issues {
            gh.on(Method::Get, ISSUES, i);
        }
        for c in self.comments {
            gh.on_comments(&first_page(ISSUE), c);
        }
        for m in self.merge {
            gh.on(Method::Put, MERGE, m);
        }
        gh
    }
}

fn good(cfg: &BuildConfig) -> FakeGh {
    Script::good(cfg).fake(cfg)
}

fn puts(gh: &FakeGh) -> Vec<Vec<(String, String)>> {
    gh.calls()
        .into_iter()
        .filter(|(m, p, _)| *m == Method::Put && p == MERGE)
        .map(|(_, _, f)| f)
        .collect()
}

fn fields(method: &str, sha: &str) -> Vec<(String, String)> {
    vec![
        ("merge_method".to_string(), method.to_string()),
        ("sha".to_string(), sha.to_string()),
    ]
}

fn run(gh: &FakeGh, clock: &FakeClock, cfg: &BuildConfig, protected: &Protected) -> GateOutcome {
    run_gate(
        gh,
        clock,
        cfg,
        protected,
        AREA,
        &record(),
        &StatePaths::for_build(cfg),
    )
}

/// A GitHub read that failed or could not be understood: the owner is needed, never a merge.
fn github_error(got: &GateOutcome, want: &str) {
    match got {
        GateOutcome::NeedsOwner(OwnerReason::GithubError, s) if s.contains(want) => {}
        other => panic!("want NeedsOwner(GithubError) containing {want:?}, got {other:?}"),
    }
}

fn http(status: u16, message: &str) -> Answer {
    Err(GhError {
        status: Some(status),
        message: message.to_string(),
        kind: factoryctl::github::GhErrorKind::Other,
    })
}

#[test]
fn merges_with_sha() {
    let (_t, cfg, protected) = m39();
    let gh = good(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD.to_string(),
            pins: vec![],
            squashed: vec![],
        }
    );
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
    assert!(clock.sleeps().is_empty());
}

#[test]
fn uses_merge_method() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.merge_method = MergeMethod::Squash;
    let gh = good(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(matches!(got, GateOutcome::Merged { .. }), "{got:?}");
    assert_eq!(puts(&gh), [fields("squash", HEAD)]);
}

#[test]
fn waits_then_merges() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.runs = vec![
        (runs_path(HEAD), Ok(pending())),
        (runs_path(HEAD), Ok(green())),
    ];
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD.to_string(),
            pins: vec![],
            squashed: vec![],
        }
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
}

#[test]
fn wait_times_out() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 3;
    let mut script = Script::good(&cfg);
    script.runs = vec![(runs_path(HEAD), Ok(pending()))];
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NotYet(
            WaitReason::Checks,
            "checks on PR #12 did not finish in 3m".to_string()
        )
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60); 3]);
    assert!(puts(&gh).is_empty());
}

/// GitHub says the head has more runs than its pages list: the gate waits, and merges once all
/// of them are listed and green.
#[test]
fn runs_not_all_listed_waits() {
    let (_t, cfg, protected) = m39();
    let mut incomplete = green();
    incomplete["total_count"] = json!(2);
    let mut script = Script::good(&cfg);
    script.runs = vec![
        (runs_path(HEAD), Ok(incomplete)),
        (runs_path(HEAD), Ok(green())),
    ];
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD.to_string(),
            pins: vec![],
            squashed: vec![],
        }
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);
}

/// A check-runs answer without `total_count` is unreadable: never a merge.
#[test]
fn runs_without_total_count_never_merge() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.runs = vec![(
        runs_path(HEAD),
        Ok(json!({"check_runs": [
            {"id": 1, "name": "test", "status": "completed", "conclusion": "success"}
        ]})),
    )];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    github_error(&got, "reading the check runs of PR #12");
    assert!(puts(&gh).is_empty());
}

/// The head moves between two passes: pass 1 reads HEAD twice with checks pending, pass 2
/// reads HEAD2 and merges it.
#[test]
fn head_moved_restarts() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.details = vec![
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD2)),
    ];
    script.runs = vec![
        (runs_path(HEAD), Ok(pending())),
        (runs_path(HEAD2), Ok(green())),
    ];
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD2.to_string(),
            pins: vec![],
            squashed: vec![],
        }
    );
    let read_new = gh
        .calls()
        .iter()
        .any(|(m, p, _)| *m == Method::Get && *p == runs_path(HEAD2));
    assert!(read_new, "check runs were not read for the new head");
    assert_eq!(puts(&gh), [fields("merge", HEAD2)]);
    assert_eq!(clock.sleeps().len(), 1);
}

#[test]
fn api_error_never_merges() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.merge_base = http(502, "Bad Gateway");
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            format!(
                "PR #12: reading the merge base of {HEAD} and {}: GitHub: Bad Gateway (HTTP 502)",
                common::pins::INTEGRATION_HEAD
            )
        )
    );
    assert!(puts(&gh).is_empty());
}

/// Every read the gate makes, failing in turn: never a merge, the owner is needed, and the reason
/// names the read.
#[test]
fn every_read_error_never_merges() {
    let (_t, cfg, protected) = m39();
    type Edit = fn(&mut Script);
    let rows: [(&str, Edit, &str); 6] = [
        (
            "issues",
            |s| s.issues = vec![http(403, "rate limit")],
            "finding the issue of area 03",
        ),
        (
            "pr lookup",
            |s| s.prs = http(403, "rate limit"),
            "finding the PR of area 03",
        ),
        (
            "detail",
            |s| s.details = vec![http(403, "rate limit")],
            "reading PR #12",
        ),
        (
            "merge base",
            |s| s.merge_base = http(403, "rate limit"),
            "PR #12: reading the merge base of 0123456789abcdef0123456789abcdef01234567 and \
             1e9a00001e9a00001e9a00001e9a00001e9a0000",
        ),
        (
            "runs",
            |s| s.runs = vec![(runs_path(HEAD), http(403, "rate limit"))],
            "reading the check runs of PR #12 at 0123456789abcdef0123456789abcdef01234567",
        ),
        (
            "comments",
            |s| s.comments = vec![http(403, "rate limit")],
            "reading the comments on issue #5",
        ),
    ];
    let mut failures = Vec::new();
    for (name, edit, reason) in rows {
        let mut script = Script::good(&cfg);
        edit(&mut script);
        let gh = script.fake(&cfg);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        let want = format!("{reason}: GitHub: rate limit (HTTP 403)");
        if got != GateOutcome::NeedsOwner(OwnerReason::GithubError, want.clone())
            || !puts(&gh).is_empty()
        {
            failures.push(format!(
                "{name}: want NeedsOwner(GithubError, {want:?}), no PUT; got {got:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn unreadable_answer_never_merges() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.runs = vec![(runs_path(HEAD), Ok(json!({"message": "odd"})))];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    github_error(&got, "reading the check runs of PR #12");
    assert!(puts(&gh).is_empty());
}

#[test]
fn head_moved_is_not_yet() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.merge = vec![
        http(
            409,
            "Head branch was modified. Review and try the merge again.",
        ),
        Ok(merged()),
    ];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    // 0.2.0, Task 15: a 409 for a moved head is the gate's `changed`, its own outcome (one fresh
    // pass in the driver, no session).
    assert_eq!(
        got,
        GateOutcome::MovedAtMerge(
            "PR #12 changed as it was being merged at head 0123456789abcdef0123456789abcdef01234567 (HTTP 409): Head branch was modified. Review and try the merge again."
                .to_string()
        )
    );
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
}

#[test]
fn merge_answer_not_merged() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.merge = vec![
        Ok(json!({"merged": false, "message": "not merged"})),
        Ok(merged()),
    ];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    // 0.2.0, Task 15: an answer that does not say what happened leaves the merge unknown: the
    // owner looks; it is never sent again blindly.
    match &got {
        GateOutcome::NeedsOwner(OwnerReason::GithubError, text) => {
            assert!(text.contains("whether it merged is not known"), "{text}")
        }
        other => panic!("want github_error, got {other:?}"),
    }
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
}

#[test]
fn changed_before_merge_not_yet() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.details = vec![
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD2)),
    ];
    script.runs.push((runs_path(HEAD2), Ok(green())));
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NotYet(
            WaitReason::Changed,
            "PR #12 changed while the gate was checking it".to_string()
        )
    );
    assert!(puts(&gh).is_empty());
}

#[test]
fn retargeted_before_merge_not_yet() {
    let (_t, cfg, protected) = m39();
    let mut moved = detail(&cfg, HEAD);
    moved["base"]["ref"] = json!("main");
    let mut script = Script::good(&cfg);
    script.details = vec![Ok(detail(&cfg, HEAD)), Ok(detail(&cfg, HEAD)), Ok(moved)];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NotYet(
            WaitReason::Changed,
            "PR #12 changed while the gate was checking it".to_string()
        )
    );
    assert!(puts(&gh).is_empty());
}

/// Retargeted after the gate's last read, before its merge call (final review I3, ruling R36):
/// GitHub's merge pins only the head, so the merge goes into the new base. The read after it sees
/// that: the owner, never `Merged`.
#[test]
fn retargeted_during_the_merge_call_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut moved = detail(&cfg, HEAD);
    moved["base"]["ref"] = json!("main");
    let mut script = Script::good(&cfg);
    script.details = vec![
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        Ok(moved),
    ];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    match &got {
        GateOutcome::NeedsOwner(OwnerReason::MergedElsewhere, d)
            if d.contains("PR #12 was merged at head")
                && d.contains(
                    "as merge-commit into main, not into the integration branch m39-build",
                ) => {}
        other => panic!("want merged_elsewhere, got {other:?}"),
    }
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
}

/// The read after a merge fails: the merge is not called made into the integration branch; the
/// owner looks (a next run marks the area built only from a pull request merged into it).
#[test]
fn unread_after_the_merge_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.details = vec![
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        http(502, "Bad Gateway"),
    ];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    github_error(&got, "PR #12 was merged at head");
    github_error(&got, "which branch it went into");
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
}

/// The re-read just before the merge fails once: no merge is attempted, the gate reads again at
/// the next poll and merges.
#[test]
fn reread_error_before_merge_retried() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.details = vec![
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        http(502, "Bad Gateway"),
        Ok(detail(&cfg, HEAD)),
    ];
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD.to_string(),
            pins: vec![],
            squashed: vec![],
        }
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
}

/// A transient error is waited out: one 502, then good answers, merges after one poll.
#[test]
fn gate_read_error_then_success_merges() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.details = vec![http(502, "Bad Gateway"), Ok(detail(&cfg, HEAD))];
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD.to_string(),
            pins: vec![],
            squashed: vec![],
        }
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
}

/// An error that lasts the whole `check_minutes` needs the owner, naming the read.
#[test]
fn gate_read_error_until_timeout_needs_owner() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 2;
    let mut script = Script::good(&cfg);
    script.merge_base = http(502, "Bad Gateway");
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            format!(
                "PR #12: reading the merge base of {HEAD} and {}: GitHub: Bad Gateway (HTTP 502)",
                common::pins::INTEGRATION_HEAD
            )
        )
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60); 2]);
    assert!(puts(&gh).is_empty());
}

/// The re-read before the merge failing on every attempt: never a merge; the owner is needed.
#[test]
fn reread_before_merge_always_fails_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.details = vec![
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        http(502, "Bad Gateway"),
    ];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            "reading PR #12: GitHub: Bad Gateway (HTTP 502)".to_string()
        )
    );
    assert!(puts(&gh).is_empty());
}

#[test]
fn needs_owner_passes_through() {
    let (_t, cfg, protected) = m39();
    let mut labelled = detail(&cfg, HEAD);
    labelled["labels"] = json!([{"name": "m39-area"}, {"name": "needs-decision"}]);
    let mut script = Script::good(&cfg);
    script.details = vec![Ok(labelled)];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NeedsOwner(
            OwnerReason::NeedsDecision,
            "PR #12 is labelled needs-decision".to_string()
        )
    );
    assert!(puts(&gh).is_empty());
}

/// The expected base and head come from the config, never from the PR read: a PR into `main`
/// is refused even though its own detail says `main`.
#[test]
fn expected_branches_from_config() {
    let (_t, cfg, protected) = m39();
    let mut into_main = detail(&cfg, HEAD);
    into_main["base"]["ref"] = json!("main");
    let mut script = Script::good(&cfg);
    script.details = vec![Ok(into_main)];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(
        matches!(&got, GateOutcome::NeedsOwner(OwnerReason::WrongBranches, s) if s.contains("into main")),
        "{got:?}"
    );
    assert!(puts(&gh).is_empty());
}

#[test]
fn no_pr_is_not_yet() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.prs = Ok(json!([]));
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NotYet(WaitReason::NoPr, "no open PR".to_string())
    );
    assert!(puts(&gh).is_empty());
}

#[test]
fn detail_of_another_pr_never_merges() {
    let (_t, cfg, protected) = m39();
    let mut other = detail(&cfg, HEAD);
    other["number"] = json!(13);
    let mut script = Script::good(&cfg);
    script.details = vec![Ok(other)];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            "reading PR #12: GitHub answered PR #13".to_string()
        )
    );
    assert!(gh.calls().iter().all(|(m, _, _)| *m == Method::Get));
}

/// Scripts a PR that passes on both reads of the gathering pass, then answers `before_merge` to
/// the re-read just before the PUT.
fn changed_before_merge(cfg: &BuildConfig, before_merge: Value) -> FakeGh {
    let mut script = Script::good(cfg);
    script.details = vec![
        Ok(detail(cfg, HEAD)),
        Ok(detail(cfg, HEAD)),
        Ok(before_merge),
    ];
    script.fake(cfg)
}

#[test]
fn head_ref_changed_before_merge_not_yet() {
    let (_t, cfg, protected) = m39();
    let mut moved = detail(&cfg, HEAD);
    moved["head"]["ref"] = json!("m39-area-04");
    let gh = changed_before_merge(&cfg, moved);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NotYet(
            WaitReason::Changed,
            "PR #12 changed while the gate was checking it".to_string()
        )
    );
    assert!(puts(&gh).is_empty());
}

#[test]
fn draft_before_merge_not_yet() {
    let (_t, cfg, protected) = m39();
    let mut draft = detail(&cfg, HEAD);
    draft["draft"] = json!(true);
    let gh = changed_before_merge(&cfg, draft);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NotYet(WaitReason::Draft, "PR #12 is still a draft".to_string())
    );
    assert!(puts(&gh).is_empty());
}

#[test]
fn needs_decision_before_merge_needs_owner() {
    let (_t, cfg, protected) = m39();
    // In any case: GitHub's label names are case-insensitive (final review, item 2).
    for name in ["needs-decision", "Needs-Decision"] {
        let mut labelled = detail(&cfg, HEAD);
        labelled["labels"] = json!([{"name": "m39-area"}, {"name": name}]);
        let gh = changed_before_merge(&cfg, labelled);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        assert_eq!(
            got,
            GateOutcome::NeedsOwner(
                OwnerReason::NeedsDecision,
                "PR #12 is labelled needs-decision".to_string()
            ),
            "{name}"
        );
        assert!(puts(&gh).is_empty(), "{name}");
    }
}

/// A needs-decision label the owner adds to the area's issue while the gate waits for checks: the
/// gate's next reading of the issue stops for the owner, with no merge. Without the label it merges.
/// Either way the issue is read once a pass, as before.
#[test]
fn needs_decision_on_the_issue_stops_the_gate() {
    let (_t, cfg, protected) = m39();
    let mut labelled = issue(ISSUE, true);
    labelled["labels"] = json!([{"name": "m39-area"}, {"name": "needs-decision"}]);
    let mut other_case = issue(ISSUE, true);
    other_case["labels"] = json!([{"name": "m39-area"}, {"name": "Needs-Decision"}]);
    let rows = [
        ("labelled during the wait", labelled, false),
        ("labelled in another case", other_case, false),
        ("not labelled", issue(ISSUE, true), true),
    ];
    for (name, second, merges) in rows {
        let mut script = Script::good(&cfg);
        script.runs = vec![
            (runs_path(HEAD), Ok(pending())),
            (runs_path(HEAD), Ok(green())),
        ];
        script.issues = vec![Ok(json!([issue(ISSUE, true)])), Ok(json!([second]))];
        let gh = script.fake(&cfg);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        if merges {
            assert!(matches!(got, GateOutcome::Merged { .. }), "{name}: {got:?}");
        } else {
            assert_eq!(
                got,
                GateOutcome::NeedsOwner(
                    OwnerReason::NeedsDecision,
                    "issue #5 is labelled needs-decision".to_string()
                ),
                "{name}"
            );
        }
        assert_eq!(puts(&gh).len(), usize::from(merges), "{name}");
        assert_eq!(count(&gh, ISSUES), 2, "{name}");
    }
}

fn count(gh: &FakeGh, path: &str) -> usize {
    gh.calls()
        .iter()
        .filter(|(m, p, _)| *m == Method::Get && p == path)
        .count()
}

/// A push between the two detail reads of one pass: the facts of that pass are dropped and read
/// again for the new head.
#[test]
fn head_moved_during_gather_regathers() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.details = vec![Ok(detail(&cfg, HEAD)), Ok(detail(&cfg, HEAD2))];
    script.runs.push((runs_path(HEAD2), Ok(green())));
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD2.to_string(),
            pins: vec![],
            squashed: vec![],
        }
    );
    assert_eq!(
        count(&gh, &gather_compare(HEAD)),
        1,
        "the merge base was not read for the first head"
    );
    assert_eq!(
        count(&gh, &gather_compare(HEAD2)),
        1,
        "the merge base was not read for the new head"
    );
    assert_eq!(count(&gh, &runs_path(HEAD2)), 1, "no runs for the new head");
    assert_eq!(puts(&gh), [fields("merge", HEAD2)]);
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);
}

/// The head moves within every pass: the gate gives up after `check_minutes`, never merging.
#[test]
fn head_keeps_moving_times_out() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 2;
    let mut script = Script::good(&cfg);
    script.details = (0..20)
        .map(|i| Ok(detail(&cfg, if i % 2 == 0 { HEAD } else { HEAD2 })))
        .collect();
    script.runs.push((runs_path(HEAD2), Ok(green())));
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NotYet(
            WaitReason::Changed,
            "PR #12 kept changing while the gate was reading it for 2m".to_string()
        )
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60); 2]);
    assert!(puts(&gh).is_empty());
}

/// The wait is counted from the first read, not from the latest head move.
#[test]
fn wait_survives_head_move() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 2;
    let mut script = Script::good(&cfg);
    script.details = vec![
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD2)),
    ];
    script.runs = vec![
        (runs_path(HEAD), Ok(pending())),
        (runs_path(HEAD2), Ok(pending())),
    ];
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NotYet(
            WaitReason::Checks,
            "checks on PR #12 did not finish in 2m".to_string()
        )
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60); 2]);
    // Passes 2 and 3 read the new head; with t0 reset there would be a third sleep.
    assert_eq!(count(&gh, &runs_path(HEAD2)), 2);
    assert!(puts(&gh).is_empty());
}

/// GitHub said merged but named no merge commit: the merge stands, but `merge_sha` is never
/// filled with a guess; the owner is told (the next run finds it merged and marks it).
#[test]
fn merged_without_a_merge_commit_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.merge = vec![Ok(json!({"merged": true}))];
    let gh = script.fake(&cfg);
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::GithubError, s) if s.contains("merge commit") => {}
        other => panic!("want NeedsOwner(github_error), got {other:?}"),
    }
}

/// `WatchedClock` sleeps in slices of at most `WATCH_EVERY`, returns once the watch says to
/// stop, and reports the watch as `interrupted`.
#[test]
fn watched_clock_sleeps_in_slices_and_stops_early() {
    use factoryctl::gate::run::WatchedClock;
    use factoryctl::session::{Interrupt, WATCH_EVERY};

    let inner = FakeClock::new();
    let never = || None;
    let clock = WatchedClock {
        inner: &inner,
        watch: &never,
    };
    clock.sleep(Duration::from_secs(5));
    assert_eq!(
        inner.sleeps(),
        [WATCH_EVERY, WATCH_EVERY, Duration::from_secs(1)]
    );
    assert_eq!(clock.interrupted(), None);
    assert_eq!(clock.now(), inner.now());

    let inner = FakeClock::new();
    let calls = Cell::new(0);
    let third = || {
        calls.set(calls.get() + 1);
        (calls.get() >= 3).then_some(Interrupt::Abort)
    };
    let clock = WatchedClock {
        inner: &inner,
        watch: &third,
    };
    clock.sleep(Duration::from_secs(3600));
    assert_eq!(inner.sleeps(), [WATCH_EVERY, WATCH_EVERY]);
    assert_eq!(clock.interrupted(), Some(Interrupt::Abort));
}

// ---- 0.2.0, Task 14: rulings by exact comment, never by time ----

fn with_comments(cfg: &BuildConfig, answers: Vec<Answer>) -> FakeGh {
    let mut script = Script::good(cfg);
    script.comments = answers;
    script.fake(cfg)
}

/// The gate merges only when every owner comment is the same as one marked read: a new
/// comment, or one the owner edited, holds the merge (`ruling_unread`), and no merge is called.
#[test]
fn unread_rulings_hold_the_merge() {
    let (_t, cfg, protected) = m39();
    let rows: Vec<(&str, Vec<Value>, &str)> = vec![
        (
            "a new comment",
            vec![ruling(), comment(12, Some("owner"), "another")],
            "12",
        ),
        (
            "the ruling edited by the owner",
            vec![edited(
                11,
                Some("owner"),
                "ruling, changed",
                Some("2026-11-20T11:00:00Z"),
                &[("e1", Some("owner")), ("e2", Some("owner"))],
            )],
            "11",
        ),
        (
            "the owner's login in other letters",
            vec![ruling(), comment(13, Some("OWNER"), "shouted")],
            "13",
        ),
    ];
    for (name, comments, id) in rows {
        let gh = with_comments(&cfg, vec![Ok(comments_answer(comments, vec![]))]);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        match &got {
            GateOutcome::NotYet(WaitReason::RulingUnread, s) if s.contains(id) => {}
            other => panic!("{name}: want ruling_unread naming {id}, got {other:?}"),
        }
        assert!(puts(&gh).is_empty(), "{name}: no merge call");
    }
}

/// Comments by others, by a bot, an organisation, or nobody named are not rulings: the merge goes
/// on.
#[test]
fn others_comments_are_not_rulings() {
    let (_t, cfg, protected) = m39();
    let org = json!({"fullDatabaseId": "20", "author": {"login": "owner", "__typename": "Organization"},
        "body": "x", "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}});
    let bot = json!({"fullDatabaseId": "21", "author": {"login": "owner", "__typename": "Bot"},
        "body": "x", "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}});
    let gh = with_comments(
        &cfg,
        vec![Ok(comments_answer(
            vec![
                ruling(),
                comment(14, Some("someone"), "hi"),
                comment(15, None, "ghost"),
                org,
                bot,
            ],
            vec![],
        ))],
    );
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(matches!(got, GateOutcome::Merged { .. }), "got {got:?}");
}

/// A change by someone else stops for the owner at once (`comments_changed`), with no merge
/// call; a missing comment or an issue in doubt is read again twice, a poll apart, first.
#[test]
fn changed_comments_stop_the_gate() {
    let (_t, cfg, protected) = m39();
    let rows: Vec<(&str, Vec<Answer>, &str, usize)> = vec![
        (
            "edited by another account",
            vec![Ok(comments_answer(
                vec![edited(
                    11,
                    Some("owner"),
                    "forged",
                    Some("2026-11-20T11:00:00Z"),
                    &[("e1", Some("owner")), ("e2", Some("bot"))],
                )],
                vec![],
            ))],
            "comment 11 was edited by bot",
            1,
        ),
        (
            "gone, three reads",
            vec![Ok(comments_answer(vec![], vec![]))],
            "comment 11 is gone",
            3,
        ),
        (
            "a deletion by another account",
            vec![Ok(comments_answer(
                vec![ruling()],
                vec![factoryctl::github::fake::deletion(
                    "D1",
                    Some("bot"),
                    Some("owner"),
                )],
            ))],
            "bot deleted a comment of owner (event D1)",
            1,
        ),
    ];
    for (name, answers, want, reads) in rows {
        let gh = with_comments(&cfg, answers);
        let clock = FakeClock::new();
        let got = run(&gh, &clock, &cfg, &protected);
        match &got {
            GateOutcome::NeedsOwner(OwnerReason::CommentsChanged, s) if s.contains(want) => {}
            other => panic!("{name}: want comments_changed with {want:?}, got {other:?}"),
        }
        assert!(puts(&gh).is_empty(), "{name}: no merge call");
        assert_eq!(gh.comment_reads().len(), reads, "{name}: reads");
    }
}

/// A missing comment that is back, the same, on the second read: no stop, and the merge goes on.
#[test]
fn missing_then_back_merges() {
    let (_t, cfg, protected) = m39();
    let gh = with_comments(
        &cfg,
        vec![
            Ok(comments_answer(vec![], vec![])),
            Ok(comments_answer(vec![ruling()], vec![])),
        ],
    );
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(matches!(got, GateOutcome::Merged { .. }), "got {got:?}");
}

/// The time of a comment changes nothing: the driver's clock ten years ahead or behind.
#[test]
fn clock_does_not_matter() {
    let (_t, cfg, protected) = m39();
    for now in ["2016-11-20T12:00:00Z", "2036-11-20T12:00:00Z"] {
        let clock = FakeClock::new();
        clock.now.set(parse_time(now).unwrap());
        let gh = good(&cfg);
        let got = run(&gh, &clock, &cfg, &protected);
        assert!(matches!(got, GateOutcome::Merged { .. }), "{now}: {got:?}");
        let gh = with_comments(
            &cfg,
            vec![Ok(comments_answer(
                vec![ruling(), comment(12, Some("owner"), "new")],
                vec![],
            ))],
        );
        let got = run(&gh, &clock, &cfg, &protected);
        assert!(
            matches!(got, GateOutcome::NotYet(WaitReason::RulingUnread, _)),
            "{now}: {got:?}"
        );
    }
}

/// One issue per area (decision 17): a second matching issue, higher or lower, open or closed,
/// stops the gate (`issue_ambiguous`), naming who created each; the recorded issue closed or replaced stops it
/// (`comments_changed`).
#[test]
fn one_issue_per_area_in_the_gate() {
    let (_t, cfg, protected) = m39();
    let rows: Vec<(&str, Value, OwnerReason)> = vec![
        (
            "a higher one",
            json!([issue(5, true), issue(9, true)]),
            OwnerReason::IssueAmbiguous,
        ),
        (
            "a lower one",
            json!([issue(2, true), issue(5, true)]),
            OwnerReason::IssueAmbiguous,
        ),
        (
            "a closed one",
            json!([issue(5, true), issue(9, false)]),
            OwnerReason::IssueAmbiguous,
        ),
        (
            "the recorded one closed",
            json!([issue(5, false)]),
            OwnerReason::CommentsChanged,
        ),
        (
            "replaced",
            json!([issue(9, true)]),
            OwnerReason::CommentsChanged,
        ),
    ];
    for (name, mut issues, reason) in rows {
        for i in issues.as_array_mut().unwrap() {
            i["user"] = json!({"login": "session-bot", "type": "User"});
        }
        let mut script = Script::good(&cfg);
        script.issues = vec![Ok(issues)];
        let mut gh = script.fake(&cfg);
        gh.on_comments(&first_page(9), Ok(comments_answer(vec![], vec![])));
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        match &got {
            GateOutcome::NeedsOwner(r, detail) if *r == reason => {
                let ambiguous = reason == OwnerReason::IssueAmbiguous;
                let named = detail.matches("(created by session-bot)").count();
                assert_eq!(named, if ambiguous { 2 } else { 0 }, "{name}: {detail}");
                let advice = "; retitle all but one, or take the area label off, then run again";
                assert_eq!(detail.contains(advice), ambiguous, "{name}: {detail}");
            }
            other => panic!("{name}: want {reason:?}, got {other:?}"),
        }
        assert!(puts(&gh).is_empty(), "{name}: no merge call");
    }
}

/// An interrupted re-read is its own result: not a stop for the owner.
#[test]
fn interrupted_reread_is_no_stop() {
    struct Interrupting(FakeClock);
    impl Clock for Interrupting {
        fn monotonic(&self) -> std::time::Duration {
            std::time::Duration::ZERO
        }
        fn now(&self) -> OffsetDateTime {
            self.0.now()
        }
        fn sleep(&self, d: Duration) {
            self.0.sleep(d)
        }
        fn interrupted(&self) -> Option<factoryctl::session::Interrupt> {
            (!self.0.sleeps().is_empty()).then_some(factoryctl::session::Interrupt::Abort)
        }
    }
    let (_t, cfg, protected) = m39();
    let gh = with_comments(&cfg, vec![Ok(comments_answer(vec![], vec![]))]);
    let got = run_gate(
        &gh,
        &Interrupting(FakeClock::new()),
        &cfg,
        &protected,
        AREA,
        &record(),
        &StatePaths::for_build(&cfg),
    );
    assert!(
        matches!(&got, GateOutcome::NotYet(WaitReason::RulingUnread, s) if s.contains("interrupted")),
        "got {got:?}"
    );
    assert!(puts(&gh).is_empty());
}

// ---- outages and merges (0.2.0, Task 15) ----

fn kinded(status: Option<u16>, message: &str, kind: factoryctl::github::GhErrorKind) -> Answer {
    Err(GhError {
        status,
        message: message.to_string(),
        kind,
    })
}

/// Every way a merge call can fail, and the gate's outcome (decisions 12 and 18): an outage or a
/// time limit leaves the merge unknown; a refused login stops at once; a 409 for a moved head is
/// `changed`; anything else is refused, with GitHub's message escaped. Each makes one merge call.
#[test]
fn merge_call_rows() {
    use factoryctl::github::GhErrorKind::*;
    let rows: Vec<(&str, Answer, &str)> = vec![
        (
            "unreachable",
            kinded(None, "error connecting to api.github.com", Unreachable),
            "unknown",
        ),
        ("busy", kinded(Some(502), "Server Error", Busy), "unknown"),
        (
            "timed out",
            kinded(
                None,
                "gh did not finish in 120 s; whether the write was made is not known",
                Unreachable,
            ),
            "unknown",
        ),
        (
            "401",
            kinded(Some(401), "Bad credentials", Rejected),
            "owner",
        ),
        (
            "403",
            kinded(
                Some(403),
                "Resource not accessible by integration",
                Rejected,
            ),
            "owner",
        ),
        (
            "409, the head moved",
            kinded(
                Some(409),
                "Head branch was modified. Review and try the merge again.",
                Other,
            ),
            "moved",
        ),
        (
            "405",
            kinded(Some(405), "Pull Request is not mergeable", Other),
            "refused",
        ),
        (
            "409, another reason",
            kinded(Some(409), "Merge conflict", Other),
            "refused",
        ),
        (
            "a message with a control character",
            kinded(Some(422), "bad\u{1b}[2Jthing", Other),
            "refused",
        ),
    ];
    let mut bad = Vec::new();
    for (name, answer, want) in rows {
        let (_t, cfg, protected) = m39();
        let mut script = Script::good(&cfg);
        script.merge = vec![answer, Ok(merged())];
        let gh = script.fake(&cfg);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        let ok = match (&got, want) {
            (
                GateOutcome::MergeUnknown {
                    pr,
                    head_sha,
                    detail,
                    squashed,
                },
                "unknown",
            ) => {
                *pr == 12
                    && head_sha == HEAD
                    && detail.contains("whether it merged is not known")
                    && squashed.is_empty()
            }
            (GateOutcome::NeedsOwner(OwnerReason::GithubError, d), "owner") => {
                d.contains("was refused")
            }
            (GateOutcome::MovedAtMerge(d), "moved") => d.contains("PR #12 changed"),
            (
                GateOutcome::MergeRefused {
                    pr,
                    head_sha,
                    detail,
                },
                "refused",
            ) => *pr == 12 && head_sha == HEAD && !detail.contains('\u{1b}'),
            _ => false,
        };
        if !ok {
            bad.push(format!("{name}: {got:?}"));
        }
        if puts(&gh) != [fields("merge", HEAD)] {
            bad.push(format!("{name}: not exactly one merge call"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A read that fails on an outage at the last poll is the gate's `Unreachable`, for the driver's
/// capped wait; one that fails otherwise stays the owner's; and nothing is merged either way.
#[test]
fn outage_at_the_last_poll() {
    use factoryctl::github::GhErrorKind::*;
    for (kind, outage) in [
        (Busy, true),
        (Unreachable, true),
        (Rejected, false),
        (Other, false),
    ] {
        let (_t, cfg, protected) = m39();
        let mut script = Script::good(&cfg);
        script.merge_base = kinded(Some(502), "Server Error", kind);
        let gh = script.fake(&cfg);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        match (&got, outage) {
            (GateOutcome::Unreachable(t), true) => {
                assert!(t.contains("PR #12: reading the merge base of"), "{t}")
            }
            (GateOutcome::NeedsOwner(OwnerReason::GithubError, _), false) => {}
            _ => panic!("{kind:?}: {got:?}"),
        }
        assert!(puts(&gh).is_empty());
    }
}

// ---- the approved plan (0.3.0, plan 2, Task 8) ----

use factoryctl::config::{ApprovedPlan, Plans};
use factoryctl::github::Gh;
use factoryctl::github::comments::CommentsVars;
use factoryctl::state::{AreaPlans, PlansRecord};

/// The fixture with `plans_by = "owner"` and the plan `aa...` approved for area 03; its state folder.
fn with_plan() -> (tempfile::TempDir, BuildConfig, Protected, StatePaths) {
    let (tmp, mut cfg, protected) = m39();
    let plan = ApprovedPlan {
        path: "docs/plans/area-03.md".into(),
        sha256: "aa".repeat(32),
        commit: None,
    };
    cfg.areas.plans = Plans::ByOwner {
        stop_on_change: false,
        approved: [(AREA.to_string(), plan)].into(),
    };
    let paths = StatePaths::for_build(&cfg);
    paths.ensure().unwrap();
    (tmp, cfg, protected, paths)
}

/// `plans.json` says that a session read `sha256` in area 03.
fn plan_is_read(paths: &StatePaths, sha256: &str) {
    let mut record = PlansRecord::default();
    let plans = AreaPlans {
        given: Some(sha256.into()),
        read: Some(sha256.into()),
        session: 1,
        ..Default::default()
    };
    record.areas.insert(AREA.into(), plans);
    record.save(paths).unwrap();
}

/// A green pull request waits while the plan read is not the one the config approves, or the config
/// approves none, and merges once it is; a record that cannot be read stops, never merges.
#[test]
fn unread_plan_holds_the_merge() {
    let (_t, mut cfg, protected, paths) = with_plan();
    let gh = good(&cfg);
    let held = |cfg: &BuildConfig, name: &str, want: &str| {
        let got = run(&gh, &FakeClock::new(), cfg, &protected);
        match &got {
            GateOutcome::NotYet(WaitReason::PlanUnread, s) if s.contains(want) => {}
            other => panic!("{name}: want plan_unread with {want:?}, got {other:?}"),
        }
        assert!(puts(&gh).is_empty(), "{name}: no merge call");
    };
    held(&cfg, "no record", &"aa".repeat(32));
    plan_is_read(&paths, &"bb".repeat(32));
    held(&cfg, "another read", &"aa".repeat(32));

    std::fs::write(paths.plans(), "{").unwrap();
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(
        matches!(&got, GateOutcome::NeedsOwner(OwnerReason::Config, s) if s.contains("plans.json")),
        "{got:?}"
    );
    assert!(puts(&gh).is_empty());

    plan_is_read(&paths, &"aa".repeat(32));
    let entry = match &mut cfg.areas.plans {
        Plans::ByOwner { approved, .. } => approved.remove(AREA).unwrap(),
        Plans::BySession => panic!(),
    };
    held(&cfg, "no entry", "no plan for area 03");
    if let Plans::ByOwner { approved, .. } = &mut cfg.areas.plans {
        approved.insert(AREA.into(), entry);
    }
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(matches!(got, GateOutcome::Merged { .. }), "{got:?}");
}

/// Does `act` at the read of the pull request just before the merge call: the third, after the two
/// around the facts.
struct AtLastRead<'a> {
    gh: &'a FakeGh,
    reads: Cell<u32>,
    act: &'a dyn Fn(),
}

impl Gh for AtLastRead<'_> {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Answer {
        if method == Method::Get && path == DETAIL {
            self.reads.set(self.reads.get() + 1);
            if self.reads.get() == 3 {
                (self.act)();
            }
        }
        self.gh.call(method, path, fields)
    }
    fn comments_page(&self, vars: &CommentsVars) -> Answer {
        self.gh.comments_page(vars)
    }
}

/// The plan read is looked at again just before the merge call: what the state says by then decides.
#[test]
fn plan_checked_again_just_before_the_merge() {
    let (_t, cfg, protected, paths) = with_plan();
    let other = || plan_is_read(&paths, &"bb".repeat(32));
    let cut = || std::fs::write(paths.plans(), "{").unwrap();
    let same = || {};
    let rows: [(&str, &dyn Fn()); 3] = [("same", &same), ("another", &other), ("cut", &cut)];
    for (name, act) in rows {
        plan_is_read(&paths, &"aa".repeat(32));
        let fake = good(&cfg);
        let gh = AtLastRead {
            gh: &fake,
            reads: Cell::new(0),
            act,
        };
        let clock = FakeClock::new();
        let got = run_gate(&gh, &clock, &cfg, &protected, AREA, &record(), &paths);
        // A merge is read once more after it, for its base (final review I3).
        let reads = if name == "same" { 4 } else { 3 };
        assert_eq!(gh.reads.get(), reads, "{name}");
        let right = match name {
            "same" => matches!(got, GateOutcome::Merged { .. }),
            "another" => matches!(got, GateOutcome::NotYet(WaitReason::PlanUnread, _)),
            _ => matches!(got, GateOutcome::NeedsOwner(OwnerReason::Config, _)),
        };
        assert!(right, "{name}: {got:?}");
        assert_eq!(puts(&fake).len(), usize::from(name == "same"), "{name}");
    }
}

// ---- submodule pins (0.3.0, plan 3, Task 1: #65, #66) ----

use common::pins::{BRANCH_HEAD, PIN_BASE, branch_at, compare, file, status, sub, trees};
use factoryctl::gate::pins::Pin;

/// The content repository the fixture lists first.
const PF: &str = "Consultologist/consultologist-package-format";
/// A submodule's path in the build's repository.
const AT: &str = "external/package-format";
/// The pin before the PR, and the one it moves to.
const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEW: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// `.gitmodules` naming `AT` at `url`.
fn gitmodules(url: &str) -> Vec<u8> {
    format!("[submodule \"{AT}\"]\n\tpath = {AT}\n\turl = {url}\n").into_bytes()
}

/// The usual address of `PF`.
fn pf_modules() -> Vec<u8> {
    gitmodules("https://github.com/Consultologist/consultologist-package-format.git")
}

/// The good script, with `base` at the merge base and `at_head` at the head, plus `.gitmodules`
/// holding `modules` when it is given.
fn pinned(
    cfg: &BuildConfig,
    base: Vec<Value>,
    at_head: Vec<Value>,
    modules: Option<&[u8]>,
) -> FakeGh {
    let mut gh = Script::good(cfg).bare(cfg);
    let mut at_head = at_head;
    let mut blobs: Vec<&[u8]> = Vec::new();
    if let Some(m) = modules {
        at_head.push(file(".gitmodules", m));
        blobs.push(m);
    }
    trees(&mut gh, cfg, HEAD, base, at_head, &blobs);
    gh
}

/// `to` is on `PF`'s integration branch: `identical` (its head) or behind it.
fn on_branch(gh: &mut FakeGh, cfg: &BuildConfig, to: &str, identical: bool) {
    on_branch_of(gh, cfg, PF, to, identical);
}

/// `to` is on `content`'s integration branch, compared with the branch's newest commit's id: `identical`
/// (the pin is that commit) or behind it ([`BRANCH_HEAD`]).
fn on_branch_of(gh: &mut FakeGh, cfg: &BuildConfig, content: &str, to: &str, identical: bool) {
    let (newest, answer) = if identical {
        (to, status("identical", 0))
    } else {
        (BRANCH_HEAD, status("ahead", 0))
    };
    branch_at(gh, content, &cfg.integration_branch, newest);
    compare(gh, content, to, newest, answer);
}

/// `OLD` is an ancestor of `NEW`.
fn forward(gh: &mut FakeGh) {
    compare(gh, PF, OLD, NEW, status("ahead", 0));
}

fn moved_pin() -> Pin {
    Pin {
        path: AT.into(),
        repository: PF.into(),
        from: Some(OLD.into()),
        to: NEW.into(),
    }
}

fn merged_with(pins: Vec<Pin>) -> GateOutcome {
    GateOutcome::Merged {
        pr: 12,
        merge_sha: "merge-commit".to_string(),
        head_sha: HEAD.to_string(),
        pins,
        squashed: vec![],
    }
}

/// The gate's own reads for what the PR at `HEAD` changes (0.5.0, #83): the comparison naming its
/// merge base, and the commits and trees of the two.
fn gather_reads() -> Vec<String> {
    let mut reads = vec![gather_compare(HEAD)];
    for commit in [PIN_BASE, HEAD] {
        reads.push(format!("{R}/git/commits/{commit}"));
        reads.push(format!("{R}/git/trees/tree-{commit}?recursive=1"));
    }
    reads
}

/// Every call made to a content repository or for a tree, but the gate's own for what the PR
/// changes ([`gather_reads`]).
fn pin_reads(gh: &FakeGh) -> usize {
    let gather = gather_reads();
    gh.calls()
        .iter()
        .filter(|(_, p, _)| p.contains("/git/") || p.contains("/compare/"))
        .filter(|(_, p, _)| !gather.contains(p))
        .count()
}

/// The PRs that merge: no submodule, none moved (no `.gitmodules` read), a pin moved forward onto
/// the content repository's integration branch or to its head, and a new submodule of a listed
/// repository. Each merge carries the pins it moved.
#[test]
fn pins_that_merge() {
    let (_t, cfg, protected) = m39();
    let rows: Vec<(&str, FakeGh, Vec<Pin>)> = vec![
        (
            "no submodule",
            pinned(
                &cfg,
                vec![file("README.md", b"a")],
                vec![file("README.md", b"b")],
                None,
            ),
            vec![],
        ),
        (
            "none moved",
            pinned(&cfg, vec![sub(AT, OLD)], vec![sub(AT, OLD)], None),
            vec![],
        ),
        (
            "moved forward, behind the branch's head",
            {
                let mut gh = pinned(
                    &cfg,
                    vec![sub(AT, OLD)],
                    vec![sub(AT, NEW)],
                    Some(&pf_modules()),
                );
                on_branch(&mut gh, &cfg, NEW, false);
                forward(&mut gh);
                gh
            },
            vec![moved_pin()],
        ),
        (
            "moved forward, at the branch's head",
            {
                let mut gh = pinned(
                    &cfg,
                    vec![sub(AT, OLD)],
                    vec![sub(AT, NEW)],
                    Some(&pf_modules()),
                );
                on_branch(&mut gh, &cfg, NEW, true);
                forward(&mut gh);
                gh
            },
            vec![moved_pin()],
        ),
        (
            "a new submodule of a listed repository",
            {
                let mut gh = pinned(&cfg, vec![], vec![sub(AT, NEW)], Some(&pf_modules()));
                on_branch(&mut gh, &cfg, NEW, true);
                gh
            },
            vec![Pin {
                from: None,
                ..moved_pin()
            }],
        ),
    ];
    let mut bad = Vec::new();
    for (name, gh, pins) in rows {
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        if got != merged_with(pins) {
            bad.push(format!("{name}: {got:?}"));
        }
        if puts(&gh) != [fields("merge", HEAD)] {
            bad.push(format!("{name}: not exactly one merge call"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// No pin moved: `.gitmodules` is never read.
#[test]
fn no_moved_pin_reads_no_gitmodules() {
    let (_t, cfg, protected) = m39();
    let gh = pinned(&cfg, vec![sub(AT, OLD)], vec![sub(AT, OLD)], None);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(got, merged_with(vec![]));
    assert!(
        !gh.calls().iter().any(|(_, p, _)| p.contains("/git/blobs/")),
        "{:?}",
        gh.calls()
    );
}

/// Every address form the design understands, with or without `.git`, names the listed repository
/// (GitHub's names are the same whatever their letter case).
#[test]
fn address_forms() {
    let (_t, cfg, protected) = m39();
    let mut bad = Vec::new();
    for url in [
        "https://github.com/Consultologist/consultologist-package-format",
        "https://github.com/Consultologist/consultologist-package-format.git",
        "git@github.com:Consultologist/consultologist-package-format",
        "git@github.com:Consultologist/consultologist-package-format.git",
        "ssh://git@github.com/Consultologist/consultologist-package-format",
        "ssh://git@github.com/Consultologist/consultologist-package-format.git",
        "../consultologist-package-format",
        "../consultologist-package-format.git",
        "https://github.com/consultologist/Consultologist-Package-Format.git",
    ] {
        let modules = gitmodules(url);
        let mut gh = pinned(&cfg, vec![sub(AT, OLD)], vec![sub(AT, NEW)], Some(&modules));
        on_branch(&mut gh, &cfg, NEW, true);
        forward(&mut gh);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        if got != merged_with(vec![moved_pin()]) {
            bad.push(format!("{url}: {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A stop for the owner (`submodule_pin`), naming the path, and both commits when there are two;
/// never a merge call.
fn pin_stop(
    name: &str,
    gh: &FakeGh,
    cfg: &BuildConfig,
    protected: &Protected,
    want: &str,
    bad: &mut Vec<String>,
) {
    let got = run(gh, &FakeClock::new(), cfg, protected);
    match &got {
        GateOutcome::NeedsOwner(OwnerReason::SubmodulePin, d)
            if d.contains(want) && d.contains(AT) && d.contains("PR #12") => {}
        _ => bad.push(format!(
            "{name}: want submodule_pin with {want:?}, got {got:?}"
        )),
    }
    if !puts(gh).is_empty() {
        bad.push(format!("{name}: a merge call was made"));
    }
}

/// The PRs that stop for the owner, each naming the path and both commits: a commit GitHub does
/// not have, one on another branch only, one older than the pin it replaces, a repository not in
/// `[content_repositories]`, a removed submodule, no `.gitmodules`, a content repository without
/// the integration branch.
#[test]
fn pins_that_stop() {
    let (_t, cfg, protected) = m39();
    let branch = cfg.integration_branch.clone();
    let moved =
        |modules: &[u8]| pinned(&cfg, vec![sub(AT, OLD)], vec![sub(AT, NEW)], Some(modules));
    let not_found = || http(404, "Not Found");
    let rows: Vec<(&str, FakeGh, String)> = vec![
        (
            "a commit GitHub does not have",
            {
                let mut gh = moved(&pf_modules());
                branch_at(&mut gh, PF, &branch, BRANCH_HEAD);
                compare(&mut gh, PF, NEW, BRANCH_HEAD, not_found());
                gh.on(
                    Method::Get,
                    &format!("repos/{PF}/git/commits/{NEW}"),
                    not_found(),
                );
                gh
            },
            format!("GitHub does not have commit {NEW}"),
        ),
        (
            "a commit on another branch only",
            {
                let mut gh = moved(&pf_modules());
                branch_at(&mut gh, PF, &branch, BRANCH_HEAD);
                compare(&mut gh, PF, NEW, BRANCH_HEAD, status("diverged", 2));
                gh.on(
                    Method::Get,
                    &format!("repos/{PF}/git/commits/{NEW}"),
                    Ok(json!({"sha": NEW})),
                );
                gh
            },
            format!("{NEW} is not on {PF}'s branch {branch}"),
        ),
        (
            "a commit older than the pin it replaces",
            {
                let mut gh = moved(&pf_modules());
                on_branch(&mut gh, &cfg, NEW, false);
                compare(&mut gh, PF, OLD, NEW, status("behind", 3));
                compare(&mut gh, PF, NEW, OLD, status("ahead", 0));
                gh
            },
            format!("{NEW} is older than {OLD}"),
        ),
        (
            "apart from the pin it replaces",
            {
                let mut gh = moved(&pf_modules());
                on_branch(&mut gh, &cfg, NEW, false);
                compare(&mut gh, PF, OLD, NEW, status("diverged", 3));
                compare(&mut gh, PF, NEW, OLD, status("diverged", 1));
                gh
            },
            format!("{OLD} is not an ancestor of {NEW}"),
        ),
        (
            "a repository not in [content_repositories]",
            { moved(&gitmodules("https://github.com/Consultologist/elsewhere")) },
            "Consultologist/elsewhere is not one of [content_repositories]".to_string(),
        ),
        (
            "the build's own repository",
            { moved(&gitmodules("../Consultologist-Blazor")) },
            "Consultologist/Consultologist-Blazor is not one of [content_repositories]".to_string(),
        ),
        (
            "a removed submodule",
            { pinned(&cfg, vec![sub(AT, OLD)], vec![], Some(&pf_modules())) },
            format!("removed (its pin was {OLD})"),
        ),
        (
            "a submodule replaced by a file",
            {
                pinned(
                    &cfg,
                    vec![sub(AT, OLD)],
                    vec![file(AT, b"x")],
                    Some(&pf_modules()),
                )
            },
            format!("removed (its pin was {OLD})"),
        ),
        (
            "no .gitmodules",
            { pinned(&cfg, vec![sub(AT, OLD)], vec![sub(AT, NEW)], None) },
            "no .gitmodules".to_string(),
        ),
        (
            ".gitmodules without the path",
            { moved(b"[submodule \"other\"]\n\tpath = other\n\turl = ../consultologist-agents\n") },
            "names no submodule at".to_string(),
        ),
        (
            "a content repository without the integration branch",
            {
                let mut gh = moved(&pf_modules());
                gh.on(
                    Method::Get,
                    &format!("repos/{PF}/branches/{branch}"),
                    not_found(),
                );
                gh
            },
            format!("{PF} has no branch {branch}"),
        ),
    ];
    let mut bad = Vec::new();
    for (name, gh, want) in rows {
        pin_stop(name, &gh, &cfg, &protected, &want, &mut bad);
        // Each stop with two commits names both.
        if !name.contains("removed") && !name.contains("replaced") {
            let got = run(&gh, &FakeClock::new(), &cfg, &protected);
            if let GateOutcome::NeedsOwner(_, d) = &got
                && !(d.contains(OLD) && d.contains(NEW))
            {
                bad.push(format!("{name}: both commits not named: {d}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Any other form of address stops, and so does a `.gitmodules` that cannot be read plainly: the
/// address is shown escaped.
#[test]
fn other_addresses_stop() {
    let (_t, cfg, protected) = m39();
    let mut bad = Vec::new();
    for url in [
        "https://gitlab.com/Consultologist/consultologist-package-format",
        "git://github.com/Consultologist/consultologist-package-format",
        "http://github.com/Consultologist/consultologist-package-format",
        "https://github.com/Consultologist/consultologist-package-format/",
        "https://github.com/Consultologist/consultologist-package-format.git/",
        "https://user@github.com/Consultologist/consultologist-package-format",
        "https://github.com/Consultologist/consultologist-package-format/tree/main",
        "./consultologist-package-format",
        "../../Consultologist/consultologist-package-format",
        "../",
        "..",
        "/srv/git/consultologist-package-format",
        "file:///srv/git/consultologist-package-format",
        "git@github.com:/Consultologist/consultologist-package-format",
        "github.com:Consultologist/consultologist-package-format",
        "ssh://github.com/Consultologist/consultologist-package-format",
        "https://github.com/Consultologist/.git",
        "https://github.com/../consultologist-package-format",
    ] {
        let gh = pinned(
            &cfg,
            vec![sub(AT, OLD)],
            vec![sub(AT, NEW)],
            Some(&gitmodules(url)),
        );
        pin_stop(url, &gh, &cfg, &protected, url, &mut bad);
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A `.gitmodules` the gate cannot read the way git does stops, never guessed at: a quoted or
/// escaped value, a continued line, two addresses for one submodule, two submodules at one path,
/// a malformed section, a path with no address.
#[test]
fn unreadable_gitmodules_stop() {
    let (_t, cfg, protected) = m39();
    let url = "https://github.com/Consultologist/consultologist-package-format";
    let mut bad = Vec::new();
    for (name, text) in [
        (
            "a quoted address",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\n\turl = \"{url}\"\n"),
        ),
        (
            "an escape",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\n\turl = {url}\\\n"),
        ),
        (
            "a continued line",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\n\tbranch = main\\\n\turl = {url}\n"),
        ),
        (
            "two addresses",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\n\turl = {url}\n\turl = {url}\n"),
        ),
        (
            "two submodules at one path",
            format!(
                "[submodule \"a\"]\n\tpath = {AT}\n\turl = {url}\n[submodule \"b\"]\n\tpath = {AT}\n\turl = {url}\n"
            ),
        ),
        (
            "an old-style section",
            format!("[submodule.{AT}]\n\tpath = {AT}\n\turl = {url}\n"),
        ),
        (
            "a key on the section's line",
            format!("[submodule \"{AT}\"] path = {AT}\n\turl = {url}\n"),
        ),
        (
            "no address",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\n"),
        ),
        (
            "not UTF-8",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\n\turl = {url}\n\t# \u{0}\n"),
        ),
    ] {
        let mut bytes = text.into_bytes();
        if name == "not UTF-8" {
            bytes.push(0xff);
        }
        let gh = pinned(&cfg, vec![sub(AT, OLD)], vec![sub(AT, NEW)], Some(&bytes));
        pin_stop(name, &gh, &cfg, &protected, ".gitmodules", &mut bad);
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// What `.gitmodules` may hold besides: comments, other sections and keys, letter case in key
/// names, spaces around `=`.
#[test]
fn gitmodules_as_git_writes_it() {
    let (_t, cfg, protected) = m39();
    let text = format!(
        "# a comment\n; another\n[core]\n\turl = elsewhere\n[submodule \"{AT}\"]\n\tPath={AT}\n\
         \tURL = ../consultologist-package-format   # trailing\n\tbranch = main\n\n\
         [submodule \"agents\"]\n\tpath = external/agents\n\turl = ../consultologist-agents\n"
    );
    let mut gh = pinned(
        &cfg,
        vec![sub(AT, OLD)],
        vec![sub(AT, NEW)],
        Some(text.as_bytes()),
    );
    on_branch(&mut gh, &cfg, NEW, true);
    forward(&mut gh);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(got, merged_with(vec![moved_pin()]));
}

/// A path that holds a control character is shown escaped, never raw.
#[test]
fn a_path_is_shown_escaped() {
    let (_t, cfg, protected) = m39();
    let odd = "external/a\u{1b}[2Jb";
    let gh = pinned(&cfg, vec![sub(odd, OLD)], vec![], None);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    match &got {
        GateOutcome::NeedsOwner(OwnerReason::SubmodulePin, d) => {
            assert!(!d.contains('\u{1b}'), "{d}");
            assert!(d.contains("external/a\\x1b[2Jb"), "{d}");
        }
        other => panic!("{other:?}"),
    }
}

/// An outage while the pins are read is waited out, as every read of the gate is: it merges once
/// GitHub answers; at the last poll it is the driver's capped wait, and nothing is merged.
#[test]
fn pins_outage_is_waited_out() {
    use factoryctl::github::GhErrorKind::Unreachable;
    let (_t, mut cfg, protected) = m39();
    let outage = || kinded(None, "error connecting to api.github.com", Unreachable);
    let path = format!("{R}/compare/{}...{HEAD}?per_page=1", cfg.integration_branch);

    let mut gh = Script::good(&cfg).bare(&cfg);
    gh.on(Method::Get, &path, outage());
    common::pins::no_pins(&mut gh, &cfg, HEAD);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(got, merged_with(vec![]));
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);

    cfg.gate.check_minutes = 2;
    let mut gh = Script::good(&cfg).bare(&cfg);
    gh.on(Method::Get, &path, outage());
    // The head's tree, which the links' check reads first (#101), and its parent's, which the check
    // of its own commits reads (#100).
    common::pins::tree(&mut gh, &cfg, HEAD, vec![]);
    common::pins::tree(&mut gh, &cfg, PIN_BASE, vec![]);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    match &got {
        GateOutcome::Unreachable(t) => assert!(t.contains("merge base"), "{t}"),
        other => panic!("{other:?}"),
    }
    assert!(puts(&gh).is_empty());

    // In a content repository too.
    let mut gh = pinned(
        &cfg,
        vec![sub(AT, OLD)],
        vec![sub(AT, NEW)],
        Some(&pf_modules()),
    );
    branch_at(&mut gh, PF, &cfg.integration_branch, BRANCH_HEAD);
    compare(&mut gh, PF, NEW, BRANCH_HEAD, outage());
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(matches!(got, GateOutcome::Unreachable(_)), "{got:?}");
    assert!(puts(&gh).is_empty());
}

/// A tree that cannot be read otherwise (truncated) is never "no pin moved".
#[test]
fn truncated_tree_never_merges() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 1;
    let mut gh2 = Script::good(&cfg).bare(&cfg);
    gh2.on(
        Method::Get,
        &format!("{R}/compare/{}...{HEAD}?per_page=1", cfg.integration_branch),
        Ok(json!({"merge_base_commit": {"sha": PIN_BASE}})),
    );
    common::pins::tree(&mut gh2, &cfg, PIN_BASE, vec![]);
    // The gate's own read of the head's tree, for what the PR changes, is whole (0.5.0, #83);
    // the next, the last checks', is cut short.
    common::pins::tree(&mut gh2, &cfg, HEAD, vec![]);
    gh2.on(
        Method::Get,
        &format!("{R}/git/commits/{HEAD}"),
        Ok(json!({"tree": {"sha": "t-head"}})),
    );
    gh2.on(
        Method::Get,
        &format!("{R}/git/trees/t-head?recursive=1"),
        Ok(json!({"truncated": true, "tree": []})),
    );
    let got = run(&gh2, &FakeClock::new(), &cfg, &protected);
    // The commits' check reads the head's tree next: a tree cut short stops for the owner at once
    // (final review M2), never read again until the time runs out.
    match &got {
        GateOutcome::NeedsOwner(OwnerReason::CommitListShort, d)
            if d.contains("PR #12") && d.contains("truncated") => {}
        other => panic!("want commit_list_short, got {other:?}"),
    }
    assert!(puts(&gh2).is_empty());
}

/// The pins' check's tree of the merge base cut short stops for the owner too (final review M2).
#[test]
fn truncated_merge_base_tree_stops() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 1;
    // With a squash the commits' check reads nothing, so the pins' check is the one that reads
    // the merge base's tree.
    cfg.gate.merge_method = MergeMethod::Squash;
    let mut gh2 = Script::good(&cfg).bare(&cfg);
    common::pins::tree(&mut gh2, &cfg, HEAD, vec![]);
    gh2.on(
        Method::Get,
        &format!("{R}/compare/{}...{HEAD}?per_page=1", cfg.integration_branch),
        Ok(json!({"merge_base_commit": {"sha": PIN_BASE}})),
    );
    // The gate's own read of the merge base's tree, for what the PR changes, is whole (0.5.0,
    // #83); the pins' is cut short.
    common::pins::tree(&mut gh2, &cfg, PIN_BASE, vec![]);
    gh2.on(
        Method::Get,
        &format!("{R}/git/commits/{PIN_BASE}"),
        Ok(json!({"tree": {"sha": "t-base"}})),
    );
    gh2.on(
        Method::Get,
        &format!("{R}/git/trees/t-base?recursive=1"),
        Ok(json!({"truncated": true, "tree": []})),
    );
    let clock = FakeClock::new();
    let got = run(&gh2, &clock, &cfg, &protected);
    match &got {
        GateOutcome::NeedsOwner(OwnerReason::CommitListShort, d)
            if d.contains("PR #12") && d.contains(PIN_BASE) && d.contains("truncated") => {}
        other => panic!("want commit_list_short, got {other:?}"),
    }
    assert!(puts(&gh2).is_empty());
    assert!(clock.sleeps().is_empty(), "{:?}", clock.sleeps());
}

/// The pins are the last check: while anything else would not merge (checks running here), no
/// tree is read but the head's and its merge base's, once each, for what the PR changes.
#[test]
fn pins_read_only_when_all_else_would_merge() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 2;
    let mut script = Script::good(&cfg);
    script.runs = vec![(runs_path(HEAD), Ok(pending()))];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(
        matches!(got, GateOutcome::NotYet(WaitReason::Checks, _)),
        "{got:?}"
    );
    assert_eq!(pin_reads(&gh), 0, "{:?}", gh.calls());
    for path in gather_reads().iter().skip(1) {
        assert_eq!(count(&gh, path), 1, "{path}");
    }
}

// ---- round 1: `.gitmodules` changes (R6), the branch's commit id (R9), the reader, more rows ----

use common::pins::trees_with;

/// The second content repository the fixture lists.
const AGENTS: &str = "Consultologist/consultologist-agents";

/// The good script with the trees given in full, `.gitmodules` included where the caller puts it;
/// the integration branch's newest commit holds `integration` (the head's tree when `None`).
fn with_trees(
    cfg: &BuildConfig,
    base: Vec<Value>,
    at_head: Vec<Value>,
    integration: Option<Vec<Value>>,
    blobs: &[&[u8]],
) -> FakeGh {
    let mut gh = Script::good(cfg).bare(cfg);
    let integration = integration.unwrap_or_else(|| at_head.clone());
    trees_with(&mut gh, cfg, HEAD, base, at_head, integration, blobs);
    gh
}

fn modules_at(path: &str, url: &str) -> Vec<u8> {
    format!("[submodule \"{path}\"]\n\tpath = {path}\n\turl = {url}\n").into_bytes()
}

/// R6: a `.gitmodules` change with the pin unchanged is checked as a moved pin: an address now of a
/// repository not listed stops; one of another listed repository whose integration branch holds the
/// pin merges and is named; a renamed section with the same address and pin merges, naming nothing;
/// a changed path, a new section and an unreadable new `.gitmodules` are judged as well.
#[test]
fn gitmodules_changes_are_checked() {
    let (_t, cfg, protected) = m39();
    let pf = pf_modules();
    let elsewhere = gitmodules("https://github.com/Consultologist/elsewhere");
    let agents = gitmodules("../consultologist-agents");
    let renamed = format!(
        "[submodule \"renamed\"]\n\tpath = {AT}\n\turl = https://github.com/Consultologist/consultologist-package-format.git\n"
    )
    .into_bytes();
    let moved_path = modules_at("external/other", "../consultologist-package-format");
    let bad = b"[submodule \"x\"] path = y\n".to_vec();
    let same = |m: &[u8]| {
        (
            vec![sub(AT, OLD), file(".gitmodules", &pf)],
            vec![sub(AT, OLD), file(".gitmodules", m)],
        )
    };
    let unchanged = |repo: &str| Pin {
        path: AT.into(),
        repository: repo.into(),
        from: Some(OLD.into()),
        to: OLD.into(),
    };
    let mut bad_rows = Vec::new();

    // Stops.
    for (name, (base, head), blobs, want) in [
        (
            "an address now of a repository not listed",
            same(&elsewhere),
            vec![&pf[..], &elsewhere[..]],
            "Consultologist/elsewhere is not one of [content_repositories]",
        ),
        (
            "a changed path, the same pin",
            same(&moved_path),
            vec![&pf[..], &moved_path[..]],
            "names no submodule at this path",
        ),
        (
            "a new .gitmodules that cannot be read",
            same(&bad),
            vec![&pf[..], &bad[..]],
            ".gitmodules at",
        ),
    ] {
        let gh = with_trees(&cfg, base, head, None, &blobs);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        match &got {
            GateOutcome::NeedsOwner(OwnerReason::SubmodulePin, d) if d.contains(want) => {}
            other => bad_rows.push(format!("{name}: {other:?}")),
        }
        if !puts(&gh).is_empty() {
            bad_rows.push(format!("{name}: merged"));
        }
    }

    // Merges.
    let rows: Vec<(&str, FakeGh, Vec<Pin>)> = vec![
        (
            "an address now of another listed repository that has the pin",
            {
                let (base, head) = same(&agents);
                let mut gh = with_trees(&cfg, base, head, None, &[&pf, &agents]);
                on_branch_of(&mut gh, &cfg, AGENTS, OLD, true);
                gh
            },
            vec![unchanged(AGENTS)],
        ),
        (
            "a section renamed, the same address and pin",
            {
                let (base, head) = same(&renamed);
                with_trees(&cfg, base, head, None, &[&pf, &renamed])
            },
            vec![],
        ),
        (
            "a new section for a pin that had none",
            {
                let mut gh = with_trees(
                    &cfg,
                    vec![sub(AT, OLD)],
                    vec![sub(AT, OLD), file(".gitmodules", &pf)],
                    None,
                    &[&pf],
                );
                on_branch(&mut gh, &cfg, OLD, true);
                gh
            },
            vec![unchanged(PF)],
        ),
    ];
    for (name, gh, pins) in rows {
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        if got != merged_with(pins.clone()) {
            bad_rows.push(format!("{name}: {got:?}"));
        }
        if pins.is_empty()
            && gh
                .calls()
                .iter()
                .any(|(_, p, _)| p.contains("consultologist-"))
        {
            bad_rows.push(format!("{name}: a content repository was read"));
        }
    }
    assert!(bad_rows.is_empty(), "{bad_rows:#?}");
}

/// R9: "on the integration branch" is told by the branch's newest commit's id, never by its name: a
/// tag (or branch) named like it that holds the pin changes nothing.
#[test]
fn the_branch_is_compared_by_its_commit_id() {
    let (_t, cfg, protected) = m39();
    let branch = cfg.integration_branch.clone();
    let mut gh = pinned(
        &cfg,
        vec![sub(AT, OLD)],
        vec![sub(AT, NEW)],
        Some(&pf_modules()),
    );
    // What a name would say, if it were asked: a tag of that name at the pin.
    compare(&mut gh, PF, NEW, &branch, status("identical", 0));
    branch_at(&mut gh, PF, &branch, BRANCH_HEAD);
    compare(&mut gh, PF, NEW, BRANCH_HEAD, status("diverged", 2));
    gh.on(
        Method::Get,
        &format!("repos/{PF}/git/commits/{NEW}"),
        Ok(json!({"sha": NEW})),
    );
    let mut bad = Vec::new();
    pin_stop(
        "a tag named like the branch",
        &gh,
        &cfg,
        &protected,
        "is not on",
        &mut bad,
    );
    assert!(bad.is_empty(), "{bad:#?}");
    assert!(
        !gh.calls()
            .iter()
            .any(|(_, p, _)| p.contains(&format!("...{branch}"))),
        "{:?}",
        gh.calls()
    );
}

/// The reader trims only what git trims: a no-break space (or any other whitespace) in a key or a
/// value stops.
#[test]
fn other_whitespace_in_gitmodules_stops() {
    let (_t, cfg, protected) = m39();
    let url = "../consultologist-package-format";
    let mut bad = Vec::new();
    for (name, text) in [
        (
            "after a value",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\n\turl = {url}\u{a0}\n"),
        ),
        (
            "before a key",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\n\u{a0}url = {url}\n"),
        ),
        (
            "a line separator after a path",
            format!("[submodule \"{AT}\"]\n\tpath = {AT}\u{2028}\n\turl = {url}\n"),
        ),
    ] {
        let gh = pinned(
            &cfg,
            vec![sub(AT, OLD)],
            vec![sub(AT, NEW)],
            Some(text.as_bytes()),
        );
        pin_stop(name, &gh, &cfg, &protected, ".gitmodules", &mut bad);
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A `.gitmodules` that is not a plain file stops in words about `.gitmodules`, never a plan's.
#[test]
fn gitmodules_not_a_plain_file() {
    let (_t, cfg, protected) = m39();
    let mut bad = Vec::new();
    // A link to a file inside the project, which the check of the head's own commits reads (#100).
    let link = json!({"path": ".gitmodules", "mode": "120000", "type": "blob",
                      "sha": factoryctl::tamper::git_blob_sha(b"x")});
    let odd =
        json!({"path": ".gitmodules", "mode": "100600", "type": "blob", "sha": "dd".repeat(20)});
    for (name, entry) in [
        ("a link", link),
        ("a submodule", sub(".gitmodules", OLD)),
        ("of an unknown mode", odd),
        ("a folder", file(".gitmodules/x", b"x")),
    ] {
        let gh = with_trees(
            &cfg,
            vec![sub(AT, OLD)],
            vec![sub(AT, NEW), entry],
            None,
            &[b"x"],
        );
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        match &got {
            GateOutcome::NeedsOwner(OwnerReason::SubmodulePin, d)
                if d.contains(".gitmodules") && d.contains("plain file") && !d.contains("plan") => {
            }
            other => bad.push(format!("{name}: {other:?}")),
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Several submodules in one pull request: two good ones are both carried, in order; one good and
/// one not stops, naming the bad one.
#[test]
fn several_submodules() {
    let (_t, cfg, protected) = m39();
    const AT2: &str = "external/agents";
    let two = |second: &str| {
        let mut m = pf_modules();
        m.extend(modules_at(AT2, second));
        m
    };
    let good = two("../consultologist-agents");
    let mut gh = pinned(
        &cfg,
        vec![sub(AT, OLD), sub(AT2, OLD)],
        vec![sub(AT, NEW), sub(AT2, NEW)],
        Some(&good),
    );
    on_branch(&mut gh, &cfg, NEW, true);
    forward(&mut gh);
    on_branch_of(&mut gh, &cfg, AGENTS, NEW, true);
    compare(&mut gh, AGENTS, OLD, NEW, status("ahead", 0));
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    let second = Pin {
        path: AT2.into(),
        repository: AGENTS.into(),
        ..moved_pin()
    };
    // In path order: external/agents comes first.
    assert_eq!(got, merged_with(vec![second, moved_pin()]));

    let bad_one = two("../elsewhere");
    let mut gh = pinned(
        &cfg,
        vec![sub(AT, OLD), sub(AT2, OLD)],
        vec![sub(AT, NEW), sub(AT2, NEW)],
        Some(&bad_one),
    );
    on_branch(&mut gh, &cfg, NEW, true);
    forward(&mut gh);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    match &got {
        GateOutcome::NeedsOwner(OwnerReason::SubmodulePin, d) => {
            assert!(d.contains(&format!("submodule {AT2}")), "{d}");
            assert!(d.contains("Consultologist/elsewhere"), "{d}");
        }
        other => panic!("{other:?}"),
    }
    assert!(puts(&gh).is_empty());
}

/// A submodule moved to another path stops, as a removal of the old one.
#[test]
fn a_moved_submodule_stops() {
    let (_t, cfg, protected) = m39();
    let modules = modules_at("external/moved", "../consultologist-package-format");
    let gh = pinned(
        &cfg,
        vec![sub(AT, OLD)],
        vec![sub("external/moved", OLD)],
        Some(&modules),
    );
    let mut bad = Vec::new();
    pin_stop("moved", &gh, &cfg, &protected, "was removed", &mut bad);
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A failure of the reads in a content repository keeps its kind: an outage is waited out, any other
/// error is a GitHub error for the owner at the end of `check_minutes`; never a merge.
#[test]
fn content_read_failures_keep_their_kind() {
    use factoryctl::github::GhErrorKind::{Other, Rejected, Unreachable};
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 2;
    let branch = cfg.integration_branch.clone();
    let branches = format!("repos/{PF}/branches/{branch}");
    let commits = format!("repos/{PF}/git/commits/{NEW}");
    let mut bad = Vec::new();
    for (name, path, answer, outage) in [
        (
            "the branch, 403",
            &branches,
            kinded(Some(403), "Forbidden", Rejected),
            false,
        ),
        (
            "the branch, unreachable",
            &branches,
            kinded(None, "down", Unreachable),
            true,
        ),
        (
            "the commit, 422",
            &commits,
            kinded(Some(422), "Unprocessable", Other),
            false,
        ),
        (
            "the commit, unreachable",
            &commits,
            kinded(None, "down", Unreachable),
            true,
        ),
    ] {
        let mut gh = pinned(
            &cfg,
            vec![sub(AT, OLD)],
            vec![sub(AT, NEW)],
            Some(&pf_modules()),
        );
        if path == &commits {
            branch_at(&mut gh, PF, &branch, BRANCH_HEAD);
            compare(&mut gh, PF, NEW, BRANCH_HEAD, status("diverged", 1));
        }
        gh.on(Method::Get, path, answer);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        let ok = matches!(
            (&got, outage),
            (GateOutcome::Unreachable(_), true)
                | (GateOutcome::NeedsOwner(OwnerReason::GithubError, _), false)
        );
        if !ok || !puts(&gh).is_empty() {
            bad.push(format!("{name}: {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The integration branch's own `.gitmodules`: a submodule whose address there differs from the
/// pull request's is checked with both, and each must pass.
#[test]
fn the_integration_branchs_address_is_checked_too() {
    let (_t, cfg, protected) = m39();
    let pf = pf_modules();
    let integration = |m: &[u8]| Some(vec![sub(AT, OLD), file(".gitmodules", m)]);

    let elsewhere = gitmodules("https://github.com/Consultologist/elsewhere");
    let mut gh = with_trees(
        &cfg,
        vec![sub(AT, OLD)],
        vec![sub(AT, NEW), file(".gitmodules", &pf)],
        integration(&elsewhere),
        &[&pf, &elsewhere],
    );
    on_branch(&mut gh, &cfg, NEW, true);
    forward(&mut gh);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    match &got {
        GateOutcome::NeedsOwner(OwnerReason::SubmodulePin, d) => {
            assert!(d.contains("Consultologist/elsewhere is not one of"), "{d}");
            assert!(d.contains("on the integration branch"), "{d}");
        }
        other => panic!("{other:?}"),
    }
    assert!(puts(&gh).is_empty());

    let agents = gitmodules("../consultologist-agents");
    let mut gh = with_trees(
        &cfg,
        vec![sub(AT, OLD)],
        vec![sub(AT, NEW), file(".gitmodules", &pf)],
        integration(&agents),
        &[&pf, &agents],
    );
    on_branch(&mut gh, &cfg, NEW, true);
    forward(&mut gh);
    on_branch_of(&mut gh, &cfg, AGENTS, NEW, true);
    compare(&mut gh, AGENTS, OLD, NEW, status("ahead", 0));
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(got, merged_with(vec![moved_pin()]));
}

// Links a pull request adds (0.3.0, #101).

use common::links::{base_branch, link};

/// The good script, with the head's tree holding `links` (each can be read) beside `src/a.rs`, and
/// its merge base none of them, so the PR changes them all; the base branch holds `base`; no
/// submodule anywhere.
fn linked(cfg: &BuildConfig, links: &[(&str, &[u8])], base: Vec<Value>) -> FakeGh {
    linked_after(cfg, links, base, &|_| {})
}

/// [`linked`], with the answers `first` scripts served before the usual ones for the same paths.
fn linked_after(
    cfg: &BuildConfig,
    links: &[(&str, &[u8])],
    base: Vec<Value>,
    first: &dyn Fn(&mut FakeGh),
) -> FakeGh {
    let mut gh = Script::good(cfg).bare(cfg);
    first(&mut gh);
    let mut at_head = vec![file("src/a.rs", b"a")];
    at_head.extend(links.iter().map(|(p, t)| link(p, t)));
    let targets: Vec<&[u8]> = links.iter().map(|(_, t)| *t).collect();
    trees(&mut gh, cfg, HEAD, vec![], at_head, &targets);
    base_branch(&mut gh, cfg, base);
    gh
}

/// Every call that reads the pins (their merge base, a content repository); the gate's own
/// comparison for what the PR changes (0.5.0, #83) is not one.
fn pins_read(gh: &FakeGh) -> bool {
    gh.calls()
        .iter()
        .any(|(_, p, _)| p.contains("/compare/") && *p != gather_compare(HEAD))
}

/// Each kind of target #101 names stops for the owner (`link_out`), naming the path, the target and
/// why; nothing is merged and the pins are not read.
#[test]
fn links_out_stop() {
    let (_t, cfg, protected) = m39();
    let mut bad = Vec::new();
    for (path, target, why) in [
        ("docs/notes", "/home/builder", "its target is absolute"),
        (
            "tools/cfg",
            "../../.git/config",
            "it leads above the repository's root",
        ),
        ("x", ".git/config", "it leads into a .git directory"),
        (
            "x",
            "web/node_modules/a",
            "it leads into web/node_modules/a, among installed packages",
        ),
        (
            "docs/x",
            "../CLAUDE.md",
            "it leads to the protected path CLAUDE.md",
        ),
    ] {
        let gh = linked(&cfg, &[(path, target.as_bytes())], vec![]);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        let named = format!(
            "PR #12 adds a symbolic link that leads outside the project: {path} -> {target} ({why}"
        );
        match &got {
            GateOutcome::NeedsOwner(OwnerReason::LinkOut, d) if d.starts_with(&named) => {}
            other => bad.push(format!("{path} -> {target}: {other:?}")),
        }
        if !puts(&gh).is_empty() || pins_read(&gh) {
            bad.push(format!("{path} -> {target}: merged, or the pins were read"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Several links that lead out are all named, in path order; one inside is not.
#[test]
fn links_out_are_all_named() {
    let (_t, cfg, protected) = m39();
    let gh = linked(
        &cfg,
        &[("a", b"/etc"), ("b", b"../up"), ("c", b"src/a.rs")],
        vec![],
    );
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NeedsOwner(
            OwnerReason::LinkOut,
            "PR #12 adds symbolic links that lead outside the project: a -> /etc (its target is \
             absolute); b -> ../up (it leads above the repository's root)"
                .to_string()
        )
    );
}

/// A relative link inside the project merges, and so does a link the base branch holds at the same
/// path with the same target; the same path with another target stops.
#[test]
fn links_inside_or_the_owners_merge() {
    let (_t, cfg, protected) = m39();
    let gh = linked(&cfg, &[("lib/x", b"../src/a.rs")], vec![]);
    assert_eq!(
        run(&gh, &FakeClock::new(), &cfg, &protected),
        merged_with(vec![])
    );
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);

    let python: &[u8] = b"/usr/bin/python3";
    let gh = linked(
        &cfg,
        &[("venv/python", python)],
        vec![link("venv/python", python)],
    );
    assert_eq!(
        run(&gh, &FakeClock::new(), &cfg, &protected),
        merged_with(vec![])
    );

    let gh = linked(
        &cfg,
        &[("venv/python", python)],
        vec![link("venv/python", b"/usr/bin/python3.12")],
    );
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::LinkOut, d) => {
            assert!(
                d.contains("venv/python -> /usr/bin/python3 (its target is absolute)"),
                "{d}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert!(puts(&gh).is_empty());
}

/// A target with odd bytes is shown escaped, a backslash too: no raw control character reaches the
/// owner, and a long one is cut.
#[test]
fn odd_targets_are_shown_escaped() {
    let (_t, cfg, protected) = m39();
    let target: &[u8] = b"/a\nb\x1b[2J\\x0a\xff";
    let gh = linked(&cfg, &[("x\ty", target)], vec![]);
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::LinkOut, d) => {
            assert!(
                d.contains("x\\x09y -> /a\\x0ab\\x1b[2J\\x5cx0a\\xff ("),
                "{d}"
            );
            assert!(!d.chars().any(|c| c.is_control()), "{d}");
        }
        other => panic!("{other:?}"),
    }
    let long = format!("/{}", "a".repeat(400));
    let gh = linked(&cfg, &[("x", long.as_bytes())], vec![]);
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::LinkOut, d) => {
            assert!(d.contains(&format!("x -> /{}… (", "a".repeat(299))), "{d}");
            assert!(!d.contains(&"a".repeat(301)), "{d}");
        }
        other => panic!("{other:?}"),
    }
}

/// A read of the link's blob, the head's tree or the base branch that fails keeps its kind: an
/// outage is waited out (merged once GitHub answers; the driver's wait at the last poll), anything
/// else ends in `github_error`; never "no link leads out".
#[test]
fn link_reads_that_fail() {
    use factoryctl::github::GhErrorKind::{Other, Unreachable};
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 1;
    let target: &[u8] = b"../out";
    let blob = format!("{R}/git/blobs/{}", factoryctl::tamper::git_blob_sha(target));
    let base = format!("{R}/branches/{}", cfg.base_branch);
    let outage = || kinded(None, "error connecting to api.github.com", Unreachable);
    let mut bad = Vec::new();
    for (name, path, answer, waits) in [
        ("blob, outage", blob.clone(), outage(), true),
        (
            "blob, not found",
            blob.clone(),
            kinded(Some(404), "Not Found", Other),
            false,
        ),
        (
            "blob, no content",
            blob.clone(),
            Ok(json!({"encoding": "none"})),
            false,
        ),
        ("base branch, outage", base.clone(), outage(), true),
        (
            "base branch, refused",
            base.clone(),
            kinded(Some(403), "no", Other),
            false,
        ),
    ] {
        // At both polls of the minute.
        let gh = linked_after(&cfg, &[("x", target)], vec![], &|gh| {
            gh.on(Method::Get, &path, answer.clone());
            gh.on(Method::Get, &path, answer.clone());
        });
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        let ok = matches!(
            (&got, waits),
            (GateOutcome::Unreachable(_), true)
                | (GateOutcome::NeedsOwner(OwnerReason::GithubError, _), false)
        );
        if !ok || !puts(&gh).is_empty() {
            bad.push(format!("{name}: {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");

    // An outage that ends within check_minutes: the link is judged then.
    cfg.gate.check_minutes = 5;
    let gh = linked_after(&cfg, &[("x", target)], vec![], &|gh| {
        gh.on(Method::Get, &blob, outage());
    });
    let clock = FakeClock::new();
    match run(&gh, &clock, &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::LinkOut, d) => {
            assert!(d.contains("x -> ../out"), "{d}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);
}

/// The links are checked before the pins (F2): a PR with a link out and a pin the gate cannot accept
/// stops on the link.
#[test]
fn links_before_pins() {
    let (_t, cfg, protected) = m39();
    let mut gh = Script::good(&cfg).bare(&cfg);
    trees(
        &mut gh,
        &cfg,
        HEAD,
        vec![sub(AT, OLD)],
        vec![sub(AT, NEW), link("x", b"/etc")],
        &[b"/etc"],
    );
    base_branch(&mut gh, &cfg, vec![]);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(
        matches!(&got, GateOutcome::NeedsOwner(OwnerReason::LinkOut, d) if d.contains("x -> /etc")),
        "{got:?}"
    );
    assert!(!pins_read(&gh));
}

/// A plain file on the base branch that the pull request turns into a link of the same text is
/// not the owner's link: it stops.
#[test]
fn a_file_turned_into_a_link_stops() {
    let (_t, cfg, protected) = m39();
    let target: &[u8] = b"/etc/passwd";
    let gh = linked(
        &cfg,
        &[("notes", target)],
        vec![json!({"path": "notes", "mode": "100644", "type": "blob",
                    "sha": factoryctl::tamper::git_blob_sha(target)})],
    );
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::LinkOut, d) => {
            assert!(
                d.contains("notes -> /etc/passwd (its target is absolute)"),
                "{d}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert!(puts(&gh).is_empty());
}

// ---- 0.3.0, #100: a pull request's own commits ----

use common::commits::{commit_list_reads, commits, compare_path, listed, page};
use factoryctl::events::Squashed;

/// A commit of the pull request's that changes `CLAUDE.md`, which its head puts back.
const C1: &str = "c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";

fn squashed(commit: &str, path: &str) -> Squashed {
    Squashed {
        commit: commit.to_string(),
        path: path.to_string(),
    }
}

/// The good script, whose commits are `C1`, which changes the owner's `CLAUDE.md`, and the head,
/// which puts it back: the net change holds nothing protected.
fn restored(cfg: &BuildConfig, merge: Vec<Answer>) -> FakeGh {
    let mut script = Script::good(cfg);
    script.merge = merge;
    let mut gh = FakeGh::new();
    let claude = file("CLAUDE.md", b"the owner's\n");
    // The commits' answers first: FakeGh serves a path's answers in the order scripted.
    common::pins::tree(&mut gh, cfg, C1, vec![file("CLAUDE.md", b"a session's\n")]);
    commits(
        &mut gh,
        cfg,
        HEAD,
        vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])],
    );
    let rest = script.bare_after(cfg, gh);
    let mut gh = rest;
    trees(
        &mut gh,
        cfg,
        HEAD,
        vec![claude.clone()],
        vec![claude, file("src/a.rs", b"a change\n")],
        &[],
    );
    gh
}

fn merged_squashed(squashed: Vec<Squashed>) -> GateOutcome {
    GateOutcome::Merged {
        pr: 12,
        merge_sha: "merge-commit".to_string(),
        head_sha: HEAD.to_string(),
        pins: vec![],
        squashed,
    }
}

/// A protected file changed in one commit and put back in a later one: merged with a squash at the
/// approved head, whatever `merge_method` says, the commits and the path carried for the event.
#[test]
fn a_change_put_back_is_merged_with_a_squash() {
    let (_t, mut cfg, protected) = m39();
    for method in [MergeMethod::Merge, MergeMethod::Rebase] {
        cfg.gate.merge_method = method;
        let gh = restored(&cfg, vec![Ok(merged())]);
        assert_eq!(
            run(&gh, &FakeClock::new(), &cfg, &protected),
            merged_squashed(vec![squashed(C1, "CLAUDE.md"), squashed(HEAD, "CLAUDE.md")])
        );
        assert_eq!(puts(&gh), [fields("squash", HEAD)]);
    }
}

/// An ordinary pull request uses `merge_method`, and carries no squashed commit.
#[test]
fn an_ordinary_pull_request_uses_merge_method() {
    let (_t, mut cfg, protected) = m39();
    for (method, word) in [
        (MergeMethod::Merge, "merge"),
        (MergeMethod::Rebase, "rebase"),
    ] {
        cfg.gate.merge_method = method;
        let gh = good(&cfg);
        assert_eq!(
            run(&gh, &FakeClock::new(), &cfg, &protected),
            merged_squashed(vec![])
        );
        assert_eq!(puts(&gh), [fields(word, HEAD)]);
        assert_eq!(commit_list_reads(&gh, &cfg), 1);
    }
}

/// With `merge_method = "squash"` the check is not needed and not made.
#[test]
fn no_commit_is_read_with_squash() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.merge_method = MergeMethod::Squash;
    let gh = restored(&cfg, vec![Ok(merged())]);
    assert_eq!(
        run(&gh, &FakeClock::new(), &cfg, &protected),
        merged_squashed(vec![])
    );
    assert_eq!(puts(&gh), [fields("squash", HEAD)]);
    assert_eq!(commit_list_reads(&gh, &cfg), 0);
}

/// GitHub refuses the squash the gate needs (squash merges not allowed on the repository, or by a
/// ruleset): the run stops at once, naming the commits, and nothing is merged another way.
#[test]
fn a_refused_squash_stops_at_once() {
    let (_t, cfg, protected) = m39();
    for refusal in [
        http(405, "Squash merges are not allowed on this repository."),
        http(
            405,
            "Repository rule violations found\n\nThis branch must use an allowed merge method",
        ),
    ] {
        let gh = restored(&cfg, vec![refusal]);
        match run(&gh, &FakeClock::new(), &cfg, &protected) {
            GateOutcome::NeedsOwner(OwnerReason::MergeRefused, d) => {
                assert!(d.contains(&format!("CLAUDE.md in {C1}")), "{d}");
                assert!(d.contains(&format!("CLAUDE.md in {HEAD}")), "{d}");
                assert!(d.contains("squash"), "{d}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(puts(&gh), [fields("squash", HEAD)]);
    }
}

/// A squash whose result is unknown keeps the commits, so the merge found afterwards still names them.
#[test]
fn a_squash_whose_result_is_unknown_keeps_the_commits() {
    use factoryctl::github::GhErrorKind::Unreachable;
    let (_t, cfg, protected) = m39();
    let gh = restored(&cfg, vec![kinded(None, "connection reset", Unreachable)]);
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::MergeUnknown {
            pr: 12,
            head_sha,
            squashed: s,
            ..
        } => {
            assert_eq!(head_sha, HEAD);
            assert_eq!(s, [squashed(C1, "CLAUDE.md"), squashed(HEAD, "CLAUDE.md")]);
        }
        other => panic!("{other:?}"),
    }
}

/// A list GitHub cuts short stops for the owner, and nothing is merged.
#[test]
fn a_commit_list_cut_short_stops() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &compare_path(&cfg, HEAD, 1),
        page(3, vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])]),
    );
    let mut gh = Script::good(&cfg).bare_after(&cfg, gh);
    common::pins::no_pins(&mut gh, &cfg, HEAD);
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::CommitListShort, d) => {
            assert!(d.starts_with("PR #12: "), "{d}");
            assert!(d.contains("2 of its 3 commits"), "{d}");
        }
        other => panic!("{other:?}"),
    }
    assert!(puts(&gh).is_empty());
}

/// The commits are read only when everything else would merge, after the links and before the pins:
/// a stop on them reads no pin.
#[test]
fn commits_come_after_the_links_and_before_the_pins() {
    let (_t, mut cfg, protected) = m39();
    // Checks still running: nothing of the commits is read.
    cfg.gate.check_minutes = 2;
    let mut script = Script::good(&cfg);
    script.runs = vec![(runs_path(HEAD), Ok(pending()))];
    let gh = script.fake(&cfg);
    run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(commit_list_reads(&gh, &cfg), 0);
    // A stop on the commits: no merge base of the pins is read.
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &compare_path(&cfg, HEAD, 1),
        page(MAX + 1, vec![]),
    );
    let mut gh = Script::good(&cfg).bare_after(&cfg, gh);
    common::pins::no_pins(&mut gh, &cfg, HEAD);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(
        matches!(
            got,
            GateOutcome::NeedsOwner(OwnerReason::CommitListShort, _)
        ),
        "{got:?}"
    );
    let pins_base = format!("{R}/compare/{}...{HEAD}?per_page=1", cfg.integration_branch);
    assert_eq!(count(&gh, &pins_base), 0, "{:?}", gh.calls());
}

const MAX: u64 = factoryctl::gate::commits::MAX_COMMITS;

/// The commits' read failing on an outage at the last poll is waited out by the driver; failing
/// otherwise is the owner's, and nothing is merged either way.
#[test]
fn a_commit_read_that_fails_never_merges() {
    use factoryctl::github::GhErrorKind::{Other, Unreachable};
    for (kind, waits) in [(Unreachable, true), (Other, false)] {
        let (_t, mut cfg, protected) = m39();
        cfg.gate.check_minutes = 2;
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &compare_path(&cfg, HEAD, 1),
            kinded(Some(502), "scripted", kind),
        );
        let mut gh = Script::good(&cfg).bare_after(&cfg, gh);
        common::pins::no_pins(&mut gh, &cfg, HEAD);
        let got = run(&gh, &FakeClock::new(), &cfg, &protected);
        match (&got, waits) {
            (GateOutcome::Unreachable(t), true)
            | (GateOutcome::NeedsOwner(OwnerReason::GithubError, t), false) => {
                assert!(t.contains("the commits of PR head"), "{t}")
            }
            _ => panic!("{got:?}"),
        }
        assert!(puts(&gh).is_empty());
    }
}

// ---- 0.5.0, #83: what a pull request changes, from the trees ----

use std::collections::BTreeMap;

/// How many times each tree was read.
fn tree_reads(gh: &FakeGh) -> BTreeMap<String, usize> {
    let mut reads = BTreeMap::new();
    for (_, p, _) in gh.calls() {
        if p.contains("/git/trees/") {
            *reads.entry(p).or_default() += 1;
        }
    }
    reads
}

/// The good script, with the merge base's tree `base` and the head's `at_head`, read by every
/// check alike; nothing on the base branch.
fn changing(cfg: &BuildConfig, base: Vec<Value>, at_head: Vec<Value>) -> FakeGh {
    let mut gh = Script::good(cfg).bare(cfg);
    trees(&mut gh, cfg, HEAD, base, at_head, &[]);
    base_branch(&mut gh, cfg, vec![]);
    gh
}

/// A protected path in the head's tree only is a change the gate finds from the trees alone.
#[test]
fn protected_change_found_from_trees() {
    let (_t, cfg, protected) = m39();
    let gh = changing(
        &cfg,
        vec![file("src/a.rs", b"a")],
        vec![file("src/a.rs", b"a"), file(".github/x.yml", b"on: push")],
    );
    assert_eq!(
        run(&gh, &FakeClock::new(), &cfg, &protected),
        GateOutcome::NeedsOwner(
            OwnerReason::ProtectedPath,
            "PR #12 changes protected paths: .github/x.yml".to_string()
        )
    );
    assert!(puts(&gh).is_empty());
}

/// The M39 rename, end to end with the trees: `CLAUDE.md` at the merge base, the same blob at
/// `docs/claude.md` only at the head, is a change to `CLAUDE.md`.
#[test]
fn renamed_away_from_protected_stops() {
    let (_t, cfg, protected) = m39();
    let gh = changing(
        &cfg,
        vec![file("CLAUDE.md", b"rules")],
        vec![file("docs/claude.md", b"rules")],
    );
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::ProtectedPath, d) => {
            assert!(
                d.starts_with("PR #12 changes protected paths: CLAUDE.md"),
                "{d}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert!(puts(&gh).is_empty());
}

/// 3,001 files under `src/`, more than GitHub's list of a pull request's files would give.
fn many_files() -> Vec<Value> {
    (0..3001)
        .map(|i| file(&format!("src/f{i}.rs"), b"f"))
        .collect()
}

/// A pull request that adds more than 3,000 files, none protected, merges at the checked head.
#[test]
fn more_than_3000_files_merges() {
    let (_t, cfg, protected) = m39();
    let gh = changing(&cfg, vec![], many_files());
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(
        matches!(&got, GateOutcome::Merged { head_sha, .. } if head_sha == HEAD),
        "{got:?}"
    );
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);
}

/// With one protected file among more than 3,000, the gate stops and names it.
#[test]
fn more_than_3000_files_one_protected_stops() {
    let (_t, cfg, protected) = m39();
    let mut at_head = many_files();
    at_head.push(file(".github/z.yml", b"on: push"));
    let gh = changing(&cfg, vec![], at_head);
    assert_eq!(
        run(&gh, &FakeClock::new(), &cfg, &protected),
        GateOutcome::NeedsOwner(
            OwnerReason::ProtectedPath,
            "PR #12 changes protected paths: .github/z.yml".to_string()
        )
    );
    assert!(puts(&gh).is_empty());
}

/// A head that is not a commit id is never put in a path nor cached: a failed read, never a merge.
#[test]
fn odd_head_sha_never_merges() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 1;
    let mut script = Script::good(&cfg);
    script.details = vec![Ok(detail(&cfg, "../../x"))];
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    github_error(&got, "\"../../x\", not a commit id");
    assert!(puts(&gh).is_empty());
    assert!(!gh.calls().iter().any(|(_, p, _)| p.contains("../")));
}

/// With the integration branch merged into the area's branch, the merge base is the integration
/// branch's newest commit: a protected file the integration branch gained, which the head holds
/// too, is not the PR's change, and it merges.
#[test]
fn merge_base_after_integration_merged_in() {
    use common::pins::INTEGRATION_HEAD;
    let (_t, mut cfg, protected) = m39();
    // With a squash the commits' check reads nothing.
    cfg.gate.merge_method = MergeMethod::Squash;
    let mut script = Script::good(&cfg);
    script.merge_base = Ok(json!({"merge_base_commit": {"sha": INTEGRATION_HEAD}}));
    let mut gh = script.bare(&cfg);
    let integration = vec![file("src/a.rs", b"a"), file(".github/y.yml", b"on: push")];
    let mut at_head = integration.clone();
    at_head.push(file("src/b.rs", b"b"));
    common::pins::tree(&mut gh, &cfg, INTEGRATION_HEAD, integration);
    common::pins::tree(&mut gh, &cfg, HEAD, at_head);
    // The pins' merge base is the same commit.
    gh.on(
        Method::Get,
        &format!("{R}/compare/{}...{HEAD}?per_page=1", cfg.integration_branch),
        Ok(json!({"merge_base_commit": {"sha": INTEGRATION_HEAD}})),
    );
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(matches!(got, GateOutcome::Merged { .. }), "{got:?}");
    assert_eq!(puts(&gh), [fields("squash", HEAD)]);
}

/// The trees are read once per commit, never again at a later poll: four polls read no more trees
/// than one, and the merge base is read at every poll.
#[test]
fn trees_read_once_across_polls() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 5;
    let once = good(&cfg);
    assert!(matches!(
        run(&once, &FakeClock::new(), &cfg, &protected),
        GateOutcome::Merged { .. }
    ));

    let mut script = Script::good(&cfg);
    script.runs = vec![
        (runs_path(HEAD), Ok(pending())),
        (runs_path(HEAD), Ok(pending())),
        (runs_path(HEAD), Ok(pending())),
        (runs_path(HEAD), Ok(green())),
    ];
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    assert!(matches!(
        run(&gh, &clock, &cfg, &protected),
        GateOutcome::Merged { .. }
    ));
    assert_eq!(clock.sleeps().len(), 3);
    assert_eq!(count(&gh, &gather_compare(HEAD)), 4);
    assert_eq!(tree_reads(&gh), tree_reads(&once));
    // Before the last poll's comparison, each tree was read once, at the first.
    let calls = gh.calls();
    let last = calls
        .iter()
        .rposition(|(_, p, _)| *p == gather_compare(HEAD))
        .unwrap();
    for tree in [PIN_BASE, HEAD] {
        let path = format!("{R}/git/trees/tree-{tree}?recursive=1");
        let before = calls
            .get(..last)
            .unwrap()
            .iter()
            .filter(|c| c.1 == path)
            .count();
        assert_eq!(before, 1, "{path}");
    }
}

/// A head that moves between polls has its tree read once; the merge base's, already read, is not
/// read again.
#[test]
fn new_head_reads_new_tree() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.details = vec![
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD)),
        Ok(detail(&cfg, HEAD2)),
    ];
    script.runs = vec![
        (runs_path(HEAD), Ok(pending())),
        (runs_path(HEAD2), Ok(green())),
    ];
    let moved = script.fake(&cfg);
    let got = run(&moved, &FakeClock::new(), &cfg, &protected);
    assert!(
        matches!(&got, GateOutcome::Merged { head_sha, .. } if head_sha == HEAD2),
        "{got:?}"
    );

    // The same merge of HEAD2 at the first poll: the moved run read HEAD's tree besides, once.
    let mut script = Script::good(&cfg);
    script.details = vec![Ok(detail(&cfg, HEAD2))];
    script.runs = vec![(runs_path(HEAD2), Ok(green()))];
    let direct = script.fake(&cfg);
    assert!(matches!(
        run(&direct, &FakeClock::new(), &cfg, &protected),
        GateOutcome::Merged { .. }
    ));
    let mut want = tree_reads(&direct);
    *want
        .entry(format!("{R}/git/trees/tree-{HEAD}?recursive=1"))
        .or_default() += 1;
    assert_eq!(tree_reads(&moved), want);
}

/// An outage on the gate's read of the head's commit, for its tree, is waited out and the read made
/// again, never cached as an empty tree: one 502 then merges; one that lasts is `Unreachable`, and
/// nothing is merged.
#[test]
fn tree_read_outage_retried_not_cached() {
    let (_t, mut cfg, protected) = m39();
    let commit = format!("{R}/git/commits/{HEAD}");
    let outage = || {
        kinded(
            Some(502),
            "Server Error",
            factoryctl::github::GhErrorKind::Busy,
        )
    };

    let mut gh = FakeGh::new();
    gh.on(Method::Get, &commit, outage());
    common::pins::tree(&mut gh, &cfg, HEAD, vec![file("src/a.rs", b"a")]);
    let mut gh = Script::good(&cfg).bare_after(&cfg, gh);
    common::commits::one_commit(&mut gh, &cfg, HEAD);
    common::pins::no_pins(&mut gh, &cfg, HEAD);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert!(matches!(got, GateOutcome::Merged { .. }), "{got:?}");
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);
    assert!(count(&gh, &commit) >= 2);
    assert_eq!(puts(&gh), [fields("merge", HEAD)]);

    cfg.gate.check_minutes = 2;
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &commit, outage());
    common::pins::tree(&mut gh, &cfg, PIN_BASE, vec![]);
    let gh = Script::good(&cfg).bare_after(&cfg, gh);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert!(
        matches!(&got, GateOutcome::Unreachable(t) if t.starts_with("reading the tree of PR #12's head")),
        "{got:?}"
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60); 2]);
    assert_eq!(count(&gh, &commit), 3);
    assert!(puts(&gh).is_empty());
}

/// A tree GitHub cut short, the head's or the merge base's, stops for the owner at once
/// (`commit_list_short`), naming it; never read again until the time runs out.
#[test]
fn truncated_head_tree_stops() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 5;
    let mut gh = Script::good(&cfg).bare(&cfg);
    common::pins::tree(&mut gh, &cfg, PIN_BASE, vec![]);
    gh.on(
        Method::Get,
        &format!("{R}/git/commits/{HEAD}"),
        Ok(json!({"tree": {"sha": "t-head"}})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/t-head?recursive=1"),
        Ok(json!({"truncated": true, "tree": []})),
    );
    let clock = FakeClock::new();
    match run(&gh, &clock, &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::CommitListShort, d) => {
            assert!(d.contains(&format!("PR head {HEAD}")), "{d}");
            assert!(d.contains("PR #12") && d.contains("truncated"), "{d}");
            assert!(d.contains("merge it yourself"), "{d}");
            assert!(!d.contains("split"), "{d}");
        }
        other => panic!("{other:?}"),
    }
    assert!(clock.sleeps().is_empty(), "{:?}", clock.sleeps());
    assert!(puts(&gh).is_empty());
}

/// [`truncated_head_tree_stops`], for the merge base's tree.
#[test]
fn truncated_base_tree_stops() {
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 5;
    let mut gh = Script::good(&cfg).bare(&cfg);
    common::pins::tree(&mut gh, &cfg, HEAD, vec![]);
    gh.on(
        Method::Get,
        &format!("{R}/git/commits/{PIN_BASE}"),
        Ok(json!({"tree": {"sha": "t-base"}})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/t-base?recursive=1"),
        Ok(json!({"truncated": true, "tree": []})),
    );
    let clock = FakeClock::new();
    match run(&gh, &clock, &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::CommitListShort, d) => {
            assert!(
                d.contains(&format!("the merge base {PIN_BASE} of PR #12")),
                "{d}"
            );
            assert!(d.contains("truncated"), "{d}");
        }
        other => panic!("{other:?}"),
    }
    assert!(clock.sleeps().is_empty(), "{:?}", clock.sleeps());
    assert!(puts(&gh).is_empty());
}

/// An outage on the comparison at every poll is waited out by the driver, never "nothing
/// changed".
#[test]
fn compare_outage_waits() {
    use factoryctl::github::GhErrorKind::Busy;
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 2;
    let mut script = Script::good(&cfg);
    script.merge_base = kinded(Some(502), "Bad Gateway", Busy);
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    match run(&gh, &clock, &cfg, &protected) {
        GateOutcome::Unreachable(t) => {
            assert!(t.contains("PR #12: reading the merge base of"), "{t}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(count(&gh, &gather_compare(HEAD)), 3);
    assert!(puts(&gh).is_empty());
    assert!(tree_reads(&gh).is_empty());
}

/// A comparison that names no merge base at the last poll needs the owner.
#[test]
fn compare_missing_merge_base_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.merge_base = Ok(json!({"status": "ahead"}));
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    github_error(&got, "merge_base_commit");
    assert!(puts(&gh).is_empty());
}

/// The integration branch that cannot be read on an outage is waited out; nothing is compared.
#[test]
fn integration_branch_unreadable_waits() {
    use factoryctl::github::GhErrorKind::Busy;
    let (_t, mut cfg, protected) = m39();
    cfg.gate.check_minutes = 2;
    let mut first = FakeGh::new();
    let branch = format!("{R}/branches/{}", cfg.integration_branch);
    for _ in 0..3 {
        first.on(Method::Get, &branch, kinded(Some(502), "Bad Gateway", Busy));
    }
    let gh = Script::good(&cfg).bare_after(&cfg, first);
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::Unreachable(t) => assert!(
            t.contains(&format!("reading branch {}", cfg.integration_branch)),
            "{t}"
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(count(&gh, &gather_compare(HEAD)), 0);
    assert!(puts(&gh).is_empty());
}

/// A whole merge reads no file list of the pull request (GitHub's stops at 3,000 files).
#[test]
fn no_files_endpoint_read() {
    let (_t, cfg, protected) = m39();
    let gh = good(&cfg);
    assert!(matches!(
        run(&gh, &FakeClock::new(), &cfg, &protected),
        GateOutcome::Merged { .. }
    ));
    let files: Vec<String> = gh
        .calls()
        .into_iter()
        .map(|c| c.1)
        .filter(|p| p.contains("/files"))
        .collect();
    assert!(files.is_empty(), "{files:?}");
}

/// The links' check judges the head's tree the gate read for what the PR changes: a link under
/// `src/` that leads out stops, and the head's tree was read once.
#[test]
fn links_use_shared_tree() {
    let (_t, cfg, protected) = m39();
    let gh = linked(&cfg, &[("src/l", b"../../out")], vec![]);
    match run(&gh, &FakeClock::new(), &cfg, &protected) {
        GateOutcome::NeedsOwner(OwnerReason::LinkOut, d) => {
            assert!(d.contains("src/l -> ../../out"), "{d}")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        count(&gh, &format!("{R}/git/trees/tree-{HEAD}?recursive=1")),
        1
    );
}

/// A link the PR deletes is a changed path the head's tree does not hold: its blob is not read,
/// and the PR merges.
#[test]
fn deleted_link_not_read() {
    let (_t, cfg, protected) = m39();
    let gh = changing(
        &cfg,
        vec![file("src/a.rs", b"a"), link("src/old", b"/etc")],
        vec![file("src/a.rs", b"a")],
    );
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert!(matches!(got, GateOutcome::Merged { .. }), "{got:?}");
    assert!(
        !gh.calls().iter().any(|c| c.1.contains("/git/blobs/")),
        "{:?}",
        gh.calls()
    );
}

//! The gate run through `FakeGh` and a fake clock: gathering, waiting for checks, merging exactly
//! the checked head, and never merging on doubt.

mod common;

use std::cell::{Cell, RefCell};
use std::time::Duration;

use factoryctl::config::{BuildConfig, MergeMethod};
use factoryctl::events::{OwnerReason, WaitReason};
use factoryctl::gate::run::{Clock, GateOutcome, run_gate};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method, parse_time};
use factoryctl::protected::Protected;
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
    fn now(&self) -> OffsetDateTime {
        self.now.get()
    }

    fn sleep(&self, d: Duration) {
        self.sleeps.borrow_mut().push(d);
        let step = time::Duration::try_from(d).unwrap();
        self.now.set(self.now.get() + step);
    }
}

fn started() -> OffsetDateTime {
    parse_time("2026-11-20T10:00:00Z").unwrap()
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
const FILES: &str = "repos/Consultologist/Consultologist-Blazor/pulls/12/files?per_page=100&page=1";
const MERGE: &str = "repos/Consultologist/Consultologist-Blazor/pulls/12/merge";
const COMMENTS: &str = "repos/Consultologist/Consultologist-Blazor/issues/5/comments?since=2026-11-20T10%3A00%3A00Z&per_page=100&page=1";

fn runs_path(sha: &str) -> String {
    format!("{R}/commits/{sha}/check-runs?per_page=100&page=1")
}

fn detail(cfg: &BuildConfig, sha: &str) -> Value {
    json!({
        "number": 12,
        "draft": false,
        "head": {"sha": sha, "ref": "m39-area-03"},
        "base": {"ref": cfg.integration_branch},
        "labels": [{"name": "m39-area"}],
        "changed_files": 2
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

/// What FakeGh answers, path by path; answers for one path are served in order, the last repeats.
struct Script {
    prs: Answer,
    details: Vec<Answer>,
    files: Answer,
    runs: Vec<(String, Answer)>,
    comments: Answer,
    merge: Vec<Answer>,
}

impl Script {
    /// A PR that passes every rule, checks green, merge succeeds.
    fn good(cfg: &BuildConfig) -> Script {
        Script {
            prs: Ok(json!([{"number": 12}])),
            details: vec![Ok(detail(cfg, HEAD))],
            files: Ok(json!([{"filename": "src/a.rs"}, {"filename": "src/b.rs"}])),
            runs: vec![(runs_path(HEAD), Ok(green()))],
            comments: Ok(json!([])),
            merge: vec![Ok(merged())],
        }
    }

    fn fake(self, cfg: &BuildConfig) -> FakeGh {
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &pulls_path(cfg), self.prs);
        for d in self.details {
            gh.on(Method::Get, DETAIL, d);
        }
        gh.on(Method::Get, FILES, self.files);
        for (path, r) in self.runs {
            gh.on(Method::Get, &path, r);
        }
        gh.on(Method::Get, COMMENTS, self.comments);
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
    run_gate(gh, clock, cfg, protected, AREA, ISSUE, started())
}

fn not_yet(got: &GateOutcome, reason: WaitReason, want: &str) {
    match got {
        GateOutcome::NotYet(r, s) if *r == reason && s.contains(want) => {}
        other => panic!("want NotYet({reason:?}) containing {want:?}, got {other:?}"),
    }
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
    script.files = http(502, "Bad Gateway");
    let gh = script.fake(&cfg);
    let got = run(&gh, &FakeClock::new(), &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            "reading the files of PR #12: GitHub: Bad Gateway (HTTP 502)".to_string()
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
    let rows: [(&str, Edit, &str); 5] = [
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
            "files",
            |s| s.files = http(403, "rate limit"),
            "reading the files of PR #12",
        ),
        (
            "runs",
            |s| s.runs = vec![(runs_path(HEAD), http(403, "rate limit"))],
            "reading the check runs of PR #12 at 0123456789abcdef0123456789abcdef01234567",
        ),
        (
            "comments",
            |s| s.comments = http(403, "rate limit"),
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
    assert_eq!(
        got,
        GateOutcome::NotYet(
            WaitReason::MergeFailed,
            "merging PR #12 failed: GitHub: Head branch was modified. Review and try the merge again. (HTTP 409)"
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
    not_yet(&got, WaitReason::MergeFailed, "merging PR #12 failed");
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
    script.files = http(502, "Bad Gateway");
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = run(&gh, &clock, &cfg, &protected);
    assert_eq!(
        got,
        GateOutcome::NeedsOwner(
            OwnerReason::GithubError,
            "reading the files of PR #12: GitHub: Bad Gateway (HTTP 502)".to_string()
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
    let mut labelled = detail(&cfg, HEAD);
    labelled["labels"] = json!([{"name": "m39-area"}, {"name": "needs-decision"}]);
    let gh = changed_before_merge(&cfg, labelled);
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
        }
    );
    assert_eq!(count(&gh, FILES), 2, "the files were not read again");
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

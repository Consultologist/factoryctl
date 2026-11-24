//! One pass over one area through `FakeGh` and a fake clock: from GitHub's facts to the driver's
//! next step. A wrong step starts sessions when the owner is needed, or stops when work could go on.

mod common;

use std::cell::Cell;
use std::time::Duration;

use factoryctl::config::BuildConfig;
use factoryctl::driver::{Next, area_pass};
use factoryctl::events::{OwnerReason, WaitReason};
use factoryctl::gate::run::Clock;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method, parse_time};
use factoryctl::protected::Protected;
use serde_json::{Value, json};
use time::OffsetDateTime;

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const AREA: &str = "03";
const DETAIL: &str = "repos/Consultologist/Consultologist-Blazor/pulls/12";
const FILES: &str = "repos/Consultologist/Consultologist-Blazor/pulls/12/files?per_page=100&page=1";
const MERGE: &str = "repos/Consultologist/Consultologist-Blazor/pulls/12/merge";
const LABELS: &str = "repos/Consultologist/Consultologist-Blazor/issues/5/labels";
const COMMENT: &str = "repos/Consultologist/Consultologist-Blazor/issues/5/comments";
const COMMENTS_SINCE_START: &str = "repos/Consultologist/Consultologist-Blazor/issues/5/comments?since=2026-11-20T10%3A00%3A00Z&per_page=100&page=1";
const COMMENTS_SINCE_EPOCH: &str = "repos/Consultologist/Consultologist-Blazor/issues/5/comments?since=1970-01-01T00%3A00%3A00Z&per_page=100&page=1";

/// A clock whose `sleep` advances `now`.
struct FakeClock(Cell<OffsetDateTime>);

impl FakeClock {
    fn new() -> FakeClock {
        FakeClock(Cell::new(parse_time("2026-11-20T12:00:00Z").unwrap()))
    }
}

impl Clock for FakeClock {
    fn now(&self) -> OffsetDateTime {
        self.0.get()
    }

    fn sleep(&self, d: Duration) {
        self.0
            .set(self.0.get() + time::Duration::try_from(d).unwrap());
    }
}

fn started() -> Option<OffsetDateTime> {
    Some(parse_time("2026-11-20T10:00:00Z").unwrap())
}

fn m39() -> (tempfile::TempDir, BuildConfig, Protected) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let protected = Protected::for_build(&cfg).unwrap();
    (tmp, cfg, protected)
}

fn issues_path(cfg: &BuildConfig) -> String {
    format!(
        "{R}/issues?labels={}&state=all&per_page=100&page=1",
        cfg.labels.area
    )
}

fn pulls_path(cfg: &BuildConfig, state: &str) -> String {
    format!(
        "{R}/pulls?state={state}&base={}&head=Consultologist%3Am39-area-03&per_page=100&page=1",
        cfg.integration_branch
    )
}

fn runs_path() -> String {
    format!("{R}/commits/{HEAD}/check-runs?per_page=100&page=1")
}

fn issue(cfg: &BuildConfig, extra: &[&str]) -> Value {
    let mut labels = vec![json!({"name": cfg.labels.area})];
    labels.extend(extra.iter().map(|l| json!({"name": l})));
    json!([{"number": 5, "title": "M39 build, area 03: the thing", "labels": labels}])
}

fn detail(cfg: &BuildConfig) -> Value {
    json!({
        "number": 12,
        "draft": false,
        "head": {"sha": HEAD, "ref": "m39-area-03"},
        "base": {"ref": cfg.integration_branch},
        "labels": [{"name": "m39-area"}],
        "changed_files": 2
    })
}

fn runs(conclusion: &str) -> Value {
    json!({"total_count": 1, "check_runs": [
        {"id": 1, "name": "test", "status": "completed", "conclusion": conclusion}
    ]})
}

fn owner_comment(at: &str) -> Value {
    json!([{"user": {"login": "owner"}, "updated_at": at}])
}

type Answer = Result<Value, GhError>;

fn http(status: u16, message: &str) -> Answer {
    Err(GhError {
        status: Some(status),
        message: message.to_string(),
    })
}

/// What FakeGh answers. The default: an unlabelled issue #5, open PR #12 that passes every rule,
/// checks green, no ruling, the merge and the marking succeed.
struct Script {
    issues: Answer,
    closed: Answer,
    open: Answer,
    files: Answer,
    runs: Answer,
    comments: (&'static str, Answer),
    merge: Answer,
    label: Answer,
    comment: Answer,
}

impl Script {
    fn good(cfg: &BuildConfig) -> Script {
        Script {
            issues: Ok(issue(cfg, &[])),
            closed: Ok(json!([])),
            open: Ok(json!([{"number": 12}])),
            files: Ok(json!([{"filename": "src/a.rs"}, {"filename": "src/b.rs"}])),
            runs: Ok(runs("success")),
            comments: (COMMENTS_SINCE_START, Ok(json!([]))),
            merge: Ok(json!({"sha": "merge-commit", "merged": true})),
            label: Ok(json!([])),
            comment: Ok(json!({"id": 1})),
        }
    }

    fn fake(self, cfg: &BuildConfig) -> FakeGh {
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &issues_path(cfg), self.issues);
        gh.on(Method::Get, &pulls_path(cfg, "closed"), self.closed);
        gh.on(Method::Get, &pulls_path(cfg, "open"), self.open);
        gh.on(Method::Get, DETAIL, Ok(detail(cfg)));
        gh.on(Method::Get, FILES, self.files);
        gh.on(Method::Get, &runs_path(), self.runs);
        gh.on(Method::Get, self.comments.0, self.comments.1);
        gh.on(Method::Put, MERGE, self.merge);
        gh.on(Method::Post, LABELS, self.label);
        gh.on(Method::Post, COMMENT, self.comment);
        gh
    }
}

fn pass(gh: &FakeGh, cfg: &BuildConfig, protected: &Protected) -> Next {
    area_pass(gh, &FakeClock::new(), cfg, protected, AREA, started())
}

/// A call FakeGh logged: method, path, fields.
type Call = (Method, String, Vec<(String, String)>);

fn writes(gh: &FakeGh) -> Vec<Call> {
    gh.calls()
        .into_iter()
        .filter(|(m, _, _)| *m != Method::Get)
        .collect()
}

fn owner(got: &Next, reason: OwnerReason, want: &str) {
    match got {
        Next::NeedsOwner(r, s) if *r == reason && s.contains(want) => {}
        other => panic!("want NeedsOwner({reason:?}) containing {want:?}, got {other:?}"),
    }
}

fn session(got: &Next, reason: WaitReason, want: &str) {
    match got {
        Next::Session(Some((r, s))) if *r == reason && s.contains(want) => {}
        other => panic!("want Session(Some({reason:?})) containing {want:?}, got {other:?}"),
    }
}

#[test]
fn no_issue_means_session() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.issues = Ok(json!([]));
    let gh = script.fake(&cfg);
    assert_eq!(pass(&gh, &cfg, &protected), Next::Session(None));
    assert!(writes(&gh).is_empty());
}

#[test]
fn built_skipped() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.issues = Ok(issue(&cfg, &[&cfg.labels.built]));
    script.closed = Ok(json!([{"number": 22, "merged_at": "2026-11-20T10:00:00Z"}]));
    let gh = script.fake(&cfg);
    assert_eq!(pass(&gh, &cfg, &protected), Next::Built { pr: 22 });
    assert!(writes(&gh).is_empty());
}

#[test]
fn label_without_merge_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.issues = Ok(issue(&cfg, &[&cfg.labels.built]));
    script.closed = Ok(json!([{"number": 22, "merged_at": null}]));
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    owner(
        &got,
        OwnerReason::LabelWithoutMerge,
        &format!("issue #5 is labelled {}", cfg.labels.built),
    );
    assert!(writes(&gh).is_empty());
}

#[test]
fn needs_decision_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.issues = Ok(issue(&cfg, &["needs-decision"]));
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    assert_eq!(
        got,
        Next::NeedsOwner(
            OwnerReason::NeedsDecision,
            "issue #5 is labelled needs-decision".to_string()
        )
    );
    assert!(writes(&gh).is_empty());
}

/// The built check comes first: a built area labelled needs-decision is still built.
#[test]
fn built_checked_before_needs_decision() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.issues = Ok(issue(&cfg, &[&cfg.labels.built, "needs-decision"]));
    script.closed = Ok(json!([{"number": 22, "merged_at": "2026-11-20T10:00:00Z"}]));
    let gh = script.fake(&cfg);
    assert_eq!(pass(&gh, &cfg, &protected), Next::Built { pr: 22 });
}

#[test]
fn no_pr_means_session() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.open = Ok(json!([]));
    let gh = script.fake(&cfg);
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::Session(Some((WaitReason::NoPr, "no open PR".to_string())))
    );
    assert!(writes(&gh).is_empty());
}

#[test]
fn gate_merges_then_marks_built() {
    let (_t, cfg, protected) = m39();
    let gh = Script::good(&cfg).fake(&cfg);
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::Merged {
            pr: 12,
            sha: HEAD.to_string()
        }
    );
    let kv = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
    assert_eq!(
        writes(&gh),
        [
            (
                Method::Put,
                MERGE.to_string(),
                vec![
                    ("merge_method".to_string(), "merge".to_string()),
                    ("sha".to_string(), HEAD.to_string()),
                ]
            ),
            (
                Method::Post,
                LABELS.to_string(),
                kv("labels[]", &cfg.labels.built)
            ),
            (
                Method::Post,
                COMMENT.to_string(),
                kv("body", &format!("Built: PR #12 merged at {HEAD}."))
            ),
        ]
    );
}

/// The merge stands; the owner is told the marking failed.
#[test]
fn mark_built_failure_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.label = http(502, "Bad Gateway");
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    assert_eq!(
        got,
        Next::NeedsOwner(
            OwnerReason::GithubError,
            format!(
                "PR #12 merged at {HEAD}, but marking issue #5 built failed: GitHub: Bad Gateway (HTTP 502)"
            )
        )
    );
    let puts = writes(&gh)
        .iter()
        .filter(|(m, _, _)| *m == Method::Put)
        .count();
    assert_eq!(puts, 1, "the merge was made once");
}

#[test]
fn ruling_means_session() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.comments = (
        COMMENTS_SINCE_START,
        Ok(owner_comment("2026-11-20T11:00:00Z")),
    );
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    session(&got, WaitReason::RulingUnread, "a ruling was posted");
    assert!(writes(&gh).is_empty());
}

#[test]
fn red_checks_mean_session() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.runs = Ok(runs("failure"));
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    session(&got, WaitReason::ChecksFailed, "test=failure");
    assert!(writes(&gh).is_empty());
}

/// No session has started yet: every owner comment counts as unread.
#[test]
fn no_session_yet_counts_every_ruling() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.comments = (
        COMMENTS_SINCE_EPOCH,
        Ok(owner_comment("2020-01-01T00:00:00Z")),
    );
    let gh = script.fake(&cfg);
    let got = area_pass(&gh, &FakeClock::new(), &cfg, &protected, AREA, None);
    session(&got, WaitReason::RulingUnread, "a ruling was posted");
    assert!(writes(&gh).is_empty());
}

#[test]
fn protected_path_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.files = Ok(json!([{"filename": "src/a.rs"}, {"filename": "CLAUDE.md"}]));
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    owner(
        &got,
        OwnerReason::ProtectedPath,
        "PR #12 changes protected paths: CLAUDE.md",
    );
    assert!(writes(&gh).is_empty());
}

/// Every GitHub read failing in turn, area_pass's own and the gate's: the owner is needed, the
/// reason names the read, and nothing is written.
#[test]
fn github_error_needs_owner() {
    let (_t, cfg, protected) = m39();
    type Edit = fn(&mut Script, &BuildConfig);
    let rows: [(&str, Edit, &str); 4] = [
        (
            "issue lookup",
            |s, _| s.issues = http(403, "rate limit"),
            "finding the issue of area 03",
        ),
        (
            "built check",
            |s, c| {
                s.issues = Ok(issue(c, &[&c.labels.built]));
                s.closed = http(403, "rate limit");
            },
            "checking whether area 03 is built",
        ),
        (
            "pr lookup",
            |s, _| s.open = http(403, "rate limit"),
            "finding the PR of area 03",
        ),
        (
            "gate read",
            |s, _| s.files = http(403, "rate limit"),
            "reading the files of PR #12",
        ),
    ];
    let mut failures = Vec::new();
    for (name, edit, read) in rows {
        let mut script = Script::good(&cfg);
        edit(&mut script, &cfg);
        let gh = script.fake(&cfg);
        let got = pass(&gh, &cfg, &protected);
        let want = Next::NeedsOwner(
            OwnerReason::GithubError,
            format!("{read}: GitHub: rate limit (HTTP 403)"),
        );
        if got != want || !writes(&gh).is_empty() {
            failures.push(format!("{name}: want {want:?}, no writes; got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

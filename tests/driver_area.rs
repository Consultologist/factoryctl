//! One pass over one area through `FakeGh` and a fake clock: from GitHub's facts to the driver's
//! next step. A wrong step starts sessions when the owner is needed, or stops when work could go on.

mod common;

use std::cell::{Cell, RefCell};
use std::time::Duration;

use factoryctl::config::{Author, BuildConfig};
use factoryctl::driver::{Next, area_pass};
use factoryctl::events::{OwnerReason, WaitReason};
use factoryctl::gate::run::Clock;
use factoryctl::github::fake::{FakeGh, comment, comments_answer, first_page};
use factoryctl::github::{GhError, Method, parse_time};
use factoryctl::protected::Protected;
use factoryctl::state::StatePaths;
use factoryctl::state::comments::{AreaRecord, Known};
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
const MERGED_DETAIL: &str = "repos/Consultologist/Consultologist-Blazor/pulls/22";
const MERGE_COMMIT: &str = "fedcba9876543210fedcba9876543210fedcba98";
const REPAIRED_HEAD: &str = "1111111111111111111111111111111111111111";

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
        self.now
            .set(self.now.get() + time::Duration::try_from(d).unwrap());
    }
}

/// What the driver knows of area 03's comments: issue #5, none yet.
fn record() -> AreaRecord {
    AreaRecord {
        issue: Some(5),
        ..AreaRecord::default()
    }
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
    json!([{"number": 5, "title": "M39 build, area 03: the thing", "labels": labels, "state": "open"}])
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

/// The owner's comment 11 on issue #5.
fn owner_comment() -> Value {
    comments_answer(vec![comment(11, Some("owner"), "a ruling")], vec![])
}

type Answer = Result<Value, GhError>;

fn http(status: u16, message: &str) -> Answer {
    Err(GhError {
        status: Some(status),
        message: message.to_string(),
        kind: factoryctl::github::GhErrorKind::Other,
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
    comments: Answer,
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
            comments: Ok(comments_answer(vec![], vec![])),
            merge: Ok(json!({"sha": "merge-commit", "merged": true})),
            label: Ok(json!([])),
            comment: Ok(json!({"id": 1})),
        }
    }

    /// The script, with no submodule at the head nor at its merge base.
    fn fake(self, cfg: &BuildConfig) -> FakeGh {
        let mut gh = self.bare(cfg);
        common::pins::no_pins(&mut gh, cfg, HEAD);
        gh
    }

    /// The script, without the pins' answers.
    fn bare(self, cfg: &BuildConfig) -> FakeGh {
        let mut gh = FakeGh::new();
        // The head's own commits: one, the head itself, on the pins' merge base (0.3.0, #100).
        common::commits::one_commit(&mut gh, cfg, HEAD);
        gh.on(Method::Get, &issues_path(cfg), self.issues);
        gh.on(Method::Get, &pulls_path(cfg, "closed"), self.closed);
        gh.on(Method::Get, &pulls_path(cfg, "open"), self.open);
        gh.on(Method::Get, DETAIL, Ok(detail(cfg)));
        gh.on(Method::Get, FILES, self.files);
        gh.on(Method::Get, &runs_path(), self.runs);
        gh.on_comments(&first_page(5), self.comments);
        gh.on(Method::Put, MERGE, self.merge);
        gh.on(Method::Post, LABELS, self.label);
        gh.on(Method::Post, COMMENT, self.comment);
        gh
    }
}

fn pass(gh: &FakeGh, cfg: &BuildConfig, protected: &Protected) -> Next {
    area_pass(
        gh,
        &FakeClock::new(),
        cfg,
        protected,
        AREA,
        &record(),
        &StatePaths::for_build(cfg),
    )
}

/// A call FakeGh logged: method, path, fields.
type Call = (Method, String, Vec<(String, String)>);

fn writes(gh: &FakeGh) -> Vec<Call> {
    gh.calls()
        .into_iter()
        .filter(|(m, _, _)| *m != Method::Get)
        .collect()
}

fn owner(got: &Next, reason: OwnerReason, pr: Option<u64>, want: &str) {
    match got {
        Next::NeedsOwner(r, p, s) if *r == reason && *p == pr && s.contains(want) => {}
        other => panic!("want NeedsOwner({reason:?}, {pr:?}) containing {want:?}, got {other:?}"),
    }
}

fn session(got: &Next, reason: WaitReason, pr: Option<u64>, want: &str) {
    match got {
        Next::Session(Some((r, p, s))) if *r == reason && *p == pr && s.contains(want) => {}
        other => {
            panic!("want Session(Some({reason:?}, {pr:?})) containing {want:?}, got {other:?}")
        }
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
        None,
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
            None,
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
    assert!(writes(&gh).is_empty());
}

#[test]
fn no_pr_means_session() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.open = Ok(json!([]));
    let gh = script.fake(&cfg);
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::Session(Some((WaitReason::NoPr, None, "no open PR".to_string())))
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
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD.to_string(),
            pins: vec![],
            squashed: vec![],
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
                kv(
                    "body",
                    &format!("Built: PR #12 merged as merge-commit (head {HEAD}).")
                )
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
        Next::MergedNotMarked {
            pr: 12,
            detail: "PR #12 merged as merge-commit, but marking issue #5 built failed: GitHub: Bad Gateway (HTTP 502)"
                .to_string(),
            squashed: vec![],
        }
    );
    let puts = writes(&gh)
        .iter()
        .filter(|(m, _, _)| *m == Method::Put)
        .count();
    assert_eq!(puts, 1, "the merge was made once");
}

/// A ruling not in the record, or recorded and not read: another session (`ruling_unread`).
#[test]
fn ruling_means_session() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.comments = Ok(owner_comment());
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    session(&got, WaitReason::RulingUnread, Some(12), "comment 11");
    assert!(writes(&gh).is_empty());
    let mut unread = record();
    unread.comments.push(Known {
        id: 11,
        body: "a ruling".into(),
        last_edited_at: None,
        edits: vec![],
        read: false,
    });
    let got = area_pass(
        &gh,
        &FakeClock::new(),
        &cfg,
        &protected,
        AREA,
        &unread,
        &StatePaths::for_build(&cfg),
    );
    session(&got, WaitReason::RulingUnread, Some(12), "comment 11");
    let mut read = unread.clone();
    read.comments[0].read = true;
    let got = area_pass(
        &gh,
        &FakeClock::new(),
        &cfg,
        &protected,
        AREA,
        &read,
        &StatePaths::for_build(&cfg),
    );
    assert!(matches!(got, Next::Merged { .. }), "got {got:?}");
}

/// One issue per area (decision 17): matching issues stop the pass for the owner, with no
/// session, naming who created each, whoever files the issues.
#[test]
fn two_issues_need_owner() {
    for issues_by in [Author::Session, Author::Owner] {
        let (_t, mut cfg, protected) = m39();
        cfg.areas.issues_by = issues_by;
        let mut script = Script::good(&cfg);
        script.issues = Ok(json!([
            {"number": 5, "title": "M39 build, area 03: the thing", "labels": [], "state": "open",
             "user": {"login": "owner", "type": "User"}},
            {"number": 8, "title": "M39 build, area 03: again", "labels": [], "state": "closed",
             "user": {"login": "session-bot", "type": "User"}},
            {"number": 9, "title": "M39 build, area 03: more", "labels": [], "state": "open",
             "user": null}
        ]));
        let gh = script.fake(&cfg);
        let got = pass(&gh, &cfg, &protected);
        owner(
            &got,
            OwnerReason::IssueAmbiguous,
            None,
            "#5 (created by owner), #8 (created by session-bot), #9 (created by someone GitHub \
             does not name)",
        );
        // Closing one is not enough: a closed issue still counts (#8).
        owner(
            &got,
            OwnerReason::IssueAmbiguous,
            None,
            "; retitle all but one, or take the area label off, then run again",
        );
        assert!(writes(&gh).is_empty());
    }
}

/// Area 03's issue #5, with GitHub's `user` as given (`None`: the field is missing).
fn issue_by(cfg: &BuildConfig, extra: &[&str], user: Option<Value>) -> Value {
    let mut list = issue(cfg, extra);
    if let Some(user) = user {
        list[0]["user"] = user;
    }
    list
}

/// Accounts that are not the owner, as GitHub's `user`, and how a stop names them.
fn others() -> Vec<(Option<Value>, &'static str)> {
    vec![
        (
            Some(json!({"login": "session-bot", "type": "User"})),
            "created by session-bot",
        ),
        (
            Some(json!({"login": "owner", "type": "Bot"})),
            "created by owner (Bot)",
        ),
        (
            Some(json!({"login": "owner", "type": "Organization"})),
            "created by owner (Organization)",
        ),
        (
            Some(json!({"login": "owner"})),
            "created by someone GitHub does not name",
        ),
        (Some(Value::Null), "created by someone GitHub does not name"),
        (None, "created by someone GitHub does not name"),
        (
            Some(json!({"login": "a\nb\u{1b}[2J\u{202e}", "type": "User"})),
            "created by a\\x0ab\\x1b[2J\\u{202e}",
        ),
    ]
}

/// The pass stops with `issue_missing`, its detail holding every one of `words`, and wrote nothing.
#[track_caller]
fn issue_missing(gh: &FakeGh, got: &Next, words: &[&str]) {
    let Next::NeedsOwner(reason, None, detail) = got else {
        panic!("want a stop for the owner, got {got:?}");
    };
    assert_eq!(reason.as_str(), "issue_missing", "{detail}");
    for word in words {
        assert!(detail.contains(word), "no {word:?} in {detail}");
    }
    assert!(writes(gh).is_empty());
}

/// `issues_by = "owner"` (0.3.0, #64): an area without an issue stops, naming the title and the
/// label the issue needs. With "session" it gets a session (`no_issue_means_session`).
#[test]
fn the_owner_files_the_issue_first() {
    let (_t, mut cfg, protected) = m39();
    cfg.areas.issues_by = Author::Owner;
    let mut script = Script::good(&cfg);
    script.issues = Ok(json!([]));
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    let label = format!("the label {}", cfg.labels.area);
    issue_missing(
        &gh,
        &got,
        &[
            "\"M39 build, area 03: <subject>\"",
            &label,
            "no session was started or counted",
        ],
    );
}

/// One pass over area 03 whose issue #5 the session's account filed, with no open pull request and PR
/// #22 merged, `edit` applied; and the same with `issues_by = "session"`.
fn merged_for_both(edit: impl Fn(&mut Script, &BuildConfig)) -> [(Next, Vec<Call>); 2] {
    [Author::Owner, Author::Session].map(|issues_by| {
        let (_t, mut cfg, protected) = m39();
        cfg.areas.issues_by = issues_by;
        let gh = merged_pr(&cfg, |s| {
            let user = json!({"login": "session-bot", "type": "User"});
            s.issues = Ok(issue_by(&cfg, &[], Some(user)));
            edit(s, &cfg);
        });
        (pass(&gh, &cfg, &protected), writes(&gh))
    })
}

/// A merged area without the built label is marked built whoever filed its issue, on the evidence and
/// with the writes of `issues_by = "session"`; what stops the repair there stops it here.
#[test]
fn a_merged_area_is_marked_built_whoever_filed_its_issue() {
    for (user, named) in others() {
        let [(got, wrote), (as_session, its_writes)] =
            merged_for_both(|s, cfg| s.issues = Ok(issue_by(cfg, &[], user.clone())));
        assert!(
            matches!(&got, Next::Repaired { pr: 22, merge_sha, head_sha, .. }
                if merge_sha == MERGE_COMMIT && head_sha == REPAIRED_HEAD),
            "{named}: {got:?}"
        );
        assert_eq!(got, as_session, "{named}");
        assert_eq!(wrote, its_writes, "{named}");
        assert_eq!(wrote.len(), 2, "{named}");
    }
    type Edit = fn(&mut Script, &BuildConfig);
    let rows: [(&str, Edit, &str); 4] = [
        (
            "needs a decision",
            |s, c| {
                let user = json!({"login": "session-bot", "type": "User"});
                s.issues = Ok(issue_by(c, &[&c.labels.needs_decision], Some(user)));
            },
            "NeedsDecision",
        ),
        (
            "open pull requests unread",
            |s, _| s.open = http(403, "no"),
            "finding the PR of area 03",
        ),
        (
            "merged pull requests unread",
            |s, _| s.closed = http(403, "no"),
            "looking for a merged PR of area 03",
        ),
        (
            "the marking fails",
            |s, _| s.label = http(403, "no"),
            "MergedNotMarked",
        ),
    ];
    for (name, edit, want) in rows {
        let [owners, sessions] = merged_for_both(edit);
        assert_eq!(owners, sessions, "{name}");
        assert!(
            format!("{:?}", owners.0).contains(want),
            "{name}: {owners:?}"
        );
    }
}

/// An area in progress whose issue someone else filed: the detail says that its work stays, and what
/// to do about the pull request's text, which nothing here reads. Without any work it says neither.
#[test]
fn the_work_of_an_area_in_progress_stays() {
    let branch = format!("{R}/git/ref/heads/m39-area-03");
    let head = || Ok(json!({"object": {"sha": HEAD}}));
    let none = || Ok(json!([]));
    let unmerged = || Ok(json!([{"number": 22, "merged_at": null}]));
    // The open pull requests, the closed ones, the branch (`None`: there is none), the words.
    type Row = (
        &'static str,
        Answer,
        Answer,
        Option<Answer>,
        Vec<&'static str>,
    );
    let rows: Vec<Row> = vec![
        (
            "an open pull request",
            Ok(json!([{"number": 12}])),
            none(),
            Some(head()),
            vec![
                "the area's work stays",
                "PR #12",
                "branch m39-area-03",
                "if that text names #5, name the new issue there instead",
            ],
        ),
        (
            "an open pull request after a merged one",
            Ok(json!([{"number": 12}])),
            Ok(json!([{"number": 22, "merged_at": "2026-11-20T10:00:00Z"}])),
            Some(head()),
            vec!["the area's work stays", "PR #12"],
        ),
        (
            "a branch",
            none(),
            unmerged(),
            Some(head()),
            vec![
                "the area's work stays",
                "branch m39-area-03",
                "its pull request should name the new issue, not #5",
            ],
        ),
        ("nothing", none(), none(), None, vec![]),
    ];
    for (name, open, closed, at, words) in rows {
        let (_t, mut cfg, protected) = m39();
        cfg.areas.issues_by = Author::Owner;
        let mut script = Script::good(&cfg);
        let user = json!({"login": "session-bot", "type": "User"});
        script.issues = Ok(issue_by(&cfg, &[], Some(user)));
        (script.open, script.closed) = (open, closed);
        let mut gh = script.fake(&cfg);
        if let Some(at) = at {
            gh.on(Method::Get, &branch, at);
        }
        let got = pass(&gh, &cfg, &protected);
        issue_missing(&gh, &got, &["#5 was created by session-bot"]);
        issue_missing(&gh, &got, &words);
        if words.is_empty() {
            let text = format!("{got:?}");
            assert!(!text.contains("work stays"), "{name}: {text}");
        }
    }
    // A branch that cannot be read is an error, never "no work".
    let (_t, mut cfg, protected) = m39();
    cfg.areas.issues_by = Author::Owner;
    let mut script = Script::good(&cfg);
    (script.open, script.closed) = (none(), none());
    let mut gh = script.fake(&cfg);
    gh.on(Method::Get, &branch, http(403, "no"));
    let got = pass(&gh, &cfg, &protected);
    owner(&got, OwnerReason::GithubError, None, "branch of area 03");
}

/// An unbuilt area's issue by anyone but the owner stops before the gate, though its open pull request
/// passes every rule; with `issues_by = "session"` nobody asks who created it.
#[test]
fn an_issue_by_someone_else_is_not_the_owners() {
    for (user, named) in others() {
        let (_t, mut cfg, protected) = m39();
        let fake = |cfg: &BuildConfig| {
            let mut script = Script::good(cfg);
            script.issues = Ok(issue_by(cfg, &[], user.clone()));
            script.fake(cfg)
        };
        let gh = fake(&cfg);
        let got = pass(&gh, &cfg, &protected);
        assert!(
            matches!(got, Next::Merged { pr: 12, .. }),
            "{named}: {got:?}"
        );

        cfg.areas.issues_by = Author::Owner;
        let gh = fake(&cfg);
        let got = pass(&gh, &cfg, &protected);
        let label = format!("the label {}", cfg.labels.area);
        issue_missing(
            &gh,
            &got,
            &["#5", named, "\"M39 build, area 03: <subject>\"", &label],
        );
    }
}

/// The owner's own issue goes on to the gate, whatever the letter case of the login.
#[test]
fn the_owners_issue_goes_on() {
    for login in ["owner", "OwNeR"] {
        let (_t, mut cfg, protected) = m39();
        cfg.areas.issues_by = Author::Owner;
        let mut script = Script::good(&cfg);
        let user = json!({"login": login, "type": "User"});
        script.issues = Ok(issue_by(&cfg, &[], Some(user)));
        let gh = script.fake(&cfg);
        let got = pass(&gh, &cfg, &protected);
        assert!(
            matches!(got, Next::Merged { pr: 12, .. }),
            "{login}: {got:?}"
        );
    }
}

/// Whether an area is built never depends on who created its issue; the label without a merge stays
/// a stop of its own.
#[test]
fn a_built_area_is_not_asked_who_created_its_issue() {
    for (user, named) in others() {
        for merged in [true, false] {
            let (_t, mut cfg, protected) = m39();
            cfg.areas.issues_by = Author::Owner;
            let mut script = Script::good(&cfg);
            script.issues = Ok(issue_by(&cfg, &[&cfg.labels.built], user.clone()));
            let at = merged.then_some("2026-11-20T10:00:00Z");
            script.closed = Ok(json!([{"number": 22, "merged_at": at}]));
            let gh = script.fake(&cfg);
            let got = pass(&gh, &cfg, &protected);
            if merged {
                assert_eq!(got, Next::Built { pr: 22 }, "{named}");
            } else {
                owner(&got, OwnerReason::LabelWithoutMerge, None, "issue #5");
            }
            assert!(writes(&gh).is_empty());
        }
    }
}

#[test]
fn red_checks_mean_session() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.runs = Ok(runs("failure"));
    let gh = script.fake(&cfg);
    let got = pass(&gh, &cfg, &protected);
    session(&got, WaitReason::ChecksFailed, Some(12), "test=failure");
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
        Some(12),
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
    let rows: [(&str, Edit, &str, Option<u64>); 4] = [
        (
            "issue lookup",
            |s, _| s.issues = http(403, "rate limit"),
            "finding the issue of area 03",
            None,
        ),
        (
            "built check",
            |s, c| {
                s.issues = Ok(issue(c, &[&c.labels.built]));
                s.closed = http(403, "rate limit");
            },
            "checking whether area 03 is built",
            None,
        ),
        (
            "pr lookup",
            |s, _| s.open = http(403, "rate limit"),
            "finding the PR of area 03",
            None,
        ),
        (
            "gate read",
            |s, _| s.files = http(403, "rate limit"),
            "reading the files of PR #12",
            Some(12),
        ),
    ];
    let mut failures = Vec::new();
    for (name, edit, read, pr) in rows {
        let mut script = Script::good(&cfg);
        edit(&mut script, &cfg);
        let gh = script.fake(&cfg);
        let got = pass(&gh, &cfg, &protected);
        let want = Next::NeedsOwner(
            OwnerReason::GithubError,
            pr,
            format!("{read}: GitHub: rate limit (HTTP 403)"),
        );
        if got != want || !writes(&gh).is_empty() {
            failures.push(format!("{name}: want {want:?}, no writes; got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// No open PR, PR #22 from the area branch merged (its merge commit `MERGE_COMMIT`), the issue
/// not labelled built; `edit` changes the script first.
fn merged_pr(cfg: &BuildConfig, edit: impl FnOnce(&mut Script)) -> FakeGh {
    let mut gh = merged_pr_with(cfg, edit);
    common::pins::merged_no_pins(&mut gh, cfg, MERGE_COMMIT, REPAIRED_HEAD);
    gh
}

/// [`merged_pr`] unchanged, without the answers for the merge's pins.
fn merged_pr_bare(cfg: &BuildConfig) -> FakeGh {
    merged_pr_with(cfg, |_| {})
}

fn merged_pr_with(cfg: &BuildConfig, edit: impl FnOnce(&mut Script)) -> FakeGh {
    let mut script = Script::good(cfg);
    script.open = Ok(json!([]));
    script.closed = Ok(json!([{"number": 22, "merged_at": "2026-11-20T10:00:00Z"}]));
    edit(&mut script);
    let mut gh = script.bare(cfg);
    gh.on(
        Method::Get,
        MERGED_DETAIL,
        Ok(json!({"number": 22, "merge_commit_sha": MERGE_COMMIT, "head": {"sha": REPAIRED_HEAD}})),
    );
    gh
}

/// A run that merged but failed to label (or a merge call that timed out after merging): the
/// label and the comment are written, and the area is built.
#[test]
fn merged_without_label_repaired() {
    // A merge found afterwards stands, though no session read the area's approved plan.
    for approved_plans in [false, true] {
        merged_without_label_is_repaired(approved_plans);
    }
}

fn merged_without_label_is_repaired(approved_plans: bool) {
    let (_t, mut cfg, protected) = m39();
    if approved_plans {
        cfg.areas.plans = factoryctl::config::Plans::ByOwner {
            stop_on_change: true,
            approved: Default::default(),
        };
    }
    let gh = merged_pr(&cfg, |_| {});
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::Repaired {
            pr: 22,
            merge_sha: MERGE_COMMIT.to_string(),
            head_sha: REPAIRED_HEAD.to_string(),
            pins: vec![],
            pins_unknown: false,
            pins_refused: false,
        }
    );
    let kv = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
    assert_eq!(
        writes(&gh),
        [
            (
                Method::Post,
                LABELS.to_string(),
                kv("labels[]", &cfg.labels.built)
            ),
            (
                Method::Post,
                COMMENT.to_string(),
                kv(
                    "body",
                    &format!("Built: PR #22 merged as {MERGE_COMMIT} (head {REPAIRED_HEAD}).")
                )
            ),
        ]
    );
}

#[test]
fn repair_label_failure_needs_owner() {
    let (_t, cfg, protected) = m39();
    let gh = merged_pr(&cfg, |s| s.label = http(502, "Bad Gateway"));
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::MergedNotMarked {
            pr: 22,
            detail: format!(
                "PR #22 merged as {MERGE_COMMIT}, but marking issue #5 built failed: GitHub: Bad Gateway (HTTP 502)"
            ),
            squashed: vec![],
        }
    );
}

#[test]
fn merged_lookup_error_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.open = Ok(json!([]));
    script.closed = http(502, "Bad Gateway");
    let gh = script.fake(&cfg);
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::NeedsOwner(
            OwnerReason::GithubError,
            None,
            "looking for a merged PR of area 03: GitHub: Bad Gateway (HTTP 502)".to_string()
        )
    );
    assert!(writes(&gh).is_empty());
}

/// The merge commit of the merged PR cannot be read: the owner is needed, nothing written.
#[test]
fn merge_commit_read_error_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.open = Ok(json!([]));
    script.closed = Ok(json!([{"number": 22, "merged_at": "2026-11-20T10:00:00Z"}]));
    let mut gh = script.fake(&cfg);
    gh.on(Method::Get, MERGED_DETAIL, Ok(json!({"number": 22})));
    let got = pass(&gh, &cfg, &protected);
    match &got {
        Next::NeedsOwner(OwnerReason::GithubError, Some(22), s) if s.contains("reading PR #22") => {
        }
        other => panic!("want NeedsOwner(GithubError) reading PR #22, got {other:?}"),
    }
    assert!(writes(&gh).is_empty());
}

/// One failed lookup is tried again after a minute.
#[test]
fn area_lookup_retried_then_ok() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.issues = http(502, "Bad Gateway");
    let mut gh = script.fake(&cfg);
    gh.on(Method::Get, &issues_path(&cfg), Ok(issue(&cfg, &[])));
    let clock = FakeClock::new();
    let got = area_pass(
        &gh,
        &clock,
        &cfg,
        &protected,
        AREA,
        &record(),
        &StatePaths::for_build(&cfg),
    );
    assert_eq!(
        got,
        Next::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD.to_string(),
            pins: vec![],
            squashed: vec![],
        }
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60)]);
}

/// Three failures in a row: the owner is needed, after exactly two waits.
#[test]
fn area_lookup_three_failures_needs_owner() {
    let (_t, cfg, protected) = m39();
    let mut script = Script::good(&cfg);
    script.issues = http(502, "Bad Gateway");
    let gh = script.fake(&cfg);
    let clock = FakeClock::new();
    let got = area_pass(
        &gh,
        &clock,
        &cfg,
        &protected,
        AREA,
        &record(),
        &StatePaths::for_build(&cfg),
    );
    assert_eq!(
        got,
        Next::NeedsOwner(
            OwnerReason::GithubError,
            None,
            "finding the issue of area 03: GitHub: Bad Gateway (HTTP 502)".to_string()
        )
    );
    assert_eq!(clock.sleeps(), [Duration::from_secs(60); 2]);
    let tries = gh
        .calls()
        .iter()
        .filter(|(_, p, _)| *p == issues_path(&cfg))
        .count();
    assert_eq!(tries, 3);
}

// ---- submodule pins (0.3.0, plan 3, Task 1: #65, #66) ----

use common::pins::{compare, file, merged, status, sub, trees};
use factoryctl::gate::pins::Pin;

const PF: &str = "Consultologist/consultologist-package-format";
const AT: &str = "external/package-format";
const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEW: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const MODULES: &[u8] = b"[submodule \"external/package-format\"]\n\tpath = external/package-format\n\turl = ../consultologist-package-format\n";

fn moved_pin() -> Pin {
    Pin {
        path: AT.into(),
        repository: PF.into(),
        from: Some(OLD.into()),
        to: NEW.into(),
    }
}

/// The gate's merge carries the pins it moved to `area_built`.
#[test]
fn a_merge_carries_its_pins() {
    let (_t, cfg, protected) = m39();
    let mut gh = Script::good(&cfg).bare(&cfg);
    trees(
        &mut gh,
        &cfg,
        HEAD,
        vec![sub(AT, OLD)],
        vec![sub(AT, NEW), file(".gitmodules", MODULES)],
        &[MODULES],
    );
    common::pins::branch_at(&mut gh, PF, &cfg.integration_branch, NEW);
    compare(&mut gh, PF, NEW, NEW, status("identical", 0));
    compare(&mut gh, PF, OLD, NEW, status("ahead", 0));
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::Merged {
            pr: 12,
            merge_sha: "merge-commit".to_string(),
            head_sha: HEAD.to_string(),
            pins: vec![moved_pin()],
            squashed: vec![],
        }
    );
}

/// A merge found afterwards and marked then: its pins are read from the merge commit's first
/// parent and the merged head, and recorded as they are, never checked (the merge stands).
#[test]
fn a_repaired_merge_reads_its_pins() {
    let (_t, cfg, protected) = m39();
    let mut gh = merged_pr_bare(&cfg);
    merged(
        &mut gh,
        &cfg,
        MERGE_COMMIT,
        REPAIRED_HEAD,
        vec![sub(AT, OLD)],
        vec![sub(AT, NEW), file(".gitmodules", MODULES)],
        &[MODULES],
    );
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::Repaired {
            pr: 22,
            merge_sha: MERGE_COMMIT.to_string(),
            head_sha: REPAIRED_HEAD.to_string(),
            pins: vec![moved_pin()],
            pins_unknown: false,
            pins_refused: false,
        }
    );
    // Recorded, not judged: no content repository is read.
    assert!(
        !gh.calls()
            .iter()
            .any(|(_, p, _)| p.starts_with(&format!("repos/{PF}"))),
        "{:?}",
        gh.calls()
    );
}

/// A merge found afterwards whose pins cannot be read (here, the merge commit) is still built, and
/// says its pins are unknown: an empty list alone would read as "none moved".
#[test]
fn a_repaired_merge_with_pins_unread() {
    let (_t, cfg, protected) = m39();
    for answer in [
        http(500, "Server Error"),
        Ok(json!({"sha": MERGE_COMMIT, "parents": []})),
    ] {
        let mut gh = merged_pr_bare(&cfg);
        gh.on(
            Method::Get,
            &format!("{R}/git/commits/{MERGE_COMMIT}"),
            answer.clone(),
        );
        assert_eq!(
            pass(&gh, &cfg, &protected),
            Next::Repaired {
                pr: 22,
                merge_sha: MERGE_COMMIT.to_string(),
                head_sha: REPAIRED_HEAD.to_string(),
                pins: vec![],
                pins_unknown: true,
                pins_refused: false,
            },
            "{answer:?}"
        );
        assert_eq!(writes(&gh).len(), 2);
    }
}

/// A merge found afterwards whose pins were read and do not pass the gate's rules (it removed a
/// submodule): recorded as refused, not as unread.
#[test]
fn a_repaired_merge_with_pins_refused() {
    let (_t, cfg, protected) = m39();
    let mut gh = merged_pr_bare(&cfg);
    merged(
        &mut gh,
        &cfg,
        MERGE_COMMIT,
        REPAIRED_HEAD,
        vec![sub(AT, OLD)],
        vec![],
        &[],
    );
    assert_eq!(
        pass(&gh, &cfg, &protected),
        Next::Repaired {
            pr: 22,
            merge_sha: MERGE_COMMIT.to_string(),
            head_sha: REPAIRED_HEAD.to_string(),
            pins: vec![],
            pins_unknown: false,
            pins_refused: true,
        }
    );
}

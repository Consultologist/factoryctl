use factoryctl::gate::run::Clock;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::writes::{
    ensure_integration_branch, ensure_labels, mark_built, token_login,
};
use factoryctl::github::{GhError, Method};
use serde_json::json;
use std::cell::RefCell;
use std::time::Duration;

mod common;

/// A clock that logs its sleeps and does not wait.
#[derive(Default)]
struct Sleeps(RefCell<Vec<Duration>>);

impl Clock for Sleeps {
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn now(&self) -> time::OffsetDateTime {
        time::OffsetDateTime::UNIX_EPOCH
    }
    fn sleep(&self, d: Duration) {
        self.0.borrow_mut().push(d);
    }
}

const REPO: &str = "repos/Consultologist/Consultologist-Blazor";

fn labels_path() -> String {
    format!("{REPO}/labels?per_page=100&page=1")
}

fn fail(status: u16) -> GhError {
    GhError {
        status: Some(status),
        message: "x".into(),
        kind: factoryctl::github::GhErrorKind::Other,
    }
}

fn posts(gh: &FakeGh) -> Vec<(String, Vec<(String, String)>)> {
    gh.calls()
        .into_iter()
        .filter(|(m, _, _)| *m == Method::Post)
        .map(|(_, p, f)| (p, f))
        .collect()
}

#[test]
fn creates_missing_labels_only() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &labels_path(),
        Ok(json!([{"name": cfg.labels.area}, {"name": cfg.labels.built}, {"name": "other"}])),
    );
    gh.on(Method::Post, &format!("{REPO}/labels"), Ok(json!({})));
    let created = ensure_labels(&gh, &cfg).unwrap();
    assert_eq!(
        created,
        vec![cfg.labels.parent.clone(), cfg.labels.needs_decision.clone()]
    );
    let p = posts(&gh);
    assert_eq!(p.len(), 2);
    for (i, name) in created.iter().enumerate() {
        assert_eq!(p[i].0, format!("{REPO}/labels"));
        assert_eq!(
            p[i].1,
            vec![
                ("name".to_string(), name.clone()),
                ("color".to_string(), "ededed".to_string())
            ]
        );
    }
}

#[test]
fn labels_error_propagates() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &labels_path(), Err(fail(502)));
    assert_eq!(ensure_labels(&gh, &cfg).unwrap_err().status, Some(502));
    assert!(posts(&gh).is_empty());
}

fn ref_path(branch: &str) -> String {
    format!("{REPO}/git/ref/heads/{}", branch.replace(' ', "%20"))
}

#[test]
fn branch_exists_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &ref_path(&cfg.integration_branch),
        Ok(json!({"object": {"sha": "aaa"}})),
    );
    assert!(!ensure_integration_branch(&gh, &cfg).unwrap());
    assert!(posts(&gh).is_empty());
}

#[test]
fn branch_created_from_base() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &ref_path(&cfg.integration_branch),
        Err(fail(404)),
    );
    gh.on(
        Method::Get,
        &ref_path(&cfg.base_branch),
        Ok(json!({"object": {"sha": "base123"}})),
    );
    gh.on(Method::Post, &format!("{REPO}/git/refs"), Ok(json!({})));
    assert!(ensure_integration_branch(&gh, &cfg).unwrap());
    let p = posts(&gh);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].0, format!("{REPO}/git/refs"));
    assert_eq!(
        p[0].1,
        vec![
            (
                "ref".to_string(),
                format!("refs/heads/{}", cfg.integration_branch)
            ),
            ("sha".to_string(), "base123".to_string())
        ]
    );
}

#[test]
fn branch_lookup_error_is_not_404() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &ref_path(&cfg.integration_branch),
        Err(fail(502)),
    );
    assert_eq!(
        ensure_integration_branch(&gh, &cfg).unwrap_err().status,
        Some(502)
    );
    assert!(posts(&gh).is_empty());
}

#[test]
fn missing_base_branch_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &ref_path(&cfg.integration_branch),
        Err(fail(404)),
    );
    gh.on(Method::Get, &ref_path(&cfg.base_branch), Err(fail(404)));
    assert!(ensure_integration_branch(&gh, &cfg).is_err());
    assert!(posts(&gh).is_empty());
}

#[test]
fn mark_built_labels_then_comments() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Post,
        &format!("{REPO}/issues/7/labels"),
        Ok(json!([])),
    );
    gh.on(
        Method::Post,
        &format!("{REPO}/issues/7/comments"),
        Ok(json!({})),
    );
    mark_built(&gh, &Sleeps::default(), &cfg, 7, 12, "abc123", "def456").unwrap();
    let p = posts(&gh);
    assert_eq!(p.len(), 2);
    assert_eq!(p[0].0, format!("{REPO}/issues/7/labels"));
    assert_eq!(
        p[0].1,
        vec![("labels[]".to_string(), cfg.labels.built.clone())]
    );
    assert_eq!(p[1].0, format!("{REPO}/issues/7/comments"));
    assert_eq!(
        p[1].1,
        vec![(
            "body".to_string(),
            "Built: PR #12 merged as abc123 (head def456).".to_string()
        )]
    );
}

#[test]
fn mark_built_stops_when_labelling_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Post,
        &format!("{REPO}/issues/7/labels"),
        Err(fail(500)),
    );
    let clock = Sleeps::default();
    assert!(mark_built(&gh, &clock, &cfg, 7, 12, "abc", "def").is_err());
    // The label is tried three times, a minute apart; the comment never.
    assert_eq!(posts(&gh).len(), 3);
    assert_eq!(*clock.0.borrow(), [Duration::from_secs(60); 2]);
}

/// The label is idempotent, so a failed POST is tried again; the comment is not (it would be
/// posted twice).
#[test]
fn mark_built_retries_the_label_not_the_comment() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut gh = FakeGh::new();
    let labels = format!("{REPO}/issues/7/labels");
    let comments = format!("{REPO}/issues/7/comments");
    gh.on(Method::Post, &labels, Err(fail(502)));
    gh.on(Method::Post, &labels, Ok(json!([])));
    gh.on(Method::Post, &comments, Err(fail(502)));
    gh.on(Method::Post, &comments, Ok(json!({})));
    let clock = Sleeps::default();
    assert!(mark_built(&gh, &clock, &cfg, 7, 12, "abc", "def").is_err());
    let paths: Vec<String> = posts(&gh).into_iter().map(|(p, _)| p).collect();
    assert_eq!(paths, [labels.clone(), labels, comments]);
    assert_eq!(*clock.0.borrow(), [Duration::from_secs(60)]);
}

#[test]
fn login_read() {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, "user", Ok(json!({"login": "driver-bot"})));
    assert_eq!(token_login(&gh).unwrap(), "driver-bot");
    let mut bad = FakeGh::new();
    bad.on(Method::Get, "user", Ok(json!({})));
    assert!(token_login(&bad).is_err());
}

#[test]
fn labels_match_regardless_of_case() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    assert_eq!(cfg.labels.built, cfg.labels.built.to_lowercase());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &labels_path(),
        Ok(json!([
            {"name": cfg.labels.area.to_uppercase()},
            {"name": cfg.labels.parent},
            {"name": cfg.labels.built.to_uppercase()},
            {"name": cfg.labels.needs_decision}
        ])),
    );
    assert!(ensure_labels(&gh, &cfg).unwrap().is_empty());
    assert!(posts(&gh).is_empty());
}

#[test]
fn branch_with_slash_and_space_keeps_slash() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = common::fixture_build(tmp.path());
    cfg.integration_branch = "a b/c".to_string();
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{REPO}/git/ref/heads/a%20b/c"),
        Ok(json!({"object": {"sha": "s"}})),
    );
    assert!(!ensure_integration_branch(&gh, &cfg).unwrap());
}

/// A `200` answer for a branch that has no `object.sha` is an error naming the branch, not a
/// panic and not a branch created from nothing.
#[test]
fn ref_answer_without_a_sha_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    for (name, answer) in [
        ("no object", json!({})),
        ("no sha", json!({"object": {}})),
        ("a sha that is not text", json!({"object": {"sha": 7}})),
        ("an answer that is not an object", json!([])),
    ] {
        // The integration branch's own lookup.
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &ref_path(&cfg.integration_branch),
            Ok(answer.clone()),
        );
        let e = ensure_integration_branch(&gh, &cfg).unwrap_err();
        assert!(e.message.contains(&cfg.integration_branch), "{name}: {e}");
        assert!(posts(&gh).is_empty(), "{name}");
        // The base branch's lookup, after a 404 for the integration branch.
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &ref_path(&cfg.integration_branch),
            Err(fail(404)),
        );
        gh.on(Method::Get, &ref_path(&cfg.base_branch), Ok(answer));
        let e = ensure_integration_branch(&gh, &cfg).unwrap_err();
        assert!(e.message.contains(&cfg.base_branch), "{name}: {e}");
        assert!(posts(&gh).is_empty(), "{name}");
    }
}

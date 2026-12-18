use factoryctl::gate::built::{Built, is_built};
use factoryctl::github::area::AreaIssue;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method};
use serde_json::{Value, json};

mod common;

fn cfg() -> (tempfile::TempDir, factoryctl::config::BuildConfig) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    (tmp, cfg)
}

fn closed_path(cfg: &factoryctl::config::BuildConfig) -> String {
    format!(
        "repos/Consultologist/Consultologist-Blazor/pulls?state=closed&base={}&head=Consultologist%3Am39-area-00&per_page=100&page=1",
        cfg.integration_branch
    )
}

fn issue(cfg: &factoryctl::config::BuildConfig, labels: &[&str]) -> AreaIssue {
    let _ = cfg;
    AreaIssue {
        number: 7,
        labels: labels.iter().map(|s| s.to_string()).collect(),
        open: true,
        author: None,
    }
}

fn scripted(cfg: &factoryctl::config::BuildConfig, answer: Result<Value, GhError>) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &closed_path(cfg), answer);
    gh
}

#[test]
fn not_labelled_is_no() {
    let (_t, cfg) = cfg();
    // Another label, and the right label in the wrong case, do not count.
    let upper = cfg.labels.built.to_uppercase();
    assert_ne!(upper, cfg.labels.built, "the wrong-case label must differ");
    for labels in [vec!["other"], vec![upper.as_str()], vec![]] {
        let gh = FakeGh::new();
        let got = is_built(&gh, &cfg, "00", &issue(&cfg, &labels)).unwrap();
        assert_eq!(got, Built::No, "labels {labels:?}");
        assert!(gh.calls().is_empty(), "labels {labels:?}: made a call");
    }
}

#[test]
fn labelled_and_merged_is_yes() {
    let (_t, cfg) = cfg();
    let gh = scripted(
        &cfg,
        Ok(
            json!([{"number": 20, "merged_at": null}, {"number": 22, "merged_at": "2026-11-20T10:00:00Z"}]),
        ),
    );
    let got = is_built(&gh, &cfg, "00", &issue(&cfg, &[&cfg.labels.built])).unwrap();
    assert_eq!(got, Built::Yes { pr: 22 });
}

#[test]
fn labelled_without_merge() {
    let (_t, cfg) = cfg();
    let gh = scripted(&cfg, Ok(json!([])));
    let got = is_built(&gh, &cfg, "00", &issue(&cfg, &[&cfg.labels.built])).unwrap();
    assert_eq!(got, Built::LabelWithoutMerge);
}

#[test]
fn closed_unmerged_pr_is_label_without_merge() {
    let (_t, cfg) = cfg();
    let gh = scripted(&cfg, Ok(json!([{"number": 20, "merged_at": null}])));
    let got = is_built(&gh, &cfg, "00", &issue(&cfg, &[&cfg.labels.built])).unwrap();
    assert_eq!(got, Built::LabelWithoutMerge);
}

#[test]
fn error_propagates() {
    let (_t, cfg) = cfg();
    let gh = scripted(
        &cfg,
        Err(GhError {
            status: Some(502),
            message: "bad gateway".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    let got = is_built(&gh, &cfg, "00", &issue(&cfg, &[&cfg.labels.built]));
    assert_eq!(got.unwrap_err().status, Some(502));
}

/// A pull request the gate merged with a squash (0.3.0, #100) counts as one merged with a merge
/// commit: GitHub gives it `merged_at` either way, and the built check reads nothing else of how it
/// merged (its merge commit is the squash, with no parent on the area's branch).
#[test]
fn a_squash_merge_is_built_as_a_merge_is() {
    let (_t, cfg) = cfg();
    let gh = scripted(
        &cfg,
        Ok(json!([{"number": 22, "merged_at": "2026-11-20T10:00:00Z",
                   "merge_commit_sha": "5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c"}])),
    );
    let got = is_built(&gh, &cfg, "00", &issue(&cfg, &[&cfg.labels.built])).unwrap();
    assert_eq!(got, Built::Yes { pr: 22 });
}

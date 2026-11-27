use factoryctl::github::cli::{gh_cli_args, parse_failure};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method, get_all, parse_time};
use serde_json::{Value, json};

mod common;

fn items(n: usize) -> Value {
    Value::Array((0..n).map(|i| json!({ "i": i })).collect())
}

#[test]
fn args_for_get() {
    assert_eq!(
        gh_cli_args(Method::Get, "repos/o/r", &[]),
        ["api", "--method", "GET", "repos/o/r"]
    );
}

#[test]
fn args_for_put_with_fields() {
    assert_eq!(
        gh_cli_args(
            Method::Put,
            "repos/o/r/pulls/5/merge",
            &[("merge_method", "merge"), ("sha", "abc")]
        ),
        [
            "api",
            "--method",
            "PUT",
            "repos/o/r/pulls/5/merge",
            "-f",
            "merge_method=merge",
            "-f",
            "sha=abc"
        ]
    );
}

#[test]
fn status_from_stderr() {
    let e = parse_failure("", "gh: Head branch was modified. (HTTP 409)\n");
    assert_eq!(e.status, Some(409));
    assert_eq!(e.message, "gh: Head branch was modified. (HTTP 409)");
}

#[test]
fn message_from_json() {
    let e = parse_failure(r#"{"message":"Not Found"}"#, "gh: Not Found (HTTP 404)");
    assert_eq!(e.status, Some(404));
    assert_eq!(e.message, "Not Found");
}

/// What GitHub and gh 2.46.0 sent for a private repository's interaction limits (2026-11-24).
pub const PRIVATE_LIMITS_STDOUT: &str = r#"{"message":"Server Error","errors":"Interaction limits are not available for private repositories.","documentation_url":"https://docs.github.com/rest/interactions/repos#get-interaction-restrictions-for-a-repository","status":"405"}"#;
pub const PRIVATE_LIMITS_STDERR: &str =
    "gh: Interaction limits are not available for private repositories. (HTTP 405)\n";

#[test]
fn parse_failure_folds_errors_string() {
    let e = parse_failure(PRIVATE_LIMITS_STDOUT, PRIVATE_LIMITS_STDERR);
    assert_eq!(e.status, Some(405));
    assert_eq!(
        e.message,
        "Server Error: Interaction limits are not available for private repositories."
    );
}

#[test]
fn parse_failure_folds_errors_array() {
    let stdout = r#"{"message":"Validation Failed","errors":[{"resource":"Label","code":"already_exists","message":"name already exists"},"second",{"code":"custom"}],"status":"422"}"#;
    let e = parse_failure(stdout, "gh: Validation Failed (HTTP 422)");
    assert_eq!(e.status, Some(422));
    assert_eq!(e.message, "Validation Failed: name already exists; second");
}

#[test]
fn parse_failure_errors_without_text_keeps_message() {
    let stdout = r#"{"message":"Validation Failed","errors":[{"code":"missing_field"}]}"#;
    let e = parse_failure(stdout, "gh: Validation Failed (HTTP 422)");
    assert_eq!(e.message, "Validation Failed");
}

#[test]
fn error_display() {
    let e = GhError {
        status: Some(403),
        message: "rate limit".into(),
    };
    assert_eq!(e.to_string(), "GitHub: rate limit (HTTP 403)");
    let e = GhError {
        status: None,
        message: "boom".into(),
    };
    assert_eq!(e.to_string(), "GitHub: boom");
}

#[test]
fn pages_until_short() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        "repos/o/r/pulls/5/files?per_page=100&page=1",
        Ok(items(100)),
    );
    gh.on(
        Method::Get,
        "repos/o/r/pulls/5/files?per_page=100&page=2",
        Ok(items(3)),
    );
    let all = get_all(&gh, "repos/o/r/pulls/5/files", None).unwrap();
    assert_eq!(all.len(), 103);
    let paths: Vec<String> = gh.calls().into_iter().map(|c| c.1).collect();
    assert_eq!(
        paths,
        [
            "repos/o/r/pulls/5/files?per_page=100&page=1",
            "repos/o/r/pulls/5/files?per_page=100&page=2"
        ]
    );
}

#[test]
fn pages_keep_an_existing_query() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        "repos/o/r/pulls?state=open&per_page=100&page=1",
        Ok(items(1)),
    );
    assert_eq!(
        get_all(&gh, "repos/o/r/pulls?state=open", None)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn pages_under_key() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        "repos/o/r/commits/abc/check-runs?per_page=100&page=1",
        Ok(json!({ "total_count": 2, "check_runs": items(2) })),
    );
    let all = get_all(&gh, "repos/o/r/commits/abc/check-runs", Some("check_runs")).unwrap();
    assert_eq!(all.len(), 2);
}

#[test]
fn wrong_shape_errors() {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, "a?per_page=100&page=1", Ok(json!({ "x": 1 })));
    assert!(get_all(&gh, "a", None).is_err());
    let mut gh = FakeGh::new();
    gh.on(Method::Get, "a?per_page=100&page=1", Ok(json!({ "x": [] })));
    assert!(get_all(&gh, "a", Some("check_runs")).is_err());
}

#[test]
fn error_page_propagates() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        "a?per_page=100&page=1",
        Err(GhError {
            status: Some(502),
            message: "bad".into(),
        }),
    );
    assert_eq!(get_all(&gh, "a", None).unwrap_err().status, Some(502));
}

#[test]
fn too_many_pages_errors() {
    let mut gh = FakeGh::new();
    for p in 1..=101 {
        gh.on(
            Method::Get,
            &format!("a?per_page=100&page={p}"),
            Ok(items(100)),
        );
    }
    let e = get_all(&gh, "a", None).unwrap_err();
    assert!(e.message.contains("100 pages"), "{e}");
    assert_eq!(gh.calls().len(), 100);
}

#[test]
fn fake_unscripted_is_404() {
    let gh = FakeGh::new();
    use factoryctl::github::Gh;
    let e = gh.call(Method::Get, "x/y", &[]).unwrap_err();
    assert_eq!(e.status, Some(404));
    assert_eq!(e.message, "FakeGh: no answer for GET x/y");
}

#[test]
fn fake_repeats_last() {
    use factoryctl::github::Gh;
    let mut gh = FakeGh::new();
    gh.on(Method::Get, "p", Ok(json!(1)))
        .on(Method::Get, "p", Ok(json!(2)));
    let got: Vec<Value> = (0..3)
        .map(|_| gh.call(Method::Get, "p", &[]).unwrap())
        .collect();
    assert_eq!(got, [json!(1), json!(2), json!(2)]);
}

#[test]
fn fake_logs_fields() {
    use factoryctl::github::Gh;
    let mut gh = FakeGh::new();
    gh.on(Method::Put, "m", Ok(Value::Null));
    gh.call(Method::Put, "m", &[("sha", "abc")]).unwrap();
    assert_eq!(
        gh.calls(),
        [(
            Method::Put,
            "m".to_string(),
            vec![("sha".to_string(), "abc".to_string())]
        )]
    );
}

#[test]
fn parse_time_rfc3339() {
    let t = parse_time("2026-11-20T07:30:00Z").unwrap();
    assert_eq!(t.unix_timestamp(), 1_795_159_800);
    assert!(parse_time("yesterday").is_err());
}

mod area_lookups {
    use super::*;
    use factoryctl::github::area::*;
    use time::OffsetDateTime;

    const R: &str = "repos/Consultologist/Consultologist-Blazor";

    fn cfg() -> (tempfile::TempDir, factoryctl::config::BuildConfig) {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = common::fixture_build(tmp.path());
        (tmp, cfg)
    }

    fn ok(gh: &mut FakeGh, path: &str, v: Value) {
        gh.on(Method::Get, path, Ok(v));
    }

    fn issues_path(cfg: &factoryctl::config::BuildConfig) -> String {
        format!(
            "{R}/issues?labels={}&state=all&per_page=100&page=1",
            cfg.labels.area
        )
    }

    #[test]
    fn issue_found_by_prefix() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &issues_path(&cfg),
            json!([
                {"number": 3, "title": "M39 build, area 00: x", "pull_request": {}, "labels": []},
                {"number": 4, "title": "M39 build, area 01: x", "labels": []},
                {"number": 5, "title": "M39 build, area 00: Setup", "labels": [{"name": "m39-area"}, {"name": "needs-decision"}]}
            ]),
        );
        let i = area_issue(&gh, &cfg, "00").unwrap().unwrap();
        assert_eq!(i.number, 5);
        assert_eq!(i.labels, ["m39-area", "needs-decision"]);
    }

    #[test]
    fn no_issue_is_none() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(&mut gh, &issues_path(&cfg), json!([]));
        assert!(area_issue(&gh, &cfg, "00").unwrap().is_none());
    }

    #[test]
    fn two_matching_issues_lowest_wins() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &issues_path(&cfg),
            json!([
                {"number": 9, "title": "M39 build, area 00: b", "labels": []},
                {"number": 7, "title": "M39 build, area 00: a", "labels": []}
            ]),
        );
        assert_eq!(area_issue(&gh, &cfg, "00").unwrap().unwrap().number, 7);
    }

    #[test]
    fn issue_without_title_is_error() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &issues_path(&cfg),
            json!([{"number": 1, "labels": []}]),
        );
        assert!(area_issue(&gh, &cfg, "00").is_err());
    }

    fn pulls_path(cfg: &factoryctl::config::BuildConfig, state: &str) -> String {
        format!(
            "{R}/pulls?state={state}&base={}&head=Consultologist%3Am39-area-00&per_page=100&page=1",
            cfg.integration_branch
        )
    }

    #[test]
    fn pr_found() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(&mut gh, &pulls_path(&cfg, "open"), json!([{"number": 12}]));
        assert_eq!(area_pr(&gh, &cfg, "00").unwrap().unwrap().number, 12);
        let mut none = FakeGh::new();
        ok(&mut none, &pulls_path(&cfg, "open"), json!([]));
        assert!(area_pr(&none, &cfg, "00").unwrap().is_none());
    }

    #[test]
    fn two_open_prs_is_error() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &pulls_path(&cfg, "open"),
            json!([{"number": 12}, {"number": 13}]),
        );
        let e = area_pr(&gh, &cfg, "00").unwrap_err();
        assert!(e.message.contains("several open PRs for m39-area-00"));
    }

    #[test]
    fn pr_detail_read() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &format!("{R}/pulls/12"),
            json!({"number": 12, "draft": false, "head": {"sha": "abc", "ref": "m39-area-00"},
                   "base": {"ref": "m39-build"}, "labels": [{"name": "x"}], "changed_files": 4}),
        );
        let d = pr_detail(&gh, &cfg, 12).unwrap();
        assert_eq!(d.number, 12);
        assert!(!d.draft);
        assert_eq!(d.head_sha, "abc");
        assert_eq!(d.head_ref, "m39-area-00");
        assert_eq!(d.base, "m39-build");
        assert_eq!(d.labels, ["x"]);
        assert_eq!(d.changed_files, 4);
    }

    #[test]
    fn pr_detail_missing_field_is_error() {
        let (_t, cfg) = cfg();
        let full = json!({"number": 12, "draft": false, "head": {"sha": "abc", "ref": "b"},
                   "base": {"ref": "m39-build"}, "labels": [], "changed_files": 4});
        for field in ["number", "draft", "head", "base", "labels", "changed_files"] {
            let mut v = full.clone();
            v.as_object_mut().unwrap().remove(field);
            let mut gh = FakeGh::new();
            ok(&mut gh, &format!("{R}/pulls/12"), v);
            assert!(pr_detail(&gh, &cfg, 12).is_err(), "row {field}");
        }
    }

    #[test]
    fn files_with_renames() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &format!("{R}/pulls/12/files?per_page=100&page=1"),
            json!([{"filename": "new.rs", "previous_filename": "old.rs"}, {"filename": "a.rs"}]),
        );
        let f = pr_files(&gh, &cfg, 12).unwrap();
        assert_eq!(f[0].filename, "new.rs");
        assert_eq!(f[0].previous_filename.as_deref(), Some("old.rs"));
        assert_eq!(f[1].previous_filename, None);
        let mut bad = FakeGh::new();
        ok(
            &mut bad,
            &format!("{R}/pulls/12/files?per_page=100&page=1"),
            json!([{"status": "added"}]),
        );
        assert!(pr_files(&bad, &cfg, 12).is_err());
    }

    #[test]
    fn check_runs_all_pages() {
        let (_t, cfg) = cfg();
        let run = |i: u64| json!({"id": i, "name": "test", "status": "completed", "conclusion": "success"});
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &format!("{R}/commits/abc/check-runs?per_page=100&page=1"),
            json!({"total_count": 102, "check_runs": (0..100).map(run).collect::<Vec<_>>()}),
        );
        ok(
            &mut gh,
            &format!("{R}/commits/abc/check-runs?per_page=100&page=2"),
            json!({"total_count": 102, "check_runs": [run(100), {"id": 101, "name": "lint", "status": "in_progress", "conclusion": null}]}),
        );
        let all = check_runs(&gh, &cfg, "abc").unwrap();
        assert_eq!(all.total, 102);
        let runs = all.runs;
        assert_eq!(runs.len(), 102);
        assert_eq!(runs[101].conclusion, None);
        assert_eq!(runs[100].conclusion.as_deref(), Some("success"));
    }

    #[test]
    fn check_run_without_id_is_error() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &format!("{R}/commits/abc/check-runs?per_page=100&page=1"),
            json!({"total_count": 1, "check_runs": [{"name": "test", "status": "completed", "conclusion": "success"}]}),
        );
        assert!(check_runs(&gh, &cfg, "abc").is_err());
    }

    /// `total_count` is how the gate knows every run was listed: without it, or not a number,
    /// on any page, the answer is an error.
    #[test]
    fn check_runs_without_total_count_is_error() {
        let (_t, cfg) = cfg();
        let run = |i: u64| json!({"id": i, "name": "test", "status": "completed", "conclusion": "success"});
        let page1 = format!("{R}/commits/abc/check-runs?per_page=100&page=1");
        let page2 = format!("{R}/commits/abc/check-runs?per_page=100&page=2");
        let mut none = FakeGh::new();
        ok(&mut none, &page1, json!({"check_runs": [run(1)]}));
        assert!(check_runs(&none, &cfg, "abc").is_err(), "absent");
        let mut text = FakeGh::new();
        ok(
            &mut text,
            &page1,
            json!({"total_count": "1", "check_runs": [run(1)]}),
        );
        assert!(check_runs(&text, &cfg, "abc").is_err(), "not a number");
        let mut second = FakeGh::new();
        ok(
            &mut second,
            &page1,
            json!({"total_count": 101, "check_runs": (0..100).map(run).collect::<Vec<_>>()}),
        );
        ok(&mut second, &page2, json!({"check_runs": [run(100)]}));
        assert!(
            check_runs(&second, &cfg, "abc").is_err(),
            "absent on page 2"
        );
    }

    /// The largest `total_count` of any page is kept, so a count that grows while the pages are
    /// read still shows a run missing.
    #[test]
    fn check_runs_total_is_largest() {
        let (_t, cfg) = cfg();
        let run = |i: u64| json!({"id": i, "name": "test", "status": "completed", "conclusion": "success"});
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &format!("{R}/commits/abc/check-runs?per_page=100&page=1"),
            json!({"total_count": 103, "check_runs": (0..100).map(run).collect::<Vec<_>>()}),
        );
        ok(
            &mut gh,
            &format!("{R}/commits/abc/check-runs?per_page=100&page=2"),
            json!({"total_count": 101, "check_runs": [run(100)]}),
        );
        let all = check_runs(&gh, &cfg, "abc").unwrap();
        assert_eq!((all.runs.len(), all.total), (101, 103));
    }

    #[test]
    fn odd_field_types_are_errors() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &format!("{R}/pulls/12/files?per_page=100&page=1"),
            json!([{"filename": "a", "previous_filename": 5}]),
        );
        assert!(pr_files(&gh, &cfg, 12).is_err());
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &format!("{R}/pulls/12/files?per_page=100&page=1"),
            json!([{"filename": "a", "previous_filename": null}]),
        );
        assert_eq!(pr_files(&gh, &cfg, 12).unwrap()[0].previous_filename, None);
        let runs = |c: Value| {
            let mut gh = FakeGh::new();
            ok(
                &mut gh,
                &format!("{R}/commits/abc/check-runs?per_page=100&page=1"),
                json!({"total_count": 1, "check_runs": [{"id": 1, "name": "t", "status": "completed", "conclusion": c}]}),
            );
            check_runs(&gh, &cfg, "abc")
        };
        assert!(runs(json!({})).is_err());
        assert_eq!(runs(Value::Null).unwrap().runs[0].conclusion, None);
    }

    #[test]
    fn repository_without_owner_is_error() {
        let (_t, mut cfg) = cfg();
        cfg.repository = "noslash".into();
        let gh = FakeGh::new();
        assert!(area_pr(&gh, &cfg, "00").is_err());
        assert!(merged_area_pr(&gh, &cfg, "00").is_err());
        assert!(gh.calls().is_empty());
    }

    #[test]
    fn owner_comment_newer() {
        let (_t, cfg) = cfg();
        let since = parse_time("2026-11-20T10:00:00Z").unwrap();
        let path =
            format!("{R}/issues/5/comments?since=2026-11-20T10%3A00%3A00Z&per_page=100&page=1");
        let cases: [(&str, &str, &str, bool); 5] = [
            ("owner newer", "owner", "2026-11-20T11:00:00Z", true),
            ("other user", "someone", "2026-11-20T11:00:00Z", false),
            ("owner older", "owner", "2026-11-20T09:00:00Z", false),
            ("case", "OWNER", "2026-11-20T11:00:00Z", true),
            ("same instant", "owner", "2026-11-20T10:00:00Z", false),
        ];
        for (row, login, at, want) in cases {
            let mut gh = FakeGh::new();
            ok(
                &mut gh,
                &path,
                json!([{"user": {"login": login}, "updated_at": at, "created_at": "2026-11-01T00:00:00Z"}]),
            );
            assert_eq!(
                owner_comment_since(&gh, &cfg, 5, since).unwrap(),
                want,
                "row {row}"
            );
        }
        // A deleted account's comment has a null user; an absent user is read the same way:
        // not the owner. A user without a text login is unreadable.
        let users: [(&str, Value, Option<bool>); 5] = [
            ("null user", json!({"user": null}), Some(false)),
            ("absent user", json!({}), Some(false)),
            ("user without login", json!({"user": {}}), None),
            ("null login", json!({"user": {"login": null}}), None),
            ("login not text", json!({"user": {"login": 7}}), None),
        ];
        for (row, mut c, want) in users {
            c["updated_at"] = json!("2026-11-20T11:00:00Z");
            let mut gh = FakeGh::new();
            ok(&mut gh, &path, json!([c]));
            let got = owner_comment_since(&gh, &cfg, 5, since);
            match want {
                Some(w) => assert_eq!(got.ok(), Some(w), "row {row}"),
                None => assert!(got.is_err(), "row {row}: {got:?}"),
            }
        }
        // A null user does not hide the owner's comment beside it.
        let mut both = FakeGh::new();
        ok(
            &mut both,
            &path,
            json!([
                {"user": null, "updated_at": "2026-11-20T11:00:00Z"},
                {"user": {"login": "owner"}, "updated_at": "2026-11-20T11:00:00Z"}
            ]),
        );
        assert!(owner_comment_since(&both, &cfg, 5, since).unwrap());
        let _: OffsetDateTime = since;
    }

    #[test]
    fn merged_pr_found() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &pulls_path(&cfg, "closed"),
            json!([{"number": 20, "merged_at": null}, {"number": 22, "merged_at": "2026-11-20T10:00:00Z"}]),
        );
        assert_eq!(merged_area_pr(&gh, &cfg, "00").unwrap(), Some(22));
        let mut none = FakeGh::new();
        ok(
            &mut none,
            &pulls_path(&cfg, "closed"),
            json!([{"number": 20, "merged_at": null}]),
        );
        assert_eq!(merged_area_pr(&none, &cfg, "00").unwrap(), None);
    }
}

/// A repository with more than one page of labels: the wanted labels on the second page are
/// found, so none is created again.
#[test]
fn label_list_over_two_pages() {
    use factoryctl::github::writes::ensure_labels;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let repo = "repos/Consultologist/Consultologist-Blazor";
    let page1: Vec<Value> = (0..100).map(|i| json!({"name": format!("l{i}")})).collect();
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{repo}/labels?per_page=100&page=1"),
        Ok(Value::Array(page1)),
    );
    gh.on(
        Method::Get,
        &format!("{repo}/labels?per_page=100&page=2"),
        Ok(json!([
            {"name": cfg.labels.area}, {"name": cfg.labels.parent},
            {"name": cfg.labels.built}, {"name": cfg.labels.needs_decision}
        ])),
    );
    let created = ensure_labels(&gh, &cfg).unwrap();
    assert!(created.is_empty(), "{created:?}");
    assert!(gh.calls().iter().all(|(m, _, _)| *m == Method::Get));
    assert_eq!(gh.calls().len(), 2);
}

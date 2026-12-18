use factoryctl::github::cli::{
    gh_cli_args, gh_kind, graphql_kind, http_status, parse_answer, parse_failure, parse_failure_as,
};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, GhErrorKind, Method, get_all, parse_time};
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
        kind: factoryctl::github::GhErrorKind::Other,
    };
    assert_eq!(e.to_string(), "GitHub: rate limit (HTTP 403)");
    let e = GhError {
        status: None,
        message: "boom".into(),
        kind: factoryctl::github::GhErrorKind::Other,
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
            kind: factoryctl::github::GhErrorKind::Other,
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
                {"number": 3, "title": "M39 build, area 00: x", "pull_request": {}, "labels": [], "state": "open"},
                {"number": 4, "title": "M39 build, area 01: x", "labels": [], "state": "open"},
                {"number": 5, "title": "M39 build, area 00: Setup", "labels": [{"name": "m39-area"}, {"name": "needs-decision"}], "state": "open"}
            ]),
        );
        let found = area_issues(&gh, &cfg, "00").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].number, 5);
        assert!(found[0].open);
        assert_eq!(found[0].labels, ["m39-area", "needs-decision"]);
    }

    /// Who created an issue (0.3.0, #64): an account GitHub does not name, or names in part, is
    /// nobody, and never an error that hides the area.
    #[test]
    fn issue_author() {
        let (_t, cfg) = cfg();
        let rows = [
            (
                json!({"login": "owner", "type": "User", "id": 1}),
                Some(("owner", "User")),
            ),
            (
                json!({"login": "x[bot]", "type": "Bot"}),
                Some(("x[bot]", "Bot")),
            ),
            (json!(null), None),
            (json!("owner"), None),
            (json!({"login": "owner"}), None),
            (json!({"type": "User"}), None),
            (json!({"login": null, "type": "User"}), None),
        ];
        for (user, want) in rows {
            let mut gh = FakeGh::new();
            let issue = json!({"number": 5, "title": "M39 build, area 00: x", "labels": [],
                "state": "open", "user": user});
            ok(&mut gh, &issues_path(&cfg), json!([issue]));
            let found = area_issues(&gh, &cfg, "00").unwrap();
            let got = found[0].author.as_ref();
            let got = got.map(|a| (a.login.as_str(), a.kind.as_str()));
            assert_eq!(got, want, "{user}");
        }
    }

    #[test]
    fn no_issue_is_empty() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(&mut gh, &issues_path(&cfg), json!([]));
        assert!(area_issues(&gh, &cfg, "00").unwrap().is_empty());
    }

    /// One issue per area (decision 17): every match is returned, open or closed, by number;
    /// none is chosen.
    #[test]
    fn two_matching_issues_both_returned() {
        let (_t, cfg) = cfg();
        let mut gh = FakeGh::new();
        ok(
            &mut gh,
            &issues_path(&cfg),
            json!([
                {"number": 9, "title": "M39 build, area 00: b", "labels": [], "state": "closed"},
                {"number": 7, "title": "M39 build, area 00: a", "labels": [], "state": "open"}
            ]),
        );
        let found = area_issues(&gh, &cfg, "00").unwrap();
        let got: Vec<(u64, bool)> = found.iter().map(|i| (i.number, i.open)).collect();
        assert_eq!(got, [(7, true), (9, false)]);
    }

    #[test]
    fn issue_without_title_or_state_is_error() {
        let (_t, cfg) = cfg();
        for item in [
            json!({"number": 1, "labels": [], "state": "open"}),
            json!({"number": 1, "title": "M39 build, area 00: x", "labels": []}),
            json!({"number": 1, "title": "M39 build, area 00: x", "labels": [], "state": "odd"}),
        ] {
            let mut gh = FakeGh::new();
            ok(&mut gh, &issues_path(&cfg), json!([item]));
            assert!(area_issues(&gh, &cfg, "00").is_err(), "{item}");
        }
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

// ---- why a GitHub call failed (0.2.0, Task 15) ----

/// Each row of docs/06's table, as `gh` prints it: (name, stdout, stderr, graphql, the kind).
/// The messages seen with gh 2.46.0 on 2026-12-01 are word for word.
#[test]
fn gh_error_kinds() {
    use GhErrorKind::*;
    let rows: Vec<(&str, &str, &str, bool, GhErrorKind)> = vec![
        // Unreachable: no HTTP status, and a known network failure on stderr's first line.
        (
            "no DNS (seen)",
            "",
            "error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com\n",
            false,
            Unreachable,
        ),
        (
            "a closed port (seen)",
            "",
            "Get \"https://api.github.com/user\": dial tcp 127.0.0.1:443: connect: connection refused\n",
            false,
            Unreachable,
        ),
        (
            "a read that timed out",
            "",
            "Get \"https://api.github.com/user\": net/http: request canceled (Client.Timeout exceeded while awaiting headers): i/o timeout\n",
            false,
            Unreachable,
        ),
        (
            "a TLS handshake that timed out",
            "",
            "Post \"https://api.github.com/graphql\": net/http: TLS handshake timeout\n",
            false,
            Unreachable,
        ),
        (
            "a reset connection",
            "",
            "Get \"https://api.github.com/user\": read tcp 10.0.0.2:51234->140.82.112.6:443: read: connection reset by peer\n",
            false,
            Unreachable,
        ),
        (
            "a closed connection",
            "",
            "Put \"https://api.github.com/repos/o/r/pulls/5/merge\": EOF\n",
            false,
            Unreachable,
        ),
        // Busy: a 5xx or a 429 in either form, readable or not; a rate limit; a cut-off answer.
        (
            "502, JSON body",
            r#"{"message":"Server Error"}"#,
            "gh: Server Error (HTTP 502)\n",
            false,
            Busy,
        ),
        (
            "502, HTML body",
            "<html><body>Bad Gateway</body></html>",
            "gh: HTTP 502\n",
            false,
            Busy,
        ),
        ("503, no body", "", "gh: HTTP 503\n", false, Busy),
        (
            "500",
            r#"{"message":"x"}"#,
            "gh: x (HTTP 500)\n",
            false,
            Busy,
        ),
        (
            "504",
            "",
            "HTTP 504: Gateway Timeout (https://api.github.com/user)\n",
            false,
            Busy,
        ),
        (
            "429",
            r#"{"message":"Too Many Requests"}"#,
            "gh: Too Many Requests (HTTP 429)\n",
            false,
            Busy,
        ),
        (
            "a 403 rate limit (JSON)",
            r#"{"message":"API rate limit exceeded for user ID 1."}"#,
            "gh: API rate limit exceeded for user ID 1. (HTTP 403)\n",
            false,
            Busy,
        ),
        (
            "a 403 secondary rate limit (stderr only)",
            "",
            "gh: You have exceeded a secondary rate limit. (HTTP 403)\n",
            false,
            Busy,
        ),
        (
            "a body cut off",
            r#"{"total_count":3,"check_runs":[{"id":1,"na"#,
            "",
            false,
            Busy,
        ),
        (
            "an unexpected EOF",
            "",
            "Get \"https://api.github.com/repos/o/r\": unexpected EOF\n",
            false,
            Busy,
        ),
        // Rejected: a 401 (seen), any 403 that is not a rate limit (both ways).
        (
            "a fake token (seen)",
            r#"{"message":"Bad credentials","documentation_url":"https://docs.github.com/rest","status":"401"}"#,
            "gh: Bad credentials (HTTP 401)\n",
            false,
            Rejected,
        ),
        (
            "a 403 (JSON)",
            r#"{"message":"Resource not accessible by personal access token"}"#,
            "gh: Resource not accessible by personal access token (HTTP 403)\n",
            false,
            Rejected,
        ),
        (
            "a 403 (stderr only)",
            "",
            "gh: Must have admin rights to Repository. (HTTP 403)\n",
            false,
            Rejected,
        ),
        // Other: everything else.
        (
            "404",
            r#"{"message":"Not Found"}"#,
            "gh: Not Found (HTTP 404)\n",
            false,
            Other,
        ),
        (
            "405",
            r#"{"message":"Pull Request is not mergeable"}"#,
            "gh: Pull Request is not mergeable (HTTP 405)\n",
            false,
            Other,
        ),
        (
            "409",
            "",
            "gh: Head branch was modified. Review and try the merge again. (HTTP 409)\n",
            false,
            Other,
        ),
        (
            "gh missing",
            "",
            "gh: No such file or directory (os error 2)\n",
            false,
            Other,
        ),
        (
            "a certificate error",
            "",
            "Get \"https://api.github.com/user\": tls: failed to verify certificate: x509: certificate signed by unknown authority\n",
            false,
            Other,
        ),
        (
            "an unknown message",
            "",
            "something odd happened\n",
            false,
            Other,
        ),
        (
            "\"dial tcp\" only inside GitHub's own JSON",
            r#"{"message":"dial tcp 10.0.0.1:443: connect: connection refused"}"#,
            "gh: dial tcp 10.0.0.1:443: connect: connection refused (HTTP 400)\n",
            false,
            Other,
        ),
        (
            "\"dial tcp\" in JSON with no status",
            r#"{"message":"dial tcp failed"}"#,
            "gh: dial tcp failed\n",
            false,
            Other,
        ),
        ("nothing at all", "", "", false, Other),
        // GraphQL: the errors decide, whatever the status.
        (
            "GraphQL: NOT_FOUND (seen)",
            r#"{"data":{"repository":null},"errors":[{"type":"NOT_FOUND","path":["repository"],"message":"Could not resolve to a Repository with the name 'o/r'."}]}"#,
            "gh: Could not resolve to a Repository with the name 'o/r'.\n",
            true,
            Rejected,
        ),
        (
            "GraphQL: something went wrong (seen), with a 502",
            r#"{"data":null,"errors":[{"message":"Something went wrong while executing your query. Please include `ABCD:1234` when reporting this issue."}]}"#,
            "gh: Something went wrong while executing your query. (HTTP 502)\n",
            true,
            Busy,
        ),
        (
            "GraphQL: RATE_LIMITED",
            r#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#,
            "gh: API rate limit exceeded\n",
            true,
            Busy,
        ),
        (
            "GraphQL: FORBIDDEN with a 200",
            r#"{"errors":[{"type":"FORBIDDEN","message":"Resource not accessible"}]}"#,
            "gh: Resource not accessible\n",
            true,
            Rejected,
        ),
        (
            "GraphQL: an unknown error with a 502 is not busy",
            r#"{"errors":[{"type":"SOMETHING","message":"odd"}]}"#,
            "gh: odd (HTTP 502)\n",
            true,
            Other,
        ),
        (
            "GraphQL: rejected wins over busy",
            r#"{"errors":[{"type":"RATE_LIMITED","message":"x"},{"type":"INSUFFICIENT_SCOPES","message":"y"}]}"#,
            "",
            true,
            Rejected,
        ),
        (
            "GraphQL: other wins over busy",
            r#"{"errors":[{"type":"RATE_LIMITED","message":"x"},{"message":"z"}]}"#,
            "",
            true,
            Other,
        ),
        (
            "GraphQL with no errors: the status decides",
            "",
            "gh: HTTP 503\n",
            true,
            Busy,
        ),
    ];
    let mut bad = Vec::new();
    for (name, stdout, stderr, graphql, want) in rows {
        let got = gh_kind(http_status(stderr), stdout, stderr, graphql);
        if got != want {
            bad.push(format!("{name}: {got:?}, want {want:?}"));
        }
        let e = parse_failure_as(stdout, stderr, graphql);
        if e.kind != want {
            bad.push(format!("{name}: parse_failure_as gave {:?}", e.kind));
        }
        // Only the outages wait.
        if e.kind.waits() != matches!(want, Unreachable | Busy) {
            bad.push(format!("{name}: waits is wrong"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The GraphQL errors' order of precedence, on its own.
#[test]
fn graphql_kinds() {
    let e = |t: &str, m: &str| json!({"type": t, "message": m});
    assert_eq!(graphql_kind(&[]), GhErrorKind::Other);
    assert_eq!(graphql_kind(&[e("", "rate limit hit")]), GhErrorKind::Busy);
    assert_eq!(
        graphql_kind(&[e("RATE_LIMITED", "x"), e("NOT_FOUND", "y"), e("X", "z")]),
        GhErrorKind::Rejected
    );
}

/// Both forms of a status gh prints (review C2), and how the message is read with each.
#[test]
fn gh_forms() {
    assert_eq!(http_status("gh: Server Error (HTTP 502)\n"), Some(502));
    assert_eq!(http_status("gh: HTTP 502\n"), Some(502));
    assert_eq!(
        http_status("HTTP 503: Service Unavailable (https://x)\n"),
        Some(503)
    );
    assert_eq!(http_status("gh: HTTP 5020\n"), None);
    assert_eq!(http_status("error connecting to api.github.com\n"), None);
    // Only gh's own places are read (review M6): a status inside GitHub's echoed message is not.
    assert_eq!(
        http_status("gh: upstream said (HTTP 503) at the proxy (HTTP 404)\n"),
        Some(404)
    );
    assert_eq!(
        http_status("gh: upstream said (HTTP 503) at the proxy\n"),
        None
    );
    let e = parse_failure(
        r#"{"message":"upstream said (HTTP 503) at the proxy"}"#,
        "gh: upstream said (HTTP 503) at the proxy (HTTP 422)\n",
    );
    assert_eq!((e.status, e.kind), (Some(422), GhErrorKind::Other));
    // (HTTP 502) with a readable body: the body's message.
    let e = parse_failure(
        r#"{"message":"Server Error"}"#,
        "gh: Server Error (HTTP 502)\n",
    );
    assert_eq!(
        (e.status, e.kind, e.message.as_str()),
        (Some(502), GhErrorKind::Busy, "Server Error")
    );
    // gh: HTTP 502 with an unreadable body: stderr's line.
    let e = parse_failure("<html>Bad Gateway</html>", "gh: HTTP 502\n");
    assert_eq!(
        (e.status, e.kind, e.message.as_str()),
        (Some(502), GhErrorKind::Busy, "gh: HTTP 502")
    );
    // A cut-off body with no status.
    let e = parse_failure(r#"{"message":"Ser"#, "");
    assert_eq!((e.status, e.kind), (None, GhErrorKind::Busy));
    // A cut-off body with a 502.
    let e = parse_failure(r#"{"message":"Ser"#, "gh: HTTP 502\n");
    assert_eq!((e.status, e.kind), (Some(502), GhErrorKind::Busy));
    // A whole answer (gh exited 0) that cannot be read: Other, and it never waits.
    let e = parse_answer("<html>200 but not JSON</html>").unwrap_err();
    assert_eq!(e.kind, GhErrorKind::Other);
    assert!(!e.kind.waits());
    assert_eq!(parse_answer("").unwrap(), Value::Null);
    assert_eq!(parse_answer(r#"{"a":1}"#).unwrap(), json!({"a": 1}));
}

mod history {
    use factoryctl::github::fake::FakeGh;
    use factoryctl::github::history::{
        LINE_COMMITS, Line, Place, merge_base, on_first_parent_line, place_on,
    };
    use factoryctl::github::{GhError, GhErrorKind, Method};
    use serde_json::{Value, json};

    const C: &str = "1111111111111111111111111111111111111111";
    const M: &str = "2222222222222222222222222222222222222222";

    fn enc_path() -> String {
        format!("repos/o/r/compare/{C}...m39/integration?per_page=1")
    }

    fn place(answer: Result<Value, GhError>) -> Result<Place, GhError> {
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &enc_path(), answer);
        place_on(&gh, "o/r", C, "m39/integration")
    }

    fn err(status: Option<u16>, kind: GhErrorKind) -> GhError {
        GhError {
            status,
            message: "x".into(),
            kind,
        }
    }

    #[test]
    fn place_by_status() {
        let rows = [
            (json!({"status": "identical", "behind_by": 0}), Place::Same),
            (json!({"status": "ahead", "behind_by": 0}), Place::Behind),
            (json!({"status": "ahead", "behind_by": 2}), Place::NotOn),
            (json!({"status": "behind", "behind_by": 0}), Place::NotOn),
            (json!({"status": "diverged", "behind_by": 1}), Place::NotOn),
            (json!({"status": "other"}), Place::NotOn),
        ];
        for (answer, want) in rows {
            assert_eq!(place(Ok(answer.clone())).unwrap(), want, "{answer}");
        }
    }

    #[test]
    fn place_404_is_not_on() {
        assert_eq!(
            place(Err(err(Some(404), GhErrorKind::Other))).unwrap(),
            Place::NotOn
        );
    }

    #[test]
    fn place_404_that_waits_is_an_error() {
        for kind in [GhErrorKind::Busy, GhErrorKind::Unreachable] {
            let e = place(Err(err(Some(404), kind))).unwrap_err();
            assert_eq!(e.kind, kind);
        }
    }

    #[test]
    fn place_odd_answers_are_errors() {
        for answer in [
            json!({}),
            json!({"status": 3}),
            json!({"status": null}),
            json!({"status": "ahead"}),
            json!({"status": "ahead", "behind_by": "0"}),
        ] {
            assert!(place(Ok(answer.clone())).is_err(), "{answer}");
        }
    }

    #[test]
    fn place_failures_keep_their_kind() {
        for (status, kind) in [
            (Some(502), GhErrorKind::Busy),
            (None, GhErrorKind::Unreachable),
            (Some(403), GhErrorKind::Rejected),
            (Some(500), GhErrorKind::Other),
        ] {
            let e = place(Err(err(status, kind))).unwrap_err();
            assert_eq!(e.kind, kind);
            assert_eq!(e.kind.waits(), kind.waits());
        }
    }

    #[test]
    fn place_asks_for_no_commits() {
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &enc_path(), Ok(json!({"status": "identical"})));
        place_on(&gh, "o/r", C, "m39/integration").unwrap();
        assert!(gh.has(Method::Get, &enc_path()));
    }

    #[test]
    fn branch_segments_are_encoded() {
        let mut gh = FakeGh::new();
        let p = format!("repos/o/r/compare/{C}...a%20b/c%23d?per_page=1");
        gh.on(Method::Get, &p, Ok(json!({"status": "identical"})));
        assert_eq!(place_on(&gh, "o/r", C, "a b/c#d").unwrap(), Place::Same);
    }

    fn base_path() -> String {
        "repos/o/r/compare/main...m39/integration?per_page=1".to_string()
    }

    #[test]
    fn merge_base_gives_the_commit() {
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &base_path(),
            Ok(json!({"merge_base_commit": {"sha": M}})),
        );
        assert_eq!(
            merge_base(&gh, "o/r", "main", "m39/integration").unwrap(),
            M
        );
    }

    #[test]
    fn merge_base_odd_answers_are_errors() {
        for answer in [
            json!({}),
            json!({"merge_base_commit": {}}),
            json!({"merge_base_commit": {"sha": 7}}),
            json!({"merge_base_commit": {"sha": "main"}}),
            json!({"merge_base_commit": {"sha": "A".repeat(40)}}),
            json!({"merge_base_commit": {"sha": &M[..39]}}),
        ] {
            let mut gh = FakeGh::new();
            gh.on(Method::Get, &base_path(), Ok(answer.clone()));
            assert!(
                merge_base(&gh, "o/r", "main", "m39/integration").is_err(),
                "{answer}"
            );
        }
    }

    #[test]
    fn merge_base_failure_keeps_its_kind() {
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &base_path(),
            Err(err(Some(503), GhErrorKind::Busy)),
        );
        let e = merge_base(&gh, "o/r", "main", "m39/integration").unwrap_err();
        assert!(e.kind.waits());
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &base_path(),
            Err(err(Some(404), GhErrorKind::Other)),
        );
        assert!(
            !merge_base(&gh, "o/r", "main", "m39/integration")
                .unwrap_err()
                .kind
                .waits()
        );
    }

    // ---- the first-parent line ----

    /// Commit number `n`.
    fn id(n: usize) -> String {
        format!("{n:040x}")
    }

    fn listed(n: usize, parents: &[usize]) -> Value {
        let parents: Vec<Value> = parents.iter().map(|p| json!({"sha": id(*p)})).collect();
        json!({"sha": id(n), "parents": parents})
    }

    /// Commits `from` to `to` (left out), each the child of the next.
    fn straight(from: usize, to: usize) -> Vec<Value> {
        (from..to).map(|n| listed(n, &[n + 1])).collect()
    }

    /// Asks whether commit `n` is on the line of commit 1; with the pages read.
    fn line(pages: &[Result<Value, GhError>], n: usize) -> (Result<Line, GhError>, usize) {
        let mut gh = FakeGh::new();
        for (i, page) in pages.iter().enumerate() {
            let path = format!(
                "repos/o/r/commits?sha={}&per_page=100&page={}",
                id(1),
                i + 1
            );
            gh.on(Method::Get, &path, page.clone());
        }
        let got = on_first_parent_line(&gh, "o/r", &id(n), &id(1));
        (got, gh.calls().len())
    }

    #[test]
    fn line_on_one_page() {
        // 1 merges 3 into 2; 3 came from 4, and 2 and 4 from 5, the first commit.
        let page = [Ok(json!([
            listed(1, &[2, 3]),
            listed(3, &[4]),
            listed(4, &[5]),
            listed(2, &[5]),
            listed(5, &[]),
        ]))];
        for (n, want) in [
            (1, Line::On),
            (2, Line::On),
            (3, Line::Off),
            (4, Line::Off),
            (5, Line::On),
            (9, Line::Off),
        ] {
            assert_eq!(line(&page, n).0.unwrap(), want, "commit {n}");
        }
    }

    #[test]
    fn line_over_two_pages() {
        let mut second = straight(101, 150);
        second.push(listed(150, &[]));
        let pages = [Ok(Value::Array(straight(1, 101))), Ok(Value::Array(second))];
        for (n, want, reads) in [
            (100, Line::On, 1),
            // Named as a parent on the first page: no need for its own entry.
            (101, Line::On, 1),
            (102, Line::On, 2),
            (150, Line::On, 2),
            (999, Line::Off, 2),
        ] {
            let (got, calls) = line(&pages, n);
            assert_eq!((got.unwrap(), calls), (want, reads), "commit {n}");
        }
    }

    /// GitHub lists a side branch's commits among the line's: the line's next commit may be a
    /// page away, or listed before its child.
    #[test]
    fn line_waits_for_a_parent_not_read_yet() {
        let mut first = vec![listed(1, &[500, 2]), listed(501, &[])];
        first.extend(straight(2, 100));
        let second = json!([listed(500, &[501]), listed(100, &[501])]);
        let pages = [Ok(Value::Array(first)), Ok(second)];
        assert_eq!(line(&pages, 501).0.unwrap(), Line::On);
        assert_eq!(line(&pages, 50).0.unwrap(), Line::Off);
    }

    #[test]
    fn line_stops_at_the_bound() {
        let pages: Vec<_> = (0..11)
            .map(|p| Ok(Value::Array(straight(1 + p * 100, 101 + p * 100))))
            .collect();
        assert_eq!(LINE_COMMITS, 1000);
        let (got, calls) = line(&pages, 1001);
        assert_eq!((got.unwrap(), calls), (Line::On, 10));
        let (got, calls) = line(&pages, 1002);
        assert_eq!((got.unwrap(), calls), (Line::TooFar, 10));
    }

    #[test]
    fn line_odd_answers_are_errors() {
        let circle: Vec<Value> = [listed(1, &[2]), listed(2, &[1])].into();
        for (name, page) in [
            ("not a list", json!({"commits": []})),
            ("empty", json!([])),
            ("without the newest", json!([listed(2, &[])])),
            ("no parents", json!([{"sha": id(1)}])),
            (
                "parents not a list",
                json!([{"sha": id(1), "parents": id(7)}]),
            ),
            (
                "a parent without its id",
                json!([{"sha": id(1), "parents": [{}]}]),
            ),
            (
                "a parent's id odd",
                json!([{"sha": id(1), "parents": [{"sha": "main"}]}]),
            ),
            ("no id", json!([listed(1, &[7]), {"parents": []}])),
            ("the list ends before the line", json!([listed(1, &[2])])),
            ("a circle", Value::Array(circle)),
        ] {
            assert!(line(&[Ok(page)], 9).0.is_err(), "{name}");
        }
        // A whole first page without the newest commit, which comes on the second.
        let pages = [
            Ok(Value::Array(straight(2, 102))),
            Ok(json!([listed(1, &[2])])),
        ];
        assert!(line(&pages, 2).0.is_err());
        // A second page that does not go on.
        let pages = [Ok(Value::Array(straight(1, 101))), Ok(json!([]))];
        assert!(line(&pages, 999).0.is_err());
    }

    #[test]
    fn line_failures_keep_their_kind() {
        let first = Ok(Value::Array(straight(1, 101)));
        for (status, kind) in [
            (Some(502), GhErrorKind::Busy),
            (None, GhErrorKind::Unreachable),
            (Some(403), GhErrorKind::Rejected),
            (Some(404), GhErrorKind::Other),
        ] {
            let fails = || Err(err(status, kind));
            assert_eq!(line(&[fails()], 9).0.unwrap_err().kind, kind);
            let got = line(&[first.clone(), fails()], 999).0;
            assert_eq!(got.unwrap_err().kind, kind);
        }
    }
}

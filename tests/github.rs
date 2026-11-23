use factoryctl::github::cli::{gh_cli_args, parse_failure};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method, get_all, parse_time};
use serde_json::{Value, json};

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

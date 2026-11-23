use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method};
use factoryctl::tamper::{Entry, branch_tree};
use serde_json::{Value, json};

const REPO: &str = "owner/repo";
const TREE: &str = "t000000000000000000000000000000000000001";

fn branch_path(branch_enc: &str) -> String {
    format!("repos/{REPO}/branches/{branch_enc}")
}

fn tree_path() -> String {
    format!("repos/{REPO}/git/trees/{TREE}?recursive=1")
}

fn branch_answer() -> Value {
    json!({ "commit": { "commit": { "tree": { "sha": TREE } } } })
}

fn fake(branch_enc: &str, tree: Value) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &branch_path(branch_enc), Ok(branch_answer()));
    gh.on(Method::Get, &tree_path(), Ok(tree));
    gh
}

fn e(mode: &str, sha: &str) -> Entry {
    Entry {
        mode: mode.into(),
        sha: sha.into(),
    }
}

#[test]
fn tree_blobs_by_path() {
    let gh = fake(
        "m39%2Fintegration",
        json!({ "truncated": false, "tree": [
            { "path": "scripts", "mode": "040000", "type": "tree", "sha": "a1" },
            { "path": "scripts/run.sh", "mode": "100755", "type": "blob", "sha": "b2" },
            { "path": "CLAUDE.md", "mode": "100644", "type": "blob", "sha": "c3" },
            { "path": "link", "mode": "120000", "type": "blob", "sha": "d4" },
            { "path": "vendor/sub", "mode": "160000", "type": "commit", "sha": "e5" },
        ]}),
    );
    let map = branch_tree(&gh, REPO, "m39/integration").unwrap();
    assert_eq!(map.len(), 4, "{map:?}");
    assert_eq!(map["scripts/run.sh"], e("100755", "b2"));
    assert_eq!(map["CLAUDE.md"], e("100644", "c3"));
    assert_eq!(map["link"], e("120000", "d4"));
    assert_eq!(map["vendor/sub"], e("160000", "e5"));
    assert!(!map.contains_key("scripts"));
}

#[test]
fn truncated_tree_fails() {
    for truncated in [json!(true), json!("false"), json!(null), json!(0)] {
        let gh = fake(
            "main",
            json!({ "truncated": truncated, "tree": [
                { "path": "a", "mode": "100644", "type": "blob", "sha": "b" } ]}),
        );
        let err = branch_tree(&gh, REPO, "main").unwrap_err();
        assert!(err.contains("truncated"), "{truncated}: {err}");
    }
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &branch_path("main"), Ok(branch_answer()));
    gh.on(
        Method::Get,
        &tree_path(),
        Ok(json!({ "tree": [{ "path": "a", "mode": "100644", "type": "blob", "sha": "b" }] })),
    );
    assert!(
        branch_tree(&gh, REPO, "main").is_err(),
        "no truncated field"
    );
}

#[test]
fn branch_missing_fails() {
    let gh = FakeGh::new();
    assert!(branch_tree(&gh, REPO, "main").is_err());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &branch_path("main"),
        Err(GhError {
            status: Some(404),
            message: "Branch not found".into(),
        }),
    );
    assert!(
        branch_tree(&gh, REPO, "main")
            .unwrap_err()
            .contains("Branch not found")
    );
}

#[test]
fn tree_call_error_fails() {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &branch_path("main"), Ok(branch_answer()));
    assert!(branch_tree(&gh, REPO, "main").is_err());
}

#[test]
fn malformed_tree_fails() {
    let ok = json!({ "path": "a", "mode": "100644", "type": "blob", "sha": "b" });
    let rows: Vec<(&str, Value)> = vec![
        ("no tree array", json!({ "truncated": false })),
        ("tree not array", json!({ "truncated": false, "tree": {} })),
        (
            "entry not object",
            json!({ "truncated": false, "tree": ["x"] }),
        ),
        (
            "no path",
            json!({ "truncated": false, "tree": [{ "mode": "100644", "type": "blob", "sha": "b" }] }),
        ),
        (
            "no mode",
            json!({ "truncated": false, "tree": [{ "path": "a", "type": "blob", "sha": "b" }] }),
        ),
        (
            "no type",
            json!({ "truncated": false, "tree": [{ "path": "a", "mode": "100644", "sha": "b" }] }),
        ),
        (
            "no sha",
            json!({ "truncated": false, "tree": [{ "path": "a", "mode": "100644", "type": "blob" }] }),
        ),
        (
            "sha not string",
            json!({ "truncated": false, "tree": [{ "path": "a", "mode": "100644", "type": "blob", "sha": 5 }] }),
        ),
        (
            "unknown type",
            json!({ "truncated": false, "tree": [{ "path": "a", "mode": "100644", "type": "weird", "sha": "b" }] }),
        ),
        (
            "bad entry after good",
            json!({ "truncated": false, "tree": [ok, { "path": "z" }] }),
        ),
    ];
    for (name, tree) in rows {
        let gh = fake("main", tree);
        assert!(branch_tree(&gh, REPO, "main").is_err(), "row {name}");
    }
    for (name, answer) in [
        ("no tree sha", json!({ "commit": { "commit": {} } })),
        (
            "sha not string",
            json!({ "commit": { "commit": { "tree": { "sha": 1 } } } }),
        ),
        ("empty", json!({})),
    ] {
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &branch_path("main"), Ok(answer));
        assert!(branch_tree(&gh, REPO, "main").is_err(), "row {name}");
    }
}

#[test]
fn branch_name_is_encoded() {
    let gh = fake(
        "m39%2Fintegration",
        json!({ "truncated": false, "tree": [] }),
    );
    branch_tree(&gh, REPO, "m39/integration").unwrap();
    let calls = gh.calls();
    assert_eq!(calls[0].1, branch_path("m39%2Fintegration"));
    assert_eq!(calls[1].1, tree_path());
}

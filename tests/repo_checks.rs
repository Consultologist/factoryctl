use factoryctl::config::BuildConfig;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method};
use factoryctl::repo_checks::{check_branch_rules, check_hash_algorithm, check_tag_ruleset};
use serde_json::{Value, json};

mod common;

const ALL: [&str; 4] = [
    "pull_request",
    "required_status_checks",
    "non_fast_forward",
    "deletion",
];

fn cfg() -> BuildConfig {
    let tmp = tempfile::tempdir().unwrap();
    common::fixture_build(tmp.path())
}

fn enc(b: &str) -> String {
    b.replace('/', "%2F")
}

fn rules_path(c: &BuildConfig, b: &str) -> String {
    format!(
        "repos/{}/rules/branches/{}?per_page=100&page=1",
        c.repository,
        enc(b)
    )
}

fn rule(kind: &str, ruleset: u64, checks: &[&str]) -> Value {
    if kind == "required_status_checks" {
        let list: Vec<Value> = checks.iter().map(|c| json!({ "context": c })).collect();
        json!({ "type": kind, "ruleset_id": ruleset,
                "parameters": { "required_status_checks": list } })
    } else {
        json!({ "type": kind, "ruleset_id": ruleset })
    }
}

fn ruleset_path(c: &BuildConfig, id: u64) -> String {
    format!("repos/{}/rulesets/{id}", c.repository)
}

fn script_branch(
    fake: &mut FakeGh,
    c: &BuildConfig,
    b: &str,
    id: u64,
    kinds: &[&str],
    checks: &[&str],
    mode: &str,
) {
    let rules: Vec<Value> = kinds.iter().map(|k| rule(k, id, checks)).collect();
    fake.on(Method::Get, &rules_path(c, b), Ok(Value::Array(rules)));
    fake.on(
        Method::Get,
        &ruleset_path(c, id),
        Ok(json!({ "id": id, "enforcement": mode })),
    );
}

fn good(c: &BuildConfig) -> FakeGh {
    let mut f = FakeGh::new();
    script_branch(&mut f, c, &c.base_branch, 1, &ALL, &["test"], "active");
    script_branch(
        &mut f,
        c,
        &c.integration_branch,
        2,
        &ALL,
        &["test"],
        "active",
    );
    f
}

#[test]
fn all_rules_pass() {
    let c = cfg();
    assert_eq!(check_branch_rules(&good(&c), &c), Ok(()));
}

#[test]
fn missing_rule_table() {
    let c = cfg();
    for (which, branch) in [
        ("base", &c.base_branch),
        ("integration", &c.integration_branch),
    ] {
        for missing in ALL {
            let mut f = FakeGh::new();
            let kinds: Vec<&str> = ALL.iter().copied().filter(|k| *k != missing).collect();
            if which == "base" {
                script_branch(&mut f, &c, &c.base_branch, 1, &kinds, &["test"], "active");
                script_branch(
                    &mut f,
                    &c,
                    &c.integration_branch,
                    2,
                    &ALL,
                    &["test"],
                    "active",
                );
            } else {
                script_branch(&mut f, &c, &c.base_branch, 1, &ALL, &["test"], "active");
                script_branch(
                    &mut f,
                    &c,
                    &c.integration_branch,
                    2,
                    &kinds,
                    &["test"],
                    "active",
                );
            }
            let errs = check_branch_rules(&f, &c).unwrap_err();
            let want = format!("{branch} has no '{missing}' rule");
            assert!(
                errs.iter().any(|e| e.starts_with(&want)),
                "row {which}/{missing}: {errs:?}"
            );
        }
    }
}

#[test]
fn required_check_absent_fails() {
    let c = cfg();
    let mut f = FakeGh::new();
    script_branch(&mut f, &c, &c.base_branch, 1, &ALL, &["lint"], "active");
    script_branch(
        &mut f,
        &c,
        &c.integration_branch,
        2,
        &ALL,
        &["test"],
        "active",
    );
    let errs = check_branch_rules(&f, &c).unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(
        errs[0].contains(&c.base_branch) && errs[0].contains("'test'"),
        "{errs:?}"
    );
}

#[test]
fn evaluate_mode_rule_does_not_count() {
    let c = cfg();
    let mut f = FakeGh::new();
    // Base: deletion comes from an evaluate-mode ruleset (id 3); the rest are active.
    let mut rules: Vec<Value> = ALL
        .iter()
        .filter(|k| **k != "deletion")
        .map(|k| rule(k, 1, &["test"]))
        .collect();
    rules.push(rule("deletion", 3, &[]));
    f.on(
        Method::Get,
        &rules_path(&c, &c.base_branch),
        Ok(Value::Array(rules)),
    );
    f.on(
        Method::Get,
        &ruleset_path(&c, 1),
        Ok(json!({ "enforcement": "active" })),
    );
    f.on(
        Method::Get,
        &ruleset_path(&c, 3),
        Ok(json!({ "enforcement": "evaluate" })),
    );
    script_branch(
        &mut f,
        &c,
        &c.integration_branch,
        2,
        &ALL,
        &["test"],
        "active",
    );
    let errs = check_branch_rules(&f, &c).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.starts_with(&format!("{} has no 'deletion' rule", c.base_branch))),
        "{errs:?}"
    );
}

#[test]
fn rules_api_error_fails() {
    let c = cfg();
    let f = FakeGh::new();
    let errs = check_branch_rules(&f, &c).unwrap_err();
    assert!(!errs.is_empty());
}

#[test]
fn ruleset_read_error_fails() {
    let c = cfg();
    let mut f = FakeGh::new();
    f.on(
        Method::Get,
        &rules_path(&c, &c.base_branch),
        Ok(json!([rule("deletion", 1, &[])])),
    );
    f.on(
        Method::Get,
        &ruleset_path(&c, 1),
        Err(GhError {
            status: Some(502),
            message: "bad gateway".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    assert!(check_branch_rules(&f, &c).is_err());
}

#[test]
fn slash_branch_name_is_encoded() {
    let c = cfg();
    assert_eq!(enc("m39/integration"), "m39%2Fintegration");
    let mut f = FakeGh::new();
    script_branch(&mut f, &c, "m39/integration", 1, &ALL, &["test"], "active");
    let mut c2 = c.clone();
    c2.base_branch = "m39/integration".into();
    c2.integration_branch = "m39/integration".into();
    assert_eq!(check_branch_rules(&f, &c2), Ok(()));
}

fn tag_detail(
    include: &[&str],
    exclude: &[&str],
    kinds: &[&str],
    target: &str,
    mode: &str,
) -> Value {
    let rules: Vec<Value> = kinds.iter().map(|k| json!({ "type": k })).collect();
    json!({ "id": 9, "target": target, "enforcement": mode,
            "conditions": { "ref_name": { "include": include, "exclude": exclude } },
            "rules": rules })
}

fn tag_fake(c: &BuildConfig, detail: Value) -> FakeGh {
    let mut f = FakeGh::new();
    f.on(
        Method::Get,
        &format!(
            "repos/{}/rulesets?includes_parents=true&per_page=100&page=1",
            c.repository
        ),
        Ok(json!([{ "id": 9, "name": "tags",
            "target": detail["target"], "enforcement": detail["enforcement"] }])),
    );
    f.on(Method::Get, &ruleset_path(c, 9), Ok(detail));
    f
}

#[test]
fn tag_ruleset_table() {
    let c = cfg();
    let t = ["creation", "update", "deletion"];
    let rows: Vec<(&str, Value, bool)> = vec![
        (
            "active_all_tags_passes",
            tag_detail(&["~ALL"], &[], &t, "tag", "active"),
            true,
        ),
        (
            "evaluate_mode_fails",
            tag_detail(&["~ALL"], &[], &t, "tag", "evaluate"),
            false,
        ),
        (
            "branch_target_fails",
            tag_detail(&["~ALL"], &[], &t, "branch", "active"),
            false,
        ),
        (
            "only_some_tags_fails",
            tag_detail(&["refs/tags/v*"], &[], &t, "tag", "active"),
            false,
        ),
        (
            "excluded_pattern_fails",
            tag_detail(&["~ALL"], &["refs/tags/x"], &t, "tag", "active"),
            false,
        ),
        (
            "missing_deletion_rule_fails",
            tag_detail(&["~ALL"], &[], &["creation", "update"], "tag", "active"),
            false,
        ),
        (
            "missing_update_rule_fails",
            tag_detail(&["~ALL"], &[], &["creation", "deletion"], "tag", "active"),
            false,
        ),
        (
            "missing_creation_rule_fails",
            tag_detail(&["~ALL"], &[], &["update", "deletion"], "tag", "active"),
            false,
        ),
    ];
    for (name, detail, ok) in rows {
        let f = tag_fake(&c, detail);
        assert_eq!(check_tag_ruleset(&f, &c).is_ok(), ok, "row {name}");
    }
}

#[test]
fn tag_ruleset_without_conditions_fails() {
    let c = cfg();
    let f = tag_fake(
        &c,
        json!({ "id": 9, "target": "tag", "enforcement": "active",
        "rules": [{"type":"creation"},{"type":"update"},{"type":"deletion"}] }),
    );
    assert!(check_tag_ruleset(&f, &c).is_err());
}

#[test]
fn tag_api_error_fails() {
    let c = cfg();
    assert!(check_tag_ruleset(&FakeGh::new(), &c).is_err());
}

fn hash_fake(c: &BuildConfig, a: Result<Value, GhError>) -> FakeGh {
    let mut f = FakeGh::new();
    f.on(
        Method::Get,
        &format!("repos/{}/hash-algorithm", c.repository),
        a,
    );
    f
}

#[test]
fn sha1_passes() {
    let c = cfg();
    assert_eq!(
        check_hash_algorithm(&hash_fake(&c, Ok(json!({"hash_algorithm":"sha1"}))), &c),
        Ok(())
    );
}

#[test]
fn sha256_fails() {
    let c = cfg();
    let e = check_hash_algorithm(&hash_fake(&c, Ok(json!({"hash_algorithm":"sha256"}))), &c)
        .unwrap_err();
    assert!(e.contains("sha256"));
}

#[test]
fn hash_missing_field_fails() {
    let c = cfg();
    assert!(check_hash_algorithm(&hash_fake(&c, Ok(json!({}))), &c).is_err());
}

#[test]
fn hash_api_error_fails() {
    let c = cfg();
    let f = hash_fake(
        &c,
        Err(GhError {
            status: Some(500),
            message: "boom".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    assert!(check_hash_algorithm(&f, &c).is_err());
}

/// A malformed rule on the base branch fails closed, naming what it lacks, even when every
/// other rule is in place.
#[test]
fn malformed_branch_rule_table() {
    let c = cfg();
    let rows: [(&str, Value, &str); 3] = [
        (
            "rule_without_ruleset_id",
            json!({ "type": "deletion" }),
            "have a rule without a ruleset_id",
        ),
        (
            "rule_without_type",
            json!({ "ruleset_id": 1 }),
            "has no type",
        ),
        (
            "status_checks_without_list",
            json!({ "type": "required_status_checks", "ruleset_id": 1, "parameters": {} }),
            "lists no checks",
        ),
    ];
    let mut failures = Vec::new();
    for (name, extra, want) in rows {
        let mut f = FakeGh::new();
        let mut rules: Vec<Value> = ALL.iter().map(|k| rule(k, 1, &["test"])).collect();
        rules.push(extra);
        f.on(
            Method::Get,
            &rules_path(&c, &c.base_branch),
            Ok(Value::Array(rules)),
        );
        f.on(
            Method::Get,
            &ruleset_path(&c, 1),
            Ok(json!({ "id": 1, "enforcement": "active" })),
        );
        script_branch(
            &mut f,
            &c,
            &c.integration_branch,
            2,
            &ALL,
            &["test"],
            "active",
        );
        match check_branch_rules(&f, &c) {
            Err(errs) if errs.iter().any(|e| e.contains(want)) => {}
            other => failures.push(format!("row {name}: {other:?}")),
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

fn tags_list_path(c: &BuildConfig) -> String {
    format!(
        "repos/{}/rulesets?includes_parents=true&per_page=100&page=1",
        c.repository
    )
}

/// An active tag ruleset in the list without an id cannot be read: a failure.
#[test]
fn tag_list_entry_without_id_fails() {
    let c = cfg();
    let mut f = FakeGh::new();
    f.on(
        Method::Get,
        &tags_list_path(&c),
        Ok(json!([{ "name": "tags", "target": "tag", "enforcement": "active" }])),
    );
    let errs = check_tag_ruleset(&f, &c).unwrap_err();
    assert_eq!(errs, ["A tag ruleset in the list has no id."]);
}

/// The list calls the ruleset active but its own detail says evaluate: the detail wins.
#[test]
fn tag_list_active_detail_evaluate_fails() {
    let c = cfg();
    let t = ["creation", "update", "deletion"];
    let mut f = FakeGh::new();
    f.on(
        Method::Get,
        &tags_list_path(&c),
        Ok(json!([{ "id": 9, "name": "tags", "target": "tag", "enforcement": "active" }])),
    );
    f.on(
        Method::Get,
        &ruleset_path(&c, 9),
        Ok(tag_detail(&["~ALL"], &[], &t, "tag", "evaluate")),
    );
    let errs = check_tag_ruleset(&f, &c).unwrap_err();
    assert!(
        errs[0].contains("has no active tag ruleset covering all tags"),
        "{errs:?}"
    );
}

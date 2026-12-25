//! `doctor`'s GitHub rows beyond `run`'s checks, against a scripted `FakeGh`, and the bounded
//! `gh` it runs them with.

mod common;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use factoryctl::commands::{ColorChoice, Style};
use factoryctl::config::BuildConfig;
use factoryctl::doctor::areas::still_to_build;
use factoryctl::doctor::github::{area_branches, driver_rows};
use factoryctl::doctor::report::Report;
use factoryctl::doctor::sys::BoundedGh;
use factoryctl::github::cli::parse_failure;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{Gh, GhError, Method};
use serde_json::{Value, json};
use time::OffsetDateTime;

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const CONTENT: [&str; 3] = [
    "repos/Consultologist/consultologist-agents",
    "repos/Consultologist/consultologist-package-format",
    "repos/Consultologist/consultologist-provenance",
];
fn now() -> OffsetDateTime {
    factoryctl::github::parse_time("2026-11-24T12:00:00Z").unwrap()
}
const PAGE: &str = "per_page=100&page=1";

fn cfg() -> BuildConfig {
    let tmp = tempfile::tempdir().unwrap();
    common::fixture_build(tmp.path())
}

fn b64(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk.len();
        let v = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= n {
                out.push(A[(v >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
        // GitHub wraps its base64 at 60 characters; a newline now and then proves it is
        // tolerated.
        if out.len() % 61 == 60 {
            out.push('\n');
        }
    }
    out
}

fn status(code: u16) -> GhError {
    GhError {
        status: Some(code),
        message: "scripted".to_string(),
        kind: factoryctl::github::GhErrorKind::Other,
    }
}

/// Every call answered so that each row passes.
fn good() -> FakeGh {
    let mut gh = FakeGh::new();
    defaults(&mut gh);
    gh
}

/// Scripts the passing answers. FakeGh serves a path's answers in the order scripted, so a
/// test scripts its own answers first and then these.
fn defaults(gh: &mut FakeGh) {
    for b in ["main", "m39-build"] {
        gh.on(
            Method::Get,
            &format!("{R}/rules/branches/{b}?{PAGE}"),
            Ok(json!([
                {"type": "pull_request", "ruleset_id": 1,
                 "parameters": {"required_approving_review_count": 0}},
                {"type": "deletion", "ruleset_id": 1}
            ])),
        );
    }
    for r in std::iter::once(R).chain(CONTENT) {
        gh.on(
            Method::Get,
            &format!("{r}/actions/secrets"),
            Ok(json!({"total_count": 0, "secrets": []})),
        );
        gh.on(
            Method::Get,
            &format!("{r}/environments?{PAGE}"),
            Ok(json!({"total_count": 0, "environments": []})),
        );
    }
    gh.on(
        Method::Get,
        &format!("{R}/interaction-limits"),
        Ok(
            json!({"limit": "collaborators_only", "origin": "repository",
                  "expires_at": "2027-05-01T00:00:00Z"}),
        ),
    );
    gh.on(
        Method::Get,
        &format!("{R}/actions/permissions/workflow"),
        Ok(json!({"default_workflow_permissions": "read",
                  "can_approve_pull_request_reviews": false})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/contents/.github/workflows?ref=main"),
        Ok(json!([
            {"type": "file", "name": "ci.yml", "path": ".github/workflows/ci.yml"},
            {"type": "file", "name": "README.md", "path": ".github/workflows/README.md"}
        ])),
    );
    repository(gh, json!(true));
    workflow(
        gh,
        "ci.yml",
        "on: push\npermissions:\n  contents: read\n  checks: read\n",
    );
    gh.on(
        Method::Get,
        &format!("{R}/branches/m39-build"),
        Ok(json!({"name": "m39-build"})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/labels?{PAGE}"),
        Ok(json!([
            {"name": "M39-Area"}, {"name": "m39-build-parent"},
            {"name": "m39-built"}, {"name": "needs-decision"}, {"name": "bug"}
        ])),
    );
}

/// The repository's own answer: squash merges allowed, `main` the default branch.
fn repository(gh: &mut FakeGh, allow_squash: Value) {
    let mut answer = json!({"full_name": "Consultologist/Consultologist-Blazor",
                            "default_branch": "main"});
    if !allow_squash.is_null() {
        answer["allow_squash_merge"] = allow_squash;
    }
    gh.on(Method::Get, R, Ok(answer));
}

fn workflow(gh: &mut FakeGh, name: &str, text: &str) {
    gh.on(
        Method::Get,
        &format!("{R}/contents/.github/workflows/{name}?ref=main"),
        Ok(json!({"type": "file", "encoding": "base64", "content": b64(text.as_bytes())})),
    );
}

fn report(gh: &FakeGh) -> (String, bool) {
    let cfg = cfg();
    let mut buf = Vec::new();
    let failed = {
        let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
        driver_rows(gh, &cfg, now(), &mut r);
        r.failed()
    };
    (String::from_utf8(buf).unwrap(), failed)
}

fn line<'a>(out: &'a str, mark: &str, name: &str) -> Option<&'a str> {
    let head = format!("{mark} {name}");
    out.lines()
        .find(|l| *l == head || l.starts_with(&format!("{head}: ")))
}

fn assert_line(out: &str, mark: &str, name: &str, words: &[&str]) {
    let Some(l) = line(out, mark, name) else {
        panic!("no \"{mark} {name}\" line in:\n{out}");
    };
    for w in words {
        assert!(l.contains(w), "{w:?} not in {l:?}\n{out}");
    }
}

fn env(gh: &mut FakeGh, repo: &str, name: &str, policy: Value, secrets: u64) {
    gh.on(
        Method::Get,
        &format!("{repo}/environments?{PAGE}"),
        Ok(json!({"total_count": 1, "environments": [
            {"name": name, "deployment_branch_policy": policy}
        ]})),
    );
    gh.on(
        Method::Get,
        &format!("{repo}/environments/{name}/secrets"),
        Ok(json!({"total_count": secrets, "secrets": []})),
    );
}

fn policies(gh: &mut FakeGh, repo: &str, env: &str, list: Value) {
    gh.on(
        Method::Get,
        &format!("{repo}/environments/{env}/deployment-branch-policies?{PAGE}"),
        Ok(json!({"total_count": list.as_array().map_or(0, Vec::len), "branch_policies": list})),
    );
}

// ---- every row passing ----

#[test]
fn all_pass() {
    let (out, failed) = report(&good());
    assert!(!failed, "{out}");
    for name in [
        "approving reviews",
        "secrets",
        "environments",
        "interaction limits",
        "workflow permissions",
        "checks: write",
        "workflow writes",
        "integration branch",
        "labels",
        "squash merges",
    ] {
        assert!(line(&out, "✓", name).is_some(), "no ✓ {name} in:\n{out}");
    }
    assert_eq!(out.lines().count(), 10, "{out}");
}

#[test]
fn only_get_calls() {
    let mut gh = FakeGh::new();
    env(
        &mut gh,
        R,
        "production",
        json!({"protected_branches": false, "custom_branch_policies": true}),
        2,
    );
    policies(
        &mut gh,
        R,
        "production",
        json!([{"name": "main", "type": "branch"}]),
    );
    gh.on(
        Method::Get,
        &format!("{R}/branches/m39-build"),
        Err(status(404)),
    );
    defaults(&mut gh);
    report(&gh);
    let calls = gh.calls();
    assert!(!calls.is_empty());
    for (m, p, f) in calls {
        assert_eq!(m, Method::Get, "{p}");
        assert!(f.is_empty(), "{p}");
    }
}

// ---- approving reviews ----

#[test]
fn approving_reviews_required_warns() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/rules/branches/m39-build?{PAGE}"),
        Ok(json!([{"type": "pull_request", "ruleset_id": 2,
                   "parameters": {"required_approving_review_count": 1}}])),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(
        &out,
        "!",
        "approving reviews",
        &[
            "m39-build",
            "the driver's merge would wait forever for a review",
        ],
    );
}

#[test]
fn approving_reviews_branch_name_is_encoded() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = common::fixture_build(tmp.path());
    cfg.integration_branch = "m39/build".to_string();
    let gh = good();
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
    driver_rows(&gh, &cfg, now(), &mut r);
    assert!(
        gh.calls()
            .iter()
            .any(|(_, p, _)| p == &format!("{R}/rules/branches/m39%2Fbuild?{PAGE}"))
    );
    assert!(
        gh.calls()
            .iter()
            .any(|(_, p, _)| p == &format!("{R}/branches/m39%2Fbuild"))
    );
}

// ---- secrets ----

#[test]
fn repository_secret_fails() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{}/actions/secrets", CONTENT[1]),
        Ok(json!({"total_count": 1, "secrets": [{"name": "NPM_TOKEN"}]})),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed);
    assert_line(
        &out,
        "✗",
        "secrets",
        &[
            "Consultologist/consultologist-package-format",
            "NPM_TOKEN",
            "move them into environments limited to main",
        ],
    );
}

#[test]
fn read_error_fails_naming_call() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/actions/secrets"),
        Err(status(500)),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed);
    assert_line(&out, "✗", "secrets", &["actions/secrets", "HTTP 500"]);
}

// ---- environments ----

#[test]
fn environment_limited_to_base_passes() {
    let mut gh = FakeGh::new();
    env(
        &mut gh,
        R,
        "production",
        json!({"protected_branches": false, "custom_branch_policies": true}),
        2,
    );
    policies(
        &mut gh,
        R,
        "production",
        json!([{"name": "main", "type": "branch"}]),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert!(line(&out, "✓", "environments").is_some(), "{out}");
}

#[test]
fn environment_secret_on_any_branch_fails() {
    let mut gh = FakeGh::new();
    env(&mut gh, R, "production", Value::Null, 1);
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed);
    assert_line(&out, "✗", "environments", &["production", "main"]);
}

#[test]
fn environment_secret_on_protected_branches_fails() {
    let mut gh = FakeGh::new();
    env(
        &mut gh,
        R,
        "production",
        json!({"protected_branches": true, "custom_branch_policies": false}),
        1,
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed);
    assert_line(&out, "✗", "environments", &["production", "main"]);
}

#[test]
fn environment_policy_naming_another_branch_fails() {
    let mut gh = FakeGh::new();
    env(
        &mut gh,
        CONTENT[0],
        "deploy",
        json!({"protected_branches": false, "custom_branch_policies": true}),
        1,
    );
    policies(
        &mut gh,
        CONTENT[0],
        "deploy",
        json!([{"name": "main", "type": "branch"}, {"name": "m39-*", "type": "branch"}]),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed);
    assert_line(
        &out,
        "✗",
        "environments",
        &["deploy", "Consultologist/consultologist-agents", "m39-*"],
    );
}

// ---- environments: secrets the driver token may not read (0.4.0, #124) ----

/// Environments `names` of the build's repository, each with selected deployment rules.
fn listed(gh: &mut FakeGh, names: &[&str]) {
    let envs: Vec<Value> = names
        .iter()
        .map(|n| json!({"name": n, "deployment_branch_policy": null}))
        .collect();
    gh.on(
        Method::Get,
        &format!("{R}/environments?{PAGE}"),
        Ok(json!({"total_count": envs.len(), "environments": envs})),
    );
}

fn secrets_refused(gh: &mut FakeGh, env: &str, message: &str) {
    gh.on(
        Method::Get,
        &format!("{R}/environments/{env}/secrets"),
        Err(GhError {
            message: message.to_string(),
            ..status(403)
        }),
    );
}

const TOKEN_REFUSAL: &str = "Resource not accessible by personal access token";

#[test]
fn environment_secrets_token_403_warns() {
    let mut gh = FakeGh::new();
    listed(&mut gh, &["production"]);
    secrets_refused(&mut gh, "production", TOKEN_REFUSAL);
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    let owner = cfg().gate.owner;
    assert_line(
        &out,
        "!",
        "environments",
        &[
            "environment production of Consultologist/Consultologist-Blazor's secrets",
            "Environments: read-only (/usr/share/doc/factoryctl/docs/07-build-server.md)",
            &format!(
                "check production of Consultologist/Consultologist-Blazor by hand as {owner} \
                 (Settings, Environments)"
            ),
        ],
    );
    assert!(line(&out, "✓", "environments").is_none(), "{out}");
}

#[test]
fn environment_secrets_other_403_fails() {
    let mut gh = FakeGh::new();
    listed(&mut gh, &["production"]);
    secrets_refused(&mut gh, "production", "API rate limit exceeded for user");
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "environments",
        &["environments/production/secrets", "HTTP 403"],
    );
    assert!(line(&out, "!", "environments").is_none(), "{out}");
}

#[test]
fn environment_403_does_not_hide_the_next() {
    let mut gh = FakeGh::new();
    listed(&mut gh, &["production", "staging"]);
    secrets_refused(&mut gh, "production", TOKEN_REFUSAL);
    gh.on(
        Method::Get,
        &format!("{R}/environments/staging/secrets"),
        Ok(json!({"total_count": 1, "secrets": []})),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(&out, "!", "environments", &["production"]);
    assert_line(&out, "✗", "environments", &["staging", "any branch"]);
}

// ---- environments: deployments from a tag or the integration branch (0.3.0, #68) ----

/// What every failing deployment rule's line says is wanted.
const WANTED: &str = "Wanted: main, a tag pattern with an active tag ruleset on all tags, or \
                      m39-build with owner as the only required reviewer";

/// One environment `name` of `repo` with 1 secret, selected deployment rules `rules`, and the
/// environment's `protection_rules` (`Value::Null`: the key left out).
fn deploys(gh: &mut FakeGh, repo: &str, name: &str, rules: Value, protection: Value) {
    let mut e = json!({"name": name,
        "deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}});
    if !protection.is_null() {
        e["protection_rules"] = protection;
    }
    gh.on(
        Method::Get,
        &format!("{repo}/environments?{PAGE}"),
        Ok(json!({"total_count": 1, "environments": [e]})),
    );
    gh.on(
        Method::Get,
        &format!("{repo}/environments/{name}/secrets"),
        Ok(json!({"total_count": 1, "secrets": []})),
    );
    policies(gh, repo, name, rules);
}

/// The environment's required reviewers, as GitHub's environment answer gives them.
fn reviewers(list: Value) -> Value {
    json!([{"id": 1, "type": "required_reviewers", "prevent_self_review": false,
            "reviewers": list}])
}

fn user(login: &str) -> Value {
    json!({"type": "User", "reviewer": {"login": login, "id": 7}})
}

/// `repo`'s rulesets: an active tag ruleset (id 9) covering `include`, with creation, update and
/// deletion, `enforcement` as given, and no one who may bypass it; `None`, no tag ruleset at all.
fn tag_ruleset(gh: &mut FakeGh, repo: &str, enforcement: Option<&str>, include: &str) {
    match enforcement {
        None => {
            gh.on(
                Method::Get,
                &format!("{repo}/rulesets?includes_parents=true&{PAGE}"),
                Ok(json!([{"id": 3, "target": "branch", "enforcement": "active"}])),
            );
        }
        Some(e) => tag_ruleset_with(gh, repo, e, include, Some(json!([]))),
    }
}

/// As [`tag_ruleset`], with the ruleset's `bypass_actors` as given (`None`: left out of the
/// answer, as GitHub does for a reader who is not an admin).
fn tag_ruleset_with(
    gh: &mut FakeGh,
    repo: &str,
    enforcement: &str,
    include: &str,
    bypass: Option<Value>,
) {
    gh.on(
        Method::Get,
        &format!("{repo}/rulesets?includes_parents=true&{PAGE}"),
        Ok(json!([{"id": 9, "target": "tag", "enforcement": enforcement}])),
    );
    let mut detail = json!({"id": 9, "target": "tag", "enforcement": enforcement,
              "conditions": {"ref_name": {"include": [include], "exclude": []}},
              "rules": [{"type": "creation"}, {"type": "update"}, {"type": "deletion"}]});
    if let Some(b) = bypass {
        detail["bypass_actors"] = b;
    }
    gh.on(Method::Get, &format!("{repo}/rulesets/9"), Ok(detail));
}

fn actor(kind: &str, id: Value) -> Value {
    json!({"actor_id": id, "actor_type": kind, "bypass_mode": "always"})
}

/// An environment deployed from tag `v*` of the build's repository, its tag ruleset's
/// `bypass_actors` as given.
fn tag_bypass_report(bypass: Option<Value>) -> (String, bool, FakeGh) {
    let mut gh = FakeGh::new();
    deploys(
        &mut gh,
        R,
        "production",
        json!([{"name": "v*", "type": "tag"}]),
        json!([]),
    );
    tag_ruleset_with(&mut gh, R, "active", "~ALL", bypass);
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    (out, failed, gh)
}

/// #117: the tag ruleset counts only when no one may bypass it.
#[test]
fn environment_tag_ruleset_with_no_bypass_passes() {
    let (out, failed, gh) = tag_bypass_report(Some(json!([])));
    assert!(!failed, "{out}");
    assert!(line(&out, "✓", "environments").is_some(), "{out}");
    assert!(!gh.calls().iter().any(|(_, p, _)| p.starts_with("users/")));
}

/// #117: anyone who may bypass the tag ruleset fails, naming the actor: the repository admin role
/// and the owner's own user too, since a write deploy key counts as the admin role.
#[test]
fn environment_tag_ruleset_bypassed_by_anyone_fails_naming_the_actor() {
    for (bypass, named) in [
        (
            json!([actor("RepositoryRole", json!(5))]),
            "RepositoryRole 5",
        ),
        (json!([actor("User", json!(42))]), "User 42"),
        (json!([actor("Team", json!(12))]), "Team 12"),
        (json!([actor("Integration", json!(34))]), "Integration 34"),
        (json!([actor("User", json!(99))]), "User 99"),
        (
            json!([actor("RepositoryRole", json!(4))]),
            "RepositoryRole 4",
        ),
        (
            json!([actor("OrganizationAdmin", Value::Null)]),
            "OrganizationAdmin",
        ),
        (json!([actor("DeployKey", Value::Null)]), "DeployKey"),
        (
            json!([actor("User", json!(42)), actor("Team", json!(12))]),
            "User 42, Team 12",
        ),
    ] {
        let (out, failed, _) = tag_bypass_report(Some(bypass.clone()));
        assert!(failed, "{bypass}: {out}");
        assert_line(
            &out,
            "✗",
            "environments",
            &[
                "production",
                "tag v*",
                "ruleset 9",
                "may be bypassed by",
                named,
                "deploy key",
                "Empty its bypass list",
                WANTED,
            ],
        );
    }
}

/// R31: two tag rulesets on all tags, one that a team may bypass and one whose bypass list is not
/// in the answer: the fault seen wins, in either order (a `✗`, not a `!`).
#[test]
fn environment_tag_ruleset_seen_bypass_wins_over_unseen() {
    for order in [[9u64, 10], [10, 9]] {
        let mut gh = FakeGh::new();
        deploys(
            &mut gh,
            R,
            "production",
            json!([{"name": "v*", "type": "tag"}]),
            json!([]),
        );
        gh.on(
            Method::Get,
            &format!("{R}/rulesets?includes_parents=true&{PAGE}"),
            Ok(json!(
                order
                    .iter()
                    .map(|id| json!({"id": id, "target": "tag", "enforcement": "active"}))
                    .collect::<Vec<_>>()
            )),
        );
        for id in [9u64, 10] {
            let mut detail = json!({"id": id, "target": "tag", "enforcement": "active",
                "conditions": {"ref_name": {"include": ["~ALL"], "exclude": []}},
                "rules": [{"type": "creation"}, {"type": "update"}, {"type": "deletion"}]});
            if id == 9 {
                detail["bypass_actors"] = json!([actor("Team", json!(12))]);
            }
            gh.on(Method::Get, &format!("{R}/rulesets/{id}"), Ok(detail));
        }
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        assert!(failed, "{order:?}: {out}");
        assert_line(
            &out,
            "✗",
            "environments",
            &["tag v*", "ruleset 9", "may be bypassed by", "Team 12"],
        );
        assert!(
            line(&out, "!", "environments").is_none(),
            "{order:?}: {out}"
        );
    }
}

/// R31: the same for the area branches: one blocking ruleset a team may bypass and one whose
/// bypass list is not in the answer is a `✗`, in either order.
#[test]
fn area_branches_seen_bypass_wins_over_unseen() {
    for order in [[21u64, 22], [22, 21]] {
        let mut gh = FakeGh::new();
        branch_rules(
            &mut gh,
            "m39-area-03",
            json!(
                order
                    .iter()
                    .map(|id| json!({"type": "non_fast_forward", "ruleset_id": id}))
                    .collect::<Vec<_>>()
            ),
        );
        ruleset_with(
            &mut gh,
            21,
            "active",
            Some(json!([actor("Team", json!(12))])),
        );
        ruleset_with(&mut gh, 22, "active", None);
        let (out, failed) = area_report(&gh, Ok(vec!["03"]));
        assert!(failed, "{order:?}: {out}");
        assert_line(
            &out,
            "✗",
            "area branches",
            &["ruleset 21", "may be bypassed by", "Team 12"],
        );
        assert!(
            line(&out, "!", "area branches").is_none(),
            "{order:?}: {out}"
        );
    }
}

/// R30: `bypass_actors` left out (the token is not an admin's): a warning that doctor cannot see
/// the bypasses, and the owner checks them by hand.
#[test]
fn environment_tag_ruleset_bypass_unseen_warns() {
    let (out, failed, gh) = tag_bypass_report(None);
    assert!(!failed, "{out}");
    assert_line(
        &out,
        "!",
        "environments",
        &[
            "production",
            "tag ruleset 9",
            "cannot see who may bypass",
            "check by hand",
            "bypass list is empty",
            "owner",
        ],
    );
    assert!(!gh.calls().iter().any(|(_, p, _)| p.starts_with("users/")));
}

/// R30: a malformed `bypass_actors` fails and says so.
#[test]
fn environment_tag_ruleset_bypass_unreadable_fails() {
    for bypass in [
        json!("all"),
        json!([{"actor_id": 5}]),
        json!([actor("User", json!("42"))]),
    ] {
        let (out, failed, _) = tag_bypass_report(Some(bypass.clone()));
        assert!(failed, "{bypass}: {out}");
        assert_line(&out, "✗", "environments", &["rulesets/9", "bypass_actors"]);
    }
}

#[test]
fn environment_from_a_tag_with_the_tag_ruleset_passes() {
    let mut gh = FakeGh::new();
    deploys(
        &mut gh,
        R,
        "production",
        json!([{"name": "v*", "type": "tag"}]),
        json!([]),
    );
    tag_ruleset(&mut gh, R, Some("active"), "~ALL");
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert!(line(&out, "✓", "environments").is_some(), "{out}");
}

#[test]
fn environment_from_the_integration_branch_with_the_owner_alone_passes() {
    let mut gh = FakeGh::new();
    deploys(
        &mut gh,
        R,
        "development",
        json!([{"name": "m39-build", "type": "branch"}]),
        reviewers(json!([user("owner")])),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert!(line(&out, "✓", "environments").is_some(), "{out}");
}

#[test]
fn environment_from_the_base_a_tag_and_the_integration_branch_together_passes() {
    let mut gh = FakeGh::new();
    deploys(
        &mut gh,
        CONTENT[2],
        "production",
        json!([
            {"name": "main", "type": "branch"},
            {"name": "release-*", "type": "tag"},
            {"name": "m39-build", "type": "branch"}
        ]),
        reviewers(json!([user("owner")])),
    );
    // The content repository's own tag ruleset counts, not the build's.
    tag_ruleset(&mut gh, CONTENT[2], Some("active"), "~ALL");
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert!(line(&out, "✓", "environments").is_some(), "{out}");
}

/// Any other branch, a pattern among them, fails naming the environment, the rule found and the
/// rule wanted.
#[test]
fn environment_from_another_branch_fails_naming_the_rule_wanted() {
    for rule in ["m39-area-03", "m39-*", "develop"] {
        let mut gh = FakeGh::new();
        deploys(
            &mut gh,
            R,
            "staging",
            json!([{"name": "main", "type": "branch"}, {"name": rule, "type": "branch"}]),
            reviewers(json!([user("owner")])),
        );
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        assert!(failed, "{out}");
        assert_line(
            &out,
            "✗",
            "environments",
            &["staging", &format!("branch {rule}"), "is neither", WANTED],
        );
    }
}

/// A tag pattern without an active tag ruleset on all tags: no tag ruleset, one only evaluated,
/// one on some tags only.
#[test]
fn environment_from_a_tag_without_the_tag_ruleset_fails() {
    for (enforcement, include) in [
        (None, "~ALL"),
        (Some("evaluate"), "~ALL"),
        (Some("active"), "refs/tags/v*"),
    ] {
        let mut gh = FakeGh::new();
        deploys(
            &mut gh,
            R,
            "production",
            json!([{"name": "v*", "type": "tag"}]),
            json!([]),
        );
        tag_ruleset(&mut gh, R, enforcement, include);
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        assert!(failed, "{enforcement:?} {include}: {out}");
        assert_line(
            &out,
            "✗",
            "environments",
            &[
                "production",
                "tag v*",
                "Consultologist/Consultologist-Blazor has no active tag ruleset on all tags",
                WANTED,
            ],
        );
    }
}

/// The tag rulesets cannot be read: a failure naming the call, never a pass.
#[test]
fn environment_from_a_tag_with_rulesets_unread_fails() {
    let mut gh = FakeGh::new();
    deploys(
        &mut gh,
        R,
        "production",
        json!([{"name": "v*", "type": "tag"}]),
        json!([]),
    );
    gh.on(
        Method::Get,
        &format!("{R}/rulesets?includes_parents=true&{PAGE}"),
        Err(status(502)),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "environments",
        &["rulesets?includes_parents=true", "HTTP 502"],
    );
}

/// The integration branch without the owner as the only required reviewer: none, another person,
/// a team, the owner and another person (GitHub lets any one listed reviewer approve).
#[test]
fn environment_from_the_integration_branch_without_the_owner_alone_fails() {
    for (protection, found) in [
        (json!([]), "no required reviewer"),
        (
            json!([{"id": 2, "type": "wait_timer", "wait_timer": 5}]),
            "no required reviewer",
        ),
        (reviewers(json!([])), "no required reviewer"),
        (reviewers(json!([user("someone")])), "user someone"),
        (
            reviewers(json!([{"type": "Team", "reviewer": {"slug": "admins", "name": "Admins"}}])),
            "team admins",
        ),
        (
            reviewers(json!([user("owner"), user("someone")])),
            "user owner, user someone",
        ),
    ] {
        let mut gh = FakeGh::new();
        deploys(
            &mut gh,
            R,
            "development",
            json!([{"name": "m39-build", "type": "branch"}]),
            protection.clone(),
        );
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        assert!(failed, "{protection}: {out}");
        assert_line(
            &out,
            "✗",
            "environments",
            &["development", "branch m39-build", found, WANTED],
        );
    }
}

/// Reviewers that cannot be read fail and say so: no `protection_rules`, a required reviewers rule
/// without its list, a reviewer without a type or a login.
#[test]
fn environment_reviewers_that_cannot_be_read_fail() {
    for protection in [
        Value::Null,
        json!("none"),
        json!([{"id": 1, "type": "required_reviewers"}]),
        reviewers(json!([{"reviewer": {"login": "owner"}}])),
        reviewers(json!([{"type": "User", "reviewer": {}}])),
    ] {
        let mut gh = FakeGh::new();
        deploys(
            &mut gh,
            R,
            "development",
            json!([{"name": "m39-build", "type": "branch"}]),
            protection.clone(),
        );
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        assert!(failed, "{protection}: {out}");
        assert_line(
            &out,
            "✗",
            "environments",
            &["development", "required reviewers cannot be read"],
        );
    }
}

/// A rule GitHub types as neither branch nor tag is not taken for either.
#[test]
fn environment_rule_of_an_unknown_type_fails() {
    let mut gh = FakeGh::new();
    deploys(
        &mut gh,
        R,
        "production",
        json!([{"name": "main", "type": "ref"}]),
        json!([]),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "environments",
        &["production", "ref main", WANTED],
    );
}

#[test]
fn environment_without_secrets_passes() {
    let mut gh = FakeGh::new();
    env(&mut gh, R, "preview", Value::Null, 0);
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert!(line(&out, "✓", "environments").is_some(), "{out}");
    assert!(
        !gh.calls()
            .iter()
            .any(|(_, p, _)| p.contains("deployment-branch-policies")),
        "no policy needed"
    );
}

#[test]
fn environment_name_is_encoded() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/environments?{PAGE}"),
        Ok(json!({"total_count": 1, "environments": [
            {"name": "prod east", "deployment_branch_policy": null}
        ]})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/environments/prod%20east/secrets"),
        Ok(json!({"total_count": 0, "secrets": []})),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
}

// ---- interaction limits ----

#[test]
fn interaction_limits_pass_gives_date() {
    let (out, _) = report(&good());
    assert_line(&out, "✓", "interaction limits", &["2027-05-01"]);
}

#[test]
fn interaction_limits_expiring_warns() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/interaction-limits"),
        Ok(
            json!({"limit": "collaborators_only", "origin": "repository",
                  "expires_at": "2026-12-04T12:00:00Z"}),
        ),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(&out, "!", "interaction limits", &["2026-12-04"]);
}

#[test]
fn interaction_limits_none_warns() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/interaction-limits"),
        Ok(json!({})),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(&out, "!", "interaction limits", &["collaborators"]);
}

#[test]
fn interaction_limits_other_limit_warns() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/interaction-limits"),
        Ok(json!({"limit": "existing_users", "expires_at": "2027-05-01T00:00:00Z"})),
    );
    defaults(&mut gh);
    let (out, _) = report(&gh);
    assert_line(&out, "!", "interaction limits", &["existing_users"]);
}

// ---- workflow permissions ----

#[test]
fn workflow_permissions_write_warns() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/actions/permissions/workflow"),
        Ok(json!({"default_workflow_permissions": "write"})),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(&out, "!", "workflow permissions", &["write", "read"]);
}

fn workflow_error(code: u16, message: &str) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/actions/permissions/workflow"),
        Err(GhError {
            status: Some(code),
            message: message.to_string(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    defaults(&mut gh);
    gh
}

#[test]
fn workflow_permissions_read_passes() {
    let mut gh = FakeGh::new();
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(&out, "✓", "workflow permissions", &[]);
}

/// Seen with the real driver token on an account with the Write role (2026-12-14).
#[test]
fn workflow_permissions_token_refusal_warns() {
    let gh = workflow_error(403, "Resource not accessible by personal access token");
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    let owner = cfg().gate.owner;
    assert_line(
        &out,
        "!",
        "workflow permissions",
        &[
            "GitHub does not let the driver token read them",
            &owner,
            &format!("gh api {R}/actions/permissions/workflow"),
            "the default should be read",
        ],
    );
}

#[test]
fn workflow_permissions_other_403_fails() {
    let gh = workflow_error(403, "API rate limit exceeded");
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(&out, "✗", "workflow permissions", &["HTTP 403"]);
}

// ---- checks: write ----

#[test]
fn workflow_checks_write_names_file() {
    let mut gh = FakeGh::new();
    workflow(&mut gh, "ci.yml", "permissions:\n  checks:  write\n");
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(&out, "!", "checks: write", &["ci.yml"]);
}

#[test]
fn workflow_write_all_names_file() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/contents/.github/workflows?ref=main"),
        Ok(json!([
            {"type": "file", "name": "ci.yml", "path": ".github/workflows/ci.yml"},
            {"type": "file", "name": "release.yaml", "path": ".github/workflows/release.yaml"}
        ])),
    );
    workflow(&mut gh, "release.yaml", "permissions: write-all\n");
    defaults(&mut gh);
    let (out, _) = report(&gh);
    assert_line(&out, "!", "checks: write", &["release.yaml"]);
    assert!(!line(&out, "!", "checks: write").unwrap().contains("ci.yml"));
}

/// The workflows folder answering 404 passes only when the base branch exists (the folder is
/// what is missing); a 404 or another failure for the branch is a `✗` naming the calls.
#[test]
fn workflows_404_passes_only_when_the_base_branch_exists() {
    let cases: [(Result<Value, GhError>, bool); 3] = [
        (Ok(json!({"name": "main"})), true),
        (Err(status(404)), false),
        (Err(status(500)), false),
    ];
    for (branch, passes) in cases {
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &format!("{R}/contents/.github/workflows?ref=main"),
            Err(status(404)),
        );
        gh.on(Method::Get, &format!("{R}/branches/main"), branch);
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        if passes {
            assert!(!failed, "{out}");
            assert_line(&out, "✓", "checks: write", &["no workflows on main"]);
        } else {
            assert!(failed, "{out}");
            assert_line(
                &out,
                "✗",
                "checks: write",
                &[
                    &format!("GET {R}/contents/.github/workflows?ref=main answered 404"),
                    &format!("GET {R}/branches/main failed"),
                ],
            );
        }
    }
}

#[test]
fn workflow_unreadable_content_fails() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/contents/.github/workflows/ci.yml?ref=main"),
        Ok(json!({"type": "file", "encoding": "base64", "content": "!!!"})),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed);
    assert_line(&out, "✗", "checks: write", &["ci.yml"]);
}

// ---- workflow writes (0.4.0, #131) ----

/// The report when the base branch's only workflow, `ci.yml`, is `text`.
fn writes(text: &str) -> (String, bool) {
    let mut gh = FakeGh::new();
    workflow(&mut gh, "ci.yml", text);
    defaults(&mut gh);
    report(&gh)
}

/// `branch` has one workflow of its own, `name`, holding `text`.
fn branch_workflow(gh: &mut FakeGh, branch: &str, name: &str, text: &str) {
    let path = format!(".github/workflows/{name}");
    gh.on(
        Method::Get,
        &format!("{R}/contents/.github/workflows?ref={branch}"),
        Ok(json!([{"type": "file", "name": name, "path": path}])),
    );
    gh.on(
        Method::Get,
        &format!("{R}/contents/{path}?ref={branch}"),
        Ok(json!({"type": "file", "encoding": "base64", "content": b64(text.as_bytes())})),
    );
}

#[test]
fn workflow_writes_fails_naming_file_branch_and_grant() {
    let pr = "pull-requests: write";
    let contents = "contents: write";
    let all = "write-all";
    let job = "jobs:\n  build:\n    runs-on: ubuntu-latest\n    permissions:\n      \
               pull-requests: write\n    steps:\n      - run: true\n";
    let cases: Vec<(String, &str)> =
        vec![
        (format!("on: pull_request\npermissions:\n  contents: read\n{job}"), pr),
        ("on:\n  push:\n    branches: [main]\npermissions:\n  contents: write\n".into(), contents),
        ("on: [release, push]\npermissions: write-all\n".into(), all),
        ("on:\n- push\npermissions: { contents: write }\n".into(), contents),
        (
            "\"on\":\n  'pull_request':\n'permissions' :  \n    \"contents\":   'write'  # why\n"
                .into(),
            contents,
        ),
        (
            "---\non: [\n  workflow_dispatch,\n  issue_comment\n  ]\npermissions: {\n  \
             pull-requests: \"write\",\n  }\n"
                .into(),
            pr,
        ),
        (
            "on: push\npermissions: {}\njobs:\n  a:\n    permissions: write-all\n".into(),
            all,
        ),
    ];
    for event in [
        "pull_request_review",
        "pull_request_review_comment",
        "workflow_run",
        "check_run",
        "check_suite",
    ] {
        let text = format!("on:\n  {event}:\npermissions:\n  contents: write\n");
        let (out, failed) = writes(&text);
        assert!(failed, "{event}\n{out}");
        assert_line(&out, "✗", "workflow writes", &["ci.yml", "main", contents]);
    }
    for (text, grant) in cases {
        let (out, failed) = writes(&text);
        assert!(failed, "{text}\n{out}");
        assert_line(
            &out,
            "✗",
            "workflow writes",
            &["ci.yml", "main", grant, "Remove"],
        );
    }
}

#[test]
fn workflow_writes_pull_request_target_alone_fails() {
    let (out, failed) = writes("on: pull_request_target\npermissions:\n  contents: read\n");
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "workflow writes",
        &["ci.yml", "main", "pull_request_target"],
    );
}

#[test]
fn workflow_writes_passes() {
    for text in [
        "on:\n  release:\n    types: [published]\npermissions:\n  contents: write\n",
        "on: workflow_dispatch\npermissions: write-all\n",
        "on: release\n",
        "on: push\npermissions:\n  id-token: write\n  checks: write\n",
        "on: pull_request\npermissions:\n  contents: read\n",
        "on: push\npermissions: read-all\n",
        "on: push\njobs:\n  a:\n    permissions: {}\n  b:\n    permissions:\n      contents: none\n",
        // A comment and a step's script are not grants.
        "on: push\n# contents: write\npermissions:\n  contents: read\njobs:\n  a:\n    steps:\n      \
         - run: |\n          permissions: write-all\n",
    ] {
        let (out, failed) = writes(text);
        assert!(!failed, "{text}\n{out}");
        assert_line(&out, "✓", "workflow writes", &[]);
    }
}

#[test]
fn workflow_writes_unreadable_fails() {
    for text in [
        // The triggers.
        "on: *events\n",
        "on: {push: {}}\n",
        "on:\npermissions: {}\n",
        "on: [push\n",
        "{on: release}\n",
        "on: release\non: push\n",
        "on: release\n---\non: push\n",
        "permissions:\n  contents: write\n",
        // The permissions.
        "on: push\npermissions: *p\n",
        "on: push\npermissions:\n  contents: *w\n",
        "on: push\npermissions:\n  <<: *p\n",
        "on: push\npermissions:\n  contents: >-\n    write\n",
        "on: push\npermissions:\n",
        "on: push\njobs: {a: {permissions: write-all}}\n",
        "on: push\npermissions: {}\njobs:\n  a: {permissions: write-all}\n",
    ] {
        let (out, failed) = writes(text);
        assert!(failed, "{text}\n{out}");
        assert_line(&out, "✗", "workflow writes", &["ci.yml", "main", "cannot"]);
    }
}

/// A job with no `permissions:` key, under none at the top, has the repository's default.
#[test]
fn workflow_writes_default_permissions() {
    let text = "on: pull_request\njobs:\n  a:\n    permissions: {}\n  b:\n    runs-on: x\n";
    let path = format!("{R}/actions/permissions/workflow");
    let answered = |answer: Result<Value, GhError>| {
        let mut gh = FakeGh::new();
        workflow(&mut gh, "ci.yml", text);
        gh.on(Method::Get, &path, answer);
        defaults(&mut gh);
        report(&gh)
    };

    let refused = GhError {
        status: Some(403),
        message: "Resource not accessible by personal access token".to_string(),
        kind: factoryctl::github::GhErrorKind::Other,
    };
    let (out, failed) = answered(Err(refused));
    assert!(!failed, "{out}");
    assert_line(
        &out,
        "!",
        "workflow writes",
        &["ci.yml", "main", "permissions:", &cfg().gate.owner],
    );

    let (out, failed) = answered(Ok(json!({"default_workflow_permissions": "read"})));
    assert!(!failed, "{out}");
    assert_line(&out, "✓", "workflow writes", &[]);

    let (out, failed) = answered(Ok(json!({"default_workflow_permissions": "write"})));
    assert!(failed, "{out}");
    assert_line(&out, "✗", "workflow writes", &["ci.yml", "main", "write"]);

    for answer in [Err(status(500)), Ok(json!({}))] {
        let (out, failed) = answered(answer);
        assert!(failed, "{out}");
        assert_line(&out, "✗", "workflow writes", &[&path]);
    }
}

#[test]
fn workflow_writes_without_an_integration_branch_reads_the_base_alone() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/branches/m39-build"),
        Err(status(404)),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(&out, "✓", "workflow writes", &[]);
}

#[test]
fn workflow_writes_reads_the_integration_branch() {
    let mut gh = FakeGh::new();
    branch_workflow(
        &mut gh,
        "m39-build",
        "ci.yml",
        "on: push\npermissions:\n  contents: write\n",
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "workflow writes",
        &["ci.yml", "m39-build", "contents: write"],
    );
    assert_eq!(out.matches("✗ workflow writes").count(), 1, "{out}");
}

/// An integration branch that cannot be read is not one that is absent.
#[test]
fn workflow_writes_unreadable_integration_branch_fails() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/branches/m39-build"),
        Err(status(500)),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(&out, "✗", "workflow writes", &["m39-build", "HTTP 500"]);
}

/// A workflow passes only when every event it runs on is one the owner or the clock starts: any
/// other, known here or not, with a grant fails.
#[test]
fn workflow_writes_triggers_are_an_allow_list() {
    for (on, grant) in [
        ("repository_dispatch", "pull-requests: write"),
        ("create", "contents: write"),
        ("delete", "contents: write"),
        ("issues", "actions: write"),
        ("push", "actions: write"),
        ("label", "write-all"),
        ("status", "contents: write"),
        ("merge_group", "contents: write"),
        ("discussion_comment", "contents: write"),
        ("an_event_added_later", "contents: write"),
        ("[release, push]", "contents: write"),
    ] {
        let permissions = match grant {
            "write-all" => "permissions: write-all\n".to_string(),
            grant => format!("permissions:\n  {grant}\n"),
        };
        let (out, failed) = writes(&format!("on: {on}\n{permissions}"));
        let trigger = if on.starts_with('[') { "push" } else { on };
        assert!(failed, "{on}\n{out}");
        assert_line(
            &out,
            "✗",
            "workflow writes",
            &["ci.yml", "main", grant, &format!("runs on {trigger},")],
        );
    }
    for text in [
        "on: schedule\npermissions:\n  contents: write\n",
        "on: workflow_call\npermissions: write-all\n",
        "on: [release, workflow_dispatch]\npermissions:\n  contents: write\n",
        "on:\n  schedule:\n    - cron: '0 0 * * *'\n  workflow_call:\npermissions:\n  actions: write\n",
        "on: repository_dispatch\npermissions:\n  actions: read\n  contents: read\n",
    ] {
        let (out, failed) = writes(text);
        assert!(!failed, "{text}\n{out}");
        assert_line(&out, "✓", "workflow writes", &[]);
    }
}

#[test]
fn workflow_writes_reads_quotes_and_comments() {
    for text in [
        "on: push\npermissions:\n  contents: write # it's\n",
        "on: push\npermissions:\n  contents: read # \"\n  pull-requests: write\n",
        "on: push\npermissions:\n  \"pull-requests\": \"write\"\n",
    ] {
        let (out, failed) = writes(text);
        assert!(failed, "{text}\n{out}");
        assert_line(&out, "✗", "workflow writes", &["ci.yml", ": write,"]);
    }
}

/// A parser may end a line at any of these; the reader does not guess.
#[test]
fn workflow_writes_other_line_breaks_are_unreadable() {
    for c in ['\r', '\u{85}', '\u{2028}', '\u{2029}'] {
        let (out, failed) = writes(&format!("on: push\n# note{c}permissions: write-all\n"));
        assert!(failed, "{c:?}\n{out}");
        assert_line(&out, "✗", "workflow writes", &["ci.yml", "cannot be read"]);
    }
}

#[test]
fn workflow_writes_an_entry_that_is_not_a_file_fails() {
    for kind in ["symlink", "dir", "submodule"] {
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &format!("{R}/contents/.github/workflows?ref=main"),
            Ok(json!([{"type": kind, "name": "x.yaml", "path": ".github/workflows/x.yaml"}])),
        );
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        assert!(failed, "{out}");
        assert_line(&out, "✗", "workflow writes", &["x.yaml", "main", kind]);
        assert_line(&out, "✓", "checks: write", &[]);
    }
}

#[test]
fn workflow_writes_reads_a_yaml_file_on_the_integration_branch() {
    let mut gh = FakeGh::new();
    branch_workflow(
        &mut gh,
        "m39-build",
        "x.yaml",
        "on: push\npermissions: write-all\n",
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "workflow writes",
        &["x.yaml on m39-build", "write-all"],
    );
}

fn default_branch(gh: &mut FakeGh, name: Value) {
    gh.on(
        Method::Get,
        R,
        Ok(json!({"allow_squash_merge": true, "default_branch": name})),
    );
}

/// GitHub runs some events from the default branch's files.
#[test]
fn workflow_writes_reads_the_default_branch() {
    let mut gh = FakeGh::new();
    default_branch(&mut gh, json!("trunk"));
    branch_workflow(
        &mut gh,
        "trunk",
        "triage.yml",
        "on: issue_comment\npermissions:\n  contents: write\n",
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "workflow writes",
        &["triage.yml on trunk", "contents: write"],
    );

    // The base branch as the default branch is read once.
    let gh = good();
    report(&gh);
    let listing = format!("{R}/contents/.github/workflows?ref=main");
    assert_eq!(gh.calls().iter().filter(|c| c.1 == listing).count(), 1);
}

#[test]
fn workflow_writes_unknown_default_branch_fails() {
    for answer in [
        Err(status(502)),
        Ok(json!({"allow_squash_merge": true})),
        Ok(json!({"allow_squash_merge": true, "default_branch": ""})),
    ] {
        let mut gh = FakeGh::new();
        gh.on(Method::Get, R, answer);
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        assert!(failed, "{out}");
        assert_line(&out, "✗", "workflow writes", &["default_branch"]);
    }
    let mut gh = FakeGh::new();
    default_branch(&mut gh, json!("trunk"));
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(&out, "✗", "workflow writes", &["trunk", "default branch"]);
}

// ---- integration branch ----

#[test]
fn branch_404_warns_not_fails() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/branches/m39-build"),
        Err(status(404)),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(
        &out,
        "!",
        "integration branch",
        &["m39-build", "run will create it from main"],
    );
}

#[test]
fn branch_500_fails() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/branches/m39-build"),
        Err(status(500)),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed);
    assert_line(&out, "✗", "integration branch", &["HTTP 500"]);
}

// ---- labels ----

#[test]
fn labels_missing_warn() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/labels?{PAGE}"),
        Ok(json!([{"name": "m39-area"}, {"name": "bug"}])),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(
        &out,
        "!",
        "labels",
        &[
            "run will create",
            "m39-build-parent",
            "m39-built",
            "needs-decision",
        ],
    );
    assert!(!line(&out, "!", "labels").unwrap().contains("m39-area,"));
}

// ---- BoundedGh ----

/// The stand-in `gh` programs, written once before any test runs one (a script being written
/// while another thread forks cannot be run: ETXTBSY).
fn scripts() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap().keep();
        let write = |name: &str, body: &str| {
            use std::os::unix::fs::PermissionsExt;
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/usr/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        write("hang", "exec /usr/bin/sleep 30");
        write(
            "fail",
            "echo '{\"message\":\"Not Found\"}'; echo 'gh: Not Found (HTTP 404)' >&2; exit 1",
        );
        write(
            "ok",
            "echo \"{\\\"args\\\":\\\"$*\\\",\\\"home\\\":\\\"$HOME\\\"}\"",
        );
        dir
    })
}

fn bounded(name: &str) -> BoundedGh {
    BoundedGh {
        program: scripts().join(name),
        timeout: Duration::from_secs(1),
        write_timeout: Duration::from_secs(1),
        own_group: true,
    }
}

#[test]
fn bounded_gh_times_out() {
    let t = Instant::now();
    let e = bounded("hang")
        .call(Method::Get, "repos/a/b", &[])
        .unwrap_err();
    assert!(e.message.contains("did not finish"), "{e}");
    assert_eq!(e.message, "gh did not finish in 1 s");
    assert_eq!(e.status, None);
    assert!(t.elapsed() < Duration::from_secs(5));
}

/// 0.2.0, Task 15 (gh_forms, C3): a call that never ends is killed at its limit, a read's or a
/// write's: a read that timed out is `Unreachable`; a write that timed out has an unknown result,
/// and says so. The driver's limits are a minute for a read and two for a write.
#[test]
fn gh_forms_time_limits() {
    use factoryctl::github::GhErrorKind;
    let mut g = bounded("hang");
    g.write_timeout = Duration::from_secs(2);
    let t = Instant::now();
    let e = g.call(Method::Get, "repos/a/b", &[]).unwrap_err();
    assert_eq!(e.kind, GhErrorKind::Unreachable);
    assert_eq!(e.message, "gh did not finish in 1 s");
    assert!(t.elapsed() < Duration::from_secs(5));
    let t = Instant::now();
    let e = g
        .call(Method::Put, "repos/a/b/pulls/5/merge", &[("sha", "x")])
        .unwrap_err();
    assert_eq!(e.kind, GhErrorKind::Unreachable);
    assert_eq!(
        e.message,
        "gh did not finish in 2 s; whether the write was made is not known"
    );
    assert!(t.elapsed() >= Duration::from_secs(2) && t.elapsed() < Duration::from_secs(6));
    let d = BoundedGh::for_driver();
    assert_eq!(
        (d.program.as_path(), d.timeout, d.write_timeout),
        (
            std::path::Path::new("/usr/bin/gh"),
            Duration::from_secs(60),
            Duration::from_secs(120)
        )
    );
    // A failure is read with its kind; a program that cannot start is `Other`.
    let e = bounded("fail")
        .call(Method::Get, "repos/a/b", &[])
        .unwrap_err();
    assert_eq!(e.kind, GhErrorKind::Other);
    let e = BoundedGh {
        program: PathBuf::from("/nonexistent/gh"),
        timeout: Duration::from_secs(1),
        write_timeout: Duration::from_secs(1),
        own_group: true,
    }
    .call(Method::Get, "repos/a/b", &[])
    .unwrap_err();
    assert_eq!(e.kind, GhErrorKind::Other);
}

#[test]
fn bounded_gh_parses_failure() {
    let e = bounded("fail")
        .call(Method::Get, "repos/a/b", &[])
        .unwrap_err();
    assert_eq!(e.status, Some(404));
    assert_eq!(e.message, "Not Found");
}

#[test]
fn bounded_gh_passes_args_and_keeps_environment() {
    let v = bounded("ok")
        .call(Method::Get, "repos/a/b", &[("k", "v")])
        .unwrap();
    assert_eq!(v["args"], "api --method GET repos/a/b -f k=v");
    assert_eq!(
        v["home"].as_str(),
        std::env::var("HOME").ok().as_deref(),
        "the driver user's environment is kept, for its gh login"
    );
}

#[test]
fn bounded_gh_default_is_usr_bin_gh() {
    let g = BoundedGh::new();
    assert_eq!(g.program, PathBuf::from("/usr/bin/gh"));
    assert_eq!(g.timeout, Duration::from_secs(15));
}

#[test]
fn interaction_limits_private_repo_passes() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/interaction-limits"),
        // What GitHub and gh 2.46.0 sent (2026-11-24), read as BoundedGh and GhCli read it.
        Err(parse_failure(
            r#"{"message":"Server Error","errors":"Interaction limits are not available for private repositories.","documentation_url":"https://docs.github.com/rest/interactions/repos#get-interaction-restrictions-for-a-repository","status":"405"}"#,
            "gh: Interaction limits are not available for private repositories. (HTTP 405)\n",
        )),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(
        &out,
        "✓",
        "interaction limits",
        &[
            "not available for a private repository",
            "only people with access can comment",
        ],
    );
}

#[test]
fn interaction_limits_other_405_fails() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/interaction-limits"),
        Err(GhError {
            status: Some(405),
            message: "Method Not Allowed".to_string(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(&out, "✗", "interaction limits", &["HTTP 405"]);
}

fn limits_error(code: u16, message: &str) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/interaction-limits"),
        Err(GhError {
            status: Some(code),
            message: message.to_string(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    defaults(&mut gh);
    gh
}

/// Seen with the real driver token on an account with the Write role (2026-11-29).
#[test]
fn interaction_limits_token_403_warns() {
    let gh = limits_error(403, "Resource not accessible by personal access token");
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    let owner = cfg().gate.owner;
    assert_line(
        &out,
        "!",
        "interaction limits",
        &[
            "HTTP 403",
            &owner,
            &format!("gh api {R}/interaction-limits"),
            "collaborators_only",
            "cannot warn before the limit ends",
            "note the date",
        ],
    );
}

#[test]
fn interaction_limits_token_403_is_compared_ignoring_case() {
    let gh = limits_error(403, "RESOURCE NOT ACCESSIBLE BY PERSONAL ACCESS TOKEN");
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(&out, "!", "interaction limits", &["HTTP 403"]);
}

#[test]
fn interaction_limits_other_403_fails() {
    let gh = limits_error(403, "API rate limit exceeded");
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(&out, "✗", "interaction limits", &["HTTP 403"]);
}

#[test]
fn interaction_limits_404_fails() {
    let gh = limits_error(404, "Resource not accessible by personal access token");
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(&out, "✗", "interaction limits", &["HTTP 404"]);
}

// ---- gh is checked before it runs ----

/// A `gh` the build user could have replaced (here group-writable, under a test root) is never
/// run: every call fails saying so, and the GitHub section is one `✗ github` line.
#[test]
fn unverified_gh_is_not_run() {
    use factoryctl::doctor::github::section;
    use factoryctl::doctor::sys::{DoctorGh, Sys};
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let mode = |p: &std::path::Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
    };
    mode(root.path(), 0o755);
    for d in ["usr", "usr/bin"] {
        std::fs::create_dir(root.path().join(d)).unwrap();
        mode(&root.path().join(d), 0o755);
    }
    let stand_in = root.path().join("usr/bin/gh");
    std::fs::write(&stand_in, "\x7fELF").unwrap();
    mode(&stand_in, 0o775);
    let users = common::healthy_users();
    let runner = common::ScriptedRunner::new();
    let env = |_: &str| None;
    let sys = Sys {
        root: root.path(),
        owner: nix::unistd::getuid().as_raw(),
        users: &users,
        runner: &runner,
        env: &env,
        now: now(),
        uid: 1001,
    };
    // `NotRun` holds no program: no call can start one.
    let gh = DoctorGh::checked(
        &sys,
        BoundedGh {
            program: PathBuf::from("/usr/bin/gh"),
            timeout: Duration::from_secs(1),
            write_timeout: Duration::from_secs(1),
            own_group: true,
        },
    );
    let DoctorGh::NotRun(why) = &gh else {
        panic!("a group-writable gh passed its check");
    };
    assert!(
        why.starts_with("/usr/bin/gh was not run: ") && why.contains("mode 0775"),
        "{why}"
    );
    let e = gh.call(Method::Get, "repos/a/b", &[]).unwrap_err();
    assert_eq!(&e.message, why);
    let mut buf = Vec::new();
    let failed = {
        let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
        section(&gh, &cfg(), now(), &mut r);
        r.failed()
    };
    let out = String::from_utf8(buf).unwrap();
    assert!(failed);
    assert_eq!(out, format!("✗ github: {why}\n"));
}

// ---- area branches: GitHub blocks force pushes (0.3.0, #96) ----

/// The rules GitHub applies to `branch` (`rules/branches/<branch>`), as scripted.
fn branch_rules(gh: &mut FakeGh, branch: &str, rules: Value) {
    gh.on(
        Method::Get,
        &format!("{R}/rules/branches/{branch}?{PAGE}"),
        Ok(rules),
    );
}

/// Ruleset `id`'s own answer, with its `enforcement` and no one who may bypass it.
fn ruleset(gh: &mut FakeGh, id: u64, enforcement: &str) {
    ruleset_with(gh, id, enforcement, Some(json!([])));
}

/// As [`ruleset`], `bypass_actors` as given (`None`: left out).
fn ruleset_with(gh: &mut FakeGh, id: u64, enforcement: &str, bypass: Option<Value>) {
    let mut detail = json!({"id": id, "target": "branch", "enforcement": enforcement});
    if let Some(b) = bypass {
        detail["bypass_actors"] = b;
    }
    gh.on(Method::Get, &format!("{R}/rulesets/{id}"), Ok(detail));
}

/// The row alone, for the areas `still` to build (or the reason they could not be read).
fn area_report(gh: &FakeGh, still: Result<Vec<&str>, &str>) -> (String, bool) {
    let cfg = cfg();
    let still = still
        .map(|a| a.iter().map(|s| s.to_string()).collect())
        .map_err(str::to_string);
    let mut buf = Vec::new();
    let failed = {
        let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
        area_branches(gh, &cfg, &still, &mut r);
        r.failed()
    };
    (String::from_utf8(buf).unwrap(), failed)
}

const AREA_PATTERN: &str = "refs/heads/m39-area-*";

/// An active ruleset with `non_fast_forward` alone: a pass naming the pattern; each ruleset read
/// once however many branches share it; only `GET`s.
#[test]
fn area_branches_pass_with_an_active_non_fast_forward() {
    let mut gh = FakeGh::new();
    for b in ["m39-area-03", "m39-area-04"] {
        branch_rules(
            &mut gh,
            b,
            json!([{"type": "non_fast_forward", "ruleset_id": 21}]),
        );
    }
    ruleset(&mut gh, 21, "active");
    let (out, failed) = area_report(&gh, Ok(vec!["03", "04"]));
    assert!(!failed, "{out}");
    assert_line(&out, "✓", "area branches", &["2 area branch", AREA_PATTERN]);
    assert_eq!(out.lines().count(), 1, "{out}");
    let reads = gh
        .calls()
        .iter()
        .filter(|(_, p, _)| p == &format!("{R}/rulesets/21"))
        .count();
    assert_eq!(reads, 1);
    for (m, p, f) in gh.calls() {
        assert_eq!(m, Method::Get, "{p}");
        assert!(f.is_empty(), "{p}");
    }
}

/// No `non_fast_forward` at all (no rule, or only other rules): a failure naming the branches and
/// the pattern to add.
#[test]
fn area_branches_fail_without_non_fast_forward() {
    for rules in [
        json!([]),
        json!([{"type": "required_signatures", "ruleset_id": 4}]),
    ] {
        let mut gh = FakeGh::new();
        branch_rules(&mut gh, "m39-area-05", rules.clone());
        ruleset(&mut gh, 4, "active");
        let (out, failed) = area_report(&gh, Ok(vec!["05"]));
        assert!(failed, "{rules}: {out}");
        assert_line(
            &out,
            "✗",
            "area branches",
            &[
                "m39-area-05",
                "no active ruleset blocks force pushes",
                AREA_PATTERN,
                "enforcement active",
                "force pushes and nothing else",
            ],
        );
    }
}

/// A `non_fast_forward` whose ruleset is not active (GitHub's list should leave it out, but its
/// ruleset is read to tell, as the `rulesets` row does): a failure naming the ruleset and its
/// enforcement.
#[test]
fn area_branches_fail_when_the_ruleset_is_not_active() {
    for enforcement in ["evaluate", "disabled"] {
        let mut gh = FakeGh::new();
        branch_rules(
            &mut gh,
            "m39-area-05",
            json!([{"type": "non_fast_forward", "ruleset_id": 8}]),
        );
        ruleset(&mut gh, 8, enforcement);
        let (out, failed) = area_report(&gh, Ok(vec!["05"]));
        assert!(failed, "{out}");
        assert_line(
            &out,
            "✗",
            "area branches",
            &[
                "m39-area-05",
                "ruleset 8",
                &format!("enforcement {enforcement}"),
            ],
        );
    }
}

/// A rule that stops the sessions' own pushes fails, naming it; one of an inactive ruleset does
/// not count.
#[test]
fn area_branches_fail_with_a_rule_that_stops_the_sessions_pushes() {
    for kind in [
        "pull_request",
        "required_status_checks",
        "update",
        "creation",
    ] {
        for (enforcement, fails) in [("active", true), ("evaluate", false)] {
            let mut gh = FakeGh::new();
            branch_rules(
                &mut gh,
                "m39-area-06",
                json!([
                    {"type": "non_fast_forward", "ruleset_id": 21},
                    {"type": kind, "ruleset_id": 22}
                ]),
            );
            ruleset(&mut gh, 21, "active");
            ruleset(&mut gh, 22, enforcement);
            let (out, failed) = area_report(&gh, Ok(vec!["06"]));
            assert_eq!(failed, fails, "{kind} {enforcement}: {out}");
            if fails {
                assert_line(
                    &out,
                    "✗",
                    "area branches",
                    &[
                        "m39-area-06",
                        &format!("ruleset 22's {kind} rule"),
                        "would stop the sessions' own pushes",
                    ],
                );
            } else {
                assert!(line(&out, "✓", "area branches").is_some(), "{out}");
            }
        }
    }
}

/// `deletion` on an area branch: a warning, since GitHub then keeps each merged area's branch; one
/// line for every branch it applies to.
#[test]
fn area_branches_warn_with_deletion() {
    let mut gh = FakeGh::new();
    for b in ["m39-area-07", "m39-area-08"] {
        branch_rules(
            &mut gh,
            b,
            json!([
                {"type": "non_fast_forward", "ruleset_id": 21},
                {"type": "deletion", "ruleset_id": 21}
            ]),
        );
    }
    ruleset(&mut gh, 21, "active");
    let (out, failed) = area_report(&gh, Ok(vec!["07", "08"]));
    assert!(!failed, "{out}");
    assert_eq!(out.lines().count(), 1, "{out}");
    assert_line(
        &out,
        "!",
        "area branches",
        &[
            "m39-area-07, m39-area-08",
            "ruleset 21's deletion rule",
            "keeps each merged area's branch",
        ],
    );
}

/// #117: the ruleset that blocks force pushes counts only when no one may bypass it; anyone who may
/// fails naming the actor (the repository admin role and the owner's own user too: a write deploy
/// key counts as the admin role); a list not in the answer is a warning that the owner checks by
/// hand; a malformed one fails.
#[test]
fn area_branches_ruleset_bypass() {
    let run = |bypass: Option<Value>| {
        let mut gh = FakeGh::new();
        branch_rules(
            &mut gh,
            "m39-area-03",
            json!([{"type": "non_fast_forward", "ruleset_id": 21}]),
        );
        ruleset_with(&mut gh, 21, "active", bypass);
        area_report(&gh, Ok(vec!["03"]))
    };
    let (out, failed) = run(Some(json!([])));
    assert!(!failed, "{out}");
    assert!(line(&out, "✓", "area branches").is_some(), "{out}");
    for (bypass, named) in [
        (
            json!([actor("RepositoryRole", json!(5))]),
            "RepositoryRole 5",
        ),
        (json!([actor("User", json!(42))]), "User 42"),
        (
            json!([actor("OrganizationAdmin", Value::Null)]),
            "OrganizationAdmin",
        ),
        (json!([actor("Team", json!(12))]), "Team 12"),
        (json!([actor("DeployKey", Value::Null)]), "DeployKey"),
        (json!([actor("User", json!(99))]), "User 99"),
    ] {
        let (out, failed) = run(Some(bypass.clone()));
        assert!(failed, "{bypass}: {out}");
        assert_line(
            &out,
            "✗",
            "area branches",
            &[
                "m39-area-03",
                "ruleset 21",
                "may be bypassed by",
                named,
                "deploy key",
                "Empty its bypass list",
            ],
        );
    }
    let (out, failed) = run(None);
    assert!(!failed, "{out}");
    assert_line(
        &out,
        "!",
        "area branches",
        &[
            "ruleset 21",
            "cannot see who may bypass",
            "check by hand",
            "bypass list is empty",
        ],
    );
    let (out, failed) = run(Some(json!({"actor_type": "Team"})));
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "area branches",
        &["rulesets/21", "bypass_actors"],
    );
}

/// A read that fails is said, never a pass: the rules, a ruleset, a rule without its ruleset's id
/// or a type, and which areas are still to build.
#[test]
fn area_branches_that_cannot_be_read_fail() {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/rules/branches/m39-area-09?{PAGE}"),
        Err(status(502)),
    );
    let (out, failed) = area_report(&gh, Ok(vec!["09"]));
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "area branches",
        &["rules/branches/m39-area-09", "HTTP 502"],
    );

    let mut gh = FakeGh::new();
    branch_rules(
        &mut gh,
        "m39-area-09",
        json!([{"type": "non_fast_forward", "ruleset_id": 30}]),
    );
    gh.on(Method::Get, &format!("{R}/rulesets/30"), Err(status(500)));
    let (out, failed) = area_report(&gh, Ok(vec!["09"]));
    assert!(failed, "{out}");
    assert_line(&out, "✗", "area branches", &["rulesets/30", "HTTP 500"]);

    for rules in [
        json!([{"type": "non_fast_forward"}]),
        json!([{"ruleset_id": 21}]),
    ] {
        let mut gh = FakeGh::new();
        branch_rules(&mut gh, "m39-area-09", rules.clone());
        ruleset(&mut gh, 21, "active");
        let (out, failed) = area_report(&gh, Ok(vec!["09"]));
        assert!(failed, "{rules}: {out}");
        assert_line(&out, "✗", "area branches", &["rules/branches/m39-area-09"]);
    }

    let gh = FakeGh::new();
    let (out, failed) = area_report(&gh, Err("the area issues could not be read"));
    assert!(failed, "{out}");
    assert_line(
        &out,
        "✗",
        "area branches",
        &["the area issues could not be read"],
    );
    assert!(gh.calls().is_empty());
}

/// Every area built: nothing to check, nothing read.
#[test]
fn area_branches_with_every_area_built_check_nothing() {
    let gh = FakeGh::new();
    let (out, failed) = area_report(&gh, Ok(vec![]));
    assert!(!failed, "{out}");
    assert_line(&out, "✓", "area branches", &["every area is built"]);
    assert!(gh.calls().is_empty());
}

/// The areas still to build, as the driver reads them: an area with the built label and its merged
/// pull request is built; one without an issue, or unbuilt, is still to build; a read that fails is
/// said.
#[test]
fn areas_still_to_build_are_read_from_the_area_issues() {
    let cfg = cfg();
    let issues = format!("{R}/issues?labels=m39-area&state=all&{PAGE}");
    let prs = |area: &str| {
        format!(
            "{R}/pulls?state=closed&base=m39-build&head=Consultologist%3Am39-area-{area}&{PAGE}"
        )
    };
    let issue = |area: &str, n: u64, built: bool| {
        let mut labels = vec![json!({"name": "m39-area"})];
        if built {
            labels.push(json!({"name": "m39-built"}));
        }
        json!({"number": n, "title": format!("M39 build, area {area}: x"), "labels": labels,
               "state": "open", "user": {"login": "owner", "type": "User"}})
    };
    let mut gh = FakeGh::new();
    let all: Vec<Value> = cfg
        .areas
        .ids
        .iter()
        .enumerate()
        .filter(|(_, a)| a.as_str() != "13")
        .map(|(i, a)| issue(a, i as u64 + 1, a.as_str() != "12"))
        .collect();
    gh.on(Method::Get, &issues, Ok(json!(all)));
    for a in &cfg.areas.ids {
        gh.on(
            Method::Get,
            &prs(a),
            Ok(json!([{"number": 100, "merged_at": "2026-11-22T10:00:00Z"}])),
        );
    }
    assert_eq!(
        still_to_build(&gh, &cfg),
        Ok(vec!["12".to_string(), "13".to_string()])
    );

    let mut gh = FakeGh::new();
    gh.on(Method::Get, &issues, Err(status(503)));
    let Err(why) = still_to_build(&gh, &cfg) else {
        panic!("a failed read gave a list");
    };
    assert!(why.contains("HTTP 503"), "{why}");
}

// ---- squash merges (0.3.0, #100) ----

/// Squash merges not allowed, or not told: a warning naming the setting; the gate needs a squash
/// for a pull request whose own commits change what its net change does not show.
#[test]
fn squash_merges_not_allowed_warns() {
    for (answer, words) in [
        (
            json!(false),
            &["squash merging is off", "Allow squash merging"][..],
        ),
        (
            Value::Null,
            &["does not say whether squash merging is allowed"][..],
        ),
    ] {
        let mut gh = FakeGh::new();
        repository(&mut gh, answer.clone());
        defaults(&mut gh);
        let (out, failed) = report(&gh);
        assert!(!failed, "{out}");
        assert_line(&out, "!", "squash merges", words);
    }
}

/// The integration branch's rules are `rules`, for each row that reads them.
fn ruled(gh: &mut FakeGh, rules: Value) {
    for _ in 0..2 {
        gh.on(
            Method::Get,
            &format!("{R}/rules/branches/m39-build?{PAGE}"),
            Ok(rules.clone()),
        );
    }
}

/// A ruleset on the integration branch whose allowed merge methods leave squash out: a warning
/// naming the branch.
#[test]
fn squash_left_out_by_a_ruleset_warns() {
    let mut gh = FakeGh::new();
    // Read twice: by the approving reviews' row, then by this one.
    ruled(
        &mut gh,
        json!([
                {"type": "pull_request", "ruleset_id": 1,
                 "parameters": {"required_approving_review_count": 0,
                                "allowed_merge_methods": ["merge", "rebase"]}}
        ]),
    );
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(!failed, "{out}");
    assert_line(
        &out,
        "!",
        "squash merges",
        &["m39-build", "allowed merge methods", "merge, rebase"],
    );
    // With squash among them: a pass.
    let mut gh = FakeGh::new();
    // Read twice: by the approving reviews' row, then by this one.
    ruled(
        &mut gh,
        json!([
                {"type": "pull_request", "ruleset_id": 1,
                 "parameters": {"required_approving_review_count": 0,
                                "allowed_merge_methods": ["merge", "squash"]}}
        ]),
    );
    defaults(&mut gh);
    let (out, _) = report(&gh);
    assert!(line(&out, "✓", "squash merges").is_some(), "{out}");
}

/// The repository or the rules cannot be read: a failure naming the call, never a pass.
#[test]
fn squash_merges_unreadable_fails() {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, R, Err(status(502)));
    defaults(&mut gh);
    let (out, failed) = report(&gh);
    assert!(failed, "{out}");
    assert_line(&out, "✗", "squash merges", &[&format!("GET {R} failed")]);
}

// ---- the gh of a killed process (#89) ----

/// The entry of the process `gh_ends_with_the_process_that_ran_it` starts: this test binary again,
/// told by the environment to read through a `gh` that hangs, as the helper or the driver does.
/// Run by itself it does nothing.
#[test]
fn gh_reader_child() {
    let (Some(dir), Some(group)) = (
        std::env::var_os("FACTORYCTL_TEST_GH_DIR"),
        std::env::var_os("FACTORYCTL_TEST_GH_OWN_GROUP"),
    ) else {
        return;
    };
    let gh = BoundedGh {
        program: PathBuf::from(dir).join("hang-pid"),
        timeout: Duration::from_secs(60),
        write_timeout: Duration::from_secs(60),
        own_group: group == "yes",
    };
    let _ = gh.call(Method::Get, "repos/a/b", &[]);
}

/// The process group of `pid` (field 5 of its stat), `None` once it is gone.
fn pgrp_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    // After the name: state, ppid, pgrp.
    rest.split_whitespace().nth(2)?.parse().ok()
}

fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| {
        s.rsplit_once(')')
            .is_some_and(|(_, r)| !r.trim_start().starts_with('Z'))
    })
}

/// Runs a reader process whose `gh` hangs, kills the reader alone (SIGKILL, its pid, not its
/// group), and gives the `gh`'s pgrp as it ran and whether it was ended by itself.
fn kill_reader_alone(own_group: bool) -> (u32, u32, bool) {
    use std::os::unix::process::CommandExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("hang-pid");
    std::fs::write(
        &script,
        format!(
            "#!/usr/bin/sh\necho $$ > '{}/pid'\nexec /usr/bin/sleep 30\n",
            dir.path().display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut reader = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "gh_reader_child",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("FACTORYCTL_TEST_GH_DIR", dir.path())
        .env(
            "FACTORYCTL_TEST_GH_OWN_GROUP",
            if own_group { "yes" } else { "no" },
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let reader_pid = reader.id();
    let start = Instant::now();
    let gh_pid = loop {
        if let Some(pid) = std::fs::read_to_string(dir.path().join("pid"))
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok())
        {
            break pid;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the gh did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let pgrp = pgrp_of(gh_pid).unwrap();
    reader.kill().unwrap();
    reader.wait().unwrap();
    let start = Instant::now();
    while alive(gh_pid) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let ended = !alive(gh_pid);
    // Only what this test started: the reader's group, which the gh may share, and the gh.
    let _ = nix::sys::signal::killpg(
        nix::unistd::Pid::from_raw(i32::try_from(reader_pid).unwrap()),
        nix::sys::signal::Signal::SIGKILL,
    );
    if !ended {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(i32::try_from(gh_pid).unwrap()),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
    (reader_pid, pgrp, ended)
}

#[test]
fn gh_ends_with_the_process_that_ran_it_in_the_readers_group() {
    let (reader, gh_group, ended) = kill_reader_alone(false);
    assert_eq!(
        gh_group, reader,
        "the gh stays in its reader's process group"
    );
    assert!(ended, "the gh outlived its reader");
}

#[test]
fn gh_ends_with_the_process_that_ran_it_in_its_own_group() {
    let (reader, gh_group, ended) = kill_reader_alone(true);
    assert_ne!(gh_group, reader, "the driver's gh leads a group of its own");
    assert!(ended, "the gh outlived its reader");
}

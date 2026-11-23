//! The repository checks `run` makes before any session starts (docs/06 layer 2): rulesets that
//! protect the base and integration branches and all tags, and SHA-1 objects. A missing, unreadable
//! or misread answer is a failure, never a pass.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::config::BuildConfig;
use crate::github::area::enc;
use crate::github::{Gh, GhError, Method, get_all};

const BRANCH_RULES: [&str; 4] = [
    "pull_request",
    "required_status_checks",
    "non_fast_forward",
    "deletion",
];
const TAG_RULES: [&str; 3] = ["creation", "update", "deletion"];

fn call_failed(what: &str, e: &GhError) -> String {
    format!("Could not read {what}: {e}. The build does not start without it.")
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// The base and the integration branch each need active rules: a pull request, the required
/// checks, no force push and no deletion.
pub fn check_branch_rules(gh: &dyn Gh, cfg: &BuildConfig) -> Result<(), Vec<String>> {
    let mut problems = Vec::new();
    for branch in [&cfg.base_branch, &cfg.integration_branch] {
        branch_problems(gh, cfg, branch, &mut problems);
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

fn branch_problems(gh: &dyn Gh, cfg: &BuildConfig, branch: &str, problems: &mut Vec<String>) {
    let repo = &cfg.repository;
    let path = format!("repos/{repo}/rules/branches/{}", enc(branch));
    let rules = match get_all(gh, &path, None) {
        Ok(r) => r,
        Err(e) => {
            problems.push(call_failed(&format!("the rules on branch {branch}"), &e));
            return;
        }
    };
    // Only rules of an active ruleset count; read each ruleset once.
    let mut ids = BTreeSet::new();
    for rule in &rules {
        match rule.get("ruleset_id").and_then(Value::as_u64) {
            Some(id) => {
                ids.insert(id);
            }
            None => {
                problems.push(format!(
                    "The rules on branch {branch} have a rule without a ruleset_id; cannot tell whether it is active."
                ));
                return;
            }
        }
    }
    let mut active = BTreeSet::new();
    for id in ids {
        match gh.call(Method::Get, &format!("repos/{repo}/rulesets/{id}"), &[]) {
            Ok(rs) => {
                if text(&rs, "enforcement") == Some("active") {
                    active.insert(id);
                }
            }
            Err(e) => {
                problems.push(call_failed(&format!("ruleset {id} of branch {branch}"), &e));
                return;
            }
        }
    }
    let mut types = BTreeSet::new();
    let mut contexts = BTreeSet::new();
    for rule in &rules {
        let in_active = rule
            .get("ruleset_id")
            .and_then(Value::as_u64)
            .is_some_and(|id| active.contains(&id));
        if !in_active {
            continue;
        }
        let Some(kind) = text(rule, "type") else {
            problems.push(format!("A rule on branch {branch} has no type."));
            return;
        };
        types.insert(kind.to_string());
        if kind == "required_status_checks" {
            let list = rule
                .pointer("/parameters/required_status_checks")
                .and_then(Value::as_array);
            let Some(list) = list else {
                problems.push(format!(
                    "The required_status_checks rule on branch {branch} lists no checks (no parameters.required_status_checks)."
                ));
                return;
            };
            contexts.extend(
                list.iter()
                    .filter_map(|c| text(c, "context"))
                    .map(str::to_string),
            );
        }
    }
    for rule in BRANCH_RULES {
        if !types.contains(rule) {
            problems.push(format!(
                "{branch} has no '{rule}' rule. Add an active branch ruleset on {branch}: require a pull request, require the {} check, block force pushes, restrict deletions.",
                cfg.gate.required_checks.join(", ")
            ));
        }
    }
    if types.contains("required_status_checks") {
        for check in &cfg.gate.required_checks {
            if !contexts.contains(check) {
                problems.push(format!(
                    "{branch} does not require the '{check}' check. Add '{check}' to its required status checks."
                ));
            }
        }
    }
}

/// One active tag ruleset must cover all tags, exclude none, and have creation, update and
/// deletion rules.
pub fn check_tag_ruleset(gh: &dyn Gh, cfg: &BuildConfig) -> Result<(), Vec<String>> {
    let repo = &cfg.repository;
    let list = get_all(
        gh,
        &format!("repos/{repo}/rulesets?includes_parents=true"),
        None,
    )
    .map_err(|e| vec![call_failed("the repository's rulesets", &e)])?;
    for rs in &list {
        if text(rs, "target") != Some("tag") || text(rs, "enforcement") != Some("active") {
            continue;
        }
        let Some(id) = rs.get("id").and_then(Value::as_u64) else {
            return Err(vec!["A tag ruleset in the list has no id.".to_string()]);
        };
        let detail = gh
            .call(Method::Get, &format!("repos/{repo}/rulesets/{id}"), &[])
            .map_err(|e| vec![call_failed(&format!("tag ruleset {id}"), &e)])?;
        if covers_all_tags(&detail) {
            return Ok(());
        }
    }
    Err(vec![format!(
        "{repo} has no active tag ruleset covering all tags. Add a tag ruleset (enforcement active) that includes all tags (~ALL), excludes none, and restricts creations, updates and deletions."
    )])
}

fn covers_all_tags(detail: &Value) -> bool {
    if text(detail, "target") != Some("tag") || text(detail, "enforcement") != Some("active") {
        return false;
    }
    let names = |key: &str| {
        detail
            .pointer(&format!("/conditions/ref_name/{key}"))
            .and_then(Value::as_array)
    };
    let (Some(include), Some(exclude)) = (names("include"), names("exclude")) else {
        return false;
    };
    if !include.iter().any(|p| p.as_str() == Some("~ALL")) || !exclude.is_empty() {
        return false;
    }
    let Some(rules) = detail.get("rules").and_then(Value::as_array) else {
        return false;
    };
    TAG_RULES
        .iter()
        .all(|want| rules.iter().any(|r| text(r, "type") == Some(want)))
}

/// The repository must use SHA-1 objects (the tamper check compares git blob SHA-1 hashes).
pub fn check_hash_algorithm(gh: &dyn Gh, cfg: &BuildConfig) -> Result<(), String> {
    let answer = gh
        .call(
            Method::Get,
            &format!("repos/{}/hash-algorithm", cfg.repository),
            &[],
        )
        .map_err(|e| call_failed("the repository's hash algorithm", &e))?;
    match text(&answer, "hash_algorithm") {
        Some("sha1") => Ok(()),
        Some(other) => Err(format!(
            "{} uses {other} objects; factoryctl supports only sha1.",
            cfg.repository
        )),
        None => Err("The hash-algorithm answer has no \"hash_algorithm\".".to_string()),
    }
}

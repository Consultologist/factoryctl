//! The driver half's GitHub rows beyond `run`'s checks: approving reviews, repository and
//! environment secrets, interaction limits, workflow permissions, `checks: write`, the
//! integration branch, the labels and squash merges. Every call is a `GET`; a call that fails is a `✗` naming
//! the call and its status, never a pass.

use serde_json::Value;
use time::{Duration, OffsetDateTime};

use crate::config::BuildConfig;
use crate::doctor::report::Report;
use crate::doctor::sys::DoctorGh;
use crate::github::{Gh, GhError, Method, base64_decode, enc, get_all, parse_time};

/// An interaction limit ending sooner than this is a warning.
const LIMIT_WARN_DAYS: i64 = 30;

/// The GitHub section: when `gh`'s program did not pass its check, one `✗ github` line saying
/// it was not run; else the rows, then those of the settings that act from 0.3.0
/// ([`areas::rows`](super::areas::rows)).
pub fn section(gh: &DoctorGh, cfg: &BuildConfig, now: OffsetDateTime, r: &mut Report) {
    match gh {
        DoctorGh::NotRun(why) => r.fail("github", why),
        DoctorGh::Bounded(_) => {
            driver_rows(gh, cfg, now, r);
            super::areas::rows(gh, cfg, r);
        }
    }
}

/// The rows, in order. `now` is the time the interaction limits' end is compared with.
pub fn driver_rows(gh: &dyn Gh, cfg: &BuildConfig, now: OffsetDateTime, r: &mut Report) {
    let main = format!("repos/{}", cfg.repository);
    let mut all = vec![(cfg.repository.as_str(), main.clone())];
    for (name, _) in &cfg.content_repositories {
        all.push((name.as_str(), format!("repos/{name}")));
    }
    approving_reviews(gh, cfg, &main, r);
    secrets(gh, cfg, &all, r);
    environments(gh, cfg, &all, r);
    interaction_limits(gh, cfg, &main, now, r);
    workflow_permissions(gh, cfg, &main, r);
    checks_write(gh, cfg, &main, r);
    integration_branch(gh, cfg, &main, r);
    labels(gh, cfg, &main, r);
    squash_merges(gh, cfg, &main, r);
}

/// What a row found: failures (`✗`) and warnings (`!`); neither is a pass.
#[derive(Default)]
struct Found {
    fails: Vec<String>,
    warns: Vec<String>,
}

impl Found {
    fn write(self, name: &str, pass: &str, r: &mut Report) {
        if self.fails.is_empty() && self.warns.is_empty() {
            r.pass(name, pass);
        }
        for f in &self.fails {
            r.fail(name, f);
        }
        for w in &self.warns {
            r.warn(name, w);
        }
    }
}

fn read_failed(call: &str, e: &GhError) -> String {
    format!(
        "GET {call} failed: {e}. Check that the driver user's gh login can read it (gh auth \
         status), then run doctor again."
    )
}

fn misread(call: &str, what: &str) -> String {
    format!(
        "GET {call} gave an answer without {what}; cannot tell. Run doctor again, and check the \
         call by hand (gh api {call})."
    )
}

fn get(gh: &dyn Gh, path: &str) -> Result<Value, String> {
    gh.call(Method::Get, path, &[])
        .map_err(|e| read_failed(path, &e))
}

fn list(gh: &dyn Gh, path: &str, key: Option<&str>) -> Result<Vec<Value>, String> {
    get_all(gh, path, key).map_err(|e| read_failed(path, &e))
}

fn total(v: &Value, call: &str) -> Result<u64, String> {
    v.get("total_count")
        .and_then(Value::as_u64)
        .ok_or_else(|| misread(call, "total_count"))
}

fn names(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .filter_map(|i| i.get("name").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

fn approving_reviews(gh: &dyn Gh, cfg: &BuildConfig, repo: &str, r: &mut Report) {
    let mut found = Found::default();
    for branch in [&cfg.base_branch, &cfg.integration_branch] {
        let path = format!("{repo}/rules/branches/{}", enc(branch));
        let rules = match list(gh, &path, None) {
            Ok(rules) => rules,
            Err(e) => {
                found.fails.push(e);
                continue;
            }
        };
        for rule in rules
            .iter()
            .filter(|rule| rule.get("type").and_then(Value::as_str) == Some("pull_request"))
        {
            match rule
                .pointer("/parameters/required_approving_review_count")
                .and_then(Value::as_u64)
            {
                Some(0) => {}
                Some(n) => found.warns.push(format!(
                    "{branch} requires {n} approving review(s) before a merge: the driver's \
                     merge would wait forever for a review. Set the pull_request rule's \
                     required approvals to 0 in the ruleset on {branch}."
                )),
                None => found.fails.push(misread(
                    &path,
                    "a pull_request rule's parameters.required_approving_review_count",
                )),
            }
        }
    }
    found.write("approving reviews", "", r);
}

fn secrets(gh: &dyn Gh, cfg: &BuildConfig, repos: &[(&str, String)], r: &mut Report) {
    let mut found = Found::default();
    for (name, repo) in repos {
        let path = format!("{repo}/actions/secrets");
        let answer = match get(gh, &path).and_then(|v| total(&v, &path).map(|n| (n, v))) {
            Ok(a) => a,
            Err(e) => {
                found.fails.push(e);
                continue;
            }
        };
        let (n, v) = answer;
        if n == 0 {
            continue;
        }
        let listed = v
            .get("secrets")
            .and_then(Value::as_array)
            .map(|s| names(s))
            .unwrap_or_default();
        let shown = if listed.is_empty() {
            String::new()
        } else {
            format!(" ({})", listed.join(", "))
        };
        found.fails.push(format!(
            "{name} has {n} repository secret(s){shown}, which every branch's workflows can \
             read: move them into environments limited to {}.",
            cfg.base_branch
        ));
    }
    found.write("secrets", "", r);
}

fn environments(gh: &dyn Gh, cfg: &BuildConfig, repos: &[(&str, String)], r: &mut Report) {
    let base = &cfg.base_branch;
    let mut found = Found::default();
    for (name, repo) in repos {
        let path = format!("{repo}/environments");
        let envs = match list(gh, &path, Some("environments")) {
            Ok(e) => e,
            Err(e) => {
                found.fails.push(e);
                continue;
            }
        };
        for env in &envs {
            let Some(e) = env.get("name").and_then(Value::as_str) else {
                found.fails.push(misread(&path, "an environment's name"));
                continue;
            };
            let spath = format!("{repo}/environments/{}/secrets", enc(e));
            let n = match get(gh, &spath).and_then(|v| total(&v, &spath)) {
                Ok(n) => n,
                Err(err) => {
                    found.fails.push(err);
                    continue;
                }
            };
            if n == 0 {
                continue;
            }
            let fix = format!(
                "limit its deployment branches to {base} alone (Settings, Environments, {e}, \
                 Deployment branches: selected branches, one rule {base})."
            );
            let policy = env.get("deployment_branch_policy").unwrap_or(&Value::Null);
            if policy.is_null() {
                found.fails.push(format!(
                    "environment {e} of {name} holds {n} secret(s) and can be deployed from any \
                     branch: {fix}"
                ));
                continue;
            }
            if policy
                .get("custom_branch_policies")
                .and_then(Value::as_bool)
                != Some(true)
            {
                found.fails.push(format!(
                    "environment {e} of {name} holds {n} secret(s) and can be deployed from \
                     every protected branch, the integration branch among them: {fix}"
                ));
                continue;
            }
            let ppath = format!("{repo}/environments/{}/deployment-branch-policies", enc(e));
            let rules = match list(gh, &ppath, Some("branch_policies")) {
                Ok(p) => p,
                Err(err) => {
                    found.fails.push(err);
                    continue;
                }
            };
            let only_base = rules.len() == 1
                && rules[0].get("name").and_then(Value::as_str) == Some(base.as_str())
                && matches!(
                    rules[0].get("type").and_then(Value::as_str),
                    None | Some("branch")
                );
            if !only_base {
                let shown: Vec<String> = rules
                    .iter()
                    .map(|p| {
                        let n = p.get("name").and_then(Value::as_str).unwrap_or("?");
                        match p.get("type").and_then(Value::as_str) {
                            Some("tag") => format!("tag {n}"),
                            _ => n.to_string(),
                        }
                    })
                    .collect();
                let shown = if shown.is_empty() {
                    "no rule".to_string()
                } else {
                    shown.join(", ")
                };
                found.fails.push(format!(
                    "environment {e} of {name} holds {n} secret(s) and can be deployed from \
                     {shown}: {fix}"
                ));
            }
        }
    }
    found.write("environments", "", r);
}

fn interaction_limits(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    repo: &str,
    now: OffsetDateTime,
    r: &mut Report,
) {
    let name = "interaction limits";
    let path = format!("{repo}/interaction-limits");
    let set = "Set them to collaborators only for 6 months (Settings, Moderation options, \
               Interaction limits), and renew them before they end.";
    let v = match gh.call(Method::Get, &path, &[]) {
        Ok(v) => v,
        // GitHub's answer for a private repository (gh 2.46.0, 2026-11-24): there, only people
        // with access can comment, so no limit is needed.
        Err(e) if e.status == Some(405) && is_private_answer(&e.message) => {
            return r.pass(
                name,
                "not available for a private repository; only people with access can comment",
            );
        }
        // The driver token of an account with the Write role gets this 403 although
        // Administration: read is granted (2026-11-29). GitHub also uses 403 for other
        // refusals (rate limits), so the message must say it.
        Err(e) if e.status == Some(403) && is_token_refusal(&e.message) => {
            return r.warn(
                name,
                &format!(
                    "GET {path} gave HTTP 403: GitHub does not let the driver token read the \
                     limits, so doctor cannot see them. Check them as {owner} (gh api \
                     {path}, or Settings, Moderation options, Interaction limits): they should \
                     be collaborators_only for 6 months. doctor cannot warn before the limit \
                     ends, so note the date and renew them before then.",
                    owner = cfg.gate.owner
                ),
            );
        }
        Err(e) => return r.fail(name, &read_failed(&path, &e)),
    };
    let Some(limit) = v.get("limit").and_then(Value::as_str) else {
        return r.warn(
            name,
            &format!("there are none: anyone can comment on issues and pull requests. {set}"),
        );
    };
    if limit != "collaborators_only" {
        return r.warn(
            name,
            &format!("the limit is {limit}, not collaborators only. {set}"),
        );
    }
    let Some(ends) = v.get("expires_at").and_then(Value::as_str) else {
        return r.fail(name, &misread(&path, "expires_at"));
    };
    let ends = match parse_time(ends) {
        Ok(t) => t,
        Err(e) => return r.fail(name, &format!("GET {path}: {e}.")),
    };
    let date = ends.date();
    if ends <= now + Duration::days(LIMIT_WARN_DAYS) {
        r.warn(
            name,
            &format!(
                "collaborators only until {date}, within {LIMIT_WARN_DAYS} days. Renew them \
                 for 6 months (Settings, Moderation options, Interaction limits)."
            ),
        );
    } else {
        r.pass(name, &format!("collaborators only until {date}"));
    }
}

/// `Resource not accessible by personal access token`, compared ignoring case.
fn is_token_refusal(message: &str) -> bool {
    message
        .to_ascii_lowercase()
        .contains("resource not accessible by personal access token")
}

/// `Interaction limits are not available for private repositories.`, compared ignoring case.
fn is_private_answer(message: &str) -> bool {
    message
        .to_ascii_lowercase()
        .contains("interaction limits are not available for private repositories")
}

fn workflow_permissions(gh: &dyn Gh, cfg: &BuildConfig, repo: &str, r: &mut Report) {
    let name = "workflow permissions";
    let path = format!("{repo}/actions/permissions/workflow");
    let v = match gh.call(Method::Get, &path, &[]) {
        Ok(v) => v,
        // The driver token of an account with the Write role gets this 403 although
        // Administration: read is granted (2026-12-14), as for the interaction limits.
        Err(e) if e.status == Some(403) && is_token_refusal(&e.message) => {
            return r.warn(
                name,
                &format!(
                    "GitHub does not let the driver token read them, so doctor cannot see \
                     them. Check them as {owner} (gh api {path}, or Settings, Actions, \
                     General, Workflow permissions): the default should be read.",
                    owner = cfg.gate.owner
                ),
            );
        }
        Err(e) => return r.fail(name, &read_failed(&path, &e)),
    };
    match v
        .get("default_workflow_permissions")
        .and_then(Value::as_str)
    {
        Some("read") => r.pass(name, ""),
        Some(other) => r.warn(
            name,
            &format!(
                "the default is {other}: every workflow's token can write unless the workflow \
                 says otherwise. Set it to read (Settings, Actions, General, Workflow \
                 permissions)."
            ),
        ),
        None => r.fail(name, &misread(&path, "default_workflow_permissions")),
    }
}

fn checks_write(gh: &dyn Gh, cfg: &BuildConfig, repo: &str, r: &mut Report) {
    let name = "checks: write";
    let base = enc(&cfg.base_branch);
    let path = format!("{repo}/contents/.github/workflows?ref={base}");
    let entries = match gh.call(Method::Get, &path, &[]) {
        Ok(v) => v,
        // A 404 is both "no such folder" and "no such ref" (or a repository it cannot see): a
        // pass only when the base branch is there, so the folder is what is missing.
        Err(e) if e.status == Some(404) => {
            let bpath = format!("{repo}/branches/{base}");
            return match gh.call(Method::Get, &bpath, &[]) {
                Ok(_) => r.pass(name, &format!("no workflows on {}", cfg.base_branch)),
                Err(be) => r.fail(
                    name,
                    &format!(
                        "GET {path} answered 404, and GET {bpath} failed too ({be}), so whether \
                         {} has workflows cannot be told. Check the base branch exists and the \
                         driver user's gh login can read it (gh auth status), then run doctor \
                         again.",
                        cfg.base_branch
                    ),
                ),
            };
        }
        Err(e) => return r.fail(name, &read_failed(&path, &e)),
    };
    let Some(entries) = entries.as_array() else {
        return r.fail(name, &misread(&path, "a list of the folder's files"));
    };
    let mut found = Found::default();
    let mut granting = Vec::new();
    for entry in entries {
        let (Some(file), Some(fpath)) = (
            entry.get("name").and_then(Value::as_str),
            entry.get("path").and_then(Value::as_str),
        ) else {
            found.fails.push(misread(&path, "a file's name and path"));
            continue;
        };
        if entry.get("type").and_then(Value::as_str) != Some("file")
            || !(file.ends_with(".yml") || file.ends_with(".yaml"))
        {
            continue;
        }
        let encoded: Vec<String> = fpath.split('/').map(enc).collect();
        let cpath = format!("{repo}/contents/{}?ref={base}", encoded.join("/"));
        let v = match get(gh, &cpath) {
            Ok(v) => v,
            Err(e) => {
                found.fails.push(e);
                continue;
            }
        };
        let text = (v.get("encoding").and_then(Value::as_str) == Some("base64"))
            .then(|| v.get("content").and_then(Value::as_str))
            .flatten()
            .and_then(base64_decode);
        let Some(text) = text else {
            found.fails.push(format!(
                "GET {cpath} gave no readable base64 content for {file}; cannot tell whether \
                 it grants checks: write. Check the file by hand."
            ));
            continue;
        };
        if grants_checks_write(&String::from_utf8_lossy(&text)) {
            granting.push(file.to_string());
        }
    }
    if !granting.is_empty() {
        found.warns.push(format!(
            "{} on {} grant checks: write (or write-all): such a workflow can report a required \
             check itself. Remove that permission unless the workflow needs it.",
            granting.join(", "),
            cfg.base_branch
        ));
    }
    found.write(name, "", r);
}

/// A text match, not a YAML parse: with every space, tab and quote removed, the text holds
/// `checks:write` or `write-all`.
fn grants_checks_write(text: &str) -> bool {
    let compact: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'')
        .collect();
    compact.contains("checks:write") || compact.contains("write-all")
}

fn integration_branch(gh: &dyn Gh, cfg: &BuildConfig, repo: &str, r: &mut Report) {
    let name = "integration branch";
    let branch = &cfg.integration_branch;
    let path = format!("{repo}/branches/{}", enc(branch));
    match gh.call(Method::Get, &path, &[]) {
        Ok(_) => r.pass(name, branch),
        Err(e) if e.status == Some(404) => r.warn(
            name,
            &format!(
                "{branch} does not exist yet: run will create it from {}.",
                cfg.base_branch
            ),
        ),
        Err(e) => r.fail(name, &read_failed(&path, &e)),
    }
}

fn labels(gh: &dyn Gh, cfg: &BuildConfig, repo: &str, r: &mut Report) {
    let name = "labels";
    let path = format!("{repo}/labels");
    let have = match list(gh, &path, None) {
        Ok(l) => l,
        Err(e) => return r.fail(name, &e),
    };
    if have
        .iter()
        .any(|l| l.get("name").and_then(Value::as_str).is_none())
    {
        return r.fail(name, &misread(&path, "a label's name"));
    }
    let have = names(&have);
    let missing: Vec<&str> = [
        &cfg.labels.area,
        &cfg.labels.parent,
        &cfg.labels.built,
        &cfg.labels.needs_decision,
    ]
    .into_iter()
    .filter(|w| !have.iter().any(|h| h.eq_ignore_ascii_case(w)))
    .map(String::as_str)
    .collect();
    if missing.is_empty() {
        r.pass(name, "");
    } else {
        r.warn(name, &format!("run will create {}.", missing.join(", ")));
    }
}

/// Whether GitHub lets the gate merge with a squash (0.3.0, #100): the gate squashes a pull request
/// whose own commits change, and put back, a protected path or a link that leads outside the
/// project, whatever `merge_method` says, and stops the run when GitHub refuses. A warning when the
/// repository does not allow it, does not say, or a ruleset on the integration branch leaves it out
/// of its allowed merge methods.
fn squash_merges(gh: &dyn Gh, cfg: &BuildConfig, repo: &str, r: &mut Report) {
    let name = "squash merges";
    let why = "the gate merges with a squash a pull request whose own commits change and put back a \
               protected path or a link that leads outside the project, and stops the run when \
               GitHub refuses";
    let mut found = Found::default();
    match get(gh, repo) {
        Ok(v) => match v.get("allow_squash_merge").and_then(Value::as_bool) {
            Some(true) => {}
            Some(false) => found.warns.push(format!(
                "squash merging is off for {}: {why}. Turn on \"Allow squash merging\" in the \
                 repository's settings (gh api -X PATCH {repo} -F allow_squash_merge=true).",
                cfg.repository
            )),
            None => found.warns.push(format!(
                "GET {repo} does not say whether squash merging is allowed (the driver's token may \
                 lack contents: write): {why}. Check \"Allow squash merging\" in the repository's \
                 settings."
            )),
        },
        Err(e) => found.fails.push(e),
    }
    let branch = &cfg.integration_branch;
    let path = format!("{repo}/rules/branches/{}", enc(branch));
    match list(gh, &path, None) {
        Ok(rules) => {
            for rule in rules
                .iter()
                .filter(|rule| rule.get("type").and_then(Value::as_str) == Some("pull_request"))
            {
                let Some(allowed) = rule.pointer("/parameters/allowed_merge_methods") else {
                    continue;
                };
                let methods: Option<Vec<&str>> = allowed
                    .as_array()
                    .and_then(|a| a.iter().map(Value::as_str).collect());
                match methods {
                    Some(m) if m.contains(&"squash") => {}
                    Some(m) => found.warns.push(format!(
                        "a ruleset on {branch} leaves squash out of its allowed merge methods ({}): \
                         {why}. Add squash to the pull_request rule's allowed merge methods.",
                        m.join(", ")
                    )),
                    None => found.fails.push(misread(
                        &path,
                        "a pull_request rule's parameters.allowed_merge_methods as a list of words",
                    )),
                }
            }
        }
        Err(e) => found.fails.push(e),
    }
    found.write(name, "", r);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_write_text_match() {
        assert!(grants_checks_write("permissions:\n  checks:  write\n"));
        assert!(grants_checks_write("permissions: 'write-all'"));
        assert!(grants_checks_write("checks: \"write\""));
        assert!(!grants_checks_write("permissions:\n  checks: read\n"));
    }
}

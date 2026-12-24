//! The driver half's GitHub rows beyond `run`'s checks: approving reviews, repository and
//! environment secrets, interaction limits, workflow permissions, `checks: write`, workflows
//! that could retarget or merge (0.4.0, #131), the integration branch, the labels and squash
//! merges; after the rows of [`areas`](super::areas), the area branches' ruleset (0.3.0, #96).
//! Every call is a `GET`; a call that fails is a `✗` naming the call and its status, never a pass.

use std::collections::BTreeMap;

use serde_json::Value;
use time::{Duration, OffsetDateTime};

use crate::config::BuildConfig;
use crate::doctor::report::Report;
use crate::doctor::sys::DoctorGh;
use crate::github::area::area_branch;
use crate::github::{Gh, GhError, Method, base64_decode, enc, get_all, parse_time};
use crate::repo_checks::covers_all_tags;
use crate::setup::github::area_branches_pattern;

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
            let still = match super::areas::rows(gh, cfg, r) {
                Some(read) => read,
                None => super::areas::still_to_build(gh, cfg),
            };
            area_branches(gh, cfg, &still, r);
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
    let permissions = format!("{main}/actions/permissions/workflow");
    let default = gh.call(Method::Get, &permissions, &[]);
    workflow_permissions(cfg, &permissions, &default, r);
    let base = workflow_files(gh, &main, &cfg.base_branch, "base");
    checks_write(cfg, &base, r);
    let path = format!("{main}/branches/{}", enc(&cfg.integration_branch));
    let integration = gh.call(Method::Get, &path, &[]);
    let default = (permissions.as_str(), &default);
    let repository = get(gh, &main);
    let read = Read {
        base: &base,
        integration: &integration,
        repository: &repository,
        default,
    };
    workflow_writes(gh, cfg, &main, &read, r);
    integration_branch(cfg, &path, integration, r);
    labels(gh, cfg, &main, r);
    squash_merges(gh, cfg, &main, &repository, r);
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

/// `environments` (0.3.0, #68): each environment that holds secrets may be deployed from selected
/// rules only, each one of: the base branch; a tag pattern, when that repository has an active tag
/// ruleset on all tags (sessions cannot make a tag); the integration branch, when the environment's
/// only required reviewer is `[gate] owner` (GitHub lets any one listed reviewer approve). Anything
/// else is a `✗` naming the environment, the rule found and the rule wanted.
fn environments(gh: &dyn Gh, cfg: &BuildConfig, repos: &[(&str, String)], r: &mut Report) {
    let base = &cfg.base_branch;
    let integration = &cfg.integration_branch;
    let owner = &cfg.gate.owner;
    let wanted = format!(
        "Wanted: {base}, a tag pattern with an active tag ruleset on all tags, or {integration} \
         with {owner} as the only required reviewer"
    );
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
        // Read once per repository, and only when a tag rule needs it.
        let mut tags: Option<Result<TagRuleset, String>> = None;
        for env in &envs {
            let Some(e) = env.get("name").and_then(Value::as_str) else {
                found.fails.push(misread(&path, "an environment's name"));
                continue;
            };
            let spath = format!("{repo}/environments/{}/secrets", enc(e));
            // Not `get`: it drops the status.
            let answer = match gh.call(Method::Get, &spath, &[]) {
                Ok(v) => v,
                // Listing an environment's secrets needs Environments: read; a token without
                // it gets this 403 (#124). Any other 403 is a failed read.
                Err(err) if err.status == Some(403) && is_token_refusal(&err.message) => {
                    found.warns.push(format!(
                        "GitHub does not let the driver token read environment {e} of {name}'s \
                         secrets, so doctor cannot judge its deployment rules. Give the driver \
                         token Environments: read-only \
                         (/usr/share/doc/factoryctl/docs/07-build-server.md), or check {e} of \
                         {name} by hand as {owner} (Settings, Environments)."
                    ));
                    continue;
                }
                Err(err) => {
                    found.fails.push(read_failed(&spath, &err));
                    continue;
                }
            };
            let n = match total(&answer, &spath) {
                Ok(n) => n,
                Err(err) => {
                    found.fails.push(err);
                    continue;
                }
            };
            if n == 0 {
                continue;
            }
            let fix =
                format!("{wanted} (Settings, Environments, {e}, Deployment branches and tags).");
            let policy = env.get("deployment_branch_policy").unwrap_or(&Value::Null);
            if policy.is_null() {
                found.fails.push(format!(
                    "environment {e} of {name} holds {n} secret(s) and can be deployed from any \
                     branch. {fix}"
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
                     every protected branch, the integration branch among them. {fix}"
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
            if rules.is_empty() {
                found.fails.push(format!(
                    "environment {e} of {name} holds {n} secret(s) and has no deployment rule. \
                     {fix}"
                ));
                continue;
            }
            let held = |why: String| {
                format!(
                    "environment {e} of {name} holds {n} secret(s) and can be deployed from {why}. {fix}"
                )
            };
            for rule in &rules {
                let Some(rname) = rule.get("name").and_then(Value::as_str) else {
                    found
                        .fails
                        .push(misread(&ppath, "a deployment rule's name"));
                    continue;
                };
                match rule.get("type").and_then(Value::as_str) {
                    None | Some("branch") if rname == base.as_str() => {}
                    None | Some("branch") if rname == integration.as_str() => {
                        if let Err(why) = owner_alone(env, owner) {
                            found.fails.push(held(format!("branch {rname}, {why}")));
                        }
                    }
                    None | Some("branch") => found.fails.push(held(format!(
                        "branch {rname}, which is neither {base} nor {integration}"
                    ))),
                    Some("tag") => {
                        let has = tags.get_or_insert_with(|| tag_ruleset_on(gh, repo)).clone();
                        match has {
                            Ok(TagRuleset::Kept) => {}
                            Ok(TagRuleset::Missing) => found.fails.push(held(format!(
                                "tag {rname}, but {name} has no active tag ruleset on all tags \
                                 (creation, update and deletion), so a tag a session made could \
                                 deploy"
                            ))),
                            Ok(TagRuleset::Bypassed(id, who)) => found.fails.push(held(format!(
                                "tag {rname}, but {name}'s tag ruleset {id} may be bypassed by \
                                 {}, so they could make a tag that deploys. {NO_BYPASS}",
                                who.join(", ")
                            ))),
                            Ok(TagRuleset::Unseen(id)) => found.warns.push(format!(
                                "environment {e} of {name} can be deployed from tag {rname}, kept \
                                 by tag ruleset {id}, but doctor cannot see who may bypass it: \
                                 this token's answer has no bypass_actors (only an admin sees \
                                 them). As {owner}, check by hand that its bypass list is empty \
                                 (Settings, Rules, Rulesets)."
                            )),
                            Err(err) => found.fails.push(err),
                        }
                    }
                    Some(other) => found.fails.push(held(format!(
                        "{other} {rname}, a rule neither of a branch nor of a tag"
                    ))),
                }
            }
        }
    }
    found.write("environments", "", r);
}

/// Whether the environment's only required reviewer is `owner`, a person (GitHub's environment
/// answer: `protection_rules`, a `required_reviewers` rule's `reviewers`, each a `type` `User` or
/// `Team` and its `reviewer`). `Err` says what was found instead, or that it cannot be read.
fn owner_alone(env: &Value, owner: &str) -> Result<(), String> {
    let unread = "whose required reviewers cannot be read (the environment's protection_rules \
                  give no list of reviewers with a type and a login or a team's name), so \
                  doctor cannot tell who approves a deployment"
        .to_string();
    let Some(rules) = env.get("protection_rules").and_then(Value::as_array) else {
        return Err(unread);
    };
    let mut seen = Vec::new();
    for rule in rules {
        if rule.get("type").and_then(Value::as_str) != Some("required_reviewers") {
            continue;
        }
        let Some(list) = rule.get("reviewers").and_then(Value::as_array) else {
            return Err(unread);
        };
        for who in list {
            let text = |key: &str| who.pointer(key).and_then(Value::as_str);
            match (
                text("/type"),
                text("/reviewer/login"),
                text("/reviewer/slug"),
            ) {
                (Some("User"), Some(login), _) => seen.push((true, format!("user {login}"), login)),
                (Some("Team"), _, Some(slug)) => seen.push((false, format!("team {slug}"), slug)),
                _ => return Err(unread),
            }
        }
    }
    match seen.as_slice() {
        [(true, _, login)] if login.eq_ignore_ascii_case(owner) => Ok(()),
        [] => Err("with no required reviewer".to_string()),
        _ => Err(format!(
            "with required reviewers {}: GitHub lets any one of them approve",
            seen.iter()
                .map(|(_, shown, _)| shown.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// What keeps a session from making a tag in a repository (R30).
#[derive(Clone)]
enum TagRuleset {
    /// An active tag ruleset on all tags that no one may bypass.
    Kept,
    /// Such a ruleset, whose bypasses this token cannot see, and none that someone else may bypass.
    Unseen(u64),
    /// Such rulesets, none that no one else may bypass, and one that someone else may: the first such,
    /// and who.
    Bypassed(u64, Vec<String>),
    /// None.
    Missing,
}

/// Whether `repo` has an active tag ruleset on all tags with creation, update and deletion (as
/// `run`'s `tag ruleset` check asks of the build's repository), and who may bypass it. A read that
/// fails is an `Err`.
fn tag_ruleset_on(gh: &dyn Gh, repo: &str) -> Result<TagRuleset, String> {
    let lpath = format!("{repo}/rulesets?includes_parents=true");
    let mut best = TagRuleset::Missing;
    for rs in list(gh, &lpath, None)? {
        let text = |key: &str| rs.get(key).and_then(Value::as_str);
        if text("target") != Some("tag") || text("enforcement") != Some("active") {
            continue;
        }
        let Some(id) = rs.get("id").and_then(Value::as_u64) else {
            return Err(misread(&lpath, "a tag ruleset's id"));
        };
        let dpath = format!("{repo}/rulesets/{id}");
        let detail = get(gh, &dpath)?;
        if !covers_all_tags(&detail) {
            continue;
        }
        // Rulesets add up: one that no one may bypass is enough.
        match bypass_of(&detail, &dpath)? {
            Bypass::Nobody => return Ok(TagRuleset::Kept),
            // A fault seen wins over one not seen (R31); the first of each kind is kept.
            Bypass::Unseen => {
                if matches!(best, TagRuleset::Missing) {
                    best = TagRuleset::Unseen(id);
                }
            }
            Bypass::Others(who) => {
                if !matches!(best, TagRuleset::Bypassed(..)) {
                    best = TagRuleset::Bypassed(id, who);
                }
            }
        }
    }
    Ok(best)
}

/// What a finding of anyone who may bypass a tag or area-branch ruleset tells the owner (#117).
const NO_BYPASS: &str = "No one may bypass it, not the repository admin role or the owner \
     either: a write deploy key counts as the admin role, so the sessions' keys could bypass it \
     too. Empty its bypass list (Settings, Rules, Rulesets); as an admin you can still edit or \
     disable the ruleset when you must";

/// Who may bypass a ruleset, from its own answer (R30, amended by #117).
enum Bypass {
    /// No one.
    Nobody,
    /// The answer has no `bypass_actors`: GitHub shows them only to an admin.
    Unseen,
    /// Someone, each as `<actor_type> <actor_id>`: any actor at all, since a write deploy key
    /// bypasses a ruleset the repository admin role may bypass (#117, seen on GitHub 2026-12-21).
    Others(Vec<String>),
}

/// Reads `bypass_actors` of the ruleset `detail`, answered to `GET call`. A list that is not one,
/// or an actor without a type or with an id that is not a number, is an `Err`, never a pass.
fn bypass_of(detail: &Value, call: &str) -> Result<Bypass, String> {
    let Some(actors) = detail.get("bypass_actors") else {
        return Ok(Bypass::Unseen);
    };
    let Some(actors) = actors.as_array() else {
        return Err(misread(call, "bypass_actors as a list"));
    };
    let mut others = Vec::new();
    for a in actors {
        let Some(kind) = a.get("actor_type").and_then(Value::as_str) else {
            return Err(misread(call, "an actor_type for each of bypass_actors"));
        };
        let id =
            match a.get("actor_id") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_u64().ok_or_else(|| {
                    misread(call, "a number as actor_id for each of bypass_actors")
                })?),
            };
        others.push(match id {
            Some(id) => format!("{kind} {id}"),
            None => kind.to_string(),
        });
    }
    Ok(if others.is_empty() {
        Bypass::Nobody
    } else {
        Bypass::Others(others)
    })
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

fn workflow_permissions(
    cfg: &BuildConfig,
    path: &str,
    answer: &Result<Value, GhError>,
    r: &mut Report,
) {
    let name = "workflow permissions";
    let v = match answer {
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
        Err(e) => return r.fail(name, &read_failed(path, e)),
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
        None => r.fail(name, &misread(path, "default_workflow_permissions")),
    }
}

/// One `.yml` or `.yaml` file of a branch's `.github/workflows`, with its text when read.
struct WorkflowFile {
    name: String,
    text: Result<String, Unread>,
}

/// Why a workflow's text was not read.
enum Unread {
    /// A call that failed or answered nonsense, in full.
    Failed(String),
    /// The call, named here, gave no readable base64 content.
    NoContent(String),
    /// Not a plain file but this: a symbolic link, say.
    NotAFile(String),
}

/// The workflows of `git_ref`, for both rows that read them; `None` when the branch has no
/// `.github/workflows` folder. `Err` when whether it has any cannot be told, a branch that is not there included;
/// `which` is what the config calls the branch.
fn workflow_files(gh: &dyn Gh, repo: &str, git_ref: &str, which: &str) -> Listed {
    let at = enc(git_ref);
    let path = format!("{repo}/contents/.github/workflows?ref={at}");
    let entries = match gh.call(Method::Get, &path, &[]) {
        Ok(v) => v,
        // A 404 is both "no such folder" and "no such ref" (or a repository it cannot see): no
        // workflows only when the branch is there, so the folder is what is missing.
        Err(e) if e.status == Some(404) => {
            let bpath = format!("{repo}/branches/{at}");
            return match gh.call(Method::Get, &bpath, &[]) {
                Ok(_) => Ok(None),
                Err(be) => Err(format!(
                    "GET {path} answered 404, and GET {bpath} failed too ({be}), so whether \
                     {git_ref} has workflows cannot be told. Check the {which} branch exists and \
                     the driver user's gh login can read it (gh auth status), then run doctor \
                     again."
                )),
            };
        }
        Err(e) => return Err(read_failed(&path, &e)),
    };
    let Some(entries) = entries.as_array() else {
        return Err(misread(&path, "a list of the folder's files"));
    };
    let mut files = Vec::new();
    for entry in entries {
        let (Some(file), Some(fpath)) = (
            entry.get("name").and_then(Value::as_str),
            entry.get("path").and_then(Value::as_str),
        ) else {
            files.push(WorkflowFile {
                name: String::new(),
                text: Err(Unread::Failed(misread(&path, "a file's name and path"))),
            });
            continue;
        };
        if !(file.ends_with(".yml") || file.ends_with(".yaml")) {
            continue;
        }
        let kind = entry.get("type").and_then(Value::as_str);
        if kind != Some("file") {
            files.push(WorkflowFile {
                name: file.to_string(),
                text: Err(Unread::NotAFile(kind.unwrap_or("untyped").to_string())),
            });
            continue;
        }
        let encoded: Vec<String> = fpath.split('/').map(enc).collect();
        let cpath = format!("{repo}/contents/{}?ref={at}", encoded.join("/"));
        let text = match get(gh, &cpath) {
            Ok(v) => (v.get("encoding").and_then(Value::as_str) == Some("base64"))
                .then(|| v.get("content").and_then(Value::as_str))
                .flatten()
                .and_then(base64_decode)
                .map(|text| String::from_utf8_lossy(&text).into_owned())
                .ok_or(Unread::NoContent(cpath)),
            Err(e) => Err(Unread::Failed(e)),
        };
        files.push(WorkflowFile {
            name: file.to_string(),
            text,
        });
    }
    Ok(Some(files))
}

type Listed = Result<Option<Vec<WorkflowFile>>, String>;

fn checks_write(cfg: &BuildConfig, base: &Listed, r: &mut Report) {
    let name = "checks: write";
    let files = match base {
        Ok(Some(files)) => files,
        Ok(None) => return r.pass(name, &format!("no workflows on {}", cfg.base_branch)),
        Err(e) => return r.fail(name, e),
    };
    let mut found = Found::default();
    let mut granting = Vec::new();
    for file in files {
        match &file.text {
            Ok(text) => {
                if grants_checks_write(text) {
                    granting.push(file.name.clone());
                }
            }
            Err(Unread::Failed(e)) => found.fails.push(e.clone()),
            Err(Unread::NoContent(cpath)) => found.fails.push(format!(
                "GET {cpath} gave no readable base64 content for {}; cannot tell whether it \
                 grants checks: write. Check the file by hand.",
                file.name
            )),
            // Only `workflow writes` fails on these.
            Err(Unread::NotAFile(_)) => {}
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

/// What `driver_rows` has read for [`workflow_writes`].
struct Read<'a> {
    base: &'a Listed,
    /// The integration branch's own read.
    integration: &'a Result<Value, GhError>,
    /// The repository's own answer.
    repository: &'a Result<Value, String>,
    /// The call for its default workflow permissions, and the answer.
    default: (&'a str, &'a Result<Value, GhError>),
}

/// Whether a workflow on the base, the integration or the default branch could retarget or merge
/// an area's pull request behind the gate (0.4.0, #131). Advisory: `run` does not check it.
fn workflow_writes(gh: &dyn Gh, cfg: &BuildConfig, repo: &str, read: &Read<'_>, r: &mut Report) {
    let name = "workflow writes";
    let mut found = Found::default();
    // The integration branch may not be there yet: run creates it from the base.
    let integration = match read.integration {
        Ok(_) => Some(workflow_files(
            gh,
            repo,
            &cfg.integration_branch,
            "integration",
        )),
        Err(e) if e.status == Some(404) => None,
        Err(e) => Some(Err(format!(
            "whether {} is there cannot be told ({e}), so its workflows were not checked.",
            cfg.integration_branch
        ))),
    };
    let mut branches = vec![(cfg.base_branch.as_str(), read.base)];
    if let Some(listed) = &integration {
        branches.push((&cfg.integration_branch, listed));
    }
    // GitHub runs some events (issue_comment, workflow_run, issues, create) from the default
    // branch's files.
    let default_branch = match read.repository {
        Ok(v) => v
            .get("default_branch")
            .and_then(Value::as_str)
            .filter(|b| !b.is_empty())
            .ok_or_else(|| misread(repo, "default_branch")),
        Err(e) => Err(format!(
            "{e} So its default_branch is not known, and that branch's workflows were not checked."
        )),
    };
    let elsewhere = match default_branch {
        Ok(b) if b != cfg.base_branch && b != cfg.integration_branch => {
            Some((b, workflow_files(gh, repo, b, "default")))
        }
        Ok(_) => None,
        Err(e) => {
            found.fails.push(e);
            None
        }
    };
    if let Some((branch, listed)) = &elsewhere {
        branches.push((branch, listed));
    }
    // The files with a job that runs with the repository's default permissions.
    let mut defaulted = Vec::new();
    for (branch, listed) in branches {
        let files = match listed {
            Ok(files) => files.as_deref().unwrap_or_default(),
            Err(e) => {
                found.fails.push(e.clone());
                continue;
            }
        };
        for file in files {
            let text = match &file.text {
                Ok(text) => text,
                Err(Unread::Failed(e)) => {
                    found.fails.push(e.clone());
                    continue;
                }
                Err(Unread::NoContent(cpath)) => {
                    found.fails.push(format!(
                        "GET {cpath} gave no readable base64 content for {}; cannot tell whether \
                         it could retarget or merge. Check the file by hand.",
                        file.name
                    ));
                    continue;
                }
                Err(Unread::NotAFile(kind)) => {
                    found.fails.push(format!(
                        "{} on {branch} is a {kind}, not a plain file, so doctor cannot tell \
                         whether it could retarget or merge. Make it a plain file or remove it.",
                        file.name
                    ));
                    continue;
                }
            };
            let file = format!("{} on {branch}", file.name);
            let reading = match merge_grants(text) {
                Ok(reading) => reading,
                Err(why) => {
                    found.fails.push(format!(
                        "{file}: {why}, so doctor cannot tell whether it could retarget or merge \
                         an area's pull request. Write its on: and permissions: plainly."
                    ));
                    continue;
                }
            };
            if reading.default_token {
                defaulted.push(file.clone());
            }
            if !reading.grants.is_empty() {
                found.fails.push(format!(
                    "{file} has {}, and it runs on {}, so it could retarget or merge an area's \
                     pull request behind the gate. Remove it, or move it to a workflow that runs \
                     only on {}.",
                    reading.grants.join(", "),
                    reading.events.join(" and "),
                    PASSING.join(", ")
                ));
            }
        }
    }
    if !defaulted.is_empty() {
        default_token(cfg, read.default, &defaulted.join(", "), &mut found);
    }
    found.write(name, "", r);
}

/// What the repository's default permissions make of `files`, which leave a job's to them.
fn default_token(
    cfg: &BuildConfig,
    (path, answer): (&str, &Result<Value, GhError>),
    files: &str,
    found: &mut Found,
) {
    let has =
        format!("{files}: a job has no permissions: key, so it gets the repository's default");
    let v = match answer {
        Ok(v) => v,
        Err(e) if e.status == Some(403) && is_token_refusal(&e.message) => {
            found.warns.push(format!(
                "{has}, which GitHub does not let the driver token read. Add permissions: to \
                 the workflow, or check as {} that the default is read (gh api {path}).",
                cfg.gate.owner
            ));
            return;
        }
        Err(e) => {
            found.fails.push(read_failed(path, e));
            return;
        }
    };
    match v
        .get("default_workflow_permissions")
        .and_then(Value::as_str)
    {
        Some("read") => {}
        Some(other) => found.fails.push(format!(
            "{has}, which is {other}: it could retarget or merge an area's pull request behind \
             the gate. Add permissions: to the workflow, or set the default to read."
        )),
        None => found
            .fails
            .push(misread(path, "default_workflow_permissions")),
    }
}

/// The only events a workflow may run on and hold a grant: those the owner or the clock starts.
/// Every other one, those GitHub adds later included, a session may be able to set off.
const PASSING: [&str; 4] = ["release", "workflow_dispatch", "schedule", "workflow_call"];

/// What [`merge_grants`] found in a workflow that runs on an event not in [`PASSING`]; else empty.
#[derive(Default)]
struct Reading {
    /// Those events.
    events: Vec<String>,
    /// What lets it retarget or merge: its grants, and `pull_request_target` whatever it grants.
    grants: Vec<&'static str>,
    /// A job runs with the repository's default permissions.
    default_token: bool,
}

/// What lets a workflow retarget or merge. Not a YAML parse: the
/// plain forms of `on:` and `permissions:` are read as text, and any other form is an `Err`
/// saying what cannot be read, never an empty answer.
fn merge_grants(text: &str) -> Result<Reading, String> {
    let lines = yaml_lines(text).ok_or("its lines cannot be read")?;
    let start = usize::from(
        lines
            .first()
            .is_some_and(|l| l.indent == 0 && l.text == "---"),
    );
    let top = entries(lines.get(start..).unwrap_or_default())
        .ok_or("its top-level keys cannot be read")?;
    let find = |key: &str| top.iter().find(|e| e.key == key);
    // A file with no `on:` cannot run; it matters only if it also grants something.
    let events = match find("on") {
        Some(on) => Some(events(on).ok_or("its triggers (on:) cannot be read")?),
        None => None,
    };
    let events = events.map(|mut all| {
        all.retain(|e| !PASSING.contains(&e.as_str()));
        all
    });
    if events.as_ref().is_some_and(Vec::is_empty) {
        return Ok(Reading::default());
    }
    let unread = "its permissions: cannot be read";
    let mut blocks = Vec::new();
    let permissions = find("permissions");
    blocks.extend(permissions);
    let jobs = match find("jobs") {
        Some(jobs) if jobs.inline.is_empty() => {
            entries(jobs.children).ok_or("its jobs cannot be read")?
        }
        Some(_) => return Err("its jobs cannot be read".to_string()),
        None => Vec::new(),
    };
    let mut keys = Vec::new();
    for job in &jobs {
        if !job.inline.is_empty() {
            return Err("its jobs cannot be read".to_string());
        }
        keys.push(entries(job.children).ok_or("its jobs cannot be read")?);
    }
    let mut unset = jobs.is_empty();
    for job in &keys {
        match job.iter().find(|e| e.key == "permissions") {
            Some(p) => blocks.push(p),
            None => unset = true,
        }
    }
    let mut found = Vec::new();
    for block in blocks {
        found.extend(grants_of(block).ok_or(unread)?);
    }
    let Some(events) = events else {
        return match found.is_empty() {
            true => Ok(Reading::default()),
            false => Err("it has no on: key".to_string()),
        };
    };
    if events.iter().any(|e| e == "pull_request_target") {
        found.push("the trigger pull_request_target");
    }
    found.sort_unstable();
    found.dedup();
    Ok(Reading {
        events,
        grants: found,
        default_token: permissions.is_none() && unset,
    })
}

/// A line of YAML that is not blank, without its indent and comment.
struct Line<'a> {
    indent: usize,
    text: &'a str,
}

fn yaml_lines(text: &str) -> Option<Vec<Line<'_>>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // A parser may read these as line breaks, and `lines` does not split there.
    if text.contains(['\u{85}', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let mut lines = Vec::new();
    for line in text.lines() {
        // A carriage return alone ends a line in YAML, and `lines` does not split there.
        if line.contains('\r') {
            return None;
        }
        let rest = line.trim_start_matches(' ');
        let kept = without_comment(rest).trim_end();
        if !kept.is_empty() {
            lines.push(Line {
                indent: line.len() - rest.len(),
                text: kept,
            });
        }
    }
    Some(lines)
}

/// `line` up to its comment: a `#` at the start or after white space, outside quotes. A quote
/// opens only where a value can start, so an apostrophe inside a plain value opens none.
fn without_comment(line: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    // The character before this one, and the last one that was not white space.
    let (mut before, mut last) = (' ', None);
    for (at, c) in line.char_indices() {
        match quote {
            Some(q) => {
                if c == q && !escaped {
                    quote = None;
                }
                escaped = q == '"' && c == '\\' && !escaped;
            }
            None if c == '#' && before.is_whitespace() => {
                return line.get(..at).unwrap_or(line);
            }
            None if (c == '"' || c == '\'')
                && matches!(last, None | Some(':' | '-' | '[' | '{' | ',')) =>
            {
                quote = Some(c);
            }
            None => {}
        }
        before = c;
        if !c.is_whitespace() {
            last = Some(c);
        }
    }
    line
}

/// One key of a block mapping: what follows it on its line, and the lines under it.
struct Entry<'a> {
    key: String,
    inline: &'a str,
    children: &'a [Line<'a>],
}

fn is_item(line: &Line<'_>) -> bool {
    line.text == "-" || line.text.starts_with("- ")
}

/// The block mapping that `lines` are; `None` when they are not one, or a key comes twice.
fn entries<'a>(lines: &'a [Line<'a>]) -> Option<Vec<Entry<'a>>> {
    let mut found: Vec<Entry<'a>> = Vec::new();
    let mut rest = lines;
    let indent = lines.first().map_or(0, |l| l.indent);
    while let Some((line, after)) = rest.split_first() {
        if line.indent != indent {
            return None;
        }
        let (key, inline) = key_value(line.text)?;
        // A list may sit at its key's own indent.
        let end = after
            .iter()
            .position(|l| {
                l.indent <= indent && !(l.indent == indent && inline.is_empty() && is_item(l))
            })
            .unwrap_or(after.len());
        let (children, next) = after.split_at_checked(end)?;
        if found.iter().any(|e| e.key == key) {
            return None;
        }
        found.push(Entry {
            key,
            inline,
            children,
        });
        rest = next;
    }
    Some(found)
}

/// `key: value`, the key plain or quoted; `None` for anything else.
fn key_value(text: &str) -> Option<(String, &str)> {
    let (key, rest) = match text.chars().next()? {
        q @ ('"' | '\'') => {
            let (key, rest) = text.get(1..)?.split_once(q)?;
            // An escape could spell another key.
            if key.contains('\\') {
                return None;
            }
            (key, rest.trim_start().strip_prefix(':')?)
        }
        _ => {
            let (at, _) = text.match_indices(':').find(|(at, _)| {
                text.get(at + 1..)
                    .is_some_and(|r| r.is_empty() || r.starts_with(' '))
            })?;
            let key = text.get(..at)?.trim_end();
            let plain = |c: char| c.is_ascii_alphanumeric() || "_-. ".contains(c);
            if key.is_empty() || key.starts_with('-') || !key.chars().all(plain) {
                return None;
            }
            (key, text.get(at + 1..)?)
        }
    };
    (rest.is_empty() || rest.starts_with(' ')).then(|| (key.to_string(), rest.trim()))
}

fn unquoted(value: &str) -> &str {
    ['"', '\'']
        .into_iter()
        .find_map(|q| value.strip_prefix(q)?.strip_suffix(q))
        .unwrap_or(value)
}

/// The items of the flow collection that starts on `entry`'s line and may go on below it.
fn flow(entry: &Entry<'_>, open: char, close: char) -> Option<Vec<String>> {
    let mut all = entry.inline.to_string();
    for line in entry.children {
        all.push(' ');
        all.push_str(line.text);
    }
    let inner = all.strip_prefix(open)?.strip_suffix(close)?;
    // Nothing nested is read.
    if inner.contains(['[', ']', '{', '}']) {
        return None;
    }
    Some(
        inner
            .split(',')
            .map(str::trim)
            .filter(|i| !i.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// The events `on:` names, as a word, a list or a mapping.
fn events(on: &Entry<'_>) -> Option<Vec<String>> {
    let names: Vec<String> = if on.inline.starts_with('[') {
        flow(on, '[', ']')?
    } else if !on.inline.is_empty() {
        if !on.children.is_empty() {
            return None;
        }
        vec![on.inline.to_string()]
    } else if on.children.first().is_some_and(is_item) {
        let indent = on.children.first()?.indent;
        on.children
            .iter()
            .map(|l| {
                let item = l.text.strip_prefix("- ").filter(|_| l.indent == indent)?;
                Some(item.trim().to_string())
            })
            .collect::<Option<_>>()?
    } else {
        entries(on.children)?.into_iter().map(|e| e.key).collect()
    };
    let word = |n: &str| !n.is_empty() && n.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    let names: Vec<String> = names.iter().map(|n| unquoted(n).to_string()).collect();
    (!names.is_empty() && names.iter().all(|n| word(n))).then_some(names)
}

/// The grants of a `permissions:` key that could retarget or merge; `None` when it is not
/// `read-all`, `write-all` or a map of `read`, `write` and `none`.
fn grants_of(permissions: &Entry<'_>) -> Option<Vec<&'static str>> {
    let pairs: Vec<(String, String)> = if permissions.inline.starts_with('{') {
        flow(permissions, '{', '}')?
            .iter()
            .map(|p| key_value(p).map(|(k, v)| (k, v.to_string())))
            .collect::<Option<_>>()?
    } else if !permissions.inline.is_empty() {
        return match unquoted(permissions.inline) {
            _ if !permissions.children.is_empty() => None,
            "read-all" => Some(Vec::new()),
            "write-all" => Some(vec!["write-all"]),
            _ => None,
        };
    } else {
        if permissions.children.is_empty() {
            return None;
        }
        entries(permissions.children)?
            .into_iter()
            .map(|e| e.children.is_empty().then(|| (e.key, e.inline.to_string())))
            .collect::<Option<_>>()?
    };
    let mut grants = Vec::new();
    for (key, value) in pairs {
        match (key.as_str(), unquoted(&value)) {
            ("pull-requests", "write") => grants.push("pull-requests: write"),
            ("contents", "write") => grants.push("contents: write"),
            // With it a workflow can start a `workflow_dispatch` one that writes contents.
            ("actions", "write") => grants.push("actions: write"),
            (_, "read" | "write" | "none") => {}
            _ => return None,
        }
    }
    Some(grants)
}

fn integration_branch(
    cfg: &BuildConfig,
    path: &str,
    answer: Result<Value, GhError>,
    r: &mut Report,
) {
    let name = "integration branch";
    let branch = &cfg.integration_branch;
    match answer {
        Ok(_) => r.pass(name, branch),
        Err(e) if e.status == Some(404) => r.warn(
            name,
            &format!(
                "{branch} does not exist yet: run will create it from {}.",
                cfg.base_branch
            ),
        ),
        Err(e) => r.fail(name, &read_failed(path, &e)),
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
fn squash_merges(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    repo: &str,
    repository: &Result<Value, String>,
    r: &mut Report,
) {
    let name = "squash merges";
    let why = "the gate merges with a squash a pull request whose own commits change and put back a \
               protected path or a link that leads outside the project, and stops the run when \
               GitHub refuses";
    let mut found = Found::default();
    match repository {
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
        Err(e) => found.fails.push(e.clone()),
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

/// Rules on an area branch that would stop the sessions' own pushes (#96).
const STOPS_PUSHES: [&str; 4] = [
    "pull_request",
    "required_status_checks",
    "update",
    "creation",
];

/// `area branches` (0.3.0, #96): for the branch of each area `still` to build, the rules GitHub
/// applies to it (`rules/branches/<branch>`), each counted only when its ruleset, read on its own,
/// is active. A `✗` without an active `non_fast_forward` that no one may bypass (#117), or with a rule that stops the sessions' own pushes; a `!` with `deletion` (GitHub
/// then keeps each merged area's branch), or when this token cannot see who may bypass. The same
/// finding on several branches is one line naming them all. `run` does not check it.
pub fn area_branches(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    still: &Result<Vec<String>, String>,
    r: &mut Report,
) {
    let name = "area branches";
    let areas = match still {
        Ok(a) => a,
        Err(why) => return r.fail(name, why),
    };
    if areas.is_empty() {
        return r.pass(name, "every area is built: nothing to check");
    }
    let repo = format!("repos/{}", cfg.repository);
    let owner = &cfg.gate.owner;
    let pattern = area_branches_pattern(&cfg.areas.branch);
    let add = format!(
        "Add a branch ruleset on {} for {pattern}, enforcement active, with no one in its bypass \
         list, that blocks force pushes and nothing else (Settings, Rules, Rulesets)",
        cfg.repository
    );
    let mut rulesets: BTreeMap<u64, Result<Value, String>> = BTreeMap::new();
    let mut found = Found::default();
    // (a failure, the finding, the branches it was found on), in the order first found.
    let mut by_finding: Vec<(bool, String, Vec<String>)> = Vec::new();
    for area in areas {
        let branch = area_branch(cfg, area);
        let path = format!("{repo}/rules/branches/{}", enc(&branch));
        let findings = match branch_findings(gh, &repo, &path, &mut rulesets) {
            Ok(f) => f,
            Err(e) => {
                found.fails.push(e);
                continue;
            }
        };
        for (fail, finding) in findings {
            let finding = match finding {
                Finding::NoBlock => {
                    format!(
                        "no active ruleset blocks force pushes (no non_fast_forward rule). {add}."
                    )
                }
                Finding::NotActive(id, enforcement) => format!(
                    "the non_fast_forward rule of ruleset {id} is not enforced (enforcement \
                     {enforcement}), so GitHub does not block force pushes there. Set ruleset \
                     {id}'s enforcement to active."
                ),
                Finding::Bypassed(id, who) => format!(
                    "ruleset {id}, which blocks force pushes there, may be bypassed by {}. \
                     {NO_BYPASS}.",
                    who.join(", ")
                ),
                Finding::Unseen(id) => format!(
                    "ruleset {id} blocks force pushes there, but doctor cannot see who may bypass \
                     it: this token's answer has no bypass_actors (only an admin sees them). As \
                     {owner}, check by hand that its bypass list is empty (Settings, Rules, \
                     Rulesets)."
                ),
                Finding::Stops(id, kind) => format!(
                    "ruleset {id}'s {kind} rule would stop the sessions' own pushes: the ruleset \
                     on {pattern} blocks force pushes and nothing else. Remove the rule, or keep \
                     its ruleset off the area branches."
                ),
                Finding::Deletion(id) => format!(
                    "ruleset {id}'s deletion rule applies: GitHub then keeps each merged area's \
                     branch, since it cannot delete it after the merge. Remove the deletion rule \
                     from the ruleset on {pattern}."
                ),
            };
            match by_finding
                .iter_mut()
                .find(|(f, text, _)| *f == fail && *text == finding)
            {
                Some((_, _, branches)) => branches.push(branch.clone()),
                None => by_finding.push((fail, finding, vec![branch.clone()])),
            }
        }
    }
    for (fail, finding, branches) in by_finding {
        let line = format!("{}: {finding}", branches.join(", "));
        if fail {
            found.fails.push(line);
        } else {
            found.warns.push(line);
        }
    }
    let n = areas.len();
    found.write(
        name,
        &format!("force pushes blocked on the {n} area branch(es) still to build ({pattern})"),
        r,
    );
}

/// What the rules on one area branch show.
enum Finding {
    NoBlock,
    NotActive(u64, String),
    Bypassed(u64, Vec<String>),
    Unseen(u64),
    Stops(u64, String),
    Deletion(u64),
}

/// The findings on one area branch, each with whether it is a failure; `Err` when a read fails or
/// an answer cannot be read. `rulesets` keeps each ruleset read once.
fn branch_findings(
    gh: &dyn Gh,
    repo: &str,
    path: &str,
    rulesets: &mut BTreeMap<u64, Result<Value, String>>,
) -> Result<Vec<(bool, Finding)>, String> {
    let rules = list(gh, path, None)?;
    // (the rule's type, its ruleset's id, that ruleset's enforcement)
    let mut seen: Vec<(String, u64, String)> = Vec::new();
    for rule in &rules {
        let Some(id) = rule.get("ruleset_id").and_then(Value::as_u64) else {
            return Err(misread(path, "each rule's ruleset_id"));
        };
        let Some(kind) = rule.get("type").and_then(Value::as_str) else {
            return Err(misread(path, "each rule's type"));
        };
        let rpath = format!("{repo}/rulesets/{id}");
        let detail = rulesets
            .entry(id)
            .or_insert_with(|| get(gh, &rpath))
            .clone()?;
        let Some(enforcement) = detail.get("enforcement").and_then(Value::as_str) else {
            return Err(misread(&rpath, "enforcement"));
        };
        seen.push((kind.to_string(), id, enforcement.to_string()));
    }
    let active = |(_, _, e): &&(String, u64, String)| e == "active";
    let mut findings = Vec::new();
    let blocking: Vec<u64> = seen
        .iter()
        .filter(active)
        .filter(|(k, _, _)| k == "non_fast_forward")
        .map(|(_, id, _)| *id)
        .collect();
    if blocking.is_empty() {
        match seen.iter().find(|(k, _, _)| k == "non_fast_forward") {
            Some((_, id, e)) => findings.push((true, Finding::NotActive(*id, e.clone()))),
            None => findings.push((true, Finding::NoBlock)),
        }
    } else {
        // Rulesets add up: one that no one may bypass is enough.
        let mut best: Option<(bool, Finding)> = None;
        for id in blocking {
            let rpath = format!("{repo}/rulesets/{id}");
            let detail = rulesets.get(&id).cloned().unwrap_or(Ok(Value::Null))?;
            match bypass_of(&detail, &rpath)? {
                Bypass::Nobody => {
                    best = None;
                    break;
                }
                // A fault seen wins over one not seen (R31); the first of each kind is kept.
                Bypass::Unseen => {
                    if best.is_none() {
                        best = Some((false, Finding::Unseen(id)));
                    }
                }
                Bypass::Others(who) => {
                    if !matches!(best, Some((true, _))) {
                        best = Some((true, Finding::Bypassed(id, who)));
                    }
                }
            }
        }
        findings.extend(best);
    }
    for (kind, id, _) in seen.iter().filter(active) {
        if STOPS_PUSHES.contains(&kind.as_str()) {
            findings.push((true, Finding::Stops(*id, kind.clone())));
        } else if kind == "deletion" {
            findings.push((false, Finding::Deletion(*id)));
        }
    }
    Ok(findings)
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

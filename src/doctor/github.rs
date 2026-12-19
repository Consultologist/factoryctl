//! The driver half's GitHub rows beyond `run`'s checks: approving reviews, repository and
//! environment secrets, interaction limits, workflow permissions, `checks: write`, the
//! integration branch, the labels and squash merges; after the rows of [`areas`](super::areas),
//! the area branches' ruleset (0.3.0, #96). Every call is a `GET`; a call that fails is a `✗` naming
//! the call and its status, never a pass.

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
    let owner_id = OwnerId::new(gh, owner);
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
                        let has = tags
                            .get_or_insert_with(|| tag_ruleset_on(gh, repo, &owner_id))
                            .clone();
                        match has {
                            Ok(TagRuleset::Kept) => {}
                            Ok(TagRuleset::Missing) => found.fails.push(held(format!(
                                "tag {rname}, but {name} has no active tag ruleset on all tags \
                                 (creation, update and deletion), so a tag a session made could \
                                 deploy"
                            ))),
                            Ok(TagRuleset::Bypassed(id, who)) => found.fails.push(held(format!(
                                "tag {rname}, but {name}'s tag ruleset {id} may be bypassed by \
                                 {}, so they could make a tag that deploys; only the repository \
                                 admin role and {owner} may bypass it",
                                who.join(", ")
                            ))),
                            Ok(TagRuleset::Unseen(id)) => found.warns.push(format!(
                                "environment {e} of {name} can be deployed from tag {rname}, kept \
                                 by tag ruleset {id}, but doctor cannot see who may bypass it: \
                                 this token's answer has no bypass_actors (only an admin sees \
                                 them). As {owner}, check by hand that it names no one but the repository \
                                 admin role and {owner} (Settings, Rules, Rulesets)."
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
    /// An active tag ruleset on all tags that no one but the admin role or the owner may bypass.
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
fn tag_ruleset_on(gh: &dyn Gh, repo: &str, owner: &OwnerId) -> Result<TagRuleset, String> {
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
        // Rulesets add up: one that no one else may bypass is enough.
        match bypass_of(&detail, &dpath, owner)? {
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

/// GitHub's id of the repository admin role among a ruleset's bypass actors (`RepositoryRole`).
/// *To verify* on GitHub (REST, "Rulesets", `bypass_actors`).
const ADMIN_ROLE: u64 = 5;

/// `[gate] owner`'s user id, read with `GET users/<owner>` once, when a bypass actor is a user.
struct OwnerId<'a> {
    gh: &'a dyn Gh,
    login: &'a str,
    id: std::cell::OnceCell<Result<u64, String>>,
}

impl<'a> OwnerId<'a> {
    fn new(gh: &'a dyn Gh, login: &'a str) -> Self {
        OwnerId {
            gh,
            login,
            id: std::cell::OnceCell::new(),
        }
    }

    fn get(&self) -> Result<u64, String> {
        self.id
            .get_or_init(|| {
                let path = format!("users/{}", enc(self.login));
                get(self.gh, &path)?
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| misread(&path, "id"))
            })
            .clone()
    }
}

/// Who may bypass a ruleset, from its own answer (R30, amended).
enum Bypass {
    /// No one, or only the repository admin role and the owner's own user.
    Nobody,
    /// The answer has no `bypass_actors`: GitHub shows them only to an admin.
    Unseen,
    /// Anyone else, each as `<actor_type> <actor_id>`.
    Others(Vec<String>),
}

/// Reads `bypass_actors` of the ruleset `detail`, answered to `GET call`. A list that is not one,
/// or an actor without a type or with an id that is not a number, is an `Err`, never a pass.
fn bypass_of(detail: &Value, call: &str, owner: &OwnerId) -> Result<Bypass, String> {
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
        let allowed = match (kind, id) {
            ("RepositoryRole", Some(ADMIN_ROLE)) => true,
            ("User", Some(id)) => id == owner.get()?,
            _ => false,
        };
        if !allowed {
            others.push(match id {
                Some(id) => format!("{kind} {id}"),
                None => kind.to_string(),
            });
        }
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

/// Rules on an area branch that would stop the sessions' own pushes (#96).
const STOPS_PUSHES: [&str; 4] = [
    "pull_request",
    "required_status_checks",
    "update",
    "creation",
];

/// `area branches` (0.3.0, #96): for the branch of each area `still` to build, the rules GitHub
/// applies to it (`rules/branches/<branch>`), each counted only when its ruleset, read on its own,
/// is active. A `✗` without an active `non_fast_forward` that no one but the admin role or the owner
/// may bypass, or with a rule that stops the sessions' own pushes; a `!` with `deletion` (GitHub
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
        "Add a branch ruleset on {} for {pattern}, enforcement active, which no one but the \
         repository admin role or {owner} may bypass, that blocks force pushes and nothing else \
         (Settings, Rules, Rulesets)",
        cfg.repository
    );
    let owner_id = OwnerId::new(gh, owner);
    let mut rulesets: BTreeMap<u64, Result<Value, String>> = BTreeMap::new();
    let mut found = Found::default();
    // (a failure, the finding, the branches it was found on), in the order first found.
    let mut by_finding: Vec<(bool, String, Vec<String>)> = Vec::new();
    for area in areas {
        let branch = area_branch(cfg, area);
        let path = format!("{repo}/rules/branches/{}", enc(&branch));
        let findings = match branch_findings(gh, &repo, &path, &mut rulesets, &owner_id) {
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
                    "ruleset {id}, which blocks force pushes there, may be bypassed by {}: only \
                     the repository admin role and {owner} may bypass it. Remove the others from \
                     its bypass list.",
                    who.join(", ")
                ),
                Finding::Unseen(id) => format!(
                    "ruleset {id} blocks force pushes there, but doctor cannot see who may bypass \
                     it: this token's answer has no bypass_actors (only an admin sees them). As \
                     {owner}, check by hand that it names no one but the repository admin role \
                     and {owner} (Settings, Rules, Rulesets)."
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
    owner: &OwnerId,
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
        // Rulesets add up: one that no one else may bypass is enough.
        let mut best: Option<(bool, Finding)> = None;
        for id in blocking {
            let rpath = format!("{repo}/rulesets/{id}");
            let detail = rulesets.get(&id).cloned().unwrap_or(Ok(Value::Null))?;
            match bypass_of(&detail, &rpath, owner)? {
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

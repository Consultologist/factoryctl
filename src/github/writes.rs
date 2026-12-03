//! The driver's GitHub writes: labels, the integration branch, marking an area built, and the
//! account a token belongs to. Each is a REST call through `gh api`.

use serde_json::Value;

use super::area::{err, repo, str_of};
use super::{Gh, GhError, Method, enc, get_all};
use crate::config::BuildConfig;
use crate::gate::run::Clock;

/// How many times the built label is tried (it is idempotent), a minute apart.
const LABEL_TRIES: u32 = 3;

/// Creates the labels of `cfg.labels` that the repository lacks, in the order area, parent,
/// built, needs_decision (GitHub treats label names case-insensitively). Returns the names
/// created, in that order.
pub fn ensure_labels(gh: &dyn Gh, cfg: &BuildConfig) -> Result<Vec<String>, GhError> {
    let path = format!("{}/labels", repo(cfg));
    let existing = get_all(gh, &path, None)?;
    let mut have = Vec::new();
    for l in &existing {
        have.push(str_of(l, "name", "a label")?.to_string());
    }
    let wanted = [
        &cfg.labels.area,
        &cfg.labels.parent,
        &cfg.labels.built,
        &cfg.labels.needs_decision,
    ];
    let mut created: Vec<String> = Vec::new();
    for name in wanted {
        if have
            .iter()
            .chain(created.iter())
            .any(|h| h.eq_ignore_ascii_case(name))
        {
            continue;
        }
        gh.call(
            Method::Post,
            &path,
            &[("name", name.as_str()), ("color", "ededed")],
        )?;
        created.push(name.clone());
    }
    Ok(created)
}

/// The sha a branch points at. `Ok(None)` only for a 404.
pub(crate) fn branch_sha(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    branch: &str,
) -> Result<Option<String>, GhError> {
    let encoded: Vec<String> = branch.split('/').map(enc).collect();
    let path = format!("{}/git/ref/heads/{}", repo(cfg), encoded.join("/"));
    match gh.call(Method::Get, &path, &[]) {
        Ok(v) => {
            let obj = v
                .get("object")
                .ok_or_else(|| err(format!("branch {branch}: no \"object\"")))?;
            Ok(Some(
                str_of(obj, "sha", &format!("branch {branch}"))?.to_string(),
            ))
        }
        Err(e) if e.status == Some(404) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Creates the integration branch from the base branch when it does not exist. `true` when
/// created. Only a 404 means "does not exist"; a missing base branch is an error.
pub fn ensure_integration_branch(gh: &dyn Gh, cfg: &BuildConfig) -> Result<bool, GhError> {
    if branch_sha(gh, cfg, &cfg.integration_branch)?.is_some() {
        return Ok(false);
    }
    let Some(sha) = branch_sha(gh, cfg, &cfg.base_branch)? else {
        return Err(err(format!(
            "the base branch {} does not exist",
            cfg.base_branch
        )));
    };
    let reference = format!("refs/heads/{}", cfg.integration_branch);
    gh.call(
        Method::Post,
        &format!("{}/git/refs", repo(cfg)),
        &[("ref", reference.as_str()), ("sha", sha.as_str())],
    )?;
    Ok(true)
}

/// Labels the area's issue as built, then comments
/// `Built: PR #<pr> merged as <merge_sha> (head <head_sha>).` The
/// label is tried up to three times, a minute apart (adding it again changes nothing); the
/// comment once, since a second try could post it twice: after a failure that is an outage, the
/// driver finishes it with [`mark_missing`] (0.2.0, Task 15, R3-9).
pub fn mark_built(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    issue: u64,
    pr: u64,
    merge_sha: &str,
    head_sha: &str,
) -> Result<(), GhError> {
    add_built_label(gh, clock, cfg, issue)?;
    let base = format!("{}/issues/{issue}", repo(cfg));
    let body = built_body(pr, merge_sha, head_sha);
    gh.call(
        Method::Post,
        &format!("{base}/comments"),
        &[("body", body.as_str())],
    )?;
    Ok(())
}

/// The "Built:" comment's body.
fn built_body(pr: u64, merge_sha: &str, head_sha: &str) -> String {
    format!("Built: PR #{pr} merged as {merge_sha} (head {head_sha}).")
}

/// The built label on issue `issue`, tried up to three times, a minute apart.
fn add_built_label(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    issue: u64,
) -> Result<(), GhError> {
    let base = format!("{}/issues/{issue}", repo(cfg));
    let mut tries = 1;
    while let Err(e) = gh.call(
        Method::Post,
        &format!("{base}/labels"),
        &[("labels[]", cfg.labels.built.as_str())],
    ) {
        if tries >= LABEL_TRIES {
            return Err(e);
        }
        clock.sleep(std::time::Duration::from_secs(60));
        // Interrupted during the wait: the last error, as if every try had failed.
        if clock.interrupted().is_some() {
            return Err(e);
        }
        tries += 1;
    }
    Ok(())
}

/// The marking finished after an outage (0.2.0, Task 15, R3-9): issue `issue`'s labels and
/// comments are read, and only what is missing is written: the built label (tried as
/// [`mark_built`] tries it), then the "Built:" comment, unless a comment with exactly its text is
/// there already. A comment is never posted again blindly.
pub fn mark_missing(
    gh: &dyn Gh,
    clock: &dyn Clock,
    cfg: &BuildConfig,
    issue: u64,
    pr: u64,
    merge_sha: &str,
    head_sha: &str,
) -> Result<(), GhError> {
    let base = format!("{}/issues/{issue}", repo(cfg));
    let v: Value = gh.call(Method::Get, &base, &[])?;
    if v.get("number").and_then(Value::as_u64) != Some(issue) {
        return Err(err(format!(
            "reading issue #{issue}: GitHub answered another issue"
        )));
    }
    let labels = v
        .get("labels")
        .and_then(Value::as_array)
        .ok_or_else(|| err(format!("issue #{issue}'s answer has no labels")))?;
    let labelled = labels.iter().any(|l| {
        l.get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n.eq_ignore_ascii_case(&cfg.labels.built))
    });
    if !labelled {
        add_built_label(gh, clock, cfg, issue)?;
    }
    let body = built_body(pr, merge_sha, head_sha);
    let comments = get_all(gh, &format!("{base}/comments"), None)?;
    let posted = comments
        .iter()
        .any(|c| c.get("body").and_then(Value::as_str) == Some(body.as_str()));
    if !posted {
        gh.call(
            Method::Post,
            &format!("{base}/comments"),
            &[("body", body.as_str())],
        )?;
    }
    Ok(())
}

/// The login of the account the token belongs to.
pub fn token_login(gh: &dyn Gh) -> Result<String, GhError> {
    let v: Value = gh.call(Method::Get, "user", &[])?;
    Ok(str_of(&v, "login", "the token's account")?.to_string())
}

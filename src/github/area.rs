//! Lookups for one build area: its issue, its pull requests, their files and check runs, and the
//! owner's comments. The gate decides from these, so an answer missing a field it needs is an
//! error, never a skipped entry.

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{Gh, GhError, Method, enc, get_all, get_pages, parse_time};
use crate::config::BuildConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaIssue {
    pub number: u64,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrRef {
    pub number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrDetail {
    pub number: u64,
    pub draft: bool,
    pub head_sha: String,
    pub labels: Vec<String>,
    pub changed_files: u64,
    pub base: String,
    pub head_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrFile {
    pub filename: String,
    pub previous_filename: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRun {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
}

/// The check runs on one commit, and how many GitHub says it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRuns {
    /// Every run the pages listed.
    pub runs: Vec<CheckRun>,
    /// The largest `total_count` of any page: the gate requires exactly this many distinct run ids,
    /// so a run created while the pages were read (a missing or repeated run) holds the merge.
    pub total: u64,
}

pub(crate) fn err(message: String) -> GhError {
    GhError {
        status: None,
        message,
    }
}

fn u64_of(v: &Value, key: &str, what: &str) -> Result<u64, GhError> {
    v.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| err(format!("{what}: no number \"{key}\"")))
}

pub(crate) fn str_of<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a str, GhError> {
    v.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| err(format!("{what}: no text \"{key}\"")))
}

/// Absent or null is `None`; present and not a string is an error.
fn opt_str(v: &Value, key: &str, what: &str) -> Result<Option<String>, GhError> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(err(format!("{what}: \"{key}\" is not text"))),
    }
}

fn labels_of(v: &Value, what: &str) -> Result<Vec<String>, GhError> {
    let list = v
        .get("labels")
        .and_then(Value::as_array)
        .ok_or_else(|| err(format!("{what}: no list \"labels\"")))?;
    list.iter()
        .map(|l| str_of(l, "name", &format!("{what}: a label")).map(str::to_string))
        .collect()
}

pub(crate) fn repo(cfg: &BuildConfig) -> String {
    format!("repos/{}", cfg.repository)
}

/// The area's branch: `[areas] branch` with `{area}` filled.
pub fn area_branch(cfg: &BuildConfig, area: &str) -> String {
    cfg.areas.branch.replace("{area}", area)
}

/// `<owner of the repository>:<area branch>`, percent-encoded for `head=`.
fn head_param(cfg: &BuildConfig, area: &str) -> Result<String, GhError> {
    let owner = match cfg.repository.split_once('/') {
        Some((o, n)) if !o.is_empty() && !n.is_empty() => o,
        _ => {
            return Err(err(format!(
                "repository \"{}\" is not owner/name",
                cfg.repository
            )));
        }
    };
    Ok(enc(&format!("{owner}:{}", area_branch(cfg, area))))
}

/// The area's issue: carries the area label, is not a pull request, and its title starts with the
/// title prefix. The lowest number wins if several match.
pub fn area_issue(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    area: &str,
) -> Result<Option<AreaIssue>, GhError> {
    let prefix = cfg.areas.issue_title_prefix.replace("{area}", area);
    let path = format!(
        "{}/issues?labels={}&state=all",
        repo(cfg),
        enc(&cfg.labels.area)
    );
    let mut best: Option<AreaIssue> = None;
    for item in get_all(gh, &path, None)? {
        if item.get("pull_request").is_some() {
            continue;
        }
        let title = str_of(&item, "title", "an issue")?;
        if !title.starts_with(&prefix) {
            continue;
        }
        let number = u64_of(&item, "number", "an issue")?;
        let labels = labels_of(&item, &format!("issue #{number}"))?;
        if best.as_ref().is_none_or(|b| number < b.number) {
            best = Some(AreaIssue { number, labels });
        }
    }
    Ok(best)
}

fn area_prs(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    area: &str,
    state: &str,
) -> Result<Vec<Value>, GhError> {
    let path = format!(
        "{}/pulls?state={state}&base={}&head={}",
        repo(cfg),
        enc(&cfg.integration_branch),
        head_param(cfg, area)?
    );
    get_all(gh, &path, None)
}

/// The area's open pull request into the integration branch. Several is an error.
pub fn area_pr(gh: &dyn Gh, cfg: &BuildConfig, area: &str) -> Result<Option<PrRef>, GhError> {
    let prs = area_prs(gh, cfg, area, "open")?;
    match prs.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(PrRef {
            number: u64_of(one, "number", "a pull request")?,
        })),
        _ => Err(err(format!(
            "several open PRs for {}",
            area_branch(cfg, area)
        ))),
    }
}

pub fn pr_detail(gh: &dyn Gh, cfg: &BuildConfig, number: u64) -> Result<PrDetail, GhError> {
    let what = format!("PR #{number}");
    let v = gh.call(Method::Get, &format!("{}/pulls/{number}", repo(cfg)), &[])?;
    let nested = |outer: &str, key: &str| -> Result<String, GhError> {
        let o = v
            .get(outer)
            .ok_or_else(|| err(format!("{what}: no \"{outer}\"")))?;
        str_of(o, key, &format!("{what}: {outer}")).map(str::to_string)
    };
    Ok(PrDetail {
        number: u64_of(&v, "number", &what)?,
        draft: v
            .get("draft")
            .and_then(Value::as_bool)
            .ok_or_else(|| err(format!("{what}: no \"draft\"")))?,
        head_sha: nested("head", "sha")?,
        head_ref: nested("head", "ref")?,
        base: nested("base", "ref")?,
        labels: labels_of(&v, &what)?,
        changed_files: u64_of(&v, "changed_files", &what)?,
    })
}

pub fn pr_files(gh: &dyn Gh, cfg: &BuildConfig, number: u64) -> Result<Vec<PrFile>, GhError> {
    get_all(gh, &format!("{}/pulls/{number}/files", repo(cfg)), None)?
        .iter()
        .map(|f| {
            Ok(PrFile {
                filename: str_of(f, "filename", "a PR file")?.to_string(),
                previous_filename: opt_str(f, "previous_filename", "a PR file")?,
            })
        })
        .collect()
}

/// Every check run on `sha` (GitHub's default, `filter=latest`), and its `total_count`, which
/// every page must carry.
pub fn check_runs(gh: &dyn Gh, cfg: &BuildConfig, sha: &str) -> Result<CheckRuns, GhError> {
    let mut total = 0;
    let listed = get_pages(
        gh,
        &format!("{}/commits/{}/check-runs", repo(cfg), enc(sha)),
        Some("check_runs"),
        |page| {
            total = total.max(u64_of(page, "total_count", "a page of check runs")?);
            Ok(())
        },
    )?;
    let runs = listed
        .iter()
        .map(|c| {
            Ok(CheckRun {
                id: u64_of(c, "id", "a check run")?,
                name: str_of(c, "name", "a check run")?.to_string(),
                status: str_of(c, "status", "a check run")?.to_string(),
                conclusion: opt_str(c, "conclusion", "a check run")?,
            })
        })
        .collect::<Result<_, GhError>>()?;
    Ok(CheckRuns { runs, total })
}

/// True if the owner commented or edited a comment on the issue after `since`. A comment whose
/// `user` is absent or null (a deleted account) is not the owner's.
pub fn owner_comment_since(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    issue: u64,
    since: OffsetDateTime,
) -> Result<bool, GhError> {
    let stamp = since
        .format(&Rfc3339)
        .map_err(|e| err(format!("cannot format {since}: {e}")))?;
    let path = format!(
        "{}/issues/{issue}/comments?since={}",
        repo(cfg),
        enc(&stamp)
    );
    let mut found = false;
    for c in get_all(gh, &path, None)? {
        // A deleted account's comment has a null user: not the owner. A user without a text
        // login is unreadable.
        let login = match c.get("user") {
            None | Some(Value::Null) => None,
            Some(u) => Some(str_of(u, "login", "a comment's user")?),
        };
        let updated = parse_time(str_of(&c, "updated_at", "a comment")?)?;
        let by_owner = login.is_some_and(|l| l.eq_ignore_ascii_case(&cfg.gate.owner));
        if by_owner && updated > since {
            found = true;
        }
    }
    Ok(found)
}

/// The number of the area's merged pull request into the integration branch (the lowest if
/// several), or `None`.
pub fn merged_area_pr(gh: &dyn Gh, cfg: &BuildConfig, area: &str) -> Result<Option<u64>, GhError> {
    let mut best: Option<u64> = None;
    for pr in area_prs(gh, cfg, area, "closed")? {
        let number = u64_of(&pr, "number", "a pull request")?;
        if pr.get("merged_at").is_some_and(|m| !m.is_null()) && best.is_none_or(|b| number < b) {
            best = Some(number);
        }
    }
    Ok(best)
}

/// The owner's comments on the issue, oldest first: `(created, updated, the first line of the
/// text)`. A comment whose `user` is absent or null (a deleted account) is not the owner's.
pub fn owner_comments(
    gh: &dyn Gh,
    cfg: &BuildConfig,
    issue: u64,
) -> Result<Vec<(OffsetDateTime, OffsetDateTime, String)>, GhError> {
    let path = format!("{}/issues/{issue}/comments", repo(cfg));
    let mut found = Vec::new();
    for c in get_all(gh, &path, None)? {
        let login = match c.get("user") {
            None | Some(Value::Null) => None,
            Some(u) => Some(str_of(u, "login", "a comment's user")?),
        };
        if !login.is_some_and(|l| l.eq_ignore_ascii_case(&cfg.gate.owner)) {
            continue;
        }
        let created = parse_time(str_of(&c, "created_at", "a comment")?)?;
        let updated = parse_time(str_of(&c, "updated_at", "a comment")?)?;
        let body = opt_str(&c, "body", "a comment")?.unwrap_or_default();
        let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        found.push((created, updated, first.trim().to_string()));
    }
    found.sort_by_key(|(created, _, _)| *created);
    Ok(found)
}

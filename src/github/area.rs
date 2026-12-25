//! Lookups for one build area: its issue, its pull requests, their files and check runs, and the
//! owner's comments. The gate decides from these, so an answer missing a field it needs is an
//! error, never a skipped entry.

use std::collections::BTreeMap;

use serde_json::Value;

use super::comments::Actor;
use super::{Gh, GhError, Method, enc, get_all, get_pages};
use crate::config::BuildConfig;
use crate::service::escape_into;

/// Whether `labels` holds `name`, ignoring ASCII case: GitHub's label names are
/// case-insensitive, so a hand-made `Needs-Decision` is the build's `needs-decision` (as
/// `ensure_labels` and `doctor`'s labels row read it). Every needs-decision check goes through
/// this one function (final review, item 2).
pub fn has_label(labels: &[String], name: &str) -> bool {
    labels.iter().any(|l| l.eq_ignore_ascii_case(name))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaIssue {
    pub number: u64,
    pub labels: Vec<String>,
    /// Open, not closed.
    pub open: bool,
    /// Who created it; `None` when GitHub names nobody.
    pub author: Option<Actor>,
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
        kind: crate::github::GhErrorKind::Other,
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

/// An issue's `user`. Missing, null, or without a text `login` and `type` is nobody, never an error:
/// nobody is never the owner, and an area must not be hidden by it.
fn author_of(issue: &Value) -> Option<Actor> {
    let user = issue.get("user")?;
    let text = |key: &str| user.get(key).and_then(Value::as_str).map(str::to_string);
    Some(Actor {
        login: text("login")?,
        kind: text("type")?,
    })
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

/// Every issue that is an area's: carries the area label, is not a pull request, and its title
/// starts with that area's title prefix; per area of the config, by number, open or closed.
/// More than one for an area is the owner's to settle (0.2.0, decision 17): nothing here picks one.
pub fn issues_by_area(
    gh: &dyn Gh,
    cfg: &BuildConfig,
) -> Result<BTreeMap<String, Vec<AreaIssue>>, GhError> {
    let path = format!(
        "{}/issues?labels={}&state=all",
        repo(cfg),
        enc(&cfg.labels.area)
    );
    let prefixes: Vec<(&String, String)> = cfg
        .areas
        .ids
        .iter()
        .map(|a| (a, cfg.areas.issue_title_prefix.replace("{area}", a)))
        .collect();
    let mut found: BTreeMap<String, Vec<AreaIssue>> = BTreeMap::new();
    for item in get_all(gh, &path, None)? {
        if item.get("pull_request").is_some() {
            continue;
        }
        let title = str_of(&item, "title", "an issue")?;
        let areas: Vec<&String> = prefixes
            .iter()
            .filter(|(_, p)| title.starts_with(p.as_str()))
            .map(|(a, _)| *a)
            .collect();
        if areas.is_empty() {
            continue;
        }
        let number = u64_of(&item, "number", "an issue")?;
        let labels = labels_of(&item, &format!("issue #{number}"))?;
        let open = match str_of(&item, "state", &format!("issue #{number}"))? {
            "open" => true,
            "closed" => false,
            other => return Err(err(format!("issue #{number}: unknown state \"{other}\""))),
        };
        let author = author_of(&item);
        for a in areas {
            found.entry(a.clone()).or_default().push(AreaIssue {
                number,
                labels: labels.clone(),
                open,
                author: author.clone(),
            });
        }
    }
    for list in found.values_mut() {
        list.sort_by_key(|i| i.number);
    }
    Ok(found)
}

/// Every issue of `area` ([`issues_by_area`]), by number.
pub fn area_issues(gh: &dyn Gh, cfg: &BuildConfig, area: &str) -> Result<Vec<AreaIssue>, GhError> {
    Ok(issues_by_area(gh, cfg)?.remove(area).unwrap_or_default())
}

/// Who created `issue`, for a message: the login, escaped, with the account's type unless it is a
/// `User`.
pub fn creator(issue: &AreaIssue) -> String {
    let Some(author) = &issue.author else {
        return "someone GitHub does not name".to_string();
    };
    let mut out = String::new();
    escape_into(&mut out, author.login.as_bytes(), usize::MAX);
    if author.kind != "User" {
        out.push_str(" (");
        escape_into(&mut out, author.kind.as_bytes(), usize::MAX);
        out.push(')');
    }
    out
}

/// `#a (created by x), #b (created by y)`, for a stop on several issues.
pub fn numbers_and_creators(issues: &[AreaIssue]) -> String {
    issues
        .iter()
        .map(|i| format!("#{} (created by {})", i.number, creator(i)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `issue #a, #b` for a stop naming several issues.
pub fn numbers(issues: &[AreaIssue]) -> String {
    issues
        .iter()
        .map(|i| format!("#{}", i.number))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The sha the area's branch points at on GitHub; `None` only when GitHub says it does not exist.
pub fn area_head(gh: &dyn Gh, cfg: &BuildConfig, area: &str) -> Result<Option<String>, GhError> {
    super::writes::branch_sha(gh, cfg, &area_branch(cfg, area))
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

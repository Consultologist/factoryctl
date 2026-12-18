//! What GitHub answers for the gate's check of a pull request's own commits (0.3.0, #100): the
//! integration branch's newest commit, the comparison of it with the head, which lists the commits
//! that are the pull request's own, and each commit's tree, read as the pins' trees are
//! ([`super::pins::tree`]).

use factoryctl::config::BuildConfig;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method};
use serde_json::{Value, json};

use super::pins::{INTEGRATION_HEAD, PIN_BASE, branch_at};

/// The comparison of the integration branch's newest commit ([`INTEGRATION_HEAD`]) with `head`,
/// page `page` of 100 commits.
pub fn compare_path(cfg: &BuildConfig, head: &str, page: u32) -> String {
    format!(
        "repos/{}/compare/{INTEGRATION_HEAD}...{head}?per_page=100&page={page}",
        cfg.repository
    )
}

/// The comparison of `newest`, the integration branch's newest commit, with `head` lists `commits`
/// on one page, as many as GitHub says there are.
pub fn listing(gh: &mut FakeGh, cfg: &BuildConfig, newest: &str, head: &str, commits: Vec<Value>) {
    let total = commits.len() as u64;
    gh.on(
        Method::Get,
        &format!(
            "repos/{}/compare/{newest}...{head}?per_page=100&page=1",
            cfg.repository
        ),
        page(total, commits),
    );
}

/// One listed commit: its id and its parents' ids.
pub fn listed(commit: &str, parents: &[&str]) -> Value {
    let parents: Vec<Value> = parents.iter().map(|p| json!({"sha": p})).collect();
    json!({"sha": commit, "parents": parents})
}

/// A page of the comparison: `total` commits in all, `commits` on this page.
pub fn page(total: u64, commits: Vec<Value>) -> Result<Value, GhError> {
    Ok(json!({"status": "ahead", "total_commits": total, "commits": commits}))
}

/// The integration branch is at [`INTEGRATION_HEAD`], and its comparison with `head` lists
/// `commits` on one page, as many as GitHub says there are.
pub fn commits(gh: &mut FakeGh, cfg: &BuildConfig, head: &str, commits: Vec<Value>) {
    branch_at(
        gh,
        &cfg.repository,
        &cfg.integration_branch,
        INTEGRATION_HEAD,
    );
    let total = commits.len() as u64;
    gh.on(
        Method::Get,
        &compare_path(cfg, head, 1),
        page(total, commits),
    );
}

/// One commit, `head` itself, whose parent is the merge base of the pins' scripts ([`PIN_BASE`]):
/// the trees are the pins' (`no_pins`, `trees`).
pub fn one_commit(gh: &mut FakeGh, cfg: &BuildConfig, head: &str) {
    commits(gh, cfg, head, vec![listed(head, &[PIN_BASE])]);
}

/// The reads of the comparison that lists the commits.
pub fn commit_list_reads(gh: &FakeGh, cfg: &BuildConfig) -> usize {
    let start = format!("repos/{}/compare/{INTEGRATION_HEAD}...", cfg.repository);
    gh.calls()
        .iter()
        .filter(|c| c.1.starts_with(&start) && c.1.contains("per_page=100"))
        .count()
}

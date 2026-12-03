//! Serde structs mirroring the TOML exactly. Unknown keys are refused.

use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Raw {
    pub format: u32,
    pub accounts: BTreeMap<String, RawAccount>,
    pub build: RawBuild,
    pub areas: RawAreas,
    pub labels: RawLabels,
    pub gate: RawGate,
    pub tamper: RawTamper,
    pub protected: RawProtected,
    pub guard: RawGuard,
    pub home: RawHome,
    pub sessions: RawSessions,
    pub content_repositories: BTreeMap<String, String>,
    pub notify: RawNotify,
    pub doctor: RawDoctor,
    pub paths: RawPaths,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawBuild {
    pub title: Option<String>,
    pub repository: String,
    pub checkout: String,
    pub worktrees: String,
    pub base_branch: String,
    pub integration_branch: Option<String>,
    pub runbook: String,
}

/// One entry of `[accounts]`: a role's user and its home.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawAccount {
    pub user: String,
    pub home: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawAreas {
    pub ids: Vec<String>,
    pub branch: Option<String>,
    pub issue_title_prefix: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawLabels {
    pub area: Option<String>,
    pub parent: Option<String>,
    pub built: Option<String>,
    pub needs_decision: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawGate {
    pub owner: String,
    pub session_account: String,
    pub required_checks: Vec<String>,
    pub accepted_conclusions: Vec<String>,
    pub merge_method: RawMergeMethod,
    pub check_minutes: u32,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum RawMergeMethod {
    Merge,
    Squash,
    Rebase,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawTamper {
    pub folder_links: RawFolderLinks,
    pub submodules: RawSubmodules,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
pub enum RawFolderLinks {
    InsideCheckout,
    Refuse,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "kebab-case")]
pub enum RawSubmodules {
    Refuse,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawProtected {
    pub extra: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawGuard {
    pub forbid_commands: Vec<String>,
    pub plugins: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawSessions {
    pub max_sessions: u32,
    pub wait_minutes: u32,
    pub limit_wait_hours: u32,
    pub claude_args: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawNotify {
    pub method: RawNotifyMethod,
    pub ntfy_topic: Option<String>,
    pub ntfy_server: Option<String>,
    pub silent_hours: Option<u32>,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum RawNotifyMethod {
    Ntfy,
    None,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawDoctor {
    pub checks: Vec<RawDoctorCheck>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawDoctorCheck {
    pub name: String,
    pub command: String,
    pub fix: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawPaths {
    pub state: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawHome {
    pub binds: Vec<String>,
    /// The credential ids a session loads, one `LoadCredential=` line each.
    pub credentials: Vec<String>,
    /// repository (`owner/name`) -> the host alias of its deploy key (`ssh-<alias>`).
    pub deploy_keys: BTreeMap<String, String>,
    /// `~/` target in the home -> absolute source.
    pub read_only_binds: BTreeMap<String, String>,
    /// The root-owned folder of Playwright's browsers, set as `PLAYWRIGHT_BROWSERS_PATH` in the
    /// session's unit; absent: the variable is not set.
    #[serde(default)]
    pub playwright_browsers_path: Option<String>,
}

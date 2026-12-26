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
    /// repository (`owner/name`) -> its checkout and its deploy key.
    pub content_repositories: BTreeMap<String, RawContentRepository>,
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
    /// The host alias of the repository's deploy key (`ssh-<alias>`).
    pub deploy_key: String,
    pub worktrees: String,
    pub base_branch: String,
    pub stop_on_base_change: bool,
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
    pub issues_by: RawAuthor,
    pub plans_by: RawAuthor,
    /// Required with `plans_by = "owner"`, refused with `"session"` (`validate::plans`).
    pub stop_on_plan_change: Option<bool>,
    /// As `stop_on_plan_change`: area -> its approved plan.
    pub plans: Option<BTreeMap<String, RawPlan>>,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum RawAuthor {
    Owner,
    Session,
}

/// One entry of `[areas.plans]`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawPlan {
    pub path: String,
    pub sha256: String,
    pub commit: Option<String>,
}

/// One entry of `[content_repositories]`.
#[derive(Debug, Deserialize)]
#[serde(
    deny_unknown_fields,
    expecting = "a table { checkout = \"/absolute/path\", deploy_key = \"<alias>\" }"
)]
pub struct RawContentRepository {
    pub checkout: String,
    /// The host alias of the repository's deploy key (`ssh-<alias>`).
    pub deploy_key: String,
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
    pub skills_refused: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawSessions {
    pub max_sessions: u32,
    pub wait_minutes: u32,
    pub limit_wait_hours: u32,
    pub claude_args: Vec<String>,
    pub stop_on_skill_choice: bool,
    /// Absent: the server's, from factoryctl's own settings.
    #[serde(default)]
    pub effort: Option<super::Effort>,
    /// The Claude Code version the sessions run (0.4.0, #86): required, no default. Its absence
    /// is refused by name before the parse ([`super::refuse_missing_claude_version`]).
    pub claude_version: String,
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
    /// `~/` target in the home -> absolute source.
    pub read_only_binds: BTreeMap<String, String>,
    /// The root-owned folder of Playwright's browsers, set as `PLAYWRIGHT_BROWSERS_PATH` in the
    /// session's unit; absent: the variable is not set.
    #[serde(default)]
    pub playwright_browsers_path: Option<String>,
}

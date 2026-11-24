//! A build's configuration: loaded from TOML, validated, paths resolved.

mod raw;
mod validate;

use raw::{Raw, RawFolderLinks, RawMergeMethod, RawNotifyMethod, RawSubmodules};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Where a user's home directory is. Tests use a fake; production uses the system.
pub trait HomeLookup {
    fn home(&self, user: &str) -> Option<PathBuf>;
}

/// The system's account database.
pub struct SystemHomes;

impl HomeLookup for SystemHomes {
    fn home(&self, user: &str) -> Option<PathBuf> {
        match nix::unistd::User::from_name(user) {
            Ok(Some(u)) => Some(u.dir),
            _ => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("{}: {message}", path.display())]
    Parse { path: PathBuf, message: String },
    #[error("{}: {problem}", path.display())]
    Invalid { path: PathBuf, problem: String },
    #[error(
        "\"{name}\" is not a valid build name: it must start with a letter or digit and hold only letters, digits, '.', '_' and '-'"
    )]
    BadName { name: String },
    #[error("no build configurations (*.toml) in {}", dir.display())]
    NoBuilds { dir: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildConfig {
    pub name: String,
    pub title: String,
    pub repository: String,
    pub build_user: String,
    pub driver_user: String,
    pub checkout: PathBuf,
    pub worktrees: PathBuf,
    pub base_branch: String,
    pub integration_branch: String,
    pub runbook: String,
    pub areas: Areas,
    pub labels: Labels,
    pub gate: Gate,
    pub tamper: TamperSettings,
    pub protected_extra: Vec<String>,
    pub forbid_commands: Vec<String>,
    pub sessions: Sessions,
    pub content_repositories: Vec<(String, PathBuf)>,
    pub notify: Notify,
    pub doctor_checks: Vec<DoctorCheck>,
    pub state: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Areas {
    pub ids: Vec<String>,
    /// `{area}` is still in it.
    pub branch: String,
    /// `{area}` is still in it.
    pub issue_title_prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labels {
    pub area: String,
    pub parent: String,
    pub built: String,
    pub needs_decision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    pub owner: String,
    pub required_checks: Vec<String>,
    pub accepted_conclusions: Vec<String>,
    pub merge_method: MergeMethod,
    pub check_minutes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeMethod {
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    /// The name GitHub's merge endpoint takes (`merge_method`).
    pub fn as_str(self) -> &'static str {
        match self {
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
            MergeMethod::Rebase => "rebase",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TamperSettings {
    pub folder_links: FolderLinks,
    pub submodules: Submodules,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderLinks {
    InsideCheckout,
    Refuse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submodules {
    Refuse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sessions {
    pub max_sessions: u32,
    pub wait_minutes: u32,
    pub claude_args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notify {
    None,
    Ntfy {
        topic: String,
        server: String,
        silent_hours: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorCheck {
    pub name: String,
    pub command: String,
    pub fix: String,
}

/// A build name is a file stem and a path part: `[A-Za-z0-9][A-Za-z0-9._-]*`.
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Read and validate `<dir>/<name>.toml`.
pub fn load_build(
    dir: &Path,
    name: &str,
    homes: &dyn HomeLookup,
) -> Result<BuildConfig, ConfigError> {
    if !valid_name(name) {
        return Err(ConfigError::BadName {
            name: name.to_string(),
        });
    }
    let path = dir.join(format!("{name}.toml"));
    let text = fs::read_to_string(&path).map_err(|source| ConfigError::Read {
        path: path.clone(),
        source,
    })?;
    let raw: Raw = toml::from_str(&text).map_err(|e| ConfigError::Parse {
        path: path.clone(),
        message: e.to_string(),
    })?;
    build(raw, name, homes).map_err(|problem| ConfigError::Invalid { path, problem })
}

/// Every `*.toml` in `dir`, sorted by name. Any error fails the whole load.
pub fn load_all(dir: &Path, homes: &dyn HomeLookup) -> Result<Vec<BuildConfig>, ConfigError> {
    let read_err = |source| ConfigError::Read {
        path: dir.to_path_buf(),
        source,
    };
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(read_err)? {
        let path = entry.map_err(read_err)?.path();
        if path.extension().is_some_and(|e| e == "toml") {
            match path.file_stem().and_then(|s| s.to_str()) {
                Some(stem) if valid_name(stem) => names.push(stem.to_string()),
                Some(stem) => {
                    return Err(ConfigError::Invalid {
                        path: path.clone(),
                        problem: format!(
                            "\"{stem}\" is not a valid build name (letters, digits, '.', '_', '-', starting with a letter or digit)"
                        ),
                    });
                }
                None => {
                    return Err(ConfigError::Invalid {
                        path,
                        problem: "the file name is not valid UTF-8, so the build cannot be named"
                            .to_string(),
                    });
                }
            }
        }
    }
    if names.is_empty() {
        return Err(ConfigError::NoBuilds {
            dir: dir.to_path_buf(),
        });
    }
    names.sort();
    names
        .iter()
        .map(|name| load_build(dir, name, homes))
        .collect()
}

fn build(raw: Raw, name: &str, homes: &dyn HomeLookup) -> Result<BuildConfig, String> {
    let sub = |s: &str| s.replace("{build}", name);
    let integration_branch = sub(raw
        .build
        .integration_branch
        .as_deref()
        .unwrap_or("{build}-build"));
    let area_branch = sub(raw.areas.branch.as_deref().unwrap_or("{build}-area-{area}"));

    validate::all(&raw, &integration_branch, &area_branch)?;

    let home_of = |user: &str| {
        homes
            .home(user)
            .ok_or_else(|| format!("no home directory for user \"{user}\""))
    };
    let build_home = home_of(&raw.build.build_user)?;
    let driver_home = home_of(&raw.build.driver_user)?;
    let build_path = |key: &str, p: &str| resolve(key, p, &build_home);

    let mut content_repositories = Vec::new();
    // BTreeMap iterates sorted by repository name.
    for (repo, p) in &raw.content_repositories {
        content_repositories.push((
            repo.clone(),
            build_path(&format!("content_repositories.\"{repo}\""), p)?,
        ));
    }

    let labels = &raw.labels;
    let default_label = |v: &Option<String>, d: &str| sub(v.as_deref().unwrap_or(d));
    let notify = match raw.notify.method {
        RawNotifyMethod::None => Notify::None,
        RawNotifyMethod::Ntfy => Notify::Ntfy {
            topic: raw.notify.ntfy_topic.clone().unwrap_or_default(),
            server: raw.notify.ntfy_server.clone().unwrap_or_default(),
            silent_hours: raw.notify.silent_hours.unwrap_or_default(),
        },
    };

    let checkout = build_path("build.checkout", &raw.build.checkout)?;
    let worktrees = build_path("build.worktrees", &raw.build.worktrees)?;
    not_nested(&checkout, &worktrees, &content_repositories)?;

    Ok(BuildConfig {
        name: name.to_string(),
        title: raw.build.title.clone().unwrap_or_else(|| name.to_string()),
        repository: raw.build.repository.clone(),
        build_user: raw.build.build_user.clone(),
        driver_user: raw.build.driver_user.clone(),
        checkout,
        worktrees,
        base_branch: raw.build.base_branch.clone(),
        integration_branch,
        runbook: raw.build.runbook.clone(),
        areas: Areas {
            ids: raw.areas.ids.clone(),
            branch: area_branch,
            issue_title_prefix: raw.areas.issue_title_prefix.clone(),
        },
        labels: Labels {
            area: default_label(&labels.area, "{build}-area"),
            parent: default_label(&labels.parent, "{build}-build-parent"),
            built: default_label(&labels.built, "{build}-built"),
            needs_decision: sub(&labels.needs_decision),
        },
        gate: Gate {
            owner: raw.gate.owner.clone(),
            required_checks: raw.gate.required_checks.clone(),
            accepted_conclusions: raw.gate.accepted_conclusions.clone(),
            merge_method: match raw.gate.merge_method {
                RawMergeMethod::Merge => MergeMethod::Merge,
                RawMergeMethod::Squash => MergeMethod::Squash,
                RawMergeMethod::Rebase => MergeMethod::Rebase,
            },
            check_minutes: raw.gate.check_minutes,
        },
        tamper: TamperSettings {
            folder_links: match raw.tamper.folder_links {
                RawFolderLinks::InsideCheckout => FolderLinks::InsideCheckout,
                RawFolderLinks::Refuse => FolderLinks::Refuse,
            },
            submodules: match raw.tamper.submodules {
                RawSubmodules::Refuse => Submodules::Refuse,
            },
        },
        protected_extra: raw.protected.extra.clone(),
        forbid_commands: raw.guard.forbid_commands.clone(),
        sessions: Sessions {
            max_sessions: raw.sessions.max_sessions,
            wait_minutes: raw.sessions.wait_minutes,
            claude_args: raw.sessions.claude_args.clone(),
        },
        content_repositories,
        notify,
        doctor_checks: raw
            .doctor
            .checks
            .iter()
            .map(|c| DoctorCheck {
                name: c.name.clone(),
                command: c.command.clone(),
                fix: c.fix.clone(),
            })
            .collect(),
        state: resolve("paths.state", &raw.paths.state, &driver_home)?,
    })
}

/// Resolve `~/…` against `home`; an absolute path stays; anything else is invalid.
fn resolve(key: &str, value: &str, home: &Path) -> Result<PathBuf, String> {
    if let Some(rest) = value.strip_prefix("~/") {
        Ok(home.join(rest))
    } else if value.starts_with('/') {
        Ok(PathBuf::from(value))
    } else {
        Err(format!(
            "{key} must be an absolute path or start with ~/, got \"{value}\""
        ))
    }
}

/// Drop `.` and apply `..` lexically.
fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// The checkout, the worktrees folder and each content repository's checkout must
/// not be equal to or inside one another: the guard matches a path against the
/// most specific root, so nesting would let one root hide another.
fn not_nested(
    checkout: &Path,
    worktrees: &Path,
    content: &[(String, PathBuf)],
) -> Result<(), String> {
    let mut all: Vec<(String, PathBuf)> = vec![
        ("build.checkout".to_string(), clean(checkout)),
        ("build.worktrees".to_string(), clean(worktrees)),
    ];
    all.extend(
        content
            .iter()
            .map(|(r, p)| (format!("content_repositories.\"{r}\""), clean(p))),
    );
    for (i, (ka, a)) in all.iter().enumerate() {
        for (kb, b) in &all[i + 1..] {
            if a.starts_with(b) || b.starts_with(a) {
                return Err(format!(
                    "{ka} and {kb} are nested (equal or one inside the other); they must be separate folders"
                ));
            }
        }
    }
    Ok(())
}

//! A build's configuration: loaded from TOML, validated, paths resolved.

mod raw;
pub mod tool;
pub mod validate;

pub use validate::{
    check_area_id, check_claude_arg, check_content_repository, check_deploy_key,
    check_integration_differs, check_plan, check_skill, check_skills, content_key, valid_user_name,
};

use raw::{Raw, RawAuthor, RawFolderLinks, RawMergeMethod, RawNotifyMethod, RawSubmodules};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Where a user's home directory is. Tests use a fake; production uses the system. The config
/// loader reads no account: this is for the commands that check the declared accounts
/// ([`check_accounts`]) and the guard.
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

/// The declared accounts against the system's: the build account and the driver account exist
/// and each home is the declared one. `Err` names the first problem.
pub fn check_accounts(cfg: &BuildConfig, homes: &dyn HomeLookup) -> Result<(), String> {
    for (role, user, declared) in [
        ("build", &cfg.build_user, &cfg.build_home),
        ("driver", &cfg.driver_user, &cfg.driver_home),
    ] {
        match homes.home(user) {
            // The keys, never the names or the homes (final review I1).
            None => {
                return Err(format!(
                    "the {role} account, accounts.{role}.user, does not exist: run sudo \
                     factoryctl init accounts {}",
                    cfg.name
                ));
            }
            Some(actual) if clean(&actual) != clean(declared) => {
                // The system's home is not the file's, so it may be shown.
                return Err(format!(
                    "accounts.{role}.home is not the home the system gives the {role} account \
                     (accounts.{role}.user), which is {}",
                    actual.display()
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// Where the root-owned template of a session's home lives: `<root>/<build>`.
pub const TEMPLATES_ROOT: &str = "/etc/factoryctl/templates";
/// The group whose members may start sessions through a build's socket.
pub const DRIVERS_GROUP: &str = "factoryctl-drivers";
/// The mode of the credentials folders (`<root>`, `<root>/<build>`, `<root>/<build>/ssh`): root's,
/// group `factoryctl-drivers`. The driver user opens a file by its name, never lists a folder
/// (D10, 2026-11-26). The files stay `0600` root's.
pub const CREDENTIALS_MODE: u32 = 0o710;
/// Where the root-only credentials live: `<root>/<build>`.
pub const CREDENTIALS_ROOT: &str = "/etc/factoryctl/credentials";
/// The folders holding factoryctl's configuration and Claude Code's managed settings: a build
/// home, a bind or a read-only bind target that is, holds or is inside one is refused, since a
/// session must never cover or reach them.
pub const SETTINGS_FOLDERS: &[&str] = &["/etc/factoryctl", crate::session_settings::SESSION_DIR];
/// What the session's unit hides or makes its own, with the settings folders: a read-only bind's
/// source that is `/`, or is, holds or is inside one of these, would bring it back (R2-3).
pub const HIDDEN_FROM_SESSIONS: &[&str] = &[
    "/run",
    "/var/run",
    "/proc",
    "/sys",
    "/dev",
    "/tmp",
    "/etc/factoryctl",
    crate::session_settings::SESSION_DIR,
];

/// Whether the cleaned paths `a` and `b` are equal or one holds the other.
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// The first of `folders` that `p` (cleaned) is, holds or is inside.
fn overlapped<'a>(p: &Path, folders: &[&'a str]) -> Option<&'a str> {
    folders.iter().copied().find(|f| overlaps(p, Path::new(f)))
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
        "\"{name}\" is not a valid build name. Use letters, digits and ._-, not starting with . _ or -."
    )]
    BadName { name: String },
    #[error("no build configurations (*.toml) in {}", dir.display())]
    NoBuilds { dir: PathBuf },
    /// Another installed build's config cannot be read, or clashes with this build's (0.4.0,
    /// choices 2, 8 and 9, #80, #85): the text names the file, and is the one every caller
    /// shows (`run`, the root step, the wrapper, `doctor` and `init`).
    #[error("{message}")]
    BuildsClash { message: String },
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
    /// Whether the run stops when a protected file changed on the base branch
    /// (`[build] stop_on_base_change`).
    pub stop_on_base_change: bool,
    pub runbook: String,
    pub areas: Areas,
    pub labels: Labels,
    pub gate: Gate,
    pub tamper: TamperSettings,
    pub protected_extra: Vec<String>,
    pub forbid_commands: Vec<String>,
    /// The Claude Code plugins the runbook uses, each `<plugin>@<marketplace>`.
    pub plugins: Vec<String>,
    /// The skills a session may not use, each `<plugin>:<skill>`, `<folder>/<folder>:<skill>` or
    /// `<skill>`.
    pub skills_refused: Vec<String>,
    pub home: Home,
    /// The build user's home, as `[accounts]` declares it (not looked up).
    pub build_home: PathBuf,
    /// The driver user's home, as `[accounts]` declares it (not looked up).
    pub driver_home: PathBuf,
    pub sessions: Sessions,
    pub content_repositories: Vec<(String, PathBuf)>,
    pub notify: Notify,
    pub doctor_checks: Vec<DoctorCheck>,
    pub state: PathBuf,
}

/// One repository's deploy key: its SSH host alias and the checkout that uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployKey {
    pub repository: String,
    pub alias: String,
    pub checkout: String,
}

/// The build's deploy keys, each with its repository's checkout: `[build] repository` first,
/// then the content repositories in the config's order.
pub fn deploy_keys(cfg: &BuildConfig) -> Vec<DeployKey> {
    let checkout_of = |repo: &str| -> String {
        let path = if repo == cfg.repository {
            Some(&cfg.checkout)
        } else {
            cfg.content_repositories
                .iter()
                .find(|(r, _)| r == repo)
                .map(|(_, p)| p)
        };
        path.map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    cfg.home
        .deploy_keys
        .iter()
        .map(|(repository, alias)| DeployKey {
            repository: repository.clone(),
            alias: alias.clone(),
            checkout: checkout_of(repository),
        })
        .collect()
}

/// What a session's home keeps: everything else in it is thrown away with the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    /// Folders directly in the build user's home that persist, cleaned and absolute.
    pub binds: Vec<PathBuf>,
    /// (target directly in the home, absolute root-owned source), bound read-only.
    pub read_only_binds: Vec<(PathBuf, PathBuf)>,
    /// The credential ids a session loads, worked out: [`CREDENTIAL_IDS`], then `ssh-<alias>` for
    /// each of `deploy_keys`, in its order.
    pub credentials: Vec<String>,
    /// (repository, host alias) of each deploy key, in the build's order: `[build] repository`
    /// first, then the content repositories' by name. The key's credential is `ssh-<alias>`.
    pub deploy_keys: Vec<(String, String)>,
    /// The root-owned folder of Playwright's browsers (absolute, clean, outside the build user's
    /// home), set as `PLAYWRIGHT_BROWSERS_PATH` in the session's unit; `None`: not set at all
    /// (owner, 2026-12-02: it left the template's `env`).
    pub playwright_browsers_path: Option<PathBuf>,
}

/// The template of the build `build` under the templates' parent `root`: `<root>/<build>`. The one
/// place the path is made, for [`BuildConfig::template_dir`] (with [`TEMPLATES_ROOT`]) and the
/// root step (with the root it is given).
pub fn template_dir_in(root: &Path, build: &str) -> PathBuf {
    root.join(build)
}

impl BuildConfig {
    /// `/etc/factoryctl/templates/<name>`: the root-owned template the home is filled from.
    pub fn template_dir(&self) -> PathBuf {
        template_dir_in(Path::new(TEMPLATES_ROOT), &self.name)
    }

    /// `/etc/factoryctl/credentials/<name>`: the root-only credentials.
    pub fn credentials_dir(&self) -> PathBuf {
        Path::new(CREDENTIALS_ROOT).join(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Areas {
    pub ids: Vec<String>,
    /// `{area}` is still in it.
    pub branch: String,
    /// `{area}` is still in it.
    pub issue_title_prefix: String,
    /// Who files the areas' issues.
    pub issues_by: Author,
    /// Who writes the areas' plans, with what goes with it.
    pub plans: Plans,
}

/// Who does a piece of the build's work: the owner, or the area's session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Author {
    Owner,
    Session,
}

/// The plan the owner approved for an area (an entry of `[areas.plans]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedPlan {
    /// The file, relative to the repository's root.
    pub path: String,
    /// The file's SHA-256, 64 lower-case hex digits.
    pub sha256: String,
    /// The commit it was approved at, 40 lower-case hex digits.
    pub commit: Option<String>,
}

/// `[areas] plans_by`, with the settings that only go with the owner's plans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plans {
    BySession,
    ByOwner {
        /// Whether the run stops when a plan is replaced after its area started
        /// (`stop_on_plan_change`).
        stop_on_change: bool,
        /// Area -> its plan. An area may have none yet.
        approved: BTreeMap<String, ApprovedPlan>,
    },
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
    /// The GitHub account of the sessions' token (`[gate] session_account`): a receipt counts
    /// only when this account posted it. Never the owner's.
    pub session_account: String,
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
    /// The most one area may wait on usage limits, outages and sign-in retries, in all, across
    /// every run (0.2.0, Task 11): 1 to 720.
    pub limit_wait_hours: u32,
    pub claude_args: Vec<String>,
    /// Whether a session records a block when a skill asks for a choice that nothing answers,
    /// rather than take the skill's recommended one.
    pub stop_on_skill_choice: bool,
    /// The sessions' effort level (#123); `None`: the server's, [`effort_in_force`].
    pub effort: Option<Effort>,
    /// The Claude Code version the sessions run (0.4.0, #86): one of the tested versions, as
    /// `claude --version` prints it. The session unit binds its program
    /// ([`crate::claude_version::claude_program`]) over `/usr/bin/claude`.
    pub claude_version: String,
}

/// A session's effort level, as `claude --effort` takes it (2.1.330's `--help`,
/// reference/claude-code-notes.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl Effort {
    /// The levels' words, lowest first.
    pub const WORDS: [&'static str; 5] = ["low", "medium", "high", "xhigh", "max"];

    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Xhigh => "xhigh",
            Effort::Max => "max",
        }
    }
}

/// Which file the level in force came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffortFrom {
    /// The build's config.
    Build,
    /// factoryctl's own settings, the same for every build.
    Server,
}

/// The level and where it came from, as the session's log, `session started` and `doctor` say it.
pub fn effort_text(level: Effort, from: EffortFrom) -> String {
    let from = match from {
        EffortFrom::Build => "the build's config",
        EffortFrom::Server => "the server's settings",
    };
    format!("effort {} ({from})", level.as_str())
}

/// The effort level of `build`'s sessions: the build's own, else the server's. With neither set
/// there is none (no value is filled in): the problem, naming both keys.
pub fn effort_in_force(
    build: &BuildConfig,
    tool: &tool::ToolConfig,
) -> Result<(Effort, EffortFrom), String> {
    match (build.sessions.effort, tool.sessions_effort) {
        (Some(level), _) => Ok((level, EffortFrom::Build)),
        (None, Some(level)) => Ok((level, EffortFrom::Server)),
        (None, None) => Err(format!(
            "No effort level is set: set [sessions] effort in the build's config, or [sessions] \
             effort in {} ({}).",
            tool::TOOL_CONFIG,
            tool::INIT_TOOL
        )),
    }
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

/// The credentials a session's unit may load besides `ssh-<host alias>`: the kinds the wrapper
/// knows (`factoryctl session` refuses any other).
pub const CREDENTIAL_IDS: [&str; 3] = ["claude-token", "gh-token", "signing-key"];

/// The names ssh reads in `~/.ssh` by name (its default identities, its settings, its known hosts, what `sshd` would
/// read): never a host alias, since the key would be written over or beside them.
pub const RESERVED_SSH_ALIASES: [&str; 13] = [
    "id_rsa",
    "id_ecdsa",
    "id_ecdsa_sk",
    "id_ed25519",
    "id_ed25519_sk",
    "id_dsa",
    "config",
    "known_hosts",
    "known_hosts2",
    "authorized_keys",
    "authorized_keys2",
    "rc",
    "environment",
];

/// A credential id, as the unit's `LoadCredential=` names it and the wrapper finds it: one of
/// [`CREDENTIAL_IDS`], or `ssh-<alias>`, the alias `[A-Za-z0-9._-]+`, not starting with `.`, not
/// one of [`RESERVED_SSH_ALIASES`], the id at most 255 characters. The one check of the unit and
/// of the wrapper.
pub fn valid_credential_id(id: &str) -> bool {
    if CREDENTIAL_IDS.contains(&id) {
        return true;
    }
    id.len() <= 255
        && id.strip_prefix("ssh-").is_some_and(|alias| {
            !alias.is_empty()
                && !alias.starts_with('.')
                && alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                && !RESERVED_SSH_ALIASES.contains(&alias)
        })
}

/// A plugin as `[guard] plugins` names it: `<plugin>@<marketplace>`, both parts non-empty, ASCII
/// letters, digits and `._-` only.
pub fn valid_plugin(s: &str) -> bool {
    let part_ok = |p: &str| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    let mut parts = s.split('@');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(a), Some(b), None) if part_ok(a) && part_ok(b)
    )
}

/// Read and validate `<dir>/<name>.toml`.
pub fn load_build(dir: &Path, name: &str) -> Result<BuildConfig, ConfigError> {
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
    parse_build(name, &text, &path)
}

/// Validate a build's config text. `shown` is the path named in errors. [`load_build`] is the
/// file read plus this, so the two cannot differ.
pub fn parse_build(name: &str, text: &str, shown: &Path) -> Result<BuildConfig, ConfigError> {
    if !valid_name(name) {
        return Err(ConfigError::BadName {
            name: name.to_string(),
        });
    }
    let path = shown.to_path_buf();
    refuse_old_format(text)
        .and_then(|()| refuse_old_user_keys(text))
        .and_then(|()| refuse_old_home_keys(text))
        .and_then(|()| refuse_missing_claude_version(text))
        .map_err(|problem| ConfigError::Invalid {
            path: path.clone(),
            problem,
        })?;
    let raw: Raw = toml::from_str(text).map_err(|e| ConfigError::Parse {
        path: path.clone(),
        message: parse_error(text, &e, BUILD_KEYS),
    })?;
    build(raw, name).map_err(|problem| ConfigError::Invalid { path, problem })
}

/// The keys of a build config (every table's and field's name, factoryctl's own words), which a
/// parse error may name ([`parse_error`]).
const BUILD_KEYS: &[&str] = &[
    "format",
    "accounts",
    "build",
    "areas",
    "labels",
    "gate",
    "tamper",
    "protected",
    "guard",
    "home",
    "sessions",
    "content_repositories",
    "notify",
    "doctor",
    "paths",
    "user",
    "title",
    "repository",
    "checkout",
    "deploy_key",
    "worktrees",
    "base_branch",
    "stop_on_base_change",
    "integration_branch",
    "runbook",
    "ids",
    "branch",
    "issue_title_prefix",
    "issues_by",
    "plans_by",
    "stop_on_plan_change",
    "plans",
    "path",
    "sha256",
    "commit",
    "area",
    "parent",
    "built",
    "needs_decision",
    "owner",
    "session_account",
    "required_checks",
    "accepted_conclusions",
    "merge_method",
    "check_minutes",
    "folder_links",
    "submodules",
    "extra",
    "forbid_commands",
    "plugins",
    "skills_refused",
    "max_sessions",
    "wait_minutes",
    "limit_wait_hours",
    "claude_args",
    "effort",
    "claude_version",
    "stop_on_skill_choice",
    "method",
    "ntfy_topic",
    "ntfy_server",
    "silent_hours",
    "checks",
    "name",
    "command",
    "fix",
    "state",
    "binds",
    "read_only_binds",
    "playwright_browsers_path",
];

/// A parse error in words that carry nothing of the file (ruling R21; final review I1): the line
/// and column, and the kind of error. toml's own text quotes the line, and its messages name the
/// key or the value, so neither is used; where they are written (an event, `driver.log`, the root
/// step's refusal, the journal, `doctor`, `run`, the guard) a value that should not have been there
/// could be a secret. A key is named only when it is one of `keys`, the file's own keys (words of
/// factoryctl's, never of the file's): the key a wrong value was given to, or a missing one.
pub(crate) fn parse_error(text: &str, e: &toml::de::Error, keys: &[&str]) -> String {
    let message = e.message();
    let kind = if message.starts_with("invalid type") {
        "a value of the wrong type"
    } else if message.starts_with("invalid value")
        || message.starts_with("invalid length")
        || message.starts_with("unknown variant")
    {
        "a value that is not allowed"
    } else if message.starts_with("unknown field") {
        "an unknown key"
    } else if message.starts_with("missing field") {
        "a missing key"
    } else if message.contains("duplicate key") {
        "a key given twice"
    } else {
        "not valid TOML"
    };
    let before = e.span().and_then(|span| text.get(..span.start));
    let at = before
        .map(|before| {
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
            format!("line {line}, column {column}: ")
        })
        .unwrap_or_default();
    let known = |k: &str| keys.contains(&k);
    let key = if kind == "a missing key" {
        // toml names the missing field in backquotes: one of factoryctl's own keys.
        message
            .split('`')
            .nth(1)
            .filter(|k| known(k))
            .map(|k| format!(", {k}"))
    } else {
        // The key a wrong value was given to.
        before
            .and_then(|b| b.rsplit('\n').next())
            .and_then(|l| l.trim_end().strip_suffix('='))
            .map(str::trim)
            .filter(|k| known(k))
            .map(|k| format!(" for {k}"))
    }
    .unwrap_or_default();
    // What serde expected is factoryctl's own text (a type, its words, its keys), and serde writes
    // it last, after the value it got: the text after the last ", expected " is never the file's.
    let expected = matches!(
        kind,
        "a value of the wrong type" | "a value that is not allowed" | "an unknown key"
    )
    .then(|| message.rsplit_once(", expected "))
    .flatten()
    .map(|(_, e)| format!("; expected {}", e.trim_end()))
    .unwrap_or_default();
    format!(
        "{at}{kind}{key}{expected} (the line is not shown, so no value from the file is repeated)"
    )
}

/// The build configs in `dir`, as `(build, path)` sorted by name: every `*.toml`, nothing else
/// (a `.bak` file, a `README` and the like are not configs). A `*.toml` whose name is not a valid
/// build name (a hidden one among them) fails the listing. [`load_all`] and [`other_configs`]
/// (so [`load_with_others`]) count with this, so `list`, `run`, the root step, `doctor` and `init`
/// count the same files.
pub fn config_files(dir: &Path) -> Result<Vec<(String, PathBuf)>, ConfigError> {
    let read_err = |source| ConfigError::Read {
        path: dir.to_path_buf(),
        source,
    };
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).map_err(read_err)? {
        let path = entry.map_err(read_err)?.path();
        if path.extension().is_some_and(|e| e == "toml") {
            match path.file_stem().and_then(|s| s.to_str()) {
                Some(stem) if valid_name(stem) => names.push((stem.to_string(), path.clone())),
                Some(stem) => {
                    return Err(ConfigError::Invalid {
                        path: path.clone(),
                        problem: format!(
                            "\"{stem}\" is not a valid build name. Use letters, digits and ._-, not starting with . _ or -; rename the file."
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
    names.sort();
    Ok(names)
}

/// Every `*.toml` in `dir`, sorted by name. Any error fails the whole load.
pub fn load_all(dir: &Path) -> Result<Vec<BuildConfig>, ConfigError> {
    let names = config_files(dir)?;
    if names.is_empty() {
        return Err(ConfigError::NoBuilds {
            dir: dir.to_path_buf(),
        });
    }
    names
        .iter()
        .map(|(name, _)| load_build(dir, name))
        .collect()
}

/// The guard's read (0.4.0, choice 2): `<dir>/<build>.toml` alone. The folder is not listed and
/// no other file in it is opened, so another build's config, bad, new, unreadable or never
/// ending, never changes how a running session is judged. `build` must be a valid name.
pub fn load_own(dir: &Path, build: &str) -> Result<BuildConfig, ConfigError> {
    load_build(dir, build)
}

/// The configs in `dir` that are not `build`'s, by path ([`load_others`] loads them). A missing
/// folder holds none.
pub fn other_configs(dir: &Path, build: &str) -> Result<Vec<PathBuf>, ConfigError> {
    if matches!(fs::symlink_metadata(dir), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return Ok(Vec::new());
    }
    Ok(config_files(dir)?
        .into_iter()
        .filter(|(name, _)| name != build)
        .map(|(_, f)| f)
        .collect())
}

/// The configs in `dir` other than `build`'s, each loaded: what `run`, the root step, `doctor`
/// and `init accounts` check `build`'s against ([`check_builds_apart`]). A config that cannot be
/// read or is not valid fails the whole read, naming its file. A missing folder holds none.
pub fn load_others(dir: &Path, build: &str) -> Result<Vec<BuildConfig>, ConfigError> {
    other_configs(dir, build)?
        .iter()
        .filter_map(|f| f.file_stem().and_then(|s| s.to_str()).map(str::to_string))
        .map(|name| load_build(dir, &name))
        .collect()
}

/// `build`'s config and every other installed one, kept apart (0.4.0, choices 2 and 8, #80,
/// #85): what `run`, the root step, the wrapper, `doctor` and `init` read, so that any installed
/// build runs while the others stay installed. `build`'s own config failing is its own error;
/// another config that cannot be read or is not valid, or one that clashes with `build`'s by
/// what the configs show ([`check_builds_apart`] without the accounts), is
/// [`ConfigError::BuildsClash`], naming the file. The callers that can look up the accounts
/// check them as well.
pub fn load_with_others(
    dir: &Path,
    build: &str,
) -> Result<(BuildConfig, Vec<BuildConfig>), ConfigError> {
    let cfg = load_own(dir, build)?;
    let others = others_apart(dir, &cfg)?;
    Ok((cfg, others))
}

/// The other configs in `dir`, each loaded and kept apart from `cfg` by what the configs show
/// ([`load_with_others`]'s second half, for a caller that has read `cfg` its own way).
pub fn others_apart(dir: &Path, cfg: &BuildConfig) -> Result<Vec<BuildConfig>, ConfigError> {
    let others = load_others(dir, &cfg.name).map_err(|e| ConfigError::BuildsClash {
        message: other_unreadable(dir, &e),
    })?;
    check_builds_apart(cfg, &others, None)
        .map_err(|message| ConfigError::BuildsClash { message })?;
    Ok(others)
}

/// Another build's config that cannot be read (`e` names it): what to do, in the one wording
/// every caller shows.
pub fn other_unreadable(dir: &Path, e: &ConfigError) -> String {
    format!(
        "{e}: every build config in {} is read, to keep the builds apart, so no build runs \
         beside one that cannot be read; correct it or move it out of {} (only when no build \
         runs)",
        dir.display(),
        dir.display()
    )
}

/// The folders of a build another build must not overlap, each with the key that names it.
fn build_folders(c: &BuildConfig) -> Vec<(String, PathBuf)> {
    let mut all = vec![
        ("build.checkout".to_string(), c.checkout.clone()),
        ("build.worktrees".to_string(), c.worktrees.clone()),
    ];
    all.extend(
        c.content_repositories
            .iter()
            .map(|(r, p)| (content_key(r, "checkout"), p.clone())),
    );
    all.push(("the template".to_string(), c.template_dir()));
    all.extend(
        c.home
            .binds
            .iter()
            .enumerate()
            .map(|(i, b)| (entry("home.binds", i), b.clone())),
    );
    all
}

/// The repositories of a build, each with the key that names it: its own, then its content
/// repositories'.
fn build_repositories(c: &BuildConfig) -> Vec<(String, &str)> {
    std::iter::once(("build.repository".to_string(), c.repository.as_str()))
        .chain(
            c.content_repositories
                .iter()
                .map(|(r, _)| (format!("content_repositories.\"{r}\""), r.as_str())),
        )
        .collect()
}

/// What `a` and `b` share that two builds must not (choice 8, #85), each a phrase naming the
/// keys of both: the accounts by name, and by user id and group when `users` is given; the
/// folders; the repositories. Empty when they are apart.
fn builds_shared(
    a: &BuildConfig,
    b: &BuildConfig,
    users: Option<&dyn crate::doctor::sys::Users>,
) -> Vec<String> {
    let (an, bn) = (&a.name, &b.name);
    let mut shared = Vec::new();
    let roles = |c: &BuildConfig| {
        [
            ("accounts.build.user", c.build_user.clone()),
            ("accounts.driver.user", c.driver_user.clone()),
        ]
    };
    // The keys and the builds, never the user names (final review I1).
    for (ka, ua) in roles(a) {
        for (kb, ub) in roles(b) {
            if ua == ub {
                shared.push(format!("{ka} of {an} is {kb} of {bn}"));
            } else if let Some(u) = users
                && let (Some(x), Some(y)) = (u.user(&ua), u.user(&ub))
                && x.uid == y.uid
            {
                shared.push(format!(
                    "{ka} of {an} and {kb} of {bn} are one account (user id {})",
                    x.uid
                ));
            }
        }
    }
    if let Some(u) = users {
        // A build user and the other build's driver user, either way round. Every group counts,
        // `factoryctl-drivers` too: the driver user is always in it, so it is shared only when
        // the build user is in it as well, and then reaches every build's socket.
        for (ka, ua, kb, ub) in [
            (
                "accounts.build.user",
                &a.build_user,
                "accounts.driver.user",
                &b.driver_user,
            ),
            (
                "accounts.driver.user",
                &a.driver_user,
                "accounts.build.user",
                &b.build_user,
            ),
        ] {
            if ua == ub {
                continue;
            }
            let (Some(x), Some(y)) = (u.user(ua), u.user(ub)) else {
                continue;
            };
            if x.uid == y.uid {
                continue;
            }
            let theirs = u.groups_of(&y);
            for gid in u.groups_of(&x) {
                if theirs.contains(&gid) {
                    let g = u.group_name(gid).unwrap_or_else(|| gid.to_string());
                    shared.push(format!("{ka} of {an} and {kb} of {bn} share the group {g}"));
                }
            }
        }
    }
    let theirs = build_folders(b);
    for (ka, pa) in build_folders(a) {
        if let Some((kb, _)) = theirs.iter().find(|(_, pb)| overlaps(&pa, pb)) {
            shared.push(format!("{ka} of {an} overlaps {kb} of {bn}"));
        }
    }
    let theirs = build_repositories(b);
    for (ka, ra) in build_repositories(a) {
        if let Some((kb, _)) = theirs.iter().find(|(_, rb)| rb.eq_ignore_ascii_case(ra)) {
            shared.push(format!("{ka} of {an} is {kb} of {bn}"));
        }
    }
    shared
}

/// The builds kept apart (0.4.0, choice 8, #85): `cfg` against every other installed config.
/// Refused: a build user or driver user shared by two builds, one build's driver user as
/// another's build user (by name, and by user id when `users` is given), a build user sharing a
/// group with another build's driver user (when `users` is given; `factoryctl-drivers` among
/// them: a build user in it reaches every build's socket), overlapping folders (the checkout, the worktrees folder, the
/// content checkouts, the template, the home's binds), the same repository, and a content
/// repository shared by two builds (GitHub's names ignore letter case). `run`, the root step,
/// `doctor`'s `builds apart` row and `init accounts` all show this text unchanged. `Err` names
/// both configs, each key and what they share, never a user name (final review I1).
pub fn check_builds_apart(
    cfg: &BuildConfig,
    others: &[BuildConfig],
    users: Option<&dyn crate::doctor::sys::Users>,
) -> Result<(), String> {
    let clashes: Vec<String> = others
        .iter()
        .filter(|o| o.name != cfg.name)
        .filter_map(|o| {
            let shared = builds_shared(cfg, o, users);
            (!shared.is_empty()).then(|| {
                format!(
                    "the configs {}.toml and {}.toml clash: {}. Two builds share no account, no \
                     group between one's build user and the other's driver user, no folder and \
                     no repository: change one of the two configs",
                    cfg.name,
                    o.name,
                    shared.join("; ")
                )
            })
        })
        .collect();
    if clashes.is_empty() {
        Ok(())
    } else {
        Err(clashes.join("\n"))
    }
}

/// `[build] build_user` and `driver_user` were replaced by `[accounts]`: say so, rather than
/// "unknown field".
fn refuse_old_user_keys(text: &str) -> Result<(), String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    let Some(build) = table.get("build").and_then(|b| b.as_table()) else {
        return Ok(());
    };
    for key in ["build_user", "driver_user"] {
        if build.contains_key(key) {
            return Err(format!(
                "build.{key} is no longer a setting: [accounts] replaces it, with build = {{ user = \"<user>\", home = \"/home/<user>\" }} and driver = {{ … }}"
            ));
        }
    }
    Ok(())
}

/// `[sessions] claude_version` missing from a config of this format (0.4.0, #86, choice 7): say
/// so by name, with docs/08's upgrade step, rather than "missing field". No default, not even the
/// newest tested version: the version is the owner's to choose. A config without `[sessions]` at
/// all is left to the parser, which names the table.
pub(crate) fn refuse_missing_claude_version(text: &str) -> Result<(), String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    if format_of(&table) != Some(i64::from(crate::commands::version::CONFIG_FORMAT)) {
        return Ok(());
    }
    let Some(sessions) = table.get("sessions").and_then(|s| s.as_table()) else {
        return Ok(());
    };
    if sessions.contains_key("claude_version") {
        return Ok(());
    }
    Err(format!(
        "[sessions] claude_version is missing: since factoryctl 0.4.0 each build names the Claude \
         Code version its sessions run, one this factoryctl was tested with ({}), and there is no \
         default. Add it, and unpack that version as \
         /usr/share/doc/factoryctl/docs/08-distribution.md says (\"Upgrading from 0.3.0 to \
         0.4.0\"; factoryctl setup <build> prints the commands)",
        crate::claude_version::tested_list()
    ))
}

/// 0.2.x's `[home] credentials` and `deploy_keys` in a config of this format: say what replaces
/// them, rather than "unknown field".
fn refuse_old_home_keys(text: &str) -> Result<(), String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    if format_of(&table) != Some(i64::from(crate::commands::version::CONFIG_FORMAT)) {
        return Ok(());
    }
    let Some(home) = table.get("home").and_then(|h| h.as_table()) else {
        return Ok(());
    };
    if home.contains_key("credentials") {
        return Err(
            "home.credentials is no longer a setting: the credentials a session loads are worked \
             out (claude-token, gh-token, signing-key, and ssh-<alias> for each repository's \
             deploy_key); remove it"
                .to_string(),
        );
    }
    if home.contains_key("deploy_keys") {
        return Err(
            "home.deploy_keys is no longer a setting: each alias is written with its repository, \
             as [build] deploy_key and as deploy_key in each [content_repositories] table; move \
             the aliases there and remove it"
                .to_string(),
        );
    }
    Ok(())
}

fn format_of(table: &toml::Table) -> Option<i64> {
    table.get("format").and_then(|f| f.as_integer())
}

/// The format of a config older than this factoryctl reads; `None` for any other text.
pub fn old_format(text: &str) -> Option<i64> {
    let table = text.parse::<toml::Table>().ok()?;
    format_of(&table)
        .filter(|f| (1..i64::from(crate::commands::version::CONFIG_FORMAT)).contains(f))
}

/// A config of an older format (1, factoryctl 0.1.0's; 2, 0.2.x's) is refused with every change to
/// make, in one message, before any other check reads a key. No value is suggested: each new
/// setting is the owner's to choose.
fn refuse_old_format(text: &str) -> Result<(), String> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Ok(());
    };
    let (old, whose, more) = match format_of(&table) {
        Some(1) => (
            1,
            "0.1.0",
            " Add [sessions] limit_wait_hours (1 to 720, the most one area waits in all) and \
             [gate] session_account (the GitHub login of the sessions' token, never the owner).",
        ),
        Some(2) => (2, "0.2", ""),
        _ => return Ok(()),
    };
    let current = crate::commands::version::CONFIG_FORMAT;
    Err(format!(
        "format = {old} is factoryctl {whose}'s config, and this factoryctl reads format = \
         {current}. Make every change below by hand.{more} Move each alias of [home] deploy_keys \
         to its repository: the build's to [build] deploy_key, and write each entry of \
         [content_repositories] as \"<owner>/<name>\" = {{ checkout = \"<absolute path>\", \
         deploy_key = \"<alias>\" }}. Remove [home] deploy_keys and [home] credentials (the \
         credentials are worked out). Add [build] stop_on_base_change (true or false), [areas] \
         issues_by (\"owner\" or \"session\"), [areas] plans_by (\"owner\" or \"session\"), [guard] \
         skills_refused (a list of <plugin>:<skill>, <folder>/<folder>:<skill> or <skill>, which may be empty) and \
         [sessions] stop_on_skill_choice (true or false) and [sessions] claude_version (a \
         Claude Code version this factoryctl was tested with: {tested}). With plans_by = \"owner\" only, also add \
         [areas] stop_on_plan_change (true or false) and the table [areas.plans] (each area's \
         path and sha256; it may be empty). Then set format = {current}. \
         /usr/share/doc/factoryctl/docs/05-configuration.md, \"Converting a format 2 config\", \
         shows one config before and after",
        tested = crate::claude_version::tested_list()
    ))
}

fn build(raw: Raw, name: &str) -> Result<BuildConfig, String> {
    let sub = |s: &str| s.replace("{build}", name);
    let integration_branch = sub(raw
        .build
        .integration_branch
        .as_deref()
        .unwrap_or("{build}-build"));
    let area_branch = sub(raw.areas.branch.as_deref().unwrap_or("{build}-area-{area}"));

    validate::all(&raw, &integration_branch, &area_branch)?;
    let plans = validate::plans(&raw)?;

    let build_home = absolute_home(&raw.accounts["build"].home);
    let driver_home = absolute_home(&raw.accounts["driver"].home);
    let build_path = |key: &str, p: &str| absolute(key, p);

    let mut content_repositories = Vec::new();
    // BTreeMap iterates sorted by repository name.
    for (repo, c) in &raw.content_repositories {
        content_repositories.push((
            repo.clone(),
            build_path(&content_key(repo, "checkout"), &c.checkout)?,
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
    let home = resolve_home(&raw, &build_home)?;
    let mut persistent: Vec<(String, PathBuf)> = vec![
        ("build.checkout".to_string(), checkout.clone()),
        ("build.worktrees".to_string(), worktrees.clone()),
    ];
    persistent.extend(
        content_repositories
            .iter()
            .map(|(r, p)| (content_key(r, "checkout"), p.clone())),
    );
    inside_a_bind(&home.binds, &persistent)?;

    Ok(BuildConfig {
        name: name.to_string(),
        title: raw.build.title.clone().unwrap_or_else(|| name.to_string()),
        repository: raw.build.repository.clone(),
        build_user: raw.accounts["build"].user.clone(),
        driver_user: raw.accounts["driver"].user.clone(),
        checkout,
        worktrees,
        base_branch: raw.build.base_branch.clone(),
        integration_branch,
        stop_on_base_change: raw.build.stop_on_base_change,
        runbook: raw.build.runbook.clone(),
        areas: Areas {
            ids: raw.areas.ids.clone(),
            branch: area_branch,
            issue_title_prefix: raw.areas.issue_title_prefix.clone(),
            issues_by: match raw.areas.issues_by {
                RawAuthor::Owner => Author::Owner,
                RawAuthor::Session => Author::Session,
            },
            plans,
        },
        labels: Labels {
            area: default_label(&labels.area, "{build}-area"),
            parent: default_label(&labels.parent, "{build}-build-parent"),
            built: default_label(&labels.built, "{build}-built"),
            needs_decision: sub(&labels.needs_decision),
        },
        gate: Gate {
            owner: raw.gate.owner.clone(),
            session_account: raw.gate.session_account.clone(),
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
        plugins: raw.guard.plugins.clone(),
        skills_refused: raw.guard.skills_refused.clone(),
        home,
        build_home: build_home.clone(),
        driver_home: driver_home.clone(),
        sessions: Sessions {
            max_sessions: raw.sessions.max_sessions,
            wait_minutes: raw.sessions.wait_minutes,
            limit_wait_hours: raw.sessions.limit_wait_hours,
            claude_args: raw.sessions.claude_args.clone(),
            stop_on_skill_choice: raw.sessions.stop_on_skill_choice,
            effort: raw.sessions.effort,
            claude_version: raw.sessions.claude_version.clone(),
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
        state: under_home(
            "paths.state",
            &absolute("paths.state", &raw.paths.state)?,
            &driver_home,
            "driver",
        )?,
    })
}

/// A path of the config: absolute, so it needs no account to resolve. `~` and relative values are
/// refused, naming the key.
fn absolute(key: &str, value: &str) -> Result<PathBuf, String> {
    if value.starts_with('/') {
        Ok(PathBuf::from(value))
    } else if value.starts_with('~') {
        Err(format!(
            "{key} starts with ~; write the absolute path (for example /home/<user>/...)"
        ))
    } else {
        Err(format!(
            "{key} is not absolute; write the absolute path (starting with /)"
        ))
    }
}

/// A declared home, cleaned (validated already: absolute, no `.` or `..`).
fn absolute_home(value: &str) -> PathBuf {
    clean(Path::new(value))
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
        ("build.checkout".to_string(), checkout.to_path_buf()),
        ("build.worktrees".to_string(), worktrees.to_path_buf()),
    ];
    all.extend(
        content
            .iter()
            .map(|(r, p)| (content_key(r, "checkout"), p.clone())),
    );
    not_nested_all(&all)
}

fn not_nested_all(paths: &[(String, PathBuf)]) -> Result<(), String> {
    let all: Vec<(String, PathBuf)> = paths.iter().map(|(k, p)| (k.clone(), clean(p))).collect();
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

/// The folder `p` (already resolved) cleaned, and strictly inside `home`, `accounts.<who>.home`.
fn under_home(key: &str, p: &Path, home: &Path, who: &str) -> Result<PathBuf, String> {
    let cleaned = clean(p);
    if cleaned == clean(home) || !cleaned.starts_with(clean(home)) {
        return Err(format!(
            "{key} must be inside the {who} user's home (accounts.{who}.home)"
        ));
    }
    Ok(cleaned)
}

/// Whether a component of the cleaned path `p` below `home` starts with `.` (a path not below
/// `home` counts as one): configuration lives in such paths, so no bind may cover one.
fn in_a_dot_folder(p: &Path, home: &Path) -> bool {
    p.strip_prefix(clean(home)).map_or(true, |below| {
        below
            .components()
            .any(|c| c.as_os_str().as_encoded_bytes().starts_with(b"."))
    })
}

/// Whether the cleaned path `p` is a folder directly in `home` (one component below it). systemd
/// makes the folders on the way to a bind's mount point in the session's empty home as
/// `root:root 0755`, so the session could write nothing in them: every bind and read-only bind
/// target is a folder directly in the home (seen in the container test, 2026-11-24).
fn directly_in_home(p: &Path, home: &Path) -> bool {
    p.strip_prefix(clean(home))
        .is_ok_and(|below| below.components().count() == 1)
}

/// One `home.binds` entry, resolved: strictly inside the build user's home, not in a dot folder,
/// directly in the home, and not nested with an `earlier` bind. `resolve_home` and
/// `init config ask` both call this, so the wizard asks again at the answer that breaks it. The
/// entry is named by its place in the list, counted from 1 (`earlier` is the entries before it),
/// never by its value (final review I1).
pub fn check_bind(value: &str, build_home: &Path, earlier: &[PathBuf]) -> Result<PathBuf, String> {
    let key = entry("home.binds", earlier.len());
    let p = absolute(&key, value)?;
    let bind = under_home(&key, &p, build_home, "build")?;
    if in_a_dot_folder(&bind, build_home) {
        return Err(format!(
            "{key} is in or is a folder whose name starts with `.`, where configuration lives, \
             which may not persist"
        ));
    }
    if !directly_in_home(&bind, build_home) {
        return Err(format!(
            "{key} must be a folder directly in the build user's home (accounts.build.home): \
             systemd makes the folders on the way to a bind root's, where the session could write \
             nothing"
        ));
    }
    if let Some(f) = overlapped(&bind, SETTINGS_FOLDERS) {
        return Err(format!(
            "{key} is, holds or is inside {f}, which a session must never cover"
        ));
    }
    if let Some(i) = earlier
        .iter()
        .position(|a| a.starts_with(&bind) || bind.starts_with(a))
    {
        return Err(format!(
            "{} and {key} are nested (equal or one inside the other)",
            entry("home.binds", i)
        ));
    }
    Ok(bind)
}

/// `key`'s entry at the 0-based place `i`, as a message names it: counted from 1. A list's entry
/// is named by its place, a table's by its place in the order of its keys, never by its value
/// (final review I1).
pub(crate) fn entry(key: &str, i: usize) -> String {
    format!("{key} entry {}", i + 1)
}

/// One `read_only_binds` entry, resolved: the target directly in the home and not overlapping a
/// bind or an `earlier` target, the source absolute, clean and outside the home. The entry is
/// named by its place among the targets in name order, counted from 1 (`earlier` is the entries
/// before it), never by its target or its source (final review I1).
pub fn check_read_only_bind(
    target: &str,
    source: &str,
    build_home: &Path,
    binds: &[PathBuf],
    earlier: &[(PathBuf, PathBuf)],
) -> Result<(PathBuf, PathBuf), String> {
    let key = entry("home.read_only_binds", earlier.len());
    let t = under_home(
        &format!("{key}: the target"),
        &absolute(&format!("{key}: the target"), target)?,
        build_home,
        "build",
    )?;
    if in_a_dot_folder(&t, build_home) {
        return Err(format!(
            "{key}: the target is in or is a folder whose name starts with `.`, where \
             configuration lives"
        ));
    }
    if !directly_in_home(&t, build_home) {
        return Err(format!(
            "{key}: the target must be a folder directly in the build user's home \
             (accounts.build.home): systemd makes the folders on the way to a bind root's, where \
             the session could write nothing"
        ));
    }
    absolute(&format!("{key}: the source"), source)?;
    let src = Path::new(source);
    if src.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )
    }) {
        return Err(format!("{key}: the source must not hold . or .. parts"));
    }
    if clean(src).starts_with(clean(build_home)) {
        return Err(format!(
            "{key}: the source is inside the build user's home, where a session could write it"
        ));
    }
    if let Some(f) = overlapped(&t, SETTINGS_FOLDERS) {
        return Err(format!(
            "{key}: the target is, holds or is inside {f}, which a session must never cover"
        ));
    }
    let cleaned = clean(src);
    if cleaned == Path::new("/") {
        return Err(format!(
            "{key}: the source is the whole system, which would bring back what the session's unit hides"
        ));
    }
    if let Some(f) = overlapped(&cleaned, HIDDEN_FROM_SESSIONS) {
        return Err(format!(
            "{key}: the source is, holds or is inside {f}, which the session's unit hides or makes its own; a bind from it would bring that back"
        ));
    }
    if let Some(i) = binds
        .iter()
        .position(|b| t.starts_with(b) || b.starts_with(&t))
    {
        return Err(format!(
            "{key}: the target overlaps {}",
            entry("home.binds", i)
        ));
    }
    if let Some(i) = earlier
        .iter()
        .position(|(o, _)| t.starts_with(o) || o.starts_with(&t))
    {
        return Err(format!(
            "{key}: the target and that of {} are nested (equal or one inside the other)",
            entry("home.read_only_binds", i)
        ));
    }
    Ok((t, PathBuf::from(source)))
}

/// `home.playwright_browsers_path`: absolute, with no `.` or `..` part, only `[A-Za-z0-9._/-]`
/// (it goes into the unit's `Environment=` line; `/` has an empty part), outside the build user's home (a
/// session could write there) and outside what the session's unit hides. That it is root's and
/// not writable by the build user is checked on the server, by the root step and `doctor`.
pub fn check_playwright_browsers_path(value: &str, build_home: &Path) -> Result<PathBuf, String> {
    let key = "home.playwright_browsers_path";
    let p = absolute(key, value)?;
    let plain = value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
    let parts_ok = value
        .split('/')
        .skip(1)
        .all(|part| !matches!(part, "" | "." | ".."));
    if !plain || !parts_ok {
        return Err(format!(
            "{key} must be absolute and clean (no empty, . or .. part, no trailing \
             /), and use only letters, digits and . _ / -"
        ));
    }
    if clean(&p).starts_with(clean(build_home)) {
        return Err(format!(
            "{key} is inside the build user's home, where a session could write it; \
             use a root-owned folder outside it, such as /opt/ms-playwright"
        ));
    }
    if let Some(f) = overlapped(&p, HIDDEN_FROM_SESSIONS) {
        return Err(format!(
            "{key} is, holds or is inside {f}, which the session's unit hides or \
             makes its own"
        ));
    }
    Ok(p)
}

/// A path key (`build.checkout`, `build.worktrees`, a content repository), absolute, and required to lie inside one of `binds`, the only folders that persist.
pub fn check_path_in_a_bind(key: &str, value: &str, binds: &[PathBuf]) -> Result<PathBuf, String> {
    let p = absolute(key, value)?;
    inside_a_bind(binds, std::slice::from_ref(&(key.to_string(), p.clone())))?;
    Ok(p)
}

/// `p` (resolved) is not equal to or inside, nor does it hold, any of the `others`.
pub fn check_not_nested_with(
    key: &str,
    p: &Path,
    others: &[(String, PathBuf)],
) -> Result<(), String> {
    let mut all = others.to_vec();
    all.push((key.to_string(), p.to_path_buf()));
    not_nested_all(&all)
}

fn resolve_home(raw: &Raw, build_home: &Path) -> Result<Home, String> {
    let mut binds: Vec<PathBuf> = Vec::new();
    for b in &raw.home.binds {
        let bind = check_bind(b, build_home, &binds)?;
        binds.push(bind);
    }
    let mut read_only_binds: Vec<(PathBuf, PathBuf)> = Vec::new();
    // BTreeMap iterates sorted by target.
    for (target, source) in &raw.home.read_only_binds {
        let pair = check_read_only_bind(target, source, build_home, &binds, &read_only_binds)?;
        read_only_binds.push(pair);
    }
    // The build's own first, then the content repositories' by name (the map's order).
    let deploy_keys: Vec<(String, String)> =
        std::iter::once((raw.build.repository.clone(), raw.build.deploy_key.clone()))
            .chain(
                raw.content_repositories
                    .iter()
                    .map(|(repo, c)| (repo.clone(), c.deploy_key.clone())),
            )
            .collect();
    let credentials = CREDENTIAL_IDS
        .iter()
        .map(|id| id.to_string())
        .chain(deploy_keys.iter().map(|(_, alias)| format!("ssh-{alias}")))
        .collect();
    let playwright_browsers_path = raw
        .home
        .playwright_browsers_path
        .as_deref()
        .map(|p| check_playwright_browsers_path(p, build_home))
        .transpose()?;
    Ok(Home {
        binds,
        read_only_binds,
        credentials,
        deploy_keys,
        playwright_browsers_path,
    })
}

/// The checkout, the worktrees folder and each content repository must lie inside
/// a `home.binds` folder: only those persist, so anything else would vanish.
fn inside_a_bind(binds: &[PathBuf], all: &[(String, PathBuf)]) -> Result<(), String> {
    for (key, p) in all {
        let c = clean(p);
        if !binds.iter().any(|b| c.starts_with(b)) {
            return Err(format!(
                "{key} is not inside any folder of home.binds; only those persist"
            ));
        }
    }
    Ok(())
}

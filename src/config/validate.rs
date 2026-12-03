//! One function per rule of docs/05 "Validation". Each returns the problem as text.

use super::raw::{Raw, RawNotifyMethod};
use crate::protected::Pattern;
use std::collections::HashSet;

/// Arguments a session's `claude -p` must never get from the config.
const FORBIDDEN_ARGS: &[&str] = &[
    // bare mode does not read CLAUDE_CODE_OAUTH_TOKEN, the token factoryctl places (0.2.0; as the
    // plan states it, *to verify* against Claude Code's CLI reference); refused either way
    "--bare",
    "--settings",
    "--setting-sources",
    "--permission-mode",
    "--dangerously-skip-permissions",
    "--allowedTools",
    "--allowed-tools",
    "--disallowedTools",
    "--disallowed-tools",
    "--mcp-config",
    "--strict-mcp-config",
    "--add-dir",
    "-p",
    "--print",
    "--output-format",
    // the owner's unread rulings come on claude's stdin as text (0.2.0, Task 16, B11)
    "--input-format",
];

/// Run every rule on the raw config with `{build}` already substituted.
pub fn all(raw: &Raw, integration_branch: &str, area_branch: &str) -> Result<(), String> {
    format_is_current(raw)?;
    repository_form(raw)?;
    area_ids_not_empty(raw)?;
    area_ids_safe(raw)?;
    area_ids_unique(raw)?;
    plugins_valid(raw)?;
    credentials_valid(raw)?;
    let repositories: Vec<String> = std::iter::once(raw.build.repository.clone())
        .chain(raw.content_repositories.keys().cloned())
        .collect();
    let keys: Vec<(String, String)> = raw
        .home
        .deploy_keys
        .iter()
        .map(|(r, a)| (r.clone(), a.clone()))
        .collect();
    check_deploy_keys(&repositories, &keys, &raw.home.credentials)?;
    area_placeholders(raw, area_branch)?;
    title_prefixes(raw)?;
    session_account(raw)?;
    integration_differs(raw, integration_branch)?;
    required_checks_not_empty(raw)?;
    check_minutes_above_zero(raw)?;
    check_limit_wait_hours(raw)?;
    accounts(raw)?;
    claude_args(raw)?;
    notify(raw)?;
    protected_patterns(raw)?;
    doctor_checks(raw)?;
    Ok(())
}

/// The names of the build user's own `doctor` rows, which a `[doctor] checks` entry may not take
/// (a `deploy key <repo>` row is named by its repository). `organisation policy` is Task 7's.
pub const OWN_DOCTOR_ROWS: &[&str] =
    &["claude login", "gh login", "signing", "organisation policy"];

/// The longest name of a `[doctor] checks` entry.
pub const CHECK_NAME_MAX: usize = 40;

/// A `[doctor] checks` entry's name (0.2.0, Task 15, review C9): one line of `[a-z0-9-]`, 1 to
/// 40 characters, and never one of factoryctl's own row names. The driver's check after each
/// session reads it from the build user's answer, and it is shown in events and notices.
pub fn check_doctor_check_name(name: &str) -> Result<(), String> {
    let form = !name.is_empty()
        && name.len() <= CHECK_NAME_MAX
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !form {
        return Err(format!(
            "doctor.checks: the name {name:?} must be 1 to {CHECK_NAME_MAX} characters of a-z, \
             0-9 and -, such as \"playwright-browser\": it is shown in events and notices"
        ));
    }
    if OWN_DOCTOR_ROWS.contains(&name) {
        return Err(format!(
            "doctor.checks: the name {name:?} is one of factoryctl's own rows: choose another"
        ));
    }
    Ok(())
}

/// A `[doctor] checks` entry's fix: one line, with no control character.
pub fn check_doctor_fix(name: &str, fix: &str) -> Result<(), String> {
    if fix.chars().any(char::is_control) {
        return Err(format!(
            "doctor.checks: the fix of {name:?} must be one line, with no control character"
        ));
    }
    Ok(())
}

/// Every `[doctor] checks` entry: its name ([`check_doctor_check_name`]), unique, and its fix
/// ([`check_doctor_fix`]).
fn doctor_checks(raw: &Raw) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for c in &raw.doctor.checks {
        check_doctor_check_name(&c.name)?;
        check_doctor_fix(&c.name, &c.fix)?;
        if !seen.insert(c.name.as_str()) {
            return Err(format!(
                "doctor.checks: the name {:?} is given twice: each check needs its own",
                c.name
            ));
        }
    }
    Ok(())
}

fn format_is_current(raw: &Raw) -> Result<(), String> {
    let current = crate::commands::version::CONFIG_FORMAT;
    if raw.format != current {
        return Err(format!(
            "format must be {current}, not {} (this factoryctl reads format {current})",
            raw.format
        ));
    }
    Ok(())
}

fn area_ids_not_empty(raw: &Raw) -> Result<(), String> {
    if raw.areas.ids.is_empty() {
        return Err(
            "areas.ids must not be empty: a build with no areas has nothing to do".to_string(),
        );
    }
    Ok(())
}

fn repository_form(raw: &Raw) -> Result<(), String> {
    let repo = &raw.build.repository;
    let part_ok = |p: &str| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    let mut parts = repo.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(o), Some(n), None) if part_ok(o) && part_ok(n) => Ok(()),
        _ => Err(format!(
            "build.repository must be owner/name, not \"{repo}\""
        )),
    }
}

/// Area ids go into file names: `[A-Za-z0-9][A-Za-z0-9._-]*`.
fn area_ids_safe(raw: &Raw) -> Result<(), String> {
    for id in &raw.areas.ids {
        let mut chars = id.chars();
        let ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !ok {
            return Err(format!(
                "areas.ids: \"{id}\" is not allowed; an id matches [A-Za-z0-9][A-Za-z0-9._-]*"
            ));
        }
        if id.ends_with(".lock") || id.contains("..") || id == "HEAD" {
            return Err(format!(
                "areas.ids: \"{id}\" is not allowed; git renames a worktree's admin folder named \
                 like that (an id ending .lock, holding .., or equal to HEAD)"
            ));
        }
    }
    Ok(())
}

fn plugins_valid(raw: &Raw) -> Result<(), String> {
    for p in &raw.guard.plugins {
        if !crate::config::valid_plugin(p) {
            return Err(format!(
                "guard.plugins: \"{p}\" is not allowed; a plugin is <plugin>@<marketplace>, \
                 each part letters, digits and . _ - only"
            ));
        }
    }
    Ok(())
}

/// R8: every id valid, no duplicates, the tokens and the signing key a session reads, and at
/// least one `ssh-<alias>` deploy key.
fn credentials_valid(raw: &Raw) -> Result<(), String> {
    let ids = &raw.home.credentials;
    let mut seen = HashSet::new();
    for id in ids {
        if !crate::config::valid_credential_id(id) {
            return Err(format!(
                "home.credentials: \"{id}\" is not a credential id; use claude-token, gh-token, \
                 signing-key or ssh-<alias>"
            ));
        }
        if !seen.insert(id.as_str()) {
            return Err(format!("home.credentials: \"{id}\" appears twice"));
        }
    }
    for needed in ["claude-token", "gh-token", "signing-key"] {
        if !seen.contains(needed) {
            return Err(format!(
                "home.credentials must include \"{needed}\": a session reads it"
            ));
        }
    }
    if !ids
        .iter()
        .any(|i| i.strip_prefix("ssh-").is_some_and(|a| !a.is_empty()))
    {
        return Err(
            "home.credentials must include an \"ssh-<alias>\" deploy key: a session cannot reach \
             the repository without one. Add one, such as \"ssh-blazor\""
                .to_string(),
        );
    }
    Ok(())
}

/// One entry of `[home] deploy_keys`, against the build's repositories and the entries before it:
/// a repository the build has, a valid alias, an alias no earlier entry has.
pub fn check_deploy_key_entry(
    repositories: &[String],
    earlier: &[(String, String)],
    repo: &str,
    alias: &str,
) -> Result<(), String> {
    if !repositories.iter().any(|r| r == repo) {
        return Err(format!(
            "home.deploy_keys: \"{repo}\" is not the build's repository or one of \
             [content_repositories]; remove it"
        ));
    }
    if !crate::config::valid_credential_id(&format!("ssh-{alias}")) {
        return Err(format!(
            "home.deploy_keys: \"{alias}\" (for \"{repo}\") is not a host alias: letters, \
             digits and ._- only, not starting with ., and not a name ssh reads in ~/.ssh"
        ));
    }
    if let Some((other, _)) = earlier.iter().find(|(_, x)| x == alias) {
        return Err(format!(
            "home.deploy_keys: \"{alias}\" serves both \"{other}\" and \"{repo}\"; GitHub \
             accepts a deploy key on one repository only"
        ));
    }
    Ok(())
}

/// Every repository has a deploy key entry (the wizard asks this when the list ends).
pub fn check_deploy_keys_cover(
    repositories: &[String],
    keys: &[(String, String)],
) -> Result<(), String> {
    for repo in repositories {
        if !keys.iter().any(|(r, _)| r == repo) {
            return Err(format!(
                "home.deploy_keys has no key for \"{repo}\": add \"{repo}\" = \"<alias>\", \
                 one deploy key per repository"
            ));
        }
    }
    Ok(())
}

/// One deploy key per repository: the entries are exactly the build's repositories (compared
/// exactly, case included), each alias is a valid `ssh-<alias>` credential id and serves one
/// repository, and `credentials` holds exactly the `ssh-<alias>` ids of the aliases.
pub fn check_deploy_keys(
    repositories: &[String],
    keys: &[(String, String)],
    credentials: &[String],
) -> Result<(), String> {
    for (i, (repo, alias)) in keys.iter().enumerate() {
        check_deploy_key_entry(repositories, &keys[..i], repo, alias)?;
    }
    check_deploy_keys_cover(repositories, keys)?;
    for id in credentials {
        if let Some(x) = id.strip_prefix("ssh-")
            && !keys.iter().any(|(_, a)| a == x)
        {
            return Err(format!(
                "home.credentials: \"{id}\" is no home.deploy_keys alias; add its repository \
                 there, or remove it"
            ));
        }
    }
    for (repo, alias) in keys {
        let id = format!("ssh-{alias}");
        if !credentials.contains(&id) {
            return Err(format!(
                "home.credentials lacks \"{id}\", the deploy key of \"{repo}\""
            ));
        }
    }
    Ok(())
}

fn area_ids_unique(raw: &Raw) -> Result<(), String> {
    let mut seen = HashSet::new();
    for id in &raw.areas.ids {
        if !seen.insert(id.as_str()) {
            return Err(format!("area ids must be unique, \"{id}\" appears twice"));
        }
    }
    Ok(())
}

fn area_placeholders(raw: &Raw, area_branch: &str) -> Result<(), String> {
    if !area_branch.contains("{area}") {
        return Err("areas.branch must contain {area}".to_string());
    }
    if !raw.areas.issue_title_prefix.contains("{area}") {
        return Err("areas.issue_title_prefix must contain {area}".to_string());
    }
    Ok(())
}

/// One issue per area (0.2.0, decision 17): the character after each `{area}` of
/// `issue_title_prefix` must be there and not a letter, digit, `_` or `-`, so `Area 1` cannot
/// begin `Area 10`; and no area's expanded prefix may begin another's.
fn title_prefixes(raw: &Raw) -> Result<(), String> {
    let prefix = &raw.areas.issue_title_prefix;
    check_title_prefix_form(prefix).map_err(|e| format!("areas.issue_title_prefix {e}"))?;
    let expanded: Vec<(&String, String)> = raw
        .areas
        .ids
        .iter()
        .map(|id| (id, prefix.replace("{area}", id)))
        .collect();
    for (a, pa) in &expanded {
        for (b, pb) in &expanded {
            if a != b && pb.starts_with(pa.as_str()) {
                return Err(format!(
                    "areas.issue_title_prefix: area {a}'s title prefix \"{pa}\" begins area {b}'s \
                     \"{pb}\", so one area's issue would be taken for the other's"
                ));
            }
        }
    }
    Ok(())
}

/// The character after each `{area}` of an issue title prefix is there and is not a letter,
/// digit, `_` or `-` (the wizard asks this as the answer is given).
pub fn check_title_prefix_form(prefix: &str) -> Result<(), String> {
    for (i, _) in prefix.match_indices("{area}") {
        match prefix[i + "{area}".len()..].chars().next() {
            None => {
                return Err(format!(
                    "\"{prefix}\" must not end with {{area}}: area 1's title would begin area \
                     10's; follow it with a character such as \":\""
                ));
            }
            Some(c) if c.is_alphanumeric() || c == '_' || c == '-' => {
                return Err(format!(
                    "\"{prefix}\": the character after {{area}} must not be a letter, digit, _ \
                     or -, or one area's title could begin another's; use one such as \":\""
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// Is `login` a GitHub login as GitHub allows it: 1 to 39 letters, digits and single hyphens,
/// neither first nor last?
pub fn valid_github_login(login: &str) -> bool {
    !login.is_empty()
        && login.len() <= 39
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !login.starts_with('-')
        && !login.ends_with('-')
        && !login.contains("--")
}

/// `[gate] session_account`: required, a GitHub login, and never the owner's (in any case).
fn session_account(raw: &Raw) -> Result<(), String> {
    let account = &raw.gate.session_account;
    if !valid_github_login(account) {
        return Err(format!(
            "gate.session_account must be the GitHub login of the sessions' token (letters, \
             digits and single hyphens, at most 39), not \"{account}\""
        ));
    }
    if account.eq_ignore_ascii_case(&raw.gate.owner) {
        return Err(format!(
            "gate.session_account \"{account}\" is the owner's account (gate.owner): the \
             sessions' token must be a machine account's, never the owner's"
        ));
    }
    Ok(())
}

fn integration_differs(raw: &Raw, integration_branch: &str) -> Result<(), String> {
    check_integration_differs(&raw.build.base_branch, integration_branch)
}

/// The integration branch is not the base branch (the wizard asks this as the answer is given).
pub fn check_integration_differs(
    base_branch: &str,
    integration_branch: &str,
) -> Result<(), String> {
    if integration_branch == base_branch {
        return Err(format!(
            "the integration branch must not be the base branch (\"{integration_branch}\")"
        ));
    }
    Ok(())
}

fn required_checks_not_empty(raw: &Raw) -> Result<(), String> {
    if raw.gate.required_checks.is_empty() {
        return Err(
            "gate.required_checks must not be empty: a gate requiring no check would merge on an empty list"
                .to_string(),
        );
    }
    Ok(())
}

/// `sessions.limit_wait_hours`: a whole number of hours from 1 to 720 (30 days); no default.
fn check_limit_wait_hours(raw: &Raw) -> Result<(), String> {
    let h = raw.sessions.limit_wait_hours;
    if !(1..=720).contains(&h) {
        return Err(format!(
            "sessions.limit_wait_hours must be a whole number of hours from 1 to 720, not {h}: it \
             is the most one area may wait on usage limits, outages and sign-in retries, in all"
        ));
    }
    Ok(())
}

fn check_minutes_above_zero(raw: &Raw) -> Result<(), String> {
    if raw.gate.check_minutes == 0 {
        return Err(
            "gate.check_minutes must be above zero: the gate would give up before the checks ran"
                .to_string(),
        );
    }
    Ok(())
}

/// A user name as `adduser` takes it by default: a lower-case letter or `_` first, then lower-case
/// letters, digits, `_` and `-`, at most 32 characters.
pub fn valid_user_name(user: &str) -> bool {
    let mut chars = user.chars();
    user.len() <= 32
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

/// The `[accounts]` rules: both roles and no other, valid user names that are not root, absolute
/// homes that are not `/` or `/root`, and the two users and the two homes different.
fn accounts(raw: &Raw) -> Result<(), String> {
    for role in raw.accounts.keys() {
        if role != "build" && role != "driver" {
            return Err(format!(
                "accounts.{role}: unknown role (this factoryctl has \"build\" and \"driver\")"
            ));
        }
    }
    for role in ["build", "driver"] {
        let Some(a) = raw.accounts.get(role) else {
            return Err(format!(
                "accounts.{role} is missing: write {role} = {{ user = \"<user>\", home = \"/home/<user>\" }}"
            ));
        };
        if a.user == "root" {
            return Err(format!("accounts.{role}.user must not be root"));
        }
        if !valid_user_name(&a.user) {
            return Err(format!(
                "accounts.{role}.user: \"{}\" is not a valid user name (lower-case letters, digits, _ and -, starting with a letter or _, at most 32 characters)",
                a.user
            ));
        }
        if !a.home.starts_with('/') {
            return Err(format!(
                "accounts.{role}.home: \"{}\": write the absolute path of the home",
                a.home
            ));
        }
        let home = std::path::Path::new(&a.home);
        let plain = home.components().all(|c| {
            !matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        });
        if !plain {
            return Err(format!(
                "accounts.{role}.home: \"{}\" must not hold . or .. parts",
                a.home
            ));
        }
        let cleaned: std::path::PathBuf = home.components().collect();
        if cleaned == std::path::Path::new("/") || cleaned == std::path::Path::new("/root") {
            return Err(format!(
                "accounts.{role}.home must not be \"{}\"",
                cleaned.display()
            ));
        }
        // At or above a settings folder, the session's empty home would cover it; inside one,
        // the home would be in factoryctl's or Claude Code's own configuration.
        if role == "build"
            && let Some(f) = super::SETTINGS_FOLDERS.iter().find(|f| {
                let f = std::path::Path::new(f);
                f.starts_with(&cleaned) || cleaned.starts_with(f)
            })
        {
            return Err(format!(
                "accounts.build.home \"{}\" is, holds or is inside {f}: the session's home must not cover it or lie in it",
                cleaned.display()
            ));
        }
    }
    let (b, d) = (&raw.accounts["build"], &raw.accounts["driver"]);
    if b.user == d.user {
        return Err(format!(
            "accounts.build.user and accounts.driver.user must be different accounts (both \"{}\")",
            b.user
        ));
    }
    let same = |a: &str, b: &str| {
        std::path::Path::new(a)
            .components()
            .collect::<std::path::PathBuf>()
            == std::path::Path::new(b)
                .components()
                .collect::<std::path::PathBuf>()
    };
    if same(&b.home, &d.home) {
        return Err(format!(
            "accounts.build.home and accounts.driver.home must be different (both \"{}\")",
            b.home
        ));
    }
    let (bh, dh) = (
        std::path::Path::new(&b.home)
            .components()
            .collect::<std::path::PathBuf>(),
        std::path::Path::new(&d.home)
            .components()
            .collect::<std::path::PathBuf>(),
    );
    if bh.starts_with(&dh) || dh.starts_with(&bh) {
        return Err(format!(
            "accounts.build.home \"{}\" and accounts.driver.home \"{}\" must not lie one inside the other",
            b.home, d.home
        ));
    }
    Ok(())
}

fn claude_args(raw: &Raw) -> Result<(), String> {
    raw.sessions
        .claude_args
        .iter()
        .try_for_each(|a| check_claude_arg(a))
}

/// One `sessions.claude_args` item: not a flag that could override a safety flag (the wizard
/// asks this as the list is answered).
pub fn check_claude_arg(arg: &str) -> Result<(), String> {
    let name = arg.split_once('=').map_or(arg, |(n, _)| n);
    if FORBIDDEN_ARGS.contains(&name) {
        return Err(format!(
            "sessions.claude_args must not contain \"{arg}\": it could override a safety flag"
        ));
    }
    Ok(())
}

fn notify(raw: &Raw) -> Result<(), String> {
    let n = &raw.notify;
    match n.method {
        RawNotifyMethod::Ntfy => {
            if n.ntfy_topic.as_deref().is_none_or(str::is_empty) {
                return Err("notify.ntfy_topic is required when method = \"ntfy\"".to_string());
            }
            if n.ntfy_server.as_deref().is_none_or(str::is_empty) {
                return Err("notify.ntfy_server is required when method = \"ntfy\"".to_string());
            }
            match n.silent_hours {
                None => {
                    return Err(
                        "notify.silent_hours is required when method = \"ntfy\"".to_string()
                    );
                }
                Some(0) => return Err("notify.silent_hours must be 1 or more".to_string()),
                Some(_) => {}
            }
        }
        RawNotifyMethod::None => {
            if n.ntfy_topic.is_some() {
                return Err("notify.ntfy_topic must not be set when method = \"none\"".to_string());
            }
            if n.ntfy_server.is_some() {
                return Err("notify.ntfy_server must not be set when method = \"none\"".to_string());
            }
            if n.silent_hours.is_some() {
                return Err(
                    "notify.silent_hours must not be set when method = \"none\"".to_string()
                );
            }
        }
    }
    Ok(())
}

fn protected_patterns(raw: &Raw) -> Result<(), String> {
    Pattern::parse(&raw.build.runbook).map_err(|e| format!("build.runbook: {e}"))?;
    for text in &raw.protected.extra {
        Pattern::parse(text).map_err(|e| format!("protected.extra: {e}"))?;
    }
    Ok(())
}

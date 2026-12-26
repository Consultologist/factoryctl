//! One function per rule of docs/05 "Validation". Each returns the problem as text.

use super::raw::{Raw, RawAuthor, RawNotifyMethod};
use super::{ApprovedPlan, Plans};
use crate::protected::Pattern;
use std::collections::BTreeMap;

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
    check_skills(&raw.guard.skills_refused)?;
    content_repositories(raw)?;
    deploy_keys(raw)?;
    area_placeholders(raw, area_branch)?;
    title_prefixes(raw)?;
    session_account(raw)?;
    integration_differs(raw, integration_branch)?;
    required_checks_not_empty(raw)?;
    check_minutes_above_zero(raw)?;
    check_limit_wait_hours(raw)?;
    accounts(raw)?;
    claude_args(raw)?;
    claude_version(raw)?;
    notify(raw)?;
    protected_patterns(raw)?;
    doctor_checks(raw)?;
    Ok(())
}

/// `[sessions] claude_version` is one of the tested versions, equal as a string (0.4.0, #86): any
/// other is refused naming the tested ones. The value goes into the session unit's path, so only
/// a tested version (plain characters) ever does.
fn claude_version(raw: &Raw) -> Result<(), String> {
    let v = &raw.sessions.claude_version;
    if crate::claude_version::tested(v).is_some() {
        return Ok(());
    }
    Err(format!(
        "sessions.claude_version {v:?} is not a Claude Code version this factoryctl was tested \
         with ({}): only tested versions run. Set one of them, unpacked as factoryctl setup \
         <build> prints",
        crate::claude_version::tested_list()
    ))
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
    check_doctor_check_name_at("doctor.checks: the name", name)
}

/// [`check_doctor_check_name`], the message beginning `at`: the name is not repeated (final
/// review I1), so `at` says which entry.
fn check_doctor_check_name_at(at: &str, name: &str) -> Result<(), String> {
    let form = !name.is_empty()
        && name.len() <= CHECK_NAME_MAX
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !form {
        return Err(format!(
            "{at} must be 1 to {CHECK_NAME_MAX} characters of a-z, 0-9 and -, such as \
             \"playwright-browser\": it is shown in events and notices"
        ));
    }
    if OWN_DOCTOR_ROWS.contains(&name) {
        return Err(format!(
            "{at} is one of factoryctl's own rows ({name}): choose another"
        ));
    }
    Ok(())
}

/// A `[doctor] checks` entry's fix: one line, with no control character.
pub fn check_doctor_fix(name: &str, fix: &str) -> Result<(), String> {
    check_doctor_fix_at(&format!("doctor.checks: the fix of {name:?}"), fix)
}

/// [`check_doctor_fix`], the message beginning `at`.
fn check_doctor_fix_at(at: &str, fix: &str) -> Result<(), String> {
    if fix.chars().any(char::is_control) {
        return Err(format!("{at} must be one line, with no control character"));
    }
    Ok(())
}

/// Every `[doctor] checks` entry: its name ([`check_doctor_check_name`]), unique, and its fix
/// ([`check_doctor_fix`]).
fn doctor_checks(raw: &Raw) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for (i, c) in raw.doctor.checks.iter().enumerate() {
        let at = super::entry("doctor.checks", i);
        check_doctor_check_name_at(&format!("{at}: the name"), &c.name)?;
        check_doctor_fix_at(&format!("{at}: the fix"), &c.fix)?;
        if let Some(j) = seen.iter().position(|n| *n == c.name) {
            return Err(format!(
                "{at}: the name is {}'s: each check needs its own",
                super::entry("doctor.checks", j)
            ));
        }
        seen.push(&c.name);
    }
    Ok(())
}

fn format_is_current(raw: &Raw) -> Result<(), String> {
    let current = crate::commands::version::CONFIG_FORMAT;
    if raw.format != current {
        return Err(format!(
            "format must be {current} (this factoryctl reads format {current})"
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

/// Whether `repo` is `owner/name`, each part letters, digits and `._-` only.
fn is_owner_name(repo: &str) -> bool {
    let part_ok = |p: &str| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    let mut parts = repo.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(o), Some(n), None) if part_ok(o) && part_ok(n)
    )
}

fn repository_form(raw: &Raw) -> Result<(), String> {
    let repo = &raw.build.repository;
    if is_owner_name(repo) {
        Ok(())
    } else {
        Err("build.repository must be owner/name, letters, digits and . _ - only".to_string())
    }
}

/// One area id: it goes into file names, `[A-Za-z0-9][A-Za-z0-9._-]*`, and git must not rename
/// the worktree's admin folder named after it. The one check of `areas.ids` and of the editor.
pub fn check_area_id(id: &str) -> Result<(), String> {
    check_area_id_at("areas.ids: an id", id)
}

/// [`check_area_id`], the message beginning `at`: the id is not repeated (final review I1).
fn check_area_id_at(at: &str, id: &str) -> Result<(), String> {
    let mut chars = id.chars();
    let ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !ok {
        return Err(format!(
            "{at} is not allowed; an id matches [A-Za-z0-9][A-Za-z0-9._-]*"
        ));
    }
    if id.ends_with(".lock") || id.contains("..") || id == "HEAD" {
        return Err(format!(
            "{at} is not allowed; git renames a worktree's admin folder named like that (an id \
             ending .lock, holding .., or equal to HEAD)"
        ));
    }
    Ok(())
}

fn area_ids_safe(raw: &Raw) -> Result<(), String> {
    raw.areas
        .ids
        .iter()
        .enumerate()
        .try_for_each(|(i, id)| check_area_id_at(&super::entry("areas.ids", i), id))
}

fn plugins_valid(raw: &Raw) -> Result<(), String> {
    for (i, p) in raw.guard.plugins.iter().enumerate() {
        if !crate::config::valid_plugin(p) {
            return Err(format!(
                "{} is not allowed; a plugin is <plugin>@<marketplace>, each part letters, \
                 digits and . _ - only",
                super::entry("guard.plugins", i)
            ));
        }
    }
    Ok(())
}

/// One name of `[guard] skills_refused`, as Claude Code gives it: `<plugin>:<skill>` or `<skill>`,
/// each part ASCII letters, digits and `._-` only, and never `.` or `..` (the guard refuses a skill
/// so named before it reads the lists, so such an entry could never act: final review M-12). A
/// skill of a folder in the repository has the folder before the `:`, so `/` may separate parts
/// there, and nowhere else.
pub fn check_skill(name: &str) -> Result<(), String> {
    check_skill_at("guard.skills_refused: a name", name)
}

/// [`check_skill`], the message beginning `at`: the name is not repeated (final review I1).
fn check_skill_at(at: &str, name: &str) -> Result<(), String> {
    let part_ok = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    let ok = match name.split_once(':') {
        Some((plugin, skill)) => plugin.split('/').all(part_ok) && part_ok(skill),
        None => part_ok(name),
    };
    if !ok {
        return Err(format!(
            "{at} is not a skill's name; write <plugin>:<skill>, <folder>/<folder>:<skill> or \
             <skill>, each part letters, digits and . _ - only, and no part . or .."
        ));
    }
    Ok(())
}

/// The whole `[guard] skills_refused` list: each a skill's name ([`check_skill`]), none twice
/// (the wizard asks this as the list is answered). An entry is named by its place.
pub fn check_skills(names: &[String]) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let at = super::entry("guard.skills_refused", i);
        check_skill_at(&at, name)?;
        if let Some(j) = seen.iter().position(|n| n == name) {
            return Err(format!(
                "{at} is {} again; remove one",
                super::entry("guard.skills_refused", j)
            ));
        }
        seen.push(name);
    }
    Ok(())
}

/// The config key of one field of a content repository, for a message. Only for a repository whose
/// name has passed its form check (owner/name, letters, digits and `._-`): a name factoryctl shows
/// elsewhere too; an entry whose name fails it is named by its place (final review I1).
pub fn content_key(repo: &str, field: &str) -> String {
    format!("content_repositories.\"{repo}\".{field}")
}

/// One `[content_repositories]` entry's name, against the build's repository and the `earlier`
/// entries: each repository has one entry, so one deploy key. GitHub's names ignore letter case,
/// so the comparison does too. (The same name in the same letters is for the caller: a TOML table
/// cannot hold it twice.)
pub fn check_content_repository<'a>(
    build_repository: &str,
    earlier: impl IntoIterator<Item = &'a String>,
    repo: &str,
) -> Result<(), String> {
    if repo.eq_ignore_ascii_case(build_repository) {
        return Err(format!(
            "content_repositories.\"{repo}\" is build.repository, the build's own: remove the \
             entry; its key goes in build.deploy_key"
        ));
    }
    if let Some(other) = earlier
        .into_iter()
        .find(|e| *e != repo && e.eq_ignore_ascii_case(repo))
    {
        return Err(format!(
            "content_repositories.\"{repo}\" and \"{other}\" differ only in letter case, so they \
             are one repository on GitHub: keep one entry"
        ));
    }
    Ok(())
}

fn content_repositories(raw: &Raw) -> Result<(), String> {
    let mut earlier: Vec<&String> = Vec::new();
    for (i, repo) in raw.content_repositories.keys().enumerate() {
        if !is_owner_name(repo) {
            return Err(format!(
                "{} (in name order) must be owner/name, letters, digits and . _ - only",
                super::entry("content_repositories", i)
            ));
        }
        check_content_repository(&raw.build.repository, earlier.iter().copied(), repo)?;
        earlier.push(repo);
    }
    Ok(())
}

/// One repository's deploy key: `alias` is a host alias (a valid `ssh-<alias>` credential id), and
/// none of the `earlier` ones, each `(config key, alias)`, is the same. `key` is where the config
/// has this alias.
pub fn check_deploy_key(
    key: &str,
    alias: &str,
    earlier: &[(String, String)],
) -> Result<(), String> {
    if !crate::config::valid_credential_id(&format!("ssh-{alias}")) {
        return Err(format!(
            "{key} is not a host alias: letters, digits and ._- only, not starting with ., and \
             not a name ssh reads in ~/.ssh"
        ));
    }
    if let Some((other, _)) = earlier.iter().find(|(_, a)| a == alias) {
        return Err(format!(
            "{key} is {other}'s alias too; GitHub accepts a deploy key on one repository only, \
             so give each its own"
        ));
    }
    Ok(())
}

/// Every repository's alias, the build's first, then the content repositories' by name.
fn deploy_keys(raw: &Raw) -> Result<(), String> {
    let mut earlier: Vec<(String, String)> = Vec::new();
    let build = ("build.deploy_key".to_string(), &raw.build.deploy_key);
    let content = raw
        .content_repositories
        .iter()
        .map(|(repo, c)| (content_key(repo, "deploy_key"), &c.deploy_key));
    for (key, alias) in std::iter::once(build).chain(content) {
        check_deploy_key(&key, alias, &earlier)?;
        earlier.push((key, alias.clone()));
    }
    Ok(())
}

/// `plans_by` with what goes with it: `stop_on_plan_change` and `[areas.plans]` are required with
/// `"owner"` and refused with `"session"`, where they would do nothing.
pub(super) fn plans(raw: &Raw) -> Result<Plans, String> {
    let areas = &raw.areas;
    match areas.plans_by {
        RawAuthor::Session => {
            if areas.stop_on_plan_change.is_some() {
                return Err(
                    "areas.stop_on_plan_change must not be set when plans_by = \"session\": \
                     remove it"
                        .to_string(),
                );
            }
            if areas.plans.is_some() {
                return Err(
                    "[areas.plans] must not be set when plans_by = \"session\": remove the table"
                        .to_string(),
                );
            }
            Ok(Plans::BySession)
        }
        RawAuthor::Owner => {
            let Some(stop_on_change) = areas.stop_on_plan_change else {
                return Err(
                    "areas.stop_on_plan_change is required when plans_by = \"owner\": true or \
                     false"
                        .to_string(),
                );
            };
            let Some(entries) = &areas.plans else {
                return Err(
                    "[areas.plans] is required when plans_by = \"owner\": add the table; it may \
                     be empty"
                        .to_string(),
                );
            };
            let mut earlier: Vec<(String, ApprovedPlan)> = Vec::new();
            for (area, p) in entries {
                let plan = ApprovedPlan {
                    path: p.path.clone(),
                    sha256: p.sha256.clone(),
                    commit: p.commit.clone(),
                };
                check_plan(&areas.ids, &raw.build.runbook, &earlier, area, &plan)?;
                earlier.push((area.clone(), plan));
            }
            Ok(Plans::ByOwner {
                stop_on_change,
                approved: earlier.into_iter().collect::<BTreeMap<_, _>>(),
            })
        }
    }
}

/// Whether `path` can name a plan's file: relative to the repository's root and clean (no empty, `.`
/// or `..` part, so no `/` at either end), with no `*` and no control character.
pub fn is_plan_path(path: &str) -> bool {
    let clean = path.split('/').all(|p| !matches!(p, "" | "." | ".."));
    // The plan's path is protected by the pattern rules: refuse any path they would read as
    // something other than this one file (a `*`, which they give a meaning).
    let literal = crate::protected::Pattern::parse(path).is_ok() && !path.contains('*');
    clean && literal && !path.chars().any(char::is_control)
}

/// One entry of `[areas.plans]`, against the build's areas, its runbook and the `earlier` entries:
/// the area is one of `ids`; the path is relative, clean, a file's, not the runbook and no other
/// area's; the hashes are in full, in lower case. `earlier` may hold the area's own entry, which
/// this one replaces.
pub fn check_plan(
    ids: &[String],
    runbook: &str,
    earlier: &[(String, ApprovedPlan)],
    area: &str,
    plan: &ApprovedPlan,
) -> Result<(), String> {
    // An area that is one of areas.ids is a name factoryctl shows elsewhere (its branch, its
    // events); any other key, and every value, is not repeated (final review I1).
    if !ids.iter().any(|i| i == area) {
        return Err(format!(
            "{} (in name order) is not one of areas.ids",
            super::entry("areas.plans", earlier.len())
        ));
    }
    let key = format!("areas.plans.\"{area}\"");
    let path = &plan.path;
    if !is_plan_path(path) {
        return Err(format!(
            "{key}: the path must name a file, relative to the repository's root, with no empty, \
             . or .. part, no / at either end, no * and no control character"
        ));
    }
    if path == runbook {
        return Err(format!(
            "{key}: the path is build.runbook, the build's runbook; a plan is a file of its own"
        ));
    }
    if let Some((other, _)) = earlier.iter().find(|(a, p)| a != area && &p.path == path) {
        return Err(format!(
            "{key}: the path is area {other}'s plan; each area has its own file"
        ));
    }
    let hex = |s: &str, len: usize| {
        s.len() == len
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if !hex(&plan.sha256, 64) {
        return Err(format!(
            "{key}: sha256 must be 64 lower-case hex digits, as sha256sum prints them"
        ));
    }
    if let Some(commit) = &plan.commit
        && !hex(commit, 40)
    {
        return Err(format!(
            "{key}: commit must be 40 lower-case hex digits, as git rev-parse prints them; or \
             leave it out"
        ));
    }
    Ok(())
}

fn area_ids_unique(raw: &Raw) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    for (i, id) in raw.areas.ids.iter().enumerate() {
        if let Some(j) = seen.iter().position(|s| s == id) {
            return Err(format!(
                "area ids must be unique: {} is {} again",
                super::entry("areas.ids", i),
                super::entry("areas.ids", j)
            ));
        }
        seen.push(id);
    }
    Ok(())
}

fn area_placeholders(raw: &Raw, area_branch: &str) -> Result<(), String> {
    if !area_branch.contains("{area}") {
        return Err("areas.branch must contain {area}".to_string());
    }
    // The area's worktree is `<worktrees>/<area branch>`, and git names its admin folder after the
    // last part of the path: the root step expects the whole branch there (0.4.0, #121).
    if area_branch.contains('/') {
        return Err(format!(
            "areas.branch must not hold /: it names the area's worktree folder under \
             build.worktrees, one level down (it is {area_branch:?})"
        ));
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
    check_title_prefix_form(prefix).map_err(|e| format!("areas.issue_title_prefix: {e}"))?;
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
                    "areas.issue_title_prefix: area {a}'s title prefix begins area {b}'s, so one \
                     area's issue would be taken for the other's"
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
                return Err(
                    "the prefix must not end with {area}: area 1's title would begin area 10's; \
                     follow it with a character such as \":\""
                        .to_string(),
                );
            }
            Some(c) if c.is_alphanumeric() || c == '_' || c == '-' => {
                return Err(
                    "the character after {area} must not be a letter, digit, _ or -, or one \
                     area's title could begin another's; use one such as \":\""
                        .to_string(),
                );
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
        return Err(
            "gate.session_account must be the GitHub login of the sessions' token (letters, \
             digits and single hyphens, at most 39)"
                .to_string(),
        );
    }
    if account.eq_ignore_ascii_case(&raw.gate.owner) {
        return Err(
            "gate.session_account is the owner's account (gate.owner): the sessions' token must \
             be a machine account's, never the owner's"
                .to_string(),
        );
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
        return Err(
            "the integration branch (build.integration_branch, or its default <build>-build) \
             must not be the base branch (build.base_branch)"
                .to_string(),
        );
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
        return Err(
            "sessions.limit_wait_hours must be a whole number of hours from 1 to 720: it is the \
             most one area may wait on usage limits, outages and sign-in retries, in all"
                .to_string(),
        );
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
    for (i, role) in raw.accounts.keys().enumerate() {
        if role != "build" && role != "driver" {
            return Err(format!(
                "{} (in name order) is an unknown role (this factoryctl has \"build\" and \
                 \"driver\")",
                super::entry("accounts", i)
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
                "accounts.{role}.user is not a valid user name (lower-case letters, digits, _ and -, starting with a letter or _, at most 32 characters)"
            ));
        }
        if !a.home.starts_with('/') {
            return Err(format!(
                "accounts.{role}.home is not absolute: write the absolute path of the home"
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
            return Err(format!("accounts.{role}.home must not hold . or .. parts"));
        }
        let cleaned: std::path::PathBuf = home.components().collect();
        if cleaned == std::path::Path::new("/") || cleaned == std::path::Path::new("/root") {
            return Err(format!("accounts.{role}.home must not be / or /root"));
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
                "accounts.build.home is, holds or is inside {f}: the session's home must not cover it or lie in it"
            ));
        }
    }
    let (b, d) = (&raw.accounts["build"], &raw.accounts["driver"]);
    if b.user == d.user {
        return Err(
            "accounts.build.user and accounts.driver.user must be different accounts".to_string(),
        );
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
        return Err("accounts.build.home and accounts.driver.home must be different".to_string());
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
        return Err(
            "accounts.build.home and accounts.driver.home must not lie one inside the other"
                .to_string(),
        );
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
    // A bare `--` ends claude's options: what follows it, and any flag after it, would be
    // read as the prompt's words, not as options (final review, item 1).
    if arg == "--" {
        return Err(
            "sessions.claude_args must not contain --: it would end claude's options".to_string(),
        );
    }
    let name = arg.split_once('=').map_or(arg, |(n, _)| n);
    if name == "--effort" {
        return Err(
            "sessions.claude_args must not contain --effort: set [sessions] effort instead, in \
             the build's config or in factoryctl's own settings"
                .to_string(),
        );
    }
    // The flag's name is factoryctl's own word; a value after its = is not repeated (final
    // review I1).
    if let Some(flag) = FORBIDDEN_ARGS.iter().find(|f| **f == name) {
        return Err(format!(
            "sessions.claude_args must not contain {flag}: it could override a safety flag"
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
    for (i, text) in raw.protected.extra.iter().enumerate() {
        Pattern::parse(text).map_err(|e| format!("{}: {e}", super::entry("protected.extra", i)))?;
    }
    Ok(())
}

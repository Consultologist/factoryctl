//! `init config ask`: the questions, in docs/04's order, and the config text built from the answers.
//!
//! Nothing here reads GitHub or the build user's files (R3): the only suggestions are the
//! defaults that follow from the build's name and docs/05's `state` suggestion. Every value is
//! written through `toml::Value`, never quoted by hand (R7).

use crate::config;
use std::collections::BTreeMap;
use std::io::{BufRead, Write};

const STOPPED: &str = "init config ask stopped: nothing was written.";
/// The most area ids a range may name: a typo (`0-99999999`) must not fill the memory.
const MAX_RANGE: u64 = 10_000;

/// What Enter gives.
#[derive(Clone)]
pub enum Default {
    /// Nothing: the answer is required.
    None,
    /// Follows from the build's name (docs/05's Default column). Left out of the file when taken.
    Derived(String),
    /// A suggestion the owner can take; written to the file.
    Suggested(String),
    /// `/home/<user>` for the user answered under this key: shown, taken only by Enter.
    HomeOf(&'static str),
    /// `<home>/.local/state/factoryctl` for the driver home answered under this key.
    StateIn(&'static str),
}

/// What the answers so far, and the system, allow a check to look at.
pub struct Ctx<'a> {
    pub answers: &'a Answers,
}

/// The check of one `key = value` pair, given the pairs answered before it.
pub type PairCheck = fn(&str, &str, &Ctx, &toml::Table) -> Result<(), String>;

pub enum Kind {
    /// One line of text, checked.
    Text(fn(&str, &Ctx) -> Result<(), String>),
    /// One item per line, an empty line ending the list (an empty first line is an empty list);
    /// the whole list checked.
    List(fn(&[String], &Ctx) -> Result<(), String>),
    /// A range `00-13` or a comma list.
    Ids,
    /// A whole number of at least this much.
    Number(u32),
    /// A whole number from the first to the second, both included.
    Range(u32, u32),
    /// One of these words.
    Choice(&'static [&'static str]),
    /// One of these words, or an empty answer, which leaves the key out.
    OptionalChoice(&'static [&'static str]),
    /// `yes` or `no`, written as a TOML boolean.
    YesNo,
    /// `key = value` lines, an empty line ending them; each pair checked.
    Pairs(PairCheck),
    /// One host alias for each content repository answered, asked by name; a table of them.
    ContentAliases,
    /// Repeated name, command and fix, an empty name ending them.
    Checks,
    /// Not asked: a value only one choice exists for.
    Fixed(&'static str),
}

pub struct Question {
    /// The config key it fills, `section.key`.
    pub key: &'static str,
    pub prompt: &'static str,
    pub default: Default,
    pub kind: Kind,
    /// Asked only when this answer (key, value) was given: the ntfy fields, the Playwright path,
    /// `areas.stop_on_plan_change`.
    pub only_if: Option<(&'static str, &'static str)>,
    /// True for a `Fixed` question: it is never shown.
    pub fixed: bool,
}

/// The answers, by `section.key`.
#[derive(Default, Debug)]
pub struct Answers {
    values: BTreeMap<&'static str, toml::Value>,
}

impl Answers {
    pub fn get(&self, key: &str) -> Option<&toml::Value> {
        self.values.get(key)
    }
    fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }
}

fn q(key: &'static str, prompt: &'static str, default: Default, kind: Kind) -> Question {
    Question {
        key,
        prompt,
        default,
        kind,
        only_if: None,
        fixed: false,
    }
}

fn ntfy(mut question: Question) -> Question {
    question.only_if = Some(("notify.method", "ntfy"));
    question
}

fn any(_: &str, _: &Ctx) -> Result<(), String> {
    Ok(())
}

fn word_chars(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn repo_ok(s: &str) -> bool {
    matches!(s.split_once('/'), Some((o, n)) if word_chars(o) && word_chars(n))
}

fn check_repository(s: &str, _: &Ctx) -> Result<(), String> {
    if repo_ok(s) {
        Ok(())
    } else {
        Err(format!(
            "\"{s}\" is not owner/name (letters, digits and ._- only): type it as on GitHub."
        ))
    }
}

fn check_user(role: &str, s: &str, other: Option<&str>) -> Result<(), String> {
    if s == "root" {
        return Err(format!("root cannot be the {role} account: name another."));
    }
    if !config::valid_user_name(s) {
        return Err(format!(
            "\"{s}\" is not a valid user name (lower-case letters, digits, _ and -, starting with a letter or _, at most 32 characters)."
        ));
    }
    if other == Some(s) {
        return Err("The build user and the driver user must be different accounts.".into());
    }
    Ok(())
}

fn check_build_user(s: &str, c: &Ctx) -> Result<(), String> {
    check_user("build", s, c.answers.str("accounts.driver.user"))
}

fn check_driver_user(s: &str, c: &Ctx) -> Result<(), String> {
    check_user("driver", s, c.answers.str("accounts.build.user"))
}

fn check_home(s: &str, other: Option<&str>) -> Result<(), String> {
    if s.starts_with('~') {
        return Err(format!(
            "\"{s}\" starts with ~: write the absolute path, such as /home/<user>."
        ));
    }
    if !s.starts_with('/') {
        return Err(format!(
            "\"{s}\" is not absolute: write the absolute path, such as /home/<user>."
        ));
    }
    let cleaned: std::path::PathBuf = std::path::Path::new(s).components().collect();
    if s.split('/').any(|p| p == "." || p == "..") {
        return Err(format!("\"{s}\" must not hold . or .. parts."));
    }
    if cleaned == std::path::Path::new("/") || cleaned == std::path::Path::new("/root") {
        return Err(format!(
            "\"{s}\" cannot be an account's home: name another."
        ));
    }
    if other.is_some_and(|o| {
        std::path::Path::new(o)
            .components()
            .collect::<std::path::PathBuf>()
            == cleaned
    }) {
        return Err("The build user and the driver user need different homes.".into());
    }
    Ok(())
}

fn check_build_home(s: &str, c: &Ctx) -> Result<(), String> {
    check_home(s, c.answers.str("accounts.driver.home"))
}

fn check_driver_home(s: &str, c: &Ctx) -> Result<(), String> {
    check_home(s, c.answers.str("accounts.build.home"))
}

fn check_path(s: &str, _: &Ctx) -> Result<(), String> {
    if s.starts_with('/') {
        Ok(())
    } else if s.starts_with('~') {
        Err(format!(
            "\"{s}\" starts with ~: write the absolute path (for example /home/<user>/...)."
        ))
    } else {
        Err(format!(
            "\"{s}\" is not absolute: write the absolute path (starting with /)."
        ))
    }
}

fn check_owner(s: &str, _: &Ctx) -> Result<(), String> {
    if word_chars(s) {
        Ok(())
    } else {
        Err(format!(
            "\"{s}\" is not a GitHub account name (letters, digits and ._- only)."
        ))
    }
}

fn check_session_account(s: &str, c: &Ctx) -> Result<(), String> {
    if !crate::config::validate::valid_github_login(s) {
        return Err(format!(
            "\"{s}\" is not a GitHub login (letters, digits and single hyphens, at most 39)."
        ));
    }
    match c.answers.str("gate.owner") {
        Some(owner) if owner.eq_ignore_ascii_case(s) => Err(format!(
            "\"{s}\" is the owner's account: the sessions' token must be a machine account's."
        )),
        _ => Ok(()),
    }
}

fn check_branch(s: &str, _: &Ctx) -> Result<(), String> {
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Err(format!("\"{s}\" is not a branch name: it holds a space."))
    } else {
        Ok(())
    }
}

fn check_integration_branch(s: &str, c: &Ctx) -> Result<(), String> {
    check_branch(s, c)?;
    match c.answers.str("build.base_branch") {
        Some(base) => config::check_integration_differs(base, s),
        None => Ok(()),
    }
}

fn check_claude_args(items: &[String], c: &Ctx) -> Result<(), String> {
    check_nonempty_items(items, c)?;
    items.iter().try_for_each(|a| config::check_claude_arg(a))
}

fn check_area_pattern(s: &str, _: &Ctx) -> Result<(), String> {
    if s.contains("{area}") {
        Ok(())
    } else {
        Err(format!(
            "\"{s}\" must hold {{area}}, where the area's id goes."
        ))
    }
}

fn check_title_prefix(s: &str, c: &Ctx) -> Result<(), String> {
    check_area_pattern(s, c)?;
    crate::config::validate::check_title_prefix_form(s).map_err(|e| format!("{e}."))
}

fn check_nonempty_items(items: &[String], _: &Ctx) -> Result<(), String> {
    if items.iter().any(|i| i.is_empty()) {
        Err("An item is empty.".into())
    } else {
        Ok(())
    }
}

fn check_required_checks(items: &[String], c: &Ctx) -> Result<(), String> {
    check_nonempty_items(items, c)?;
    if items.is_empty() {
        return Err(
            "At least one check is required: a gate that requires none would merge on an empty list."
                .into(),
        );
    }
    Ok(())
}

fn check_plugins(items: &[String], _: &Ctx) -> Result<(), String> {
    for p in items {
        if !config::valid_plugin(p) {
            return Err(format!(
                "\"{p}\" is not <plugin>@<marketplace> (letters, digits and ._- only)."
            ));
        }
    }
    Ok(())
}

fn check_skills_refused(items: &[String], _: &Ctx) -> Result<(), String> {
    config::check_skills(items)
}

fn check_build_deploy_key(s: &str, _: &Ctx) -> Result<(), String> {
    config::check_deploy_key("build.deploy_key", s, &[])
}

/// The build account's home as answered, and what `home.binds` and the read-only targets were
/// answered against.
fn build_home(c: &Ctx) -> Result<std::path::PathBuf, String> {
    c.answers
        .str("accounts.build.home")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "The build account's home is not answered yet.".to_string())
}

fn answered_binds(c: &Ctx, home: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut binds = Vec::new();
    if let Some(arr) = c.answers.get("home.binds").and_then(|v| v.as_array()) {
        for b in arr.iter().filter_map(|v| v.as_str()) {
            if let Ok(p) = config::check_bind(b, home, &binds) {
                binds.push(p);
            }
        }
    }
    binds
}

fn check_binds(items: &[String], c: &Ctx) -> Result<(), String> {
    check_nonempty_items(items, c)?;
    if items.is_empty() {
        return Err("At least one folder must persist: the checkout lies inside one.".into());
    }
    let home = build_home(c)?;
    let mut seen = Vec::new();
    for b in items {
        seen.push(config::check_bind(b, &home, &seen)?);
    }
    Ok(())
}

/// A path that must lie in a persistent folder and not nest with the paths already given
/// (`extra`: the content repositories of the question being answered).
fn check_persistent_path(
    key: &str,
    s: &str,
    c: &Ctx,
    extra: &[(String, std::path::PathBuf)],
) -> Result<(), String> {
    check_path(s, c)?;
    let home = build_home(c)?;
    let p = config::check_path_in_a_bind(key, s, &answered_binds(c, &home))?;
    let mut others: Vec<(String, std::path::PathBuf)> = extra.to_vec();
    for k in ["build.checkout", "build.worktrees"] {
        if let Some(v) = c.answers.str(k) {
            others.push((k.to_string(), std::path::PathBuf::from(v)));
        }
    }
    config::check_not_nested_with(key, &p, &others)
}

fn check_checkout(s: &str, c: &Ctx) -> Result<(), String> {
    check_persistent_path("build.checkout", s, c, &[])
}

fn check_worktrees(s: &str, c: &Ctx) -> Result<(), String> {
    check_persistent_path("build.worktrees", s, c, &[])
}

fn check_repo_pair(k: &str, v: &str, c: &Ctx, earlier: &toml::Table) -> Result<(), String> {
    if !repo_ok(k) {
        return Err(format!("\"{k}\" is not owner/name."));
    }
    if let Some(build) = c.answers.str("build.repository") {
        config::check_content_repository(build, earlier.keys(), k)?;
    }
    let extra: Vec<(String, std::path::PathBuf)> = earlier
        .iter()
        .filter_map(|(r, p)| {
            Some((
                config::content_key(r, "checkout"),
                std::path::PathBuf::from(p.as_str()?),
            ))
        })
        .collect();
    check_persistent_path(&config::content_key(k, "checkout"), v, c, &extra)
}

fn check_ro_pair(k: &str, v: &str, c: &Ctx, earlier: &toml::Table) -> Result<(), String> {
    let home = build_home(c)?;
    let earlier: Vec<(std::path::PathBuf, std::path::PathBuf)> = earlier
        .iter()
        .filter_map(|(t, s)| config::check_read_only_bind(t, s.as_str()?, &home, &[], &[]).ok())
        .collect();
    config::check_read_only_bind(k, v, &home, &answered_binds(c, &home), &earlier).map(|_| ())
}

/// `home.playwright_browsers_path`, by the config loader's rule
/// ([`config::check_playwright_browsers_path`]) against the build user's home answered.
fn check_playwright_browsers_path(s: &str, c: &Ctx) -> Result<(), String> {
    let home = build_home(c)?;
    config::check_playwright_browsers_path(s, &home).map(|_| ())
}

/// Where the content repositories' aliases are kept among the answers: [`render`] writes each with
/// its repository's checkout, as one table.
const CONTENT_ALIASES: &str = "content_repositories.deploy_key";

/// The questions, in docs/04's order, with every required key of docs/05 covered.
pub fn questions(build: &str) -> Vec<Question> {
    let d = |s: String| Default::Derived(s);
    let mut v = vec![
        q(
            "build.title",
            "A name for notifications",
            d(build.to_string()),
            Kind::Text(any),
        ),
        q(
            "build.repository",
            "The GitHub repository, owner/name",
            Default::None,
            Kind::Text(check_repository),
        ),
        q(
            "build.deploy_key",
            "The host alias of the repository's deploy key (the key is the file ssh/<alias> of the build's credentials)",
            Default::None,
            Kind::Text(check_build_deploy_key),
        ),
        q(
            "accounts.build.user",
            "The account the sessions run as (the build user)",
            Default::None,
            Kind::Text(check_build_user),
        ),
        q(
            "accounts.build.home",
            "The build user's home, absolute",
            Default::HomeOf("accounts.build.user"),
            Kind::Text(check_build_home),
        ),
        q(
            "accounts.driver.user",
            "The account the driver runs as (the driver user)",
            Default::None,
            Kind::Text(check_driver_user),
        ),
        q(
            "accounts.driver.home",
            "The driver user's home, absolute",
            Default::HomeOf("accounts.driver.user"),
            Kind::Text(check_driver_home),
        ),
        q(
            "home.binds",
            "The folders that persist in a session's home, directly in it, absolute (/home/<user>/Projects)",
            Default::None,
            Kind::List(check_binds),
        ),
        q(
            "home.read_only_binds",
            "Root-owned folders bound read-only into the home, one `/home/<user>/target = /source` per line, absolute, an empty line to end",
            Default::None,
            Kind::Pairs(check_ro_pair),
        ),
        q(
            "home.uses_playwright",
            "Does the build run Playwright's browsers (a root-owned copy, set as PLAYWRIGHT_BROWSERS_PATH in the session's unit)",
            Default::None,
            Kind::Choice(&["yes", "no"]),
        ),
        Question {
            only_if: Some(("home.uses_playwright", "yes")),
            ..q(
                "home.playwright_browsers_path",
                "The folder of Playwright's browsers, absolute, root-owned, outside the build user's home (/opt/ms-playwright)",
                Default::None,
                Kind::Text(check_playwright_browsers_path),
            )
        },
        q(
            "build.checkout",
            "The main checkout, absolute, in a persistent folder of the build user's home",
            Default::None,
            Kind::Text(check_checkout),
        ),
        q(
            "build.worktrees",
            "Where area worktrees go, absolute, in a persistent folder",
            Default::None,
            Kind::Text(check_worktrees),
        ),
        q(
            "build.base_branch",
            "The base branch, which the owner merges into",
            Default::None,
            Kind::Text(check_branch),
        ),
        q(
            "build.integration_branch",
            "The integration branch, where areas merge",
            d(format!("{build}-build")),
            Kind::Text(check_integration_branch),
        ),
        q(
            "build.stop_on_base_change",
            "Stop the run when a protected file changed on the base branch and the integration branch does not have the change (no: notify and go on)",
            Default::None,
            Kind::YesNo,
        ),
        q(
            "build.runbook",
            "The runbook's path in the repository",
            Default::None,
            Kind::Text(any),
        ),
        q(
            "areas.ids",
            "The area ids, in order: a range like 00-13, or a comma list",
            Default::None,
            Kind::Ids,
        ),
        q(
            "areas.branch",
            "An area's branch, with {area}",
            d(format!("{build}-area-{{area}}")),
            Kind::Text(check_area_pattern),
        ),
        q(
            "areas.issue_title_prefix",
            "What an area issue's title starts with, with {area}",
            Default::None,
            Kind::Text(check_title_prefix),
        ),
        q(
            "areas.issues_by",
            "Who files the areas' issues",
            Default::None,
            Kind::Choice(&["owner", "session"]),
        ),
        q(
            "areas.plans_by",
            "Who writes the areas' plans (owner: each area runs on the plan you approved for it, added later)",
            Default::None,
            Kind::Choice(&["owner", "session"]),
        ),
        Question {
            only_if: Some(("areas.plans_by", "owner")),
            ..q(
                "areas.stop_on_plan_change",
                "Stop the run when you replace a plan after its area started (no: the next session is told)",
                Default::None,
                Kind::YesNo,
            )
        },
        q(
            "labels.area",
            "The label on an area's issue",
            d(format!("{build}-area")),
            Kind::Text(any),
        ),
        q(
            "labels.parent",
            "The label on the parent issue",
            d(format!("{build}-build-parent")),
            Kind::Text(any),
        ),
        q(
            "labels.built",
            "The label on a built area",
            d(format!("{build}-built")),
            Kind::Text(any),
        ),
        q(
            "labels.needs_decision",
            "The label that asks the owner to decide",
            Default::None,
            Kind::Text(any),
        ),
        q(
            "gate.owner",
            "The GitHub account whose comments are rulings",
            Default::None,
            Kind::Text(check_owner),
        ),
        q(
            "gate.session_account",
            "The GitHub account of the sessions' token, which posts their receipts (never the owner's)",
            Default::None,
            Kind::Text(check_session_account),
        ),
        q(
            "gate.required_checks",
            "The required check runs (at least one)",
            Default::None,
            Kind::List(check_required_checks),
        ),
        q(
            "gate.accepted_conclusions",
            "The conclusions that pass for other checks",
            Default::None,
            Kind::List(check_nonempty_items),
        ),
        q(
            "gate.merge_method",
            "The merge method",
            Default::None,
            Kind::Choice(&["merge", "squash", "rebase"]),
        ),
        q(
            "gate.check_minutes",
            "Minutes to wait for checks",
            Default::None,
            Kind::Number(1),
        ),
        q(
            "tamper.folder_links",
            "A link to a folder outside GitHub's tree: refuse, or accept when inside the checkout",
            Default::None,
            Kind::Choice(&["refuse", "inside-checkout"]),
        ),
        q(
            "tamper.submodules",
            "",
            Default::None,
            Kind::Fixed("refuse"),
        ),
        q(
            "protected.extra",
            "Extra protected path patterns",
            Default::None,
            Kind::List(check_nonempty_items),
        ),
        q(
            "guard.forbid_commands",
            "Commands a session may not run (az, gcloud)",
            Default::None,
            Kind::List(check_nonempty_items),
        ),
        q(
            "guard.plugins",
            "The runbook's Claude Code plugins, <plugin>@<marketplace>",
            Default::None,
            Kind::List(check_plugins),
        ),
        q(
            "guard.skills_refused",
            "Skills a session may not use, <plugin>:<skill>, <folder>/<folder>:<skill> or <skill>",
            Default::None,
            Kind::List(check_skills_refused),
        ),
        q(
            "content_repositories",
            "Content repositories the build also changes, one `owner/name = /absolute/path` per line, an empty line to end",
            Default::None,
            Kind::Pairs(check_repo_pair),
        ),
        q(
            CONTENT_ALIASES,
            "The host alias of the deploy key of",
            Default::None,
            Kind::ContentAliases,
        ),
        q(
            "sessions.max_sessions",
            "Sessions per area before giving up",
            Default::None,
            Kind::Number(1),
        ),
        q(
            "sessions.wait_minutes",
            "Minutes to pause after a failed session",
            Default::None,
            Kind::Number(0),
        ),
        q(
            "sessions.limit_wait_hours",
            "Hours one area may wait on usage limits, outages and sign-in retries, in all, across runs (1 to 720; 192 is 8 days)",
            Default::None,
            Kind::Range(1, 720),
        ),
        q(
            "sessions.claude_args",
            "Extra arguments for claude -p",
            Default::None,
            Kind::List(check_claude_args),
        ),
        q(
            "sessions.stop_on_skill_choice",
            "Stop for you when a skill asks for a choice that the rulings, the plan and the runbook leave open (no: the session takes the skill's recommended choice)",
            Default::None,
            Kind::YesNo,
        ),
        q(
            "sessions.effort",
            "The sessions' effort level (empty: the server's, from factoryctl's own settings)",
            Default::None,
            Kind::OptionalChoice(&config::Effort::WORDS),
        ),
        q(
            "sessions.claude_version",
            "The Claude Code version the sessions run, one this factoryctl was tested with, unpacked under /opt/factoryctl/claude (factoryctl setup <build> prints how)",
            Default::None,
            Kind::Choice(crate::commands::version::TESTED_CLAUDE_VERSIONS),
        ),
        q(
            "notify.method",
            "Notifications",
            Default::None,
            Kind::Choice(&["ntfy", "none"]),
        ),
        ntfy(q(
            "notify.ntfy_topic",
            "The ntfy topic (a shared secret: anyone who knows it reads the notifications)",
            Default::None,
            Kind::Text(any),
        )),
        ntfy(q(
            "notify.ntfy_server",
            "The ntfy server, such as https://ntfy.sh",
            Default::None,
            Kind::Text(any),
        )),
        ntfy(q(
            "notify.silent_hours",
            "Notify when the driver has written no log line for this many hours",
            Default::None,
            Kind::Number(1),
        )),
        q(
            "doctor.checks",
            "Extra checks for doctor, each a name, a command and a fix; an empty name ends them",
            Default::None,
            Kind::Checks,
        ),
        q(
            "paths.state",
            "The driver's state folder, absolute, in the driver user's home",
            Default::StateIn("accounts.driver.home"),
            Kind::Text(check_path),
        ),
    ];
    for question in &mut v {
        if let Kind::Fixed(_) = question.kind {
            question.fixed = true;
        }
    }
    v
}

fn say(out: &mut dyn Write, s: &str) -> Result<(), String> {
    write!(out, "{s}").map_err(|e| format!("Cannot write to the terminal: {e}."))?;
    out.flush()
        .map_err(|e| format!("Cannot write to the terminal: {e}."))
}

fn read_line(input: &mut dyn BufRead, out: &mut dyn Write) -> Result<String, String> {
    let mut s = String::new();
    let n = input
        .read_line(&mut s)
        .map_err(|e| format!("Cannot read the answer: {e}."))?;
    if n == 0 {
        say(out, "\n")?;
        return Err(STOPPED.into());
    }
    Ok(s.trim().to_string())
}

fn expand_ids(s: &str) -> Result<Vec<String>, String> {
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if let Some((a, b)) = s.split_once('-')
        && digits(a)
        && digits(b)
    {
        let (lo, hi) = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(lo), Ok(hi)) => (lo, hi),
            _ => return Err(format!("\"{s}\" is too large for a range.")),
        };
        if lo > hi {
            return Err(format!(
                "The range \"{s}\" runs backwards: write it low to high."
            ));
        }
        if hi - lo >= MAX_RANGE {
            return Err(format!(
                "The range \"{s}\" names more than {MAX_RANGE} areas."
            ));
        }
        let width = a.len();
        return Ok((lo..=hi).map(|n| format!("{n:0width$}")).collect());
    }
    let ids: Vec<String> = s.split(',').map(|i| i.trim().to_string()).collect();
    for (i, id) in ids.iter().enumerate() {
        config::check_area_id(id).map_err(|e| format!("{e}."))?;
        if ids[..i].contains(id) {
            return Err(format!("\"{id}\" is listed twice."));
        }
    }
    Ok(ids)
}

fn strings(items: Vec<String>) -> toml::Value {
    toml::Value::Array(items.into_iter().map(toml::Value::String).collect())
}

fn ask_one(
    question: &Question,
    answers: &Answers,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<toml::Value, String> {
    let ctx = Ctx { answers };
    let default = match &question.default {
        Default::HomeOf(key) => match answers.str(key) {
            Some(v) => Default::Suggested(format!("/home/{v}")),
            None => Default::None,
        },
        Default::StateIn(key) => match answers.str(key) {
            Some(v) => Default::Suggested(format!("{v}/.local/state/factoryctl")),
            None => Default::None,
        },
        other => other.clone(),
    };
    let suffix = match &default {
        Default::None | Default::HomeOf(_) | Default::StateIn(_) => String::new(),
        Default::Derived(d) | Default::Suggested(d) => format!(" [{d}]"),
    };
    let options = match question.kind {
        Kind::Choice(c) | Kind::OptionalChoice(c) => format!(" ({})", c.join(" or ")),
        Kind::YesNo => " (yes or no)".to_string(),
        _ => String::new(),
    };
    let prompt = format!("{}{options}{suffix}: ", question.prompt);
    match &question.kind {
        Kind::Pairs(check) => ask_pairs(question, *check, &ctx, input, out),
        Kind::ContentAliases => ask_content_aliases(question, answers, input, out),
        Kind::Checks => {
            say(out, &format!("{}:\n", question.prompt))?;
            let mut list = Vec::new();
            loop {
                say(out, "Check name (empty to end): ")?;
                let name = read_line(input, out)?;
                if name.is_empty() {
                    return Ok(toml::Value::Array(list));
                }
                // The name reaches events and notices (0.2.0, Task 15): asked again until it fits.
                if let Err(e) = crate::config::validate::check_doctor_check_name(&name) {
                    say(out, &format!("{e}.\n"))?;
                    continue;
                }
                let mut t = toml::Table::new();
                t.insert("name".into(), toml::Value::String(name.clone()));
                for (field, label) in [
                    ("command", "Command, run as the build user through sh -c"),
                    ("fix", "What to do when it fails"),
                ] {
                    let value = loop {
                        say(out, &format!("{label}: "))?;
                        let l = read_line(input, out)?;
                        if l.is_empty() {
                            say(out, "An answer is needed.\n")?;
                            continue;
                        }
                        // A fix is one line with no control character (0.2.0, Task 15, review
                        // M4): asked again until it is.
                        if field == "fix"
                            && let Err(e) = crate::config::validate::check_doctor_fix(&name, &l)
                        {
                            say(out, &format!("{e}.\n"))?;
                            continue;
                        }
                        break l;
                    };
                    t.insert(field.into(), toml::Value::String(value));
                }
                list.push(toml::Value::Table(t));
            }
        }
        Kind::List(check) => loop {
            say(
                out,
                &format!(
                    "{} (one per line, an empty line to end):\n",
                    question.prompt
                ),
            )?;
            let mut items: Vec<String> = Vec::new();
            loop {
                let line = read_line(input, out)?;
                if line.is_empty() {
                    break;
                }
                items.push(line);
            }
            match check(&items, &ctx) {
                Ok(()) => return Ok(strings(items)),
                Err(e) => say(out, &format!("{e}\n"))?,
            }
        },
        Kind::Fixed(v) => Ok(toml::Value::String((*v).to_string())),
        // Asked by `ask`, which may leave it out.
        Kind::OptionalChoice(c) => loop {
            say(out, &prompt)?;
            let line = read_line(input, out)?;
            if line.is_empty() || c.contains(&line.as_str()) {
                return Ok(toml::Value::String(line));
            }
            say(out, &format!("Answer {}, or nothing.\n", c.join(" or ")))?;
        },
        Kind::Text(check) => ask_scalar(&prompt, &default, input, out, &|line| {
            check(line, &ctx).map(|()| toml::Value::String(line.to_string()))
        }),
        Kind::Choice(c) => ask_scalar(&prompt, &default, input, out, &|line| {
            if c.contains(&line) {
                Ok(toml::Value::String(line.to_string()))
            } else {
                Err(format!("Answer {}.", c.join(" or ")))
            }
        }),
        Kind::YesNo => ask_scalar(&prompt, &default, input, out, &|line| match line {
            "yes" => Ok(toml::Value::Boolean(true)),
            "no" => Ok(toml::Value::Boolean(false)),
            _ => Err("Answer yes or no.".to_string()),
        }),
        Kind::Number(min) => ask_scalar(&prompt, &default, input, out, &|line| match line
            .parse::<u32>()
        {
            Ok(n) if n >= *min => Ok(toml::Value::Integer(i64::from(n))),
            Ok(_) => Err(format!("The number must be at least {min}.")),
            Err(_) => Err(format!("\"{line}\" is not a whole number.")),
        }),
        Kind::Range(min, max) => ask_scalar(&prompt, &default, input, out, &|line| match line
            .parse::<u32>()
        {
            Ok(n) if (*min..=*max).contains(&n) => Ok(toml::Value::Integer(i64::from(n))),
            Ok(_) => Err(format!("The number must be from {min} to {max}.")),
            Err(_) => Err(format!("\"{line}\" is not a whole number.")),
        }),
        Kind::Ids => ask_scalar(&prompt, &default, input, out, &|line| {
            expand_ids(line).map(strings)
        }),
    }
}

/// The host alias of each content repository's deploy key, asked one by one, by repository name:
/// each is checked against the build's and the ones before it.
fn ask_content_aliases(
    question: &Question,
    answers: &Answers,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<toml::Value, String> {
    let mut earlier: Vec<(String, String)> = answers
        .str("build.deploy_key")
        .map(|alias| ("build.deploy_key".to_string(), alias.to_string()))
        .into_iter()
        .collect();
    let mut aliases = toml::Table::new();
    let repositories = answers
        .get("content_repositories")
        .and_then(|v| v.as_table());
    for repo in repositories.into_iter().flat_map(|t| t.keys()) {
        let key = config::content_key(repo, "deploy_key");
        let prompt = format!("{} {repo}: ", question.prompt);
        let alias = ask_scalar(&prompt, &question.default, input, out, &|line| {
            config::check_deploy_key(&key, line, &earlier)
                .map(|()| toml::Value::String(line.to_string()))
        })?;
        if let Some(a) = alias.as_str() {
            earlier.push((key, a.to_string()));
        }
        aliases.insert(repo.clone(), alias);
    }
    Ok(toml::Value::Table(aliases))
}

/// A question with a pair per line (`key = value`), each pair checked as it is given.
fn ask_pairs(
    question: &Question,
    check: PairCheck,
    ctx: &Ctx,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<toml::Value, String> {
    say(out, &format!("{}:\n", question.prompt))?;
    let mut map = toml::Table::new();
    loop {
        let line = read_line(input, out)?;
        if line.is_empty() {
            return Ok(toml::Value::Table(map));
        }
        let Some((k, v)) = line.split_once('=') else {
            say(out, "Write it as `key = value`, or an empty line to end.\n")?;
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if let Err(e) = check(k, v, ctx, &map) {
            say(out, &format!("{e}\n"))?;
            continue;
        }
        if map.contains_key(k) {
            say(out, &format!("\"{k}\" is already given.\n"))?;
            continue;
        }
        map.insert(k.to_string(), toml::Value::String(v.to_string()));
    }
}

/// A one-line question: the prompt, an empty line taking the default, `parse` turning the line
/// into the value or the reason it is refused (then the question is asked again).
fn ask_scalar(
    prompt: &str,
    default: &Default,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    parse: &dyn Fn(&str) -> Result<toml::Value, String>,
) -> Result<toml::Value, String> {
    loop {
        say(out, prompt)?;
        let mut line = read_line(input, out)?;
        if line.is_empty() {
            match default {
                Default::Derived(d) | Default::Suggested(d) => line = d.clone(),
                Default::None | Default::HomeOf(_) | Default::StateIn(_) => {
                    say(out, "An answer is needed.\n")?;
                    continue;
                }
            }
        }
        match parse(&line) {
            Ok(v) => return Ok(v),
            Err(e) => say(out, &format!("{e}\n"))?,
        }
    }
}

/// Asks each question on `out`, reading one line per answer from `input`; an answer that fails
/// its check is explained and asked again; end of input is an error and nothing is written.
pub fn ask(build: &str, input: &mut dyn BufRead, out: &mut dyn Write) -> Result<Answers, String> {
    let mut answers = Answers::default();
    say(
        out,
        &format!(
            "Questions for build \"{build}\". A list is asked one item per line: an empty line ends it, and an empty first line is an empty list. Area ids are a range (00-13) or a comma list. Enter takes a value in brackets.\n"
        ),
    )?;
    for question in questions(build) {
        if let Some((key, want)) = question.only_if
            && answers.str(key) != Some(want)
        {
            continue;
        }
        let v = ask_one(&question, &answers, input, out)?;
        if matches!(question.kind, Kind::OptionalChoice(_)) && v.as_str() == Some("") {
            continue;
        }
        answers.values.insert(question.key, v);
    }
    Ok(answers)
}

/// The sections of the file in docs/05's M39 example's order, and the keys of each.
const LAYOUT: &[(&str, &[&str])] = &[
    (
        "build",
        &[
            "title",
            "repository",
            "checkout",
            "deploy_key",
            "worktrees",
            "base_branch",
            "integration_branch",
            "stop_on_base_change",
            "runbook",
        ],
    ),
    (
        "areas",
        &[
            "ids",
            "branch",
            "issue_title_prefix",
            "issues_by",
            "plans_by",
            "stop_on_plan_change",
        ],
    ),
    ("areas.plans", &[]),
    ("labels", &["area", "parent", "built", "needs_decision"]),
    (
        "gate",
        &[
            "owner",
            "session_account",
            "required_checks",
            "accepted_conclusions",
            "merge_method",
            "check_minutes",
        ],
    ),
    ("tamper", &["folder_links", "submodules"]),
    ("protected", &["extra"]),
    ("guard", &["forbid_commands", "plugins", "skills_refused"]),
    (
        "sessions",
        &[
            "max_sessions",
            "wait_minutes",
            "limit_wait_hours",
            "claude_args",
            "stop_on_skill_choice",
            "effort",
            "claude_version",
        ],
    ),
    (
        "home",
        &["binds", "read_only_binds", "playwright_browsers_path"],
    ),
    ("content_repositories", &[]),
    (
        "notify",
        &["method", "ntfy_topic", "ntfy_server", "silent_hours"],
    ),
    ("doctor", &["checks"]),
    ("paths", &["state"]),
];

/// The config's text from the answers: docs/05's order, no comments, every value through `toml`.
/// A key whose answer is the default that follows from the build's name is left out. With the
/// owner's plans `[areas.plans]` is written empty: the plans are approved later.
pub fn render(build: &str, a: &Answers) -> String {
    let derived: BTreeMap<&str, String> = questions(build)
        .into_iter()
        .filter_map(|q| match q.default {
            Default::Derived(d) => Some((q.key, d)),
            _ => None,
        })
        .collect();
    let mut s = format!(
        "format = {}\n\n[accounts]\n",
        crate::commands::version::CONFIG_FORMAT
    );
    for role in ["build", "driver"] {
        let mut t = toml::Table::new();
        for field in ["user", "home"] {
            if let Some(v) = a.get(&format!("accounts.{role}.{field}")) {
                t.insert(field.to_string(), v.clone());
            }
        }
        s.push_str(&format!("{role} = {}\n", toml::Value::Table(t)));
    }
    for (section, keys) in LAYOUT {
        if *section == "areas.plans" && a.str("areas.plans_by") != Some("owner") {
            continue;
        }
        s.push_str(&format!("\n[{section}]\n"));
        if *section == "content_repositories" {
            if let Some(t) = a.get("content_repositories").and_then(|v| v.as_table()) {
                let aliases = a.get(CONTENT_ALIASES).and_then(|v| v.as_table());
                for (repo, checkout) in t {
                    let mut entry = toml::Table::new();
                    entry.insert("checkout".into(), checkout.clone());
                    if let Some(alias) = aliases.and_then(|t| t.get(repo)) {
                        entry.insert("deploy_key".into(), alias.clone());
                    }
                    s.push_str(&format!(
                        "{} = {}\n",
                        toml::Value::String(repo.clone()),
                        toml::Value::Table(entry)
                    ));
                }
            }
            continue;
        }
        for key in *keys {
            let full = format!("{section}.{key}");
            let Some(v) = a.get(&full) else { continue };
            if derived.get(full.as_str()).map(String::as_str) == v.as_str() && v.as_str().is_some()
            {
                continue;
            }
            s.push_str(&format!("{key} = {v}\n"));
        }
    }
    s
}

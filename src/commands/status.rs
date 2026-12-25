//! `factoryctl status <build> [--json]`: the driver's state, and each area read from GitHub.
//! Read-only. A part that could not be read says so; it is never shown as an empty value.

use super::{Env, Read, Style, plain};
use crate::config::BuildConfig;
use crate::driver::{BaseChange, base_changes};
use crate::events::{Envelope, FORMAT, base_change_names, render_text};
use crate::gate::built::{Built, is_built};
use crate::github::area::{
    CheckRuns, area_branch, area_issues, area_pr, check_runs, has_label, numbers, pr_detail, repo,
    str_of,
};
use crate::github::{Gh, GhError, Method, enc, parse_time};
use crate::protected::Protected;
use crate::state::{Counts, DriverStatus, Mode, Totals, UsageRecord, read_stop};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Write;

#[derive(Debug, Serialize)]
pub struct DriverPart {
    pub running: Option<bool>,
    pub run: Option<String>,
    pub mode: Option<&'static str>,
    pub area: Option<String>,
    pub session: Option<u32>,
    pub session_started: Option<String>,
    pub last_exit: Option<i32>,
    /// The pending stop's mode.
    pub stop: Option<String>,
    /// The area a pending stop names (0.4.0, #114); omitted when it names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_after: Option<String>,
    pub accept_config_pending: Option<bool>,
    /// Sessions granted beyond `max_sessions`, per area; only areas with a grant.
    pub grants: Option<BTreeMap<String, u32>>,
    /// Why the driver is waiting out a failed session (`usage_limit`, `service`, `account`,
    /// `github`), from `driver.json`; `null` when it is not.
    pub waiting: Option<String>,
    /// When that wait ends.
    pub wait_until: Option<String>,
    /// The minutes each area has waited on limits, outages and sign-in retries, and has left
    /// (`limit_wait_hours` and `grant wait` together); only areas that waited or were granted.
    pub waits: Option<BTreeMap<String, WaitPart>>,
    pub last_event: Option<String>,
    /// Each area's tokens and cost, across runs, from `usage.json` (0.3.0, #82): only areas of the
    /// build with a session recorded. The cost is Claude Code's own estimate at list prices.
    pub usage: Option<BTreeMap<String, Totals>>,
    /// The build holding the server lock (choice 3, #80), this one or another, or `?` when the
    /// name it wrote is not a build name; `null` while none does, or when it cannot be read
    /// (named in `unreadable` as `server_lock`).
    pub server_lock_held_by: Option<String>,
    /// Field name to why it could not be read.
    pub unreadable: BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
pub struct WaitPart {
    pub used_minutes: u32,
    pub left_minutes: u64,
}

#[derive(Debug, Serialize)]
pub struct CommitPart {
    pub sha: String,
    pub date: String,
}

#[derive(Debug, Serialize)]
pub struct AreaPart {
    pub area: String,
    /// `built`, `in_progress`, `blocked`, `not_started` or `unreadable`.
    pub state: &'static str,
    pub issue: Option<u64>,
    pub pr: Option<u64>,
    /// `passing`, `failing` or `pending`, for an open PR.
    pub checks: Option<&'static str>,
    pub last_commit: Option<CommitPart>,
    /// Commits the area branch lacks from the integration branch; none without a branch.
    pub behind_integration: Option<u64>,
    /// Why `behind_integration` could not be read (a GitHub error other than a missing branch):
    /// only that figure is unreadable, the rest of the area is shown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub behind_error: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct IntegrationPart {
    pub branch: String,
    pub base: String,
    pub behind_by: Option<u64>,
    pub ahead_by: Option<u64>,
    pub error: Option<String>,
}

/// The protected files changed on the base branch that the integration branch does not have (0.3.0,
/// #84), for the whole build.
#[derive(Debug, Serialize)]
pub struct BaseChangesPart {
    /// All of them; `null` when they could not be read.
    pub files: Option<Vec<BaseChange>>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub driver: DriverPart,
    pub areas: Vec<AreaPart>,
    pub integration: IntegrationPart,
    pub base_changes: BaseChangesPart,
}

fn take<T>(into: &mut BTreeMap<String, String>, user: &str, field: &str, r: Read<T>) -> Option<T> {
    r.or_note(user, |why| {
        into.insert(field.to_string(), why);
    })
}

fn driver_part(env: &Env, user: &str) -> DriverPart {
    let mut unreadable = BTreeMap::new();
    let running = take(
        &mut unreadable,
        user,
        "running",
        Read::from_state(crate::state::RunLock::is_held_in(
            env.lock_dir,
            &env.cfg.name,
        )),
    );
    let status = take(
        &mut unreadable,
        user,
        "driver.json",
        Read::from_state(DriverStatus::read(env.paths)),
    )
    .flatten();
    let stop = take(
        &mut unreadable,
        user,
        "stop",
        Read::from_state(read_stop(env.paths)),
    )
    .flatten();
    let accept = take(
        &mut unreadable,
        user,
        "accept_config_pending",
        match std::fs::metadata(env.paths.accept_config()) {
            Ok(_) => Read::Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Read::Ok(false),
            Err(e) => Read::from_io(&env.paths.accept_config(), Err(e)),
        },
    );
    let counts = take(
        &mut unreadable,
        user,
        "grants",
        Read::from_state(Counts::load(env.paths)),
    );
    let grants = counts.as_ref().map(|c| {
        env.cfg
            .areas
            .ids
            .iter()
            .filter(|a| c.granted(a) > 0)
            .map(|a| (a.clone(), c.granted(a)))
            .collect::<BTreeMap<_, _>>()
    });
    let cap = env.cfg.sessions.limit_wait_hours;
    let waits = counts.as_ref().map(|c| {
        env.cfg
            .areas
            .ids
            .iter()
            .filter(|a| c.waited_minutes(a) > 0 || c.wait_granted_minutes(a) > 0)
            .map(|a| {
                (
                    a.clone(),
                    WaitPart {
                        used_minutes: c.waited_minutes(a),
                        left_minutes: c.wait_left(a, cap),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>()
    });
    let log = env.paths.driver_log();
    let last_event = take(
        &mut unreadable,
        user,
        "last_event",
        match std::fs::read(&log) {
            Ok(bytes) => Read::Ok(String::from_utf8_lossy(&bytes).lines().rev().find_map(|l| {
                match serde_json::from_str::<Envelope>(l) {
                    Ok(e) if e.format == FORMAT => Some(plain(&render_text(&e))),
                    _ => None,
                }
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Read::Ok(None),
            Err(e) => Read::from_io(&log, Err(e)),
        },
    )
    .flatten();
    let usage = take(
        &mut unreadable,
        user,
        "usage",
        Read::from_state(UsageRecord::load(env.paths)),
    )
    .map(|record| {
        env.cfg
            .areas
            .ids
            .iter()
            .map(|a| (a.clone(), record.area(a)))
            .filter(|(_, t)| t.sessions > 0)
            .collect::<BTreeMap<_, _>>()
    });
    let server_lock_held_by = match env.server_lock.probe() {
        Ok(holder) => holder,
        Err(why) => {
            unreadable.insert("server_lock".to_string(), why);
            None
        }
    };
    DriverPart {
        running,
        run: status.as_ref().map(|s| s.run.clone()),
        mode: status.as_ref().map(|s| match s.mode {
            Mode::Foreground => "foreground",
            Mode::Background => "background",
        }),
        area: status.as_ref().and_then(|s| s.area.clone()),
        session: status.as_ref().and_then(|s| s.session),
        session_started: status.as_ref().and_then(|s| s.session_started.clone()),
        last_exit: status.as_ref().and_then(|s| s.last_exit),
        stop: stop.as_ref().map(|s| s.mode.as_str().to_string()),
        stop_after: stop.and_then(|s| s.after),
        accept_config_pending: accept,
        grants,
        waiting: status
            .as_ref()
            .and_then(|s| s.waiting.as_ref().map(|w| w.as_str().to_string())),
        wait_until: status.as_ref().and_then(|s| s.wait_until.clone()),
        waits,
        last_event,
        usage,
        server_lock_held_by,
        unreadable,
    }
}

/// `passing` only when every required check is there and succeeded, and every other run is
/// finished and accepted; `failing` as soon as one finished run is not.
fn checks_summary(cfg: &BuildConfig, runs: &CheckRuns) -> &'static str {
    let done = |r: &crate::github::area::CheckRun| r.status == "completed";
    let accepted = |r: &crate::github::area::CheckRun| {
        r.conclusion
            .as_ref()
            .is_some_and(|c| cfg.gate.accepted_conclusions.contains(c))
    };
    // As the gate: a required check must conclude `success`; any other run, in
    // `accepted_conclusions`.
    let required = |r: &crate::github::area::CheckRun| cfg.gate.required_checks.contains(&r.name);
    let red = |r: &crate::github::area::CheckRun| {
        if required(r) {
            r.conclusion.as_deref() != Some("success")
        } else {
            !accepted(r)
        }
    };
    if runs.runs.iter().any(|r| done(r) && red(r)) {
        return "failing";
    }
    let complete = runs.runs.len() as u64 == runs.total;
    let finished = runs.runs.iter().all(done);
    let required_present = cfg
        .gate
        .required_checks
        .iter()
        .all(|n| runs.runs.iter().any(|r| &r.name == n));
    if complete && finished && required_present && !runs.runs.is_empty() {
        "passing"
    } else {
        "pending"
    }
}

/// `compare/<base>...<head>`: `/` stays between a branch's segments, each segment is encoded.
fn compare_path(cfg: &BuildConfig, base: &str, head: &str) -> String {
    crate::github::history::compare_path(&cfg.repository, base, head)
}

/// How many commits the area branch is behind the integration branch; a 404 (no branch) is none.
fn behind_integration(gh: &dyn Gh, cfg: &BuildConfig, area: &str) -> Result<Option<u64>, GhError> {
    let path = compare_path(cfg, &cfg.integration_branch, &area_branch(cfg, area));
    match gh.call(Method::Get, &path, &[]) {
        Ok(v) => v
            .get("behind_by")
            .and_then(serde_json::Value::as_u64)
            .map(Some)
            .ok_or_else(|| GhError {
                status: None,
                message: "the comparison has no number \"behind_by\"".to_string(),
                kind: crate::github::GhErrorKind::Other,
            }),
        Err(e) if e.status == Some(404) => Ok(None),
        Err(e) => Err(e),
    }
}

fn last_commit(gh: &dyn Gh, cfg: &BuildConfig, area: &str) -> Result<Option<CommitPart>, GhError> {
    let path = format!("{}/branches/{}", repo(cfg), enc(&area_branch(cfg, area)));
    let v = match gh.call(Method::Get, &path, &[]) {
        Ok(v) => v,
        Err(e) if e.status == Some(404) => return Ok(None),
        Err(e) => return Err(e),
    };
    let bad = |what: &str| GhError {
        status: None,
        message: format!("the branch of area {area} has no {what}"),
        kind: crate::github::GhErrorKind::Other,
    };
    let commit = v.get("commit").ok_or_else(|| bad("commit"))?;
    let sha = str_of(commit, "sha", "a branch's commit")?.to_string();
    let date = commit
        .pointer("/commit/committer/date")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| bad("commit date"))?;
    parse_time(date)?;
    Ok(Some(CommitPart {
        sha,
        date: date.to_string(),
    }))
}

fn area_inner(gh: &dyn Gh, cfg: &BuildConfig, area: &str) -> Result<AreaPart, GhError> {
    let mut part = AreaPart {
        area: area.to_string(),
        state: "not_started",
        issue: None,
        pr: None,
        checks: None,
        last_commit: None,
        behind_integration: None,
        behind_error: None,
        error: None,
    };
    let issues = area_issues(gh, cfg, area)?;
    if issues.len() > 1 {
        part.state = "unreadable";
        part.error = Some(format!(
            "more than one issue is the area's ({}): retitle all but one, or take the area label off",
            numbers(&issues)
        ));
        return Ok(part);
    }
    let Some(issue) = issues.into_iter().next() else {
        return Ok(part);
    };
    part.issue = Some(issue.number);
    match is_built(gh, cfg, area, &issue)? {
        Built::Yes { pr } => {
            part.state = "built";
            part.pr = Some(pr);
            return Ok(part);
        }
        Built::LabelWithoutMerge => {
            part.state = "unreadable";
            part.error = Some(
                "the built label is set but no merged pull request of the area was found"
                    .to_string(),
            );
            return Ok(part);
        }
        Built::No => {}
    }
    if has_label(&issue.labels, &cfg.labels.needs_decision) {
        part.state = "blocked";
        return Ok(part);
    }
    part.state = "in_progress";
    if let Some(pr) = area_pr(gh, cfg, area)? {
        part.pr = Some(pr.number);
        let detail = pr_detail(gh, cfg, pr.number)?;
        part.checks = Some(checks_summary(cfg, &check_runs(gh, cfg, &detail.head_sha)?));
    }
    part.last_commit = last_commit(gh, cfg, area)?;
    // An issue alone (no branch, no pull request) is an area nobody has started (0.2.2, #55).
    if part.pr.is_none() && part.last_commit.is_none() {
        part.state = "not_started";
        return Ok(part);
    }
    match behind_integration(gh, cfg, area) {
        Ok(n) => part.behind_integration = n,
        Err(e) => part.behind_error = Some(e.to_string()),
    }
    Ok(part)
}

fn integration_part(gh: &dyn Gh, cfg: &BuildConfig) -> IntegrationPart {
    let path = compare_path(cfg, &cfg.base_branch, &cfg.integration_branch);
    let number = |v: &serde_json::Value, key: &str| {
        v.get(key)
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| GhError {
                status: None,
                message: format!("the comparison has no number \"{key}\""),
                kind: crate::github::GhErrorKind::Other,
            })
    };
    let result = gh
        .call(Method::Get, &path, &[])
        .and_then(|v| Ok((number(&v, "behind_by")?, number(&v, "ahead_by")?)));
    let (behind_by, ahead_by, error) = match result {
        Ok((b, a)) => (Some(b), Some(a), None),
        Err(e) => (None, None, Some(e.to_string())),
    };
    IntegrationPart {
        branch: cfg.integration_branch.clone(),
        base: cfg.base_branch.clone(),
        behind_by,
        ahead_by,
        error,
    }
}

fn base_changes_part(gh: &dyn Gh, cfg: &BuildConfig) -> BaseChangesPart {
    let read = Protected::for_build(cfg)
        .and_then(|protected| base_changes(gh, cfg, &protected).map_err(|(why, _)| why));
    let (files, error) = match read {
        Ok(files) => (Some(files), None),
        Err(e) => (None, Some(e)),
    };
    BaseChangesPart { files, error }
}

/// Gathers the whole status.
pub fn gather(env: &Env, gh: &dyn Gh, user: &str) -> Status {
    let areas = env
        .cfg
        .areas
        .ids
        .iter()
        .map(|a| {
            area_inner(gh, env.cfg, a).unwrap_or_else(|e| AreaPart {
                area: a.clone(),
                state: "unreadable",
                issue: None,
                pr: None,
                checks: None,
                last_commit: None,
                behind_integration: None,
                behind_error: None,
                error: Some(e.to_string()),
            })
        })
        .collect();
    Status {
        driver: driver_part(env, user),
        areas,
        integration: integration_part(gh, env.cfg),
        base_changes: base_changes_part(gh, env.cfg),
    }
}

/// The first seven characters of a SHA from GitHub, made plain.
fn short(sha: &str) -> String {
    plain(sha.get(..7).unwrap_or(sha))
}

pub fn run(
    env: &Env,
    gh: &dyn Gh,
    user: &str,
    json: bool,
    style: Style,
    out: &mut dyn Write,
) -> Result<(), String> {
    let status = gather(env, gh, user);
    let io = |e: std::io::Error| e.to_string();
    if json {
        let text = serde_json::to_string_pretty(&status).map_err(|e| e.to_string())?;
        return writeln!(out, "{text}").map_err(io);
    }
    let d = &status.driver;
    let said = |field: &str| {
        d.unreadable
            .get(field)
            .map(|w| style.yellow(&plain(w)))
            .unwrap_or_default()
    };
    writeln!(out, "Build {} ({})", env.cfg.name, env.cfg.repository).map_err(io)?;
    match d.running {
        Some(true) => writeln!(out, "Driver: {}", style.green("running")),
        Some(false) => writeln!(out, "Driver: not running"),
        None => writeln!(out, "Driver: {}", said("running")),
    }
    .map_err(io)?;
    // Another build running holds the server lock (choice 3, #80): this one's run is refused.
    if let Some(holder) = d.server_lock_held_by.as_deref()
        && holder != env.cfg.name
    {
        let line = format!(
            "build {holder} is running; run {} is refused until it ends",
            env.cfg.name
        );
        writeln!(out, "Server: {}", style.yellow(&line)).map_err(io)?;
    } else if d.unreadable.contains_key("server_lock") {
        writeln!(out, "Server: {}", said("server_lock")).map_err(io)?;
    }
    if let Some(why) = d.unreadable.get("driver.json") {
        writeln!(out, "  run: {}", style.yellow(&plain(why))).map_err(io)?;
    } else if let Some(run) = &d.run {
        let when = if d.running == Some(true) {
            "now"
        } else {
            "last known"
        };
        let mut line = format!("  {when}: run started {}", plain(run));
        if let Some(m) = d.mode {
            line.push_str(&format!(", {m}"));
        }
        if let Some(a) = &d.area {
            line.push_str(&format!(", area {}", plain(a)));
        }
        if let Some(n) = d.session {
            line.push_str(&format!(", session {n}"));
        }
        if let Some(t) = &d.session_started {
            line.push_str(&format!(" (started {})", plain(t)));
        }
        if let Some(c) = d.last_exit {
            line.push_str(&format!(", last exit {c}"));
        }
        writeln!(out, "{line}").map_err(io)?;
    }
    match (&d.stop, d.unreadable.get("stop")) {
        (_, Some(why)) => writeln!(out, "  stop: {}", style.yellow(&plain(why))),
        (Some(m), None) => {
            let text = match &d.stop_after {
                Some(a) => format!("{m} after {}", plain(a)),
                None => m.clone(),
            };
            writeln!(out, "  stop: {} pending", style.yellow(&text))
        }
        (None, None) => writeln!(out, "  stop: none pending"),
    }
    .map_err(io)?;
    match (
        d.accept_config_pending,
        d.unreadable.get("accept_config_pending"),
    ) {
        (_, Some(why)) => writeln!(out, "  accept config: {}", style.yellow(&plain(why))),
        (Some(true), None) => writeln!(
            out,
            "  accept config: requested, applies at the next session"
        ),
        _ => writeln!(out, "  accept config: none pending"),
    }
    .map_err(io)?;
    match (&d.grants, d.unreadable.get("grants")) {
        (_, Some(why)) => writeln!(out, "  grants: {}", style.yellow(&plain(why))),
        (Some(g), None) if !g.is_empty() => {
            let list: Vec<String> = g
                .iter()
                .map(|(a, n)| format!("area {}: {n}", plain(a)))
                .collect();
            writeln!(out, "  grants: {}", list.join(", "))
        }
        _ => writeln!(out, "  grants: none"),
    }
    .map_err(io)?;
    if let Some(why) = &d.waiting {
        let until = d
            .wait_until
            .as_ref()
            .map(|u| format!(" until {}", plain(u)))
            .unwrap_or_default();
        writeln!(
            out,
            "  waiting: {}",
            style.yellow(&format!("after {}{until}", plain(why)))
        )
        .map_err(io)?;
    }
    let cap = env.cfg.sessions.limit_wait_hours;
    match (&d.waits, d.unreadable.get("grants")) {
        (_, Some(why)) => writeln!(out, "  limit waits: {}", style.yellow(&plain(why))),
        (Some(w), None) if !w.is_empty() => {
            let list: Vec<String> = w
                .iter()
                .map(|(a, p)| {
                    format!(
                        "area {}: {} used, {} left",
                        plain(a),
                        crate::events::minutes_text(u64::from(p.used_minutes)),
                        crate::events::minutes_text(p.left_minutes)
                    )
                })
                .collect();
            writeln!(out, "  limit waits: {}", list.join(", "))
        }
        _ => writeln!(out, "  limit waits: none used ({cap} h per area)"),
    }
    .map_err(io)?;
    match (&d.last_event, d.unreadable.get("last_event")) {
        (_, Some(why)) => writeln!(out, "  last event: {}", style.yellow(&plain(why))),
        (Some(e), None) => writeln!(out, "  last event: {e}"),
        (None, None) => writeln!(out, "  last event: none yet"),
    }
    .map_err(io)?;
    writeln!(out, "Areas:").map_err(io)?;
    let i_branch = &status.integration.branch;
    for a in &status.areas {
        let text = match a.state {
            "built" => format!("built (PR #{})", a.pr.unwrap_or_default()),
            "blocked" => style.yellow(&format!(
                "blocked: issue #{} needs a decision",
                a.issue.unwrap_or_default()
            )),
            "not_started" => "not started".to_string(),
            "unreadable" => style.red(&format!(
                "could not read: {}",
                plain(a.error.as_deref().unwrap_or("unknown"))
            )),
            _ => {
                let pr = match (a.pr, a.checks) {
                    (Some(n), Some(c)) => format!("PR #{n}, checks {c}"),
                    _ => "no PR yet".to_string(),
                };
                let commit = match &a.last_commit {
                    Some(c) => {
                        let behind = match (&a.behind_error, a.behind_integration) {
                            (Some(e), _) => {
                                format!(", behind {i_branch}: could not read ({})", plain(e))
                            }
                            (None, n) => {
                                n.map_or(String::new(), |n| format!(", {n} behind {i_branch}"))
                            }
                        };
                        format!(
                            "last commit {} at {}{behind}",
                            short(&c.sha),
                            plain(&c.date)
                        )
                    }
                    None => "no branch yet".to_string(),
                };
                format!("in progress: {pr}; {commit}")
            }
        };
        writeln!(out, "  {}  {text}", a.area).map_err(io)?;
    }
    match (&d.usage, d.unreadable.get("usage")) {
        (_, Some(why)) => writeln!(
            out,
            "Tokens and cost: {}",
            style.yellow(&format!("could not read: {}", plain(why)))
        ),
        (Some(areas), None) => {
            let mut text = String::from(
                "Tokens and cost (Claude Code's own estimate at list prices; under a subscription \
                 nothing is billed by it):\n",
            );
            if areas.is_empty() {
                text.push_str("  none recorded\n");
            }
            for (a, t) in areas {
                text.push_str(&format!(
                    "  {}  {}\n",
                    plain(a),
                    plain(&crate::events::totals_text(t))
                ));
            }
            write!(out, "{text}")
        }
        (None, None) => writeln!(out, "Tokens and cost: unknown"),
    }
    .map_err(io)?;
    let i = &status.integration;
    match (&i.error, i.behind_by, i.ahead_by) {
        (Some(e), _, _) => writeln!(
            out,
            "Integration branch {}: {}",
            i.branch,
            style.red(&format!("could not read: {}", plain(e)))
        ),
        (None, Some(b), Some(a)) => writeln!(
            out,
            "Integration branch {}: {b} behind and {a} ahead of {}",
            i.branch, i.base
        ),
        _ => writeln!(out, "Integration branch {}: unknown", i.branch),
    }
    .map_err(io)?;
    let changes = &status.base_changes;
    let said = match (&changes.error, &changes.files) {
        (Some(e), _) => style.red(&format!("could not read: {}", plain(e))),
        (None, Some(files)) if !files.is_empty() => style.yellow(&plain(&base_change_names(files))),
        _ => "none".to_string(),
    };
    writeln!(
        out,
        "Protected files changed on {} that {} does not have: {said}",
        i.base, i.branch
    )
    .map_err(io)
}

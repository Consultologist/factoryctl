//! The sessions' logins, checked after each session (0.2.0, Task 15; docs/04, "The login
//! check"; decisions 2 and 8 of 2026-12-01).
//!
//! A session can exit 0 after its GitHub token or a deploy key failed. So before anything is marked
//! read, merged, or another session starts, the step after a session asks the build user's side of
//! `doctor` (the existing request: a new unit with fresh copies of the same credentials, never in a
//! session's home) and reads each row's reason, the word in square brackets of `✗ <name> [<why>]:
//! <fix>`. Only the rows this config makes are accepted, each exactly once, with an exit code that
//! matches them and no other line; anything else is `unclear`. Only row names and the four words
//! ever reach an event or a notice: never a line's text.

use super::failed::{github_wait, pause};
use super::{Driver, Step, interrupt, obey, owner, spend_request};
use crate::config::BuildConfig;
use crate::events::{OwnerReason, WaitWhy};
use crate::session::{DoctorFailure, DoctorRowReason};
use crate::state::DriverStatus;

/// Task 7's row: the sessions' Claude account brings no organisation policy (decision 19). The
/// build user's `doctor` always makes it, right after `claude login`, so it is expected like the
/// others: an answer without it is not read.
pub const ORGANISATION_POLICY: &str = "organisation policy";

/// How many `unclear` answers in a row stop the run.
const UNCLEAR_MAX: u32 = 3;

/// What the build user's answer says of the sessions' logins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginVerdict {
    /// Every row passed.
    Pass,
    /// Stop for the owner at once (`session_login`): the rows, each with its word.
    Stop(String),
    /// A row could not reach its service: the capped wait (`github`), then the check again.
    Unreachable(String),
    /// Nothing can be told: again after a minute; the third in a row stops.
    Unclear(String),
}

/// The rows the build user's `doctor` makes for `cfg`, in its order: `claude login`,
/// `organisation policy`, `gh login`, `signing`, one `deploy key <repo>` per repository, then the
/// `[doctor] checks`.
pub fn expected_rows(cfg: &BuildConfig) -> Vec<String> {
    let mut rows: Vec<String> = ["claude login", ORGANISATION_POLICY, "gh login", "signing"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    rows.extend(
        cfg.home
            .deploy_keys
            .iter()
            .map(|(full, _)| format!("deploy key {full}")),
    );
    rows.extend(cfg.doctor_checks.iter().map(|c| c.name.clone()));
    rows
}

/// What a row of each kind may say, and what it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    /// `gh login`: any of the four.
    GhLogin,
    /// `deploy key <repo>`: rejected, unreachable or unclear.
    DeployKey,
    /// `signing`, `claude login`, `organisation policy`: failed or unclear; failed stops.
    Own,
    /// A `[doctor] checks` entry: failed or unclear; failed stops unless a row is unreachable.
    Config,
}

impl RowKind {
    fn of(name: &str) -> RowKind {
        match name {
            "gh login" => RowKind::GhLogin,
            "claude login" | "signing" | ORGANISATION_POLICY => RowKind::Own,
            n if n.starts_with("deploy key ") => RowKind::DeployKey,
            _ => RowKind::Config,
        }
    }

    fn allows(self, why: DoctorRowReason) -> bool {
        use DoctorRowReason::*;
        match self {
            RowKind::GhLogin => true,
            RowKind::DeployKey => matches!(why, Rejected | Unreachable | Unclear),
            RowKind::Own | RowKind::Config => matches!(why, Failed | Unclear),
        }
    }
}

/// One line of the answer: the row's name and its reason (`None` for a pass).
fn parse_line(line: &str) -> Option<(&str, Option<DoctorRowReason>)> {
    if let Some(name) = line.strip_prefix("✓ ") {
        return Some((name, None));
    }
    let rest = line.strip_prefix("✗ ")?;
    let (name, after) = rest.split_once(" [")?;
    let (word, _) = after.split_once("]: ")?;
    Some((name, Some(DoctorRowReason::parse(word)?)))
}

/// The verdict on the build user's answer `lines`, exit `code`, for the rows `expected` (the
/// config's, [`expected_rows`], [`ORGANISATION_POLICY`] among them). The answer is
/// taken only when it has each expected row exactly once, no other line, and an exit code of 0
/// when every row passed and 1 otherwise; else it is `Unclear`. Then, in this order:
/// 1. any `rejected`, or a `failed` `signing`, `claude login`, `gh login` or `organisation
///    policy`: `Stop`; so is a `failed` check of the config's, unless a row is `unreachable`,
///    which may be its cause (it then counts as `unclear`);
/// 2. any `unreachable`: `Unreachable`;
/// 3. any `unclear`: `Unclear`;
/// 4. `Pass`.
pub fn judge_login(lines: &[String], code: i32, expected: &[String]) -> LoginVerdict {
    let malformed = || {
        LoginVerdict::Unclear(
            "the build user's doctor answer could not be read (a missing, repeated, unknown or \
             extra line, or an exit code that does not match its lines)"
                .to_string(),
        )
    };
    let mut rows: Vec<(&str, Option<DoctorRowReason>)> = Vec::new();
    for line in lines {
        let Some((name, why)) = parse_line(line) else {
            return malformed();
        };
        let known = expected.iter().any(|e| e == name);
        if !known || rows.iter().any(|(n, _)| *n == name) {
            return malformed();
        }
        if let Some(w) = why
            && !RowKind::of(name).allows(w)
        {
            return malformed();
        }
        rows.push((name, why));
    }
    if expected.iter().any(|e| !rows.iter().any(|(n, _)| n == e)) {
        return malformed();
    }
    let failed_any = rows.iter().any(|(_, w)| w.is_some());
    if code != i32::from(failed_any) {
        return malformed();
    }
    let named = |pick: &dyn Fn(RowKind, DoctorRowReason) -> bool| -> Vec<String> {
        rows.iter()
            .filter_map(|(n, w)| {
                w.filter(|w| pick(RowKind::of(n), *w))
                    .map(|w| format!("{n} {}", w.as_str()))
            })
            .collect()
    };
    use DoctorRowReason::*;
    let unreachable = rows.iter().any(|(_, w)| *w == Some(Unreachable));
    let stops = named(&|k, w| {
        w == Rejected
            || (w == Failed && matches!(k, RowKind::GhLogin | RowKind::Own))
            || (w == Failed && k == RowKind::Config && !unreachable)
    });
    if !stops.is_empty() {
        return LoginVerdict::Stop(stops.join(", "));
    }
    if unreachable {
        return LoginVerdict::Unreachable(named(&|_, w| w == Unreachable).join(", "));
    }
    let unclear = named(&|_, w| w == Unclear);
    if !unclear.is_empty() {
        return LoginVerdict::Unclear(unclear.join(", "));
    }
    LoginVerdict::Pass
}

/// What the login check after a session asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Login {
    /// The process check, then the build user's `doctor`.
    Full,
    /// The process check alone: after a session that never started because the organisation's
    /// settings could not be loaded (0.2.0, Task 13), whose `doctor` would only meet the same
    /// failing fetch. The capped wait follows.
    ProcessesOnly,
}

/// The login check of the step after session `session` of `area`: the build user must have no
/// process; then its `doctor`, carrying a pending accept request as a session start would (its
/// `accepted` line spent exactly as a session's, decision 16), read by [`judge_login`]. A `Stop`
/// or a refusal by the root step stops for the owner; `Unreachable` waits (`github`, charged to
/// `area`) and checks again; `Unclear` checks again after a minute, the third in a row stops. A
/// signal, `stop abort` or `stop session` during it ends the run (the step's file is kept, so the
/// next run checks first). With [`Login::ProcessesOnly`], the process check alone.
pub(super) fn login_check(
    d: &Driver,
    area: &str,
    session: u32,
    status: &mut DriverStatus,
    last_why: &mut Option<WaitWhy>,
    login: Login,
) -> Step {
    let expected = expected_rows(d.cfg);
    let log = d.paths.session_log(area, d.clock.now());
    let mut unclear = 0;
    loop {
        let user = &d.cfg.build_user;
        match d.probe.build_user_processes(user) {
            Ok(pids) if pids.is_empty() => {}
            Ok(pids) => {
                let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
                return owner(
                    d,
                    area,
                    OwnerReason::StrayProcess,
                    format!(
                        "processes of {user} are running after session {session}: {}",
                        pids.join(", ")
                    ),
                );
            }
            Err(e) => {
                return owner(
                    d,
                    area,
                    OwnerReason::StrayProcess,
                    format!("cannot tell whether processes of {user} are running: {e}"),
                );
            }
        }
        if login == Login::ProcessesOnly {
            return Ok(());
        }
        let watch = || d.clock.interrupted();
        let answer = d
            .starter
            .doctor_watched(&d.cfg.name, &watch, &|| super::now_text(d));
        let refusal = match &answer.result {
            Err(DoctorFailure::Refused(why)) => Some(why.as_str()),
            _ => None,
        };
        let spent = spend_request(d, &log, answer.accepted.clone(), refusal)?;
        super::journal_missed(d, area, "doctor", answer.unjournaled.as_ref(), &log)?;
        if let Err(e) = spent {
            return owner(d, area, OwnerReason::Config, e);
        }
        let verdict = match answer.result {
            Err(DoctorFailure::Interrupted(i)) => return interrupt(d, i),
            Err(DoctorFailure::Refused(reason)) => return refused(d, area, session, &reason),
            Err(DoctorFailure::LateRefused(_)) => LoginVerdict::Unclear(
                "the build user's side refused the doctor request (its own line, unverified)"
                    .to_string(),
            ),
            Err(DoctorFailure::TimedOut) => {
                LoginVerdict::Unclear("the build user's doctor did not finish in time".to_string())
            }
            Err(DoctorFailure::Failed(_)) => {
                LoginVerdict::Unclear("the build user's doctor could not be run".to_string())
            }
            Ok((lines, code)) => judge_login(&lines, code, &expected),
        };
        match verdict {
            LoginVerdict::Pass => return Ok(()),
            LoginVerdict::Stop(rows) => {
                return owner(
                    d,
                    area,
                    OwnerReason::SessionLogin,
                    format!(
                        "the sessions' logins, checked after session {session}: {rows}; nothing \
                         was marked read"
                    ),
                );
            }
            LoginVerdict::Unreachable(rows) => {
                unclear = 0;
                github_wait(
                    d,
                    area,
                    last_why,
                    status,
                    format!(
                        "the sessions' logins could not be checked after session {session}: {rows}"
                    ),
                )?;
            }
            LoginVerdict::Unclear(why) => {
                unclear += 1;
                if unclear >= UNCLEAR_MAX {
                    return owner(
                        d,
                        area,
                        OwnerReason::SessionLogin,
                        format!(
                            "the sessions' logins could not be told after session {session}, \
                             {UNCLEAR_MAX} times in a row: {why}; nothing was marked read"
                        ),
                    );
                }
                if let Some(reason) = pause(d, area, 1)? {
                    return obey(d, reason);
                }
            }
        }
    }
}

/// The root step refused the login check's request (its first line, trusted): the run stops with
/// the reason a session would get (R4-10, [`super::refusal_reason`]), the root step's own text
/// passed through.
fn refused(d: &Driver, area: &str, session: u32, text: &str) -> Step {
    owner(
        d,
        area,
        super::refusal_reason(text),
        format!(
            "the root step refused the login check after session {session}: {text}; nothing was \
             marked read"
        ),
    )
}

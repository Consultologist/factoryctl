//! A failed session (0.2.0, Task 11): what Claude Code's own events say it ended on, whether it
//! is counted, how long the driver waits before the next one, and when it stops for the owner
//! instead (docs/03, point 4; docs/04, "Why a session ended").
//!
//! A session is counted before it starts; one that ended on a usage limit, an outage or a
//! sign-in failure without doing any work is given back (the "Not counted when" column of
//! docs/03's table). Its log could be the session's own, so the waits it causes are charged to
//! the area's cap, `limit_wait_hours`, kept across runs: whatever a session writes, the sessions
//! not counted and the time waited stay bounded. Nothing here makes a merge easier: after every
//! wait the loop starts again at its top, the stop file and the gate first.

use std::time::Duration;

use super::{
    Driver, Halt, Run, Step, emit, emit_as, interrupt_reason, obey, owner, spend_request,
    wait as wait_minutes_pause,
};
use crate::events::{BaseChange, Event, OwnerReason, RunEndReason, WaitWhy, minutes_text, rfc3339};
use crate::session::{AccountError, DoctorFailure, Interrupt, SessionEnd, SessionStop};
use crate::state::plans::AreaPlans;
use crate::state::{Counts, DriverStatus, StateError, Stop, StopMode, read_stop};
use crate::tamper::Worktree;

/// A session shorter than this, that did no work, is a quick failure.
pub const QUICK: Duration = Duration::from_secs(180);

/// The latest a believable reset may be: 8 days ahead.
const RESET_AHEAD_MAX: i64 = 8 * 24 * 3600;

/// How long after a believable reset the driver waits.
const AFTER_RESET: i64 = 120;

/// The shortest fallback wait, in minutes, whatever `wait_minutes` says.
const FALLBACK_MIN: u64 = 15;

/// How often a wait looks at the stop file (`stop session`, `stop abort`) and the watch.
const WATCH_STEP: Duration = Duration::from_secs(60);

/// The sessions of one area in this run that ended in a row the same way.
#[derive(Debug, Default)]
pub(super) struct Rows {
    /// Finished sessions that left no valid receipt although one was needed (Task 14).
    pub missing: u32,
    /// Sessions that ended on `authentication_failed`.
    pub auth: u32,
    /// `Other` failures under [`QUICK`] that did no work.
    pub quick: u32,
    /// Why the area's previous session in this run was waited out, when it was: a wait for the
    /// same reason is not notified again.
    pub last_why: Option<WaitWhy>,
    /// What was already noted about the area's worktree in this run, each once (#92).
    pub worktree_noted: Vec<Worktree>,
    /// The base branch's changes last told before the area's first session in this run, not told
    /// again while they stay the same (#84).
    pub base_told: Vec<BaseChange>,
}

impl Rows {
    /// A session that ended any other way: every row starts again (the receipts' is the step
    /// after the session's).
    pub fn finished(&mut self) {
        self.auth = 0;
        self.quick = 0;
        self.last_why = None;
    }
}

/// The fallback wait, in minutes: `max(wait_minutes, 15)`. Also the longest slice of a wait.
pub fn fallback_minutes(wait_minutes: u32) -> u64 {
    u64::from(wait_minutes).max(FALLBACK_MIN)
}

/// The wait after a limit that resets at `resets_at` (Unix seconds), seen at `now`: until 2
/// minutes after the reset, in whole minutes rounded up, when the reset is believable (later than
/// now and at most 8 days ahead); `None` otherwise.
pub fn reset_wait(now: i64, resets_at: Option<i64>) -> Option<u64> {
    let t = resets_at?;
    if t <= now || t - now > RESET_AHEAD_MAX {
        return None;
    }
    let secs = (t + AFTER_RESET - now) as u64;
    Some(secs.div_ceil(60))
}

/// A wait to make.
struct Wait {
    why: WaitWhy,
    uncounted: bool,
    kind: Option<String>,
    /// Its length, whole minutes.
    minutes: u64,
    /// When Claude Code said the limit resets, for the notice when the cap is used up.
    resets_at: Option<i64>,
    /// The account error the session ended on, named when the cap is used up (review M4).
    error: Option<AccountError>,
    /// For a `github` wait: what could not be read or written.
    detail: String,
}

/// After session `run` ended as `end`, having taken `took` (on the monotonic clock): the
/// session given back when it did not count, then the wait, or the stop for the owner. Only
/// called for a session that did not finish (`Exited(0)` is the caller's).
pub(super) fn after_failure(
    d: &Driver,
    run: &mut Run,
    status: &mut DriverStatus,
    end: &SessionEnd,
    took: Duration,
) -> Step {
    let short = took < QUICK;
    let quiet = !end.worked;
    let fallback = fallback_minutes(d.cfg.sessions.wait_minutes);
    match &end.stop {
        SessionStop::UsageLimit { resets_at, kind } => {
            run.rows.auth = 0;
            run.rows.quick = 0;
            let now = d.clock.now().unix_timestamp();
            let minutes = reset_wait(now, *resets_at).unwrap_or(fallback);
            wait_out(
                d,
                run.area,
                run.n,
                &mut run.rows.last_why,
                status,
                Wait {
                    why: WaitWhy::UsageLimit,
                    uncounted: short && quiet,
                    kind: Some(kind.clone()),
                    minutes,
                    resets_at: *resets_at,
                    error: None,
                    detail: String::new(),
                },
            )
        }
        // However long it took (decision 11): a silent service can take many minutes before
        // Claude Code gives up.
        SessionStop::Service => {
            run.rows.auth = 0;
            run.rows.quick = 0;
            wait_out(
                d,
                run.area,
                run.n,
                &mut run.rows.last_why,
                status,
                Wait {
                    why: WaitWhy::Service,
                    uncounted: quiet,
                    kind: None,
                    minutes: fallback,
                    resets_at: None,
                    error: None,
                    detail: String::new(),
                },
            )
        }
        SessionStop::Account {
            error: AccountError::AuthenticationFailed,
        } => {
            run.rows.quick = 0;
            run.rows.auth += 1;
            let uncounted = short && quiet;
            if run.rows.auth >= 2 {
                return stop_account(d, run, uncounted, AccountError::AuthenticationFailed);
            }
            // Perhaps a brief fault: the owner is told, and one more try follows the wait.
            wait_out(
                d,
                run.area,
                run.n,
                &mut run.rows.last_why,
                status,
                Wait {
                    why: WaitWhy::Account,
                    uncounted,
                    kind: None,
                    minutes: fallback,
                    resets_at: None,
                    error: Some(AccountError::AuthenticationFailed),
                    detail: String::new(),
                },
            )
        }
        SessionStop::Account { error } => {
            run.rows.quick = 0;
            run.rows.auth = 0;
            stop_account(d, run, short && quiet, *error)
        }
        SessionStop::Finished | SessionStop::Other => {
            run.rows.auth = 0;
            run.rows.last_why = None;
            if short && quiet {
                run.rows.quick += 1;
            } else {
                run.rows.quick = 0;
            }
            if run.rows.quick >= 3 {
                return stop_failing(d, run);
            }
            wait_minutes_pause(d);
            Ok(())
        }
    }
}

/// Gives `area`'s last session back in `c`, and in the record of the plan it was given, which is saved
/// here, before `c` is. `was` gets the plan's record as it was when it was lowered.
pub(super) fn give_back(
    d: &Driver,
    c: &mut Counts,
    area: &str,
    was: &mut Option<AreaPlans>,
) -> Result<(), StateError> {
    c.refund_session(area);
    *was = super::plan::give_back(d, area, c.used(area))?;
    Ok(())
}

/// One update of `sessions.toml` by `f`, which may give `area`'s last session back with
/// [`give_back`]: when the update fails once the plan's record was lowered, the record is put back
/// as it was, so that nothing was given back (#105).
pub(super) fn update_giving_back<T>(
    d: &Driver,
    area: &str,
    f: impl FnOnce(&mut Counts, &mut Option<AreaPlans>) -> Result<T, StateError>,
) -> Result<T, StateError> {
    let mut was = None;
    let updated = Counts::update(d.paths, |c| f(c, &mut was));
    if updated.is_err()
        && let Some(was) = was
    {
        super::plan::put_back(d.paths, area, was);
    }
    updated
}

/// One update of `sessions.toml`: the session given back when `uncounted`, and `charge`
/// minutes charged to the area's waits (at most what is left). What was left before, and after.
fn settle(d: &Driver, area: &str, uncounted: bool, charge: u64) -> Result<(u64, u64), StateError> {
    let cap = d.cfg.sessions.limit_wait_hours;
    update_giving_back(d, area, |c, was| {
        let before = c.wait_left(area, cap);
        if uncounted {
            give_back(d, c, area, was)?;
        }
        let charge = charge.min(before);
        c.charge_wait(area, u32::try_from(charge).unwrap_or(u32::MAX));
        Ok::<_, StateError>((before, c.wait_left(area, cap)))
    })
}

/// The refund's update failed: nothing was given back, and the run stops for the owner.
fn refund_failed<T>(d: &Driver, area: &str, e: StateError) -> Step<T> {
    owner(
        d,
        area,
        OwnerReason::Config,
        format!(
            "the session's count and the area's waiting could not be updated: {e}; nothing was \
             given back"
        ),
    )
}

/// The cap is used up: the run ends (`wait_used_up`, exit 4), naming the area, the cap, the
/// reset when known, and what to do. `used` is never changed by it.
pub(super) fn used_up<T>(
    d: &Driver,
    area: &str,
    needed: Option<u64>,
    left: u64,
    resets_at: Option<i64>,
    error: Option<AccountError>,
) -> Step<T> {
    let cap = d.cfg.sessions.limit_wait_hours;
    // A sign-in failure whose retry cannot wait is named, so the owner sees the token too.
    let account = error
        .map(|e| {
            format!(
                "; the session ended on {}: if it lasts, make a new token with `claude \
                 setup-token` and save it as the build's `claude-token` credential",
                e.as_str()
            )
        })
        .unwrap_or_default();
    let need = match needed {
        Some(n) => format!("the wait needs {}, ", minutes_text(n)),
        None => String::new(),
    };
    let reset = resets_at
        .and_then(|t| time::OffsetDateTime::from_unix_timestamp(t).ok())
        .map(|t| format!("; Claude Code said the limit resets at {}", rfc3339(t)))
        .unwrap_or_default();
    Err(Halt::Ended(
        RunEndReason::WaitUsedUp,
        format!(
            "area {area}: its waiting on usage limits, outages and sign-in retries is used up \
             ({need}{} left of limit_wait_hours = {cap}, grants included){reset}. Raise \
             limit_wait_hours, or `factoryctl grant wait {} {area} --hours <n>`, then run again",
            minutes_text(left),
            d.cfg.name
        ) + &account,
    ))
}

/// Waits `w` out, in slices of at most the fallback wait, each charged before it starts: the
/// session given back first when it is not counted, in the same update as the first slice. A
/// wait longer than what is left does not start.
fn wait_out(
    d: &Driver,
    area: &str,
    session: u32,
    last_why: &mut Option<WaitWhy>,
    status: &mut DriverStatus,
    w: Wait,
) -> Step {
    let slice = fallback_minutes(d.cfg.sessions.wait_minutes);
    let first = slice.min(w.minutes);
    let cap = d.cfg.sessions.limit_wait_hours;
    let settled = update_giving_back(d, area, |c, was| {
        let before = c.wait_left(area, cap);
        if w.uncounted {
            give_back(d, c, area, was)?;
        }
        let fits = w.minutes <= before;
        // Every session given back is charged a slice, even when the run then stops.
        let charge = match (fits, w.uncounted) {
            (true, _) => first,
            (false, true) => first.min(before),
            (false, false) => 0,
        };
        c.charge_wait(area, u32::try_from(charge).unwrap_or(u32::MAX));
        Ok::<_, StateError>((fits, before, c.wait_left(area, cap)))
    });
    let (fits, before, left) = match settled {
        Ok(s) => s,
        Err(e) => return refund_failed(d, area, e),
    };
    if !fits {
        return used_up(d, area, Some(w.minutes), before, w.resets_at, w.error);
    }
    let until = d.clock.now() + time::Duration::minutes(i64::try_from(w.minutes).unwrap_or(0));
    let notify = last_why.as_ref() != Some(&w.why);
    *last_why = Some(w.why.clone());
    let started = Event::SessionWaitStarted {
        area: area.to_string(),
        session,
        why: w.why.clone(),
        counted: !w.uncounted,
        kind: w.kind.clone(),
        until: Some(rfc3339(until)),
        left_minutes: left,
        detail: w.detail.clone(),
    };
    let mut missed = if notify && !emit_as(d, started.clone(), Some(true))? {
        Some(started)
    } else {
        if !notify {
            emit_as(d, started, Some(false))?;
        }
        None
    };
    status.waiting = Some(w.why.clone());
    status.wait_until = Some(rfc3339(until));
    if let Err(e) = status.write(d.paths) {
        eprintln!("factoryctl: {e}");
    }
    let mut remaining = w.minutes;
    let mut this = first;
    let ended = loop {
        if let Some(stop) = pause(d, area, this)? {
            break Some(stop);
        }
        remaining -= this;
        if remaining == 0 {
            break None;
        }
        this = slice.min(remaining);
        // Charged before it starts: a stop or a crash can only charge too much.
        match settle(d, area, false, this) {
            Ok((before, _)) if before >= this => {}
            Ok((before, _)) => {
                waiting_over(d, status);
                return used_up(d, area, Some(remaining), before, w.resets_at, w.error);
            }
            Err(e) => {
                waiting_over(d, status);
                return refund_failed(d, area, e);
            }
        }
        // A notice that could not be sent is tried again at each slice.
        if let Some(event) = &missed
            && super::notify_only(d, event)
        {
            missed = None;
        }
    };
    waiting_over(d, status);
    if let Some(reason) = ended {
        return obey(d, reason);
    }
    let missed = missed.is_some();
    emit_as(
        d,
        Event::SessionWaitEnded {
            area: area.to_string(),
            why: w.why,
            notice_missed: missed,
        },
        Some(missed),
    )?;
    Ok(())
}

/// A GitHub outage the driver met itself (0.2.0, Task 15): GitHub could not be reached, or was
/// busy, past every try of a read (or a write whose result is unknown). The fallback wait,
/// `why` `github`, charged to `area`'s cap like any other, notified unless the area's previous
/// wait in this run was GitHub's too; the cap used up ends the run (`wait_used_up`). Nothing
/// read before the wait is used after it: the caller starts again from the stop file and every
/// read. `detail` says what failed.
pub(super) fn github_wait(
    d: &Driver,
    area: &str,
    last_why: &mut Option<WaitWhy>,
    status: &mut DriverStatus,
    detail: String,
) -> Step {
    // The area's last session, for the event: no session is given back.
    let session = match Counts::load(d.paths) {
        Ok(c) => c.used(area),
        Err(e) => return owner(d, area, OwnerReason::Config, e.to_string()),
    };
    wait_out(
        d,
        area,
        session,
        last_why,
        status,
        Wait {
            why: WaitWhy::Github,
            uncounted: false,
            kind: None,
            minutes: fallback_minutes(d.cfg.sessions.wait_minutes),
            resets_at: None,
            error: None,
            detail,
        },
    )
}

/// `driver.json` shows no wait.
fn waiting_over(d: &Driver, status: &mut DriverStatus) {
    status.waiting = None;
    status.wait_until = None;
    if let Err(e) = status.write(d.paths) {
        eprintln!("factoryctl: {e}");
    }
}

/// Sleeps `minutes`, looking at the watch and the stop file at least once a minute: a signal,
/// `stop abort` or `stop session` ends the wait (and the run), as does `stop session --after`
/// naming `area`; `stop area` does not.
pub(super) fn pause(d: &Driver, area: &str, minutes: u64) -> Step<Option<RunEndReason>> {
    let mut left = Duration::from_secs(minutes.saturating_mul(60));
    while !left.is_zero() {
        let step = left.min(WATCH_STEP);
        d.clock.sleep(step);
        left -= step;
        if let Some(i) = d.clock.interrupted() {
            return Ok(Some(interrupt_reason(i)));
        }
        match read_stop(d.paths).map(|s| s.map(|s| super::gone_is_plain(d, s))) {
            Ok(Some(Stop {
                mode: StopMode::Abort,
                ..
            })) => return Ok(Some(RunEndReason::StopAbort)),
            Ok(Some(Stop {
                mode: StopMode::Session,
                after: None,
            })) => return Ok(Some(RunEndReason::StopSession)),
            // A wait in the area a `session` stop names ends it (0.4.0, #114, choice 9), even a
            // wait before any session of the area: it errs toward stopping early.
            Ok(Some(Stop {
                mode: StopMode::Session,
                after: Some(a),
            })) if a == area => {
                d.named_stop.obeyed(&a);
                return Ok(Some(RunEndReason::StopSession));
            }
            Ok(_) => {}
            Err(e) => return owner(d, area, OwnerReason::Config, e.to_string()),
        }
    }
    Ok(None)
}

/// What to do about each account error.
fn account_advice(error: AccountError, twice: bool) -> String {
    let name = error.as_str();
    match error {
        AccountError::AuthenticationFailed => format!(
            "the session ended on {name}{}: make a new token with `claude setup-token` and save \
             it as the build's `claude-token` credential (each session loads the credential \
             again)",
            if twice { " twice in a row" } else { "" }
        ),
        AccountError::OauthOrgNotAllowed
        | AccountError::AccountOnHold
        | AccountError::BillingError
        | AccountError::CreditsRequired => format!(
            "the session ended on {name}: look at the Claude account (its organisation's \
             settings, its standing, its billing or credits)"
        ),
        AccountError::ModelNotFound => format!(
            "the session ended on {name}: check the model named in the template's settings or in \
             `sessions.claude_args`"
        ),
        AccountError::CloudCredentialError => format!(
            "the session ended on {name}: a session should not use a cloud provider at all; \
             remove the provider's settings from the template or `sessions.claude_args`"
        ),
    }
}

/// An account error stops the run for the owner: the session given back (with a slice charged)
/// when it did not count, then what else is broken, then `claude_account`.
fn stop_account(d: &Driver, run: &mut Run, uncounted: bool, error: AccountError) -> Step {
    let area = run.area;
    if uncounted {
        let slice = fallback_minutes(d.cfg.sessions.wait_minutes);
        if let Err(e) = settle(d, area, true, slice) {
            return refund_failed(d, area, e);
        }
    }
    let twice = error == AccountError::AuthenticationFailed && run.rows.auth >= 2;
    let counted = if uncounted {
        "it was not counted"
    } else {
        "it was counted (it did work, or took 3 minutes or more)"
    };
    let advice = account_advice(error, twice);
    stop_with(
        d,
        run,
        OwnerReason::ClaudeAccount,
        format!("{advice}; {counted}"),
    )
}

/// The third quick failure in a row stops the run for the owner (`session_failing`): the three
/// are counted, the rest of the area's sessions kept.
fn stop_failing(d: &Driver, run: &mut Run) -> Step {
    stop_with(
        d,
        run,
        OwnerReason::SessionFailing,
        "three sessions in a row ended within 3 minutes without doing any work, on no usage \
         limit, outage or sign-in failure Claude Code named"
            .to_string(),
    )
}

/// Before a stop for the owner: `doctor` asked what else is broken, its answer added, then the
/// stop. A `stop abort` or a signal during it ends the run on the interrupt, after the notice.
fn stop_with(d: &Driver, run: &mut Run, reason: OwnerReason, detail: String) -> Step {
    let (checked, interrupted) = diagnose(d, run.area, run.log)?;
    emit(
        d,
        Event::StoppedForOwner {
            area: run.area.to_string(),
            pr: None,
            reason,
            detail: format!("{detail}. {checked}"),
        },
    )?;
    match interrupted {
        Some(i) => obey(d, interrupt_reason(i)),
        None => Err(Halt::End(RunEndReason::Owner)),
    }
}

/// The names `doctor`'s build-user side gives its checks, as this config makes them: only these
/// are ever shown from its lines.
fn known_checks(d: &Driver) -> Vec<String> {
    super::login::expected_rows(d.cfg)
}

/// The names of `lines`' failed checks (`✗ <name> [<why>]: …`, or `✗ <name>: …` as before
/// 0.2.0) that this config makes, in order.
pub fn failed_checks(lines: &[String], known: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for line in lines {
        let Some(rest) = line.strip_prefix("✗ ") else {
            continue;
        };
        if let Some(k) = known.iter().find(|k| {
            rest == k.as_str()
                || rest.starts_with(&format!("{k}: "))
                || rest.starts_with(&format!("{k} ["))
        }) && !found.contains(k)
        {
            found.push(k.clone());
        }
    }
    found
}

/// `doctor`, as `run` sends it, once: the sentence on what else is broken, and the interrupt that
/// cut it short, if one did. A pending accept request goes with it and is spent as a session's.
/// Never changes what is counted, nor whether the run stops.
fn diagnose(d: &Driver, area: &str, log: &std::path::Path) -> Step<(String, Option<Interrupt>)> {
    let watch = || d.clock.interrupted();
    let answer = d
        .starter
        .doctor_watched(&d.cfg.name, &watch, &|| super::now_text(d));
    let refused = match &answer.result {
        Err(DoctorFailure::Refused(why)) => Some(why.as_str()),
        _ => None,
    };
    let spent = spend_request(d, log, answer.accepted.clone(), refused)?;
    super::journal_missed(d, area, "doctor", answer.unjournaled.as_ref(), log)?;
    let b = &d.cfg.name;
    let mut interrupted = None;
    let mut text = match answer.result {
        Ok((_, 0)) => "What else was checked: the build user's `doctor` checks all passed (they \
                       cannot show that the Claude token is accepted)"
            .to_string(),
        Ok((lines, code)) => {
            let names = failed_checks(&lines, &known_checks(d));
            if names.is_empty() {
                format!(
                    "What else was checked: the build user's `doctor` failed (exit {code}) on no \
                     check this config names: run `factoryctl doctor {b}`"
                )
            } else {
                format!(
                    "What else was checked: the build user's `doctor` checks that failed: {}",
                    names.join(", ")
                )
            }
        }
        Err(
            DoctorFailure::Failed(_) | DoctorFailure::Refused(_) | DoctorFailure::LateRefused(_),
        ) => format!(
            "What else was checked: the build user's `doctor` could not be run: run `factoryctl \
             doctor {b}`"
        ),
        Err(DoctorFailure::TimedOut) => format!(
            "What else was checked: the build user's `doctor` did not finish in time: run \
             `factoryctl doctor {b}`"
        ),
        Err(DoctorFailure::Interrupted(i)) => {
            interrupted = Some(i);
            format!(
                "What else was checked: the build user's `doctor` did not finish (the driver was \
                 stopped: {})",
                i.word()
            )
        }
    };
    if let Err(e) = spent {
        text.push_str(&format!("; {e}"));
    }
    Ok((text, interrupted))
}

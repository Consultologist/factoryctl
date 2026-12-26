use factoryctl::config::{Effort, EffortFrom};
use factoryctl::events::*;
use factoryctl::state::{StatePaths, Totals, Usage};
use std::os::unix::fs::PermissionsExt;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

fn t(s: &str) -> OffsetDateTime {
    OffsetDateTime::parse(s, &Rfc3339).unwrap()
}

fn env(event: Event) -> Envelope {
    Envelope {
        format: 1,
        time: "2026-11-23T10:15:00Z".into(),
        build: "m39".into(),
        run: "2026-11-23T10:00:00Z".into(),
        event,
    }
}

/// Made-up figures of a session (0.3.0, #82).
fn used(input: u64, cost_usd: f64) -> Usage {
    Usage {
        input,
        output: input * 4,
        cache_read: input * 3,
        cache_written: input * 2,
        cost_usd,
        models: vec!["claude-haiku-5".into(), "claude-sonnet-5-5".into()],
        more_models: 0,
    }
}

fn all() -> Vec<(&'static str, Event, &'static str, &'static str)> {
    // name, event, JSON literal, text
    vec![
        (
            "run_started",
            Event::RunStarted {
                version: "0.1.0".into(),
                from_area: "07".into(),
                areas: vec!["07".into(), "08".into()],
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"run_started","version":"0.1.0","from_area":"07","areas":["07","08"]}"#,
            "2026-11-23 10:15:00Z  run started (factoryctl 0.1.0), from area 07, areas: 07, 08",
        ),
        (
            "session_started",
            Event::SessionStarted {
                area: "07".into(),
                session: 3,
                log: "logs/area-07-x.jsonl".into(),
                folder_links: vec![],
                handed: Handed::Rulings,
                request_bytes: None,
                send_buffer: None,
                effort: None,
                claude_version: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_started","area":"07","session":3,"log":"logs/area-07-x.jsonl"}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 started (logs/area-07-x.jsonl)",
        ),
        (
            "session_started_effort",
            Event::SessionStarted {
                area: "07".into(),
                session: 3,
                log: "logs/area-07-x.jsonl".into(),
                folder_links: vec![],
                handed: Handed::Rulings,
                request_bytes: None,
                send_buffer: None,
                effort: Some(SessionEffort {
                    level: Effort::High,
                    from: EffortFrom::Build,
                }),
                claude_version: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_started","area":"07","session":3,"log":"logs/area-07-x.jsonl","effort":{"level":"high","from":"build"}}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 started (logs/area-07-x.jsonl), effort high (the build's config)",
        ),
        (
            "session_started_claude_version",
            Event::SessionStarted {
                area: "07".into(),
                session: 3,
                log: "logs/area-07-x.jsonl".into(),
                folder_links: vec![],
                handed: Handed::Rulings,
                request_bytes: None,
                send_buffer: None,
                effort: Some(SessionEffort {
                    level: Effort::High,
                    from: EffortFrom::Build,
                }),
                claude_version: Some("2.1.330".into()),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_started","area":"07","session":3,"log":"logs/area-07-x.jsonl","effort":{"level":"high","from":"build"},"claude_version":"2.1.330"}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 started (logs/area-07-x.jsonl), Claude Code 2.1.330, effort high (the build's config)",
        ),
        (
            "session_started_rulings",
            Event::SessionStarted {
                area: "07".into(),
                session: 3,
                log: "logs/area-07-x.jsonl".into(),
                folder_links: vec![],
                handed: Handed::Rulings,
                request_bytes: Some(4210),
                send_buffer: Some(393216),
                effort: None,
                claude_version: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_started","area":"07","session":3,"log":"logs/area-07-x.jsonl","request_bytes":4210,"send_buffer":393216}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 started (logs/area-07-x.jsonl), with the owner's unread rulings (a 4210-byte request, send buffer 393216)",
        ),
        (
            "session_started_plan",
            Event::SessionStarted {
                area: "07".into(),
                session: 3,
                log: "logs/area-07-x.jsonl".into(),
                folder_links: vec![],
                handed: Handed::Plan,
                request_bytes: Some(4210),
                send_buffer: Some(393216),
                effort: None,
                claude_version: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_started","area":"07","session":3,"log":"logs/area-07-x.jsonl","handed":"plan","request_bytes":4210,"send_buffer":393216}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 started (logs/area-07-x.jsonl), with the approved plan (a 4210-byte request, send buffer 393216)",
        ),
        (
            "session_started_plan_and_rulings",
            Event::SessionStarted {
                area: "07".into(),
                session: 3,
                log: "logs/area-07-x.jsonl".into(),
                folder_links: vec![],
                handed: Handed::PlanAndRulings,
                request_bytes: Some(4210),
                send_buffer: None,
                effort: None,
                claude_version: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_started","area":"07","session":3,"log":"logs/area-07-x.jsonl","handed":"plan_and_rulings","request_bytes":4210}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 started (logs/area-07-x.jsonl), with the approved plan and the owner's unread rulings (a 4210-byte request, send buffer unknown)",
        ),
        (
            "session_started_folder_links",
            Event::SessionStarted {
                area: "07".into(),
                session: 3,
                log: "logs/area-07-x.jsonl".into(),
                folder_links: vec![".venv/lib64".into(), "web/dist".into()],
                handed: Handed::Rulings,
                request_bytes: None,
                send_buffer: None,
                effort: None,
                claude_version: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_started","area":"07","session":3,"log":"logs/area-07-x.jsonl","folder_links":[".venv/lib64","web/dist"]}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 started (logs/area-07-x.jsonl), folder links accepted: .venv/lib64, web/dist",
        ),
        (
            "session_ended",
            Event::SessionEnded {
                area: "07".into(),
                session: 3,
                exit_code: 0,
                reason: SessionEndReason::UsageLimit,
                detail: String::new(),
                usage: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_ended","area":"07","session":3,"exit_code":0,"reason":"usage_limit"}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 ended, exit 0, usage_limit; tokens and cost unknown",
        ),
        (
            "session_ended_usage",
            Event::SessionEnded {
                area: "07".into(),
                session: 3,
                exit_code: 0,
                reason: SessionEndReason::Finished,
                detail: "a note".into(),
                usage: Some(used(10, 1.25)),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_ended","area":"07","session":3,"exit_code":0,"reason":"finished","detail":"a note","usage":{"input":10,"output":40,"cache_read":30,"cache_written":20,"cost_usd":1.25,"models":["claude-haiku-5","claude-sonnet-5-5"]}}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 ended, exit 0, finished: a note; 10 input, 40 output, 30 cache read and 20 cache written tokens, $1.25 (claude-haiku-5, claude-sonnet-5-5)",
        ),
        (
            "gate_waiting_pr",
            Event::GateWaiting {
                area: "07".into(),
                pr: Some(12),
                reason: WaitReason::ChecksFailed,
                detail: "lint".into(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"gate_waiting","area":"07","pr":12,"reason":"checks_failed","detail":"lint"}"#,
            "2026-11-23 10:15:00Z  area 07: gate waiting (PR #12), checks_failed: lint",
        ),
        (
            "gate_waiting_no_pr",
            Event::GateWaiting {
                area: "07".into(),
                pr: None,
                reason: WaitReason::NoPr,
                detail: String::new(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"gate_waiting","area":"07","pr":null,"reason":"no_pr","detail":""}"#,
            "2026-11-23 10:15:00Z  area 07: gate waiting, no_pr",
        ),
        (
            "area_built",
            Event::AreaBuilt {
                area: "07".into(),
                pr: 12,
                merge_sha: "abc123".into(),
                head_sha: "def456".into(),
                pins: vec![],
                pins_unknown: false,
                pins_refused: false,
                totals: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"area_built","area":"07","pr":12,"merge_sha":"abc123","head_sha":"def456","pins":[]}"#,
            "2026-11-23 10:15:00Z  area 07: built, PR #12 merged as abc123 (head def456)",
        ),
        (
            "area_built_totals",
            Event::AreaBuilt {
                area: "07".into(),
                pr: 12,
                merge_sha: "abc123".into(),
                head_sha: "def456".into(),
                pins: vec![],
                pins_unknown: false,
                pins_refused: false,
                totals: Some(Totals {
                    sessions: 3,
                    unknown: 1,
                    usage: used(10, 1.25),
                }),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"area_built","area":"07","pr":12,"merge_sha":"abc123","head_sha":"def456","pins":[],"totals":{"sessions":3,"unknown":1,"usage":{"input":10,"output":40,"cache_read":30,"cache_written":20,"cost_usd":1.25,"models":["claude-haiku-5","claude-sonnet-5-5"]}}}"#,
            "2026-11-23 10:15:00Z  area 07: built, PR #12 merged as abc123 (head def456); the area's 3 sessions, 1 of them unknown: 10 input, 40 output, 30 cache read and 20 cache written tokens, $1.25 (claude-haiku-5, claude-sonnet-5-5)",
        ),
        (
            "stopped_for_owner",
            Event::StoppedForOwner {
                area: "07".into(),
                pr: None,
                reason: OwnerReason::StrayProcess,
                detail: "pid 9".into(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"stopped_for_owner","area":"07","pr":null,"reason":"stray_process","detail":"pid 9"}"#,
            "2026-11-23 10:15:00Z  area 07: stopped for the owner, stray_process: pid 9. End the build user's processes, or find what started them, then run the build again.",
        ),
        (
            "run_ended",
            Event::RunEnded {
                exit_code: 3,
                reason: RunEndReason::SessionsUsedUp,
                detail: String::new(),
                totals: None,
                after: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"run_ended","exit_code":3,"reason":"sessions_used_up"}"#,
            "2026-11-23 10:15:00Z  run ended, exit 3, sessions_used_up",
        ),
        (
            "run_ended_after",
            Event::RunEnded {
                exit_code: 0,
                reason: RunEndReason::StopArea,
                detail: String::new(),
                totals: None,
                after: Some("14".into()),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"run_ended","exit_code":0,"reason":"stop_area","after":"14"}"#,
            "2026-11-23 10:15:00Z  run ended, exit 0, stop_area (after area 14)",
        ),
        (
            "stop_cleared",
            Event::StopCleared {
                stop: "area after 14".into(),
                detail: "the run built its last area without the stop acting".into(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"stop_cleared","stop":"area after 14","detail":"the run built its last area without the stop acting"}"#,
            "2026-11-23 10:15:00Z  stop `area after 14` cleared: it cannot act: the run built its last area without the stop acting",
        ),
        (
            "run_ended_totals",
            Event::RunEnded {
                exit_code: 0,
                reason: RunEndReason::Built,
                detail: String::new(),
                totals: Some(Totals {
                    sessions: 1,
                    unknown: 0,
                    usage: Usage {
                        models: vec![],
                        ..used(0, 0.0)
                    },
                }),
                after: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"run_ended","exit_code":0,"reason":"built","totals":{"sessions":1,"unknown":0,"usage":{"input":0,"output":0,"cache_read":0,"cache_written":0,"cost_usd":0.0,"models":[]}}}"#,
            "2026-11-23 10:15:00Z  run ended, exit 0, built; the run's 1 session: 0 input, 0 output, 0 cache read and 0 cache written tokens, $0.00",
        ),
        (
            "run_ended_unknown_totals",
            Event::RunEnded {
                exit_code: 0,
                reason: RunEndReason::Built,
                detail: String::new(),
                totals: Some(Totals {
                    sessions: 2,
                    unknown: 2,
                    usage: Usage::default(),
                }),
                after: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"run_ended","exit_code":0,"reason":"built","totals":{"sessions":2,"unknown":2,"usage":null}}"#,
            "2026-11-23 10:15:00Z  run ended, exit 0, built; the run's 2 sessions, all unknown",
        ),
        (
            "run_ended_no_session",
            Event::RunEnded {
                exit_code: 0,
                reason: RunEndReason::Built,
                detail: String::new(),
                totals: Some(Totals::default()),
                after: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"run_ended","exit_code":0,"reason":"built","totals":{"sessions":0,"unknown":0,"usage":{"input":0,"output":0,"cache_read":0,"cache_written":0,"cost_usd":0.0,"models":[]}}}"#,
            "2026-11-23 10:15:00Z  run ended, exit 0, built; no session in the run",
        ),
        (
            "run_ended_setup",
            Event::RunEnded {
                exit_code: 5,
                reason: RunEndReason::Setup,
                detail: "the session socket did not answer; a stop is pending".into(),
                totals: None,
                after: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"run_ended","exit_code":5,"reason":"setup","detail":"the session socket did not answer; a stop is pending"}"#,
            "2026-11-23 10:15:00Z  run ended, exit 5, setup: the session socket did not answer; a stop is pending",
        ),
        (
            "sessions_granted",
            Event::SessionsGranted {
                area: "07".into(),
                count: 3,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"sessions_granted","area":"07","count":3}"#,
            "2026-11-23 10:15:00Z  area 07: 3 more sessions granted",
        ),
        (
            "session_wait_started",
            Event::SessionWaitStarted {
                area: "07".into(),
                session: 3,
                why: WaitWhy::UsageLimit,
                counted: false,
                kind: Some("seven_day".into()),
                until: Some("2026-11-23T21:02:00Z".into()),
                left_minutes: 11460,
                detail: String::new(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_wait_started","area":"07","session":3,"why":"usage_limit","counted":false,"kind":"seven_day","until":"2026-11-23T21:02:00Z","left_minutes":11460}"#,
            "2026-11-23 10:15:00Z  area 07: session 3 ended on usage_limit (seven_day), not counted; waiting until 2026-11-23T21:02:00Z, 191 h of the area's waiting left",
        ),
        (
            "session_wait_started_service",
            Event::SessionWaitStarted {
                area: "07".into(),
                session: 4,
                why: WaitWhy::Service,
                counted: true,
                kind: None,
                until: None,
                left_minutes: 75,
                detail: String::new(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_wait_started","area":"07","session":4,"why":"service","counted":true,"left_minutes":75}"#,
            "2026-11-23 10:15:00Z  area 07: session 4 ended on service, counted; waiting, 1 h 15 min of the area's waiting left",
        ),
        // 0.2.0, Task 15: a GitHub outage the driver met itself, with what failed.
        (
            "session_wait_started_github",
            Event::SessionWaitStarted {
                area: "07".into(),
                session: 2,
                why: WaitWhy::Github,
                counted: true,
                kind: None,
                until: Some("2026-11-23T10:30:00Z".into()),
                left_minutes: 45,
                detail: "finding the issue of area 07: GitHub: Bad Gateway (HTTP 502)".into(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_wait_started","area":"07","session":2,"why":"github","counted":true,"until":"2026-11-23T10:30:00Z","left_minutes":45,"detail":"finding the issue of area 07: GitHub: Bad Gateway (HTTP 502)"}"#,
            "2026-11-23 10:15:00Z  area 07: GitHub could not be reached or was busy: finding the issue of area 07: GitHub: Bad Gateway (HTTP 502); waiting until 2026-11-23T10:30:00Z, 45 min of the area's waiting left",
        ),
        (
            "session_wait_ended",
            Event::SessionWaitEnded {
                area: "07".into(),
                why: WaitWhy::Account,
                notice_missed: false,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_wait_ended","area":"07","why":"account"}"#,
            "2026-11-23 10:15:00Z  area 07: the wait after account is over",
        ),
        (
            "session_wait_ended_missed",
            Event::SessionWaitEnded {
                area: "07".into(),
                why: WaitWhy::Github,
                notice_missed: true,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"session_wait_ended","area":"07","why":"github","notice_missed":true}"#,
            "2026-11-23 10:15:00Z  area 07: the wait after github is over (its start could not be notified)",
        ),
        (
            "wait_granted",
            Event::WaitGranted {
                area: "07".into(),
                hours: 24,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"wait_granted","area":"07","hours":24}"#,
            "2026-11-23 10:15:00Z  area 07: 24 more hours of waiting on limits granted",
        ),
        (
            "run_ended_wait_used_up",
            Event::RunEnded {
                exit_code: 4,
                reason: RunEndReason::WaitUsedUp,
                detail: "area 07: used up".into(),
                totals: None,
                after: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"run_ended","exit_code":4,"reason":"wait_used_up","detail":"area 07: used up"}"#,
            "2026-11-23 10:15:00Z  run ended, exit 4, wait_used_up: area 07: used up",
        ),
        (
            "config_accept_requested",
            Event::ConfigAcceptRequested {},
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"config_accept_requested"}"#,
            "2026-11-23 10:15:00Z  build user's configuration accepted, applies at the next session",
        ),
        (
            "config_accepted",
            Event::ConfigAccepted {
                paths: ".claude/settings.json".into(),
                received: None,
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"config_accepted","paths":".claude/settings.json"}"#,
            "2026-11-23 10:15:00Z  build user's configuration accepted as the new baseline: .claude/settings.json",
        ),
        (
            "config_accept_withdrawn",
            Event::ConfigAcceptWithdrawn {},
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"config_accept_withdrawn"}"#,
            "2026-11-23 10:15:00Z  the accept request was not used and was withdrawn: give `accept config` again",
        ),
        (
            "config_accepted_unjournaled",
            Event::ConfigAcceptedUnjournaled {},
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"config_accepted_unjournaled"}"#,
            "2026-11-23 10:15:00Z  build user's configuration accepted as the new baseline (the accept request is used), but the root step's decision was not written to factoryctl's journal, so it refused",
        ),
        (
            "checkout_updated",
            Event::CheckoutUpdated {
                from: "1111111111111111111111111111111111111111".into(),
                to: "2222222222222222222222222222222222222222".into(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"checkout_updated","from":"1111111111111111111111111111111111111111","to":"2222222222222222222222222222222222222222"}"#,
            "2026-11-23 10:15:00Z  checkout updated from 1111111111111111111111111111111111111111 to 2222222222222222222222222222222222222222",
        ),
        (
            "journal_missed",
            Event::JournalMissed {
                area: "07".into(),
                request: "update".into(),
                detail: "no journal socket at /run/systemd/journal.factoryctl/socket".into(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"journal_missed","area":"07","request":"update","detail":"no journal socket at /run/systemd/journal.factoryctl/socket"}"#,
            "2026-11-23 10:15:00Z  area 07: the root step's decision on the update request was not written to factoryctl's journal: no journal socket at /run/systemd/journal.factoryctl/socket",
        ),
        (
            "plan_changed",
            Event::PlanChanged {
                area: "07".into(),
                from: Some("aaaa".into()),
                to: "bbbb".into(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"plan_changed","area":"07","from":"aaaa","to":"bbbb"}"#,
            "2026-11-23 10:15:00Z  area 07: its approved plan was replaced, and the next session is told: SHA-256 aaaa before, bbbb now",
        ),
        (
            "plan_changed_from_unknown",
            Event::PlanChanged {
                area: "07".into(),
                from: None,
                to: "bbbb".into(),
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"plan_changed","area":"07","to":"bbbb"}"#,
            "2026-11-23 10:15:00Z  area 07: its approved plan may have been replaced (which one its earlier sessions had is not known), and the next session is told: SHA-256 bbbb now",
        ),
        (
            "base_changed",
            Event::BaseChanged {
                area: "07".into(),
                files: vec![
                    BaseChange {
                        path: ".github/workflows/ci.yml".into(),
                        both_sides: false,
                    },
                    BaseChange {
                        path: "CLAUDE.md".into(),
                        both_sides: true,
                    },
                ],
            },
            r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"base_changed","area":"07","files":[{"path":".github/workflows/ci.yml","both_sides":false},{"path":"CLAUDE.md","both_sides":true}]}"#,
            "2026-11-23 10:15:00Z  area 07: protected files changed on the base branch, and the integration branch does not have the changes: .github/workflows/ci.yml, CLAUDE.md (changed on both sides)",
        ),
    ]
}

/// 0.3.0 (#63): what to do about each stop on a plan. A `rulings_too_long` line in an older log is
/// still read and shown with its advice.
#[test]
fn plan_stops_say_what_to_do() {
    for (reason, word, want) in [
        (
            OwnerReason::PlanMissing,
            "plan_missing",
            "sudo factoryctl add plan <build> <area> <path>",
        ),
        (
            OwnerReason::PlanMismatch,
            "plan_mismatch",
            "sudo factoryctl add plan <build> <area> <path>",
        ),
        (
            OwnerReason::PlanChanged,
            "plan_changed",
            "factoryctl accept plan <build> <area>",
        ),
        (
            OwnerReason::RequestTooLong,
            "request_too_long",
            "nothing is cut",
        ),
        (
            OwnerReason::RulingsTooLong,
            "rulings_too_long",
            "unread rulings",
        ),
    ] {
        let line = format!(
            r#"{{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"stopped_for_owner","area":"07","pr":null,"reason":"{word}","detail":"why"}}"#
        );
        let read: Envelope = serde_json::from_str(&line).unwrap();
        assert!(
            matches!(&read.event, Event::StoppedForOwner { reason: r, .. } if *r == reason),
            "{word}: {read:?}"
        );
        assert_eq!(serde_json::to_string(&read).unwrap(), line, "{word}");
        let text = factoryctl::events::render_text(&read);
        assert!(text.contains(want), "{word}: {text}");
    }
}

#[test]
fn event_json_shape() {
    for (name, ev, json, _) in all() {
        let got = serde_json::to_string(&env(ev.clone())).unwrap();
        assert_eq!(got, json, "row {name}");
        let back: Envelope = serde_json::from_str(json).unwrap();
        assert_eq!(back.event, ev, "round trip {name}");
    }
}

/// 0.3.0 (#84): the event's text names at most 20 files, and no control character of a path gets
/// through; the event itself holds them all.
#[test]
fn base_changed_names_twenty_files() {
    let files: Vec<BaseChange> = (0..25)
        .map(|n| BaseChange {
            path: format!(".github/f\n{n:02}"),
            both_sides: false,
        })
        .collect();
    let e = env(Event::BaseChanged {
        area: "07".into(),
        files,
    });
    let text = factoryctl::events::render_text(&e);
    assert!(text.ends_with(".github/f\\x0a19 and 5 more"), "{text}");
    assert!(!text.contains('\n'), "{text}");
    assert!(serde_json::to_string(&e).unwrap().contains("24"));
}

/// A path is raw text from GitHub: a backslash in it is escaped too, so a name holding the four
/// characters `\x0a` never reads as an escaped line break, nor a tab as a space.
#[test]
fn base_changed_escapes_a_backslash() {
    for (path, want) in [
        ("a\\x0a", "a\\x5cx0a"),
        ("a\n", "a\\x0a"),
        ("a\tb", "a\\x09b"),
        ("a\\", "a\\x5c"),
        ("plain/CLAUDE.md", "plain/CLAUDE.md"),
    ] {
        let e = env(Event::BaseChanged {
            area: "07".into(),
            files: vec![BaseChange {
                path: path.into(),
                both_sides: false,
            }],
        });
        let text = factoryctl::events::render_text(&e);
        assert!(text.ends_with(&format!(": {want}")), "{path:?}: {text}");
    }
}

/// 0.3.0 (#84): the stop's advice gives the steps of docs/03, "Bringing the base branch into the
/// integration branch".
#[test]
fn base_changed_advice() {
    let a = OwnerReason::BaseChanged.advice();
    for want in [
        "pull request from the base branch into the integration branch",
        "a merge commit, not a squash or a rebase",
        "checks",
        "run the build again",
    ] {
        assert!(a.contains(want), "no {want:?} in {a}");
    }
}

/// Task 17: `user_manager`'s advice names both fixes.
#[test]
fn user_manager_advice() {
    let a = OwnerReason::UserManager.advice();
    assert!(a.contains("sudo loginctl disable-linger"), "{a}");
    assert!(a.contains("sudo loginctl terminate-user"), "{a}");
    assert!(a.contains("log out"), "{a}");
}

/// 0.2.1, Task 1 (#50): a block is answered on the area's issue, the only place the driver reads
/// the owner's rulings from; the advice never sends the owner to the pull request.
#[test]
fn needs_decision_advice_names_the_issue() {
    assert_eq!(
        OwnerReason::NeedsDecision.advice(),
        "Answer on the area's issue (only your comments there are read as rulings), remove the \
         label, then run the build again."
    );
    assert!(!OwnerReason::NeedsDecision.advice().contains("pull request"));
}

#[test]
fn reason_words() {
    let owner = [
        (OwnerReason::NeedsDecision, "needs_decision"),
        (OwnerReason::WrongBranches, "wrong_branches"),
        (OwnerReason::ShortFileList, "short_file_list"),
        (OwnerReason::ProtectedPath, "protected_path"),
        (OwnerReason::LabelWithoutMerge, "label_without_merge"),
        (OwnerReason::ConfigChanged, "config_changed"),
        (OwnerReason::Tamper, "tamper"),
        (OwnerReason::StrayProcess, "stray_process"),
        (OwnerReason::Config, "config"),
        (OwnerReason::GithubError, "github_error"),
        (OwnerReason::UserManager, "user_manager"),
        (OwnerReason::CommentsChanged, "comments_changed"),
        (OwnerReason::NoReceipt, "no_receipt"),
        (OwnerReason::IssueAmbiguous, "issue_ambiguous"),
        (OwnerReason::IssueMissing, "issue_missing"),
        (OwnerReason::ClaudeAccount, "claude_account"),
        (OwnerReason::SessionFailing, "session_failing"),
        (OwnerReason::SubmodulePin, "submodule_pin"),
        (OwnerReason::LinkOut, "link_out"),
        (OwnerReason::Journal, "journal"),
    ];
    for (r, w) in owner {
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            format!("\"{w}\""),
            "{w}"
        );
    }
    for (r, w) in [
        (WaitWhy::UsageLimit, "usage_limit"),
        (WaitWhy::Service, "service"),
        (WaitWhy::Account, "account"),
        (WaitWhy::Github, "github"),
    ] {
        assert_eq!(serde_json::to_string(&r).unwrap(), format!("\"{w}\""));
        assert_eq!(
            serde_json::from_str::<WaitWhy>(&format!("\"{w}\"")).unwrap(),
            r
        );
    }
    let wait = [
        (WaitReason::NoPr, "no_pr"),
        (WaitReason::Draft, "draft"),
        (WaitReason::Checks, "checks"),
        (WaitReason::RulingUnread, "ruling_unread"),
        (WaitReason::PlanUnread, "plan_unread"),
        (WaitReason::Changed, "changed"),
        (WaitReason::ChecksFailed, "checks_failed"),
        (WaitReason::MergeFailed, "merge_failed"),
    ];
    for (r, w) in wait {
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            format!("\"{w}\""),
            "{w}"
        );
    }
    let end = [
        (RunEndReason::Built, "built"),
        (RunEndReason::StopSession, "stop_session"),
        (RunEndReason::StopArea, "stop_area"),
        (RunEndReason::Owner, "owner"),
        (RunEndReason::SessionsUsedUp, "sessions_used_up"),
        (RunEndReason::WaitUsedUp, "wait_used_up"),
        (RunEndReason::Setup, "setup"),
    ];
    for (r, w) in end {
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            format!("\"{w}\""),
            "{w}"
        );
    }
    let s = [
        (SessionEndReason::Finished, "finished"),
        (SessionEndReason::UsageLimit, "usage_limit"),
        (SessionEndReason::Service, "service"),
        (SessionEndReason::Account, "account"),
        (SessionEndReason::Failed, "failed"),
        (SessionEndReason::Aborted, "aborted"),
    ];
    for (r, w) in s {
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            format!("\"{w}\""),
            "{w}"
        );
    }
}

#[test]
fn render_each_event() {
    for (name, ev, _, text) in all() {
        assert_eq!(render_text(&env(ev)), text, "row {name}");
    }
}

fn paths(dir: &std::path::Path) -> StatePaths {
    StatePaths {
        dir: dir.join("m39"),
    }
}

#[test]
fn log_appends_lines_mode_0600_and_tracks_last_time() {
    let d = tempfile::tempdir().unwrap();
    let p = paths(d.path());
    let log = EventLog::open(&p, "m39", t("2026-11-23T10:00:00Z")).unwrap();
    assert_eq!(log.last_time(), t("2026-11-23T10:00:00Z"));
    let run_end = Event::RunEnded {
        exit_code: 0,
        reason: RunEndReason::Built,
        detail: String::new(),
        totals: None,
        after: None,
    };
    log.write_at(t("2026-11-23T10:15:00Z"), run_end.clone())
        .unwrap();
    log.write_at(t("2026-11-23T10:16:00Z"), run_end).unwrap();
    assert_eq!(log.last_time(), t("2026-11-23T10:16:00Z"));
    let mode = std::fs::metadata(p.driver_log())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let text = std::fs::read_to_string(p.driver_log()).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(text.ends_with('\n'));
    // A second open appends.
    let log2 = EventLog::open(&p, "m39", t("2026-11-23T11:00:00Z")).unwrap();
    log2.write(Event::RunEnded {
        exit_code: 0,
        reason: RunEndReason::Built,
        detail: String::new(),
        totals: None,
        after: None,
    })
    .unwrap();
    let (events, skipped) = read_events(&p.driver_log()).unwrap();
    assert_eq!((events.len(), skipped), (3, 0));
    assert_eq!(events[2].run, "2026-11-23T11:00:00Z");
}

#[test]
fn unknown_lines_skipped() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("driver.log");
    let good = all()[0].2;
    std::fs::write(
        &f,
        format!("{good}\nnot json\n\n{{\"format\":1,\"event\":\"mystery\"}}\n{good}\n"),
    )
    .unwrap();
    let (events, skipped) = read_events(&f).unwrap();
    assert_eq!((events.len(), skipped), (2, 2));
}

#[test]
fn unknown_reason_kept_rendered_and_notified() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("driver.log");
    let line = r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"stopped_for_owner","area":"07","pr":null,"reason":"brand_new","detail":"x"}"#;
    std::fs::write(&f, format!("{line}\n")).unwrap();
    let (events, skipped) = read_events(&f).unwrap();
    assert_eq!((events.len(), skipped), (1, 0));
    assert!(render_text(&events[0]).contains("brand_new"));
    assert!(factoryctl::notify::notifies(&events[0].event));
    assert_eq!(serde_json::to_string(&events[0]).unwrap(), line);
}

#[test]
fn other_format_skipped() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("driver.log");
    let line = all()[0].2.replace("\"format\":1", "\"format\":2");
    std::fs::write(&f, format!("{line}\n")).unwrap();
    let (events, skipped) = read_events(&f).unwrap();
    assert_eq!((events.len(), skipped), (0, 1));
}

/// The advice for a changed config and for a new Claude Code names the command in full, with the
/// build argument it needs.
#[test]
fn advice_names_the_full_commands() {
    assert!(
        OwnerReason::ConfigChanged
            .advice()
            .contains("`factoryctl accept config <build>`"),
        "{}",
        OwnerReason::ConfigChanged.advice()
    );
    // Only tested versions run: the advice names the install line, never `accept claude-version`.
    let advice = OwnerReason::ClaudeVersion.advice();
    assert!(
        advice.contains(
            "`sudo apt install claude-code=<version>` then `sudo apt-mark hold claude-code`"
        ) && !advice.contains("accept claude-version"),
        "{advice}"
    );
}

/// `several_builds`, the reason of 0.2.0 to 0.3.0's one build per server, is still read and
/// shown from a log written before 0.4.0: its word kept, and its advice says what 0.4.0 changed.
#[test]
fn several_builds_reason_still_rendered_for_old_logs() {
    let r: OwnerReason = serde_json::from_str("\"several_builds\"").unwrap();
    assert_eq!(r, OwnerReason::SeveralBuilds);
    assert_eq!(serde_json::to_string(&r).unwrap(), "\"several_builds\"");
    let a = r.advice();
    assert!(
        a.contains("A release before 0.4.0") && a.contains("several builds may be installed"),
        "{a}"
    );
    // An old line, as 0.3.0 wrote it, read back and shown with its word and its advice.
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("driver.log");
    let line = r#"{"format":1,"time":"2026-12-10T10:15:00Z","build":"m39","run":"2026-12-10T10:00:00Z","event":"stopped_for_owner","area":"07","pr":null,"reason":"several_builds","detail":"several build configs in /etc/factoryctl/builds"}"#;
    std::fs::write(&f, format!("{line}\n")).unwrap();
    let (events, skipped) = read_events(&f).unwrap();
    assert_eq!((events.len(), skipped), (1, 0));
    let text = render_text(&events[0]);
    assert!(
        text.contains("several_builds") && text.contains("A release before 0.4.0"),
        "{text}"
    );
    assert_eq!(serde_json::to_string(&events[0]).unwrap(), line);
}

/// `builds_clash` (0.4.0, choice 9): the reason a run stops with when another build's config
/// cannot be read or clashes, or another build holds the server lock, and its advice.
#[test]
fn builds_clash_reason() {
    let r: OwnerReason = serde_json::from_str("\"builds_clash\"").unwrap();
    assert_eq!(r, OwnerReason::BuildsClash);
    assert_eq!(serde_json::to_string(&r).unwrap(), "\"builds_clash\"");
    let a = r.advice();
    assert!(
        a.contains("cannot be read or clashes") && a.contains("only when no build runs"),
        "{a}"
    );
}

/// 0.2.0, Task 14: the three new events, and `accept plan`'s (0.3.0, #63), their JSON and their text;
/// each is notified.
#[test]
fn comment_events() {
    use factoryctl::events::{Envelope, Event, render_text};
    use factoryctl::notify::notifies;
    let rows = [
        (
            Event::CommentsUpdated {
                area: "07".into(),
                ids: vec![101, 102],
            },
            r#""event":"comments_updated","area":"07","ids":[101,102]"#,
            "area 07: you edited comments 101, 102: unread until a session reads them",
        ),
        (
            Event::CommentsAccepted {
                area: "07".into(),
                ids: vec!["101".into(), "D1".into(), "#47->#49".into()],
            },
            r##""event":"comments_accepted","area":"07","ids":["101","D1","#47->#49"]"##,
            "area 07: comment changes accepted: 101, D1, #47->#49",
        ),
        (
            Event::PlanAccepted {
                area: "07".into(),
                from: Some("aaaa".into()),
                to: "bbbb".into(),
            },
            r#""event":"plan_accepted","area":"07","from":"aaaa","to":"bbbb"}"#,
            "area 07: its replaced plan was accepted: SHA-256 aaaa before, bbbb now",
        ),
        (
            Event::PlanAccepted {
                area: "07".into(),
                from: None,
                to: "bbbb".into(),
            },
            r#""event":"plan_accepted","area":"07","to":"bbbb"}"#,
            "area 07: its replaced plan was accepted: SHA-256 not known before, bbbb now",
        ),
        (
            Event::RulingsAfterMerge {
                area: "07".into(),
                ids: vec![102],
                detail: String::new(),
            },
            r#""event":"rulings_after_merge","area":"07","ids":[102]}"#,
            "area 07: built, but comment 102 was not read by a session",
        ),
    ];
    for (event, json, text) in rows {
        let env = Envelope {
            format: 1,
            time: "2026-12-01T10:00:00Z".into(),
            build: "m39".into(),
            run: "2026-12-01T09:00:00Z".into(),
            event: event.clone(),
        };
        let line = serde_json::to_string(&env).unwrap();
        assert!(line.contains(json), "{line}");
        assert_eq!(serde_json::from_str::<Envelope>(&line).unwrap(), env);
        assert!(render_text(&env).contains(text), "{}", render_text(&env));
        assert!(notifies(&event), "{line}");
    }
    for r in [
        OwnerReason::CommentsChanged,
        OwnerReason::NoReceipt,
        OwnerReason::IssueAmbiguous,
        OwnerReason::IssueMissing,
        OwnerReason::ClaudeAccount,
        OwnerReason::SessionFailing,
    ] {
        assert!(!r.advice().is_empty(), "{r:?}");
    }
    // A closed issue still counts as the area's.
    let advice = OwnerReason::IssueAmbiguous.advice();
    assert!(
        advice.contains("retitle all but one, or take the area label off"),
        "{advice}"
    );
    assert!(
        OwnerReason::CommentsChanged
            .advice()
            .contains("accept comments")
    );
}

/// 0.2.2 (#58): the line says when the root step recorded the baseline, before the session.
#[test]
fn config_accepted_text_names_the_time() {
    let ev = Event::ConfigAccepted {
        paths: "checkout/.git/config (rehashed for format 3)".into(),
        received: Some("2026-12-15T19:31:48Z".into()),
    };
    let text = render_text(&env(ev.clone()));
    assert!(
        text.ends_with(
            "build user's configuration accepted as the new baseline before the session \
             (19:31:48Z): checkout/.git/config (rehashed for format 3)"
        ),
        "{text}"
    );
    let json = serde_json::to_string(&env(ev.clone())).unwrap();
    assert!(
        json.contains(r#""received":"2026-12-15T19:31:48Z""#),
        "{json}"
    );
    let back: Envelope = serde_json::from_str(&json).unwrap();
    assert_eq!(back.event, ev);
}

/// An older `driver.log` line has no `received`: it parses and reads as it always did.
#[test]
fn config_accepted_old_event_still_renders() {
    let json = r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"config_accepted","paths":".claude/settings.json"}"#;
    let back: Envelope = serde_json::from_str(json).unwrap();
    assert_eq!(
        back.event,
        Event::ConfigAccepted {
            paths: ".claude/settings.json".into(),
            received: None
        }
    );
    assert!(
        render_text(&back).ends_with(
            "build user's configuration accepted as the new baseline: .claude/settings.json"
        ),
        "{}",
        render_text(&back)
    );
}

/// 0.3.0 (#72): the advice of a `tamper` stop fits each of its details: a changed file, a
/// checkout or worktree that is behind, and one that could not be brought up to date.
#[test]
fn tamper_advice_fits_every_detail() {
    let a = OwnerReason::Tamper.advice();
    for word in [
        "checkout or worktree",
        "behind",
        "up to date",
        "changed",
        "restore",
    ] {
        assert!(a.contains(word), "{a} lacks {word}");
    }
}

/// What a session was handed, worked out from the body sent. Rulings alone are not written, so that
/// line is as it was before plans.
#[test]
fn handed_from_the_body() {
    use factoryctl::session::{Body, Ruling, SentPlan};
    let plan = SentPlan {
        path: "docs/p.md".into(),
        sha256: "0".repeat(64),
        text: "x".into(),
        changed: false,
    };
    let ruling = Ruling {
        id: 1,
        text: "x".into(),
    };
    for (plan, rulings, want) in [
        (None, vec![ruling.clone()], Handed::Rulings),
        (Some(plan.clone()), vec![], Handed::Plan),
        (Some(plan), vec![ruling], Handed::PlanAndRulings),
    ] {
        assert_eq!(Body { plan, rulings }.handed(), want);
    }
}

// ---- submodule pins in `area_built` (0.3.0, plan 3, Task 1: #66) ----

const OLD_PIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEW_PIN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn built_with(pins: Vec<Pin>, pins_unknown: bool) -> Envelope {
    env(Event::AreaBuilt {
        area: "07".into(),
        pr: 12,
        merge_sha: "abc123".into(),
        head_sha: "def456".into(),
        pins,
        pins_unknown,
        pins_refused: false,
        totals: None,
    })
}

fn pin(path: &str, from: Option<&str>) -> Pin {
    Pin {
        path: path.into(),
        repository: "Consultologist/consultologist-package-format".into(),
        from: from.map(str::to_string),
        to: NEW_PIN.into(),
    }
}

/// `pins` in the JSON: path, repository, from (`null` for a new submodule) and to, each pin.
#[test]
fn area_built_pins_json() {
    let e = built_with(
        vec![pin("external/pf", Some(OLD_PIN)), pin("external/new", None)],
        false,
    );
    let json = serde_json::to_string(&e).unwrap();
    assert_eq!(
        json,
        format!(
            r#"{{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"area_built","area":"07","pr":12,"merge_sha":"abc123","head_sha":"def456","pins":[{{"path":"external/pf","repository":"Consultologist/consultologist-package-format","from":"{OLD_PIN}","to":"{NEW_PIN}"}},{{"path":"external/new","repository":"Consultologist/consultologist-package-format","from":null,"to":"{NEW_PIN}"}}]}}"#
        )
    );
    let back: Envelope = serde_json::from_str(&json).unwrap();
    assert_eq!(back, e);
}

/// A line from before 0.3.0, without `pins`, still reads: no pin, none unknown.
#[test]
fn area_built_without_pins_still_reads() {
    let line = r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"area_built","area":"07","pr":12,"merge_sha":"abc123","head_sha":"def456"}"#;
    let back: Envelope = serde_json::from_str(line).unwrap();
    assert_eq!(back, built_with(vec![], false));
}

/// The text: one line per pin under the event's, with GitHub's compare link (a new submodule's
/// commit link), the path escaped.
#[test]
fn area_built_pins_text() {
    let e = built_with(
        vec![
            pin("external/pf", Some(OLD_PIN)),
            pin("external/new", None),
            pin("external/a\u{1b}b", Some(OLD_PIN)),
        ],
        false,
    );
    let text = render_text(&e);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        [
            "2026-11-23 10:15:00Z  area 07: built, PR #12 merged as abc123 (head def456), 3 submodule pins moved:",
            &format!(
                "  external/pf (Consultologist/consultologist-package-format): {OLD_PIN} to {NEW_PIN}, https://github.com/Consultologist/consultologist-package-format/compare/{OLD_PIN}...{NEW_PIN}"
            ),
            &format!(
                "  external/new (Consultologist/consultologist-package-format): new at {NEW_PIN}, https://github.com/Consultologist/consultologist-package-format/commit/{NEW_PIN}"
            ),
            &format!(
                "  external/a\\x1bb (Consultologist/consultologist-package-format): {OLD_PIN} to {NEW_PIN}, https://github.com/Consultologist/consultologist-package-format/compare/{OLD_PIN}...{NEW_PIN}"
            ),
        ]
    );
}

/// A merge found afterwards whose pins could not be read says so, never "none moved".
#[test]
fn area_built_pins_unknown() {
    let e = built_with(vec![], true);
    let json = serde_json::to_string(&e).unwrap();
    assert!(
        json.ends_with(r#""pins":[],"pins_unknown":true}"#),
        "{json}"
    );
    assert_eq!(serde_json::from_str::<Envelope>(&json).unwrap(), e);
    assert_eq!(
        render_text(&e),
        "2026-11-23 10:15:00Z  area 07: built, PR #12 merged as abc123 (head def456); the \
         submodule pins it moved could not be read"
    );
}

/// `submodule_pin`: the word, and what the owner does.
#[test]
fn submodule_pin_reason() {
    let line = r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"stopped_for_owner","area":"07","pr":12,"reason":"submodule_pin","detail":"why"}"#;
    let read: Envelope = serde_json::from_str(line).unwrap();
    assert!(matches!(
        &read.event,
        Event::StoppedForOwner {
            reason: OwnerReason::SubmodulePin,
            ..
        }
    ));
    assert_eq!(serde_json::to_string(&read).unwrap(), line);
    let a = OwnerReason::SubmodulePin.advice();
    for want in [
        "content repository",
        "merge the pull request yourself",
        "run the build again",
    ] {
        assert!(a.contains(want), "no {want:?} in {a}");
    }
}

/// A merge found afterwards whose pins were read and do not pass the gate's rules (an owner's merge
/// of a removal, say) says so: neither "none moved" nor "could not be read".
#[test]
fn area_built_pins_refused() {
    let e = env(Event::AreaBuilt {
        area: "07".into(),
        pr: 12,
        merge_sha: "abc123".into(),
        head_sha: "def456".into(),
        pins: vec![],
        pins_unknown: false,
        pins_refused: true,
        totals: None,
    });
    let json = serde_json::to_string(&e).unwrap();
    assert!(
        json.ends_with(r#""pins":[],"pins_refused":true}"#),
        "{json}"
    );
    assert_eq!(serde_json::from_str::<Envelope>(&json).unwrap(), e);
    assert_eq!(
        render_text(&e),
        "2026-11-23 10:15:00Z  area 07: built, PR #12 merged as abc123 (head def456); the \
         submodule pins it moved were read and do not pass the gate's rules"
    );
}

/// `link_out` (0.3.0, #101): the word, and what the owner does.
#[test]
fn link_out_reason() {
    let line = r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"stopped_for_owner","area":"07","pr":12,"reason":"link_out","detail":"why"}"#;
    let read: Envelope = serde_json::from_str(line).unwrap();
    assert!(matches!(
        &read.event,
        Event::StoppedForOwner {
            reason: OwnerReason::LinkOut,
            ..
        }
    ));
    assert_eq!(serde_json::to_string(&read).unwrap(), line);
    let a = OwnerReason::LinkOut.advice();
    for want in [
        "symbolic link",
        "path, its target and why",
        "on the base branch yourself",
        "run the build again",
    ] {
        assert!(a.contains(want), "no {want:?} in {a}");
    }
}

/// The figures inside events read leniently (0.3.0, #82, review Minor 3): a field a later version
/// adds to them does not make the line unreadable.
#[test]
fn usage_in_events_reads_fields_added_later() {
    let line = r#"{"format":1,"time":"2026-11-23T10:15:00Z","build":"m39","run":"2026-11-23T10:00:00Z","event":"area_built","area":"07","pr":12,"merge_sha":"abc123","head_sha":"def456","pins":[],"totals":{"sessions":1,"unknown":0,"later":true,"usage":{"input":1,"output":2,"cache_read":3,"cache_written":4,"cost_usd":0.5,"models":["m"],"later":7}}}"#;
    let e: Envelope = serde_json::from_str(line).unwrap();
    match e.event {
        Event::AreaBuilt {
            totals: Some(t), ..
        } => assert_eq!((t.sessions, t.usage.input, t.usage.cost_usd), (1, 1, 0.5)),
        other => panic!("{other:?}"),
    }
}

/// More than 20 models across sessions (review Minor 2): the first 20 names are kept, the rest
/// counted, so a session's own `result` lines cannot make an event line grow without a bound.
#[test]
fn usage_models_capped_in_text() {
    let mut u = Usage::default();
    for n in 0..25 {
        u.add(&Usage {
            models: vec![format!("m{n:02}")],
            ..Usage::default()
        });
    }
    assert_eq!(u.models.len(), 20);
    assert_eq!(u.more_models, 5);
    let text = usage_text(&u);
    assert!(text.ends_with("m19, and 5 more)"), "{text}");
}

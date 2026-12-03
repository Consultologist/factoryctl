//! The driver's loop over areas through `FakeGh`, `FakeStarter`, a fake clock, a fake process
//! probe and a fake tamper check, in a temporary state folder. A wrong step here moves on, keeps
//! going or merges on doubt, or stops the build when it should go on.

mod common;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use common::FakeStarter;
use factoryctl::claude_version::newest;
use factoryctl::config::BuildConfig;
use factoryctl::driver::{
    Driver, ProcProbe, ProcessProbe, RunEnd, Tamper, proc_processes, run_driver,
};
use factoryctl::events::{
    Envelope, Event, EventLog, OwnerReason, RunEndReason, SessionEndReason, read_events,
};
use factoryctl::gate::run::Clock;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{Gh, GhError, Method, parse_time};
use factoryctl::notify::Notifier;
use factoryctl::protected::Protected;
use factoryctl::session::{
    Accepted, Interrupt, SessionReply, SessionRun, SessionStarter, StartError,
};
use factoryctl::state::{Counts, DriverStatus, Mode, StatePaths, StopMode, read_stop, write_stop};
use factoryctl::tamper::TamperFailure;
use serde_json::{Value, json};
use time::OffsetDateTime;

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const HOUR: Duration = Duration::from_secs(3600);
const MINUTE: Duration = Duration::from_secs(60);
/// The longest a test waits on another thread before it fails.
const WAIT_AT_MOST: Duration = Duration::from_secs(10);

// ---- fakes ----

/// A clock whose `sleep` advances `now` and is logged.
struct FakeClock {
    now: Cell<OffsetDateTime>,
    sleeps: RefCell<Vec<Duration>>,
    /// Run once, at the next sleep (as if done during the wait).
    on_sleep: RefCell<Option<Box<dyn FnOnce()>>>,
    /// What `interrupted` answers once the clock has slept (as if the stop file or a signal
    /// came during the wait), and from the start when `interrupt_now` is set.
    interrupt: Cell<Option<Interrupt>>,
    interrupt_now: Cell<bool>,
}

impl FakeClock {
    fn new() -> FakeClock {
        FakeClock {
            now: Cell::new(parse_time("2026-11-23T12:00:00Z").unwrap()),
            sleeps: RefCell::new(Vec::new()),
            on_sleep: RefCell::new(None),
            interrupt: Cell::new(None),
            interrupt_now: Cell::new(false),
        }
    }
    fn sleeps(&self) -> Vec<Duration> {
        self.sleeps.borrow().clone()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> OffsetDateTime {
        self.now.get()
    }
    fn sleep(&self, d: Duration) {
        self.sleeps.borrow_mut().push(d);
        if let Some(f) = self.on_sleep.borrow_mut().take() {
            f();
        }
        self.now
            .set(self.now.get() + time::Duration::try_from(d).unwrap());
        if self.interrupt.get().is_some() {
            self.interrupt_now.set(true);
        }
    }
    fn interrupted(&self) -> Option<Interrupt> {
        if self.interrupt_now.get() {
            self.interrupt.get()
        } else {
            None
        }
    }
}

/// `FakeGh`, with every `comments?since=<time>` query answered as `comments?since=*`: the
/// time is the last session's start, which the loop picks.
struct AnySince(FakeGh);

fn any_since(path: &str) -> String {
    const KEY: &str = "/comments?since=";
    let Some(i) = path.find(KEY) else {
        return path.to_string();
    };
    let rest = &path[i + KEY.len()..];
    let tail = rest.find('&').map_or("", |j| &rest[j..]);
    format!("{}{KEY}*{tail}", &path[..i])
}

impl Gh for AnySince {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        self.0.call(method, &any_since(path), fields)
    }
}

/// Answers in order, the last repeating; empty answers `Ok(vec![])`.
struct Scripted<T: Clone>(Mutex<VecDeque<T>>, Mutex<usize>);

impl<T: Clone> Scripted<T> {
    fn new(answers: Vec<T>) -> Self {
        Scripted(Mutex::new(answers.into()), Mutex::new(0))
    }
    fn next(&self) -> Option<T> {
        *self.1.lock().unwrap() += 1;
        let mut q = self.0.lock().unwrap();
        if q.len() > 1 {
            q.pop_front()
        } else {
            q.front().cloned()
        }
    }
    fn calls(&self) -> usize {
        *self.1.lock().unwrap()
    }
}

struct FakeProbe(
    Scripted<Result<Vec<u32>, String>>,
    Scripted<Result<Option<String>, String>>,
    Scripted<factoryctl::user_manager::Facts>,
);

impl ProcessProbe for FakeProbe {
    fn build_user_processes(&self, user: &str) -> Result<Vec<u32>, String> {
        assert_eq!(user, "builder");
        self.0.next().unwrap_or(Ok(vec![]))
    }
    fn claude_version(&self) -> Result<Option<String>, String> {
        self.1
            .next()
            .unwrap_or(Ok(Some(newest().version.to_string())))
    }
    fn user_manager(&self, user: &str) -> factoryctl::user_manager::Facts {
        assert_eq!(user, "builder");
        self.2.next().unwrap_or_else(common::no_user_manager)
    }
}

struct FakeTamper(Scripted<Result<Vec<String>, TamperFailure>>);

impl Tamper for FakeTamper {
    fn check(&self) -> Result<Vec<String>, TamperFailure> {
        self.0.next().unwrap_or(Ok(vec![]))
    }
}

/// Records every notification; fails them all when `fail`.
#[derive(Default)]
struct RecordingNotifier {
    sent: Mutex<Vec<(String, String)>>,
    fail: bool,
}

impl Notifier for RecordingNotifier {
    fn notify(&self, title: &str, message: &str) -> Result<(), String> {
        self.sent
            .lock()
            .unwrap()
            .push((title.to_string(), message.to_string()));
        if self.fail {
            Err("ntfy is down".to_string())
        } else {
            Ok(())
        }
    }
}

/// Something done to the state folder.
type StateAction = fn(&StatePaths);

/// A starter that, on its `at`-th session call (from 1), writes a stop file first, and
/// records what `sessions.toml` held during each call.
struct Watching<'a> {
    inner: FakeStarter,
    paths: &'a StatePaths,
    stop_at: Option<(usize, StopMode)>,
    /// Done to the state folder during the given call (from 1), before it returns.
    on_call: Vec<(usize, StateAction)>,
    calls: Cell<usize>,
    used_during: RefCell<Vec<u32>>,
    /// `driver.json`'s session number and start during each call.
    status_during: RefCell<Vec<(Option<u32>, Option<String>)>>,
}

impl<'a> Watching<'a> {
    fn new(paths: &'a StatePaths) -> Self {
        Watching {
            inner: FakeStarter::new(),
            paths,
            stop_at: None,
            on_call: Vec::new(),
            calls: Cell::new(0),
            used_during: RefCell::new(Vec::new()),
            status_during: RefCell::new(Vec::new()),
        }
    }
}

impl SessionStarter for Watching<'_> {
    fn session(
        &self,
        build: &str,
        area: &str,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
    ) -> Result<SessionRun, StartError> {
        self.calls.set(self.calls.get() + 1);
        self.used_during
            .borrow_mut()
            .push(Counts::load(self.paths).unwrap().used(area));
        let status = DriverStatus::read(self.paths).unwrap().unwrap();
        self.status_during
            .borrow_mut()
            .push((status.session, status.session_started));
        if let Some((at, mode)) = self.stop_at
            && at == self.calls.get()
        {
            write_stop(self.paths, mode).unwrap();
        }
        for (at, f) in &self.on_call {
            if *at == self.calls.get() {
                f(self.paths);
            }
        }
        self.inner.session(build, area, log, watch)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
}

fn exited(code: i32) -> SessionRun {
    SessionRun {
        reply: SessionReply::Exited(code),
        accepted: None,
    }
}

// ---- GitHub scripts ----

fn issues_path(cfg: &BuildConfig) -> String {
    format!(
        "{R}/issues?labels={}&state=all&per_page=100&page=1",
        cfg.labels.area
    )
}

fn pulls_path(cfg: &BuildConfig, area: &str, state: &str) -> String {
    format!(
        "{R}/pulls?state={state}&base={}&head=Consultologist%3Am39-area-{area}&per_page=100&page=1",
        cfg.integration_branch
    )
}

/// Area `area`'s issue: number `40 + area`, so 07 is #47.
fn issue_no(area: &str) -> u64 {
    40 + area.parse::<u64>().unwrap()
}

/// Area `area`'s PR: number `10 + area`, so 07 is #17.
fn pr_no(area: &str) -> u64 {
    10 + area.parse::<u64>().unwrap()
}

fn issue(cfg: &BuildConfig, area: &str, extra: &[&str]) -> Value {
    let mut labels = vec![json!({"name": cfg.labels.area})];
    labels.extend(extra.iter().map(|l| json!({"name": l})));
    json!({"number": issue_no(area), "title": format!("M39 build, area {area}: the thing"), "labels": labels})
}

/// The issue list's answers, one per `area_pass`, in order (the last repeats).
fn issues(gh: &mut FakeGh, cfg: &BuildConfig, lists: Vec<Vec<Value>>) {
    for list in lists {
        gh.on(Method::Get, &issues_path(cfg), Ok(Value::Array(list)));
    }
}

/// Area `area` was built in an earlier run: its merged PR.
fn built_on_github(gh: &mut FakeGh, cfg: &BuildConfig, area: &str) {
    gh.on(
        Method::Get,
        &pulls_path(cfg, area, "closed"),
        Ok(json!([{"number": pr_no(area), "merged_at": "2026-11-20T10:00:00Z"}])),
    );
}

/// Area `area`'s open PR passes the gate: green checks, no ruling, the merge and the marking
/// succeed. `merge` is the merge call's answers.
fn gate_passes(gh: &mut FakeGh, cfg: &BuildConfig, area: &str, merge: Vec<Result<Value, GhError>>) {
    gate(gh, cfg, area, merge, "src/b.rs", "success");
}

/// Area `area`'s open PR, changing `src/a.rs` and `second`, its check `test` concluded
/// `conclusion`; the rest as `gate_passes`.
fn gate(
    gh: &mut FakeGh,
    cfg: &BuildConfig,
    area: &str,
    merge: Vec<Result<Value, GhError>>,
    second: &str,
    conclusion: &str,
) {
    let (n, pr) = (issue_no(area), pr_no(area));
    gh.on(
        Method::Get,
        &pulls_path(cfg, area, "open"),
        Ok(json!([{"number": pr}])),
    );
    gh.on(
        Method::Get,
        &format!("{R}/pulls/{pr}"),
        Ok(json!({
            "number": pr,
            "draft": false,
            "head": {"sha": HEAD, "ref": format!("m39-area-{area}")},
            "base": {"ref": cfg.integration_branch},
            "labels": [{"name": cfg.labels.area}],
            "changed_files": 2,
            "merge_commit_sha": MERGE_SHA
        })),
    );
    gh.on(
        Method::Get,
        &format!("{R}/pulls/{pr}/files?per_page=100&page=1"),
        Ok(json!([{"filename": "src/a.rs"}, {"filename": second}])),
    );
    gh.on(
        Method::Get,
        &format!("{R}/commits/{HEAD}/check-runs?per_page=100&page=1"),
        Ok(json!({"total_count": 1, "check_runs": [
            {"id": 1, "name": "test", "status": "completed", "conclusion": conclusion}
        ]})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/issues/{n}/comments?since=*&per_page=100&page=1"),
        Ok(json!([])),
    );
    for m in merge {
        gh.on(Method::Put, &format!("{R}/pulls/{pr}/merge"), m);
    }
    gh.on(
        Method::Post,
        &format!("{R}/issues/{n}/labels"),
        Ok(json!([])),
    );
    gh.on(
        Method::Post,
        &format!("{R}/issues/{n}/comments"),
        Ok(json!({"id": 1})),
    );
}

/// The merge commit the merge call answers with (not the head that was checked).
const MERGE_SHA: &str = "fedcba9876543210fedcba9876543210fedcba98";

fn merged_ok() -> Result<Value, GhError> {
    Ok(json!({"sha": MERGE_SHA, "merged": true}))
}

// ---- the harness ----

struct World {
    _tmp: tempfile::TempDir,
    cfg: BuildConfig,
    protected: Protected,
    paths: StatePaths,
    clock: FakeClock,
    accepted: std::path::PathBuf,
    /// The folder holding the build's config, `m39.toml`, and nothing else.
    config_dir: std::path::PathBuf,
}

/// The M39 fixture with `areas` as its areas, its state folder created.
fn world(areas: &[&str]) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = common::fixture_build(tmp.path());
    cfg.areas.ids = areas.iter().map(|a| a.to_string()).collect();
    let protected = Protected::for_build(&cfg).unwrap();
    let paths = StatePaths::for_build(&cfg);
    paths.ensure().unwrap();
    World {
        accepted: tmp.path().join("claude-version"),
        config_dir: tmp.path().join("etc"),
        _tmp: tmp,
        cfg,
        protected,
        paths,
        clock: FakeClock::new(),
    }
}

/// Every dependency the loop takes but the starter and GitHub.
struct Parts {
    probe: FakeProbe,
    tamper: FakeTamper,
    notifier: RecordingNotifier,
}

impl Parts {
    fn good() -> Parts {
        Parts {
            probe: FakeProbe(
                Scripted::new(vec![]),
                Scripted::new(vec![]),
                Scripted::new(vec![]),
            ),
            tamper: FakeTamper(Scripted::new(vec![])),
            notifier: RecordingNotifier::default(),
        }
    }
}

fn run(
    w: &World,
    gh: FakeGh,
    starter: &dyn SessionStarter,
    parts: &Parts,
    from: Option<&str>,
) -> RunEnd {
    let gh = AnySince(gh);
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let d = Driver {
        gh: &gh,
        clock: &w.clock,
        starter,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
    };
    run_driver(&d, from)
}

fn events(w: &World) -> Vec<Envelope> {
    read_events(&w.paths.driver_log()).unwrap().0
}

fn names(w: &World) -> Vec<String> {
    events(w)
        .iter()
        .map(|e| {
            serde_json::to_value(&e.event).unwrap()["event"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

fn end(code: u8, reason: RunEndReason) -> RunEnd {
    RunEnd { code, reason }
}

fn last_event(w: &World) -> Event {
    events(w).last().unwrap().event.clone()
}

fn owner_event(w: &World) -> (OwnerReason, String) {
    events(w)
        .iter()
        .find_map(|e| match &e.event {
            Event::StoppedForOwner { reason, detail, .. } => Some((reason.clone(), detail.clone())),
            _ => None,
        })
        .expect("a stopped_for_owner event")
}

fn used(w: &World, area: &str) -> u32 {
    Counts::load(&w.paths).unwrap().used(area)
}

// ---- the tests ----

#[test]
fn all_built_exits_0() {
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![
            issue(&w.cfg, "07", &[&w.cfg.labels.built]),
            issue(&w.cfg, "08", &[&w.cfg.labels.built]),
        ]],
    );
    built_on_github(&mut gh, &w.cfg, "07");
    built_on_github(&mut gh, &w.cfg, "08");
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(starter.calls().is_empty());
    // An already-built area passes without an `area_built` event.
    assert_eq!(names(&w), ["run_started", "run_ended"]);
    match &events(&w)[0].event {
        Event::RunStarted {
            version,
            from_area,
            areas,
        } => {
            assert_eq!(version, env!("CARGO_PKG_VERSION"));
            assert_eq!(from_area, "07");
            assert_eq!(areas, &["07", "08"]);
        }
        other => panic!("want run_started, got {other:?}"),
    }
    assert_eq!(
        DriverStatus::read(&w.paths).unwrap().unwrap().last_exit,
        Some(0)
    );
}

#[test]
fn session_then_merge() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &["{\"type\":\"result\"}"]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls(), [("m39".to_string(), "07".to_string())]);
    assert_eq!(used(&w, "07"), 1);
    assert!(w.clock.sleeps().is_empty());
    let evs = events(&w);
    let started = evs
        .iter()
        .find_map(|e| match &e.event {
            Event::SessionStarted {
                area,
                session,
                log,
                folder_links,
            } => Some((area.clone(), *session, log.clone(), folder_links.clone())),
            _ => None,
        })
        .unwrap();
    let log = w.paths.session_log("07", w.clock.now());
    assert_eq!(
        started,
        ("07".to_string(), 1, log.display().to_string(), vec![])
    );
    assert!(std::fs::read_to_string(&log).unwrap().contains("result"));
    assert!(evs.iter().any(|e| e.event
        == Event::AreaBuilt {
            area: "07".into(),
            pr: 17,
            merge_sha: MERGE_SHA.into(),
            head_sha: HEAD.into()
        }));
    assert!(evs.iter().any(|e| e.event
        == Event::SessionEnded {
            area: "07".into(),
            session: 1,
            exit_code: 0,
            reason: factoryctl::events::SessionEndReason::Finished,
            detail: String::new(),
        }));
    let status = DriverStatus::read(&w.paths).unwrap().unwrap();
    assert_eq!(status.area.as_deref(), Some("07"));
    // The session has ended: driver.json no longer shows one running.
    assert_eq!((status.session, status.session_started), (None, None));
    assert_eq!(status.mode, Mode::Foreground);
    assert_eq!(status.last_exit, Some(0));
}

/// Each row's issue (or GitHub answer) needs the owner: exit 3, `stopped_for_owner` with the
/// reason, and no session.
#[test]
fn needs_owner_exits_3() {
    type Setup = fn(&mut FakeGh, &BuildConfig);
    let rows: Vec<(&str, Setup, OwnerReason)> = vec![
        (
            "needs-decision",
            |gh, cfg| issues(gh, cfg, vec![vec![issue(cfg, "07", &["needs-decision"])]]),
            OwnerReason::NeedsDecision,
        ),
        (
            "label without merge",
            |gh, cfg| {
                issues(gh, cfg, vec![vec![issue(cfg, "07", &[&cfg.labels.built])]]);
                gh.on(Method::Get, &pulls_path(cfg, "07", "closed"), Ok(json!([])));
            },
            OwnerReason::LabelWithoutMerge,
        ),
        (
            "github down",
            |gh, cfg| {
                gh.on(
                    Method::Get,
                    &issues_path(cfg),
                    Err(GhError {
                        status: Some(502),
                        message: "Bad Gateway".into(),
                    }),
                );
            },
            OwnerReason::GithubError,
        ),
    ];
    for (name, setup, reason) in rows {
        let w = world(&["07", "08"]);
        let mut gh = FakeGh::new();
        setup(&mut gh, &w.cfg);
        let starter = FakeStarter::new();
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(3, RunEndReason::Owner), "row {name}");
        assert!(starter.calls().is_empty(), "row {name}");
        assert_eq!(owner_event(&w).0, reason, "row {name}");
        assert_eq!(
            names(&w),
            ["run_started", "stopped_for_owner", "run_ended"],
            "row {name}"
        );
    }
}

#[test]
fn sessions_used_up_exits_4() {
    let w = world(&["07"]);
    let mut counts = Counts::default();
    for _ in 0..w.cfg.sessions.max_sessions {
        counts.record_session("07");
    }
    counts.save(&w.paths).unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert!(starter.calls().is_empty());
    assert_eq!(used(&w, "07"), 8);
    // Only `run_ended` names it: no `stopped_for_owner`.
    assert_eq!(names(&w), ["run_started", "run_ended"]);
    // The limit is checked before the probe and the tamper check.
    assert_eq!(parts.probe.0.calls(), 0);
    assert_eq!(parts.tamper.0.calls(), 0);
}

/// A gate reason is written before the limit stops the run.
#[test]
fn gate_waiting_written_before_the_limit() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 0;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gh.on(
        Method::Get,
        &pulls_path(&w.cfg, "07", "open"),
        Ok(json!([])),
    );
    gh.on(
        Method::Get,
        &pulls_path(&w.cfg, "07", "closed"),
        Ok(json!([])),
    );
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(names(&w), ["run_started", "gate_waiting", "run_ended"]);
}

#[test]
fn grant_allows_more() {
    let w = world(&["07"]);
    let mut counts = Counts::default();
    for _ in 0..w.cfg.sessions.max_sessions {
        counts.record_session("07");
    }
    counts.grant("07", 1);
    counts.save(&w.paths).unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(used(&w, "07"), 9);
}

#[test]
fn session_stop_removes_file() {
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let mut starter = Watching::new(&w.paths);
    starter.stop_at = Some((1, StopMode::Session));
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert_eq!(starter.calls.get(), 1);
    assert_eq!(read_stop(&w.paths).unwrap(), None);
    assert!(!w.paths.stop().exists());
    assert_eq!(
        last_event(&w),
        Event::RunEnded {
            exit_code: 0,
            reason: RunEndReason::StopSession,
            detail: String::new(),
        }
    );
}

/// Review Focus 3: an `area` stop written during area 07's session lets 07 keep its sessions
/// until the gate merges it; the driver stops before 08, exit 0, the file gone.
#[test]
fn area_stop_waits_for_merge() {
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let mut starter = Watching::new(&w.paths);
    starter.stop_at = Some((1, StopMode::Area));
    starter.inner.push_session(exited(0), &[]);
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopArea));
    assert_eq!(
        starter.inner.calls(),
        [
            ("m39".to_string(), "07".to_string()),
            ("m39".to_string(), "07".to_string())
        ]
    );
    assert!(!w.paths.stop().exists());
    assert_eq!(
        names(&w),
        [
            "run_started",
            "session_started",
            "session_ended",
            "session_started",
            "session_ended",
            "area_built",
            "run_ended"
        ]
    );
    assert_eq!(
        last_event(&w),
        Event::RunEnded {
            exit_code: 0,
            reason: RunEndReason::StopArea,
            detail: String::new(),
        }
    );
}

/// A block still stops the driver whatever the stop's mode, and the stop file stays.
#[test]
fn area_stop_does_not_hide_a_block() {
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![issue(&w.cfg, "07", &["needs-decision"])]],
    );
    let mut starter = Watching::new(&w.paths);
    starter.stop_at = Some((1, StopMode::Area));
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(read_stop(&w.paths).unwrap(), Some(StopMode::Area));
}

#[test]
fn corrupt_stop_file_needs_owner() {
    let w = world(&["07"]);
    std::fs::write(w.paths.stop(), "later\n").unwrap();
    let gh = FakeGh::new();
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("\"later\""), "{detail}");
    assert!(starter.calls().is_empty());
}

#[test]
fn refused_exits_3_config_changed() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Refused("~/.claude/settings.json changed".into()),
            accepted: None,
        },
        &[],
    );
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(
        owner_event(&w),
        (
            OwnerReason::ConfigChanged,
            "~/.claude/settings.json changed".to_string()
        )
    );
    assert_eq!(
        names(&w),
        [
            "run_started",
            "session_started",
            "session_ended",
            "stopped_for_owner",
            "run_ended"
        ]
    );
    assert!(w.clock.sleeps().is_empty());
}

/// A non-zero exit or a closed connection: `session_ended` `failed`, one wait of
/// `wait_minutes`, then the next pass.
#[test]
fn failed_session_waits() {
    let rows: Vec<(&str, Option<SessionRun>, i32)> = vec![
        ("exit 1", Some(exited(1)), 1),
        // A session stopped from outside (`systemctl stop`, a shutdown): the wrapper exits
        // 128 + the signal (Task 17, fix round 1), a failure, never `finished`.
        ("exit 143", Some(exited(143)), 143),
        (
            "closed",
            Some(SessionRun {
                reply: SessionReply::Closed,
                accepted: None,
            }),
            -1,
        ),
    ];
    for (name, first, code) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(
            &mut gh,
            &w.cfg,
            vec![vec![], vec![], vec![issue(&w.cfg, "07", &[])]],
        );
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        let starter = FakeStarter::new();
        match first {
            Some(r) => starter.push_session(r, &[]),
            None => starter.push_session_err("cannot connect to the session socket"),
        }
        starter.push_session(exited(0), &[]);
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(0, RunEndReason::Built), "row {name}");
        assert_eq!(w.clock.sleeps(), [HOUR], "row {name}");
        assert_eq!(used(&w, "07"), 2, "row {name}");
        let first_end = events(&w)
            .iter()
            .find_map(|e| match &e.event {
                Event::SessionEnded {
                    exit_code, reason, ..
                } => Some((*exit_code, reason.clone())),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            first_end,
            (code, factoryctl::events::SessionEndReason::Failed),
            "row {name}"
        );
        if name == "starter error" {
            let log = w
                .paths
                .session_log("07", parse_time("2026-11-23T12:00:00Z").unwrap());
            let text = std::fs::read_to_string(log).unwrap();
            assert!(
                text.contains("cannot connect to the session socket"),
                "row {name}: {text}"
            );
        }
    }
}

/// One build per server in this release: a second config at the start of the run stops it for
/// the owner (`several_builds`, exit 3) before GitHub is read or any session is counted.
#[test]
fn second_config_at_the_start_stops_for_the_owner() {
    let w = world(&["07"]);
    std::fs::copy(w.config_dir.join("m39.toml"), w.config_dir.join("par.toml")).unwrap();
    let gh = FakeGh::new();
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert!(starter.calls().is_empty());
    assert_eq!(used(&w, "07"), 0);
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::SeveralBuilds);
    assert!(
        detail.contains("m39.toml") && detail.contains("par.toml"),
        "{detail}"
    );
}

/// The starter of a session during which the admin copies a second config in.
struct CopyingConfig<'a> {
    inner: FakeStarter,
    dir: &'a Path,
}

impl SessionStarter for CopyingConfig<'_> {
    fn session(
        &self,
        build: &str,
        area: &str,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
    ) -> Result<SessionRun, StartError> {
        std::fs::copy(self.dir.join("m39.toml"), self.dir.join("par.toml")).unwrap();
        self.inner.session(build, area, log, watch)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
}

/// E5: a config added while a run is under way stops it before the next session is counted.
#[test]
fn second_config_during_a_run_stops_before_the_next_session() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![], vec![]]);
    let starter = CopyingConfig {
        inner: FakeStarter::new(),
        dir: &w.config_dir,
    };
    starter.inner.push_session(exited(1), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(starter.inner.calls().len(), 1);
    assert_eq!(used(&w, "07"), 1);
    assert_eq!(owner_event(&w).0, OwnerReason::SeveralBuilds);
}

/// A stop written during the wait after a failed session takes effect after the wait.
#[test]
fn stop_after_wait() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let mut starter = Watching::new(&w.paths);
    starter.stop_at = Some((1, StopMode::Session));
    starter.inner.push_session(exited(1), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert_eq!(w.clock.sleeps(), [HOUR]);
    assert_eq!(starter.calls.get(), 1);
}

#[test]
fn stray_process_exits_3() {
    type Row = (&'static str, Result<Vec<u32>, String>, &'static str);
    let rows: Vec<Row> = vec![
        ("a process", Ok(vec![4242]), "4242"),
        // A probe that cannot tell fails closed.
        ("probe error", Err("/proc: denied".into()), "/proc: denied"),
    ];
    for (name, answer, want) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let starter = FakeStarter::new();
        let parts = Parts {
            probe: FakeProbe(
                Scripted::new(vec![answer]),
                Scripted::new(vec![]),
                Scripted::new(vec![]),
            ),
            ..Parts::good()
        };
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "row {name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::StrayProcess, "row {name}");
        assert!(detail.contains(want), "row {name}: {detail}");
        assert!(starter.calls().is_empty(), "row {name}");
        assert_eq!(used(&w, "07"), 0, "row {name}");
        assert_eq!(
            parts.tamper.0.calls(),
            0,
            "row {name}: tamper after the probe"
        );
    }
}

/// Task 17: before each session, the build user lingering or with a user manager running (or
/// either that cannot be told) stops the run for the owner (`user_manager`), before the stray
/// process check, naming the fix; nothing is started or counted.
#[test]
fn user_manager_rows() {
    let (fail, pass) = common::user_manager_cases();
    for (name, facts, words) in fail {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let starter = FakeStarter::new();
        let parts = Parts {
            probe: FakeProbe(
                Scripted::new(vec![]),
                Scripted::new(vec![]),
                Scripted::new(vec![facts]),
            ),
            ..Parts::good()
        };
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "row {name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::UserManager, "row {name}");
        for word in words {
            assert!(detail.contains(word), "row {name}: {detail} lacks {word}");
        }
        assert!(starter.calls().is_empty(), "row {name}");
        assert_eq!(used(&w, "07"), 0, "row {name}");
        assert_eq!(parts.probe.0.calls(), 0, "row {name}: processes after it");
    }
    for (name, facts) in pass {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let starter = FakeStarter::new();
        let parts = Parts {
            probe: FakeProbe(
                Scripted::new(vec![]),
                Scripted::new(vec![]),
                Scripted::new(vec![facts]),
            ),
            ..Parts::good()
        };
        let _ = run(&w, gh, &starter, &parts, None);
        assert!(parts.probe.2.calls() >= 1, "row {name}");
        assert!(
            !starter.calls().is_empty(),
            "row {name}: no session started"
        );
    }
}

#[test]
fn tamper_failure_exits_3() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    let parts = Parts {
        tamper: FakeTamper(Scripted::new(vec![Err(TamperFailure::Problems(vec![
            "CLAUDE.md differs from main on GitHub".into(),
            ".github/x is not in main on GitHub".into(),
        ]))])),
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Tamper);
    assert!(detail.contains("CLAUDE.md differs"), "{detail}");
    assert!(detail.contains(".github/x"), "{detail}");
    assert!(starter.calls().is_empty());
    assert_eq!(used(&w, "07"), 0);
}

#[test]
fn folder_links_logged() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts {
        tamper: FakeTamper(Scripted::new(vec![Ok(vec![".venv/lib64".into()])])),
        ..Parts::good()
    };
    run(&w, gh, &starter, &parts, None);
    let links = events(&w)
        .iter()
        .find_map(|e| match &e.event {
            Event::SessionStarted { folder_links, .. } => Some(folder_links.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(links, [".venv/lib64"]);
}

/// Review Focus 1: the count is saved before the session starts, so a driver that dies
/// mid-session has already counted it.
#[test]
fn resume_counts_interrupted_session() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = Watching::new(&w.paths);
    starter.inner.push_session_err("the connection dropped");
    starter.inner.push_session_err("the connection dropped");
    let got = run(&w, gh, &starter, &Parts::good(), None);
    // One session counted, though the starter was tried twice.
    assert_eq!(*starter.used_during.borrow(), [1, 1]);
    assert_eq!(used(&w, "07"), 1);
    // Twice unreachable: the owner.
    assert_eq!(got, end(3, RunEndReason::Owner));
    // The next run starts with the interrupted session counted: none left.
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert!(starter.calls().is_empty());
}

#[test]
fn events_in_order() {
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![
            vec![],
            vec![issue(&w.cfg, "07", &[])],
            vec![issue(&w.cfg, "07", &[&w.cfg.labels.built])],
            vec![
                issue(&w.cfg, "07", &[&w.cfg.labels.built]),
                issue(&w.cfg, "08", &[]),
            ],
        ],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    gate_passes(&mut gh, &w.cfg, "08", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(
        names(&w),
        [
            "run_started",
            "session_started",
            "session_ended",
            "area_built",
            "session_started",
            "session_ended",
            "area_built",
            "run_ended"
        ]
    );
    // Every event's `run` is this run's start.
    assert!(events(&w).iter().all(|e| e.run == "2026-11-23T12:00:00Z"));
    // The notified events: run_started, the two area_built, run_ended.
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 4, "{sent:?}");
    assert!(sent[1].1.contains("area 07: built"), "{sent:?}");
    assert!(sent[3].1.contains("run ended, exit 0, built"), "{sent:?}");
}

/// `--from` starts at that area; the areas before it are not looked at.
#[test]
fn from_starts_there() {
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![issue(&w.cfg, "08", &[&w.cfg.labels.built])]],
    );
    built_on_github(&mut gh, &w.cfg, "08");
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), Some("08"));
    assert_eq!(got, end(0, RunEndReason::Built));
    match &events(&w)[0].event {
        Event::RunStarted {
            from_area, areas, ..
        } => {
            assert_eq!(from_area, "08");
            assert_eq!(areas, &["08"]);
        }
        other => panic!("want run_started, got {other:?}"),
    }
}

#[test]
fn from_unknown_area_exits_5() {
    let w = world(&["07", "08"]);
    let gh = FakeGh::new();
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), Some("99"));
    assert_eq!(got, end(5, RunEndReason::Setup));
    assert!(starter.calls().is_empty());
    assert_eq!(names(&w), ["run_started", "run_ended"]);
    assert_eq!(
        last_event(&w),
        Event::RunEnded {
            exit_code: 5,
            reason: RunEndReason::Setup,
            detail: "--from 99: not an area of build m39 (its areas: 07, 08)".into(),
        }
    );
}

/// A merge that failed is given one poll and one more pass before a session: a merge that went
/// through but failed in transport is then repaired, not given a session.
#[test]
fn merge_failed_retried_once() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(
        &mut gh,
        &w.cfg,
        "07",
        vec![Err(GhError {
            status: None,
            message: "timed out".into(),
        })],
    );
    // The first pass reads the open PRs twice (area_pass, then the gate); the second pass
    // finds the PR no longer open: it is merged.
    let open = pulls_path(&w.cfg, "07", "open");
    gh.on(Method::Get, &open, Ok(json!([{"number": 17}])));
    gh.on(Method::Get, &open, Ok(json!([])));
    built_on_github(&mut gh, &w.cfg, "07");
    let starter = FakeStarter::new();
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(starter.calls().is_empty());
    assert_eq!(w.clock.sleeps(), [MINUTE]);
    // The merge went through in this run: it is logged and notified as built.
    assert_eq!(
        names(&w),
        ["run_started", "gate_waiting", "area_built", "run_ended"]
    );
    assert!(events(&w).iter().any(|e| e.event
        == Event::AreaBuilt {
            area: "07".into(),
            pr: 17,
            merge_sha: MERGE_SHA.into(),
            head_sha: HEAD.into()
        }));
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        sent.iter().any(|(_, m)| m.contains("area 07: built")),
        "{sent:?}"
    );
}

/// A merge that fails twice gets a session.
#[test]
fn merge_failed_twice_gets_a_session() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(
        &mut gh,
        &w.cfg,
        "07",
        vec![Err(GhError {
            status: Some(405),
            message: "not mergeable".into(),
        })],
    );
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(w.clock.sleeps(), [MINUTE, MINUTE]);
}

/// A failed notification is reported, never stops the run.
#[test]
fn failed_notification_does_not_stop() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts {
        notifier: RecordingNotifier {
            fail: true,
            ..Default::default()
        },
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(parts.notifier.sent.lock().unwrap().len(), 3);
}

/// An event that cannot be written ends the run, exit 3, before any session.
#[test]
fn event_write_failure_exits_3() {
    let w = world(&["07"]);
    std::os::unix::fs::symlink("/dev/full", w.paths.driver_log()).unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert!(starter.calls().is_empty());
    assert_eq!(
        DriverStatus::read(&w.paths).unwrap().unwrap().last_exit,
        Some(3)
    );
}

/// A run is never silent: an event that notifies still notifies when it cannot be written
/// (here `run_started`, then `run_ended`), and the run still ends for the owner.
#[test]
fn event_write_failure_still_notifies() {
    let w = world(&["07"]);
    std::os::unix::fs::symlink("/dev/full", w.paths.driver_log()).unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.iter().all(|(t, _)| t == "factoryctl m39"), "{sent:?}");
    assert!(
        sent[0].1.contains("07"),
        "run_started names its areas: {sent:?}"
    );
    assert!(sent[1].1.contains("owner"), "run_ended: {sent:?}");
}

// ---- the process probe ----

fn proc_entry(root: &Path, pid: &str, status: &str) {
    let dir = root.join(pid);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("status"), status).unwrap();
}

#[test]
fn proc_processes_by_real_uid() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    proc_entry(root, "1", "Name:\tinit\nUid:\t0\t0\t0\t0\n");
    proc_entry(root, "10", "Name:\ta\nUid:\t1001\t1001\t1001\t1001\n");
    // The real uid is the first field: an effective 1001 is not the user's.
    proc_entry(root, "11", "Name:\tb\nUid:\t0\t1001\t1001\t1001\n");
    proc_entry(root, "12", "Name:\tc\nUid:\t1000\t1000\t1000\t1000\n");
    proc_entry(root, "13", "Name:\td\nUid:\t1001\t0\t0\t0\n");
    std::fs::create_dir_all(root.join("self-not-a-pid")).unwrap();
    std::fs::write(root.join("uptime"), "1 2").unwrap();
    let mut got = proc_processes(root, 1001).unwrap();
    got.sort();
    assert_eq!(got, [10, 13]);
}

#[test]
fn proc_processes_errors_fail_closed() {
    let tmp = tempfile::tempdir().unwrap();
    proc_entry(tmp.path(), "1", "Name:\tinit\nUid:\t0\t0\t0\t0\n");
    proc_entry(tmp.path(), "10", "Name:\ta\n");
    assert!(proc_processes(tmp.path(), 1001).is_err(), "no Uid line");
    assert!(proc_processes(&tmp.path().join("missing"), 1001).is_err());
}

/// `/proc` mounted with `hidepid=`: pid 1's status cannot be read, so the probe cannot see
/// another user's processes. It fails closed, naming the option.
#[test]
fn proc_processes_hidepid_refused() {
    let tmp = tempfile::tempdir().unwrap();
    // hidepid=2: pid 1 is not listed at all.
    proc_entry(tmp.path(), "10", "Name:\ta\nUid:\t1001\t1001\t1001\t1001\n");
    let err = proc_processes(tmp.path(), 1001).unwrap_err();
    assert!(err.contains("hidepid"), "{err}");
    assert!(err.contains("1/status"), "{err}");
    // hidepid=1: listed, but its status unreadable (a folder stands in for the denied file).
    std::fs::create_dir_all(tmp.path().join("1").join("status")).unwrap();
    let err = proc_processes(tmp.path(), 1001).unwrap_err();
    assert!(err.contains("hidepid"), "{err}");
}

#[test]
fn proc_probe_real() {
    let Some(me) = nix::unistd::User::from_uid(nix::unistd::getuid()).unwrap() else {
        eprintln!("skipped: this uid has no passwd entry");
        return;
    };
    let got = ProcProbe.build_user_processes(&me.name).unwrap();
    assert!(got.contains(&std::process::id()), "{got:?}");
    assert!(
        ProcProbe
            .build_user_processes("no-such-user-factoryctl")
            .is_err()
    );
}

/// Where the gate read a PR, `gate_waiting` and `stopped_for_owner` name it.
#[test]
fn pr_in_gate_and_owner_events() {
    // red checks: a wait on PR #17, then the limit (none left) ends the run.
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 0;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate(
        &mut gh,
        &w.cfg,
        "07",
        vec![merged_ok()],
        "src/b.rs",
        "failure",
    );
    let got = run(&w, gh, &FakeStarter::new(), &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    let pr = events(&w).iter().find_map(|e| match &e.event {
        Event::GateWaiting { pr, .. } => Some(*pr),
        _ => None,
    });
    assert_eq!(pr, Some(Some(17)), "gate_waiting");

    // a protected path: the owner, for PR #17.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate(
        &mut gh,
        &w.cfg,
        "07",
        vec![merged_ok()],
        "CLAUDE.md",
        "success",
    );
    let got = run(&w, gh, &FakeStarter::new(), &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let pr = events(&w).iter().find_map(|e| match &e.event {
        Event::StoppedForOwner { pr, reason, .. } => Some((reason.clone(), *pr)),
        _ => None,
    });
    assert_eq!(
        pr,
        Some((OwnerReason::ProtectedPath, Some(17))),
        "stopped_for_owner"
    );
}

/// `driver.json` shows the running session while it runs, and none once it has ended.
#[test]
fn driver_json_shows_the_running_session() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 2;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = Watching::new(&w.paths);
    starter.inner.push_session(exited(0), &[]);
    starter.inner.push_session(exited(1), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    let start = Some("2026-11-23T12:00:00Z".to_string());
    assert_eq!(
        *starter.status_during.borrow(),
        [(Some(1), start.clone()), (Some(2), start)]
    );
    let status = DriverStatus::read(&w.paths).unwrap().unwrap();
    assert_eq!((status.session, status.session_started), (None, None));
    assert_eq!(status.last_exit, Some(4));
}

/// The state folder is made before the first event; when it cannot be, exit 5 `setup`.
#[test]
fn state_folder_unusable_exits_5() {
    let w = world(&["07"]);
    std::fs::remove_dir_all(w.paths.logs()).unwrap();
    std::fs::write(w.paths.logs(), "not a folder").unwrap();
    let starter = FakeStarter::new();
    let got = run(&w, FakeGh::new(), &starter, &Parts::good(), None);
    assert_eq!(got, end(5, RunEndReason::Setup));
    assert_eq!(names(&w), ["run_ended"]);
    assert!(starter.calls().is_empty());
}

// ---- the final fix wave ----

/// The root step accepted the build user's configuration (`accepted <nonce> <paths>`) and the
/// request removed holds that nonce: the driver removes the request, so one request accepts one
/// change, and logs and notifies the paths.
#[test]
fn nonce_matches_config_accepted() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    write_accept_request(&w.paths);
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, ".claude/settings.json"),
        },
        &[],
    );
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert!(!w.paths.accept_config().exists(), "the request is removed");
    assert!(events(&w).iter().any(|e| e.event
        == Event::ConfigAccepted {
            paths: ".claude/settings.json".into()
        }));
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        sent.iter()
            .any(|(_, m)| m.contains("accepted") && m.contains(".claude/settings.json")),
        "{sent:?}"
    );
}

/// The root step installed the staged copy and accepted (`accepted <nonce> <paths>` for a
/// request with a `staged` line): the driver removes the staged copy with the request, only when
/// it is still what the request named (its normalised hash the `staged` line's); otherwise it is
/// kept and noted. A request without a `staged` line, or an `accepted` for another nonce, leaves
/// it. A removal that fails is a note in the session log, not a failure.
#[test]
fn driver_removes_staged_copy_after_install() {
    use factoryctl::fingerprint::{collect_tree, content_hash, normalised};
    use std::os::unix::fs::PermissionsExt;
    const OTHER_HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    // (name, the staged line: Some(true) the copy's hash, Some(false) another, None no line;
    //  the nonce the root step echoes, the copy cannot be removed, removed, the note expected)
    let rows = [
        ("installed", Some(true), NONCE, false, true, None),
        ("no staged line", None, NONCE, false, false, None),
        (
            "another nonce",
            Some(true),
            "ffffffffffffffffffffffffffffffff",
            false,
            false,
            None,
        ),
        (
            "cannot be removed",
            Some(true),
            NONCE,
            true,
            false,
            Some("could not be removed"),
        ),
        (
            "changed since the accept",
            Some(false),
            NONCE,
            false,
            false,
            Some("is not the copy accepted"),
        ),
    ];
    for (name, staged_line, echoed, stuck, removed, note_has) in rows {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 1;
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let staged = w.paths.home_next();
        std::fs::create_dir_all(staged.join(".claude")).unwrap();
        std::fs::write(staged.join(".claude/settings.json"), "{}").unwrap();
        let hash = content_hash(&normalised(&collect_tree(&staged).unwrap()));
        let request = match staged_line {
            Some(true) => format!("nonce {NONCE}\nstaged {hash}\n"),
            Some(false) => format!("nonce {NONCE}\nstaged {OTHER_HASH}\n"),
            None => format!("nonce {NONCE}\n"),
        };
        std::fs::write(w.paths.accept_config(), request).unwrap();
        if stuck {
            std::fs::set_permissions(
                staged.join(".claude"),
                std::fs::Permissions::from_mode(0o500),
            )
            .unwrap();
        }
        let starter = FakeStarter::new();
        starter.push_session(
            SessionRun {
                reply: SessionReply::Exited(0),
                accepted: accepted(echoed, ".claude/settings.json"),
            },
            &[],
        );
        let parts = Parts::good();
        let got = run(&w, gh, &starter, &parts, None);
        if stuck {
            std::fs::set_permissions(
                staged.join(".claude"),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
        assert!(
            !w.paths.accept_config().exists(),
            "row {name}: request removed"
        );
        assert_eq!(staged.exists(), !removed, "row {name}");
        if echoed == NONCE {
            // Accepted: the run carries on to its end, a failed removal included.
            assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "row {name}");
            assert!(
                events(&w).iter().any(|e| e.event
                    == Event::ConfigAccepted {
                        paths: ".claude/settings.json".into()
                    }),
                "row {name}"
            );
        }
        let log = w
            .paths
            .session_log("07", parse_time("2026-11-23T12:00:00Z").unwrap());
        let text = std::fs::read_to_string(log).unwrap_or_default();
        assert_eq!(
            text.contains("factoryctl-driver: the staged copy"),
            note_has.is_some(),
            "row {name}: {text}"
        );
        if let Some(has) = note_has {
            assert!(text.contains(has), "row {name}: {text}");
            assert!(text.contains("home-next"), "row {name}: {text}");
        }
    }
}

/// The root step echoed a nonce the request removed does not hold (a leftover request, a
/// race, a request that cannot be read): stop for the owner (`config`), the request still
/// removed, nothing accepted.
#[test]
fn nonce_mismatch_needs_owner() {
    // (name, the request's bytes, the reason it cannot be read, noted in the session log)
    let rows: [(&str, &[u8], Option<&str>); 3] = [
        (
            "another nonce",
            b"nonce ffffffffffffffffffffffffffffffff\n",
            None,
        ),
        (
            "3a's request",
            b"accept\n",
            Some("does not hold the line `nonce"),
        ),
        (
            "garbage",
            b"nonce \xff\n",
            Some("does not hold the line `nonce"),
        ),
    ];
    for (name, request, unreadable) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        std::fs::write(w.paths.accept_config(), request).unwrap();
        let starter = FakeStarter::new();
        starter.push_session(
            SessionRun {
                reply: SessionReply::Exited(0),
                accepted: accepted(NONCE, ".claude/settings.json"),
            },
            &[],
        );
        assert_accepted_needs_owner(&w, gh, &starter, name);
        let log = w
            .paths
            .session_log("07", parse_time("2026-11-23T12:00:00Z").unwrap());
        let text = std::fs::read_to_string(log).unwrap_or_default();
        match unreadable {
            Some(why) => assert!(
                text.contains("factoryctl-driver: the accept request")
                    && text.contains("accept-config")
                    && text.contains(why),
                "row {name}: {text}"
            ),
            None => assert!(!text.contains("accept-config"), "row {name}: {text}"),
        }
    }
}

/// The root step said `accepted`, but there was no request: stop for the owner (`config`).
#[test]
fn accepted_without_request_needs_owner() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, ".claude/settings.json"),
        },
        &[],
    );
    assert_accepted_needs_owner(&w, gh, &starter, "no request");
}

fn assert_accepted_needs_owner(w: &World, gh: FakeGh, starter: &FakeStarter, name: &str) {
    let got = run(w, gh, starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner), "row {name}");
    let (reason, detail) = owner_event(w);
    assert_eq!(reason, OwnerReason::Config, "row {name}");
    assert_eq!(
        detail,
        "the root step recorded a new baseline, accepting .claude/settings.json, for an accept \
         request the driver did not give: the owner must check those paths",
        "row {name}"
    );
    assert!(!w.paths.accept_config().exists(), "row {name}: removed");
    assert!(
        !events(w)
            .iter()
            .any(|e| matches!(e.event, Event::ConfigAccepted { .. })),
        "row {name}"
    );
    assert_eq!(starter.calls().len(), 1, "row {name}");
}

/// A request that cannot be removed would accept the next change too: stop for the owner.
#[test]
fn accepted_request_not_removed_needs_owner() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    // A folder in its place: removing it as a file fails.
    std::fs::create_dir_all(w.paths.accept_config().join("x")).unwrap();
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, ".claude/settings.json"),
        },
        &[],
    );
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("accept-config"), "{detail}");
    assert_eq!(starter.calls().len(), 1);
}

/// A `refused` as the session's last line is advisory: the session could have written it. It
/// is a failed session (logged as unverified), followed by the usual wait, never
/// `config_changed`.
#[test]
fn late_refused_is_a_failed_session() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::LateRefused("no such area".into()),
            accepted: None,
        },
        &[],
    );
    starter.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(w.clock.sleeps(), [HOUR]);
    let first_end = events(&w)
        .into_iter()
        .find(|e| matches!(e.event, Event::SessionEnded { .. }))
        .unwrap()
        .event;
    assert_eq!(
        first_end,
        Event::SessionEnded {
            area: "07".into(),
            session: 1,
            exit_code: -1,
            reason: factoryctl::events::SessionEndReason::Failed,
            detail: "the service said refused: no such area (unverified)".into(),
        }
    );
    assert!(!names(&w).contains(&"stopped_for_owner".to_string()));
}

/// An accept request the root step did not use is withdrawn after the session, on every path,
/// so it can never be accepted by a later session: removed, noted in the session log and in
/// `session_ended`'s detail.
#[test]
fn unused_accept_request_withdrawn() {
    type Row = (&'static str, Option<SessionRun>);
    let rows: Vec<Row> = vec![
        ("starter error", None),
        ("exit 0 without accepted", Some(exited(0))),
    ];
    for (name, first) in rows {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 1;
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        write_accept_request(&w.paths);
        let starter = FakeStarter::new();
        match first {
            Some(r) => starter.push_session(r, &[]),
            None => {
                starter.push_session_err("cannot connect to the session socket");
                starter.push_session_err("cannot connect to the session socket");
            }
        }
        let parts = Parts::good();
        run(&w, gh, &starter, &parts, None);
        assert!(!w.paths.accept_config().exists(), "row {name}: withdrawn");
        let detail = events(&w)
            .into_iter()
            .find_map(|e| match e.event {
                Event::SessionEnded { detail, .. } => Some(detail),
                _ => None,
            })
            .unwrap();
        assert!(
            detail.contains("withdrawn") && detail.contains("factoryctl accept config m39"),
            "row {name}: {detail}"
        );
        let log = w
            .paths
            .session_log("07", parse_time("2026-11-23T12:00:00Z").unwrap());
        let text = std::fs::read_to_string(log).unwrap();
        assert!(text.contains("withdrawn"), "row {name}: {text}");
        assert!(
            !events(&w)
                .iter()
                .any(|e| matches!(e.event, Event::ConfigAccepted { .. })),
            "row {name}"
        );
        assert_withdrawal_notified(&w, &parts, name);
    }
}

/// GitHub's tree not read is not a tamper: tried again a minute later, and the session starts
/// once it reads.
#[test]
fn tamper_read_error_retried() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts {
        tamper: FakeTamper(Scripted::new(vec![
            Err(TamperFailure::Read(
                "cannot read branch main: HTTP 502".into(),
            )),
            Ok(vec![]),
        ])),
        ..Parts::good()
    };
    run(&w, gh, &starter, &parts, None);
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(w.clock.sleeps()[0], MINUTE);
    assert_eq!(parts.tamper.0.calls(), 2);
}

/// A read error that lasts three tries stops for the owner as `github_error`, never `tamper`,
/// and no session is started or counted.
#[test]
fn tamper_read_error_lasting_is_a_github_error() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    let parts = Parts {
        tamper: FakeTamper(Scripted::new(vec![Err(TamperFailure::Read(
            "cannot read branch main: HTTP 502".into(),
        ))])),
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::GithubError);
    assert!(detail.contains("HTTP 502"), "{detail}");
    assert_eq!(parts.tamper.0.calls(), 3);
    assert_eq!(w.clock.sleeps(), [MINUTE, MINUTE]);
    assert!(starter.calls().is_empty());
    assert_eq!(used(&w, "07"), 0);
}

/// A session that never connected is tried once more a minute later, after the process probe
/// and the tamper check again; `wait_minutes` is not spent, and it stays one session.
#[test]
fn unreachable_socket_retried_once() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect to the session socket: refused");
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls().len(), 2);
    assert_eq!(w.clock.sleeps(), [MINUTE]);
    assert_eq!(used(&w, "07"), 1);
    assert_eq!(parts.probe.0.calls(), 2);
    assert_eq!(parts.tamper.0.calls(), 2);
    let ended: Vec<String> = names(&w)
        .into_iter()
        .filter(|n| n.starts_with("session_"))
        .collect();
    assert_eq!(ended, ["session_started", "session_ended"]);
    let log = w
        .paths
        .session_log("07", parse_time("2026-11-23T12:00:00Z").unwrap());
    let text = std::fs::read_to_string(log).unwrap();
    assert!(text.contains("refused"), "{text}");
}

/// Unreachable twice: the owner (`config`), naming the socket and the error; no long wait.
#[test]
fn unreachable_socket_twice_needs_owner() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect: refused");
    starter.push_session_err("cannot connect: no such file");
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(
        detail.contains("/run/factoryctl/session-m39.sock"),
        "{detail}"
    );
    assert!(detail.contains("no such file"), "{detail}");
    assert_eq!(w.clock.sleeps(), [MINUTE]);
    assert_eq!(starter.calls().len(), 2);
    assert_eq!(used(&w, "07"), 1);
}

/// The checks before the second try still stop the run: a process of the build user found
/// after the first try is the owner's, and the starter is not called again.
#[test]
fn unreachable_socket_rechecks_before_the_retry() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot write the session log");
    let parts = Parts {
        probe: FakeProbe(
            Scripted::new(vec![Ok(vec![]), Ok(vec![4242])]),
            Scripted::new(vec![]),
            Scripted::new(vec![]),
        ),
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::StrayProcess);
    assert_eq!(starter.calls().len(), 1);
}

/// A failure after the request was sent may come after the session started: it counts as a
/// session that ran (`session_ended` `failed`, the error as detail), is never retried, and
/// stops for the owner (`config`) without `wait_minutes`.
#[test]
fn failure_after_connect_stops_without_retry() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session_err_after("writing the session log: disk full");
    starter.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(starter.calls().len(), 1);
    assert!(w.clock.sleeps().is_empty());
    assert_eq!(used(&w, "07"), 1);
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("disk full"), "{detail}");
    let ended = events(&w)
        .into_iter()
        .find_map(|e| match e.event {
            Event::SessionEnded { reason, detail, .. } => Some((reason, detail)),
            _ => None,
        })
        .unwrap();
    assert_eq!(ended.0, factoryctl::events::SessionEndReason::Failed);
    assert!(ended.1.contains("disk full"), "{}", ended.1);
}

/// A note the driver writes into a session log creates it `0600`.
#[test]
fn driver_notes_create_the_log_0600() {
    use std::os::unix::fs::PermissionsExt;
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect");
    starter.push_session_err("cannot connect");
    run(&w, gh, &starter, &Parts::good(), None);
    let log = w
        .paths
        .session_log("07", parse_time("2026-11-23T12:00:00Z").unwrap());
    let mode = std::fs::metadata(log).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

// ---- each rule, in its rare cases too ----

/// The nonce of the request `write_accept_request` writes.
const NONCE: &str = "0123456789abcdef0123456789abcdef";

/// An accept request, as `accept config` writes it, holding [`NONCE`].
fn write_accept_request(p: &StatePaths) {
    std::fs::write(p.accept_config(), format!("nonce {NONCE}\n")).unwrap();
}

/// The root step's `accepted` line, echoing `nonce`, for these paths.
fn accepted(nonce: &str, paths: &str) -> Option<Accepted> {
    Some(Accepted {
        nonce: nonce.into(),
        paths: paths.into(),
    })
}

fn session_ended_detail(w: &World) -> String {
    events(w)
        .into_iter()
        .find_map(|e| match e.event {
            Event::SessionEnded { detail, .. } => Some(detail),
            _ => None,
        })
        .unwrap()
}

/// One accept request accepts one change: a request that appears during a session call (here
/// written by the fake starter mid-call), with no `accepted` from the root step, is removed
/// after the call and its withdrawal noted, whatever the call returned, the second try after
/// an unreachable socket included.
#[test]
fn accept_request_written_during_the_session_is_withdrawn() {
    // (name, the scripted calls, the call that writes the request)
    type Script = fn(&FakeStarter);
    let rows: [(&str, Script, usize); 3] = [
        ("exit 0", |s| s.push_session(exited(0), &[]), 1),
        (
            "failure after connecting",
            |s| s.push_session_err_after("writing the session log: disk full"),
            1,
        ),
        (
            "the second try",
            |s| {
                s.push_session_err("cannot connect: refused");
                s.push_session(exited(0), &[]);
            },
            2,
        ),
    ];
    for (name, script, at) in rows {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 1;
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let mut starter = Watching::new(&w.paths);
        starter.on_call = vec![(at, write_accept_request)];
        script(&starter.inner);
        let parts = Parts::good();
        run(&w, gh, &starter, &parts, None);
        assert_eq!(starter.calls.get(), at, "row {name}");
        assert!(!w.paths.accept_config().exists(), "row {name}: removed");
        let detail = session_ended_detail(&w);
        assert!(
            detail.contains("withdrawn") && detail.contains("factoryctl accept config m39"),
            "row {name}: {detail}"
        );
        assert!(
            !events(&w)
                .iter()
                .any(|e| matches!(e.event, Event::ConfigAccepted { .. })),
            "row {name}"
        );
        assert_withdrawal_notified(&w, &parts, name);
    }
}

/// A withdrawal is its own event, `config_accept_withdrawn`, written once and notified.
fn assert_withdrawal_notified(w: &World, parts: &Parts, name: &str) {
    let n = events(w)
        .iter()
        .filter(|e| e.event == Event::ConfigAcceptWithdrawn {})
        .count();
    assert_eq!(n, 1, "row {name}: {:?}", names(w));
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        sent.iter().any(|(_, m)| m.contains("withdrawn")),
        "row {name}: {sent:?}"
    );
}

/// The stop file is read before every session start, the one retry after an unreachable
/// socket included: `session` written during the retry wait ends the run 0 (`stop_session`,
/// the file removed) without the second try; `area` is not obeyed mid-area (the retry goes
/// on); an unreadable stop file is the owner's (`config`). `driver.json` shows no session
/// afterwards.
#[test]
fn stop_file_read_before_the_retry() {
    // (name, the stop file's text, the end, the session calls)
    let rows = [
        ("session", "session\n", end(0, RunEndReason::StopSession), 1),
        ("area", "area\n", end(0, RunEndReason::Built), 2),
        ("unreadable", "later\n", end(3, RunEndReason::Owner), 1),
    ];
    for (name, text, want, calls) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(
            &mut gh,
            &w.cfg,
            vec![vec![], vec![issue(&w.cfg, "07", &[])]],
        );
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        let starter = FakeStarter::new();
        starter.push_session_err("cannot connect: refused");
        starter.push_session(exited(0), &[]);
        let stop = w.paths.stop();
        *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
            std::fs::write(&stop, text).unwrap();
        }));
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, want, "row {name}");
        assert_eq!(starter.calls().len(), calls, "row {name}");
        assert_eq!(w.clock.sleeps(), [MINUTE], "row {name}");
        assert_eq!(used(&w, "07"), 1, "row {name}");
        let ended = names(&w)
            .into_iter()
            .filter(|n| n == "session_ended")
            .count();
        assert_eq!(ended, 1, "row {name}");
        let status = DriverStatus::read(&w.paths).unwrap().unwrap();
        assert_eq!(
            (status.session, status.session_started),
            (None, None),
            "row {name}"
        );
        match name {
            "session" => assert!(!w.paths.stop().exists(), "row {name}"),
            "unreadable" => {
                let (reason, detail) = owner_event(&w);
                assert_eq!(reason, OwnerReason::Config, "row {name}");
                assert!(detail.contains("\"later\""), "row {name}: {detail}");
            }
            _ => {}
        }
    }
}

/// `driver.json` never shows an ended session: when the event log fails while the accept
/// request is being spent (here `config_accepted` cannot be written: the log is a pipe whose
/// reader goes away once the session has started), the run ends for the owner and
/// `driver.json` shows no session.
#[test]
fn driver_json_cleared_when_the_log_fails_after_the_session() {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::Instant;
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    write_accept_request(&w.paths);
    nix::unistd::mkfifo(
        &w.paths.driver_log(),
        nix::sys::stat::Mode::from_bits_truncate(0o600),
    )
    .unwrap();
    // No wait here may block for ever: the read end is opened non-blocking (it does not wait
    // for a writer), before the run opens the write end (which then does not wait either);
    // the reader polls up to a deadline; the starter waits with a timeout.
    let fifo = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(w.paths.driver_log())
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || -> Result<Vec<String>, String> {
        let mut fifo = fifo;
        let deadline = Instant::now() + WAIT_AT_MOST;
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
            if lines
                .iter()
                .any(|l| l.ends_with('\n') && l.contains("\"session_started\""))
            {
                // Closed: the next write to the pipe fails.
                drop(fifo);
                let _ = tx.send(());
                return Ok(lines);
            }
            if Instant::now() > deadline {
                return Err(format!(
                    "no session_started in the pipe within {WAIT_AT_MOST:?}: {text:?}"
                ));
            }
            match fifo.read(&mut chunk) {
                Ok(0) => std::thread::sleep(Duration::from_millis(5)),
                Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(e) => return Err(format!("reading the pipe: {e}")),
            }
        }
    });
    /// Waits, during the call, until the pipe's reader has gone.
    struct AfterReaderGone<'a> {
        inner: FakeStarter,
        paths: &'a StatePaths,
        gone: std::sync::mpsc::Receiver<()>,
        status_during: RefCell<Option<Option<u32>>>,
    }
    impl SessionStarter for AfterReaderGone<'_> {
        fn session(
            &self,
            build: &str,
            area: &str,
            log: &Path,
            watch: &dyn Fn() -> Option<Interrupt>,
        ) -> Result<SessionRun, StartError> {
            self.gone
                .recv_timeout(WAIT_AT_MOST)
                .expect("the pipe's reader did not go away in time");
            *self.status_during.borrow_mut() =
                Some(DriverStatus::read(self.paths).unwrap().unwrap().session);
            self.inner.session(build, area, log, watch)
        }
        fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
            self.inner.doctor(build)
        }
    }
    let starter = AfterReaderGone {
        inner: FakeStarter::new(),
        paths: &w.paths,
        gone: rx,
        status_during: RefCell::new(None),
    };
    starter.inner.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, ".claude/settings.json"),
        },
        &[],
    );
    let got = run(&w, gh, &starter, &Parts::good(), None);
    // The reader ends by its deadline, so this join is bounded too.
    let seen = reader.join().unwrap().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(*starter.status_during.borrow(), Some(Some(1)));
    let status = DriverStatus::read(&w.paths).unwrap().unwrap();
    assert_eq!((status.session, status.session_started), (None, None));
    assert_eq!(status.last_exit, Some(3));
}

/// Claude Code updated mid-build: the tested version for the first session, a newer one before
/// the second. The driver stops for the owner, and starts no second session.
#[test]
fn claude_updated_mid_build_stops_for_owner() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![], vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts {
        probe: FakeProbe(
            Scripted::new(vec![]),
            Scripted::new(vec![
                Ok(Some(newest().version.to_string())),
                Ok(Some("99.0.0".to_string())),
            ]),
            Scripted::new(vec![]),
        ),
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::ClaudeVersion);
    assert!(detail.contains("99.0.0"), "{detail}");
    assert_eq!(starter.calls().len(), 1, "no second session");
}

/// The check does not depend on `run`'s preflight: a version not on the tested list at the
/// first session stops it, a record left by 0.1.0's `accept claude-version` or not, and the
/// detail names the install line.
#[test]
fn claude_version_checked_before_every_session() {
    for (name, record) in [("no record", false), ("old record", true)] {
        let w = world(&["07"]);
        if record {
            std::fs::create_dir_all(&w.accepted).unwrap();
            std::fs::write(w.accepted.join(&w.cfg.name), "99.0.0\n").unwrap();
        }
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let starter = FakeStarter::new();
        let parts = Parts {
            probe: FakeProbe(
                Scripted::new(vec![]),
                Scripted::new(vec![Ok(Some("99.0.0".to_string()))]),
                Scripted::new(vec![]),
            ),
            ..Parts::good()
        };
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "row {name}");
        assert!(starter.calls().is_empty(), "row {name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::ClaudeVersion, "row {name}");
        assert!(
            detail.contains(&format!("sudo apt install claude-code={}", newest().apt))
                && !detail.contains("accept claude-version"),
            "row {name}: {detail}"
        );
    }
}

/// A probe that cannot say what Claude Code's version is stops the driver before the session.
#[test]
fn claude_version_unknown_stops_for_owner() {
    type Row = (&'static str, Result<Option<String>, String>, &'static str);
    let rows: Vec<Row> = vec![
        ("no version", Ok(None), "printed no version"),
        (
            "probe error",
            Err("claude exited 1".into()),
            "claude exited 1",
        ),
    ];
    for (name, answer, want) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let starter = FakeStarter::new();
        let parts = Parts {
            probe: FakeProbe(
                Scripted::new(vec![]),
                Scripted::new(vec![answer]),
                Scripted::new(vec![]),
            ),
            ..Parts::good()
        };
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "row {name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::ClaudeVersion, "row {name}");
        assert!(detail.contains(want), "row {name}: {detail}");
        assert!(starter.calls().is_empty(), "row {name}");
        assert_eq!(used(&w, "07"), 0, "row {name}");
    }
}

/// The version changes between the first attempt (the socket was unreachable) and the retry:
/// the retry stops for the owner, and the session is not started a second time.
#[test]
fn claude_version_changes_before_the_retry() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect to the session socket: refused");
    starter.push_session(exited(0), &[]);
    let parts = Parts {
        probe: FakeProbe(
            Scripted::new(vec![]),
            Scripted::new(vec![
                Ok(Some(newest().version.to_string())),
                Ok(Some("99.0.0".to_string())),
            ]),
            Scripted::new(vec![]),
        ),
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::ClaudeVersion);
    assert!(detail.contains("99.0.0"), "{detail}");
    assert_eq!(starter.calls().len(), 1, "no second attempt");
}

// ---- stop abort and signals (D3) ----

fn interrupted_run(i: Interrupt) -> SessionRun {
    SessionRun {
        reply: SessionReply::Interrupted(i),
        accepted: None,
    }
}

/// The session ended by `stop abort`: no gate pass on its work, `session_ended(-1, aborted)`,
/// `run_ended(stop_abort)`, exit 0; it counts against the area's limit; the stop file is
/// removed.
#[test]
fn abort_during_session_skips_the_gate() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    // No issue before the session; after it, an open PR that would pass the gate: an aborted
    // session's work is not merged.
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let mut starter = Watching::new(&w.paths);
    starter.stop_at = Some((1, StopMode::Abort));
    starter
        .inner
        .push_session(interrupted_run(Interrupt::Abort), &[]);
    let gh = CountingGh::new(gh);
    let got = run_counting(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::StopAbort));
    assert_eq!(starter.calls.get(), 1);
    assert_eq!(used(&w, "07"), 1, "the aborted session counts");
    assert!(
        w.clock.sleeps().is_empty(),
        "no wait after an aborted session"
    );
    assert_eq!(
        gh.calls_after_session(),
        0,
        "no GitHub call after the aborted session"
    );
    assert!(!w.paths.stop().exists(), "the stop file is removed");
    let evs = events(&w);
    let n = evs.len();
    assert_eq!(
        evs[n - 2].event,
        Event::SessionEnded {
            area: "07".into(),
            session: 1,
            exit_code: -1,
            reason: SessionEndReason::Aborted,
            detail: String::new(),
        }
    );
    assert_eq!(
        evs[n - 1].event,
        Event::RunEnded {
            exit_code: 0,
            reason: RunEndReason::StopAbort,
            detail: String::new(),
        }
    );
    assert!(!names(&w).contains(&"area_built".to_string()));
}

/// SIGTERM or SIGINT during a session: `run_ended(interrupted)`, exit 1, the stop file left.
#[test]
fn signal_during_session() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let mut starter = Watching::new(&w.paths);
    // A stop the owner wrote meanwhile is not the signal's to remove.
    starter.stop_at = Some((1, StopMode::Area));
    starter
        .inner
        .push_session(interrupted_run(Interrupt::Signal), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(1, RunEndReason::Interrupted));
    assert_eq!(read_stop(&w.paths).unwrap(), Some(StopMode::Area));
    let evs = events(&w);
    let n = evs.len();
    assert!(matches!(
        &evs[n - 2].event,
        Event::SessionEnded {
            exit_code: -1,
            reason: SessionEndReason::Aborted,
            ..
        }
    ));
    assert_eq!(
        evs[n - 1].event,
        Event::RunEnded {
            exit_code: 1,
            reason: RunEndReason::Interrupted,
            detail: String::new(),
        }
    );
    assert_eq!(
        DriverStatus::read(&w.paths).unwrap().unwrap().last_exit,
        Some(1)
    );
}

/// `abort` written during the `wait_minutes` pause after a failed session: the run ends at
/// once, without another session and without `stopped_for_owner`.
#[test]
fn abort_while_waiting() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(1), &[]);
    starter.push_session(exited(0), &[]);
    w.clock.interrupt.set(Some(Interrupt::Abort));
    let paths = w.paths.clone();
    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
        write_stop(&paths, StopMode::Abort).unwrap();
    }));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopAbort));
    assert_eq!(starter.calls().len(), 1, "no session after the abort");
    assert_eq!(w.clock.sleeps(), [HOUR]);
    assert!(!names(&w).contains(&"stopped_for_owner".to_string()));
    assert!(!w.paths.stop().exists());
}

/// Every waiting loop returns at its first sleep once the clock reports an interrupt: GitHub
/// down (the area pass's retries), the gate's poll on running checks, the tamper check's
/// retry, the retry after an unreachable socket: one sleep each, then the run ends
/// `stop_abort` without `stopped_for_owner`.
#[test]
fn abort_cuts_every_wait_short() {
    type Setup = fn(&mut FakeGh, &BuildConfig, &FakeStarter, &mut Parts);
    let rows: Vec<(&str, Setup)> = vec![
        ("github down", |gh, cfg, _, _| {
            gh.on(
                Method::Get,
                &issues_path(cfg),
                Err(GhError {
                    status: Some(502),
                    message: "Bad Gateway".into(),
                }),
            );
        }),
        ("checks running", |gh, cfg, _, _| {
            issues(gh, cfg, vec![vec![issue(cfg, "07", &[])]]);
            // Still running at the first poll (scripted before the gate's green answer).
            gh.on(
                Method::Get,
                &format!("{R}/commits/{HEAD}/check-runs?per_page=100&page=1"),
                Ok(json!({"total_count": 1, "check_runs": [
                    {"id": 1, "name": "test", "status": "in_progress", "conclusion": null}
                ]})),
            );
            gate(gh, cfg, "07", vec![merged_ok()], "src/b.rs", "success");
        }),
        ("tamper read", |gh, cfg, _, parts| {
            issues(gh, cfg, vec![vec![]]);
            parts.tamper = FakeTamper(Scripted::new(vec![Err(TamperFailure::Read("502".into()))]));
        }),
        ("socket unreachable", |gh, cfg, starter, _| {
            issues(gh, cfg, vec![vec![]]);
            starter.push_session_err("cannot connect to the session socket");
        }),
    ];
    for (name, setup) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        let starter = FakeStarter::new();
        let mut parts = Parts::good();
        setup(&mut gh, &w.cfg, &starter, &mut parts);
        w.clock.interrupt.set(Some(Interrupt::Abort));
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(0, RunEndReason::StopAbort), "row {name}");
        assert_eq!(
            w.clock.sleeps().len(),
            1,
            "row {name}: {:?}",
            w.clock.sleeps()
        );
        assert!(
            !names(&w).contains(&"stopped_for_owner".to_string()),
            "row {name}: {:?}",
            names(&w)
        );
        assert!(starter.calls().len() <= 1, "row {name}");
    }
}

/// A merge that failed in transport is retried after `MERGE_RETRY`: an abort during that wait
/// ends the run with one sleep and no second merge.
#[test]
fn abort_during_merge_retry() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(
        &mut gh,
        &w.cfg,
        "07",
        vec![Err(GhError {
            status: Some(502),
            message: "Bad Gateway".into(),
        })],
    );
    w.clock.interrupt.set(Some(Interrupt::Abort));
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopAbort));
    assert_eq!(w.clock.sleeps(), [MINUTE]);
    assert!(starter.calls().is_empty());
}

/// An `abort` pending before the first session: the run ends `stop_abort` at the loop's top.
#[test]
fn abort_at_loop_top() {
    let w = world(&["07"]);
    write_stop(&w.paths, StopMode::Abort).unwrap();
    let gh = FakeGh::new();
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopAbort));
    assert!(starter.calls().is_empty());
    assert_eq!(names(&w), ["run_started", "run_ended"]);
    assert!(!w.paths.stop().exists());
}

/// A signal received before the loop's top (the clock reports it at once): the run ends
/// `interrupted`, exit 1, without a session.
#[test]
fn signal_at_loop_top() {
    let w = world(&["07"]);
    w.clock.interrupt.set(Some(Interrupt::Signal));
    w.clock.interrupt_now.set(true);
    let gh = FakeGh::new();
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(1, RunEndReason::Interrupted));
    assert!(starter.calls().is_empty());
    assert_eq!(names(&w), ["run_started", "run_ended"]);
}

/// `FakeGh`, counting the calls made after the first session started.
struct CountingGh {
    inner: AnySince,
    in_session: Cell<bool>,
    after: Cell<usize>,
}

impl CountingGh {
    fn new(gh: FakeGh) -> Self {
        CountingGh {
            inner: AnySince(gh),
            in_session: Cell::new(false),
            after: Cell::new(0),
        }
    }
    fn calls_after_session(&self) -> usize {
        self.after.get()
    }
}

impl Gh for CountingGh {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        if self.in_session.get() {
            self.after.set(self.after.get() + 1);
        }
        self.inner.call(method, path, fields)
    }
}

/// A starter that marks `gh` as past the session once called.
struct Marking<'a> {
    inner: &'a dyn SessionStarter,
    gh: &'a CountingGh,
}

impl SessionStarter for Marking<'_> {
    fn session(
        &self,
        build: &str,
        area: &str,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
    ) -> Result<SessionRun, StartError> {
        let r = self.inner.session(build, area, log, watch);
        self.gh.in_session.set(true);
        r
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
}

fn run_counting(w: &World, gh: &CountingGh, starter: &dyn SessionStarter, parts: &Parts) -> RunEnd {
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let marking = Marking { inner: starter, gh };
    let d = Driver {
        gh,
        clock: &w.clock,
        starter: &marking,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
    };
    run_driver(&d, None)
}

/// The driver's watch: `abort` in the stop file is `Some(Abort)`; no file, `session` or `area`
/// is `None`; an unreadable stop file is `None` (the loop's own read stops for the owner).
#[test]
fn watch_reads_the_stop_file() {
    use factoryctl::driver::signals::Watch;
    let w = world(&["07"]);
    let watch = Watch::new(&w.paths);
    assert_eq!(watch.check(), None);
    for (mode, want) in [
        (StopMode::Session, None),
        (StopMode::Area, None),
        (StopMode::Abort, Some(Interrupt::Abort)),
    ] {
        write_stop(&w.paths, mode).unwrap();
        assert_eq!(watch.check(), want, "{mode:?}");
    }
    std::fs::write(w.paths.stop(), "garbage").unwrap();
    assert_eq!(watch.check(), None);
    assert_eq!(watch.check(), None, "printed once, still no interrupt");
}

/// A merge already made when an abort comes is never hidden: marking its issue built fails
/// (its retry cut short by the abort), and the run stops for the owner, naming the merge, both
/// when the gate merged in this pass and when a merged PR was found without its label.
#[test]
fn abort_never_hides_a_merge() {
    type Setup = fn(&mut FakeGh, &BuildConfig);
    let rows: Vec<(&str, Setup)> = vec![
        ("merged by the gate", |gh, cfg| {
            issues(gh, cfg, vec![vec![issue(cfg, "07", &[])]]);
            // The marking's first try fails (scripted before the gate's answers).
            gh.on(
                Method::Post,
                &format!("{R}/issues/{}/labels", issue_no("07")),
                Err(GhError {
                    status: Some(502),
                    message: "Bad Gateway".into(),
                }),
            );
            gate_passes(gh, cfg, "07", vec![merged_ok()]);
        }),
        ("found merged, repaired", |gh, cfg| {
            issues(gh, cfg, vec![vec![issue(cfg, "07", &[])]]);
            gh.on(Method::Get, &pulls_path(cfg, "07", "open"), Ok(json!([])));
            gh.on(
                Method::Get,
                &pulls_path(cfg, "07", "closed"),
                Ok(json!([{"number": pr_no("07"), "merged_at": "2026-11-20T10:00:00Z"}])),
            );
            gh.on(
                Method::Get,
                &format!("{R}/pulls/{}", pr_no("07")),
                Ok(json!({"number": pr_no("07"), "merge_commit_sha": MERGE_SHA, "head": {"sha": HEAD}})),
            );
            gh.on(
                Method::Post,
                &format!("{R}/issues/{}/labels", issue_no("07")),
                Err(GhError {
                    status: Some(502),
                    message: "Bad Gateway".into(),
                }),
            );
        }),
    ];
    for (name, setup) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        setup(&mut gh, &w.cfg);
        w.clock.interrupt.set(Some(Interrupt::Abort));
        let starter = FakeStarter::new();
        let parts = Parts::good();
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "row {name}");
        assert_eq!(w.clock.sleeps(), [MINUTE], "row {name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::GithubError, "row {name}");
        assert!(
            detail.contains(&format!("PR #{} merged as {MERGE_SHA}", pr_no("07"))),
            "row {name}: {detail}"
        );
        assert!(
            parts
                .notifier
                .sent
                .lock()
                .unwrap()
                .iter()
                .any(|(_, m)| m.contains(MERGE_SHA)),
            "row {name}: the owner is notified"
        );
        assert!(starter.calls().is_empty(), "row {name}");
    }
}

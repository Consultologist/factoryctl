//! The driver's loop over areas through `FakeGh`, `FakeStarter`, a fake clock, a fake process
//! probe and a fake tamper check, in a temporary state folder. A wrong step here moves on, keeps
//! going or merges on doubt, or stops the build when it should go on.

mod common;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use common::FakeStarter;
use factoryctl::claude_version::newest;
use factoryctl::config::{Author, BuildConfig};
use factoryctl::driver::{
    Driver, ProcProbe, ProcessProbe, RunEnd, Tamper, proc_processes, run_driver,
};
use factoryctl::events::{
    Envelope, Event, EventLog, OwnerReason, RunEndReason, SessionEndReason, read_events,
};
use factoryctl::gate::run::Clock;
use factoryctl::github::fake::{FakeGh, comments_answer, first_page};
use factoryctl::github::{Gh, GhError, Method, parse_time};
use factoryctl::notify::Notifier;
use factoryctl::protected::Protected;
use factoryctl::session::{
    Accepted, Body, DoctorRun, Interrupt, MAX_BODY, Ruling, SessionReply, SessionRun,
    SessionStarter, StartError, UpdateRun, Updated,
};
use factoryctl::state::{
    Counts, DriverStatus, Mode, StatePaths, Stop, StopMode, read_stop, write_stop,
};
use factoryctl::tamper::{Checked, TamperFailure, Worktree};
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
    /// The time sessions took (Task 11): on the monotonic clock as well as the wall clock.
    ran: Cell<Duration>,
}

impl FakeClock {
    fn new() -> FakeClock {
        FakeClock {
            now: Cell::new(parse_time("2026-11-23T12:00:00Z").unwrap()),
            sleeps: RefCell::new(Vec::new()),
            on_sleep: RefCell::new(None),
            interrupt: Cell::new(None),
            interrupt_now: Cell::new(false),
            ran: Cell::new(Duration::ZERO),
        }
    }
    fn sleeps(&self) -> Vec<Duration> {
        self.sleeps.borrow().clone()
    }
    /// Time passes, as in a session: both clocks move.
    fn advance(&self, d: Duration) {
        self.ran.set(self.ran.get() + d);
        self.now
            .set(self.now.get() + time::Duration::try_from(d).unwrap());
    }
    /// The wall clock alone jumps by `secs` (either way).
    fn jump(&self, secs: i64) {
        self.now.set(self.now.get() + time::Duration::seconds(secs));
    }
}

impl Clock for FakeClock {
    fn now(&self) -> OffsetDateTime {
        self.now.get()
    }
    fn monotonic(&self) -> Duration {
        self.sleeps.borrow().iter().sum::<Duration>() + self.ran.get()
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
    fn claude_version(&self, program: &std::path::Path) -> Result<Option<String>, String> {
        // The build's own program (0.4.0, #86): the fixture's `claude_version`, unless a test
        // set another one.
        assert!(
            program.starts_with(factoryctl::claude_version::CLAUDE_VERSIONS_ROOT)
                && program.ends_with("usr/bin/claude"),
            "{}",
            program.display()
        );
        self.1
            .next()
            .unwrap_or(Ok(Some(newest().version.to_string())))
    }
    fn user_manager(&self, user: &str) -> factoryctl::user_manager::Facts {
        assert_eq!(user, "builder");
        self.2.next().unwrap_or_else(common::no_user_manager)
    }
}

/// The checkout is the base branch's newest, with the folder links accepted.
fn current(links: &[&str]) -> Checked {
    Checked::Current {
        links: links.iter().map(|l| l.to_string()).collect(),
    }
}

/// The checkout's answers, then the worktree's (always current when empty).
struct FakeTamper(
    Scripted<Result<Checked, TamperFailure>>,
    Scripted<Result<Worktree, TamperFailure>>,
    /// The area of each worktree asked about.
    Mutex<Vec<String>>,
    /// The commit each worktree check was bounded by.
    Mutex<Vec<Option<String>>>,
);

impl FakeTamper {
    /// These answers for the checkout, and a worktree that is always current.
    fn new(checkout: Vec<Result<Checked, TamperFailure>>) -> FakeTamper {
        FakeTamper(
            Scripted::new(checkout),
            Scripted::new(vec![]),
            Mutex::default(),
            Mutex::default(),
        )
    }
}

impl Tamper for FakeTamper {
    fn check(&self) -> Result<Checked, TamperFailure> {
        self.0.next().unwrap_or(Ok(current(&[])))
    }
    fn check_worktree(&self, area: &str, since: Option<&str>) -> Result<Worktree, TamperFailure> {
        self.2.lock().unwrap().push(area.to_string());
        self.3.lock().unwrap().push(since.map(str::to_string));
        self.1.next().unwrap_or(Ok(Worktree::Current))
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
    /// Done to the state folder at the first login check (`doctor_watched`), in the step after
    /// a session: once the session has ended.
    on_doctor: Cell<Option<StateAction>>,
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
            on_doctor: Cell::new(None),
            calls: Cell::new(0),
            used_during: RefCell::new(Vec::new()),
            status_during: RefCell::new(Vec::new()),
        }
    }
}

impl SessionStarter for Watching<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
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
        self.inner.session(build, area, body, log, watch, now)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> factoryctl::session::DoctorRun {
        if let Some(f) = self.on_doctor.take() {
            f(self.paths);
        }
        self.inner.doctor_watched(build, watch, now)
    }
}

fn exited(code: i32) -> SessionRun {
    SessionRun {
        reply: SessionReply::Exited(code),
        accepted: None,
        unjournaled: None,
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
    json!({"number": issue_no(area), "title": format!("M39 build, area {area}: the thing"), "labels": labels, "state": "open"})
}

/// The issue list's answers by how many sessions have run: the first before any, the second
/// after the first, and so on (the last repeats). Every look and every `area_pass` reads it, so
/// it changes with the sessions, not with the reads ([`Staged`]). Every issue in them has no
/// comments, unless scripted before.
fn issues(gh: &mut FakeGh, cfg: &BuildConfig, lists: Vec<Vec<Value>>) {
    let mut seen = std::collections::BTreeSet::new();
    for (stage, list) in lists.into_iter().enumerate() {
        for i in &list {
            if let Some(n) = i.get("number").and_then(Value::as_u64)
                && seen.insert(n)
                && !gh.has_comments(&first_page(n))
            {
                gh.on_comments(&first_page(n), Ok(comments_answer(vec![], vec![])));
            }
        }
        gh.on(
            Method::Get,
            &format!("{}#{stage}", issues_path(cfg)),
            Ok(Value::Array(list)),
        );
    }
}

/// `FakeGh`, answering the issue list as [`issues`] scripted it for the sessions run so far;
/// a list scripted without a stage is answered as it is.
struct Staged<'a> {
    gh: &'a dyn Gh,
    fake: &'a FakeGh,
    sessions: &'a Cell<usize>,
}

impl Gh for Staged<'_> {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        if method == Method::Get && path.starts_with(&format!("{R}/issues?labels=")) {
            for s in (0..=self.sessions.get()).rev() {
                let key = format!("{path}#{s}");
                if self.fake.has(Method::Get, &key) {
                    return self.gh.call(method, &key, fields);
                }
            }
        }
        // Unless scripted, the base and the integration branch are at one commit (Task 10).
        let branches = ["main", "m39-build"].map(|b| format!("{R}/branches/{b}"));
        if branches.iter().any(|b| b == path) && !self.fake.has(method, path) {
            return Ok(json!({"commit": {"sha": HEAD}}));
        }
        self.gh.call(method, path, fields)
    }
    fn comments_page(
        &self,
        vars: &factoryctl::github::comments::CommentsVars,
    ) -> Result<Value, GhError> {
        let key = factoryctl::github::fake::comments_key(vars);
        for s in (0..=self.sessions.get()).rev() {
            let staged = format!("{key}#{s}");
            if self.fake.has_comments(&staged) {
                return self.fake.comments_by_key(&staged);
            }
        }
        self.gh.comments_page(vars)
    }
}

/// A starter that counts its session calls in `sessions`.
struct CountSessions<'a> {
    inner: &'a dyn SessionStarter,
    sessions: &'a Cell<usize>,
}

impl SessionStarter for CountSessions<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        let r = self.inner.session(build, area, body, log, watch, now);
        self.sessions.set(self.sessions.get() + 1);
        r
    }
    fn send_buffer(&self) -> Option<usize> {
        self.inner.send_buffer()
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> factoryctl::session::DoctorRun {
        self.inner.doctor_watched(build, watch, now)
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
    gate_bare(gh, cfg, area, merge, conclusion);
    // No submodule at the head (nor at the head some tests move it to), nor in a merge of it found
    // afterwards. The head's tree holds `src/a.rs` and `second`, its merge base's nothing: what
    // the PR changes (0.5.0, #83).
    use common::pins::file;
    common::pins::trees_alone(
        gh,
        cfg,
        HEAD,
        vec![],
        vec![file("src/a.rs", b"a"), file(second, b"b")],
    );
    common::pins::no_pins(gh, cfg, HEAD2);
    common::pins::merged_no_pins(gh, cfg, MERGE_SHA, HEAD);
}

/// [`gate`] without the answers for the submodule pins, nor the trees of the head and its merge
/// base.
fn gate_bare(
    gh: &mut FakeGh,
    cfg: &BuildConfig,
    area: &str,
    merge: Vec<Result<Value, GhError>>,
    conclusion: &str,
) {
    // The heads' own commits (0.3.0, #100): with the integration branch at `HEAD`, as the scripts
    // have it unless told otherwise, `HEAD2` is one commit on it; with it at the pins' newest
    // commit, `HEAD` is one commit on the pins' merge base.
    use common::commits::{listed, listing};
    use common::pins::{INTEGRATION_HEAD, PIN_BASE};
    listing(gh, cfg, HEAD, HEAD2, vec![listed(HEAD2, &[HEAD])]);
    listing(
        gh,
        cfg,
        INTEGRATION_HEAD,
        HEAD,
        vec![listed(HEAD, &[PIN_BASE])],
    );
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
            "merge_commit_sha": MERGE_SHA
        })),
    );
    // What the PR changes (0.5.0, #83): each head's merge base with the integration branch, at
    // `HEAD` or at the pins' newest commit, is the pins' merge base, whose tree and the heads' the
    // pins' answers give.
    for newest in [HEAD, INTEGRATION_HEAD] {
        for head in [HEAD, HEAD2] {
            common::merge_base_at(gh, cfg, newest, head);
        }
    }
    gh.on(
        Method::Get,
        &format!("{R}/commits/{HEAD}/check-runs?per_page=100&page=1"),
        Ok(json!({"total_count": 1, "check_runs": [
            {"id": 1, "name": "test", "status": "completed", "conclusion": conclusion}
        ]})),
    );
    if !gh.has_comments(&first_page(n)) {
        gh.on_comments(&first_page(n), Ok(comments_answer(vec![], vec![])));
    }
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

/// Whether `p` is the gate's comparison for what the PR at `HEAD` changes (0.5.0, #83): read once
/// per pass, from the integration branch's newest commit's id (the pins' compares its name).
fn gathered(p: &str) -> bool {
    use common::pins::INTEGRATION_HEAD;
    [HEAD, INTEGRATION_HEAD]
        .iter()
        .any(|newest| p == format!("{R}/compare/{newest}...{HEAD}?per_page=1"))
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
    /// The tool's own config (0.3.0, #94), the test's: session logs kept ten years.
    tool_config: std::path::PathBuf,
}

/// A tool config keeping the session logs `logs` says (the `[logs]` lines).
fn tool_text(logs: &str) -> String {
    format!("format = 1\n[logs]\n{logs}\n[journal]\nstop_on_write_failure = false\n")
}

/// The M39 fixture with `areas` as its areas, its state folder created.
fn world(areas: &[&str]) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = common::fixture_build(tmp.path());
    cfg.areas.ids = areas.iter().map(|a| a.to_string()).collect();
    let protected = Protected::for_build(&cfg).unwrap();
    let paths = StatePaths::for_build(&cfg);
    paths.ensure().unwrap();
    // The folder and the one above it are checked too: both the test's, 0755.
    let tool_dir = tmp.path().join("tool/etc");
    std::fs::create_dir_all(&tool_dir).unwrap();
    for d in [tool_dir.parent().unwrap(), &tool_dir] {
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tool_config = tool_dir.join("factoryctl.toml");
    std::fs::write(&tool_config, tool_text("keep_days = 3650")).unwrap();
    std::fs::set_permissions(&tool_config, std::fs::Permissions::from_mode(0o644)).unwrap();
    World {
        tool_config,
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
            tamper: FakeTamper::new(vec![]),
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
    run_with_tamper(w, gh, starter, parts, &parts.tamper, from)
}

/// [`run`] with this tamper check, not the parts' own.
fn run_with_tamper(
    w: &World,
    gh: FakeGh,
    starter: &dyn SessionStarter,
    parts: &Parts,
    tamper: &dyn Tamper,
    from: Option<&str>,
) -> RunEnd {
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let sessions = Cell::new(0);
    let staged = Staged {
        gh: &gh,
        fake: &gh,
        sessions: &sessions,
    };
    let starter = CountSessions {
        inner: starter,
        sessions: &sessions,
    };
    let d = Driver {
        gh: &staged,
        clock: &w.clock,
        starter: &starter,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
        usage_missed: Default::default(),
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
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
                ..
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
            head_sha: HEAD.into(),
            pins: vec![],
            pins_unknown: false,
            pins_refused: false,
            totals: unknown(1),
        }));
    assert!(evs.iter().any(|e| e.event
        == Event::SessionEnded {
            area: "07".into(),
            session: 1,
            exit_code: 0,
            reason: factoryctl::events::SessionEndReason::Finished,
            detail: String::new(),
            usage: None,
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
                        kind: factoryctl::github::GhErrorKind::Other,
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
            totals: unknown(1),
            after: None,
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
            totals: unknown(2),
            after: None,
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
    assert_eq!(
        read_stop(&w.paths).unwrap(),
        Some(Stop::from(StopMode::Area))
    );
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
            unjournaled: None,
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
                unjournaled: None,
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

/// Several builds installed (0.4.0, choice 9): a second config at the start of the run that
/// clashes with this build's, or cannot be read, stops it for the owner (`builds_clash`, exit 3,
/// naming the file) before GitHub is read or any session is counted.
#[test]
fn second_config_at_the_start_stops_for_the_owner() {
    for (name, text) in [("clashing", None), ("not valid", Some("[build]\nx = 1\n"))] {
        let w = world(&["07"]);
        let par = w.config_dir.join("par.toml");
        match text {
            None => std::fs::copy(w.config_dir.join("m39.toml"), &par).map(|_| ()),
            Some(t) => std::fs::write(&par, t),
        }
        .unwrap();
        let gh = FakeGh::new();
        let starter = FakeStarter::new();
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        assert!(starter.calls().is_empty(), "{name}");
        assert_eq!(used(&w, "07"), 0, "{name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::BuildsClash, "{name}");
        assert!(detail.contains("par.toml"), "{name}: {detail}");
        let why = if text.is_none() {
            "the configs m39.toml and par.toml clash"
        } else {
            "is read, to keep the builds apart"
        };
        assert!(detail.contains(why), "{name}: {detail}");
    }
}

/// The starter of a session during which the admin writes a second config (`text`) in.
struct CopyingConfig<'a> {
    inner: FakeStarter,
    dir: &'a Path,
    /// `None`: a copy of this build's own config, which clashes with it.
    text: Option<String>,
}

impl SessionStarter for CopyingConfig<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        let par = self.dir.join("par.toml");
        match &self.text {
            None => std::fs::copy(self.dir.join("m39.toml"), &par).map(|_| ()),
            Some(t) => std::fs::write(&par, t),
        }
        .unwrap();
        self.inner.session(build, area, body, log, watch, now)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> DoctorRun {
        self.inner.doctor_watched(build, watch, now)
    }
}

/// E5: a clashing config added while a run is under way stops it before the next session is
/// counted (`builds_clash`, naming the file), never in the middle of one.
#[test]
fn second_config_during_a_run_stops_before_the_next_session() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![], vec![]]);
    let starter = CopyingConfig {
        inner: FakeStarter::new(),
        dir: &w.config_dir,
        text: None,
    };
    starter.inner.push_session(exited(1), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(starter.inner.calls().len(), 1);
    assert_eq!(used(&w, "07"), 1);
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::BuildsClash);
    assert!(detail.contains("par.toml"), "{detail}");
}

/// A second build's config apart from this one, added at the start or while the run is under
/// way, stops nothing: the next session starts.
#[test]
fn second_config_apart_stops_nothing() {
    let w = world(&["07"]);
    std::fs::write(
        w.config_dir.join("par.toml"),
        common::par_text(w._tmp.path()),
    )
    .unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![], vec![]]);
    let starter = CopyingConfig {
        inner: FakeStarter::new(),
        dir: &w.config_dir,
        text: Some(common::par_text(w._tmp.path())),
    };
    starter.inner.push_session(exited(1), &[]);
    starter.inner.push_session(exited(1), &[]);
    let _ = run(&w, gh, &starter, &Parts::good(), None);
    assert!(
        starter.inner.calls().len() >= 2,
        "{:?}",
        starter.inner.calls()
    );
    assert!(
        !events(&w).iter().any(|e| matches!(
            &e.event,
            Event::StoppedForOwner {
                reason: OwnerReason::BuildsClash,
                ..
            }
        )),
        "stopped for builds_clash"
    );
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
        tamper: FakeTamper::new(vec![Err(TamperFailure::Problems(vec![
            "CLAUDE.md differs from main on GitHub".into(),
            ".github/x is not in main on GitHub".into(),
        ]))]),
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
        tamper: FakeTamper::new(vec![Ok(current(&[".venv/lib64"]))]),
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
            vec![
                issue(&w.cfg, "07", &[&w.cfg.labels.built]),
                issue(&w.cfg, "08", &[]),
            ],
        ],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    gate_passes(&mut gh, &w.cfg, "08", vec![merged_ok()]);
    built_on_github(&mut gh, &w.cfg, "07");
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
            totals: none_used(),
            after: None,
        }
    );
}

/// A merge call that failed (here GitHub's own refusal, of kind `Other`) is given one poll and
/// one fresh pass, never a session (0.2.0, Task 15): a merge that went through after all is then
/// repaired.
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
            kind: factoryctl::github::GhErrorKind::Other,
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
            head_sha: HEAD.into(),
            pins: vec![],
            pins_unknown: false,
            pins_refused: false,
            totals: none_used(),
        }));
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        sent.iter().any(|(_, m)| m.contains("area 07: built")),
        "{sent:?}"
    );
}

/// A merge refused twice for the same head stops for the owner (0.2.0, Task 15, decision 18):
/// one fresh pass between, and never a session because a merge failed.
#[test]
fn merge_refused_twice_stops() {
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
            kind: factoryctl::github::GhErrorKind::Other,
        })],
    );
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert!(starter.calls().is_empty());
    assert_eq!(w.clock.sleeps(), [MINUTE]);
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::MergeRefused);
    assert!(
        detail.contains("not mergeable") && detail.contains("HTTP 405"),
        "{detail}"
    );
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
    let starter = FakeStarter::new();
    request_at_session(&w, &starter, format!("nonce {NONCE}\n"));
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, ".claude/settings.json"),
            unjournaled: None,
        },
        &[],
    );
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert!(!w.paths.accept_config().exists(), "the request is removed");
    assert!(events(&w).iter().any(|e| e.event
        == Event::ConfigAccepted {
            paths: ".claude/settings.json".into(),
            received: Some(RECEIVED.into()),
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
        if stuck {
            std::fs::set_permissions(
                staged.join(".claude"),
                std::fs::Permissions::from_mode(0o500),
            )
            .unwrap();
        }
        let starter = FakeStarter::new();
        request_at_session(&w, &starter, request);
        starter.push_session(
            SessionRun {
                reply: SessionReply::Exited(0),
                accepted: accepted(echoed, ".claude/settings.json"),
                unjournaled: None,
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
                        paths: ".claude/settings.json".into(),
                        received: Some(RECEIVED.into()),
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
        let starter = FakeStarter::new();
        request_at_session(&w, &starter, request);
        starter.push_session(
            SessionRun {
                reply: SessionReply::Exited(0),
                accepted: accepted(NONCE, ".claude/settings.json"),
                unjournaled: None,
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
            unjournaled: None,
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
    let starter = FakeStarter::new();
    // A folder in its place: removing it as a file fails.
    let folder = w.paths.accept_config().join("x");
    starter.at_session(move || std::fs::create_dir_all(folder).unwrap());
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, ".claude/settings.json"),
            unjournaled: None,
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
            unjournaled: None,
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
            usage: None,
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
        let starter = FakeStarter::new();
        request_at_session(&w, &starter, format!("nonce {NONCE}\n"));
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
        tamper: FakeTamper::new(vec![
            Err(TamperFailure::Read(
                "cannot read branch main: HTTP 502".into(),
            )),
            Ok(current(&[])),
        ]),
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
        tamper: FakeTamper::new(vec![Err(TamperFailure::Read(
            "cannot read branch main: HTTP 502".into(),
        ))]),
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

/// GitHub failed after the checkout was found to differ: an outage is waited out, anything else
/// is `github_error` after three tries, and neither is `tamper`.
#[test]
fn tamper_undecided_keeps_its_kind() {
    let undecided = |waits| {
        Err(TamperFailure::Undecided {
            why: "the checkout differs: HTTP 502".into(),
            waits,
        })
    };
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    let parts = Parts {
        tamper: FakeTamper::new(vec![undecided(false)]),
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::GithubError);
    assert!(detail.contains("the checkout differs"), "{detail}");
    assert_eq!(parts.tamper.0.calls(), 3);
    assert!(starter.calls().is_empty());

    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let mut answers: Vec<_> = (0..3).map(|_| undecided(true)).collect();
    answers.push(Ok(current(&[])));
    let parts = Parts {
        tamper: FakeTamper::new(answers),
        ..Parts::good()
    };
    run(&w, gh, &starter, &parts, None);
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(parts.tamper.0.calls(), 4);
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
    // Before and after the update of each try, and the login check after the session (0.2.0,
    // Task 15).
    assert_eq!(parts.probe.0.calls(), 5);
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
            Scripted::new(vec![Ok(vec![]), Ok(vec![]), Ok(vec![4242])]),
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
/// What a scripted `accepted` line was stamped with (the real client stamps it from the
/// driver's clock; the fake starters pass what they are given through).
const RECEIVED: &str = "2026-12-15T19:31:48Z";

/// An accept request, as `accept config` writes it, holding [`NONCE`].
fn write_accept_request(p: &StatePaths) {
    std::fs::write(p.accept_config(), format!("nonce {NONCE}\n")).unwrap();
}

/// `request` is given after the update before the session, so it goes with the session itself.
fn request_at_session(w: &World, starter: &FakeStarter, request: impl Into<Vec<u8>>) {
    let (file, request) = (w.paths.accept_config(), request.into());
    starter.at_session(move || std::fs::write(file, request).unwrap());
}

/// The root step's `accepted` line, echoing `nonce`, for these paths.
fn accepted(nonce: &str, paths: &str) -> Option<Accepted> {
    Some(Accepted {
        nonce: nonce.into(),
        paths: paths.into(),
        received: RECEIVED.into(),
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

/// Makes `driver.log` a pipe whose reader goes away once `session_started` is in it, so that the
/// next event written fails. The reader returns the lines it read; the receiver is told once it
/// has gone.
fn log_gone_after_session_started(
    w: &World,
) -> (
    std::thread::JoinHandle<Result<Vec<String>, String>>,
    std::sync::mpsc::Receiver<()>,
) {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::Instant;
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
    (reader, rx)
}

/// Waits, during the call, until the pipe's reader has gone.
struct AfterReaderGone<'a> {
    inner: FakeStarter,
    paths: &'a StatePaths,
    gone: std::sync::mpsc::Receiver<()>,
    status_during: RefCell<Option<Option<u32>>>,
}
impl SessionStarter for AfterReaderGone<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        self.gone
            .recv_timeout(WAIT_AT_MOST)
            .expect("the pipe's reader did not go away in time");
        *self.status_during.borrow_mut() =
            Some(DriverStatus::read(self.paths).unwrap().unwrap().session);
        self.inner.session(build, area, body, log, watch, now)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> DoctorRun {
        self.inner.doctor_watched(build, watch, now)
    }
}

/// `driver.json` never shows an ended session: when the event log fails while the accept
/// request is being spent (here `config_accepted` cannot be written: the log is a pipe whose
/// reader goes away once the session has started), the run ends for the owner and
/// `driver.json` shows no session.
#[test]
fn driver_json_cleared_when_the_log_fails_after_the_session() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let (reader, rx) = log_gone_after_session_started(&w);
    let starter = AfterReaderGone {
        inner: FakeStarter::new(),
        paths: &w.paths,
        gone: rx,
        status_during: RefCell::new(None),
    };
    request_at_session(&w, &starter.inner, format!("nonce {NONCE}\n"));
    starter.inner.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, ".claude/settings.json"),
            unjournaled: None,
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

/// The driver's log cannot be written once a session has ended (#105, its first case): the session
/// was counted before it started, so the run stops (exit 3) with the step after it kept in
/// `after-session.json`; the next run, with the log writable, makes that step once and counts
/// nothing more.
#[test]
fn log_failing_after_a_session_keeps_the_step_for_the_next_run() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let (reader, rx) = log_gone_after_session_started(&w);
    let starter = AfterReaderGone {
        inner: FakeStarter::new(),
        paths: &w.paths,
        gone: rx,
        status_during: RefCell::new(None),
    };
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    // The reader ends by its deadline, so this join is bounded too.
    reader.join().unwrap().unwrap();
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert!(w.paths.after_session().exists(), "the step is still owed");
    assert_eq!(starter.inner.doctor_watched_count(), 0, "no step made");
    let used_before = used(&w, "07");
    assert_eq!(used_before, 1);

    // Later, with the log a file again.
    std::fs::remove_file(w.paths.driver_log()).unwrap();
    w.clock.advance(HOUR);
    let next = FakeStarter::new();
    let got = run(&w, no_issue(&w), &next, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(next.doctor_watched_count(), 1, "the step, once");
    assert!(next.calls().is_empty(), "no session");
    assert!(!w.paths.after_session().exists());
    assert_eq!(used(&w, "07"), used_before);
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
            detail.contains("factoryctl setup m39")
                && detail.contains("/opt/factoryctl/claude/2.1.330/usr/bin/claude")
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

/// The build's program must report the build's own version (0.4.0, #86): another tested version
/// is no better than an untested one. With `--features test-versions`, a build on the stub whose
/// program reports 2.1.330 stops before its session, and the other way round.
#[test]
fn claude_version_must_be_the_builds() {
    let mut rows = vec![("2.1.330", "2.1.331")];
    if cfg!(feature = "test-versions") {
        rows.push(("0.0.0-test", "2.1.330"));
        rows.push(("2.1.330", "0.0.0-test"));
    }
    for (build, reported) in rows {
        let mut w = world(&["07"]);
        w.cfg.sessions.claude_version = build.into();
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let starter = FakeStarter::new();
        let parts = Parts {
            probe: FakeProbe(
                Scripted::new(vec![]),
                Scripted::new(vec![Ok(Some(reported.to_string()))]),
                Scripted::new(vec![]),
            ),
            ..Parts::good()
        };
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{build}/{reported}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::ClaudeVersion, "{build}/{reported}");
        assert!(
            detail.contains(reported) && detail.contains(build),
            "{build}/{reported}: {detail}"
        );
        assert!(starter.calls().is_empty(), "{build}/{reported}");
    }
}

/// `session started` names the build's Claude Code version (0.4.0, choice 6), so the logs show
/// when a build's version changed.
#[test]
fn session_started_names_the_claude_version() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    run(&w, gh, &starter, &Parts::good(), None);
    let got = events(&w)
        .into_iter()
        .find_map(|e| match e.event {
            Event::SessionStarted { claude_version, .. } => Some(claude_version),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no session_started: {:?}", names(&w)));
    assert_eq!(got.as_deref(), Some("2.1.330"));
}

// ---- stop abort and signals (D3) ----

fn interrupted_run(i: Interrupt) -> SessionRun {
    SessionRun {
        reply: SessionReply::Interrupted(i),
        accepted: None,
        unjournaled: None,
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
            usage: None,
        }
    );
    assert_eq!(
        evs[n - 1].event,
        Event::RunEnded {
            exit_code: 0,
            reason: RunEndReason::StopAbort,
            detail: String::new(),
            totals: unknown(1),
            after: None,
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
    assert_eq!(
        read_stop(&w.paths).unwrap(),
        Some(Stop::from(StopMode::Area))
    );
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
            totals: unknown(1),
            after: None,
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
                    kind: factoryctl::github::GhErrorKind::Other,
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
            parts.tamper = FakeTamper::new(vec![Err(TamperFailure::Read("502".into()))]);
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
            kind: factoryctl::github::GhErrorKind::Other,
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
    inner: FakeGh,
    in_session: Cell<bool>,
    after: Cell<usize>,
}

impl CountingGh {
    fn new(gh: FakeGh) -> Self {
        CountingGh {
            inner: gh,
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
    fn comments_page(
        &self,
        vars: &factoryctl::github::comments::CommentsVars,
    ) -> Result<Value, GhError> {
        if self.in_session.get() {
            self.after.set(self.after.get() + 1);
        }
        self.inner.comments_page(vars)
    }
}

/// A starter that marks `gh` as past the session once called.
struct Marking<'a> {
    inner: &'a dyn SessionStarter,
    gh: &'a CountingGh,
}

impl SessionStarter for Marking<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        let r = self.inner.session(build, area, body, log, watch, now);
        self.gh.in_session.set(true);
        r
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> DoctorRun {
        self.inner.doctor_watched(build, watch, now)
    }
}

fn run_counting(w: &World, gh: &CountingGh, starter: &dyn SessionStarter, parts: &Parts) -> RunEnd {
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let marking = Marking { inner: starter, gh };
    let sessions = Cell::new(0);
    let staged = Staged {
        gh,
        fake: &gh.inner,
        sessions: &sessions,
    };
    let counted = CountSessions {
        inner: &marking,
        sessions: &sessions,
    };
    let d = Driver {
        gh: &staged,
        clock: &w.clock,
        starter: &counted,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
        usage_missed: Default::default(),
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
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
                    kind: factoryctl::github::GhErrorKind::Other,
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
                    kind: factoryctl::github::GhErrorKind::Other,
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

// ---- 0.2.0, Task 14: rulings are read by exact comment and a receipt, never by time ----

use factoryctl::github::fake::{
    comment as gq_comment, deletion as gq_deletion, edited as gq_edited,
};
use factoryctl::state::after::{self as after_file, AfterSession, Snapshot};
use factoryctl::state::comments::{AreaRecord, Known, Record};

/// A call `FakeGh` logged: method, path, fields.
type GhCall = (Method, String, Vec<(String, String)>);

/// The owner's ruling on area 07's issue (#47).
const RULING: u64 = 101;

fn ruling() -> Value {
    gq_comment(RULING, Some("owner"), "Use the second design.")
}

/// The session account's receipt for `ids`, at `head`.
fn receipt(id: u64, head: &str, ids: &str) -> Value {
    gq_comment(
        id,
        Some("session-bot"),
        &format!("Done.\nfactoryctl receipt: area 07 head {head} rulings {ids}\n"),
    )
}

/// Area 07's comments after `stage` sessions.
fn comments_at(gh: &mut FakeGh, stage: usize, comments: Vec<Value>, deletions: Vec<Value>) {
    gh.on_comments(
        &format!("{}#{stage}", first_page(47)),
        Ok(comments_answer(comments, deletions)),
    );
}

/// The area branch's head on GitHub.
fn branch_head(gh: &mut FakeGh, sha: Option<&str>) {
    let path = format!("{R}/git/ref/heads/m39-area-07");
    match sha {
        Some(s) => gh.on(Method::Get, &path, Ok(json!({"object": {"sha": s}}))),
        None => gh.on(
            Method::Get,
            &path,
            Err(GhError {
                status: Some(404),
                message: "Not Found".into(),
                kind: factoryctl::github::GhErrorKind::Other,
            }),
        ),
    };
}

/// Area 07 with an open issue and an open PR that passes every other rule; the owner's ruling
/// on it from the start.
fn ruled(w: &World) -> FakeGh {
    let mut gh = FakeGh::new();
    comments_at(&mut gh, 0, vec![ruling()], vec![]);
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    branch_head(&mut gh, Some(HEAD));
    gh
}

/// Whether a merge was called.
fn merged(gh_calls: &[GhCall]) -> bool {
    gh_calls
        .iter()
        .any(|(m, p, _)| *m == Method::Put && p.ends_with("/merge"))
}

fn wait_reasons(w: &World) -> Vec<String> {
    events(w)
        .iter()
        .filter_map(|e| match &e.event {
            Event::GateWaiting { reason, .. } => Some(reason.as_str().to_string()),
            _ => None,
        })
        .collect()
}

/// `run`, keeping the `FakeGh` for its calls.
fn run_keep(w: &World, gh: &FakeGh, starter: &dyn SessionStarter, parts: &Parts) -> RunEnd {
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let sessions = Cell::new(0);
    let staged = Staged {
        gh,
        fake: gh,
        sessions: &sessions,
    };
    let starter = CountSessions {
        inner: starter,
        sessions: &sessions,
    };
    let d = Driver {
        gh: &staged,
        clock: &w.clock,
        starter: &starter,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
        usage_missed: Default::default(),
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
    };
    run_driver(&d, None)
}

/// Only a session that finished can mark a ruling read: after one that failed, was refused,
/// closed, aborted, or whose driver died, the gate holds the PR it would otherwise merge
/// (`ruling_unread`), in the same run and after a restart, though each left a log and a valid
/// receipt. After `Exited(0)` with a valid receipt it merges. The clock, an hour or ten years
/// ahead or behind, changes nothing.
#[test]
fn only_a_finished_session_reads_a_ruling() {
    let endings: Vec<(&str, SessionReply)> = vec![
        ("exit 1", SessionReply::Exited(1)),
        ("exit 143", SessionReply::Exited(143)),
        ("exit -1", SessionReply::Exited(-1)),
        ("refused", SessionReply::Refused("changed".into())),
        ("late refused", SessionReply::LateRefused("no".into())),
        ("closed", SessionReply::Closed),
        ("stop abort", SessionReply::Interrupted(Interrupt::Abort)),
    ];
    let offsets: [i64; 5] = [0, 3600, -3600, 10 * 365 * 86400, -10 * 365 * 86400];
    for (name, reply) in endings {
        for offset in offsets {
            let mut w = world(&["07"]);
            w.cfg.sessions.max_sessions = 1;
            w.clock
                .now
                .set(w.clock.now() + time::Duration::seconds(offset));
            let mut gh = ruled(&w);
            comments_at(
                &mut gh,
                1,
                vec![ruling(), receipt(200, HEAD, "101")],
                vec![],
            );
            let starter = FakeStarter::new();
            starter.push_session(
                SessionRun {
                    reply: reply.clone(),
                    accepted: None,
                    unjournaled: None,
                },
                &["{\"type\":\"result\"}"],
            );
            let first = run_keep(&w, &gh, &starter, &Parts::good());
            assert!(
                !merged(&gh.calls()),
                "{name} {offset}: merged in the same run"
            );
            // A restart: the step after the session (when its file was kept) marks nothing.
            let gh2 = {
                let mut g = ruled(&w);
                comments_at(&mut g, 0, vec![ruling(), receipt(200, HEAD, "101")], vec![]);
                g
            };
            let second = run_keep(&w, &gh2, &FakeStarter::new(), &Parts::good());
            assert!(
                !merged(&gh2.calls()),
                "{name} {offset}: merged after a restart ({first:?}, {second:?})"
            );
            assert!(
                wait_reasons(&w).contains(&"ruling_unread".to_string()),
                "{name} {offset}: {:?}",
                names(&w)
            );
            assert!(!w.paths.after_session().exists(), "{name} {offset}");
        }
    }
    // The driver killed while the session ran: its file has no exit.
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = ruled(&w);
    comments_at(
        &mut gh,
        0,
        vec![ruling(), receipt(200, HEAD, "101")],
        vec![],
    );
    after_file::save(
        &w.paths,
        &AfterSession {
            area: "07".into(),
            session: 1,
            snapshot: Snapshot {
                issue: Some(47),
                owner: vec![Known {
                    id: RULING,
                    body: "Use the second design.".into(),
                    last_edited_at: None,
                    edits: vec![],
                    read: false,
                }],
                all_ids: vec![RULING],
            },
            exit: None,
            plan: None,
        },
    )
    .unwrap();
    // Its session was counted before it started: the area's one session is used.
    let mut c = Counts::default();
    c.record_session("07");
    c.save(&w.paths).unwrap();
    run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert!(!merged(&gh.calls()), "driver killed: merged");
    assert!(!w.paths.after_session().exists(), "{:?}", events(&w));
    // Exited(0) with a valid receipt: merged.
    let w = world(&["07"]);
    let mut gh = ruled(&w);
    comments_at(
        &mut gh,
        1,
        vec![ruling(), receipt(200, HEAD, "101")],
        vec![],
    );
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(merged(&gh.calls()));
}

/// A saved exit of 0 found at the next start is a finished session: with a valid receipt the
/// ruling is read, and the area merges without another session.
#[test]
fn saved_exit_0_marks_at_the_next_start() {
    let w = world(&["07"]);
    let mut gh = ruled(&w);
    comments_at(
        &mut gh,
        0,
        vec![ruling(), receipt(200, HEAD, "101")],
        vec![],
    );
    after_file::save(
        &w.paths,
        &AfterSession {
            area: "07".into(),
            session: 1,
            snapshot: Snapshot {
                issue: Some(47),
                owner: vec![Known {
                    id: RULING,
                    body: "Use the second design.".into(),
                    last_edited_at: None,
                    edits: vec![],
                    read: false,
                }],
                all_ids: vec![RULING],
            },
            exit: Some(0),
            plan: None,
        },
    )
    .unwrap();
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(starter.calls().is_empty());
    assert!(merged(&gh.calls()));
    assert!(!w.paths.after_session().exists());
}

/// The snapshot and the exit are saved: during the session the file holds the area, the session
/// number, the owner's comments and every comment id, and no exit; the record is saved before
/// the session is counted.
#[test]
fn saved_before_use() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let gh = ruled(&w);
    struct Peek<'a> {
        paths: &'a StatePaths,
        seen: RefCell<Option<(AfterSession, Record)>>,
    }
    impl SessionStarter for Peek<'_> {
        fn update(
            &self,
            _: &str,
            _area: &str,
            _: &dyn Fn() -> Option<Interrupt>,
            _now: &dyn Fn() -> String,
        ) -> Result<UpdateRun, StartError> {
            Ok(UpdateRun {
                accepted: None,
                answer: Ok(Updated::Current),
                unjournaled: None,
                worktree: None,
            })
        }
        fn session(
            &self,
            _: &str,
            _: &str,
            _: &Body,
            _: &Path,
            _: &dyn Fn() -> Option<Interrupt>,
            _now: &dyn Fn() -> String,
        ) -> Result<SessionRun, StartError> {
            *self.seen.borrow_mut() = Some((
                after_file::load(self.paths).unwrap().unwrap(),
                Record::load(self.paths).unwrap(),
            ));
            Ok(exited(1))
        }
        fn doctor(&self, _: &str) -> Result<(Vec<String>, i32), String> {
            Err("no".into())
        }
        fn doctor_watched(
            &self,
            _: &str,
            _: &dyn Fn() -> Option<Interrupt>,
            _now: &dyn Fn() -> String,
        ) -> DoctorRun {
            common::fixture_rows_pass()
        }
    }
    let peek = Peek {
        paths: &w.paths,
        seen: RefCell::new(None),
    };
    run_keep(&w, &gh, &peek, &Parts::good());
    let (after, record) = peek.seen.borrow().clone().unwrap();
    assert_eq!(after.area, "07");
    assert_eq!(after.session, 1);
    assert_eq!(after.exit, None);
    assert_eq!(after.snapshot.issue, Some(47));
    assert_eq!(after.snapshot.all_ids, [RULING]);
    assert_eq!(after.snapshot.unread(), [RULING]);
    assert_eq!(record.area("07").comments[0].id, RULING);
    assert!(!record.area("07").comments[0].read);
}

/// A ruling posted after the snapshot is held, even when the receipt names it.
#[test]
fn a_ruling_after_the_snapshot_is_held() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = ruled(&w);
    comments_at(
        &mut gh,
        1,
        vec![
            ruling(),
            gq_comment(150, Some("owner"), "And one more thing."),
            receipt(200, HEAD, "101,150"),
        ],
        vec![],
    );
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert!(!merged(&gh.calls()));
    let record = Record::load(&w.paths).unwrap();
    let read: Vec<(u64, bool)> = record
        .area("07")
        .comments
        .iter()
        .map(|k| (k.id, k.read))
        .collect();
    assert_eq!(read, [(RULING, true), (150, false)]);
}

/// Each change that stops (an edit by another account, a recorded comment gone with and without
/// an event, a deletion by another account, the issue replaced or closed), found at the start,
/// in a pass, before a session or after one (with a valid receipt): no session and no merge,
/// exit 3 `comments_changed`, and the same after a restart. A missing comment or an issue in
/// doubt is read again twice, a minute apart, first.
#[test]
fn a_changed_comment_stops() {
    type Rows = Vec<(&'static str, Vec<Value>, Vec<Value>, Vec<Value>, usize)>;
    let forged = gq_edited(
        RULING,
        Some("owner"),
        "Use the first design.",
        Some("2026-11-23T13:00:00Z"),
        &[("e1", Some("owner")), ("e2", Some("bot"))],
    );
    let rows: Rows = vec![
        (
            "edited by another account",
            vec![forged.clone()],
            vec![],
            vec![issue_v(47, true)],
            0,
        ),
        ("gone, no event", vec![], vec![], vec![issue_v(47, true)], 2),
        (
            "gone, an event naming the owner",
            vec![],
            vec![gq_deletion("D1", Some("owner"), Some("owner"))],
            vec![issue_v(47, true)],
            2,
        ),
        (
            "gone, an event naming another account",
            vec![],
            vec![gq_deletion("D1", Some("bot"), Some("owner"))],
            vec![issue_v(47, true)],
            0,
        ),
        (
            "a deletion by nobody named",
            vec![ruling()],
            vec![gq_deletion("D1", None, Some("owner"))],
            vec![issue_v(47, true)],
            0,
        ),
        (
            "the issue replaced",
            vec![],
            vec![],
            vec![issue_v(49, true)],
            2,
        ),
        (
            "the issue closed",
            vec![ruling()],
            vec![],
            vec![issue_v(47, false)],
            2,
        ),
    ];
    for (name, comments, deletions, list, rereads) in rows {
        // Found after a session that finished with a valid receipt.
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 2;
        let mut gh = FakeGh::new();
        comments_at(&mut gh, 0, vec![ruling()], vec![]);
        let mut after = comments.clone();
        after.push(receipt(200, HEAD, "101"));
        comments_at(&mut gh, 1, after, deletions.clone());
        gh.on_comments(
            &format!("{}#1", first_page(49)),
            Ok(comments_answer(vec![], vec![])),
        );
        issues(&mut gh, &w.cfg, vec![vec![], list.clone()]);
        gh.on(
            Method::Get,
            &format!("{}#0", issues_path(&w.cfg)),
            Ok(json!([issue_v(47, true)])),
        );
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        branch_head(&mut gh, Some(HEAD));
        let starter = FakeStarter::new();
        starter.push_session(exited(0), &[]);
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        assert_eq!(owner_event(&w).0, OwnerReason::CommentsChanged, "{name}");
        assert!(!merged(&gh.calls()), "{name}: merged");
        assert_eq!(starter.calls().len(), 1, "{name}: a second session");
        assert_eq!(
            w.clock.sleeps(),
            vec![MINUTE; rereads],
            "{name}: the re-reads"
        );
        // The step's file is kept: the next run does the step again, and stops again, with
        // nothing saved.
        assert!(w.paths.after_session().exists(), "{name}");
        let record_before = std::fs::read(w.paths.comments()).unwrap();
        let mut gh2 = FakeGh::new();
        comments_at(&mut gh2, 0, comments.clone(), deletions.clone());
        gh2.on_comments(
            &format!("{}#0", first_page(49)),
            Ok(comments_answer(vec![], vec![])),
        );
        issues(&mut gh2, &w.cfg, vec![list.clone()]);
        let starter2 = FakeStarter::new();
        let got = run_keep(&w, &gh2, &starter2, &Parts::good());
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}: restart");
        assert!(
            starter2.calls().is_empty() && !merged(&gh2.calls()),
            "{name}"
        );
        assert_eq!(
            std::fs::read(w.paths.comments()).unwrap(),
            record_before,
            "{name}"
        );
    }
}

/// Area 07's issue `n`, open or closed.
fn issue_v(n: u64, open: bool) -> Value {
    json!({"number": n, "title": "M39 build, area 07: the thing", "labels": [{"name": "m39-area"}],
           "state": if open { "open" } else { "closed" }})
}

/// The change found at the run's start, in the first look: no session, no merge; on a built
/// area nothing stops.
#[test]
fn a_changed_comment_stops_at_the_start_not_when_built() {
    let w = world(&["07"]);
    let mut record = Record::default();
    record.areas.insert(
        "07".into(),
        AreaRecord {
            issue: Some(47),
            comments: vec![Known {
                id: RULING,
                body: "Use the second design.".into(),
                last_edited_at: None,
                edits: vec![],
                read: true,
            }],
            accepted_deletions: vec![],
        },
    );
    record.save(&w.paths).unwrap();
    let mut gh = FakeGh::new();
    comments_at(
        &mut gh,
        0,
        vec![gq_edited(
            RULING,
            Some("owner"),
            "x",
            Some("t"),
            &[("e1", Some("bot"))],
        )],
        vec![],
    );
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::CommentsChanged);
    assert!(
        detail.contains("comment 101 was edited by bot")
            && detail.contains("factoryctl accept comments m39 07"),
        "{detail}"
    );
    assert!(starter.calls().is_empty() && !merged(&gh.calls()));
    // Built: not watched, nothing stops, and the record of it is dropped.
    let w2 = world(&["07"]);
    record.save(&w2.paths).unwrap();
    let mut gh = FakeGh::new();
    comments_at(&mut gh, 0, vec![], vec![]);
    issues(
        &mut gh,
        &w2.cfg,
        vec![vec![issue(&w2.cfg, "07", &[&w2.cfg.labels.built])]],
    );
    built_on_github(&mut gh, &w2.cfg, "07");
    let got = run_keep(&w2, &gh, &FakeStarter::new(), &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(Record::load(&w2.paths).unwrap().areas.is_empty());
}

/// The owner's own edit (one that withdraws the ruling included) does not stop: it is unread,
/// notified once (`comments_updated`), holds the merge until a session leaves a receipt for it.
#[test]
fn the_owners_own_edits_do_not_stop() {
    let w = world(&["07"]);
    let mut record = Record::default();
    record.areas.insert(
        "07".into(),
        AreaRecord {
            issue: Some(47),
            comments: vec![Known {
                id: RULING,
                body: "Use the second design.".into(),
                last_edited_at: None,
                edits: vec![],
                read: true,
            }],
            accepted_deletions: vec![],
        },
    );
    record.save(&w.paths).unwrap();
    let withdrawn = gq_edited(
        RULING,
        Some("owner"),
        "Withdrawn: ignore this ruling.",
        Some("2026-11-23T13:00:00Z"),
        &[("e1", Some("owner")), ("e2", Some("owner"))],
    );
    let mut gh = FakeGh::new();
    comments_at(&mut gh, 0, vec![withdrawn.clone()], vec![]);
    comments_at(
        &mut gh,
        1,
        vec![withdrawn, receipt(200, HEAD, "101")],
        vec![],
    );
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    branch_head(&mut gh, Some(HEAD));
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let got = run_keep(&w, &gh, &starter, &parts);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls().len(), 1, "a session read it first");
    assert!(merged(&gh.calls()));
    let updated: Vec<_> = events(&w)
        .into_iter()
        .filter_map(|e| match e.event {
            Event::CommentsUpdated { area, ids } => Some((area, ids)),
            _ => None,
        })
        .collect();
    assert_eq!(updated, [("07".to_string(), vec![RULING])], "notified once");
    assert_eq!(wait_reasons(&w), ["ruling_unread"]);
    let notes = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        notes
            .iter()
            .any(|(_, m)| m.contains("you edited comment 101")),
        "{notes:?}"
    );
}

/// No unread ruling: a finished session needs no receipt, and the area merges.
#[test]
fn no_unread_ruling_needs_no_receipt() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gh.on_comments(
        &first_page(47),
        Ok(comments_answer(
            vec![gq_comment(5, Some("bot"), "hi")],
            vec![],
        )),
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
}

/// Two finished sessions in a row that left no receipt although one was needed stop the run
/// (`no_receipt`) where the next session would start; a failed session between them changes
/// nothing; each missing receipt is read again twice, a minute apart, first.
#[test]
fn the_second_missing_receipt_stops() {
    let w = world(&["07"]);
    let mut gh = ruled(&w);
    // Receipts that do not count: a stranger's, and one for another head.
    let stranger = gq_comment(
        201,
        Some("someone"),
        &format!("factoryctl receipt: area 07 head {HEAD} rulings 101"),
    );
    comments_at(&mut gh, 1, vec![ruling(), stranger.clone()], vec![]);
    comments_at(
        &mut gh,
        3,
        vec![
            ruling(),
            stranger,
            receipt(203, "1111111111111111111111111111111111111111", "101"),
        ],
        vec![],
    );
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_session(exited(1), &[]);
    starter.push_session(exited(0), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::NoReceipt);
    assert_eq!(starter.calls().len(), 3);
    assert!(!merged(&gh.calls()));
    // Two re-reads per missing receipt, and the wait after the failed session.
    assert_eq!(w.clock.sleeps(), [MINUTE, MINUTE, HOUR, MINUTE, MINUTE]);
    // The stop comes after the pass: the gate was seen first.
    let names = names(&w);
    let stop = names.iter().position(|n| n == "stopped_for_owner").unwrap();
    assert_eq!(names[stop - 1], "gate_waiting");
}

/// A label or a merge after the second missing receipt is seen first.
#[test]
fn a_label_after_the_second_missing_receipt_is_seen_first() {
    let w = world(&["07"]);
    let mut gh = ruled(&w);
    issues(
        &mut gh,
        &w.cfg,
        vec![
            vec![issue(&w.cfg, "07", &[])],
            vec![issue(&w.cfg, "07", &[])],
            vec![issue(&w.cfg, "07", &["needs-decision"])],
        ],
    );
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_session(exited(0), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::NeedsDecision);
}

/// A receipt or a head GitHub is slow to show is accepted on the second read.
#[test]
fn slow_receipt_and_head() {
    let w = world(&["07"]);
    let mut gh = ruled(&w);
    // After the session: the look sees no receipt; the first re-read sees it.
    let key = format!("{}#1", first_page(47));
    gh.on_comments(&key, Ok(comments_answer(vec![ruling()], vec![])));
    gh.on_comments(
        &key,
        Ok(comments_answer(
            vec![ruling(), receipt(200, HEAD, "101")],
            vec![],
        )),
    );
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(w.clock.sleeps(), [MINUTE]);
    assert!(merged(&gh.calls()));
}

/// An interrupted re-read is its own result: it saves nothing and the run obeys the stop.
#[test]
fn interrupted_reread() {
    let w = world(&["07"]);
    let mut record = Record::default();
    record.areas.insert(
        "07".into(),
        AreaRecord {
            issue: Some(47),
            comments: vec![Known {
                id: RULING,
                body: "Use the second design.".into(),
                last_edited_at: None,
                edits: vec![],
                read: true,
            }],
            accepted_deletions: vec![],
        },
    );
    record.save(&w.paths).unwrap();
    let before = std::fs::read(w.paths.comments()).unwrap();
    let mut gh = FakeGh::new();
    comments_at(&mut gh, 0, vec![], vec![]);
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    w.clock.interrupt.set(Some(Interrupt::Abort));
    let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert_eq!(got, end(0, RunEndReason::StopAbort));
    assert!(!names(&w).contains(&"stopped_for_owner".to_string()));
    assert_eq!(std::fs::read(w.paths.comments()).unwrap(), before);
}

/// Every unbuilt area is watched, whatever is being built (decision 7): with area 02 being
/// built, area 05's issue with a ruling replaced, closed, or its ruling edited by another
/// account, found before the next session and after a failed one, stops the run.
#[test]
fn later_areas_are_watched() {
    let five = |n: u64, open: bool| {
        json!({"number": n, "title": "M39 build, area 05: later", "labels": [{"name": "m39-area"}],
               "state": if open { "open" } else { "closed" }})
    };
    let rows: Vec<(&str, Value, Vec<Value>)> = vec![
        ("replaced", five(60, true), vec![]),
        (
            "closed",
            five(45, false),
            vec![gq_comment(500, Some("owner"), "later ruling")],
        ),
        (
            "its ruling edited by another account",
            five(45, true),
            vec![gq_edited(
                500,
                Some("owner"),
                "x",
                Some("t"),
                &[("e1", Some("bot"))],
            )],
        ),
    ];
    for (name, later, comments) in rows {
        let mut w = world(&["02", "05"]);
        w.cfg.sessions.max_sessions = 3;
        let mut gh = FakeGh::new();
        gh.on_comments(
            &format!("{}#0", first_page(45)),
            Ok(comments_answer(
                vec![gq_comment(500, Some("owner"), "later ruling")],
                vec![],
            )),
        );
        gh.on_comments(
            &format!("{}#1", first_page(45)),
            Ok(comments_answer(comments, vec![])),
        );
        gh.on_comments(&first_page(60), Ok(comments_answer(vec![], vec![])));
        issues(&mut gh, &w.cfg, vec![vec![five(45, true)], vec![later]]);
        let starter = FakeStarter::new();
        starter.push_session(exited(1), &[]);
        starter.push_session(exited(1), &[]);
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::CommentsChanged, "{name}");
        assert!(detail.contains("area 05"), "{name}: {detail}");
        assert_eq!(starter.calls(), [("m39".into(), "02".into())], "{name}");
    }
}

/// The known limit (decision 7), pinned so a change shows: an issue made, ruled on and
/// replaced within one session is never recorded, so it stops nothing.
#[test]
fn an_issue_swapped_within_one_session_is_not_seen() {
    let mut w = world(&["02", "05"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    let five = json!({"number": 60, "title": "M39 build, area 05: swapped", "labels": [{"name": "m39-area"}], "state": "open"});
    gh.on_comments(&first_page(60), Ok(comments_answer(vec![], vec![])));
    issues(&mut gh, &w.cfg, vec![vec![], vec![five]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(1), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
}

/// One issue per area (decision 17): a second matching issue, higher or lower, open or closed,
/// stops the run at the first look (`issue_ambiguous`), naming the numbers and who created each,
/// whoever files the issues (0.3.0, #64).
#[test]
fn one_issue_per_area() {
    for (name, first, second) in [
        ("higher", issue_v(47, true), issue_v(52, true)),
        ("lower", issue_v(30, true), issue_v(47, true)),
        ("closed", issue_v(47, true), issue_v(52, false)),
    ] {
        for issues_by in [Author::Session, Author::Owner] {
            let mut w = world(&["07"]);
            w.cfg.areas.issues_by = issues_by;
            let mut gh = FakeGh::new();
            let named = format!(
                "#{} (created by owner), #{} (created by session-bot)",
                first["number"], second["number"]
            );
            let list = vec![
                by(first.clone(), "owner"),
                by(second.clone(), "session-bot"),
            ];
            issues(&mut gh, &w.cfg, vec![list]);
            let starter = FakeStarter::new();
            let got = run_keep(&w, &gh, &starter, &Parts::good());
            assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
            let (reason, detail) = owner_event(&w);
            assert_eq!(reason, OwnerReason::IssueAmbiguous, "{name}");
            assert!(
                detail.contains("retitle all but one, or take the area label off")
                    && !detail.contains("close")
                    && detail.contains(&named),
                "{name}: {detail}"
            );
            assert!(starter.calls().is_empty(), "{name}");
        }
    }
}

/// A comment posted between the gate's read and the merge is reported, by id, in the notified
/// `rulings_after_merge`.
#[test]
fn ruling_after_merge() {
    let w = world(&["07"]);
    let mut record = Record::default();
    record.areas.insert(
        "07".into(),
        AreaRecord {
            issue: Some(47),
            comments: vec![Known {
                id: RULING,
                body: "Use the second design.".into(),
                last_edited_at: None,
                edits: vec![],
                read: true,
            }],
            accepted_deletions: vec![],
        },
    );
    record.save(&w.paths).unwrap();
    let mut gh = FakeGh::new();
    let key = format!("{}#0", first_page(47));
    // The start look, the pass's look, the gate; then the look after the merge.
    for _ in 0..3 {
        gh.on_comments(&key, Ok(comments_answer(vec![ruling()], vec![])));
    }
    gh.on_comments(
        &key,
        Ok(comments_answer(
            vec![ruling(), gq_comment(102, Some("owner"), "Wait!")],
            vec![],
        )),
    );
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let parts = Parts::good();
    let got = run_keep(&w, &gh, &FakeStarter::new(), &parts);
    assert_eq!(got, end(0, RunEndReason::Built));
    let after: Vec<_> = events(&w)
        .into_iter()
        .filter_map(|e| match e.event {
            Event::RulingsAfterMerge { area, ids, .. } => Some((area, ids)),
            _ => None,
        })
        .collect();
    assert_eq!(after, [("07".to_string(), vec![102])]);
    let notes = parts.notifier.sent.lock().unwrap().clone();
    assert!(notes.iter().any(|(_, m)| m.contains("102")), "{notes:?}");
}

/// The retry after an unreachable socket looks again and saves the new snapshot: a ruling
/// posted between the two calls must be in the receipt too.
#[test]
fn the_retry_takes_a_new_snapshot() {
    for (ids, merges) in [("101", false), ("101,150", true)] {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 1;
        let mut gh = ruled(&w);
        let later = gq_comment(150, Some("owner"), "Also this.");
        comments_at(&mut gh, 1, vec![ruling(), later.clone()], vec![]);
        comments_at(
            &mut gh,
            2,
            vec![ruling(), later, receipt(200, HEAD, ids)],
            vec![],
        );
        let starter = FakeStarter::new();
        starter.push_session_err("cannot connect to the session socket");
        starter.push_session(exited(0), &[]);
        run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(merged(&gh.calls()), merges, "receipt naming {ids}");
    }
}

/// The after-session table's rows for a session call that failed: two unreachable sockets, or a
/// failure after connecting. The look runs after it, nothing is marked read (though a valid
/// receipt is there), the step's file is cleared, and a restart marks nothing either.
#[test]
fn failed_connections_mark_nothing() {
    for (name, twice) in [("two NotConnected", true), ("AfterConnect", false)] {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 1;
        let mut gh = ruled(&w);
        comments_at(
            &mut gh,
            1,
            vec![ruling(), receipt(200, HEAD, "101")],
            vec![],
        );
        let starter = FakeStarter::new();
        if twice {
            starter.push_session_err("cannot connect");
            starter.push_session_err("cannot connect");
        } else {
            starter.push_session_err_after("connection reset");
        }
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        assert_eq!(owner_event(&w).0, OwnerReason::Config, "{name}");
        // The stop was decided: it is emitted at once, and the step after the session is left
        // owed for the next run (0.2.0, Task 15, review I1): no login check.
        assert_eq!(starter.doctor_watched_count(), 0, "{name}");
        assert!(
            w.paths.after_session().exists(),
            "{name}: the step is not owed"
        );
        let read: Vec<bool> = Record::load(&w.paths)
            .unwrap()
            .area("07")
            .comments
            .iter()
            .map(|k| k.read)
            .collect();
        assert_eq!(read, [false], "{name}");
        // A restart: the receipt is there, but marks nothing, and nothing merges.
        let mut gh2 = ruled(&w);
        comments_at(
            &mut gh2,
            0,
            vec![ruling(), receipt(200, HEAD, "101")],
            vec![],
        );
        let next = FakeStarter::new();
        run_keep(&w, &gh2, &next, &Parts::good());
        assert!(!merged(&gh2.calls()), "{name}: merged after a restart");
        // The restart made the step first: the login check, then the look, marking nothing.
        assert!(next.doctor_watched_count() >= 1, "{name}");
        assert!(!w.paths.after_session().exists(), "{name}");
        assert!(!ruling_read(&w), "{name}");
    }
}

/// A dead session socket (I1): the session and the doctor request both cannot reach it. The stop
/// already decided (`config`, the socket unreachable twice) is emitted at once, with its own
/// reason: no login check holds it, no `session_login`, no wait; the step is left owed. And a
/// stop for an accept request the driver did not give is emitted at once too, never held by
/// GitHub being down.
#[test]
fn a_decided_stop_is_not_held_by_the_login_check() {
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect to the session socket: refused");
    starter.push_session_err("cannot connect to the session socket: refused");
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("could not be reached, twice"), "{detail}");
    assert_eq!(w.clock.sleeps(), [MINUTE], "only the retry's minute");
    assert!(waits(&w).is_empty());
    assert_eq!(starter.doctor_watched_count(), 0);
    assert!(w.paths.after_session().exists());
    // The next run, the socket still dead: the step's login check cannot be told, three times,
    // and stops (`session_login`), never marking.
    let next = FakeStarter::new();
    next.push_doctor_run(DoctorRun {
        accepted: None,
        result: Err(DoctorFailure::Failed("cannot connect".into())),
        unjournaled: None,
    });
    next.push_doctor_run(DoctorRun {
        accepted: None,
        result: Err(DoctorFailure::Failed("cannot connect".into())),
        unjournaled: None,
    });
    next.push_doctor_run(DoctorRun {
        accepted: None,
        result: Err(DoctorFailure::Failed("cannot connect".into())),
        unjournaled: None,
    });
    let w2_got = run_keep(&w, &gh, &next, &Parts::good());
    assert_eq!(w2_got, end(3, RunEndReason::Owner));
    assert!(next.calls().is_empty());
    assert!(!ruling_read(&w));

    // An `accepted` line for a request the driver did not give, with GitHub down: stopped at
    // once, as `config`, with no wait.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, "~/.claude/settings.json"),
            unjournaled: None,
        },
        &[],
    );
    starter.push_doctor_run(login_answer(&[("gh login", "unreachable")]));
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(
        detail.contains("for an accept request the driver did not give"),
        "{detail}"
    );
    assert!(waits(&w).is_empty());
    assert_eq!(starter.doctor_watched_count(), 0);
    assert!(w.paths.after_session().exists());
}

/// A stop found in one area wins over everything else in that look: the owner's own edit in
/// another area is neither saved nor notified (`comments_updated`), and the record is unchanged.
#[test]
fn a_stop_wins() {
    let w = world(&["02", "05"]);
    let known = |id: u64, body: &str| Known {
        id,
        body: body.into(),
        last_edited_at: None,
        edits: vec![],
        read: true,
    };
    let mut record = Record::default();
    for (area, issue, id) in [("02", 42, 201), ("05", 45, 501)] {
        record.areas.insert(
            area.into(),
            AreaRecord {
                issue: Some(issue),
                comments: vec![known(id, "ruling")],
                accepted_deletions: vec![],
            },
        );
    }
    record.save(&w.paths).unwrap();
    let before = std::fs::read(w.paths.comments()).unwrap();
    let mut gh = FakeGh::new();
    gh.on_comments(
        &first_page(42),
        Ok(comments_answer(
            vec![gq_edited(
                201,
                Some("owner"),
                "my edit",
                Some("t"),
                &[("e1", Some("owner"))],
            )],
            vec![],
        )),
    );
    gh.on_comments(
        &first_page(45),
        Ok(comments_answer(
            vec![gq_edited(
                501,
                Some("owner"),
                "forged",
                Some("t"),
                &[("e2", Some("bot"))],
            )],
            vec![],
        )),
    );
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![issue(&w.cfg, "02", &[]), issue(&w.cfg, "05", &[])]],
    );
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::CommentsChanged);
    assert!(
        detail.contains("area 05") && !detail.contains("area 02"),
        "{detail}"
    );
    assert!(
        !names(&w).contains(&"comments_updated".to_string()),
        "{:?}",
        names(&w)
    );
    assert_eq!(std::fs::read(w.paths.comments()).unwrap(), before);
    assert!(starter.calls().is_empty());
}

// ---- 0.2.0, Task 16: the owner's unread rulings are handed to the session ----

/// The texts of a call's rulings, by id.
fn sent(r: &[Ruling]) -> Vec<(u64, String)> {
    r.iter().map(|r| (r.id, r.text.clone())).collect()
}

/// Area 07 with the owner's comments `comments` (and the record `record`, when given): what the
/// first session call was given.
/// With no unread ruling the gate would merge before any session, so the area's issue is
/// first missing then (as in `no_unread_ruling_needs_no_receipt`).
fn first_rulings(comments: Vec<Value>, record: Option<Record>) -> (Vec<Ruling>, World) {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let unread = comments.iter().any(|c| c["author"]["login"] == "owner");
    if let Some(r) = record {
        r.save(&w.paths).unwrap();
    }
    let mut gh = FakeGh::new();
    let first = if unread {
        comments_at(&mut gh, 0, comments, vec![]);
        vec![vec![issue(&w.cfg, "07", &[])]]
    } else {
        gh.on_comments(&first_page(47), Ok(comments_answer(comments, vec![])));
        vec![vec![], vec![issue(&w.cfg, "07", &[])]]
    };
    issues(&mut gh, &w.cfg, first);
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    branch_head(&mut gh, Some(HEAD));
    let starter = FakeStarter::new();
    starter.push_session(exited(1), &[]);
    run_keep(&w, &gh, &starter, &Parts::good());
    let all = starter.rulings();
    assert!(!all.is_empty(), "no session call");
    (all[0].clone(), w)
}

/// One recorded comment of the owner's on area 07's issue, read or not.
fn recorded(id: u64, body: &str, read: bool) -> Record {
    let mut record = Record::default();
    record.areas.insert(
        "07".into(),
        AreaRecord {
            issue: Some(47),
            comments: vec![Known {
                id,
                body: body.into(),
                last_edited_at: None,
                edits: vec![],
                read,
            }],
            accepted_deletions: vec![],
        },
    );
    record
}

/// The session gets the owner's unread rulings only, by rising id, each with its text as
/// recorded: none (no request change), one, several (a read one left out, another account's
/// comment never sent), one the owner edited since it was read (its new text), and one of
/// spaces only, which is sent too.
#[test]
fn the_session_gets_unread_rulings_only() {
    let (none, _) = first_rulings(vec![gq_comment(5, Some("bot"), "hi")], None);
    assert!(none.is_empty(), "{none:?}");

    let (one, _) = first_rulings(vec![ruling()], None);
    assert_eq!(sent(&one), [(RULING, "Use the second design.".to_string())]);

    let (several, _) = first_rulings(
        vec![
            gq_comment(90, Some("owner"), "Already read."),
            ruling(),
            gq_comment(120, Some("bot"), "Not the owner's."),
            gq_comment(150, Some("owner"), "Also this.\nWith \"quotes\", é."),
        ],
        Some(recorded(90, "Already read.", true)),
    );
    assert_eq!(
        sent(&several),
        [
            (RULING, "Use the second design.".to_string()),
            (150, "Also this.\nWith \"quotes\", é.".to_string())
        ]
    );

    let edited = gq_edited(
        RULING,
        Some("owner"),
        "Use the third design.",
        Some("2026-11-23T13:00:00Z"),
        &[("e1", Some("owner"))],
    );
    let (after_edit, _) = first_rulings(
        vec![edited],
        Some(recorded(RULING, "Use the second design.", true)),
    );
    assert_eq!(
        sent(&after_edit),
        [(RULING, "Use the third design.".to_string())]
    );

    let (blank, _) = first_rulings(vec![gq_comment(RULING, Some("owner"), "   ")], None);
    assert_eq!(sent(&blank), [(RULING, "   ".to_string())]);
}

/// A ruling of spaces only must be named in the receipt like any other: a receipt without it
/// marks nothing, and the gate holds the PR.
#[test]
fn a_blank_ruling_must_be_in_the_receipt() {
    for (ids, merges) in [("", false), ("101", true)] {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 1;
        let blank = gq_comment(RULING, Some("owner"), "  \n ");
        let mut gh = FakeGh::new();
        comments_at(&mut gh, 0, vec![blank.clone()], vec![]);
        let receipts = if ids.is_empty() {
            vec![blank]
        } else {
            vec![blank, receipt(200, HEAD, ids)]
        };
        comments_at(&mut gh, 1, receipts, vec![]);
        issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        branch_head(&mut gh, Some(HEAD));
        let starter = FakeStarter::new();
        starter.push_session(exited(0), &[]);
        run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(sent(&starter.rulings()[0]).len(), 1);
        assert_eq!(merged(&gh.calls()), merges, "receipt naming {ids:?}");
    }
}

/// Rulings whose JSON body would be over 131072 bytes: nothing is cut, the run stops for the
/// owner (`request_too_long`) before a session is counted or its snapshot saved, naming the ids
/// and the size but never the text. One byte under the limit is sent whole.
#[test]
fn too_long_stops_before_counting() {
    // `{"rulings":[{"id":101,"text":"…"}]}` is 34 bytes around the text.
    let fits = "x".repeat(MAX_BODY - 34);
    let (got, _) = first_rulings(vec![gq_comment(RULING, Some("owner"), &fits)], None);
    let got = serde_json::to_vec(&json!({ "rulings": got })).unwrap();
    assert_eq!(got.len(), MAX_BODY);

    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let long = format!("SECRET-RULING-{}", "y".repeat(MAX_BODY));
    let mut gh = FakeGh::new();
    comments_at(
        &mut gh,
        0,
        vec![gq_comment(RULING, Some("owner"), &long)],
        vec![],
    );
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let got = run_keep(&w, &gh, &starter, &parts);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::RequestTooLong);
    assert!(
        detail.contains("101") && detail.contains("131072"),
        "{detail}"
    );
    assert!(starter.calls().is_empty(), "no session");
    assert_eq!(used(&w, "07"), 0, "not counted");
    assert!(!w.paths.after_session().exists(), "no snapshot saved");
    let log = std::fs::read_to_string(w.paths.driver_log()).unwrap();
    assert!(
        !log.contains("SECRET-RULING"),
        "the text is in the event log"
    );
    for (_, m) in parts.notifier.sent.lock().unwrap().iter() {
        assert!(!m.contains("SECRET-RULING"), "the text is in a notice: {m}");
    }
}

/// The one retry after an unreachable socket sends the rulings of its own look, never the old
/// snapshot's (B7): a ruling posted between the two calls goes with the second.
#[test]
fn retry_looks_again() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = ruled(&w);
    let later = gq_comment(150, Some("owner"), "Also this.");
    comments_at(&mut gh, 1, vec![ruling(), later], vec![]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect to the session socket");
    starter.push_session(exited(1), &[]);
    run_keep(&w, &gh, &starter, &Parts::good());
    let calls = starter.rulings();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        sent(&calls[0]),
        [(RULING, "Use the second design.".to_string())]
    );
    assert_eq!(
        sent(&calls[1]),
        [
            (RULING, "Use the second design.".to_string()),
            (150, "Also this.".to_string())
        ]
    );
}

/// The retry's look finds rulings too long: the run stops for the owner, with no second call.
#[test]
fn retry_too_long_stops() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = ruled(&w);
    let long = gq_comment(150, Some("owner"), &"z".repeat(MAX_BODY));
    comments_at(&mut gh, 1, vec![ruling(), long], vec![]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect to the session socket");
    starter.push_session(exited(0), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::RequestTooLong);
    assert_eq!(starter.rulings().len(), 1, "no second call");
}

/// `session_started` gives the request's size and the send buffer only when rulings go with
/// it; the rulings' text is never in an event or a notice.
#[test]
fn session_started_sizes_and_no_text() {
    let started = |w: &World| {
        events(w)
            .iter()
            .find_map(|e| match &e.event {
                Event::SessionStarted {
                    request_bytes,
                    send_buffer,
                    ..
                } => Some((*request_bytes, *send_buffer)),
                _ => None,
            })
            .unwrap()
    };
    let (_, w) = first_rulings(vec![gq_comment(5, Some("bot"), "hi")], None);
    assert_eq!(started(&w), (None, None));
    let text = "MARKER-7731: do it \"this\" way.\nsession m39 07\nfactoryctl: exit 0";
    let (sent_now, w) = first_rulings(vec![gq_comment(RULING, Some("owner"), text)], None);
    let body = Body {
        plan: None,
        rulings: sent_now,
    };
    let request = factoryctl::session::session_request("m39", "07", &body).unwrap();
    assert_eq!(started(&w), (Some(request.len() as u64), Some(393216)));
    let log = std::fs::read_to_string(w.paths.driver_log()).unwrap();
    assert!(!log.contains("MARKER-7731"), "the text is in the event log");
}

// ---- failed sessions: limits, outages and sign-in failures (0.2.0, Task 11) ----

use factoryctl::events::WaitWhy;
use factoryctl::session::{AccountError, DoctorFailure};

/// The message text every made-up failure carries: it must never reach an event or a notice.
const LOG_TEXT: &str = "SECRET-LOG-TEXT usage limit please log in";

/// A starter whose sessions take time (scripted per call: on both clocks, and a jump of the wall
/// clock alone), recording `sessions.toml`'s `used` during each call, and doing `on_call`'s
/// actions to the state folder during the given calls (from 1).
struct Timed<'a> {
    inner: FakeStarter,
    clock: &'a FakeClock,
    paths: &'a StatePaths,
    took: RefCell<VecDeque<(Duration, i64)>>,
    on_call: Vec<(usize, StateAction)>,
    calls: Cell<usize>,
    used_during: RefCell<Vec<u32>>,
}

impl<'a> Timed<'a> {
    fn new(w: &'a World) -> Self {
        Timed {
            inner: FakeStarter::new(),
            clock: &w.clock,
            paths: &w.paths,
            took: RefCell::new(VecDeque::new()),
            on_call: Vec::new(),
            calls: Cell::new(0),
            used_during: RefCell::new(Vec::new()),
        }
    }
    /// The next session takes `secs` and writes `lines`, then exits `code`.
    fn push(&self, secs: u64, code: i32, lines: &[String]) {
        self.push_jump(secs, 0, code, lines);
    }
    /// As `push`, the wall clock also jumping `jump` seconds during it.
    fn push_jump(&self, secs: u64, jump: i64, code: i32, lines: &[String]) {
        self.took
            .borrow_mut()
            .push_back((Duration::from_secs(secs), jump));
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.inner.push_session(exited(code), &lines);
    }
}

impl SessionStarter for Timed<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        self.calls.set(self.calls.get() + 1);
        self.used_during
            .borrow_mut()
            .push(Counts::load(self.paths).unwrap().used(area));
        for (at, f) in &self.on_call {
            if *at == self.calls.get() {
                f(self.paths);
            }
        }
        let (took, jump) = self
            .took
            .borrow_mut()
            .pop_front()
            .unwrap_or((Duration::ZERO, 0));
        self.clock.advance(took);
        self.clock.jump(jump);
        self.inner.session(build, area, body, log, watch, now)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> DoctorRun {
        self.inner.doctor_watched(build, watch, now)
    }
}

/// One turn of work: an `assistant` object without an `error`.
fn work_line() -> String {
    r#"{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"true"}}]}}"#.to_string()
}

/// A subagent's turn of work.
fn subagent_work_line() -> String {
    r#"{"type":"assistant","parent_tool_use_id":"t1","message":{"content":[{"type":"text","text":"x"}]}}"#.to_string()
}

/// A session's log that ends on `error`, after `event` (a `rate_limit_info`) when given, after a
/// turn of work when `work`. The result's `duration_ms` says a day: it is never read.
fn failing(work: bool, event: Option<String>, error: &str) -> Vec<String> {
    let mut lines = vec![
        "factoryctl: ready".to_string(),
        r#"{"type":"system","subtype":"init","session_id":"s"}"#.to_string(),
    ];
    if work {
        lines.push(work_line());
    }
    if let Some(info) = event {
        lines.push(format!(
            r#"{{"type":"rate_limit_event","rate_limit_info":{info}}}"#
        ));
    }
    lines.push(format!(
        r#"{{"type":"assistant","parent_tool_use_id":null,"error":"{error}","message":{{"content":[{{"type":"text","text":"API Error: {LOG_TEXT}"}}]}}}}"#
    ));
    lines.push(format!(
        r#"{{"type":"result","subtype":"success","is_error":true,"terminal_reason":"api_error","duration_ms":86400000,"result":"{LOG_TEXT}"}}"#
    ));
    lines
}

/// A plan limit's event, resetting at `reset` when given.
fn limit_info(reset: Option<i64>) -> String {
    match reset {
        Some(t) => format!(
            r#"{{"status":"rejected","resetsAt":{t},"rateLimitType":"seven_day","overageStatus":"rejected","isUsingOverage":false}}"#
        ),
        None => r#"{"status":"rejected","rateLimitType":"five_hour","overageStatus":"rejected","isUsingOverage":false}"#.to_string(),
    }
}

fn limit(work: bool, reset: Option<i64>) -> Vec<String> {
    failing(work, Some(limit_info(reset)), "rate_limit")
}

/// Each outage the stand-in showed, by its log: 500, 529, servers busy, refused, no DNS.
fn outage(i: usize) -> Vec<String> {
    match i % 5 {
        2 => failing(
            false,
            Some(r#"{"status":"rejected","isUsingOverage":false}"#.to_string()),
            "rate_limit",
        ),
        _ => failing(false, None, "server_error"),
    }
}

/// A session that worked and finished.
fn worked() -> Vec<String> {
    vec![work_line()]
}

/// A failure the log names nothing of.
fn plain_failure(work: bool) -> Vec<String> {
    if work { vec![work_line()] } else { vec![] }
}

/// A `session_wait_started`: session, why, counted, kind, until, minutes left.
type WaitSeen = (u32, WaitWhy, bool, Option<String>, Option<String>, u64);

fn waits(w: &World) -> Vec<WaitSeen> {
    events(w)
        .iter()
        .filter_map(|e| match &e.event {
            Event::SessionWaitStarted {
                session,
                why,
                counted,
                kind,
                until,
                left_minutes,
                ..
            } => Some((
                *session,
                why.clone(),
                *counted,
                kind.clone(),
                until.clone(),
                *left_minutes,
            )),
            _ => None,
        })
        .collect()
}

fn waited(w: &World, area: &str) -> u32 {
    Counts::load(&w.paths).unwrap().waited_minutes(area)
}

fn slept(w: &World) -> Duration {
    w.clock.sleeps().iter().sum()
}

/// No issue for the first `failing` session calls, then the area's issue and a PR the gate
/// merges: the session after them works.
fn merges_after(gh: &mut FakeGh, cfg: &BuildConfig, failing: usize) {
    let mut stages: Vec<Vec<Value>> = (0..failing + 1).map(|_| vec![]).collect();
    stages.push(vec![issue(cfg, "07", &[])]);
    issues(gh, cfg, stages);
    gate_passes(gh, cfg, "07", vec![merged_ok()]);
}

fn never_built(gh: &mut FakeGh, cfg: &BuildConfig) {
    issues(gh, cfg, vec![vec![]]);
}

/// The 2026-12-01 night: a 54-minute session ends on a limit that resets in 11 hours. One wait,
/// until 2 minutes after the reset, charged to the area's cap; then session 2. Session 1 did
/// work, so it counts, and the wait did not use a session.
#[test]
fn limit_night() {
    let w = world(&["07"]);
    let t0 = w.clock.now().unix_timestamp();
    let reset = t0 + 54 * 60 + 11 * 3600;
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(54 * 60, 1, &limit(true, Some(reset)));
    starter.push(600, 0, &worked());
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls.get(), 2);
    // Each session is counted before it starts: one used before session 2.
    assert_eq!(*starter.used_during.borrow(), [1, 2]);
    assert_eq!(used(&w, "07"), 2);
    assert_eq!(slept(&w), Duration::from_secs((11 * 60 + 2) * 60));
    assert_eq!(waited(&w, "07"), 11 * 60 + 2);
    let until = OffsetDateTime::from_unix_timestamp(reset + 120).unwrap();
    assert_eq!(
        waits(&w),
        [(
            1,
            WaitWhy::UsageLimit,
            true,
            Some("seven_day".to_string()),
            Some(factoryctl::events::rfc3339(until)),
            192 * 60 - 60
        )]
    );
    let names = names(&w);
    assert_eq!(
        names.iter().filter(|n| *n == "session_wait_ended").count(),
        1
    );
    // The reason word of the session that ended on the limit.
    assert!(events(&w).iter().any(|e| matches!(
        &e.event,
        Event::SessionEnded {
            session: 1,
            reason: SessionEndReason::UsageLimit,
            ..
        }
    )));
    // driver.json shows no wait once it is over.
    let status = DriverStatus::read(&w.paths).unwrap().unwrap();
    assert_eq!((status.waiting, status.wait_until), (None, None));
}

/// No reset time, `wait_minutes = 60`: seven short sessions on a limit, none counted, each
/// waited out for an hour; the eighth works. One notice for the seven.
#[test]
fn limit_night_without_a_reset() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 7);
    let starter = Timed::new(&w);
    for _ in 0..7 {
        starter.push(5, 1, &limit(false, None));
    }
    starter.push(600, 0, &worked());
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls.get(), 8);
    // Each counted as it starts, and given back after.
    assert_eq!(*starter.used_during.borrow(), [1; 8]);
    assert_eq!(used(&w, "07"), 1);
    assert_eq!(waited(&w, "07"), 7 * 60);
    assert_eq!(slept(&w), 7 * HOUR);
    let ws = waits(&w);
    assert_eq!(ws.len(), 7);
    assert!(ws.iter().all(|w| w.1 == WaitWhy::UsageLimit && !w.2));
    let notices = parts.notifier.sent.lock().unwrap().clone();
    let wait_notices: Vec<_> = notices
        .iter()
        .filter(|(_, m)| m.contains("waiting"))
        .collect();
    assert_eq!(wait_notices.len(), 1, "{notices:?}");
}

/// Outages for 6 hours, each session failing after 200 s (500, 529, servers busy, refused, no
/// DNS): none counted, one notice, and the next session works.
#[test]
fn outage_night() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    // 200 s and a wait of an hour each: six outages fill six hours.
    merges_after(&mut gh, &w.cfg, 6);
    let starter = Timed::new(&w);
    for i in 0..6 {
        starter.push(200, 1, &outage(i));
    }
    starter.push(600, 0, &worked());
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(used(&w, "07"), 1);
    assert_eq!(starter.calls.get(), 7);
    let ws = waits(&w);
    assert_eq!(ws.len(), 6);
    assert!(ws.iter().all(|w| w.1 == WaitWhy::Service && !w.2));
    let notices = parts.notifier.sent.lock().unwrap().clone();
    assert_eq!(
        notices
            .iter()
            .filter(|(_, m)| m.contains("ended on service"))
            .count(),
        1
    );
    assert!(events(&w).iter().any(|e| matches!(
        &e.event,
        Event::SessionEnded {
            reason: SessionEndReason::Service,
            ..
        }
    )));
}

/// With `max_sessions = 1`, whether a failed session was counted shows in the calls: counted, no
/// second session starts (exit 4); given back, a second one runs (it finishes, and the run ends
/// at the limit after it).
fn counted_row(lines: Vec<String>, secs: u64, jump: i64) -> (bool, World) {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push_jump(secs, jump, 1, &lines);
    starter.push(10, 0, &worked());
    let got = run(&w, gh, &starter, &Parts::good(), None);
    let counted = match starter.calls.get() {
        1 => true,
        2 => false,
        n => panic!("{n} calls"),
    };
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(used(&w, "07"), 1);
    (counted, w)
}

/// Each kind of end with one turn of work counts, however short, a subagent's turn included;
/// each 3-minute limit is tested a second under it and on it; a `Service` session with no work
/// is not counted however long; the log's `duration_ms` is never read; a wall clock that jumps
/// either way changes nothing.
#[test]
fn work_counts() {
    let auth = || failing(false, None, "authentication_failed");
    let auth_worked = || failing(true, None, "authentication_failed");
    let mut sub = limit(false, None);
    sub.insert(2, subagent_work_line());
    let rows: Vec<(&str, Vec<String>, u64, i64, bool)> = vec![
        ("limit with work, 5 s", limit(true, None), 5, 0, true),
        ("limit with a subagent's work", sub, 5, 0, true),
        (
            "outage with work",
            failing(true, None, "server_error"),
            5,
            0,
            true,
        ),
        ("sign-in failure with work", auth_worked(), 5, 0, true),
        ("limit, 179 s", limit(false, None), 179, 0, false),
        ("limit, 180 s", limit(false, None), 180, 0, true),
        ("sign-in failure, 179 s", auth(), 179, 0, false),
        ("sign-in failure, 180 s", auth(), 180, 0, true),
        ("outage, 2 hours, no work", outage(0), 7200, 0, false),
        (
            "limit, the wall clock back 5 hours",
            limit(false, None),
            60,
            -5 * 3600,
            false,
        ),
        (
            "limit, the wall clock on 5 hours",
            limit(false, None),
            60,
            5 * 3600,
            false,
        ),
        (
            "limit, 200 s, the wall clock back",
            limit(false, None),
            200,
            -3600,
            true,
        ),
    ];
    for (name, lines, secs, jump, want) in rows {
        let (counted, _) = counted_row(lines, secs, jump);
        assert_eq!(counted, want, "row {name}");
    }
}

/// Two sign-in failures in a row: one notice and a wait, one more try, then exit 3
/// (`claude_account`) with the advice; no session used.
#[test]
fn login_lost() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(3, 1, &failing(false, None, "authentication_failed"));
    starter.push(3, 1, &failing(false, None, "authentication_failed"));
    // The login check after each session passes (0.2.0, Task 15); then the stop's own doctor.
    starter.inner.push_doctor_run(common::fixture_rows_pass());
    starter.inner.push_doctor_run(common::fixture_rows_pass());
    starter.inner.push_doctor(Ok((
        vec![
            "✓ gh login".into(),
            "✗ claude login [failed]: fix it".into(),
        ],
        1,
    )));
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(starter.calls.get(), 2);
    assert_eq!(used(&w, "07"), 0);
    let ws = waits(&w);
    assert_eq!(ws.len(), 1);
    assert_eq!((ws[0].1.clone(), ws[0].2), (WaitWhy::Account, false));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::ClaudeAccount);
    assert!(
        detail.contains("authentication_failed twice in a row"),
        "{detail}"
    );
    assert!(detail.contains("claude setup-token"), "{detail}");
    assert!(detail.contains("claude-token"), "{detail}");
    assert!(detail.contains("failed: claude login"), "{detail}");
    // Both slices charged: the wait's, and the second's.
    assert_eq!(waited(&w, "07"), 120);
    assert_eq!(starter.inner.doctor_watched_count(), 3);
}

/// One sign-in failure, then a session that works: the run goes on. After an hour of work it
/// is counted, and the next one still stops the run.
#[test]
fn login_lost_once_goes_on() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(3, 1, &failing(false, None, "authentication_failed"));
    starter.push(600, 0, &worked());
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(used(&w, "07"), 1);

    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(3600, 1, &failing(true, None, "authentication_failed"));
    starter.push(3, 1, &failing(false, None, "authentication_failed"));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::ClaudeAccount);
    assert_eq!(used(&w, "07"), 1, "the hour of work is counted");
    assert!(waits(&w)[0].2, "counted");
}

/// A new token saved during the wait is the next try's: the driver keeps nothing of the login
/// (each session's service loads the credential), so the try after the wait is a new session.
#[test]
fn login_replaced() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(3, 1, &failing(false, None, "authentication_failed"));
    starter.push(600, 0, &worked());
    let replaced = std::rc::Rc::new(Cell::new(false));
    let r = replaced.clone();
    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || r.set(true)));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(replaced.get(), "the wait came before the next try");
    assert_eq!(starter.calls.get(), 2);
}

/// Every other account error stops at once (exit 3) with its own advice; a short one is not
/// counted, and is charged a slice.
#[test]
fn account_errors_stop() {
    let credits = failing(
        false,
        Some(
            r#"{"status":"rejected","rateLimitType":"seven_day","errorCode":"credits_required"}"#
                .to_string(),
        ),
        "rate_limit",
    );
    let rows: Vec<(&str, Vec<String>, &str)> = vec![
        (
            "oauth_org_not_allowed",
            failing(false, None, "oauth_org_not_allowed"),
            "the Claude account",
        ),
        (
            "account_on_hold",
            failing(false, None, "account_on_hold"),
            "the Claude account",
        ),
        (
            "billing_error",
            failing(false, None, "billing_error"),
            "billing or credits",
        ),
        ("credits_required", credits, "billing or credits"),
        (
            "model_not_found",
            failing(false, None, "model_not_found"),
            "sessions.claude_args",
        ),
        (
            "cloud_credential_error",
            failing(false, None, "cloud_credential_error"),
            "cloud provider",
        ),
    ];
    for (name, lines, advice) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        never_built(&mut gh, &w.cfg);
        let starter = Timed::new(&w);
        starter.push(2, 1, &lines);
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(3, RunEndReason::Owner), "row {name}");
        assert_eq!(starter.calls.get(), 1, "row {name}");
        assert_eq!(used(&w, "07"), 0, "row {name}");
        assert_eq!(waited(&w, "07"), 60, "row {name}");
        assert!(w.clock.sleeps().is_empty(), "row {name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::ClaudeAccount, "row {name}");
        assert!(detail.contains(name), "row {name}: {detail}");
        assert!(detail.contains(advice), "row {name}: {detail}");
        assert!(
            detail.contains("it was not counted"),
            "row {name}: {detail}"
        );
        assert!(
            events(&w).iter().any(|e| matches!(
                &e.event,
                Event::SessionEnded {
                    reason: SessionEndReason::Account,
                    ..
                }
            )),
            "row {name}"
        );
    }
    let _ = AccountError::BillingError;
}

/// Three short failures in a row that name nothing: all three counted, then exit 3
/// (`session_failing`), the rest of the sessions kept. A session that worked, or a 4-minute
/// failure, after the second starts the row again.
#[test]
fn quick_failures_stop() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    for _ in 0..3 {
        starter.push(10, 1, &plain_failure(false));
    }
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(used(&w, "07"), 3);
    assert_eq!(owner_event(&w).0, OwnerReason::SessionFailing);
    // wait_minutes after the first two only, and nothing charged to the cap.
    assert_eq!(slept(&w), 2 * HOUR);
    assert_eq!(waited(&w, "07"), 0);

    for (name, third) in [
        ("one that worked", (10, plain_failure(true))),
        ("a 4-minute failure", (240, plain_failure(false))),
    ] {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 5;
        let mut gh = FakeGh::new();
        never_built(&mut gh, &w.cfg);
        let starter = Timed::new(&w);
        starter.push(10, 1, &plain_failure(false));
        starter.push(10, 1, &plain_failure(false));
        starter.push(third.0, 1, &third.1);
        starter.push(10, 1, &plain_failure(false));
        starter.push(10, 1, &plain_failure(false));
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "row {name}");
        assert_eq!(used(&w, "07"), 5, "row {name}");
    }
}

/// Before a stop for the owner, `doctor` is asked once and only the check names this config
/// makes are shown; a pending accept request goes with it and is applied; a failure, a timeout
/// or made-up lines change only the notice.
#[test]
fn the_stop_names_failed_checks() {
    let stop_with = |answer: Option<DoctorRun>, pending: bool| {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        never_built(&mut gh, &w.cfg);
        let starter = Timed::new(&w);
        starter.push(2, 1, &failing(false, None, "billing_error"));
        // The login check after the session passes (0.2.0, Task 15); then the stop's own.
        starter.inner.push_doctor_run(common::fixture_rows_pass());
        if let Some(a) = answer {
            starter.inner.push_doctor_run(a);
        }
        let nonce = if pending {
            "0123456789abcdef0123456789abcdef".to_string()
        } else {
            String::new()
        };
        // The request is written after the session's call spent the one before it: it is
        // pending when the doctor request is sent.
        let pending_at_doctor = PendingAtDoctor {
            inner: &starter,
            paths: &w.paths,
            nonce: nonce.clone(),
        };
        let got = run(&w, gh, &pending_at_doctor, &Parts::good(), None);
        assert_eq!(got, end(3, RunEndReason::Owner));
        assert_eq!(starter.inner.doctor_watched_count(), 2);
        (owner_event(&w).1, w, nonce)
    };
    let lines = vec![
        "✓ claude login".to_string(),
        "✗ signing: check the key".to_string(),
        "✗ made-up check: anything".to_string(),
        "✗ deploy key Consultologist/Consultologist-Blazor: check it".to_string(),
        format!("✗ {LOG_TEXT}"),
    ];
    let (detail, _, _) = stop_with(
        Some(DoctorRun {
            accepted: None,
            result: Ok((lines, 1)),
            unjournaled: None,
        }),
        false,
    );
    assert!(
        detail.contains(
            "checks that failed: signing, deploy key Consultologist/Consultologist-Blazor"
        ),
        "{detail}"
    );
    assert!(!detail.contains("made-up"), "{detail}");
    assert!(!detail.contains("SECRET"), "{detail}");
    let (detail, _, _) = stop_with(
        Some(DoctorRun {
            accepted: None,
            result: Ok((vec!["✓ signing".into()], 0)),
            unjournaled: None,
        }),
        false,
    );
    assert!(detail.contains("all passed"), "{detail}");
    let (detail, _, _) = stop_with(
        Some(DoctorRun {
            accepted: None,
            result: Ok((vec!["✗ invented: x".into()], 1)),
            unjournaled: None,
        }),
        false,
    );
    assert!(detail.contains("on no check this config names"), "{detail}");
    let (detail, _, _) = stop_with(
        Some(DoctorRun {
            accepted: None,
            result: Err(DoctorFailure::Failed("no socket".into())),
            unjournaled: None,
        }),
        false,
    );
    assert!(detail.contains("could not be run"), "{detail}");
    let (detail, _, _) = stop_with(
        Some(DoctorRun {
            accepted: None,
            result: Err(DoctorFailure::TimedOut),
            unjournaled: None,
        }),
        false,
    );
    assert!(detail.contains("did not finish in time"), "{detail}");
    // A pending accept request: carried by the doctor request, accepted, and spent as a
    // session start spends it.
    let pending = "0123456789abcdef0123456789abcdef";
    let (detail, w, nonce) = stop_with(
        Some(DoctorRun {
            accepted: Some(Accepted {
                nonce: pending.to_string(),
                paths: "~/.claude/settings.json".into(),
                received: RECEIVED.into(),
            }),
            result: Ok((vec![], 0)),
            unjournaled: None,
        }),
        true,
    );
    assert_eq!(nonce, pending);
    assert!(detail.contains("all passed"), "{detail}");
    assert!(!w.paths.accept_config().exists());
    assert!(events(&w).iter().any(|e| e.event
        == Event::ConfigAccepted {
            paths: "~/.claude/settings.json".into(),
            received: Some(RECEIVED.into()),
        }));
}

/// A starter that writes an accept request (when `nonce` is not empty) just before its doctor
/// request goes.
struct PendingAtDoctor<'a> {
    inner: &'a dyn SessionStarter,
    paths: &'a StatePaths,
    nonce: String,
}

impl SessionStarter for PendingAtDoctor<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        self.inner.session(build, area, body, log, watch, now)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> DoctorRun {
        if !self.nonce.is_empty() {
            std::fs::write(
                self.paths.accept_config(),
                format!("nonce {}\n", self.nonce),
            )
            .unwrap();
        }
        self.inner.doctor_watched(build, watch, now)
    }
}

/// `stop abort`, or a signal, while the doctor request runs: the notice says the check did not
/// finish, and the stop is obeyed.
#[test]
fn stop_during_the_diagnosis() {
    for (i, want) in [
        (Interrupt::Abort, end(0, RunEndReason::StopAbort)),
        (Interrupt::Signal, end(1, RunEndReason::Interrupted)),
    ] {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        never_built(&mut gh, &w.cfg);
        let starter = Timed::new(&w);
        starter.push(2, 1, &failing(false, None, "model_not_found"));
        starter.inner.push_doctor_run(common::fixture_rows_pass());
        starter.inner.push_doctor_run(DoctorRun {
            accepted: None,
            result: Err(DoctorFailure::Interrupted(i)),
            unjournaled: None,
        });
        if i == Interrupt::Abort {
            write_stop(&w.paths, StopMode::Abort).unwrap();
            // The stop file is read only at the top of the loop: make it appear after.
            std::fs::remove_file(w.paths.stop()).unwrap();
        }
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, want, "{i:?}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::ClaudeAccount);
        assert!(detail.contains("did not finish"), "{detail}");
        assert_eq!(used(&w, "07"), 0);
    }
}

/// A session that always fakes a limit, or an outage, or both in turn, in one run and over
/// many, stopped at each point: the sessions not counted and the waiting stay within the cap;
/// then no session starts, and `run_ended` is `wait_used_up` (exit 4) with `used` unchanged. A
/// higher cap lets it go on; `grant sessions` alone does not.
#[test]
fn the_cap_holds_across_runs() {
    for kind in ["limit", "outage", "both"] {
        for stop_after in [None, Some(1usize), Some(3)] {
            let mut w = world(&["07"]);
            w.cfg.sessions.limit_wait_hours = 1;
            w.cfg.sessions.wait_minutes = 0; // the fallback is 15 minutes
            let mut calls = 0;
            let mut runs = 0;
            loop {
                runs += 1;
                assert!(runs < 20, "{kind}: the cap never ended it");
                let mut gh = FakeGh::new();
                never_built(&mut gh, &w.cfg);
                let starter = Timed::new(&w);
                for i in 0..10 {
                    let lines = match (kind, i % 2) {
                        ("limit", _) | ("both", 0) => limit(false, None),
                        _ => outage(0),
                    };
                    starter.push(5, 1, &lines);
                }
                if let Some(n) = stop_after {
                    // `stop abort` during the n-th sleep of this run.
                    let paths = w.paths.clone();
                    let count = std::rc::Rc::new(Cell::new(0usize));
                    let c = count.clone();
                    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
                        c.set(c.get() + 1);
                        if c.get() >= n {
                            write_stop(&paths, StopMode::Abort).unwrap();
                        }
                    }));
                }
                let got = run(&w, gh, &starter, &Parts::good(), None);
                calls += starter.calls.get();
                assert_eq!(used(&w, "07"), 0, "{kind}");
                assert!(waited(&w, "07") <= 60, "{kind}: {}", waited(&w, "07"));
                if got == end(4, RunEndReason::WaitUsedUp) {
                    break;
                }
                assert_eq!(got, end(0, RunEndReason::StopAbort), "{kind}");
            }
            // Each session given back was charged a slice of 15 minutes of the hour.
            assert!(calls <= 4, "{kind} {stop_after:?}: {calls} sessions");
            assert_eq!(waited(&w, "07"), 60, "{kind}");
            match last_event(&w) {
                Event::RunEnded { reason, detail, .. } => {
                    assert_eq!(reason, RunEndReason::WaitUsedUp);
                    assert!(detail.contains("limit_wait_hours"), "{detail}");
                    assert!(
                        detail.contains("factoryctl grant wait m39 07 --hours"),
                        "{detail}"
                    );
                }
                other => panic!("{other:?}"),
            }
            // Another run: no session starts.
            let mut gh = FakeGh::new();
            never_built(&mut gh, &w.cfg);
            let starter = Timed::new(&w);
            let got = run(&w, gh, &starter, &Parts::good(), None);
            assert_eq!(got, end(4, RunEndReason::WaitUsedUp));
            assert_eq!(starter.calls.get(), 0);
            // `grant sessions` alone does not change it.
            Counts::update(&w.paths, |c| {
                c.grant("07", 3);
                Ok::<_, factoryctl::state::StateError>(())
            })
            .unwrap();
            let mut gh = FakeGh::new();
            never_built(&mut gh, &w.cfg);
            let starter = Timed::new(&w);
            assert_eq!(
                run(&w, gh, &starter, &Parts::good(), None),
                end(4, RunEndReason::WaitUsedUp)
            );
            assert_eq!(starter.calls.get(), 0);
            // A higher cap lets it go on.
            w.cfg.sessions.limit_wait_hours = 2;
            let mut gh = FakeGh::new();
            merges_after(&mut gh, &w.cfg, 0);
            let starter = Timed::new(&w);
            starter.push(60, 0, &worked());
            assert_eq!(
                run(&w, gh, &starter, &Parts::good(), None),
                end(0, RunEndReason::Built),
                "{kind}"
            );
        }
    }
}

/// A reset further than what is left: the run stops at once (`wait_used_up`), without waiting,
/// the session given back and charged its slice; the notice names the reset.
#[test]
fn a_reset_past_the_cap_stops_at_once() {
    let mut w = world(&["07"]);
    w.cfg.sessions.limit_wait_hours = 24;
    let reset = w.clock.now().unix_timestamp() + 3 * 24 * 3600;
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, Some(reset)));
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::WaitUsedUp));
    assert!(w.clock.sleeps().is_empty());
    assert_eq!(used(&w, "07"), 0);
    assert_eq!(waited(&w, "07"), 60);
    match last_event(&w) {
        Event::RunEnded { detail, .. } => {
            assert!(detail.contains("resets at"), "{detail}");
            assert!(detail.contains("area 07"), "{detail}");
        }
        other => panic!("{other:?}"),
    }
    let notices = parts.notifier.sent.lock().unwrap().clone();
    assert!(notices.iter().any(|(_, m)| m.contains("wait_used_up")));
}

/// The reset is believed when it is later than now and at most 8 days ahead; the driver waits
/// until 2 minutes after it, in whole minutes rounded up. Otherwise the fallback,
/// `max(wait_minutes, 15)`.
#[test]
fn reset_times() {
    use factoryctl::driver::{fallback_minutes, reset_wait};
    let now = 1_800_000_000;
    assert_eq!(reset_wait(now, None), None);
    assert_eq!(reset_wait(now, Some(now - 1)), None, "past");
    assert_eq!(reset_wait(now, Some(now)), None, "now");
    assert_eq!(reset_wait(now, Some(now + 1)), Some(3));
    assert_eq!(reset_wait(now, Some(now + 600)), Some(12));
    assert_eq!(
        reset_wait(now, Some(now + 8 * 24 * 3600)),
        Some(8 * 24 * 60 + 2),
        "exactly 8 days"
    );
    assert_eq!(reset_wait(now, Some(now + 8 * 24 * 3600 + 1)), None, "more");
    assert_eq!(fallback_minutes(0), 15);
    assert_eq!(fallback_minutes(14), 15);
    assert_eq!(fallback_minutes(60), 60);
    // Through the driver: a reset in the past is the fallback wait, 15 minutes with
    // `wait_minutes = 0`.
    let mut w = world(&["07"]);
    w.cfg.sessions.wait_minutes = 0;
    let past = w.clock.now().unix_timestamp() - 60;
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, Some(past)));
    starter.push(60, 0, &worked());
    assert_eq!(
        run(&w, gh, &starter, &Parts::good(), None),
        end(0, RunEndReason::Built)
    );
    assert_eq!(slept(&w), 15 * MINUTE);
    // Exactly 8 days ahead, with room in the cap: waited out.
    let mut w = world(&["07"]);
    w.cfg.sessions.limit_wait_hours = 720;
    let reset = w.clock.now().unix_timestamp() + 3 + 8 * 24 * 3600;
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, Some(reset)));
    starter.push(60, 0, &worked());
    assert_eq!(
        run(&w, gh, &starter, &Parts::good(), None),
        end(0, RunEndReason::Built)
    );
    assert_eq!(slept(&w), Duration::from_secs((8 * 24 * 60 + 2) * 60));
}

/// Minutes are whole and rounded up: a reset 10 min 30 s away is a wait of 13 minutes, charged
/// as 13.
#[test]
fn minutes_round_up() {
    let w = world(&["07"]);
    let reset = w.clock.now().unix_timestamp() + 3 + 630;
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, Some(reset)));
    starter.push(60, 0, &worked());
    assert_eq!(
        run(&w, gh, &starter, &Parts::good(), None),
        end(0, RunEndReason::Built)
    );
    assert_eq!(waited(&w, "07"), 13);
    assert_eq!(slept(&w), 13 * MINUTE);
}

/// The update that gives a session back fails: nothing is given back, and the run stops for the
/// owner.
#[test]
fn a_failed_refund_stops() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let mut starter = Timed::new(&w);
    starter.on_call.push((1, |p: &StatePaths| {
        std::fs::write(p.counts(), "not = [valid").unwrap();
    }));
    starter.push(3, 1, &limit(false, None));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("nothing was given back"), "{detail}");
    assert!(w.clock.sleeps().is_empty());
}

/// A `grant sessions` and a `grant wait` written while the session runs are kept by the refund.
#[test]
fn a_grant_meanwhile_is_kept() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let mut starter = Timed::new(&w);
    starter.on_call.push((1, |p: &StatePaths| {
        Counts::update(p, |c| {
            c.grant("07", 2);
            c.grant_wait("07", 600);
            Ok::<_, factoryctl::state::StateError>(())
        })
        .unwrap();
    }));
    starter.push(3, 1, &limit(false, None));
    starter.push(60, 0, &worked());
    assert_eq!(
        run(&w, gh, &starter, &Parts::good(), None),
        end(0, RunEndReason::Built)
    );
    let c = Counts::load(&w.paths).unwrap();
    assert_eq!(c.granted("07"), 2);
    assert_eq!(c.wait_granted_minutes("07"), 600);
    assert_eq!(c.used("07"), 1);
    assert_eq!(c.waited_minutes("07"), 60);
}

/// An area at its cap goes on after `grant wait` (the command's change to `sessions.toml`).
#[test]
fn a_grant_of_waiting_lets_it_go_on() {
    let mut w = world(&["07"]);
    w.cfg.sessions.limit_wait_hours = 1;
    Counts::update(&w.paths, |c| {
        c.charge_wait("07", 60);
        Ok::<_, factoryctl::state::StateError>(())
    })
    .unwrap();
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    assert_eq!(
        run(&w, gh, &starter, &Parts::good(), None),
        end(4, RunEndReason::WaitUsedUp)
    );
    assert_eq!(starter.calls.get(), 0);
    Counts::update(&w.paths, |c| {
        c.grant_wait("07", 60);
        Ok::<_, factoryctl::state::StateError>(())
    })
    .unwrap();
    w.cfg.sessions.limit_wait_hours = 1;
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 0);
    let starter = Timed::new(&w);
    starter.push(60, 0, &worked());
    assert_eq!(
        run(&w, gh, &starter, &Parts::good(), None),
        end(0, RunEndReason::Built)
    );
}

/// A wait's notice that cannot be sent is tried again at each slice; when it never went,
/// `session_wait_ended` is notified saying so.
#[test]
fn notice_retried() {
    // Sent at the second try: the end is not notified.
    let w = world(&["07"]);
    let reset = w.clock.now().unix_timestamp() + 3 + 3 * 3600;
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, Some(reset)));
    starter.push(60, 0, &worked());
    let parts = Parts::good();
    let notifier = &parts.notifier;
    let got = {
        // `run_started` is notified first: the next one, the wait's, fails once.
        struct FailSecond<'a>(&'a RecordingNotifier, Mutex<usize>);
        impl Notifier for FailSecond<'_> {
            fn notify(&self, t: &str, m: &str) -> Result<(), String> {
                let mut n = self.1.lock().unwrap();
                *n += 1;
                if *n == 2 {
                    self.0.sent.lock().unwrap().push((t.into(), m.into()));
                    return Err("down".into());
                }
                drop(n);
                self.0.notify(t, m)
            }
        }
        let flaky = FailSecond(notifier, Mutex::new(0));
        run_notified(&w, gh, &starter, &parts, &flaky)
    };
    assert_eq!(got, end(0, RunEndReason::Built));
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert_eq!(
        sent.iter().filter(|(_, m)| m.contains("waiting")).count(),
        2,
        "the wait's notice, tried again at the next slice: {sent:?}"
    );
    assert!(!sent.iter().any(|(_, m)| m.contains("is over")));

    // Never sent: the end says so.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, None));
    starter.push(60, 0, &worked());
    let parts = Parts::good();
    struct DownForWaits<'a>(&'a RecordingNotifier);
    impl Notifier for DownForWaits<'_> {
        fn notify(&self, t: &str, m: &str) -> Result<(), String> {
            if m.contains("waiting") {
                self.0.sent.lock().unwrap().push((t.into(), m.into()));
                return Err("down".into());
            }
            self.0.notify(t, m)
        }
    }
    let got = run_notified(&w, gh, &starter, &parts, &DownForWaits(&parts.notifier));
    assert_eq!(got, end(0, RunEndReason::Built));
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        sent.iter()
            .any(|(_, m)| m.contains("is over (its start could not be notified)")),
        "{sent:?}"
    );
    assert!(events(&w).iter().any(|e| matches!(
        &e.event,
        Event::SessionWaitEnded {
            notice_missed: true,
            ..
        }
    )));
}

/// `run`, with `notifier` in place of the parts' own.
fn run_notified(
    w: &World,
    gh: FakeGh,
    starter: &dyn SessionStarter,
    parts: &Parts,
    notifier: &dyn Notifier,
) -> RunEnd {
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let sessions = Cell::new(0);
    let staged = Staged {
        gh: &gh,
        fake: &gh,
        sessions: &sessions,
    };
    let starter = CountSessions {
        inner: starter,
        sessions: &sessions,
    };
    let d = Driver {
        gh: &staged,
        clock: &w.clock,
        starter: &starter,
        notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
        usage_missed: Default::default(),
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
    };
    run_driver(&d, None)
}

/// `stop session`, `stop abort` and a signal act within a minute of a wait and start no
/// session; `stop area` does not end the wait.
#[test]
fn stop_in_a_wait() {
    for (name, stop, want) in [
        (
            "session",
            Some(StopMode::Session),
            end(0, RunEndReason::StopSession),
        ),
        (
            "abort",
            Some(StopMode::Abort),
            end(0, RunEndReason::StopAbort),
        ),
        ("signal", None, end(1, RunEndReason::Interrupted)),
    ] {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        never_built(&mut gh, &w.cfg);
        let starter = Timed::new(&w);
        starter.push(3, 1, &limit(false, None));
        match stop {
            Some(mode) => {
                let paths = w.paths.clone();
                *w.clock.on_sleep.borrow_mut() =
                    Some(Box::new(move || write_stop(&paths, mode).unwrap()));
            }
            None => w.clock.interrupt.set(Some(Interrupt::Signal)),
        }
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, want, "row {name}");
        assert_eq!(starter.calls.get(), 1, "row {name}");
        assert!(slept(&w) <= MINUTE, "row {name}: {:?}", slept(&w));
        let status = DriverStatus::read(&w.paths).unwrap().unwrap();
        assert_eq!(status.waiting, None, "row {name}");
    }
    // `stop area`: the wait goes on, and the next session of the area runs.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 1);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, None));
    starter.push(60, 0, &worked());
    let paths = w.paths.clone();
    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
        write_stop(&paths, StopMode::Area).unwrap()
    }));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(slept(&w), HOUR);
    assert_eq!(starter.calls.get(), 2);
}

/// The first wait is notified; the next with the same `why` is not; after a session that worked
/// it is again. No message text from the log is in any event or notice.
#[test]
fn wait_notices() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 4);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, None));
    starter.push(3, 1, &limit(false, None));
    // Worked, then failed with nothing named: counted, and the row of limits starts again.
    starter.push(600, 1, &plain_failure(true));
    starter.push(3, 1, &limit(false, None));
    starter.push(600, 0, &worked());
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(waits(&w).len(), 3);
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert_eq!(
        sent.iter().filter(|(_, m)| m.contains("waiting")).count(),
        2,
        "{sent:?}"
    );
    assert!(!sent.iter().any(|(_, m)| m.contains("SECRET")));
    let log = std::fs::read_to_string(w.paths.driver_log()).unwrap();
    assert!(!log.contains("SECRET"), "the log's text is in an event");
    // Every kind of failure, and the stops, leave no text either.
    for lines in [
        failing(false, None, "billing_error"),
        failing(false, None, "server_error"),
    ] {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        never_built(&mut gh, &w.cfg);
        let starter = Timed::new(&w);
        starter.push(3, 1, &lines);
        starter.push(3, 1, &failing(false, None, "billing_error"));
        let parts = Parts::good();
        run(&w, gh, &starter, &parts, None);
        let log = std::fs::read_to_string(w.paths.driver_log()).unwrap();
        assert!(!log.contains("SECRET"));
        let sent = parts.notifier.sent.lock().unwrap().clone();
        assert!(!sent.iter().any(|(_, m)| m.contains("SECRET")));
    }
}

/// A 0.1.0 `sessions.toml` and `driver.json` still load: no waits, no wait shown.
#[test]
fn older_state_files_load() {
    let w = world(&["07"]);
    std::fs::write(w.paths.counts(), "[areas.\"07\"]\nused = 2\ngranted = 1\n").unwrap();
    let c = Counts::load(&w.paths).unwrap();
    assert_eq!(
        (
            c.used("07"),
            c.waited_minutes("07"),
            c.wait_granted_minutes("07")
        ),
        (2, 0, 0)
    );
    assert_eq!(c.wait_left("07", 192), 192 * 60);
    std::fs::write(
        w.paths.status(),
        r#"{"run":"2026-11-23T10:00:00Z","mode":"background","area":"07","session":null,"session_started":null,"last_exit":0}"#,
    )
    .unwrap();
    let s = DriverStatus::read(&w.paths).unwrap().unwrap();
    assert_eq!((s.waiting, s.wait_until), (None, None));
}

/// A sign-in failure whose retry cannot wait (the cap nearly used up): the run ends
/// `wait_used_up`, and its notice names the account failure, by its error name only (review M4).
#[test]
fn a_sign_in_failure_past_the_cap_is_named() {
    let mut w = world(&["07"]);
    w.cfg.sessions.limit_wait_hours = 1;
    Counts::update(&w.paths, |c| {
        c.charge_wait("07", 50);
        Ok::<_, factoryctl::state::StateError>(())
    })
    .unwrap();
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(3, 1, &failing(false, None, "authentication_failed"));
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::WaitUsedUp));
    assert_eq!(used(&w, "07"), 0);
    match last_event(&w) {
        Event::RunEnded { detail, .. } => {
            assert!(
                detail.contains("the session ended on authentication_failed"),
                "{detail}"
            );
            assert!(detail.contains("claude setup-token"), "{detail}");
            assert!(!detail.contains("SECRET"), "{detail}");
        }
        other => panic!("{other:?}"),
    }
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        sent.iter()
            .any(|(_, m)| m.contains("authentication_failed"))
    );
    // A limit past the cap names no account error.
    let mut w = world(&["07"]);
    w.cfg.sessions.limit_wait_hours = 1;
    Counts::update(&w.paths, |c| {
        c.charge_wait("07", 50);
        Ok::<_, factoryctl::state::StateError>(())
    })
    .unwrap();
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, None));
    run(&w, gh, &starter, &Parts::good(), None);
    match last_event(&w) {
        Event::RunEnded { detail, .. } => assert!(!detail.contains("ended on"), "{detail}"),
        other => panic!("{other:?}"),
    }
}

// ---- GitHub outages the driver meets itself (0.2.0, Task 15) ----

use factoryctl::github::GhErrorKind;

/// Which calls an outage hits, by `"<METHOD> <path>"` or `"GRAPHQL issue <n>"`.
type Hit = fn(&str) -> bool;

/// Another head of area 07's PR, pushed during an outage.
const HEAD2: &str = "89abcdef0123456789abcdef0123456789abcdef";

/// What GitHub answers while it is down, as `kind`.
fn down_err(kind: GhErrorKind) -> GhError {
    match kind {
        GhErrorKind::Busy => GhError {
            status: Some(502),
            message: "Server Error".into(),
            kind,
        },
        _ => GhError {
            status: None,
            message: "error connecting to api.github.com".into(),
            kind,
        },
    }
}

/// A call as `Down` saw it: when, the method, and the path (`GRAPHQL issue <n>` for a comments'
/// read).
type Seen = (OffsetDateTime, Method, String);

/// GitHub down, as `kind`, for the calls `hit` picks (`"<METHOD> <path>"`, or `"GRAPHQL issue
/// <n>"`), from `from` until `until` on the fake clock; once it is back, `after` answers first
/// (a PR that changed during the outage). Every call is logged with its time.
struct Down<'a> {
    inner: &'a dyn Gh,
    clock: &'a FakeClock,
    from: OffsetDateTime,
    until: OffsetDateTime,
    kind: GhErrorKind,
    hit: Box<dyn Fn(&str) -> bool>,
    after: Vec<(Method, String, Value)>,
    seen: RefCell<Vec<Seen>>,
}

impl Down<'_> {
    fn down(&self, what: &str) -> bool {
        let now = self.clock.now();
        now >= self.from && now < self.until && (self.hit)(what)
    }
}

impl Gh for Down<'_> {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        self.seen
            .borrow_mut()
            .push((self.clock.now(), method, path.to_string()));
        if self.down(&format!("{} {path}", method.as_str())) {
            return Err(down_err(self.kind));
        }
        if self.clock.now() >= self.until
            && let Some((_, _, v)) = self
                .after
                .iter()
                .find(|(m, p, _)| *m == method && p == path)
        {
            return Ok(v.clone());
        }
        self.inner.call(method, path, fields)
    }
    fn comments_page(
        &self,
        vars: &factoryctl::github::comments::CommentsVars,
    ) -> Result<Value, GhError> {
        let what = format!("GRAPHQL issue {}", vars.number);
        self.seen
            .borrow_mut()
            .push((self.clock.now(), Method::Get, what.clone()));
        if self.down(&what) {
            return Err(down_err(self.kind));
        }
        self.inner.comments_page(vars)
    }
}

/// A run with GitHub as `gh` scripts it, down as `down` says: its end, and every call seen.
#[allow(clippy::too_many_arguments)]
fn run_down(
    w: &World,
    gh: &FakeGh,
    kind: GhErrorKind,
    hit: impl Fn(&str) -> bool + 'static,
    hours: u64,
    after: Vec<(Method, String, Value)>,
    starter: &dyn SessionStarter,
    parts: &Parts,
) -> (RunEnd, Vec<Seen>) {
    run_down_at(w, gh, kind, hit, 0, hours, after, starter, parts)
}

/// [`run_down`], GitHub going down `from_secs` after the start.
#[allow(clippy::too_many_arguments)]
fn run_down_at(
    w: &World,
    gh: &FakeGh,
    kind: GhErrorKind,
    hit: impl Fn(&str) -> bool + 'static,
    from_secs: i64,
    hours: u64,
    after: Vec<(Method, String, Value)>,
    starter: &dyn SessionStarter,
    parts: &Parts,
) -> (RunEnd, Vec<Seen>) {
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let sessions = Cell::new(0);
    let staged = Staged {
        gh,
        fake: gh,
        sessions: &sessions,
    };
    let from = w.clock.now() + time::Duration::seconds(from_secs);
    let down = Down {
        inner: &staged,
        clock: &w.clock,
        from,
        until: from + time::Duration::hours(hours as i64),
        kind,
        hit: Box::new(hit),
        after,
        seen: RefCell::new(Vec::new()),
    };
    let starter = CountSessions {
        inner: starter,
        sessions: &sessions,
    };
    let d = Driver {
        gh: &down,
        clock: &w.clock,
        starter: &starter,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
        usage_missed: Default::default(),
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
    };
    let end = run_driver(&d, None);
    (end, down.seen.into_inner())
}

/// PR #17's detail at `head`, as GitHub answers it (`merged` when given).
fn pr17(cfg: &BuildConfig, head: &str, merged: Option<bool>) -> Value {
    let mut v = json!({
        "number": 17,
        "draft": false,
        "head": {"sha": head, "ref": "m39-area-07"},
        "base": {"ref": cfg.integration_branch},
        "labels": [{"name": cfg.labels.area}],
        "merge_commit_sha": MERGE_SHA
    });
    if let Some(m) = merged {
        v["merged"] = json!(m);
    }
    v
}

fn green() -> Value {
    json!({"total_count": 1, "check_runs": [
        {"id": 1, "name": "test", "status": "completed", "conclusion": "success"}
    ]})
}

/// The merge calls made, each with the head it named.
fn puts_seen(gh: &FakeGh) -> Vec<String> {
    gh.calls()
        .into_iter()
        .filter(|(m, p, _)| *m == Method::Put && p.ends_with("/merge"))
        .map(|(_, _, f)| {
            f.iter()
                .find(|(k, _)| k == "sha")
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        })
        .collect()
}

fn github_notices(parts: &Parts) -> usize {
    parts
        .notifier
        .sent
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, m)| m.contains("GitHub could not be reached"))
        .count()
}

/// A night with GitHub down for six hours in one read after another, each waiting kind: no
/// session, no merge, one notice; afterwards every check is made again, so the PR's new head
/// (pushed during the outage) is the one merged, never the head read before it.
#[test]
fn github_outage_night() {
    let reads: Vec<(&str, Hit)> = vec![
        ("the look's issue list", |w| {
            w.starts_with(&format!("GET {R}/issues?labels="))
        }),
        ("the open PR's list", |w| {
            w.starts_with(&format!("GET {R}/pulls?state=open"))
        }),
        ("the gate's check runs", |w| {
            w.starts_with(&format!("GET {R}/commits/"))
        }),
        ("the comments' read", |w| w == "GRAPHQL issue 47"),
        ("the PR's detail", |w| w == format!("GET {R}/pulls/17")),
    ];
    let mut bad = Vec::new();
    for (name, hit) in reads {
        for kind in [GhErrorKind::Unreachable, GhErrorKind::Busy] {
            let row = format!("{name}, {kind:?}");
            let w = world(&["07"]);
            let mut gh = FakeGh::new();
            issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
            gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
            gh.on(
                Method::Get,
                &format!("{R}/commits/{HEAD2}/check-runs?per_page=100&page=1"),
                Ok(green()),
            );
            let after = vec![(
                Method::Get,
                format!("{R}/pulls/17"),
                pr17(&w.cfg, HEAD2, None),
            )];
            let starter = FakeStarter::new();
            let parts = Parts::good();
            let (got, seen) = run_down(&w, &gh, kind, hit, 6, after, &starter, &parts);
            let until = parse_time("2026-11-23T18:00:00Z").unwrap();
            if got != end(0, RunEndReason::Built) {
                bad.push(format!("{row}: {got:?} {:?}", names(&w)));
                continue;
            }
            if !starter.calls().is_empty() {
                bad.push(format!("{row}: a session ran"));
            }
            if puts_seen(&gh) != [HEAD2] {
                bad.push(format!("{row}: merges {:?}", puts_seen(&gh)));
            }
            let fresh_runs = seen.iter().any(|(t, m, p)| {
                *t >= until && *m == Method::Get && p.contains(&format!("commits/{HEAD2}"))
            });
            if !fresh_runs {
                bad.push(format!(
                    "{row}: the checks were not read again after the outage"
                ));
            }
            let ws = waits(&w);
            if ws.is_empty() || ws.iter().any(|x| x.1 != WaitWhy::Github || !x.2) {
                bad.push(format!("{row}: waits {ws:?}"));
            }
            if slept(&w) < Duration::from_secs(6 * 3600) {
                bad.push(format!("{row}: slept only {:?}", slept(&w)));
            }
            if github_notices(&parts) != 1 {
                bad.push(format!("{row}: {} notices", github_notices(&parts)));
            }
            if waited(&w, "07") == 0 {
                bad.push(format!("{row}: nothing charged to the cap"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The tamper check's read of GitHub's tree, down for six hours: waited out the same way, then
/// the session it was for.
#[test]
fn github_outage_in_the_tamper_check() {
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
    // Three tries a pass (two minutes), then an hour: six passes fill six hours.
    let mut answers: Vec<Result<Checked, TamperFailure>> = (0..18)
        .map(|_| {
            Err(TamperFailure::Unreachable(
                "cannot read branch main: down".into(),
            ))
        })
        .collect();
    answers.push(Ok(current(&[])));
    let parts = Parts {
        tamper: FakeTamper::new(answers),
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(used(&w, "07"), 1);
    let ws = waits(&w);
    assert_eq!(ws.len(), 6, "{ws:?}");
    assert!(ws.iter().all(|x| x.1 == WaitWhy::Github));
    assert_eq!(github_notices(&parts), 1);
}

/// A refused login and an answer that cannot be read still stop the run, at once after their
/// tries: no wait, no session, no merge.
#[test]
fn rejected_and_unreadable_stop() {
    let rows: Vec<(&str, GhError)> = vec![
        (
            "a refused token",
            GhError {
                status: Some(401),
                message: "Bad credentials".into(),
                kind: GhErrorKind::Rejected,
            },
        ),
        (
            "a 403",
            GhError {
                status: Some(403),
                message: "Resource not accessible by personal access token".into(),
                kind: GhErrorKind::Rejected,
            },
        ),
        (
            "an unreadable answer",
            GhError {
                status: None,
                message: "unparseable answer: expected value".into(),
                kind: GhErrorKind::Other,
            },
        ),
    ];
    for (name, e) in rows {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &issues_path(&w.cfg), Err(e));
        let starter = FakeStarter::new();
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        assert_eq!(owner_event(&w).0, OwnerReason::GithubError, "{name}");
        assert!(waits(&w).is_empty(), "{name}");
        assert!(starter.calls().is_empty(), "{name}");
    }
    // The tamper check's tree that cannot be read (not an outage): `github_error` as before.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let parts = Parts {
        tamper: FakeTamper::new(vec![Err(TamperFailure::Read(
            "GitHub's tree of main is truncated".into(),
        ))]),
        ..Parts::good()
    };
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::GithubError);
    assert!(waits(&w).is_empty());
}

/// GitHub's waits and a failed session's are charged to the same cap: with two hours of it, a
/// session that ended on an outage (an hour) and GitHub down for six hours leave room for one
/// GitHub wait; the next does not start, and the run ends (`wait_used_up`, exit 4).
#[test]
fn outage_waits_share_the_cap() {
    let mut w = world(&["07"]);
    w.cfg.sessions.limit_wait_hours = 2;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = Timed::new(&w);
    starter.push(200, 1, &failing(false, None, "server_error"));
    starter.push(600, 0, &worked());
    let parts = Parts::good();
    // GitHub goes down for six hours once the session's wait is over.
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let sessions = Cell::new(0);
    let staged = Staged {
        gh: &gh,
        fake: &gh,
        sessions: &sessions,
    };
    let from = w.clock.now() + time::Duration::seconds(200 + 3600);
    let down = Down {
        inner: &staged,
        clock: &w.clock,
        from,
        until: from + time::Duration::hours(6),
        kind: GhErrorKind::Unreachable,
        hit: Box::new(|_| true),
        after: vec![],
        seen: RefCell::new(Vec::new()),
    };
    let counting = CountSessions {
        inner: &starter,
        sessions: &sessions,
    };
    let d = Driver {
        gh: &down,
        clock: &w.clock,
        starter: &counting,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
        usage_missed: Default::default(),
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
    };
    let got = run_driver(&d, None);
    assert_eq!(got, end(4, RunEndReason::WaitUsedUp));
    assert_eq!(starter.calls.get(), 1);
    let ws = waits(&w);
    assert_eq!(
        ws.iter().map(|x| x.1.clone()).collect::<Vec<_>>(),
        [WaitWhy::Service, WaitWhy::Github]
    );
    assert_eq!(waited(&w, "07"), 120);
}

/// `stop session`, `stop abort` and a signal during a GitHub wait end the run within a minute,
/// with no session; `stop area` does not.
#[test]
fn stop_in_a_github_wait() {
    for (name, stop, signal, want) in [
        (
            "session",
            Some(StopMode::Session),
            false,
            end(0, RunEndReason::StopSession),
        ),
        (
            "abort",
            Some(StopMode::Abort),
            false,
            end(0, RunEndReason::StopAbort),
        ),
        ("signal", None, true, end(1, RunEndReason::Interrupted)),
    ] {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        // Down from the start; the stop comes during the first wait's third minute.
        let paths = w.paths.clone();
        let count = std::rc::Rc::new(Cell::new(0));
        let c = count.clone();
        let starter = FakeStarter::new();
        let parts = Parts::good();
        // Written at the first sleep (a try's minute): the wait that follows sees it within its
        // first minute.
        *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
            c.set(c.get() + 1);
            if let Some(m) = stop {
                write_stop(&paths, m).unwrap();
            }
        }));
        if signal {
            w.clock.interrupt.set(Some(Interrupt::Signal));
        }
        let (got, _) = run_down(
            &w,
            &gh,
            GhErrorKind::Unreachable,
            |_| true,
            6,
            vec![],
            &starter,
            &parts,
        );
        assert_eq!(got, want, "{name}: {:?}", names(&w));
        assert!(starter.calls().is_empty(), "{name}");
        // Within a minute of the stop: never the whole hour.
        assert!(
            slept(&w) < Duration::from_secs(10 * 60),
            "{name}: {:?}",
            slept(&w)
        );
        assert!(count.get() >= 1);
    }
}

/// Task 11's night, with GitHub down too: sessions end on Claude's outage while GitHub cannot
/// be reached between them. It waits, uses no sessions, and merges only after reading
/// everything again.
#[test]
fn claude_and_github_both_down() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 3);
    let starter = Timed::new(&w);
    for i in 0..3 {
        starter.push(200, 1, &outage(i));
    }
    starter.push(600, 0, &worked());
    let parts = Parts::good();
    // GitHub down from the first session's end for three hours.
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let sessions = Cell::new(0);
    let staged = Staged {
        gh: &gh,
        fake: &gh,
        sessions: &sessions,
    };
    let from = w.clock.now() + time::Duration::seconds(200);
    let until = from + time::Duration::hours(3);
    let down = Down {
        inner: &staged,
        clock: &w.clock,
        from,
        until,
        kind: GhErrorKind::Unreachable,
        hit: Box::new(|_| true),
        after: vec![],
        seen: RefCell::new(Vec::new()),
    };
    let counting = CountSessions {
        inner: &starter,
        sessions: &sessions,
    };
    let d = Driver {
        gh: &down,
        clock: &w.clock,
        starter: &counting,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
        usage_missed: Default::default(),
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
    };
    let got = run_driver(&d, None);
    let seen = down.seen.into_inner();
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls.get(), 4);
    // Every failed session given back: one used, by the session that worked.
    assert_eq!(used(&w, "07"), 1);
    let whys: Vec<WaitWhy> = waits(&w).iter().map(|x| x.1.clone()).collect();
    assert!(
        whys.contains(&WaitWhy::Service) && whys.contains(&WaitWhy::Github),
        "{whys:?}"
    );
    // The merge only after GitHub was back, with the checks read after it.
    let put = seen
        .iter()
        .find(|(_, m, p)| *m == Method::Put && p.ends_with("/merge"))
        .expect("a merge call");
    assert!(put.0 >= until);
    assert!(seen.iter().any(|(t, m, p)| *t >= until
        && *t <= put.0
        && *m == Method::Get
        && p.contains("/check-runs")));
    // No session started while GitHub was down.
    let started: Vec<OffsetDateTime> = events(&w)
        .iter()
        .filter(|e| matches!(e.event, Event::SessionStarted { .. }))
        .map(|e| parse_time(&e.time).unwrap())
        .collect();
    assert!(
        started.iter().all(|t| *t < from || *t >= until),
        "{started:?}"
    );
}

/// A merge call that failed as unreachable, busy or timed out (decision 12): one wait, then the
/// PR is read back first. Merged with the approved head: marked built, as the gate's merge;
/// merged with another head: `github_error`; not merged: every check of the gate again before a
/// second merge call. Never a session.
#[test]
fn merge_outage() {
    let failures: Vec<(&str, GhError)> = vec![
        ("unreachable", down_err(GhErrorKind::Unreachable)),
        ("busy", down_err(GhErrorKind::Busy)),
        (
            "timed out",
            GhError {
                status: None,
                message: "gh did not finish in 120 s; whether the write was made is not known"
                    .into(),
                kind: GhErrorKind::Unreachable,
            },
        ),
    ];
    let mut bad = Vec::new();
    for (name, e) in failures {
        for back in ["ours", "another", "not merged", "elsewhere"] {
            let row = format!("{name}, {back}");
            let w = world(&["07"]);
            let mut gh = FakeGh::new();
            issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
            gate_passes(&mut gh, &w.cfg, "07", vec![Err(e.clone()), merged_ok()]);
            // The gate reads the detail three times before its merge call; then the read back.
            let pr = format!("{R}/pulls/17");
            for _ in 0..2 {
                gh.on(Method::Get, &pr, Ok(pr17(&w.cfg, HEAD, None)));
            }
            let read_back = match back {
                "ours" => pr17(&w.cfg, HEAD, Some(true)),
                "another" => pr17(&w.cfg, HEAD2, Some(true)),
                // Retargeted between the gate's last read and its merge call (final review I3).
                "elsewhere" => {
                    let mut v = pr17(&w.cfg, HEAD, Some(true));
                    v["base"]["ref"] = json!("main");
                    v
                }
                _ => pr17(&w.cfg, HEAD, Some(false)),
            };
            gh.on(Method::Get, &pr, Ok(read_back));
            let starter = FakeStarter::new();
            let got = run_keep(&w, &gh, &starter, &Parts::good());
            let calls = gh.calls();
            let puts: Vec<usize> = calls
                .iter()
                .enumerate()
                .filter(|(_, (m, p, _))| *m == Method::Put && p.ends_with("/merge"))
                .map(|(i, _)| i)
                .collect();
            if !starter.calls().is_empty() {
                bad.push(format!("{row}: a session ran"));
            }
            let ws = waits(&w);
            if ws.len() != 1 || ws[0].1 != WaitWhy::Github {
                bad.push(format!("{row}: waits {ws:?}"));
            }
            if !wait_reasons(&w).contains(&"merge_unknown".to_string()) {
                bad.push(format!("{row}: no merge_unknown"));
            }
            match back {
                "ours" => {
                    if got != end(0, RunEndReason::Built) || puts.len() != 1 {
                        bad.push(format!("{row}: {got:?}, {} merges", puts.len()));
                    }
                    let built = events(&w).iter().any(|e| {
                        e.event
                            == Event::AreaBuilt {
                                area: "07".into(),
                                pr: 17,
                                merge_sha: MERGE_SHA.into(),
                                head_sha: HEAD.into(),
                                pins: vec![],
                                pins_unknown: false,
                                pins_refused: false,
                                totals: none_used(),
                            }
                    });
                    let labelled = calls
                        .iter()
                        .any(|(m, p, _)| *m == Method::Post && p.ends_with("/issues/47/labels"));
                    if !built || !labelled {
                        bad.push(format!("{row}: not marked built"));
                    }
                }
                "another" => {
                    let (reason, detail) = owner_event(&w);
                    if got != end(3, RunEndReason::Owner)
                        || reason != OwnerReason::GithubError
                        || !detail.contains("someone else merged it")
                        || puts.len() != 1
                    {
                        bad.push(format!("{row}: {got:?} {reason:?} {detail}"));
                    }
                }
                "elsewhere" => {
                    let (reason, detail) = owner_event(&w);
                    let labelled = calls
                        .iter()
                        .any(|(m, p, _)| *m == Method::Post && p.ends_with("/issues/47/labels"));
                    let built = events(&w)
                        .iter()
                        .any(|e| matches!(e.event, Event::AreaBuilt { .. }));
                    if got != end(3, RunEndReason::Owner)
                        || reason != OwnerReason::MergedElsewhere
                        || !detail.contains("into main, not into the integration branch m39-build")
                        || puts.len() != 1
                        || labelled
                        || built
                    {
                        bad.push(format!("{row}: {got:?} {reason:?} {detail}"));
                    }
                }
                _ => {
                    // The second merge call only after what the PR changes and the checks were
                    // read again.
                    if got != end(0, RunEndReason::Built) || puts.len() != 2 {
                        bad.push(format!("{row}: {got:?}, {} merges", puts.len()));
                        continue;
                    }
                    let between = &calls[puts[0]..puts[1]];
                    let reread = between.iter().any(|(_, p, _)| gathered(p))
                        && between.iter().any(|(_, p, _)| p.contains("/check-runs?"));
                    if !reread {
                        bad.push(format!("{row}: merged again without every check"));
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The gate's merge went into another branch (final review I3, ruling R36): the pull request was
/// retargeted after the gate's last read, and GitHub's merge call pins only the head. The read
/// after the merge sees it: the run stops for the owner (`merged_elsewhere`) and the area is not
/// marked built.
#[test]
fn a_merge_into_another_base_stops_and_is_not_marked() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    // The gate reads the detail three times before its merge call (gate_passes answers the
    // first); then once after it.
    let pr = format!("{R}/pulls/17");
    for _ in 0..2 {
        gh.on(Method::Get, &pr, Ok(pr17(&w.cfg, HEAD, None)));
    }
    let mut moved = pr17(&w.cfg, HEAD, Some(true));
    moved["base"]["ref"] = json!("main");
    gh.on(Method::Get, &pr, Ok(moved));
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::MergedElsewhere, "{detail}");
    assert!(
        detail.contains("PR #17 was merged at head")
            && detail.contains("into main, not into the integration branch m39-build"),
        "{detail}"
    );
    let calls = gh.calls();
    assert!(
        !calls
            .iter()
            .any(|(m, p, _)| *m == Method::Post && p.ends_with("/issues/47/labels")),
        "the area was labelled built"
    );
    assert!(
        !events(&w)
            .iter()
            .any(|e| matches!(e.event, Event::AreaBuilt { .. })),
        "area_built was written"
    );
    assert!(!OwnerReason::MergedElsewhere.advice().is_empty());
}

/// Refused merges (decision 18): a 401 stops at once; a 405 twice for the same head stops
/// (`merge_refused`, GitHub's message escaped); a 405 then a new head goes on; a 409 for a moved
/// head is `changed`, then one fresh pass. No session in any of them.
#[test]
fn merge_refused_rows() {
    let e = |status: u16, message: &str, kind: GhErrorKind| GhError {
        status: Some(status),
        message: message.into(),
        kind,
    };
    // A 401: at once, one merge call.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(
        &mut gh,
        &w.cfg,
        "07",
        vec![Err(e(401, "Bad credentials", GhErrorKind::Rejected))],
    );
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::GithubError);
    assert!(
        detail.contains("merging PR #17") && detail.contains("refused"),
        "{detail}"
    );
    assert_eq!(puts_seen(&gh).len(), 1);
    assert!(starter.calls().is_empty());
    assert!(w.clock.sleeps().is_empty());

    // A 405 twice for the same head, its message holding a control character.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(
        &mut gh,
        &w.cfg,
        "07",
        vec![Err(e(
            405,
            "Base branch\u{1b}[31m policy",
            GhErrorKind::Other,
        ))],
    );
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::MergeRefused);
    assert!(detail.contains("Base branch\\x1b[31m policy"), "{detail}");
    assert_eq!(puts_seen(&gh).len(), 2);
    assert!(starter.calls().is_empty());

    // A 405, then a new head: the fresh pass merges it.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(
        &mut gh,
        &w.cfg,
        "07",
        vec![
            Err(e(
                405,
                "Required status check is expected",
                GhErrorKind::Other,
            )),
            merged_ok(),
        ],
    );
    let pr = format!("{R}/pulls/17");
    for _ in 0..2 {
        gh.on(Method::Get, &pr, Ok(pr17(&w.cfg, HEAD, None)));
    }
    gh.on(Method::Get, &pr, Ok(pr17(&w.cfg, HEAD2, None)));
    gh.on(
        Method::Get,
        &format!("{R}/commits/{HEAD2}/check-runs?per_page=100&page=1"),
        Ok(green()),
    );
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(puts_seen(&gh), [HEAD, HEAD2]);
    assert!(starter.calls().is_empty());

    // A 409 for a moved head: `changed`, one fresh pass, merged.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(
        &mut gh,
        &w.cfg,
        "07",
        vec![
            Err(e(
                409,
                "Head branch was modified. Review and try the merge again.",
                GhErrorKind::Other,
            )),
            merged_ok(),
        ],
    );
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(wait_reasons(&w), ["changed"]);
    assert_eq!(puts_seen(&gh).len(), 2);
    assert!(starter.calls().is_empty());
}

/// The marking after an outage (R3-9): the label lands but its answer is lost; after the wait
/// the issue's labels and comments are read, and only the comment is written, once;
/// `area_built` is emitted. A comment whose answer was lost is never posted again.
#[test]
fn marking_after_an_outage() {
    for lost in ["label", "comment"] {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
        let labels = format!("{R}/issues/47/labels");
        let comments = format!("{R}/issues/47/comments");
        let body = format!("Built: PR #17 merged as {MERGE_SHA} (head {HEAD}).");
        // FakeGh repeats its last answer: the failures are scripted before the successes.
        match lost {
            "label" => {
                for _ in 0..3 {
                    gh.on(
                        Method::Post,
                        &labels,
                        Err(down_err(GhErrorKind::Unreachable)),
                    );
                }
                gh.on(Method::Post, &labels, Ok(json!([])));
                gh.on(Method::Post, &comments, Ok(json!({"id": 1})));
            }
            _ => {
                gh.on(Method::Post, &labels, Ok(json!([])));
                gh.on(Method::Post, &comments, Err(down_err(GhErrorKind::Busy)));
                gh.on(Method::Post, &comments, Ok(json!({"id": 1})));
            }
        }
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        // After the wait: the issue (labelled: the label landed) and its comments.
        gh.on(
            Method::Get,
            &format!("{R}/issues/47"),
            Ok(issue(&w.cfg, "07", &[&w.cfg.labels.built])),
        );
        let seen_comments = match lost {
            "label" => json!([]),
            _ => json!([{"id": 9, "body": body}]),
        };
        gh.on(
            Method::Get,
            &format!("{comments}?per_page=100&page=1"),
            Ok(seen_comments),
        );
        let starter = FakeStarter::new();
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, end(0, RunEndReason::Built), "{lost}: {:?}", names(&w));
        let calls = gh.calls();
        let count = |path: &str| {
            calls
                .iter()
                .filter(|(m, p, _)| *m == Method::Post && p == path)
                .count()
        };
        match lost {
            "label" => {
                assert_eq!(count(&labels), 3, "the label's three tries, none after");
                assert_eq!(count(&comments), 1);
            }
            _ => {
                assert_eq!(count(&labels), 1);
                assert_eq!(count(&comments), 1, "never posted twice");
            }
        }
        assert!(
            events(&w)
                .iter()
                .any(|e| matches!(&e.event, Event::AreaBuilt { pr: 17, .. }))
        );
        assert_eq!(waits(&w).len(), 1);
        assert_eq!(puts_seen(&gh).len(), 1);
        assert!(starter.calls().is_empty());
    }
}

/// One step after a session that resumes (decision 8): GitHub down for three hours from the
/// moment a finished session (with a valid receipt) ends, in the step's look, in its comments'
/// read, or in the branch's head for the receipt. The step waits and is made again; no merge
/// call and no session until it is done; then the ruling is read and the area merges.
#[test]
fn after_session_resumes() {
    let reads: Vec<(&str, Hit)> = vec![
        ("the look's issue list", |w| {
            w.starts_with(&format!("GET {R}/issues?labels="))
        }),
        ("the comments' read", |w| w == "GRAPHQL issue 47"),
        ("the branch's head", |w| {
            w == format!("GET {R}/git/ref/heads/m39-area-07")
        }),
    ];
    for (name, hit) in reads {
        let w = world(&["07"]);
        let mut gh = ruled(&w);
        comments_at(
            &mut gh,
            1,
            vec![ruling(), receipt(200, HEAD, "101")],
            vec![],
        );
        let starter = Timed::new(&w);
        starter.push(600, 0, &worked());
        let parts = Parts::good();
        let (got, seen) = run_down_at(
            &w,
            &gh,
            GhErrorKind::Unreachable,
            hit,
            600,
            3,
            vec![],
            &starter,
            &parts,
        );
        let until = parse_time("2026-11-23T15:10:00Z").unwrap();
        assert_eq!(got, end(0, RunEndReason::Built), "{name}: {:?}", names(&w));
        assert_eq!(starter.calls.get(), 1, "{name}");
        let ws = waits(&w);
        assert!(
            !ws.is_empty() && ws.iter().all(|x| x.1 == WaitWhy::Github),
            "{name}: {ws:?}"
        );
        let put = seen
            .iter()
            .find(|(_, m, p)| *m == Method::Put && p.ends_with("/merge"))
            .expect("a merge");
        assert!(put.0 >= until, "{name}: merged during the step");
        let record = Record::load(&w.paths).unwrap();
        assert!(
            record.area("07").comments.iter().all(|k| k.read),
            "{name}: the ruling is not read"
        );
        assert!(!w.paths.after_session().exists(), "{name}");
    }
}

// ---- the sessions' logins, checked after each session (0.2.0, Task 15) ----

/// The build user's answer: the fixture's rows, the named ones failing with their word.
fn login_answer(changed: &[(&str, &str)]) -> DoctorRun {
    let lines: Vec<String> = common::FIXTURE_ROWS
        .iter()
        .map(|r| match changed.iter().find(|(n, _)| n == r) {
            Some((n, why)) => format!("✗ {n} [{why}]: SECRET-FIX"),
            None => format!("✓ {r}"),
        })
        .collect();
    DoctorRun {
        accepted: None,
        result: Ok((lines, i32::from(!changed.is_empty()))),
        unjournaled: None,
    }
}

/// Whether the owner's ruling 101 is marked read.
fn ruling_read(w: &World) -> bool {
    Record::load(&w.paths)
        .unwrap()
        .area("07")
        .comments
        .iter()
        .any(|k| k.id == RULING && k.read)
}

/// Area 07 ruled, its session's valid receipt on GitHub after it: everything a finished session
/// needs to mark the ruling read and the gate to merge.
fn ruled_with_receipt(w: &World) -> FakeGh {
    let mut gh = ruled(w);
    comments_at(
        &mut gh,
        1,
        vec![ruling(), receipt(200, HEAD, "101")],
        vec![],
    );
    gh
}

/// A refused token, or a refused key, after a session that exited 0: the run stops for the owner
/// (`session_login`, naming the row and its word, never a line's text). Nothing is read, and
/// neither a session nor a merge follows, even with a valid receipt; the step stays owed.
#[test]
fn login_check_stops_after_a_finished_session() {
    for (row, why) in [
        ("gh login", "rejected"),
        (
            "deploy key Consultologist/consultologist-agents",
            "rejected",
        ),
        ("gh login", "failed"),
        ("signing", "failed"),
    ] {
        let w = world(&["07"]);
        let gh = ruled_with_receipt(&w);
        let starter = FakeStarter::new();
        starter.push_session(exited(0), &[]);
        starter.push_doctor_run(login_answer(&[(row, why)]));
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, end(3, RunEndReason::Owner), "{row}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::SessionLogin, "{row}");
        assert!(detail.contains(&format!("{row} {why}")), "{detail}");
        assert!(!detail.contains("SECRET"), "{detail}");
        assert!(!ruling_read(&w), "{row}: read");
        assert!(!merged(&gh.calls()), "{row}: merged");
        assert_eq!(starter.calls().len(), 1, "{row}");
        assert!(
            w.paths.after_session().exists(),
            "{row}: the step is not owed"
        );
    }
}

/// Every session end that runs the step checks the logins first: a failed exit, a refusal and a
/// driver that died; only exit 0 can mark.
#[test]
fn login_check_after_every_end() {
    for reply in [
        SessionReply::Exited(1),
        SessionReply::Closed,
        SessionReply::LateRefused("no".into()),
    ] {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 1;
        let gh = ruled_with_receipt(&w);
        let starter = FakeStarter::new();
        starter.push_session(
            SessionRun {
                reply: reply.clone(),
                accepted: None,
                unjournaled: None,
            },
            &[],
        );
        starter.push_doctor_run(login_answer(&[("gh login", "rejected")]));
        run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(owner_event(&w).0, OwnerReason::SessionLogin, "{reply:?}");
        assert!(!merged(&gh.calls()), "{reply:?}");
    }
    // The driver died after a session: the next run checks first, before any look's merge.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    owed_step(&w, None);
    let starter = FakeStarter::new();
    starter.push_doctor_run(login_answer(&[("gh login", "rejected")]));
    run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(owner_event(&w).0, OwnerReason::SessionLogin);
    assert!(starter.calls().is_empty());
    assert!(!merged(&gh.calls()));
}

/// The step after session 1 of area 07, owed (its file saved with `exit`).
fn owed_step(w: &World, exit: Option<i32>) {
    after_file::save(
        &w.paths,
        &AfterSession {
            area: "07".into(),
            session: 1,
            snapshot: Snapshot {
                issue: Some(47),
                owner: vec![Known {
                    id: RULING,
                    body: "Use the second design.".into(),
                    last_edited_at: None,
                    edits: vec![],
                    read: false,
                }],
                all_ids: vec![RULING],
            },
            exit,
            plan: None,
        },
    )
    .unwrap();
    let mut c = Counts::default();
    c.record_session("07");
    c.save(&w.paths).unwrap();
}

/// A row that cannot reach its service: the capped wait (`github`), no session, then the check
/// again, and the ruling is read once it passes. Three `unclear` answers in a row stop.
#[test]
fn login_check_network() {
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_doctor_run(login_answer(&[("gh login", "unreachable")]));
    starter.push_doctor_run(login_answer(&[(
        "deploy key Consultologist/Consultologist-Blazor",
        "unreachable",
    )]));
    let parts = Parts::good();
    let got = run_keep(&w, &gh, &starter, &parts);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls().len(), 1);
    let ws = waits(&w);
    assert_eq!(ws.len(), 2, "{ws:?}");
    assert!(ws.iter().all(|x| x.1 == WaitWhy::Github));
    assert!(ruling_read(&w));
    assert!(merged(&gh.calls()));
    assert_eq!(github_notices(&parts), 1);
    assert!(!w.paths.after_session().exists());

    // Unclear: a minute, then again; the third in a row stops.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    for _ in 0..3 {
        starter.push_doctor_run(login_answer(&[("signing", "unclear")]));
    }
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::SessionLogin);
    assert!(
        detail.contains("3 times in a row: signing unclear"),
        "{detail}"
    );
    assert_eq!(w.clock.sleeps(), [MINUTE, MINUTE]);
    assert!(!ruling_read(&w));
    // Two unclear, then a pass: it goes on.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    for _ in 0..2 {
        starter.push_doctor_run(DoctorRun {
            accepted: None,
            result: Err(DoctorFailure::TimedOut),
            unjournaled: None,
        });
    }
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(ruling_read(&w));
}

/// Task 7's fix round 1: `claude doctor` wrote nothing (an outage), so `organisation policy` is
/// `unclear`. Beside `gh login` `unreachable` the check waits within the cap (`github`) and goes
/// on once it passes; alone, three in a row stop for the owner (`session_login`); a `failed` row
/// (something written but wrong) stops at once.
#[test]
fn login_check_organisation_policy_outage() {
    let org = factoryctl::driver::ORGANISATION_POLICY;
    // With gh unreachable: the capped wait, then the check again, which passes.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_doctor_run(login_answer(&[
        (org, "unclear"),
        ("gh login", "unreachable"),
    ]));
    let parts = Parts::good();
    let got = run_keep(&w, &gh, &starter, &parts);
    assert_eq!(got, end(0, RunEndReason::Built));
    let ws = waits(&w);
    assert_eq!(ws.len(), 1, "{ws:?}");
    assert_eq!(ws[0].1, WaitWhy::Github);
    assert!(ruling_read(&w));
    assert!(merged(&gh.calls()));

    // Alone, three in a row: a minute apart, then the stop.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    for _ in 0..3 {
        starter.push_doctor_run(login_answer(&[(org, "unclear")]));
    }
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::SessionLogin);
    assert!(
        detail.contains("3 times in a row: organisation policy unclear"),
        "{detail}"
    );
    assert_eq!(w.clock.sleeps(), [MINUTE, MINUTE]);
    assert!(!ruling_read(&w));
    assert!(!merged(&gh.calls()));

    // Something written but wrong: failed, a stop at once.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_doctor_run(login_answer(&[(org, "failed")]));
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::SessionLogin);
    assert!(detail.contains("organisation policy failed"), "{detail}");
    assert!(!merged(&gh.calls()));
}

/// A restart, `stop abort`, `stop session` or a signal in the login check's wait ends the run
/// with the rulings unread and the check owed; the next run checks first, then reads them.
#[test]
fn login_check_owed_across_a_stop() {
    for (name, stop, signal, want) in [
        (
            "stop session",
            Some(StopMode::Session),
            false,
            end(0, RunEndReason::StopSession),
        ),
        (
            "stop abort",
            Some(StopMode::Abort),
            false,
            end(0, RunEndReason::StopAbort),
        ),
        ("a signal", None, true, end(1, RunEndReason::Interrupted)),
    ] {
        let w = world(&["07"]);
        let gh = ruled_with_receipt(&w);
        let starter = FakeStarter::new();
        starter.push_session(exited(0), &[]);
        starter.push_doctor_run(login_answer(&[("gh login", "unreachable")]));
        let paths = w.paths.clone();
        *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
            if let Some(m) = stop {
                write_stop(&paths, m).unwrap();
            }
        }));
        if signal {
            w.clock.interrupt.set(Some(Interrupt::Signal));
        }
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, want, "{name}: {:?}", names(&w));
        assert!(!ruling_read(&w), "{name}");
        assert!(
            w.paths.after_session().exists(),
            "{name}: the check is not owed"
        );
        assert!(!merged(&gh.calls()), "{name}");
        // The next run: the check first, then the ruling is read and the area merges, with no
        // session.
        w.clock.interrupt.set(None);
        w.clock.interrupt_now.set(false);
        let _ = factoryctl::state::clear_stop(&w.paths);
        let gh = ruled_with_receipt(&w);
        let mut gh2 = gh;
        comments_at(
            &mut gh2,
            0,
            vec![ruling(), receipt(200, HEAD, "101")],
            vec![],
        );
        let next = FakeStarter::new();
        let got = run_keep(&w, &gh2, &next, &Parts::good());
        assert_eq!(got, end(0, RunEndReason::Built), "{name}: {:?}", names(&w));
        assert_eq!(next.doctor_watched_count(), 1, "{name}");
        assert!(next.calls().is_empty(), "{name}");
        assert!(ruling_read(&w), "{name}");
    }
}

/// A pending accept request (decision 16): one written during the check's wait, and one found at
/// the start of a run with the step owed, is carried by the check's request and applied
/// (`config_accepted`, the request removed); an `accepted` line for a request the driver did not
/// give stops for the owner, as for a session.
#[test]
fn login_check_carries_an_accept_request() {
    let accepted = |nonce: &str| DoctorRun {
        accepted: Some(Accepted {
            nonce: nonce.to_string(),
            paths: "~/.claude/settings.json".into(),
            received: RECEIVED.into(),
        }),
        result: login_answer(&[]).result,
        unjournaled: None,
    };
    // Written during the wait.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_doctor_run(login_answer(&[("gh login", "unreachable")]));
    starter.push_doctor_run(accepted(NONCE));
    let paths = w.paths.clone();
    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || write_accept_request(&paths)));
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(!w.paths.accept_config().exists());
    assert!(events(&w).iter().any(|e| matches!(
        &e.event,
        Event::ConfigAccepted { paths, .. } if paths == "~/.claude/settings.json"
    )));
    // Found at the start of a run, the step owed.
    let w = world(&["07"]);
    let mut gh = ruled_with_receipt(&w);
    comments_at(
        &mut gh,
        0,
        vec![ruling(), receipt(200, HEAD, "101")],
        vec![],
    );
    owed_step(&w, Some(0));
    write_accept_request(&w.paths);
    let starter = FakeStarter::new();
    starter.push_doctor_run(accepted(NONCE));
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(!w.paths.accept_config().exists());
    assert!(
        events(&w)
            .iter()
            .any(|e| matches!(&e.event, Event::ConfigAccepted { .. }))
    );
    assert!(ruling_read(&w));
    assert!(starter.calls().is_empty());
    // DOCTOR_ACCEPTED: the root step accepted a request the driver did not give.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_doctor_run(accepted("ffffffffffffffffffffffffffffffff"));
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(
        detail.contains("for an accept request the driver did not give"),
        "{detail}"
    );
    assert!(!ruling_read(&w));
}

/// The root step's refusal stops with the reason a session would get, its text passed through
/// (R4-10, C8): a changed configuration (`config_changed`), a user manager (`user_manager`). The
/// build user's own `refused` line is not trusted: `unclear`, the third in a row a stop, each
/// with its own message.
#[test]
fn login_check_refusals() {
    // Refused by the root step.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_doctor_run(DoctorRun {
        accepted: None,
        result: Err(DoctorFailure::Refused(
            "the build user's configuration changed: ~/.claude/settings.json".into(),
        )),
        unjournaled: None,
    });
    run_keep(&w, &gh, &starter, &Parts::good());
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::ConfigChanged);
    assert!(
        detail.contains("the root step refused the login check after session 1: the build user's configuration changed: ~/.claude/settings.json"),
        "{detail}"
    );
    assert!(!ruling_read(&w));
    // Refused while the build user lingers.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_doctor_run(DoctorRun {
        accepted: None,
        result: Err(DoctorFailure::Refused(
            "user_manager: the build user builder lingers".into(),
        )),
        unjournaled: None,
    });
    let mut lingering = common::no_user_manager();
    lingering.linger = Ok(true);
    let parts = Parts {
        probe: FakeProbe(
            Scripted::new(vec![]),
            Scripted::new(vec![]),
            Scripted::new(vec![common::no_user_manager(), lingering]),
        ),
        ..Parts::good()
    };
    run_keep(&w, &gh, &starter, &parts);
    assert_eq!(owner_event(&w).0, OwnerReason::UserManager);
    // The build user's side said refused: unclear, three times, then a stop.
    let w = world(&["07"]);
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    for _ in 0..3 {
        starter.push_doctor_run(DoctorRun {
            accepted: None,
            result: Err(DoctorFailure::LateRefused("SECRET-REASON".into())),
            unjournaled: None,
        });
    }
    run_keep(&w, &gh, &starter, &Parts::good());
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::SessionLogin);
    assert!(
        detail.contains("refused the doctor request (its own line, unverified)"),
        "{detail}"
    );
    assert!(!detail.contains("SECRET"), "{detail}");
}

/// The driver killed at each point of the step (after the session, during the login check's
/// wait, during the look, before the marking was saved): the next run makes the login check
/// first, before any look, merge or session.
#[test]
fn killed_in_the_step_checks_first() {
    for exit in [None, Some(0), Some(1)] {
        let w = world(&["07"]);
        let mut gh = ruled_with_receipt(&w);
        comments_at(
            &mut gh,
            0,
            vec![ruling(), receipt(200, HEAD, "101")],
            vec![],
        );
        owed_step(&w, exit);
        let order = RefCell::new(Vec::new());
        struct Order<'a> {
            inner: FakeStarter,
            order: &'a RefCell<Vec<&'static str>>,
        }
        impl SessionStarter for Order<'_> {
            fn update(
                &self,
                build: &str,
                area: &str,
                watch: &dyn Fn() -> Option<Interrupt>,
                now: &dyn Fn() -> String,
            ) -> Result<UpdateRun, StartError> {
                self.inner.update(build, area, watch, now)
            }
            fn session(
                &self,
                build: &str,
                area: &str,
                body: &Body,
                log: &Path,
                watch: &dyn Fn() -> Option<Interrupt>,
                now: &dyn Fn() -> String,
            ) -> Result<SessionRun, StartError> {
                self.order.borrow_mut().push("session");
                self.inner.session(build, area, body, log, watch, now)
            }
            fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
                self.inner.doctor(build)
            }
            fn doctor_watched(
                &self,
                build: &str,
                watch: &dyn Fn() -> Option<Interrupt>,
                now: &dyn Fn() -> String,
            ) -> DoctorRun {
                self.order.borrow_mut().push("check");
                self.inner.doctor_watched(build, watch, now)
            }
        }
        let starter = Order {
            inner: FakeStarter::new(),
            order: &order,
        };
        starter
            .inner
            .push_doctor_run(login_answer(&[("gh login", "rejected")]));
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, end(3, RunEndReason::Owner), "{exit:?}");
        assert_eq!(*order.borrow(), ["check"], "{exit:?}");
        // No look either: nothing of GitHub was read before the check stopped the run.
        assert!(gh.calls().is_empty(), "{exit:?}: {:?}", gh.calls());
        assert!(gh.comment_reads().is_empty(), "{exit:?}");
        assert!(!ruling_read(&w));
        assert!(w.paths.after_session().exists());
    }
}

/// A `409 Head branch was modified` twice in a row (review M1): `changed` both times; the fresh
/// pass between them reads what the PR changes and the checks again before its merge call, and only then
/// does a session follow. No merge is ever sent without every check.
#[test]
fn moved_at_merge_twice() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    let moved = || {
        Err(GhError {
            status: Some(409),
            message: "Head branch was modified. Review and try the merge again.".into(),
            kind: GhErrorKind::Other,
        })
    };
    gate_passes(&mut gh, &w.cfg, "07", vec![moved(), moved(), merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built), "{:?}", names(&w));
    assert_eq!(wait_reasons(&w), ["changed", "changed"]);
    let calls = gh.calls();
    let puts: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, (m, p, _))| *m == Method::Put && p.ends_with("/merge"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(puts.len(), 3);
    for pair in puts.windows(2) {
        let between = &calls[pair[0]..pair[1]];
        assert!(
            between.iter().any(|(_, p, _)| gathered(p))
                && between.iter().any(|(_, p, _)| p.contains("/check-runs?")),
            "a merge call without every check"
        );
    }
    // The session came after the second `changed`, before the third merge call.
    assert_eq!(starter.calls().len(), 1);
}

// ---- the organisation's settings not loaded (0.2.0, Task 13, fix round 1) ----

/// Claude Code's whole log when it will not start because the organisation's settings could
/// not be loaded (2.1.330, `tests/claude-api/` rows `settings-500`, `settings-stall`,
/// `settings-401`): no stream-json, one stderr line.
fn settings_not_loaded() -> Vec<String> {
    vec![
        "factoryctl: ready".to_string(),
        format!(
            "{} Run `claude auth login` to re-authenticate, check your network connection, or \
             contact your administrator.",
            factoryctl::session::SETTINGS_NOT_LOADED
        ),
    ]
}

/// (a) That ending skips the login check after its session (the build user's `doctor` would
/// find the same fetch failing, `organisation policy` unclear, and stop the run in three
/// minutes): the outage's capped wait starts at once, not counted, and the next session runs.
/// The login check after the session that worked still runs.
#[test]
fn settings_not_loaded_skips_the_login_check() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    merges_after(&mut gh, &w.cfg, 2);
    let starter = Timed::new(&w);
    starter.push(18, 1, &settings_not_loaded());
    starter.push(80, 1, &settings_not_loaded());
    starter.push(600, 0, &worked());
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls.get(), 3);
    assert_eq!(used(&w, "07"), 1);
    let ws = waits(&w);
    assert_eq!(ws.len(), 2, "{ws:?}");
    assert!(ws.iter().all(|w| w.1 == WaitWhy::Service && !w.2), "{ws:?}");
    // Only the session that worked was followed by a login check.
    assert_eq!(starter.inner.doctor_watched_count(), 1);
}

/// (b) Any other outage keeps the login check: three `unclear` answers stop the run for the
/// owner (`session_login`), as before.
#[test]
fn another_outage_keeps_the_login_check() {
    let org = factoryctl::driver::ORGANISATION_POLICY;
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(200, 1, &outage(0));
    for _ in 0..3 {
        starter
            .inner
            .push_doctor_run(login_answer(&[(org, "unclear")]));
    }
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::SessionLogin);
    assert!(detail.contains("3 times in a row"), "{detail}");
    assert_eq!(starter.calls.get(), 1);
    assert!(waits(&w).is_empty());
}

/// (c) That ending again and again: waited out until the area's cap, then the run ends as at
/// any cap (`wait_used_up`, exit 4), the sessions not counted, and no login check made.
#[test]
fn settings_not_loaded_until_the_cap() {
    let mut w = world(&["07"]);
    w.cfg.sessions.limit_wait_hours = 1;
    w.cfg.sessions.wait_minutes = 0; // the fallback is 15 minutes
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    for _ in 0..10 {
        starter.push(18, 1, &settings_not_loaded());
    }
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::WaitUsedUp));
    assert_eq!(used(&w, "07"), 0);
    assert_eq!(waited(&w, "07"), 60);
    assert!(starter.calls.get() <= 4, "{}", starter.calls.get());
    assert!(waits(&w).iter().all(|w| w.1 == WaitWhy::Service && !w.2));
    assert_eq!(starter.inner.doctor_watched_count(), 0);
}

/// That ending still has the login check's process check: a process of the build user left
/// after the session stops the run for the owner, before any wait.
#[test]
fn settings_not_loaded_keeps_the_process_check() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(18, 1, &settings_not_loaded());
    let parts = Parts {
        probe: FakeProbe(
            Scripted::new(vec![Ok(vec![]), Ok(vec![]), Ok(vec![4242])]),
            Scripted::new(vec![]),
            Scripted::new(vec![]),
        ),
        ..Parts::good()
    };
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::StrayProcess);
    assert!(detail.contains("after session 1: 4242"), "{detail}");
    assert!(waits(&w).is_empty());
    assert_eq!(starter.inner.doctor_watched_count(), 0);
}

/// A starter that stamps the scripted `accepted` line from the `now` it is given, as the real
/// client does when it reads the line.
struct StampsAccepted<'a> {
    inner: &'a dyn SessionStarter,
}

impl SessionStarter for StampsAccepted<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        let mut r = self.inner.session(build, area, body, log, watch, now)?;
        if let Some(a) = r.accepted.as_mut() {
            a.received = now();
        }
        Ok(r)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
}

/// 0.2.2 (#58): the time the log gives for the accepted baseline is the driver's clock as it was
/// handed to the session client, in the events' own format.
#[test]
fn config_accepted_received_comes_from_the_drivers_clock() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    request_at_session(&w, &starter, format!("nonce {NONCE}\n"));
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, ".claude/settings.json"),
            unjournaled: None,
        },
        &[],
    );
    let stamping = StampsAccepted { inner: &starter };
    let want = factoryctl::events::rfc3339(w.clock.now());
    run(&w, gh, &stamping, &Parts::good(), None);
    assert!(
        events(&w).iter().any(|e| matches!(&e.event,
            Event::ConfigAccepted { received: Some(r), .. } if *r == want)),
        "{want}"
    );
}

// ---- the order before each session (0.3.0, #72) ----

const OLDER: &str = "c0ffee0000000000000000000000000000000001";

/// The checkout is only behind the base branch, at [`OLDER`].
fn behind() -> Result<Checked, TamperFailure> {
    Ok(Checked::Behind {
        head: OLDER.into(),
        links: vec![],
    })
}

fn moved() -> Updated {
    Updated::Moved {
        from: OLDER.into(),
        to: HEAD.into(),
    }
}

fn parts_with(tamper: Vec<Result<Checked, TamperFailure>>) -> Parts {
    Parts {
        tamper: FakeTamper::new(tamper),
        ..Parts::good()
    }
}

/// What the update said it did to the area's worktree goes into the session's log, before the
/// session's own output, as the build user's side's word (final review, item 4); an update that
/// says nothing of it adds no line. Here the clock does not move, so the update's log and the
/// session's are one file, which holds the line once.
#[test]
fn the_update_s_worktree_line_is_in_the_session_log() {
    const SAID: &str = "update: worktree /w/m39-area-07: found and left as it is";
    for said in [Some(SAID), None] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update_run(Ok(UpdateRun {
            accepted: None,
            answer: Ok(Updated::Current),
            unjournaled: None,
            worktree: said.map(str::to_string),
        }));
        starter.push_session(exited(0), &["{\"type\":\"result\"}"]);
        run(&w, gh, &starter, &Parts::good(), None);
        let log = w.paths.session_log("07", w.clock.now());
        let text = std::fs::read_to_string(&log).unwrap();
        let line = format!("factoryctl-driver: the update said: {SAID}\n");
        match said {
            Some(_) => {
                assert!(text.starts_with(&line), "{text}");
                assert_eq!(text.matches(&line).count(), 1, "{text}");
                assert!(text.contains("result"), "{text}");
            }
            None => assert!(!text.contains("the update said"), "{text}"),
        }
    }
}

/// An update whose answer is `Current`, saying `said` of the worktree.
fn said_update(said: Option<&str>) -> Result<UpdateRun, StartError> {
    Ok(UpdateRun {
        accepted: None,
        answer: Ok(Updated::Current),
        unjournaled: None,
        worktree: said.map(str::to_string),
    })
}

/// The text of each session log of area 07, oldest first.
fn logs_in_order(w: &World) -> Vec<String> {
    let logs = w.paths.session_logs(Some("07")).unwrap();
    logs.iter()
        .map(|(_, path)| std::fs::read_to_string(path).unwrap())
        .collect()
}

/// The clock moves during the update, as on a server (the server test's area 20), so the update's
/// log and the session's are two files: each has the line, and the session's starts with it.
#[test]
fn the_update_s_worktree_line_is_copied_to_the_session_s_own_log() {
    const SAID: &str = "update: worktree /w/m39-area-07: found and left as it is";
    for said in [Some(SAID), None] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update_run(said_update(said));
        starter.push_session(exited(0), &["{\"type\":\"result\"}"]);
        let on = |_| w.clock.advance(MINUTE);
        let at = AtUpdate {
            inner: &starter,
            on: &on,
        };
        run(&w, gh, &at, &Parts::good(), None);
        let logs = logs_in_order(&w);
        let session = logs.last().unwrap();
        assert!(session.contains("result"), "{session}");
        let line = format!("factoryctl-driver: the update said: {SAID}\n");
        match said {
            Some(_) => {
                assert_eq!(logs.len(), 2, "{logs:?}");
                assert_eq!(logs[0], line);
                assert!(session.starts_with(&line), "{session}");
                assert_eq!(session.matches(&line).count(), 1, "{session}");
            }
            None => assert!(!logs.concat().contains("the update said"), "{logs:?}"),
        }
    }
}

/// The retry of a session that did not reach the service updates again, into the session's log:
/// that log has the line of each update, each once, the first before the session.
#[test]
fn the_retry_s_update_line_is_in_the_session_log_once() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update_run(said_update(Some("update: worktree /w: made")));
    starter.push_update_run(said_update(Some("update: worktree /w: left")));
    starter.push_session_err("cannot connect: refused");
    starter.push_session(exited(0), &[]);
    let on = |_| w.clock.advance(MINUTE);
    let at = AtUpdate {
        inner: &starter,
        on: &on,
    };
    run(&w, gh, &at, &Parts::good(), None);
    assert_eq!(starter.update_count(), 2);
    let logs = logs_in_order(&w);
    let session = logs.last().unwrap();
    assert!(
        session.starts_with("factoryctl-driver: the update said: update: worktree /w: made\n"),
        "{session}"
    );
    assert!(
        session.ends_with("factoryctl-driver: the update said: update: worktree /w: left\n"),
        "{session}"
    );
    assert_eq!(session.matches("the update said").count(), 2, "{session}");
}

/// A build of one area and one session, no pull request: a run that starts its session ends on
/// the limit.
fn one_session() -> (World, FakeGh) {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    (w, gh)
}

/// `session_started`'s effort level (#123), as the driver works it out from the build's config and
/// the tool's own settings: the build's level wins, the server's is the fallback, and with a tool
/// config that cannot be read the field is left out (final review, item 3).
#[test]
fn session_started_names_the_effort_level() {
    use factoryctl::config::{Effort, EffortFrom};
    use factoryctl::events::SessionEffort;
    let server = format!(
        "{}[sessions]\neffort = \"high\"\n",
        tool_text("keep_days = 3650")
    );
    // Each case: its name, the build's level, the tool config's text (`None` as the world has
    // it, empty for no file), and the field wanted.
    type Case<'a> = (
        &'a str,
        Option<Effort>,
        Option<&'a str>,
        Option<SessionEffort>,
    );
    let cases: [Case; 4] = [
        (
            "the build's level wins",
            Some(Effort::Low),
            Some(&server),
            Some(SessionEffort {
                level: Effort::Low,
                from: EffortFrom::Build,
            }),
        ),
        (
            "the server's as the fallback",
            None,
            Some(&server),
            Some(SessionEffort {
                level: Effort::High,
                from: EffortFrom::Server,
            }),
        ),
        ("neither: left out", None, None, None),
        (
            "the tool config cannot be read",
            Some(Effort::Low),
            Some(""),
            None,
        ),
    ];
    for (name, build, tool, want) in cases {
        let (mut w, gh) = one_session();
        w.cfg.sessions.effort = build;
        match tool {
            Some("") => std::fs::remove_file(&w.tool_config).unwrap(),
            Some(text) => std::fs::write(&w.tool_config, text).unwrap(),
            None => {}
        }
        let starter = FakeStarter::new();
        starter.push_session(exited(0), &[]);
        run(&w, gh, &starter, &Parts::good(), None);
        let got = events(&w)
            .into_iter()
            .find_map(|e| match e.event {
                Event::SessionStarted { effort, .. } => Some(effort),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name}: no session_started: {:?}", names(&w)));
        assert_eq!(got, want, "{name}");
    }
}

/// No session was started or counted.
fn assert_no_session(w: &World, starter: &FakeStarter, name: &str) {
    assert!(starter.calls().is_empty(), "{name}");
    assert_eq!(used(w, "07"), 0, "{name}");
    assert!(
        !names(w).contains(&"session_started".to_string()),
        "{name}: {:?}",
        names(w)
    );
}

fn count_of(w: &World, event: &str) -> usize {
    names(w).iter().filter(|n| *n == event).count()
}

/// The text of every session log of area 07.
fn session_logs(w: &World) -> String {
    let log = w.paths.session_log("07", w.clock.now());
    let Ok(files) = std::fs::read_dir(log.parent().unwrap()) else {
        return String::new();
    };
    files
        .map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap())
        .collect()
}

/// A starter that calls `on` with the call's number (from 1) as each update is sent.
struct AtUpdate<'a> {
    inner: &'a FakeStarter,
    on: &'a dyn Fn(usize),
}

impl SessionStarter for AtUpdate<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        (self.on)(self.inner.update_count() + 1);
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        self.inner.session(build, area, body, log, watch, now)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> DoctorRun {
        self.inner.doctor_watched(build, watch, now)
    }
}

/// The owner changed a protected file on the base branch: the update comes after the process
/// check and before the tamper check, the move is logged and not notified, and the session
/// starts.
#[test]
fn owner_change_on_the_base_branch_reaches_the_build() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update(Ok(moved()));
    starter.push_session(exited(0), &[]);
    let parts = parts_with(vec![Ok(current(&[]))]);
    let seen = RefCell::new(Vec::new());
    let on = |_| {
        seen.borrow_mut().push((
            parts.probe.2.calls(),
            parts.probe.1.calls(),
            parts.probe.0.calls(),
            parts.tamper.0.calls(),
            used(&w, "07"),
        ));
    };
    let hooked = AtUpdate {
        inner: &starter,
        on: &on,
    };
    let got = run(&w, gh, &hooked, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(*seen.borrow(), [(1, 1, 1, 0, 0)]);
    assert_eq!(parts.tamper.0.calls(), 1);
    assert_eq!(starter.calls().len(), 1);
    let want = Event::CheckoutUpdated {
        from: OLDER.into(),
        to: HEAD.into(),
    };
    assert_eq!(events(&w).iter().filter(|e| e.event == want).count(), 1);
    assert_eq!(count_of(&w, "stopped_for_owner"), 0);
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        !sent.iter().any(|(_, m)| m.contains("checkout")),
        "{sent:?}"
    );
}

/// An update that moved the checkout is logged whatever the check then says; one that found
/// nothing to move logs nothing.
#[test]
fn moves_are_logged_whatever_the_check_says() {
    for (answer, want) in [(moved(), 1), (Updated::Current, 0)] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(Ok(answer));
        let parts = parts_with(vec![Err(TamperFailure::Problems(vec![
            "CLAUDE.md differs from main on GitHub".into(),
        ]))]);
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner));
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::Tamper);
        // The detail names the checkout, as the advice says.
        let want_detail = format!(
            "{}: CLAUDE.md differs from main on GitHub",
            w.cfg.checkout.display()
        );
        assert_eq!(detail, want_detail);
        assert_eq!(count_of(&w, "checkout_updated"), want);
        assert_no_session(&w, &starter, "tamper");
    }
}

/// An update that did not work, on a checkout the check passes: the session starts at once, and
/// why is noted once, in its log only.
#[test]
fn failed_update_of_a_current_checkout_starts_the_session() {
    let rows: Vec<(&str, common::UpdateAnswer)> = vec![
        (
            "the fetch failed",
            Ok(UpdateRun {
                accepted: None,
                answer: Ok(Updated::FetchFailed("no route to host".into())),
                unjournaled: None,
                worktree: None,
            }),
        ),
        (
            "no answer",
            Ok(UpdateRun {
                accepted: None,
                answer: Err("no route to host".into()),
                unjournaled: None,
                worktree: None,
            }),
        ),
        (
            "the reply was lost",
            Err(StartError::AfterConnect("no route to host".into())),
        ),
        (
            "not moved",
            Ok(UpdateRun {
                accepted: None,
                answer: Ok(Updated::NotMoved("no route to host".into())),
                unjournaled: None,
                worktree: None,
            }),
        ),
    ];
    for (name, update) in rows {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update_run(update);
        starter.push_session(exited(0), &[]);
        let parts = Parts::good();
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "{name}");
        assert_eq!(starter.calls().len(), 1, "{name}");
        assert_eq!(starter.update_count(), 1, "{name}");
        assert!(w.clock.sleeps().is_empty(), "{name}");
        let logs = session_logs(&w);
        assert_eq!(
            logs.matches("no route to host").count(),
            1,
            "{name}: {logs}"
        );
        assert_eq!(count_of(&w, "checkout_updated"), 0, "{name}");
        let sent = parts.notifier.sent.lock().unwrap().clone();
        assert!(
            !sent.iter().any(|(_, m)| m.contains("no route")),
            "{name}: {sent:?}"
        );
    }
}

/// The answer is the build user's side's own word, so after every update, whatever it says, the
/// processes are looked at again before the tamper check: one found could change the checkout
/// during it.
#[test]
fn process_after_the_update_stops() {
    let rows: Vec<(&str, Result<Updated, String>)> = vec![
        ("current", Ok(Updated::Current)),
        ("moved", Ok(moved())),
        ("fetch failed", Ok(Updated::FetchFailed("down".into()))),
        ("not moved", Ok(Updated::NotMoved("dirty".into()))),
        ("no answer", Err("no answer within 600 seconds".into())),
    ];
    for (name, answer) in rows {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(answer);
        let parts = Parts {
            probe: FakeProbe(
                Scripted::new(vec![Ok(vec![]), Ok(vec![4242])]),
                Scripted::new(vec![]),
                Scripted::new(vec![]),
            ),
            ..Parts::good()
        };
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::StrayProcess, "{name}");
        assert!(detail.contains("4242"), "{name}: {detail}");
        assert_eq!(parts.tamper.0.calls(), 0, "{name}");
        assert_no_session(&w, &starter, name);
    }
}

/// The update failed and the checkout is behind: three tries a minute apart, each after the
/// process check, then GitHub's capped wait, and the same again. No session is counted before
/// the one that starts.
#[test]
fn failed_update_of_a_checkout_behind_is_waited_out() {
    for failure in [Ok(Updated::FetchFailed("down".into())), Err("down".into())] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        for _ in 0..3 {
            starter.push_update(failure.clone());
        }
        starter.push_update(Ok(moved()));
        starter.push_session(exited(0), &[]);
        let parts = parts_with(vec![behind(), behind(), behind(), Ok(current(&[]))]);
        let seen = RefCell::new(Vec::new());
        let on = |n| {
            seen.borrow_mut()
                .push((n, w.clock.sleeps().len(), used(&w, "07")));
        };
        let hooked = AtUpdate {
            inner: &starter,
            on: &on,
        };
        let got = run(&w, gh, &hooked, &parts, None);
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
        assert_eq!(starter.update_count(), 4);
        assert_eq!(seen.borrow()[..3], [(1, 0, 0), (2, 1, 0), (3, 2, 0)]);
        assert_eq!(seen.borrow()[3].2, 0);
        assert_eq!(w.clock.sleeps()[..2], [MINUTE, MINUTE]);
        let ws = waits(&w);
        assert_eq!(ws.len(), 1, "{ws:?}");
        assert_eq!(ws[0].1, WaitWhy::Github);
        assert!(events(&w).iter().any(|e| matches!(&e.event,
            Event::SessionWaitStarted { detail, .. }
                if detail.contains("behind main") && detail.contains("down"))));
        assert_eq!(starter.calls().len(), 1);
        assert_eq!(count_of(&w, "stopped_for_owner"), 0);
    }
}

/// The wait's words say what failed: an update that gave no answer is the session service's, not
/// GitHub's (final review, M3); a failed fetch may be GitHub's.
#[test]
fn failed_update_wait_says_what_failed() {
    let rows: Vec<(&str, Result<Updated, String>, bool)> = vec![
        (
            "no answer",
            Err("no answer within 600 seconds".into()),
            true,
        ),
        (
            "fetch failed",
            Ok(Updated::FetchFailed("down".into())),
            false,
        ),
    ];
    for (name, failure, update) in rows {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        for _ in 0..3 {
            starter.push_update(failure.clone());
        }
        starter.push_update(Ok(moved()));
        starter.push_session(exited(0), &[]);
        let parts = parts_with(vec![behind(), behind(), behind(), Ok(current(&[]))]);
        run(&w, gh, &starter, &parts, None);
        let detail = events(&w)
            .iter()
            .find_map(|e| match &e.event {
                Event::SessionWaitStarted { detail, .. } => Some(detail.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{name}: no wait"));
        let said = "the update before the session gave no answer, not GitHub";
        assert_eq!(detail.contains(said), update, "{name}: {detail}");
        assert!(detail.contains("behind main"), "{name}: {detail}");
    }
}

/// With the area's waiting used up, a checkout that stays behind ends the run as every other
/// GitHub wait does, no session counted.
#[test]
fn failed_update_waits_are_charged() {
    let (mut w, gh) = one_session();
    w.cfg.sessions.limit_wait_hours = 2;
    let starter = FakeStarter::new();
    for _ in 0..20 {
        starter.push_update(Ok(Updated::FetchFailed("down".into())));
    }
    let got = run(&w, gh, &starter, &parts_with(vec![behind()]), None);
    assert_eq!(got, end(4, RunEndReason::WaitUsedUp));
    assert_eq!(waits(&w).len(), 2);
    assert_eq!(starter.update_count(), 9);
    assert_no_session(&w, &starter, "cap");
}

/// The base branch moved just after an update that worked: one more update and check at once.
/// Still behind, the owner, said as what it is.
#[test]
fn behind_after_a_successful_update() {
    for first in [moved(), Updated::Current] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(Ok(first.clone()));
        starter.push_update(Ok(moved()));
        starter.push_session(exited(0), &[]);
        let parts = parts_with(vec![behind(), Ok(current(&[]))]);
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
        assert_eq!(starter.update_count(), 2);
        assert_eq!(starter.calls().len(), 1);
        assert!(w.clock.sleeps().is_empty());

        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(Ok(first));
        starter.push_update(Ok(Updated::Current));
        let got = run(&w, gh, &starter, &parts_with(vec![behind()]), None);
        assert_eq!(got, end(3, RunEndReason::Owner));
        assert_eq!(starter.update_count(), 2);
        assert!(w.clock.sleeps().is_empty());
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::Tamper);
        assert!(
            detail.contains("the checkout is behind main (at c0ffee000000)"),
            "{detail}"
        );
        assert_no_session(&w, &starter, "still behind");
    }
}

/// The fast-forward was refused: the stop says why the checkout did not move, whether it is
/// behind or changed, and nothing is tried again.
#[test]
fn refused_fast_forward_says_why() {
    let problems = Err(TamperFailure::Problems(vec![
        "CLAUDE.md differs from main on GitHub".into(),
    ]));
    for (name, check, want) in [
        ("behind", behind(), "behind main"),
        ("changed", problems, "CLAUDE.md differs"),
    ] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(Ok(Updated::NotMoved("it is on branch topic".into())));
        let got = run(&w, gh, &starter, &parts_with(vec![check]), None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::Tamper, "{name}");
        assert!(
            detail.contains(want) && detail.contains("it is on branch topic"),
            "{name}: {detail}"
        );
        assert_eq!(starter.update_count(), 1, "{name}");
        assert_no_session(&w, &starter, name);
    }
}

/// The root step refused the update: its own stop reason, before any check of the checkout, and
/// a pending accept request is withdrawn as after a refused session.
#[test]
fn update_refused_by_the_root_step() {
    for (why, want) in [
        (
            "the build user's configuration changed",
            OwnerReason::ConfigChanged,
        ),
        ("builds_clash: two configs", OwnerReason::BuildsClash),
        // The word of 0.2.0 to 0.3.0 is no longer the root step's: a changed configuration.
        ("several_builds: two configs", OwnerReason::ConfigChanged),
        ("user_manager: builder lingers", OwnerReason::UserManager),
        ("groups: shared", OwnerReason::Config),
        // 0.3.0, #94: the tool's own config cannot be used (final review M-15).
        (
            "tool_config: /etc/factoryctl/factoryctl.toml: [logs] is missing",
            OwnerReason::Config,
        ),
        // 0.3.0, #94: `stop_on_write_failure = true` and the entry not written: the run stops
        // before the session is counted.
        (
            "journal: the root step's decision could not be written to factoryctl's journal: no \
             journal socket",
            OwnerReason::Journal,
        ),
        // A refusal not written to the journal stays its own refusal.
        (
            "builds_clash: two configs (this decision was not written to factoryctl's \
             journal: no journal socket)",
            OwnerReason::BuildsClash,
        ),
    ] {
        let (w, gh) = one_session();
        write_accept_request(&w.paths);
        let starter = FakeStarter::new();
        starter.push_update_run(Err(StartError::Refused(why.into())));
        let parts = Parts::good();
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{why}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, want, "{why}");
        assert!(detail.contains(why), "{why}: {detail}");
        assert_eq!(starter.update_count(), 1, "{why}");
        assert_eq!(parts.tamper.0.calls(), 0, "{why}");
        assert!(!w.paths.accept_config().exists(), "{why}");
        assert_withdrawal_notified(&w, &parts, why);
        assert_no_session(&w, &starter, why);
    }
}

/// The socket could not be reached for the update: once more a minute later, then `config`.
#[test]
fn update_socket_unreachable() {
    let unreachable = || Err(StartError::NotConnected("cannot connect: refused".into()));
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update_run(unreachable());
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.update_count(), 2);
    assert_eq!(w.clock.sleeps(), [MINUTE]);
    // Nothing was checked after the first.
    assert_eq!(parts.tamper.0.calls(), 1);

    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update_run(unreachable());
    starter.push_update_run(unreachable());
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(
        detail.contains("/run/factoryctl/session-m39.sock") && detail.contains("refused"),
        "{detail}"
    );
    assert_eq!(starter.update_count(), 2);
    assert_eq!(w.clock.sleeps(), [MINUTE]);
    assert_eq!(parts.tamper.0.calls(), 0);
    assert_no_session(&w, &starter, "twice");
}

/// A pending accept request goes with the update: spent and logged once, used or not, even when
/// the update then gave no answer.
#[test]
fn update_spends_the_accept_request() {
    for answer in [
        Ok(Updated::Current),
        Err("the connection ended".to_string()),
    ] {
        let (w, gh) = one_session();
        write_accept_request(&w.paths);
        let starter = FakeStarter::new();
        starter.push_update_run(Ok(UpdateRun {
            accepted: accepted(NONCE, ".claude/settings.json"),
            answer,
            unjournaled: None,
            worktree: None,
        }));
        starter.push_session(exited(0), &[]);
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
        assert_eq!(starter.calls().len(), 1);
        assert!(!w.paths.accept_config().exists());
        assert_eq!(count_of(&w, "config_accepted"), 1);
        assert_eq!(count_of(&w, "config_accept_withdrawn"), 0);
        let names = names(&w);
        let at = |n: &str| names.iter().position(|x| x == n).unwrap();
        assert!(at("config_accepted") < at("session_started"), "{names:?}");
    }

    let (w, gh) = one_session();
    write_accept_request(&w.paths);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    run(&w, gh, &starter, &parts, None);
    assert!(!w.paths.accept_config().exists());
    assert_withdrawal_notified(&w, &parts, "not used");
    assert_eq!(count_of(&w, "config_accepted"), 0);
    assert_eq!(starter.calls().len(), 1);
}

/// The root step accepted for a request the driver did not give: the owner, no session counted.
#[test]
fn update_accepting_another_request_stops() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update_run(Ok(UpdateRun {
        accepted: accepted(NONCE, ".claude/settings.json"),
        answer: Ok(Updated::Current),
        unjournaled: None,
        worktree: None,
    }));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("did not give"), "{detail}");
    assert_no_session(&w, &starter, "another request");
}

/// `stop abort`, a signal or `stop session` during the update ends the run: no check, no other
/// update, no session.
#[test]
fn stop_during_the_update() {
    let rows = [
        (Some(Interrupt::Abort), end(0, RunEndReason::StopAbort)),
        (Some(Interrupt::Signal), end(1, RunEndReason::Interrupted)),
        (None, end(0, RunEndReason::StopSession)),
    ];
    for (interrupt, want) in rows {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(Err("the driver ended the update".into()));
        let parts = parts_with(vec![behind()]);
        let on = |_| match interrupt {
            Some(i) => {
                w.clock.interrupt.set(Some(i));
                w.clock.interrupt_now.set(true);
            }
            None => write_stop(&w.paths, StopMode::Session).unwrap(),
        };
        let hooked = AtUpdate {
            inner: &starter,
            on: &on,
        };
        let got = run(&w, gh, &hooked, &parts, None);
        assert_eq!(got, want, "{interrupt:?}");
        assert_eq!(starter.update_count(), 1, "{interrupt:?}");
        assert_eq!(parts.tamper.0.calls(), 0, "{interrupt:?}");
        assert!(w.clock.sleeps().is_empty(), "{interrupt:?}");
        assert_eq!(count_of(&w, "stopped_for_owner"), 0, "{interrupt:?}");
        assert_no_session(&w, &starter, "stopped");
    }
}

/// A stop during the minute between two tries is obeyed before the next.
#[test]
fn stop_between_two_updates() {
    for (failure, check) in [
        (
            Ok(UpdateRun {
                accepted: None,
                answer: Ok(Updated::FetchFailed("down".into())),
                unjournaled: None,
                worktree: None,
            }),
            behind(),
        ),
        (Err(StartError::NotConnected("refused".into())), behind()),
        (
            Ok(UpdateRun {
                accepted: None,
                answer: Ok(Updated::Current),
                unjournaled: None,
                worktree: None,
            }),
            Err(TamperFailure::Unreachable("down".into())),
        ),
    ] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update_run(failure);
        let paths = w.paths.clone();
        *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
            write_stop(&paths, StopMode::Session).unwrap();
        }));
        let got = run(&w, gh, &starter, &parts_with(vec![check]), None);
        assert_eq!(got, end(0, RunEndReason::StopSession));
        assert_eq!(starter.update_count(), 1);
        assert_eq!(w.clock.sleeps(), [MINUTE]);
        assert_no_session(&w, &starter, "stopped");
    }
}

/// Every other update starts again at the process check: a git of an update the driver gave up
/// on may still run.
#[test]
fn every_update_comes_after_the_process_check() {
    for (name, first) in [
        ("a failed fetch", Ok(Updated::FetchFailed("down".into()))),
        ("behind after a move", Ok(moved())),
    ] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(first);
        let parts = Parts {
            probe: FakeProbe(
                Scripted::new(vec![Ok(vec![]), Ok(vec![]), Ok(vec![4242])]),
                Scripted::new(vec![]),
                Scripted::new(vec![]),
            ),
            ..parts_with(vec![behind()])
        };
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        assert_eq!(owner_event(&w).0, OwnerReason::StrayProcess, "{name}");
        assert_eq!(starter.update_count(), 1, "{name}");
        assert_no_session(&w, &starter, name);
    }
}

/// The retry of a session that did not reach the service makes the whole order again: the user
/// manager, the update and the check.
#[test]
fn session_retry_updates_and_checks_again() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update(Ok(Updated::Current));
    starter.push_update(Ok(moved()));
    starter.push_session_err("cannot connect: refused");
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    run(&w, gh, &starter, &parts, None);
    assert_eq!(starter.calls().len(), 2);
    assert_eq!(starter.update_count(), 2);
    assert_eq!(parts.tamper.0.calls(), 2);
    assert_eq!(parts.probe.2.calls(), 2);
    assert_eq!(count_of(&w, "checkout_updated"), 1);
    assert_eq!(used(&w, "07"), 1);

    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update(Ok(Updated::Current));
    starter.push_update_run(Err(StartError::Refused("builds_clash: two".into())));
    starter.push_session_err("cannot connect: refused");
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::BuildsClash);
    assert_eq!(starter.calls().len(), 1);
}

/// A tamper check that never reaches GitHub, with `on` called at its `at`-th call (from 1).
struct DownTamper<'a> {
    passes: usize,
    at: usize,
    calls: Cell<usize>,
    on: &'a dyn Fn(),
}

impl Tamper for DownTamper<'_> {
    fn check(&self) -> Result<Checked, TamperFailure> {
        self.calls.set(self.calls.get() + 1);
        if self.calls.get() == self.at {
            (self.on)();
        }
        if self.calls.get() <= self.passes {
            return Ok(current(&[]));
        }
        Err(TamperFailure::Unreachable("down".into()))
    }
    fn check_worktree(&self, _: &str, _: Option<&str>) -> Result<Worktree, TamperFailure> {
        Ok(Worktree::Current)
    }
}

/// A stop during the last try of the check is obeyed before GitHub's wait: nothing is charged,
/// no waiting is told, and a used-up cap does not hide it. The same in the retry of a session.
#[test]
fn stop_during_the_last_check_before_the_wait() {
    let stops = [
        (Some(Interrupt::Abort), end(0, RunEndReason::StopAbort)),
        (Some(Interrupt::Signal), end(1, RunEndReason::Interrupted)),
        (None, end(0, RunEndReason::StopSession)),
    ];
    for (stop, want) in stops {
        for (used_up, retry) in [(false, false), (true, false), (false, true)] {
            let name = format!("{stop:?}, used up {used_up}, retry {retry}");
            let (mut w, gh) = one_session();
            w.cfg.sessions.limit_wait_hours = 1;
            // With a minute left a session may still start, but no wait fits.
            let charged = if used_up { 59 } else { 0 };
            Counts::update(&w.paths, |c| {
                c.charge_wait("07", charged);
                Ok::<_, factoryctl::state::StateError>(())
            })
            .unwrap();
            let starter = FakeStarter::new();
            if retry {
                starter.push_session_err("cannot connect: refused");
            }
            let on = || match stop {
                Some(i) => {
                    if i == Interrupt::Abort {
                        write_stop(&w.paths, StopMode::Abort).unwrap();
                    }
                    w.clock.interrupt.set(Some(i));
                    w.clock.interrupt_now.set(true);
                }
                None => write_stop(&w.paths, StopMode::Session).unwrap(),
            };
            let passes = usize::from(retry);
            let tamper = DownTamper {
                passes,
                at: passes + 3,
                calls: Cell::new(0),
                on: &on,
            };
            let parts = Parts::good();
            let got = run_with_tamper(&w, gh, &starter, &parts, &tamper, None);
            assert_eq!(got, want, "{name}");
            assert_eq!(tamper.calls.get(), passes + 3, "{name}");
            assert!(waits(&w).is_empty(), "{name}");
            assert_eq!(read_stop(&w.paths).unwrap(), None, "{name}");
            let left = Counts::load(&w.paths).unwrap().wait_left("07", 1);
            assert_eq!(left, 60 - u64::from(charged), "{name}");
            assert_eq!(used(&w, "07"), u32::from(retry), "{name}");
        }
    }
}

/// A move is logged even when what came of the accept request stops the run.
#[test]
fn move_logged_beside_a_foreign_accept() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update_run(Ok(UpdateRun {
        accepted: accepted(NONCE, ".claude/settings.json"),
        answer: Ok(moved()),
        unjournaled: None,
        worktree: None,
    }));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::Config);
    assert_eq!(count_of(&w, "checkout_updated"), 1);
    assert_no_session(&w, &starter, "a foreign accept");
}

/// Ruling R10: an update that cannot connect withdraws a pending accept request at the first
/// try, once.
#[test]
fn unreachable_update_withdraws_the_accept_request() {
    let (w, gh) = one_session();
    write_accept_request(&w.paths);
    let starter = FakeStarter::new();
    starter.push_update_run(Err(StartError::NotConnected("refused".into())));
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let pending = RefCell::new(Vec::new());
    let on = |_| pending.borrow_mut().push(w.paths.accept_config().exists());
    let hooked = AtUpdate {
        inner: &starter,
        on: &on,
    };
    run(&w, gh, &hooked, &parts, None);
    assert_eq!(*pending.borrow(), [true, false]);
    assert_withdrawal_notified(&w, &parts, "unreachable");
    assert_eq!(session_logs(&w).matches("withdrawn").count(), 1);
    assert_eq!(starter.calls().len(), 1);
}

/// Ruling R12: what the service said is marked as its own unverified word in every detail and
/// notice, on one line, cut to 200 characters, with no login of an address in it; the fixed part
/// stands outside it.
#[test]
fn the_service_s_words_are_marked_and_cut() {
    const SECRET: &str = "XYZZYSECRET";
    let words = format!(
        "cannot read https://bot:{SECRET}@example.com/x?token={SECRET}\nfactoryctl: {}THE-END",
        "a".repeat(400)
    );
    let rows: Vec<(&str, Result<Updated, String>, &str, &str)> = vec![
        (
            "fetch failed",
            Ok(Updated::FetchFailed(words.clone())),
            "session_wait_started",
            "the update's fetch failed; the service said: ",
        ),
        (
            "no answer",
            Err(words.clone()),
            "session_wait_started",
            "the update gave no answer; the service said: ",
        ),
        (
            "not moved",
            Ok(Updated::NotMoved(words.clone())),
            "stopped_for_owner",
            "the update did not move it; the service said: ",
        ),
    ];
    for (name, answer, event, fixed) in rows {
        let (mut w, gh) = one_session();
        w.cfg.sessions.limit_wait_hours = 1;
        let starter = FakeStarter::new();
        for _ in 0..6 {
            starter.push_update(answer.clone());
        }
        let parts = parts_with(vec![behind()]);
        run(&w, gh, &starter, &parts, None);
        let detail = events(&w)
            .iter()
            .map(|e| serde_json::to_value(&e.event).unwrap())
            .find(|v| v["event"] == event)
            .map(|v| v["detail"].as_str().unwrap().to_string())
            .unwrap();
        let (_, rest) = detail.split_once(fixed).expect(&detail);
        let (said, _) = rest.split_once(" (unverified)").expect(&detail);
        assert!(said.starts_with("cannot read https://"), "{name}: {said}");
        assert!(said.contains("@example.com/x"), "{name}: {said}");
        assert_eq!(said.chars().count(), 200, "{name}: {said}");
        let log = std::fs::read_to_string(w.paths.driver_log()).unwrap();
        let sent = format!("{:?}", parts.notifier.sent.lock().unwrap());
        for (what, text) in [("log", &log), ("notices", &sent)] {
            assert!(!text.contains(SECRET), "{name}, {what}: {text}");
            assert!(!text.contains("THE-END"), "{name}, {what}: {text}");
        }
        assert!(!detail.contains('\n'), "{name}: {detail}");
    }
    // The whole text is in the log of the session that starts anyway, on one line.
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update(Ok(Updated::FetchFailed(words)));
    starter.push_session(exited(0), &[]);
    run(&w, gh, &starter, &Parts::good(), None);
    let logs = session_logs(&w);
    let line = logs.lines().find(|l| l.contains("THE-END")).unwrap();
    assert!(
        line.starts_with("factoryctl-driver: ") && line.contains("(unverified)"),
        "{line}"
    );
}

// ---- the area's worktree (0.3.0, #92) ----

fn parts_with_worktree(
    checkout: Vec<Result<Checked, TamperFailure>>,
    worktree: Vec<Result<Worktree, TamperFailure>>,
) -> Parts {
    Parts {
        tamper: FakeTamper(
            Scripted::new(checkout),
            Scripted::new(worktree),
            Mutex::default(),
            Mutex::default(),
        ),
        ..Parts::good()
    }
}

/// A changed worktree stops the run as `tamper`, naming the worktree, before anything is counted.
#[test]
fn changed_worktree_stops() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    let parts = parts_with_worktree(
        vec![],
        vec![Err(TamperFailure::Problems(vec![
            "src/CLAUDE.md is not in m39-integration on GitHub".into(),
            "CLAUDE.md differs from m39-integration on GitHub".into(),
        ]))],
    );
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let want = format!(
        "{}/m39-area-07: src/CLAUDE.md is not in m39-integration on GitHub; CLAUDE.md differs \
         from m39-integration on GitHub",
        w.cfg.worktrees.display()
    );
    assert_eq!(owner_event(&w), (OwnerReason::Tamper, want));
    assert_eq!(*parts.tamper.2.lock().unwrap(), ["07"]);
    assert_no_session(&w, &starter, "worktree");
}

/// The worktree is looked at only once the checkout's check has passed.
#[test]
fn worktree_checked_after_the_checkout() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = parts_with_worktree(vec![behind(), Ok(current(&[]))], vec![]);
    run(&w, gh, &starter, &parts, None);
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(parts.tamper.0.calls(), 2);
    assert_eq!(parts.tamper.1.calls(), 1);
}

/// A failed read of the worktree's side is tried three times, the whole order again, then waited
/// out when it is an outage and `github_error` when it is not: never `tamper`.
#[test]
fn worktree_read_failures_are_tried_and_waited_out() {
    let undecided = |waits| TamperFailure::Undecided {
        why: "the worktree differs: HTTP 502".into(),
        waits,
    };
    for (failure, outage) in [
        (TamperFailure::Unreachable("HTTP 502".into()), true),
        (undecided(true), true),
        (TamperFailure::Read("HTTP 502".into()), false),
        (undecided(false), false),
    ] {
        let name = format!("{failure:?}");
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_session(exited(0), &[]);
        let mut answers = vec![Err(failure); 3];
        answers.push(Ok(Worktree::Current));
        let parts = parts_with_worktree(vec![], answers);
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(w.clock.sleeps()[..2], [MINUTE, MINUTE], "{name}");
        if outage {
            assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "{name}");
            assert_eq!(waits(&w).len(), 1, "{name}");
            assert_eq!(starter.calls().len(), 1, "{name}");
            assert_eq!(starter.update_count(), 4, "{name}");
            assert_eq!(parts.tamper.0.calls(), 4, "{name}");
        } else {
            let (reason, detail) = owner_event(&w);
            assert_eq!(reason, OwnerReason::GithubError, "{name}");
            assert!(detail.contains("HTTP 502"), "{name}: {detail}");
            let path = w.cfg.worktrees.join("m39-area-07");
            assert!(detail.contains(path.to_str().unwrap()), "{name}: {detail}");
            assert_eq!(parts.tamper.1.calls(), 3, "{name}");
            assert_no_session(&w, &starter, &name);
        }
    }
}

/// The retry of a session that never connected checks the worktree again.
#[test]
fn worktree_checked_again_before_the_retry() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect: refused");
    let parts = parts_with_worktree(
        vec![],
        vec![
            Ok(Worktree::Current),
            Err(TamperFailure::Problems(vec!["CLAUDE.md differs".into()])),
        ],
    );
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Tamper);
    assert!(detail.contains("m39-area-07: CLAUDE.md"), "{detail}");
    assert_eq!(starter.calls().len(), 1);
}

/// A worktree that is behind starts its session, with one line for the area and run in a
/// session's log and no event or notice.
#[test]
fn worktree_behind_is_logged_once() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 2;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect: refused");
    starter.push_session(exited(0), &[]);
    starter.push_session(exited(0), &[]);
    let parts = parts_with_worktree(vec![], vec![Ok(Worktree::Behind)]);
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 3);
    let logs = session_logs(&w);
    let path = w.cfg.worktrees.join("m39-area-07");
    let line = format!("the worktree {} is behind m39-build", path.display());
    assert_eq!(logs.matches(&line).count(), 1, "{logs}");
    assert_eq!(count_of(&w, "stopped_for_owner"), 0);
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        !sent.iter().any(|(_, m)| m.contains("worktree")),
        "{sent:?}"
    );
}

/// The session starts in the area's worktree, which the update makes (0.4.0, #121): none there
/// after an update that made it (moved, current or not moved: the fetch worked) stops the run for
/// the owner as `worktree`, before anything is counted, never a session in the checkout.
#[test]
fn absent_worktree_after_the_update_stops() {
    let rows: Vec<(&str, Result<Updated, String>)> = vec![
        ("current", Ok(Updated::Current)),
        ("moved", Ok(moved())),
        ("not moved", Ok(Updated::NotMoved("dirty".into()))),
    ];
    for (name, answer) in rows {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(answer);
        let parts = parts_with_worktree(vec![], vec![Ok(Worktree::Absent)]);
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::Worktree, "{name}");
        let path = w.cfg.worktrees.join("m39-area-07");
        assert_eq!(
            detail,
            format!(
                "there is no worktree at {} after an update that said it made it",
                path.display()
            ),
            "{name}"
        );
        assert_no_session(&w, &starter, name);
    }
    assert!(!OwnerReason::Worktree.advice().is_empty());
}

/// After a failed fetch, or no answer, the update made no worktree: none there is tried again a
/// minute later, as a failed update is, and the session starts once the next update made it.
#[test]
fn absent_worktree_after_a_failed_update_is_tried_again() {
    for failure in [Ok(Updated::FetchFailed("down".into())), Err("down".into())] {
        let (w, gh) = one_session();
        let starter = FakeStarter::new();
        starter.push_update(failure.clone());
        starter.push_session(exited(0), &[]);
        let parts = parts_with_worktree(vec![], vec![Ok(Worktree::Absent), Ok(Worktree::Current)]);
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "{failure:?}");
        assert_eq!(starter.update_count(), 2, "{failure:?}");
        assert_eq!(w.clock.sleeps()[..1], [MINUTE], "{failure:?}");
        assert_eq!(starter.calls().len(), 1, "{failure:?}");
        assert_eq!(count_of(&w, "stopped_for_owner"), 0, "{failure:?}");
    }
}

/// The update could not make the worktree (`worktree-failed`): the run stops for the owner as
/// `worktree` at once, naming the folder and git's words, marked as the service's own and
/// cleaned (#103); no tamper check, no session.
#[test]
fn worktree_failed_stops_for_the_owner() {
    const SECRET: &str = "ghp_MADEUPTOKEN0000000000000000000000";
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update(Ok(Updated::WorktreeFailed(format!(
        "git worktree add --no-track -b m39-area-07 x failed (exit 128): fatal: \
         https://bot:{SECRET}@example.com/x is in the way"
    ))));
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Worktree);
    let path = w.cfg.worktrees.join("m39-area-07");
    let head = format!(
        "the update could not make or refresh the worktree {}; the service said: git worktree \
         add --no-track -b m39-area-07 x failed (exit 128)",
        path.display()
    );
    assert!(detail.starts_with(&head), "{detail}");
    assert!(detail.ends_with("(unverified)"), "{detail}");
    assert!(!detail.contains(SECRET), "{detail}");
    assert_eq!(parts.tamper.0.calls(), 0);
    assert_no_session(&w, &starter, "worktree-failed");
}

/// The update request names the area whose worktree it makes: the area of the session after it.
#[test]
fn update_names_the_area() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(starter.update_areas(), ["07"]);
}

// ---- the commit an area started from (final review, I1) ----

fn counts_text(w: &World) -> String {
    std::fs::read_to_string(w.paths.counts()).unwrap_or_default()
}

/// The worktree checks of the run, each with the commit it was bounded by.
fn bounds(parts: &Parts) -> Vec<Option<String>> {
    parts.tamper.3.lock().unwrap().clone()
}

/// Before the area's first session the integration branch's newest commit is recorded, and every
/// later check of its worktree is bounded by it: the first session cannot choose to start the
/// area's branch from an older commit (the check itself is in tests/tamper.rs). The retry of a
/// session that never connected is not the first session, but nothing was counted: the record is
/// kept, not made again.
#[test]
fn area_start_bounds_later_sessions() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 2;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect: refused");
    starter.push_session(exited(0), &[]);
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 3);
    // The first check too (plan 2's carried C1): the commit is read before the update, so the
    // area's first worktree check is bounded by it as well.
    let head = Some(HEAD.to_string());
    assert_eq!(bounds(&parts), [head.clone(), head.clone(), head]);
    let text = counts_text(&w);
    assert!(
        text.contains(&format!("integration_at_start = \"{HEAD}\"")),
        "{text}"
    );
    assert!(!session_logs(&w).contains("had sessions before"));
}

/// The record is saved before the session is counted: a session that is not started after it
/// (here the area's waiting is used up) leaves the record and no count.
#[test]
fn area_start_saved_before_the_count() {
    let (w, gh) = one_session();
    std::fs::write(
        w.paths.counts(),
        "[areas.\"07\"]\nwaited_minutes = 100000\n",
    )
    .unwrap();
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    run(&w, gh, &starter, &parts, None);
    assert!(starter.calls().is_empty());
    assert_eq!(used(&w, "07"), 0);
    let text = counts_text(&w);
    assert!(
        text.contains(&format!("integration_at_start = \"{HEAD}\"")),
        "{text}"
    );
}

/// An area with sessions counted before the record was kept: its next session goes on, unbounded
/// as before, with the integration branch's newest commit recorded and one line in its log. The
/// sessions after it are bounded.
#[test]
fn older_area_without_a_record_is_recorded_and_goes_on() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 3;
    std::fs::write(w.paths.counts(), "[areas.\"07\"]\nused = 1\n").unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 2);
    assert_eq!(bounds(&parts), [None, Some(HEAD.to_string())]);
    let logs = session_logs(&w);
    assert_eq!(logs.matches("had sessions before").count(), 1, "{logs}");
    assert!(logs.contains(HEAD), "{logs}");
    assert_eq!(count_of(&w, "stopped_for_owner"), 0);
}

/// A record that cannot be read, or that is missing where one must be, stops the run as `config`
/// before the worktree is looked at: never "behind".
#[test]
fn area_start_unreadable_or_missing_stops() {
    for (name, text, want) in [
        (
            "not a commit",
            "[areas.\"07\"]\nused = 1\nintegration_at_start = \"m39-build\"\n",
            "m39-build",
        ),
        (
            "missing",
            "starts_recorded = true\n\n[areas.\"07\"]\nused = 1\n",
            "no record",
        ),
    ] {
        let mut w = world(&["07"]);
        w.cfg.sessions.max_sessions = 3;
        std::fs::write(w.paths.counts(), text).unwrap();
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        let starter = FakeStarter::new();
        let parts = Parts::good();
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::Config, "{name}");
        assert!(detail.contains(want), "{name}: {detail}");
        assert!(bounds(&parts).is_empty(), "{name}");
        assert!(starter.calls().is_empty(), "{name}");
        assert_eq!(used(&w, "07"), 1, "{name}");
    }
}

/// When the integration branch's newest commit cannot be read for the record: tried, then the
/// owner's when it is not an outage. No session is counted. (An older area, so the check of the
/// base branch before a first session, which reads the same branch, does not run.)
#[test]
fn area_start_not_read_stops() {
    let (mut w, mut gh) = one_session();
    w.cfg.sessions.max_sessions = 2;
    std::fs::write(w.paths.counts(), "[areas.\"07\"]\nused = 1\n").unwrap();
    gh.on(
        Method::Get,
        &format!("{R}/branches/m39-build"),
        Err(GhError {
            status: Some(403),
            message: "forbidden".into(),
            kind: factoryctl::github::GhErrorKind::Rejected,
        }),
    );
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::GithubError);
    assert!(detail.contains("forbidden"), "{detail}");
    assert!(starter.calls().is_empty());
    // Read before the update (C1): no update request was sent.
    assert_eq!(starter.update_count(), 0);
    assert_eq!(used(&w, "07"), 1);
    assert_eq!(w.clock.sleeps()[..2], [MINUTE, MINUTE]);
    assert!(!counts_text(&w).contains("integration_at_start"));
}

/// Plan 2's carried C1: `sessions.toml` deleted (only the admin can) reads as empty counts. The
/// next worktree check is still bounded, by the integration branch's newest commit read before
/// the update, and that commit is recorded: never a check without its bound.
#[test]
fn deleted_counts_still_bound_the_next_check() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    // The area had sessions, but the file that said so is gone.
    let _ = std::fs::remove_file(w.paths.counts());
    assert!(!w.paths.counts().exists());
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    run(&w, gh, &starter, &parts, None);
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(bounds(&parts)[0], Some(HEAD.to_string()));
    let text = counts_text(&w);
    assert!(
        text.contains(&format!("integration_at_start = \"{HEAD}\"")),
        "{text}"
    );
}

/// The integration branch's newest commit moves while the update runs (the owner merges into it):
/// the commit recorded is the one read before the update, older than or equal to the one the
/// update fetched, so where the area's first session started is never newer than its record
/// (plan 2's carried C1). An area with sessions from before records were kept, so the check of
/// the base branch before a first session, which reads the same branch, does not run.
#[test]
fn area_start_is_read_before_the_update() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 2;
    std::fs::write(w.paths.counts(), "[areas.\"07\"]\nused = 1\n").unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let parts = Parts::good();
    let moved = Cell::new(false);
    let mover = MergeAtUpdate {
        inner: &starter,
        moved: &moved,
    };
    run_moving(&w, gh, &mover, &parts, &moved);
    assert_eq!(starter.calls().len(), 1);
    assert!(moved.get());
    let text = counts_text(&w);
    assert!(
        text.contains(&format!("integration_at_start = \"{HEAD}\"")),
        "{text}"
    );
    assert!(!text.contains(HEAD2), "{text}");
}

/// A starter whose `update` is when the owner merges into the integration branch: `moved` is set
/// as it is called.
struct MergeAtUpdate<'a> {
    inner: &'a FakeStarter,
    moved: &'a Cell<bool>,
}

impl SessionStarter for MergeAtUpdate<'_> {
    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.moved.set(true);
        self.inner.update(build, area, watch, now)
    }
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        self.inner.session(build, area, body, log, watch, now)
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.inner.doctor(build)
    }
    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> DoctorRun {
        self.inner.doctor_watched(build, watch, now)
    }
}

/// GitHub as [`run`] answers it, but the integration branch is at [`HEAD2`] once `moved` is set.
struct MovingBranch<'a> {
    inner: &'a dyn Gh,
    moved: &'a Cell<bool>,
}

impl Gh for MovingBranch<'_> {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        if self.moved.get() && method == Method::Get && path == format!("{R}/branches/m39-build") {
            return Ok(json!({"commit": {"sha": HEAD2}}));
        }
        self.inner.call(method, path, fields)
    }
    fn comments_page(
        &self,
        vars: &factoryctl::github::comments::CommentsVars,
    ) -> Result<Value, GhError> {
        self.inner.comments_page(vars)
    }
}

/// [`run`] with the integration branch moving at the update ([`MovingBranch`]).
fn run_moving(
    w: &World,
    gh: FakeGh,
    starter: &dyn SessionStarter,
    parts: &Parts,
    moved: &Cell<bool>,
) -> RunEnd {
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let sessions = Cell::new(0);
    let staged = Staged {
        gh: &gh,
        fake: &gh,
        sessions: &sessions,
    };
    let moving = MovingBranch {
        inner: &staged,
        moved,
    };
    let starter = CountSessions {
        inner: starter,
        sessions: &sessions,
    };
    let d = Driver {
        gh: &moving,
        clock: &w.clock,
        starter: &starter,
        notifier: &parts.notifier,
        probe: &parts.probe,
        tamper: &parts.tamper,
        cfg: &w.cfg,
        protected: &w.protected,
        paths: &w.paths,
        log: &log,
        mode: Mode::Foreground,
        config_dir: &w.config_dir,
        usage_missed: Default::default(),
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
    };
    run_driver(&d, None)
}

// ---- 0.3.0, plan 2, Task 7: the approved plan before every session ----

use factoryctl::config::{ApprovedPlan, Plans};
use factoryctl::events::Handed;
use factoryctl::fingerprint::sha256_hex;
use factoryctl::state::after::GivenPlan;
use factoryctl::state::{AreaPlans, PlansRecord};

const PLAN_TEXT: &str = "# Area 07\nSECRET-PLAN-TEXT: do \"it\", \u{e9}.\n";

fn plan_path(area: &str) -> String {
    format!("docs/plans/area-{area}.md")
}

/// `area`'s plan in the checkout holds `bytes`.
fn write_plan(w: &World, area: &str, bytes: &[u8]) {
    let file = w.cfg.checkout.join(plan_path(area));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
}

/// The config approves `bytes` as `area`'s plan.
fn approve(w: &mut World, area: &str, bytes: &[u8]) {
    let Plans::ByOwner { approved, .. } = &mut w.cfg.areas.plans else {
        panic!("plans_by is not \"owner\"");
    };
    approved.insert(
        area.to_string(),
        ApprovedPlan {
            path: plan_path(area),
            sha256: sha256_hex(bytes),
            commit: None,
        },
    );
}

/// `plans_by = "owner"` with no entry yet, at most `sessions` sessions, and no issue on GitHub, so
/// every pass asks for a session.
fn owner_plans(areas: &[&str], stop_on_change: bool, sessions: u32) -> (World, FakeGh) {
    let mut w = world(areas);
    w.cfg.sessions.max_sessions = sessions;
    w.cfg.areas.plans = Plans::ByOwner {
        stop_on_change,
        approved: Default::default(),
    };
    std::fs::create_dir_all(&w.cfg.checkout).unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    (w, gh)
}

/// [`owner_plans`] for area 07 alone, its plan `PLAN_TEXT` approved and in the checkout.
fn planned(stop_on_change: bool, sessions: u32) -> (World, FakeGh) {
    let (mut w, gh) = owner_plans(&["07"], stop_on_change, sessions);
    write_plan(&w, "07", PLAN_TEXT.as_bytes());
    approve(&mut w, "07", PLAN_TEXT.as_bytes());
    (w, gh)
}

/// GitHub for one more run: no issue, as [`owner_plans`].
fn no_issue(w: &World) -> FakeGh {
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    gh
}

/// The owner replaces area 07's plan by `text`, on the base branch and in the config, and the area
/// may have `sessions` sessions.
fn replace_plan(w: &mut World, text: &str, stop: bool, sessions: u32) {
    write_plan(w, "07", text.as_bytes());
    approve(w, "07", text.as_bytes());
    if let Plans::ByOwner { stop_on_change, .. } = &mut w.cfg.areas.plans {
        *stop_on_change = stop;
    }
    w.cfg.sessions.max_sessions = sessions;
}

/// What `plans.json` says of area 07 before the run, `given` to the last session counted.
fn record_plans(w: &World, given: Option<&str>, accepted: Option<&str>) {
    let mut record = PlansRecord::load(&w.paths).unwrap();
    record.areas.insert(
        "07".into(),
        AreaPlans {
            given: given.map(str::to_string),
            read: None,
            accepted: accepted.map(str::to_string),
            replaced: false,
            session: Counts::load(&w.paths).unwrap().used("07"),
        },
    );
    record.save(&w.paths).unwrap();
}

fn count_sessions(w: &World, n: u32) {
    let mut c = Counts::load(&w.paths).unwrap();
    // As the driver counts them: with the commit the area started from recorded first.
    c.record_start("07", HEAD);
    (0..n).for_each(|_| c.record_session("07"));
    c.save(&w.paths).unwrap();
}

/// A starter whose sessions each finish.
fn finishing(sessions: usize) -> FakeStarter {
    let starter = FakeStarter::new();
    (0..sessions).for_each(|_| starter.push_session(exited(0), &[]));
    starter
}

/// `changed` of the plan each session was given.
fn told(starter: &FakeStarter) -> Vec<bool> {
    let plans = starter.bodies().into_iter().map(|b| b.plan);
    plans.map(|p| p.expect("a plan").changed).collect()
}

/// `from` and `to` of every `plan_changed`.
fn plan_changes(w: &World) -> Vec<(Option<String>, String)> {
    let of = |e: &Envelope| match &e.event {
        Event::PlanChanged { area, from, to } => {
            assert_eq!(area, "07");
            Some((from.clone(), to.clone()))
        }
        _ => None,
    };
    events(w).iter().filter_map(of).collect()
}

/// The plan's text is in no event, notice or state file.
fn assert_plan_text_nowhere(w: &World, parts: &Parts, name: &str) {
    for file in std::fs::read_dir(&w.paths.dir).unwrap() {
        let file = file.unwrap().path();
        if file.is_file() {
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(!text.contains("SECRET-PLAN"), "{name}: {}", file.display());
        }
    }
    for (_, m) in parts.notifier.sent.lock().unwrap().iter() {
        assert!(!m.contains("SECRET-PLAN"), "{name}: {m}");
    }
}

/// The run of area 07 stops for `reason` with every one of `words` in the detail, and nothing was
/// counted, started or saved.
#[track_caller]
fn stops_uncounted(w: &World, gh: FakeGh, reason: OwnerReason, words: &[&str], name: &str) {
    let before = std::fs::read(w.paths.plans()).ok();
    let used_before = used(w, "07");
    let (starter, parts) = (finishing(1), Parts::good());
    let got = run(w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
    let (why, detail) = owner_event(w);
    assert_eq!(why, reason, "{name}: {detail}");
    for word in words {
        assert!(detail.contains(word), "{name}: no {word:?} in {detail}");
    }
    assert!(starter.calls().is_empty(), "{name}: a session started");
    assert_eq!(used(w, "07"), used_before, "{name}: counted");
    assert_eq!(count_of(w, "session_started"), 0, "{name}");
    assert_eq!(count_of(w, "plan_changed"), 0, "{name}");
    assert!(!w.paths.after_session().exists(), "{name}: saved");
    assert_eq!(std::fs::read(w.paths.plans()).ok(), before, "{name}");
    // The checks come after the update and both tamper checks.
    assert_eq!(starter.update_count(), 1, "{name}");
    assert_eq!(*parts.tamper.2.lock().unwrap(), ["07"], "{name}");
    assert_plan_text_nowhere(w, &parts, name);
}

/// What is wrong with the area's entry or its file: no session starts, whatever
/// `stop_on_plan_change` says.
#[test]
fn no_session_without_the_approved_plan() {
    type Setup = fn(&mut World);
    let approved = sha256_hex(PLAN_TEXT.as_bytes());
    let other = sha256_hex(b"SECRET-PLAN, another");
    let latin = sha256_hex(b"caf\xe9");
    let add = "`sudo factoryctl add plan m39 07 docs/plans/area-07.md`";
    let rows: Vec<(&str, Setup, OwnerReason, Vec<&str>)> = vec![
        (
            "no entry",
            |w| {
                let Plans::ByOwner { approved, .. } = &mut w.cfg.areas.plans else {
                    panic!()
                };
                approved.clear();
            },
            OwnerReason::PlanMissing,
            vec!["area 07"],
        ),
        (
            "no file",
            |w| std::fs::remove_file(w.cfg.checkout.join(plan_path("07"))).unwrap(),
            OwnerReason::PlanMismatch,
            vec!["is not there", &approved, "on main first"],
        ),
        (
            "no folder",
            |w| std::fs::remove_dir_all(w.cfg.checkout.join("docs")).unwrap(),
            OwnerReason::PlanMismatch,
            vec!["is not there", &approved, "on main first"],
        ),
        (
            "a file where the folder was",
            |w| {
                std::fs::remove_dir_all(w.cfg.checkout.join("docs")).unwrap();
                std::fs::write(w.cfg.checkout.join("docs"), "x").unwrap();
            },
            OwnerReason::PlanMismatch,
            vec!["is not there", &approved, "on main first"],
        ),
        (
            "a link to the right text",
            |w| {
                let file = w.cfg.checkout.join(plan_path("07"));
                let beside = w.cfg.checkout.join("beside.md");
                std::fs::rename(&file, &beside).unwrap();
                std::os::unix::fs::symlink(&beside, &file).unwrap();
            },
            OwnerReason::PlanMismatch,
            vec!["is a symbolic link", &approved, "on main first"],
        ),
        (
            "a linked folder with the right text",
            |w| {
                let docs = w.cfg.checkout.join("docs");
                std::fs::rename(&docs, w.cfg.checkout.join("real")).unwrap();
                std::os::unix::fs::symlink("real", &docs).unwrap();
            },
            OwnerReason::PlanMismatch,
            vec!["behind a symbolic link (docs)", &approved, "on main first"],
        ),
        (
            "a folder",
            |w| {
                let file = w.cfg.checkout.join(plan_path("07"));
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir(&file).unwrap();
            },
            OwnerReason::PlanMismatch,
            vec!["is not a plain file", &approved, "on main first"],
        ),
        (
            "a fifo",
            |w| {
                let file = w.cfg.checkout.join(plan_path("07"));
                std::fs::remove_file(&file).unwrap();
                nix::unistd::mkfifo(&file, nix::sys::stat::Mode::from_bits_truncate(0o600))
                    .unwrap();
            },
            OwnerReason::PlanMismatch,
            vec!["is not a plain file", &approved, "on main first"],
        ),
        (
            "another text",
            |w| write_plan(w, "07", b"SECRET-PLAN, another"),
            OwnerReason::PlanMismatch,
            vec![&approved, &other, add],
        ),
        (
            "not UTF-8",
            |w| {
                write_plan(w, "07", b"caf\xe9");
                approve(w, "07", b"caf\xe9");
            },
            OwnerReason::PlanMismatch,
            vec!["is not UTF-8", "on main first"],
        ),
        (
            "another text, not UTF-8",
            |w| write_plan(w, "07", b"caf\xe9"),
            OwnerReason::PlanMismatch,
            vec![&approved, &latin, "is not UTF-8", "on main first"],
        ),
        (
            "longer than any request",
            |w| {
                let long = vec![b'x'; MAX_BODY + 1];
                write_plan(w, "07", &long);
                approve(w, "07", &long);
            },
            OwnerReason::RequestTooLong,
            vec!["131073 bytes", "131072"],
        ),
    ];
    for (name, setup, reason, words) in rows {
        for stop_on_change in [false, true] {
            let (mut w, gh) = planned(stop_on_change, 1);
            setup(&mut w);
            stops_uncounted(&w, gh, reason.clone(), &words, name);
            // `add plan` would refuse any other file as it stands.
            let advised = owner_event(&w).1.contains("add plan");
            assert_eq!(advised, words.contains(&add), "{name}");
        }
    }
}

/// The order of the checks: each row has the fault of its own step and of every later one.
#[test]
fn plan_checks_are_made_in_order() {
    let faulty = || {
        let (w, gh) = planned(true, 5);
        count_sessions(&w, 1);
        record_plans(&w, Some("another"), None);
        (w, gh)
    };
    let (mut w, gh) = faulty();
    write_plan(&w, "07", b"another");
    let Plans::ByOwner { approved, .. } = &mut w.cfg.areas.plans else {
        panic!()
    };
    approved.clear();
    stops_uncounted(&w, gh, OwnerReason::PlanMissing, &[], "entry first");

    let (w, gh) = faulty();
    write_plan(&w, "07", b"another");
    stops_uncounted(&w, gh, OwnerReason::PlanMismatch, &[], "hash second");

    let (mut w, _) = faulty();
    let long = "x".repeat(MAX_BODY - 10);
    write_plan(&w, "07", long.as_bytes());
    approve(&mut w, "07", long.as_bytes());
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    stops_uncounted(&w, gh, OwnerReason::PlanChanged, &[], "replaced third");
}

/// A failed update or tamper check is told before the plan is looked at.
#[test]
fn plan_checked_after_the_tamper_check() {
    let (w, gh) = planned(false, 1);
    write_plan(&w, "07", b"another");
    let parts = parts_with(vec![Err(TamperFailure::Problems(vec!["changed".into()]))]);
    let starter = finishing(1);
    run(&w, gh, &starter, &parts, None);
    assert_eq!(owner_event(&w).0, OwnerReason::Tamper);
    assert_no_session(&w, &starter, "tamper");
}

/// A plan and rulings that each fit alone and not together: both sizes named, no text.
#[test]
fn plan_and_rulings_too_long_together() {
    let half = MAX_BODY / 2;
    for (length, fits) in [(half, false), (half - 1000, true)] {
        let (mut w, _) = owner_plans(&["07"], false, 1);
        let plan = format!("SECRET-PLAN{}", "p".repeat(half));
        write_plan(&w, "07", plan.as_bytes());
        approve(&mut w, "07", plan.as_bytes());
        let mut gh = FakeGh::new();
        let text = format!("SECRET-PLAN-RULING{}", "r".repeat(length));
        comments_at(
            &mut gh,
            0,
            vec![gq_comment(RULING, Some("owner"), &text)],
            vec![],
        );
        issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        if !fits {
            let sent = json!({ "path": plan_path("07"), "sha256": sha256_hex(plan.as_bytes()),
                "text": plan, "changed": false });
            let sizes = [
                serde_json::to_string(&sent).unwrap().len().to_string(),
                serde_json::to_string(&json!([{ "id": RULING, "text": text }]))
                    .unwrap()
                    .len()
                    .to_string(),
            ];
            let words = [sizes[0].as_str(), sizes[1].as_str(), "131072", "101"];
            let starter = finishing(1);
            let got = run(&w, gh, &starter, &Parts::good(), None);
            assert_eq!(got, end(3, RunEndReason::Owner));
            let (reason, detail) = owner_event(&w);
            assert_eq!(reason, OwnerReason::RequestTooLong);
            for word in words {
                assert!(detail.contains(word), "no {word:?} in {detail}");
            }
            assert!(!detail.contains("SECRET"), "{detail}");
            assert_no_session(&w, &starter, "too long");
            assert!(!w.paths.after_session().exists());
            assert!(!w.paths.plans().exists());
        } else {
            let starter = FakeStarter::new();
            starter.push_session(exited(1), &[]);
            run(&w, gh, &starter, &Parts::good(), None);
            let body = starter.bodies().remove(0);
            assert_eq!(body.handed(), Handed::PlanAndRulings);
            assert_eq!(body.rulings[0].text, text);
            assert_eq!(body.plan.unwrap().text, plan);
        }
    }
}

/// Only the area reached is checked: 08 has no plan yet, and 07's session starts all the same.
#[test]
fn only_the_area_reached_needs_its_plan() {
    let (mut w, gh) = owner_plans(&["07", "08"], true, 1);
    write_plan(&w, "07", PLAN_TEXT.as_bytes());
    approve(&mut w, "07", PLAN_TEXT.as_bytes());
    let starter = finishing(1);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(count_of(&w, "stopped_for_owner"), 0);
}

/// Every session of the area is handed the plan in full, and its text goes nowhere else. While a
/// session runs, the plan it was given is recorded.
#[test]
fn every_session_gets_the_plan() {
    for stop_on_change in [false, true] {
        let (w, gh) = planned(stop_on_change, 2);
        // An area that is no longer the build's stays in the record.
        let mut record = PlansRecord::default();
        let gone = AreaPlans {
            given: Some("gone".into()),
            ..Default::default()
        };
        record.areas.insert("99".into(), gone.clone());
        record.save(&w.paths).unwrap();
        let mut starter = Watching::new(&w.paths);
        starter.inner = finishing(2);
        starter.on_call = vec![(1, |p| {
            let sha256 = sha256_hex(PLAN_TEXT.as_bytes());
            let record = PlansRecord::load(p).unwrap();
            assert_eq!(record.area("07").given.as_ref(), Some(&sha256));
            let after = factoryctl::state::after::load(p).unwrap().unwrap();
            let changed = false;
            assert_eq!(after.plan, Some(GivenPlan { sha256, changed }));
        })];
        let parts = Parts::good();
        run(&w, gh, &starter, &parts, None);
        let bodies = starter.inner.bodies();
        assert_eq!(bodies.len(), 2);
        for body in bodies {
            let plan = body.plan.expect("a plan");
            assert_eq!(plan.path, plan_path("07"));
            assert_eq!(plan.sha256, sha256_hex(PLAN_TEXT.as_bytes()));
            assert_eq!(plan.text, PLAN_TEXT);
            assert!(!plan.changed);
        }
        let handed = events(&w).into_iter().find_map(|e| match e.event {
            Event::SessionStarted {
                handed,
                request_bytes,
                ..
            } => Some((handed, request_bytes.is_some())),
            _ => None,
        });
        assert_eq!(handed, Some((Handed::Plan, true)));
        assert_eq!(plan_changes(&w), []);
        assert_eq!(PlansRecord::load(&w.paths).unwrap().area("99"), gone);
        assert_plan_text_nowhere(&w, &parts, "two sessions");
    }
}

/// A plan replaced after its area started, with `stop_on_plan_change = false`: the next session
/// gets the new one and is told; the event is written once.
#[test]
fn a_replaced_plan_is_given_and_told() {
    let new = sha256_hex(PLAN_TEXT.as_bytes());
    for (name, given, from) in [
        ("another was given", Some("old"), Some("old".to_string())),
        ("no record, with a session counted", None, None),
    ] {
        let (w, gh) = planned(false, 3);
        count_sessions(&w, 1);
        if given.is_some() {
            record_plans(&w, given, None);
        }
        let (starter, parts) = (finishing(2), Parts::good());
        run(&w, gh, &starter, &parts, None);
        assert_eq!(told(&starter), [true, true], "{name}");
        assert_eq!(plan_changes(&w), [(from, new.clone())], "{name}");
        let notices = parts.notifier.sent.lock().unwrap();
        let of_it = notices
            .iter()
            .filter(|(_, m)| m.contains("its approved plan"));
        assert_eq!(of_it.count(), 1, "{name}");
        let record = PlansRecord::load(&w.paths).unwrap().area("07");
        assert_eq!(record.given, Some(new.clone()), "{name}");
        // Before the session it is given to.
        let all = names(&w);
        let at = |n: &str| all.iter().position(|x| x == n).unwrap();
        assert!(at("plan_changed") < at("session_started"), "{name}");
    }
}

/// With `stop_on_plan_change = true` no session starts until the owner accepted this very plan;
/// then it is given and told as without the stop, and not asked about again.
#[test]
fn a_replaced_plan_stops_until_accepted() {
    let new = sha256_hex(PLAN_TEXT.as_bytes());
    let accept = "factoryctl accept plan m39 07";
    for (name, given, accepted, words) in [
        ("another was given", Some("old-hash"), None, "old-hash"),
        (
            "another was accepted",
            Some("old-hash"),
            Some("old-hash"),
            "old-hash",
        ),
        ("no record", None, None, "not known"),
    ] {
        let (mut w, gh) = planned(true, 5);
        count_sessions(&w, 1);
        if given.is_some() || accepted.is_some() {
            record_plans(&w, given, accepted);
        }
        let words = [words, new.as_str(), accept];
        stops_uncounted(&w, gh, OwnerReason::PlanChanged, &words, name);

        // Accepted, as `accept plan` will record it.
        record_plans(&w, given, Some(&new));
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![]]);
        w.cfg.sessions.max_sessions = 3;
        let starter = finishing(1);
        starter.push_session(exited(1), &[]);
        run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(told(&starter), [true, true], "{name}");
        let from = given.map(str::to_string);
        assert_eq!(plan_changes(&w), [(from, new.clone())], "{name}");
        assert_eq!(count_of(&w, "stopped_for_owner"), 1, "{name}");
    }
}

/// An area that had no session, whatever was granted to it, and one already built are not asked
/// about, with `stop_on_plan_change = true`.
#[test]
fn no_stop_for_an_area_without_sessions_or_built() {
    let (w, gh) = planned(true, 1);
    let mut c = Counts::default();
    c.grant("07", 1);
    c.save(&w.paths).unwrap();
    let starter = finishing(2);
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [false, false]);
    assert_eq!(plan_changes(&w), []);

    let (w, _) = planned(true, 5);
    count_sessions(&w, 1);
    record_plans(&w, Some("old"), None);
    write_plan(&w, "07", b"another");
    let mut gh = FakeGh::new();
    let built = issue(&w.cfg, "07", &[&w.cfg.labels.built]);
    issues(&mut gh, &w.cfg, vec![vec![built]]);
    built_on_github(&mut gh, &w.cfg, "07");
    let got = run(&w, gh, &FakeStarter::new(), &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
}

/// A `plans.json` that cannot be read stops the run, with either value of `stop_on_plan_change`.
#[test]
fn an_unreadable_plans_record_stops() {
    for stop_on_change in [false, true] {
        let (w, gh) = planned(stop_on_change, 1);
        std::fs::write(w.paths.plans(), "{").unwrap();
        stops_uncounted(&w, gh, OwnerReason::Config, &["plans.json"], "cut");
    }
}

/// A state that cannot be saved after `plan_changed` was written: nothing is counted or started, and
/// the next run writes the event again, and still tells its sessions.
#[test]
fn plan_changed_is_written_before_the_state() {
    let blocked = format!("plans.json.tmp-{}", std::process::id());
    for block in [blocked.as_str(), "sessions.toml.lock"] {
        for given in [Some("old"), None] {
            let name = format!("{block}, given {given:?}");
            let (mut w, gh) = planned(false, 5);
            count_sessions(&w, 1);
            if given.is_some() {
                record_plans(&w, given, None);
            }
            let block = w.paths.dir.join(block);
            std::fs::create_dir(&block).unwrap();
            let starter = finishing(1);
            let got = run(&w, gh, &starter, &Parts::good(), None);
            assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
            assert_eq!(owner_event(&w).0, OwnerReason::Config, "{name}");
            assert!(starter.calls().is_empty(), "{name}");
            assert_eq!(used(&w, "07"), 1, "{name}");
            assert!(!w.paths.after_session().exists(), "{name}");
            assert_eq!(plan_changes(&w).len(), 1, "{name}");
            let record = PlansRecord::load(&w.paths).unwrap().area("07");
            assert_eq!(record.given.as_deref(), given, "{name}");

            std::fs::remove_dir(&block).unwrap();
            w.cfg.sessions.max_sessions = 3;
            let starter = finishing(1);
            starter.push_session(exited(1), &[]);
            run(&w, no_issue(&w), &starter, &Parts::good(), None);
            assert_eq!(told(&starter), [true, true], "{name}");
            assert_eq!(plan_changes(&w).len(), 2, "{name}");
        }
    }
}

/// A replaced plan that no session has read is still said to be one, in the same run and the next:
/// the session it was first given to may have failed before it looked. The event stays one.
#[test]
fn changed_until_the_plan_is_read() {
    let (mut w, gh) = planned(false, 1);
    let failed = |n: usize| {
        let starter = FakeStarter::new();
        (0..n).for_each(|_| starter.push_session(exited(1), &[]));
        starter
    };
    let starter = failed(1);
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [false]);

    replace_plan(&mut w, "the new plan", false, 3);
    let starter = failed(2);
    run(&w, no_issue(&w), &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [true, true]);
    w.cfg.sessions.max_sessions = 4;
    let starter = failed(1);
    run(&w, no_issue(&w), &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [true]);
    let (from, to) = (
        sha256_hex(PLAN_TEXT.as_bytes()),
        sha256_hex(b"the new plan"),
    );
    assert_eq!(plan_changes(&w), [(Some(from), to)]);
}

/// A driver that died after it saved the plan given and before it counted the area's first session:
/// the area had no session, so another plan replaces nothing.
#[test]
fn a_plan_given_to_no_counted_session_is_not_replaced() {
    let (w, gh) = planned(true, 1);
    let given = AreaPlans {
        given: Some("old".into()),
        session: 1,
        ..Default::default()
    };
    let mut record = PlansRecord::default();
    record.areas.insert("07".into(), given);
    record.save(&w.paths).unwrap();
    let starter = finishing(1);
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [false]);
    assert_eq!(plan_changes(&w), []);
}

/// An acceptance holds for one replacement: a plan accepted and given, then replaced, stops the run
/// when it comes back.
#[test]
fn an_acceptance_is_used_once() {
    let b = sha256_hex(PLAN_TEXT.as_bytes());
    let (mut w, gh) = planned(true, 2);
    count_sessions(&w, 1);
    record_plans(&w, Some("old"), Some(&b));
    let starter = finishing(1);
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [true]);

    replace_plan(&mut w, "plan C", false, 3);
    let starter = finishing(1);
    run(&w, no_issue(&w), &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [true]);

    replace_plan(&mut w, PLAN_TEXT, true, 9);
    std::fs::remove_file(w.paths.driver_log()).unwrap();
    let c = sha256_hex(b"plan C");
    let gh = no_issue(&w);
    stops_uncounted(&w, gh, OwnerReason::PlanChanged, &[&b, &c], "B again");
}

/// Sessions that ran in between with `plans_by = "session"` had plans of their own: back to
/// `"owner"`, the same plan counts as replaced, from one not known.
#[test]
fn sessions_without_an_approved_plan_in_between() {
    for stop_on_change in [false, true] {
        let (mut w, gh) = planned(stop_on_change, 1);
        run(&w, gh, &finishing(1), &Parts::good(), None);
        let owners = std::mem::replace(&mut w.cfg.areas.plans, Plans::BySession);
        w.cfg.sessions.max_sessions = 2;
        let between = finishing(1);
        run(&w, no_issue(&w), &between, &Parts::good(), None);
        assert_eq!(between.bodies(), [Body::default()]);
        assert_eq!(plan_changes(&w), []);

        w.cfg.areas.plans = owners;
        w.cfg.sessions.max_sessions = 4;
        std::fs::remove_file(w.paths.driver_log()).unwrap();
        let new = sha256_hex(PLAN_TEXT.as_bytes());
        if stop_on_change {
            let words = [new.as_str(), "not known"];
            let gh = no_issue(&w);
            stops_uncounted(&w, gh, OwnerReason::PlanChanged, &words, "back to owner");
        } else {
            let starter = finishing(2);
            run(&w, no_issue(&w), &starter, &Parts::good(), None);
            assert_eq!(told(&starter), [true, true]);
            assert_eq!(plan_changes(&w), [(None, new)]);
        }
    }
}

/// Sessions given back, tried twice or failed, in one run and over two, are no sessions without a
/// plan.
#[test]
fn ordinary_sessions_do_not_look_replaced() {
    let (mut w, gh) = planned(true, 3);
    let starter = FakeStarter::new();
    let lines = limit(false, None);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    starter.push_session(exited(1), &lines);
    starter.push_session_err("cannot connect: refused");
    starter.push_session(exited(1), &[]);
    starter.push_session(exited(1), &lines);
    starter.push_session(exited(1), &[]);
    starter.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(used(&w, "07"), 3);
    assert_eq!(told(&starter), [false; 6]);
    w.cfg.sessions.max_sessions = 4;
    let starter = finishing(1);
    run(&w, no_issue(&w), &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [false]);
    assert_eq!(plan_changes(&w), []);
    assert_eq!(count_of(&w, "stopped_for_owner"), 0);
}

/// The one retry after an unreachable socket reads the plan again and sends that, and the session
/// is still told that the plan was replaced: the first try reached nobody.
#[test]
fn the_retry_reads_the_plan_again() {
    let (w, gh) = planned(false, 2);
    count_sessions(&w, 1);
    record_plans(&w, Some("old"), None);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect: refused");
    starter.push_session(exited(0), &[]);
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(told(&starter), [true, true]);
    assert_eq!(plan_changes(&w).len(), 1);

    let (w, gh) = planned(false, 1);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect: refused");
    starter.push_session(exited(0), &[]);
    let file = w.cfg.checkout.join(plan_path("07"));
    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
        std::fs::write(file, "another").unwrap();
    }));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::PlanMismatch);
    assert_eq!(starter.calls().len(), 1, "no second call");
}

/// With `plans_by = "session"` no plan is read, sent or recorded, whatever `plans.json` holds.
#[test]
fn no_plan_with_plans_by_session() {
    let (w, gh) = one_session();
    let starter = finishing(1);
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(starter.bodies(), [Body::default()]);
    assert!(!w.paths.plans().exists());

    let (w, gh) = one_session();
    std::fs::write(w.paths.plans(), "{").unwrap();
    let starter = finishing(1);
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(starter.bodies(), [Body::default()]);
}

// ---- 0.3.0, plan 2, Task 8: the receipt for the approved plan, and the gate ----

/// The SHA-256 of `PLAN_TEXT`.
fn plan_sha() -> String {
    sha256_hex(PLAN_TEXT.as_bytes())
}

/// The session account's receipt for the plan `sha256` and the rulings `ids`, at `head`.
fn plan_receipt(id: u64, head: &str, ids: &str, sha256: &str) -> Value {
    let line = format!("factoryctl receipt: area 07 head {head} rulings {ids} plan {sha256}");
    gq_comment(id, Some("session-bot"), &format!("Done.\n{line}\n"))
}

/// Area 07 with its open issue and an open PR that passes every other rule, its comments by how many
/// sessions have run: `comments` for 0, 1 and so on.
fn green_pr(w: &World, comments: Vec<Vec<Value>>) -> FakeGh {
    let mut gh = FakeGh::new();
    for (stage, list) in comments.into_iter().enumerate() {
        comments_at(&mut gh, stage, list, vec![]);
    }
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    branch_head(&mut gh, Some(HEAD));
    gh
}

fn plans_of(w: &World) -> AreaPlans {
    PlansRecord::load(&w.paths).unwrap().area("07")
}

/// A green pull request waits (`plan_unread`) until a session that finished left a right receipt for
/// the plan, with no ruling unread; then it merges, and the plan is read.
#[test]
fn a_plan_is_read_by_its_receipt() {
    let (w, _) = planned(true, 5);
    let right = plan_receipt(200, HEAD, "none", &plan_sha());
    let gh = green_pr(&w, vec![vec![], vec![right]]);
    let starter = finishing(1);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(wait_reasons(&w), ["plan_unread"]);
    assert!(merged(&gh.calls()));
    assert_eq!(plans_of(&w).read, Some(plan_sha()));
    assert!(!w.paths.after_session().exists());
}

/// A finished session without a right receipt leaves the plan unread even with no ruling unread, and
/// two in a row stop the run (`no_receipt`), naming the line such a build asks for.
#[test]
fn two_finished_sessions_without_a_plan_receipt_stop() {
    let (sha, other) = (plan_sha(), "cd".repeat(32));
    let elsewhere = "1111111111111111111111111111111111111111";
    let rows = [
        ("none", vec![]),
        (
            "another plan",
            vec![plan_receipt(200, HEAD, "none", &other)],
        ),
        (
            "another head",
            vec![plan_receipt(200, elsewhere, "none", &sha)],
        ),
        ("today's line", vec![receipt(200, HEAD, "1")]),
        (
            "today's line after a right one",
            vec![
                plan_receipt(200, HEAD, "none", &sha),
                receipt(201, HEAD, "1"),
            ],
        ),
    ];
    for (name, comments) in rows {
        let (w, _) = planned(true, 5);
        let gh = green_pr(&w, vec![vec![], comments]);
        // The second session leaves nothing new: what is there before it does not count for it.
        let starter = finishing(3);
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason, OwnerReason::NoReceipt, "{name}");
        assert!(detail.contains("rulings ... plan ...`"), "{name}: {detail}");
        assert_eq!(starter.calls().len(), 2, "{name}");
        assert_eq!(w.clock.sleeps(), [MINUTE; 4], "{name}: read again twice");
        assert_eq!(wait_reasons(&w), ["plan_unread"; 3], "{name}");
        assert!(!merged(&gh.calls()), "{name}");
        assert_eq!(plans_of(&w).read, None, "{name}");
    }
}

/// Only a session that finished reads the plan: one that failed or was closed and left a right
/// receipt does not.
#[test]
fn a_failed_session_reads_no_plan() {
    for reply in [
        SessionReply::Exited(1),
        SessionReply::Closed,
        SessionReply::LateRefused("no".into()),
    ] {
        let (w, _) = planned(true, 1);
        let right = plan_receipt(200, HEAD, "none", &plan_sha());
        let gh = green_pr(&w, vec![vec![], vec![right]]);
        let starter = FakeStarter::new();
        let name = format!("{reply:?}");
        let run = SessionRun {
            reply,
            accepted: None,
            unjournaled: None,
        };
        starter.push_session(run, &[]);
        run_keep(&w, &gh, &starter, &Parts::good());
        assert!(!merged(&gh.calls()), "{name}");
        assert_eq!(plans_of(&w).read, None, "{name}");
    }
}

/// One receipt for both: it marks the rulings and the plan, or, wrong in either, neither.
#[test]
fn one_receipt_for_the_rulings_and_the_plan() {
    let sha = plan_sha();
    for (name, line, right) in [
        ("both", plan_receipt(200, HEAD, "101", &sha), true),
        ("no ruling", plan_receipt(200, HEAD, "none", &sha), false),
        (
            "another plan",
            plan_receipt(200, HEAD, "101", &"cd".repeat(32)),
            false,
        ),
        ("today's line", receipt(200, HEAD, "101"), false),
    ] {
        let (w, _) = planned(true, 1);
        let gh = green_pr(&w, vec![vec![ruling()], vec![ruling(), line]]);
        run_keep(&w, &gh, &finishing(1), &Parts::good());
        assert_eq!(merged(&gh.calls()), right, "{name}");
        assert_eq!(plans_of(&w).read, right.then(|| sha.clone()), "{name}");
        if !right {
            let record = Record::load(&w.paths).unwrap().area("07");
            assert!(!record.comments[0].read, "{name}");
        }
    }
}

/// The area's first session files the issue and leaves its receipt there, also when GitHub lists the
/// issue only on the second read.
#[test]
fn the_receipt_on_an_issue_the_session_filed() {
    for slow in [false, true] {
        let (w, _) = planned(true, 1);
        let right = plan_receipt(200, HEAD, "none", &plan_sha());
        let mut gh = FakeGh::new();
        comments_at(&mut gh, 1, vec![right], vec![]);
        if slow {
            let after = format!("{}#1", issues_path(&w.cfg));
            gh.on(Method::Get, &after, Ok(json!([])));
        }
        let filed = vec![issue(&w.cfg, "07", &[])];
        issues(&mut gh, &w.cfg, vec![vec![], filed]);
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        branch_head(&mut gh, Some(HEAD));
        let got = run_keep(&w, &gh, &finishing(1), &Parts::good());
        assert_eq!(got, end(0, RunEndReason::Built), "slow {slow}");
        assert_eq!(w.clock.sleeps().len(), usize::from(slow));
        assert_eq!(plans_of(&w).read, Some(plan_sha()));
    }
}

/// The plan read is the one the session was given, kept with its saved exit, not the one the config
/// names by then: that one is still unread, and the gate waits.
#[test]
fn the_plan_read_is_the_one_given() {
    let sha = plan_sha();
    for (name, receipted, read) in [
        ("a receipt for the plan given", &sha, Some(sha.clone())),
        ("one for the plan now", &sha256_hex(b"plan B"), None),
    ] {
        let (mut w, _) = planned(false, 1);
        count_sessions(&w, 1);
        record_plans(&w, Some(&sha), None);
        replace_plan(&mut w, "plan B", false, 1);
        let given = AfterSession {
            area: "07".into(),
            session: 1,
            snapshot: Snapshot {
                issue: Some(47),
                ..Default::default()
            },
            exit: Some(0),
            plan: Some(GivenPlan {
                sha256: sha.clone(),
                changed: false,
            }),
        };
        after_file::save(&w.paths, &given).unwrap();
        let gh = green_pr(&w, vec![vec![plan_receipt(200, HEAD, "none", receipted)]]);
        let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "{name}");
        assert_eq!(wait_reasons(&w), ["plan_unread"], "{name}");
        assert_eq!(plans_of(&w).read, read, "{name}");
        assert!(!merged(&gh.calls()), "{name}");
    }
}

/// A plan that was replaced is told until it is read, and no longer.
#[test]
fn a_replaced_plan_is_no_longer_told_once_read() {
    let (w, _) = planned(false, 3);
    count_sessions(&w, 1);
    record_plans(&w, Some("old"), None);
    // No pull request, so a second session follows.
    let mut gh = FakeGh::new();
    let right = plan_receipt(200, HEAD, "none", &plan_sha());
    comments_at(&mut gh, 0, vec![], vec![]);
    comments_at(&mut gh, 1, vec![right], vec![]);
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    for state in ["open", "closed"] {
        gh.on(Method::Get, &pulls_path(&w.cfg, "07", state), Ok(json!([])));
    }
    branch_head(&mut gh, Some(HEAD));
    let starter = finishing(2);
    run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(told(&starter), [true, false]);
    assert!(!plans_of(&w).replaced);
}

/// The driver stopped between the two files: the rulings are saved as read and the plan is not, so
/// nothing merges; the next run makes the step again, and the area merges without another session.
#[test]
fn a_crash_between_the_rulings_and_the_plan() {
    let (w, _) = planned(true, 1);
    let line = plan_receipt(200, HEAD, "101", &plan_sha());
    let gh = green_pr(&w, vec![vec![ruling()], vec![ruling(), line.clone()]]);
    let mut starter = Watching::new(&w.paths);
    starter.inner = finishing(1);
    starter.on_call = vec![(1, |p| {
        std::fs::create_dir(p.dir.join(format!("plans.json.tmp-{}", std::process::id()))).unwrap();
    })];
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::Config);
    assert!(Record::load(&w.paths).unwrap().area("07").comments[0].read);
    assert_eq!(plans_of(&w).read, None);
    assert!(w.paths.after_session().exists(), "the step is still owed");
    assert!(!merged(&gh.calls()));

    let blocker = format!("plans.json.tmp-{}", std::process::id());
    std::fs::remove_dir(w.paths.dir.join(blocker)).unwrap();
    let gh = green_pr(&w, vec![vec![ruling(), line]]);
    let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(plans_of(&w).read, Some(plan_sha()));
}

/// The gate at a run's start, by what `plans.json` says: it merges only when the plan approved now is
/// the one read and no session had another since.
#[test]
fn the_gate_merges_only_a_plan_read() {
    let sha = plan_sha();
    let rows = [
        ("read", Some(&*sha), Some(&*sha), 1, true),
        ("given, not read", Some(&*sha), None, 1, false),
        ("another read", Some(&*sha), Some("old"), 1, false),
        (
            "read, replaced, put back",
            Some("old"),
            Some(&*sha),
            1,
            false,
        ),
        (
            "read, then a session without a plan",
            Some(&*sha),
            Some(&*sha),
            2,
            false,
        ),
        ("no record", None, None, 1, false),
    ];
    for (name, given, read, sessions, merges) in rows {
        let (w, _) = planned(false, sessions);
        count_sessions(&w, sessions);
        let mut record = PlansRecord::default();
        let plans = AreaPlans {
            given: given.map(str::to_string),
            read: read.map(str::to_string),
            session: 1,
            ..Default::default()
        };
        record.areas.insert("07".into(), plans);
        record.save(&w.paths).unwrap();
        let gh = green_pr(&w, vec![vec![]]);
        run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
        assert_eq!(merged(&gh.calls()), merges, "{name}");
        let waits: &[&str] = if merges { &[] } else { &["plan_unread"] };
        assert_eq!(wait_reasons(&w), waits, "{name}");
    }
}

/// A `plans.json` that cannot be read never merges a green pull request: the run stops (`config`).
/// With `plans_by = "session"` it is not looked at.
#[test]
fn an_unreadable_plans_record_never_merges() {
    for by_session in [false, true] {
        let (mut w, _) = planned(true, 5);
        if by_session {
            w.cfg.areas.plans = Plans::BySession;
        }
        std::fs::write(w.paths.plans(), "{").unwrap();
        let gh = green_pr(&w, vec![vec![]]);
        let starter = FakeStarter::new();
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert!(starter.calls().is_empty());
        assert_eq!(merged(&gh.calls()), by_session);
        if by_session {
            assert_eq!(got, end(0, RunEndReason::Built));
        } else {
            let (reason, detail) = owner_event(&w);
            assert_eq!(reason, OwnerReason::Config);
            assert!(detail.contains("plans.json"), "{detail}");
        }
    }
}

/// `plans.json` says that area 07's session 1, the only one counted, was given the approved plan and
/// read it.
fn plan_read_by_session_1(w: &World) {
    count_sessions(w, 1);
    let mut record = PlansRecord::default();
    let plans = AreaPlans {
        given: Some(plan_sha()),
        read: Some(plan_sha()),
        session: 1,
        ..Default::default()
    };
    record.areas.insert("07".into(), plans);
    record.save(&w.paths).unwrap();
}

/// A plan read once, replaced for a session that failed, then put back: the old receipt does not count,
/// though the next session is given it again and fails too. The area merges once a session read it.
#[test]
fn a_plan_put_back_must_be_read_again() {
    let (mut w, _) = planned(false, 1);
    plan_read_by_session_1(&w);
    for (text, sessions) in [("plan A", 2), (PLAN_TEXT, 3)] {
        replace_plan(&mut w, text, false, sessions);
        let gh = green_pr(&w, vec![vec![]]);
        let starter = FakeStarter::new();
        starter.push_session(exited(1), &[]);
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert!(!merged(&gh.calls()), "{text}: merged unread");
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "{text}");
        assert_eq!(starter.calls().len(), 1, "{text}");
    }
    assert_eq!(wait_reasons(&w), ["plan_unread"; 4]);

    w.cfg.sessions.max_sessions = 4;
    let right = plan_receipt(200, HEAD, "none", &plan_sha());
    let gh = green_pr(&w, vec![vec![], vec![right]]);
    let got = run_keep(&w, &gh, &finishing(1), &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(merged(&gh.calls()));
}

/// As above, but the driver died once it had recorded that session 3 is given the plan put back, and
/// before it counted it: no session had it, and the gate waits.
#[test]
fn a_plan_put_back_and_never_given_is_unread() {
    let (w, _) = planned(false, 2);
    count_sessions(&w, 2);
    let mut record = PlansRecord::default();
    let had_another = AreaPlans {
        given: Some("plan A's".into()),
        read: Some(plan_sha()),
        replaced: true,
        session: 2,
        ..Default::default()
    };
    let given = had_another.after_giving(&plan_sha(), true, 3);
    record.areas.insert("07".into(), given);
    record.save(&w.paths).unwrap();
    let gh = green_pr(&w, vec![vec![]]);
    let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert!(!merged(&gh.calls()), "merged unread");
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(wait_reasons(&w), ["plan_unread"]);
}

/// A session given back, by a wait or by a stop, then one under `plans_by = "session"`: back to
/// `"owner"` with the plan read before, that one's work is not merged on the old receipt, and the next
/// session is told.
#[test]
fn a_session_given_back_hides_none_without_a_plan() {
    let mut wrong = Vec::new();
    for (name, why) in [
        ("a usage limit", RunEndReason::WaitUsedUp),
        ("an account error", RunEndReason::Owner),
    ] {
        let (mut w, gh) = planned(false, 9);
        plan_read_by_session_1(&w);
        let cap = std::mem::replace(&mut w.cfg.sessions.limit_wait_hours, 1);
        // A wait longer than the cap: the session is given back, and the run ends.
        let lines = match why {
            RunEndReason::WaitUsedUp => {
                limit(false, Some(w.clock.now().unix_timestamp() + 3 * 3600))
            }
            _ => failing(false, None, "billing_error"),
        };
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let starter = FakeStarter::new();
        starter.push_session(exited(1), &lines);
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got.reason, why, "{name}");
        assert_eq!(used(&w, "07"), 1, "{name}: given back");

        // Later, so that no run writes to the log of another.
        w.clock.advance(HOUR);
        w.cfg.sessions.limit_wait_hours = cap;
        let owners = std::mem::replace(&mut w.cfg.areas.plans, Plans::BySession);
        w.cfg.sessions.max_sessions = 2;
        run(&w, no_issue(&w), &finishing(1), &Parts::good(), None);
        assert_eq!(used(&w, "07"), 2, "{name}");

        w.clock.advance(HOUR);
        w.cfg.areas.plans = owners;
        w.cfg.sessions.max_sessions = 3;
        let gh = green_pr(&w, vec![vec![]]);
        let starter = FakeStarter::new();
        starter.push_session(exited(1), &[]);
        run_keep(&w, &gh, &starter, &Parts::good());
        if merged(&gh.calls()) || told(&starter) != [true] {
            let merged = merged(&gh.calls());
            wrong.push(format!(
                "{name}: merged {merged}, told {:?}",
                told(&starter)
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A give-back that cannot save the plan's record gives nothing back, and the run stops for the owner.
/// With `plans_by = "session"` the record is not looked at.
#[test]
fn a_give_back_needs_the_plans_record() {
    for by_session in [false, true] {
        let (mut w, gh) = planned(false, 1);
        if by_session {
            w.cfg.areas.plans = Plans::BySession;
        }
        let lines = failing(false, None, "billing_error");
        let mut starter = Watching::new(&w.paths);
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        starter.inner.push_session(exited(1), &lines);
        starter.on_call = vec![(1, |p| std::fs::write(p.plans(), "{").unwrap())];
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(3, RunEndReason::Owner));
        let (reason, detail) = owner_event(&w);
        if by_session {
            assert_eq!(reason, OwnerReason::ClaudeAccount);
            assert_eq!(used(&w, "07"), 0);
        } else {
            assert_eq!(reason, OwnerReason::Config);
            assert!(
                detail.contains("plans.json") && detail.contains("nothing was given back"),
                "{detail}"
            );
            assert_eq!(used(&w, "07"), 1);
        }
    }
}

/// A give-back whose count cannot be saved after `plans.json` was lowered (#105, decision 3): the
/// plan's record is put back as it was before the session ended, so nothing was given back, and the
/// run stops for the owner.
#[test]
fn give_back_count_unwritable_puts_the_plan_record_back() {
    let (w, gh) = planned(false, 1);
    let lines = limit(false, None);
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut starter = Watching::new(&w.paths);
    starter.inner.push_session(exited(1), &lines);
    // During the session: the record as the session left it kept aside, and `sessions.toml`
    // blocked.
    starter.on_call = vec![(1, |p| {
        std::fs::copy(p.plans(), p.dir.join("plans.json.before")).unwrap();
        std::fs::create_dir(
            p.dir
                .join(format!("sessions.toml.tmp-{}", std::process::id())),
        )
        .unwrap();
    })];
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("nothing was given back"), "{detail}");
    assert_eq!(used(&w, "07"), 1);
    let before = std::fs::read_to_string(w.paths.dir.join("plans.json.before")).unwrap();
    assert_eq!(std::fs::read_to_string(w.paths.plans()).unwrap(), before);
    assert_eq!(plans_of(&w).session, 1);
}

// ---- 0.3.0, plan 2, Task 9: the owner's issues ----

/// `issue`, created by the `User` `login`.
fn by(mut issue: Value, login: &str) -> Value {
    issue["user"] = json!({"login": login, "type": "User"});
    issue
}

/// A world whose owner files the areas' issues.
fn owner_issues(areas: &[&str]) -> World {
    let mut w = world(areas);
    w.cfg.areas.issues_by = Author::Owner;
    w
}

/// `area` has no pull request, open or merged.
fn no_pr(gh: &mut FakeGh, cfg: &BuildConfig, area: &str) {
    for state in ["open", "closed"] {
        gh.on(Method::Get, &pulls_path(cfg, area, state), Ok(json!([])));
    }
}

/// With no issue by the owner, the run stops before anything is done for a session: nothing is
/// counted, saved, updated or started, and an open pull request is not merged.
#[test]
fn no_session_without_the_owners_issue() {
    for (name, filed, words) in [
        ("no issue", None, vec!["area 07"]),
        (
            "someone else's",
            Some("session-bot"),
            vec!["#47", "session-bot", "accept comments m39 07"],
        ),
    ] {
        let w = owner_issues(&["07"]);
        let list = filed.map(|f| by(issue(&w.cfg, "07", &[]), f));
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![list.into_iter().collect()]);
        gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
        let starter = finishing(1);
        let got = run_keep(&w, &gh, &starter, &Parts::good());
        assert_eq!(got, end(3, RunEndReason::Owner), "{name}");
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason.as_str(), "issue_missing", "{name}: {detail}");
        let title = "\"M39 build, area 07: <subject>\"";
        for word in words.into_iter().chain([title, "the label m39-area"]) {
            assert!(detail.contains(word), "{name}: no {word:?} in {detail}");
        }
        assert!(starter.calls().is_empty(), "{name}");
        assert_eq!(starter.update_count(), 0, "{name}");
        assert_eq!(used(&w, "07"), 0, "{name}");
        assert_eq!(count_of(&w, "session_started"), 0, "{name}");
        assert!(!w.paths.after_session().exists(), "{name}");
        assert!(!merged(&gh.calls()), "{name}");
    }
}

/// The owner's issue, in any letter case of the login, starts the area's sessions.
#[test]
fn the_owners_issue_starts_the_area() {
    for login in ["owner", "OWNER"] {
        let mut w = owner_issues(&["07"]);
        w.cfg.sessions.max_sessions = 1;
        let mut gh = FakeGh::new();
        let list = vec![by(issue(&w.cfg, "07", &[]), login)];
        issues(&mut gh, &w.cfg, vec![list]);
        no_pr(&mut gh, &w.cfg, "07");
        let starter = finishing(1);
        let got = run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "{login}");
        assert_eq!(starter.calls().len(), 1, "{login}");
    }
}

/// Only the area reached is asked for its issue: area 06, built, has a session's; area 07 is built
/// though 08's is a session's and 09 has none; the run stops where 08 is reached.
#[test]
fn only_the_area_reached_needs_the_owners_issue() {
    let w = owner_issues(&["06", "07", "08", "09"]);
    let mut gh = FakeGh::new();
    let list = vec![
        by(issue(&w.cfg, "06", &[&w.cfg.labels.built]), "session-bot"),
        by(issue(&w.cfg, "07", &[]), "owner"),
        by(issue(&w.cfg, "08", &[]), "session-bot"),
    ];
    issues(&mut gh, &w.cfg, vec![list]);
    built_on_github(&mut gh, &w.cfg, "06");
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    no_pr(&mut gh, &w.cfg, "08");
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(count_of(&w, "area_built"), 1);
    assert!(merged(&gh.calls()));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason.as_str(), "issue_missing", "{detail}");
    assert!(
        detail.contains("area 08") && detail.contains("#48"),
        "{detail}"
    );
}

/// A merged area without the built label, its issue filed by a session before the owner filed them: it
/// is marked built and the run goes on.
#[test]
fn a_merged_area_with_a_sessions_issue_is_built() {
    let w = owner_issues(&["07"]);
    let mut gh = FakeGh::new();
    let list = vec![by(issue(&w.cfg, "07", &[]), "session-bot")];
    issues(&mut gh, &w.cfg, vec![list]);
    gh.on(
        Method::Get,
        &pulls_path(&w.cfg, "07", "open"),
        Ok(json!([])),
    );
    built_on_github(&mut gh, &w.cfg, "07");
    let merged = json!({"number": 17, "merge_commit_sha": MERGE_SHA, "head": {"sha": HEAD}});
    gh.on(Method::Get, &format!("{R}/pulls/17"), Ok(merged));
    for to in ["labels", "comments"] {
        gh.on(
            Method::Post,
            &format!("{R}/issues/47/{to}"),
            Ok(json!({"id": 1})),
        );
    }
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(count_of(&w, "area_built"), 1);
    assert!(starter.calls().is_empty());
    assert_eq!(used(&w, "07"), 0);
}

/// What the stop says to do works: the look recorded the other issue, so once the owner's has
/// replaced it the run stops until `accept comments`, then the area starts.
#[test]
fn the_owners_issue_replaces_another() {
    let mut w = owner_issues(&["07"]);
    w.cfg.sessions.max_sessions = 1;
    let reason_of = |w: &World| match last_owner_stop(w) {
        Some((reason, _)) => reason,
        None => panic!("no stop"),
    };
    let mut gh = FakeGh::new();
    let other = by(issue(&w.cfg, "07", &[]), "session-bot");
    issues(&mut gh, &w.cfg, vec![vec![other]]);
    no_pr(&mut gh, &w.cfg, "07");
    run(&w, gh, &finishing(1), &Parts::good(), None);
    assert_eq!(reason_of(&w).as_str(), "issue_missing");

    w.clock.advance(HOUR);
    let replaced = |w: &World| {
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![by(issue_v(60, true), "owner")]]);
        no_pr(&mut gh, &w.cfg, "07");
        gh
    };
    run(&w, replaced(&w), &finishing(1), &Parts::good(), None);
    assert_eq!(reason_of(&w), OwnerReason::CommentsChanged);

    // As `accept comments` saves it.
    let mut record = Record::load(&w.paths).unwrap();
    let accepted = record
        .area("07")
        .accept(Some(60), &Default::default(), "owner")
        .unwrap();
    record.areas.insert("07".into(), accepted);
    record.save(&w.paths).unwrap();
    w.clock.advance(HOUR);
    let starter = finishing(1);
    run(&w, replaced(&w), &starter, &Parts::good(), None);
    assert_eq!(starter.calls().len(), 1);
}

/// The last `stopped_for_owner`.
fn last_owner_stop(w: &World) -> Option<(OwnerReason, String)> {
    events(w).iter().rev().find_map(|e| match &e.event {
        Event::StoppedForOwner { reason, detail, .. } => Some((reason.clone(), detail.clone())),
        _ => None,
    })
}

// ---- 0.3.0, plan 2, Task 10: protected files changed on the base branch (#84) ----

use factoryctl::driver::{BaseChange, base_changes};

const BASE_AT: &str = "b00000000000000000000000000000000000000b";
const BUILD_AT: &str = "c00000000000000000000000000000000000000c";
const MET_AT: &str = "d00000000000000000000000000000000000000d";

/// `(path, mode, sha)` of a tree's files.
type Files<'a> = &'a [(&'a str, &'a str, &'a str)];

fn branch_read(branch: &str) -> String {
    format!("{R}/branches/{branch}")
}

fn compare_read() -> String {
    format!("{R}/compare/{BASE_AT}...{BUILD_AT}?per_page=1")
}

fn commit_read(commit: &str) -> String {
    format!("{R}/git/commits/{commit}")
}

/// The read of the tree of `commit` ([`on_tree`]).
fn tree_read(commit: &str) -> String {
    format!("{R}/git/trees/tree-{commit}?recursive=1")
}

fn on_tree(gh: &mut FakeGh, commit: &str, files: Files) {
    let entries: Vec<Value> = files
        .iter()
        .map(|(path, mode, sha)| {
            let kind = if *mode == "160000" { "commit" } else { "blob" };
            json!({"path": path, "mode": mode, "type": kind, "sha": sha})
        })
        .collect();
    gh.on(
        Method::Get,
        &commit_read(commit),
        Ok(json!({"tree": {"sha": format!("tree-{commit}")}})),
    );
    gh.on(
        Method::Get,
        &tree_read(commit),
        Ok(json!({"truncated": false, "tree": entries})),
    );
}

/// The two branches at their commits, meeting at `MET_AT`, and the trees of all three.
fn branches_at(gh: &mut FakeGh, met: Files, base: Files, build: Files) {
    for (branch, at) in [("main", BASE_AT), ("m39-build", BUILD_AT)] {
        let head = json!({"commit": {"sha": at}});
        gh.on(Method::Get, &branch_read(branch), Ok(head));
    }
    gh.on(
        Method::Get,
        &compare_read(),
        Ok(json!({"status": "diverged", "merge_base_commit": {"sha": MET_AT}})),
    );
    on_tree(gh, MET_AT, met);
    on_tree(gh, BASE_AT, base);
    on_tree(gh, BUILD_AT, build);
}

const FILE: &str = "100644";
const CI: &str = ".github/workflows/ci.yml";

/// `ci.yml` changed on the base branch only.
fn ci_changed(gh: &mut FakeGh) {
    let old: Files = &[(CI, FILE, "old")];
    branches_at(gh, old, &[(CI, FILE, "new")], old);
}

fn failed(status: Option<u16>, kind: GhErrorKind) -> Result<Value, GhError> {
    Err(GhError {
        status,
        message: "no answer".into(),
        kind,
    })
}

/// Which protected files are reported, from the three trees: the merge base's, the base branch's
/// and the integration branch's.
#[test]
fn base_changes_by_tree() {
    type Row<'a> = (
        &'a str,
        Files<'a>,
        Files<'a>,
        Files<'a>,
        &'a [(&'a str, bool)],
    );
    let old: Files = &[(CI, FILE, "old")];
    let new: Files = &[(CI, FILE, "new")];
    let own: Files = &[(CI, FILE, "own")];
    let rows: Vec<Row> = vec![
        ("changed on the base branch", old, new, old, &[(CI, false)]),
        ("added on the base branch", &[], new, &[], &[(CI, false)]),
        ("removed on the base branch", old, &[], old, &[(CI, false)]),
        // A rename is its two paths: the new one added, the old one removed.
        (
            "renamed on the base branch",
            old,
            &[(".github/workflows/build.yml", FILE, "old")],
            old,
            &[(".github/workflows/build.yml", false), (CI, false)],
        ),
        (
            "its mode alone",
            old,
            &[(CI, "100755", "old")],
            old,
            &[(CI, false)],
        ),
        (
            "a file turned into a link",
            &[("CLAUDE.md", FILE, "a")],
            &[("CLAUDE.md", "120000", "b")],
            &[("CLAUDE.md", FILE, "a")],
            &[("CLAUDE.md", false)],
        ),
        (
            "a submodule's commit",
            &[("sub/.claude", "160000", "a")],
            &[("sub/.claude", "160000", "b")],
            &[("sub/.claude", "160000", "a")],
            &[("sub/.claude", false)],
        ),
        ("changed on the integration branch", old, old, own, &[]),
        ("added on the integration branch", &[], &[], own, &[]),
        ("removed on the integration branch", old, old, &[], &[]),
        // As after a squash of the base branch's change too: the merge base stays.
        ("the same change on both", old, new, new, &[]),
        ("added alike on both", &[], new, new, &[]),
        ("removed on both", old, &[], &[], &[]),
        ("changed differently on both", old, new, own, &[(CI, true)]),
        ("added differently on both", &[], new, own, &[(CI, true)]),
        ("changed and removed", old, new, &[], &[(CI, true)]),
        ("removed and changed", old, &[], own, &[(CI, true)]),
        (
            "unprotected files",
            &[("src/a.rs", FILE, "old")],
            &[("src/a.rs", FILE, "new"), ("docs/b.md", FILE, "new")],
            &[("src/a.rs", FILE, "old")],
            &[],
        ),
        // Merged in: the merge base is then the base branch's commit of that time.
        ("after the base branch was merged in", new, new, new, &[]),
        ("merged in, then changed there", new, new, own, &[]),
        (
            "several, by path",
            old,
            &[("src/CLAUDE.md", FILE, "n"), (CI, FILE, "new")],
            own,
            &[(CI, true), ("src/CLAUDE.md", false)],
        ),
    ];
    let w = world(&["07"]);
    for (name, met, base, build, want) in rows {
        let mut gh = FakeGh::new();
        branches_at(&mut gh, met, base, build);
        let want: Vec<BaseChange> = want
            .iter()
            .map(|(path, both_sides)| BaseChange {
                path: path.to_string(),
                both_sides: *both_sides,
            })
            .collect();
        assert_eq!(base_changes(&gh, &w.cfg, &w.protected), Ok(want), "{name}");
    }
}

/// A merge base that is the base branch's commit means the base branch has not moved: no commit
/// or tree is read.
#[test]
fn no_base_change_when_the_merge_base_is_the_base() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    let met_at_base = json!({"status": "ahead", "merge_base_commit": {"sha": BASE_AT}});
    gh.on(Method::Get, &compare_read(), Ok(met_at_base));
    ci_changed(&mut gh);
    assert_eq!(base_changes(&gh, &w.cfg, &w.protected), Ok(vec![]));
    let read: Vec<String> = gh.calls().into_iter().map(|(_, path, _)| path).collect();
    assert!(read.contains(&compare_read()), "{read:?}");
    assert!(
        !read
            .iter()
            .any(|p| p.contains("/git/commits/") || p.contains("/git/trees/")),
        "{read:?}"
    );
}

/// A plan named in `[areas.plans]` is left out, of whatever area and whatever other pattern covers
/// it; every other file of its folder is compared.
#[test]
fn base_changes_leave_the_approved_plans_out() {
    let (mut w, _) = owner_plans(&["07", "08"], false, 1);
    w.cfg.protected_extra.push("docs/plans/".into());
    let (seven, eight) = (plan_path("07"), plan_path("08"));
    let base: Files = &[
        (&seven, FILE, "new"),
        (&eight, FILE, "new"),
        ("docs/plans/README.md", FILE, "new"),
    ];
    let mut gh = FakeGh::new();
    branches_at(&mut gh, &[], base, &[]);
    for (approved, want) in [
        (vec![], vec![&*seven, &*eight, "docs/plans/README.md"]),
        (vec!["08"], vec![&*seven, "docs/plans/README.md"]),
        (vec!["07", "08"], vec!["docs/plans/README.md"]),
    ] {
        for area in &approved {
            approve(&mut w, area, b"any");
        }
        let protected = Protected::for_build(&w.cfg).unwrap();
        let mut got: Vec<String> = base_changes(&gh, &w.cfg, &protected)
            .unwrap()
            .into_iter()
            .map(|c| c.path)
            .collect();
        got.sort();
        let mut want = want;
        want.sort();
        assert_eq!(got, want, "{approved:?}");
    }
}

/// A read that fails, or a tree cut short, is never "no change": an error, with whether it is an
/// outage. Only an integration branch that is not there yet is nothing to report.
#[test]
fn base_changes_reads_that_fail() {
    let w = world(&["07"]);
    let cut = || Ok(json!({"truncated": true, "tree": []}));
    let not_found = || failed(Some(404), GhErrorKind::Other);
    let mut rows: Vec<(String, Result<Value, GhError>, bool)> = Vec::new();
    for path in [
        branch_read("main"),
        branch_read("m39-build"),
        compare_read(),
        commit_read(MET_AT),
        commit_read(BASE_AT),
        commit_read(BUILD_AT),
        tree_read(MET_AT),
        tree_read(BASE_AT),
        tree_read(BUILD_AT),
    ] {
        rows.push((path.clone(), failed(None, GhErrorKind::Unreachable), true));
        rows.push((path.clone(), failed(Some(502), GhErrorKind::Busy), true));
        rows.push((
            path.clone(),
            failed(Some(401), GhErrorKind::Rejected),
            false,
        ));
        rows.push((path.clone(), Ok(json!({})), false));
        if path.contains("git/trees") {
            rows.push((path.clone(), cut(), false));
        }
        if path != branch_read("m39-build") {
            rows.push((path, not_found(), false));
        }
    }
    for (path, answer, waits) in rows {
        let name = format!("{path}: {answer:?}");
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &path, answer);
        ci_changed(&mut gh);
        let (why, waited) = base_changes(&gh, &w.cfg, &w.protected).expect_err(&name);
        assert_eq!(waited, waits, "{name}: {why}");
    }

    let mut gh = FakeGh::new();
    gh.on(Method::Get, &branch_read("m39-build"), not_found());
    ci_changed(&mut gh);
    assert_eq!(base_changes(&gh, &w.cfg, &w.protected), Ok(vec![]));
}

/// The fixture's one area and session with `stop_on_base_change` as given, and `ci.yml` changed on
/// the base branch.
fn base_changed(stop: bool) -> (World, FakeGh) {
    let (mut w, mut gh) = one_session();
    w.cfg.stop_on_base_change = stop;
    ci_changed(&mut gh);
    (w, gh)
}

/// The files of every `base_changed`.
fn base_events(w: &World) -> Vec<Vec<BaseChange>> {
    let of = |e: &Envelope| match &e.event {
        Event::BaseChanged { area, files } => {
            assert_eq!(area, "07");
            Some(files.clone())
        }
        _ => None,
    };
    events(w).iter().filter_map(of).collect()
}

/// `stop_on_base_change = true`: the run stops before the area's first session, also when the area
/// was granted more, and nothing is counted.
#[test]
fn base_change_stops_before_the_first_session() {
    for granted in [0, 2] {
        let (w, gh) = base_changed(true);
        let mut c = Counts::load(&w.paths).unwrap();
        c.grant("07", granted);
        c.save(&w.paths).unwrap();
        let (starter, parts) = (finishing(1), Parts::good());
        let got = run(&w, gh, &starter, &parts, None);
        assert_eq!(got, end(3, RunEndReason::Owner));
        let (reason, detail) = owner_event(&w);
        assert_eq!(reason.as_str(), "base_changed", "{detail}");
        for word in [CI, "main", "m39-build"] {
            assert!(detail.contains(word), "no {word:?} in {detail}");
        }
        assert!(!detail.contains("both sides"), "{detail}");
        assert_no_session(&w, &starter, "base_changed");
        assert!(!w.paths.after_session().exists());
        let sent = parts.notifier.sent.lock().unwrap().clone();
        assert!(
            sent.iter()
                .any(|(_, m)| m.contains(CI) && m.contains("a merge commit")),
            "{sent:?}"
        );
    }
}

/// The detail names at most 20 files, and which of them changed on both sides.
#[test]
fn base_change_stop_names_twenty_files() {
    let (mut w, mut gh) = one_session();
    w.cfg.stop_on_base_change = true;
    let paths: Vec<String> = (0..23).map(|n| format!(".github/f{n:02}")).collect();
    let base: Vec<(&str, &str, &str)> = paths.iter().map(|p| (p.as_str(), FILE, "new")).collect();
    branches_at(&mut gh, &[], &base, &[(".github/f00", FILE, "own")]);
    run(&w, gh, &finishing(1), &Parts::good(), None);
    let (_, detail) = owner_event(&w);
    assert!(
        detail.contains(".github/f00 (changed on both sides), .github/f01,"),
        "{detail}"
    );
    assert!(detail.contains(".github/f19 and 3 more"), "{detail}");
    assert!(!detail.contains("f20"), "{detail}");
}

/// `stop_on_base_change = false`: logged and notified once for the area's start, and the session
/// starts.
#[test]
fn base_change_is_told_and_the_run_goes_on() {
    let (mut w, gh) = base_changed(false);
    w.cfg.sessions.max_sessions = 2;
    let (starter, parts) = (finishing(2), Parts::good());
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 2);
    let want = BaseChange {
        path: CI.into(),
        both_sides: false,
    };
    assert_eq!(base_events(&w), [vec![want]]);
    let at = |event: &str| names(&w).iter().position(|n| n == event).unwrap();
    assert!(at("base_changed") < at("session_started"));
    let sent = parts.notifier.sent.lock().unwrap().clone();
    let told = sent.iter().filter(|(_, m)| m.contains(CI)).count();
    assert_eq!(told, 1, "{sent:?}");
    assert_eq!(count_of(&w, "stopped_for_owner"), 0);
}

/// A first session that is given back leaves the area at its start: not told again in this run.
#[test]
fn base_change_is_told_once_for_a_start() {
    let (w, gh) = base_changed(false);
    let starter = Timed::new(&w);
    starter.push(200, 1, &failing(false, None, "server_error"));
    starter.push(600, 0, &worked());
    run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(starter.calls.get(), 2);
    assert_eq!(*starter.used_during.borrow(), [1, 1]);
    assert_eq!(base_events(&w).len(), 1);
}

/// An area that has had a session is never stopped in the middle, whatever the setting: the
/// branches are not even read.
#[test]
fn base_change_is_not_looked_for_after_the_first_session() {
    for (stop, first_area_started) in [(true, true), (false, true), (true, false)] {
        let (mut w, gh) = base_changed(stop);
        w.cfg.sessions.max_sessions = 2;
        count_sessions(&w, u32::from(first_area_started));
        let starter = finishing(2);
        run_keep(&w, &gh, &starter, &Parts::good());
        let read = gh.calls().iter().any(|(_, p, _)| *p == branch_read("main"));
        assert_eq!(read, !first_area_started, "{stop}");
        let sessions = if first_area_started { 1 } else { 0 };
        assert_eq!(starter.calls().len(), sessions, "{stop}");
        assert!(base_events(&w).is_empty(), "{stop}");
    }
}

/// Nothing is said, and the session starts, when there is nothing to report or no integration
/// branch yet.
#[test]
fn no_base_change_starts_the_session() {
    let old: Files = &[(CI, FILE, "old")];
    for there in [true, false] {
        let (mut w, mut gh) = one_session();
        w.cfg.stop_on_base_change = true;
        if !there {
            let gone = failed(Some(404), GhErrorKind::Other);
            gh.on(Method::Get, &branch_read("m39-build"), gone);
        }
        branches_at(&mut gh, old, old, &[(CI, FILE, "own")]);
        let starter = finishing(1);
        run(&w, gh, &starter, &Parts::good(), None);
        assert_eq!(starter.calls().len(), 1, "{there}");
        assert_eq!(count_of(&w, "stopped_for_owner"), 0, "{there}");
        assert!(base_events(&w).is_empty(), "{there}");
    }
}

/// A failed read is tried three times, a minute apart, then waited out when it is an outage, and
/// the owner's when it is not, as a truncated tree is. No session is counted meanwhile.
#[test]
fn base_change_reads_are_tried_and_waited_out() {
    let outage = || failed(Some(502), GhErrorKind::Busy);
    let cut = || Ok(json!({"truncated": true, "tree": []}));
    for stop in [true, false] {
        for (name, path, answer, times) in [
            ("twice", branch_read("main"), outage(), 2),
            ("lasting", compare_read(), outage(), 3),
        ] {
            let (mut w, mut gh) = one_session();
            w.cfg.stop_on_base_change = stop;
            for _ in 0..times {
                gh.on(Method::Get, &path, answer.clone());
            }
            ci_changed(&mut gh);
            let starter = finishing(1);
            run(&w, gh, &starter, &Parts::good(), None);
            assert_eq!(w.clock.sleeps()[..2], [MINUTE, MINUTE], "{name}");
            assert_eq!(waits(&w).len(), usize::from(times == 3), "{name}");
            // Found once GitHub is back.
            assert_eq!(starter.calls().len(), usize::from(!stop), "{name}");
            assert_eq!(base_events(&w).len(), usize::from(!stop), "{name}");
            if stop {
                assert_eq!(owner_event(&w).0.as_str(), "base_changed", "{name}");
                assert_eq!(used(&w, "07"), 0, "{name}");
            }
        }
        for (path, answer, word) in [
            (tree_read(BUILD_AT), cut(), "truncated"),
            (
                compare_read(),
                failed(Some(401), GhErrorKind::Rejected),
                "no answer",
            ),
        ] {
            let (mut w, mut gh) = one_session();
            w.cfg.stop_on_base_change = stop;
            gh.on(Method::Get, &path, answer);
            // The last answer repeats: never read well.
            let mut again = FakeGh::new();
            ci_changed(&mut again);
            for p in [
                branch_read("main"),
                branch_read("m39-build"),
                compare_read(),
                commit_read(MET_AT),
                commit_read(BASE_AT),
                commit_read(BUILD_AT),
                tree_read(MET_AT),
                tree_read(BASE_AT),
            ] {
                if p != path {
                    gh.on(Method::Get, &p, again.call(Method::Get, &p, &[]));
                }
            }
            let starter = finishing(1);
            let got = run(&w, gh, &starter, &Parts::good(), None);
            assert_eq!(got, end(3, RunEndReason::Owner), "{word}");
            let (reason, detail) = owner_event(&w);
            assert_eq!(reason, OwnerReason::GithubError, "{word}");
            assert!(detail.contains(word), "{detail}");
            assert_no_session(&w, &starter, word);
        }
    }
}

/// The stop file and an interrupt are obeyed between two tries.
#[test]
fn base_change_retry_obeys_a_stop() {
    for interrupt in [false, true] {
        let (w, mut gh) = one_session();
        gh.on(
            Method::Get,
            &branch_read("main"),
            failed(Some(502), GhErrorKind::Busy),
        );
        let want = if interrupt {
            w.clock.interrupt.set(Some(Interrupt::Signal));
            end(1, RunEndReason::Interrupted)
        } else {
            let paths = StatePaths::for_build(&w.cfg);
            *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
                write_stop(&paths, StopMode::Session).unwrap();
            }));
            end(0, RunEndReason::StopSession)
        };
        let starter = finishing(1);
        assert_eq!(run(&w, gh, &starter, &Parts::good(), None), want);
        assert_eq!(w.clock.sleeps(), [MINUTE]);
        assert_no_session(&w, &starter, "stopped");
    }
}

/// The tamper check and the plan's checks come first.
#[test]
fn base_change_comes_after_the_plan() {
    let (mut w, mut gh) = owner_plans(&["07"], false, 1);
    w.cfg.stop_on_base_change = true;
    ci_changed(&mut gh);
    run(&w, gh, &finishing(1), &Parts::good(), None);
    assert_eq!(owner_event(&w).0, OwnerReason::PlanMissing);

    let (w, gh) = base_changed(true);
    let parts = parts_with(vec![Err(TamperFailure::Problems(vec!["changed".into()]))]);
    run(&w, gh, &finishing(1), &parts, None);
    assert_eq!(owner_event(&w).0, OwnerReason::Tamper);
}

// ---- submodule pins in `area_built` (0.3.0, plan 3, Task 1: #66) ----

const PIN_REPO: &str = "Consultologist/consultologist-package-format";
const PIN_AT: &str = "external/package-format";
const PIN_OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PIN_NEW: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PIN_MODULES: &[u8] = b"[submodule \"external/package-format\"]\n\tpath = external/package-format\n\turl = git@github.com:Consultologist/consultologist-package-format.git\n";

/// The merge `MERGE_SHA` of `HEAD` moved `PIN_AT` from `PIN_OLD` to `PIN_NEW`, which is at the head
/// of the content repository's integration branch.
fn pin_moved(gh: &mut FakeGh, cfg: &BuildConfig) {
    use common::pins::{compare, file, merged, status, sub};
    merged(
        gh,
        cfg,
        MERGE_SHA,
        HEAD,
        vec![sub(PIN_AT, PIN_OLD)],
        vec![sub(PIN_AT, PIN_NEW), file(".gitmodules", PIN_MODULES)],
        &[PIN_MODULES],
    );
    common::pins::integration(
        gh,
        cfg,
        vec![sub(PIN_AT, PIN_NEW), file(".gitmodules", PIN_MODULES)],
    );
    common::pins::branch_at(gh, PIN_REPO, &cfg.integration_branch, PIN_NEW);
    compare(gh, PIN_REPO, PIN_NEW, PIN_NEW, status("identical", 0));
    compare(gh, PIN_REPO, PIN_OLD, PIN_NEW, status("ahead", 0));
}

/// The one `area_built` of `w`'s log, and its text.
fn the_area_built(w: &World) -> (Event, String) {
    let built: Vec<Envelope> = events(w)
        .into_iter()
        .filter(|e| matches!(e.event, Event::AreaBuilt { .. }))
        .collect();
    assert_eq!(built.len(), 1, "{built:?}");
    let text = factoryctl::events::render_text(&built[0]);
    (built[0].event.clone(), text)
}

fn pin_event(pins_unknown: bool) -> Event {
    Event::AreaBuilt {
        area: "07".into(),
        pr: 17,
        merge_sha: MERGE_SHA.into(),
        head_sha: HEAD.into(),
        pins: if pins_unknown {
            vec![]
        } else {
            vec![factoryctl::gate::pins::Pin {
                path: PIN_AT.into(),
                repository: PIN_REPO.into(),
                from: Some(PIN_OLD.into()),
                to: PIN_NEW.into(),
            }]
        },
        pins_unknown,
        pins_refused: false,
        totals: none_used(),
    }
}

/// The gate's merge: `area_built` names the pin it moved, one line of text each with GitHub's
/// compare link.
#[test]
fn area_built_names_the_pins_a_merge_moved() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    pin_moved(&mut gh, &w.cfg);
    gate_bare(&mut gh, &w.cfg, "07", vec![merged_ok()], "success");
    let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    let (event, text) = the_area_built(&w);
    assert_eq!(event, pin_event(false));
    assert!(
        text.ends_with(&format!(
            "\n  {PIN_AT} ({PIN_REPO}): {PIN_OLD} to {PIN_NEW}, https://github.com/{PIN_REPO}/compare/{PIN_OLD}...{PIN_NEW}"
        )),
        "{text}"
    );
}

/// A merge found afterwards and marked then (no open PR, a merged one without the built label):
/// its pins are read from the merge and named the same way; when they cannot be read, the event
/// says so.
#[test]
fn area_built_names_the_pins_of_a_merge_found_afterwards() {
    for readable in [true, false] {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
        gh.on(
            Method::Get,
            &pulls_path(&w.cfg, "07", "open"),
            Ok(json!([])),
        );
        built_on_github(&mut gh, &w.cfg, "07");
        let merged = json!({"number": 17, "merge_commit_sha": MERGE_SHA, "head": {"sha": HEAD}});
        gh.on(Method::Get, &format!("{R}/pulls/17"), Ok(merged));
        for to in ["labels", "comments"] {
            gh.on(
                Method::Post,
                &format!("{R}/issues/47/{to}"),
                Ok(json!({"id": 1})),
            );
        }
        if readable {
            pin_moved(&mut gh, &w.cfg);
        }
        let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
        assert_eq!(got, end(0, RunEndReason::Built), "{readable}");
        let (event, text) = the_area_built(&w);
        assert_eq!(event, pin_event(!readable), "{readable}");
        let want = if readable {
            format!("https://github.com/{PIN_REPO}/compare/{PIN_OLD}...{PIN_NEW}")
        } else {
            "the submodule pins it moved could not be read".to_string()
        };
        assert!(text.contains(&want), "{text}");
    }
}

/// A merge whose answer was lost, read back as the gate's (owed, then marked): its pins are read from
/// the merge, as for any merge found afterwards.
#[test]
fn area_built_names_the_pins_of_an_owed_merge() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    pin_moved(&mut gh, &w.cfg);
    gate_bare(
        &mut gh,
        &w.cfg,
        "07",
        vec![Err(down_err(GhErrorKind::Unreachable)), merged_ok()],
        "success",
    );
    let pr = format!("{R}/pulls/17");
    for _ in 0..2 {
        gh.on(Method::Get, &pr, Ok(pr17(&w.cfg, HEAD, None)));
    }
    gh.on(Method::Get, &pr, Ok(pr17(&w.cfg, HEAD, Some(true))));
    let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    let (event, _) = the_area_built(&w);
    assert_eq!(event, pin_event(false));
}

// ---- 0.3.0, #100: a merge with a squash for the pull request's own commits ----

/// A commit of the pull request's that changes `CLAUDE.md`, which `HEAD` puts back.
const SQUASH_C1: &str = "c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";

/// The integration branch at the pins' newest commit, and the head's own commits: `SQUASH_C1`,
/// which changes the owner's `CLAUDE.md`, and `HEAD`, which puts it back. Scripted before the gate,
/// so these answers come first.
fn put_back(gh: &mut FakeGh, cfg: &BuildConfig) {
    use common::commits::{listed, listing};
    use common::pins::{INTEGRATION_HEAD, PIN_BASE, file, merged, tree};
    let claude = file("CLAUDE.md", b"the owner's\n");
    let at_head = vec![claude.clone(), file("src/a.rs", b"a change\n")];
    common::pins::integration(gh, cfg, at_head.clone());
    merged(gh, cfg, MERGE_SHA, HEAD, vec![claude], at_head, &[]);
    tree(
        gh,
        cfg,
        SQUASH_C1,
        vec![file("CLAUDE.md", b"a session's\n")],
    );
    listing(
        gh,
        cfg,
        INTEGRATION_HEAD,
        HEAD,
        vec![listed(SQUASH_C1, &[PIN_BASE]), listed(HEAD, &[SQUASH_C1])],
    );
}

fn squash_event() -> Event {
    let at = |commit: &str| factoryctl::events::Squashed {
        commit: commit.into(),
        path: "CLAUDE.md".into(),
    };
    Event::MergedSquashed {
        area: "07".into(),
        pr: 17,
        commits: vec![at(SQUASH_C1), at(HEAD)],
    }
}

/// The merge methods the gate's merge calls used.
fn methods(gh: &FakeGh) -> Vec<String> {
    gh.calls()
        .into_iter()
        .filter(|(m, p, _)| *m == Method::Put && p.ends_with("/merge"))
        .flat_map(|(_, _, f)| f)
        .filter(|(k, _)| k == "merge_method")
        .map(|(_, v)| v)
        .collect()
}

/// The gate squashes the pull request: `merged_squashed` names each commit and path, then
/// `area_built` follows.
#[test]
fn merged_squashed_comes_before_area_built() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    put_back(&mut gh, &w.cfg);
    gate_bare(&mut gh, &w.cfg, "07", vec![merged_ok()], "success");
    let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(methods(&gh), ["squash"]);
    let all = events(&w);
    let at = all
        .iter()
        .position(|e| e.event == squash_event())
        .unwrap_or_else(|| panic!("{all:?}"));
    assert!(
        matches!(all[at + 1].event, Event::AreaBuilt { .. }),
        "{all:?}"
    );
    let text = factoryctl::events::render_text(&all[at]);
    assert!(
        text.contains(&format!(
            "PR #17 merged with a squash, since its own commits changed and put back what it may \
             not change (2 changes):\n  CLAUDE.md in {SQUASH_C1}\n  CLAUDE.md in {HEAD}"
        )),
        "{text}"
    );
}

/// A squash whose answer was lost, read back as the gate's: `merged_squashed` is written once, when
/// the merge is found made.
#[test]
fn merged_squashed_for_an_owed_merge() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    put_back(&mut gh, &w.cfg);
    gate_bare(
        &mut gh,
        &w.cfg,
        "07",
        vec![Err(down_err(GhErrorKind::Unreachable)), merged_ok()],
        "success",
    );
    let pr = format!("{R}/pulls/17");
    for _ in 0..2 {
        gh.on(Method::Get, &pr, Ok(pr17(&w.cfg, HEAD, None)));
    }
    gh.on(Method::Get, &pr, Ok(pr17(&w.cfg, HEAD, Some(true))));
    let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(methods(&gh), ["squash"]);
    let all = events(&w);
    let squashes: Vec<usize> = all
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e.event, Event::MergedSquashed { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(squashes.len(), 1, "{all:?}");
    assert_eq!(all[squashes[0]].event, squash_event());
    assert!(
        matches!(all[squashes[0] + 1].event, Event::AreaBuilt { .. }),
        "{all:?}"
    );
}

// ---- tokens and cost (0.3.0, #82) ----

/// A `result` line in 2.1.330's shape with these figures.
fn result_with(input: u64, cost_usd: f64) -> String {
    format!(
        "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"total_cost_usd\":{cost_usd},\"usage\":{{\"input_tokens\":{input},\"cache_creation_input_tokens\":1,\"cache_read_input_tokens\":2,\"output_tokens\":3}},\"modelUsage\":{{\"claude-sonnet-5-5\":{{\"costUSD\":{cost_usd}}}}}}}"
    )
}

fn usage_with(input: u64, cost_usd: f64) -> factoryctl::state::Usage {
    factoryctl::state::Usage {
        input,
        output: 3,
        cache_read: 2,
        cache_written: 1,
        cost_usd,
        models: vec!["claude-sonnet-5-5".into()],
        more_models: 0,
    }
}

/// The run's start, as the events and `usage.json` give it.
const THIS_RUN: &str = "2026-11-23T12:00:00Z";
const EARLIER_RUN: &str = "2026-11-20T08:00:00Z";

/// Area 07: a failed session, the wait, a finished one, the merge; `usage.json` holds `before`
/// first. Returns the run's end.
fn two_sessions(w: &World, first: &[&str], second: &[&str]) -> RunEnd {
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(exited(1), first);
    starter.push_session(exited(0), second);
    run(w, gh, &starter, &Parts::good(), None)
}

fn session_usages(w: &World) -> Vec<Option<factoryctl::state::Usage>> {
    events(w)
        .into_iter()
        .filter_map(|e| match e.event {
            Event::SessionEnded { usage, .. } => Some(usage),
            _ => None,
        })
        .collect()
}

fn area_totals(w: &World) -> Option<factoryctl::state::Totals> {
    events(w)
        .into_iter()
        .find_map(|e| match e.event {
            Event::AreaBuilt { totals, .. } => Some(totals),
            _ => None,
        })
        .expect("an area_built event")
}

fn run_totals(w: &World) -> Option<factoryctl::state::Totals> {
    match last_event(w) {
        Event::RunEnded { totals, .. } => totals,
        other => panic!("want run_ended, got {other:?}"),
    }
}

/// `session_ended` has each session's figures from the last `result` line of its log, kept in
/// `usage.json` with its area and run; `area_built` totals the area across runs, `run_ended` the
/// run across areas; a session whose log has no `result` line is unknown, never zero.
#[test]
fn usage_per_session_area_and_run() {
    use factoryctl::state::{SessionUsage, Totals, Usage, UsageRecord};
    let w = world(&["07"]);
    let earlier = vec![
        SessionUsage {
            area: "07".into(),
            session: 1,
            run: EARLIER_RUN.into(),
            usage: None,
        },
        SessionUsage {
            area: "08".into(),
            session: 1,
            run: EARLIER_RUN.into(),
            usage: Some(usage_with(1000, 9.0)),
        },
    ];
    UsageRecord {
        format: 1,
        sessions: earlier.clone(),
    }
    .save(&w.paths)
    .unwrap();
    let (a, b) = (result_with(10, 0.5), result_with(20, 1.0));
    let got = two_sessions(&w, &[&a, "factoryctl: exit 1"], &[&b]);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(
        session_usages(&w),
        [Some(usage_with(10, 0.5)), Some(usage_with(20, 1.0))]
    );
    let record = UsageRecord::load(&w.paths).unwrap();
    let mut want = earlier;
    for (n, input, cost) in [(1, 10, 0.5), (2, 20, 1.0)] {
        want.push(SessionUsage {
            area: "07".into(),
            session: n,
            run: THIS_RUN.into(),
            usage: Some(usage_with(input, cost)),
        });
    }
    assert_eq!(record.sessions, want);
    let both = Usage {
        input: 30,
        output: 6,
        cache_read: 4,
        cache_written: 2,
        cost_usd: 1.5,
        models: vec!["claude-sonnet-5-5".into()],
        more_models: 0,
    };
    assert_eq!(
        area_totals(&w),
        Some(Totals {
            sessions: 3,
            unknown: 1,
            usage: both.clone(),
        })
    );
    assert_eq!(
        run_totals(&w),
        Some(Totals {
            sessions: 2,
            unknown: 0,
            usage: both,
        })
    );
    // The notification of `area_built` says it too.
    let text: Vec<String> = events(&w)
        .iter()
        .map(factoryctl::events::render_text)
        .collect();
    assert!(
        text.iter().any(|t| t.contains("area 07: built")
            && t.contains("the area's 3 sessions, 1 of them unknown")),
        "{text:?}"
    );
}

/// A session that ended without a `result` line (killed, the socket closed) is unknown: no
/// figures in its `session_ended`, `null` in `usage.json`, counted as unknown in the totals.
#[test]
fn usage_unknown_without_a_result_line() {
    use factoryctl::state::{Totals, UsageRecord};
    let w = world(&["07"]);
    let b = result_with(20, 1.0);
    let got = two_sessions(&w, &["{\"type\":\"system\",\"subtype\":\"init\"}"], &[&b]);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(session_usages(&w), [None, Some(usage_with(20, 1.0))]);
    let record = UsageRecord::load(&w.paths).unwrap();
    assert_eq!(record.sessions.len(), 2);
    assert_eq!(record.sessions[0].usage, None);
    let want = Some(Totals {
        sessions: 2,
        unknown: 1,
        usage: usage_with(20, 1.0),
    });
    assert_eq!(area_totals(&w), want);
    assert_eq!(run_totals(&w), want);
}

/// A run with no session has no figures to total: `run_ended` says none, not unknown.
#[test]
fn usage_of_a_run_without_sessions() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![issue(&w.cfg, "07", &[&w.cfg.labels.built])]],
    );
    built_on_github(&mut gh, &w.cfg, "07");
    let got = run(&w, gh, &FakeStarter::new(), &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert_eq!(run_totals(&w), Some(factoryctl::state::Totals::default()));
}

/// A `usage.json` that cannot be read or written is noted in the session's log and stops
/// nothing: the session's own event keeps its figures, and the totals that cannot be read are
/// left out, never shown as zero. The file is left as it was.
#[test]
fn usage_file_failures_stop_nothing() {
    for row in [
        "not JSON",
        "another format",
        "a folder",
        "cannot be written",
    ] {
        let w = world(&["07"]);
        let file = w.paths.usage();
        let tmp = file.with_file_name(format!("usage.json.tmp-{}", std::process::id()));
        match row {
            "not JSON" => std::fs::write(&file, "{").unwrap(),
            "another format" => std::fs::write(&file, "{\"format\":2,\"sessions\":[]}").unwrap(),
            "a folder" => std::fs::create_dir(&file).unwrap(),
            // The atomic write's temporary file cannot be made: the file reads as no sessions.
            _ => std::fs::create_dir(&tmp).unwrap(),
        }
        let before = std::fs::read(&file).ok();
        let (a, b) = (result_with(10, 0.5), result_with(20, 1.0));
        let got = two_sessions(&w, &[&a], &[&b]);
        assert_eq!(got, end(0, RunEndReason::Built), "row {row}");
        assert_eq!(
            session_usages(&w),
            [Some(usage_with(10, 0.5)), Some(usage_with(20, 1.0))],
            "row {row}"
        );
        assert_eq!(std::fs::read(&file).ok(), before, "row {row}");
        for n in [0, 1] {
            let log = w.paths.session_log(
                "07",
                parse_time(THIS_RUN).unwrap() + time::Duration::hours(n),
            );
            let text = std::fs::read_to_string(&log).unwrap();
            assert!(
                text.contains(
                    "factoryctl-driver: the session's tokens and cost could not be kept in"
                ) && text.contains("usage.json"),
                "row {row}: {text}"
            );
        }
        if row == "cannot be written" {
            // Ruling R15: the two sessions whose figures could not be kept count as unknown, never
            // left out.
            let missed = unknown(2);
            assert_eq!(area_totals(&w), missed, "row {row}");
            assert_eq!(run_totals(&w), missed, "row {row}");
            std::fs::remove_dir(&tmp).unwrap();
        } else {
            assert_eq!(area_totals(&w), None, "row {row}");
            assert_eq!(run_totals(&w), None, "row {row}");
        }
    }
}

/// The totals of a run or an area without sessions.
fn none_used() -> Option<factoryctl::state::Totals> {
    Some(factoryctl::state::Totals::default())
}

/// The totals of `n` sessions whose logs had no `result` line that could be read.
fn unknown(n: u32) -> Option<factoryctl::state::Totals> {
    Some(factoryctl::state::Totals {
        sessions: n,
        unknown: n,
        usage: Default::default(),
    })
}

/// Ruling R15: a session whose figures could not be kept counts as unknown in the area's and the
/// run's totals, beside the sessions that were kept; the file holds only those.
#[test]
fn usage_not_kept_counts_as_unknown() {
    use factoryctl::state::{Totals, UsageRecord};
    let w = world(&["07"]);
    let tmp = w
        .paths
        .usage()
        .with_file_name(format!("usage.json.tmp-{}", std::process::id()));
    std::fs::create_dir(&tmp).unwrap();
    // Writable again during the wait after the first session.
    let again = tmp.clone();
    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || std::fs::remove_dir(&again).unwrap()));
    let (a, b) = (result_with(10, 0.5), result_with(20, 1.0));
    let got = two_sessions(&w, &[&a], &[&b]);
    assert_eq!(got, end(0, RunEndReason::Built));
    let record = UsageRecord::load(&w.paths).unwrap();
    assert_eq!(record.sessions.len(), 1);
    assert_eq!(record.sessions[0].session, 2);
    let want = Some(Totals {
        sessions: 2,
        unknown: 1,
        usage: usage_with(20, 1.0),
    });
    assert_eq!(area_totals(&w), want);
    assert_eq!(run_totals(&w), want);
}

// ---- old session logs (0.3.0, #94) ----

/// A session log of `area` in the world's `logs/`, started `days` before the clock's now, holding
/// `body`: its path.
fn old_log(w: &World, area: &str, days: i64, body: &str) -> std::path::PathBuf {
    let started = w.clock.now() - time::Duration::days(days);
    let p = w.paths.session_log(area, started);
    std::fs::write(&p, body).unwrap();
    p
}

fn logs_removed(w: &World) -> Vec<(u64, u64, String)> {
    events(w)
        .iter()
        .filter_map(|e| match &e.event {
            Event::LogsRemoved {
                files,
                bytes,
                detail,
            } => Some((*files, *bytes, detail.clone())),
            _ => None,
        })
        .collect()
}

/// At the start of a run (after the look), after each merge and at the end of the run: an area no
/// longer listed goes by age at once, a listed area's logs only once it is built, and the young and
/// the unbuilt stay. Only names factoryctl writes, plain files directly in `logs/`: the rest stays.
#[test]
fn old_logs_go_at_the_start_and_after_a_merge() {
    let w = world(&["07"]);
    std::fs::write(&w.tool_config, tool_text("keep_days = 30")).unwrap();
    let unlisted = old_log(&w, "99", 40, "abc");
    let old_07 = old_log(&w, "07", 40, "hello");
    let young_07 = old_log(&w, "07", 1, "x");
    // Not factoryctl's names, a link named as a log, and the state's own files: never deleted.
    let logs = w.paths.logs();
    let outside = w.paths.dir.join("outside.jsonl");
    std::fs::write(&outside, "keep").unwrap();
    let link = w
        .paths
        .session_log("98", w.clock.now() - time::Duration::days(50));
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    std::fs::write(logs.join("notes.txt"), "x").unwrap();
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
    let n = names(&w);
    let at = |name: &str| n.iter().position(|x| x == name).unwrap();
    let removed: Vec<usize> = n
        .iter()
        .enumerate()
        .filter(|(_, x)| *x == "logs_removed")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(removed.len(), 2, "{n:?}");
    // The first before the session, the second after the merge; none at the end (nothing left).
    assert!(
        at("run_started") < removed[0] && removed[0] < at("session_started"),
        "{n:?}"
    );
    assert!(
        at("area_built") < removed[1] && removed[1] < at("run_ended"),
        "{n:?}"
    );
    assert_eq!(
        logs_removed(&w),
        [(1, 3, String::new()), (1, 5, String::new())]
    );
    assert!(!unlisted.exists() && !old_07.exists());
    assert!(young_07.exists());
    assert!(link.symlink_metadata().is_ok());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    assert!(logs.join("notes.txt").exists());
    assert!(w.paths.driver_log().exists());
    // The session's own log is young: it stays.
    assert!(w.paths.session_log("07", w.clock.now()).exists());
}

/// `0` keeps every log until the whole build is finished, then the run that finishes it deletes
/// them all, the session's own included; `driver.log` stays.
#[test]
fn zero_deletes_every_log_when_the_run_finishes_the_build() {
    for logs_line in [
        "keep_days = 0",
        "max_megabytes = 0",
        "keep_days = 0\nmax_megabytes = 9",
    ] {
        let w = world(&["07"]);
        std::fs::write(&w.tool_config, tool_text(logs_line)).unwrap();
        let old_07 = old_log(&w, "07", 400, "hello");
        let unlisted = old_log(&w, "99", 400, "abc");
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
        assert_eq!(got, end(0, RunEndReason::Built), "{logs_line}");
        // Nothing at the start: an area is left.
        let n = names(&w);
        assert_eq!(
            n.iter().filter(|x| *x == "logs_removed").count(),
            1,
            "{logs_line}: {n:?}"
        );
        let removed = logs_removed(&w);
        assert_eq!(removed[0].0, 3, "{logs_line}: {removed:?}");
        assert!(!old_07.exists() && !unlisted.exists(), "{logs_line}");
        assert!(
            !w.paths.session_log("07", w.clock.now()).exists(),
            "{logs_line}"
        );
        assert!(w.paths.driver_log().exists());
    }
}

/// `0` with an area left deletes nothing by it: a run that does not finish the build keeps every
/// log, an area no longer listed included.
#[test]
fn zero_with_an_area_left_deletes_nothing() {
    let w = world(&["07", "08"]);
    std::fs::write(&w.tool_config, tool_text("keep_days = 0")).unwrap();
    let old_07 = old_log(&w, "07", 400, "hello");
    let unlisted = old_log(&w, "99", 400, "abc");
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![issue(&w.cfg, "07", &[&w.cfg.labels.built])]],
    );
    built_on_github(&mut gh, &w.cfg, "07");
    let starter = FakeStarter::new();
    // Area 08's run stops for the owner: no session left.
    let mut w = w;
    w.cfg.sessions.max_sessions = 0;
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got.code, 4, "{:?}", names(&w));
    assert!(logs_removed(&w).is_empty(), "{:?}", names(&w));
    assert!(old_07.exists() && unlisted.exists());
}

/// A file that cannot be deleted is logged, and the run goes on.
#[test]
fn a_log_that_cannot_be_deleted_stops_nothing() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let w = world(&["07"]);
    std::fs::write(&w.tool_config, tool_text("keep_days = 30")).unwrap();
    let unlisted = old_log(&w, "99", 40, "abc");
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![issue(&w.cfg, "07", &[&w.cfg.labels.built])]],
    );
    built_on_github(&mut gh, &w.cfg, "07");
    let logs = w.paths.logs();
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o500)).unwrap();
    let got = run(&w, gh, &FakeStarter::new(), &Parts::good(), None);
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(got, end(0, RunEndReason::Built));
    // Tried at the start and again at the end of the run that finished the build.
    let removed = logs_removed(&w);
    assert_eq!(removed.len(), 2, "{removed:?}");
    let name = unlisted.file_name().unwrap().to_string_lossy().to_string();
    for (files, bytes, detail) in &removed {
        assert_eq!((*files, *bytes), (0, 0));
        assert!(
            detail.starts_with("1 file could not be deleted: ") && detail.contains(&name),
            "{removed:?}"
        );
    }
    assert!(unlisted.exists());
}

/// The tool's own config is read again before each clean-up: missing, or not the right owner's,
/// nothing is deleted, `driver.log` says so, and the run goes on.
#[test]
fn no_tool_config_deletes_nothing_and_says_so() {
    for broken in ["missing", "unknown key", "group-writable", "secret"] {
        let w = world(&["07"]);
        let unlisted = old_log(&w, "99", 4000, "abc");
        match broken {
            "missing" => std::fs::remove_file(&w.tool_config).unwrap(),
            "unknown key" => {
                std::fs::write(&w.tool_config, tool_text("keep_days = 1\nkeep = 2")).unwrap()
            }
            // Ruling R21: the bad line's value is never repeated.
            "secret" => std::fs::write(&w.tool_config, common::tool_toml_with_secret()).unwrap(),
            _ => {
                std::fs::write(&w.tool_config, tool_text("keep_days = 1")).unwrap();
                std::fs::set_permissions(&w.tool_config, std::fs::Permissions::from_mode(0o664))
                    .unwrap();
            }
        }
        let mut gh = FakeGh::new();
        issues(
            &mut gh,
            &w.cfg,
            vec![vec![issue(&w.cfg, "07", &[&w.cfg.labels.built])]],
        );
        built_on_github(&mut gh, &w.cfg, "07");
        let got = run(&w, gh, &FakeStarter::new(), &Parts::good(), None);
        assert_eq!(got, end(0, RunEndReason::Built), "{broken}");
        let removed = logs_removed(&w);
        // At the start and at the end of the run that finished the build: both say so.
        assert_eq!(removed.len(), 2, "{broken}: {removed:?}");
        for (files, bytes, detail) in &removed {
            assert_eq!((*files, *bytes), (0, 0), "{broken}");
            assert!(
                detail.starts_with(
                    "no session log was deleted: factoryctl's own config cannot be used"
                ) && detail.contains("sudo factoryctl init tool"),
                "{broken}: {detail}"
            );
        }
        assert!(unlisted.exists(), "{broken}");
        let log = std::fs::read_to_string(w.paths.driver_log()).unwrap();
        assert!(!log.contains(common::SECRET), "{broken}: {log}");
    }
}

/// A step after a session still owed: the run that cannot finish it deletes nothing at its start.
#[test]
fn no_clean_up_with_a_step_after_a_session_owed() {
    let w = world(&["07"]);
    std::fs::write(&w.tool_config, tool_text("keep_days = 30")).unwrap();
    let gh = ruled_with_receipt(&w);
    let starter = FakeStarter::new();
    starter.push_session_err("cannot connect to the session socket: refused");
    starter.push_session_err("cannot connect to the session socket: refused");
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert!(w.paths.after_session().exists());
    // Owed now: a log of an area no longer listed, old enough to go.
    let unlisted = old_log(&w, "99", 40, "abc");
    let before = logs_removed(&w).len();
    let next = FakeStarter::new();
    for _ in 0..3 {
        next.push_doctor_run(DoctorRun {
            accepted: None,
            result: Err(DoctorFailure::Failed("cannot connect".into())),
            unjournaled: None,
        });
    }
    let got = run_keep(&w, &gh, &next, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert!(w.paths.after_session().exists());
    assert_eq!(logs_removed(&w).len(), before);
    assert!(unlisted.exists());
}

#[test]
fn logs_removed_reads_and_renders() {
    let e = Event::LogsRemoved {
        files: 3,
        bytes: 1536 * 1024,
        detail: String::new(),
    };
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(
        v,
        json!({"event": "logs_removed", "files": 3, "bytes": 1572864})
    );
    assert_eq!(serde_json::from_value::<Event>(v).unwrap(), e);
    let text = factoryctl::events::render_text(&Envelope {
        format: 1,
        time: "2026-12-18T00:00:00Z".into(),
        build: "m39".into(),
        run: "2026-12-18T00:00:00Z".into(),
        event: Event::LogsRemoved {
            files: 1,
            bytes: 10,
            detail: "1 file could not be deleted: x".into(),
        },
    });
    assert!(
        text.ends_with(
            "old session logs deleted: 1 file, 10 bytes: 1 file could not be deleted: x"
        ),
        "{text}"
    );
    assert!(!factoryctl::notify::notifies(&e));
}

// ---- 0.3.0, #94: the root step's decisions in the journal ----

/// A session's reply whose root step's decision was not written to the journal.
fn unjournaled(reply: SessionReply, why: &str) -> SessionRun {
    SessionRun {
        reply,
        accepted: None,
        unjournaled: Some(why.to_string()),
    }
}

/// The notifications of `journal_missed` sent.
fn journal_notices(parts: &Parts) -> usize {
    let sent = parts.notifier.sent.lock().unwrap().clone();
    sent.iter()
        .filter(|(_, m)| m.contains("was not written to factoryctl's journal"))
        .count()
}

/// With `stop_on_write_failure = false` the root step's line goes on after `unjournaled`: the
/// session starts, each request not written is an event (the update, the session, the doctor
/// after it), and the owner is notified once per session.
#[test]
fn journal_missed_is_notified_once_per_session() {
    let mut w = world(&["07"]);
    w.cfg.sessions.max_sessions = 2;
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    for _ in 0..2 {
        starter.push_update_run(Ok(UpdateRun {
            accepted: None,
            answer: Ok(Updated::Current),
            unjournaled: Some("no journal socket".into()),
            worktree: None,
        }));
        starter.push_session(unjournaled(SessionReply::Exited(0), "journal full"), &[]);
        let mut doctor = common::fixture_rows_pass();
        doctor.unjournaled = Some("not saved".into());
        starter.push_doctor_run(doctor);
    }
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 2);
    assert_eq!(used(&w, "07"), 2);
    let missed: Vec<(String, String)> = events(&w)
        .into_iter()
        .filter_map(|e| match e.event {
            Event::JournalMissed {
                area,
                request,
                detail,
            } => {
                assert_eq!(area, "07");
                Some((request, detail))
            }
            _ => None,
        })
        .collect();
    let one = [
        ("update".to_string(), "no journal socket".to_string()),
        ("session".to_string(), "journal full".to_string()),
        ("doctor".to_string(), "not saved".to_string()),
    ];
    assert_eq!(missed, [one.clone(), one].concat());
    assert_eq!(journal_notices(&parts), 2);
    let logs = session_logs(&w);
    assert_eq!(
        logs.matches("factoryctl-driver: the root step's decision on the session request was not written to factoryctl's journal: journal full").count(),
        2,
        "{logs}"
    );
}

/// A session refused as `journal` (the entry not written with `true`): the run stops for it.
#[test]
fn session_refused_as_journal_stops() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Refused("journal: not written: journal full".into()),
            accepted: None,
            unjournaled: None,
        },
        &[],
    );
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Journal);
    assert!(detail.contains("journal full"), "{detail}");
    assert!(!OwnerReason::Journal.advice().is_empty());
    assert_eq!(count_of(&w, "journal_missed"), 0);
    // R29 (3): the session never started, so it is given back: the run stops before it counts.
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(used(&w, "07"), 0);
    assert!(!w.paths.after_session().exists());
}

/// R28: the root step used the accept request and recorded its baseline, then could not write
/// its entry with `true`, so it refused. The driver says so (`config_accepted_unjournaled`), never
/// that the request was not used; the request is spent, and the run stops as `journal`.
#[test]
fn accept_used_but_not_journaled() {
    let (w, gh) = one_session();
    write_accept_request(&w.paths);
    let starter = FakeStarter::new();
    starter.push_update_run(Err(StartError::Refused(format!(
        "journal: the root step's decision could not be written to factoryctl's journal, and \
         stop_on_write_failure = true in /etc/factoryctl/factoryctl.toml, so nothing starts; the \
         new baseline was recorded all the same, using accept request {NONCE} (a new accept \
         config says no change): journal full"
    ))));
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::Journal);
    assert_eq!(count_of(&w, "config_accepted_unjournaled"), 1);
    assert_eq!(count_of(&w, "config_accept_withdrawn"), 0);
    assert!(!w.paths.accept_config().exists());
    let sent = parts.notifier.sent.lock().unwrap().clone();
    assert!(
        sent.iter()
            .any(|(_, m)| m.contains("the accept request is used")),
        "{sent:?}"
    );
    assert_no_session(&w, &starter, "accept used");
    // Another request's nonce is not this one: withdrawn, as before.
    let (w, gh) = one_session();
    write_accept_request(&w.paths);
    let starter = FakeStarter::new();
    starter.push_update_run(Err(StartError::Refused(format!(
        "journal: not written; using accept request {} (x): journal full",
        "f".repeat(32)
    ))));
    let parts = Parts::good();
    run(&w, gh, &starter, &parts, None);
    assert_eq!(count_of(&w, "config_accepted_unjournaled"), 0);
    assert_eq!(count_of(&w, "config_accept_withdrawn"), 1);
}

/// R29 (1): a `journal_missed` is written even when spending the accept request then stops the
/// run (here an accept for a request the driver did not give).
#[test]
fn journal_missed_before_a_failed_spend() {
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: accepted(NONCE, "~/.gitconfig (changed)"),
            unjournaled: Some("journal full".into()),
        },
        &[],
    );
    let parts = Parts::good();
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::Config);
    assert_eq!(count_of(&w, "journal_missed"), 1);

    // The update's, the same.
    let (w, gh) = one_session();
    let starter = FakeStarter::new();
    starter.push_update_run(Ok(UpdateRun {
        accepted: accepted(NONCE, "~/.gitconfig (changed)"),
        answer: Ok(Updated::Current),
        unjournaled: Some("journal full".into()),
        worktree: None,
    }));
    let parts = Parts::good();
    run(&w, gh, &starter, &parts, None);
    assert_eq!(owner_event(&w).0, OwnerReason::Config);
    assert_eq!(count_of(&w, "journal_missed"), 1);
}

/// R29 (2): a retry loop that starts no session (GitHub down at the tamper check) notifies the
/// journal's miss once, not at each update; the session that then starts is the same one.
#[test]
fn journal_missed_once_across_retries() {
    let (mut w, gh) = one_session();
    w.cfg.sessions.limit_wait_hours = 100;
    let starter = FakeStarter::new();
    for _ in 0..4 {
        starter.push_update_run(Ok(UpdateRun {
            accepted: None,
            answer: Ok(Updated::Current),
            unjournaled: Some("no journal socket".into()),
            worktree: None,
        }));
    }
    starter.push_session(
        unjournaled(SessionReply::Exited(0), "no journal socket"),
        &[],
    );
    let down = || Err(TamperFailure::Unreachable("down".into()));
    let parts = parts_with(vec![down(), down(), down(), Ok(current(&[]))]);
    let got = run(&w, gh, &starter, &parts, None);
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp), "{:?}", names(&w));
    assert_eq!(starter.update_count(), 4);
    assert_eq!(starter.calls().len(), 1);
    assert_eq!(count_of(&w, "journal_missed"), 5);
    assert_eq!(journal_notices(&parts), 1);
}

// ---- the issue list, once per pass (0.4.0, #128) ----

/// How many times the area issues' list was read.
fn issue_list_reads(gh: &FakeGh) -> usize {
    let list = format!("{R}/issues?labels=");
    let calls = gh.calls();
    calls
        .iter()
        .filter(|(_, p, _)| p.starts_with(&list))
        .count()
}

/// The measurement of #128: the walk over twenty built areas to the first unbuilt one, its GitHub
/// reads counted by kind and printed for CI's log. The walk is the look at the run's start and one
/// pass (a look and an area pass) per area; no session is left, so it ends at area 21.
#[test]
fn a_run_over_twenty_built_areas_counts_its_reads() {
    let ids: Vec<String> = (1..=21).map(|n| format!("{n:02}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut w = owner_issues(&ids);
    w.cfg.sessions.max_sessions = 0;
    let mut gh = FakeGh::new();
    let built = [w.cfg.labels.built.as_str()];
    let list = ids.iter().map(|&a| {
        let labels: &[&str] = if a == "21" { &[] } else { &built };
        by(issue(&w.cfg, a, labels), "owner")
    });
    let list: Vec<Value> = list.collect();
    issues(&mut gh, &w.cfg, vec![list]);
    for a in ids.iter().filter(|a| **a != "21") {
        built_on_github(&mut gh, &w.cfg, a);
    }
    no_pr(&mut gh, &w.cfg, "21");
    let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));

    let calls = gh.calls();
    let pulls = |state: &str| {
        let want = format!("{R}/pulls?state={state}&");
        calls
            .iter()
            .filter(|(_, p, _)| p.starts_with(&want))
            .count()
    };
    let (lists, merged, open) = (issue_list_reads(&gh), pulls("closed"), pulls("open"));
    let comments = gh.comment_reads().len();
    let all = calls.len() + comments;
    // Straight to stderr, past the test harness's capture, so that CI's log shows the counts.
    let _ = writeln!(
        std::io::stderr(),
        "20 built areas and 1 unbuilt, GitHub reads: issue list {lists}, merged PRs {merged}, \
         comments {comments}, open PRs {open}, all {all}"
    );
    // The start's look and 21 passes. The start's look reads the merged PR of all 20 built
    // areas; later looks skip those, so each pass reads only its own area's (the built check for
    // 01 to 20, and area 21's "no open PR" check). The comments are the unbuilt area's, once per
    // look.
    assert_eq!(lists, 22);
    assert_eq!(merged, 20 + 21);
    assert_eq!(comments, 22);
}

/// The merged-PR reads of `area` so far.
fn merged_pr_reads(gh: &FakeGh, cfg: &BuildConfig, area: &str) -> usize {
    let want = pulls_path(cfg, area, "closed");
    gh.calls().iter().filter(|(_, p, _)| *p == want).count()
}

/// An area found built is not read again by the run's later looks (0.4.0, #128): only the
/// start's look and its own pass read its merged PR. Nothing is kept for the next run.
#[test]
fn a_look_skips_the_merged_pr_of_an_area_found_built_in_this_run() {
    let mut w = world(&["07", "08"]);
    w.cfg.sessions.max_sessions = 0;
    let mut gh = FakeGh::new();
    let list = vec![
        issue(&w.cfg, "07", &[&w.cfg.labels.built]),
        issue(&w.cfg, "08", &[]),
    ];
    issues(&mut gh, &w.cfg, vec![list]);
    built_on_github(&mut gh, &w.cfg, "07");
    no_pr(&mut gh, &w.cfg, "08");
    for run in 1..=2 {
        let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
        assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
        // Three looks (the start, 07's pass, 08's pass), and two reads: the start's look and
        // 07's pass.
        assert_eq!(merged_pr_reads(&gh, &w.cfg, "07"), 2 * run);
    }
}

/// A built area whose merged PR is gone during the run: the looks no longer notice, and its own
/// pass still does, before any session.
#[test]
fn a_built_area_that_lost_its_merged_pr_is_found_by_its_own_pass() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    let built = issue(&w.cfg, "07", &[&w.cfg.labels.built]);
    issues(&mut gh, &w.cfg, vec![vec![built]]);
    // Merged for the start's look, gone from then on.
    built_on_github(&mut gh, &w.cfg, "07");
    let closed = pulls_path(&w.cfg, "07", "closed");
    gh.on(Method::Get, &closed, Ok(json!([])));
    let starter = FakeStarter::new();
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(3, RunEndReason::Owner));
    assert_eq!(owner_event(&w).0, OwnerReason::LabelWithoutMerge);
    assert_eq!(merged_pr_reads(&gh, &w.cfg, "07"), 2);
    assert!(starter.calls().is_empty());
}

/// The look's list serves its pass: one read for each look (at the start, in each pass, just
/// before a session and after it), whatever the number of areas, and none more.
#[test]
fn the_issue_list_is_read_once_per_pass() {
    let mut w = world(&["07", "08"]);
    w.cfg.sessions.max_sessions = 1;
    let mut gh = FakeGh::new();
    let list = vec![
        issue(&w.cfg, "07", &[&w.cfg.labels.built]),
        issue(&w.cfg, "08", &[]),
    ];
    issues(&mut gh, &w.cfg, vec![list]);
    built_on_github(&mut gh, &w.cfg, "07");
    no_pr(&mut gh, &w.cfg, "08");
    let starter = finishing(1);
    let got = run_keep(&w, &gh, &starter, &Parts::good());
    assert_eq!(got, end(4, RunEndReason::SessionsUsedUp));
    assert_eq!(starter.calls().len(), 1);
    // The start; area 07's pass; area 08's two passes; the looks just before and just after its
    // session.
    assert_eq!(issue_list_reads(&gh), 6);
}

/// The issue list is the look's read (0.4.0, #128): tried three times, a minute apart, before the
/// owner is needed; one failure is read again and the run goes on.
#[test]
fn the_looks_issue_list_is_tried_three_times() {
    let bad = || GhError {
        status: Some(502),
        message: "Bad Gateway".into(),
        kind: factoryctl::github::GhErrorKind::Other,
    };
    for failures in [1, 3] {
        let w = world(&["07"]);
        let mut gh = FakeGh::new();
        // Scripted before the list itself, so answered first.
        for _ in 0..failures {
            let first = format!("{}#0", issues_path(&w.cfg));
            gh.on(Method::Get, &first, Err(bad()));
        }
        let built = issue(&w.cfg, "07", &[&w.cfg.labels.built]);
        issues(&mut gh, &w.cfg, vec![vec![built]]);
        built_on_github(&mut gh, &w.cfg, "07");
        let got = run_keep(&w, &gh, &FakeStarter::new(), &Parts::good());
        if failures == 1 {
            assert_eq!(got, end(0, RunEndReason::Built));
            assert_eq!(w.clock.sleeps(), [MINUTE]);
        } else {
            assert_eq!(got, end(3, RunEndReason::Owner));
            assert_eq!(w.clock.sleeps(), [MINUTE; 2]);
            assert_eq!(issue_list_reads(&gh), 3);
            let (reason, detail) = owner_event(&w);
            assert_eq!(reason, OwnerReason::GithubError);
            assert_eq!(
                detail,
                "finding the areas' issues: GitHub: Bad Gateway (HTTP 502)"
            );
        }
    }
}

// ---- 0.4.0, #114: a stop naming an area ----

fn stop_cleared(w: &World) -> Vec<(String, String)> {
    events(w)
        .iter()
        .filter_map(|e| match &e.event {
            Event::StopCleared { stop, detail } => Some((stop.clone(), detail.clone())),
            _ => None,
        })
        .collect()
}

/// `stop area --after 08` given while 07 runs: 07 is merged, 08 runs and is merged, and the
/// driver stops before 09, exit 0, `run_ended` naming 08, the file gone.
#[test]
fn area_stop_after_a_named_area() {
    let w = world(&["07", "08", "09"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![
            vec![],
            vec![issue(&w.cfg, "07", &[])],
            vec![
                issue(&w.cfg, "07", &[&w.cfg.labels.built]),
                issue(&w.cfg, "08", &[]),
                issue(&w.cfg, "09", &[]),
            ],
        ],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    gate_passes(&mut gh, &w.cfg, "08", vec![merged_ok()]);
    built_on_github(&mut gh, &w.cfg, "07");
    let mut starter = Watching::new(&w.paths);
    starter.on_call = vec![(1, |p| std::fs::write(p.stop(), "area after 08\n").unwrap())];
    starter.inner.push_session(exited(0), &[]);
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopArea));
    assert_eq!(
        starter.inner.calls(),
        [
            ("m39".to_string(), "07".to_string()),
            ("m39".to_string(), "08".to_string())
        ]
    );
    assert!(!w.paths.stop().exists());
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
    assert_eq!(
        last_event(&w),
        Event::RunEnded {
            exit_code: 0,
            reason: RunEndReason::StopArea,
            detail: String::new(),
            totals: unknown(2),
            after: Some("08".into()),
        }
    );
}

/// Choice 9: `stop session --after 08` given while 07 runs lets 07's session end and 07 be
/// merged, then stops when 08's first session ends, before its gate pass.
#[test]
fn session_stop_after_a_named_area() {
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![
            vec![],
            vec![issue(&w.cfg, "07", &[])],
            vec![
                issue(&w.cfg, "07", &[&w.cfg.labels.built]),
                issue(&w.cfg, "08", &[]),
            ],
        ],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    built_on_github(&mut gh, &w.cfg, "07");
    let mut starter = Watching::new(&w.paths);
    starter.on_call = vec![(1, |p| {
        std::fs::write(p.stop(), "session after 08\n").unwrap()
    })];
    starter.inner.push_session(exited(0), &[]);
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert_eq!(starter.calls.get(), 2);
    assert!(!w.paths.stop().exists());
    assert_eq!(
        names(&w),
        [
            "run_started",
            "session_started",
            "session_ended",
            "area_built",
            "session_started",
            "session_ended",
            "run_ended"
        ]
    );
    assert_eq!(
        last_event(&w),
        Event::RunEnded {
            exit_code: 0,
            reason: RunEndReason::StopSession,
            detail: String::new(),
            totals: unknown(2),
            after: Some("08".into()),
        }
    );
}

/// Choice 9: a session already running when the stop naming its area is given counts: the run
/// stops when it ends.
#[test]
fn session_stop_after_the_running_area() {
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let mut starter = Watching::new(&w.paths);
    starter.on_call = vec![(1, |p| {
        std::fs::write(p.stop(), "session after 07\n").unwrap()
    })];
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert_eq!(starter.calls.get(), 1);
    assert!(!w.paths.stop().exists());
    match last_event(&w) {
        Event::RunEnded { after, .. } => assert_eq!(after.as_deref(), Some("07")),
        e => panic!("{e:?}"),
    }
}

/// A `session` stop naming an area that is pending before any of its sessions does not stop
/// the run before one: the session runs, then the run stops.
#[test]
fn session_stop_named_before_the_run_waits_for_a_session() {
    let w = world(&["07"]);
    std::fs::write(w.paths.stop(), "session after 07\n").unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert_eq!(starter.calls().len(), 1);
}

/// Choice 9: a wait in the named area ends the run too (a GitHub outage at the start, here).
#[test]
fn session_stop_after_the_area_ends_its_wait() {
    let w = world(&["07"]);
    std::fs::write(w.paths.stop(), "session after 07\n").unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![issue(&w.cfg, "07", &[])]]);
    let starter = FakeStarter::new();
    let parts = Parts::good();
    let hit: Hit = |w| w.starts_with(&format!("GET {R}/issues?labels="));
    let (got, _) = run_down(
        &w,
        &gh,
        GhErrorKind::Unreachable,
        hit,
        6,
        vec![],
        &starter,
        &parts,
    );
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert!(starter.calls().is_empty());
    assert!(!w.paths.stop().exists());
    assert!(
        slept(&w) < Duration::from_secs(3600),
        "the wait went on: {:?}",
        slept(&w)
    );
    match last_event(&w) {
        Event::RunEnded { after, .. } => assert_eq!(after.as_deref(), Some("07")),
        e => panic!("{e:?}"),
    }
}

/// Choice 8: a run started past the named area (`--from`) clears the stop, says so, and goes on.
#[test]
fn named_stop_started_past_is_cleared() {
    for stop in ["area after 07", "session after 07"] {
        let w = world(&["07", "08"]);
        std::fs::write(w.paths.stop(), format!("{stop}\n")).unwrap();
        let mut gh = FakeGh::new();
        issues(
            &mut gh,
            &w.cfg,
            vec![vec![issue(&w.cfg, "08", &[&w.cfg.labels.built])]],
        );
        built_on_github(&mut gh, &w.cfg, "08");
        let starter = FakeStarter::new();
        let parts = Parts::good();
        let got = run(&w, gh, &starter, &parts, Some("08"));
        assert_eq!(got, end(0, RunEndReason::Built), "{stop}");
        assert!(!w.paths.stop().exists(), "{stop}");
        assert_eq!(
            stop_cleared(&w),
            [(
                stop.to_string(),
                "the run started after area 07, so it never goes through it".to_string()
            )],
            "{stop}"
        );
        let sent = parts.notifier.sent.lock().unwrap().clone();
        assert!(
            sent.iter().any(|(_, m)| m.contains(&format!(
                "stop `{stop}` cleared: it cannot act: the run started after area 07"
            ))),
            "{stop}: {sent:?}"
        );
        match last_event(&w) {
            Event::RunEnded { after, .. } => assert_eq!(after, None, "{stop}"),
            e => panic!("{e:?}"),
        }
    }
}

/// Choice 8: a stop naming the last area never acts: the run that builds it clears it.
#[test]
fn named_stop_on_the_last_area_is_cleared() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let mut starter = Watching::new(&w.paths);
    starter.on_call = vec![(1, |p| std::fs::write(p.stop(), "area after 07\n").unwrap())];
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::Built));
    assert!(!w.paths.stop().exists());
    assert_eq!(
        stop_cleared(&w),
        [(
            "area after 07".to_string(),
            "the run built its last area without the stop acting".to_string()
        )]
    );
    assert_eq!(
        names(&w),
        [
            "run_started",
            "session_started",
            "session_ended",
            "area_built",
            "stop_cleared",
            "run_ended"
        ]
    );
}

/// Fix round 1: a `session` stop whose area this run went through with no session of it ending
/// (its session's end was missed: the last run was stopped before the step that obeys it, and
/// this run merges the area without a session) is obeyed before the next area's first session,
/// never cleared.
#[test]
fn session_stop_on_a_passed_area_is_obeyed_not_cleared() {
    let w = world(&["07", "08"]);
    std::fs::write(w.paths.stop(), "session after 07\n").unwrap();
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![issue(&w.cfg, "07", &[]), issue(&w.cfg, "08", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert!(starter.calls().is_empty(), "08's first session ran");
    assert!(!w.paths.stop().exists());
    assert!(stop_cleared(&w).is_empty());
    assert_eq!(
        names(&w),
        ["run_started", "area_built", "run_ended"],
        "07 merged, then the stop"
    );
    match last_event(&w) {
        Event::RunEnded { after, .. } => assert_eq!(after.as_deref(), Some("07")),
        e => panic!("{e:?}"),
    }
}

/// Fix round 1: a stop naming an area no longer in the build, met mid-run, acts as the plain
/// stop of its mode: `session` when the running session ends, `area` once the area is merged.
/// Never cleared with `stop_cleared`.
#[test]
fn named_stop_on_a_gone_area_is_a_plain_stop() {
    // `session after 99`, written during 07's session: the run stops when it ends.
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let mut starter = Watching::new(&w.paths);
    starter.on_call = vec![(1, |p| {
        std::fs::write(p.stop(), "session after 99\n").unwrap()
    })];
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert_eq!(starter.calls.get(), 1);
    assert!(stop_cleared(&w).is_empty());
    assert!(!w.paths.stop().exists());

    // `area after 99`, written during 07's session: 07 is merged, then the run stops before 08.
    let w = world(&["07", "08"]);
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![
            vec![],
            vec![issue(&w.cfg, "07", &[])],
            vec![
                issue(&w.cfg, "07", &[&w.cfg.labels.built]),
                issue(&w.cfg, "08", &[]),
            ],
        ],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    built_on_github(&mut gh, &w.cfg, "07");
    let mut starter = Watching::new(&w.paths);
    starter.on_call = vec![(1, |p| std::fs::write(p.stop(), "area after 99\n").unwrap())];
    starter.inner.push_session(exited(0), &[]);
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopArea));
    assert_eq!(starter.calls.get(), 1, "07's session, none of 08");
    assert!(names(&w).contains(&"area_built".to_string()));
    assert!(stop_cleared(&w).is_empty());
    assert!(!w.paths.stop().exists());
}

/// Fix round 1: a failed session's wait (a usage limit, the `pause` path) ends on `session
/// after <its area>` written during the wait.
#[test]
fn session_stop_after_the_area_ends_a_limit_wait() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, None));
    let paths = w.paths.clone();
    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
        std::fs::write(paths.stop(), "session after 07\n").unwrap()
    }));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert_eq!(starter.calls.get(), 1);
    assert!(slept(&w) <= MINUTE, "{:?}", slept(&w));
    assert!(names(&w).contains(&"session_wait_started".to_string()));
    assert!(!w.paths.stop().exists());
    match last_event(&w) {
        Event::RunEnded { after, .. } => assert_eq!(after.as_deref(), Some("07")),
        e => panic!("{e:?}"),
    }
}

/// Fix round 1: a stop file made unreadable along the named-stop paths (after a session, and in
/// a wait) still stops the run for the owner.
#[test]
fn corrupt_stop_on_the_named_paths_needs_owner() {
    // After a session: the step after it ignores the read, and the top of the next step stops.
    let w = world(&["07"]);
    std::fs::write(w.paths.stop(), "session after 07\n").unwrap();
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let mut starter = Watching::new(&w.paths);
    starter.on_call = vec![(1, |p| std::fs::write(p.stop(), "session after\n").unwrap())];
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("\"session after\""), "{detail}");

    // In a wait.
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    never_built(&mut gh, &w.cfg);
    let starter = Timed::new(&w);
    starter.push(3, 1, &limit(false, None));
    let paths = w.paths.clone();
    *w.clock.on_sleep.borrow_mut() = Some(Box::new(move || {
        std::fs::write(paths.stop(), "session after 07 08\n").unwrap()
    }));
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(3, RunEndReason::Owner));
    let (reason, detail) = owner_event(&w);
    assert_eq!(reason, OwnerReason::Config);
    assert!(detail.contains("\"session after 07 08\""), "{detail}");
}

/// An `area` stop naming an area still to come is kept while earlier areas run.
#[test]
fn area_stop_after_a_later_area_is_kept() {
    let w = world(&["07", "08", "09"]);
    std::fs::write(w.paths.stop(), "area after 09\n").unwrap();
    let mut gh = FakeGh::new();
    issues(
        &mut gh,
        &w.cfg,
        vec![vec![], vec![issue(&w.cfg, "07", &[])]],
    );
    gate_passes(&mut gh, &w.cfg, "07", vec![merged_ok()]);
    let starter = FakeStarter::new();
    starter.push_session(exited(0), &[]);
    // 08's look finds no issue for it after the merge: the session count runs out there.
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_ne!(got.reason, RunEndReason::StopArea);
    assert!(stop_cleared(&w).is_empty());
    assert_eq!(
        read_stop(&w.paths).unwrap(),
        Some(Stop {
            mode: StopMode::Area,
            after: Some("09".into())
        })
    );
}

/// Choice 9: a `session` stop given after the area's session ended (here during the step after
/// it) waits for the next session of the area to end.
#[test]
fn session_stop_given_after_a_session_waits_for_the_next() {
    let w = world(&["07"]);
    let mut gh = FakeGh::new();
    issues(&mut gh, &w.cfg, vec![vec![]]);
    let starter = Watching::new(&w.paths);
    starter.on_doctor.set(Some(|p| {
        std::fs::write(p.stop(), "session after 07\n").unwrap()
    }));
    starter.inner.push_session(exited(0), &[]);
    starter.inner.push_session(exited(0), &[]);
    let got = run(&w, gh, &starter, &Parts::good(), None);
    assert_eq!(got, end(0, RunEndReason::StopSession));
    assert!(starter.on_doctor.take().is_none(), "the login check ran");
    assert_eq!(starter.calls.get(), 2);
    assert!(!w.paths.stop().exists());
}

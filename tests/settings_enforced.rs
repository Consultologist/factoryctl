//! No idle setting (0.3.0, plan 3, Task 11): one test for each setting 0.3.0 adds, each through
//! the code that acts on it (the driver's loop, the gate's guard, the session's prompt, the root
//! step), with both values or with and without it. Each fails when the setting is ignored: its
//! two values would then do the same.
//!
//! The build's: `stop_on_base_change`, `issues_by`, `plans_by`, `stop_on_plan_change`,
//! `[areas.plans]`, `skills_refused` and `stop_on_skill_choice`. The tool's own
//! (`/etc/factoryctl/factoryctl.toml`): `[logs] keep_days` and `max_megabytes`, and `[journal]
//! stop_on_write_failure`.

mod common;

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use common::{FakeStarter, TestHomes, fixture_build};
use factoryctl::claude_version::newest;
use factoryctl::config::{ApprovedPlan, Author, Plans};
use factoryctl::driver::{Driver, ProcessProbe, RunEnd, Tamper, run_driver};
use factoryctl::events::{Event, EventLog, OwnerReason, RunEndReason, read_events};
use factoryctl::fingerprint::sha256_hex;
use factoryctl::gate::run::Clock;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{Method, parse_time};
use factoryctl::guard::event::HookEvent;
use factoryctl::guard::tools::{Decision, decide};
use factoryctl::notify::Notifier;
use factoryctl::protected::Protected;
use factoryctl::service::journal::{Found, Journal, Seen};
use factoryctl::service::root_step::{RootEnv, root_step};
use factoryctl::service::wrapper::prompt;
use factoryctl::session::{Body, SessionReply, SessionRun};
use factoryctl::state::{AreaPlans, Counts, Mode, PlansRecord, StatePaths};
use factoryctl::tamper::{Checked, TamperFailure, Worktree};
use serde_json::json;
use time::OffsetDateTime;

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const AREA: &str = "07";

// ---- the driver's world: one area, faked GitHub, sessions, clock, processes and tamper check ----

/// A clock whose sleeps only move it on.
struct FakeClock(Cell<OffsetDateTime>, Cell<Duration>);

impl Clock for FakeClock {
    fn now(&self) -> OffsetDateTime {
        self.0.get()
    }
    fn monotonic(&self) -> Duration {
        self.1.get()
    }
    fn sleep(&self, d: Duration) {
        self.1.set(self.1.get() + d);
        self.0
            .set(self.0.get() + time::Duration::try_from(d).unwrap());
    }
}

/// No process of the build user, the tested Claude Code, no user manager.
struct Quiet;

impl ProcessProbe for Quiet {
    fn build_user_processes(&self, _: &str) -> Result<Vec<u32>, String> {
        Ok(vec![])
    }
    fn claude_version(&self, _program: &std::path::Path) -> Result<Option<String>, String> {
        Ok(Some(newest().version.to_string()))
    }
    fn user_manager(&self, _: &str) -> factoryctl::user_manager::Facts {
        common::no_user_manager()
    }
}

/// The checkout and every worktree as they should be.
struct Untouched;

impl Tamper for Untouched {
    fn check(&self) -> Result<Checked, TamperFailure> {
        Ok(Checked::Current { links: vec![] })
    }
    fn check_worktree(&self, _: &str, _: Option<&str>) -> Result<Worktree, TamperFailure> {
        Ok(Worktree::Current)
    }
}

struct Silent;

impl Notifier for Silent {
    fn notify(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// The M39 fixture with area 07 alone and one session to give, its state folder and a tool
/// config of its own (session logs kept ten years unless a test says otherwise).
struct World {
    _tmp: tempfile::TempDir,
    cfg: factoryctl::config::BuildConfig,
    paths: StatePaths,
    clock: FakeClock,
    config_dir: PathBuf,
    tool_config: PathBuf,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = fixture_build(tmp.path());
    cfg.areas.ids = vec![AREA.to_string()];
    cfg.sessions.max_sessions = 1;
    let paths = StatePaths::for_build(&cfg);
    paths.ensure().unwrap();
    fs::create_dir_all(&cfg.checkout).unwrap();
    let tool_dir = tmp.path().join("tool/etc");
    fs::create_dir_all(&tool_dir).unwrap();
    for d in [tool_dir.parent().unwrap(), &tool_dir] {
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tool_config = tool_dir.join("factoryctl.toml");
    fs::write(&tool_config, logs_kept("keep_days = 3650")).unwrap();
    fs::set_permissions(&tool_config, fs::Permissions::from_mode(0o644)).unwrap();
    World {
        config_dir: tmp.path().join("etc"),
        tool_config,
        _tmp: tmp,
        cfg,
        paths,
        clock: FakeClock(
            Cell::new(parse_time("2026-12-18T12:00:00Z").unwrap()),
            Cell::new(Duration::ZERO),
        ),
    }
}

/// A tool config whose `[logs]` holds `logs`.
fn logs_kept(logs: &str) -> String {
    format!("format = 1\n[logs]\n{logs}\n[journal]\nstop_on_write_failure = false\n")
}

/// GitHub with no issue for the area and `main` and `m39-build` at one commit: a run goes straight
/// to the area's session.
fn github(w: &World) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!(
            "{R}/issues?labels={}&state=all&per_page=100&page=1",
            w.cfg.labels.area
        ),
        Ok(json!([])),
    );
    for b in ["main", "m39-build"] {
        gh.on(
            Method::Get,
            &format!("{R}/branches/{b}"),
            Ok(json!({"commit": {"sha": HEAD}})),
        );
    }
    gh
}

/// A starter whose one session exits 0.
fn one_session() -> FakeStarter {
    let starter = FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: None,
            unjournaled: None,
        },
        &[],
    );
    starter
}

fn run(w: &World, gh: &FakeGh, starter: &FakeStarter) -> RunEnd {
    let log = EventLog::open(&w.paths, &w.cfg.name, w.clock.now()).unwrap();
    let protected = Protected::for_build(&w.cfg).unwrap();
    let d = Driver {
        gh,
        clock: &w.clock,
        starter,
        notifier: &Silent,
        probe: &Quiet,
        tamper: &Untouched,
        cfg: &w.cfg,
        protected: &protected,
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

fn events(w: &World) -> Vec<Event> {
    let (envelopes, _) = read_events(&w.paths.driver_log()).unwrap();
    envelopes.into_iter().map(|e| e.event).collect()
}

/// The reason and detail of the run's stop for the owner, if it stopped for the owner.
fn stopped(w: &World) -> Option<(OwnerReason, String)> {
    events(w).into_iter().find_map(|e| match e {
        Event::StoppedForOwner { reason, detail, .. } => Some((reason, detail)),
        _ => None,
    })
}

/// The run started the area's session and ran out of sessions: exit 4.
#[track_caller]
fn ran_the_session(w: &World, got: RunEnd, starter: &FakeStarter) {
    assert_eq!(
        got,
        RunEnd {
            code: 4,
            reason: RunEndReason::SessionsUsedUp
        },
        "{:?}",
        stopped(w)
    );
    assert_eq!(starter.calls().len(), 1);
}

/// The run stopped for the owner with `reason` before any session: exit 3.
#[track_caller]
fn stopped_before_the_session(w: &World, got: RunEnd, starter: &FakeStarter, reason: OwnerReason) {
    assert_eq!(
        got,
        RunEnd {
            code: 3,
            reason: RunEndReason::Owner
        }
    );
    let (why, detail) = stopped(w).expect("a stop for the owner");
    assert_eq!(why, reason, "{detail}");
    assert!(starter.calls().is_empty(), "a session started");
}

// ---- [build] stop_on_base_change (#84) ----

const CI: &str = ".github/workflows/ci.yml";
const BASE_AT: &str = "b00000000000000000000000000000000000000b";
const BUILD_AT: &str = "c00000000000000000000000000000000000000c";
const MET_AT: &str = "d00000000000000000000000000000000000000d";

/// `commit`'s tree holds `ci.yml` as the blob `blob`.
fn tree(gh: &mut FakeGh, commit: &str, blob: &str) {
    gh.on(
        Method::Get,
        &format!("{R}/git/commits/{commit}"),
        Ok(json!({"tree": {"sha": format!("tree-{commit}")}})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/tree-{commit}?recursive=1"),
        Ok(json!({"truncated": false, "tree": [
            {"path": CI, "mode": "100644", "type": "blob", "sha": blob}
        ]})),
    );
}

/// `ci.yml`, protected, changed on the base branch since the integration branch was made from it.
fn ci_changed_on_main(gh: &mut FakeGh) {
    for (branch, at) in [("main", BASE_AT), ("m39-build", BUILD_AT)] {
        gh.on(
            Method::Get,
            &format!("{R}/branches/{branch}"),
            Ok(json!({"commit": {"sha": at}})),
        );
    }
    gh.on(
        Method::Get,
        &format!("{R}/compare/{BASE_AT}...{BUILD_AT}?per_page=1"),
        Ok(json!({"status": "diverged", "merge_base_commit": {"sha": MET_AT}})),
    );
    tree(gh, MET_AT, "old");
    tree(gh, BASE_AT, "new");
    tree(gh, BUILD_AT, "old");
}

/// `true`: the run stops before the area's first session (`base_changed`); `false`: it says so
/// (`base_changed`) and the session starts.
#[test]
fn stop_on_base_change_decides_whether_the_run_stops() {
    for stop in [true, false] {
        let mut w = world();
        w.cfg.stop_on_base_change = stop;
        let mut gh = github(&w);
        ci_changed_on_main(&mut gh);
        let starter = one_session();
        let got = run(&w, &gh, &starter);
        let told = events(&w)
            .iter()
            .any(|e| matches!(e, Event::BaseChanged { files, .. } if files[0].path == CI));
        if stop {
            stopped_before_the_session(&w, got, &starter, OwnerReason::BaseChanged);
            assert!(stopped(&w).unwrap().1.contains(CI));
            // The stop itself says it: no base_changed event beside it (final review M-44).
            assert!(!told, "{:?}", events(&w));
        } else {
            ran_the_session(&w, got, &starter);
            assert!(told, "{:?}", events(&w));
        }
    }
}

// ---- [areas] issues_by (#64) ----

/// With no issue for the area, `"owner"` stops the run (`issue_missing`): the session would file
/// one of its own; `"session"` starts the session, which files it.
#[test]
fn issues_by_decides_who_files_the_issue() {
    for by in [Author::Owner, Author::Session] {
        let mut w = world();
        w.cfg.areas.issues_by = by;
        let gh = github(&w);
        let starter = one_session();
        let got = run(&w, &gh, &starter);
        match by {
            Author::Owner => {
                stopped_before_the_session(&w, got, &starter, OwnerReason::IssueMissing);
                assert!(stopped(&w).unwrap().1.contains("M39 build, area 07:"));
            }
            Author::Session => ran_the_session(&w, got, &starter),
        }
    }
}

// ---- [areas] plans_by, stop_on_plan_change and [areas.plans] (#62, #63) ----

const PLAN: &str = "docs/plans/area-07.md";
const TEXT: &str = "# Area 07\nWrite src/a.rs.\n";
const OTHER_TEXT: &str = "# Area 07, another plan\nWrite src/b.rs.\n";

/// `plans_by = "owner"`, the plan holding `text` in the checkout and `approved` its entry in
/// `[areas.plans]` (none when `None`).
fn owner_plans(w: &mut World, text: &str, approved: Option<&str>, stop_on_change: bool) {
    let file = w.cfg.checkout.join(PLAN);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
    let mut entries = std::collections::BTreeMap::new();
    if let Some(approved) = approved {
        entries.insert(
            AREA.to_string(),
            ApprovedPlan {
                path: PLAN.to_string(),
                sha256: sha256_hex(approved.as_bytes()),
                commit: None,
            },
        );
    }
    w.cfg.areas.plans = Plans::ByOwner {
        stop_on_change,
        approved: entries,
    };
}

/// The plan each session was handed: its path, SHA-256, text and whether it was marked changed.
fn handed(starter: &FakeStarter) -> Vec<Option<(String, String, String, bool)>> {
    starter
        .bodies()
        .into_iter()
        .map(|b| b.plan.map(|p| (p.path, p.sha256, p.text, p.changed)))
        .collect()
}

/// `"owner"`: the session is handed the approved plan; `"session"`: it is handed none, though the
/// same file is in the checkout.
#[test]
fn plans_by_decides_whether_the_session_is_handed_a_plan() {
    for owner in [true, false] {
        let mut w = world();
        owner_plans(&mut w, TEXT, Some(TEXT), false);
        if !owner {
            w.cfg.areas.plans = Plans::BySession;
        }
        let gh = github(&w);
        let starter = one_session();
        let got = run(&w, &gh, &starter);
        ran_the_session(&w, got, &starter);
        let want = owner.then(|| {
            (
                PLAN.to_string(),
                sha256_hex(TEXT.as_bytes()),
                TEXT.to_string(),
                false,
            )
        });
        assert_eq!(handed(&starter), [want], "owner: {owner}");
    }
}

/// The area's entry in `[areas.plans]` decides: with it the session is handed that plan; without
/// it no session starts (`plan_missing`); with another plan's SHA-256 none starts either
/// (`plan_mismatch`), whatever the file in the checkout holds.
#[test]
fn the_approved_plans_entry_decides_what_is_handed() {
    for (entry, stop) in [
        (Some(TEXT), None),
        (None, Some(OwnerReason::PlanMissing)),
        (Some(OTHER_TEXT), Some(OwnerReason::PlanMismatch)),
    ] {
        let mut w = world();
        owner_plans(&mut w, TEXT, entry, false);
        let gh = github(&w);
        let starter = one_session();
        let got = run(&w, &gh, &starter);
        match stop {
            Some(reason) => stopped_before_the_session(&w, got, &starter, reason),
            None => {
                ran_the_session(&w, got, &starter);
                let plan = handed(&starter).remove(0).expect("a plan");
                assert_eq!(
                    (plan.0.as_str(), plan.2.as_str()),
                    (PLAN, TEXT),
                    "{entry:?}"
                );
            }
        }
    }
}

/// The area had a session with [`OTHER_TEXT`] as its plan, and the owner has since approved
/// [`TEXT`]: with `true` the run stops (`plan_changed`) until `accept plan`; with `false` the
/// session starts with the new plan marked changed, and `plan_changed` is logged.
#[test]
fn stop_on_plan_change_decides_whether_a_replaced_plan_stops_the_run() {
    for stop in [true, false] {
        let mut w = world();
        w.cfg.sessions.max_sessions = 2;
        owner_plans(&mut w, TEXT, Some(TEXT), stop);
        let mut c = Counts::load(&w.paths).unwrap();
        c.record_start(AREA, HEAD);
        c.record_session(AREA);
        c.save(&w.paths).unwrap();
        let mut record = PlansRecord::load(&w.paths).unwrap();
        record.areas.insert(
            AREA.into(),
            AreaPlans {
                given: Some(sha256_hex(OTHER_TEXT.as_bytes())),
                read: None,
                accepted: None,
                replaced: false,
                session: 1,
            },
        );
        record.save(&w.paths).unwrap();
        let gh = github(&w);
        let starter = one_session();
        let got = run(&w, &gh, &starter);
        let changed = events(&w)
            .iter()
            .any(|e| matches!(e, Event::PlanChanged { .. }));
        if stop {
            stopped_before_the_session(&w, got, &starter, OwnerReason::PlanChanged);
            assert!(stopped(&w).unwrap().1.contains("accept plan"));
        } else {
            ran_the_session(&w, got, &starter);
            assert!(changed, "{:?}", events(&w));
            let plan = handed(&starter).remove(0).expect("a plan");
            assert_eq!((plan.2.as_str(), plan.3), (TEXT, true));
        }
    }
}

// ---- [guard] skills_refused (#77) ----

/// A `Skill` call to a listed skill is refused, by its full and its short name, naming the setting;
/// with the list empty it is allowed. Another skill is allowed either way.
#[test]
fn skills_refused_decides_which_skills_the_guard_refuses() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut build = fixture_build(&root);
    let cwd = build.checkout.display().to_string();
    fs::create_dir_all(&build.checkout).unwrap();
    let homes = TestHomes(root.clone());
    let skill = |name: &str| -> HookEvent {
        let ev = json!({
            "session_id": "s",
            "hook_event_name": "PreToolUse",
            "tool_name": "Skill",
            "tool_input": {"skill": name},
            "cwd": cwd,
        });
        HookEvent::parse(&serde_json::to_vec(&ev).unwrap()).unwrap()
    };
    for listed in [true, false] {
        build.skills_refused = if listed {
            vec!["superpowers:brainstorming".to_string()]
        } else {
            vec![]
        };
        let builds = [build.clone()];
        for name in ["superpowers:brainstorming", "brainstorming"] {
            match decide(&skill(name), &builds, &homes) {
                Decision::Refuse(why) => {
                    assert!(listed, "{name} refused with an empty list: {why}");
                    assert!(why.contains("skills_refused"), "{why}");
                }
                Decision::Allow => assert!(!listed, "{name} allowed though listed"),
            }
        }
        assert_eq!(
            decide(&skill("superpowers:writing-plans"), &builds, &homes),
            Decision::Allow
        );
    }
}

// ---- [sessions] stop_on_skill_choice (#77) ----

/// The prompt's last paragraph says what a session does when a skill asks for a choice: with
/// `true` it records a block, with `false` it takes the skill's recommended choice.
#[test]
fn stop_on_skill_choice_decides_the_prompts_last_paragraph() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = fixture_build(tmp.path());
    let last = |cfg: &factoryctl::config::BuildConfig| {
        let p = prompt(cfg, AREA, &Body::default());
        p.rsplit("\n\n").next().unwrap().to_string()
    };
    cfg.sessions.stop_on_skill_choice = true;
    let on = last(&cfg);
    cfg.sessions.stop_on_skill_choice = false;
    let off = last(&cfg);
    assert!(on.starts_with("When a skill asks for a choice"), "{on}");
    assert!(on.ends_with("otherwise record a block."), "{on}");
    assert!(
        off.ends_with("take the skill's recommended choice and record it in the pull request."),
        "{off}"
    );
}

// ---- the tool's [logs] keep_days and max_megabytes (#94) ----

/// An old session log of an area no longer listed (99): with `days` days, `bytes` long.
fn unlisted_log(w: &World, days: i64, bytes: usize) -> PathBuf {
    let started = w.clock.now() - time::Duration::days(days);
    let p = w.paths.session_log("99", started);
    fs::write(&p, vec![b'x'; bytes]).unwrap();
    p
}

/// The files of every `logs_removed`.
fn removed(w: &World) -> Vec<u64> {
    events(w)
        .into_iter()
        .filter_map(|e| match e {
            Event::LogsRemoved { files, .. } => Some(files),
            _ => None,
        })
        .collect()
}

/// A log 40 days old of an area no longer listed: `keep_days = 30` removes it at the run's start;
/// `keep_days = 50` keeps it.
#[test]
fn keep_days_decides_which_logs_are_old() {
    for (days, gone) in [(30, true), (50, false)] {
        let w = world();
        fs::write(&w.tool_config, logs_kept(&format!("keep_days = {days}"))).unwrap();
        let log = unlisted_log(&w, 40, 3);
        let gh = github(&w);
        let starter = one_session();
        let got = run(&w, &gh, &starter);
        ran_the_session(&w, got, &starter);
        assert_eq!(!log.exists(), gone, "keep_days = {days}");
        assert_eq!(removed(&w), if gone { vec![1] } else { vec![] });
    }
}

/// A log of 2 MiB, a day old, of an area no longer listed: `max_megabytes = 1` removes it at the
/// run's start; `max_megabytes = 3` keeps it.
#[test]
fn max_megabytes_decides_how_much_is_kept() {
    for (limit, gone) in [(1, true), (3, false)] {
        let w = world();
        fs::write(
            &w.tool_config,
            logs_kept(&format!("max_megabytes = {limit}")),
        )
        .unwrap();
        let log = unlisted_log(&w, 1, 2 * 1024 * 1024);
        let gh = github(&w);
        let starter = one_session();
        let got = run(&w, &gh, &starter);
        ran_the_session(&w, got, &starter);
        assert_eq!(!log.exists(), gone, "max_megabytes = {limit}");
        assert_eq!(removed(&w), if gone { vec![1] } else { vec![] });
    }
}

// ---- the tool's [journal] stop_on_write_failure (#94) ----

/// A journal that takes every entry and never gives one back.
struct Forgetful(RefCell<usize>);

impl Journal for Forgetful {
    fn send(&self, _: &[u8]) -> Result<(), String> {
        *self.0.borrow_mut() += 1;
        Ok(())
    }
    fn sync(&self, _: std::time::Instant) -> Result<(), String> {
        Ok(())
    }
    fn pause(&self, _: std::time::Duration) {}
    fn find(&self, _: &str, _: std::time::Instant) -> Result<Vec<Found>, String> {
        Ok(vec![])
    }
}

/// The root step's reply to a session request, as root, with a pending accept request and no
/// baseline yet (the first baseline is accepted), and `stop` as `stop_on_write_failure`, its entry
/// never found in the journal.
fn root_step_with(stop: bool) -> (String, ExitCode, usize) {
    nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o022));
    let tmp = tempfile::Builder::new()
        .prefix("settings-enforced")
        .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .unwrap();
    let t = tmp.path();
    fs::set_permissions(t, fs::Permissions::from_mode(0o755)).unwrap();
    let etc = t.join("etc");
    fs::create_dir_all(&etc).unwrap();
    fs::write(etc.join("m39.toml"), common::fixture_text(t)).unwrap();
    let tool = common::tool_config_in(&t.join("tool"));
    fs::write(
        &tool,
        common::TOOL_TOML.replace(
            "stop_on_write_failure = false",
            &format!("stop_on_write_failure = {stop}"),
        ),
    )
    .unwrap();
    let plugins = ["superpowers@claude-plugins-official".to_string()]
        .into_iter()
        .collect();
    let settings = t.join("settings/m39");
    fs::create_dir_all(&settings).unwrap();
    fs::write(
        settings.join("managed-settings.json"),
        factoryctl::init::settings::merge(None, &plugins, "m39").unwrap(),
    )
    .unwrap();
    let template = t.join("etc/templates/m39");
    fs::create_dir_all(template.join(".claude/rules")).unwrap();
    fs::write(template.join(".claude.json"), "{}").unwrap();
    fs::write(template.join(".claude/settings.json"), r#"{"model":"a"}"#).unwrap();
    fs::write(template.join(".gitconfig"), "[user]\n").unwrap();
    let git = t.join("home/builder/Projects/Consultologist-Blazor/.git");
    fs::create_dir_all(git.join("hooks")).unwrap();
    fs::write(git.join("config"), "[core]\n").unwrap();
    let state = t.join("home/driver/.local/state/factoryctl/m39");
    fs::create_dir_all(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let request = state.join("accept-config");
    fs::write(&request, "nonce 0123456789abcdef0123456789abcdef\n").unwrap();
    fs::set_permissions(&request, fs::Permissions::from_mode(0o600)).unwrap();
    let me = nix::unistd::geteuid().as_raw();
    let journal = Forgetful(RefCell::new(0));
    let users = common::healthy_users();
    let homes = TestHomes(t.to_path_buf());
    // The server lock, as the package makes it (choice 3, #80), free.
    common::server_lock_in(&t.join("run"));
    let (line, code) = root_step(&RootEnv {
        euid: 0,
        peer_uid: Ok(me),
        build: Some(OsStr::new("m39")),
        env_api_key: false,
        config_dir: &etc,
        tool_config: &tool,
        baseline_root: &t.join("var/lib/factoryctl"),
        templates_root: &t.join("etc/templates"),
        baseline_owner: me,
        above_stop: t,
        homes: &homes,
        uid_of: &move |u: &str| (u == "driver").then_some(me),
        before_install: None,
        settings_root: &t.join("settings"),
        users: &users,
        user_manager: &|_: &str| common::no_user_manager(),
        journal: &journal,
        request: &|| Seen::Session {
            area: AREA.to_string(),
        },
        server_lock: factoryctl::state::lock::ServerLockAt {
            path: &t.join("run/factoryctl-drivers/server.lock"),
            owner: me,
            group: None,
        },
        // The build's driver holds the server lock, as a running `run` does.
        lock_holder: &move |_, _| Ok(Some(me)),
    });
    let sent = *journal.0.borrow();
    (line, code, sent)
}

/// The root step's decision is not found in the journal: with `false` the accept and the session
/// stand after the `unjournaled` line; with `true` the root step refuses (`journal`), naming the
/// setting.
#[test]
fn stop_on_write_failure_decides_whether_an_unjournaled_decision_stands() {
    for stop in [true, false] {
        let (reply, code, sent) = root_step_with(stop);
        assert_eq!(sent, 1, "{stop}");
        let lines: Vec<&str> = reply.lines().collect();
        assert_eq!(lines.len(), 2, "{reply:?}");
        assert!(
            lines[0].starts_with("factoryctl: unjournaled "),
            "{reply:?}"
        );
        if stop {
            assert!(
                lines[1].starts_with("factoryctl: refused journal: ")
                    && lines[1].contains("stop_on_write_failure = true"),
                "{reply:?}"
            );
            assert_ne!(code, ExitCode::SUCCESS);
        } else {
            assert!(
                lines[1].starts_with("factoryctl: accepted 0123456789abcdef0123456789abcdef"),
                "{reply:?}"
            );
            assert_eq!(code, ExitCode::SUCCESS);
        }
    }
}

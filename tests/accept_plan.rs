//! `factoryctl accept plan <build> <area>` (0.3.0, #63): the owner confirms a plan that replaced an
//! area's approved one. It saves only on confirmation at a terminal, as the driver user, with no
//! driver running.

mod common;

use factoryctl::commands::Env;
use factoryctl::commands::accept::Confirm;
use factoryctl::commands::accept_plan;
use factoryctl::config::{ApprovedPlan, BuildConfig, Plans};
use factoryctl::driver::ConfigMeta;
use factoryctl::events::{Event, read_events};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method};
use factoryctl::notify::NoNotify;
use factoryctl::state::plans::Replaced;
use factoryctl::state::{AreaPlans, Counts, PlansRecord, RunLock, StatePaths};
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

const DRIVER_UID: u32 = 1001;
const ISSUES: &str = "repos/Consultologist/Consultologist-Blazor/issues?labels=m39-area&state=all&per_page=100&page=1";

struct Meta {
    current: u32,
}

impl ConfigMeta for Meta {
    fn owner_and_mode(&self, _: &Path) -> io::Result<(u32, u32)> {
        Ok((0, 0o100644))
    }
    fn uid_of(&self, user: &str) -> Option<u32> {
        (user == "driver").then_some(DRIVER_UID)
    }
    fn home_of(&self, _: &str) -> Option<PathBuf> {
        None
    }
    fn current_uid(&self) -> u32 {
        self.current
    }
}

fn old() -> String {
    "aa".repeat(32)
}

fn new() -> String {
    "bb".repeat(32)
}

struct Fx {
    _tmp: tempfile::TempDir,
    cfg: BuildConfig,
    paths: StatePaths,
    lock_dir: PathBuf,
    meta: Meta,
    gh: FakeGh,
}

impl Fx {
    /// Area 03 had one session, given the plan `old`; the config approves `new`, with
    /// `stop_on_plan_change = true`.
    fn new() -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = common::fixture_build(tmp.path());
        let plan = ApprovedPlan {
            path: "docs/plans/area-03.md".into(),
            sha256: new(),
            commit: None,
        };
        cfg.areas.plans = Plans::ByOwner {
            stop_on_change: true,
            approved: [("03".to_string(), plan)].into(),
        };
        let paths = StatePaths::for_build(&cfg);
        paths.ensure().unwrap();
        let fx = Fx {
            lock_dir: tmp.path().join("run"),
            _tmp: tmp,
            cfg,
            paths,
            meta: Meta {
                current: DRIVER_UID,
            },
            gh: github(Ok(json!([issue(&[])]))),
        };
        fx.sessions(1);
        fx.given(&old());
        fx
    }

    fn sessions(&self, n: u32) {
        let mut counts = Counts::default();
        (0..n).for_each(|_| counts.record_session("03"));
        counts.save(&self.paths).unwrap();
    }

    /// The area's one session was given `sha256`; another area's record stands beside it.
    fn given(&self, sha256: &str) {
        let mut record = PlansRecord::default();
        let plans = AreaPlans {
            given: Some(sha256.into()),
            read: Some(sha256.into()),
            session: 1,
            ..Default::default()
        };
        record.areas.insert("03".into(), plans.clone());
        record.areas.insert("04".into(), plans);
        record.save(&self.paths).unwrap();
    }

    fn record(&self) -> PlansRecord {
        PlansRecord::load(&self.paths).unwrap()
    }

    fn stop_on_change(&mut self, stop: bool) {
        if let Plans::ByOwner { stop_on_change, .. } = &mut self.cfg.areas.plans {
            *stop_on_change = stop;
        }
    }

    /// Runs the command for `area` with `answer` typed (`None`: no terminal).
    fn accept(&self, area: &str, answer: Option<&str>) -> (String, Result<(), String>) {
        let env = Env {
            cfg: &self.cfg,
            paths: &self.paths,
            meta: &self.meta,
            lock_dir: &self.lock_dir,
            notifier: &NoNotify,
            now: OffsetDateTime::from_unix_timestamp(1_797_500_000).unwrap(),
            server_lock: factoryctl::state::lock::ServerLockAt::installed(),
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = answer.unwrap_or("").as_bytes();
        let confirm = match answer {
            Some(_) => Confirm::Ask(&mut input),
            None => Confirm::NoTerminal,
        };
        let got = accept_plan::run(&env, &self.gh, area, confirm, &mut out, &mut err);
        (String::from_utf8(out).unwrap(), got)
    }

    fn events(&self) -> Vec<Event> {
        match read_events(&self.paths.driver_log()) {
            Ok((events, _)) => events.into_iter().map(|e| e.event).collect(),
            Err(_) => vec![],
        }
    }
}

fn issue(extra: &[&str]) -> Value {
    let mut labels = vec![json!({"name": "m39-area"})];
    labels.extend(extra.iter().map(|l| json!({"name": l})));
    json!({"number": 9, "title": "M39 build, area 03: x", "labels": labels, "state": "open"})
}

fn github(issues: Result<Value, GhError>) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, ISSUES, issues);
    gh
}

/// It shows both hashes, and on `y` records the new one as accepted, so that the run goes on, with an
/// event; nothing else of the record changes.
#[test]
fn shows_both_hashes_and_accepts() {
    let fx = Fx::new();
    let before = fx.record();
    let (out, got) = fx.accept("03", Some("y\n"));
    got.unwrap();
    let (old, new) = (old(), new());
    for want in [
        "Area 03",
        &format!("SHA-256 {old}"),
        &format!("SHA-256 {new}"),
        "docs/plans/area-03.md",
        "do not accept it",
        "Accept this plan? [y/N]",
    ] {
        assert!(out.contains(want), "no {want:?} in\n{out}");
    }
    let mut expected = before;
    expected.areas.get_mut("03").unwrap().accepted = Some(new.clone());
    assert_eq!(fx.record(), expected);
    let accepted = Replaced {
        from: Some(old.clone()),
        accepted: true,
    };
    assert_eq!(fx.record().area("03").replaced_by(&new, 1), Some(accepted));
    let event = Event::PlanAccepted {
        area: "03".into(),
        from: Some(old),
        to: new,
    };
    assert_eq!(fx.events(), [event]);

    // Once is enough.
    let (_, again) = fx.accept("03", Some("y\n"));
    assert!(again.unwrap_err().contains("is accepted already"));
    assert_eq!(fx.record(), expected);
}

/// The earlier plan is not known: no record, though sessions were counted, or sessions ran without an
/// approved plan since, when the plan given before may be the very one in the config.
#[test]
fn an_unknown_earlier_plan_can_be_accepted() {
    for (name, given) in [("no record", false), ("sessions in between", true)] {
        let mut fx = Fx::new();
        if given {
            fx.given(&new());
            fx.sessions(2);
        } else {
            std::fs::remove_file(fx.paths.plans()).unwrap();
        }
        // An area whose issue is not filed yet is not built.
        fx.gh = github(Ok(json!([])));
        let (out, got) = fx.accept("03", Some("yes\n"));
        got.unwrap();
        assert!(out.contains("not known"), "{name}: {out}");
        assert!(out.contains(&new()), "{name}: {out}");
        let event = Event::PlanAccepted {
            area: "03".into(),
            from: None,
            to: new(),
        };
        assert_eq!(fx.events(), [event], "{name}");
        let sessions = if given { 2 } else { 1 };
        let replaced = fx.record().area("03").replaced_by(&new(), sessions);
        assert!(replaced.unwrap().accepted, "{name}");
    }
}

/// Every refusal says why, and saves and writes nothing.
#[test]
fn refusals_save_nothing() {
    type Setup = fn(&mut Fx);
    let rows: Vec<(&str, Setup, &str, Option<&str>, &str)> = vec![
        ("n", |_| {}, "03", Some("n\n"), "not accepted"),
        ("no answer", |_| {}, "03", Some(""), "not accepted"),
        ("no terminal", |_| {}, "03", None, "at a terminal"),
        (
            "the wrong user",
            |fx| fx.meta.current = 0,
            "03",
            Some("y\n"),
            "sudo -u driver factoryctl accept plan m39 03",
        ),
        ("no such area", |_| {}, "99", Some("y\n"), "no area 99"),
        ("no entry", |_| {}, "04", Some("y\n"), "no plan for area 04"),
        (
            "plans_by = session",
            |fx| fx.cfg.areas.plans = Plans::BySession,
            "03",
            Some("y\n"),
            "areas.plans_by is \"session\"",
        ),
        (
            "stop_on_plan_change = false",
            |fx| fx.stop_on_change(false),
            "03",
            Some("y\n"),
            "areas.stop_on_plan_change is false",
        ),
        (
            "built",
            |fx| {
                fx.gh = github(Ok(json!([issue(&[&fx.cfg.labels.built])])));
                let closed = format!(
                    "repos/Consultologist/Consultologist-Blazor/pulls?state=closed&base={}\
                     &head=Consultologist%3Am39-area-03&per_page=100&page=1",
                    fx.cfg.integration_branch
                );
                let merged = json!([{"number": 13, "merged_at": "2026-12-01T10:00:00Z"}]);
                fx.gh.on(Method::Get, &closed, Ok(merged));
            },
            "03",
            Some("y\n"),
            "is built (PR #13 is merged)",
        ),
        (
            "two issues",
            |fx| {
                let mut second = issue(&[]);
                second["number"] = json!(10);
                fx.gh = github(Ok(json!([issue(&[]), second])));
            },
            "03",
            Some("y\n"),
            "#9, #10 all match area 03, so whether it is built cannot be told; retitle all but one, or \
             take the area label off, first",
        ),
        (
            "GitHub cannot be read",
            |fx| fx.gh = github(Err(GhError::other("Bad Gateway"))),
            "03",
            Some("y\n"),
            "Bad Gateway",
        ),
        (
            "nothing replaced",
            |fx| fx.given(&new()),
            "03",
            Some("y\n"),
            "was not replaced",
        ),
        (
            "no session",
            |fx| fx.sessions(0),
            "03",
            Some("y\n"),
            "had no session",
        ),
        (
            "a record that cannot be read",
            |fx| std::fs::write(fx.paths.plans(), "{").unwrap(),
            "03",
            Some("y\n"),
            "plans.json",
        ),
    ];
    for (name, setup, area, answer, want) in rows {
        let mut fx = Fx::new();
        setup(&mut fx);
        let before = std::fs::read(fx.paths.plans()).unwrap();
        let (_, got) = fx.accept(area, answer);
        let e = got.expect_err(name);
        assert!(e.contains(want), "{name}: {e}");
        assert_eq!(std::fs::read(fx.paths.plans()).unwrap(), before, "{name}");
        assert_eq!(fx.events(), [], "{name}");
    }
    // While a driver runs.
    let fx = Fx::new();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let before = fx.record();
    let e = fx.accept("03", Some("y\n")).1.unwrap_err();
    assert!(e.contains("a driver of build m39 is running"), "{e}");
    assert_eq!(fx.record(), before);
}

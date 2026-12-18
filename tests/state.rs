mod common;

use factoryctl::state::*;
use std::fs;
use time::OffsetDateTime;

fn paths(tmp: &std::path::Path) -> StatePaths {
    let cfg = common::fixture_build(tmp);
    let p = StatePaths::for_build(&cfg);
    p.ensure().unwrap();
    p
}

#[test]
fn stop_round_trip() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    assert_eq!(read_stop(&p).unwrap(), None);
    write_stop(&p, StopMode::Area).unwrap();
    assert_eq!(read_stop(&p).unwrap(), Some(StopMode::Area));
    write_stop(&p, StopMode::Session).unwrap();
    assert_eq!(read_stop(&p).unwrap(), Some(StopMode::Session));
    write_stop(&p, StopMode::Abort).unwrap();
    assert_eq!(fs::read_to_string(p.stop()).unwrap(), "abort\n");
    assert_eq!(read_stop(&p).unwrap(), Some(StopMode::Abort));
    fs::write(p.stop(), "  area \n").unwrap();
    assert_eq!(read_stop(&p).unwrap(), Some(StopMode::Area));
    clear_stop(&p).unwrap();
    assert_eq!(read_stop(&p).unwrap(), None);
    clear_stop(&p).unwrap();
}

#[test]
fn stop_garbage_is_error() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    for (row, content) in [
        ("empty", ""),
        ("word", "now"),
        ("both", "session area"),
        ("case", "Area"),
    ] {
        fs::write(p.stop(), content).unwrap();
        let e = read_stop(&p).expect_err(row);
        assert!(
            e.to_string().contains("not `session`, `area` or `abort`"),
            "{row}: {e}"
        );
    }
}

#[test]
fn counts_survive_reload() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    assert_eq!(Counts::load(&p).unwrap().used("07"), 0);
    let mut c = Counts::load(&p).unwrap();
    c.record_session("07");
    c.record_session("07");
    c.grant("07", 3);
    c.save(&p).unwrap();
    let c = Counts::load(&p).unwrap();
    assert_eq!((c.used("07"), c.granted("07")), (2, 3));
    assert_eq!((c.used("1"), c.granted("1")), (0, 0));
    fs::write(p.counts(), "[areas.\"07\"]\nused = 4\n").unwrap();
    let c = Counts::load(&p).unwrap();
    assert_eq!((c.used("07"), c.granted("07")), (4, 0));
}

/// A grant written while the driver records a session is not lost: each `update` holds the
/// counts lock from its load to its save.
#[test]
fn concurrent_updates_both_count() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    let threads: Vec<_> = [false, true]
        .into_iter()
        .map(|grant| {
            let p = p.clone();
            std::thread::spawn(move || {
                Counts::update(&p, |c| -> Result<(), StateError> {
                    // Long enough for the other thread to load the old counts, were it allowed.
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    if grant {
                        c.grant("07", 1);
                    } else {
                        c.record_session("07");
                    }
                    Ok(())
                })
                .unwrap()
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let c = Counts::load(&p).unwrap();
    assert_eq!((c.used("07"), c.granted("07")), (1, 1));
}

/// Two threads each adding one session: the final count is the sum.
#[test]
fn concurrent_updates_sum() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let p = p.clone();
            std::thread::spawn(move || {
                Counts::update(&p, |c| -> Result<u32, StateError> {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    c.record_session("07");
                    Ok(c.used("07"))
                })
                .unwrap()
            })
        })
        .collect();
    let mut seen: Vec<u32> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    seen.sort();
    assert_eq!(seen, [1, 2]);
    assert_eq!(Counts::load(&p).unwrap().used("07"), 2);
}

/// `f`'s own error type, which a state error converts into.
#[derive(Debug)]
enum UpdateError {
    State(StateError),
    No,
}

impl From<StateError> for UpdateError {
    fn from(e: StateError) -> Self {
        UpdateError::State(e)
    }
}

/// `f`'s error is returned and nothing is saved; a corrupt file is refused before `f` runs.
#[test]
fn update_error_saves_nothing() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    let got = Counts::update(&p, |c| -> Result<(), UpdateError> {
        c.record_session("07");
        Err(UpdateError::No)
    });
    assert!(matches!(got, Err(UpdateError::No)), "{got:?}");
    assert!(!p.counts().exists());
    fs::write(p.counts(), "garbage [").unwrap();
    let mut ran = false;
    let got = Counts::update(&p, |_| -> Result<(), UpdateError> {
        ran = true;
        Ok(())
    });
    match got {
        Err(UpdateError::State(e)) => assert!(e.to_string().contains("sessions.toml"), "{e}"),
        other => panic!("want the state error, got {other:?}"),
    }
    assert!(!ran);
}

#[test]
fn allowed_uses_grants() {
    let mut c = Counts::default();
    for _ in 0..8 {
        c.record_session("a");
    }
    assert!(!c.allowed("a", 8));
    c.grant("a", 2);
    assert!(c.allowed("a", 8));
    c.record_session("a");
    assert!(c.allowed("a", 8));
    c.record_session("a");
    assert!(!c.allowed("a", 8));
}

/// The commit an area started from (final review, I1): the first record marks the other areas
/// with sessions as unrecorded, so a record that is gone afterwards is told apart from one never
/// kept; it survives a reload and a grant.
#[test]
fn area_start_records() {
    const AT: &str = "0123456789abcdef0123456789abcdef01234567";
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    p.ensure().unwrap();
    let mut c = Counts::default();
    c.record_session("old");
    assert_eq!(c.start("new"), Start::NotYet);
    assert_eq!(c.start("old"), Start::Unrecorded);
    c.record_start("new", AT);
    c.record_session("new");
    c.save(&p).unwrap();
    Counts::update(&p, |c| -> Result<(), StateError> {
        c.grant("new", 1);
        Ok(())
    })
    .unwrap();
    let mut c = Counts::load(&p).unwrap();
    assert_eq!(c.start("new"), Start::Recorded(AT.to_string()));
    assert_eq!(c.start("old"), Start::Unrecorded);
    assert_eq!(c.start("never"), Start::NotYet);
    c.record_session("later");
    assert_eq!(c.start("later"), Start::Missing);
    c.record_start("old", AT);
    assert_eq!(c.start("old"), Start::Recorded(AT.to_string()));
    fs::write(
        p.counts(),
        "[areas.\"x\"]\nused = 1\nintegration_at_start = \"main\"\n",
    )
    .unwrap();
    let c = Counts::load(&p).unwrap();
    assert_eq!(c.start("x"), Start::Unreadable("main".to_string()));
}

#[test]
fn corrupt_counts_refused() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    for (row, content) in [
        ("garbage", "this is not toml ["),
        ("wrong type", "[areas.\"07\"]\nused = \"many\"\n"),
        ("unknown key", "[areas.\"07\"]\nusd = 1\n"),
        ("unknown top key", "extra = 1\n"),
        ("negative", "[areas.\"07\"]\nused = -1\n"),
        ("empty", ""),
        ("blank", " \n\n"),
    ] {
        fs::write(p.counts(), content).unwrap();
        let e = Counts::load(&p).expect_err(row);
        assert!(e.to_string().contains("sessions.toml"), "{row}: {e}");
    }
}

#[test]
fn atomic_write_leaves_no_temp() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    let f = dir.join("x");
    write_atomic(&f, b"one").unwrap();
    write_atomic(&f, b"two").unwrap();
    assert_eq!(fs::read(&f).unwrap(), b"two");
    // an error (the target is a folder) leaves no temporary file either
    let d = dir.join("d");
    fs::create_dir(&d).unwrap();
    assert!(write_atomic(&d, b"x").is_err());
    let names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.iter().all(|n| !n.contains(".tmp-")), "{names:?}");
}

#[test]
fn lock_excludes_second() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("run");
    assert!(!RunLock::is_held_in(&dir, "m39").unwrap());
    let _first = RunLock::acquire_in(&dir, "m39").unwrap();
    assert!(matches!(
        RunLock::acquire_in(&dir, "m39"),
        Err(StateError::Locked { .. })
    ));
    assert!(RunLock::is_held_in(&dir, "m39").unwrap());
    assert!(!RunLock::is_held_in(&dir, "other").unwrap());
}

#[test]
fn lock_freed_when_dropped() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("run");
    let first = RunLock::acquire_in(&dir, "m39").unwrap();
    drop(first);
    assert!(!RunLock::is_held_in(&dir, "m39").unwrap());
    let _again = RunLock::acquire_in(&dir, "m39").unwrap();
}

/// The newest session log of an area, by the start its name holds (no longer what marks a
/// ruling read: 0.2.0, Task 14).
#[test]
fn newest_session_log_by_name() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    let newest = |a: &str| p.session_logs(Some(a)).unwrap().last().map(|(t, _)| *t);
    assert_eq!(newest("07"), None);
    for n in [
        "area-07-20261123T101500Z.jsonl",
        "area-07-20261123T120000Z.jsonl",
        "area-07-garbage.jsonl",
        "area-07-20261123T130000Z.txt",
        "area-1-20261123T150000Z.jsonl",
        "area-17-20261123T160000Z.jsonl",
        "area-07-b-20261123T170000Z.jsonl",
    ] {
        fs::write(p.logs().join(n), "").unwrap();
    }
    assert_eq!(newest("07"), Some(ymdhms(2026, 11, 23, 12, 0, 0)));
    assert_eq!(newest("1"), Some(ymdhms(2026, 11, 23, 15, 0, 0)));
    assert_eq!(newest("17"), Some(ymdhms(2026, 11, 23, 16, 0, 0)));
    assert_eq!(newest("07-b"), Some(ymdhms(2026, 11, 23, 17, 0, 0)));
    assert_eq!(newest("0"), None);
    fs::remove_dir_all(p.logs()).unwrap();
    assert_eq!(newest("07"), None);
}

fn ymdhms(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> OffsetDateTime {
    time::PrimitiveDateTime::new(
        time::Date::from_calendar_date(y, time::Month::try_from(mo).unwrap(), d).unwrap(),
        time::Time::from_hms(h, mi, s).unwrap(),
    )
    .assume_utc()
}

#[test]
fn status_round_trip() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    assert_eq!(DriverStatus::read(&p).unwrap(), None);
    let s = DriverStatus {
        run: "2026-11-23T10:00:00Z".into(),
        mode: Mode::Background,
        area: Some("07".into()),
        session: Some(2),
        session_started: Some("2026-11-23T10:15:00Z".into()),
        last_exit: None,
        waiting: None,
        wait_until: None,
    };
    s.write(&p).unwrap();
    assert_eq!(DriverStatus::read(&p).unwrap(), Some(s));
    fs::write(p.status(), "{").unwrap();
    assert!(DriverStatus::read(&p).is_err());
    let unknown = r#"{"run":"r","mode":"sideways","area":null,"session":null,"session_started":null,"last_exit":null}"#;
    fs::write(p.status(), unknown).unwrap();
    assert!(DriverStatus::read(&p).is_err());
    assert!(serde_json::to_string(&Mode::Foreground).unwrap() == "\"foreground\"");
}

#[test]
fn session_log_name() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    let when = ymdhms(2026, 11, 23, 10, 15, 0);
    assert_eq!(
        p.session_log("07", when),
        p.logs().join("area-07-20261123T101500Z.jsonl")
    );
}

#[test]
fn ensure_creates_private_folders() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    for d in [&p.dir, &p.logs()] {
        assert_eq!(fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700);
    }
}

/// The accept request's first line is `nonce <32 lowercase hex>` (its staged line is tested in
/// tests/root_step.rs); no file is no request; anything else is an error naming the file. A link
/// is not followed, a FIFO is not read.
#[test]
fn read_accept_request_rows() {
    let hex = "0123456789abcdef0123456789abcdef";
    // (name, the file's bytes, the nonce read; None for an error)
    let rows: Vec<(&str, Vec<u8>, Option<&str>)> = vec![
        (
            "the request",
            format!("nonce {hex}\n").into_bytes(),
            Some(hex),
        ),
        ("3a's request", b"accept\n".to_vec(), None),
        ("empty", Vec::new(), None),
        ("no newline", format!("nonce {hex}").into_bytes(), None),
        (
            "two lines",
            format!("nonce {hex}\nnonce {hex}\n").into_bytes(),
            None,
        ),
        (
            "upper case",
            format!("nonce {}\n", hex.to_uppercase()).into_bytes(),
            None,
        ),
        (
            "short",
            format!("nonce {}\n", &hex[..31]).into_bytes(),
            None,
        ),
        ("long", format!("nonce {hex}0\n").into_bytes(), None),
        (
            "not hex",
            format!("nonce {}g\n", &hex[..31]).into_bytes(),
            None,
        ),
        ("cr", format!("nonce {hex}\r\n").into_bytes(), None),
        ("big", vec![b'a'; 10_000], None),
    ];
    let mut failures = Vec::new();
    for (name, bytes, want) in rows {
        let t = tempfile::tempdir().unwrap();
        let p = paths(t.path());
        fs::write(p.accept_config(), &bytes).unwrap();
        match (read_accept_request(&p.accept_config()), want) {
            (Ok(Some(got)), Some(w)) if got.nonce == w && got.staged.is_none() => {}
            (Err(e), None) if e.contains("accept-config") => {}
            (got, _) => failures.push(format!("{name}: got {got:?}")),
        }
    }
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    if read_accept_request(&p.accept_config()) != Ok(None) {
        failures.push("missing: not None".into());
    }
    let target = t.path().join("target");
    fs::write(&target, format!("nonce {hex}\n")).unwrap();
    std::os::unix::fs::symlink(&target, p.accept_config()).unwrap();
    if read_accept_request(&p.accept_config()).is_ok() {
        failures.push("a link: followed".into());
    }
    fs::remove_file(p.accept_config()).unwrap();
    nix::unistd::mkfifo(
        &p.accept_config(),
        nix::sys::stat::Mode::from_bits_truncate(0o600),
    )
    .unwrap();
    if read_accept_request(&p.accept_config()).is_ok() {
        failures.push("a FIFO: read".into());
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn home_next_path() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    assert_eq!(p.home_next(), p.dir.join("home-next"));
}

/// The folder is synced after the rename: in a folder that can be written and searched but not
/// opened for reading (mode 0300) the file is written, and the missing sync is an error.
#[test]
fn atomic_write_syncs_the_folder() {
    use std::os::unix::fs::PermissionsExt;
    if nix::unistd::geteuid().is_root() {
        return; // root opens any folder
    }
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("d");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
    let r = write_atomic(&dir.join("x"), b"one");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(r.is_err(), "the folder was not synced");
    assert_eq!(fs::read(dir.join("x")).unwrap(), b"one");
}

const PLAN_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PLAN_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// `plans.json`: no file is no records, each hash may be absent, the file is private, and an area
/// that is in no config stays in it.
#[test]
fn plans_record_round_trip() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    assert_eq!(PlansRecord::load(&p).unwrap(), PlansRecord::default());
    let mut record = PlansRecord::default();
    record.areas.insert(
        "07".into(),
        AreaPlans {
            given: Some(PLAN_A.into()),
            read: None,
            accepted: Some(PLAN_B.into()),
            replaced: true,
            session: 3,
        },
    );
    record.save(&p).unwrap();
    assert_eq!(PlansRecord::load(&p).unwrap(), record);
    assert_eq!(record.area("08"), AreaPlans::default());
    let mode = fs::metadata(p.plans()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let text = fs::read_to_string(p.plans()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "format": 1,
            "areas": { "07": {
                "given": PLAN_A, "accepted": PLAN_B, "replaced": true, "session": 3 } }
        })
    );
}

/// What cannot be read in full is an error naming the file, never "no records".
#[test]
fn plans_record_that_cannot_be_read() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    for (row, text) in [
        ("empty", ""),
        ("cut", "{\"format\":1,"),
        ("no areas", "{\"format\":1}"),
        ("another format", "{\"format\":2,\"areas\":{}}"),
        ("unknown field", "{\"format\":1,\"areas\":{},\"x\":1}"),
        (
            "unknown field of an area",
            "{\"format\":1,\"areas\":{\"07\":{\"gave\":\"a\"}}}",
        ),
    ] {
        fs::write(p.plans(), text).unwrap();
        let e = PlansRecord::load(&p).expect_err(row).to_string();
        assert!(e.contains("plans.json"), "{row}: {e}");
    }
    fs::remove_file(p.plans()).unwrap();
    fs::create_dir(p.plans()).unwrap();
    assert!(PlansRecord::load(&p).is_err(), "a folder");
}

/// When the config's plan counts as replaced: against the plan last given, and with none recorded
/// against the sessions counted. Only its own hash counts as accepted.
#[test]
fn plan_replaced_table() {
    use factoryctl::state::plans::Replaced;
    let (a, b) = (Some(PLAN_A), Some(PLAN_B));
    let yes = |from: Option<&str>, accepted| {
        Some(Replaced {
            from: from.map(str::to_string),
            accepted,
        })
    };
    // (given, accepted, the session it was given to, sessions counted, what the config's plan B is)
    for (given, accepted, session, sessions, want) in [
        (None, None, 0, 0, None),
        (b, None, 3, 3, None),
        (b, a, 3, 3, None),
        (a, None, 3, 3, yes(a, false)),
        (a, a, 3, 3, yes(a, false)),
        (a, b, 3, 3, yes(a, true)),
        // That session was given back, after an earlier one.
        (b, None, 3, 2, None),
        (a, None, 3, 2, yes(a, false)),
        // No session is counted: none was given a plan that counts.
        (a, None, 1, 0, None),
        (None, None, 0, 1, yes(None, false)),
        (None, b, 0, 1, yes(None, true)),
        // Sessions ran since without an approved plan.
        (b, None, 3, 4, yes(None, false)),
        (a, None, 3, 4, yes(None, false)),
        (b, b, 3, 4, yes(None, true)),
    ] {
        let record = AreaPlans {
            given: given.map(str::to_string),
            read: None,
            accepted: accepted.map(str::to_string),
            replaced: false,
            session,
        };
        assert_eq!(
            record.replaced_by(PLAN_B, sessions),
            want,
            "given {given:?} to {session}, accepted {accepted:?}, {sessions} sessions"
        );
    }
}

/// When the config's plan B counts as read: it is the one last read, it replaces none, and no session
/// was given one that replaced another since (`replaced`), whatever else holds.
#[test]
fn plan_read_table() {
    let (a, b) = (Some(PLAN_A), Some(PLAN_B));
    // (given, read, the session it was given to, sessions counted, whether plan B is read with
    // `replaced` false and with it true)
    for (given, read, session, sessions, replaced, want) in [
        (None, None, 0, 0, [false, false]),
        (b, None, 1, 1, [false, false]),
        (b, a, 2, 2, [false, false]),
        (b, b, 1, 1, [true, false]),
        // Given again to a session not counted yet.
        (b, b, 2, 1, [true, false]),
        // Read, then replaced by A for a session that read nothing, then put back.
        (a, b, 2, 2, [false, false]),
        // Read, then sessions without an approved plan.
        (b, b, 1, 2, [false, false]),
    ]
    .into_iter()
    .flat_map(|(g, r, n, s, [no, yes])| [(g, r, n, s, false, no), (g, r, n, s, true, yes)])
    {
        let record = AreaPlans {
            given: given.map(str::to_string),
            read: read.map(str::to_string),
            accepted: None,
            replaced,
            session,
        };
        let name = format!(
            "given {given:?} to {session}, read {read:?}, {sessions} sessions, replaced {replaced}"
        );
        assert_eq!(record.is_read(PLAN_B, sessions), want, "{name}");
        // Reading it changes that and `replaced`, and nothing else.
        let after = record.after_reading(PLAN_B);
        let expected = AreaPlans {
            read: b.map(str::to_string),
            replaced: false,
            ..record
        };
        assert_eq!(after, expected, "{name}");
    }
}

/// An `after-session.json` from before plans still loads, and one without a plan is written as
/// before.
#[test]
fn after_session_without_a_plan_is_as_before() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    let old = "{\n  \"area\": \"07\",\n  \"session\": 2,\n  \"snapshot\": {\n    \"issue\": null,\n    \
               \"owner\": [],\n    \"all_ids\": []\n  },\n  \"exit\": 0\n}\n";
    fs::write(p.after_session(), old).unwrap();
    let mut after = after::load(&p).unwrap().unwrap();
    assert_eq!(after.plan, None);
    after::save(&p, &after).unwrap();
    assert_eq!(fs::read_to_string(p.after_session()).unwrap(), old);
    after.plan = Some(after::GivenPlan {
        sha256: PLAN_A.into(),
        changed: true,
    });
    after::save(&p, &after).unwrap();
    assert_eq!(after::load(&p).unwrap(), Some(after));
}

// ---- usage.json (0.3.0, #82) ----

fn used(input: u64, cost_usd: f64, models: &[&str]) -> Usage {
    Usage {
        input,
        output: input * 2,
        cache_read: input * 3,
        cache_written: input * 4,
        cost_usd,
        models: models.iter().map(|m| m.to_string()).collect(),
        more_models: 0,
    }
}

fn entry(area: &str, session: u32, run: &str, usage: Option<Usage>) -> SessionUsage {
    SessionUsage {
        area: area.into(),
        session,
        run: run.into(),
        usage,
    }
}

const RUN_1: &str = "2026-11-23T08:00:00Z";
const RUN_2: &str = "2026-11-24T08:00:00Z";

/// `usage.json` is beside `sessions.toml`, never in `logs/`; no file is no sessions; each entry is
/// appended, the file is private, and an unknown session stays unknown.
#[test]
fn usage_record_round_trip() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    assert_eq!(p.usage(), p.dir.join("usage.json"));
    assert_eq!(p.usage().parent(), p.counts().parent());
    assert!(!p.usage().starts_with(p.logs()));
    assert_eq!(UsageRecord::load(&p).unwrap(), UsageRecord::default());
    let a = entry("07", 1, RUN_1, Some(used(10, 0.5, &["claude-sonnet-5-5"])));
    let b = entry("07", 2, RUN_1, None);
    UsageRecord::append(&p, a.clone()).unwrap();
    UsageRecord::append(&p, b.clone()).unwrap();
    let record = UsageRecord::load(&p).unwrap();
    assert_eq!(record.sessions, [a, b]);
    let mode = fs::metadata(p.usage()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(p.usage()).unwrap()).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "format": 1,
            "sessions": [
                {"area": "07", "session": 1, "run": RUN_1, "usage": {
                    "input": 10, "output": 20, "cache_read": 30, "cache_written": 40,
                    "cost_usd": 0.5, "models": ["claude-sonnet-5-5"]}},
                {"area": "07", "session": 2, "run": RUN_1, "usage": null}
            ]
        })
    );
}

/// The totals of an area across runs and of a run across areas: an unknown session is counted as
/// such and adds nothing, never a zero that looks known; the models are joined, sorted, each once.
#[test]
fn usage_totals() {
    let record = UsageRecord {
        format: 1,
        sessions: vec![
            entry("07", 1, RUN_1, Some(used(10, 0.5, &["claude-sonnet-5-5"]))),
            entry("07", 2, RUN_1, None),
            entry("08", 1, RUN_1, Some(used(1, 0.25, &["claude-haiku-5"]))),
            entry(
                "07",
                3,
                RUN_2,
                Some(used(100, 2.0, &["claude-sonnet-5-5", "claude-fable-5"])),
            ),
        ],
    };
    assert_eq!(
        record.area("07"),
        Totals {
            sessions: 3,
            unknown: 1,
            usage: Usage {
                input: 110,
                output: 220,
                cache_read: 330,
                cache_written: 440,
                cost_usd: 2.5,
                models: vec!["claude-fable-5".into(), "claude-sonnet-5-5".into()],
                more_models: 0,
            },
        }
    );
    assert_eq!(
        record.run(RUN_1),
        Totals {
            sessions: 3,
            unknown: 1,
            usage: Usage {
                input: 11,
                output: 22,
                cache_read: 33,
                cache_written: 44,
                cost_usd: 0.75,
                models: vec!["claude-haiku-5".into(), "claude-sonnet-5-5".into()],
                more_models: 0,
            },
        }
    );
    assert_eq!(record.area("09"), Totals::default());
    assert_eq!(record.run("2026-11-25T08:00:00Z"), Totals::default());
    // Only unknown sessions: all of them counted as unknown, the usage nothing known.
    let unknown = UsageRecord {
        format: 1,
        sessions: vec![entry("07", 1, RUN_1, None), entry("07", 2, RUN_1, None)],
    };
    assert_eq!(
        unknown.area("07"),
        Totals {
            sessions: 2,
            unknown: 2,
            usage: Usage::default(),
        }
    );
    // Counts saturate.
    let big = UsageRecord {
        format: 1,
        sessions: vec![
            entry("07", 1, RUN_1, Some(used(u64::MAX / 4, 1.0, &[]))),
            entry("07", 2, RUN_1, Some(used(u64::MAX / 4, 1.0, &[]))),
        ],
    };
    assert_eq!(big.area("07").usage.cache_written, u64::MAX);
}

/// What cannot be read in full is an error naming the file, never "no sessions"; and nothing is
/// appended to it.
#[test]
fn usage_record_that_cannot_be_read() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    for (row, text) in [
        ("empty", ""),
        ("cut", "{\"format\":1,"),
        ("no sessions", "{\"format\":1}"),
        ("another format", "{\"format\":2,\"sessions\":[]}"),
        ("unknown field", "{\"format\":1,\"sessions\":[],\"x\":1}"),
        (
            "unknown field of a session",
            "{\"format\":1,\"sessions\":[{\"area\":\"07\",\"session\":1,\"run\":\"r\",\"usage\":null,\"x\":1}]}",
        ),
        (
            "a negative count",
            "{\"format\":1,\"sessions\":[{\"area\":\"07\",\"session\":1,\"run\":\"r\",\"usage\":{\"input\":-1,\"output\":0,\"cache_read\":0,\"cache_written\":0,\"cost_usd\":0,\"models\":[]}}]}",
        ),
        (
            "a negative cost",
            "{\"format\":1,\"sessions\":[{\"area\":\"07\",\"session\":1,\"run\":\"r\",\"usage\":{\"input\":1,\"output\":0,\"cache_read\":0,\"cache_written\":0,\"cost_usd\":-0.5,\"models\":[]}}]}",
        ),
    ] {
        fs::write(p.usage(), text).unwrap();
        let e = UsageRecord::load(&p).expect_err(row).to_string();
        assert!(e.contains("usage.json"), "{row}: {e}");
        let e = UsageRecord::append(&p, entry("07", 9, RUN_1, None))
            .expect_err(row)
            .to_string();
        assert!(e.contains("usage.json"), "{row}: {e}");
        assert_eq!(fs::read_to_string(p.usage()).unwrap(), text, "{row}");
    }
    fs::remove_file(p.usage()).unwrap();
    fs::create_dir(p.usage()).unwrap();
    assert!(UsageRecord::load(&p).is_err(), "a folder");
}

/// Review Minor 1: totals whose sessions are all unknown have `usage: null` in JSON, never zeros
/// beside the count; no session at all has zeros, which is known; and a `null` reads back.
#[test]
fn usage_totals_json_when_all_unknown() {
    let all_unknown = Totals {
        sessions: 2,
        unknown: 2,
        usage: Usage::default(),
    };
    let json = serde_json::to_value(&all_unknown).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"sessions": 2, "unknown": 2, "usage": null})
    );
    assert_eq!(serde_json::from_value::<Totals>(json).unwrap(), all_unknown);
    let none = serde_json::to_value(Totals::default()).unwrap();
    assert_eq!(none["usage"]["input"], 0, "{none}");
    let some = Totals {
        sessions: 2,
        unknown: 1,
        usage: used(1, 0.5, &["m"]),
    };
    let json = serde_json::to_value(&some).unwrap();
    assert_eq!(json["usage"]["input"], 1, "{json}");
    assert_eq!(serde_json::from_value::<Totals>(json).unwrap(), some);
}

/// Review Minor 2: the models joined in totals are capped at 20 names; a name already kept is not
/// counted again, every other one is counted in `more_models`, and the counts add up.
#[test]
fn usage_models_capped() {
    let mut t = Usage::default();
    let names: Vec<String> = (0..20).map(|n| format!("m{n:02}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    t.add(&used(0, 0.0, &refs));
    t.add(&used(0, 0.0, &["m00", "x1", "x2"]));
    assert_eq!(t.models, names);
    assert_eq!(t.more_models, 2);
    t.add(&Usage {
        more_models: 3,
        ..used(0, 0.0, &[])
    });
    assert_eq!(t.more_models, 5);
    // Kept sorted while there is room.
    let mut u = Usage::default();
    u.add(&used(0, 0.0, &["b"]));
    u.add(&used(0, 0.0, &["a"]));
    assert_eq!(u.models, ["a", "b"]);
}

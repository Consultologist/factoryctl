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
    assert_eq!(read_stop(&p).unwrap(), Some(Stop::from(StopMode::Area)));
    write_stop(&p, StopMode::Session).unwrap();
    assert_eq!(read_stop(&p).unwrap(), Some(Stop::from(StopMode::Session)));
    write_stop(&p, StopMode::Abort).unwrap();
    assert_eq!(fs::read_to_string(p.stop()).unwrap(), "abort\n");
    assert_eq!(read_stop(&p).unwrap(), Some(Stop::from(StopMode::Abort)));
    fs::write(p.stop(), "  area \n").unwrap();
    assert_eq!(read_stop(&p).unwrap(), Some(Stop::from(StopMode::Area)));
    clear_stop(&p).unwrap();
    assert_eq!(read_stop(&p).unwrap(), None);
    clear_stop(&p).unwrap();
}

/// 0.4.0, #114: a stop naming an area is written `<mode> after <area>` and read back; the old
/// one-word file is still read, as naming none.
#[test]
fn stop_after_round_trip() {
    let t = tempfile::tempdir().unwrap();
    let p = paths(t.path());
    for mode in [StopMode::Area, StopMode::Session] {
        let stop = Stop {
            mode,
            after: Some("14".into()),
        };
        write_stop(&p, stop.clone()).unwrap();
        assert_eq!(
            fs::read_to_string(p.stop()).unwrap(),
            format!("{} after 14\n", mode.as_str())
        );
        assert_eq!(stop.text(), format!("{} after 14", mode.as_str()));
        assert_eq!(read_stop(&p).unwrap(), Some(stop));
    }
    fs::write(p.stop(), " area   after  07 \n").unwrap();
    assert_eq!(
        read_stop(&p).unwrap(),
        Some(Stop {
            mode: StopMode::Area,
            after: Some("07".into())
        })
    );
    for old in ["area", "session", "abort"] {
        fs::write(p.stop(), format!("{old}\n")).unwrap();
        let got = read_stop(&p).unwrap().unwrap();
        assert_eq!((got.mode.as_str(), got.after), (old, None));
    }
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
        ("abort after", "abort after 14"),
        ("no area", "area after"),
        ("not after", "area before 14"),
        ("two areas", "area after 14 15"),
        ("after alone", "after 14"),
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

// ---- old session logs (0.3.0, #94) ----

mod prune_logs {
    use factoryctl::config::tool::{Limits, ToolConfig};
    use factoryctl::state::prune::{
        LogFile, MIB, log_files, log_name, remove, size_text, to_delete, unlisted,
    };
    use std::collections::BTreeSet;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use time::{Duration, OffsetDateTime};

    /// 2026-12-18T00:00:00Z.
    fn now() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_797_552_000).unwrap()
    }

    fn tool(keep_days: Option<u32>, max_megabytes: Option<u32>) -> ToolConfig {
        ToolConfig {
            logs: Limits {
                keep_days,
                max_megabytes,
            },
            journal: Limits {
                keep_days: None,
                max_megabytes: None,
            },
            stop_on_write_failure: false,
            sessions_effort: None,
        }
    }

    /// A log of `area` started `hours` ago, of `bytes`; its path is only a name here.
    fn log(area: &str, hours: i64, bytes: u64) -> LogFile {
        let started = now() - Duration::hours(hours);
        LogFile {
            area: area.to_string(),
            started,
            path: PathBuf::from(format!("/state/m39/logs/{area}-{hours}h")),
            bytes,
        }
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn set(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    /// Areas 07 and 08 listed, 07 built; 99 no longer listed (never built).
    fn listed() -> (Vec<String>, BTreeSet<String>) {
        (ids(&["07", "08"]), set(&["07"]))
    }

    #[test]
    fn age_alone() {
        let (ids, built) = listed();
        let logs = [
            log("07", 24 * 40, 10),
            log("08", 24 * 40, 10),
            log("99", 24 * 31, 10),
            log("07", 24 * 29, 10),
            log("99", 24 * 2, 10),
        ];
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(Some(30), None), now());
        // Built 07's and unlisted 99's old logs go; unbuilt 08's never; the young ones stay.
        assert_eq!(names(&gone), ["07-960h", "99-744h"]);
    }

    #[test]
    fn age_is_strictly_older_than_keep_days() {
        let (ids, built) = listed();
        let logs = [log("07", 24 * 30, 10), log("07", 24 * 30 + 1, 10)];
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(Some(30), None), now());
        assert_eq!(names(&gone), ["07-721h"]);
    }

    #[test]
    fn size_alone_oldest_first_stopping_as_soon_as_it_fits() {
        let (ids, built) = listed();
        let logs = [
            log("07", 50, MIB),
            log("99", 40, MIB),
            log("07", 30, MIB),
            log("07", 20, MIB),
        ];
        // 4 MiB over 3: only the oldest goes.
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(None, Some(3)), now());
        assert_eq!(names(&gone), ["07-50h"]);
        // 4 MiB over 2: the two oldest.
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(None, Some(2)), now());
        assert_eq!(names(&gone), ["07-50h", "99-40h"]);
        // Exactly at the limit fits: nothing goes.
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(None, Some(4)), now());
        assert!(gone.is_empty(), "{gone:?}");
    }

    #[test]
    fn size_skips_an_unbuilt_listed_area_and_counts_it() {
        let (ids, built) = listed();
        let logs = [
            log("08", 60, 2 * MIB),
            log("07", 50, MIB),
            log("07", 40, MIB),
            log("07", 30, MIB),
        ];
        // 5 MiB over 3: 08's oldest log is kept, so 07's two oldest go.
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(None, Some(3)), now());
        assert_eq!(names(&gone), ["07-50h", "07-40h"]);
        // Over 1 MiB: every 07 log goes, and 08's 2 MiB stay over the limit.
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(None, Some(1)), now());
        assert_eq!(names(&gone), ["07-50h", "07-40h", "07-30h"]);
    }

    /// Ruling R20: driver.log's size counts toward the total, though it is never deleted.
    #[test]
    fn driver_log_counts_toward_the_size_limit() {
        let (ids, built) = listed();
        let logs = [log("07", 50, MIB), log("99", 40, MIB), log("07", 30, MIB)];
        // 3 MiB of session logs fit in 3; with driver.log's 1 MiB the oldest goes.
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(None, Some(3)), now());
        assert!(gone.is_empty(), "{gone:?}");
        let gone = to_delete(&logs, MIB, &ids, &built, false, &tool(None, Some(3)), now());
        assert_eq!(names(&gone), ["07-50h"]);
        let gone = to_delete(
            &logs,
            2 * MIB,
            &ids,
            &built,
            false,
            &tool(None, Some(3)),
            now(),
        );
        assert_eq!(names(&gone), ["07-50h", "99-40h"]);
    }

    /// driver.log alone over the limit: every log that may go goes; driver.log and the unbuilt
    /// listed area's logs stay.
    #[test]
    fn driver_log_alone_over_the_limit() {
        let (ids, built) = listed();
        let logs = [
            log("08", 60, MIB),
            log("07", 50, MIB),
            log("99", 40, MIB),
            log("07", 1, 10),
        ];
        let gone = to_delete(
            &logs,
            5 * MIB,
            &ids,
            &built,
            false,
            &tool(None, Some(4)),
            now(),
        );
        assert_eq!(names(&gone), ["07-50h", "99-40h", "07-1h"]);
    }

    #[test]
    fn both_whichever_is_reached_first() {
        let (ids, built) = listed();
        let logs = [
            log("07", 24 * 40, MIB),
            log("07", 3, MIB),
            log("07", 2, MIB),
            log("07", 1, MIB),
        ];
        // The age takes the old one; the three left pass 2 MiB, so the oldest of them goes too.
        let gone = to_delete(
            &logs,
            0,
            &ids,
            &built,
            false,
            &tool(Some(30), Some(2)),
            now(),
        );
        assert_eq!(names(&gone), ["07-960h", "07-3h"]);
        // The age alone is reached: the size is then within the limit.
        let gone = to_delete(
            &logs,
            0,
            &ids,
            &built,
            false,
            &tool(Some(30), Some(3)),
            now(),
        );
        assert_eq!(names(&gone), ["07-960h"]);
        // The size alone is reached.
        let gone = to_delete(
            &logs,
            0,
            &ids,
            &built,
            false,
            &tool(Some(60), Some(3)),
            now(),
        );
        assert_eq!(names(&gone), ["07-960h"]);
        let gone = to_delete(
            &logs,
            0,
            &ids,
            &built,
            false,
            &tool(Some(60), Some(2)),
            now(),
        );
        assert_eq!(names(&gone), ["07-960h", "07-3h"]);
    }

    #[test]
    fn zero_deletes_nothing_while_areas_are_left() {
        let (ids, built) = listed();
        let logs = [log("07", 24 * 400, 50 * MIB), log("99", 24 * 400, MIB)];
        for cfg in [
            tool(Some(0), None),
            tool(None, Some(0)),
            tool(Some(0), Some(0)),
        ] {
            let gone = to_delete(&logs, 0, &ids, &built, false, &cfg, now());
            assert!(gone.is_empty(), "{cfg:?}: {gone:?}");
        }
    }

    #[test]
    fn zero_deletes_every_log_once_the_last_area_is_built() {
        let ids = ids(&["07", "08"]);
        let built = set(&["07", "08"]);
        let logs = [log("07", 2, 10), log("08", 1, 10), log("99", 3, 10)];
        for cfg in [
            tool(Some(0), None),
            tool(None, Some(0)),
            tool(Some(0), Some(1024)),
            tool(Some(365), Some(0)),
        ] {
            let gone = to_delete(&logs, 0, &ids, &built, true, &cfg, now());
            assert_eq!(names(&gone), ["99-3h", "07-2h", "08-1h"], "{cfg:?}");
        }
    }

    #[test]
    fn zero_with_the_other_limit_set_applies_the_other_while_areas_are_left() {
        let (ids, built) = listed();
        let logs = [
            log("07", 24 * 40, MIB),
            log("07", 2, MIB),
            log("07", 1, MIB),
        ];
        // keep_days = 0: the size limit applies.
        let gone = to_delete(
            &logs,
            0,
            &ids,
            &built,
            false,
            &tool(Some(0), Some(2)),
            now(),
        );
        assert_eq!(names(&gone), ["07-960h"]);
        let gone = to_delete(
            &logs,
            0,
            &ids,
            &built,
            false,
            &tool(Some(0), Some(1)),
            now(),
        );
        assert_eq!(names(&gone), ["07-960h", "07-2h"]);
        // max_megabytes = 0: the age applies.
        let gone = to_delete(
            &logs,
            0,
            &ids,
            &built,
            false,
            &tool(Some(30), Some(0)),
            now(),
        );
        assert_eq!(names(&gone), ["07-960h"]);
    }

    #[test]
    fn an_area_not_listed_is_treated_as_built() {
        let ids = ids(&["07"]);
        let built = set(&[]);
        let logs = [log("07", 24 * 40, MIB), log("gone", 24 * 40, MIB)];
        let gone = to_delete(&logs, 0, &ids, &built, false, &tool(Some(30), None), now());
        assert_eq!(names(&gone), ["gone-960h"]);
        // A name in `built` that is not listed changes nothing.
        let gone = to_delete(
            &logs,
            0,
            &ids,
            &set(&["gone"]),
            false,
            &tool(Some(30), None),
            now(),
        );
        assert_eq!(names(&gone), ["gone-960h"]);
    }

    #[test]
    fn unlisted_takes_only_areas_not_in_ids() {
        let logs = [
            log("07", 1, 10),
            log("08", 2, 10),
            log("99", 3, 10),
            log("gone", 4, 10),
        ];
        assert_eq!(
            names(&unlisted(&logs, &ids(&["07", "08"]))),
            ["gone-4h", "99-3h"]
        );
        assert!(unlisted(&logs, &ids(&["07", "08", "99", "gone"])).is_empty());
    }

    #[test]
    fn log_name_takes_only_names_factoryctl_writes() {
        let t = log_name("area-07-20261201T103000Z.jsonl").unwrap();
        assert_eq!(t.0, "07");
        assert_eq!(t.1.unix_timestamp(), 1_796_121_000);
        assert_eq!(
            log_name("area-a-b.c_d-20261201T103000Z.jsonl").unwrap().0,
            "a-b.c_d"
        );
        for name in [
            "driver.log",
            "usage.json",
            "sessions.toml",
            "area-07-20261201T103000Z.jsonl.tmp-12",
            "area-07-20261201T103000Z.json",
            "area--20261201T103000Z.jsonl",
            "area-07-20261301T103000Z.jsonl",
            "area-07-2026120T1103000Z.jsonl",
            "area-07-20261201T103000z.jsonl",
            "area-07-+0261201T103000Z.jsonl",
            "area-.hidden-20261201T103000Z.jsonl",
            "area-a..b-20261201T103000Z.jsonl",
            "area-x.lock-20261201T103000Z.jsonl",
            "area-a/b-20261201T103000Z.jsonl",
            "Area-07-20261201T103000Z.jsonl",
        ] {
            assert!(log_name(name).is_none(), "{name}");
        }
    }

    #[test]
    fn log_files_lists_plain_files_with_factoryctls_names_only() {
        let t = tempfile::tempdir().unwrap();
        let p = super::paths(t.path());
        let logs = p.logs();
        std::fs::write(logs.join("area-07-20261201T103000Z.jsonl"), "abc").unwrap();
        std::fs::write(logs.join("area-08-20261202T103000Z.jsonl"), "").unwrap();
        std::fs::write(logs.join("notes.txt"), "x").unwrap();
        std::fs::create_dir(logs.join("area-09-20261203T103000Z.jsonl")).unwrap();
        let outside = t.path().join("outside.jsonl");
        std::fs::write(&outside, "0123456789").unwrap();
        symlink(&outside, logs.join("area-10-20261204T103000Z.jsonl")).unwrap();
        nix::unistd::mkfifo(
            &logs.join("area-11-20261205T103000Z.jsonl"),
            nix::sys::stat::Mode::from_bits_truncate(0o600),
        )
        .unwrap();
        let found = log_files(&p).unwrap();
        let shown: Vec<(String, u64)> = found.iter().map(|l| (l.area.clone(), l.bytes)).collect();
        assert_eq!(shown, [("07".to_string(), 3), ("08".to_string(), 0)]);
        assert_eq!(found[0].path, logs.join("area-07-20261201T103000Z.jsonl"));
        // No logs/ folder is no logs.
        std::fs::remove_dir_all(&logs).unwrap();
        assert!(log_files(&p).unwrap().is_empty());
    }

    #[test]
    fn remove_deletes_plain_files_in_logs_only_and_follows_no_link() {
        let t = tempfile::tempdir().unwrap();
        let p = super::paths(t.path());
        let logs = p.logs();
        let a = logs.join("area-07-20261201T103000Z.jsonl");
        let b = logs.join("area-08-20261202T103000Z.jsonl");
        std::fs::write(&a, "abc").unwrap();
        std::fs::write(&b, "hello").unwrap();
        let outside = t.path().join("outside.jsonl");
        std::fs::write(&outside, "keep").unwrap();
        let link = logs.join("area-10-20261204T103000Z.jsonl");
        symlink(&outside, &link).unwrap();
        let not_ours = logs.join("notes.txt");
        std::fs::write(&not_ours, "x").unwrap();
        let elsewhere = t.path().join("area-07-20261201T103000Z.jsonl");
        std::fs::write(&elsewhere, "x").unwrap();
        let missing = logs.join("area-12-20261206T103000Z.jsonl");
        let done = remove(
            &logs,
            &[
                a.clone(),
                link.clone(),
                not_ours.clone(),
                elsewhere.clone(),
                missing,
                b.clone(),
            ],
        );
        assert_eq!((done.files, done.bytes), (2, 8));
        assert!(!a.exists() && !b.exists());
        // The link, the file not named as factoryctl names its logs and the one outside stay.
        assert!(link.symlink_metadata().is_ok());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
        assert!(not_ours.exists() && elsewhere.exists());
        let failed: Vec<String> = done
            .failed
            .iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            failed,
            [
                "area-10-20261204T103000Z.jsonl",
                "notes.txt",
                "area-07-20261201T103000Z.jsonl",
                "area-12-20261206T103000Z.jsonl"
            ]
        );
    }

    #[test]
    fn remove_goes_on_past_a_file_it_cannot_delete() {
        if nix::unistd::getuid().is_root() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let p = super::paths(t.path());
        let logs = p.logs();
        let a = logs.join("area-07-20261201T103000Z.jsonl");
        std::fs::write(&a, "abc").unwrap();
        std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o500)).unwrap();
        let done = remove(&logs, std::slice::from_ref(&a));
        std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!((done.files, done.bytes), (0, 0));
        assert_eq!(done.failed.len(), 1);
        assert!(done.failed[0].1.contains("ermission"), "{:?}", done.failed);
        assert!(a.exists());
        // A logs/ folder that is a link is not opened at all.
        let real = t.path().join("real-logs");
        std::fs::create_dir(&real).unwrap();
        let inside = real.join("area-07-20261201T103000Z.jsonl");
        std::fs::write(&inside, "abc").unwrap();
        std::fs::remove_dir_all(&logs).unwrap();
        symlink(&real, &logs).unwrap();
        let done = remove(&logs, &[logs.join("area-07-20261201T103000Z.jsonl")]);
        assert_eq!(done.files, 0);
        assert!(inside.exists());
    }

    #[test]
    fn sizes_in_words() {
        assert_eq!(size_text(0), "0 bytes");
        assert_eq!(size_text(1), "1 byte");
        assert_eq!(size_text(1023), "1023 bytes");
        assert_eq!(size_text(1024), "1.0 KiB");
        assert_eq!(size_text(1536 * 1024), "1.5 MiB");
        assert_eq!(size_text(3 * 1024 * MIB), "3.0 GiB");
    }
}

// The server lock (choice 3, #80): one build running at a time on the server.

use factoryctl::state::lock::{Held, SERVER_LOCK, ServerLock, ServerLockError};
use std::os::unix::fs::PermissionsExt;

#[test]
fn server_lock_path() {
    assert_eq!(SERVER_LOCK, "/run/factoryctl-drivers/server.lock");
}

/// Held by build A: B is refused naming A, and the holder is A; free after A ends, then B holds
/// it and is named.
#[test]
fn server_lock_one_build_at_a_time() {
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let at = common::server_lock_at(&f);
    assert_eq!(at.probe(), Ok(None));
    let a = at.acquire("a").unwrap();
    assert_eq!(at.probe(), Ok(Some("a".to_string())));
    match at.acquire("b") {
        Err(ServerLockError::Held(Held { build })) => assert_eq!(build.as_deref(), Some("a")),
        other => panic!("B was not refused naming A: {other:?}"),
    }
    drop(a);
    assert_eq!(at.probe(), Ok(None));
    let _b = at.acquire("b").unwrap();
    assert_eq!(at.probe(), Ok(Some("b".to_string())));
    assert_eq!(fs::read_to_string(&f).unwrap(), "b");
}

/// A name left in the file by a build that ended (no lock held) is stale: the lock is free.
#[test]
fn server_lock_stale_name_is_free() {
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    fs::write(&f, "a-much-longer-name").unwrap();
    let at = common::server_lock_at(&f);
    assert_eq!(at.probe(), Ok(None));
    assert_eq!(ServerLock::holder_at(&f), None);
    let _b = at.acquire("b").unwrap();
    // The old name is replaced whole, not overwritten at its start.
    assert_eq!(fs::read_to_string(&f).unwrap(), "b");
}

/// A holder whose name in the file is not a build name is shown as `?`: never the text itself.
#[test]
fn server_lock_unsafe_holder_name() {
    use nix::fcntl::{Flock, FlockArg};
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    for name in ["../a b\x1b[31m", "", "\n", "a;rm -rf /"] {
        fs::write(&f, name).unwrap();
        let holder = Flock::lock(fs::File::open(&f).unwrap(), FlockArg::LockExclusive).unwrap();
        let at = common::server_lock_at(&f);
        assert_eq!(at.probe(), Ok(Some("?".to_string())), "{name:?}");
        match at.acquire("b") {
            Err(ServerLockError::Held(Held { build: None })) => {}
            other => panic!("{name:?}: {other:?}"),
        }
        drop(holder);
    }
}

/// A probe (`list`, `status`, `doctor`, the root step) holding the lock for a moment during B's
/// take: B's retry takes it. Held for longer than the retries, B is refused.
#[test]
fn server_lock_retries_past_a_probe() {
    use nix::fcntl::{Flock, FlockArg};
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let at = common::server_lock_at(&f);
    let probe = Flock::lock(fs::File::open(&f).unwrap(), FlockArg::LockExclusive).unwrap();
    let gone = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(probe);
    });
    let started = std::time::Instant::now();
    let b = at.acquire("b");
    gone.join().unwrap();
    assert!(b.is_ok(), "{b:?}");
    assert!(started.elapsed() >= std::time::Duration::from_millis(150));
    drop(b);
    // Three retries 100 ms apart, then refused: about 300 ms.
    let probe = Flock::lock(fs::File::open(&f).unwrap(), FlockArg::LockExclusive).unwrap();
    let started = std::time::Instant::now();
    assert!(matches!(at.acquire("b"), Err(ServerLockError::Held(_))));
    let took = started.elapsed();
    assert!(
        took >= std::time::Duration::from_millis(300) && took < std::time::Duration::from_secs(2),
        "{took:?}"
    );
    drop(probe);
}

/// The folder or the file not as the package's tmpfiles.d makes them: refused, naming the path
/// and the `systemd-tmpfiles --create` that makes them again; never created, never followed.
#[test]
fn server_lock_unusable_refused() {
    let hint = "sudo systemd-tmpfiles --create factoryctl.conf";
    let unusable = |f: &std::path::Path, owner_is_me: bool, words: &[&str]| {
        let at = if owner_is_me {
            common::server_lock_at(f)
        } else {
            factoryctl::state::lock::ServerLockAt {
                path: f,
                owner: 0,
                group: None,
            }
        };
        match at.acquire("b") {
            Err(ServerLockError::Unusable(e)) => {
                assert!(e.contains(hint), "{e}");
                for w in words {
                    assert!(e.contains(w), "no {w:?} in {e}");
                }
                e
            }
            other => panic!("{words:?}: {other:?}"),
        }
    };
    // Missing: not created.
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    fs::remove_file(&f).unwrap();
    unusable(&f, true, &[&f.display().to_string(), "does not exist"]);
    assert!(!f.exists(), "the lock file was created");
    assert!(common::server_lock_at(&f).probe().is_err());
    // A link, to a file that would otherwise pass: not followed.
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let real = f.with_file_name("real.lock");
    fs::rename(&f, &real).unwrap();
    std::os::unix::fs::symlink(&real, &f).unwrap();
    unusable(&f, true, &["link"]);
    assert!(common::server_lock_at(&f).probe().is_err());
    // Not root's (the production owner, 0), through the public entry point too.
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    unusable(&f, false, &["root"]);
    match ServerLock::acquire_at(&f, "b") {
        Err(ServerLockError::Unusable(e)) => assert!(e.contains("root") && e.contains(hint)),
        other => panic!("{other:?}"),
    }
    assert_eq!(ServerLock::holder_at(&f), None);
    // The folder without its sticky bit (any driver could unlink another's file).
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let dir = f.parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o770)).unwrap();
    unusable(&f, true, &["sticky"]);
    // The folder or the file open to others.
    fs::set_permissions(dir, fs::Permissions::from_mode(0o1777)).unwrap();
    unusable(&f, true, &["others"]);
    fs::set_permissions(dir, fs::Permissions::from_mode(0o1770)).unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o664)).unwrap();
    unusable(&f, true, &["others"]);
    // Not a plain file (a folder; a FIFO would block a plain open).
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    fs::remove_file(&f).unwrap();
    nix::unistd::mkfifo(&f, nix::sys::stat::Mode::from_bits_truncate(0o660)).unwrap();
    unusable(&f, true, &["not a plain file"]);
    // The folder a link.
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let dir = f.parent().unwrap().to_path_buf();
    let moved = t.path().join("elsewhere");
    fs::rename(&dir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &dir).unwrap();
    unusable(&f, true, &["link"]);
}

/// The group's modes a driver needs: a file its group cannot read and write, or a folder its
/// group cannot use in full, is refused by `check` and by `acquire` in the same words.
#[test]
fn server_lock_modes() {
    use std::os::unix::fs::PermissionsExt;
    let hint = "sudo systemd-tmpfiles --create factoryctl.conf";
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let dir = f.parent().unwrap().to_path_buf();
    let at = common::server_lock_at(&f);
    let chmod = |p: &std::path::Path, mode: u32| {
        fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
    };
    let refused = |words: &str| {
        let e = at.check().expect_err(words);
        assert!(e.contains(words) && e.contains(hint), "{e}");
        match at.acquire("b") {
            Err(ServerLockError::Unusable(a)) => assert_eq!(a, e),
            other => panic!("{words:?}: {other:?}"),
        }
    };
    let file = format!("{} is not readable and writable by its group", f.display());
    // Each lacks a group bit; the test user, the owner, could still open all but the last.
    for mode in [0o600, 0o640, 0o620] {
        chmod(&f, mode);
        refused(&file);
    }
    chmod(&f, 0o660);
    let folder = format!("its folder {} is not usable by its group", dir.display());
    for mode in [0o1700, 0o1750, 0o1730, 0o1760] {
        chmod(&dir, mode);
        refused(&folder);
    }
    chmod(&dir, 0o1770);
    assert!(at.check().is_ok());
}

/// The group, when it is given (doctor, as root): another group is refused.
#[test]
fn server_lock_group_checked_when_given() {
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let me = nix::unistd::getgid().as_raw();
    let mut at = common::server_lock_at(&f);
    at.group = Some(me);
    assert!(at.check().is_ok());
    at.group = Some(me + 1);
    let e = at.check().unwrap_err();
    assert!(e.contains("factoryctl-drivers"), "{e}");
}

/// The run lock carries the server lock: both are freed together when the run ends.
#[test]
fn run_lock_carries_the_server_lock() {
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let at = common::server_lock_at(&f);
    let dir = t.path().join("run");
    let run = RunLock::acquire_in(&dir, "a")
        .unwrap()
        .with_server(at.acquire("a").unwrap());
    assert_eq!(at.probe(), Ok(Some("a".to_string())));
    drop(run);
    assert_eq!(at.probe(), Ok(None));
    assert!(!RunLock::is_held_in(&dir, "a").unwrap());
}

// Who holds the server lock, by the kernel's word (`/proc/locks`, then the holder's status): the
// root step's identification, never the name written in the file.

use factoryctl::state::lock::{holder_uid, lock_holder_pid, uid_of_status};

/// `/proc/locks` read strictly where it matters: the one holder of the lock `run` takes (an
/// exclusive `FLOCK`, `WRITE`) on the file's device (major and minor in hex) and inode gives its
/// pid; none, not held. Lines for other files are never refused, whatever they hold (an OFD lock's
/// pid -1, a lock with no inode `<none>:0`, a lease); waiters (`->`) and other kinds of lock on the
/// file are not holders. Refused: two holders, a holder with pid 0 or less, and a line too broken
/// to tell whether it is the file's, or one that is the file's but cannot be read.
#[test]
fn lock_holder_pid_table() {
    // The file: major 0x103 (259), minor 3, inode 14201909.
    let (maj, min, ino) = (0x103, 3, 14201909);
    let other = "1: POSIX  ADVISORY  WRITE 742626 103:03:14291023 0 EOF\n";
    let ours = "2: FLOCK  ADVISORY  WRITE 4242 103:03:14201909 0 EOF\n";
    type Row<'a> = (&'a str, String, Result<Option<u32>, ()>);
    let rows: Vec<Row> = vec![
        ("empty", String::new(), Ok(None)),
        ("another file only", other.to_string(), Ok(None)),
        ("ours", format!("{other}{ours}"), Ok(Some(4242))),
        (
            "an OFD lock elsewhere, pid -1",
            format!("3: OFDLCK ADVISORY  READ  -1 00:06:9162 0 EOF\n{ours}"),
            Ok(Some(4242)),
        ),
        (
            "a lock with no inode",
            "4: FLOCK  ADVISORY  WRITE 812 <none>:0 0 EOF\n".into(),
            Ok(None),
        ),
        (
            "a lease elsewhere",
            "5: LEASE  ACTIVE    READ  901 00:2a:77 0 EOF\n".into(),
            Ok(None),
        ),
        (
            "another file, pid not a number",
            "2: FLOCK  ADVISORY  WRITE x 103:03:14291023 0 EOF\n".into(),
            Ok(None),
        ),
        (
            "another device, same inode",
            "3: FLOCK  ADVISORY  WRITE 9 103:04:14201909 0 EOF\n".into(),
            Ok(None),
        ),
        (
            "decimal major is another device",
            "3: FLOCK  ADVISORY  WRITE 9 259:03:14201909 0 EOF\n".into(),
            Ok(None),
        ),
        (
            "a waiter is not a holder",
            format!("{ours}2: -> FLOCK  ADVISORY  WRITE 77 103:03:14201909 0 EOF\n"),
            Ok(Some(4242)),
        ),
        (
            "a waiter alone: not held",
            "2: -> FLOCK  ADVISORY  WRITE 77 103:03:14201909 0 EOF\n".into(),
            Ok(None),
        ),
        (
            "a POSIX lock on the file is not the holder",
            format!("6: POSIX  ADVISORY  WRITE 55 103:03:14201909 0 EOF\n{ours}"),
            Ok(Some(4242)),
        ),
        (
            "a shared flock on the file is not the holder",
            "6: FLOCK  ADVISORY  READ 55 103:03:14201909 0 EOF\n".into(),
            Ok(None),
        ),
        (
            "two holders",
            format!("{ours}5: FLOCK  ADVISORY  WRITE 78 103:03:14201909 0 EOF\n"),
            Err(()),
        ),
        ("too broken to tell", format!("{other}garbage\n"), Err(())),
        (
            "too few fields to tell",
            "2: FLOCK  ADVISORY  WRITE 4242\n".into(),
            Err(()),
        ),
        (
            "device not hex",
            "2: FLOCK  ADVISORY  WRITE 1 1g3:03:14201909 0 EOF\n".into(),
            Err(()),
        ),
        (
            "ours, pid not a number",
            "2: FLOCK  ADVISORY  WRITE x 103:03:14201909 0 EOF\n".into(),
            Err(()),
        ),
        (
            "ours, pid 0 (not visible here)",
            "2: FLOCK  ADVISORY  WRITE 0 103:03:14201909 0 EOF\n".into(),
            Err(()),
        ),
        (
            "ours, pid -1",
            "2: FLOCK  ADVISORY  WRITE -1 103:03:14201909 0 EOF\n".into(),
            Err(()),
        ),
    ];
    for (row, text, want) in rows {
        let got = lock_holder_pid(&text, maj, min, ino).map_err(|_| ());
        assert_eq!(got, want, "{row}");
    }
}

/// A process's status gives its user id only when its real, effective, saved and file-system ids
/// agree.
#[test]
fn uid_of_status_table() {
    let s = |uid: &str| format!("Name:\tfactoryctl\nPid:\t1\n{uid}Gid:\t5\t5\t5\t5\n");
    assert_eq!(
        uid_of_status(&s("Uid:\t1001\t1001\t1001\t1001\n")),
        Ok(1001)
    );
    for bad in [
        "Uid:\t1001\t0\t1001\t1001\n",
        "Uid:\t1001\t1001\t1001\n",
        "Uid:\tx\tx\tx\tx\n",
        "",
    ] {
        assert!(uid_of_status(&s(bad)).is_err(), "{bad:?}");
    }
    assert!(
        uid_of_status("Uid:\t1\t1\t1\t1\nUid:\t2\t2\t2\t2\n").is_err(),
        "two Uid lines"
    );
}

/// The real reader on this machine's `/proc`: a lock this process holds is its own user's; free,
/// nobody's.
#[test]
fn holder_uid_reads_the_kernel() {
    use nix::fcntl::{Flock, FlockArg};
    use std::os::unix::fs::MetadataExt;
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let m = fs::metadata(&f).unwrap();
    assert_eq!(holder_uid(m.dev(), m.ino()), Ok(None));
    let held = Flock::lock(fs::File::open(&f).unwrap(), FlockArg::LockExclusive).unwrap();
    assert_eq!(
        holder_uid(m.dev(), m.ino()),
        Ok(Some(nix::unistd::getuid().as_raw()))
    );
    drop(held);
    assert_eq!(holder_uid(m.dev(), m.ino()), Ok(None));
}

/// The file's device and inode, through the same checks as a take.
#[test]
fn server_lock_identity() {
    use std::os::unix::fs::MetadataExt;
    let t = tempfile::tempdir().unwrap();
    let f = common::server_lock_in(t.path());
    let m = fs::metadata(&f).unwrap();
    assert_eq!(
        common::server_lock_at(&f).identity(),
        Ok((m.dev(), m.ino()))
    );
    fs::remove_file(&f).unwrap();
    assert!(common::server_lock_at(&f).identity().is_err());
}

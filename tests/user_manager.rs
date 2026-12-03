//! The build user's lingering and user manager (0.2.0, Task 17): what is read, and how it is
//! judged. `doctor`, `run` and the root step all judge with `problems`; their own tests are
//! `user_manager_rows` in doctor_run_checks.rs, preflight.rs, driver_loop.rs and root_step.rs.

mod common;

use common::{ScriptedRunner, healthy_users};
use factoryctl::doctor::sys::Sys;
use factoryctl::user_manager::{Facts, UnitState, parse_show, problems, read};
use std::fs;

const SHOW: &str = "/usr/bin/systemctl show -p LoadState -p ActiveState -- user@1002.service";

fn state(load: &str, active: &str) -> UnitState {
    UnitState {
        load: load.into(),
        active: active.into(),
    }
}

fn facts(linger: Result<bool, String>, unit: Result<UnitState, String>) -> Facts {
    Facts {
        linger,
        unit_name: "user@1002.service".into(),
        unit,
    }
}

/// The linger file, each state of `user@<uid>.service`, both, neither, and each that cannot be
/// read (which fails).
#[test]
fn user_manager_rows() {
    let none = Ok(false);
    let stopped = Ok(state("loaded", "inactive"));
    // (row, facts, the fragments each problem must hold, in order; empty: passes)
    let rows: Vec<(&str, Facts, Vec<Vec<&str>>)> = vec![
        ("neither", facts(none.clone(), stopped.clone()), vec![]),
        (
            "failed",
            facts(none.clone(), Ok(state("loaded", "failed"))),
            vec![],
        ),
        (
            "not loaded",
            facts(none.clone(), Ok(state("not-found", "inactive"))),
            vec![],
        ),
        (
            "masked",
            facts(none.clone(), Ok(state("masked", "inactive"))),
            vec![],
        ),
        (
            "the linger file",
            facts(Ok(true), stopped.clone()),
            vec![vec![
                "/var/lib/systemd/linger/builder",
                "sudo loginctl disable-linger builder",
            ]],
        ),
        (
            "both",
            facts(Ok(true), Ok(state("loaded", "active"))),
            vec![
                vec!["sudo loginctl disable-linger builder"],
                vec![
                    "user@1002.service is active",
                    "log out the build user's logins",
                    "sudo loginctl terminate-user builder",
                ],
            ],
        ),
        (
            "linger unreadable",
            facts(Err("Permission denied".into()), stopped.clone()),
            vec![vec!["cannot be told", "Permission denied"]],
        ),
        (
            "unit unreadable",
            facts(none.clone(), Err("systemctl exited 1".into())),
            vec![vec![
                "user@1002.service",
                "cannot be told",
                "systemctl exited 1",
            ]],
        ),
        (
            "both unreadable",
            facts(Err("EIO".into()), Err("no bus".into())),
            vec![vec!["EIO"], vec!["no bus"]],
        ),
    ];
    for state in [
        "active",
        "activating",
        "deactivating",
        "reloading",
        "refreshing",
        "maintenance",
        "",
    ] {
        let got = problems(
            "builder",
            &facts(none.clone(), Ok(self::state("loaded", state))),
        );
        assert_eq!(got.len(), 1, "{state:?}: {got:?}");
        assert!(
            got[0].contains(&format!("user@1002.service is {state}"))
                && got[0].contains("sudo loginctl terminate-user builder"),
            "{state:?}: {got:?}"
        );
    }
    // A unit that is running though its file is gone still runs.
    let got = problems(
        "builder",
        &facts(none.clone(), Ok(state("not-found", "active"))),
    );
    assert_eq!(got.len(), 1, "{got:?}");
    for (row, f, want) in rows {
        let got = problems("builder", &f);
        assert_eq!(got.len(), want.len(), "{row}: {got:?}");
        for (p, parts) in got.iter().zip(&want) {
            for part in parts {
                assert!(p.contains(part), "{row}: {p:?} lacks {part:?}");
            }
        }
    }
}

#[test]
fn parse_show_rows() {
    assert_eq!(
        parse_show("LoadState=loaded\nActiveState=active\n"),
        Ok(state("loaded", "active"))
    );
    assert_eq!(
        parse_show("ActiveState=inactive\nLoadState=not-found\n"),
        Ok(state("not-found", "inactive"))
    );
    for bad in [
        "",
        "LoadState=loaded\n",
        "ActiveState=active\n",
        "LoadState=loaded\nActiveState=active\nActiveState=inactive\n",
        "garbage",
    ] {
        assert!(parse_show(bad).is_err(), "{bad:?}");
    }
}

/// `read`: the linger file by `lstat` under the root (a link or folder counts: it exists), the
/// unit's state from `systemctl show`; each failure is an `Err`, never "none".
#[test]
fn read_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let users = healthy_users();
    let mut runner = ScriptedRunner::new();
    runner.answer(SHOW, 0, "LoadState=loaded\nActiveState=inactive\n");
    let env = |_: &str| None;
    let sys = |runner| Sys {
        root: tmp.path(),
        owner: nix::unistd::geteuid().as_raw(),
        users: &users,
        runner,
        env: &env,
        now: time::OffsetDateTime::UNIX_EPOCH,
        uid: 0,
    };
    let got = read(&sys(&runner), "builder");
    assert_eq!(got.linger, Ok(false));
    assert_eq!(got.unit_name, "user@1002.service");
    assert_eq!(got.unit, Ok(state("loaded", "inactive")));
    assert_eq!(runner.calls(), [SHOW]);

    let dir = tmp.path().join("var/lib/systemd/linger");
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink("/nowhere", dir.join("builder")).unwrap();
    assert_eq!(read(&sys(&runner), "builder").linger, Ok(true));

    let mut runner = ScriptedRunner::new();
    runner.answer(SHOW, 1, "");
    assert!(read(&sys(&runner), "builder").unit.is_err());
    let mut runner = ScriptedRunner::new();
    runner.answer(SHOW, 0, "LoadState=loaded\n");
    assert!(read(&sys(&runner), "builder").unit.is_err());
    let mut runner = ScriptedRunner::new();
    runner.error(SHOW, "timed out");
    let got = read(&sys(&runner), "builder").unit;
    assert!(
        got.as_ref().is_err_and(|e| e.contains("timed out")),
        "{got:?}"
    );
    // No such user: the unit cannot be named, so it cannot be told.
    let got = read(&sys(&runner), "nobody-here");
    assert!(got.unit.is_err(), "{got:?}");

    // A linger folder that cannot be read: an error, not "no linger file".
    fs::remove_file(dir.join("builder")).unwrap();
    fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
    if fs::read_dir(&dir).is_err() {
        assert!(read(&sys(&runner), "builder").linger.is_err());
    }
    fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

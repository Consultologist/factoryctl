//! Several builds installed, one running at a time (0.4.0, #80): the shared listing of
//! `/etc/factoryctl/builds`, `load_with_others` (every other config read and kept apart, a config
//! that cannot be read or clashes refused by name), the other configs, `init` beside another
//! build's config, and the account rule across configs (E3).

mod common;

use common::FIXTURE;
use factoryctl::config::{
    BuildConfig, ConfigError, check_builds_apart, config_files, load_all, load_own,
    load_with_others, other_configs,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn write(dir: &Path, file: &str, text: &str) {
    fs::write(dir.join(file), text).unwrap();
}

/// What may sit beside `m39.toml` and what that makes of `load_with_others(dir, "m39")`:
/// `Ok(n)` for the config loaded with `n` others, `Err(needles)` for an error naming each, and
/// whether it is [`ConfigError::BuildsClash`] (another build's config) or the build's own.
#[test]
fn several_builds_rows() {
    struct Row {
        name: &'static str,
        files: &'static [(&'static str, &'static str)],
        want: Result<usize, (&'static [&'static str], bool)>,
    }
    const BAD: &str = "[build]\nnot_a_key = 1\n";
    let rows = [
        Row {
            name: "the one config",
            files: &[],
            want: Ok(0),
        },
        Row {
            name: "a .bak file and a README are not configs",
            files: &[
                ("m39.toml.bak", BAD),
                ("README", "notes"),
                ("par.toml~", BAD),
            ],
            want: Ok(0),
        },
        Row {
            name: "a second config, apart",
            files: &[("par.toml", "APART")],
            want: Ok(1),
        },
        Row {
            name: "a second config, clashing (the same accounts and folders)",
            files: &[("par.toml", "SAME")],
            want: Err((
                &[
                    "the configs m39.toml and par.toml clash",
                    "accounts.build.user of m39 is accounts.build.user of par",
                ],
                true,
            )),
        },
        Row {
            name: "a second, invalid config",
            files: &[("par.toml", BAD)],
            want: Err((
                &[
                    "par.toml",
                    "every build config in",
                    "is read, to keep the builds apart",
                ],
                true,
            )),
        },
        Row {
            name: "a hidden *.toml is refused, as load_all refuses it",
            files: &[(".par.toml", "APART")],
            want: Err((&[".par.toml", "not a valid build name"], true)),
        },
    ];
    let mut failures = Vec::new();
    for row in rows {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("builds");
        fs::create_dir(&dir).unwrap();
        let m39 = common::with_homes_under(FIXTURE, tmp.path());
        write(&dir, "m39.toml", &m39);
        for (file, text) in row.files {
            let text = match *text {
                "APART" => common::par_text(tmp.path()),
                "SAME" => m39.clone(),
                t => t.to_string(),
            };
            write(&dir, file, &text);
        }
        let got = load_with_others(&dir, "m39");
        match (&got, &row.want) {
            (Ok((cfg, others)), Ok(n)) if cfg.name == "m39" && others.len() == *n => {}
            (Err(e), Err((needles, clash)))
                if needles.iter().all(|n| e.to_string().contains(n))
                    && matches!(e, ConfigError::BuildsClash { .. }) == *clash => {}
            _ => failures.push(format!("{}: got {got:?}", row.name)),
        }
        // `load_all` counts the same files: it loads exactly when the listing does.
        if let Ok(n) = row.want {
            assert_eq!(
                config_files(&dir).map(|l| l.len()).ok(),
                Some(n + 1),
                "{}",
                row.name
            );
            assert_eq!(load_all(&dir).unwrap().len(), n + 1, "{}", row.name);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Two configs apart: either build loads, with the other as its only other.
#[test]
fn either_of_two_builds_apart_loads() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "m39.toml",
        &common::with_homes_under(FIXTURE, tmp.path()),
    );
    write(tmp.path(), "par.toml", &common::par_text(tmp.path()));
    for (build, other) in [("m39", "par"), ("par", "m39")] {
        let (cfg, others) = load_with_others(tmp.path(), build).unwrap();
        assert_eq!(cfg.name, build);
        assert_eq!(
            others.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
            vec![other]
        );
    }
}

#[test]
fn a_second_config_that_cannot_be_read_is_refused_by_name() {
    if nix::unistd::getuid().is_root() {
        return; // root reads any file
    }
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "m39.toml",
        &common::with_homes_under(FIXTURE, tmp.path()),
    );
    write(tmp.path(), "par.toml", &common::par_text(tmp.path()));
    fs::set_permissions(
        tmp.path().join("par.toml"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let e = load_with_others(tmp.path(), "m39").unwrap_err();
    assert!(matches!(e, ConfigError::BuildsClash { .. }), "{e:?}");
    let s = e.to_string();
    assert!(s.contains("cannot read") && s.contains("par.toml"), "{s}");
    // The guard's read is not affected (choice 2).
    assert_eq!(load_own(tmp.path(), "m39").unwrap().name, "m39");
}

#[test]
fn the_build_s_own_config_is_its_own_error() {
    let tmp = tempfile::tempdir().unwrap();
    write(tmp.path(), "par.toml", &common::par_text(tmp.path()));
    let e = load_with_others(tmp.path(), "m39").unwrap_err();
    assert!(!matches!(e, ConfigError::BuildsClash { .. }), "{e:?}");
    assert!(e.to_string().contains("m39.toml"), "{e}");
}

#[test]
fn no_config_and_a_bad_name_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    assert!(load_with_others(dir.path(), "m39").is_err());
    write(dir.path(), "m39.toml", FIXTURE);
    assert!(matches!(
        load_with_others(dir.path(), "../m39"),
        Err(ConfigError::BadName { .. })
    ));
    assert!(load_with_others(&dir.path().join("absent"), "m39").is_err());
}

#[test]
fn other_configs_names_every_config_but_the_build_s() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        other_configs(dir.path(), "m39").unwrap(),
        Vec::<std::path::PathBuf>::new()
    );
    write(dir.path(), "m39.toml", FIXTURE);
    write(dir.path(), "README", "x");
    assert_eq!(
        other_configs(dir.path(), "m39").unwrap(),
        Vec::<std::path::PathBuf>::new()
    );
    write(dir.path(), "par.toml", "not even toml [");
    let others = other_configs(dir.path(), "m39").unwrap();
    assert_eq!(others.len(), 1);
    assert!(others[0].ends_with("par.toml"), "{others:?}");
    // A missing folder holds no other config.
    assert_eq!(
        other_configs(&dir.path().join("absent"), "m39").unwrap(),
        Vec::<std::path::PathBuf>::new()
    );
}

/// The builds kept apart (0.4.0, choice 8, #85): each clash refused, naming both configs and
/// what they share by its keys, never a user name; builds apart in every way accepted; the user
/// id and group clashes only seen with the accounts to look them up.
#[test]
fn builds_apart_across_configs() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = common::fixture_build(tmp.path());
    let users = || {
        let mut u = common::healthy_users();
        common::add_par_users(&mut u);
        u
    };
    let apart = common::par_from(&common::par_text(tmp.path()));
    assert_eq!(check_builds_apart(&m39, &[], Some(&users())), Ok(()));
    assert_eq!(
        check_builds_apart(&m39, std::slice::from_ref(&apart), Some(&users())),
        Ok(())
    );
    assert_eq!(
        check_builds_apart(&m39, std::slice::from_ref(&apart), None),
        Ok(())
    );
    // Its own config among the others is not another build.
    assert_eq!(
        check_builds_apart(&m39, &[m39.clone(), apart], None),
        Ok(())
    );
    let mut failures = Vec::new();
    for (name, text, edit, words) in common::clashes(tmp.path()) {
        let par = common::par_from(&text);
        let mut u = users();
        edit(&mut u);
        match check_builds_apart(&m39, std::slice::from_ref(&par), Some(&u)) {
            Ok(()) => failures.push(format!("{name}: accepted")),
            Err(e) => {
                let named = e.contains("m39.toml") && e.contains("par.toml");
                let quiet = !e.contains("builder") && !e.contains("driver2");
                if !(named && quiet && words.iter().all(|w| e.contains(w))) {
                    failures.push(format!("{name}: {e}"));
                }
            }
        }
        // Without the accounts, only what the names show.
        let by_lookup = name.contains("user id")
            || name.contains("group")
            || name.contains("factoryctl-drivers");
        if check_builds_apart(&m39, &[par], None).is_ok() != by_lookup {
            failures.push(format!(
                "{name}: without the accounts, refused = {}",
                !by_lookup
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Each folder alone: the checkout, the worktrees folder, a content checkout and a bind, each
/// inside the other build's; and a repository named in other letters is the same one.
#[test]
fn builds_apart_each_folder_and_letter_case() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = common::fixture_build(tmp.path());
    let apart = common::par_from(&common::par_text(tmp.path()));
    let inside = |p: &Path| p.join("inner");
    let rows: Vec<(&str, BuildConfig, &str)> = vec![
        (
            "the checkout",
            BuildConfig {
                checkout: inside(&m39.checkout),
                ..apart.clone()
            },
            "build.checkout of m39 overlaps build.checkout of par",
        ),
        (
            "the worktrees folder",
            BuildConfig {
                worktrees: inside(&m39.worktrees),
                ..apart.clone()
            },
            "build.worktrees of m39 overlaps build.worktrees of par",
        ),
        (
            "a content checkout",
            {
                let mut c = apart.clone();
                c.content_repositories[0].1 = m39.content_repositories[0].1.clone();
                c
            },
            "content_repositories.\"Consultologist/consultologist-agents\".checkout of m39 \
             overlaps content_repositories.\"Consultologist/par-agents\".checkout of par",
        ),
        (
            "a bind",
            {
                let mut c = apart.clone();
                c.home.binds.push(m39.home.binds[0].clone());
                c
            },
            "home.binds entry 1 of m39 overlaps home.binds entry 2 of par",
        ),
        (
            "the repository in other letters",
            BuildConfig {
                repository: m39.repository.to_uppercase(),
                ..apart.clone()
            },
            "build.repository of m39 is build.repository of par",
        ),
    ];
    for (name, par, want) in rows {
        let e = check_builds_apart(&m39, &[par], None).unwrap_err();
        assert!(e.contains(want), "{name}: {e}");
    }
}

// ---- init: beside another build's config (0.4.0, #80) ----

use factoryctl::init::install::{Confirm, Target};

/// A base with `m39.toml` (when `own`) and `par.toml` installed.
fn base_with_par(own: bool) -> tempfile::TempDir {
    let base = tempfile::tempdir().unwrap();
    let builds = base.path().join("etc/factoryctl/builds");
    fs::create_dir_all(&builds).unwrap();
    if own {
        write(&builds, "m39.toml", FIXTURE);
    }
    write(&builds, "par.toml", "not even a valid config [");
    base
}

/// Each `init` command for `m39` refuses while another build's config that cannot be read is
/// installed, naming the file and what to do, and writes nothing.
#[test]
fn init_refuses_beside_a_config_that_cannot_be_read() {
    let uid = nix::unistd::getuid().as_raw();
    type Cmd = fn(&Target, &Path) -> Result<(), String>;
    let rows: [(&str, bool, Cmd); 7] = [
        ("init config file, no own config", false, |t, dir| {
            let file = dir.join("m39-new.toml");
            fs::write(&file, FIXTURE).unwrap();
            factoryctl::init::config_file(
                t,
                "m39",
                &file,
                &mut Confirm::NoTerminal,
                &mut Vec::new(),
            )
            .map(|_| ())
        }),
        ("init config file, replacing its own", true, |t, dir| {
            let file = dir.join("m39-new.toml");
            fs::write(&file, FIXTURE).unwrap();
            factoryctl::init::config_file(
                t,
                "m39",
                &file,
                &mut Confirm::NoTerminal,
                &mut Vec::new(),
            )
            .map(|_| ())
        }),
        ("init config ask", false, |t, _| {
            // No answer is read: the refusal comes before the first question.
            let mut input: &[u8] = b"";
            let mut out = Vec::new();
            let r = factoryctl::init::config_ask(t, "m39", &mut input, &mut out).map(|_| ());
            assert!(out.is_empty(), "asked: {}", String::from_utf8_lossy(&out));
            r
        }),
        ("init settings", true, |t, _| {
            factoryctl::init::settings::init_settings(
                t,
                "m39",
                &mut Confirm::NoTerminal,
                &mut Vec::new(),
            )
        }),
        ("init units", true, |t, _| {
            factoryctl::init::units::init_units_installed(
                t,
                &common::healthy_users(),
                "m39",
                // Refused before anything is run: nothing is scripted.
                &common::ScriptedRunner::new(),
                &mut Confirm::NoTerminal,
                &mut Vec::new(),
            )
        }),
        ("init credentials", true, |t, _| {
            factoryctl::init::init_credentials_installed(
                t,
                "m39",
                &common::healthy_users(),
                &mut Confirm::NoTerminal,
                &mut Vec::new(),
            )
        }),
        ("init accounts", true, |t, _| {
            // Refused before any account is read or changed.
            factoryctl::init::init_accounts_installed(
                t,
                "m39",
                &mut Confirm::NoTerminal,
                &mut Vec::new(),
            )
        }),
    ];
    let mut failures = Vec::new();
    for (name, own, cmd) in rows {
        let base = base_with_par(own);
        let scratch = tempfile::tempdir().unwrap();
        let t = Target {
            base: base.path(),
            owner: uid,
        };
        let before = listing(base.path());
        match cmd(&t, scratch.path()) {
            Ok(()) => failures.push(format!("{name}: not refused")),
            Err(e) => {
                let needles = [
                    "par.toml",
                    "is read, to keep the builds apart",
                    "move it out of",
                ];
                if !needles.iter().all(|n| e.contains(n)) {
                    failures.push(format!("{name}: {e}"));
                }
            }
        }
        if listing(base.path()) != before {
            failures.push(format!("{name}: wrote under the base"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `init config file` installs a build beside another build's config apart from it, and
/// refuses one that clashes with it, in the words `run`, the root step and `doctor` use, writing
/// nothing; `init settings` of either build is not refused for the other's config.
#[test]
fn init_beside_another_build_apart_or_clashing() {
    let uid = nix::unistd::getuid().as_raw();
    let base = tempfile::tempdir().unwrap();
    let builds = base.path().join("etc/factoryctl/builds");
    fs::create_dir_all(&builds).unwrap();
    for d in ["", "etc", "etc/factoryctl", "etc/factoryctl/builds"] {
        fs::set_permissions(base.path().join(d), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let scratch = tempfile::tempdir().unwrap();
    let m39 = common::with_homes_under(FIXTURE, scratch.path());
    write(&builds, "par.toml", &common::par_text(scratch.path()));
    let t = Target {
        base: base.path(),
        owner: uid,
    };
    // Clashing: the same accounts as par's.
    let clash = scratch.path().join("clash.toml");
    fs::write(
        &clash,
        common::par_text(scratch.path()).replace("Consultologist/par\"", "Consultologist/other\""),
    )
    .unwrap();
    let before = listing(base.path());
    let e =
        factoryctl::init::config_file(&t, "m39", &clash, &mut Confirm::NoTerminal, &mut Vec::new())
            .unwrap_err();
    assert!(
        e.contains("the configs m39.toml and par.toml clash")
            && e.contains("accounts.build.user of m39 is accounts.build.user of par")
            && e.contains("Nothing was installed."),
        "{e}"
    );
    assert_eq!(listing(base.path()), before);
    // Apart: installed.
    let file = scratch.path().join("m39-new.toml");
    fs::write(&file, &m39).unwrap();
    factoryctl::init::config_file(&t, "m39", &file, &mut Confirm::NoTerminal, &mut Vec::new())
        .unwrap();
    assert_eq!(fs::read_to_string(builds.join("m39.toml")).unwrap(), m39);
    for build in ["m39", "par"] {
        if let Err(e) = factoryctl::init::settings::init_settings(
            &t,
            build,
            &mut Confirm::NoTerminal,
            &mut Vec::new(),
        ) {
            assert!(
                !e.contains("clash") && !e.contains("to keep the builds apart"),
                "{build}: {e}"
            );
        }
    }
}

/// Every path under `root`, sorted, with its size.
fn listing(root: &Path) -> Vec<(String, u64)> {
    let mut all = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            let m = fs::symlink_metadata(&p).unwrap();
            all.push((p.display().to_string(), m.len()));
            if m.is_dir() {
                stack.push(p);
            }
        }
    }
    all.sort();
    all
}

/// `load_own` (the guard's read, 0.4.0 choice 2): the named build's config file alone. Nothing
/// else in the folder is listed or opened: another config, bad, unreadable, never ending (a
/// FIFO) or with a name that is not a build name, changes nothing.
#[test]
fn load_own_reads_the_build_s_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39.toml", FIXTURE);
    write(dir.path(), "bad.toml", "[build]\nnot_a_key = 1\n");
    write(dir.path(), "a;b.toml", "x");
    write(dir.path(), "par.toml", FIXTURE);
    fs::set_permissions(
        dir.path().join("par.toml"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    nix::unistd::mkfifo(&dir.path().join("fifo.toml"), nix::sys::stat::Mode::S_IRWXU).unwrap();
    let cfg = load_own(dir.path(), "m39").unwrap();
    assert_eq!(cfg.name, "m39");
    // Its own file missing, unreadable or bad is an error naming it.
    let e = load_own(dir.path(), "zed").unwrap_err().to_string();
    assert!(e.contains("zed.toml"), "{e}");
    let e = load_own(dir.path(), "bad").unwrap_err().to_string();
    assert!(e.contains("bad.toml"), "{e}");
    assert!(matches!(
        load_own(dir.path(), "../m39"),
        Err(ConfigError::BadName { .. })
    ));
    assert!(matches!(
        load_own(dir.path(), "a;b"),
        Err(ConfigError::BadName { .. })
    ));
}

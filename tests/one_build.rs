//! One build per server in this release (decision 2, 2026-12-01): the shared listing of
//! `/etc/factoryctl/builds`, `load_only`, the other configs `init` refuses, and the account rule
//! across configs (E3).

mod common;

use common::FIXTURE;
use factoryctl::config::{
    BuildConfig, ConfigError, check_builds_apart, config_files, load_all, load_only, load_own,
    other_configs,
};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn write(dir: &Path, file: &str, text: &str) {
    fs::write(dir.join(file), text).unwrap();
}

/// What may sit beside `m39.toml` and what that makes of `load_only(dir, "m39")`: `None` for
/// the config loaded as now, `Some(needles)` for an error naming each.
#[test]
fn one_build_rows() {
    struct Row {
        name: &'static str,
        files: &'static [(&'static str, &'static str)],
        want: Option<&'static [&'static str]>,
    }
    const BAD: &str = "[build]\nnot_a_key = 1\n";
    let rows = [
        Row {
            name: "the one config",
            files: &[],
            want: None,
        },
        Row {
            name: "a .bak file and a README are not configs",
            files: &[
                ("m39.toml.bak", BAD),
                ("README", "notes"),
                ("par.toml~", BAD),
            ],
            want: None,
        },
        Row {
            name: "a second valid config",
            files: &[("par.toml", "VALID")],
            want: Some(&[
                "several build configs",
                "m39.toml",
                "par.toml",
                "one build per server in this release",
                "move the others out of",
            ]),
        },
        Row {
            name: "a second, invalid config",
            files: &[("par.toml", BAD)],
            want: Some(&["several build configs", "m39.toml", "par.toml"]),
        },
        Row {
            name: "a hidden *.toml is refused, as load_all refuses it",
            files: &[(".par.toml", "VALID")],
            want: Some(&[".par.toml", "not a valid build name"]),
        },
    ];
    let mut failures = Vec::new();
    for row in rows {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "m39.toml", FIXTURE);
        for (file, text) in row.files {
            let text = if *text == "VALID" { FIXTURE } else { text };
            write(dir.path(), file, text);
        }
        let got = load_only(dir.path(), "m39");
        match (&got, row.want) {
            (Ok(cfg), None) if cfg.name == "m39" => {}
            (Err(e), Some(needles)) if needles.iter().all(|n| e.to_string().contains(n)) => {}
            _ => failures.push(format!("{}: got {got:?}", row.name)),
        }
        // `load_all` counts the same files: it fails or loads exactly when the listing does.
        let listed = config_files(dir.path());
        if row.want.is_none() {
            assert_eq!(
                listed.as_ref().map(|l| l.len()).ok(),
                Some(1),
                "{}",
                row.name
            );
            assert_eq!(load_all(dir.path()).unwrap().len(), 1, "{}", row.name);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_second_config_that_cannot_be_read_still_counts() {
    if nix::unistd::getuid().is_root() {
        return; // root reads any file
    }
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39.toml", FIXTURE);
    write(dir.path(), "par.toml", FIXTURE);
    fs::set_permissions(
        dir.path().join("par.toml"),
        fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let e = load_only(dir.path(), "m39").unwrap_err().to_string();
    assert!(e.contains("par.toml") && e.contains("m39.toml"), "{e}");
}

#[test]
fn the_one_config_must_be_the_build_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "par.toml", FIXTURE);
    let e = load_only(dir.path(), "m39").unwrap_err();
    let s = e.to_string();
    assert!(s.contains("par.toml") && s.contains("m39"), "{s}");
    assert!(s.contains("one build per server in this release"), "{s}");
}

#[test]
fn no_config_and_a_bad_name_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        load_only(dir.path(), "m39"),
        Err(ConfigError::NoBuilds { .. })
    ));
    write(dir.path(), "m39.toml", FIXTURE);
    assert!(matches!(
        load_only(dir.path(), "../m39"),
        Err(ConfigError::BadName { .. })
    ));
    assert!(load_only(&dir.path().join("absent"), "m39").is_err());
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

// ---- init: refused beside another build's config (R4-4) ----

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

/// Each `init` command for `m39` refuses while another build's config is installed, naming the
/// files and what to do, and writes nothing.
#[test]
fn init_refuses_beside_another_build() {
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
                    "m39",
                    "one build per server in this release: move the others out of",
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

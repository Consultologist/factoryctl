mod common;

use common::{FIXTURE, FakeUsers, ScriptedRunner, healthy_users};
use factoryctl::init::install::{Confirm, Target};
use factoryctl::init::units::{init_units, init_units_installed};
use factoryctl::units::{render_service, render_socket};
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

struct Env {
    tmp: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        Env {
            tmp: tempfile::tempdir().unwrap(),
        }
    }
    fn base(&self) -> PathBuf {
        let b = self.tmp.path().join("root");
        fs::create_dir_all(&b).unwrap();
        b
    }
    /// Install the fixture config under `base`, as `init config file` would have.
    fn with_config(&self, base: &Path) {
        let d = base.join("etc/factoryctl/builds");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("m39.toml"), FIXTURE).unwrap();
        for f in [base.join("etc"), base.join("etc/factoryctl"), d] {
            fs::set_permissions(f, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

fn socket(base: &Path) -> PathBuf {
    base.join("etc/systemd/system/factoryctl-session-m39.socket")
}
fn service(base: &Path) -> PathBuf {
    base.join("etc/systemd/system/factoryctl-session-m39@.service")
}

const RELOAD: &str = "/usr/bin/systemctl daemon-reload";
const RELOADED: &str = "Reloaded systemd (systemctl daemon-reload).";

/// A runner whose `daemon-reload` succeeds.
fn systemd() -> ScriptedRunner {
    let mut r = ScriptedRunner::new();
    r.answer(RELOAD, 0, "");
    r
}

fn run(
    _env: &Env,
    base: &Path,
    users: &FakeUsers,
    answers: Option<&str>,
) -> (Result<(), String>, String) {
    run_with(&systemd(), base, users, answers)
}

fn run_with(
    runner: &ScriptedRunner,
    base: &Path,
    users: &FakeUsers,
    answers: Option<&str>,
) -> (Result<(), String>, String) {
    let t = Target { base, owner: uid() };
    let mut out = Vec::new();
    let r = match answers {
        Some(a) => {
            let mut cur = Cursor::new(a.as_bytes().to_vec());
            init_units_installed(
                &t,
                users,
                "m39",
                runner,
                &mut Confirm::Ask(&mut cur),
                &mut out,
            )
        }
        None => init_units_installed(&t, users, "m39", runner, &mut Confirm::NoTerminal, &mut out),
    };
    (r, String::from_utf8(out).unwrap())
}

fn wants(env: &Env, users: &FakeUsers) -> (String, String) {
    let cfg =
        factoryctl::config::load_build(&env.base().join("etc/factoryctl/builds"), "m39").unwrap();
    let b = factoryctl::doctor::sys::Users::user(users, &cfg.build_user).unwrap();
    (
        render_socket(&cfg).unwrap(),
        render_service(&cfg, &b.home, b.uid, b.gid, &cfg.home.credentials).unwrap(),
    )
}

#[test]
fn both_written_and_equal_to_doctors_rendering() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let users = healthy_users();
    let (r, out) = run(&env, &base, &users, None);
    r.unwrap();
    let (sock, svc) = wants(&env, &users);
    assert_eq!(fs::read_to_string(socket(&base)).unwrap(), sock);
    assert_eq!(fs::read_to_string(service(&base)).unwrap(), svc);
    for p in [socket(&base), service(&base)] {
        let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o644);
    }
    assert!(
        out.contains("Next: sudo systemctl enable --now factoryctl-session-m39.socket"),
        "{out}"
    );
}

#[test]
fn credentials_come_from_the_config() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    run(&env, &base, &healthy_users(), None).0.unwrap();
    let svc = fs::read_to_string(service(&base)).unwrap();
    let ids: Vec<&str> = svc
        .lines()
        .filter_map(|l| l.strip_prefix("LoadCredential="))
        .map(|l| l.split(':').next().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "claude-token",
            "gh-token",
            "signing-key",
            "ssh-blazor",
            "ssh-agents",
            "ssh-package-format",
            "ssh-provenance"
        ]
    );
}

/// The unit rendered from the converted (format 3) fixture loads the same credentials as the one
/// rendered from the format 2 fixture's `[home] credentials`, as a set (the order is now the
/// repositories').
#[test]
fn init_units_unchanged() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    run(&env, &base, &healthy_users(), None).0.unwrap();
    let svc = fs::read_to_string(service(&base)).unwrap();
    let mut got: Vec<&str> = svc
        .lines()
        .filter(|l| l.starts_with("LoadCredential="))
        .collect();
    got.sort();
    // The format 2 fixture's list, with each id's path under the build's credentials folder.
    let mut before: Vec<String> = [
        "claude-token",
        "gh-token",
        "signing-key",
        "ssh-blazor",
        "ssh-package-format",
        "ssh-agents",
        "ssh-provenance",
    ]
    .iter()
    .map(|id| {
        svc.lines()
            .find(|l| l.starts_with(&format!("LoadCredential={id}:")))
            .map(str::to_string)
            .unwrap_or_else(|| format!("missing {id}"))
    })
    .collect();
    before.sort();
    assert_eq!(got, before);
}

#[test]
fn unchanged_when_identical() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let users = healthy_users();
    run(&env, &base, &users, None).0.unwrap();
    let (r, out) = run(&env, &base, &users, None);
    r.unwrap();
    assert_eq!(out.matches("is unchanged.").count(), 2, "{out}");
    assert!(!out.contains("Next:"), "{out}");
}

#[test]
fn changed_service_needs_terminal() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let users = healthy_users();
    run(&env, &base, &users, None).0.unwrap();
    let old = fs::read_to_string(service(&base))
        .unwrap()
        .replace("LoadCredential=ssh-blazor:", "LoadCredential=ssh-old:");
    fs::write(service(&base), &old).unwrap();
    let (r, _) = run(&env, &base, &users, None);
    let e = r.unwrap_err();
    assert!(e.contains("no terminal"), "{e}");
    assert_eq!(fs::read_to_string(service(&base)).unwrap(), old);
    let (r, out) = run(&env, &base, &users, Some("y\n"));
    r.unwrap();
    assert!(out.contains("-LoadCredential=ssh-old:"), "{out}");
    assert!(out.contains("+LoadCredential=ssh-blazor:"), "{out}");
}

#[test]
fn one_declined_one_written() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let (r, out) = run(&env, &base, &healthy_users(), Some("y\nn\n"));
    let e = r.unwrap_err();
    assert!(
        e.contains("factoryctl-session-m39@.service was not written"),
        "{e}"
    );
    assert!(
        e.contains("factoryctl-session-m39.socket was written"),
        "{e}"
    );
    assert!(socket(&base).exists());
    assert!(!service(&base).exists());
    assert!(out.contains("Next:"), "{out}");
}

const SOCKET_NAME: &str = "factoryctl-session-m39.socket";
const SERVICE_NAME: &str = "factoryctl-session-m39@.service";

/// Install both, then change one of them on disk, so a rerun without a terminal refuses it.
fn installed_then_changed(env: &Env, base: &Path, file: &Path) -> String {
    env.with_config(base);
    run(env, base, &healthy_users(), None).0.unwrap();
    let old = format!("{}# old\n", fs::read_to_string(file).unwrap());
    fs::write(file, &old).unwrap();
    old
}

#[test]
fn socket_written_then_service_refused_names_both_and_prints_next() {
    let env = Env::new();
    let base = env.base();
    let old = installed_then_changed(&env, &base, &service(&base));
    fs::remove_file(socket(&base)).unwrap();
    let (r, out) = run(&env, &base, &healthy_users(), None);
    let e = r.unwrap_err();
    assert!(
        e.contains(&format!("{SERVICE_NAME} was not written")),
        "{e}"
    );
    assert!(e.contains(&format!("{SOCKET_NAME} was written")), "{e}");
    assert!(!e.contains("Nothing was written"), "{e}");
    assert!(socket(&base).exists());
    assert_eq!(fs::read_to_string(service(&base)).unwrap(), old);
    assert!(out.contains("Next: sudo systemctl enable --now"), "{out}");
}

#[test]
fn service_written_after_socket_refused_names_both_and_prints_next() {
    let env = Env::new();
    let base = env.base();
    let old = installed_then_changed(&env, &base, &socket(&base));
    fs::remove_file(service(&base)).unwrap();
    let (r, out) = run(&env, &base, &healthy_users(), None);
    let e = r.unwrap_err();
    assert!(e.contains(&format!("{SOCKET_NAME} was not written")), "{e}");
    assert!(e.contains(&format!("{SERVICE_NAME} was written")), "{e}");
    assert!(service(&base).exists());
    assert_eq!(fs::read_to_string(socket(&base)).unwrap(), old);
    assert!(out.contains("Next: sudo systemctl enable --now"), "{out}");
}

#[test]
fn both_declined_names_both_and_prints_no_next() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let (r, out) = run(&env, &base, &healthy_users(), Some("n\nn\n"));
    let e = r.unwrap_err();
    assert!(e.contains(&format!("{SOCKET_NAME} was not written")), "{e}");
    assert!(
        e.contains(&format!("{SERVICE_NAME} was not written")),
        "{e}"
    );
    assert!(!e.contains("was written"), "{e}");
    assert!(!out.contains("Next:"), "{out}");
}

#[test]
fn missing_build_user_refused() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let users = FakeUsers {
        users: vec![],
        groups: vec![],
    };
    let (r, _) = run(&env, &base, &users, None);
    let e = r.unwrap_err();
    assert!(e.contains("accounts.build.user"), "{e}");
    assert!(!socket(&base).exists());
    assert!(!service(&base).exists());
}

#[test]
fn no_config_refused() {
    let env = Env::new();
    let base = env.base();
    let (r, _) = run(&env, &base, &healthy_users(), None);
    let e = r.unwrap_err();
    assert!(
        e.contains("sudo factoryctl init config file|ask m39"),
        "{e}"
    );
    assert!(!socket(&base).exists());
}

#[test]
fn init_units_takes_a_loaded_config() {
    let env = Env::new();
    let base = env.base();
    let cfg = common::fixture_build_declared(env.tmp.path());
    let t = Target {
        base: &base,
        owner: uid(),
    };
    let mut out = Vec::new();
    init_units(
        &t,
        "m39",
        &cfg,
        &healthy_users(),
        &systemd(),
        &mut Confirm::NoTerminal,
        &mut out,
    )
    .unwrap();
    assert!(socket(&base).exists());
}

/// Several builds installed (0.4.0, #80): with a second config that clashes with the first,
/// `init units` refuses either build, naming both configs, and writes nothing. With the second
/// apart, both stay installed and each run names its own socket in one `Next:` line, and each
/// build's units are its own.
#[test]
fn two_builds_give_two_next_lines() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let builds = base.join("etc/factoryctl/builds");
    fs::write(builds.join("m40.toml"), FIXTURE).unwrap();
    let mut users = healthy_users();
    common::add_par_users(&mut users);
    let t = Target {
        base: &base,
        owner: uid(),
    };
    for build in ["m39", "m40"] {
        let e = init_units_installed(
            &t,
            &users,
            build,
            &systemd(),
            &mut Confirm::NoTerminal,
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(
            e.contains("the configs") && e.contains("m39.toml") && e.contains("m40.toml"),
            "{build}: {e}"
        );
        assert!(e.contains("clash"), "{build}: {e}");
    }
    assert!(!base.join("etc/systemd/system").exists());
    fs::write(
        builds.join("m40.toml"),
        common::par_text_beside(FIXTURE, Path::new("/home")),
    )
    .unwrap();
    let mut all = String::new();
    for build in ["m39", "m40"] {
        let mut out = Vec::new();
        init_units_installed(
            &t,
            &users,
            build,
            &systemd(),
            &mut Confirm::NoTerminal,
            &mut out,
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        let next: Vec<&str> = out.lines().filter(|l| l.starts_with("Next:")).collect();
        assert_eq!(next.len(), 1, "{build}: {out}");
        assert!(
            next[0].ends_with(&format!("enable --now factoryctl-session-{build}.socket")),
            "{build}: {out}"
        );
        all.push_str(&out);
    }
    assert_eq!(all.lines().filter(|l| l.starts_with("Next:")).count(), 2);
    for f in [
        "factoryctl-session-m39.socket",
        "factoryctl-session-m39@.service",
        "factoryctl-session-m40.socket",
        "factoryctl-session-m40@.service",
    ] {
        assert!(base.join("etc/systemd/system").join(f).is_file(), "{f}");
    }
}

// ---- systemd reloaded after a unit is written (0.5.0, #145) ----

#[test]
fn reloads_after_writing() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let runner = systemd();
    let (r, out) = run_with(&runner, &base, &healthy_users(), None);
    r.unwrap();
    assert_eq!(runner.calls(), [RELOAD]);
    assert!(
        out.contains(&format!(
            "{RELOADED}\nNext: sudo systemctl enable --now {SOCKET_NAME}\n"
        )),
        "{out}"
    );
    assert!(!out.contains("sudo systemctl daemon-reload"), "{out}");
}

#[test]
fn no_reload_when_unchanged() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    run(&env, &base, &healthy_users(), None).0.unwrap();
    let runner = systemd();
    let (r, out) = run_with(&runner, &base, &healthy_users(), None);
    r.unwrap();
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
    assert!(!out.contains("Next:"), "{out}");
    assert!(!out.contains(RELOADED), "{out}");
}

#[test]
fn no_reload_when_declined() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let runner = systemd();
    let (r, out) = run_with(&runner, &base, &healthy_users(), Some("n\nn\n"));
    let e = r.unwrap_err();
    assert_eq!(
        e,
        format!("{SOCKET_NAME} was not written. {SERVICE_NAME} was not written.")
    );
    assert!(runner.calls().is_empty(), "{:?}", runner.calls());
    assert!(!out.contains(RELOADED), "{out}");
}

#[test]
fn reload_after_one_written_one_declined() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let runner = systemd();
    let (r, out) = run_with(&runner, &base, &healthy_users(), Some("y\nn\n"));
    let e = r.unwrap_err();
    assert!(
        e.contains(&format!("{SERVICE_NAME} was not written")),
        "{e}"
    );
    assert_eq!(runner.calls(), [RELOAD]);
    assert!(out.contains(RELOADED), "{out}");
}

#[test]
fn reload_failure_reported() {
    let failed = [
        (
            Ok((Some(1), "boom\n")),
            "systemctl daemon-reload failed: boom;",
        ),
        (
            Ok((Some(1), "")),
            "systemctl daemon-reload failed: it exited 1;",
        ),
        (
            Ok((None, "")),
            "systemctl daemon-reload failed: it was killed;",
        ),
        (
            Err("cannot start"),
            "systemctl daemon-reload failed: cannot start;",
        ),
    ];
    for (answer, want) in failed {
        let env = Env::new();
        let base = env.base();
        env.with_config(&base);
        let mut runner = ScriptedRunner::new();
        match answer {
            Ok((code, stderr)) => runner.ran(RELOAD, code, stderr),
            Err(e) => runner.error(RELOAD, e),
        }
        let (r, out) = run_with(&runner, &base, &healthy_users(), None);
        let e = r.unwrap_err();
        assert!(e.contains(want), "{e}");
        assert!(
            e.ends_with("the unit files are written, so run it yourself."),
            "{e}"
        );
        assert!(socket(&base).exists() && service(&base).exists());
        assert!(!out.contains(RELOADED), "{out}");
        assert!(out.contains("Next: sudo systemctl enable --now"), "{out}");
    }
}

/// A unit not written and a failed reload: the one error names both.
#[test]
fn reload_failure_keeps_the_declined_unit() {
    let env = Env::new();
    let base = env.base();
    env.with_config(&base);
    let mut runner = ScriptedRunner::new();
    runner.ran(RELOAD, Some(1), "boom");
    let (r, _) = run_with(&runner, &base, &healthy_users(), Some("y\nn\n"));
    let e = r.unwrap_err();
    assert!(
        e.contains(&format!("{SERVICE_NAME} was not written")),
        "{e}"
    );
    assert!(e.contains("boom"), "{e}");
}

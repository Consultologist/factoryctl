//! `doctor`'s share of `run`'s checks: the read-only ones, named, with no lock, no session
//! socket and nothing written. The fakes are those of `tests/preflight.rs`.

mod common;

use std::io;
use std::path::{Path, PathBuf};

use factoryctl::commands::{ColorChoice, Style};
use factoryctl::config::{BuildConfig, Effort};
use factoryctl::doctor::report::Report;
use factoryctl::doctor::run_rows;
use factoryctl::driver::{
    ConfigMeta, Named, Preflight, ProcessProbe, READ_ONLY_CHECKS, Tamper, read_only_checks,
};
use factoryctl::github::Method;
use factoryctl::github::fake::FakeGh;
use factoryctl::session::{Interrupt, SessionRun, SessionStarter, StartError};
use factoryctl::state::{RunLock, StatePaths, StopMode, write_stop};
use factoryctl::tamper::{Checked, TamperFailure, Worktree};
use serde_json::{Value, json};

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const DRIVER_UID: u32 = 1001;

// ---- fakes ----

struct FakeMeta {
    current: u32,
}

impl ConfigMeta for FakeMeta {
    fn owner_and_mode(&self, path: &Path) -> io::Result<(u32, u32)> {
        if path.extension().is_some_and(|e| e == "toml") {
            Ok((0, 0o100644))
        } else {
            Ok((0, 0o040755))
        }
    }
    fn is_symlink(&self, _path: &Path) -> io::Result<bool> {
        Ok(false)
    }
    fn uid_of(&self, user: &str) -> Option<u32> {
        (user == "driver").then_some(DRIVER_UID)
    }
    fn home_of(&self, user: &str) -> Option<PathBuf> {
        common::fixture_home_of(user)
    }
    fn current_uid(&self) -> u32 {
        self.current
    }
}

const GOOD_META: FakeMeta = FakeMeta {
    current: DRIVER_UID,
};

/// A session socket that must never be reached.
struct PanickingStarter;

impl SessionStarter for PanickingStarter {
    fn session(
        &self,
        _: &str,
        _: &str,
        _: &factoryctl::session::Body,
        _: &Path,
        _: &dyn Fn() -> Option<Interrupt>,
        _now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        panic!("read_only_checks started a session");
    }
    fn doctor(&self, _: &str) -> Result<(Vec<String>, i32), String> {
        panic!("read_only_checks connected to the session socket");
    }
}

struct NoProcesses;

impl ProcessProbe for NoProcesses {
    fn build_user_processes(&self, _: &str) -> Result<Vec<u32>, String> {
        Ok(vec![])
    }
    fn claude_version(&self, _program: &std::path::Path) -> Result<Option<String>, String> {
        Ok(Some(
            factoryctl::claude_version::newest().version.to_string(),
        ))
    }
    fn user_manager(&self, _: &str) -> factoryctl::user_manager::Facts {
        common::no_user_manager()
    }
}

/// No process, and the build user's lingering and user manager as given.
struct Manager(factoryctl::user_manager::Facts);

impl ProcessProbe for Manager {
    fn build_user_processes(&self, _: &str) -> Result<Vec<u32>, String> {
        Ok(vec![])
    }
    fn claude_version(&self, _program: &std::path::Path) -> Result<Option<String>, String> {
        NoProcesses.claude_version(_program)
    }
    fn user_manager(&self, user: &str) -> factoryctl::user_manager::Facts {
        assert_eq!(user, "builder");
        self.0.clone()
    }
}

struct Untampered;

impl Tamper for Untampered {
    fn check(&self) -> Result<Checked, TamperFailure> {
        Ok(Checked::Current { links: vec![] })
    }

    fn check_worktree(&self, _: &str, _: Option<&str>) -> Result<Worktree, TamperFailure> {
        Ok(Worktree::Current)
    }
}

/// A checkout that is only behind its base branch.
struct OnlyBehind;

impl Tamper for OnlyBehind {
    fn check(&self) -> Result<Checked, TamperFailure> {
        Ok(Checked::Behind {
            head: "c000000000000000000000000000000000000001".to_string(),
            links: vec![],
        })
    }

    fn check_worktree(&self, _: &str, _: Option<&str>) -> Result<Worktree, TamperFailure> {
        Ok(Worktree::Current)
    }
}

fn rules_path(b: &str) -> String {
    format!(
        "{R}/rules/branches/{}?per_page=100&page=1",
        b.replace('/', "%2F")
    )
}

/// GitHub passing every read check; no write is scripted.
fn good_gh(cfg: &BuildConfig) -> FakeGh {
    let mut f = FakeGh::new();
    for (b, id) in [(&cfg.base_branch, 1u64), (&cfg.integration_branch, 2)] {
        let rules: Vec<Value> = [
            "pull_request",
            "required_status_checks",
            "non_fast_forward",
            "deletion",
        ]
        .iter()
        .map(|k| {
            json!({ "type": k, "ruleset_id": id,
                    "parameters": { "required_status_checks": [{ "context": "test" }] } })
        })
        .collect();
        f.on(Method::Get, &rules_path(b), Ok(Value::Array(rules)));
        f.on(
            Method::Get,
            &format!("{R}/rulesets/{id}"),
            Ok(json!({ "id": id, "enforcement": "active" })),
        );
    }
    f.on(
        Method::Get,
        &format!("{R}/rulesets?includes_parents=true&per_page=100&page=1"),
        Ok(json!([{ "id": 9, "target": "tag", "enforcement": "active" }])),
    );
    f.on(
        Method::Get,
        &format!("{R}/rulesets/9"),
        Ok(json!({ "id": 9, "target": "tag", "enforcement": "active",
            "conditions": { "ref_name": { "include": ["~ALL"], "exclude": [] } },
            "rules": [{ "type": "creation" }, { "type": "update" }, { "type": "deletion" }] })),
    );
    f.on(
        Method::Get,
        &format!("{R}/hash-algorithm"),
        Ok(json!({ "hash_algorithm": "sha1" })),
    );
    f.on(Method::Get, R, Ok(json!({ "full_name": cfg.repository })));
    f.on(Method::Get, "user", Ok(json!({ "login": "driver-bot" })));
    f
}

/// A folder standing for `/`, holding a compiled-looking `usr/bin/gh` of the test user's, mode
/// 0755, in folders of mode 0755: what `/usr/bin/gh` is on a good server.
/// The build's managed settings under `tool_root`, as `init settings m39` writes them: the
/// settings root is `<tool_root>/etc/factoryctl/claude-code`, every folder `0755`, the file
/// `0644`, all the test user's (root's, in the table's sense).
fn settings_in(tool_root: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let root = tool_root.join("etc/factoryctl/claude-code");
    let dir = root.join("m39");
    std::fs::create_dir_all(&dir).unwrap();
    for d in [
        "etc",
        "etc/factoryctl",
        "etc/factoryctl/claude-code",
        "etc/factoryctl/claude-code/m39",
    ] {
        std::fs::set_permissions(tool_root.join(d), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let plugins = ["superpowers@claude-plugins-official".to_string()]
        .into_iter()
        .collect();
    let file = dir.join("managed-settings.json");
    std::fs::write(
        &file,
        factoryctl::init::settings::merge(None, &plugins, "m39").unwrap(),
    )
    .unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    root
}

fn fake_tools(tmp: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let root = tmp.join("tools");
    let bin = root.join("usr/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let mut cur = root.clone();
    for part in ["", "usr", "usr/bin"] {
        cur = root.join(part);
        std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = cur;
    let gh = bin.join("gh");
    std::fs::write(&gh, b"\x7fELF").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    root
}

struct World {
    _tmp: tempfile::TempDir,
    cfg: BuildConfig,
    paths: StatePaths,
    config_path: PathBuf,
    lock_dir: PathBuf,
    files: common::FakeFiles,
    settings_root: PathBuf,
    gh_program: PathBuf,
    tool_root: PathBuf,
    users: common::FakeUsers,
    tool_config: PathBuf,
}

impl World {
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = common::fixture_build(tmp.path());
        let runbook = cfg.checkout.join(&cfg.runbook);
        std::fs::create_dir_all(runbook.parent().unwrap()).unwrap();
        std::fs::write(&runbook, "# runbook\n").unwrap();
        let tool_root = fake_tools(tmp.path());
        World {
            paths: StatePaths::for_build(&cfg),
            config_path: tmp.path().join("etc").join("m39.toml"),
            lock_dir: tmp.path().join("run"),
            files: common::FakeFiles::default(),
            settings_root: settings_in(&tool_root),
            gh_program: PathBuf::from("/usr/bin/gh"),
            tool_root,
            users: common::healthy_users(),
            tool_config: common::tool_config_in(&tmp.path().join("tool")),
            cfg,
            _tmp: tmp,
        }
    }

    fn checks(
        &self,
        gh: &FakeGh,
        env: &dyn Fn(&str) -> Option<String>,
        meta: &FakeMeta,
    ) -> Vec<Named> {
        let p = self.preflight(gh);
        read_only_checks(&p, env, meta)
    }

    fn preflight<'a>(&'a self, gh: &'a FakeGh) -> Preflight<'a> {
        Preflight {
            gh,
            starter: &PanickingStarter,
            probe: &NoProcesses,
            tamper: &Untampered,
            cfg: &self.cfg,
            paths: &self.paths,
            config_path: &self.config_path,
            lock_dir: &self.lock_dir,
            files: &self.files,
            settings_root: &self.settings_root,
            gh_program: &self.gh_program,
            tool_root: &self.tool_root,
            tool_owner: nix::unistd::getuid().as_raw(),
            users: &self.users,
            tool_config: &self.tool_config,
            tool_config_owner: nix::unistd::getuid().as_raw(),
            others: &[],
            server_lock: common::unused_server_lock(),
        }
    }
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn plain() -> Style {
    Style::resolve(ColorChoice::Never, false, None)
}

#[test]
fn all_pass_gives_every_name() {
    let w = World::new();
    let gh = good_gh(&w.cfg);
    let found = w.checks(&gh, &no_env, &GOOD_META);
    assert!(
        found.iter().all(|n| n.pass),
        "problems on a passing setup: {:#?}",
        found.iter().map(|n| &n.problem).collect::<Vec<_>>()
    );
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, plain());
    let p = w.preflight(&gh);
    run_rows(&p, &no_env, &GOOD_META, &mut r);
    assert!(!r.failed());
    let want: String = READ_ONLY_CHECKS
        .iter()
        .map(|n| match *n {
            "config" => "✓ config: effort high (the server's settings)\n".to_string(),
            n => format!("✓ {n}\n"),
        })
        .collect();
    assert_eq!(String::from_utf8(buf).unwrap(), want);
    assert_eq!(READ_ONLY_CHECKS.len(), 18);
    assert_eq!(READ_ONLY_CHECKS[1], "tool config");
}

/// Without a valid tool config (0.3.0, #94) `doctor` fails its `tool config` row, naming `sudo
/// factoryctl init tool`; every other row is still checked.
#[test]
fn tool_config_missing_fails_its_row() {
    let w = World::new();
    std::fs::remove_file(&w.tool_config).unwrap();
    let gh = good_gh(&w.cfg);
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, plain());
    let p = w.preflight(&gh);
    run_rows(&p, &no_env, &GOOD_META, &mut r);
    assert!(r.failed());
    let out = String::from_utf8(buf).unwrap();
    let row: Vec<&str> = out
        .lines()
        .filter(|l| l.starts_with("✗ tool config:"))
        .collect();
    assert_eq!(row.len(), 1, "{out}");
    assert!(row[0].contains("sudo factoryctl init tool"), "{out}");
    assert!(out.contains("✓ config\n"), "{out}");
    assert!(out.contains("✓ session counts\n"), "{out}");
}

/// A worktree whose git dir is not in the checkout (#153) fails the `checkout` row, naming the
/// worktree and the move to make. Check 4 is a read of files only, so doctor makes it while an
/// accept request is pending too.
#[test]
fn stale_worktree_fails_the_checkout_row() {
    let w = World::new();
    let wt = w.cfg.worktrees.join("m39-area-01");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(
        wt.join(".git"),
        format!(
            "gitdir: {}\n",
            w.cfg.checkout.join(".git/worktrees/m39-area-01").display()
        ),
    )
    .unwrap();
    let gh = good_gh(&w.cfg);
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, plain());
    let p = w.preflight(&gh);
    run_rows(&p, &no_env, &GOOD_META, &mut r);
    assert!(r.failed());
    let out = String::from_utf8(buf).unwrap();
    let row: Vec<&str> = out
        .lines()
        .filter(|l| l.starts_with("✗ checkout:"))
        .collect();
    assert_eq!(row.len(), 1, "{out}");
    assert!(row[0].contains(&wt.display().to_string()), "{out}");
    assert!(
        row[0].contains(&format!("sudo -u {} mv -T --", w.cfg.build_user)),
        "{out}"
    );
    assert!(out.contains("✓ session counts\n"), "{out}");
}

/// A checkout that is only behind is a warning: `!`, never `✗` nor `✓`, and doctor passes.
#[test]
fn tamper_behind_is_a_warning() {
    let w = World::new();
    let gh = good_gh(&w.cfg);
    let mut p = w.preflight(&gh);
    p.tamper = &OnlyBehind;
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, plain());
    run_rows(&p, &no_env, &GOOD_META, &mut r);
    assert!(!r.failed());
    let want: String = READ_ONLY_CHECKS
        .iter()
        .map(|n| match *n {
            "tamper" => format!(
                "! tamper: behind {}: the next session's update brings it up to date\n",
                w.cfg.base_branch
            ),
            "config" => "✓ config: effort high (the server's settings)\n".to_string(),
            n => format!("✓ {n}\n"),
        })
        .collect();
    assert_eq!(String::from_utf8(buf).unwrap(), want);
}

/// Task 17: doctor's `user manager` row fails while the build user lingers or has a user
/// manager running, or when either cannot be told, naming the fix; it passes otherwise.
#[test]
fn user_manager_rows() {
    let (fail, pass) = common::user_manager_cases();
    let w = World::new();
    let gh = good_gh(&w.cfg);
    for (row, facts, words) in fail {
        let probe = Manager(facts);
        let mut p = w.preflight(&gh);
        p.probe = &probe;
        let found = read_only_checks(&p, &no_env, &GOOD_META);
        assert!(
            found.iter().all(|n| n.pass || n.check == "user manager"),
            "row {row}: {found:#?}"
        );
        assert!(
            found
                .iter()
                .any(|n| words.iter().all(|x| n.problem.contains(x))),
            "row {row}: {found:#?}"
        );
        let mut buf = Vec::new();
        let mut r = Report::new(&mut buf, plain());
        run_rows(&p, &no_env, &GOOD_META, &mut r);
        assert!(r.failed(), "row {row}");
        let out = String::from_utf8(buf).unwrap();
        assert!(out.contains("✗ user manager"), "row {row}: {out}");
    }
    for (row, facts) in pass {
        let probe = Manager(facts);
        let mut p = w.preflight(&gh);
        p.probe = &probe;
        let found = read_only_checks(&p, &no_env, &GOOD_META);
        assert!(found.iter().all(|n| n.pass), "row {row}: {found:#?}");
    }
}

#[test]
fn never_calls_the_session_socket() {
    // The starter panics if called: reaching the end is the proof.
    let w = World::new();
    let gh = good_gh(&w.cfg);
    let _ = w.checks(&gh, &no_env, &GOOD_META);
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, plain());
    run_rows(&w.preflight(&gh), &no_env, &GOOD_META, &mut r);
}

#[test]
fn never_writes_github() {
    let w = World::new();
    let gh = good_gh(&w.cfg);
    let _ = w.checks(&gh, &no_env, &GOOD_META);
    let calls = gh.calls();
    assert!(!calls.is_empty(), "no GitHub check was made");
    let writes: Vec<String> = calls
        .into_iter()
        .filter(|(m, _, _)| *m != Method::Get)
        .map(|(_, p, _)| p)
        .collect();
    assert!(writes.is_empty(), "read_only_checks wrote: {writes:?}");
}

#[test]
fn stop_file_named() {
    let w = World::new();
    w.paths.ensure().unwrap();
    write_stop(&w.paths, StopMode::Session).unwrap();
    let gh = good_gh(&w.cfg);
    let found = w.checks(&gh, &no_env, &GOOD_META);
    assert!(
        found
            .iter()
            .any(|n| n.check == "stop file" && n.problem.contains("factoryctl stop clear m39")),
        "{:#?}",
        found
            .iter()
            .map(|n| (n.check, &n.problem))
            .collect::<Vec<_>>()
    );
}

/// 0.4.0, #114: a pending stop naming an area is `!` naming the area and the mode, and doctor
/// passes (`run` would start).
#[test]
fn stop_file_named_area_is_a_warning() {
    for (text, words) in [
        ("area after 07\n", "once area 07 is built"),
        ("session after 07\n", "after the next session of area 07"),
    ] {
        let w = World::new();
        w.paths.ensure().unwrap();
        std::fs::write(w.paths.stop(), text).unwrap();
        let gh = good_gh(&w.cfg);
        let p = w.preflight(&gh);
        let mut buf = Vec::new();
        let mut r = Report::new(&mut buf, plain());
        run_rows(&p, &no_env, &GOOD_META, &mut r);
        assert!(!r.failed(), "{text}");
        let out = String::from_utf8(buf).unwrap();
        let row: Vec<&str> = out.lines().filter(|l| l.contains("stop file")).collect();
        assert_eq!(row.len(), 1, "{out}");
        assert!(row[0].starts_with("! stop file: "), "{out}");
        assert!(row[0].contains(&format!("({}, in ", text.trim())), "{out}");
        assert!(row[0].contains(words), "{out}");
        assert!(row[0].contains("factoryctl stop clear m39"), "{out}");
    }
}

/// Fix round 1: a pending stop naming an area no longer in the build is `✗`, and doctor fails.
#[test]
fn stop_file_gone_area_fails() {
    let w = World::new();
    w.paths.ensure().unwrap();
    std::fs::write(w.paths.stop(), "area after 99\n").unwrap();
    let gh = good_gh(&w.cfg);
    let p = w.preflight(&gh);
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, plain());
    run_rows(&p, &no_env, &GOOD_META, &mut r);
    assert!(r.failed());
    let out = String::from_utf8(buf).unwrap();
    let row: Vec<&str> = out.lines().filter(|l| l.contains("stop file")).collect();
    assert_eq!(row.len(), 1, "{out}");
    assert!(row[0].starts_with("✗ stop file: "), "{out}");
    assert!(
        row[0].contains("area 99 is not one of the build's areas"),
        "{out}"
    );
}

#[test]
fn wrong_user_named() {
    let w = World::new();
    let gh = good_gh(&w.cfg);
    let found = w.checks(&gh, &no_env, &FakeMeta { current: 4242 });
    assert!(
        found.iter().any(|n| n.check == "config" && !n.transient),
        "{:#?}",
        found
            .iter()
            .map(|n| (n.check, &n.problem))
            .collect::<Vec<_>>()
    );
}

#[test]
fn api_key_named() {
    let w = World::new();
    let gh = good_gh(&w.cfg);
    let env = |k: &str| (k == "ANTHROPIC_API_KEY").then(String::new);
    let found = w.checks(&gh, &env, &GOOD_META);
    assert!(
        found.iter().any(|n| n.check == "api key"),
        "{:#?}",
        found
            .iter()
            .map(|n| (n.check, &n.problem))
            .collect::<Vec<_>>()
    );
}

#[test]
fn no_lock_taken() {
    let w = World::new();
    let held = RunLock::acquire_in(&w.lock_dir, "m39").unwrap();
    let gh = good_gh(&w.cfg);
    let found = w.checks(&gh, &no_env, &GOOD_META);
    assert!(
        found.iter().all(|n| n.pass),
        "{:#?}",
        found
            .iter()
            .map(|n| (n.check, &n.problem))
            .collect::<Vec<_>>()
    );
    assert!(RunLock::is_held_in(&w.lock_dir, "m39").unwrap());
    drop(held);
}

/// #123: with no effort level in the build's config or the server's, the `config` row fails
/// naming both keys; with one, its pass names the level and where it came from.
#[test]
fn config_row_and_the_effort_level() {
    let w = World::new();
    let gh = good_gh(&w.cfg);
    let rows = |w: &World, cfg: &BuildConfig| {
        let mut buf = Vec::new();
        let mut r = Report::new(&mut buf, plain());
        let mut p = w.preflight(&gh);
        p.cfg = cfg;
        run_rows(&p, &no_env, &GOOD_META, &mut r);
        let failed = r.failed();
        (failed, String::from_utf8(buf).unwrap())
    };
    let mut cfg = w.cfg.clone();
    cfg.sessions.effort = Some(Effort::Xhigh);
    let (failed, out) = rows(&w, &cfg);
    assert!(!failed, "{out}");
    assert!(
        out.contains("✓ config: effort xhigh (the build's config)\n"),
        "{out}"
    );

    let tool = common::TOOL_TOML.split("\n[sessions]").next().unwrap();
    std::fs::write(&w.tool_config, tool).unwrap();
    let (failed, out) = rows(&w, &w.cfg);
    assert!(failed, "{out}");
    let row = out.lines().find(|l| l.starts_with("✗ config:")).unwrap();
    assert!(
        row.contains("[sessions] effort in the build's config"),
        "{out}"
    );
    assert!(
        row.contains("[sessions] effort in /etc/factoryctl/factoryctl.toml"),
        "{out}"
    );
    assert!(!out.contains("✓ config"), "{out}");
}

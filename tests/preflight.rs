//! The checks `run` makes before its loop (docs/04 `run`, "Before the loop"), through `FakeGh`,
//! `FakeStarter`, a fake process probe, a fake tamper check and fake file metadata. A check that
//! passes when it should fail lets an unattended build start unprotected.

mod common;

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};

use common::FakeStarter;
use factoryctl::claude_version::newest;
use factoryctl::config::BuildConfig;
use factoryctl::driver::{ConfigMeta, Preflight, ProcessProbe, Refusal, Tamper, preflight};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method};
use factoryctl::state::{RunLock, StatePaths, StopMode, write_stop};
use factoryctl::tamper::{Checked, TamperFailure, Worktree};
use serde_json::{Value, json};

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const DRIVER_UID: u32 = 1001;
const BASE_SHA: &str = "0123456789abcdef0123456789abcdef01234567";

// ---- fakes ----

struct FakeMeta {
    /// The config file's owner and mode.
    owner: u32,
    mode: u32,
    current: u32,
    driver_known: bool,
    /// The config file is a symbolic link.
    symlink: bool,
    /// `lstat` of the config fails (and so does `stat`).
    unreadable: bool,
    /// The user lookup itself fails.
    lookup_error: bool,
    /// Other paths' owner and mode (the config's folders); any path not here is root's, 0755.
    folders: Vec<(PathBuf, (u32, u32))>,
}

impl FakeMeta {
    fn good() -> FakeMeta {
        FakeMeta {
            owner: 0,
            mode: 0o100644,
            current: DRIVER_UID,
            driver_known: true,
            symlink: false,
            unreadable: false,
            lookup_error: false,
            folders: Vec::new(),
        }
    }
}

impl ConfigMeta for FakeMeta {
    fn owner_and_mode(&self, path: &Path) -> io::Result<(u32, u32)> {
        if let Some((_, om)) = self.folders.iter().find(|(p, _)| p == path) {
            return Ok(*om);
        }
        if self.unreadable && path.extension().is_some_and(|e| e == "toml") {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        if path.extension().is_some_and(|e| e == "toml") {
            Ok((self.owner, self.mode))
        } else {
            Ok((0, 0o040755))
        }
    }
    fn is_symlink(&self, _path: &Path) -> io::Result<bool> {
        if self.unreadable {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok(self.symlink)
    }
    fn uid_lookup(&self, user: &str) -> Result<Option<u32>, String> {
        if self.lookup_error {
            return Err(format!(
                "Cannot look up the user {user}: the name service failed."
            ));
        }
        Ok(self.uid_of(user))
    }
    fn uid_of(&self, user: &str) -> Option<u32> {
        (user == "driver" && self.driver_known).then_some(DRIVER_UID)
    }
    fn home_of(&self, user: &str) -> Option<PathBuf> {
        common::fixture_home_of(user)
    }
    fn current_uid(&self) -> u32 {
        self.current
    }
}

struct FakeProbe {
    answer: Result<Vec<u32>, String>,
    calls: Cell<usize>,
    version: std::cell::RefCell<Result<Option<String>, String>>,
    manager: std::cell::RefCell<factoryctl::user_manager::Facts>,
}

impl ProcessProbe for FakeProbe {
    fn build_user_processes(&self, user: &str) -> Result<Vec<u32>, String> {
        assert_eq!(user, "builder");
        self.calls.set(self.calls.get() + 1);
        self.answer.clone()
    }
    fn claude_version(&self, _program: &std::path::Path) -> Result<Option<String>, String> {
        self.version.borrow().clone()
    }
    fn user_manager(&self, user: &str) -> factoryctl::user_manager::Facts {
        assert_eq!(user, "builder");
        self.manager.borrow().clone()
    }
}

struct FakeTamper(Result<Checked, TamperFailure>);

impl Tamper for FakeTamper {
    fn check(&self) -> Result<Checked, TamperFailure> {
        self.0.clone()
    }

    fn check_worktree(&self, _: &str, _: Option<&str>) -> Result<Worktree, TamperFailure> {
        Ok(Worktree::Current)
    }
}

// ---- the world ----

/// What GitHub answers; the default passes every check.
struct GhOpts {
    rules: bool,
    hash: &'static str,
    login: &'static str,
    /// The driver token can read the repository.
    repo_readable: bool,
    /// The base branch's ref answers (else a 500).
    base_ok: bool,
    /// The labels list answers (else a 502).
    labels_ok: bool,
    /// `GET /user` answers (else a 502).
    login_ok: bool,
    /// The hash algorithm answers (else a 502).
    hash_ok: bool,
}

impl Default for GhOpts {
    fn default() -> Self {
        GhOpts {
            rules: true,
            hash: "sha1",
            login: "driver-bot",
            repo_readable: true,
            base_ok: true,
            labels_ok: true,
            login_ok: true,
            hash_ok: true,
        }
    }
}

fn rules_path(b: &str) -> String {
    format!(
        "{R}/rules/branches/{}?per_page=100&page=1",
        b.replace('/', "%2F")
    )
}

fn fail(status: u16) -> GhError {
    GhError {
        status: Some(status),
        message: format!("HTTP {status}"),
        kind: factoryctl::github::GhErrorKind::Other,
    }
}

fn good_gh(cfg: &BuildConfig, o: &GhOpts) -> FakeGh {
    let mut f = FakeGh::new();
    if o.rules {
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
    }
    f.on(
        Method::Get,
        &format!("{R}/hash-algorithm"),
        if o.hash_ok {
            Ok(json!({ "hash_algorithm": o.hash }))
        } else {
            Err(fail(502))
        },
    );
    f.on(
        Method::Get,
        R,
        if o.repo_readable {
            Ok(json!({ "full_name": cfg.repository }))
        } else {
            Err(fail(403))
        },
    );
    f.on(
        Method::Get,
        "user",
        if o.login_ok {
            Ok(json!({ "login": o.login }))
        } else {
            Err(fail(502))
        },
    );
    // Checks 7 and 11: the integration branch is missing (FakeGh answers 404), the base
    // branch is there; no label exists yet.
    f.on(
        Method::Get,
        &format!("{R}/git/ref/heads/{}", cfg.base_branch),
        if o.base_ok {
            Ok(json!({ "object": { "sha": BASE_SHA } }))
        } else {
            Err(fail(500))
        },
    );
    f.on(Method::Post, &format!("{R}/git/refs"), Ok(json!({})));
    f.on(
        Method::Get,
        &format!("{R}/labels?per_page=100&page=1"),
        if o.labels_ok {
            Ok(json!([]))
        } else {
            Err(fail(502))
        },
    );
    f.on(Method::Post, &format!("{R}/labels"), Ok(json!({})));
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
    starter: FakeStarter,
    probe: FakeProbe,
    tamper: FakeTamper,
    files: common::FakeFiles,
    settings_root: PathBuf,
    accepted: PathBuf,
    gh_program: PathBuf,
    tool_root: PathBuf,
    users: common::FakeUsers,
    /// The tool's own config (0.3.0, #94).
    tool_config: PathBuf,
    /// The other builds' configs (choice 8, #85).
    others: Vec<BuildConfig>,
    /// The server lock (choice 3, #80), as the package makes it, the test user's.
    server_lock: PathBuf,
}

impl World {
    /// A checkout with its runbook, a passing doctor, no process, a passing tamper check.
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = common::fixture_build(tmp.path());
        let runbook = cfg.checkout.join(&cfg.runbook);
        std::fs::create_dir_all(runbook.parent().unwrap()).unwrap();
        std::fs::write(&runbook, "# runbook\n").unwrap();
        let starter = FakeStarter::new();
        starter.push_doctor(Ok((vec!["claude: ok".to_string()], 0)));
        let tool_root = fake_tools(tmp.path());
        World {
            paths: StatePaths::for_build(&cfg),
            config_path: tmp.path().join("etc").join("m39.toml"),
            lock_dir: tmp.path().join("run"),
            cfg,
            starter,
            probe: FakeProbe {
                answer: Ok(vec![]),
                calls: Cell::new(0),
                version: std::cell::RefCell::new(Ok(Some(newest().version.to_string()))),
                manager: std::cell::RefCell::new(common::no_user_manager()),
            },
            tamper: FakeTamper(Ok(Checked::Current { links: vec![] })),
            files: common::FakeFiles::default(),
            settings_root: settings_in(&tool_root),
            accepted: tmp.path().join("claude-version"),
            gh_program: PathBuf::from("/usr/bin/gh"),
            tool_root,
            users: common::healthy_users(),
            tool_config: common::tool_config_in(&tmp.path().join("tool")),
            others: Vec::new(),
            server_lock: common::server_lock_in(tmp.path()),
            _tmp: tmp,
        }
    }

    fn run(
        &self,
        gh: &FakeGh,
        env: &dyn Fn(&str) -> Option<String>,
        meta: &FakeMeta,
    ) -> Result<RunLock, Refusal> {
        self.run_unless(gh, env, meta, &|| Ok(()))
    }

    /// [`run`](Self::run), with what is asked once the lock is held: whether the config changed.
    fn run_unless(
        &self,
        gh: &FakeGh,
        env: &dyn Fn(&str) -> Option<String>,
        meta: &FakeMeta,
        unchanged: &dyn Fn() -> Result<(), String>,
    ) -> Result<RunLock, Refusal> {
        let p = Preflight {
            gh,
            starter: &self.starter,
            probe: &self.probe,
            tamper: &self.tamper,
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
            others: &self.others,
            server_lock: common::server_lock_at(&self.server_lock),
        };
        preflight(&p, env, meta, unchanged)
    }

    /// Runs with GitHub passing, no environment and good metadata; expects a refusal.
    fn refused(&self) -> (Vec<String>, FakeGh) {
        self.refused_with(good_gh(&self.cfg, &GhOpts::default()), &FakeMeta::good())
    }

    fn refused_with(&self, gh: FakeGh, meta: &FakeMeta) -> (Vec<String>, FakeGh) {
        self.refused_env(gh, &no_env, meta)
    }

    fn refused_env(
        &self,
        gh: FakeGh,
        env: &dyn Fn(&str) -> Option<String>,
        meta: &FakeMeta,
    ) -> (Vec<String>, FakeGh) {
        let refusal = match self.run(&gh, env, meta) {
            Ok(_) => panic!("preflight passed; it should have refused"),
            Err(r) => r,
        };
        let errs = refusal.problems.clone();
        assert!(!errs.is_empty(), "refused without a message");
        // A refusal changes nothing on GitHub. One after the lock keeps it, so the caller can
        // write `run_ended` while it is held; dropped, the lock is free.
        assert_no_writes(&gh);
        assert_eq!(
            RunLock::is_held_in(&self.lock_dir, "m39").unwrap(),
            refusal.lock.is_some(),
            "the lock is held exactly when the refusal keeps it"
        );
        drop(refusal);
        assert!(
            !RunLock::is_held_in(&self.lock_dir, "m39").unwrap(),
            "the lock is still held after a refusal"
        );
        (errs, gh)
    }
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn assert_no_writes(gh: &FakeGh) {
    let writes: Vec<String> = gh
        .calls()
        .into_iter()
        .filter(|(m, _, _)| *m != Method::Get)
        .map(|(_, p, _)| p)
        .collect();
    assert!(writes.is_empty(), "a refused preflight wrote: {writes:?}");
}

/// Some message holds every one of `words`, case ignored.
fn named(errs: &[String], words: &[&str]) {
    let hit = errs.iter().any(|e| {
        let e = e.to_lowercase();
        words.iter().all(|w| e.contains(&w.to_lowercase()))
    });
    assert!(hit, "no message names all of {words:?}: {errs:#?}");
}

// ---- check 1: the config and the user ----

#[test]
fn config_not_root_owned() {
    let w = World::new();
    let meta = FakeMeta {
        owner: 1000,
        ..FakeMeta::good()
    };
    let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &meta);
    named(&errs, &["m39.toml", "root", "chown"]);
}

#[test]
fn config_writable_by_group() {
    let w = World::new();
    for (row, mode) in [("group", 0o100664), ("others", 0o100646)] {
        let meta = FakeMeta {
            mode,
            ..FakeMeta::good()
        };
        let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &meta);
        assert!(
            errs.iter()
                .any(|e| e.contains("m39.toml") && e.contains("chmod")),
            "row {row}: {errs:#?}"
        );
    }
}

#[test]
fn config_symlink_refused() {
    let w = World::new();
    let meta = FakeMeta {
        symlink: true,
        ..FakeMeta::good()
    };
    let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &meta);
    named(
        &errs,
        &["m39.toml", "symbolic link", "plain file owned by root"],
    );
}

/// One "Cannot read" for the config, not two: `lstat` and `stat` fail on the same path.
#[test]
fn an_unreadable_config_is_one_message() {
    let w = World::new();
    let meta = FakeMeta {
        unreadable: true,
        ..FakeMeta::good()
    };
    let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &meta);
    let reads: Vec<&String> = errs.iter().filter(|e| e.contains("Cannot read")).collect();
    assert_eq!(reads.len(), 1, "{errs:#?}");
    assert!(reads[0].contains("m39.toml") && reads[0].contains("Check that the file exists"));
}

/// A user lookup that fails is reported as a failed lookup, not as a user that does not exist.
#[test]
fn a_failed_user_lookup_is_not_a_missing_user() {
    let w = World::new();
    let meta = FakeMeta {
        lookup_error: true,
        ..FakeMeta::good()
    };
    let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &meta);
    assert!(
        errs.iter()
            .any(|e| e.contains("Cannot look up the user driver")),
        "{errs:#?}"
    );
    assert!(
        !errs
            .iter()
            .any(|e| e.contains("is not a user on this system"))
    );
}

/// Without a valid tool config (0.3.0, #94) `run` refuses to start, before the lock, naming
/// `sudo factoryctl init tool`; GitHub is not read.
#[test]
fn tool_config_refused() {
    type Spoil = fn(&std::path::Path);
    let rows: Vec<(&str, Spoil, &str)> = vec![
        (
            "missing",
            |f| std::fs::remove_file(f).unwrap(),
            "No such file",
        ),
        (
            "broken",
            |f| std::fs::write(f, "format = 1\n").unwrap(),
            "[logs] is missing",
        ),
        (
            "writable by others",
            |f| {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o646)).unwrap()
            },
            "sudo chmod go-w",
        ),
        (
            "a secret-looking value on a bad line (R21)",
            |f| std::fs::write(f, common::tool_toml_with_secret()).unwrap(),
            "line 4, column 13: a value of the wrong type",
        ),
    ];
    for (row, spoil, says) in rows {
        let w = World::new();
        spoil(&w.tool_config);
        let gh = good_gh(&w.cfg, &GhOpts::default());
        let refusal = match w.run(&gh, &no_env, &FakeMeta::good()) {
            Ok(_) => panic!("{row}: run started without a valid tool config"),
            Err(r) => r,
        };
        assert!(refusal.lock.is_none(), "{row}: refused after the lock");
        let errs = &refusal.problems;
        assert!(
            errs.iter().any(|e| e.contains("factoryctl.toml")
                && e.contains(says)
                && e.contains("sudo factoryctl init tool")),
            "{row}: {errs:#?}"
        );
        assert!(gh.calls().is_empty(), "{row}: GitHub was read");
        assert!(
            !errs.iter().any(|e| e.contains(common::SECRET)),
            "{row}: {errs:#?}"
        );
    }
}

/// The tool config must be root's: another owner is refused.
#[test]
fn tool_config_not_roots_refused() {
    let w = World::new();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let p = Preflight {
        gh: &gh,
        starter: &w.starter,
        probe: &w.probe,
        tamper: &w.tamper,
        cfg: &w.cfg,
        paths: &w.paths,
        config_path: &w.config_path,
        lock_dir: &w.lock_dir,
        files: &w.files,
        settings_root: &w.settings_root,
        gh_program: &w.gh_program,
        tool_root: &w.tool_root,
        tool_owner: nix::unistd::getuid().as_raw(),
        users: &w.users,
        tool_config: &w.tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw() + 1,
        others: &[],
        server_lock: common::server_lock_at(&w.server_lock),
    };
    let refusal = preflight(&p, &no_env, &FakeMeta::good(), &|| Ok(()))
        .err()
        .unwrap();
    assert!(
        refusal
            .problems
            .iter()
            .any(|e| e.contains("tool/etc/factoryctl") && e.contains("sudo chown root:root")),
        "{:#?}",
        refusal.problems
    );
}

#[test]
fn config_folders_refused() {
    let w = World::new();
    let folder = w.config_path.parent().unwrap().to_path_buf();
    let parent = folder.parent().unwrap().to_path_buf();
    let rows: Vec<(&str, PathBuf, (u32, u32), &str)> = vec![
        (
            "folder_group_writable",
            folder.clone(),
            (0, 0o040775),
            "chmod",
        ),
        (
            "folder_others_writable",
            folder.clone(),
            (0, 0o040757),
            "chmod",
        ),
        ("parent_not_root", parent.clone(), (1000, 0o040755), "chown"),
    ];
    for (row, path, om, fix) in rows {
        let meta = FakeMeta {
            folders: vec![(path.clone(), om)],
            ..FakeMeta::good()
        };
        let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &meta);
        let shown = path.display().to_string();
        assert!(
            errs.iter().any(|e| e.contains(&shown) && e.contains(fix)),
            "row {row}: {errs:#?}"
        );
    }
}

#[test]
fn wrong_user() {
    let w = World::new();
    let meta = FakeMeta {
        current: 1000,
        ..FakeMeta::good()
    };
    let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &meta);
    named(&errs, &["driver", "1000"]);
}

/// Check 1 fails before the lock: the refusal holds no lock and is never retried.
#[test]
fn check_1_refusal_holds_no_lock() {
    let w = World::new();
    let meta = FakeMeta {
        current: 1000,
        ..FakeMeta::good()
    };
    let refusal = w
        .run(&good_gh(&w.cfg, &GhOpts::default()), &no_env, &meta)
        .unwrap_err();
    assert!(refusal.lock.is_none());
    assert!(!refusal.transient);
}

#[test]
fn unknown_driver_user() {
    let w = World::new();
    let meta = FakeMeta {
        driver_known: false,
        ..FakeMeta::good()
    };
    let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &meta);
    named(&errs, &["driver", "accounts.driver"]);
}

#[test]
fn account_with_another_home_refused() {
    let w = World::new();
    common::set_fixture_home_root(std::path::Path::new("/elsewhere"));
    let (errs, _) = w.refused_with(good_gh(&w.cfg, &GhOpts::default()), &FakeMeta::good());
    named(
        &errs,
        &[
            "accounts.build.home is not the home",
            "which is /elsewhere/home/builder",
        ],
    );
}

// ---- check 2: the lock ----

#[test]
fn second_run_refused() {
    let w = World::new();
    let _first = RunLock::acquire_in(&w.lock_dir, "m39").unwrap();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    // Even with other problems present, the lock is the only answer.
    w.paths.ensure().unwrap();
    write_stop(&w.paths, StopMode::Session).unwrap();
    let refusal = w
        .run(
            &gh,
            &|k| (k == "ANTHROPIC_API_KEY").then(String::new),
            &FakeMeta::good(),
        )
        .unwrap_err();
    // Before the lock: no lock to hand back, so the caller writes nothing.
    assert!(refusal.lock.is_none());
    assert!(!refusal.transient);
    let errs = refusal.problems;
    assert_eq!(errs.len(), 1, "{errs:#?}");
    named(&errs, &["m39.lock", "another driver"]);
    // Nothing else was read or changed.
    assert!(gh.calls().is_empty(), "GitHub was asked: {:?}", gh.calls());
    assert_eq!(w.probe.calls.get(), 0);
    assert!(RunLock::is_held_in(&w.lock_dir, "m39").unwrap());
}

/// Every refusal says how to fix it: a lock that cannot be taken because the driver user's
/// runtime folder (`/run/user/<uid>`, the lock folder's parent) is missing carries the same
/// hint as a `systemctl --user` failure. Before the lock, so nothing is handed back.
#[test]
fn lock_without_the_runtime_folder_hints_how_to_fix_it() {
    let mut w = World::new();
    // The runtime folder cannot exist: a file stands where its parent should be.
    let blocker = w._tmp.path().join("user");
    std::fs::write(&blocker, "not a folder").unwrap();
    w.lock_dir = blocker.join(DRIVER_UID.to_string()).join("factoryctl");
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let refusal = w.run(&gh, &no_env, &FakeMeta::good()).unwrap_err();
    assert!(refusal.lock.is_none());
    assert_eq!(refusal.problems.len(), 1, "{:#?}", refusal.problems);
    named(
        &refusal.problems,
        &[
            "Cannot take the run lock",
            "machinectl shell driver@",
            "XDG_RUNTIME_DIR=/run/user/1001",
            "loginctl enable-linger driver",
        ],
    );
    assert!(gh.calls().is_empty(), "GitHub was asked: {:?}", gh.calls());
}

/// A lock that cannot be taken for another reason, with the runtime folder there, gets no
/// runtime hint (it would send the owner the wrong way).
#[test]
fn lock_failure_with_the_runtime_folder_has_no_runtime_hint() {
    let mut w = World::new();
    let runtime = w._tmp.path().join("rt");
    std::fs::create_dir_all(&runtime).unwrap();
    // A file where the lock folder should be: the runtime folder is there and writable.
    std::fs::write(runtime.join("factoryctl"), "not a folder").unwrap();
    w.lock_dir = runtime.join("factoryctl");
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let refusal = w.run(&gh, &no_env, &FakeMeta::good()).unwrap_err();
    assert_eq!(refusal.problems.len(), 1, "{:#?}", refusal.problems);
    named(&refusal.problems, &["Cannot take the run lock"]);
    assert!(
        !refusal.problems[0].contains("machinectl"),
        "{:#?}",
        refusal.problems
    );
}

// ---- checks 3 to 10 ----

#[test]
fn api_key_refused() {
    let w = World::new();
    for (row, value) in [("set", "sk-test"), ("empty", "")] {
        let gh = good_gh(&w.cfg, &GhOpts::default());
        let env = |k: &str| (k == "ANTHROPIC_API_KEY").then(|| value.to_string());
        let (errs, _) = w.refused_env(gh, &env, &FakeMeta::good());
        assert!(
            errs.iter()
                .any(|e| e.contains("ANTHROPIC_API_KEY") && e.contains("unset")),
            "row {row}: {errs:#?}"
        );
        // The doctor answer was used; script the next row's.
        w.starter.push_doctor(Ok((vec![], 0)));
    }
}

/// The build's own managed settings pass `check`, or the run stops before any session, naming
/// the problem and `sudo factoryctl init settings <build>`.
#[test]
fn session_settings_row() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let dir = w.settings_root.join("m39");
    let file = dir.join("managed-settings.json");
    let good = std::fs::read_to_string(&file).unwrap();
    // Right: passes.
    w.starter.push_doctor(Ok((vec![], 0)));
    let gh = good_gh(&w.cfg, &GhOpts::default());
    w.run(&gh, &no_env, &FakeMeta::good()).unwrap();
    type Spoil = fn(&std::path::Path);
    let rows: Vec<(&str, Spoil, &str)> = vec![
        (
            "the file missing",
            |d| std::fs::remove_file(d.join("managed-settings.json")).unwrap(),
            "does not exist",
        ),
        (
            "the folder group-writable",
            |d| std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o775)).unwrap(),
            "writable by its group or others",
        ),
        (
            "an entry beside the file",
            |d| std::fs::write(d.join("managed-mcp.json"), "{}").unwrap(),
            "managed-mcp.json",
        ),
        (
            "no guard hook",
            |d| std::fs::write(d.join("managed-settings.json"), "{}").unwrap(),
            "/usr/bin/factoryctl guard",
        ),
        (
            // The root step's and doctor's rule too: the build user must reach the file.
            "a folder above not searchable by others",
            |d| {
                std::fs::set_permissions(
                    d.parent().unwrap(),
                    std::fs::Permissions::from_mode(0o750),
                )
                .unwrap()
            },
            "cannot be searched by others",
        ),
    ];
    for (row, spoil, has) in rows {
        w.starter.push_doctor(Ok((vec![], 0)));
        spoil(&dir);
        let (errs, _) = w.refused();
        assert!(
            errs.iter().any(|e| e.contains(has)
                && e.contains("sudo factoryctl init settings m39")
                && e.contains(&*w.settings_root.to_string_lossy())),
            "row {row}: {errs:#?}"
        );
        assert!(
            w.starter.calls().iter().all(|(k, _)| k != "session"),
            "row {row}"
        );
        // Put it right again.
        let _ = std::fs::remove_file(dir.join("managed-mcp.json"));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(
            dir.parent().unwrap(),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::write(&file, &good).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
}

#[test]
fn gh_row() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    let gh = w.tool_root.join("usr/bin/gh");
    let set = |p: &std::path::Path, mode: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap()
    };
    let refused_for = |w: &World, what: &str| {
        w.starter.push_doctor(Ok((vec![], 0)));
        let (errs, _) = w.refused();
        assert!(
            errs.iter().any(|e| e.contains("/usr/bin/gh was not run")
                && e.contains(what)
                && e.contains("root's and writable only by root")),
            "{what}: {errs:#?}"
        );
    };
    // Passes: root-owned in the table's sense (the test user's), writable by its owner only.
    w.starter.push_doctor(Ok((vec![], 0)));
    let ok = good_gh(&w.cfg, &GhOpts::default());
    w.run(&ok, &no_env, &FakeMeta::good()).unwrap();
    // The tool writable by group, then by others.
    for mode in [0o775, 0o757] {
        set(&gh, mode);
        refused_for(&w, "writable by group or others");
    }
    set(&gh, 0o755);
    // A folder above it writable by group, then by others.
    for (dir, mode) in [("usr/bin", 0o775), ("usr", 0o757)] {
        let d = w.tool_root.join(dir);
        set(&d, mode);
        refused_for(&w, "must be");
        set(&d, 0o755);
    }
    // Owned by another user: the check is made against an owner the files do not have.
    let mut other = World::new();
    other.starter.push_doctor(Ok((vec![], 0)));
    let p_owner = nix::unistd::getuid().as_raw() + 1;
    let found = {
        let g = good_gh(&other.cfg, &GhOpts::default());
        let p = Preflight {
            gh: &g,
            starter: &other.starter,
            probe: &other.probe,
            tamper: &other.tamper,
            cfg: &other.cfg,
            paths: &other.paths,
            config_path: &other.config_path,
            lock_dir: &other.lock_dir,
            files: &other.files,
            settings_root: &other.settings_root,
            gh_program: &other.gh_program,
            tool_root: &other.tool_root,
            tool_owner: p_owner,
            users: &other.users,
            tool_config: &other.tool_config,
            tool_config_owner: nix::unistd::getuid().as_raw(),
            others: &[],
            server_lock: common::server_lock_at(&other.server_lock),
        };
        preflight(&p, &no_env, &FakeMeta::good(), &|| Ok(()))
            .err()
            .unwrap()
    };
    assert!(
        found
            .problems
            .iter()
            .any(|e| e.contains("/usr/bin/gh was not run") && e.contains("owned by")),
        "{:#?}",
        found.problems
    );
    drop(found);
    other.gh_program = PathBuf::from("/usr/bin/gone");
    let g = good_gh(&other.cfg, &GhOpts::default());
    other.starter.push_doctor(Ok((vec![], 0)));
    let (errs, _) = other.refused_with(g, &FakeMeta::good());
    assert!(
        errs.iter().any(|e| e.contains("/usr/bin/gone was not run")),
        "{errs:#?}"
    );
}

#[test]
fn runbook_missing() {
    let w = World::new();
    std::fs::remove_file(w.cfg.checkout.join(&w.cfg.runbook)).unwrap();
    let (errs, _) = w.refused();
    named(&errs, &["runbook", &w.cfg.runbook]);
}

#[test]
fn stale_worktree_refused_before_the_session() {
    // #153: a worktree left from a checkout that was moved and cloned again. The root step
    // would refuse the session for it; run names it first, with the move to make.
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
    let (errs, _) = w.refused();
    named(
        &errs,
        &[
            &wt.display().to_string(),
            "a worktree whose git dir is not in the checkout",
            "is not there",
            &format!("sudo -u {} mv -T --", w.cfg.build_user),
        ],
    );
}

#[test]
fn worktree_of_the_checkout_passes() {
    let w = World::new();
    let wt = w.cfg.worktrees.join("m39-area-01");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::create_dir_all(w.cfg.checkout.join(".git/worktrees/m39-area-01")).unwrap();
    std::fs::write(
        wt.join(".git"),
        format!(
            "gitdir: {}\n",
            w.cfg.checkout.join(".git/worktrees/m39-area-01").display()
        ),
    )
    .unwrap();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    if let Err(e) = w.run(&gh, &no_env, &FakeMeta::good()) {
        panic!("refused: {e:#?}");
    }
}

#[test]
fn checkout_missing() {
    let w = World::new();
    std::fs::remove_dir_all(&w.cfg.checkout).unwrap();
    let (errs, _) = w.refused();
    named(
        &errs,
        &[
            "checkout",
            &w.cfg.checkout.display().to_string(),
            &format!("sudo factoryctl init checkouts {}", w.cfg.name),
        ],
    );
}

#[test]
fn socket_doctor_failing() {
    let rows: Vec<(&str, common::DoctorAnswer, &[&str])> = vec![
        (
            "exit_1",
            Ok((vec!["claude: not logged in".to_string()], 1)),
            &["doctor", "claude: not logged in"],
        ),
        (
            "no_answer",
            Err("connecting to /run/factoryctl/session-m39.sock: refused".to_string()),
            &["socket", "session-m39.sock"],
        ),
    ];
    for (row, answer, words) in rows {
        let w = World::new();
        // Replace the passing answer.
        let _ = factoryctl::session::SessionStarter::doctor(&w.starter, "m39");
        w.starter.push_doctor(answer);
        let (errs, _) = w.refused();
        assert!(
            errs.iter().any(|e| words.iter().all(|x| e.contains(x))),
            "row {row}: {errs:#?}"
        );
    }
}

#[test]
fn driver_token_cannot_read_repository() {
    let w = World::new();
    let gh = good_gh(
        &w.cfg,
        &GhOpts {
            repo_readable: false,
            ..GhOpts::default()
        },
    );
    let (errs, _) = w.refused_with(gh, &FakeMeta::good());
    named(
        &errs,
        &["driver token", "Consultologist/Consultologist-Blazor"],
    );
}

#[test]
fn pending_stop_refused() {
    let w = World::new();
    w.paths.ensure().unwrap();
    write_stop(&w.paths, StopMode::Area).unwrap();
    let (errs, _) = w.refused();
    named(&errs, &["stop", "factoryctl stop clear m39"]);
}

/// 0.4.0, #114: a stop naming an area is meant for later in the run: `run` starts with it
/// pending, and the file stays for the driver.
#[test]
fn pending_named_stop_runs() {
    for text in ["area after 07\n", "session after 07\n"] {
        let w = World::new();
        w.paths.ensure().unwrap();
        std::fs::write(w.paths.stop(), text).unwrap();
        let gh = good_gh(&w.cfg, &GhOpts::default());
        w.run(&gh, &no_env, &FakeMeta::good()).unwrap();
        assert_eq!(std::fs::read_to_string(w.paths.stop()).unwrap(), text);
    }
}

/// Fix round 1: a stop naming an area no longer in the build fails closed: `run` refuses,
/// saying to clear it or set it again.
#[test]
fn pending_stop_on_a_gone_area_refused() {
    for text in ["area after 99\n", "session after 99\n"] {
        let w = World::new();
        w.paths.ensure().unwrap();
        std::fs::write(w.paths.stop(), text).unwrap();
        let (errs, _) = w.refused();
        named(
            &errs,
            &[
                "area 99 is not one of the build's areas",
                "factoryctl stop clear m39",
                "set it again",
            ],
        );
    }
}

#[test]
fn corrupt_stop_refused() {
    let w = World::new();
    w.paths.ensure().unwrap();
    std::fs::write(w.paths.stop(), "later\n").unwrap();
    let (errs, _) = w.refused();
    named(&errs, &["stop", "factoryctl stop clear m39"]);
}

/// Task 17: the build user lingering, or with a user manager running, or either that cannot be
/// told, refuses the run (`user manager`), naming the fix; one stopped or not loaded passes.
#[test]
fn user_manager_rows() {
    let (fail, pass) = common::user_manager_cases();
    for (row, facts, words) in fail {
        let w = World::new();
        *w.probe.manager.borrow_mut() = facts;
        let (errs, _) = w.refused();
        named(&errs, words);
        assert!(!errs.is_empty(), "row {row}");
    }
    for (row, facts) in pass {
        let w = World::new();
        *w.probe.manager.borrow_mut() = facts;
        let gh = good_gh(&w.cfg, &GhOpts::default());
        assert!(
            w.run(&gh, &no_env, &FakeMeta::good()).is_ok(),
            "row {row}: refused"
        );
    }
}

#[test]
fn stray_process_refused() {
    type Row = (
        &'static str,
        Result<Vec<u32>, String>,
        &'static [&'static str],
    );
    let rows: Vec<Row> = vec![
        (
            "running",
            Ok(vec![4242, 4243]),
            &["builder", "4242", "4243"],
        ),
        (
            "cannot_tell",
            Err("cannot read /proc/1/status".to_string()),
            &["builder", "/proc/1/status"],
        ),
    ];
    for (row, answer, words) in rows {
        let mut w = World::new();
        w.probe.answer = answer;
        let (errs, _) = w.refused();
        assert!(
            errs.iter().any(|e| words.iter().all(|x| e.contains(x))),
            "row {row}: {errs:#?}"
        );
    }
}

#[test]
fn rulesets_missing() {
    let w = World::new();
    let gh = good_gh(
        &w.cfg,
        &GhOpts {
            rules: false,
            ..GhOpts::default()
        },
    );
    let (errs, _) = w.refused_with(gh, &FakeMeta::good());
    named(&errs, &["rules on branch main"]);
    named(&errs, &["rules on branch m39-build"]);
    named(&errs, &["rulesets"]);
}

#[test]
fn sha256_refused() {
    let w = World::new();
    let gh = good_gh(
        &w.cfg,
        &GhOpts {
            hash: "sha256",
            ..GhOpts::default()
        },
    );
    let (errs, _) = w.refused_with(gh, &FakeMeta::good());
    named(&errs, &["sha256", "sha1"]);
}

#[test]
fn tamper_refused() {
    let mut w = World::new();
    w.tamper = FakeTamper(Err(TamperFailure::Problems(vec![
        "CLAUDE.md differs from main".to_string(),
        ".claude/settings.json is missing".to_string(),
    ])));
    let (errs, _) = w.refused();
    named(&errs, &["tamper", "CLAUDE.md differs from main"]);
    named(&errs, &["tamper", ".claude/settings.json is missing"]);
}

/// What to do fits a changed file and a checkout too far behind to tell (0.3.0, #72).
#[test]
fn tamper_advice_fits_behind_too() {
    let mut w = World::new();
    w.tamper = FakeTamper(Err(TamperFailure::Problems(vec![
        "the checkout is too far behind main to tell".to_string(),
    ])));
    let (errs, _) = w.refused();
    named(
        &errs,
        &["too far behind", "fast-forward", "if it is behind"],
    );
}

/// A checkout that is only behind is no reason not to start: what comes before the first session
/// brings it up to date.
#[test]
fn tamper_behind_passes() {
    let mut w = World::new();
    w.tamper = FakeTamper(Ok(Checked::Behind {
        head: "c000000000000000000000000000000000000001".to_string(),
        links: vec![],
    }));
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let lock = w.run(&gh, &no_env, &FakeMeta::good());
    assert!(lock.is_ok(), "{:#?}", lock.unwrap_err().problems);
}

#[test]
fn tamper_empty_failure_refused() {
    let mut w = World::new();
    w.tamper = FakeTamper(Err(TamperFailure::Problems(vec![])));
    let (errs, _) = w.refused();
    named(&errs, &["tamper check", "without naming a problem"]);
}

#[test]
fn owner_token_refused() {
    let w = World::new();
    // GitHub logins are case-insensitive: `OWNER` is `[gate] owner = "owner"`.
    for login in ["owner", "OWNER"] {
        let gh = good_gh(
            &w.cfg,
            &GhOpts {
                login,
                ..GhOpts::default()
            },
        );
        w.starter.push_doctor(Ok((vec![], 0)));
        let (errs, _) = w.refused_with(gh, &FakeMeta::good());
        named(&errs, &["driver token", "owner", "machine account"]);
    }
}

#[test]
fn corrupt_counts_refused() {
    let w = World::new();
    w.paths.ensure().unwrap();
    std::fs::write(w.paths.counts(), "[areas.\"00\"]\nused = \"many\"\n").unwrap();
    let (errs, _) = w.refused();
    named(&errs, &["sessions.toml"]);
}

#[test]
fn every_failure_named() {
    let mut w = World::new();
    w.probe.answer = Ok(vec![77]);
    w.paths.ensure().unwrap();
    write_stop(&w.paths, StopMode::Session).unwrap();
    let gh = good_gh(
        &w.cfg,
        &GhOpts {
            hash: "sha256",
            ..GhOpts::default()
        },
    );
    let errs = w
        .run(
            &gh,
            &|k| (k == "ANTHROPIC_API_KEY").then(String::new),
            &FakeMeta::good(),
        )
        .unwrap_err()
        .problems;
    named(&errs, &["ANTHROPIC_API_KEY"]);
    named(&errs, &["factoryctl stop clear m39"]);
    named(&errs, &["77"]);
    named(&errs, &["sha256"]);
    assert_eq!(errs.len(), 4, "{errs:#?}");
    assert_no_writes(&gh);
}

// ---- checks 7 and 11, after everything passed ----

#[test]
fn all_pass_creates_branch_and_labels() {
    let w = World::new();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let lock = match w.run(&gh, &no_env, &FakeMeta::good()) {
        Ok(l) => l,
        Err(e) => panic!("refused: {e:#?}"),
    };
    assert!(RunLock::is_held_in(&w.lock_dir, "m39").unwrap());
    let posts: Vec<(String, Vec<(String, String)>)> = gh
        .calls()
        .into_iter()
        .filter(|(m, _, _)| *m == Method::Post)
        .map(|(_, p, f)| (p, f))
        .collect();
    assert_eq!(posts[0].0, format!("{R}/git/refs"));
    assert!(
        posts[0]
            .1
            .contains(&("ref".to_string(), "refs/heads/m39-build".to_string()))
    );
    assert!(
        posts[0]
            .1
            .contains(&("sha".to_string(), BASE_SHA.to_string()))
    );
    let labels: Vec<&str> = posts[1..]
        .iter()
        .map(|(p, f)| {
            assert_eq!(*p, format!("{R}/labels"));
            f.iter().find(|(k, _)| k == "name").unwrap().1.as_str()
        })
        .collect();
    assert_eq!(
        labels,
        vec![
            w.cfg.labels.area.as_str(),
            w.cfg.labels.parent.as_str(),
            w.cfg.labels.built.as_str(),
            w.cfg.labels.needs_decision.as_str()
        ]
    );
    drop(lock);
    assert!(!RunLock::is_held_in(&w.lock_dir, "m39").unwrap());
}

#[test]
fn branch_creation_failure_refused() {
    let w = World::new();
    let gh = good_gh(
        &w.cfg,
        &GhOpts {
            base_ok: false,
            ..GhOpts::default()
        },
    );
    let (errs, _) = w.refused_with(gh, &FakeMeta::good());
    named(&errs, &["integration branch", "m39-build"]);
}

#[test]
fn labels_failure_refused() {
    let w = World::new();
    let gh = good_gh(
        &w.cfg,
        &GhOpts {
            labels_ok: false,
            ..GhOpts::default()
        },
    );
    let errs = w.run(&gh, &no_env, &FakeMeta::good()).unwrap_err().problems;
    named(&errs, &["labels", "502"]);
    assert!(!RunLock::is_held_in(&w.lock_dir, "m39").unwrap());
}

// ---- which failures may pass by themselves ----

/// A refusal after the lock is `transient` only when every failure is of a kind that may clear
/// by itself: the session socket's doctor not answering, or a GitHub read error in checks 5, 9
/// and 10 or the token's login. One lasting failure among them makes the whole refusal lasting.
#[test]
fn transient_failures_classified() {
    type Setup = fn(&mut World, &mut GhOpts);
    let rows: Vec<(&str, Setup, bool)> = vec![
        (
            "doctor_unreachable",
            |w, _| {
                let _ = factoryctl::session::SessionStarter::doctor(&w.starter, "m39");
                w.starter
                    .push_doctor(Err("cannot connect to the session socket".to_string()));
            },
            true,
        ),
        ("repo_read_error", |_, o| o.repo_readable = false, true),
        ("login_read_error", |_, o| o.login_ok = false, true),
        ("rules_read_error", |_, o| o.rules = false, true),
        ("hash_read_error", |_, o| o.hash_ok = false, true),
        (
            "doctor_fails",
            |w, _| {
                let _ = factoryctl::session::SessionStarter::doctor(&w.starter, "m39");
                w.starter
                    .push_doctor(Ok((vec!["claude: not logged in".to_string()], 1)));
            },
            false,
        ),
        ("sha256", |_, o| o.hash = "sha256", false),
        ("owner_token", |_, o| o.login = "owner", false),
        (
            "read_error_and_a_pending_stop",
            |w, o| {
                o.login_ok = false;
                w.paths.ensure().unwrap();
                write_stop(&w.paths, StopMode::Session).unwrap();
            },
            false,
        ),
        (
            "read_error_and_a_process",
            |w, o| {
                o.repo_readable = false;
                w.probe.answer = Ok(vec![77]);
            },
            false,
        ),
    ];
    for (row, setup, transient) in rows {
        let mut w = World::new();
        let mut o = GhOpts::default();
        setup(&mut w, &mut o);
        let gh = good_gh(&w.cfg, &o);
        let refusal = w.run(&gh, &no_env, &FakeMeta::good()).unwrap_err();
        assert!(refusal.lock.is_some(), "row {row}: the lock was taken");
        assert_eq!(
            refusal.transient, transient,
            "row {row}: {:#?}",
            refusal.problems
        );
    }
}

/// GitHub's tree not read: a GitHub error, named as one (not "restore the checkout"), and one
/// that may clear by itself.
#[test]
fn tamper_read_error_is_a_github_error() {
    let mut w = World::new();
    w.tamper = FakeTamper(Err(TamperFailure::Read(
        "cannot read branch main: HTTP 502".to_string(),
    )));
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let refusal = w.run(&gh, &no_env, &FakeMeta::good()).unwrap_err();
    named(&refusal.problems, &["GitHub", "HTTP 502"]);
    assert!(
        !refusal.problems.iter().any(|p| p.contains("Restore")),
        "{:#?}",
        refusal.problems
    );
    assert!(refusal.transient);
}

/// GitHub failed after the checkout was found to differ: still one that may clear by itself, but
/// never called "not a change in the checkout".
#[test]
fn tamper_undecided_is_not_called_unchanged() {
    for waits in [true, false] {
        let mut w = World::new();
        w.tamper = FakeTamper(Err(TamperFailure::Undecided {
            why: "the checkout differs: HTTP 502. What differs: CLAUDE.md".to_string(),
            waits,
        }));
        let gh = good_gh(&w.cfg, &GhOpts::default());
        let refusal = w.run(&gh, &no_env, &FakeMeta::good()).unwrap_err();
        named(
            &refusal.problems,
            &["tamper check", "HTTP 502", "CLAUDE.md"],
        );
        assert!(
            !refusal.problems.iter().any(|p| p.contains("not a change")),
            "{:#?}",
            refusal.problems
        );
        assert!(refusal.transient);
    }
}

// ---- a pending accept request (ruling R1) ----

const NONCE: &str = "0123456789abcdef0123456789abcdef";

/// A pending accept request is the first session's to apply: preflight's doctor connection
/// would spend it, so it is not made, and the run is not refused for it.
#[test]
fn pending_request_skips_doctor() {
    let w = World::new();
    std::fs::create_dir_all(&w.paths.dir).unwrap();
    std::fs::write(w.paths.accept_config(), format!("nonce {NONCE}\n")).unwrap();
    w.starter.panic_on_doctor();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    if let Err(e) = w.run(&gh, &no_env, &FakeMeta::good()) {
        panic!("refused: {e:#?}");
    }
    // The driver token's read of the repository is still made.
    assert!(
        gh.calls()
            .iter()
            .any(|(m, p, _)| *m == Method::Get && p == R),
        "the repository read was skipped too"
    );
}

/// An accept request that appears after the look and is spent by the doctor connection: a
/// lasting problem naming the spent request, never the socket's install advice.
#[test]
fn accepted_on_the_doctor_connection_is_lasting_and_named() {
    let w = World::new();
    let _ = factoryctl::session::SessionStarter::doctor(&w.starter, "m39");
    w.starter.push_doctor(Err(format!(
        "{}{NONCE} (the template): the change is accepted, but the driver's log does not show \
         it; run factoryctl accept config m39 again if the next session refuses",
        factoryctl::session::DOCTOR_ACCEPTED
    )));
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let refusal = match w.run(&gh, &no_env, &FakeMeta::good()) {
        Ok(_) => panic!("preflight passed; it should have refused"),
        Err(r) => r,
    };
    named(&refusal.problems, &[NONCE, "spent"]);
    assert!(
        !refusal
            .problems
            .iter()
            .any(|p| p.contains("setup` prints how")),
        "{:#?}",
        refusal.problems
    );
    assert!(!refusal.transient, "a spent request is not transient");
}

/// A request that cannot be read (here a folder) is a lasting problem naming the file.
#[test]
fn unreadable_request_is_a_problem() {
    let w = World::new();
    std::fs::create_dir_all(w.paths.accept_config()).unwrap();
    w.starter.panic_on_doctor();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let refusal = match w.run(&gh, &no_env, &FakeMeta::good()) {
        Ok(_) => panic!("preflight passed; it should have refused"),
        Err(r) => r,
    };
    let shown = w.paths.accept_config().display().to_string();
    named(&refusal.problems, &[&shown]);
    assert!(!refusal.transient, "an unreadable request is not transient");
    assert_no_writes(&gh);
}

// ---- the credentials check (D10) ----

fn cred_path(w: &World, file: &str) -> PathBuf {
    w.cfg.credentials_dir().join(file)
}

fn facts(kind: factoryctl::driver::FileKind, uid: u32, mode: u32) -> factoryctl::driver::FileFacts {
    factoryctl::driver::FileFacts { kind, uid, mode }
}

#[test]
fn credentials_healthy_by_name_only() {
    let w = World::new();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    w.run(&gh, &no_env, &FakeMeta::good()).unwrap();
    // Only the files' own paths are asked for, one `lstat` each: never a folder.
    let want: Vec<PathBuf> = w
        .cfg
        .home
        .credentials
        .iter()
        .map(|id| cred_path(&w, &factoryctl::units::credential_file(id)))
        .collect();
    assert_eq!(*w.files.asked.borrow(), want);
}

#[test]
fn credentials_row_table() {
    use factoryctl::driver::FileKind::{File, Link, Other};
    use std::io::ErrorKind::{NotFound, PermissionDenied};
    let fix = "sudo factoryctl init credentials m39";
    let rows: Vec<(&str, Result<_, std::io::ErrorKind>, Vec<&str>)> = vec![
        (
            "missing",
            Err(NotFound),
            vec![
                "is missing",
                "sudo install -m 0600 -o root -g root /dev/stdin",
            ],
        ),
        (
            "link",
            Ok(facts(Link, 0, 0o777)),
            vec!["is a link", "sudo rm"],
        ),
        (
            "folder",
            Ok(facts(Other, 0, 0o700)),
            vec!["not a regular file"],
        ),
        (
            "0640",
            Ok(facts(File, 0, 0o640)),
            vec!["mode 0640", "chmod 600"],
        ),
        (
            "0604",
            Ok(facts(File, 0, 0o604)),
            vec!["mode 0604", "chmod 600"],
        ),
        (
            "not root",
            Ok(facts(File, 1000, 0o600)),
            vec!["owned by user id 1000", "chown root:root"],
        ),
        ("closed", Err(PermissionDenied), vec!["cannot be read", fix]),
    ];
    for (row, answer, words) in rows {
        let w = World::new();
        let file = cred_path(&w, "gh-token");
        w.files.set(&file, answer);
        let gh = good_gh(&w.cfg, &GhOpts::default());
        let (errs, _) = w.refused_with(gh, &FakeMeta::good());
        let mut all = vec!["gh-token"];
        all.extend(words);
        assert!(
            errs.iter().any(|e| all.iter().all(|x| e.contains(x))),
            "row {row}: {errs:#?}"
        );
    }
}

#[test]
fn credentials_0400_fails_like_the_root_half() {
    let w = World::new();
    w.files.set(
        &cred_path(&w, "gh-token"),
        Ok(facts(factoryctl::driver::FileKind::File, 0, 0o400)),
    );
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let (errs, _) = w.refused_with(gh, &FakeMeta::good());
    assert!(
        errs.iter()
            .any(|e| e.contains("gh-token") && e.contains("mode 0400") && e.contains("0600")),
        "{errs:#?}"
    );
}

#[test]
fn credentials_missing_folder_names_init_credentials() {
    use std::io::ErrorKind::NotFound;
    // The build folder gone, then only ssh/ gone: the fix is the folders' command, never the
    // per-file install (which does not make a folder).
    for (row, folder, file) in [
        ("build folder", "", "gh-token"),
        ("ssh folder", "ssh", "ssh/blazor"),
    ] {
        let w = World::new();
        let parent = if folder.is_empty() {
            w.cfg.credentials_dir()
        } else {
            w.cfg.credentials_dir().join(folder)
        };
        w.files.set(&parent, Err(NotFound));
        w.files.set(&cred_path(&w, file), Err(NotFound));
        let gh = good_gh(&w.cfg, &GhOpts::default());
        let (errs, _) = w.refused_with(gh, &FakeMeta::good());
        let hit: Vec<_> = errs
            .iter()
            .filter(|e| e.contains(&parent.display().to_string()))
            .collect();
        assert!(
            hit.iter()
                .any(|e| e.contains("sudo factoryctl init credentials m39")),
            "row {row}: {errs:#?}"
        );
        assert!(
            !errs.iter().any(|e| e.contains("install -m 0600")
                && e.contains(&cred_path(&w, file).display().to_string())),
            "row {row}: {errs:#?}"
        );
    }
}

/// Only the build's own version passes `run`'s check, equal as a string; any other (newer, older,
/// a pre-release, `2.1` for `2.1.0`) or an answer that cannot be read is refused naming the build's
/// program and the step that unpacks it (0.4.0, #86). A record left by 0.1.0's `accept claude-version` changes nothing.
#[test]
fn claude_version_row() {
    let w = World::new();
    // The tested version passes (the World's default).
    w.starter.push_doctor(Ok((vec![], 0)));
    let gh = good_gh(&w.cfg, &GhOpts::default());
    w.run(&gh, &no_env, &FakeMeta::good()).map(|_| ()).unwrap();
    // The build's own program, and the step that unpacks it (0.4.0, #86).
    let install = "factoryctl setup m39";
    let program = "/opt/factoryctl/claude/2.1.330/usr/bin/claude";
    // An old acceptance record for a newer version: still refused.
    std::fs::create_dir_all(&w.accepted).unwrap();
    std::fs::write(w.accepted.join("m39"), "99.0.0\n").unwrap();
    for (row, answer, want) in [
        ("newer", Ok(Some("99.0.0".to_string())), "99.0.0"),
        ("older", Ok(Some("2.1.200".to_string())), "2.1.200"),
        (
            "pre-release",
            Ok(Some("2.1.331-beta".to_string())),
            "2.1.331-beta",
        ),
        ("no version", Ok(None), "printed no version"),
        (
            "probe error",
            Err("claude exited 1".to_string()),
            "claude exited 1",
        ),
    ] {
        *w.probe.version.borrow_mut() = answer;
        w.starter.push_doctor(Ok((vec![], 0)));
        let (errs, _) = w.refused();
        assert!(
            errs.iter()
                .any(|e| e.contains(want) && e.contains(install) && e.contains(program)),
            "row {row}: {errs:#?}"
        );
        assert!(
            !errs.iter().any(|e| e.contains("accept claude-version")),
            "row {row}: {errs:#?}"
        );
    }
}

/// A credential that cannot be reached by name (EACCES) also names the other cause: a driver
/// user added to the group while its user manager ran is not in it until that restarts.
#[test]
fn credentials_closed_names_a_group_not_yet_held() {
    let w = World::new();
    w.files.set(
        &cred_path(&w, "gh-token"),
        Err(std::io::ErrorKind::PermissionDenied),
    );
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let (errs, _) = w.refused_with(gh, &FakeMeta::good());
    let wants = [
        "gh-token",
        "sudo factoryctl init credentials m39",
        "factoryctl-drivers",
        "added to factoryctl-drivers while its processes ran",
        "log driver out of every session and in again",
        "sudo systemctl restart user@$(id -u driver).service",
    ];
    assert!(
        errs.iter().any(|e| wants.iter().all(|x| e.contains(x))),
        "{errs:#?}"
    );
}

/// The build user in `factoryctl-drivers`, or sharing a group with the driver user, stops `run`
/// before the lock, naming `gpasswd -d` (R2-8), as the root step refuses it at every session.
#[test]
fn group_overlap_rows() {
    type Spoil = fn(&mut common::FakeUsers);
    let rows: Vec<(&str, Spoil, &[&str])> = vec![
        (
            "the build user in factoryctl-drivers",
            |u| {
                for g in &mut u.groups {
                    if g.0 == "factoryctl-drivers" {
                        g.2.push("builder".into());
                    }
                }
            },
            &[
                "builder is in factoryctl-drivers",
                "sudo gpasswd -d builder factoryctl-drivers",
            ],
        ),
        (
            "a supplementary group shared",
            |u| {
                u.groups.push((
                    "docker".into(),
                    950,
                    vec!["driver".into(), "builder".into()],
                ))
            },
            &["share the group docker", "sudo gpasswd -d builder docker"],
        ),
        (
            "the driver in the build user's own group",
            |u| {
                for g in &mut u.groups {
                    if g.0 == "builder" {
                        g.2.push("driver".into());
                    }
                }
            },
            &["share the group builder", "sudo gpasswd -d driver builder"],
        ),
    ];
    let mut failures = Vec::new();
    for (name, spoil, needles) in rows {
        let mut w = World::new();
        spoil(&mut w.users);
        let gh = good_gh(&w.cfg, &GhOpts::default());
        match w.run(&gh, &no_env, &FakeMeta::good()) {
            Ok(_) => failures.push(format!("{name}: passed")),
            Err(r) => {
                let all = r.problems.join("\n");
                if r.lock.is_some() || !needles.iter().all(|n| all.contains(n)) {
                    failures.push(format!("{name}: {all} (lock {})", r.lock.is_some()));
                }
                assert_no_writes(&gh);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Choice 8 (#85): another build's config clashing with this one stops `run` before the lock,
/// in the words `config::check_builds_apart` gives every caller; a build apart from it does not.
#[test]
fn builds_apart_rows() {
    let mut w = World::new();
    common::add_par_users(&mut w.users);
    w.others = vec![common::par_from(&common::par_text(w._tmp.path()))];
    let gh = good_gh(&w.cfg, &GhOpts::default());
    if let Err(e) = w.run(&gh, &no_env, &FakeMeta::good()) {
        panic!("refused beside a build apart: {e:#?}");
    }
    let mut failures = Vec::new();
    for i in 0..common::clashes(w._tmp.path()).len() {
        let mut w = World::new();
        let (name, text, edit, _) = common::clashes(w._tmp.path()).swap_remove(i);
        common::add_par_users(&mut w.users);
        edit(&mut w.users);
        let par = common::par_from(&text);
        let want = factoryctl::config::check_builds_apart(
            &w.cfg,
            std::slice::from_ref(&par),
            Some(&w.users),
        )
        .unwrap_err();
        w.others = vec![par];
        let gh = good_gh(&w.cfg, &GhOpts::default());
        match w.run(&gh, &no_env, &FakeMeta::good()) {
            Ok(_) => failures.push(format!("{name}: passed")),
            Err(r) => {
                if r.lock.is_some() || r.problems != vec![want.clone()] {
                    failures.push(format!(
                        "{name}: {:?} (lock {})",
                        r.problems,
                        r.lock.is_some()
                    ));
                }
                assert_no_writes(&gh);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Whether the config changed is asked with the lock held and before any other check: refused, no
/// session is connected to, GitHub is not called, and the lock is handed back for `run_ended`.
#[test]
fn a_changed_config_ends_the_checks_right_after_the_lock() {
    let w = World::new();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let held = std::cell::Cell::new(false);
    let refusal = w
        .run_unless(&gh, &no_env, &FakeMeta::good(), &|| {
            held.set(RunLock::is_held_in(&w.lock_dir, &w.cfg.name).unwrap());
            Err("the config changed".to_string())
        })
        .unwrap_err();
    assert!(held.get(), "asked without the lock");
    assert_eq!(refusal.problems, ["the config changed"]);
    assert!(!refusal.transient);
    assert!(refusal.lock.is_some());
    assert!(w.starter.calls().is_empty(), "{:?}", w.starter.calls());
    assert!(gh.calls().is_empty(), "{:?}", gh.calls());
}

// ---- 0.3.0, #62: the approved plans at the commits they were approved at ----

const PLAN_TEXT: &str = "SECRET-PLAN-TEXT";
const AT: &str = "00112233445566778899aabbccddeeff00112233";

/// Areas 07 and 08 with plans approved at `AT` (08's without a commit, so never read), 07's with
/// the hash of `approved`.
fn plans_at(w: &mut World, approved: &str) {
    use factoryctl::config::{ApprovedPlan, Plans};
    let plan = |area: &str, text: &str, commit: Option<&str>| {
        let plan = ApprovedPlan {
            path: format!("docs/plans/area-{area}.md"),
            sha256: factoryctl::fingerprint::sha256_hex(text.as_bytes()),
            commit: commit.map(str::to_string),
        };
        (area.to_string(), plan)
    };
    w.cfg.areas.plans = Plans::ByOwner {
        stop_on_change: false,
        approved: [plan("07", approved, Some(AT)), plan("08", "x", None)].into(),
    };
}

/// GitHub as `good_gh`, with 07's plan at `AT` as `mode`, holding `PLAN_TEXT` (base64 of it).
fn gh_with_plan(w: &World, mode: &str) -> FakeGh {
    let sha = factoryctl::tamper::git_blob_sha(PLAN_TEXT.as_bytes());
    let mut gh = good_gh(&w.cfg, &GhOpts::default());
    gh.on(
        Method::Get,
        &format!("{R}/git/commits/{AT}"),
        Ok(json!({ "tree": { "sha": "t1" } })),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/t1?recursive=1"),
        Ok(json!({ "truncated": false, "tree": [
            { "path": "docs/plans/area-07.md", "mode": mode, "type": "blob", "sha": sha }] })),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/blobs/{sha}"),
        Ok(json!({ "encoding": "base64", "content": "U0VDUkVULVBMQU4tVEVYVA==" })),
    );
    gh
}

#[test]
fn approved_plan_at_its_commit_passes() {
    let mut w = World::new();
    plans_at(&mut w, PLAN_TEXT);
    let gh = gh_with_plan(&w, "100644");
    w.run(&gh, &no_env, &FakeMeta::good()).expect("passes");
    let read = |p: &str| {
        gh.calls()
            .iter()
            .filter(|(_, path, _)| path.contains(p))
            .count()
    };
    assert_eq!((read("git/commits/"), read("git/blobs/")), (1, 1));
}

/// Another text there, a link, or no such file: refused for good, with both hashes named where there
/// are two, and never the text.
#[test]
fn approved_plan_that_is_not_at_its_commit_refused() {
    let hash = |t: &str| factoryctl::fingerprint::sha256_hex(t.as_bytes());
    let mut w = World::new();
    plans_at(&mut w, "another");
    let refusal = w
        .run(&gh_with_plan(&w, "100644"), &no_env, &FakeMeta::good())
        .unwrap_err();
    let add = "sudo factoryctl add plan m39 07 docs/plans/area-07.md";
    let words = ["area 07", AT, &hash(PLAN_TEXT), &hash("another"), add];
    named(&refusal.problems, &words);
    assert_eq!(refusal.problems.len(), 1, "{:?}", refusal.problems);
    assert!(!refusal.problems[0].contains("SECRET"));
    assert!(!refusal.transient);

    let mut w = World::new();
    plans_at(&mut w, PLAN_TEXT);
    let (errs, _) = w.refused_with(gh_with_plan(&w, "120000"), &FakeMeta::good());
    named(&errs, &["area 07", "symbolic link", AT]);

    let mut w = World::new();
    plans_at(&mut w, PLAN_TEXT);
    let mut gh = good_gh(&w.cfg, &GhOpts::default());
    gh.on(
        Method::Get,
        &format!("{R}/git/commits/{AT}"),
        Ok(json!({ "tree": { "sha": "t1" } })),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/t1?recursive=1"),
        Ok(json!({ "truncated": false, "tree": [] })),
    );
    let (errs, _) = w.refused_with(gh, &FakeMeta::good());
    named(&errs, &["area 07", "is not found", AT]);
}

/// A read that fails keeps its kind: an outage may clear by itself, a tree cut short or a refusal
/// does not. Never taken as the approved plan.
#[test]
fn approved_plan_not_read_refused() {
    use factoryctl::github::GhErrorKind;
    let error = |kind| {
        Err(GhError {
            status: None,
            message: "the plan's read failed".into(),
            kind,
        })
    };
    let cut = json!({ "truncated": true, "tree": [] });
    for (name, commit, tree, transient) in [
        ("unreachable", error(GhErrorKind::Unreachable), None, true),
        ("busy", error(GhErrorKind::Busy), None, true),
        ("rejected", error(GhErrorKind::Rejected), None, false),
        ("no such commit", error(GhErrorKind::Other), None, false),
        (
            "truncated",
            Ok(json!({ "tree": { "sha": "t1" } })),
            Some(cut),
            false,
        ),
    ] {
        let mut w = World::new();
        plans_at(&mut w, PLAN_TEXT);
        let mut gh = good_gh(&w.cfg, &GhOpts::default());
        gh.on(Method::Get, &format!("{R}/git/commits/{AT}"), commit);
        if let Some(tree) = tree {
            gh.on(
                Method::Get,
                &format!("{R}/git/trees/t1?recursive=1"),
                Ok(tree),
            );
        }
        let refusal = w.run(&gh, &no_env, &FakeMeta::good()).unwrap_err();
        named(&refusal.problems, &["area 07", "could not be checked"]);
        assert_eq!(refusal.transient, transient, "{name}");
    }
}

/// #123: with no effort level in the build's config or the server's, `run` refuses before the
/// lock, naming both keys.
#[test]
fn no_effort_level_refused() {
    let w = World::new();
    let tool = common::TOOL_TOML.split("\n[sessions]").next().unwrap();
    std::fs::write(&w.tool_config, tool).unwrap();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let Err(refusal) = w.run(&gh, &no_env, &FakeMeta::good()) else {
        panic!("run started with no effort level");
    };
    assert!(refusal.lock.is_none(), "refused after the lock");
    let errs = &refusal.problems;
    assert!(
        errs.iter()
            .any(|e| e.contains("[sessions] effort in the build's config")
                && e.contains("[sessions] effort in /etc/factoryctl/factoryctl.toml")),
        "{errs:#?}"
    );
}

/// Choice 3 (#80): while build `par` holds the server lock, `run` of m39 is refused naming par,
/// before anything is read or written, its own run lock let go; once par ends, m39's run takes
/// the server lock and holds it with its run lock until the run ends.
#[test]
fn server_lock_held_by_another_build_refuses() {
    let w = World::new();
    let at = common::server_lock_at(&w.server_lock);
    let par = at.acquire("par").unwrap();
    let gh = good_gh(&w.cfg, &GhOpts::default());
    let refusal = w.run(&gh, &no_env, &FakeMeta::good()).err().unwrap();
    assert!(refusal.lock.is_none(), "refused after the lock");
    assert!(
        refusal
            .problems
            .iter()
            .any(|e| e.contains("build par is running")
                && e.contains("one build runs at a time")
                && e.contains("m39")
                && e.contains("factoryctl stop session par")),
        "{:#?}",
        refusal.problems
    );
    assert!(gh.calls().is_empty(), "GitHub was read");
    assert!(!RunLock::is_held_in(&w.lock_dir, "m39").unwrap());
    // `par`'s name not a build name: shown as `?`.
    drop(par);
    std::fs::write(&w.server_lock, "x y").unwrap();
    let held = nix::fcntl::Flock::lock(
        std::fs::File::open(&w.server_lock).unwrap(),
        nix::fcntl::FlockArg::LockExclusive,
    )
    .unwrap();
    let (errs, _) = w.refused();
    named(&errs, &["build ? is running", "could not be named"]);
    assert!(!errs.iter().any(|e| e.contains("x y")), "{errs:#?}");
    assert!(
        !errs.iter().any(|e| e.contains("stop session")),
        "{errs:#?}"
    );
    drop(held);
    // Free: m39 runs and holds it, named, until its lock is dropped.
    let lock = w.run(&gh, &no_env, &FakeMeta::good()).unwrap();
    assert_eq!(at.probe(), Ok(Some("m39".to_string())));
    drop(lock);
    assert_eq!(at.probe(), Ok(None));
}

/// The server lock missing, or not as the package makes it: refused before the lock, with the
/// tmpfiles hint, and never created.
#[test]
fn server_lock_unusable_refuses() {
    let w = World::new();
    std::fs::remove_file(&w.server_lock).unwrap();
    let (errs, gh) = w.refused();
    named(
        &errs,
        &[
            "server lock",
            "does not exist",
            "systemd-tmpfiles --create factoryctl.conf",
        ],
    );
    assert!(gh.calls().is_empty(), "GitHub was read");
    assert!(!w.server_lock.exists());
}

/// A server lock or folder without the group's modes a driver needs: `run` refuses before
/// GitHub is read.
#[test]
fn server_lock_group_modes_refuse() {
    use std::os::unix::fs::PermissionsExt;
    let chmod = |p: &std::path::Path, mode: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let w = World::new();
    chmod(&w.server_lock, 0o600);
    let (errs, gh) = w.refused();
    named(
        &errs,
        &[
            "server lock",
            "is not readable and writable by its group",
            "systemd-tmpfiles --create factoryctl.conf",
        ],
    );
    assert!(gh.calls().is_empty(), "GitHub was read");
    chmod(&w.server_lock, 0o660);
    chmod(w.server_lock.parent().unwrap(), 0o1700);
    let (errs, gh) = w.refused();
    named(
        &errs,
        &[
            "server lock",
            "is not usable by its group",
            "systemd-tmpfiles --create factoryctl.conf",
        ],
    );
    assert!(gh.calls().is_empty(), "GitHub was read");
}

/// Permission denied on the server lock: the driver user's group and a new login, not the
/// tmpfiles hint. At `0060` the owner, as the tests run, is denied while the group's modes are
/// whole. (Root opens any file, so there is nothing to see as root.)
#[test]
fn server_lock_denied_names_the_group() {
    use std::os::unix::fs::PermissionsExt;
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let w = World::new();
    std::fs::set_permissions(&w.server_lock, std::fs::Permissions::from_mode(0o060)).unwrap();
    let (errs, gh) = w.refused();
    named(
        &errs,
        &[
            "server lock",
            "cannot be opened",
            "must be in the group factoryctl-drivers",
            "log in again",
            "restart user@",
        ],
    );
    assert!(
        !errs.iter().any(|e| e.contains("systemd-tmpfiles")),
        "{errs:#?}"
    );
    assert!(gh.calls().is_empty(), "GitHub was read");
}

/// Permission denied on a server lock that also lacks a group mode (`0600` as the driver user
/// meets it on a server): the modes' words and the tmpfiles hint, not the group membership.
/// (Root opens any file, so there is nothing to see as root.)
#[test]
fn server_lock_denied_without_the_group_modes_names_them() {
    use std::os::unix::fs::PermissionsExt;
    if nix::unistd::geteuid().is_root() {
        return;
    }
    for mode in [0o000, 0o040] {
        let w = World::new();
        std::fs::set_permissions(&w.server_lock, std::fs::Permissions::from_mode(mode)).unwrap();
        let (errs, gh) = w.refused();
        named(
            &errs,
            &[
                "server lock",
                "is not readable and writable by its group",
                "systemd-tmpfiles",
            ],
        );
        assert!(
            !errs.iter().any(|e| e.contains("factoryctl-drivers (`")),
            "{mode:o}: {errs:#?}"
        );
        assert!(gh.calls().is_empty(), "{mode:o}: GitHub was read");
    }
}

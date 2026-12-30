#![allow(dead_code)]

pub mod commits;
pub mod links;
pub mod pins;

use factoryctl::config::{BuildConfig, HomeLookup, load_build};
use factoryctl::session::{
    Body, Interrupt, Ruling, SessionRun, SessionStarter, StartError, UpdateRun, Updated,
};
use std::fs;
use std::path::{Path, PathBuf};

/// Homes under a temporary folder: `<tmp>/home/<user>`.
pub struct TestHomes(pub PathBuf);

impl HomeLookup for TestHomes {
    fn home(&self, user: &str) -> Option<PathBuf> {
        match user {
            "builder" | "driver" => Some(self.0.join("home").join(user)),
            _ => None,
        }
    }
}

thread_local! {
    static HOME_ROOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// For a fake `ConfigMeta` whose test has no way to hand it the folder: the homes are those of
/// `fixture_build(tmp)`. Set per test thread by [`fixture_build`].
pub fn fixture_home_of(user: &str) -> Option<PathBuf> {
    HOME_ROOT.with(|r| {
        r.borrow()
            .as_ref()
            .and_then(|tmp| TestHomes(tmp.clone()).home(user))
    })
}

/// Makes [`fixture_home_of`] answer as if the accounts lived under `tmp` (another folder than
/// the build's): the account's home then differs from the declared one.
pub fn set_fixture_home_root(tmp: &Path) {
    HOME_ROOT.with(|r| *r.borrow_mut() = Some(tmp.to_path_buf()));
}

pub const FIXTURE: &str = include_str!("../fixtures/m39.toml");

/// The fixture with its homes (`/home/builder`, `/home/driver`) moved under `tmp`, where
/// [`TestHomes`] puts them: for tests that create the folders.
pub fn fixture_text(tmp: &Path) -> String {
    with_homes_under(FIXTURE, tmp)
}

/// `text` with every `/home/builder` and `/home/driver` moved under `tmp/home`.
pub fn with_homes_under(text: &str, tmp: &Path) -> String {
    let home = tmp.join("home");
    text.replace("/home/builder", &home.join("builder").display().to_string())
        .replace("/home/driver", &home.join("driver").display().to_string())
}

/// The M39 fixture, loaded with the homes under `tmp` (nothing is created).
pub fn fixture_build(tmp: &Path) -> BuildConfig {
    let dir = tmp.join("etc");
    fs::create_dir_all(&dir).unwrap();
    HOME_ROOT.with(|r| *r.borrow_mut() = Some(tmp.to_path_buf()));
    fs::write(dir.join("m39.toml"), fixture_text(tmp)).unwrap();
    load_build(&dir, "m39").unwrap()
}

/// The M39 fixture loaded as it is (`/home/builder`, `/home/driver`), for tests that touch no
/// file of the build's and use [`healthy_users`], whose homes are those.
pub fn fixture_build_declared(tmp: &Path) -> BuildConfig {
    let dir = tmp.join("etc");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("m39.toml"), FIXTURE).unwrap();
    load_build(&dir, "m39").unwrap()
}

/// The tool's own config (0.3.0, #94), the design's example values.
/// A made-up value that looks like a secret (ruling R21): a tool config refusal never shows it.
#[allow(dead_code)]
pub const SECRET: &str = "sk-ant-api03-MADEUPSECRETVALUE0000";

/// A tool config whose fourth line holds [`SECRET`] as a value of the wrong type.
#[allow(dead_code)]
pub fn tool_toml_with_secret() -> String {
    format!(
        "format = 1\n\n[logs]\nkeep_days = \"{SECRET}\"\n\n[journal]\nstop_on_write_failure = false\n"
    )
}

pub const TOOL_TOML: &str = "format = 1\n\n[logs]\nkeep_days = 90\nmax_megabytes = 1024\n\n[journal]\nkeep_days = 365\nmax_megabytes = 64\nstop_on_write_failure = false\n\n[sessions]\neffort = \"high\"\n";

/// [`TOOL_TOML`] at `<dir>/etc/factoryctl/factoryctl.toml`, as `init tool` writes it: the
/// folders 0755 and the file 0644, the test's own.
pub fn tool_config_in(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let folder = dir.join("etc/factoryctl");
    fs::create_dir_all(&folder).unwrap();
    for d in [dir.join("etc"), folder.clone()] {
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let f = folder.join("factoryctl.toml");
    fs::write(&f, TOOL_TOML).unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
    f
}

/// A watch that never interrupts: for session calls in tests that do not stop them.
pub fn no_watch() -> Option<Interrupt> {
    None
}

/// A scripted session's result, and the lines it writes to its log.
type ScriptedSession = (Result<SessionRun, StartError>, Vec<String>);
/// A scripted doctor's lines and exit code, or its error.
pub type DoctorAnswer = Result<(Vec<String>, i32), String>;
/// What [`FakeStarter::at_session`] runs.
type AtSession = Box<dyn FnOnce() + Send>;
/// A scripted `update`'s result.
pub type UpdateAnswer = Result<UpdateRun, StartError>;

/// A scripted `SessionStarter` for the driver's tests: each `session` call takes the next
/// scripted run (and writes its lines to the log), each `doctor` call the next scripted answer;
/// a call with nothing scripted is an `Err`. Every `session` call is recorded as `(build, area)`.
pub struct FakeStarter {
    runs: std::sync::Mutex<std::collections::VecDeque<ScriptedSession>>,
    doctors: std::sync::Mutex<std::collections::VecDeque<DoctorAnswer>>,
    calls: std::sync::Mutex<Vec<(String, String)>>,
    /// The body each `session` call was given, in order.
    bodies: std::sync::Mutex<Vec<Body>>,
    /// When set, any `doctor` call panics: a test proving no doctor connection is made.
    doctor_panics: std::sync::atomic::AtomicBool,
    /// Scripted answers of `doctor_watched`; when none is left, it asks `doctor`.
    doctor_runs: std::sync::Mutex<std::collections::VecDeque<factoryctl::session::DoctorRun>>,
    /// How many times `doctor_watched` was called.
    pub doctor_watched_calls: std::sync::atomic::AtomicUsize,
    /// Whether the last session call could not reach the socket: an unscripted doctor request
    /// cannot reach it either.
    unreachable: std::sync::atomic::AtomicBool,
    /// Scripted answers of `update`; when none is left, the checkout was up to date already.
    updates: std::sync::Mutex<std::collections::VecDeque<UpdateAnswer>>,
    /// How many times `update` was called.
    update_calls: std::sync::atomic::AtomicUsize,
    update_areas: std::sync::Mutex<Vec<String>>,
    /// Run once, as the next `session` call starts.
    at_session: std::sync::Mutex<Option<AtSession>>,
}

impl FakeStarter {
    pub fn new() -> Self {
        FakeStarter {
            runs: Default::default(),
            doctors: Default::default(),
            calls: Default::default(),
            bodies: Default::default(),
            doctor_panics: Default::default(),
            doctor_runs: Default::default(),
            doctor_watched_calls: Default::default(),
            unreachable: Default::default(),
            updates: Default::default(),
            update_calls: Default::default(),
            update_areas: Default::default(),
            at_session: Default::default(),
        }
    }

    /// As the next `session` call starts, `f` is run: for what happens after the update before
    /// the session (an accept request given then goes with the session, not with the update).
    pub fn at_session(&self, f: impl FnOnce() + Send + 'static) {
        *self.at_session.lock().unwrap() = Some(Box::new(f));
    }

    /// The next `update` call answers `answer`, with nothing accepted.
    pub fn push_update(&self, answer: Result<Updated, String>) {
        self.push_update_run(Ok(UpdateRun {
            accepted: None,
            answer,
            unjournaled: None,
            worktree: None,
        }));
    }

    /// The next `update` call returns `run`.
    pub fn push_update_run(&self, run: UpdateAnswer) {
        self.updates.lock().unwrap().push_back(run);
    }

    /// The area of every `update` call so far, in order.
    #[allow(dead_code)]
    pub fn update_areas(&self) -> Vec<String> {
        self.update_areas.lock().unwrap().clone()
    }

    /// How many times `update` was called.
    pub fn update_count(&self) -> usize {
        self.update_calls.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The next `doctor_watched` call answers `run`.
    pub fn push_doctor_run(&self, run: factoryctl::session::DoctorRun) {
        self.doctor_runs.lock().unwrap().push_back(run);
    }

    /// How many times `doctor_watched` was called.
    pub fn doctor_watched_count(&self) -> usize {
        self.doctor_watched_calls
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// From now on, a `doctor` call panics.
    pub fn panic_on_doctor(&self) {
        self.doctor_panics
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The next session ends with `run`, after writing `lines` (each with a `\n`) to its log.
    pub fn push_session(&self, run: SessionRun, lines: &[&str]) {
        let lines = lines.iter().map(|l| l.to_string()).collect();
        self.runs.lock().unwrap().push_back((Ok(run), lines));
    }

    /// The next session call fails with `err` before connecting (no session ran).
    pub fn push_session_err(&self, err: &str) {
        self.runs
            .lock()
            .unwrap()
            .push_back((Err(StartError::NotConnected(err.to_string())), Vec::new()));
    }

    /// The next session call fails with `err` after the request was sent (a session may have
    /// run).
    pub fn push_session_err_after(&self, err: &str) {
        self.runs
            .lock()
            .unwrap()
            .push_back((Err(StartError::AfterConnect(err.to_string())), Vec::new()));
    }

    pub fn push_doctor(&self, answer: DoctorAnswer) {
        self.doctors.lock().unwrap().push_back(answer);
    }

    /// The `(build, area)` of every session call so far, in order.
    pub fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }

    /// The body every session call so far was given, in order.
    pub fn bodies(&self) -> Vec<Body> {
        self.bodies.lock().unwrap().clone()
    }

    /// The rulings every session call so far was given, in order.
    pub fn rulings(&self) -> Vec<Vec<Ruling>> {
        let bodies = self.bodies.lock().unwrap();
        bodies.iter().map(|b| b.rulings.clone()).collect()
    }
}

impl Default for FakeStarter {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionStarter for FakeStarter {
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        _watch: &dyn Fn() -> Option<Interrupt>,
        _now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        self.calls
            .lock()
            .unwrap()
            .push((build.to_string(), area.to_string()));
        self.bodies.lock().unwrap().push(body.clone());
        if let Some(f) = self.at_session.lock().unwrap().take() {
            f();
        }
        let Some((run, lines)) = self.runs.lock().unwrap().pop_front() else {
            return Err(StartError::NotConnected(format!(
                "FakeStarter: no session scripted for {build} {area}"
            )));
        };
        self.unreachable.store(
            matches!(run, Err(StartError::NotConnected(_))),
            std::sync::atomic::Ordering::SeqCst,
        );
        if !lines.is_empty() {
            use std::io::Write;
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .unwrap();
            for line in lines {
                writeln!(f, "{line}").unwrap();
            }
        }
        run
    }

    fn update(
        &self,
        _build: &str,
        area: &str,
        _watch: &dyn Fn() -> Option<Interrupt>,
        _now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.update_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.update_areas.lock().unwrap().push(area.to_string());
        self.updates
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(UpdateRun {
                accepted: None,
                answer: Ok(Updated::Current),
                unjournaled: None,
                worktree: None,
            }))
    }

    fn send_buffer(&self) -> Option<usize> {
        Some(393216)
    }

    fn doctor_watched(
        &self,
        build: &str,
        _watch: &dyn Fn() -> Option<Interrupt>,
        _now: &dyn Fn() -> String,
    ) -> factoryctl::session::DoctorRun {
        self.doctor_watched_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(run) = self.doctor_runs.lock().unwrap().pop_front() {
            return run;
        }
        // Nothing scripted at all: every row of the fixture's passes (the driver's login check
        // after each session, 0.2.0, Task 15).
        if self.doctors.lock().unwrap().is_empty() {
            // ... unless the socket is dead: the doctor request cannot reach it either.
            if self.unreachable.load(std::sync::atomic::Ordering::SeqCst) {
                return factoryctl::session::DoctorRun {
                    accepted: None,
                    result: Err(factoryctl::session::DoctorFailure::Failed(
                        "FakeStarter: cannot connect to the session socket".into(),
                    )),
                    unjournaled: None,
                };
            }
            return fixture_rows_pass();
        }
        factoryctl::session::DoctorRun {
            accepted: None,
            result: self
                .doctor(build)
                .map_err(factoryctl::session::DoctorFailure::Failed),
            unjournaled: None,
        }
    }

    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        assert!(
            !self.doctor_panics.load(std::sync::atomic::Ordering::SeqCst),
            "FakeStarter: doctor called for {build}, which must not connect"
        );
        self.doctors
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(format!("FakeStarter: no doctor scripted for {build}")))
    }
}

/// The build user's `doctor` rows the M39 fixture makes, in its order.
pub const FIXTURE_ROWS: [&str; 9] = [
    "claude login",
    "organisation policy",
    "gh login",
    "signing",
    "deploy key Consultologist/Consultologist-Blazor",
    "deploy key Consultologist/consultologist-agents",
    "deploy key Consultologist/consultologist-package-format",
    "deploy key Consultologist/consultologist-provenance",
    "playwright-browser",
];

/// The fixture's rows, each `✓`, exit 0.
pub fn fixture_rows_pass() -> factoryctl::session::DoctorRun {
    factoryctl::session::DoctorRun {
        accepted: None,
        result: Ok((FIXTURE_ROWS.iter().map(|r| format!("✓ {r}")).collect(), 0)),
        unjournaled: None,
    }
}

/// A table of accounts and groups for the doctor's `Users` seam.
pub struct FakeUsers {
    pub users: Vec<factoryctl::doctor::sys::UserInfo>,
    /// (name, gid, supplementary members)
    pub groups: Vec<(String, u32, Vec<String>)>,
}

impl factoryctl::doctor::sys::Users for FakeUsers {
    fn user(&self, name: &str) -> Option<factoryctl::doctor::sys::UserInfo> {
        self.users.iter().find(|u| u.name == name).cloned()
    }
    fn group_gid(&self, name: &str) -> Option<u32> {
        self.groups.iter().find(|g| g.0 == name).map(|g| g.1)
    }
    fn group_name(&self, gid: u32) -> Option<String> {
        self.groups.iter().find(|g| g.1 == gid).map(|g| g.0.clone())
    }
    fn groups_of(&self, user: &factoryctl::doctor::sys::UserInfo) -> Vec<u32> {
        let mut all = vec![user.gid];
        for g in &self.groups {
            if g.2.contains(&user.name) && !all.contains(&g.1) {
                all.push(g.1);
            }
        }
        all
    }
}

/// The healthy table: `driver` (1001, group 1001, in `factoryctl-drivers` 900) and `builder`
/// (1002, group 1002).
pub fn healthy_users() -> FakeUsers {
    let u = |name: &str, uid: u32| factoryctl::doctor::sys::UserInfo {
        name: name.into(),
        uid,
        gid: uid,
        home: PathBuf::from("/home").join(name),
    };
    FakeUsers {
        users: vec![u("driver", 1001), u("builder", 1002)],
        groups: vec![
            ("driver".into(), 1001, vec![]),
            ("builder".into(), 1002, vec![]),
            ("factoryctl-drivers".into(), 900, vec!["driver".into()]),
        ],
    }
}

/// A `Runner` for the doctor's tests answering each command line (its words joined by one
/// space) as scripted; a line with nothing scripted is an `Err` naming it. Every call is
/// recorded.
#[derive(Default)]
pub struct ScriptedRunner {
    answers: Vec<(String, Result<factoryctl::doctor::sys::Ran, String>)>,
    pub calls: std::sync::Mutex<Vec<String>>,
}

impl ScriptedRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// From now on `argv` exits with `code`, having printed `stdout`.
    pub fn answer(&mut self, argv: &str, code: i32, stdout: &str) {
        self.set(
            argv,
            Ok(factoryctl::doctor::sys::Ran {
                code: Some(code),
                stdout: stdout.to_string(),
                stderr: String::new(),
            }),
        );
    }

    /// From now on `argv` ends with `code` (none: killed), having printed `stderr`.
    pub fn ran(&mut self, argv: &str, code: Option<i32>, stderr: &str) {
        self.set(
            argv,
            Ok(factoryctl::doctor::sys::Ran {
                code,
                stdout: String::new(),
                stderr: stderr.to_string(),
            }),
        );
    }

    /// From now on `argv` cannot be run: the runner's `Err` is `err`.
    pub fn error(&mut self, argv: &str, err: &str) {
        self.set(argv, Err(err.to_string()));
    }

    fn set(&mut self, argv: &str, ans: Result<factoryctl::doctor::sys::Ran, String>) {
        self.answers.retain(|(a, _)| a != argv);
        self.answers.push((argv.to_string(), ans));
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl factoryctl::doctor::sys::Runner for ScriptedRunner {
    fn run(&self, argv: &[&str]) -> Result<factoryctl::doctor::sys::Ran, String> {
        let line = argv.join(" ");
        self.calls.lock().unwrap().push(line.clone());
        self.answers
            .iter()
            .find(|(a, _)| *a == line)
            .map(|(_, ans)| ans.clone())
            .unwrap_or_else(|| Err(format!("ScriptedRunner: nothing scripted for {line}")))
    }
}

/// The credential files as `run`'s `credentials` check sees them: a table of what `lstat` says,
/// every path not in it a healthy credential (a regular file of root's, `0600`). It can only
/// `lstat`, so a check that opened a file or listed a folder would not compile against it; the
/// paths asked for are recorded.
#[derive(Default)]
pub struct FakeFiles {
    table: std::cell::RefCell<
        Vec<(
            std::path::PathBuf,
            Result<factoryctl::driver::FileFacts, std::io::ErrorKind>,
        )>,
    >,
    pub asked: std::cell::RefCell<Vec<std::path::PathBuf>>,
}

impl FakeFiles {
    pub fn set(
        &self,
        path: &Path,
        answer: Result<factoryctl::driver::FileFacts, std::io::ErrorKind>,
    ) {
        let mut t = self.table.borrow_mut();
        t.retain(|(p, _)| p != path);
        t.push((path.to_path_buf(), answer));
    }
    pub fn healthy() -> factoryctl::driver::FileFacts {
        factoryctl::driver::FileFacts {
            kind: factoryctl::driver::FileKind::File,
            uid: 0,
            mode: 0o600,
        }
    }
}

impl factoryctl::driver::Lstat for FakeFiles {
    fn lstat(&self, path: &Path) -> std::io::Result<factoryctl::driver::FileFacts> {
        self.asked.borrow_mut().push(path.to_path_buf());
        match self.table.borrow().iter().find(|(p, _)| p == path) {
            Some((_, Ok(f))) => Ok(*f),
            Some((_, Err(k))) => Err(std::io::Error::from(*k)),
            None => Ok(FakeFiles::healthy()),
        }
    }
}

/// The build user (`builder`, uid 1002) neither lingering nor with a user manager running.
pub fn no_user_manager() -> factoryctl::user_manager::Facts {
    factoryctl::user_manager::Facts {
        linger: Ok(false),
        unit_name: "user@1002.service".into(),
        unit: Ok(factoryctl::user_manager::UnitState {
            load: "loaded".into(),
            active: "inactive".into(),
        }),
    }
}

/// The user-manager facts that must stop `doctor`, `run` and the root step (Task 17), each with
/// words its message must hold; then the ones that pass.
#[allow(clippy::type_complexity)]
pub fn user_manager_cases() -> (
    Vec<(
        &'static str,
        factoryctl::user_manager::Facts,
        &'static [&'static str],
    )>,
    Vec<(&'static str, factoryctl::user_manager::Facts)>,
) {
    use factoryctl::user_manager::{Facts, UnitState};
    let unit = |load: &str, active: &str| {
        Ok(UnitState {
            load: load.into(),
            active: active.into(),
        })
    };
    let f = |linger, unit| Facts {
        linger,
        unit_name: "user@1002.service".into(),
        unit,
    };
    let fail: Vec<(&'static str, Facts, &'static [&'static str])> = vec![
        (
            "linger file",
            f(Ok(true), unit("loaded", "inactive")),
            &["builder", "sudo loginctl disable-linger builder"],
        ),
        (
            "active",
            f(Ok(false), unit("loaded", "active")),
            &["user@1002.service", "sudo loginctl terminate-user builder"],
        ),
        (
            "activating",
            f(Ok(false), unit("loaded", "activating")),
            &["user@1002.service", "sudo loginctl terminate-user builder"],
        ),
        (
            "both",
            f(Ok(true), unit("loaded", "active")),
            &["sudo loginctl disable-linger builder"],
        ),
        (
            "linger unreadable",
            f(Err("Permission denied".into()), unit("loaded", "inactive")),
            &["builder", "Permission denied"],
        ),
        (
            "unit unreadable",
            f(Ok(false), Err("systemctl: no bus".into())),
            &["user@1002.service", "systemctl: no bus"],
        ),
    ];
    let pass = vec![
        ("neither", f(Ok(false), unit("loaded", "inactive"))),
        ("failed", f(Ok(false), unit("loaded", "failed"))),
        ("not loaded", f(Ok(false), unit("not-found", "inactive"))),
    ];
    (fail, pass)
}

// ---- two builds kept apart (0.4.0, choice 8, #85) ----

/// A second build's config, `par`, apart from [`fixture_build`]`(tmp)`'s in every way choice 8
/// checks: its own accounts (`builder2`, `driver2`) and homes, folders and repositories.
pub fn par_text(tmp: &Path) -> String {
    par_text_beside(&with_homes_under(FIXTURE, tmp), &tmp.join("home"))
}

/// [`par_text`] beside `m39`, the fixture's text whose homes are `<home>/builder` and
/// `<home>/driver`.
pub fn par_text_beside(m39: &str, home: &Path) -> String {
    let (b, d) = (home.join("builder"), home.join("driver"));
    m39.replace(
        &b.display().to_string(),
        &home.join("builder2").display().to_string(),
    )
    .replace(
        &d.display().to_string(),
        &home.join("driver2").display().to_string(),
    )
    .replace("user = \"builder\"", "user = \"builder2\"")
    .replace("user = \"driver\"", "user = \"driver2\"")
    .replace("Consultologist/Consultologist-Blazor", "Consultologist/par")
    .replace("Consultologist/consultologist-", "Consultologist/par-")
}

/// `text` loaded as the build `par`.
pub fn par_from(text: &str) -> BuildConfig {
    factoryctl::config::parse_build("par", text, Path::new("par.toml")).unwrap()
}

/// `par`'s accounts added to `users`: `builder2` (1003) and `driver2` (1004, in
/// `factoryctl-drivers`), each with a group of its own.
pub fn add_par_users(users: &mut FakeUsers) {
    for (name, id) in [("builder2", 1003), ("driver2", 1004)] {
        users.users.push(factoryctl::doctor::sys::UserInfo {
            name: name.into(),
            uid: id,
            gid: id,
            home: PathBuf::from("/home").join(name),
        });
        users.groups.push((name.into(), id, vec![]));
    }
    if let Some(g) = users
        .groups
        .iter_mut()
        .find(|g| g.0 == "factoryctl-drivers")
    {
        g.2.push("driver2".into());
    }
}

/// One clash of choice 8: its name, `par`'s config text, what it does to the accounts (after
/// [`add_par_users`]), and words the refusal must hold besides both configs' names.
pub type Clash = (
    &'static str,
    String,
    fn(&mut FakeUsers),
    &'static [&'static str],
);

/// Every clash of choice 8 between [`fixture_build`]`(tmp)` (`m39`) and a `par` config, each
/// alone (as far as a valid config allows: a folder shared means a home's bind shared).
pub fn clashes(tmp: &Path) -> Vec<Clash> {
    clashes_beside(&with_homes_under(FIXTURE, tmp), &tmp.join("home"))
}

/// [`clashes`] beside `m39`, as [`par_text_beside`].
pub fn clashes_beside(m39: &str, home: &Path) -> Vec<Clash> {
    let apart = par_text_beside(m39, home);
    let a_home = home.join("builder").display().to_string();
    let b_home = home.join("builder2").display().to_string();
    fn none(_: &mut FakeUsers) {}
    fn same_uid(u: &mut FakeUsers) {
        // builder2 has the driver's user id.
        if let Some(x) = u.users.iter_mut().find(|x| x.name == "builder2") {
            x.uid = 1001;
        }
    }
    fn par_builder_in_drivers(u: &mut FakeUsers) {
        if let Some(g) = u.groups.iter_mut().find(|g| g.0 == "factoryctl-drivers") {
            g.2.push("builder2".into());
        }
    }
    fn shared_group(u: &mut FakeUsers) {
        u.groups.push((
            "shared".into(),
            950,
            vec!["builder".into(), "driver2".into()],
        ));
    }
    vec![
        (
            "a shared build user",
            apart.replace("user = \"builder2\"", "user = \"builder\""),
            none,
            &["accounts.build.user of m39 is accounts.build.user of par"],
        ),
        (
            "a shared driver user",
            apart.replace("user = \"driver2\"", "user = \"driver\""),
            none,
            &["accounts.driver.user of m39 is accounts.driver.user of par"],
        ),
        (
            "this driver user is par's build user",
            apart.replace(
                "build = { user = \"builder2\"",
                "build = { user = \"driver\"",
            ),
            none,
            &["accounts.driver.user of m39 is accounts.build.user of par"],
        ),
        (
            "this build user is par's driver user",
            apart.replace(
                "driver = { user = \"driver2\"",
                "driver = { user = \"builder\"",
            ),
            none,
            &["accounts.build.user of m39 is accounts.driver.user of par"],
        ),
        (
            "this driver user is par's build user by user id",
            apart.clone(),
            same_uid,
            &["accounts.driver.user of m39 and accounts.build.user of par are one account"],
        ),
        (
            "this build user shares a group with par's driver user",
            apart.clone(),
            shared_group,
            &["accounts.build.user of m39 and accounts.driver.user of par share the group shared"],
        ),
        (
            "par's build user in factoryctl-drivers",
            apart.clone(),
            par_builder_in_drivers,
            &[
                "accounts.driver.user of m39 and accounts.build.user of par share the group factoryctl-drivers",
            ],
        ),
        (
            "overlapping folders",
            // par's folders in m39's build home.
            apart.replace(&b_home, &a_home),
            none,
            &[
                "build.checkout of m39 overlaps build.checkout of par",
                "build.worktrees of m39 overlaps",
                "home.binds entry 1 of m39 overlaps",
            ],
        ),
        (
            "the same repository",
            apart.replace(
                "Consultologist/par\"",
                "Consultologist/Consultologist-Blazor\"",
            ),
            none,
            &["build.repository of m39 is build.repository of par"],
        ),
        (
            "a content repository shared",
            apart.replace(
                "Consultologist/par-agents",
                "Consultologist/consultologist-agents",
            ),
            none,
            &[
                "content_repositories.\"Consultologist/consultologist-agents\" of m39 is \
                 content_repositories.\"Consultologist/consultologist-agents\" of par",
            ],
        ),
    ]
}

/// The server lock's folder and file as the package's tmpfiles.d makes them (choice 3, #80), in
/// `dir`: `<dir>/factoryctl-drivers` mode 1770 and `server.lock` in it mode 0660, both the test
/// user's (a test's `owner`). Returns the file's path.
pub fn server_lock_in(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let folder = dir.join("factoryctl-drivers");
    fs::create_dir_all(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o1770)).unwrap();
    let f = folder.join("server.lock");
    fs::write(&f, "").unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o660)).unwrap();
    f
}

/// The server lock at `path`, checked against the test user as its owner.
pub fn server_lock_at(path: &Path) -> factoryctl::state::lock::ServerLockAt<'_> {
    factoryctl::state::lock::ServerLockAt {
        path,
        owner: nix::unistd::getuid().as_raw(),
        group: None,
    }
}

/// A server lock for tests whose command never reads it: under cargo's temporary folder for
/// tests (never this machine's `/run/factoryctl-drivers`), and never made.
pub fn unused_server_lock() -> factoryctl::state::lock::ServerLockAt<'static> {
    factoryctl::state::lock::ServerLockAt {
        path: Path::new(concat!(
            env!("CARGO_TARGET_TMPDIR"),
            "/unused-server-lock/server.lock"
        )),
        owner: nix::unistd::getuid().as_raw(),
        group: None,
    }
}

/// The comparison the gate reads for the merge base of a pull request at `head` (0.5.0, #83), with
/// the integration branch at `newest`.
pub fn merge_base_path(cfg: &BuildConfig, newest: &str, head: &str) -> String {
    format!(
        "repos/{}/compare/{newest}...{head}?per_page=1",
        cfg.repository
    )
}

/// The comparison of `newest`, the integration branch's newest commit, with `head` names the pins'
/// merge base [`pins::PIN_BASE`] (0.5.0, #83).
pub fn merge_base_at(
    gh: &mut factoryctl::github::fake::FakeGh,
    cfg: &BuildConfig,
    newest: &str,
    head: &str,
) {
    gh.on(
        factoryctl::github::Method::Get,
        &merge_base_path(cfg, newest, head),
        Ok(serde_json::json!({"merge_base_commit": {"sha": pins::PIN_BASE}})),
    );
}

/// What the gate reads for the paths a pull request at `head` changes (0.5.0, #83), with the
/// integration branch at `newest`: the branch, when it is not scripted yet; the comparison, naming
/// the pins' merge base [`pins::PIN_BASE`]; and the trees of that merge base and of `head`, each
/// empty when it is not scripted yet (the pins' scripts, [`pins::no_pins`] and [`pins::trees`],
/// hold the same trees, so every check reads one tree for one commit).
pub fn trees(
    gh: &mut factoryctl::github::fake::FakeGh,
    cfg: &BuildConfig,
    newest: &str,
    head: &str,
) {
    use factoryctl::github::Method;
    let r = format!("repos/{}", cfg.repository);
    if !gh.has(
        Method::Get,
        &format!("{r}/branches/{}", cfg.integration_branch),
    ) {
        pins::branch_at(gh, &cfg.repository, &cfg.integration_branch, newest);
    }
    merge_base_at(gh, cfg, newest, head);
    for commit in [pins::PIN_BASE, head] {
        if !gh.has(Method::Get, &format!("{r}/git/commits/{commit}")) {
            pins::tree(gh, cfg, commit, vec![]);
        }
    }
}

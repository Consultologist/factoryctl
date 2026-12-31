//! The checks `run` makes before its loop (docs/04 `run`, "Before the loop", checks 1 to 11;
//! exit 5 when any fails). Each problem is named with what to do about it.
//!
//! Order: the config and the user (check 1), with the tool's own config (0.3.0, #94); the run
//! lock (check 2), whose failure ends the checks at once so that a second driver reads and
//! changes nothing; whether the config is still the one the run read before it held the lock,
//! which ends them too; then every other check,
//! collecting every failure; and only when all of them passed, the two that write to GitHub
//! (the integration branch, check 7, and the labels, check 11). Nothing is written to the state
//! folder: the driver writes there only once preflight has returned the lock. A refusal after the
//! lock hands the lock back, so the caller can write `run_ended` (`setup`) while it holds it.

use std::cell::Cell;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::config::{BuildConfig, DRIVERS_GROUP, HomeLookup, check_accounts};
use crate::config::{effort_in_force, effort_text};
use crate::github::writes::{ensure_integration_branch, ensure_labels, token_login};
use crate::github::{Gh, GhError, Method};
use crate::repo_checks::{check_branch_rules, check_hash_algorithm, check_tag_ruleset};
use crate::session::{DOCTOR_ACCEPTED, SessionStarter, socket_path};
use crate::state::{
    Counts, RunLock, StateError, StatePaths, Stop, StopMode, lock, read_accept_request, read_stop,
};
use crate::tamper::{Checked, TamperFailure};

use super::plan::check_plan_commits;
use super::{ProcessProbe, Tamper};

/// The variable that would move sessions' billing to the API (docs/04 check 3).
const API_KEY: &str = "ANTHROPIC_API_KEY";

/// What `lstat` says of a path, for the `credentials` check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFacts {
    pub kind: FileKind,
    pub uid: u32,
    /// The permission bits (`st_mode & 0o7777`).
    pub mode: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    File,
    Link,
    Other,
}

/// `lstat` and nothing else: the `credentials` check can name a file and never open one or list
/// a folder, because this is all it is given.
pub trait Lstat {
    fn lstat(&self, path: &Path) -> io::Result<FileFacts>;
}

pub struct SystemLstat;

impl Lstat for SystemLstat {
    fn lstat(&self, path: &Path) -> io::Result<FileFacts> {
        let m = std::fs::symlink_metadata(path)?;
        let t = m.file_type();
        let kind = if t.is_symlink() {
            FileKind::Link
        } else if t.is_file() {
            FileKind::File
        } else {
            FileKind::Other
        };
        Ok(FileFacts {
            kind,
            uid: m.uid(),
            mode: m.mode() & 0o7777,
        })
    }
}

/// What preflight needs to know about the config file and the users.
pub trait ConfigMeta {
    /// The owner uid and the mode (`st_mode`, with the file type bits) of a file or folder,
    /// following symbolic links.
    fn owner_and_mode(&self, path: &Path) -> io::Result<(u32, u32)>;
    /// Whether `path` itself is a symbolic link (`lstat`). The default asks the file system,
    /// so an implementation that does not override it still gets the real answer, never a
    /// pass.
    fn is_symlink(&self, path: &Path) -> io::Result<bool> {
        std::fs::symlink_metadata(path).map(|m| m.file_type().is_symlink())
    }
    /// The uid of a user by name; `None` when there is no such user (or it cannot be told).
    fn uid_of(&self, user: &str) -> Option<u32>;
    /// [`uid_of`](Self::uid_of), but a failed lookup is an error, not a missing user. The
    /// default trusts `uid_of`.
    fn uid_lookup(&self, user: &str) -> Result<Option<u32>, String> {
        Ok(self.uid_of(user))
    }
    /// A user's home by name; `None` when there is no such user. [`check_accounts`] compares it
    /// with the home the config declares.
    fn home_of(&self, user: &str) -> Option<std::path::PathBuf>;
    /// The uid this process runs as.
    fn current_uid(&self) -> u32;
}

/// A [`ConfigMeta`] as the home lookup of [`check_accounts`].
struct MetaHomes<'a>(&'a dyn ConfigMeta);

impl HomeLookup for MetaHomes<'_> {
    fn home(&self, user: &str) -> Option<std::path::PathBuf> {
        self.0.home_of(user)
    }
}

/// The real metadata: `stat` (following links, as reading the config does), `lstat` for links
/// (the trait's default), the user database and `getuid`.
pub struct SystemMeta;

impl ConfigMeta for SystemMeta {
    fn owner_and_mode(&self, path: &Path) -> io::Result<(u32, u32)> {
        let m = std::fs::metadata(path)?;
        Ok((m.uid(), m.mode()))
    }
    fn uid_of(&self, user: &str) -> Option<u32> {
        match nix::unistd::User::from_name(user) {
            Ok(Some(u)) => Some(u.uid.as_raw()),
            _ => None,
        }
    }
    fn uid_lookup(&self, user: &str) -> Result<Option<u32>, String> {
        match nix::unistd::User::from_name(user) {
            Ok(found) => Ok(found.map(|u| u.uid.as_raw())),
            Err(e) => Err(format!(
                "Cannot look up the user {user}: {e}. Check the system's user database (the \
                 name service and its logs), then run this again."
            )),
        }
    }
    fn home_of(&self, user: &str) -> Option<std::path::PathBuf> {
        match nix::unistd::User::from_name(user) {
            Ok(Some(u)) => Some(u.dir),
            _ => None,
        }
    }
    fn current_uid(&self) -> u32 {
        nix::unistd::getuid().as_raw()
    }
}

/// What preflight checks with. Every dependency is a reference, so tests pass fakes.
pub struct Preflight<'a> {
    pub gh: &'a dyn Gh,
    pub starter: &'a dyn SessionStarter,
    pub probe: &'a dyn ProcessProbe,
    pub tamper: &'a dyn Tamper,
    pub cfg: &'a BuildConfig,
    pub paths: &'a StatePaths,
    /// The build's config file, `/etc/factoryctl/builds/<build>.toml`.
    pub config_path: &'a Path,
    /// Where the lock is taken: `/run/user/<uid>/factoryctl` in production.
    pub lock_dir: &'a Path,
    /// How the `credentials` check looks at the credential files: `lstat` by name.
    pub files: &'a dyn Lstat,
    /// The builds' settings folders' parent, `SETTINGS_ROOT` in production: the build's own
    /// managed settings are `<it>/<build>`, checked from `tool_root` with `tool_owner`.
    pub settings_root: &'a Path,
    /// The `gh` program the driver runs, checked by the `gh` row: `/usr/bin/gh` in production.
    pub gh_program: &'a Path,
    /// Where `gh_program` is looked for: `/` in production, a test's folder in tests.
    pub tool_root: &'a Path,
    /// Who `gh` and its folders must belong to: 0 in production.
    pub tool_owner: u32,
    /// The accounts and their groups: the build user must share no group with the driver user
    /// and not be in `factoryctl-drivers` (R2-8).
    pub users: &'a dyn crate::doctor::sys::Users,
    /// The tool's own config, [`TOOL_CONFIG`](crate::config::tool::TOOL_CONFIG) in production
    /// (0.3.0, #94): without a valid one `run` does not start.
    pub tool_config: &'a Path,
    /// Who the tool's config and its folders must belong to: 0 in production.
    pub tool_config_owner: u32,
    /// Every other installed build's config, which this build's must be apart from (choice 8,
    /// #85; [`check_builds_apart`](crate::config::check_builds_apart)).
    pub others: &'a [BuildConfig],
    /// The server lock (choice 3, #80), [`ServerLockAt::installed`](lock::ServerLockAt::installed)
    /// in production: taken after the build's run lock, so one build runs at a time.
    pub server_lock: lock::ServerLockAt<'a>,
}

/// Why the checks refused the run.
#[derive(Debug)]
pub struct Refusal {
    /// Every problem found, each naming what to do.
    pub problems: Vec<String>,
    /// The run lock, when the problems were found after it was taken (check 1 and the lock
    /// itself come before it): held until the caller drops it, so `run_ended` is written under
    /// it. `None` means nothing may be written.
    pub lock: Option<RunLock>,
    /// Every problem is of a kind that may clear by itself: the session socket's doctor not
    /// answering, or a GitHub read error in checks 5, 9 and 10 or the token's login. Never true
    /// without the lock.
    pub transient: bool,
}

impl Refusal {
    fn before_lock(problems: Vec<String>) -> Refusal {
        Refusal {
            problems,
            lock: None,
            transient: false,
        }
    }
}

/// One problem a check found, named for doctor's line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The check's name, one of `READ_ONLY_CHECKS` (or `session socket` or `approved plans`,
    /// run's alone).
    pub check: &'static str,
    /// What is wrong and what to do, as `run` prints it.
    pub problem: String,
    /// The problem may clear by itself (a GitHub read error, the socket not answering).
    pub transient: bool,
    /// Not a problem: `run` starts all the same, and `doctor` shows it as `!`.
    pub warning: bool,
    /// Not a problem either: `problem` is the detail `doctor` shows after the check's `✓`.
    pub pass: bool,
}

/// The problems found after the lock, each named by the check that found it.
#[derive(Default)]
struct Found {
    problems: Vec<Named>,
    /// What `doctor` warns of and `run` passes, apart from the problems so none can refuse a run.
    warnings: Vec<Named>,
    /// The check now running, which names what it pushes.
    current: &'static str,
}

impl Found {
    /// A problem that will not clear by itself.
    fn push(&mut self, problem: String) {
        self.problems.push(Named {
            check: self.current,
            problem,
            transient: false,
            warning: false,
            pass: false,
        });
    }
    /// Something `doctor` shows as `!`, and that does not keep `run` from starting.
    fn warn(&mut self, warning: String) {
        self.warnings.push(Named {
            check: self.current,
            problem: warning,
            transient: false,
            warning: true,
            pass: false,
        });
    }
    /// A problem that may clear by itself (a GitHub read error, the socket not answering).
    fn push_transient(&mut self, problem: String) {
        self.problems.push(Named {
            check: self.current,
            problem,
            transient: true,
            warning: false,
            pass: false,
        });
    }
    fn extend(&mut self, problems: Vec<String>, transient: bool) {
        for p in problems {
            if transient {
                self.push_transient(p);
            } else {
                self.push(p);
            }
        }
    }
    fn is_empty(&self) -> bool {
        self.problems.is_empty()
    }
    fn refusal(self, lock: RunLock) -> Refusal {
        Refusal {
            transient: self.problems.iter().all(|n| n.transient),
            problems: self.problems.into_iter().map(|n| n.problem).collect(),
            lock: Some(lock),
        }
    }
}

/// One of the checks made after the lock: it pushes its problems to the `Found` it is given.
type CheckFn = fn(&Preflight, &dyn Fn(&str) -> Option<String>, &mut Found);

/// A check after the lock, named; `read_only` when `doctor` makes it too as one of its `run` rows
/// (it takes no lock, reaches no session socket and writes nothing).
struct Check {
    name: &'static str,
    run: CheckFn,
    read_only: bool,
}

/// The checks after the lock, in run's order. `preflight` makes every one; `read_only_checks`
/// makes the `read_only` ones, from this same list, so the two cannot drift.
const CHECKS: &[Check] = &[
    Check {
        name: "api key",
        run: api_key,
        read_only: true,
    },
    Check {
        name: "claude version",
        run: claude_version,
        read_only: true,
    },
    Check {
        name: "session settings",
        run: session_settings,
        read_only: true,
    },
    Check {
        name: "credentials",
        run: credentials,
        read_only: true,
    },
    Check {
        name: "gh",
        run: gh_program,
        read_only: true,
    },
    Check {
        name: "checkout",
        run: checkout,
        read_only: true,
    },
    Check {
        name: "session socket",
        run: sessions_side,
        read_only: false,
    },
    Check {
        name: "driver token",
        run: repo_read,
        read_only: true,
    },
    Check {
        name: "stop file",
        run: stop_file,
        read_only: true,
    },
    Check {
        name: "user manager",
        run: user_manager,
        read_only: true,
    },
    Check {
        name: "processes",
        run: processes,
        read_only: true,
    },
    Check {
        name: "rulesets",
        run: branch_rules,
        read_only: true,
    },
    Check {
        name: "tag ruleset",
        run: tag_ruleset,
        read_only: true,
    },
    Check {
        name: "hash algorithm",
        run: hash_algorithm,
        read_only: true,
    },
    Check {
        name: "tamper",
        run: tamper,
        read_only: true,
    },
    // Not among `doctor`'s `run` rows: a row of its own shows the plans.
    Check {
        name: "approved plans",
        run: approved_plans,
        read_only: false,
    },
    Check {
        name: "token owner",
        run: driver_token,
        read_only: true,
    },
    Check {
        name: "session counts",
        run: session_counts,
        read_only: true,
    },
];

/// The name of check 1's problems (the config's trust and the user).
const CONFIG: &str = "config";
/// The name of the tool config's problems, checked with check 1 (0.3.0, #94).
const TOOL_CONFIG_CHECK: &str = "tool config";

/// The names, in order, for doctor to print a ✓ for each check without problems: `config`,
/// `tool config`, then the `read_only` entries of `CHECKS` (a test holds the two equal).
pub const READ_ONLY_CHECKS: &[&str] = &[
    "config",
    "tool config",
    "api key",
    "claude version",
    "session settings",
    "credentials",
    "gh",
    "checkout",
    "driver token",
    "stop file",
    "user manager",
    "processes",
    "rulesets",
    "tag ruleset",
    "hash algorithm",
    "tamper",
    "token owner",
    "session counts",
];

/// Makes `checks` in order into one `Found`.
fn make(
    checks: impl Iterator<Item = &'static Check>,
    p: &Preflight,
    env: &dyn Fn(&str) -> Option<String>,
) -> Found {
    let mut found = Found::default();
    for c in checks {
        found.current = c.name;
        (c.run)(p, env, &mut found);
    }
    found
}

/// The read-only checks of run, in run's order, with no lock taken and nothing written:
/// the config's trust and the user (check 1), the API key (3), the checkout and runbook (4),
/// the driver token's read of the repository (the second half of 5), the stop file (6), the
/// build user's processes (8), the branch and tag rulesets and the hash algorithm (9, 10),
/// the tamper check, the driver token's login (question 25), the session counts.
///
/// Unlike `preflight`, a problem in check 1 does not end the checks: doctor reports them all. The
/// warnings, which `preflight` passes over, come last.
pub fn read_only_checks(
    p: &Preflight,
    env: &dyn Fn(&str) -> Option<String>,
    meta: &dyn ConfigMeta,
) -> Vec<Named> {
    let mut named: Vec<Named> = config_and_user(p, meta)
        .into_iter()
        .map(|problem| Named {
            check: CONFIG,
            problem,
            transient: false,
            warning: false,
            pass: false,
        })
        .collect();
    named.extend(tool_config(p).into_iter().map(|problem| Named {
        check: TOOL_CONFIG_CHECK,
        problem,
        transient: false,
        warning: false,
        pass: false,
    }));
    let found = make(CHECKS.iter().filter(|c| c.read_only), p, env);
    named.extend(found.problems);
    named.extend(found.warnings);
    // The effort level in force, shown on the `config` row when it passes.
    if let Ok(tool) = crate::config::tool::load_tool_owned(p.tool_config, p.tool_config_owner)
        && let Ok((level, from)) = effort_in_force(p.cfg, &tool)
    {
        named.push(Named {
            check: CONFIG,
            problem: effort_text(level, from),
            transient: false,
            warning: false,
            pass: true,
        });
    }
    named
}

/// A `Gh` that notes whether any call failed, so a check's failure can be told to come from a
/// GitHub error rather than from what GitHub answered.
struct Watched<'a> {
    gh: &'a dyn Gh,
    failed: Cell<bool>,
}

impl<'a> Watched<'a> {
    fn new(gh: &'a dyn Gh) -> Self {
        Watched {
            gh,
            failed: Cell::new(false),
        }
    }
}

impl Gh for Watched<'_> {
    fn call(
        &self,
        method: Method,
        path: &str,
        fields: &[(&str, &str)],
    ) -> Result<serde_json::Value, GhError> {
        let answer = self.gh.call(method, path, fields);
        if answer.is_err() {
            self.failed.set(true);
        }
        answer
    }

    fn comments_page(
        &self,
        vars: &crate::github::comments::CommentsVars,
    ) -> Result<serde_json::Value, GhError> {
        let answer = self.gh.comments_page(vars);
        if answer.is_err() {
            self.failed.set(true);
        }
        answer
    }
}

/// Runs the checks. `Ok` with the run lock held when every check passed (and the integration
/// branch and labels exist); otherwise every problem found, with the lock handed back when the
/// problems came after it.
///
/// `unchanged` is asked once the lock is held, before anything else is read or any session is
/// connected to: whether the installed config is still `p.cfg`. `factoryctl add` writes it under
/// this lock, so from then on it stays so.
pub fn preflight(
    p: &Preflight,
    env: &dyn Fn(&str) -> Option<String>,
    meta: &dyn ConfigMeta,
    unchanged: &dyn Fn() -> Result<(), String>,
) -> Result<RunLock, Refusal> {
    let cfg = p.cfg;
    // 1. Not trusted, or not the driver user: nothing further is meaningful, and the lock
    // folder is the driver user's.
    let mut problems = config_and_user(p, meta);
    problems.extend(tool_config(p));
    if !problems.is_empty() {
        return Err(Refusal::before_lock(problems));
    }
    // The build user apart from the driver user's groups, as the root step checks it at every
    // session: refused here before anything else, naming `gpasswd -d`.
    let groups = crate::doctor::sys::groups_apart(p.users, &cfg.driver_user, &cfg.build_user);
    if !groups.is_empty() {
        return Err(Refusal::before_lock(groups));
    }
    // The builds kept apart (choice 8, #85), in the words the root step, `doctor` and `init
    // accounts` use: before the lock, as the groups.
    if let Err(e) = crate::config::check_builds_apart(cfg, p.others, Some(p.users)) {
        return Err(Refusal::before_lock(vec![e]));
    }
    // 2. Held elsewhere (or not to be taken): one message, nothing else read or changed.
    let lock = RunLock::acquire_in(p.lock_dir, &cfg.name).map_err(|e| {
        let b = &cfg.name;
        Refusal::before_lock(vec![match e {
            StateError::Locked { file } => format!(
                "{}: another driver of build {b} is running and holds this lock. Wait for it to \
                 end, or stop it with `factoryctl stop session {b}`; never start a second one.",
                file.display()
            ),
            other => {
                // No runtime folder (no login session, no lingering): say how to get one.
                let hint = if lock::runtime_folder_unusable(p.lock_dir) {
                    lock::runtime_folder_hint(&cfg.driver_user, meta.current_uid())
                } else {
                    String::new()
                };
                format!(
                    "Cannot take the run lock: {other}. Check that {} is the driver user's and \
                     writable by it.{hint}",
                    p.lock_dir.display()
                )
            }
        }])
    })?;
    // 2b. One build running at a time on the server (choice 3, #80): another build holding the
    // server lock refuses, naming it, as a second driver of this build does; nothing is
    // written, and this build's run lock is let go.
    let lock = match p.server_lock.acquire(&cfg.name) {
        Ok(server) => lock.with_server(server),
        Err(e) => {
            drop(lock);
            return Err(Refusal::before_lock(vec![server_lock_refusal(
                &e, &cfg.name,
            )]));
        }
    };
    if let Err(problem) = unchanged() {
        return Err(Refusal {
            problems: vec![problem],
            lock: Some(lock),
            transient: false,
        });
    }
    let mut problems = make(CHECKS.iter(), p, env);
    if !problems.is_empty() {
        return Err(problems.refusal(lock));
    }
    // 7 and 11, once everything else passed.
    problems.current = "github writes";
    if let Err(e) = ensure_integration_branch(p.gh, cfg) {
        problems.push(format!(
            "Could not create the integration branch {} from {}: {e}. Check the driver token's \
             access to {}, or create the branch on GitHub.",
            cfg.integration_branch, cfg.base_branch, cfg.repository
        ));
    } else if let Err(e) = ensure_labels(p.gh, cfg) {
        problems.push(format!(
            "Could not create the build's labels in {}: {e}. Check the driver token's access, or \
             create the labels {}, {}, {} and {} on GitHub.",
            cfg.repository,
            cfg.labels.area,
            cfg.labels.parent,
            cfg.labels.built,
            cfg.labels.needs_decision
        ));
    }
    if !problems.is_empty() {
        return Err(problems.refusal(lock));
    }
    Ok(lock)
}

/// Why `run` of `build` cannot take the server lock (choice 3, #80).
fn server_lock_refusal(e: &lock::ServerLockError, build: &str) -> String {
    match e {
        lock::ServerLockError::Held(held) => {
            // A holder that could not be named (`?`) gets no command to stop it: there is no
            // build name to put in one.
            let advice = match &held.build {
                Some(b) => format!(
                    "Wait for it to end, or stop it with `factoryctl stop session {b}` as its \
                     driver user."
                ),
                None => "The holder could not be named; wait for it to end.".to_string(),
            };
            format!(
                "build {} is running on this server (it holds {}), and one build runs at a \
                 time: run {build} is refused until it ends. {advice}",
                held.shown(),
                lock::SERVER_LOCK
            )
        }
        lock::ServerLockError::Unusable(why) => why.clone(),
    }
}

/// A check of plan 2's: `Err` with its problems.
type RuleCheck = fn(&dyn Gh, &BuildConfig) -> Result<(), Vec<String>>;

/// A failed check's problems; a failure that names none still fails, and lastingly.
fn named_or_unnamed(what: &str, found: Vec<String>, transient: bool, problems: &mut Found) {
    if found.is_empty() {
        problems.push(format!(
            "The {what} failed without naming a problem: the build does not start. \
             This is a fault in factoryctl: report it."
        ));
    }
    problems.extend(found, transient);
}

/// Check 1: the config is a plain file, root's and writable by no one else, in a folder and a
/// parent folder that are root's and writable by no one else (else whoever could write them
/// could put another file in its place); `run` is the driver user.
fn config_and_user(p: &Preflight, meta: &dyn ConfigMeta) -> Vec<String> {
    let mut problems = Vec::new();
    let path = p.config_path.display();
    let mut unreadable = false;
    match meta.is_symlink(p.config_path) {
        Ok(false) => {}
        Ok(true) => problems.push(format!(
            "{path} is a symbolic link; the config must be a plain file owned by root. Replace \
             the link with the file itself."
        )),
        Err(e) => {
            // One message: `root_only` would only repeat that the same path cannot be read.
            unreadable = true;
            problems.push(format!(
                "Cannot read {path}: {e}. Check that the file exists and the driver user can read \
                 it."
            ));
        }
    }
    if !unreadable {
        root_only(meta, p.config_path, &mut problems);
    }
    let folder = p.config_path.parent();
    let parent = folder.and_then(Path::parent);
    match (folder, parent) {
        (Some(folder), Some(parent)) => {
            root_only(meta, folder, &mut problems);
            root_only(meta, parent, &mut problems);
        }
        _ => problems.push(format!(
            "{path} has no folder and parent folder to check: give the config's full path."
        )),
    }
    let user = &p.cfg.driver_user;
    let current = meta.current_uid();
    let found = meta.uid_lookup(user);
    match &found {
        Err(e) => problems.push(e.clone()),
        Ok(Some(uid)) if *uid == current => {}
        Ok(Some(uid)) => problems.push(format!(
            "`run` is running as uid {current}, not as the driver user {user} (uid {uid}): run it \
             as {user}."
        )),
        Ok(None) => problems.push(format!(
            "The driver user {user} (accounts.driver in {path}) is not a user on this system: \
             run sudo factoryctl init accounts {}, or correct the setting.",
            p.cfg.name
        )),
    }
    if matches!(found, Ok(Some(_)))
        && let Err(e) = check_accounts(p.cfg, &MetaHomes(meta))
    {
        problems.push(e);
    }
    // #123: the sessions need an effort level. A tool config that cannot be used is the
    // `tool config` check's to report.
    if p.cfg.sessions.effort.is_none()
        && let Ok(tool) = crate::config::tool::load_tool_owned(p.tool_config, p.tool_config_owner)
        && let Err(e) = effort_in_force(p.cfg, &tool)
    {
        problems.push(e);
    }
    problems
}

/// The tool's own config is there and valid (0.3.0, #94), checked as the root step and `doctor`
/// check it: its problem, naming `sudo factoryctl init tool`, or none.
fn tool_config(p: &Preflight) -> Vec<String> {
    match crate::config::tool::load_tool_owned(p.tool_config, p.tool_config_owner) {
        Ok(_) => Vec::new(),
        Err(e) => vec![format!("{}.", crate::config::tool::refusal(&e))],
    }
}

/// `path` (the config or one of its folders) is owned by root and writable by neither its group
/// nor others.
fn root_only(meta: &dyn ConfigMeta, path: &Path, problems: &mut Vec<String>) {
    let shown = path.display();
    match meta.owner_and_mode(path) {
        Ok((owner, mode)) => {
            if owner != 0 {
                problems.push(format!(
                    "{shown} is owned by uid {owner}, not root: whoever owns it could weaken the \
                     build's protection. Make it root's: `sudo chown root:root {shown}`."
                ));
            }
            if mode & 0o022 != 0 {
                problems.push(format!(
                    "{shown} can be written by its group or by others (mode {:04o}): a user other \
                     than root could weaken the build's protection. `sudo chmod go-w {shown}`.",
                    mode & 0o7777
                ));
            }
        }
        Err(e) => problems.push(format!(
            "Cannot read the owner and mode of {shown}: {e}. Check that it exists and the driver \
             user can read it."
        )),
    }
}

/// Check 3: no API key, set at all (even empty): sessions would bill the API.
fn api_key(_p: &Preflight, env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    if env(API_KEY).is_some() {
        problems.push(format!(
            "{API_KEY} is set in the driver's environment: sessions would be billed to the API \
             instead of the subscription. Unset it (`unset {API_KEY}`) and remove it from the \
             driver user's profile and service environment."
        ));
    }
}

/// The build's own Claude Code reports its `[sessions] claude_version`, equal as a string (0.2.0,
/// decision 6; 0.4.0, #86: each build its own program under `/opt/factoryctl/claude`). A version
/// that cannot be read fails too. 0.1.0's acceptance records are not read.
fn claude_version(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let version = &p.cfg.sessions.claude_version;
    let program = crate::claude_version::claude_program(version);
    if let Err(e) = crate::claude_version::build_program_ok(
        &p.cfg.name,
        version,
        p.probe.claude_version(&program),
    ) {
        problems.push(e);
    }
}

/// The `gh` the driver runs is root's, as is every folder above it, and writable only by root
/// (the rule `doctor` applies before it runs `gh`): the build user could otherwise have replaced
/// the program that holds the driver's token.
fn gh_program(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let shown = p.gh_program.display();
    let at = p
        .tool_root
        .join(p.gh_program.strip_prefix("/").unwrap_or(p.gh_program));
    if let Err(why) = crate::service::home::check_tool_owned_by(&at, p.tool_owner, p.tool_root) {
        problems.push(format!(
            "{shown} was not run: {why}. Make {shown} and every folder above it root's and \
             writable only by root (reinstall the gh package), then run this again."
        ));
    }
}

/// The build's own managed settings pass the sessions' check (`session_settings::check`) and
/// the root step's and doctor's rule that every folder down to them is searchable by others: a
/// session would otherwise be refused at the root step or in the wrapper, so the run stops before
/// any session, naming `init settings`.
fn session_settings(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let build = &p.cfg.name;
    let dir = crate::session_settings::source_dir(p.settings_root, build);
    let plugins: std::collections::BTreeSet<String> = p.cfg.plugins.iter().cloned().collect();
    let checked = crate::session_settings::check(&dir, p.tool_owner, p.tool_root, &plugins, build)
        .and_then(|_| crate::session_settings::searchable_by_others(&dir, p.tool_root));
    if let Err(e) = checked {
        problems.push(format!(
            "The build's managed settings, which every session of {build} must see, are not \
             right: {e}\nRun sudo factoryctl init settings {build}, then run this again."
        ));
    }
}

/// Each credential the config implies is there, by name (D10): a regular file of root's with no
/// group or other permission bit. Only `lstat` is used, so the driver user, who may open a file of
/// the folder by name but never list it, learns what is wrong without reading a credential.
fn credentials(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let build = &p.cfg.name;
    let dir = p.cfg.credentials_dir();
    let fix_folders = format!("sudo factoryctl init credentials {build}");
    let mut said: Vec<String> = Vec::new();
    for id in &p.cfg.home.credentials {
        let file = crate::units::credential_file(id);
        let path = dir.join(&file);
        let shown = path.display();
        let found = match p.files.lstat(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // A file's folder missing (the build folder, or `ssh/`): `install` does not make it.
                let folder_gone = path.parent().is_some_and(|parent| {
                    matches!(
                        p.files.lstat(parent),
                        Err(ref e) if e.kind() == io::ErrorKind::NotFound
                    )
                });
                let msg = if folder_gone {
                    format!(
                        "the credentials folder {} does not exist, so {id} cannot be loaded. \
                         Run: {fix_folders}",
                        path.parent().unwrap_or(&dir).display()
                    )
                } else {
                    format!(
                        "the credential {id} is missing ({shown}). Put {} there, from the \
                         machine that holds it: sudo install -m 0600 -o root -g root \
                         /dev/stdin {shown}",
                        crate::init::credentials::source(id)
                    )
                };
                if !said.contains(&msg) {
                    said.push(msg.clone());
                    problems.push(msg);
                }
                continue;
            }
            Err(e) => {
                let du = &p.cfg.driver_user;
                let msg = format!(
                    "the credential {id} ({shown}) cannot be read ({e}): the driver user must \
                     reach it by name through folders of mode 0710, group {DRIVERS_GROUP}. Run: \
                     {fix_folders}. If they are so already, {du} may have been added to \
                     {DRIVERS_GROUP} while its processes ran, which are not in it until they \
                     start again: log {du} out of every session and in again, or run: sudo \
                     systemctl restart user@$(id -u {du}).service"
                );
                if !said.contains(&msg) {
                    said.push(msg.clone());
                    problems.push(msg);
                }
                continue;
            }
        };
        if found.kind == FileKind::Link {
            problems.push(format!(
                "the credential {id} ({shown}) is a link, which is never followed. Replace it \
                 with a regular file: sudo rm {shown}, then sudo install -m 0600 -o root -g root \
                 /dev/stdin {shown}"
            ));
        } else if found.kind != FileKind::File {
            problems.push(format!(
                "the credential {id} ({shown}) is not a regular file. Remove it, then run: sudo \
                 factoryctl init credentials {build}"
            ));
        } else if found.uid != 0 {
            problems.push(format!(
                "the credential {id} ({shown}) is owned by user id {}, not root. Run: sudo chown \
                 root:root {shown}",
                found.uid
            ));
        } else if found.mode != 0o600 {
            problems.push(format!(
                "the credential {id} ({shown}) has mode {:04o}; it must be 0600 (a group or other bit lets the \
                 driver user read it). Run: sudo chmod 600 {shown}",
                found.mode
            ));
        }
    }
}

/// Check 4: the checkout can be read and holds the runbook.
fn checkout(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let cfg = p.cfg;
    let dir = cfg.checkout.display();
    if let Err(e) = std::fs::read_dir(&cfg.checkout) {
        problems.push(format!(
            "The checkout {dir} cannot be read by the driver user: {e}. Run sudo factoryctl \
             init checkouts {}: it clones {} there as the build user (build.checkout), and lets \
             the driver user read it.",
            cfg.name, cfg.repository
        ));
        return;
    }
    let runbook = cfg.checkout.join(&cfg.runbook);
    match std::fs::metadata(&runbook) {
        Ok(m) if m.is_file() => {}
        Ok(_) => problems.push(format!(
            "The runbook {} in the checkout {dir} is not a file: correct build.runbook.",
            cfg.runbook
        )),
        Err(e) => problems.push(format!(
            "The runbook {} is not readable in the checkout {dir}: {e}. Correct build.runbook, \
             or check that the checkout is on {}.",
            cfg.runbook, cfg.base_branch
        )),
    }
    // A worktree left from a checkout that was moved or cloned again (#153): the root step
    // would refuse the session for it, after spending an accept request.
    for w in crate::fingerprint::stale_worktrees(Path::new("/"), &cfg.checkout, &cfg.worktrees) {
        problems.push(crate::init::checkouts::stale_worktree_advice(
            &w,
            &cfg.build_user,
        ));
    }
}

/// Check 5, its first half: the session socket answers and the build user's side of `doctor`
/// passes. `run`'s alone: doctor reaches the socket in its own section.
///
/// While an accept request is pending, the doctor request is not sent (ruling R1): the root
/// step would accept the request on it, and the driver would not log it, so the first session
/// would find it spent. The first session's root step applies it instead, and the driver logs
/// it. A request that cannot be read is a lasting problem.
fn sessions_side(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let cfg = p.cfg;
    let b = &cfg.name;
    let request = p.paths.accept_config();
    match read_accept_request(&request) {
        Ok(None) => {}
        Ok(Some(_)) => return,
        Err(e) => {
            problems.push(format!(
                "{e}. Look at {shown}, then remove it (`rm {shown}`) and run `factoryctl accept \
                 config {b}` again if the change is still to be accepted.",
                shown = request.display()
            ));
            return;
        }
    }
    let (answer, unjournaled) = p.starter.doctor_noted(b);
    // The root step's decision on this request is not in factoryctl's journal (0.3.0, #94): said
    // on the driver's output; a session's requests say it again if it still fails, and notify.
    if let Some(why) = unjournaled {
        eprintln!(
            "factoryctl: the root step's decision on run's doctor request was not written to \
             factoryctl's journal: {why}"
        );
    }
    match answer {
        Ok((_, 0)) => {}
        Ok((lines, code)) => problems.push(format!(
            "The build user's side of doctor failed (exit {code}):\n  {}\nFix what it names; \
             `factoryctl doctor {b}` shows the same checks.",
            lines.join("\n  ")
        )),
        // An accept request written after the look above, spent by this connection: lasting
        // (the request is gone), and named, not the socket's advice.
        Err(e) if e.starts_with(DOCTOR_ACCEPTED) => problems.push(format!(
            "An accept request appeared while preflight ran, and its doctor connection spent \
             it: {e}."
        )),
        Err(e) => problems.push_transient(format!(
            "The session socket {} did not answer doctor: {e}. Check that the session service \
             is installed and its socket enabled (`factoryctl setup` prints how).",
            socket_path(b).display()
        )),
    }
}

/// Check 5, its second half: the driver token can read the repository.
fn repo_read(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let cfg = p.cfg;
    if let Err(e) =
        p.gh.call(Method::Get, &format!("repos/{}", cfg.repository), &[])
    {
        problems.push_transient(format!(
            "The driver token cannot read {}: {e}. Log the driver user's gh in with the machine \
             account's token, and give that account access to the repository.",
            cfg.repository
        ));
    }
}

/// Check 6: no pending stop, and the stop file, if any, reads. A stop naming an area (0.4.0,
/// #114) is meant for a later point of the run: the run starts, and `doctor` warns of it.
fn stop_file(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let b = &p.cfg.name;
    match read_stop(p.paths) {
        Ok(None) => {}
        Ok(Some(Stop {
            mode,
            after: Some(area),
        })) if !p.cfg.areas.ids.contains(&area) => problems.push(format!(
            "A stop naming area {area} is pending ({} after {area}, in {}), but area {area} is \
             not one of the build's areas (its areas: {}): the run would obey it as a plain \
             `{}` stop. Clear it with `factoryctl stop clear {b}`, or set it again naming an \
             area of the build, then run again.",
            mode.as_str(),
            p.paths.stop().display(),
            p.cfg.areas.ids.join(", "),
            mode.as_str()
        )),
        Ok(Some(Stop {
            mode,
            after: Some(area),
        })) => problems.warn(format!(
            "A stop naming area {area} is pending ({} after {area}, in {}): the run stops {}. \
             Withdraw it with `factoryctl stop clear {b}`.",
            mode.as_str(),
            p.paths.stop().display(),
            match mode {
                StopMode::Area => format!("once area {area} is built"),
                _ => format!("after the next session of area {area}"),
            }
        )),
        Ok(Some(stop)) => problems.push(format!(
            "A stop is pending ({}, in {}): it was meant for an earlier run. Clear it with \
             `factoryctl stop clear {b}`, then run again.",
            stop.text(),
            p.paths.stop().display()
        )),
        Err(e) => problems.push(format!(
            "{e}. The stop file cannot be read: look at it, then remove it with \
             `factoryctl stop clear {b}`."
        )),
    }
}

/// The build user neither lingers nor has a user manager running (0.2.0, Task 17); what cannot
/// be told fails. The same check as before each session and in the root step.
fn user_manager(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let user = &p.cfg.build_user;
    let found = crate::user_manager::problems(user, &p.probe.user_manager(user));
    problems.extend(found, false);
}

/// Check 8: no process of the build user; a probe that cannot tell fails.
fn processes(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let user = &p.cfg.build_user;
    match p.probe.build_user_processes(user) {
        Ok(pids) if pids.is_empty() => {}
        Ok(pids) => {
            let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
            problems.push(format!(
                "Processes of the build user {user} are running ({}): a session of an earlier \
                 run may still be going. Find out what they are, and end them \
                 (`sudo pkill -u {user}`) before running again.",
                pids.join(", ")
            ));
        }
        Err(e) => problems.push(format!(
            "Cannot tell whether processes of the build user {user} are running: {e}. Fix the \
             process check before running."
        )),
    }
}

/// Question 25: the driver token is a machine account's, never the owner's.
fn driver_token(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let owner = &p.cfg.gate.owner;
    match token_login(p.gh) {
        Ok(login) if login.eq_ignore_ascii_case(owner) => problems.push(format!(
            "The driver token belongs to the owner ({login}, gate.owner): the gate would hold \
             every merge on the owner's own comments. It must be a machine account's \
             (/usr/share/doc/factoryctl/docs/10-open-questions.md, question 25): log the driver \
             user's gh in with that account's token."
        )),
        Ok(_) => {}
        Err(e) => problems.push_transient(format!(
            "Cannot read which account the driver token belongs to (GET /user): {e}. Check the \
             driver user's gh login (`gh auth status`)."
        )),
    }
}

/// Check 9, the branches' rulesets. A failure is transient when one of its GitHub calls failed.
fn branch_rules(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    rule_check(p, "branch ruleset check", check_branch_rules, problems);
}

/// Check 9, the tag ruleset.
fn tag_ruleset(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    rule_check(p, "tag ruleset check", check_tag_ruleset, problems);
}

fn rule_check(p: &Preflight, what: &str, check: RuleCheck, problems: &mut Found) {
    let gh = Watched::new(p.gh);
    if let Err(e) = check(&gh, p.cfg) {
        named_or_unnamed(what, e, gh.failed.get(), problems);
    }
}

/// Check 10: the repository's hash algorithm is SHA-1.
fn hash_algorithm(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let gh = Watched::new(p.gh);
    if let Err(e) = check_hash_algorithm(&gh, p.cfg) {
        problems.extend(vec![e], gh.failed.get());
    }
}

/// The tamper check: the checkout's protected files match the base branch on GitHub. One that is
/// only behind passes, with a warning for `doctor`.
fn tamper(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    let cfg = p.cfg;
    match p.tamper.check() {
        Ok(Checked::Current { .. }) => {}
        Ok(Checked::Behind { .. }) => problems.warn(format!(
            "behind {}: the next session's update brings it up to date",
            cfg.base_branch
        )),
        Err(TamperFailure::Read(e) | TamperFailure::Unreachable(e)) => problems.push_transient(format!(
            "The tamper check could not read {} from GitHub: {e}. This is a GitHub error, not a \
             change in the checkout: check GitHub's status and the driver token, then run again.",
            cfg.base_branch
        )),
        // Not "a GitHub error, not a change": the checkout does differ.
        Err(TamperFailure::Undecided { why, .. }) => problems.push_transient(format!(
            "The tamper check of {} could not be finished: {why}. Check GitHub's status and the \
             driver token, then run again.",
            cfg.checkout.display()
        )),
        Err(TamperFailure::Problems(found)) => {
            let named: Vec<String> = found
                .into_iter()
                .map(|e| {
                    format!(
                        "The tamper check of {} failed: {e}. Restore from {base} on GitHub the \
                         protected files that changed and find out what changed them, or \
                         fast-forward the checkout to {base} if it is behind.",
                        cfg.checkout.display(),
                        base = cfg.base_branch
                    )
                })
                .collect();
            named_or_unnamed("tamper check", named, false, problems);
        }
    }
}

/// Each approved plan that names a commit is there as the config approves it (0.3.0, #62). Read here
/// and not before each session, which checks the checkout's file.
fn approved_plans(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    for (problem, waits) in check_plan_commits(p.gh, p.cfg) {
        problems.extend(vec![problem], waits);
    }
}

/// The session counts read; they are never taken as zero.
fn session_counts(p: &Preflight, _env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    if let Err(e) = Counts::load(p.paths) {
        problems.push(format!(
            "{e}. The session counts cannot be read, and are never taken as zero: repair the file \
             (`[areas.\"<id>\"]` with `used = <n>` and `granted = <n>`) or restore it."
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `READ_ONLY_CHECKS` is `config`, `tool config` and the read-only entries of `CHECKS`, in
    /// order, so doctor's ✓ lines name exactly the checks made.
    #[test]
    fn read_only_names_match_the_list() {
        let mut names = vec![CONFIG, TOOL_CONFIG_CHECK];
        names.extend(CHECKS.iter().filter(|c| c.read_only).map(|c| c.name));
        assert_eq!(names, READ_ONLY_CHECKS);
    }

    /// The checks `doctor`'s `run` rows leave out: the session socket's, and the approved plans',
    /// which have a row of their own.
    #[test]
    fn what_is_run_s_alone() {
        let alone: Vec<&str> = CHECKS
            .iter()
            .filter(|c| !c.read_only)
            .map(|c| c.name)
            .collect();
        assert_eq!(alone, ["session socket", "approved plans"]);
    }
}

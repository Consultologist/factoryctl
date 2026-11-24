//! The checks `run` makes before its loop (docs/04 `run`, "Before the loop", checks 1 to 11;
//! exit 5 when any fails). Each problem is named with what to do about it.
//!
//! Order: the config and the user (check 1); the run lock (check 2), whose failure ends the
//! checks at once so that a second driver reads and changes nothing; then every other check,
//! collecting every failure; and only when all of them passed, the two that write to GitHub
//! (the integration branch, check 7, and the labels, check 11). Nothing is written to the state
//! folder: the driver writes there only once preflight has returned the lock. A refusal after the
//! lock hands the lock back, so the caller can write `run_ended` (`setup`) while it holds it.

use std::cell::Cell;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::config::BuildConfig;
use crate::github::writes::{ensure_integration_branch, ensure_labels, token_login};
use crate::github::{Gh, GhError, Method};
use crate::repo_checks::{check_branch_rules, check_hash_algorithm, check_tag_ruleset};
use crate::session::{SessionStarter, socket_path};
use crate::state::{Counts, RunLock, StateError, StatePaths, lock, read_stop};
use crate::tamper::TamperFailure;

use super::{ProcessProbe, Tamper};

/// The variable that would move sessions' billing to the API (docs/04 check 3).
const API_KEY: &str = "ANTHROPIC_API_KEY";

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
    /// The uid this process runs as.
    fn current_uid(&self) -> u32;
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

/// The problems found after the lock, and whether one of them is lasting.
#[derive(Default)]
struct Found {
    problems: Vec<String>,
    lasting: bool,
}

impl Found {
    /// A problem that will not clear by itself.
    fn push(&mut self, problem: String) {
        self.problems.push(problem);
        self.lasting = true;
    }
    /// A problem that may clear by itself (a GitHub read error, the socket not answering).
    fn push_transient(&mut self, problem: String) {
        self.problems.push(problem);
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
            transient: !self.lasting,
            problems: self.problems,
            lock: Some(lock),
        }
    }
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
}

/// Runs the checks. `Ok` with the run lock held when every check passed (and the integration
/// branch and labels exist); otherwise every problem found, with the lock handed back when the
/// problems came after it.
pub fn preflight(
    p: &Preflight,
    env: &dyn Fn(&str) -> Option<String>,
    meta: &dyn ConfigMeta,
) -> Result<RunLock, Refusal> {
    let cfg = p.cfg;
    // 1. Not trusted, or not the driver user: nothing further is meaningful, and the lock
    // folder is the driver user's.
    let problems = config_and_user(p, meta);
    if !problems.is_empty() {
        return Err(Refusal::before_lock(problems));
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
    let mut problems = Found::default();
    api_key(env, &mut problems);
    checkout(p, &mut problems);
    sessions_side(p, &mut problems);
    stop_file(p, &mut problems);
    processes(p, &mut problems);
    let rule_checks: [(&str, RuleCheck); 2] = [
        ("branch ruleset check", check_branch_rules),
        ("tag ruleset check", check_tag_ruleset),
    ];
    // A check's failure is transient when one of its GitHub calls failed.
    for (what, check) in rule_checks {
        let gh = Watched::new(p.gh);
        if let Err(e) = check(&gh, cfg) {
            named_or_unnamed(what, e, gh.failed.get(), &mut problems);
        }
    }
    let gh = Watched::new(p.gh);
    if let Err(e) = check_hash_algorithm(&gh, cfg) {
        problems.extend(vec![e], gh.failed.get());
    }
    match p.tamper.check() {
        Ok(_) => {}
        Err(TamperFailure::Read(e)) => problems.push_transient(format!(
            "The tamper check could not read {} from GitHub: {e}. This is a GitHub error, not a \
             change in the checkout: check GitHub's status and the driver token, then run again.",
            cfg.base_branch
        )),
        Err(TamperFailure::Problems(found)) => {
            let named: Vec<String> = found
                .into_iter()
                .map(|e| {
                    format!(
                        "The tamper check of {} failed: {e}. Restore the checkout's protected \
                         files from {} on GitHub and find out what changed them.",
                        cfg.checkout.display(),
                        cfg.base_branch
                    )
                })
                .collect();
            named_or_unnamed("tamper check", named, false, &mut problems);
        }
    }
    driver_token(p, &mut problems);
    if let Err(e) = Counts::load(p.paths) {
        problems.push(format!(
            "{e}. The session counts cannot be read, and are never taken as zero: repair the file \
             (`[areas.\"<id>\"]` with `used = <n>` and `granted = <n>`) or restore it."
        ));
    }
    if !problems.is_empty() {
        return Err(problems.refusal(lock));
    }
    // 7 and 11, once everything else passed.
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
    match meta.is_symlink(p.config_path) {
        Ok(false) => {}
        Ok(true) => problems.push(format!(
            "{path} is a symbolic link; the config must be a plain file owned by root. Replace \
             the link with the file itself."
        )),
        Err(e) => problems.push(format!(
            "Cannot read {path}: {e}. Check that the file exists and the driver user can read it."
        )),
    }
    root_only(meta, p.config_path, &mut problems);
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
    match meta.uid_of(user) {
        Some(uid) if uid == current => {}
        Some(uid) => problems.push(format!(
            "`run` is running as uid {current}, not as the driver user {user} (uid {uid}): run it \
             as {user}."
        )),
        None => problems.push(format!(
            "The driver user {user} (build.driver_user in {path}) is not a user on this system: \
             create it, or correct the setting."
        )),
    }
    problems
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
fn api_key(env: &dyn Fn(&str) -> Option<String>, problems: &mut Found) {
    if env(API_KEY).is_some() {
        problems.push(format!(
            "{API_KEY} is set in the driver's environment: sessions would be billed to the API \
             instead of the subscription. Unset it (`unset {API_KEY}`) and remove it from the \
             driver user's profile and service environment."
        ));
    }
}

/// Check 4: the checkout can be read and holds the runbook.
fn checkout(p: &Preflight, problems: &mut Found) {
    let cfg = p.cfg;
    let dir = cfg.checkout.display();
    if let Err(e) = std::fs::read_dir(&cfg.checkout) {
        problems.push(format!(
            "The checkout {dir} cannot be read by the driver user: {e}. Clone {} there as the \
             build user (build.checkout), and let the driver user read it.",
            cfg.repository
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
}

/// Check 5: the session socket answers and the build user's side of `doctor` passes; the
/// driver token can read the repository.
fn sessions_side(p: &Preflight, problems: &mut Found) {
    let cfg = p.cfg;
    let b = &cfg.name;
    match p.starter.doctor(b) {
        Ok((_, 0)) => {}
        Ok((lines, code)) => problems.push(format!(
            "The build user's side of doctor failed (exit {code}):\n  {}\nFix what it names; \
             `factoryctl doctor {b}` shows the same checks.",
            lines.join("\n  ")
        )),
        Err(e) => problems.push_transient(format!(
            "The session socket {} did not answer doctor: {e}. Check that the session service \
             is installed and its socket enabled (`factoryctl setup` prints how).",
            socket_path(b).display()
        )),
    }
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

/// Check 6: no pending stop, and the stop file, if any, reads.
fn stop_file(p: &Preflight, problems: &mut Found) {
    let b = &p.cfg.name;
    match read_stop(p.paths) {
        Ok(None) => {}
        Ok(Some(mode)) => problems.push(format!(
            "A stop is pending ({}, in {}): it was meant for an earlier run. Clear it with \
             `factoryctl stop clear {b}`, then run again.",
            mode.as_str(),
            p.paths.stop().display()
        )),
        Err(e) => problems.push(format!(
            "{e}. The stop file cannot be read: look at it, then remove it with \
             `factoryctl stop clear {b}`."
        )),
    }
}

/// Check 8: no process of the build user; a probe that cannot tell fails.
fn processes(p: &Preflight, problems: &mut Found) {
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
fn driver_token(p: &Preflight, problems: &mut Found) {
    let owner = &p.cfg.gate.owner;
    match token_login(p.gh) {
        Ok(login) if login.eq_ignore_ascii_case(owner) => problems.push(format!(
            "The driver token belongs to the owner ({login}, gate.owner): the gate would hold \
             every merge on the owner's own comments. It must be a machine account's \
             (docs/10 question 25): log the driver user's gh in with that account's token."
        )),
        Ok(_) => {}
        Err(e) => problems.push_transient(format!(
            "Cannot read which account the driver token belongs to (GET /user): {e}. Check the \
             driver user's gh login (`gh auth status`)."
        )),
    }
}

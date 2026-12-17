//! The child that `add area`, `add plan` and `add protected` (run as root) start as the build's
//! driver user: it holds the build's run lock while the config is edited, and reads GitHub, which
//! root has no login for. [`start`] is root's side, [`helper_main`] the child's.
//!
//! The child says one JSON line, an [`Answer`], then waits for its standard input to end. To root
//! that line is outside input: whatever is wrong with it ends with no answer used.

use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{BuildConfig, load_build};
use crate::doctor::drop::{clean_command, driver_account, drop_to, own_exe};
use crate::doctor::github::base64_decode;
use crate::doctor::sys::{BoundedGh, SystemUsers, UserInfo, Users, drain, end_group, still_runs};
use crate::github::{Gh, Method, enc};
use crate::guard::CONFIG_DIR;
use crate::protected::Pattern;
use crate::service::escape_controls;
use crate::session::{MAX_BODY, json_len};
use crate::state::{RunLock, StateError, lock};
use crate::tamper::{
    SUBMODULE, SYMLINK, branch_head, git_blob_sha, head_commit, head_tree, is_commit,
};

/// How long root waits for the child's answer.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

/// The longest answer root takes, its line break included.
pub const ANSWER_MAX: usize = 1024 * 1024;

/// How long one `gh` read may take: the four reads of [`Ask::Protected`], the most any question
/// needs, end within [`ANSWER_TIMEOUT`], so a slow GitHub is reported and not killed.
const GH_LIMIT: Duration = Duration::from_secs(12);

/// How long the child gets to exit once its standard input is closed, before it is killed.
const END_WAIT: Duration = Duration::from_secs(2);

/// How much of the child's standard error is kept for the message when it gives no answer.
const STDERR_KEEP: usize = 4096;

/// What the child is started for. It holds the run lock whatever it is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// Nothing but the lock.
    Lock,
    /// The plan at `path` on the base branch.
    Plan { path: String },
    /// What `pattern` names on the base and the integration branch, and which of the files it
    /// matches differ between them.
    Protected { pattern: String },
}

impl Ask {
    /// The words after `add-helper <build>`. A value follows `--`, so it is never read as a flag.
    fn args(&self) -> Vec<&str> {
        match self {
            Ask::Lock => vec!["lock"],
            Ask::Plan { path } => vec!["plan", "--", path],
            Ask::Protected { pattern } => vec!["protected", "--", pattern],
        }
    }
}

/// The child's one line.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    /// The run lock is held, and nothing more was asked.
    Locked,
    /// The plan's text, and the commit whose tree it was read from.
    Plan { commit: String, text: String },
    Protected {
        /// The matching files that differ between the two branches, in path order.
        differ: Vec<String>,
        /// Why the branches were not compared; `None` when they were, or when there is no
        /// integration branch yet. Never left out of the line.
        #[serde(deserialize_with = "Option::deserialize")]
        not_compared: Option<String>,
        names: Names,
    },
    /// Nothing was read that may be used, and why. The run lock is not held.
    Refused(String),
}

/// The length of a plan's text only: it is never printed, not even in a test's failure.
impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Answer::Locked => f.write_str("Locked"),
            Answer::Plan { commit, text } => f
                .debug_struct("Plan")
                .field("commit", commit)
                .field("text_bytes", &text.len())
                .finish(),
            Answer::Protected {
                differ,
                not_compared,
                names,
            } => f
                .debug_struct("Protected")
                .field("differ", differ)
                .field("not_compared", not_compared)
                .field("names", names)
                .finish(),
            Answer::Refused(why) => f.debug_tuple("Refused").field(why).finish(),
        }
    }
}

/// What a pattern names on the base and the integration branch (the base branch alone when there is
/// no integration branch yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Names {
    /// At least one file it matches, and no folder written without its `/`.
    Files,
    /// No file.
    Nothing,
    /// A folder, on a branch that was read, though it is written without the trailing `/`: it would
    /// match nothing in that folder.
    Folder,
    /// Not known: a branch could not be read, and the other showed no such folder.
    Unread,
}

/// The answer to `ask`, read from GitHub. The caller holds the run lock already.
pub fn answer(ask: &Ask, cfg: &BuildConfig, gh: &dyn Gh) -> Answer {
    match ask {
        Ask::Lock => Answer::Locked,
        Ask::Plan { path } => match read_plan(path, cfg, gh) {
            Ok((commit, text)) => Answer::Plan { commit, text },
            Err(why) => Answer::Refused(why),
        },
        Ask::Protected { pattern } => {
            let pattern = match Pattern::parse(pattern) {
                Ok(p) => p,
                Err(why) => return Answer::Refused(why),
            };
            let (differ, names) = compare(&pattern, cfg, gh);
            let (differ, not_compared) = match differ {
                Ok(differ) => (differ, None),
                Err(why) => (Vec::new(), Some(why)),
            };
            Answer::Protected {
                differ,
                not_compared,
                names,
            }
        }
    }
}

/// The plan at `path` on the base branch: the head commit, and the text of the blob its tree
/// names. The tree tells a file from a link, which GitHub's contents endpoint does not.
fn read_plan(path: &str, cfg: &BuildConfig, gh: &dyn Gh) -> Result<(String, String), String> {
    let (repo, base) = (&cfg.repository, &cfg.base_branch);
    let head =
        branch_head(gh, repo, base).map_err(|e| format!("cannot read branch {base}: {e}"))?;
    let commit = head_commit(base, &head)?;
    let files = head_tree(gh, repo, base, &head).map_err(|(e, _)| e)?;
    let Some(entry) = files.get(path) else {
        let under = format!("{path}/");
        return Err(if files.keys().any(|f| f.starts_with(&under)) {
            format!("{path} is a folder on {base}; name the plan's file")
        } else {
            format!("{path} is not found on {base}; merge the plan there first, then try again")
        });
    };
    match entry.mode.as_str() {
        "100644" | "100755" => {}
        SYMLINK => {
            return Err(format!(
                "{path} is a symbolic link on {base}; name the file it leads to"
            ));
        }
        SUBMODULE => {
            return Err(format!(
                "{path} is a submodule on {base}; a plan is a file of the build's repository"
            ));
        }
        other => {
            return Err(format!(
                "{path} has the unknown mode {other} on {base}; a plan is a plain file"
            ));
        }
    }
    let blob = gh
        .call(
            Method::Get,
            &format!("repos/{repo}/git/blobs/{}", enc(&entry.sha)),
            &[],
        )
        .map_err(|e| format!("cannot read {path} on {base}: {e}"))?;
    let bytes = (blob.get("encoding").and_then(Value::as_str) == Some("base64"))
        .then(|| blob.get("content").and_then(Value::as_str))
        .flatten()
        .and_then(base64_decode)
        .ok_or_else(|| {
            format!(
                "GitHub gave no readable content for {path} on {base} (a file may be too large \
                 for it); make the plan shorter, or try again"
            )
        })?;
    if git_blob_sha(&bytes) != entry.sha {
        return Err(format!(
            "what GitHub gave for {path} is not the file {base} names (its git hash differs); \
             try again"
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("{path} on {base} is not UTF-8; save it as UTF-8 text"))?;
    check_plan_text(&text).map_err(|why| format!("{path} on {base} {why}"))?;
    Ok((commit, text))
}

/// A plan's text is not empty, and fits in an [`Answer`]. Whether a session request takes it is
/// root's to measure, with the whole request; what is refused here is far over that.
fn check_plan_text(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("is empty; write the plan first".to_string());
    }
    let size = json_len(&text);
    if size > ANSWER_MAX / 2 {
        return Err(format!(
            "is {size} bytes as JSON, over the {MAX_BODY} a session request takes; make \
             the plan shorter"
        ));
    }
    Ok(())
}

/// What `pattern` names on the base and the integration branch, and the files it matches that are
/// on one of them only or whose mode or content differs, or why that is not known. With no
/// integration branch yet, no file differs. The base branch is read first: once it was, a 404 for
/// the other means that branch, not the repository.
fn compare(
    pattern: &Pattern,
    cfg: &BuildConfig,
    gh: &dyn Gh,
) -> (Result<Vec<String>, String>, Names) {
    let repo = &cfg.repository;
    let (base, integration) = (&cfg.base_branch, &cfg.integration_branch);
    let unread = |branch: &str, e| format!("cannot read branch {branch}: {e}");
    let ours = match branch_head(gh, repo, base)
        .map_err(|e| unread(base, e))
        .and_then(|head| head_tree(gh, repo, base, &head).map_err(|(e, _)| e))
    {
        Ok(files) => files,
        Err(why) => return (Err(why), Names::Unread),
    };
    let theirs = match branch_head(gh, repo, integration) {
        Ok(head) => head_tree(gh, repo, integration, &head)
            .map(Some)
            .map_err(|(e, _)| e),
        Err(e) if e.status == Some(404) => Ok(None),
        Err(e) => Err(unread(integration, e)),
    };
    let read = theirs.as_ref().ok().and_then(Option::as_ref);
    let paths: BTreeSet<&String> = ours
        .keys()
        .chain(read.into_iter().flat_map(|files| files.keys()))
        .collect();
    let names = if !pattern.dir && paths.iter().any(|p| pattern.names_folder_above(p)) {
        Names::Folder
    } else if theirs.is_err() {
        Names::Unread
    } else if paths.iter().any(|p| pattern.matches(p)) {
        Names::Files
    } else {
        Names::Nothing
    };
    let differ = match &theirs {
        Err(why) => Err(why.clone()),
        Ok(None) => Ok(Vec::new()),
        Ok(Some(theirs)) => {
            let differ: Vec<String> = paths
                .into_iter()
                .filter(|p| pattern.matches(p) && ours.get(*p) != theirs.get(*p))
                .cloned()
                .collect();
            // The whole answer must fit in what root takes.
            if json_len(&differ) > ANSWER_MAX / 2 {
                Err(format!(
                    "{} matching files differ between {base} and {integration}, too many to name",
                    differ.len()
                ))
            } else {
                Ok(differ)
            }
        }
    };
    (differ, names)
}

/// Whether a process with these real and effective uids may be the helper: both the driver
/// user's, and never root's.
pub fn may_run(uid: u32, euid: u32, driver: &str, driver_uid: Option<u32>) -> Result<(), String> {
    if uid == 0 || euid == 0 {
        return Err("add-helper never runs as root; `factoryctl add` starts it".to_string());
    }
    if driver_uid != Some(uid) || driver_uid != Some(euid) {
        return Err(format!(
            "add-helper runs only as the build's driver user {driver}; `factoryctl add` starts it"
        ));
    }
    Ok(())
}

/// Takes the build's run lock in `lock_dir`, or says why not.
fn take_lock(cfg: &BuildConfig, lock_dir: &Path, uid: u32) -> Result<RunLock, String> {
    let build = &cfg.name;
    if lock::runtime_folder_unusable(lock_dir) {
        return Err(format!(
            "the run lock of build {build} cannot be taken.{}",
            lock::runtime_folder_hint(&cfg.driver_user, uid)
        ));
    }
    RunLock::acquire_in(lock_dir, build).map_err(|e| match e {
        StateError::Locked { file } => format!(
            "a driver of build {build} is running (or another `factoryctl add` is): {} is \
             locked. A config changes only while no build runs: wait for it to end, or stop it \
             with `factoryctl stop session {build}`, then try again",
            file.display()
        ),
        other => format!("the run lock of build {build} cannot be taken: {other}"),
    })
}

/// The child's work once it is known to be the driver user: takes the run lock, writes the
/// answer to `out` as one line, then holds the lock until `input` ends. `false` when it refused,
/// which ends it (and the lock) at once.
pub fn serve(
    ask: &Ask,
    cfg: &BuildConfig,
    gh: &dyn Gh,
    uid: u32,
    lock_dir: &Path,
    out: &mut dyn Write,
    input: &mut dyn Read,
) -> io::Result<bool> {
    let _lock = match take_lock(cfg, lock_dir, uid) {
        Ok(lock) => lock,
        Err(why) => {
            say(&Answer::Refused(why), out)?;
            return Ok(false);
        }
    };
    let answer = answer(ask, cfg, gh);
    say(&answer, out)?;
    if matches!(answer, Answer::Refused(_)) {
        return Ok(false);
    }
    // Whatever is sent is dropped: only the end of the input means anything.
    io::copy(input, &mut io::sink())?;
    Ok(true)
}

/// Writes `answer` as one line (JSON holds no raw line break).
fn say(answer: &Answer, out: &mut dyn Write) -> io::Result<()> {
    let mut line = serde_json::to_vec(answer)?;
    line.push(b'\n');
    out.write_all(&line)?;
    out.flush()
}

/// `factoryctl add-helper <build> …`: the child itself.
pub fn helper_main(build: &str, ask: &Ask) -> ExitCode {
    let mut out = io::stdout();
    let uid = nix::unistd::getuid().as_raw();
    let euid = nix::unistd::geteuid().as_raw();
    let allowed = || {
        // From here on no other process of the driver user may begin to trace this one: a tracer
        // could hide its end from root, or take the lock's file from it. One that attached before
        // this call stays; root's waits are bounded because of it.
        nix::sys::prctl::set_dumpable(false)
            .map_err(|e| format!("add-helper cannot keep other processes from tracing it: {e}"))?;
        if uid == 0 || euid == 0 {
            // Refused before anything is read.
            return Err(may_run(uid, euid, "", None).err().unwrap_or_default());
        }
        let cfg = load_build(Path::new(CONFIG_DIR), build).map_err(|e| e.to_string())?;
        let driver_uid = SystemUsers.user(&cfg.driver_user).map(|u| u.uid);
        may_run(uid, euid, &cfg.driver_user, driver_uid)?;
        Ok(cfg)
    };
    let cfg = match allowed() {
        Ok(cfg) => cfg,
        Err(why) => {
            let _ = say(&Answer::Refused(why), &mut out);
            return ExitCode::from(1);
        }
    };
    let gh = BoundedGh {
        timeout: GH_LIMIT,
        ..BoundedGh::new()
    };
    let dir = lock::dir_for(uid);
    match serve(ask, &cfg, &gh, uid, &dir, &mut out, &mut io::stdin()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) | Err(_) => ExitCode::from(1),
    }
}

/// The running child, and what it answered. Dropping it closes the child's standard input, which
/// ends the child and so frees the run lock; one that does not end is killed.
#[derive(Debug)]
pub struct Held {
    helper: Helper,
    /// Never [`Answer::Refused`]: a refusal is [`start`]'s error.
    pub answer: Answer,
}

impl Held {
    /// Whether the child still runs: to be asked just before the config is replaced, since the
    /// owner may have taken a while to answer. A child that ended has freed the run lock. One
    /// that runs holds the file it locked, but this does not prove that the lock's path still
    /// names that file: the folder is the driver user's.
    pub fn still_held(&self) -> Result<(), String> {
        let running = match &self.helper.0 {
            Some(child) => still_runs(child.id()),
            None => Ok(false),
        };
        match running {
            Ok(true) => Ok(()),
            Ok(false) => Err(
                "the helper that holds the build's run lock has ended, so a driver may have \
                 started; try again"
                    .to_string(),
            ),
            Err(e) => Err(format!(
                "whether the helper still holds the build's run lock cannot be told: {e}; try \
                 again"
            )),
        }
    }
}

/// The child, a process group's leader, not yet reaped; `None` once it is.
#[derive(Debug)]
struct Helper(Option<Child>);

impl Helper {
    /// Closes the child's standard input, gives it `wait` to exit, kills what is left of its
    /// group and reaps it, all in bounded time. `None` when it was ended before.
    fn end(&mut self, wait: Duration) -> Option<io::Result<ExitStatus>> {
        let mut child = self.0.take()?;
        drop(child.stdin.take());
        Some(end_group(&mut child, wait))
    }

    /// Kills the child at once, and says so for a message.
    fn kill(&mut self) -> String {
        match self.end(Duration::ZERO) {
            Some(Err(e)) => format!("it was killed ({e})"),
            _ => "it was killed".to_string(),
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if let Some(Err(e)) = self.end(END_WAIT) {
            // Not `eprintln!`, which panics when standard error is closed.
            let _ = writeln!(io::stderr(), "factoryctl: the helper did not end: {e}");
        }
    }
}

/// Starts the helper as the build's driver user, asks it `ask`, and gives it back holding the
/// run lock. Run as root. Any refusal, and anything wrong with the child or its answer, is an
/// `Err` with the reason, its control characters escaped, the child killed.
pub fn start(cfg: &BuildConfig, ask: &Ask, users: &dyn Users) -> Result<Held, String> {
    let exe = own_exe();
    start_with(
        cfg,
        ask,
        users,
        exe.as_deref().map_err(String::as_str),
        &|cmd| hold(cmd, ask, ANSWER_TIMEOUT),
    )
}

/// [`start`] with the binary's check (`exe`) and the spawning given. Every refusal before `spawn`
/// means nothing was started.
pub fn start_with(
    cfg: &BuildConfig,
    ask: &Ask,
    users: &dyn Users,
    exe: Result<&Path, &str>,
    spawn: &dyn Fn(Command) -> Result<Held, String>,
) -> Result<Held, String> {
    let not_run = "Nothing was changed";
    let (driver, groups) = driver_account(users, cfg)
        .map_err(|problem| format!("{}. {not_run}", problem.trim_end_matches(['.', ';'])))?;
    let exe = exe.map_err(|why| {
        format!("{why}. Install factoryctl root-owned (the package does). {not_run}")
    })?;
    let mut cmd = helper_command(exe, &cfg.name, ask, &driver);
    drop_to(&mut cmd, &driver, &groups);
    spawn(cmd)
}

/// The child: `<exe> add-helper <build> …`, with the driver's environment and home as
/// `doctor`'s, and all three streams pipes, so it never holds root's terminal.
pub fn helper_command(exe: &Path, build: &str, ask: &Ask, driver: &UserInfo) -> Command {
    let mut cmd = clean_command(exe, driver);
    cmd.args(["add-helper", build])
        .args(ask.args())
        .stdin(Stdio::piped());
    cmd
}

/// What came out of the child's standard output.
enum Said {
    Line(Vec<u8>),
    /// It closed before a whole line.
    Nothing,
    /// More than [`ANSWER_MAX`] bytes, or more than one line.
    TooMuch,
    Failed(io::Error),
}

/// Reads the one line, off this thread so that the wait for it is bounded.
fn read_answer(from: impl Read + Send + 'static) -> mpsc::Receiver<Said> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut from = BufReader::new(from.take(ANSWER_MAX as u64 + 1));
        let mut line = Vec::new();
        let said = match from.read_until(b'\n', &mut line) {
            Err(e) => Said::Failed(e),
            Ok(n) if n > ANSWER_MAX => Said::TooMuch,
            Ok(_) if line.last() != Some(&b'\n') => Said::Nothing,
            Ok(_) if !from.buffer().is_empty() => Said::TooMuch,
            Ok(_) => Said::Line(line),
        };
        let _ = tx.send(said);
    });
    rx
}

/// Runs `cmd` (which must lead its own process group, as [`drop_to`] makes it), waits at most
/// `limit` for its answer to `ask`, and gives it back still running. On any error the child is
/// ended, killed if need be, and reaped if its end is seen in time ([`end_group`]).
pub fn hold(mut cmd: Command, ask: &Ask, limit: Duration) -> Result<Held, String> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = cmd
        .spawn()
        .map_err(|e| format!("the helper could not be started as the driver user: {e}"))?;
    let mut helper = Helper(Some(child));
    let pipes = helper
        .0
        .as_mut()
        .and_then(|c| c.stdout.take().zip(c.stderr.take()));
    let Some((stdout, stderr)) = pipes else {
        return Err("the helper was started without its pipes".to_string());
    };
    let stderr = drain(stderr, STDERR_KEEP);
    let line = match read_answer(stdout).recv_timeout(limit) {
        Ok(Said::Line(line)) => line,
        Ok(Said::Nothing) => {
            let ended =
                helper
                    .end(END_WAIT)
                    .map_or("unknown status".to_string(), |end| match end {
                        Ok(status) => status.to_string(),
                        Err(e) => e.to_string(),
                    });
            let said = stderr.recv_timeout(END_WAIT).unwrap_or_default();
            let said = match said.trim() {
                "" => String::new(),
                text => format!(": {}", escape_controls(text)),
            };
            return Err(format!(
                "the helper ended without an answer ({ended}){said}"
            ));
        }
        Ok(Said::TooMuch) => {
            let killed = helper.kill();
            return Err(format!(
                "the helper said more than one line of at most {ANSWER_MAX} bytes; {killed}"
            ));
        }
        Ok(Said::Failed(e)) => {
            let killed = helper.kill();
            return Err(format!(
                "the helper's answer could not be read: {e}; {killed}"
            ));
        }
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
            let killed = helper.kill();
            return Err(format!(
                "the helper gave no answer in {} s; {killed}. Try again",
                limit.as_secs()
            ));
        }
    };
    let answer = check_answer(ask, &line)?;
    let held = Held { helper, answer };
    held.still_held()?;
    Ok(held)
}

/// The answer in `line`, when it is one to `ask` that may be used. What is only ever shown (the
/// paths that differ, every reason) has its control characters escaped; a refusal is an `Err`.
fn check_answer(ask: &Ask, line: &[u8]) -> Result<Answer, String> {
    let answer: Answer = serde_json::from_slice(line).map_err(|e| {
        let e = escape_controls(&e.to_string());
        format!("the helper's answer cannot be understood: {e}")
    })?;
    match (ask, answer) {
        (_, Answer::Refused(why)) => Err(escape_controls(&why)),
        (Ask::Lock, Answer::Locked) => Ok(Answer::Locked),
        (Ask::Plan { .. }, Answer::Plan { commit, text }) => {
            if !is_commit(&commit) {
                return Err("the helper's answer names no commit".to_string());
            }
            check_plan_text(&text).map_err(|why| format!("the plan the helper read {why}"))?;
            Ok(Answer::Plan { commit, text })
        }
        (
            Ask::Protected { .. },
            Answer::Protected {
                differ,
                not_compared,
                names,
            },
        ) => Ok(Answer::Protected {
            differ: differ.iter().map(|p| escape_controls(p)).collect(),
            not_compared: not_compared.map(|why| escape_controls(&why)),
            names,
        }),
        _ => Err("the helper answered another question than the one asked".to_string()),
    }
}

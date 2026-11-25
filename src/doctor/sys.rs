//! The system seam of the doctor: users, a bounded command runner and a path root, so tests
//! use fakes and a temporary folder.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::github::cli::{gh_cli_args, parse_failure};
use crate::github::{Gh, GhError, Method};

pub const CHILD_TIMEOUT: Duration = Duration::from_secs(15);
const KEEP: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInfo {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub home: PathBuf,
}

pub trait Users {
    fn user(&self, name: &str) -> Option<UserInfo>;
    fn group_gid(&self, name: &str) -> Option<u32>;
    fn group_name(&self, gid: u32) -> Option<String>;
    /// Every gid the user is in: its primary group and the supplementary ones.
    fn groups_of(&self, user: &UserInfo) -> Vec<u32>;
}

pub struct SystemUsers;

impl Users for SystemUsers {
    fn user(&self, name: &str) -> Option<UserInfo> {
        let u = nix::unistd::User::from_name(name).ok().flatten()?;
        Some(UserInfo {
            name: u.name,
            uid: u.uid.as_raw(),
            gid: u.gid.as_raw(),
            home: u.dir,
        })
    }

    fn group_gid(&self, name: &str) -> Option<u32> {
        nix::unistd::Group::from_name(name)
            .ok()
            .flatten()
            .map(|g| g.gid.as_raw())
    }

    fn group_name(&self, gid: u32) -> Option<String> {
        nix::unistd::Group::from_gid(nix::unistd::Gid::from_raw(gid))
            .ok()
            .flatten()
            .map(|g| g.name)
    }

    fn groups_of(&self, user: &UserInfo) -> Vec<u32> {
        let mut all = vec![user.gid];
        if let Ok(cname) = std::ffi::CString::new(user.name.as_str())
            && let Ok(list) =
                nix::unistd::getgrouplist(&cname, nix::unistd::Gid::from_raw(user.gid))
        {
            for g in list {
                if !all.contains(&g.as_raw()) {
                    all.push(g.as_raw());
                }
            }
        }
        all
    }
}

#[derive(Debug, Clone)]
pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub trait Runner {
    fn run(&self, argv: &[&str]) -> Result<Ran, String>;
}

pub struct SystemRunner {
    pub timeout: Duration,
}

/// Reads to the end, keeping the first `keep` bytes; the rest is read and dropped so the
/// child never blocks on a full pipe. The text is sent when the pipe closes; a thread whose
/// pipe stays open is abandoned by the caller.
fn drain(mut r: impl Read + Send + 'static, keep: usize) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = keep.saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        }
        let _ = tx.send(String::from_utf8_lossy(&kept).into_owned());
    });
    rx
}

/// Kills, with `SIGKILL`, the process group led by `pid` (a child started as its group's
/// leader: `process_group(0)`, or `setsid` before exec).
pub(crate) fn kill_group(pid: u32) {
    if let Ok(raw) = i32::try_from(pid) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(raw),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

/// Waits for `child`, a process group's leader, until `timeout` after `start`. At the deadline
/// its whole group is killed, the child is killed and reaped, and the answer is `Ok(None)`.
pub(crate) fn wait_or_kill(
    child: &mut Child,
    start: Instant,
    timeout: Duration,
) -> std::io::Result<Option<ExitStatus>> {
    loop {
        if let Some(s) = child.try_wait()? {
            return Ok(Some(s));
        }
        if start.elapsed() >= timeout {
            kill_group(child.id());
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The environment a bounded child gets.
#[derive(Clone, Copy)]
enum ChildEnv {
    /// Cleared, then `PATH=/usr/local/bin:/usr/bin` and `LC_ALL=C`.
    Clean,
    /// This process's own, unchanged (`gh`'s login is the driver user's).
    Keep,
}

/// Runs `prog` (an absolute path) with `args`: stdin `/dev/null`, its own process group, at
/// most `timeout`, keeping `keep` bytes of each output. On the deadline the whole group is
/// killed and the error is `<label> did not finish in <n> s`.
fn run_bounded(
    prog: &Path,
    args: &[String],
    label: &str,
    child_env: ChildEnv,
    timeout: Duration,
    keep: usize,
) -> Result<Ran, String> {
    if !prog.is_absolute() {
        return Err(format!("{} is not an absolute path", prog.display()));
    }
    let mut cmd = Command::new(prog);
    cmd.args(args);
    if let ChildEnv::Clean = child_env {
        cmd.env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin")
            .env("LC_ALL", "C");
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own process group, so a timeout kills grandchildren too.
        .process_group(0)
        .spawn()
        .map_err(|e| format!("{label}: {e}"))?;
    let out = child.stdout.take().map(|r| drain(r, keep));
    let err = child.stderr.take().map(|r| drain(r, keep));
    let start = Instant::now();
    let pid = child.id();
    let timed_out = || {
        kill_group(pid);
        format!("{label} did not finish in {} s", timeout.as_secs())
    };
    let status = match wait_or_kill(&mut child, start, timeout) {
        Ok(Some(s)) => s,
        Ok(None) => return Err(timed_out()),
        Err(e) => return Err(format!("{label}: {e}")),
    };
    // The readers are bounded by the same deadline; one still open (a grandchild holds
    // the pipe) is abandoned.
    let read = |rx: Option<mpsc::Receiver<String>>| match rx {
        None => Ok(String::new()),
        Some(rx) => rx
            .recv_timeout(timeout.saturating_sub(start.elapsed()))
            .map_err(|_| ()),
    };
    let (stdout, stderr) = match (read(out), read(err)) {
        (Ok(o), Ok(e)) => (o, e),
        _ => return Err(timed_out()),
    };
    Ok(Ran {
        code: status.code(),
        stdout,
        stderr,
    })
}

impl Runner for SystemRunner {
    fn run(&self, argv: &[&str]) -> Result<Ran, String> {
        let Some((&prog, args)) = argv.split_first() else {
            return Err("no command to run".to_string());
        };
        if !prog.starts_with('/') {
            return Err(format!("{prog} is not an absolute path"));
        }
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        run_bounded(
            Path::new(prog),
            &args,
            prog,
            ChildEnv::Clean,
            self.timeout,
            KEEP,
        )
    }
}

/// How much of `gh`'s answer is kept: a workflow file's base64 or a page of 100 labels is well
/// over `KEEP`. An answer cut short is unparseable, so an error, never a misread.
const GH_KEEP: usize = 16 * 1024 * 1024;

/// The `Gh` trait over `gh api`, as `GhCli` runs it (the same arguments, the driver user's own
/// environment for its login, failures parsed the same way), but with stdin `/dev/null`, in
/// its own process group and bounded: a `gh` that hangs is killed at `timeout` and the call is
/// an error, `gh did not finish in <n> s`. `doctor` uses it; `run` keeps `GhCli`.
pub struct BoundedGh {
    /// `/usr/bin/gh`; a test's stand-in in tests.
    pub program: PathBuf,
    pub timeout: Duration,
}

impl BoundedGh {
    pub fn new() -> BoundedGh {
        BoundedGh {
            program: PathBuf::from("/usr/bin/gh"),
            timeout: CHILD_TIMEOUT,
        }
    }
}

impl Default for BoundedGh {
    fn default() -> Self {
        BoundedGh::new()
    }
}

impl Gh for BoundedGh {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        let ran = run_bounded(
            &self.program,
            &gh_cli_args(method, path, fields),
            "gh",
            ChildEnv::Keep,
            self.timeout,
            GH_KEEP,
        )
        .map_err(|message| GhError {
            status: None,
            message,
        })?;
        if ran.code != Some(0) {
            return Err(parse_failure(&ran.stdout, &ran.stderr));
        }
        if ran.stdout.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&ran.stdout).map_err(|e| GhError {
            status: None,
            message: format!(
                "unparseable answer: {e}: {}",
                ran.stdout.chars().take(200).collect::<String>()
            ),
        })
    }
}

pub struct Sys<'a> {
    /// "/" in production; a test's folder in tests.
    pub root: &'a Path,
    /// Who system files must belong to: 0 in production, the test's uid in tests.
    pub owner: u32,
    pub users: &'a dyn Users,
    pub runner: &'a dyn Runner,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    pub now: time::OffsetDateTime,
    /// The uid this process runs as.
    pub uid: u32,
}

impl Sys<'_> {
    /// `root` joined with the path's text after its leading "/".
    pub fn at(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }
}

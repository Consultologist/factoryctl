//! The system seam of the doctor: users, a bounded command runner and a path root, so tests
//! use fakes and a temporary folder.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::github::cli::{
    READ_LIMIT, WRITE_LIMIT, gh_cli_args, parse_answer, parse_failure_as, timed_out,
};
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

/// The account database as a [`HomeLookup`](crate::config::HomeLookup), for
/// [`check_accounts`](crate::config::check_accounts).
pub struct UsersHomes<'a>(pub &'a dyn Users);

impl crate::config::HomeLookup for UsersHomes<'_> {
    fn home(&self, user: &str) -> Option<PathBuf> {
        self.0.user(user).map(|u| u.home)
    }
}

/// The build user's groups against the driver user's (R2-8): the build user in
/// `factoryctl-drivers` (which reaches every build's socket), and every group the two share, each
/// a sentence naming the `gpasswd -d` (or `usermod -g`) that ends it. Empty when none. The root
/// step, `run` and `doctor`'s `groups` row all use this.
pub fn group_overlap(users: &dyn Users, driver: &UserInfo, builder: &UserInfo) -> Vec<String> {
    use crate::config::DRIVERS_GROUP;
    let mut problems = Vec::new();
    let driver_groups = users.groups_of(driver);
    let builder_groups = users.groups_of(builder);
    let drivers_gid = users.group_gid(DRIVERS_GROUP);
    let (b, d) = (&builder.name, &driver.name);
    if let Some(gid) = drivers_gid
        && builder_groups.contains(&gid)
    {
        problems.push(format!(
            "{b} is in {DRIVERS_GROUP}. Run: sudo gpasswd -d {b} {DRIVERS_GROUP}"
        ));
    }
    for gid in &builder_groups {
        if !driver_groups.contains(gid) || Some(*gid) == drivers_gid {
            continue;
        }
        let g = users.group_name(*gid).unwrap_or_else(|| gid.to_string());
        let fix = if builder.gid == *gid && driver.gid == *gid {
            format!("give {b} a primary group of its own (sudo usermod -g <group> {b})")
        } else if driver.gid == *gid {
            // The group is the driver's primary group: the build user is a member of it.
            format!("sudo gpasswd -d {b} {g}")
        } else if builder.gid == *gid {
            // The group is the build user's primary group: the driver is a member of it.
            format!("sudo gpasswd -d {d} {g}")
        } else {
            format!("sudo gpasswd -d {b} {g}")
        };
        problems.push(format!(
            "the build user {b} and the driver user {d} share the group {g}. Run: {fix}"
        ));
    }
    problems
}

/// [`group_overlap`] for two accounts by name, as the root step and `run` check them before a
/// session: an account that cannot be found is a problem too. Empty when all is well.
pub fn groups_apart(users: &dyn Users, driver: &str, builder: &str) -> Vec<String> {
    match (users.user(driver), users.user(builder)) {
        (Some(d), Some(b)) => group_overlap(users, &d, &b),
        (d, b) => [(driver, d.is_none()), (builder, b.is_none())]
            .into_iter()
            .filter(|(_, missing)| *missing)
            .map(|(u, _)| format!("the account {u} is not a user on this system"))
            .collect(),
    }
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
pub(crate) fn drain(mut r: impl Read + Send + 'static, keep: usize) -> mpsc::Receiver<String> {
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
/// leader: `process_group(0)`, or `setsid` before exec). Called only while the leader is not
/// yet reaped (alive, or a zombie this process has not waited for), so the pgid cannot have
/// been reused.
fn kill_group(pid: u32) {
    if let Ok(raw) = i32::try_from(pid) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(raw),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

/// Why [`spawn_within`] gave no child.
#[derive(Debug)]
pub(crate) enum SpawnFail {
    /// The spawn had not returned within the limit: the child had not yet changed user and started
    /// its program (a process able to stop it there holds it). It is ended, and reaped, by the
    /// thread that spawns it, if and when the spawn returns.
    TimedOut,
    Failed(std::io::Error),
}

/// `cmd.spawn()`, in at most `limit`. A spawn waits until the child has run its `pre_exec` and
/// started its program, so a child stopped before that would hold the caller without end. The
/// spawn runs on a thread of its own; if it returns after the limit, that thread ends the
/// child's group (the child must lead it) and reaps it, so none is left behind.
pub(crate) fn spawn_within(mut cmd: Command, limit: Duration) -> Result<Child, SpawnFail> {
    let (tx, rx) = mpsc::channel();
    let abandoned = std::sync::Arc::new(std::sync::Mutex::new(false));
    let theirs = std::sync::Arc::clone(&abandoned);
    std::thread::spawn(move || {
        let spawned = cmd.spawn();
        // The result is sent while the flag is held, so it is either seen by the caller after
        // the limit, or seen as unwanted here: never both, never neither.
        let guard = theirs.lock();
        let wanted = guard.as_ref().is_ok_and(|gone| !**gone);
        if wanted {
            let _ = tx.send(spawned);
        } else if let Ok(mut late) = spawned {
            drop(guard);
            kill_group(late.id());
            let _ = late.kill();
            let _ = reap(&mut late, REAP_WAIT);
        }
    });
    let outcome = match rx.recv_timeout(limit) {
        Ok(spawned) => Some(spawned),
        Err(_) => {
            if let Ok(mut gone) = abandoned.lock() {
                *gone = true;
            }
            rx.try_recv().ok()
        }
    };
    match outcome {
        Some(Ok(child)) => Ok(child),
        Some(Err(e)) => Err(SpawnFail::Failed(e)),
        None => Err(SpawnFail::TimedOut),
    }
}

/// How long a killed child gets to be reaped.
const REAP_WAIT: Duration = Duration::from_secs(2);

/// Reaps `child`, which was just killed, within `limit`; past it, a `TimedOut` error, the child
/// not reaped. Never a plain `wait`: Linux hides the end of a traced process from its parent
/// until the tracer lets it go, so a process of the child's own user could hold root there.
fn reap(child: &mut Child, limit: Duration) -> std::io::Result<ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if start.elapsed() >= limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "process {} was killed, but its end was not seen (another process may be \
                     tracing it)",
                    child.id()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether `pid`, our unreaped child, still runs. `waitid` alone does not tell: it says a traced
/// child is alive after it ended, so its state in `/proc` must say so too. A state that cannot be
/// read counts as ended.
pub(crate) fn still_runs(pid: u32) -> std::io::Result<bool> {
    if exited_unreaped(pid)? {
        return Ok(false);
    }
    let stat = std::fs::read(format!("/proc/{pid}/stat")).unwrap_or_default();
    Ok(stat_says_running(&String::from_utf8_lossy(&stat)))
}

/// Whether a `/proc/<pid>/stat` line is of a process that has not ended: its state, the first
/// field after the name's closing `)`, is there and is not `Z`, `X` or `x`.
fn stat_says_running(stat: &str) -> bool {
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .is_some_and(|state| !matches!(state, "Z" | "X" | "x"))
}

/// Whether `pid`, our child, has exited, without reaping it (`WNOWAIT`): it stays a zombie, so
/// its pid and its process group's id cannot be reused until it is reaped.
fn exited_unreaped(pid: u32) -> std::io::Result<bool> {
    use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
    let raw = i32::try_from(pid).map_err(|_| std::io::Error::other("pid out of range"))?;
    match waitid(
        Id::Pid(nix::unistd::Pid::from_raw(raw)),
        WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT,
    ) {
        Ok(WaitStatus::StillAlive) => Ok(false),
        Ok(_) => Ok(true),
        Err(e) => Err(std::io::Error::from(e)),
    }
}

/// How a bounded child ended.
pub(crate) enum GroupEnd<T> {
    /// It exited, and every reader finished: its status and the readers' results, in order.
    Done(ExitStatus, Vec<T>),
    /// The deadline passed (the child, or a reader whose pipe a grandchild holds): the group
    /// was killed, then the child reaped, unless its end was not seen within [`REAP_WAIT`].
    TimedOut,
}

/// Waits for `child`, a process group's leader, and for `readers` (each sends once, when its
/// pipe closes), all within `timeout` after `start`. The order makes a group kill safe: the
/// child's exit is seen without reaping it (`waitid` with `WNOWAIT`), the readers are waited
/// for, the group is killed if the deadline passed or a reader is still open, and only then is
/// the child reaped (after a kill, within [`REAP_WAIT`]; past it, it is left). No group kill is
/// ever sent after the reap.
pub(crate) fn wait_group<T>(
    child: &mut Child,
    start: Instant,
    timeout: Duration,
    readers: Vec<mpsc::Receiver<T>>,
) -> std::io::Result<GroupEnd<T>> {
    wait_group_with(child, start, timeout, readers, &kill_group, &|| None)
}

/// [`wait_group`] that also ends the group when `stop` says why (`init checkouts`'s signals,
/// 0.5.0): `stop` is asked at every poll, while the child runs and while its pipes are read;
/// when it gives a reason, the group is killed and the child reaped as at the deadline, and the
/// result is an `Interrupted` error holding the reason.
pub(crate) fn wait_group_until<T>(
    child: &mut Child,
    start: Instant,
    timeout: Duration,
    readers: Vec<mpsc::Receiver<T>>,
    stop: &dyn Fn() -> Option<String>,
) -> std::io::Result<GroupEnd<T>> {
    wait_group_with(child, start, timeout, readers, &kill_group, stop)
}

/// How often a bounded wait looks again.
const POLL: Duration = Duration::from_millis(10);

/// [`wait_group_until`] with the group kill given (a test records when it is called).
fn wait_group_with<T>(
    child: &mut Child,
    start: Instant,
    timeout: Duration,
    readers: Vec<mpsc::Receiver<T>>,
    kill: &dyn Fn(u32),
    stop: &dyn Fn() -> Option<String>,
) -> std::io::Result<GroupEnd<T>> {
    let pid = child.id();
    // Kill the group (the leader is unreaped here), then the child, then reap it if it can be.
    let kill_then_reap = |child: &mut Child| {
        kill(pid);
        let _ = child.kill();
        let _ = reap(child, REAP_WAIT);
    };
    let stopped = |child: &mut Child, why: String| {
        kill_then_reap(child);
        std::io::Error::new(std::io::ErrorKind::Interrupted, why)
    };
    loop {
        if let Some(why) = stop() {
            return Err(stopped(child, why));
        }
        match exited_unreaped(pid) {
            Ok(true) => break,
            Ok(false) => {}
            Err(e) => {
                kill_then_reap(child);
                return Err(e);
            }
        }
        if start.elapsed() >= timeout {
            kill_then_reap(child);
            return Ok(GroupEnd::TimedOut);
        }
        std::thread::sleep(POLL);
    }
    let mut got = Vec::with_capacity(readers.len());
    for rx in readers {
        loop {
            if let Some(why) = stop() {
                return Err(stopped(child, why));
            }
            let left = timeout.saturating_sub(start.elapsed());
            match rx.recv_timeout(left.min(POLL)) {
                Ok(v) => {
                    got.push(v);
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) if start.elapsed() < timeout => {}
                Err(_) => {
                    // A grandchild still holds the pipe: the group is killed while its leader
                    // is still an unreaped zombie, then the leader is reaped.
                    kill_then_reap(child);
                    return Ok(GroupEnd::TimedOut);
                }
            }
        }
    }
    let status = child.wait()?;
    Ok(GroupEnd::Done(status, got))
}

/// The signals that end `init checkouts` from outside while it acts (0.5.0): `SIGINT` (Ctrl-C),
/// `SIGTERM` and `SIGHUP` (its terminal gone).
pub(crate) fn interrupt_signals() -> nix::sys::signal::SigSet {
    use nix::sys::signal::{SigSet, Signal};
    let mut set = SigSet::empty();
    for s in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
        set.add(s);
    }
    set
}

/// While it lives, [`interrupt_signals`] do not end the process: they are blocked on the
/// calling thread (and on every thread it starts after, which inherits the mask) and read from a
/// `signalfd`, so a step that is running can be ended and the temporary files removed before
/// the command stops. A signal blocked before is left as it was. A child does not inherit the
/// block: [`super::drop::drop_to`] and the bounded children's start unblock the three before
/// exec. A thread started before this one exists keeps its own mask: production makes it on the
/// main thread, before any other thread is started. `SIGKILL` still ends the process at once.
pub(crate) struct Interrupts {
    fd: nix::sys::signalfd::SignalFd,
    blocked: nix::sys::signal::SigSet,
    got: std::cell::Cell<Option<&'static str>>,
}

impl Interrupts {
    /// Blocks the signals not already blocked, and opens the `signalfd` that reads them.
    pub(crate) fn block() -> Result<Interrupts, String> {
        use nix::sys::signal::SigSet;
        use nix::sys::signalfd::{SfdFlags, SignalFd};
        let before = SigSet::thread_get_mask()
            .map_err(|e| format!("Cannot read the signal mask: {e}; nothing was done."))?;
        let mut blocked = SigSet::empty();
        for s in interrupt_signals().iter() {
            if !before.contains(s) {
                blocked.add(s);
            }
        }
        blocked.thread_block().map_err(|e| {
            format!("Cannot block SIGINT, SIGTERM and SIGHUP: {e}; nothing was done.")
        })?;
        match SignalFd::with_flags(&blocked, SfdFlags::SFD_NONBLOCK | SfdFlags::SFD_CLOEXEC) {
            Ok(fd) => Ok(Interrupts {
                fd,
                blocked,
                got: std::cell::Cell::new(None),
            }),
            Err(e) => {
                let _ = blocked.thread_unblock();
                Err(format!(
                    "Cannot read SIGINT, SIGTERM and SIGHUP (signalfd): {e}; nothing was done."
                ))
            }
        }
    }

    /// The first of the signals that has arrived, by name (`SIGINT`), once one has: it stays
    /// arrived. Any other waiting is read too, so none is delivered when the block ends.
    pub(crate) fn arrived(&self) -> Option<String> {
        // A read error is no signal: the read is tried again at the next look.
        while let Ok(Some(info)) = self.fd.read_signal() {
            let name = i32::try_from(info.ssi_signo)
                .ok()
                .and_then(|n| nix::sys::signal::Signal::try_from(n).ok())
                .map_or("a signal", |s| s.as_str());
            if self.got.get().is_none() {
                self.got.set(Some(name));
            }
        }
        self.got.get().map(str::to_string)
    }
}

impl Drop for Interrupts {
    /// Reads whatever arrived (so it is not delivered now), then unblocks what [`block`] blocked.
    ///
    /// [`block`]: Interrupts::block
    fn drop(&mut self) {
        let _ = self.arrived();
        let _ = self.blocked.thread_unblock();
    }
}

/// Ends `child`, a process group's leader: waits at most `wait` for it to exit (seen without
/// reaping it), kills whatever is left of its group, and only then reaps it, within
/// [`REAP_WAIT`]. An `Err` is a child whose end was not seen ([`reap`]).
pub(crate) fn end_group(child: &mut Child, wait: Duration) -> std::io::Result<ExitStatus> {
    end_group_with(child, wait, REAP_WAIT, &|child| {
        kill_group(child.id());
        let _ = child.kill();
    })
}

/// [`end_group`] with the reap's limit and the kill given (a test's kill does nothing).
fn end_group_with(
    child: &mut Child,
    wait: Duration,
    reap_limit: Duration,
    kill: &dyn Fn(&mut Child),
) -> std::io::Result<ExitStatus> {
    let start = Instant::now();
    let pid = child.id();
    while matches!(exited_unreaped(pid), Ok(false)) && start.elapsed() < wait {
        std::thread::sleep(Duration::from_millis(10));
    }
    kill(child);
    reap(child, reap_limit)
}

/// Has the kernel kill `cmd`'s child with `SIGKILL` when the process that starts it ends (#89),
/// so a child whose parent is killed from outside is not left running with no limit of ours. The
/// parent counts as the thread that spawns, which here waits for the child to its end. The
/// child also unblocks `SIGINT`, `SIGTERM` and `SIGHUP`, so it does not inherit
/// [`Interrupts`]' block.
fn end_with_parent(cmd: &mut Command) {
    let parent = nix::unistd::getpid();
    let interrupts = interrupt_signals();
    // SAFETY: the closure runs in the forked child before exec and calls only async-signal-safe
    // functions (`prctl`, `getppid`, `_exit`, `pthread_sigmask`), allocating nothing.
    #[allow(unsafe_code)]
    unsafe {
        cmd.pre_exec(move || {
            nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGKILL)
                .map_err(std::io::Error::from)?;
            // A parent that ended before the call above is not signalled by it.
            if nix::unistd::getppid() != parent {
                nix::libc::_exit(1);
            }
            interrupts.thread_unblock().map_err(std::io::Error::from)?;
            Ok(())
        });
    }
}

/// The environment a bounded child gets.
#[derive(Clone, Copy)]
enum ChildEnv {
    /// Cleared, then `PATH=/usr/local/bin:/usr/bin` and `LC_ALL=C`.
    Clean,
    /// This process's own, unchanged (`gh`'s login is the driver user's).
    Keep,
    /// [`ChildEnv::Keep`], and the child stays in its parent's process group, not a group of its
    /// own (the helper of `add`, which root kills as a group).
    KeepInGroup,
}

/// Runs `prog` (an absolute path) with `args`: stdin `/dev/null`, its own process group (except
/// with [`ChildEnv::KeepInGroup`], where it stays in its parent's), at most `timeout`, keeping
/// `keep` bytes of each output. On the deadline the child is killed (with its group when it
/// leads one) and the error is `<label> did not finish in <n> s`.
fn run_bounded(
    prog: &Path,
    args: &[String],
    label: &str,
    child_env: ChildEnv,
    timeout: Duration,
    keep: usize,
) -> Result<Ran, String> {
    let temp_root = std::env::temp_dir();
    run_bounded_apart(prog, args, label, child_env, timeout, keep, &temp_root).map_err(
        |e| match e {
            Unfinished::TimedOut(m) | Unfinished::Failed(m) => m,
        },
    )
}

/// Why a bounded child gave no answer.
pub(crate) enum Unfinished {
    /// It ran past its deadline and was killed: `<label> did not finish in <n> s`.
    TimedOut(String),
    /// It could not be run, or waited for.
    Failed(String),
}

/// [`run_bounded`] with a clean environment (a temporary home, run from `/`), the deadline kept
/// apart from a child that could not be run: for the root step's `journalctl` (0.3.0, #94).
pub(crate) fn run_clean(
    prog: &Path,
    args: &[String],
    label: &str,
    timeout: Duration,
    keep: usize,
) -> Result<Ran, Unfinished> {
    let temp_root = std::env::temp_dir();
    run_bounded_apart(
        prog,
        args,
        label,
        ChildEnv::Clean,
        timeout,
        keep,
        &temp_root,
    )
}

/// [`run_bounded`], a deadline kept apart from a child that could not be run.
fn run_bounded_apart(
    prog: &Path,
    args: &[String],
    label: &str,
    child_env: ChildEnv,
    timeout: Duration,
    keep: usize,
    temp_root: &Path,
) -> Result<Ran, Unfinished> {
    if !prog.is_absolute() {
        return Err(Unfinished::Failed(format!(
            "{} is not an absolute path",
            prog.display()
        )));
    }
    let mut cmd = Command::new(prog);
    cmd.args(args);
    // A clean child gets a temporary home (removed when this call ends) and runs from `/`, so
    // a tool such as `gh` writes nothing in the caller's folder.
    let _home = if let ChildEnv::Clean = child_env {
        let home = tempfile::Builder::new()
            .prefix("factoryctl-home-")
            .tempdir_in(temp_root)
            .map_err(|e| {
                Unfinished::Failed(format!("{label}: cannot make a temporary home: {e}"))
            })?;
        cmd.env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin")
            .env("LC_ALL", "C")
            .env("HOME", home.path())
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("XDG_CACHE_HOME", home.path().join("cache"))
            .current_dir("/");
        Some(home)
    } else {
        None
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !matches!(child_env, ChildEnv::KeepInGroup) {
        // Its own process group, so a timeout kills grandchildren too.
        cmd.process_group(0);
    }
    end_with_parent(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| Unfinished::Failed(format!("{label}: {e}")))?;
    let readers: Vec<_> = [
        child.stdout.take().map(|r| drain(r, keep)),
        child.stderr.take().map(|r| drain(r, keep)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let start = Instant::now();
    let (status, mut texts) = match wait_group(&mut child, start, timeout, readers) {
        Ok(GroupEnd::Done(status, texts)) => (status, texts.into_iter()),
        Ok(GroupEnd::TimedOut) => {
            return Err(Unfinished::TimedOut(format!(
                "{label} did not finish in {} s",
                timeout.as_secs()
            )));
        }
        Err(e) => return Err(Unfinished::Failed(format!("{label}: {e}"))),
    };
    // Both pipes were set to `piped`, so both readers exist, in this order.
    let stdout = texts.next().unwrap_or_default();
    let stderr = texts.next().unwrap_or_default();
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
/// its own process group unless `own_group` is false (the helper of `add`), and bounded: a `gh`
/// that hangs is killed at `timeout` and the call is an error, `gh did not finish in <n> s`.
/// `doctor`, `run`, `status` and `rulings` use it.
pub struct BoundedGh {
    /// `/usr/bin/gh`; a test's stand-in in tests.
    pub program: PathBuf,
    /// The limit of a read.
    pub timeout: Duration,
    /// The limit of a write (0.2.0, Task 15): a write that passes it has an unknown result.
    pub write_timeout: Duration,
    /// Whether each `gh` leads a process group of its own. The helper of `add` says no: its `gh`
    /// stays in the helper's group, which root kills as a whole. Either way the kernel ends a
    /// `gh` with the process that started it (#89).
    pub own_group: bool,
}

impl BoundedGh {
    /// `doctor`'s, `status`'s and `rulings`' `gh`: every call within [`CHILD_TIMEOUT`].
    pub fn new() -> BoundedGh {
        BoundedGh {
            program: PathBuf::from("/usr/bin/gh"),
            timeout: CHILD_TIMEOUT,
            write_timeout: CHILD_TIMEOUT,
            own_group: true,
        }
    }

    /// The driver's `gh` (`run`): a read within [`READ_LIMIT`], a write within [`WRITE_LIMIT`]
    /// (review C3).
    pub fn for_driver() -> BoundedGh {
        BoundedGh {
            program: PathBuf::from("/usr/bin/gh"),
            timeout: READ_LIMIT,
            write_timeout: WRITE_LIMIT,
            own_group: true,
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
        self.run(method, &gh_cli_args(method, path, fields), false)
    }

    fn comments_page(
        &self,
        vars: &crate::github::comments::CommentsVars,
    ) -> Result<Value, GhError> {
        self.run(
            Method::Get,
            &crate::github::comments::graphql_args(vars),
            true,
        )
    }
}

impl BoundedGh {
    /// Runs `gh` with `args`, within the limit of `method` (a read's for `GET`, a write's for
    /// any other): a `gh` killed at its limit is [`timed_out`]; a failed run is read by
    /// [`parse_failure_as`] (`graphql` for the comments' read); a whole answer that cannot be
    /// read is `Other`.
    fn run(&self, method: Method, args: &[String], graphql: bool) -> Result<Value, GhError> {
        let limit = if method == Method::Get {
            self.timeout
        } else {
            self.write_timeout
        };
        let env = if self.own_group {
            ChildEnv::Keep
        } else {
            ChildEnv::KeepInGroup
        };
        let ran = match run_bounded_apart(
            &self.program,
            args,
            "gh",
            env,
            limit,
            GH_KEEP,
            Path::new("/"),
        ) {
            Ok(ran) => ran,
            Err(Unfinished::TimedOut(_)) => return Err(timed_out(method, limit)),
            Err(Unfinished::Failed(message)) => return Err(GhError::other(message)),
        };
        if ran.code != Some(0) {
            return Err(parse_failure_as(&ran.stdout, &ran.stderr, graphql));
        }
        parse_answer(&ran.stdout)
    }
}

/// `doctor`'s `gh`, verified once before the run and GitHub sections: the bounded `gh` when its
/// program passed `probe::verified`, else one that runs nothing and answers every call with
/// `<program> was not run: <reason>`, so every check that needs `gh` fails, saying why.
pub enum DoctorGh {
    Bounded(BoundedGh),
    NotRun(String),
}

impl DoctorGh {
    /// `gh` when its program passes `probe::verified` under `sys`, else `NotRun`.
    pub fn checked(sys: &Sys, gh: BoundedGh) -> DoctorGh {
        let program = gh.program.to_string_lossy().into_owned();
        match super::probe::verified(sys, &program) {
            Ok(()) => DoctorGh::Bounded(gh),
            Err(why) => DoctorGh::NotRun(super::probe::not_run(&program, &why)),
        }
    }
}

impl Gh for DoctorGh {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        match self {
            DoctorGh::Bounded(gh) => gh.call(method, path, fields),
            DoctorGh::NotRun(why) => Err(GhError {
                status: None,
                message: why.clone(),
                kind: crate::github::GhErrorKind::Other,
            }),
        }
    }

    fn comments_page(
        &self,
        vars: &crate::github::comments::CommentsVars,
    ) -> Result<Value, GhError> {
        match self {
            DoctorGh::Bounded(gh) => gh.comments_page(vars),
            DoctorGh::NotRun(why) => Err(GhError {
                status: None,
                message: why.clone(),
                kind: crate::github::GhErrorKind::Other,
            }),
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Writes a script and returns the arguments that run it as `/usr/bin/sh <script>`: the
    /// script is only read, never executed, so a write descriptor leaked into a child forked by
    /// another test thread cannot make the exec fail with ETXTBSY.
    fn stub(dir: &Path, body: &str) -> Vec<String> {
        let p = dir.join("stub.sh");
        std::fs::write(&p, format!("{body}\n")).unwrap();
        vec![p.display().to_string()]
    }

    #[test]
    fn clean_child_gets_a_temporary_home() {
        let root = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let args = stub(
            tools.path(),
            "mkdir -p \"$HOME/.local/state/x\" && touch \"$HOME/.local/state/x/id\"\n\
             echo \"$HOME\"; echo \"$XDG_STATE_HOME\"; \\
             echo \"$XDG_CONFIG_HOME\"; echo \"$XDG_CACHE_HOME\"; pwd",
        );
        let ran = run_bounded_apart(
            Path::new("/usr/bin/sh"),
            &args,
            "stub",
            ChildEnv::Clean,
            Duration::from_secs(10),
            KEEP,
            root.path(),
        )
        .ok()
        .unwrap();
        let lines: Vec<&str> = ran.stdout.lines().collect();
        assert_eq!(lines.len(), 5, "{:?} {:?}", ran.stdout, ran.stderr);
        assert!(Path::new(lines[0]).starts_with(root.path()));
        assert_eq!(Path::new(lines[1]), Path::new(lines[0]).join("state"));
        assert_eq!(Path::new(lines[2]), Path::new(lines[0]).join("config"));
        assert_eq!(Path::new(lines[3]), Path::new(lines[0]).join("cache"));
        assert_eq!(lines[4], "/");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn clean_child_home_unmakeable_fails() {
        let tools = tempfile::tempdir().unwrap();
        let marker = tools.path().join("ran");
        let args = stub(tools.path(), &format!("touch '{}'", marker.display()));
        let missing = tools.path().join("no-such-folder");
        let err = run_bounded_apart(
            Path::new("/usr/bin/sh"),
            &args,
            "stub",
            ChildEnv::Clean,
            Duration::from_secs(10),
            KEEP,
            &missing,
        );
        match err {
            Err(Unfinished::Failed(m)) => assert!(m.contains("temporary home"), "{m}"),
            _ => panic!("expected Failed"),
        }
        assert!(!marker.exists());
    }

    /// The group kill is only ever sent while the leader is unreaped: at the kill, the child's
    /// `/proc` entry (alive or a zombie) still exists, and `try_wait` has not yet taken it.
    fn kills_before_reap(script: &str) {
        let mut child = Command::new("/usr/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let readers = vec![drain(child.stdout.take().unwrap(), 16)];
        let seen = Mutex::new(Vec::new());
        let kill = |p: u32| {
            let proc = Path::new("/proc").join(p.to_string());
            seen.lock().unwrap().push((p, proc.exists()));
            kill_group(p);
        };
        let end = wait_group_with(
            &mut child,
            Instant::now(),
            Duration::from_millis(300),
            readers,
            &kill,
            &|| None,
        )
        .unwrap();
        assert!(matches!(end, GroupEnd::TimedOut));
        assert_eq!(seen.into_inner().unwrap(), vec![(pid, true)]);
    }

    #[test]
    fn no_group_kill_after_reap_when_a_grandchild_holds_the_pipe() {
        // The leader exits at once; only the grandchild keeps the pipe open.
        kills_before_reap("/usr/bin/sleep 30 &");
    }

    #[test]
    fn no_group_kill_after_reap_at_the_deadline() {
        kills_before_reap("/usr/bin/sleep 30");
    }

    fn sleeper() -> Child {
        Command::new("/usr/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// A kill that does nothing stands in for a traced child, whose end Linux hides from its
    /// parent: the reap gives up at its limit instead of waiting for the child.
    #[test]
    fn the_reap_after_a_kill_is_bounded() {
        let mut child = sleeper();
        let start = Instant::now();
        let short = Duration::from_millis(200);
        let err = end_group_with(&mut child, short, short, &|_| {}).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "{err}");
        assert!(start.elapsed() < Duration::from_secs(5));
        // Still ours, and reaped once it does end.
        let status = end_group(&mut child, Duration::ZERO).unwrap();
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(9)
        );
    }

    /// The state follows the last `)`: a program's name may hold any text.
    #[test]
    fn proc_state_of_an_ended_process() {
        for (stat, runs) in [
            ("12 (factoryctl) S 1 12 12 0", true),
            ("12 (factoryctl) R 1 12 12 0", true),
            ("12 (factoryctl) Z 1 12 12 0", false),
            ("12 (factoryctl) X 1 12 12 0", false),
            ("12 (a) S (b) Z 1 12 12 0", false),
            ("12 (a) Z (b) S 1 12 12 0", true),
            ("12 (factoryctl", false),
            ("12 (factoryctl)", false),
            ("", false),
        ] {
            assert_eq!(stat_says_running(stat), runs, "{stat:?}");
        }
    }

    #[test]
    fn still_runs_follows_the_child() {
        let mut child = sleeper();
        assert!(still_runs(child.id()).unwrap());
        child.kill().unwrap();
        let start = Instant::now();
        // Not reaped: a zombie.
        while still_runs(child.id()).unwrap() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        child.wait().unwrap();
    }

    #[test]
    fn no_group_kill_when_all_is_done() {
        let mut child = Command::new("/usr/bin/sh")
            .args(["-c", "echo hi"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let readers = vec![drain(child.stdout.take().unwrap(), 16)];
        let called = Mutex::new(false);
        let kill = |_: u32| *called.lock().unwrap() = true;
        let end = wait_group_with(
            &mut child,
            Instant::now(),
            Duration::from_secs(10),
            readers,
            &kill,
            &|| None,
        )
        .unwrap();
        match end {
            GroupEnd::Done(s, texts) => {
                assert_eq!(s.code(), Some(0));
                assert_eq!(texts, vec!["hi\n".to_string()]);
            }
            GroupEnd::TimedOut => panic!("timed out"),
        }
        assert!(!*called.lock().unwrap());
    }

    /// A reason from `stop` while the child runs ends its group at once, well before the
    /// deadline, reaps it, and is an `Interrupted` error naming the reason.
    #[test]
    fn a_stop_kills_the_group_and_is_an_error() {
        let mut child = Command::new("/usr/bin/sh")
            .args(["-c", "/usr/bin/sleep 30 & /usr/bin/sleep 30"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let readers = vec![drain(child.stdout.take().unwrap(), 16)];
        let asked = Mutex::new(0u32);
        // The third poll says to stop: the child has been seen running first.
        let stop = || {
            let mut n = asked.lock().unwrap();
            *n += 1;
            (*n >= 3).then(|| "stopped by SIGINT".to_string())
        };
        let killed = Mutex::new(Vec::new());
        let kill = |p: u32| {
            killed.lock().unwrap().push(p);
            kill_group(p);
        };
        let start = Instant::now();
        let err = wait_group_with(
            &mut child,
            start,
            Duration::from_secs(60),
            readers,
            &kill,
            &stop,
        )
        .err()
        .unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted, "{err}");
        assert!(err.to_string().contains("SIGINT"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(10));
        assert_eq!(killed.into_inner().unwrap(), vec![pid]);
        // Reaped.
        assert!(child.try_wait().unwrap().is_some());
        // The grandchild went with the group.
        let group = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap());
        let gone = Instant::now();
        while nix::sys::signal::killpg(group, None).is_ok() {
            assert!(
                gone.elapsed() < Duration::from_secs(10),
                "the group lives on"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A stop while a grandchild holds the pipe (the leader gone) ends the group too.
    #[test]
    fn a_stop_while_the_pipes_are_read_kills_the_group() {
        let mut child = Command::new("/usr/bin/sh")
            .args(["-c", "/usr/bin/sleep 30 &"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id();
        let readers = vec![drain(child.stdout.take().unwrap(), 16)];
        // Stop only at the second look after the leader has exited: the first lets the wait
        // see the exit, so the stop comes while it waits on the pipe.
        let seen = Mutex::new(0u32);
        let stop = || {
            if !exited_unreaped(pid).unwrap_or(true) {
                return None;
            }
            let mut n = seen.lock().unwrap();
            *n += 1;
            (*n >= 2).then(|| "stopped by SIGTERM".to_string())
        };
        let killed = Mutex::new(Vec::new());
        let kill = |p: u32| {
            killed.lock().unwrap().push(p);
            kill_group(p);
        };
        let err = wait_group_with(
            &mut child,
            Instant::now(),
            Duration::from_secs(60),
            readers,
            &kill,
            &stop,
        )
        .err()
        .unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted, "{err}");
        assert_eq!(killed.into_inner().unwrap(), vec![pid]);
    }

    /// The signal mask a line of `/proc/self/status` shows (`SigBlk:`), as bits.
    fn sig_blk(status: &str) -> u64 {
        status
            .lines()
            .find_map(|l| l.strip_prefix("SigBlk:"))
            .map(|v| u64::from_str_radix(v.trim(), 16).unwrap())
            .unwrap()
    }

    /// A signal sent to this thread while blocked is read, named, and stays arrived; when the
    /// block ends, nothing is delivered and the mask is as before.
    #[test]
    fn interrupts_read_a_signal_and_restore_the_mask() {
        use nix::sys::pthread::{pthread_kill, pthread_self};
        use nix::sys::signal::{SigSet, Signal};
        let before = SigSet::thread_get_mask().unwrap();
        {
            let i = Interrupts::block().unwrap();
            let now = SigSet::thread_get_mask().unwrap();
            for s in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
                assert!(now.contains(s), "{s} not blocked");
            }
            assert_eq!(i.arrived(), None);
            pthread_kill(pthread_self(), Signal::SIGHUP).unwrap();
            pthread_kill(pthread_self(), Signal::SIGTERM).unwrap();
            assert_eq!(i.arrived().as_deref(), Some("SIGHUP"));
            assert_eq!(i.arrived().as_deref(), Some("SIGHUP"));
        }
        assert_eq!(SigSet::thread_get_mask().unwrap(), before);
    }

    /// A child started while the signals are blocked starts with them unblocked.
    #[test]
    fn a_child_does_not_inherit_the_block() {
        let i = Interrupts::block().unwrap();
        let mine = sig_blk(&std::fs::read_to_string("/proc/thread-self/status").unwrap());
        let bits = (1u64 << (2 - 1)) | (1u64 << (15 - 1)) | (1u64 << (1 - 1));
        assert_eq!(mine & bits, bits);
        let ran = run_bounded(
            Path::new("/usr/bin/cat"),
            &["/proc/self/status".to_string()],
            "cat",
            ChildEnv::Clean,
            Duration::from_secs(10),
            1 << 16,
        )
        .unwrap();
        assert_eq!(sig_blk(&ran.stdout) & bits, 0, "{}", ran.stdout);
        drop(i);
    }
}

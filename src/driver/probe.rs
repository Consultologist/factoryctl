//! What the driver checks before each session: no process of the build user is running, and
//! the checkout's protected files are GitHub's (docs/04 `run`, "Sessions"; docs/06 layers 1 and 6).

use std::io::ErrorKind;
use std::path::Path;

use crate::config::BuildConfig;
use crate::github::Gh;
use crate::protected::Protected;
use crate::tamper::{Checked, TamperFailure, Worktree, check_worktree, tamper_check};

/// Lists the running processes of a user.
pub trait ProcessProbe {
    /// The pids of `user`'s processes (by real uid). An error means "cannot tell", which the
    /// driver counts as stray processes.
    fn build_user_processes(&self, user: &str) -> Result<Vec<u32>, String>;
    /// The version of the build's own Claude Code, `program` (0.4.0, #86: under
    /// `/opt/factoryctl/claude`), run with `--version` only if it is root-owned and not writable
    /// by others, and only if `/usr/bin/claude`, which the session unit binds it over, is there;
    /// `Ok(None)` when it printed no version.
    fn claude_version(&self, program: &Path) -> Result<Option<String>, String>;
    /// The build user's lingering and user manager.
    fn user_manager(&self, user: &str) -> crate::user_manager::Facts;
}

/// The real probe: `/proc/<pid>/status`.
pub struct ProcProbe;

impl ProcessProbe for ProcProbe {
    fn build_user_processes(&self, user: &str) -> Result<Vec<u32>, String> {
        let uid = match nix::unistd::User::from_name(user) {
            Ok(Some(u)) => u.uid.as_raw(),
            Ok(None) => return Err(format!("no user {user}")),
            Err(e) => return Err(format!("cannot look up user {user}: {e}")),
        };
        proc_processes(Path::new("/proc"), uid)
    }

    fn claude_version(&self, program: &Path) -> Result<Option<String>, String> {
        use crate::doctor::sys::{CHILD_TIMEOUT, Sys, SystemRunner, SystemUsers};
        let runner = SystemRunner {
            timeout: CHILD_TIMEOUT,
        };
        let env = |k: &str| std::env::var(k).ok();
        let sys = Sys {
            root: Path::new("/"),
            owner: 0,
            users: &SystemUsers,
            runner: &runner,
            env: &env,
            now: time::OffsetDateTime::now_utc(),
            uid: nix::unistd::getuid().as_raw(),
        };
        claude_version_in(&sys, program)
    }

    fn user_manager(&self, user: &str) -> crate::user_manager::Facts {
        crate::user_manager::read_system(user)
    }
}

/// What the driver's probe answers for the build's Claude Code, `program`, on `sys`: first
/// `/usr/bin/claude` must be there, root-owned (the session unit binds the program over it, and
/// systemd would make a missing one: 0.4.0, choice 5); then the program checked root-owned and
/// never run otherwise; then the first word `<program> --version` prints, as printed (a
/// pre-release such as `2.1.331-beta` included), for the exact match against the build's version.
pub fn claude_version_in(
    sys: &crate::doctor::sys::Sys,
    program: &Path,
) -> Result<Option<String>, String> {
    use crate::doctor::probe;
    probe::verified(sys, probe::CLAUDE).map_err(|why| probe::usr_bin_claude_missing(&why))?;
    let shown = program.to_string_lossy();
    probe::verified(sys, &shown).map_err(|why| probe::not_run(&shown, &why))?;
    probe::claude_version_at(sys, &shown)
}

/// The pids under `proc` (a `/proc`) whose `status` gives `uid` as the real uid (the first
/// field of `Uid:`). A process that ends while it is read is skipped; any other error, or a
/// `status` without a readable `Uid:` line, is an error: the probe never answers "none" when
/// it could not tell.
///
/// `/proc` mounted with `hidepid=` hides other users' processes from the driver user, so the
/// scan would find none: pid 1's `status` (root's) must be readable first, or the probe fails
/// naming the option.
pub fn proc_processes(proc: &Path, uid: u32) -> Result<Vec<u32>, String> {
    let init = proc.join("1").join("status");
    if let Err(e) = std::fs::read_to_string(&init) {
        return Err(format!(
            "cannot read {} ({e}): is /proc mounted with hidepid=? Other users' processes \
             would be hidden from the driver",
            init.display()
        ));
    }
    let entries =
        std::fs::read_dir(proc).map_err(|e| format!("cannot list {}: {e}", proc.display()))?;
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot list {}: {e}", proc.display()))?;
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let file = entry.path().join("status");
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            // The process ended between the listing and the read.
            Err(e) if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(libc_esrch()) => {
                continue;
            }
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        let real = text
            .lines()
            .find_map(|l| l.strip_prefix("Uid:"))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|f| f.parse::<u32>().ok())
            .ok_or_else(|| format!("{}: no readable Uid line", file.display()))?;
        if real == uid {
            found.push(pid);
        }
    }
    Ok(found)
}

/// `ESRCH`: reading the `status` of a process that has just ended.
fn libc_esrch() -> i32 {
    nix::errno::Errno::ESRCH as i32
}

/// The tamper check before a session.
pub trait Tamper {
    /// `Ok` when no session changed the checkout: current, or only behind its base branch, with
    /// the folder links accepted; otherwise every problem found, or what could not be read from
    /// GitHub.
    fn check(&self) -> Result<Checked, TamperFailure>;

    /// `Ok` when every protected file in `area`'s worktree is the owner's, or there is no
    /// worktree; otherwise as [`Tamper::check`]. `since` is the integration branch's newest commit
    /// recorded before the area's first session, if there is one: a worktree is never behind it.
    fn check_worktree(&self, area: &str, since: Option<&str>) -> Result<Worktree, TamperFailure>;
}

/// The real check: the build's checkout against its base branch on GitHub.
pub struct RealTamper<'a> {
    pub gh: &'a dyn Gh,
    pub cfg: &'a BuildConfig,
    pub protected: &'a Protected,
}

impl Tamper for RealTamper<'_> {
    fn check(&self) -> Result<Checked, TamperFailure> {
        tamper_check(
            self.gh,
            &self.cfg.repository,
            &self.cfg.base_branch,
            &self.cfg.checkout,
            self.protected,
            self.cfg.tamper.folder_links,
        )
    }

    fn check_worktree(&self, area: &str, since: Option<&str>) -> Result<Worktree, TamperFailure> {
        check_worktree(self.gh, self.cfg, self.protected, area, since)
    }
}

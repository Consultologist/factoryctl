//! The system seam of the doctor: users, a bounded command runner and a path root, so tests
//! use fakes and a temporary folder.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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

/// Reads to the end, keeping the first `KEEP` bytes; the rest is read and dropped so the
/// child never blocks on a full pipe.
fn drain(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let room = KEEP.saturating_sub(kept.len());
                    kept.extend_from_slice(&buf[..n.min(room)]);
                }
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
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
        let mut child = Command::new(prog)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{prog}: {e}"))?;
        let out = child.stdout.take().map(drain);
        let err = child.stderr.take().map(drain);
        let start = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => {}
                Err(e) => return Err(format!("{prog}: {e}")),
            }
            if start.elapsed() >= self.timeout {
                let _ = child.kill();
                let _ = child.wait();
                // The reader threads are left to end on their own: a grandchild may hold the pipe.
                return Err(format!(
                    "{prog} did not finish in {} s",
                    self.timeout.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let stdout = out.and_then(|h| h.join().ok()).unwrap_or_default();
        let stderr = err.and_then(|h| h.join().ok()).unwrap_or_default();
        Ok(Ran {
            code: status.code(),
            stdout,
            stderr,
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

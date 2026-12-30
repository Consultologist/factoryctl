//! `init checkouts <build>` (0.5.0, #143): each repository with a deploy key cloned as the build
//! user, with that key, over SSH with GitHub's host keys from its API (never trusted on first
//! use), its `origin` then set to the key's host alias; the folders no key clones made; and the
//! driver user given read access to the checkouts, as setup's step 9 printed it in 0.4.0.
//!
//! Root never runs git: an existing checkout is read as data (doctor's readers), and git runs
//! as the build user only, through doctor's privilege drop. A checkout is never replaced: one
//! that differs stops everything before any change.

use super::install::{Confirm, Target};
use crate::config::{BuildConfig, DeployKey, check_accounts, deploy_keys};
use crate::doctor::drop::drop_to;
use crate::doctor::local::{head_branch, origin_url, remote_matches};
use crate::doctor::sys::{
    GroupEnd, Ran, Runner, SpawnFail, UserInfo, Users, UsersHomes, drain, spawn_within, wait_group,
};
use crate::fingerprint::{open_canonical_dir, read_regular_in, without_userinfo};
use crate::setup::shell::shell_quote;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::{Mode, fchmod, fstat};
use nix::unistd::{Gid, Uid, UnlinkatFlags, fchown, unlinkat};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long one command of the build user's (a clone) or of root's (a recursive `setfacl`) may
/// take before it is killed.
pub const CLONE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

const GIT: &str = "/usr/bin/git";
const MKDIR: &str = "/usr/bin/mkdir";
const SETFACL: &str = "/usr/bin/setfacl";
/// The temporary `known_hosts` the clones use, in the build user's `~/.ssh`.
const KNOWN_HOSTS: &str = "known_hosts.factoryctl-init";
/// The most a deploy key's file may hold.
const MAX_KEY: u64 = 64 * 1024;
/// How much of a child's output is kept.
const KEEP: usize = 64 * 1024;

/// What is at a checkout's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Existing {
    Missing,
    Matches,
    /// The text names the `doctor` row (`remote`, `checkout branch` or `checkout paths`) and
    /// what was found.
    Differs(String),
}

/// A command run as another user: production drops root's privileges ([`SystemAsUser`]),
/// tests script it.
pub trait AsUser {
    fn run(
        &self,
        user: &UserInfo,
        groups: &[u32],
        env: &[(&str, &str)],
        argv: &[&str],
    ) -> Result<Ran, String>;
}

/// The whole environment of a command run as `user`: `HOME`, `USER`, `PATH=/usr/bin:/bin`,
/// then `env`. Nothing of root's.
pub fn child_env(user: &UserInfo, env: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut all = vec![
        ("HOME".to_string(), user.home.to_string_lossy().into_owned()),
        ("USER".to_string(), user.name.clone()),
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
    ];
    all.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    all
}

/// [`AsUser`] for real: the program by its absolute path, the environment cleared and set to
/// [`child_env`], run from `/` with stdin `/dev/null`, root's privileges dropped by
/// [`drop_to`] (its own session, so its group is killed at `timeout`).
pub struct SystemAsUser {
    pub timeout: Duration,
}

impl AsUser for SystemAsUser {
    fn run(
        &self,
        user: &UserInfo,
        groups: &[u32],
        env: &[(&str, &str)],
        argv: &[&str],
    ) -> Result<Ran, String> {
        let Some((&prog, args)) = argv.split_first() else {
            return Err("no command to run".to_string());
        };
        if !prog.starts_with('/') {
            return Err(format!("{prog} is not an absolute path"));
        }
        let mut cmd = Command::new(prog);
        cmd.args(args)
            .env_clear()
            .envs(child_env(user, env))
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        drop_to(&mut cmd, user, groups);
        let start = Instant::now();
        let mut child = match spawn_within(cmd, self.timeout) {
            Ok(c) => c,
            Err(SpawnFail::Failed(e)) => return Err(format!("{prog}: {e}")),
            Err(SpawnFail::TimedOut) => {
                return Err(format!(
                    "{prog} did not start in {} s",
                    self.timeout.as_secs()
                ));
            }
        };
        let readers: Vec<_> = [
            child.stdout.take().map(|r| drain(r, KEEP)),
            child.stderr.take().map(|r| drain(r, KEEP)),
        ]
        .into_iter()
        .flatten()
        .collect();
        match wait_group(&mut child, start, self.timeout, readers) {
            Ok(GroupEnd::Done(status, texts)) => {
                let mut texts = texts.into_iter();
                Ok(Ran {
                    code: status.code(),
                    stdout: texts.next().unwrap_or_default(),
                    stderr: texts.next().unwrap_or_default(),
                })
            }
            Ok(GroupEnd::TimedOut) => Err(format!(
                "{prog} did not finish in {} s",
                self.timeout.as_secs()
            )),
            Err(e) => Err(format!("{prog}: {e}")),
        }
    }
}

/// `path` (absolute) under `base`.
fn under(base: &Path, path: &Path) -> PathBuf {
    base.join(path.strip_prefix("/").unwrap_or(path))
}

/// Each folder of `path` from the top, looked at under `base` without following a link: `None`
/// when every one is a folder, else what the `checkout paths` row would say; `Some(Missing)`
/// when one is not there.
fn walk(base: &Path, path: &Path) -> Option<Existing> {
    let mut so_far = PathBuf::from("/");
    for c in path.components() {
        let Component::Normal(part) = c else { continue };
        so_far.push(part);
        let shown = so_far.display();
        match std::fs::symlink_metadata(under(base, &so_far)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Existing::Missing),
            Err(e) => {
                return Some(Existing::Differs(format!(
                    "checkout paths: {shown} cannot be read: {e}."
                )));
            }
            Ok(m) if m.file_type().is_symlink() => {
                return Some(Existing::Differs(format!(
                    "checkout paths: {shown} is a link, and a link is never followed. Use the \
                     real path in the config."
                )));
            }
            Ok(m) if !m.is_dir() => {
                return Some(Existing::Differs(format!(
                    "checkout paths: {shown} is not a folder."
                )));
            }
            Ok(_) => {}
        }
    }
    None
}

/// What is at `checkout` (an absolute path, read under `base`), for the repository `repo`
/// whose deploy key's host alias is `alias`: its `.git/config` and `.git/HEAD` read as data
/// with doctor's readers, never with git, and no link followed. `branch` is `Some(base
/// branch)` for the build's own checkout only, as doctor checks it.
pub fn existing(
    base: &Path,
    checkout: &Path,
    alias: &str,
    repo: &str,
    branch: Option<&str>,
) -> Existing {
    if let Some(found) = walk(base, checkout) {
        return found;
    }
    let expected = format!("git@{alias}:{repo}.git");
    let config = checkout.join(".git/config");
    let shown = config.display().to_string();
    let url = match origin_url(&under(base, &config), &shown) {
        Ok(u) => u,
        Err(e) => {
            return Existing::Differs(format!(
                "remote: {e} Expected remote.origin.url {expected}."
            ));
        }
    };
    if !remote_matches(&url, alias, repo) {
        return Existing::Differs(format!(
            "remote: remote.origin.url in {shown} is {}, not {expected}.",
            without_userinfo(&url)
        ));
    }
    let Some(want) = branch else {
        return Existing::Matches;
    };
    let head = checkout.join(".git/HEAD");
    let shown = head.display().to_string();
    match head_branch(&under(base, &head), &shown) {
        Ok(Ok(b)) if b == want => Existing::Matches,
        Ok(Ok(b)) => Existing::Differs(format!(
            "checkout branch: {} is on {b}, not {want}.",
            checkout.display()
        )),
        Ok(Err(sha)) => Existing::Differs(format!(
            "checkout branch: {} is detached at {sha}, not on {want}.",
            checkout.display()
        )),
        Err(e) => Existing::Differs(format!("checkout branch: {e} Expected the branch {want}.")),
    }
}

/// A folder no deploy key clones (the worktrees' folder): `Matches` when it is a folder.
fn existing_folder(base: &Path, path: &Path) -> Existing {
    walk(base, path).unwrap_or(Existing::Matches)
}

/// The folders `setfacl -m u:<driver>:x` goes on: `home`, then every folder between it and
/// each checkout's parent, each once, in path order; for a checkout outside `home`, from its
/// first folder below `/`.
pub fn acl_folders(home: &Path, checkouts: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders = vec![home.to_path_buf()];
    for c in checkouts {
        let Some(parent) = c.parent() else {
            continue;
        };
        let mut cur = if parent.starts_with(home) {
            home.to_path_buf()
        } else {
            PathBuf::from("/")
        };
        let rest = parent.strip_prefix(&cur).unwrap_or(parent).to_path_buf();
        for comp in rest.components() {
            cur.push(comp);
            if !folders.contains(&cur) {
                folders.push(cur.clone());
            }
        }
    }
    folders
}

/// The build's checkouts, as setup's step 9 listed them: `[build] checkout`, the worktrees'
/// folder, then each content repository's.
fn checkouts(cfg: &BuildConfig) -> Vec<PathBuf> {
    let mut all = vec![cfg.checkout.clone(), cfg.worktrees.clone()];
    all.extend(cfg.content_repositories.iter().map(|(_, p)| p.clone()));
    all
}

fn key_of(cfg: &BuildConfig, path: &Path) -> Option<DeployKey> {
    deploy_keys(cfg)
        .into_iter()
        .find(|k| Path::new(&k.checkout) == path)
}

/// The base branch a clone of `k` is made on: the build's own repository only.
fn branch_of<'a>(cfg: &'a BuildConfig, k: &DeployKey) -> Option<&'a str> {
    (k.repository == cfg.repository).then_some(cfg.base_branch.as_str())
}

/// Root's `setfacl` commands, in order: search on each of [`acl_folders`], then read on each
/// checkout, now and for new files. `-P`: a link given as an argument is skipped, never
/// followed (each path is also checked just before).
fn acl_commands(cfg: &BuildConfig) -> Vec<(PathBuf, Vec<String>)> {
    let all = checkouts(cfg);
    let x = format!("u:{}:x", cfg.driver_user);
    let rx = format!("u:{}:rX", cfg.driver_user);
    let mut cmds = Vec::new();
    for f in acl_folders(&cfg.build_home, &all) {
        let p = f.to_string_lossy().into_owned();
        cmds.push((
            f,
            vec![SETFACL.into(), "-P".into(), "-m".into(), x.clone(), p],
        ));
    }
    for c in all {
        let p = c.to_string_lossy().into_owned();
        cmds.push((
            c.clone(),
            vec![
                SETFACL.into(),
                "-P".into(),
                "-R".into(),
                "-m".into(),
                rx.clone(),
                p.clone(),
            ],
        ));
        cmds.push((
            c,
            vec![
                SETFACL.into(),
                "-P".into(),
                "-R".into(),
                "-d".into(),
                "-m".into(),
                rx.clone(),
                p,
            ],
        ));
    }
    cmds
}

/// A command as the plan shows it: `setfacl …`, each word quoted for a shell when it needs it.
fn shown_command(argv: &[String]) -> String {
    argv.iter()
        .enumerate()
        .map(|(i, w)| {
            if i == 0 {
                Path::new(w)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| w.clone())
            } else {
                shell_quote(w)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The lines shown before asking: what is done with each checkout, then root's ACL commands.
pub fn plan(cfg: &BuildConfig, found: &[(PathBuf, Existing)]) -> Vec<String> {
    let b = &cfg.build_user;
    let mut lines = vec![format!("init checkouts {} will:", cfg.name)];
    let mut clones = false;
    for (path, state) in found {
        let p = path.display();
        let key = key_of(cfg, path);
        lines.push(match (state, &key) {
            (Existing::Missing, Some(k)) => {
                clones = true;
                let on = branch_of(cfg, k)
                    .map(|br| format!(" on the branch {br}"))
                    .unwrap_or_default();
                format!(
                    "  clone {} into {p} as {b}{on}, with the deploy key {}, then set its origin \
                     to git@{}:{}.git",
                    k.repository, k.alias, k.alias, k.repository
                )
            }
            (Existing::Missing, None) => format!("  make the folder {p} as {b}"),
            (Existing::Matches, Some(_)) => {
                format!("  {p}: already cloned, matches; it is left as it is")
            }
            (Existing::Matches, None) => format!("  {p}: already there; it is left as it is"),
            (Existing::Differs(why), _) => format!("  {p}: differs ({why}); nothing is done"),
        });
    }
    lines.push(format!(
        "  as root, give {} search access to the folders above the checkouts, and read access \
         to the checkouts, now and for new files:",
        cfg.driver_user
    ));
    for (_, argv) in acl_commands(cfg) {
        lines.push(format!("    {}", shown_command(&argv)));
    }
    if clones {
        lines.push(format!(
            "GitHub's host keys are read from https://api.github.com/meta, never trusted on \
             first use. Each deploy key is copied from {} to a 0600 file of {b}'s in {}/.ssh \
             for its clone, and removed after it.",
            cfg.credentials_dir().join("ssh").display(),
            cfg.build_home.display()
        ));
    }
    lines
}

/// What is at each checkout, in [`checkouts`]' order.
fn look(base: &Path, cfg: &BuildConfig) -> Vec<(PathBuf, Existing)> {
    checkouts(cfg)
        .into_iter()
        .map(|p| {
            let state = match key_of(cfg, &p) {
                Some(k) => existing(base, &p, &k.alias, &k.repository, branch_of(cfg, &k)),
                None => existing_folder(base, &p),
            };
            (p, state)
        })
        .collect()
}

/// The files root made in the build user's `~/.ssh`, removed on every path: by [`remove`]
/// whose failures are reported, and by `drop` (a panic) as a last resort, each failure
/// printed.
///
/// [`remove`]: Leftovers::remove
struct Leftovers {
    dir: Option<(OwnedFd, PathBuf)>,
    names: Vec<String>,
}

impl Leftovers {
    fn remove_one(&mut self, name: &str) -> Result<(), String> {
        self.names.retain(|n| n != name);
        let Some((dir, shown)) = &self.dir else {
            return Ok(());
        };
        match unlinkat(dir, name, UnlinkatFlags::NoRemoveDir) {
            Ok(()) | Err(nix::errno::Errno::ENOENT) => Ok(()),
            Err(e) => {
                let p = shown.join(name);
                Err(format!(
                    "{} could not be removed: {e}. Remove it yourself: sudo rm {}",
                    p.display(),
                    shell_quote(&p.to_string_lossy())
                ))
            }
        }
    }

    fn remove(&mut self) -> Vec<String> {
        let names = self.names.clone();
        names
            .iter()
            .filter_map(|n| self.remove_one(n).err())
            .collect()
    }
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        for e in self.remove() {
            eprintln!("factoryctl: error: {e}");
        }
    }
}

/// 8 random bytes as 16 hex digits, for a key file's name.
fn random_hex() -> Result<String, String> {
    let mut b = [0u8; 8];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| format!("Cannot read /dev/urandom: {e}."))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Writes `bytes` as the new file `name` in `dir` (`O_CREAT|O_EXCL|O_NOFOLLOW`, `0600`, then
/// `fchown` to `user`), recorded in `left` as soon as it exists.
fn write_private(
    left: &mut Leftovers,
    name: &str,
    bytes: &[u8],
    user: &UserInfo,
) -> Result<(), String> {
    let Some((dir, shown)) = &left.dir else {
        return Err("no folder to write in: this is a bug in factoryctl".to_string());
    };
    let p = shown.join(name);
    let fd = openat(
        dir,
        name,
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .map_err(|e| {
        format!(
            "Cannot make {}: {e}. If it is left from an earlier run, remove it (sudo rm {}), \
             then run this again.",
            p.display(),
            shell_quote(&p.to_string_lossy())
        )
    })?;
    left.names.push(name.to_string());
    let failed = |e: &dyn std::fmt::Display| format!("Cannot write {}: {e}.", p.display());
    fchown(
        &fd,
        Some(Uid::from_raw(user.uid)),
        Some(Gid::from_raw(user.gid)),
    )
    .map_err(|e| failed(&e))?;
    fchmod(&fd, Mode::from_bits_truncate(0o600)).map_err(|e| failed(&e))?;
    let mut f = std::fs::File::from(fd);
    f.write_all(bytes).map_err(|e| failed(&e))?;
    Ok(())
}

/// The build user's `~/.ssh` (under `base`), opened without following a link anywhere on its
/// path, and refused unless it is a folder of the build user's that no one else can write.
fn open_ssh_dir(base: &Path, home: &Path, user: &UserInfo) -> Result<(OwnedFd, PathBuf), String> {
    let ssh = home.join(".ssh");
    let shown = ssh.display();
    let fd = open_canonical_dir(&under(base, &ssh)).map_err(|e| {
        format!(
            "{shown} cannot be opened as a folder without following a link ({e}): a link on its \
             path is refused. Make it a real folder of {}'s.",
            user.name
        )
    })?;
    let st = fstat(&fd).map_err(|e| format!("Cannot read {shown}: {e}."))?;
    if st.st_uid != user.uid || st.st_mode & 0o022 != 0 {
        return Err(format!(
            "{shown} is not {}'s own folder, or others can write in it (uid {}, mode {:04o}): \
             make it {}'s, mode 0700.",
            user.name,
            st.st_uid,
            st.st_mode & 0o7777,
            user.name
        ));
    }
    Ok((fd, ssh))
}

/// The deploy key of `alias`, read by root from `<credentials>/<build>/ssh/<alias>` (under
/// `base`) without following a link.
fn read_key(base: &Path, cfg: &BuildConfig, alias: &str) -> Result<Vec<u8>, String> {
    let dir = cfg.credentials_dir().join("ssh");
    let shown = dir.join(alias);
    open_canonical_dir(&under(base, &dir))
        .map_err(|e| e.to_string())
        .and_then(|fd| read_regular_in(&fd, alias, MAX_KEY))
        .map_err(|e| {
            format!(
                "The deploy key {} cannot be read ({e}): put it there as setup's credentials \
                 step says (sudo factoryctl init credentials {} lists what is missing)",
                shown.display(),
                cfg.name
            )
        })
}

/// What a command's failure says: its exit code, or the error, and what it printed.
fn failure(r: Result<Ran, String>) -> Option<String> {
    match r {
        Ok(Ran { code: Some(0), .. }) => None,
        Ok(Ran { code, stderr, .. }) => {
            let how = code.map_or("was killed".to_string(), |c| format!("exited {c}"));
            Some(match stderr.trim() {
                "" => how,
                said => format!("{how}: {}", crate::service::escape_controls(said)),
            })
        }
        Err(e) => Some(e),
    }
}

/// The build user's account and groups, by the accounts `cfg` declares.
fn build_account(cfg: &BuildConfig, users: &dyn Users) -> Result<(UserInfo, Vec<u32>), String> {
    let b = users.user(&cfg.build_user).ok_or_else(|| {
        format!(
            "The build account {} does not exist: run sudo factoryctl init accounts {}; nothing \
             was done.",
            cfg.build_user, cfg.name
        )
    })?;
    let groups = users.groups_of(&b);
    Ok((b, groups))
}

/// Load the installed config of `build`, then [`init_checkouts`] on the real system: the
/// accounts, GitHub's meta by `curl`, git as the build user and `setfacl` as root, each bounded
/// by [`CLONE_TIMEOUT`].
pub fn init_checkouts_installed(
    t: &Target,
    build: &str,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let cfg = super::install::load_installed_build(t, build)?;
    init_checkouts(
        t,
        &cfg,
        &crate::doctor::sys::SystemUsers,
        &crate::github::meta::fetch_meta,
        &SystemAsUser {
            timeout: CLONE_TIMEOUT,
        },
        &crate::doctor::sys::SystemRunner {
            timeout: CLONE_TIMEOUT,
        },
        confirm,
        out,
    )
}

/// `init checkouts <build>`: refuse a clash; look at every checkout (one that differs stops
/// everything); show the plan and ask once; then clone each missing repository as the build
/// user with its deploy key, make the other missing folders, set the driver user's ACLs, and
/// name `doctor`. The key and `known_hosts` files are removed on every path. Root only: the
/// caller checks it ([`super::init_main`]).
#[allow(clippy::too_many_arguments)]
pub fn init_checkouts(
    t: &Target,
    cfg: &BuildConfig,
    users: &dyn Users,
    meta: &dyn Fn() -> Result<String, String>,
    as_user: &dyn AsUser,
    root: &dyn Runner,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let werr = |e: std::io::Error| format!("Cannot write to the terminal: {e}.");
    check_accounts(cfg, &UsersHomes(users)).map_err(|e| format!("{e}; nothing was done."))?;
    let (b, groups) = build_account(cfg, users)?;
    let found = look(t.base, cfg);
    let differs: Vec<String> = found
        .iter()
        .filter_map(|(p, s)| match s {
            Existing::Differs(why) => Some(format!("{}: {why}", p.display())),
            _ => None,
        })
        .collect();
    if !differs.is_empty() {
        return Err(format!(
            "{}\nA checkout is never replaced: correct it, or move it away, then run this again; \
             nothing was done.",
            differs.join("\n")
        ));
    }
    for l in plan(cfg, &found) {
        writeln!(out, "{l}").map_err(werr)?;
    }
    match confirm {
        Confirm::NoTerminal => {
            return Err(
                "there is no terminal to ask at: run it at a terminal; nothing was done."
                    .to_string(),
            );
        }
        Confirm::Ask(input) => {
            write!(out, "Go ahead? [y/N] ").map_err(werr)?;
            out.flush().map_err(werr)?;
            let mut line = String::new();
            let n = input
                .read_line(&mut line)
                .map_err(|e| format!("Cannot read the answer: {e}."))?;
            if n == 0 {
                writeln!(out).map_err(werr)?;
            }
            if !(n > 0 && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")) {
                return Err("nothing was done".to_string());
            }
        }
    }
    // The question may have waited for hours: the checkouts must still be as shown.
    if look(t.base, cfg) != found {
        return Err(
            "a checkout changed while the question waited: run this again; nothing was done."
                .to_string(),
        );
    }
    let mut left = Leftovers {
        dir: None,
        names: Vec::new(),
    };
    let result = act(t, cfg, &b, &groups, &found, meta, as_user, root, &mut left);
    let not_removed = left.remove();
    let result = match (result, not_removed.is_empty()) {
        (r, true) => r,
        (Ok(()), false) => Err(not_removed.join("\n")),
        (Err(e), false) => Err(format!("{e}\n{}", not_removed.join("\n"))),
    };
    result?;
    writeln!(out, "Next: sudo factoryctl doctor {}", cfg.name).map_err(werr)?;
    Ok(())
}

/// Steps 4 to 8 of `init checkouts`, after the "yes".
#[allow(clippy::too_many_arguments)]
fn act(
    t: &Target,
    cfg: &BuildConfig,
    b: &UserInfo,
    groups: &[u32],
    found: &[(PathBuf, Existing)],
    meta: &dyn Fn() -> Result<String, String>,
    as_user: &dyn AsUser,
    root: &dyn Runner,
    left: &mut Leftovers,
) -> Result<(), String> {
    let clones: Vec<DeployKey> = found
        .iter()
        .filter(|(_, s)| *s == Existing::Missing)
        .filter_map(|(p, _)| key_of(cfg, p))
        .collect();
    if !clones.is_empty() {
        let text = meta().map_err(|e| format!("{e}; nothing was done."))?;
        let known = crate::github::meta::known_hosts(&text)?;
        let mut keys = Vec::new();
        for k in &clones {
            keys.push(
                read_key(t.base, cfg, &k.alias).map_err(|e| format!("{e}; nothing was done."))?,
            );
        }
        let ssh = b.home.join(".ssh");
        let ssh_s = ssh.to_string_lossy().into_owned();
        if let Some(why) =
            failure(as_user.run(b, groups, &[], &[MKDIR, "-p", "-m", "0700", &ssh_s]))
        {
            return Err(format!("mkdir -p -m 0700 {ssh_s} as {} {why}.", b.name));
        }
        left.dir = Some(open_ssh_dir(t.base, &cfg.build_home, b)?);
        write_private(left, KNOWN_HOSTS, known.as_bytes(), b)?;
        let known_path = ssh.join(KNOWN_HOSTS);
        for (k, key) in clones.iter().zip(&keys) {
            let name = format!("factoryctl-init-{}-{}", k.alias, random_hex()?);
            write_private(left, &name, key, b)?;
            let ssh_command = format!(
                "ssh -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o \
                 UserKnownHostsFile={} -o ConnectTimeout=30",
                shell_quote(&ssh.join(&name).to_string_lossy()),
                shell_quote(&known_path.to_string_lossy())
            );
            let url = format!("git@github.com:{}.git", k.repository);
            let mut argv = vec![GIT, "clone"];
            if let Some(br) = branch_of(cfg, k) {
                argv.extend(["--branch", br]);
            }
            argv.extend([url.as_str(), k.checkout.as_str()]);
            let cloned = as_user.run(b, groups, &[("GIT_SSH_COMMAND", &ssh_command)], &argv);
            // The key is removed as soon as its clone ends.
            let removed = left.remove_one(&name);
            if let Some(why) = failure(cloned) {
                let mut e = format!(
                    "The clone of {} into {} as {} {why}. Nothing after it was done.",
                    k.repository, k.checkout, b.name
                );
                if let Err(r) = removed {
                    e.push('\n');
                    e.push_str(&r);
                }
                return Err(e);
            }
            removed?;
            let origin = format!("git@{}:{}.git", k.alias, k.repository);
            let set = [
                GIT,
                "-C",
                k.checkout.as_str(),
                "remote",
                "set-url",
                "origin",
                origin.as_str(),
            ];
            if let Some(why) = failure(as_user.run(b, groups, &[], &set)) {
                return Err(format!(
                    "git -C {} remote set-url origin {origin} as {} {why}. Run it yourself as \
                     {}; nothing after it was done.",
                    k.checkout, b.name, b.name
                ));
            }
        }
        left.remove_one(KNOWN_HOSTS)?;
    }
    for (p, _) in found
        .iter()
        .filter(|(p, s)| *s == Existing::Missing && key_of(cfg, p).is_none())
    {
        let ps = p.to_string_lossy().into_owned();
        if let Some(why) = failure(as_user.run(b, groups, &[], &[MKDIR, "-p", &ps])) {
            return Err(format!("mkdir -p {ps} as {} {why}.", b.name));
        }
    }
    for (path, argv) in acl_commands(cfg) {
        // A link is never given to root's setfacl (`-P` skips one swapped in after this look).
        let refused = match walk(t.base, &path) {
            None | Some(Existing::Matches) => None,
            Some(Existing::Missing) => Some(format!(
                "checkout paths: {} does not exist.",
                path.display()
            )),
            Some(Existing::Differs(why)) => Some(why),
        };
        if let Some(why) = refused {
            return Err(format!("{why} The ACLs from it on were not set."));
        }
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        if let Some(why) = failure(root.run(&words)) {
            return Err(format!(
                "{} {why}. The ACLs from it on were not set.",
                shown_command(&argv)
            ));
        }
    }
    Ok(())
}

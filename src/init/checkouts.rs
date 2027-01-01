//! `init checkouts <build>` (0.5.0, #143): each repository with a deploy key cloned as the build
//! user, with that key, over SSH with GitHub's host keys from its API (never trusted on first
//! use), its `origin` then set to the key's host alias; the folders no key clones made; and the
//! driver user given read access to the checkouts, as setup's step 9 printed it in 0.4.0.
//!
//! Root never runs git: an existing checkout is read as data (doctor's readers, relative to a
//! folder opened without following a link), and git runs as the build user only, through
//! doctor's privilege drop. Root never sets an ACL inside a tree the build user can write
//! either: each `setfacl` on a folder of the build user's runs as the build user (an owner may
//! set its own files' ACLs, so a link swapped in gains it nothing), and root's only on a folder
//! whose whole path is root's. A checkout is never replaced: one that differs, or a folder of
//! another owner, stops everything before any change.

use super::install::{Confirm, Target};
use crate::config::{BuildConfig, DeployKey, check_accounts, deploy_keys};
use crate::doctor::drop::drop_to;
use crate::doctor::local::{head_branch_in, origin_url_in, remote_matches};
use crate::doctor::sys::{
    GroupEnd, Interrupts, Ran, Runner, SpawnFail, UserInfo, Users, UsersHomes, drain, spawn_within,
    wait_group_until,
};
use crate::fingerprint::{
    StaleWorktree, list, open_canonical_dir, open_dir, read_regular_in, stale_worktrees,
    without_userinfo,
};
use crate::service::escape_controls;
use crate::setup::shell::shell_quote;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::{Mode, fchmod, fstat};
use nix::unistd::{Gid, Uid, UnlinkatFlags, fchown, unlinkat};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long one command of the build user's (a clone, or a recursive `setfacl` on a checkout)
/// may take before it is killed.
pub const CLONE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long one of root's `setfacl` commands (search access on a root-owned folder) may take.
pub const ROOT_SETFACL_TIMEOUT: Duration = Duration::from_secs(60);

const GIT: &str = "/usr/bin/git";
const MKDIR: &str = "/usr/bin/mkdir";
const SETFACL: &str = "/usr/bin/setfacl";
/// The clone's and `remote set-url`'s git reads no config but the repository's own: not the
/// build user's `~/.gitconfig`, nor the system's.
const NO_GIT_CONFIG: [(&str, &str); 2] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
];
/// The temporary `known_hosts` the clones use, in the build user's `~/.ssh`.
const KNOWN_HOSTS: &str = "known_hosts.factoryctl-init";
/// The start of the name of a deploy key's temporary copy in the build user's `~/.ssh`.
const KEY_PREFIX: &str = "factoryctl-init-";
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
    /// what was found, every control character escaped.
    Differs(String),
}

/// [`Existing::Differs`] with its text's control characters escaped: a branch, a URL or a
/// reader's error from a checkout reaches the terminal only escaped.
fn differs(text: String) -> Existing {
    Existing::Differs(escape_controls(&text))
}

/// Who runs a `setfacl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setter {
    /// The folder is the build user's (or is made by it): the build user sets it.
    BuildUser,
    /// The folder and every folder above it are root's, and no one else can write them.
    Root,
}

/// One `setfacl`: the folder it is on, its words, and who runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acl {
    pub path: PathBuf,
    pub argv: Vec<String>,
    pub by: Setter,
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

    /// [`AsUser::run`], ended early when `stop` gives a reason (a signal to factoryctl): the
    /// command's process group is killed and the result is an error holding the reason. By
    /// default `stop` is not asked while the command runs (a scripted command ends at once).
    fn run_until(
        &self,
        user: &UserInfo,
        groups: &[u32],
        env: &[(&str, &str)],
        argv: &[&str],
        stop: &dyn Fn() -> Option<String>,
    ) -> Result<Ran, String> {
        let _ = stop;
        self.run(user, groups, env, argv)
    }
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
/// [`drop_to`] (its own session, so its group is killed at `timeout`, or as soon as `stop`
/// gives a reason).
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
        self.run_until(user, groups, env, argv, &|| None)
    }

    fn run_until(
        &self,
        user: &UserInfo,
        groups: &[u32],
        env: &[(&str, &str)],
        argv: &[&str],
        stop: &dyn Fn() -> Option<String>,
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
        match wait_group_until(&mut child, start, self.timeout, readers, stop) {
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
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                Err(format!("{prog} was ended, with its process group, on {e}"))
            }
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
                return Some(differs(format!(
                    "checkout paths: {shown} cannot be read: {e}."
                )));
            }
            Ok(m) if m.file_type().is_symlink() => {
                return Some(differs(format!(
                    "checkout paths: {shown} is a link, and a link is never followed. Use the \
                     real path in the config."
                )));
            }
            Ok(m) if !m.is_dir() => {
                return Some(differs(format!("checkout paths: {shown} is not a folder.")));
            }
            Ok(_) => {}
        }
    }
    None
}

/// What is at `checkout` (an absolute path, read under `base`), for the repository `repo`
/// whose deploy key's host alias is `alias`. The checkout is opened with no link anywhere on its
/// path, then its `.git` without following a link, and `config` and `HEAD` are read relative
/// to that folder as data with doctor's readers: never with git, and no swap of a path between
/// the look and the reads can redirect them. `branch` is `Some(base branch)` for the build's own
/// checkout only, as doctor checks it. Every text read is escaped.
pub fn existing(
    base: &Path,
    checkout: &Path,
    alias: &str,
    repo: &str,
    branch: Option<&str>,
) -> Existing {
    use nix::errno::Errno;
    if let Some(found) = walk(base, checkout) {
        return found;
    }
    let expected = format!("git@{alias}:{repo}.git");
    let shown_git = checkout.join(".git").display().to_string();
    let git = open_canonical_dir(&under(base, checkout))
        .map_err(|e| {
            format!(
                "checkout paths: {} cannot be opened without following a link ({e}).",
                checkout.display()
            )
        })
        .and_then(|dir| {
            open_dir(&dir, ".git").map_err(|e| match e {
                Errno::ELOOP | Errno::ENOTDIR => format!(
                    "remote: {shown_git} is a link or not a folder, and a link is never followed. \
                     Expected remote.origin.url {expected}."
                ),
                Errno::ENOENT => format!(
                    "remote: {shown_git} does not exist. Expected remote.origin.url {expected}."
                ),
                e => format!("remote: {shown_git} cannot be read: {e}."),
            })
        });
    let git = match git {
        Ok(fd) => fd,
        Err(e) => return differs(e),
    };
    let shown = checkout.join(".git/config").display().to_string();
    let url = match origin_url_in(&git, &shown) {
        Ok(u) => u,
        Err(e) => {
            return differs(format!(
                "remote: {e} Expected remote.origin.url {expected}."
            ));
        }
    };
    if !remote_matches(&url, alias, repo) {
        return differs(format!(
            "remote: remote.origin.url in {shown} is {}, not {expected}.",
            without_userinfo(&url)
        ));
    }
    let Some(want) = branch else {
        return Existing::Matches;
    };
    let shown = checkout.join(".git/HEAD").display().to_string();
    match head_branch_in(&git, &shown) {
        Ok(Ok(b)) if b == want => Existing::Matches,
        Ok(Ok(b)) => differs(format!(
            "checkout branch: {} is on {b}, not {want}.",
            checkout.display()
        )),
        Ok(Err(sha)) => differs(format!(
            "checkout branch: {} is detached at {sha}, not on {want}.",
            checkout.display()
        )),
        Err(e) => differs(format!("checkout branch: {e} Expected the branch {want}.")),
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

/// The `setfacl` commands, in order: search on each of [`acl_folders`], then read on each
/// checkout, now and for new files; with `true` for a checkout's (recursive) ones. `-P` keeps
/// `setfacl` from following a link that is the argument itself, or one met inside the walk;
/// it does nothing for a link in a folder above, which is why who runs each one matters
/// ([`setter`]). On a checkout already there (`found` says it matches), the recursive ones are
/// `-n` (#156): `setfacl` then keeps each mask, which is the group bits of a file's mode, so no
/// mode changes, and the root step's baseline (which records the modes in each `.git`) holds; a
/// recalculated mask changed the mode of a file git had rewritten under the default ACL. A
/// checkout made by this run (cloned, or a folder made) has no baseline yet and keeps the
/// recalculated mask, as do the search-only commands on the folders above (none of them in a
/// baseline): a `0700` home or a clone under a `077` umask still gives the driver its access.
fn acl_words(
    cfg: &BuildConfig,
    found: &[(PathBuf, Existing)],
) -> Vec<(PathBuf, bool, Vec<String>)> {
    let all = checkouts(cfg);
    let x = format!("u:{}:x", cfg.driver_user);
    let rx = format!("u:{}:rX", cfg.driver_user);
    let mut cmds = Vec::new();
    for f in acl_folders(&cfg.build_home, &all) {
        let p = f.to_string_lossy().into_owned();
        cmds.push((
            f,
            false,
            vec![SETFACL.into(), "-P".into(), "-m".into(), x.clone(), p],
        ));
    }
    for c in all {
        let p = c.to_string_lossy().into_owned();
        let there = found
            .iter()
            .any(|(path, state)| *path == c && *state == Existing::Matches);
        for extra in [&[][..], &["-d"][..]] {
            let mut argv: Vec<String> = vec![SETFACL.into(), "-P".into()];
            if there {
                argv.push("-n".into());
            }
            argv.push("-R".into());
            argv.extend(extra.iter().map(|w| w.to_string()));
            argv.extend(["-m".to_string(), rx.clone(), p.clone()]);
            cmds.push((c.clone(), true, argv));
        }
    }
    cmds
}

/// Who may set the ACL on `path` (absolute, looked at under `t.base`): `Ok(None)` when it does
/// not exist yet (the build user makes it, by a clone or `mkdir`). A folder of the build user's
/// (`builder` is its uid) is the build user's to set. Only a folder that is not a checkout
/// (`recursive` false) may be root's to set, and only when it opens with no link anywhere on its
/// path and it and every folder above it are root's (`t.owner`) and not writable by group or
/// others. Any other owner is refused with what was found.
pub fn setter(
    t: &Target,
    builder: u32,
    path: &Path,
    recursive: bool,
) -> Result<Option<Setter>, String> {
    let shown = path.display();
    match walk(t.base, path) {
        Some(Existing::Missing) => return Ok(None),
        Some(Existing::Differs(why)) => return Err(why),
        Some(Existing::Matches) | None => {}
    }
    let uid = std::fs::symlink_metadata(under(t.base, path))
        .map_err(|e| format!("checkout paths: {shown} cannot be read: {e}."))?
        .uid();
    if uid == builder {
        return Ok(Some(Setter::BuildUser));
    }
    let not_ours = |why: &str| {
        escape_controls(&format!(
            "checkout paths: {shown} belongs to uid {uid}, not the build user's ({builder}){why}: \
             its ACL is set neither as the build user nor as root. Make it the build user's, or \
             move the checkouts."
        ))
    };
    if recursive || uid != t.owner {
        return Err(not_ours(""));
    }
    open_canonical_dir(&under(t.base, path))
        .map_err(|e| not_ours(&format!(", and it cannot be opened without a link ({e})")))?;
    let mut so_far = PathBuf::from("/");
    for c in path.components() {
        let Component::Normal(part) = c else { continue };
        so_far.push(part);
        let m = std::fs::symlink_metadata(under(t.base, &so_far))
            .map_err(|e| format!("checkout paths: {} cannot be read: {e}.", so_far.display()))?;
        if m.uid() != t.owner || m.mode() & 0o022 != 0 {
            return Err(not_ours(&format!(
                ", and {} above it is uid {}'s or writable by others (mode {:04o})",
                so_far.display(),
                m.uid(),
                m.mode() & 0o7777
            )));
        }
    }
    Ok(Some(Setter::Root))
}

/// Every `setfacl` with who runs it, as the look finds them; a folder not there yet is the
/// build user's to make and to set. `Err` lists every folder refused.
pub fn acls(
    t: &Target,
    cfg: &BuildConfig,
    builder: u32,
    checkouts: &[(PathBuf, Existing)],
) -> Result<Vec<Acl>, Vec<String>> {
    let mut found = Vec::new();
    let mut refused = Vec::new();
    for (path, recursive, argv) in acl_words(cfg, checkouts) {
        match setter(t, builder, &path, recursive) {
            Ok(by) => found.push(Acl {
                path,
                argv,
                by: by.unwrap_or(Setter::BuildUser),
            }),
            Err(why) => {
                if !refused.contains(&why) {
                    refused.push(why);
                }
            }
        }
    }
    if refused.is_empty() {
        Ok(found)
    } else {
        Err(refused)
    }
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

/// How a worktree whose git dir is not in the checkout is named (#153), with how to move it
/// away: the same words in `init checkouts` and in `run`'s and `doctor`'s `checkout` check.
/// Nothing is moved for the admin. The entry's name is the build user's to choose (a session
/// can make one), so the command shown runs **as the build user**, never as root, and names no
/// destination: `<a new path>` is the admin's to fill, outside the worktrees folder and the
/// build's persistent folders. A link is removed (`rm` takes the link, not what it names).
/// Control characters are escaped.
pub fn stale_worktree_advice(w: &StaleWorktree, build_user: &str) -> String {
    let q = shell_quote(&w.path.to_string_lossy());
    let how = if w.link {
        format!("remove the link, as the build user (sudo -u {build_user} rm -- {q})")
    } else {
        format!(
            "move it, as the build user, out of the worktrees folder and the persistent folders \
             (sudo -u {build_user} mv -T -- {q} <a new path>)"
        )
    };
    escape_controls(&format!(
        "{}: a worktree whose git dir is not in the checkout ({}), so the root step refuses the \
         next session. It is never moved for you: {how}.",
        w.path.display(),
        w.why,
    ))
}

/// The lines shown before asking: what is done with each checkout (with the worktrees folder,
/// each worktree in `stale` named), then each ACL command with who runs it.
pub fn plan(
    cfg: &BuildConfig,
    found: &[(PathBuf, Existing)],
    stale: &[StaleWorktree],
    acls: &[Acl],
) -> Vec<String> {
    let b = &cfg.build_user;
    let mut lines = vec![format!("init checkouts {} will:", cfg.name)];
    let clones = found
        .iter()
        .any(|(p, s)| *s == Existing::Missing && key_of(cfg, p).is_some());
    let ssh = cfg.build_home.join(".ssh");
    if clones {
        lines.push(format!(
            "  as {b}: mkdir -p -m 0700 {}; root then writes GitHub's host keys to the \
             temporary {} ({b}'s, 0600), removed after the clones",
            ssh.display(),
            ssh.join(KNOWN_HOSTS).display()
        ));
    }
    for (path, state) in found {
        let p = path.display();
        let key = key_of(cfg, path);
        lines.push(match (state, &key) {
            (Existing::Missing, Some(k)) => {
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
        if *path == cfg.worktrees && !stale.is_empty() {
            lines.push(format!(
                "  {p} holds {} the next session would be refused for:",
                if stale.len() == 1 {
                    "a worktree"
                } else {
                    "worktrees"
                }
            ));
            lines.extend(
                stale
                    .iter()
                    .map(|w| format!("    {}", stale_worktree_advice(w, b))),
            );
        }
    }
    lines.push(format!(
        "  give {} search access to the folders above the checkouts, and read access to the \
         checkouts, now and for new files, each folder's ACL set by its owner:",
        cfg.driver_user
    ));
    for acl in acls {
        let who = match acl.by {
            Setter::BuildUser => b.as_str(),
            Setter::Root => "root",
        };
        lines.push(format!("    as {who}: {}", shown_command(&acl.argv)));
    }
    if clones {
        lines.push(format!(
            "GitHub's host keys are read from https://api.github.com/meta, never trusted on \
             first use. Each deploy key is copied from {} to a 0600 file of {b}'s in {} for \
             its clone, and removed after it.",
            cfg.credentials_dir().join("ssh").display(),
            ssh.display()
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

/// What an earlier run that did not end (killed with `SIGKILL`, or the machine stopped) left in
/// the build user's `~/.ssh` (`home` read under `base`, without following a link): its
/// `known_hosts.factoryctl-init` and each `factoryctl-init-*` copy of a deploy key, each named
/// with how to remove it. Nothing is removed here: what is not this run's is the admin's to
/// remove. A `~/.ssh` that cannot be opened or listed names nothing here: the clone step's own
/// check refuses it.
fn leftover_files(base: &Path, home: &Path) -> Vec<String> {
    let ssh = home.join(".ssh");
    let Ok(dir) = open_canonical_dir(&under(base, &ssh)) else {
        return Vec::new();
    };
    let Ok(names) = list(&dir) else {
        return Vec::new();
    };
    names
        .iter()
        .filter_map(|n| {
            let n = n.to_string_lossy();
            let what = if n == KNOWN_HOSTS {
                "GitHub's host keys"
            } else if n.starts_with(KEY_PREFIX) {
                "a copy of a deploy key"
            } else {
                return None;
            };
            let p = ssh.join(n.as_ref());
            Some(escape_controls(&format!(
                "{}: left by an earlier init checkouts that did not end ({what}). It is never \
                 removed for you: remove it (sudo rm {}), then run this again.",
                p.display(),
                shell_quote(&p.to_string_lossy())
            )))
        })
        .collect()
}

/// The files root made in the build user's `~/.ssh`, removed on every path the process lives
/// through (a return, a panic, or `SIGINT`, `SIGTERM` or `SIGHUP`, which [`Interrupts`] turns
/// into a return): by [`remove`] whose failures are reported, and by `drop` (a panic) as a last
/// resort, each failure printed. A `SIGKILL` leaves them; the next run names them
/// ([`leftover_files`]).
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
/// accounts, GitHub's meta by `curl`, git and the build user's `setfacl` bounded by
/// [`CLONE_TIMEOUT`], root's `setfacl` by [`ROOT_SETFACL_TIMEOUT`].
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
            timeout: ROOT_SETFACL_TIMEOUT,
        },
        confirm,
        out,
    )
}

/// `init checkouts <build>`: refuse a clash; look at every checkout (one that differs stops
/// everything); show the plan and ask once; then clone each missing repository as the build
/// user with its deploy key, make the other missing folders, set the driver user's ACLs, and
/// name `doctor`. While it acts, `SIGINT`, `SIGTERM` and `SIGHUP` end the step running (its
/// process group killed) and the command, which then exits 1 naming the signal; the key and
/// `known_hosts` files are removed on every path but a `SIGKILL`, and one left from an earlier
/// run stops the look, named. Root only: the caller checks it ([`super::init_main`]).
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
    let mut problems: Vec<String> = found
        .iter()
        .filter_map(|(p, s)| match s {
            Existing::Differs(why) => Some(format!("{}: {why}", p.display())),
            _ => None,
        })
        .collect();
    problems.extend(leftover_files(t.base, &cfg.build_home));
    let acl_list = match acls(t, cfg, b.uid, &found) {
        Ok(list) => list,
        Err(refused) => {
            for r in refused {
                // A checkout's own path problem is already named once.
                if !problems.iter().any(|d| d.ends_with(r.as_str())) {
                    problems.push(r);
                }
            }
            Vec::new()
        }
    };
    if !problems.is_empty() {
        return Err(format!(
            "{}\nA checkout is never replaced: correct it, or move it away, then run this again; \
             nothing was done.",
            problems.join("\n")
        ));
    }
    let stale = stale_worktrees(t.base, &cfg.checkout, &cfg.worktrees);
    for l in plan(cfg, &found, &stale, &acl_list) {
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
    if look(t.base, cfg) != found || acls(t, cfg, b.uid, &found).ok() != Some(acl_list.clone()) {
        return Err(
            "a checkout changed while the question waited: run this again; nothing was done."
                .to_string(),
        );
    }
    let mut left = Leftovers {
        dir: None,
        names: Vec::new(),
    };
    // From here SIGINT, SIGTERM and SIGHUP do not end the process: the step running is ended,
    // with its process group, and the temporary files are removed before the command stops.
    let interrupts = Interrupts::block()?;
    let stop = || interrupts.arrived();
    let result = act(
        t, cfg, &b, &groups, &found, &acl_list, meta, as_user, root, &mut left, &stop,
    );
    let not_removed = left.remove();
    let signal = interrupts.arrived();
    drop(interrupts);
    let result = match (result, signal) {
        (r, None) => r,
        (Ok(()), Some(sig)) => Err(format!(
            "factoryctl was stopped by {sig} after its last step: every step was done."
        )),
        (Err(e), Some(sig)) => Err(format!(
            "factoryctl was stopped by {sig}: the step running was ended with its process \
             group, and the temporary key and known_hosts files removed (any that could not be \
             is named below).\n{e}"
        )),
    };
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
    acl_list: &[Acl],
    meta: &dyn Fn() -> Result<String, String>,
    as_user: &dyn AsUser,
    root: &dyn Runner,
    left: &mut Leftovers,
    stop: &dyn Fn() -> Option<String>,
) -> Result<(), String> {
    // A signal seen between two steps: the next is not started.
    let halt = |next: String| match stop() {
        Some(_) => Err(next),
        None => Ok(()),
    };
    let clones: Vec<DeployKey> = found
        .iter()
        .filter(|(_, s)| *s == Existing::Missing)
        .filter_map(|(p, _)| key_of(cfg, p))
        .collect();
    if !clones.is_empty() {
        let text = meta().map_err(|e| format!("{e}; nothing was done."))?;
        let known = crate::github::meta::known_hosts(&text)
            .map_err(|e| format!("{e}; nothing was done."))?;
        let mut keys = Vec::new();
        for k in &clones {
            keys.push(
                read_key(t.base, cfg, &k.alias).map_err(|e| format!("{e}; nothing was done."))?,
            );
        }
        let ssh = b.home.join(".ssh");
        let ssh_s = ssh.to_string_lossy().into_owned();
        halt("Nothing was done.".to_string())?;
        if let Some(why) =
            failure(as_user.run_until(b, groups, &[], &[MKDIR, "-p", "-m", "0700", &ssh_s], stop))
        {
            return Err(format!("mkdir -p -m 0700 {ssh_s} as {} {why}.", b.name));
        }
        left.dir = Some(open_ssh_dir(t.base, &cfg.build_home, b)?);
        write_private(left, KNOWN_HOSTS, known.as_bytes(), b)?;
        let known_path = ssh.join(KNOWN_HOSTS);
        for (k, key) in clones.iter().zip(&keys) {
            halt(format!(
                "The clone of {} into {} was not started; nothing from it on was done.",
                k.repository, k.checkout
            ))?;
            let name = format!("{KEY_PREFIX}{}-{}", k.alias, random_hex()?);
            write_private(left, &name, key, b)?;
            let ssh_command = format!(
                "ssh -F /dev/null -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o \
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
            let mut env = vec![("GIT_SSH_COMMAND", ssh_command.as_str())];
            env.extend(NO_GIT_CONFIG);
            let cloned = as_user.run_until(b, groups, &env, &argv, stop);
            // The key is removed as soon as its clone ends.
            let removed = left.remove_one(&name);
            if let Some(why) = failure(cloned) {
                let mut e = format!(
                    "The clone of {} into {} as {} {why}. Nothing after it was done. If {} \
                     exists now, it holds a partial clone (a clone killed at the timeout leaves \
                     one): remove it before running this again.",
                    k.repository, k.checkout, b.name, k.checkout
                );
                if let Err(r) = removed {
                    e.push('\n');
                    e.push_str(&r);
                }
                return Err(e);
            }
            removed?;
            let origin = format!("git@{}:{}.git", k.alias, k.repository);
            halt(format!(
                "{} was cloned, but its origin was not set to {origin}: run git -C {} remote \
                 set-url origin {origin} as {} yourself; nothing after it was done.",
                k.checkout, k.checkout, b.name
            ))?;
            let set = [
                GIT,
                "-C",
                k.checkout.as_str(),
                "remote",
                "set-url",
                "origin",
                origin.as_str(),
            ];
            if let Some(why) = failure(as_user.run_until(b, groups, &NO_GIT_CONFIG, &set, stop)) {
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
        halt(format!(
            "mkdir -p {ps} was not run; nothing from it on was done."
        ))?;
        if let Some(why) = failure(as_user.run_until(b, groups, &[], &[MKDIR, "-p", &ps], stop)) {
            return Err(format!("mkdir -p {ps} as {} {why}.", b.name));
        }
    }
    for acl in acl_list {
        halt(format!(
            "{} was not run. The ACLs from it on were not set.",
            shown_command(&acl.argv)
        ))?;
        // Looked at again just before: still there, and still the same owner's to set.
        let recursive = acl.argv.iter().any(|w| w == "-R");
        let now = setter(t, b.uid, &acl.path, recursive).and_then(|by| {
            by.ok_or_else(|| format!("checkout paths: {} does not exist.", acl.path.display()))
        });
        match now {
            Ok(by) if by == acl.by => {}
            Ok(_) => {
                return Err(format!(
                    "{} changed owner since it was looked at. The ACLs from it on were not set.",
                    acl.path.display()
                ));
            }
            Err(why) => return Err(format!("{why} The ACLs from it on were not set.")),
        }
        let words: Vec<&str> = acl.argv.iter().map(String::as_str).collect();
        let ran = match acl.by {
            Setter::BuildUser => as_user.run_until(b, groups, &[], &words, stop),
            Setter::Root => root.run(&words),
        };
        if let Some(why) = failure(ran) {
            return Err(format!(
                "{} {why}. The ACLs from it on were not set.",
                shown_command(&acl.argv)
            ));
        }
    }
    Ok(())
}

//! The driver half's local rows: accounts, groups, lingering, the runtime folder, the process
//! list, the state folder, the checkout paths, area ids, system folders, disk, reboot, automatic
//! reboot and the checkouts' remotes.
//! Nothing is followed (`lstat` and `O_NOFOLLOW`); every path goes through `Sys::at`.

use super::report::Report;
use super::sys::{Sys, UsersHomes};
use crate::config::{BuildConfig, DRIVERS_GROUP, check_accounts};
use crate::fingerprint::without_userinfo;
use crate::state::StatePaths;
use std::fs::{self, Metadata};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};

/// The share of a file system in use above which `disk` warns.
const DISK_WARN_PERCENT: u64 = 85;

pub fn driver_rows(sys: &Sys, cfg: &BuildConfig, paths: &StatePaths, r: &mut Report) {
    accounts(sys, cfg, r);
    lingering(sys, cfg, r);
    process_list(sys, r);
    state(sys, paths, r);
    xdg(sys, cfg, r);
    checkout_paths(sys, cfg, r);
    area_ids(cfg, r);
    system_folders(sys, r);
    disk(cfg, r);
    reboot(sys, r);
    automatic_reboot(sys, r);
    remotes(sys, cfg, r);
    checkout_branch(sys, cfg, r);
}

/// `lstat`: `Ok(None)` only when the path does not exist; any other error is an error.
fn lstat(p: &Path) -> Result<Option<Metadata>, std::io::Error> {
    match fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The sorted names directly in a folder; any error, on the folder or an entry, is the text of
/// a check that could not be made.
fn entries(real: &Path, shown: &str) -> Result<Vec<std::ffi::OsString>, String> {
    let rd = fs::read_dir(real).map_err(|e| cannot(shown, &e))?;
    let mut names = Vec::new();
    for e in rd {
        names.push(e.map_err(|e| cannot(shown, &e))?.file_name());
    }
    names.sort();
    Ok(names)
}

/// The text of a check that could not be made.
fn cannot(shown: &str, e: &std::io::Error) -> String {
    format!("{shown} cannot be read ({e}), so this check could not be made. Fix its permissions.")
}

fn accounts(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let driver = sys.users.user(&cfg.driver_user);
    let builder = sys.users.user(&cfg.build_user);
    let mut ok = true;
    for (role, name, found) in [
        ("driver", &cfg.driver_user, &driver),
        ("build", &cfg.build_user, &builder),
    ] {
        match found {
            None => {
                ok = false;
                r.fail(
                    "users",
                    &format!(
                        "the {role} user {name} does not exist. Run sudo factoryctl \
                         init accounts {}, or correct `accounts.{role}` in the build's config.",
                        cfg.name
                    ),
                );
            }
            Some(u) if u.uid == 0 => {
                ok = false;
                r.fail(
                    "users",
                    &format!(
                        "the {role} user {name} has uid 0. Use an unprivileged account for it."
                    ),
                );
            }
            Some(_) => {}
        }
    }
    if let (Some(d), Some(b)) = (&driver, &builder)
        && (d.uid == b.uid || d.name == b.name)
    {
        ok = false;
        r.fail(
            "users",
            &format!(
                "the driver user {} and the build user {} are the same account. Use two \
                 accounts: the sessions must not reach the driver's token.",
                d.name, b.name
            ),
        );
    }
    if ok && let Err(e) = check_accounts(cfg, &UsersHomes(sys.users)) {
        ok = false;
        r.fail("users", &e);
    }
    if ok {
        r.pass("users", "");
    }
    if let (Some(d), Some(b)) = (&driver, &builder) {
        groups(sys, d, b, r);
    }
}

fn groups(
    sys: &Sys,
    driver: &super::sys::UserInfo,
    builder: &super::sys::UserInfo,
    r: &mut Report,
) {
    let mut problems = Vec::new();
    match sys.users.group_gid(DRIVERS_GROUP) {
        None => problems.push(format!(
            "the group {DRIVERS_GROUP} does not exist. Create it: sudo groupadd {DRIVERS_GROUP}, \
             then sudo usermod -aG {DRIVERS_GROUP} {}.",
            driver.name
        )),
        Some(gid) => {
            if !sys.users.groups_of(driver).contains(&gid) {
                problems.push(format!(
                    "{} is not in {DRIVERS_GROUP}. Run: sudo usermod -aG {DRIVERS_GROUP} {}",
                    driver.name, driver.name
                ));
            }
        }
    }
    problems.extend(super::sys::group_overlap(sys.users, driver, builder));
    if problems.is_empty() {
        r.pass("groups", "");
    }
    for p in problems {
        r.fail("groups", &p);
    }
}

fn lingering(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let linger = |u: &str| {
        let shown = format!("/var/lib/systemd/linger/{u}");
        lstat(&sys.at(&shown))
            .map(|m| m.is_some())
            .map_err(|e| cannot(&shown, &e))
    };
    let mut ok = true;
    for who in [&cfg.driver_user, &cfg.build_user] {
        if let Err(e) = linger(who) {
            ok = false;
            r.fail("lingering", &e);
        }
    }
    if linger(&cfg.driver_user) == Ok(false) {
        ok = false;
        r.fail(
            "lingering",
            &format!(
                "the driver user is not lingering. Run: sudo loginctl enable-linger {}",
                cfg.driver_user
            ),
        );
    }
    if linger(&cfg.build_user) == Ok(true) {
        ok = false;
        r.fail(
            "lingering",
            &format!(
                "the build user is lingering. Run: sudo loginctl disable-linger {}",
                cfg.build_user
            ),
        );
    }
    if ok {
        r.pass("lingering", "");
    }
    if let Some(d) = sys.users.user(&cfg.driver_user) {
        let run = sys.at(&format!("/run/user/{}", d.uid));
        let found = lstat(&run);
        if let Err(e) = &found {
            r.fail(
                "runtime folder",
                &cannot(&format!("/run/user/{}", d.uid), e),
            );
        } else if found.is_ok_and(|m| m.is_some_and(|m| m.is_dir())) {
            r.pass("runtime folder", "");
        } else {
            r.fail(
                "runtime folder",
                &format!(
                    "/run/user/{} is missing. The driver user is not lingering, or has no \
                     systemd user manager: run sudo loginctl enable-linger {}",
                    d.uid, d.name
                ),
            );
        }
    }
}

fn process_list(sys: &Sys, r: &mut Report) {
    use nix::fcntl::{OFlag, open};
    use nix::sys::stat::Mode;
    let opened = open(
        &sys.at("/proc/1/status"),
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    );
    match opened {
        Ok(_) => r.pass("process list", ""),
        Err(e) => r.fail(
            "process list",
            &format!(
                "process 1 cannot be read ({e}), so /proc hides other users' processes \
                 (the hidepid mount option). Mount /proc without hidepid: see \
                 /usr/share/doc/factoryctl/docs/07-build-server.md."
            ),
        ),
    }
}

fn state(sys: &Sys, paths: &StatePaths, r: &mut Report) {
    let mut problems = Vec::new();
    let folder = |p: &Path, scan: bool, problems: &mut Vec<String>| {
        let real = sys.at(&p.to_string_lossy());
        let m = match lstat(&real) {
            Ok(Some(m)) => m,
            Ok(None) => return,
            Err(e) => {
                problems.push(cannot(&p.to_string_lossy(), &e));
                return;
            }
        };
        if !m.is_dir() {
            problems.push(format!(
                "{} is not a plain folder (a link or a file). Remove it; `run` makes the folder.",
                p.display()
            ));
            return;
        }
        if m.mode() & 0o7777 != 0o700 {
            problems.push(format!(
                "{} has mode {:04o}. Run: chmod 700 {}",
                p.display(),
                m.mode() & 0o7777,
                p.display()
            ));
        }
        if !scan {
            return;
        }
        let names = match entries(&real, &p.to_string_lossy()) {
            Ok(n) => n,
            Err(e) => {
                problems.push(e);
                return;
            }
        };
        for name in names {
            let shown = p.join(&name);
            let m = match lstat(&real.join(&name)) {
                Ok(Some(m)) => m,
                Ok(None) => continue,
                Err(e) => {
                    problems.push(cannot(&shown.to_string_lossy(), &e));
                    continue;
                }
            };
            let t = m.file_type();
            if t.is_symlink() {
                problems.push(format!(
                    "{} is a link. Remove it: a link here could point anywhere.",
                    shown.display()
                ));
            } else if t.is_file() {
                if m.mode() & 0o7777 != 0o600 {
                    problems.push(format!(
                        "{} has mode {:04o}. Run: chmod 600 {}",
                        shown.display(),
                        m.mode() & 0o7777,
                        shown.display()
                    ));
                }
            } else if !t.is_dir() {
                let kind = if t.is_socket() {
                    "a socket"
                } else if t.is_fifo() {
                    "a pipe"
                } else {
                    "a special file"
                };
                problems.push(format!(
                    "{} is {kind}, not a file or folder. Remove it.",
                    shown.display()
                ));
            }
        }
    };
    folder(&paths.dir, true, &mut problems);
    folder(&paths.logs(), true, &mut problems);
    // The staged copy holds template files with other modes: its own mode only.
    let next = paths.home_next();
    match lstat(&sys.at(&next.to_string_lossy())) {
        Ok(Some(m)) if m.is_dir() && m.mode() & 0o7777 != 0o700 => problems.push(format!(
            "{} has mode {:04o}. Run: chmod 700 {}",
            next.display(),
            m.mode() & 0o7777,
            next.display()
        )),
        Err(e) => problems.push(cannot(&next.to_string_lossy(), &e)),
        _ => {}
    }
    if problems.is_empty() {
        r.pass("state", "");
    }
    for p in problems {
        r.fail("state", &p);
    }
}

fn xdg(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    match (sys.env)("XDG_STATE_HOME") {
        Some(x) if !x.is_empty() && !cfg.state.starts_with(&x) => r.warn(
            "XDG_STATE_HOME",
            &format!(
                "{x} is set, and [paths] state ({}) is not under it, so the driver's state may \
                 move. Set [paths] state under it, or unset it: see \
                 /usr/share/doc/factoryctl/docs/05-configuration.md.",
                cfg.state.display()
            ),
        ),
        _ => r.pass("XDG_STATE_HOME", ""),
    }
}

fn checkout_paths(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let mut problems = Vec::new();
    for (what, path) in [("checkout", &cfg.checkout), ("worktrees", &cfg.worktrees)] {
        let mut so_far = PathBuf::from("/");
        for c in path.components() {
            let Component::Normal(part) = c else { continue };
            so_far.push(part);
            let m = match lstat(&sys.at(&so_far.to_string_lossy())) {
                Ok(Some(m)) => m,
                Ok(None) => break,
                Err(e) => {
                    problems.push(cannot(&so_far.to_string_lossy(), &e));
                    break;
                }
            };
            if m.file_type().is_symlink() {
                problems.push(format!(
                    "{} (on the path of {what}) is a link. Use the real path in the config: \
                     see /usr/share/doc/factoryctl/docs/05-configuration.md.",
                    so_far.display()
                ));
                break;
            }
        }
    }
    if problems.is_empty() {
        r.pass("checkout paths", "");
    }
    for p in problems {
        r.fail("checkout paths", &p);
    }
}

fn area_ids(cfg: &BuildConfig, r: &mut Report) {
    let bad: Vec<_> = cfg
        .areas
        .ids
        .iter()
        .filter(|id| id.ends_with(".lock") || id.contains("..") || *id == "HEAD")
        .collect();
    if bad.is_empty() {
        r.pass("area ids", "");
    }
    for id in bad {
        r.fail(
            "area ids",
            &format!(
                "the area id {id} is one git treats as its own (a name ending in .lock, \
                 containing .., or HEAD), so every session would be refused. Rename the area in \
                 the config."
            ),
        );
    }
}

/// `target` joined to the folder `link` lies in and normalised as text; true when its first
/// component is one of `allowed`. Never touches the disk.
fn link_resolves_within(link: &str, target: &Path, allowed: &[&str]) -> bool {
    let mut parts: Vec<String> = Vec::new();
    let start = if target.is_absolute() {
        PathBuf::from(target)
    } else {
        Path::new(link)
            .parent()
            .unwrap_or(Path::new("/"))
            .join(target)
    };
    for c in start.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop();
            }
            _ => {}
        }
    }
    parts.first().is_some_and(|p| allowed.contains(&p.as_str()))
}

fn system_folders(sys: &Sys, r: &mut Report) {
    // (path, the top folders a link there may point into)
    let mut list: Vec<(String, &[&str])> = [
        "/usr",
        "/usr/bin",
        "/usr/sbin",
        "/usr/lib",
        "/usr/local",
        "/usr/local/bin",
        "/usr/local/lib",
        "/usr/local/sbin",
        "/opt",
    ]
    .iter()
    .map(|s| (s.to_string(), &["usr"][..]))
    .collect();
    let mut problems = Vec::new();
    match lstat(&sys.at("/opt")) {
        Ok(Some(m)) if m.is_dir() => match entries(&sys.at("/opt"), "/opt") {
            Ok(names) => {
                for n in names {
                    let shown = format!("/opt/{}", n.to_string_lossy());
                    match lstat(&sys.at(&shown)) {
                        Ok(Some(m)) if m.is_dir() || m.file_type().is_symlink() => {
                            list.push((shown, &["usr", "opt"][..]));
                        }
                        Ok(_) => {}
                        Err(e) => problems.push(cannot(&shown, &e)),
                    }
                }
            }
            Err(e) => problems.push(e),
        },
        _ => {}
    }
    for (p, allowed) in &list {
        let real = sys.at(p);
        let m = match lstat(&real) {
            Ok(Some(m)) => m,
            Ok(None) => continue,
            Err(e) => {
                problems.push(cannot(p, &e));
                continue;
            }
        };
        if m.file_type().is_symlink() {
            if m.uid() != sys.owner {
                problems.push(format!(
                    "{p} is a link that is not root's. Run: sudo chown -h root:root {p}"
                ));
            }
            let within = fs::read_link(&real).is_ok_and(|t| link_resolves_within(p, &t, allowed));
            if !within {
                let into = if allowed.contains(&"opt") {
                    "/usr or /opt"
                } else {
                    "/usr"
                };
                problems.push(format!(
                    "{p} is a link that does not point within {into}. Replace it with a \
                     root-owned folder, or a link within {into}."
                ));
            }
        } else if !m.is_dir() {
            problems.push(format!("{p} is not a folder. Remove or replace it."));
        } else {
            if m.uid() != sys.owner {
                problems.push(format!("{p} is not root's. Run: sudo chown root:root {p}"));
            }
            if m.mode() & 0o022 != 0 {
                problems.push(format!(
                    "{p} is writable by its group or others (mode {:04o}), so the build user \
                     could plant a file. Run: sudo chmod go-w {p}",
                    m.mode() & 0o7777
                ));
            }
        }
    }
    if problems.is_empty() {
        r.pass("system folders", "");
    }
    for p in problems {
        r.fail("system folders", &p);
    }
}

/// Percent of the file system holding `path` (or its nearest existing parent) that is used.
fn used_percent(path: &Path) -> Option<u64> {
    let mut p = path;
    let st = loop {
        match nix::sys::statvfs::statvfs(p) {
            Ok(s) => break s,
            Err(_) => p = p.parent()?,
        }
    };
    let used = st.blocks().saturating_sub(st.blocks_free());
    let total = used + st.blocks_available();
    (total > 0).then(|| used * 100 / total)
}

fn disk(cfg: &BuildConfig, r: &mut Report) {
    let mut worst = Vec::new();
    let mut ok = true;
    for (what, path) in [("state", &cfg.state), ("checkout", &cfg.checkout)] {
        if let Some(pct) = used_percent(path) {
            worst.push(format!("{what} {pct} %"));
            if pct > DISK_WARN_PERCENT {
                ok = false;
                r.warn(
                    "disk",
                    &format!(
                        "the file system of {what} ({}) is {pct} % used (over {DISK_WARN_PERCENT} \
                         %). Free some space before a long build.",
                        path.display()
                    ),
                );
            }
        }
    }
    if ok {
        r.pass("disk", &worst.join(", "));
    }
}

fn reboot(sys: &Sys, r: &mut Report) {
    match lstat(&sys.at("/var/run/reboot-required")) {
        Ok(Some(_)) => r.warn(
            "reboot",
            "a reboot is pending. Stop the build before rebooting: factoryctl stop session.",
        ),
        Ok(None) => r.pass("reboot", ""),
        Err(e) => r.warn("reboot", &cannot("/var/run/reboot-required", &e)),
    }
}

const APT_CONFIG: &str = "/usr/bin/apt-config";
const AUTO_REBOOT_KEY: &str = "Unattended-Upgrade::Automatic-Reboot";

/// What apt reads as true (apt-pkg's `StringToBool`), case ignored: `yes`, `true`, `with`, `on`,
/// `enable` and `1`. The list is *to verify* on the server (reference/debian-notes.md).
fn apt_true(v: &str) -> bool {
    matches!(
        v.to_ascii_lowercase().as_str(),
        "yes" | "true" | "with" | "on" | "enable" | "1"
    )
}

/// A warning when unattended-upgrades reboots the server by itself, which would end a running
/// build. Read through `apt-config dump`, so apt's own file order decides; `apt-config` missing,
/// or the key absent or `"false"`, passes.
fn automatic_reboot(sys: &Sys, r: &mut Report) {
    const NAME: &str = "automatic reboot";
    match lstat(&sys.at(APT_CONFIG)) {
        Ok(None) => return r.pass(NAME, ""),
        Err(e) => return r.warn(NAME, &cannot(APT_CONFIG, &e)),
        Ok(Some(_)) => {}
    }
    if let Err(why) = super::probe::verified(sys, APT_CONFIG) {
        return r.warn(NAME, &super::probe::not_run(APT_CONFIG, &why));
    }
    let ran = match sys.runner.run(&[APT_CONFIG, "dump"]) {
        Ok(ran) => ran,
        Err(e) => return r.warn(NAME, &format!("{e}, so the setting was not read.")),
    };
    if ran.code != Some(0) {
        return r.warn(
            NAME,
            &format!(
                "{APT_CONFIG} dump {}, so the setting was not read.",
                ran.code
                    .map_or("was killed".to_string(), |c| format!("exited {c}"))
            ),
        );
    }
    let on = ran
        .stdout
        .lines()
        .rev()
        .filter_map(|l| l.trim().strip_prefix(AUTO_REBOOT_KEY))
        .find(|rest| rest.starts_with(char::is_whitespace))
        .is_some_and(|rest| apt_true(rest.trim().trim_end_matches(';').trim_matches('"')));
    if on {
        r.warn(
            NAME,
            "unattended-upgrades reboots the server by itself, which ends a running build: set \
             Unattended-Upgrade::Automatic-Reboot \"false\"",
        );
    } else {
        r.pass(NAME, "");
    }
}

/// Whether `url` is `git@<alias>:<repository>` or the same with `.git`, the alias and the
/// repository compared with case ignored.
pub(crate) fn remote_matches(url: &str, alias: &str, repository: &str) -> bool {
    let Some(rest) = url.strip_prefix("git@") else {
        return false;
    };
    let Some((host, path)) = rest.split_once(':') else {
        return false;
    };
    let path = path.strip_suffix(".git").unwrap_or(path);
    host.eq_ignore_ascii_case(alias) && path.eq_ignore_ascii_case(repository)
}

/// The most a checkout's git config may hold; more is refused, not read.
const MAX_GIT_CONFIG: u64 = 1024 * 1024;

/// The `remote.origin.url` of the git config at `config`, read as data: the file and its folder
/// are looked at without being followed, it is a regular file read with `O_NOFOLLOW`, and it is
/// parsed by the strict parser the fingerprint uses. Nothing is executed, and git is never run
/// in a repository the build user controls. An error says why the url cannot be known.
pub(crate) fn origin_url(real: &Path, shown: &str) -> Result<String, String> {
    use nix::errno::Errno;
    let git_dir = real.parent().unwrap_or(real);
    // `.git` opened as a folder without following a link, then `config` in it: what is read is
    // what was opened, whatever the build user swaps meanwhile.
    let dir = crate::fingerprint::open_source(git_dir).map_err(|e| match e {
        Errno::ELOOP | Errno::ENOTDIR => format!(
            "{shown}: its .git is a link or not a folder, and a link is never followed. Replace it with the real .git."
        ),
        Errno::ENOENT => format!("{shown} does not exist."),
        e => format!("{shown} cannot be read: {e}."),
    })?;
    origin_url_in(&dir, shown)
}

/// [`origin_url`] of the `.git` folder already opened as `dir` (opened without following a
/// link): its `config` read relative to it, so no swap of a path can redirect the read.
pub(crate) fn origin_url_in(dir: &std::os::fd::OwnedFd, shown: &str) -> Result<String, String> {
    let bytes = crate::fingerprint::read_regular_in(dir, "config", MAX_GIT_CONFIG).map_err(|e| {
        if e.contains("ENOENT") || e.contains("No such file") {
            format!("{shown} does not exist.")
        } else if e.contains("ELOOP") || e.contains("symbolic links") {
            format!("{shown}: its config is a link, which is never followed. Replace it with the real config.")
        } else {
            format!("{shown} is not a regular file, or cannot be read ({e}).")
        }
    })?;
    let keys = crate::fingerprint::parse_git_config(&bytes)
        .map_err(|e| format!("{shown} cannot be read as git config: {e}."))?;
    // What the row cannot see past: another file read in, or a rewrite of any URL.
    let opaque: Vec<&str> = keys
        .iter()
        .filter(|k| {
            matches!(k.section.as_str(), "include" | "includeif")
                || (k.section == "url" && matches!(k.key.as_str(), "insteadof" | "pushinsteadof"))
        })
        .map(|k| k.shown.as_str())
        .collect();
    if !opaque.is_empty() {
        return Err(format!(
            "{shown} holds {}, which the row cannot see past. Remove it from the checkout's config.",
            opaque.join(", ")
        ));
    }
    let mut urls = keys
        .iter()
        .filter(|k| k.section == "remote" && k.sub.as_deref() == Some("origin") && k.key == "url");
    let (Some(url), None) = (urls.next(), urls.next()) else {
        let n = keys
            .iter()
            .filter(|k| {
                k.section == "remote" && k.sub.as_deref() == Some("origin") && k.key == "url"
            })
            .count();
        return Err(if n == 0 {
            format!("{shown} has no remote.origin.url.")
        } else {
            format!("{shown} has {n} values of remote.origin.url, so the url is not the one.")
        });
    };
    Ok(String::from_utf8_lossy(&url.value).into_owned())
}

/// The `origin` of the checkout and of each content repository is the repository over the host
/// alias its `deploy_key` gives it (`[build]`'s, or the content repository's own): a session
/// pushes through that alias's key. Read from
/// the repository's `.git/config` as data, never with git (see [`origin_url`]).
fn remotes(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "remote";
    let repos = std::iter::once((&cfg.repository, &cfg.checkout))
        .chain(cfg.content_repositories.iter().map(|(n, p)| (n, p)));
    for (repo, path) in repos {
        let Some((_, alias)) = cfg.home.deploy_keys.iter().find(|(n, _)| n == repo) else {
            r.fail(
                NAME,
                &format!(
                    "{repo} has no deploy key. Set {} to its host alias.",
                    if *repo == cfg.repository {
                        "build.deploy_key".to_string()
                    } else {
                        crate::config::content_key(repo, "deploy_key")
                    }
                ),
            );
            continue;
        };
        let expected = format!("git@{alias}:{repo}.git");
        let shown = path.join(".git/config").display().to_string();
        let url = match origin_url(&sys.at(&shown), &shown) {
            Ok(u) => u,
            Err(e) => {
                r.fail(NAME, &format!("{e} Expected remote.origin.url {expected}."));
                continue;
            }
        };
        if remote_matches(&url, alias, repo) {
            r.pass(NAME, &format!("{repo}: {}", without_userinfo(&url)));
        } else {
            r.fail(
                NAME,
                &format!(
                    "remote.origin.url in {shown} is {}, not {expected}. Set it: git -C {} remote set-url origin {expected}",
                    without_userinfo(&url),
                    path.display()
                ),
            );
        }
    }
}

/// The branch the checkout's `.git/HEAD` names, read as data: `.git` opened without following a
/// link, `HEAD` a regular file read with `O_NOFOLLOW`, never git. `Ok(Err(sha))` is a detached
/// head; the outer `Err` is the text of a check that could not be made.
pub(crate) fn head_branch(real: &Path, shown: &str) -> Result<Result<String, String>, String> {
    use nix::errno::Errno;
    let git_dir = real.parent().unwrap_or(real);
    let dir = crate::fingerprint::open_source(git_dir).map_err(|e| match e {
        Errno::ELOOP | Errno::ENOTDIR => format!(
            "{shown}: its .git is a link or not a folder, and a link is never followed. Replace it with the real .git."
        ),
        Errno::ENOENT => format!("{shown} does not exist."),
        e => format!("{shown} cannot be read: {e}."),
    })?;
    head_branch_in(&dir, shown)
}

/// [`head_branch`] of the `.git` folder already opened as `dir` (opened without following a
/// link): its `HEAD` read relative to it.
pub(crate) fn head_branch_in(
    dir: &std::os::fd::OwnedFd,
    shown: &str,
) -> Result<Result<String, String>, String> {
    let bytes = crate::fingerprint::read_regular_in(dir, "HEAD", 4096).map_err(|e| {
        if e.contains("ENOENT") || e.contains("No such file") {
            format!("{shown} does not exist.")
        } else if e.contains("ELOOP") || e.contains("symbolic links") {
            format!("{shown} is a symbolic link, which is never followed. Replace it with the real HEAD.")
        } else {
            format!("{shown} is not a regular file, or cannot be read ({e}).")
        }
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let line = text.trim_end_matches(['\n', '\r']);
    if let Some(name) = line.strip_prefix("ref: refs/heads/")
        && !name.is_empty()
    {
        return Ok(Ok(name.to_string()));
    }
    if line.len() == 40 && line.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(Err(line[..12].to_string()));
    }
    Err(format!(
        "{shown} is neither a branch nor a commit id, so the branch cannot be known."
    ))
}

/// The build's own checkout is on `base_branch`: the tamper check compares it with the base
/// branch on GitHub, the update before a session fast-forwards it only there, and `init
/// checkouts` clones it there. Read from `.git/HEAD` as data (see [`head_branch`]). The content
/// repositories are not checked.
fn checkout_branch(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "checkout branch";
    let shown = cfg.checkout.join(".git/HEAD").display().to_string();
    let fix = format!(
        "git -C {} switch {}",
        cfg.checkout.display(),
        cfg.base_branch
    );
    match head_branch(&sys.at(&shown), &shown) {
        Err(e) => r.fail(
            NAME,
            &format!("{e} Expected the branch {}.", cfg.base_branch),
        ),
        Ok(Err(sha)) => r.fail(
            NAME,
            &format!(
                "{} is detached at {sha}, not on {}. Switch it: {fix}",
                cfg.checkout.display(),
                cfg.base_branch
            ),
        ),
        Ok(Ok(b)) if b == cfg.base_branch => r.pass(NAME, &format!("on {b}")),
        Ok(Ok(b)) => r.fail(
            NAME,
            &format!(
                "{} is on {b}, not {}. Switch it: {fix}",
                cfg.checkout.display(),
                cfg.base_branch
            ),
        ),
    }
}

/// `logs` (0.3.0, #94): the space the build's session logs and `driver.log` use, always shown, and
/// a `!` when what is never deleted (`driver.log`, and the logs of the areas in `ids` that are not
/// built) passes `[logs] max_megabytes` by itself, or when that cannot be told. `built` reads
/// which areas are built, from GitHub; it is called only when a size limit is set.
pub fn logs_row(
    sys: &Sys,
    cfg: &BuildConfig,
    paths: &StatePaths,
    built: &dyn Fn() -> Result<std::collections::BTreeSet<String>, String>,
    r: &mut Report,
) {
    use crate::config::tool::{INIT_TOOL, TOOL_CONFIG, load_tool_owned, refusal};
    use crate::state::prune::{MIB, count_text, log_files, size_text};
    const NAME: &str = "logs";
    let real = StatePaths {
        dir: sys.at(&paths.dir.to_string_lossy()),
    };
    let logs = match log_files(&real) {
        Ok(l) => l,
        Err(e) => {
            r.fail(NAME, &cannot(&paths.logs().to_string_lossy(), &e));
            return;
        }
    };
    let driver = match lstat(&real.driver_log()) {
        Ok(Some(m)) if m.is_file() => m.len(),
        Ok(Some(_)) => {
            r.fail(
                NAME,
                &format!(
                    "{} is not a plain file (a link or a folder). Remove it; the driver makes it.",
                    paths.driver_log().display()
                ),
            );
            return;
        }
        Ok(None) => 0,
        Err(e) => {
            r.fail(NAME, &cannot(&paths.driver_log().to_string_lossy(), &e));
            return;
        }
    };
    let sessions = logs.iter().fold(0u64, |t, l| t.saturating_add(l.bytes));
    let space = format!(
        "{} in all: {}, {}, and driver.log, {}",
        size_text(sessions.saturating_add(driver)),
        count_text(logs.len() as u64, "session log"),
        size_text(sessions),
        size_text(driver)
    );
    let tool = match load_tool_owned(&sys.at(TOOL_CONFIG), sys.owner) {
        Ok(t) => t,
        Err(e) => {
            r.warn(
                NAME,
                &format!(
                    "{space}; the limits could not be checked: {}",
                    crate::service::escape_text(&refusal(&e))
                ),
            );
            return;
        }
    };
    let Some(mb) = tool.logs.max_megabytes.filter(|m| *m > 0) else {
        r.pass(NAME, &space);
        return;
    };
    let built = match built() {
        Ok(b) => b,
        Err(e) => {
            r.warn(
                NAME,
                &format!(
                    "{space}; whether what is never deleted passes [logs] max_megabytes = {mb} by \
                     itself could not be told: which areas are built could not be read: {}",
                    crate::service::escape_text(&e)
                ),
            );
            return;
        }
    };
    let mut kept_areas: Vec<&str> = Vec::new();
    let mut kept = driver;
    for l in &logs {
        if cfg.areas.ids.contains(&l.area) && !built.contains(&l.area) {
            kept = kept.saturating_add(l.bytes);
            if !kept_areas.contains(&l.area.as_str()) {
                kept_areas.push(&l.area);
            }
        }
    }
    if kept <= u64::from(mb).saturating_mul(MIB) {
        r.pass(NAME, &space);
        return;
    }
    let areas = if kept_areas.is_empty() {
        String::new()
    } else {
        let named: Vec<String> = kept_areas.iter().map(|a| format!("area {a}")).collect();
        format!(" and the logs of {}, not built yet,", named.join(", "))
    };
    r.warn(
        NAME,
        &format!(
            "{space}; what is never deleted, driver.log{areas} ({}), passes [logs] max_megabytes = \
             {mb} by itself. Raise the limit ({INIT_TOOL}) or free space for it; the driver deletes \
             these only once their areas are built (driver.log never)",
            size_text(kept)
        ),
    );
}

//! The driver half's local rows: accounts, groups, lingering, the runtime folder, the process
//! list, the state folder, the checkout paths, area ids, system folders, disk and reboot.
//! Nothing is followed (`lstat` and `O_NOFOLLOW`); every path goes through `Sys::at`.

use super::report::Report;
use super::sys::{Sys, Users};
use crate::config::BuildConfig;
use crate::state::StatePaths;
use std::fs::{self, Metadata};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Component, Path, PathBuf};

/// The share of a file system in use above which `disk` warns.
const DISK_WARN_PERCENT: u64 = 85;
const DRIVERS_GROUP: &str = "factoryctl-drivers";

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
}

fn lstat(p: &Path) -> Option<Metadata> {
    fs::symlink_metadata(p).ok()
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
                        "the {role} user {name} does not exist. Create the account, or correct \
                         `{role}_user` in the build's config."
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
    if ok {
        r.pass("users", "");
    }
    if let (Some(d), Some(b)) = (&driver, &builder) {
        groups(sys, d, b, r);
    }
}

fn group_label(users: &dyn Users, gid: u32) -> String {
    users.group_name(gid).unwrap_or_else(|| gid.to_string())
}

fn groups(
    sys: &Sys,
    driver: &super::sys::UserInfo,
    builder: &super::sys::UserInfo,
    r: &mut Report,
) {
    let mut problems = Vec::new();
    let driver_groups = sys.users.groups_of(driver);
    let builder_groups = sys.users.groups_of(builder);
    match sys.users.group_gid(DRIVERS_GROUP) {
        None => problems.push(format!(
            "the group {DRIVERS_GROUP} does not exist. Create it: sudo groupadd {DRIVERS_GROUP}, \
             then sudo usermod -aG {DRIVERS_GROUP} {}.",
            driver.name
        )),
        Some(gid) => {
            if !driver_groups.contains(&gid) {
                problems.push(format!(
                    "{} is not in {DRIVERS_GROUP}. Run: sudo usermod -aG {DRIVERS_GROUP} {}",
                    driver.name, driver.name
                ));
            }
            if builder_groups.contains(&gid) {
                problems.push(format!(
                    "{} is in {DRIVERS_GROUP}. Run: sudo gpasswd -d {} {DRIVERS_GROUP}",
                    builder.name, builder.name
                ));
            }
        }
    }
    let drivers_gid = sys.users.group_gid(DRIVERS_GROUP);
    for gid in &builder_groups {
        if driver_groups.contains(gid) && Some(*gid) != drivers_gid {
            let g = group_label(sys.users, *gid);
            problems.push(format!(
                "the build user {} shares the group {g} with the driver user. Run: sudo gpasswd \
                 -d {} {g}",
                builder.name, builder.name
            ));
        }
    }
    if problems.is_empty() {
        r.pass("groups", "");
    }
    for p in problems {
        r.fail("groups", &p);
    }
}

fn lingering(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let linger = |u: &str| lstat(&sys.at(&format!("/var/lib/systemd/linger/{u}"))).is_some();
    let mut ok = true;
    if !linger(&cfg.driver_user) {
        ok = false;
        r.fail(
            "lingering",
            &format!(
                "the driver user is not lingering. Run: sudo loginctl enable-linger {}",
                cfg.driver_user
            ),
        );
    }
    if linger(&cfg.build_user) {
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
        if lstat(&run).is_some_and(|m| m.is_dir()) {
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
                 (the hidepid mount option). Mount /proc without hidepid: see docs/07-build-server.md."
            ),
        ),
    }
}

fn state(sys: &Sys, paths: &StatePaths, r: &mut Report) {
    let mut problems = Vec::new();
    let folder = |p: &Path, scan: bool, problems: &mut Vec<String>| {
        let real = sys.at(&p.to_string_lossy());
        let Some(m) = lstat(&real) else { return };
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
        let Ok(rd) = fs::read_dir(&real) else {
            problems.push(format!("{} cannot be read.", p.display()));
            return;
        };
        let mut names: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        names.sort();
        for name in names {
            let shown = p.join(&name);
            let Some(m) = lstat(&real.join(&name)) else {
                continue;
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
    if let Some(m) = lstat(&sys.at(&next.to_string_lossy()))
        && m.is_dir()
        && m.mode() & 0o7777 != 0o700
    {
        problems.push(format!(
            "{} has mode {:04o}. Run: chmod 700 {}",
            next.display(),
            m.mode() & 0o7777,
            next.display()
        ));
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
                 move. Set [paths] state under it, or unset it: see docs/05-configuration.md.",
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
            let Some(m) = lstat(&sys.at(&so_far.to_string_lossy())) else {
                break;
            };
            if m.file_type().is_symlink() {
                problems.push(format!(
                    "{} (on the path of {what}) is a link. Use the real path in the config: \
                     see docs/05-configuration.md.",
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

/// `target` joined to the folder `link` lies in and normalised as text; true when it is within
/// `/usr`. Never touches the disk.
fn link_within_usr(link: &str, target: &Path) -> bool {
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
    parts.first().is_some_and(|p| p == "usr")
}

fn system_folders(sys: &Sys, r: &mut Report) {
    let mut list: Vec<String> = [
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
    .map(|s| s.to_string())
    .collect();
    if let Ok(rd) = fs::read_dir(sys.at("/opt")) {
        let mut names: Vec<_> = rd
            .filter_map(|e| e.ok())
            .filter(|e| lstat(&e.path()).is_some_and(|m| m.is_dir()))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        list.extend(names.into_iter().map(|n| format!("/opt/{n}")));
    }
    let mut problems = Vec::new();
    for p in &list {
        let real = sys.at(p);
        let Some(m) = lstat(&real) else { continue };
        if m.file_type().is_symlink() {
            let within = fs::read_link(&real).is_ok_and(|t| link_within_usr(p, &t));
            if m.uid() != sys.owner || !within {
                problems.push(format!(
                    "{p} is a link that is not root's, or does not point within /usr. Replace \
                     it with a folder: sudo chown -h root:root {p}"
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
    if lstat(&sys.at("/var/run/reboot-required")).is_some() {
        r.warn(
            "reboot",
            "a reboot is pending. Stop the build before rebooting: factoryctl stop session.",
        );
    } else {
        r.pass("reboot", "");
    }
}

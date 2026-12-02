//! The driver half's rows for the session service and what a session runs with: the installed
//! units compared with what factoryctl renders, the credentials they load, the socket, the
//! template, the credentials folder, the tools, Claude Code's version, the managed settings and
//! `/etc/gitconfig`. Nothing is followed; every path goes through `Sys::at`.

use super::probe::{
    self, MANAGED_SETTINGS, MAX_SYSTEM_FILE, MIN_CLAUDE_CODE, UNIT_DIR, read_root_file,
};
use super::report::Report;
use super::sys::Sys;
use crate::claude_version::{self, compare};
use crate::config::{BuildConfig, CREDENTIALS_MODE, DRIVERS_GROUP, load_all};
use crate::guard::CONFIG_DIR;
use crate::service::home::{SYSTEM_TOOLS, check_tool_owned_by};
use crate::service::root_step::check_read_only_source;
use crate::units::{render_service, render_socket};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;

const GIT: &str = "/usr/bin/git";
const GITCONFIG: &str = "/etc/gitconfig";
const REINSTALL: &str = "the installed unit differs from what factoryctl renders for this config: reinstall it \
     (factoryctl setup prints how)";

pub fn driver_rows(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    units(sys, cfg, r);
    socket(sys, cfg, r);
    template(sys, cfg, r);
    credentials_folder(sys, cfg, r);
    tools(sys, r);
    claude_version(sys, cfg, r);
    managed_settings(sys, cfg, r);
    git_system_config(sys, r);
}

/// The first line where `installed` and `rendered` differ, of each, numbered from 1.
fn first_difference(installed: &str, rendered: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (installed.lines().collect(), rendered.lines().collect());
    let n = (0..a.len().max(b.len()))
        .find(|&i| a.get(i) != b.get(i))
        // The lines are the same; only the end differs (a final newline).
        .unwrap_or(a.len().max(b.len()).saturating_sub(1));
    let show = |l: Option<&&str>| l.map_or("(the end of the file)".to_string(), |s| s.to_string());
    format!(
        "\ninstalled, line {}: {}\nrendered, line {}: {}",
        n + 1,
        show(a.get(n)),
        n + 1,
        show(b.get(n))
    )
}

/// The `units` row.
fn units(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let mut problems = Vec::new();
    let read = |name: &str, problems: &mut Vec<String>| {
        let shown = format!("{UNIT_DIR}/{name}");
        match read_root_file(sys, &shown, MAX_SYSTEM_FILE) {
            Ok(Some(t)) => Some(t),
            Ok(None) => {
                problems.push(format!(
                    "{shown} does not exist. Install the session service's units (factoryctl \
                     setup prints how)."
                ));
                None
            }
            Err(e) => {
                problems.push(e);
                None
            }
        }
    };
    let socket_name = probe::socket_unit(&cfg.name);
    let service_name = probe::service_unit(&cfg.name);
    let socket_text = read(&socket_name, &mut problems);
    let service_text = read(&service_name, &mut problems);
    if let Some(installed) = &socket_text {
        match render_socket(cfg) {
            Ok(want) if want == *installed => {}
            Ok(want) => problems.push(format!(
                "{socket_name}: {REINSTALL}.{}",
                first_difference(installed, &want)
            )),
            Err(e) => problems.push(format!(
                "{socket_name} cannot be rendered for this config ({e}). Correct the build's \
                 config."
            )),
        }
    }
    if let Some(installed) = &service_text {
        match sys.users.user(&cfg.build_user) {
            None => problems.push(format!(
                "the build user {} does not exist, so {service_name} cannot be compared. Run sudo \
                 factoryctl init accounts {}, or correct `accounts.build` in the build's config.",
                cfg.build_user, cfg.name
            )),
            Some(b) => {
                // The ids are the config's: the one statement of what a session loads.
                match render_service(cfg, &b.home, b.uid, b.gid, &cfg.home.credentials) {
                    Ok(want) if want == *installed => {}
                    Ok(want) => problems.push(format!(
                        "{service_name}: {REINSTALL}.{}",
                        first_difference(installed, &want)
                    )),
                    Err(e) => problems.push(format!(
                        "{service_name} cannot be rendered for this config ({e}). Correct the \
                         build's config or the unit's LoadCredential= lines."
                    )),
                }
            }
        }
    }
    if problems.is_empty() {
        r.pass("units", "");
    }
    for p in problems {
        r.fail("units", &p);
    }
}

/// `lstat`: `Ok(None)` only when the path does not exist.
fn lstat(p: &Path) -> Result<Option<fs::Metadata>, std::io::Error> {
    match fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn cannot(shown: &str, e: &std::io::Error) -> String {
    format!("{shown} cannot be read ({e}), so this check could not be made. Fix its permissions.")
}

fn socket(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let unit = probe::socket_unit(&cfg.name);
    let shown = crate::session::socket_path(&cfg.name)
        .to_string_lossy()
        .into_owned();
    let restart = format!("sudo systemctl restart {unit}");
    let mut problems = Vec::new();
    match lstat(&sys.at(&shown)) {
        Err(e) => problems.push(cannot(&shown, &e)),
        Ok(None) => problems.push(format!(
            "{shown} does not exist: the socket unit is not listening. Run: sudo systemctl \
             enable --now {unit}"
        )),
        Ok(Some(m)) if !m.file_type().is_socket() => problems.push(format!(
            "{shown} is not a socket. Remove it, then run: {restart}"
        )),
        Ok(Some(m)) => {
            if m.mode() & 0o7777 != 0o660 {
                problems.push(format!(
                    "{shown} has mode {:04o}; it must be 0660 (SocketMode=0660), so only \
                     {DRIVERS_GROUP} can start sessions. Reinstall the unit, then run: {restart}",
                    m.mode() & 0o7777
                ));
            }
            match sys.users.group_gid(DRIVERS_GROUP) {
                None => problems.push(format!(
                    "the group {DRIVERS_GROUP} does not exist, so {shown}'s group cannot be \
                     checked. Create it: sudo groupadd {DRIVERS_GROUP}"
                )),
                Some(gid) if gid != m.gid() => {
                    let g = sys
                        .users
                        .group_name(m.gid())
                        .unwrap_or_else(|| m.gid().to_string());
                    problems.push(format!(
                        "{shown} has the group {g}; it must be {DRIVERS_GROUP} \
                         (SocketGroup={DRIVERS_GROUP}). Reinstall the unit, then run: {restart}"
                    ));
                }
                Some(_) => {}
            }
        }
    }
    let enabled = match probe::verified(sys, probe::SYSTEMCTL) {
        Err(why) => Err(probe::not_run(probe::SYSTEMCTL, &why)),
        Ok(()) => probe::unit_enabled(sys, &unit).map_err(|e| {
            format!(
                "whether {unit} is enabled cannot be told ({e}). Run: sudo systemctl enable \
                 --now {unit}"
            )
        }),
    };
    match enabled {
        Ok(state) if state == "enabled" => {}
        Ok(state) => problems.push(format!(
            "{unit} is {state}, so it does not listen after a reboot. Run: sudo systemctl \
             enable --now {unit}"
        )),
        Err(e) => problems.push(e),
    }
    if problems.is_empty() {
        r.pass("socket", "");
    }
    for p in problems {
        r.fail("socket", &p);
    }
}

fn template(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let shown = cfg.template_dir().to_string_lossy().into_owned();
    let real = sys.at(&shown);
    // The check names the path as a read-only bind source: name it as the template.
    let named = |e: String| {
        let real_text = real.to_string_lossy().into_owned();
        let rest = e
            .strip_prefix("the read-only bind source ")
            .and_then(|e| e.strip_prefix(real_text.as_str()))
            .map(str::to_string)
            .unwrap_or_else(|| format!(": {e}"));
        format!("the template {shown}{rest}")
    };
    match check_read_only_source(&real, sys.owner, sys.root) {
        Ok(()) => r.pass("template", ""),
        Err(e) if e.ends_with("does not exist") => r.fail(
            "template",
            &format!(
                "{}. Make it: factoryctl stage config {b}, then factoryctl accept config {b}.",
                named(e),
                b = cfg.name
            ),
        ),
        Err(e) => r.fail(
            "template",
            &format!(
                "{}. Every folder from / to the template must be root's and not writable by \
                 group or others: fix the owner or mode named.",
                named(e)
            ),
        ),
    }
}

fn credentials_folder(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let shown = cfg.credentials_dir().to_string_lossy().into_owned();
    let problem = match lstat(&sys.at(&shown)) {
        // A folder above it closed to the driver user (`/etc/factoryctl/credentials` root
        // `0700`, as an older install left it): say only what was not seen, never tell the
        // owner to open it. The root half's `credential files` row checks the folder, its
        // parent and its files.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            r.warn(
                "credentials folder",
                &format!(
                    "{shown} cannot be seen as {} (a folder above it is closed to it); the root \
                     half checks it: sudo factoryctl doctor {}",
                    cfg.driver_user, cfg.name
                ),
            );
            return;
        }
        Err(e) => Some(cannot(&shown, &e)),
        Ok(None) => Some(format!(
            "{shown} does not exist. Make it: sudo factoryctl init credentials {}",
            cfg.name
        )),
        Ok(Some(m)) if m.file_type().is_symlink() => Some(format!(
            "{shown} is a link, which is never followed. Replace it with a root-owned folder \
             (mode 0710, group {DRIVERS_GROUP})."
        )),
        Ok(Some(m)) if !m.is_dir() => Some(format!(
            "{shown} is not a folder. Replace it with a root-owned folder (mode 0710, group \
             {DRIVERS_GROUP})."
        )),
        Ok(Some(m)) if m.uid() != sys.owner => Some(format!(
            "{shown} is owned by user id {}, not root. Run: sudo chown root:root {shown}",
            m.uid()
        )),
        Ok(Some(m)) if m.mode() & 0o7777 != CREDENTIALS_MODE => Some(format!(
            "{shown} has mode {:04o}; it must be 0710, so the driver user opens a credential by \
             name and never lists the folder. Run: sudo factoryctl init credentials {}",
            m.mode() & 0o7777,
            cfg.name
        )),
        Ok(Some(m)) => match sys.users.group_gid(DRIVERS_GROUP) {
            None => Some(format!(
                "the group {DRIVERS_GROUP} does not exist, so {shown}'s group cannot be checked. \
                 Run: sudo factoryctl init accounts {}",
                cfg.name
            )),
            Some(gid) if gid != m.gid() => Some(format!(
                "{shown} has the group {}; it must be {DRIVERS_GROUP}, so the driver user can \
                 open a credential by name. Run: sudo factoryctl init credentials {}",
                sys.users
                    .group_name(m.gid())
                    .unwrap_or_else(|| m.gid().to_string()),
                cfg.name
            )),
            Some(_) => None,
        },
    };
    match problem {
        None => r.pass("credentials folder", ""),
        Some(p) => r.fail("credentials folder", &p),
    }
}

fn tools(sys: &Sys, r: &mut Report) {
    let problems: Vec<(&str, String)> = SYSTEM_TOOLS
        .all()
        .into_iter()
        .filter_map(|t| {
            check_tool_owned_by(&sys.at(t), sys.owner, sys.root)
                .err()
                .map(|e| (t, e))
        })
        .collect();
    if problems.is_empty() {
        r.pass("tools", "");
    }
    for (tool, p) in problems {
        let hint = if tool == probe::CLAUDE {
            format!(
                "Install Claude Code from the package (`sudo apt install claude-code` puts it at \
                 {tool}), or fix the owner or mode named."
            )
        } else {
            "Reinstall the tool root-owned, or fix the owner or mode named.".to_string()
        };
        r.fail("tools", &format!("{p}. {hint}"));
    }
}

fn claude_version(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    if let Err(why) = probe::verified(sys, probe::CLAUDE) {
        return r.fail("claude version", &probe::not_run(probe::CLAUDE, &why));
    }
    let v = match probe::claude_version(sys) {
        Err(e) => {
            r.fail(
                "claude version",
                &format!("{e}. Install Claude Code at {}.", probe::CLAUDE),
            );
            return;
        }
        Ok(None) => {
            r.fail(
                "claude version",
                &format!(
                    "{} --version did not print a version. Reinstall Claude Code.",
                    probe::CLAUDE
                ),
            );
            return;
        }
        Ok(Some(v)) => v,
    };
    let less = |a: &str, b: &str| compare(a, b).unwrap_or(Ordering::Less) == Ordering::Less;
    if less(&v, MIN_CLAUDE_CODE) {
        r.fail(
            "claude version",
            &format!(
                "Claude Code {v} is older than {MIN_CLAUDE_CODE}, which the guard's hook needs \
                 (onFailure). Update {} to {MIN_CLAUDE_CODE} or later.",
                probe::CLAUDE
            ),
        );
        return;
    }
    // Newer than the tested version and not accepted for this build: a failure (docs/04).
    let verdict =
        claude_version::accepted(&sys.at(claude_version::ACCEPTED_ROOT), &cfg.name, sys.owner)
            .and_then(|a| claude_version::allowed(&v, a.as_deref()));
    match verdict {
        Ok(()) => r.pass("claude version", &v),
        Err(e) => r.fail("claude version", &e.replace("<build>", &cfg.name)),
    }
}

/// The build user can reach and read `shown`: every folder from `/` down to the file's folder
/// (under `sys.root`, read without following a link; a link on the way fails) can be searched by
/// it, and the file can be read by it. Each is judged as the kernel judges it: the owner's bits
/// when the build user owns it, else the group's when the build user is in its group (primary or
/// supplementary), else the others' bits. ACLs are not considered. Claude Code runs as the build
/// user and skips a managed settings file it cannot read, so the guard would not run.
fn build_user_reads(sys: &Sys, cfg: &BuildConfig, shown: &str) -> Result<(), String> {
    let b = sys.users.user(&cfg.build_user);
    let groups = b
        .as_ref()
        .map(|b| sys.users.groups_of(b))
        .unwrap_or_default();
    // Whether the build user has `bit` (4 read, 1 search) on `m`. With no build user, only
    // the others' bits can be relied on.
    let may = |m: &fs::Metadata, bit: u32| match &b {
        Some(b) if m.uid() == b.uid => m.mode() & (bit << 6) != 0,
        Some(_) if groups.contains(&m.gid()) => m.mode() & (bit << 3) != 0,
        _ => m.mode() & bit != 0,
    };
    let who = match &b {
        Some(b) => format!("the build user {}", b.name),
        None => format!(
            "others (the build user {} does not exist, so only the others' bits count)",
            cfg.build_user
        ),
    };
    let real = sys.at(shown);
    let mut folders: Vec<&Path> = real
        .parent()
        .map(|f| {
            f.ancestors()
                .take_while(|a| a.starts_with(sys.root))
                .collect()
        })
        .unwrap_or_default();
    folders.reverse();
    for folder in folders {
        let rel = folder.strip_prefix(sys.root).unwrap_or(folder);
        let named = format!("/{}", rel.display());
        let m = fs::symlink_metadata(folder).map_err(|e| cannot(&named, &e))?;
        if m.file_type().is_symlink() {
            return Err(format!(
                "{named}, on the way to {shown}, is a link, which is never followed. Replace it \
                 with a root-owned folder."
            ));
        }
        if !m.is_dir() {
            return Err(format!(
                "{named}, on the way to {shown}, is not a folder. Replace it with a root-owned \
                 folder."
            ));
        }
        if !may(&m, 1) {
            return Err(format!(
                "{named} cannot be searched by {who} (mode {:04o}), so sessions cannot reach \
                 {shown}: Claude Code skips it and the guard does not run. Run: sudo chmod 755 \
                 {named}",
                m.mode() & 0o7777
            ));
        }
    }
    let m = fs::symlink_metadata(&real).map_err(|e| cannot(shown, &e))?;
    if may(&m, 4) {
        return Ok(());
    }
    Err(format!(
        "{shown} cannot be read by {who} (mode {:04o}), so Claude Code skips it and the guard \
         does not run. Run: sudo chmod 644 {shown}",
        m.mode() & 0o7777
    ))
}

fn managed_settings(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let text = match read_root_file(sys, MANAGED_SETTINGS, MAX_SYSTEM_FILE) {
        Ok(Some(t)) => t,
        Ok(None) => {
            r.fail(
                "managed settings",
                &format!(
                    "{MANAGED_SETTINGS} does not exist, so nothing installs the guard. Write it \
                     root-owned, as docs/guard-hook.md shows."
                ),
            );
            return;
        }
        Err(e) => {
            r.fail("managed settings", &e);
            return;
        }
    };
    let v: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            r.fail(
                "managed settings",
                &format!(
                    "{MANAGED_SETTINGS} is not JSON ({e}), so Claude Code ignores it. Rewrite \
                     it, as docs/guard-hook.md shows."
                ),
            );
            return;
        }
    };
    let mut problems = Vec::new();
    if let Err(e) = build_user_reads(sys, cfg, MANAGED_SETTINGS) {
        problems.push(e);
    }
    match builds_plugins(sys) {
        Ok(plugins) => problems.extend(probe::managed_settings_problems(&v, &plugins)),
        Err(e) => problems.push(format!("cannot read the builds' plugins: {e}")),
    }
    if problems.is_empty() {
        r.pass("managed settings", "");
    }
    for p in problems {
        r.fail("managed settings", &p);
    }
}

/// The union of every installed build's `[guard] plugins`; `Err` the sentence when any config
/// cannot be loaded.
fn builds_plugins(sys: &Sys) -> Result<BTreeSet<String>, String> {
    let dir = sys.at(CONFIG_DIR);
    let builds = load_all(&dir).map_err(|e| e.to_string())?;
    Ok(builds.into_iter().flat_map(|b| b.plugins).collect())
}

fn git_system_config(sys: &Sys, r: &mut Report) {
    let set = "sudo git config --system safe.bareRepository explicit";
    let real = sys.at(GITCONFIG);
    let meta = match lstat(&real) {
        Err(e) => Err(cannot(GITCONFIG, &e)),
        Ok(None) => Err(format!("{GITCONFIG} does not exist. Run: {set}")),
        Ok(Some(m)) if m.file_type().is_symlink() => Err(format!(
            "{GITCONFIG} is a link, which is never followed. Replace it with a root-owned file, \
             then run: {set}"
        )),
        Ok(Some(m)) if !m.is_file() => Err(format!(
            "{GITCONFIG} is not a regular file. Replace it with a root-owned file, then run: \
             {set}"
        )),
        Ok(Some(m)) => probe::file_meta_ok(sys, GITCONFIG, &m),
    };
    if let Err(e) = meta {
        r.fail("git system config", &e);
        return;
    }
    if let Err(why) = probe::verified(sys, GIT) {
        return r.fail("git system config", &probe::not_run(GIT, &why));
    }
    let file = real.to_string_lossy().into_owned();
    let argv = [
        GIT,
        "config",
        "--file",
        file.as_str(),
        "--get",
        "safe.bareRepository",
    ];
    match sys.runner.run(&argv) {
        Err(e) => r.fail(
            "git system config",
            &format!("{e}, so safe.bareRepository could not be read. Install git at {GIT}."),
        ),
        Ok(ran) => {
            let value = ran.stdout.trim();
            if ran.code == Some(0) && value == "explicit" {
                r.pass("git system config", "safe.bareRepository explicit");
            } else if value.is_empty() {
                r.fail(
                    "git system config",
                    &format!(
                        "safe.bareRepository is not set in {GITCONFIG}, so git would use a bare \
                         repository it finds inside a checkout, with its config and hooks. Run: {set}"
                    ),
                );
            } else {
                r.fail(
                    "git system config",
                    &format!(
                        "safe.bareRepository is {value} in {GITCONFIG}; it must be explicit. \
                         Run: {set}"
                    ),
                );
            }
        }
    }
}

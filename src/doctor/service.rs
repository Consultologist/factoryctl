//! The driver half's rows for the session service and what a session runs with: the installed
//! units compared with what factoryctl renders, the credentials they load, the socket, the
//! template, the credentials folder, the tools, Claude Code's version, the managed settings and
//! `/etc/gitconfig`. Nothing is followed; every path goes through `Sys::at`.

use super::probe::{self, MAX_SYSTEM_FILE, SERVER_MANAGED_SETTINGS, UNIT_DIR, read_root_file};
use super::report::Report;
use super::sys::Sys;
use crate::claude_version;
use crate::config::{BuildConfig, CREDENTIALS_MODE, DRIVERS_GROUP};
use crate::fingerprint::collect_tree;
use crate::service::home::{SYSTEM_TOOLS, check_tool_owned_by};
use crate::service::root_step::named as listed;
use crate::service::root_step::{check_browsers_folder, check_read_only_source};
use crate::session_settings::{
    SETTINGS_ROOT, check_folders, other_entries, other_entries_message, read_file,
    searchable_by_others,
};
use crate::units::{render_service, render_socket};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::Path;

const GIT: &str = "/usr/bin/git";
const GITCONFIG: &str = "/etc/gitconfig";
fn reinstall(build: &str) -> String {
    format!(
        "the installed unit differs from what factoryctl renders for this config: reinstall it \
         with sudo factoryctl init units {build} (factoryctl setup prints how)"
    )
}

pub fn driver_rows(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    builds_apart(sys, cfg, r);
    server_lock(sys, cfg, r);
    units(sys, cfg, r);
    socket(sys, cfg, r);
    template(sys, cfg, r);
    playwright_browsers(sys, cfg, r);
    credentials_folder(sys, cfg, r);
    tools(sys, r);
    claude_version(sys, cfg, r);
    managed_settings(sys, cfg, r);
    settings_folder(sys, cfg, r);
    old_settings(sys, r);
    git_system_config(sys, r);
}

/// `builds` (0.4.0, #80): the builds whose configs are installed, listed as `list` and the
/// other commands list them; one that cannot be listed fails. Several may be installed, and one
/// runs at a time. This build's area in progress (`in_progress`, [`area_in_progress`]) is a `!`:
/// factoryctl is upgraded between areas, since an area can last days and an upgrade is refused
/// while a driver runs.
pub fn builds_row(
    sys: &Sys,
    cfg: &BuildConfig,
    in_progress: &dyn Fn() -> Result<Option<String>, String>,
    r: &mut Report,
) {
    const NAME: &str = "builds";
    let dir = sys.at(crate::guard::CONFIG_DIR);
    let names = match crate::config::config_files(&dir) {
        Ok(files) => files.into_iter().map(|(n, _)| n).collect::<Vec<_>>(),
        Err(e) => {
            r.fail(NAME, &logical(sys, &e.to_string()));
            return;
        }
    };
    let listed = format!("installed: {}; one build runs at a time", names.join(", "));
    match in_progress() {
        Ok(None) => r.pass(NAME, &listed),
        Ok(Some(area)) => r.warn(
            NAME,
            &format!(
                "{listed}; area {area} of build {} is in progress: upgrade factoryctl between \
                 areas (once the area is built, or before its first session)",
                cfg.name
            ),
        ),
        Err(e) => r.warn(
            NAME,
            &format!(
                "{listed}; whether an area of build {} is in progress cannot be told ({e}): \
                 upgrade factoryctl between areas",
                cfg.name
            ),
        ),
    }
}

/// The area of the build in progress, for the `builds` row: the area `driver.json` names (the
/// running run's, or the last run's) when it is not built (`built`, read from GitHub only then);
/// `None` with no `driver.json`, no area in it, or the area built.
pub fn area_in_progress(
    paths: &crate::state::StatePaths,
    built: &dyn Fn() -> Result<BTreeSet<String>, String>,
) -> Result<Option<String>, String> {
    let status = crate::state::DriverStatus::read(paths).map_err(|e| e.to_string())?;
    let Some(area) = status.and_then(|s| s.area) else {
        return Ok(None);
    };
    Ok((!built()?.contains(&area)).then_some(area))
}

/// `builds apart` (choice 8, #85): this build's config against every other one in the builds'
/// folder, the accounts looked up, in the words `run`, the root step and `init accounts` use
/// ([`check_builds_apart`](crate::config::check_builds_apart)); a config that cannot be read
/// fails it, naming the file.
fn builds_apart(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "builds apart";
    let dir = sys.at(crate::guard::CONFIG_DIR);
    match crate::config::load_others(&dir, &cfg.name) {
        Err(e) => r.fail(
            NAME,
            &logical(sys, &crate::config::other_unreadable(&dir, &e)),
        ),
        Ok(others) => match crate::config::check_builds_apart(cfg, &others, Some(sys.users)) {
            Ok(()) => r.pass(NAME, ""),
            Err(e) => r.fail(NAME, &e),
        },
    }
}

/// `server lock` (choice 3, #80): the folder and the file as the package's tmpfiles.d makes them
/// (the owner, the sticky bit, the group `factoryctl-drivers`, nothing for others), else a fail
/// naming how to make them again; another build holding it is a `!` (this build's run is
/// refused until it ends); free, or held by this build's driver, passes.
fn server_lock(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "server lock";
    let path = sys.at(crate::state::lock::SERVER_LOCK);
    let at = crate::state::lock::ServerLockAt {
        path: &path,
        owner: sys.owner,
        group: sys.users.group_gid(DRIVERS_GROUP),
    };
    let shown = |e: &str| logical(sys, e);
    if let Err(e) = at.check() {
        r.fail(NAME, &shown(&e));
        return;
    }
    match at.probe() {
        Err(e) => r.fail(NAME, &shown(&e)),
        Ok(Some(holder)) if holder != cfg.name => r.warn(
            NAME,
            &format!(
                "build {holder} is running; run {} is refused until it ends",
                cfg.name
            ),
        ),
        Ok(Some(_)) => r.pass(NAME, "held by this build's driver"),
        Ok(None) => r.pass(NAME, ""),
    }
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
                "{socket_name}: {}.{}",
                reinstall(&cfg.name),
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
                        "{service_name}: {}.{}",
                        reinstall(&cfg.name),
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
        // The files too, by the checks the root step makes of them (a placeholder left in,
        // #144, among them).
        Ok(()) => match collect_tree(&real) {
            Ok(_) => r.pass("template", ""),
            Err(errors) => {
                let b = &cfg.name;
                r.fail(
                    "template",
                    &format!(
                        "the template {shown}: {}. Correct it: factoryctl stage config {b}, edit \
                         the staged copy, then factoryctl accept config {b}.",
                        listed(&errors, "; ")
                    ),
                );
            }
        },
        Err(e) if e.ends_with("does not exist") => {
            let advice = missing_template_advice(sys, cfg);
            r.fail("template", &format!("{}. {advice}", named(e)))
        }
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

/// What to do when the template folder is missing, by what the state folder holds: a staged copy
/// (with or without an accept request) is waiting, or nothing yet. Neither path is followed.
fn missing_template_advice(sys: &Sys, cfg: &BuildConfig) -> String {
    let b = &cfg.name;
    let paths = crate::state::StatePaths::for_build(cfg);
    let exists = |p: std::path::PathBuf| {
        let real = sys.at(&p.to_string_lossy());
        match fs::symlink_metadata(real) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    };
    let unreadable =
        |e: std::io::Error| format!("could not tell whether a staged copy is waiting ({e})");
    match exists(paths.home_next()) {
        Err(e) => unreadable(e),
        Ok(false) => {
            format!("Make it: factoryctl stage config {b}, then factoryctl accept config {b}.")
        }
        Ok(true) => match exists(paths.accept_config()) {
            Err(e) => unreadable(e),
            Ok(true) => "no template yet: the staged copy is installed at the build's first \
                         session (an accept request is pending)."
                .to_string(),
            Ok(false) => format!(
                "no template yet: a staged copy is waiting; run factoryctl accept config {b}."
            ),
        },
    }
}

/// `playwright browsers`, only when `home.playwright_browsers_path` is set: the folder, every
/// folder above it and everything in it root's and not writable by group or others
/// ([`check_browsers_folder`], the root step's rule), so no session can plant a browser binary.
fn playwright_browsers(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "playwright browsers";
    let Some(path) = &cfg.home.playwright_browsers_path else {
        return;
    };
    let shown = path.to_string_lossy().into_owned();
    let real = sys.at(&shown);
    match check_browsers_folder(&real, sys.owner, sys.root) {
        Ok(()) => r.pass(NAME, &shown),
        Err(e) => r.fail(
            NAME,
            &format!(
                "{}. Make it root's and not writable by group or others: sudo chown -R \
                 root:root {shown}; sudo chmod -R go-w {shown}; and leave no link in it that \
                 leads outside it (copy the target in).",
                logical(sys, &e)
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
                "The session unit binds the build's own Claude Code over {tool}, so it must be \
                 there, root's: install Claude Code from Anthropic's claude-code package ({} puts \
                 it at {tool}; setup's step), or fix the owner or mode named.",
                claude_version::install_line()
            )
        } else {
            "Reinstall the tool root-owned, or fix the owner or mode named.".to_string()
        };
        r.fail("tools", &format!("{p}. {hint}"));
    }
    // A copy where 0.1.0's step put it would run before the build's own program, bound over
    // /usr/bin/claude: the session's PATH puts /usr/local/bin first (review R1-17). A `✗` since
    // 0.4.0 (choice 5). A link counts too.
    if std::fs::symlink_metadata(sys.at(LOCAL_CLAUDE)).is_ok() {
        r.fail(
            "tools",
            &format!(
                "{LOCAL_CLAUDE} exists, and a session's PATH puts /usr/local/bin before /usr/bin, \
                 so a claude run by name is that one, not the build's own Claude Code bound over \
                 {}. Once nothing else uses it: sudo rm {LOCAL_CLAUDE}",
                probe::CLAUDE
            ),
        );
    }
}

/// Where factoryctl 0.1.0's setup put Claude Code; nothing should be there since 0.2.0.
const LOCAL_CLAUDE: &str = "/usr/local/bin/claude";

fn claude_version(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    claude_version_row(sys, cfg, r);
    // 0.1.0's acceptance record for this build is ignored now: a warning, so the owner removes it,
    // whatever the row found.
    let records = sys.at(claude_version::ACCEPTED_ROOT);
    if let Some(w) = claude_version::left_over_record(&records, &cfg.name) {
        r.warn("claude version", &logical(sys, &w));
    }
}

/// The `claude version` row itself (0.4.0, #86): the build's own program, `[sessions]
/// claude_version` unpacked under `/opt/factoryctl/claude`, root's and never run otherwise, must
/// report that version, equal as a string. Anything else, a missing program, another version, a
/// pre-release or an answer that cannot be read, fails naming the step that unpacks it (docs/04).
fn claude_version_row(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let version = &cfg.sessions.claude_version;
    let program = claude_version::claude_program(version);
    let shown = program.to_string_lossy();
    let hint = claude_version::unpack_hint(&cfg.name, version);
    if let Err(why) = probe::verified(sys, &shown) {
        let e = probe::not_run(&shown, &why);
        return r.fail("claude version", &format!("{}. {hint}.", logical(sys, &e)));
    }
    match probe::claude_version_at(sys, &shown) {
        Ok(Some(v)) if &v == version => r.pass("claude version", &format!("{v} ({shown})")),
        Ok(Some(v)) => r.fail(
            "claude version",
            &format!(
                "{shown} reports {v:?}, not the build's [sessions] claude_version {version:?}: \
                 only that version runs. {hint}."
            ),
        ),
        Ok(None) => r.fail(
            "claude version",
            &format!("{shown} --version did not print a version. {hint}."),
        ),
        Err(e) => r.fail("claude version", &format!("{e}. {hint}.")),
    }
}

/// `e` with the paths under the doctor's root written as on the server (`sys.root` is `/` in
/// production, a test's folder in tests).
fn logical(sys: &Sys, e: &str) -> String {
    let root = sys.root.to_string_lossy();
    if root == "/" {
        return e.to_string();
    }
    e.replace(&format!("{root}/"), "/")
        .replace(root.as_ref(), "/")
}

/// The build's own settings folder, as on the server and under the doctor's root.
fn settings_dir(sys: &Sys, cfg: &BuildConfig) -> (String, std::path::PathBuf) {
    let shown = format!("{SETTINGS_ROOT}/{}", cfg.name);
    let real = sys.at(&shown);
    (shown, real)
}

/// `managed settings`: the build's own file, as the sessions check it (`session_settings`):
/// every folder from / down to it real, root's and not writable by group or others; the file
/// regular, root's, readable by others and valid JSON; every folder searchable by others (the
/// root step's rule, so doctor never passes what the root step refuses); and every key right
/// for this build's `[guard] plugins`.
fn managed_settings(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "managed settings";
    let (_, dir) = settings_dir(sys, cfg);
    let fix = format!("Run: sudo factoryctl init settings {}", cfg.name);
    let read = check_folders(&dir, sys.owner, sys.root)
        .and_then(|()| read_file(&dir, sys.owner))
        .and_then(|(_, v)| searchable_by_others(&dir, sys.root).map(|()| v));
    let v = match read {
        Ok(v) => v,
        Err(e) => return r.fail(NAME, &format!("{} {fix}", logical(sys, &e))),
    };
    let plugins: BTreeSet<String> = cfg.plugins.iter().cloned().collect();
    let problems = probe::managed_settings_problems(&v, &plugins, &cfg.name);
    if problems.is_empty() {
        r.pass(NAME, "");
    }
    for p in problems {
        r.fail(NAME, &format!("{p} {fix}"));
    }
}

/// `settings folder`: the build's folder holds its managed settings alone; Claude Code may read
/// any other entry there (`managed-settings.d`, `managed-mcp.json`, `CLAUDE.md`, ...).
fn settings_folder(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "settings folder";
    let (_, dir) = settings_dir(sys, cfg);
    let found = check_folders(&dir, sys.owner, sys.root).and_then(|()| other_entries(&dir));
    match found {
        Ok(others) if others.is_empty() => r.pass(NAME, ""),
        Ok(others) => r.fail(NAME, &logical(sys, &other_entries_message(&dir, &others))),
        Err(e) => r.fail(
            NAME,
            &format!(
                "{} Run: sudo factoryctl init settings {}",
                logical(sys, &e),
                cfg.name
            ),
        ),
    }
}

/// `old settings`: the server's own `/etc/claude-code/managed-settings.json`, which no session
/// reads any more. A `!` while it still has the guard's hook (every other account's Claude Code
/// is then under the guard) or cannot be checked here; nothing is removed for the admin. The
/// file is not factoryctl's: its owner and mode are not judged, only read (never through a link,
/// never blocking on a FIFO).
fn old_settings(sys: &Sys, r: &mut Report) {
    const NAME: &str = "old settings";
    let look = format!(
        "Look with: sudo cat {SERVER_MANAGED_SETTINGS}; remove factoryctl's keys from it by hand \
         (the guard's hook and the keys /usr/share/doc/factoryctl/docs/guard-hook.md lists), \
         keeping your own. factoryctl's \
         sessions do not read it; nothing is removed for you."
    );
    let unchecked = |r: &mut Report, why: &str| {
        r.warn(
            NAME,
            &format!("{SERVER_MANAGED_SETTINGS} cannot be checked here: {why}. {look}"),
        )
    };
    match server_settings_text(sys) {
        Ok(None) => r.pass(NAME, ""),
        Ok(Some(text)) => match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) if probe::has_guard_hook(&v) => r.warn(
                NAME,
                &format!(
                    "{SERVER_MANAGED_SETTINGS} still has the guard's hook, so every other \
                     account's Claude Code on this server runs under it. {look}"
                ),
            ),
            _ => r.pass(NAME, ""),
        },
        Err(why) => unchecked(r, &why),
    }
}

/// The server's managed settings as text: `None` when absent or not text (then it holds no hook
/// to find); `Err` why it cannot be read.
fn server_settings_text(sys: &Sys) -> Result<Option<String>, String> {
    use nix::fcntl::OFlag;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let real = sys.at(SERVER_MANAGED_SETTINGS);
    let m = match lstat(&real) {
        Ok(None) => return Ok(None),
        Ok(Some(m)) => m,
        Err(e) => return Err(e.to_string()),
    };
    if m.file_type().is_symlink() {
        return Err("it is a link, which is never followed".to_string());
    }
    if !m.is_file() {
        return Err("it is not a regular file".to_string());
    }
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC).bits())
        .open(&real)
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    f.take(MAX_SYSTEM_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_SYSTEM_FILE {
        return Err(format!(
            "it is larger than {} MiB",
            MAX_SYSTEM_FILE / (1024 * 1024)
        ));
    }
    Ok(String::from_utf8(bytes).ok())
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

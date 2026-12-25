//! `init accounts <build>`: the accounts the installed config declares, made and set up (D11).
//! It makes the `factoryctl-drivers` group and each declared account that is missing, locks both
//! passwords, puts the driver user in the group, turns lingering on for the driver user and off
//! for the build user, and denies cron and `at` to the build user. It never touches the admin,
//! sudo, SSH, a group membership it would have to remove, or anything GitHub holds.
//!
//! R1: making what is missing, and setting up what it just made, asks nothing. Changing an
//! account that already exists, or adding a line to a deny file that exists (even for a build
//! account just made), asks once, at a terminal, before any change.

use super::install::Confirm;
use crate::config::{BuildConfig, DRIVERS_GROUP};
use crate::doctor::sys::Users;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

const CRON_DENY: &str = "/etc/cron.deny";
const AT_DENY: &str = "/etc/at.deny";
const CRON_ALLOW: &str = "/etc/cron.allow";
const AT_ALLOW: &str = "/etc/at.allow";

/// What the system says about one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub home: PathBuf,
    /// The password field in `/etc/shadow` starts with `!` or `*`.
    pub password_locked: bool,
    /// Every group the account is in, its own included.
    pub groups: Vec<String>,
}

/// The system, as `init accounts` reads and changes it.
pub trait AccountSystem {
    fn group_exists(&self, group: &str) -> Result<bool, String>;
    fn add_group(&self, group: &str) -> Result<(), String>;
    fn user(&self, user: &str) -> Result<Option<Account>, String>;
    fn add_user(&self, user: &str, home: &Path) -> Result<(), String>;
    fn lock_password(&self, user: &str) -> Result<(), String>;
    fn add_to_group(&self, user: &str, group: &str) -> Result<(), String>;
    fn lingering(&self, user: &str) -> Result<bool, String>;
    fn set_lingering(&self, user: &str, on: bool) -> Result<(), String>;
    /// Whether `user` is listed in `file`; `None` when the file does not exist.
    fn denied(&self, file: &Path, user: &str) -> Result<Option<bool>, String>;
    fn deny(&self, file: &Path, user: &str) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    AddGroup,
    AddUser { builder: bool },
    Lock { builder: bool },
    Join,
    Linger { on: bool },
    Deny { file: &'static str },
}

struct Planned {
    change: Change,
    /// Changes something that already exists: asked about (R1).
    ask: bool,
}

fn werr(e: std::io::Error) -> String {
    format!("Cannot write to the terminal: {e}.")
}

/// The checks both before and after the accounts are made: the builds kept apart across the
/// configs (choice 8, #85; by user id and group too when `users` is given), each home is the
/// declared one, no group is shared, and the build user is not in the drivers group. `Err` is
/// the reason alone.
fn check_pair(
    cfg: &BuildConfig,
    others: &[BuildConfig],
    users: Option<&dyn Users>,
    builder: &Option<Account>,
    driver: &Option<Account>,
) -> Result<(), String> {
    crate::config::check_builds_apart(cfg, others, users)?;
    let (bu, du) = (cfg.build_user.as_str(), cfg.driver_user.as_str());
    for (role, user, declared, found) in [
        ("build", bu, &cfg.build_home, builder),
        ("driver", du, &cfg.driver_home, driver),
    ] {
        if let Some(a) = found
            && a.home != *declared
        {
            return Err(format!(
                "the {role} account {user}'s home is {}, but the config declares {}. Moving a \
                 home is the admin's: correct one of them, then run this again",
                a.home.display(),
                declared.display()
            ));
        }
    }
    if let (Some(b), Some(d)) = (builder, driver)
        && let Some(g) = b.groups.iter().find(|g| d.groups.contains(g))
    {
        return Err(format!(
            "{bu} and {du} share the group {g}: the build user must share no group with the \
             driver user. The admin must remove one of them from it (sudo gpasswd -d <user> \
             {g}), then run this again"
        ));
    }
    if let Some(b) = builder
        && b.groups.iter().any(|g| g == DRIVERS_GROUP)
    {
        return Err(format!(
            "{bu} is in {DRIVERS_GROUP}, which is for the driver user only. The admin removes it \
             (sudo gpasswd -d {bu} {DRIVERS_GROUP}), then runs this again"
        ));
    }
    Ok(())
}

/// `init accounts <build>` on the loaded config, with every other build's config (`others`,
/// empty while one build per server holds) and the account database (`users`, for the user ids
/// and groups) for the builds kept apart ([`crate::config::check_builds_apart`]).
pub fn init_accounts(
    sys: &dyn AccountSystem,
    cfg: &BuildConfig,
    others: &[BuildConfig],
    users: Option<&dyn Users>,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let (bu, du) = (cfg.build_user.as_str(), cfg.driver_user.as_str());
    let group_exists = sys.group_exists(DRIVERS_GROUP)?;
    let builder = sys.user(bu)?;
    let driver = sys.user(du)?;
    check_pair(cfg, others, users, &builder, &driver)
        .map_err(|e| format!("{e}. Nothing was changed."))?;
    for (tool, file) in [("cron", CRON_ALLOW), ("at", AT_ALLOW)] {
        if sys.denied(Path::new(file), bu)? == Some(true) {
            return Err(format!(
                "{file} lists {bu}, and an allow file lets the build user use {tool}: remove the \
                 line `{bu}` from {file} (init never edits an allow file), then run this again. \
                 Nothing was changed."
            ));
        }
    }

    let mut plan: Vec<Planned> = Vec::new();
    let mut push = |change: Change, ask: bool| plan.push(Planned { change, ask });
    if !group_exists {
        push(Change::AddGroup, false);
    }
    if builder.is_none() {
        push(Change::AddUser { builder: true }, false);
    }
    if driver.is_none() {
        push(Change::AddUser { builder: false }, false);
    }
    for (is_builder, found) in [(true, &builder), (false, &driver)] {
        match found {
            None => push(
                Change::Lock {
                    builder: is_builder,
                },
                false,
            ),
            Some(a) if !a.password_locked => push(
                Change::Lock {
                    builder: is_builder,
                },
                true,
            ),
            Some(_) => {}
        }
    }
    match &driver {
        None => push(Change::Join, false),
        Some(d) if !d.groups.iter().any(|g| g == DRIVERS_GROUP) => push(Change::Join, true),
        Some(_) => {}
    }
    match &driver {
        None => push(Change::Linger { on: true }, false),
        Some(_) if !sys.lingering(du)? => push(Change::Linger { on: true }, true),
        Some(_) => {}
    }
    if builder.is_some() && sys.lingering(bu)? {
        push(Change::Linger { on: false }, true);
    }
    // cron: with neither file, everyone may use it, so the deny file is made. at: with neither
    // file, only root may, so none is made (it would open at to everyone else). An allow file
    // that exists without the build user needs nothing for that tool (listed: stopped above).
    for (file, allow, make) in [(CRON_DENY, CRON_ALLOW, true), (AT_DENY, AT_ALLOW, false)] {
        if sys.denied(Path::new(allow), bu)? == Some(false) {
            continue;
        }
        match sys.denied(Path::new(file), bu)? {
            Some(true) => {}
            // R1: a deny file that exists is the admin's; adding to it asks, whoever it is for.
            Some(false) => push(Change::Deny { file }, true),
            None if make => push(Change::Deny { file }, false),
            None => {}
        }
    }

    if plan.is_empty() {
        writeln!(
            out,
            "The accounts are as the config declares: nothing to change."
        )
        .map_err(werr)?;
        return Ok(());
    }

    let describe = |c: &Change| -> String {
        match c {
            Change::AddGroup => format!("make the group {DRIVERS_GROUP}"),
            Change::AddUser { builder: true } => {
                format!("make the account {bu} (home {})", cfg.build_home.display())
            }
            Change::AddUser { builder: false } => {
                format!("make the account {du} (home {})", cfg.driver_home.display())
            }
            Change::Lock { builder: true } => format!("lock {bu}'s password"),
            Change::Lock { builder: false } => format!("lock {du}'s password"),
            Change::Join => format!("add {du} to {DRIVERS_GROUP}"),
            Change::Linger { on: true } => format!("turn {du}'s lingering on"),
            Change::Linger { on: false } => format!("turn {bu}'s lingering off"),
            Change::Deny { file } => format!("deny {bu} in {file}"),
        }
    };
    let asked: Vec<String> = plan
        .iter()
        .filter(|p| p.ask)
        .map(|p| describe(&p.change))
        .collect();
    if !asked.is_empty() {
        match confirm {
            Confirm::NoTerminal => {
                return Err(format!(
                    "this would change what already exists ({}), and there is no terminal to \
                     ask at: run it at a terminal. Nothing was changed.",
                    asked.join("; ")
                ));
            }
            Confirm::Ask(input) => {
                writeln!(out, "These change what already exists:").map_err(werr)?;
                for a in &asked {
                    writeln!(out, "  - {a}").map_err(werr)?;
                }
                write!(out, "Make them, and the rest of the changes? [y/N] ").map_err(werr)?;
                out.flush().map_err(werr)?;
                let mut line = String::new();
                let n = input
                    .read_line(&mut line)
                    .map_err(|e| format!("Cannot read the answer: {e}."))?;
                if n == 0 {
                    writeln!(out).map_err(werr)?;
                }
                let yes = n > 0 && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes");
                if !yes {
                    return Err("nothing was changed".to_string());
                }
            }
        }
    }

    let mut done: Vec<String> = Vec::new();
    // Each step is reported as it succeeds, so a failure shows what was already done.
    let fail = |done: &[String], e: String| -> String {
        if done.is_empty() {
            e
        } else {
            format!(
                "{e} Already done: {}. The rest was not done; run this again after fixing it.",
                done.join("; ")
            )
        }
    };
    for (i, p) in plan.iter().enumerate() {
        let said = match &p.change {
            Change::AddGroup => sys
                .add_group(DRIVERS_GROUP)
                .map(|()| format!("made the group {DRIVERS_GROUP}")),
            Change::AddUser { builder: true } => sys
                .add_user(bu, &cfg.build_home)
                .map(|()| format!("made the account {bu}")),
            Change::AddUser { builder: false } => sys
                .add_user(du, &cfg.driver_home)
                .map(|()| format!("made the account {du}")),
            Change::Lock { builder } => {
                let u = if *builder { bu } else { du };
                sys.lock_password(u)
                    .map(|()| format!("locked {u}'s password"))
            }
            Change::Join => sys
                .add_to_group(du, DRIVERS_GROUP)
                .map(|()| format!("added {du} to {DRIVERS_GROUP}")),
            Change::Linger { on } => {
                let u = if *on { du } else { bu };
                sys.set_lingering(u, *on)
                    .map(|()| format!("{u}'s lingering {}", if *on { "on" } else { "off" }))
            }
            Change::Deny { file } => sys
                .deny(Path::new(file), bu)
                .map(|()| format!("denied {bu} in {file}")),
        };
        let said = said.map_err(|e| fail(&done, e))?;
        writeln!(out, "Did: {said}.").map_err(werr)?;
        done.push(said);
        let made = matches!(p.change, Change::AddUser { .. });
        let next_made = matches!(
            plan.get(i + 1).map(|n| &n.change),
            Some(Change::AddUser { .. })
        );
        if made && !next_made {
            // Read both accounts as the system made them, and check them again.
            let (b2, d2) = (sys.user(bu), sys.user(du));
            let (b2, d2) = (
                b2.map_err(|e| fail(&done, e))?,
                d2.map_err(|e| fail(&done, e))?,
            );
            check_pair(cfg, others, users, &b2, &d2)
                .map_err(|e| fail(&done, format!("After making the accounts: {e}.")))?;
        }
    }
    // A driver user that already existed is in the group only in what it starts from now on:
    // a lingering user manager keeps the groups it started with (reference/debian-notes.md).
    if driver.is_some() && plan.iter().any(|p| p.change == Change::Join) {
        writeln!(
            out,
            "Note: {du}'s running processes, its user manager included, are not in \
             {DRIVERS_GROUP} until they start again. Before {du} runs a build, log {du} out of \
             every session and in again, or run: sudo systemctl restart user@$(id -u {du}).service"
        )
        .map_err(werr)?;
    }
    writeln!(
        out,
        "Did not change: the admin's account, sudo, SSH, the checkouts, the credentials; no user \
         was removed from a group. Next: sudo factoryctl doctor {} checks the accounts.",
        cfg.name
    )
    .map_err(werr)?;
    Ok(())
}

/// The real system: `useradd`, `usermod`, `loginctl` and the files under `/etc`.
pub struct SystemAccounts;

fn run(program: &str, args: &[&str]) -> Result<(), String> {
    let o = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .output()
        .map_err(|e| format!("Cannot run {program}: {e}."))?;
    if o.status.success() {
        return Ok(());
    }
    Err(format!(
        "{program} {} failed ({}): {}",
        args.join(" "),
        o.status,
        String::from_utf8_lossy(&o.stderr).trim()
    ))
}

fn read_etc(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("Cannot read {path}: {e}."))
}

impl AccountSystem for SystemAccounts {
    fn group_exists(&self, group: &str) -> Result<bool, String> {
        Ok(read_etc("/etc/group")?
            .lines()
            .any(|l| l.split(':').next() == Some(group)))
    }

    fn add_group(&self, group: &str) -> Result<(), String> {
        run("/usr/sbin/addgroup", &["--system", group])
    }

    fn user(&self, user: &str) -> Result<Option<Account>, String> {
        let passwd = read_etc("/etc/passwd")?;
        let Some(line) = passwd.lines().find(|l| l.split(':').next() == Some(user)) else {
            return Ok(None);
        };
        let f: Vec<&str> = line.split(':').collect();
        let (Some(gid), Some(home)) = (f.get(3), f.get(5)) else {
            return Err(format!("/etc/passwd has a malformed line for {user}."));
        };
        let group_file = read_etc("/etc/group")?;
        let mut groups = Vec::new();
        for l in group_file.lines() {
            let g: Vec<&str> = l.split(':').collect();
            let (Some(name), Some(g_gid)) = (g.first(), g.get(2)) else {
                continue;
            };
            let member = g.get(3).is_some_and(|m| m.split(',').any(|x| x == user));
            if member || g_gid == gid {
                groups.push(name.to_string());
            }
        }
        let shadow = read_etc("/etc/shadow")?;
        let Some(sl) = shadow.lines().find(|l| l.split(':').next() == Some(user)) else {
            return Err(format!("/etc/shadow has no line for {user}."));
        };
        let pw = sl.split(':').nth(1).unwrap_or("");
        Ok(Some(Account {
            home: PathBuf::from(home),
            password_locked: pw.starts_with('!') || pw.starts_with('*'),
            groups,
        }))
    }

    fn add_user(&self, user: &str, home: &Path) -> Result<(), String> {
        // useradd, not adduser: adduser 3.x also puts a new regular user in the group `users`
        // (reference/debian-notes.md), and two accounts there would share a group.
        let home = home.display().to_string();
        run(
            "/usr/sbin/useradd",
            &[
                "--create-home",
                "--home-dir",
                &home,
                "--shell",
                "/bin/bash",
                "--user-group",
                user,
            ],
        )
    }

    fn lock_password(&self, user: &str) -> Result<(), String> {
        run("/usr/sbin/usermod", &["-p", "!*", user])
    }

    fn add_to_group(&self, user: &str, group: &str) -> Result<(), String> {
        run("/usr/sbin/usermod", &["-aG", group, user])
    }

    fn lingering(&self, user: &str) -> Result<bool, String> {
        let p = format!("/var/lib/systemd/linger/{user}");
        match fs::symlink_metadata(&p) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("Cannot read {p}: {e}.")),
        }
    }

    fn set_lingering(&self, user: &str, on: bool) -> Result<(), String> {
        let verb = if on {
            "enable-linger"
        } else {
            "disable-linger"
        };
        run("/usr/bin/loginctl", &[verb, user])
    }

    fn denied(&self, file: &Path, user: &str) -> Result<Option<bool>, String> {
        match fs::read_to_string(file) {
            Ok(t) => Ok(Some(t.lines().any(|l| l.trim() == user))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("Cannot read {}: {e}.", file.display())),
        }
    }

    fn deny(&self, file: &Path, user: &str) -> Result<(), String> {
        let shown = file.display().to_string();
        let (mut text, mode, owner) = match fs::symlink_metadata(file) {
            Ok(m) => {
                if !m.is_file() {
                    return Err(format!(
                        "{shown} is not a plain file: init never writes through a link. Fix it, \
                         then run this again."
                    ));
                }
                let t =
                    fs::read_to_string(file).map_err(|e| format!("Cannot read {shown}: {e}."))?;
                (t, m.permissions().mode() & 0o7777, Some((m.uid(), m.gid())))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), 0o644, None),
            Err(e) => return Err(format!("Cannot read {shown}: {e}.")),
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(user);
        text.push('\n');
        let folder = file.parent().unwrap_or(Path::new("/"));
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tmp = folder.join(format!(".{name}.tmp.{}", std::process::id()));
        let result = (|| {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(nix::libc::O_NOFOLLOW)
                .open(&tmp)
                .map_err(|e| format!("Cannot make {}: {e}.", tmp.display()))?;
            f.write_all(text.as_bytes())
                .map_err(|e| format!("Cannot write {}: {e}.", tmp.display()))?;
            if let Some((u, g)) = owner {
                nix::unistd::fchown(
                    &f,
                    Some(nix::unistd::Uid::from_raw(u)),
                    Some(nix::unistd::Gid::from_raw(g)),
                )
                .map_err(|e| format!("Cannot set the owner of {}: {e}.", tmp.display()))?;
            }
            f.set_permissions(fs::Permissions::from_mode(mode))
                .map_err(|e| format!("Cannot set the mode of {}: {e}.", tmp.display()))?;
            f.sync_all()
                .map_err(|e| format!("Cannot sync {}: {e}.", tmp.display()))?;
            fs::rename(&tmp, file).map_err(|e| format!("Cannot replace {shown}: {e}."))?;
            fs::File::open(folder)
                .and_then(|d| d.sync_all())
                .map_err(|e| format!("Cannot sync {}: {e}.", folder.display()))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }
}

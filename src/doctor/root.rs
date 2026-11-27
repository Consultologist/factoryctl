//! The root half's rows: what only root can read or run. The users' passwords and sudo rights,
//! cloud-init's sudo rule, sshd's settings, the credential files, the Claude Code token's age,
//! the signing key's expiry, cron and `at`, and the build user's real home against the
//! template. Nothing is followed; no credential's content reaches a line; every read is bounded.

use super::probe::{self, MAX_SYSTEM_FILE, file_meta_ok, read_root_file};
use super::report::Report;
use super::sys::Sys;
use crate::config::{BuildConfig, CREDENTIALS_MODE, DRIVERS_GROUP, valid_credential_id};
use crate::fingerprint::{
    MAX_FILE, collect_tree_in, content_hash, normalised, open_canonical_dir, open_dir, sha256_hex,
};
use crate::units::credential_file;
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, openat};
use nix::sys::stat::{Mode, SFlag, fstat, fstatat};
use std::fs;
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The root half's rows, in the order they are written: the driver half run directly names
/// them in its reminder line.
pub const ROOT_ROWS: &[&str] = &[
    "passwords",
    "sudo",
    "cloud-init sudo rule",
    "ssh",
    "credential files",
    "claude token age",
    "signing key",
    "cron and at",
    "real home",
];

/// A Claude Code token (`claude setup-token`) is valid for about a year (*to verify*): warn
/// when the file holding it was written longer ago than this (ruling R8).
pub const TOKEN_WARN_DAYS: i64 = 330;
/// Warn when the signing key expires within this many days.
pub const KEY_WARN_DAYS: i64 = 30;
/// The most `/etc/shadow` may hold.
const MAX_SHADOW: u64 = 4 * 1024 * 1024;
const SHADOW: &str = "/etc/shadow";
const SUDO: &str = "/usr/bin/sudo";
const CLOUD_INIT_RULE: &str = "/etc/sudoers.d/90-cloud-init-users";
const SSHD: &str = "/usr/sbin/sshd";
const AUTH_METHODS: &str = "publickey,keyboard-interactive";
const KEYS_FILE: &str = "/etc/ssh/authorized_keys/%u";
const KEYS_DIR: &str = "/etc/ssh/authorized_keys";
const GPG: &str = "/usr/bin/gpg";
const CRONTAB: &str = "/usr/bin/crontab";
const AT: &str = "/usr/bin/at";
/// The items of the real home compared with the template (ruling R3).
const HOME_ITEMS: &[&str] = &[
    ".claude.json",
    ".gitconfig",
    ".claude",
    ".config/git",
    ".config/gh",
    ".ssh/config",
];

pub fn root_rows(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let users = [cfg.driver_user.as_str(), cfg.build_user.as_str()];
    passwords(sys, &users, r);
    sudo(sys, &users, r);
    cloud_init_rule(sys, r);
    ssh(sys, &users, r);
    credential_files(sys, cfg, r);
    // A credential is looked at (its age, or by gpg) only when nobody but root can have put it
    // there: the folder, its parent and the file itself as `credential files` wants them.
    for (name, file, row) in [
        (
            "claude token age",
            "claude-token",
            token_age as fn(&Sys, &BuildConfig, &mut Report),
        ),
        ("signing key", "signing-key", signing_key),
    ] {
        if credential_clean(sys, cfg, file) {
            row(sys, cfg, r);
        } else {
            r.warn(name, "not checked (see credential files)");
        }
    }
    cron_and_at(sys, &cfg.build_user, r);
    real_home(sys, cfg, r);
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

/// Writes `problems` as `✗` lines, or `✓ <name>: <detail>` when there are none.
fn fail_or_pass(r: &mut Report, name: &str, problems: Vec<String>, detail: &str) {
    if problems.is_empty() {
        r.pass(name, detail);
    }
    for p in problems {
        r.fail(name, &p);
    }
}

fn passwords(sys: &Sys, users: &[&str], r: &mut Report) {
    let (text, m) = match probe::read_root_file_meta(sys, SHADOW, MAX_SHADOW) {
        Ok(Some(found)) => found,
        Ok(None) => {
            r.fail(
                "passwords",
                &format!(
                    "{SHADOW} does not exist, so whether the users have passwords cannot be told."
                ),
            );
            return;
        }
        Err(e) => {
            r.fail("passwords", &e);
            return;
        }
    };
    if m.mode() & 0o7777 & !0o640 != 0 {
        r.fail(
            "passwords",
            &format!(
                "{SHADOW} has mode {:04o}; it must be 0640 or tighter, since it holds the \
                 password hashes. Run: sudo chmod 640 {SHADOW}",
                m.mode() & 0o7777
            ),
        );
        return;
    }
    let mut problems = Vec::new();
    for u in users {
        // Only the second field is looked at, and never printed.
        let field = text
            .lines()
            .map(|l| l.split(':'))
            .find_map(|mut f| (f.next() == Some(*u)).then(|| f.next().unwrap_or("")));
        match field {
            None => problems.push(format!(
                "{u} has no entry in {SHADOW}, so whether it has a password cannot be told. \
                 Create the account with adduser --disabled-password, then run: sudo passwd -l {u}"
            )),
            Some(f) if f.starts_with('!') || f.starts_with('*') => {}
            Some("") => problems.push(format!(
                "{u} has an empty password field, so it may log in with no password. Lock it: \
                 sudo passwd -l {u}"
            )),
            Some(_) => problems.push(format!(
                "{u} has a password that can be used (its {SHADOW} entry is not locked). Lock \
                 it: sudo passwd -l {u}"
            )),
        }
    }
    fail_or_pass(
        r,
        "passwords",
        problems,
        &format!("{} locked", users.join(", ")),
    );
}

fn sudo(sys: &Sys, users: &[&str], r: &mut Report) {
    // Every program is verified before it runs as root (probe::verified).
    if let Err(why) = probe::verified(sys, SUDO) {
        return r.fail("sudo", &probe::not_run(SUDO, &why));
    }
    let mut problems = Vec::new();
    for u in users {
        let ran = match sys.runner.run(&[SUDO, "-n", "-l", "-U", u]) {
            Ok(ran) => ran,
            Err(e) => {
                problems.push(format!("cannot tell whether {u} can use sudo: {e}"));
                continue;
            }
        };
        let text = format!("{}\n{}", ran.stdout, ran.stderr);
        if matches!(ran.code, Some(0 | 1)) && text.contains("is not allowed to run sudo") {
            continue;
        }
        if text.contains("may run the following commands") {
            problems.push(format!(
                "{u} may use sudo (sudo -l -U {u} lists commands it may run). Take it out of \
                 the sudo and admin groups (sudo deluser {u} sudo) and remove its rules from \
                 /etc/sudoers and /etc/sudoers.d."
            ));
            continue;
        }
        let first = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| match ran.code {
                Some(c) => format!("it exited {c} and printed nothing"),
                None => "it was killed and printed nothing".to_string(),
            });
        problems.push(format!("cannot tell whether {u} can use sudo: {first}"));
    }
    fail_or_pass(
        r,
        "sudo",
        problems,
        &format!("{} cannot use sudo", users.join(", ")),
    );
}

fn cloud_init_rule(sys: &Sys, r: &mut Report) {
    match lstat(&sys.at(CLOUD_INIT_RULE)) {
        Ok(None) => r.pass("cloud-init sudo rule", ""),
        Ok(Some(_)) => r.warn(
            "cloud-init sudo rule",
            &format!(
                "{CLOUD_INIT_RULE} exists: cloud-init writes it to give its default user sudo \
                 with no password. Check no account of the build is in it, then remove it: sudo \
                 rm {CLOUD_INIT_RULE}"
            ),
        ),
        Err(e) => r.fail("cloud-init sudo rule", &cannot(CLOUD_INIT_RULE, &e)),
    }
}

/// The lines of `sshd -T`'s output whose keyword is `key`, each without it.
fn sshd_values<'a>(out: &'a str, key: &str) -> Vec<&'a str> {
    out.lines()
        .filter_map(|l| {
            let (k, v) = l.trim().split_once(' ')?;
            (k.eq_ignore_ascii_case(key)).then(|| v.trim())
        })
        .collect()
}

/// Whether the `AllowUsers` user pattern `pat` (`*` and `?` wildcards) matches `user`.
fn glob(pat: &[u8], s: &[u8]) -> bool {
    match (pat.first(), s.first()) {
        (None, None) => true,
        (Some(b'*'), _) => glob(&pat[1..], s) || (!s.is_empty() && glob(pat, &s[1..])),
        (Some(b'?'), Some(_)) => glob(&pat[1..], &s[1..]),
        (Some(p), Some(c)) if p == c => glob(&pat[1..], &s[1..]),
        _ => false,
    }
}

/// The output of `argv` through the runner when it exits 0; else why not.
fn sshd_output(sys: &Sys, argv: &[&str]) -> Result<String, String> {
    let shown = argv.join(" ");
    let ran = sys.runner.run(argv)?;
    if ran.code == Some(0) {
        return Ok(ran.stdout);
    }
    let why = ran.stderr.lines().next().unwrap_or("").trim().to_string();
    Err(match ran.code {
        Some(c) => format!("{shown} exited {c}: {why}"),
        None => format!("{shown} was killed: {why}"),
    })
}

fn ssh(sys: &Sys, users: &[&str], r: &mut Report) {
    match lstat(&sys.at(SSHD)) {
        Ok(None) => {
            r.warn("ssh", "sshd is not installed");
            return;
        }
        Ok(Some(_)) => {}
        Err(e) => {
            r.fail("ssh", &cannot(SSHD, &e));
            return;
        }
    }
    // The row's level stays a warning; sshd is not run.
    if let Err(why) = probe::verified(sys, SSHD) {
        return r.warn("ssh", &probe::not_run(SSHD, &why));
    }
    let mut warnings = Vec::new();
    match sshd_output(sys, &[SSHD, "-T"]) {
        Err(e) => warnings.push(format!(
            "{e}, so sshd's settings cannot be told. Check them: sudo sshd -t"
        )),
        Ok(out) => {
            if !sshd_values(&out, "authenticationmethods").contains(&AUTH_METHODS) {
                warnings.push(format!(
                    "sshd does not require both a key and a one-time code \
                     (authenticationmethods {AUTH_METHODS}). Set AuthenticationMethods \
                     {AUTH_METHODS} in /etc/ssh/sshd_config."
                ));
            }
            let allowed: Vec<&str> = sshd_values(&out, "allowusers")
                .into_iter()
                .flat_map(str::split_whitespace)
                .collect();
            for u in users {
                let local = format!(
                    "AllowUsers may name {u} only as {u}@127.0.0.1 or {u}@localhost, so it logs \
                     in only through the tunnel. Correct AllowUsers in /etc/ssh/sshd_config."
                );
                if allowed.is_empty() {
                    warnings.push(format!(
                        "sshd has no AllowUsers, so {u} may log in from any host. {local}"
                    ));
                    continue;
                }
                for entry in &allowed {
                    let (name, host) = match entry.split_once('@') {
                        Some((n, h)) => (n, Some(h)),
                        None => (*entry, None),
                    };
                    if !glob(name.as_bytes(), u.as_bytes()) {
                        continue;
                    }
                    if !matches!(host, Some("127.0.0.1" | "localhost")) {
                        warnings.push(format!(
                            "sshd's allowusers {entry} lets {u} log in from other hosts. {local}"
                        ));
                    }
                }
            }
        }
    }
    for u in users {
        let spec = format!("user={u},addr=127.0.0.1,host=localhost");
        match sshd_output(sys, &[SSHD, "-T", "-C", &spec]) {
            Err(e) => warnings.push(format!(
                "{e}, so where sshd reads {u}'s keys cannot be told. Check: sudo sshd -t"
            )),
            Ok(out) => {
                if !sshd_values(&out, "authorizedkeysfile").contains(&KEYS_FILE) {
                    warnings.push(format!(
                        "sshd reads {u}'s keys from elsewhere than {KEYS_FILE}, where {u} could \
                         add its own. Set AuthorizedKeysFile {KEYS_FILE} in \
                         /etc/ssh/sshd_config."
                    ));
                }
            }
        }
        let shown = format!("{KEYS_DIR}/{u}");
        match lstat(&sys.at(&shown)) {
            Ok(None) => {}
            Err(e) => warnings.push(cannot(&shown, &e)),
            Ok(Some(m)) if m.file_type().is_symlink() => warnings.push(format!(
                "{shown} is a link, which is never followed. Replace it with a root-owned file."
            )),
            Ok(Some(m)) if !m.is_file() => warnings.push(format!(
                "{shown} is not a regular file. Replace it with a root-owned file."
            )),
            Ok(Some(m)) => {
                if let Err(e) = file_meta_ok(sys, &shown, &m) {
                    warnings.push(e);
                }
            }
        }
    }
    if warnings.is_empty() {
        r.pass("ssh", "");
    }
    for w in warnings {
        r.warn("ssh", &w);
    }
}

/// What is wrong with the credential at `shown` (lstat `m`): it must be a regular file, not a
/// link, root's, mode 0600, not empty. Its content is never read.
fn credential_problem(sys: &Sys, shown: &str, m: Option<&fs::Metadata>) -> Option<String> {
    let Some(m) = m else {
        return Some(format!(
            "{shown} does not exist, so a session cannot load it. Write it: sudo install -m 0600 \
             -o root -g root /dev/stdin {shown}"
        ));
    };
    if m.file_type().is_symlink() {
        return Some(format!(
            "{shown} is a link, which is never followed. Replace it with a root-owned file \
             (mode 0600)."
        ));
    }
    if !m.is_file() {
        return Some(format!(
            "{shown} is not a regular file. Replace it with a root-owned file (mode 0600)."
        ));
    }
    if m.uid() != sys.owner {
        return Some(format!(
            "{shown} is owned by user id {}, not root. Run: sudo chown root:root {shown}",
            m.uid()
        ));
    }
    if m.mode() & 0o7777 != 0o600 {
        return Some(format!(
            "{shown} has mode {:04o}; it must be 0600, so only root reads it. Run: sudo chmod \
             600 {shown}",
            m.mode() & 0o7777
        ));
    }
    if m.len() == 0 {
        return Some(format!("{shown} is empty. Write the credential into it."));
    }
    None
}

/// A credentials folder's mode and group (D10): exactly `0710` (`CREDENTIALS_MODE`), group
/// `factoryctl-drivers`, so the driver user opens a file by name and never lists the folder.
fn mode_group_problem(
    sys: &Sys,
    build: &str,
    shown: &str,
    m: &fs::Metadata,
    why: &str,
) -> Option<String> {
    if m.mode() & 0o7777 != CREDENTIALS_MODE {
        return Some(format!(
            "{shown} has mode {:04o}; it must be 0710 ({why}). Run: sudo factoryctl init \
             credentials {build}, or sudo chmod 710 {shown}",
            m.mode() & 0o7777
        ));
    }
    match sys.users.group_gid(DRIVERS_GROUP) {
        None => Some(format!(
            "the group {DRIVERS_GROUP} does not exist, so {shown}'s group cannot be checked. Run: \
             sudo factoryctl init accounts {build}"
        )),
        Some(gid) if gid != m.gid() => {
            let g = sys
                .users
                .group_name(m.gid())
                .unwrap_or_else(|| m.gid().to_string());
            Some(format!(
                "{shown} has the group {g}; it must be {DRIVERS_GROUP}, so the driver user can \
                 open a credential by name. Run: sudo chgrp {DRIVERS_GROUP} {shown}"
            ))
        }
        Some(_) => None,
    }
}

/// What is wrong with the build's credentials folder `shown` itself: it must be a folder, not a
/// link, root's, mode exactly 0710, group `factoryctl-drivers` (D10). `Some` means its files are
/// not checked through it.
fn credentials_dir_problem(sys: &Sys, build: &str, shown: &str) -> Option<String> {
    match lstat(&sys.at(shown)) {
        Err(e) => Some(cannot(shown, &e)),
        Ok(None) => Some(format!(
            "{shown} does not exist, so a session cannot load its credentials. Make it: sudo \
             factoryctl init credentials {build}"
        )),
        Ok(Some(m)) if m.file_type().is_symlink() => Some(format!(
            "{shown} is a link, which is never followed; no credential file was checked through \
             it. Replace it with a root-owned folder (mode 0710, group {DRIVERS_GROUP})."
        )),
        Ok(Some(m)) if !m.is_dir() => Some(format!(
            "{shown} is not a folder. Replace it with a root-owned folder (mode 0710, group \
             {DRIVERS_GROUP})."
        )),
        Ok(Some(m)) if m.uid() != sys.owner => Some(format!(
            "{shown} is owned by user id {}, not root. Run: sudo chown root:root {shown}",
            m.uid()
        )),
        Ok(Some(m)) => mode_group_problem(sys, build, shown, &m, "so only root lists it"),
    }
}

/// What is wrong with the folder `shown` holding the builds' credentials folders: not a link,
/// root's, mode exactly 0710, group `factoryctl-drivers` (a folder others can list or write lets
/// whoever can put another folder in the build's place, or learn its name).
fn credentials_parent_problem(sys: &Sys, build: &str, shown: &str) -> Option<String> {
    match lstat(&sys.at(shown)) {
        Err(e) => Some(cannot(shown, &e)),
        // The build's folder is then named missing.
        Ok(None) => None,
        Ok(Some(m)) if m.file_type().is_symlink() => Some(format!(
            "{shown} is a link, which is never followed. Replace it with a root-owned folder \
             (mode 0710, group {DRIVERS_GROUP})."
        )),
        Ok(Some(m)) if !m.is_dir() => Some(format!(
            "{shown} is not a folder. Replace it with a root-owned folder (mode 0710, group \
             {DRIVERS_GROUP})."
        )),
        Ok(Some(m)) if m.uid() != sys.owner => Some(format!(
            "{shown} is owned by user id {}, not root, so its owner could replace the build's \
             credentials. Run: sudo chown root:root {shown}",
            m.uid()
        )),
        Ok(Some(m)) => mode_group_problem(
            sys,
            build,
            shown,
            &m,
            "so only root can list or replace the builds' credentials",
        ),
    }
}

/// Whether the credential `file` in the build's credentials folder is root's alone: the folder's
/// parent, the folder and the file each pass the `credential files` row's checks.
fn credential_clean(sys: &Sys, cfg: &BuildConfig, file: &str) -> bool {
    let dir = cfg.credentials_dir();
    let parent_ok = dir
        .parent()
        .is_none_or(|p| credentials_parent_problem(sys, &cfg.name, &p.to_string_lossy()).is_none());
    let dir_text = dir.to_string_lossy().into_owned();
    if !parent_ok || credentials_dir_problem(sys, &cfg.name, &dir_text).is_some() {
        return false;
    }
    let shown = format!("{dir_text}/{file}");
    match lstat(&sys.at(&shown)) {
        Ok(m) => credential_problem(sys, &shown, m.as_ref()).is_none(),
        Err(_) => false,
    }
}

/// The names in the folder `real`, sorted; `Err` the sentence naming `shown`.
fn names_in(real: &Path, shown: &str) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(real).map_err(|e| cannot(shown, &e))? {
        let entry = entry.map_err(|e| cannot(shown, &e))?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

fn credential_files(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "credential files";
    let dir = cfg.credentials_dir().to_string_lossy().into_owned();
    // The folder and its parent first, whatever the unit says: the driver half may not see them
    // (a closed parent), so they are checked here. Through a link or a non-folder, no file is
    // checked.
    let mut problems: Vec<String> = cfg
        .credentials_dir()
        .parent()
        .and_then(|parent| credentials_parent_problem(sys, &cfg.name, &parent.to_string_lossy()))
        .into_iter()
        .collect();
    let fail_all = |r: &mut Report, problems: Vec<String>| {
        for p in problems {
            r.fail(NAME, &p);
        }
    };
    if let Some(p) = credentials_dir_problem(sys, &cfg.name, &dir) {
        problems.push(p);
        return fail_all(r, problems);
    }
    // The ids are the config's, never the installed unit's: the units row compares the unit
    // with what the config renders.
    let ids = cfg.home.credentials.clone();
    let unit = probe::service_unit(&cfg.name);
    let mut files = Vec::new();
    for id in ids {
        if !valid_credential_id(&id) {
            problems.push(format!(
                "the config lists the credential {id}, which is not one factoryctl writes. Correct \
                 [home] credentials in the build's config."
            ));
            continue;
        }
        let file = credential_file(&id);
        let shown = format!("{dir}/{file}");
        match lstat(&sys.at(&shown)) {
            Err(e) => problems.push(cannot(&shown, &e)),
            Ok(m) => problems.extend(credential_problem(sys, &shown, m.as_ref())),
        }
        files.push(file);
    }
    let mut extra = Vec::new();
    let has_ssh = files.iter().any(|f| f.starts_with("ssh/"));
    if has_ssh {
        let shown = format!("{dir}/ssh");
        let real = sys.at(&shown);
        let ok = match lstat(&real) {
            Err(e) => Some(cannot(&shown, &e)),
            Ok(None) => None, // each key under it is already named missing
            Ok(Some(m)) if m.file_type().is_symlink() => Some(format!(
                "{shown} is a link, which is never followed. Replace it with a root-owned \
                 folder (mode 0710, group {DRIVERS_GROUP})."
            )),
            Ok(Some(m)) if !m.is_dir() => Some(format!(
                "{shown} is not a folder. Replace it with a root-owned folder (mode 0710, group \
                 {DRIVERS_GROUP})."
            )),
            Ok(Some(m)) if m.uid() != sys.owner => Some(format!(
                "{shown} is owned by user id {}, not root. Run: sudo chown root:root {shown}",
                m.uid()
            )),
            Ok(Some(m)) => {
                let bad = mode_group_problem(sys, &cfg.name, &shown, &m, "so only root lists it");
                if bad.is_none() {
                    match names_in(&real, &shown) {
                        Ok(names) => extra.extend(
                            names
                                .into_iter()
                                .map(|n| format!("ssh/{n}"))
                                .filter(|n| !files.contains(n)),
                        ),
                        Err(e) => problems.push(e),
                    }
                }
                bad
            }
        };
        problems.extend(ok);
    }
    // The folder was checked above: a folder of root's, mode 0710, not a link.
    match names_in(&sys.at(&dir), &dir) {
        Ok(names) => extra.extend(
            names
                .into_iter()
                .filter(|n| !(files.contains(n) || (has_ssh && n == "ssh"))),
        ),
        Err(e) => problems.push(e),
    }
    extra.sort();
    let extra_line = (!extra.is_empty()).then(|| {
        format!(
            "{dir} holds {}, which [home] credentials in the build's config does not list, so \
             {unit} does not load them. Remove them, or list them in the config.",
            extra.join(", ")
        )
    });
    if problems.is_empty() && extra_line.is_none() {
        r.pass(NAME, &files.join(", "));
    }
    for p in problems {
        r.fail(NAME, &p);
    }
    if let Some(w) = extra_line {
        r.warn(NAME, &w);
    }
}

fn token_age(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "claude token age";
    let shown = format!("{}/claude-token", cfg.credentials_dir().display());
    let m = match lstat(&sys.at(&shown)) {
        Err(e) => {
            r.fail(NAME, &cannot(&shown, &e));
            return;
        }
        Ok(Some(m)) if m.is_file() => m,
        // A missing file, a link or anything else: the credential files row says what is wrong.
        Ok(_) => {
            r.warn(
                NAME,
                &format!("{shown} is not a regular file, so its age cannot be told (see credential files)."),
            );
            return;
        }
    };
    let written = match time::OffsetDateTime::from_unix_timestamp(m.mtime()) {
        Ok(t) => t,
        Err(e) => {
            r.warn(
                NAME,
                &format!("{shown}'s modification time cannot be read ({e})."),
            );
            return;
        }
    };
    let days = (sys.now - written).whole_days();
    let date = written.date();
    if days >= TOKEN_WARN_DAYS {
        r.warn(
            NAME,
            &format!(
                "{shown} was written on {date}, {days} days ago, and a Claude Code token lasts \
                 about a year: renew it with claude setup-token, and write the new one to {shown}."
            ),
        );
    } else {
        r.pass(NAME, &format!("written {date}, {days} days ago"));
    }
}

/// Where gpg's temporary home is made: `/root` when it is a folder (not a link) of root's that
/// group and others cannot write, else `/tmp`. Never `TMPDIR`: a folder the environment names
/// could be one the build user can write, and swap before gpg reads its config from it.
fn gpg_parent(sys: &Sys) -> PathBuf {
    let root_home = sys.at("/root");
    match fs::symlink_metadata(&root_home) {
        Ok(m) if m.is_dir() && m.uid() == sys.owner && m.mode() & 0o022 == 0 => root_home,
        _ => sys.at("/tmp"),
    }
}

fn signing_key(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "signing key";
    let shown = format!("{}/signing-key", cfg.credentials_dir().display());
    let real = sys.at(&shown);
    // gpg opens the file by name: never give it a link or anything but a regular file.
    match lstat(&real) {
        Err(e) => return r.fail(NAME, &cannot(&shown, &e)),
        Ok(None) => {
            return r.fail(
                NAME,
                &format!(
                    "{shown} does not exist, so sessions cannot sign their commits. Write the \
                     signing key's export to it (factoryctl setup prints how)."
                ),
            );
        }
        Ok(Some(m)) if m.file_type().is_symlink() => {
            return r.fail(
                NAME,
                &format!(
                    "{shown} is a link, which is never followed. Replace it with a root-owned \
                     file (mode 0600)."
                ),
            );
        }
        Ok(Some(m)) if !m.is_file() => {
            return r.fail(
                NAME,
                &format!(
                    "{shown} is not a regular file. Replace it with a root-owned file (mode 0600)."
                ),
            );
        }
        Ok(Some(_)) => {}
    }
    if let Err(why) = probe::verified(sys, GPG) {
        return r.fail(NAME, &probe::not_run(GPG, &why));
    }
    let parent = gpg_parent(sys);
    let home = match tempfile::Builder::new()
        .prefix("factoryctl-doctor-gpg-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&parent)
    {
        Ok(d) => d,
        Err(e) => {
            return r.fail(
                NAME,
                &format!(
                    "a temporary folder for gpg cannot be made in {} ({e}). Check it is a folder \
                     root can write.",
                    parent.display()
                ),
            );
        }
    };
    let home_text = home.path().to_string_lossy().into_owned();
    let key_text = real.to_string_lossy().into_owned();
    let ran = sys.runner.run(&[
        GPG,
        "--batch",
        "--no-tty",
        "--no-autostart",
        "--homedir",
        &home_text,
        "--with-colons",
        "--show-keys",
        &key_text,
    ]);
    let home_path: PathBuf = home.path().to_path_buf();
    if let Err(e) = home.close() {
        r.fail(
            NAME,
            &format!(
                "the temporary folder {} could not be removed ({e}). Remove it: sudo rm -r {}",
                home_path.display(),
                home_path.display()
            ),
        );
    }
    let ran = match ran {
        Ok(ran) => ran,
        Err(e) => {
            return r.fail(
                NAME,
                &format!(
                    "{e}, so the signing key's expiry cannot be read. Install gnupg at {GPG}."
                ),
            );
        }
    };
    if ran.code != Some(0) {
        let why = ran.stderr.lines().next().unwrap_or("").trim();
        return r.fail(
            NAME,
            &format!(
                "gpg cannot read {shown} ({}: {why}). Write the signing key's export to it \
                 (gpg --export-secret-keys --armor <key id>).",
                ran.code
                    .map_or("killed".to_string(), |c| format!("exited {c}"))
            ),
        );
    }
    // Every key of the listing: the primary (`pub`, or `sec` for the secret key export a session
    // imports) and its subkeys (`sub`, or `ssb`), each with its validity, expiry and what it can
    // do (gpg 2.4.7 on the laptop and 2.4.8 in the container). A `rev` record revokes the key
    // before it.
    let mut keys: Vec<GpgKey> = Vec::new();
    for l in ran.stdout.lines() {
        let f: Vec<&str> = l.split(':').collect();
        match f.first().copied() {
            Some("pub" | "sec") => keys.push(GpgKey::from_fields(&f)),
            Some("sub" | "ssb") if !keys.is_empty() => keys.push(GpgKey::from_fields(&f)),
            Some("rev") => {
                if let Some(k) = keys.last_mut() {
                    k.revoked = true;
                }
            }
            _ => {}
        }
    }
    let Some(primary) = keys.first() else {
        return r.fail(
            NAME,
            &format!(
                "gpg lists no key in {shown}. Write the signing key's export to it (gpg \
                 --export-secret-keys --armor <key id>)."
            ),
        );
    };
    let renew = format!(
        "Make a new signing key (or a new signing subkey), and write its export to {shown}."
    );
    if primary.revoked {
        return r.fail(
            NAME,
            &format!("the signing key is revoked, so sessions cannot sign. {renew}"),
        );
    }
    let extend = format!(
        "Extend it (gpg --quick-set-expire <fingerprint> <time>) and write the new export to \
         {shown}."
    );
    let time_of = |k: &GpgKey| -> Result<Option<time::OffsetDateTime>, String> {
        match k.expiry.as_str() {
            "" => Ok(None),
            e => e
                .parse::<i64>()
                .ok()
                .and_then(|s| time::OffsetDateTime::from_unix_timestamp(s).ok())
                .map(Some)
                .ok_or_else(|| e.to_string()),
        }
    };
    let not_a_time = |e: String| {
        format!(
            "gpg gives {shown}'s expiry as {e}, which is not a time. Check the key: gpg --show-keys {shown}"
        )
    };
    let primary_expiry = match time_of(primary) {
        Ok(t) => t,
        Err(e) => return r.fail(NAME, &not_a_time(e)),
    };
    let ended = |t: Option<time::OffsetDateTime>, k: &GpgKey| {
        k.validity == 'e' || t.is_some_and(|t| t <= sys.now)
    };
    if ended(primary_expiry, primary) {
        let date = primary_expiry.map_or("an earlier day".to_string(), |t| t.date().to_string());
        return r.fail(
            NAME,
            &format!("the signing key expired on {date}, so sessions cannot sign. {extend}"),
        );
    }
    // The keys that can sign (a primary with `s` among its own capabilities, or a subkey).
    let signers: Vec<&GpgKey> = keys.iter().filter(|k| k.can_sign).collect();
    if signers.is_empty() {
        return r.fail(
            NAME,
            &format!("{shown} holds no key that can sign, so sessions cannot sign. {renew}"),
        );
    }
    // Of those, the usable ones: not revoked, not ended. Each lasts until the earlier of its
    // own expiry and the primary's; the one that lasts longest is the one shown (no expiry is
    // the longest), since gpg signs with any usable one.
    let mut best: Option<Option<time::OffsetDateTime>> = None;
    let mut last_ended: Option<time::OffsetDateTime> = None;
    for k in signers {
        let own = match time_of(k) {
            Ok(t) => t,
            Err(e) => return r.fail(NAME, &not_a_time(e)),
        };
        if k.revoked || k.validity == 'r' || matches!(k.validity, 'i' | 'd') {
            continue;
        }
        if ended(own, k) {
            last_ended = last_ended.max(own);
            continue;
        }
        let until = match (own, primary_expiry) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        best = Some(match best {
            None => until,
            Some(None) => None,
            Some(Some(cur)) => until.map(|u| u.max(cur)),
        });
    }
    let Some(until) = best else {
        return match last_ended {
            Some(t) => r.fail(
                NAME,
                &format!(
                    "the signing key expired on {}, so sessions cannot sign. {extend}",
                    t.date()
                ),
            ),
            None => r.fail(
                NAME,
                &format!(
                    "every key in {shown} that can sign is revoked or expired, so sessions \
                     cannot sign. {renew}"
                ),
            ),
        };
    };
    let Some(when) = until else {
        return r.pass(NAME, "no expiry");
    };
    let date = when.date();
    if (when - sys.now).whole_days() < KEY_WARN_DAYS {
        r.warn(
            NAME,
            &format!(
                "the signing key expires on {date}, in {} days. {extend}",
                (when - sys.now).whole_days()
            ),
        );
    } else {
        r.pass(NAME, &format!("expires {date}"));
    }
}

/// One key of `gpg --with-colons --show-keys`: a record of type `pub`, `sec`, `sub` or `ssb`.
struct GpgKey {
    /// Field 2: `r` revoked, `e` expired, `i` invalid, `d` disabled, and others.
    validity: char,
    /// Field 7: the expiry as seconds since 1970, or empty for none.
    expiry: String,
    /// Whether its own capabilities (field 12, lower case) include signing; a primary's upper
    /// case letters are those of the whole key and say nothing about this one.
    can_sign: bool,
    /// A `rev` record followed it, or its validity is `r`.
    revoked: bool,
}

impl GpgKey {
    fn from_fields(f: &[&str]) -> GpgKey {
        let validity = f.get(1).and_then(|v| v.chars().next()).unwrap_or('-');
        GpgKey {
            validity,
            expiry: f.get(6).copied().unwrap_or("").trim().to_string(),
            can_sign: f.get(11).is_some_and(|c| c.contains('s')),
            revoked: validity == 'r',
        }
    }
}

/// Whether the list file's text names `user` on a line of its own.
fn lists(text: &str, user: &str) -> bool {
    text.lines().any(|l| l.trim() == user)
}

/// The list file at `shown`: `Ok(None)` when it does not exist.
fn list_file(sys: &Sys, shown: &str) -> Result<Option<String>, String> {
    read_root_file(sys, shown, MAX_SYSTEM_FILE)
}

/// Whether a command is installed: `Ok(false)` only when the path does not exist.
fn installed(sys: &Sys, shown: &str) -> Result<bool, String> {
    lstat(&sys.at(shown))
        .map(|m| m.is_some())
        .map_err(|e| cannot(shown, &e))
}

/// The rule for cron (`neither_denies` false) and `at` (true): what lets `u` use it, if
/// anything. `Ok(None)` when it is denied.
fn scheduler(
    sys: &Sys,
    u: &str,
    tool: &str,
    command: &str,
    neither_denies: bool,
) -> Result<Option<String>, String> {
    if !installed(sys, command)? {
        return Ok(None);
    }
    let allow = format!("/etc/{tool}.allow");
    let deny = format!("/etc/{tool}.deny");
    if let Some(text) = list_file(sys, &allow)? {
        return Ok(lists(&text, u).then(|| {
            format!(
                "{allow} lets {u} use {tool}, outside any session's limits. Remove the line {u} \
                 from {allow}."
            )
        }));
    }
    let denied = match list_file(sys, &deny)? {
        Some(text) => lists(&text, u),
        None => neither_denies,
    };
    Ok((!denied).then(|| {
        format!(
            "{u} may use {tool}, outside any session's limits. Run: echo {u} | sudo tee -a {deny}"
        )
    }))
}

fn cron_and_at(sys: &Sys, u: &str, r: &mut Report) {
    let mut problems = Vec::new();
    for (tool, command, neither_denies) in [("cron", CRONTAB, false), ("at", AT, true)] {
        match scheduler(sys, u, tool, command, neither_denies) {
            Ok(None) => {}
            Ok(Some(p)) | Err(p) => problems.push(p),
        }
    }
    fail_or_pass(r, "cron and at", problems, &format!("{u} can use neither"));
}

/// An item of a home, as read without following anything.
#[derive(Debug, PartialEq, Eq)]
enum Item {
    Missing,
    /// A link, or under one: never followed.
    Link,
    /// The hash of a file's content, or of a folder's normalised fingerprint.
    Hash(String),
    /// Why it could not be read.
    Unreadable(String),
}

/// Whether the entry `name` in `dir` is a link, a folder or a file, without following it.
fn kind_at(dir: &OwnedFd, name: &str) -> Result<Option<SFlag>, Errno> {
    match fstatat(dir.as_fd(), Path::new(name), AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(SFlag::from_bits_truncate(
            st.st_mode & SFlag::S_IFMT.bits(),
        ))),
        Err(Errno::ENOENT) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The item `rel` (relative, `/`-separated) under the folder `base` (open, at `base_path`),
/// walked one component at a time from it, never following a link.
fn read_item(base: &OwnedFd, base_path: &Path, rel: &str) -> Item {
    let mut fd = match base.try_clone() {
        Ok(fd) => fd,
        Err(e) => return Item::Unreadable(e.to_string()),
    };
    let parts: Vec<&str> = rel.split('/').collect();
    let (last, parents) = match parts.split_last() {
        Some(split) => split,
        None => return Item::Missing,
    };
    for part in parents {
        match kind_at(&fd, part) {
            Ok(None) => return Item::Missing,
            Ok(Some(SFlag::S_IFLNK)) => return Item::Link,
            Ok(Some(SFlag::S_IFDIR)) => {}
            Ok(Some(_)) => return Item::Missing,
            Err(e) => return Item::Unreadable(e.to_string()),
        }
        fd = match open_dir(&fd, *part) {
            Ok(fd) => fd,
            Err(Errno::ELOOP) => return Item::Link,
            Err(e) => return Item::Unreadable(e.to_string()),
        };
    }
    match kind_at(&fd, last) {
        Ok(None) => Item::Missing,
        Ok(Some(SFlag::S_IFLNK)) => Item::Link,
        Ok(Some(SFlag::S_IFDIR)) => match open_dir(&fd, *last) {
            Ok(dir) => match collect_tree_in(&dir, &base_path.join(rel)) {
                Ok(fp) => Item::Hash(content_hash(&normalised(&fp))),
                Err(problems) => {
                    Item::Unreadable(format!("{} problem(s) reading it whole", problems.len()))
                }
            },
            Err(Errno::ELOOP) => Item::Link,
            Err(e) => Item::Unreadable(e.to_string()),
        },
        Ok(Some(SFlag::S_IFREG)) => read_file_item(&fd, last),
        Ok(Some(_)) => Item::Unreadable("not a file or a folder".to_string()),
        Err(e) => Item::Unreadable(e.to_string()),
    }
}

/// The hash of the regular file `name` in `dir`: opened without following a link or blocking,
/// at most [`MAX_FILE`].
fn read_file_item(dir: &OwnedFd, name: &str) -> Item {
    let fd = match openat(
        dir.as_fd(),
        Path::new(name),
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::ELOOP) => return Item::Link,
        Err(e) => return Item::Unreadable(e.to_string()),
    };
    match fstat(&fd) {
        Ok(st)
            if SFlag::from_bits_truncate(st.st_mode & SFlag::S_IFMT.bits()) == SFlag::S_IFREG => {}
        Ok(_) => return Item::Unreadable("not a regular file".to_string()),
        Err(e) => return Item::Unreadable(e.to_string()),
    }
    let mut bytes = Vec::new();
    if let Err(e) = fs::File::from(fd)
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
    {
        return Item::Unreadable(e.to_string());
    }
    if bytes.len() as u64 > MAX_FILE {
        return Item::Unreadable(format!("larger than {} MiB", MAX_FILE / (1024 * 1024)));
    }
    Item::Hash(sha256_hex(&bytes))
}

fn real_home(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    const NAME: &str = "real home";
    let Some(b) = sys.users.user(&cfg.build_user) else {
        return r.warn(
            NAME,
            &format!(
                "the build user {} does not exist, so its real home cannot be compared with the \
                 template (see users).",
                cfg.build_user
            ),
        );
    };
    let home_text = b.home.to_string_lossy().into_owned();
    let home = sys.at(&home_text);
    let template = sys.at(&cfg.template_dir().to_string_lossy());
    // Every component of either path, from /, is opened without following a link.
    let home_fd = match open_canonical_dir(&home) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return r.pass(NAME, ""),
        Err(e) => {
            return r.warn(
                NAME,
                &format!(
                    "{home_text} cannot be opened without following a link ({e}): a link, or \
                     something other than a folder, is on its path, so it cannot be compared \
                     with the template. Make every folder on its path a real folder."
                ),
            );
        }
    };
    let template_fd = open_canonical_dir(&template);
    let mut differ = Vec::new();
    for item in HOME_ITEMS {
        let shown = format!("{}/{item}", home_text.trim_end_matches('/'));
        let why = match read_item(&home_fd, &home, item) {
            Item::Missing => continue,
            Item::Link => "a link, never followed".to_string(),
            Item::Unreadable(e) => format!("cannot be compared: {e}"),
            Item::Hash(h) => match template_fd
                .as_ref()
                .map(|fd| read_item(fd, &template, item))
            {
                Ok(Item::Hash(t)) if t == h => continue,
                Ok(Item::Missing) | Err(Errno::ENOENT) => "not in the template".to_string(),
                _ => "differs from the template".to_string(),
            },
        };
        differ.push(format!("{shown} ({why})"));
    }
    if differ.is_empty() {
        r.pass(NAME, "");
    } else {
        let u = &b.name;
        r.warn(
            NAME,
            &format!(
                "{} differ from the template: an interactive login as {u} sees them; no session \
                 does. Make them match the template, or remove them.",
                differ.join(", ")
            ),
        );
    }
}

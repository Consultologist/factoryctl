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
    super::journal::SOCKET_ROW,
    super::journal::SETTINGS_ROW,
];

/// A Claude Code token from `claude setup-token` is "a one-year OAuth token" (Claude Code's
/// authentication page, read 2026-12-01): warn when the file holding it was written longer ago
/// than this (ruling R8). Its age is all `doctor` can tell: `claude auth status` gives the same
/// answer for a token the server refused or revoked.
pub const TOKEN_WARN_DAYS: i64 = 330;
/// Warn when the signing key expires within this many days.
pub const KEY_WARN_DAYS: i64 = 30;
/// The most `/etc/shadow` may hold.
const MAX_SHADOW: u64 = 4 * 1024 * 1024;
const SHADOW: &str = "/etc/shadow";
const SUDO: &str = "/usr/bin/sudo";
const CLOUD_INIT_RULE: &str = "/etc/sudoers.d/90-cloud-init-users";
const SSHD: &str = "/usr/sbin/sshd";
const SSHD_CONFIG: &str = "/etc/ssh/sshd_config";
const SSHD_CONFIG_DIR: &str = "/etc/ssh/sshd_config.d";
/// The `Include` lines followed: Ubuntu's own, absolute or relative to `/etc/ssh`.
const SSHD_INCLUDES: &[&str] = &["/etc/ssh/sshd_config.d/*.conf", "sshd_config.d/*.conf"];
/// Where the build user is evaluated from: the two loopback addresses, and one from outside
/// (TEST-NET-1, RFC 5737, and a name that never resolves) (R1-1).
const SSH_FROM: &[(&str, &str)] = &[
    ("127.0.0.1", "localhost"),
    ("::1", "localhost"),
    ("192.0.2.1", "example.invalid"),
];
/// The `Match` criteria `sshd -T -C user=,addr=,host=,lport=,laddr=` evaluates (`user=` resolves
/// the user's real groups, R4-6).
const SSH_MATCH_CRITERIA: &[&str] = &[
    "user",
    "group",
    "address",
    "host",
    "localport",
    "localaddress",
    "all",
];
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
    ssh(sys, cfg, r);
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
    super::journal::socket_row(sys, r);
    super::journal::settings_row(sys, r);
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

/// `glob`, with the letter case ignored: an `AllowUsers` entry in another case is taken to
/// name the user, which can only fail a row that would otherwise pass.
fn glob_any_case(pat: &str, s: &str) -> bool {
    glob(
        pat.to_ascii_lowercase().as_bytes(),
        s.to_ascii_lowercase().as_bytes(),
    )
}

/// An `AllowUsers` or `DenyUsers` entry as its user part and its host part, if any.
fn user_and_host(entry: &str) -> (&str, Option<&str>) {
    match entry.split_once('@') {
        Some((u, h)) => (u, Some(h)),
        None => (entry, None),
    }
}

/// The local (address, port) pairs sshd listens on, from `sshd -T`'s `listenaddress` lines
/// (`[::]:22`, `0.0.0.0:22`), an address with no port paired with each `port`.
fn listen_pairs(out: &str) -> Vec<(String, String)> {
    let ports = sshd_values(out, "port");
    let mut pairs: Vec<(String, String)> = Vec::new();
    for v in sshd_values(out, "listenaddress") {
        let Some(word) = v.split_whitespace().next() else {
            continue;
        };
        let split = match word.strip_prefix('[') {
            Some(rest) => rest
                .split_once("]:")
                .map(|(a, p)| (a.to_string(), Some(p.to_string())))
                .or_else(|| rest.strip_suffix(']').map(|a| (a.to_string(), None))),
            None if word.matches(':').count() == 1 => word
                .split_once(':')
                .map(|(a, p)| (a.to_string(), Some(p.to_string()))),
            None => Some((word.to_string(), None)),
        };
        let Some((addr, port)) = split else { continue };
        let found: Vec<String> = match port {
            Some(p) => vec![p],
            None => ports.iter().map(|p| p.to_string()).collect(),
        };
        for p in found {
            let pair = (addr.clone(), p);
            if !pairs.contains(&pair) {
                pairs.push(pair);
            }
        }
    }
    pairs
}

/// Whether the `sshd -T -C` answer `out` for `user` proves it turned away: a `denyusers` entry
/// whose user part matches it with no host part or host `*`, or an `allowusers` in which no
/// entry's user part matches it, whatever the host part. `Err` says why not.
fn turned_away(out: &str, user: &str) -> Result<(), String> {
    let allowed: Vec<&str> = sshd_values(out, "allowusers")
        .into_iter()
        .flat_map(str::split_whitespace)
        .collect();
    let denied: Vec<&str> = sshd_values(out, "denyusers")
        .into_iter()
        .flat_map(str::split_whitespace)
        .collect();
    let denies = |e: &&str| {
        let (u, h) = user_and_host(e);
        matches!(h, None | Some("*")) && glob(u.as_bytes(), user.as_bytes())
    };
    if denied.iter().any(denies) {
        return Ok(());
    }
    let letting: Vec<&str> = allowed
        .iter()
        .copied()
        .filter(|e| glob_any_case(user_and_host(e).0, user))
        .collect();
    if !letting.is_empty() {
        return Err(format!(
            "sshd's allowusers {} lets {user} in",
            letting.join(" ")
        ));
    }
    if !allowed.is_empty() {
        return Ok(());
    }
    let partial: Vec<&str> = denied
        .iter()
        .copied()
        .filter(|e| glob(user_and_host(e).0.as_bytes(), user.as_bytes()))
        .collect();
    Err(if partial.is_empty() {
        format!("sshd has neither AllowUsers nor a DenyUsers naming {user}, so it lets {user} in")
    } else {
        format!(
            "sshd has no AllowUsers, and its denyusers {} turns {user} away only from that host",
            partial.join(" ")
        )
    })
}

/// A configuration line's keyword (lower case) and the rest, as sshd splits them: at the first
/// blank or `=`. `None` for a blank line or a comment.
fn sshd_keyword(line: &str) -> Option<(String, &str)> {
    let t = line.trim_start();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    let end = t
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(t.len());
    let rest = t[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    Some((t[..end].to_ascii_lowercase(), rest))
}

/// The criteria of a `Match` line's arguments, each (lower case, its value): `User x`,
/// `User=x`, `All` and `Invalid-User` (no value). Stops at a `#`.
fn match_criteria(rest: &str) -> Criteria {
    let mut words = rest
        .split_whitespace()
        .map(|w| w.trim_matches('"'))
        .take_while(|w| !w.starts_with('#'));
    let mut out = Vec::new();
    while let Some(w) = words.next() {
        match w.split_once('=') {
            Some((k, v)) => out.push((k.to_ascii_lowercase(), Some(v.to_string()))),
            None => {
                let k = w.to_ascii_lowercase();
                let v = if k == "all" || k == "invalid-user" {
                    None
                } else {
                    words.next().map(str::to_string)
                };
                out.push((k, v));
            }
        }
    }
    out
}

/// A `Match` line's criteria, each (lower case, its value).
type Criteria = Vec<(String, Option<String>)>;

/// What doctor evaluates sshd at, for the `Match` blocks that set `AllowUsers` or `DenyUsers`.
struct Evaluated {
    addrs: Vec<String>,
    hosts: Vec<String>,
    laddrs: Vec<String>,
    lports: Vec<String>,
}

/// Why a `Match` block with `criteria` that sets `AllowUsers` or `DenyUsers` is not covered by
/// the evaluations: a value of `Address`, `Host`, `LocalAddress` or `LocalPort` that is not one
/// evaluated. `None` when it is covered, or when its `User` list cannot name `user`.
fn unevaluated(
    criteria: &[(String, Option<String>)],
    user: &str,
    ev: &Evaluated,
) -> Option<String> {
    for (k, v) in criteria {
        if k == "user"
            && let Some(v) = v
            && v.split(',')
                .all(|p| !p.starts_with('!') && !glob_any_case(p, user))
        {
            return None;
        }
    }
    for (k, v) in criteria {
        let known = match k.as_str() {
            "address" => &ev.addrs,
            "host" => &ev.hosts,
            "localaddress" => &ev.laddrs,
            "localport" => &ev.lports,
            _ => continue,
        };
        let v = v.as_deref().unwrap_or("");
        if !v
            .split(',')
            .all(|item| known.iter().any(|x| x.eq_ignore_ascii_case(item)))
        {
            return Some(format!("{k} {v}"));
        }
    }
    None
}

/// The problems sshd's configuration files hold for proving `user` turned away: a `Match` on a
/// criterion `sshd -T -C` cannot evaluate here, a `Match` block that sets `AllowUsers` or
/// `DenyUsers` where doctor does not evaluate, or an `Include` other than Ubuntu's own.
/// sshd ends a `Match` block at the end of its file (OpenSSH 10.2, seen 2026-12-02).
fn sshd_config_problems(sys: &Sys, user: &str, ev: &Evaluated) -> Vec<String> {
    let mut problems = Vec::new();
    let unproved = format!("so whether sshd turns {user} away cannot be proved");
    let main = match probe::read_root_file(sys, SSHD_CONFIG, MAX_SYSTEM_FILE) {
        Ok(Some(t)) => t,
        Ok(None) => {
            return vec![format!(
                "{SSHD_CONFIG} does not exist, so its Match blocks cannot be read, {unproved}."
            )];
        }
        Err(e) => return vec![e],
    };
    let mut files = vec![(SSHD_CONFIG.to_string(), main)];
    let mut include_dir = false;
    {
        let (_, text) = &files[0];
        let mut in_match = false;
        for (n, line) in text.lines().enumerate() {
            match sshd_keyword(line) {
                Some((k, _)) if k == "match" => in_match = true,
                Some((k, rest)) if k == "include" => {
                    if SSHD_INCLUDES.contains(&rest.trim()) && !in_match {
                        include_dir = true;
                    } else {
                        problems.push(format!(
                            "{SSHD_CONFIG} line {}: Include {}: doctor reads only {} at the top \
                             level, {unproved}.",
                            n + 1,
                            rest.trim(),
                            SSHD_INCLUDES[0]
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    if include_dir {
        match fs::read_dir(sys.at(SSHD_CONFIG_DIR)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => problems.push(cannot(SSHD_CONFIG_DIR, &e)),
            Ok(entries) => {
                let mut names: Vec<String> = entries
                    .filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.ends_with(".conf") && !n.starts_with('.'))
                    .collect();
                names.sort();
                for name in names {
                    let shown = format!("{SSHD_CONFIG_DIR}/{name}");
                    match probe::read_root_file(sys, &shown, MAX_SYSTEM_FILE) {
                        Ok(Some(t)) => files.push((shown, t)),
                        Ok(None) => {}
                        Err(e) => problems.push(e),
                    }
                }
            }
        }
    }
    for (i, (shown, text)) in files.iter().enumerate() {
        // (the criteria, the line it starts on, whether it was reported)
        let mut block: Option<(Criteria, usize, bool)> = None;
        for (n, line) in text.lines().enumerate() {
            let Some((k, rest)) = sshd_keyword(line) else {
                continue;
            };
            match k.as_str() {
                "match" => {
                    let criteria = match_criteria(rest);
                    for (c, _) in &criteria {
                        if !SSH_MATCH_CRITERIA.contains(&c.as_str()) {
                            problems.push(format!(
                                "{shown} line {}: Match on {c}, which doctor cannot evaluate \
                                 (only User, Group, Address, Host, LocalPort, LocalAddress and \
                                 All), {unproved}.",
                                n + 1
                            ));
                        }
                    }
                    block = Some((criteria, n + 1, false));
                }
                "include" if i > 0 => problems.push(format!(
                    "{shown} line {}: Include {}: doctor follows no Include inside \
                     {SSHD_CONFIG_DIR}, {unproved}.",
                    n + 1,
                    rest.trim()
                )),
                "allowusers" | "denyusers" => {
                    if let Some((criteria, start, reported)) = &mut block
                        && !*reported
                        && let Some(what) = unevaluated(criteria, user, ev)
                    {
                        *reported = true;
                        problems.push(format!(
                            "{shown} line {start}: a Match block on {what} sets AllowUsers or \
                             DenyUsers, but doctor evaluates sshd only at the addresses {}, the \
                             host names {} and sshd's own listening addresses and ports, \
                             {unproved}.",
                            ev.addrs.join(", "),
                            ev.hosts.join(", "),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    problems
}

/// The `ssh` row. Only the driver user has SSH (decided by the owner, 2026-11-28): the build
/// user must be provably turned away, from `sshd -T -C` at 127.0.0.1, ::1 and an outside
/// address, for every listening port and address, and from the configuration's `Match` blocks
/// (decision 3, 2026-12-01); anything less fails. The driver user's checks stay warnings.
fn ssh(sys: &Sys, cfg: &BuildConfig, r: &mut Report) {
    let (driver, builder) = (cfg.driver_user.as_str(), cfg.build_user.as_str());
    match lstat(&sys.at(SSHD)) {
        Ok(None) => {
            r.pass("ssh", "sshd is not installed, so no one logs in over SSH");
            return;
        }
        Ok(Some(_)) => {}
        Err(e) => {
            r.fail("ssh", &cannot(SSHD, &e));
            return;
        }
    }
    if let Err(why) = probe::verified(sys, SSHD) {
        return r.fail(
            "ssh",
            &format!(
                "{}, so whether sshd turns {builder} away cannot be proved",
                probe::not_run(SSHD, &why)
            ),
        );
    }
    let fix = format!(
        "Only {driver} has SSH: remove {builder} as step 5 of factoryctl setup {} shows.",
        cfg.name
    );
    let mut failures: Vec<String> = Vec::new();
    let mut warnings = Vec::new();
    let pairs = match sshd_output(sys, &[SSHD, "-T"]) {
        Err(e) => {
            failures.push(format!(
                "{e}, so sshd's settings cannot be told, and whether it turns {builder} away \
                 cannot be proved. Check them: sudo sshd -t"
            ));
            Vec::new()
        }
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
            let local = format!(
                "AllowUsers may name {driver} only as {driver}@127.0.0.1, {driver}@::1 or \
                 {driver}@localhost, so it logs in only through the tunnel. Correct AllowUsers \
                 as step 5 of factoryctl setup {} shows.",
                cfg.name
            );
            if allowed.is_empty() {
                warnings.push(format!(
                    "sshd has no AllowUsers, so {driver} may log in from any host. {local}"
                ));
            }
            for entry in &allowed {
                let (name, host) = user_and_host(entry);
                if glob(name.as_bytes(), driver.as_bytes())
                    && !matches!(host, Some("127.0.0.1" | "::1" | "localhost"))
                {
                    warnings.push(format!(
                        "sshd's allowusers {entry} lets {driver} log in from other hosts. {local}"
                    ));
                }
            }
            let pairs = listen_pairs(&out);
            if pairs.is_empty() {
                failures.push(format!(
                    "sshd -T names no listenaddress, so whether sshd turns {builder} away cannot \
                     be proved for its ports. Check: sudo sshd -T"
                ));
            }
            pairs
        }
    };

    // The build user, at every address and listening pair. One line per reason, with the first
    // evaluation that gave it.
    let mut reasons: Vec<(String, String, usize)> = Vec::new();
    let mut evaluations = 0;
    for (addr, host) in SSH_FROM {
        for (laddr, lport) in &pairs {
            let spec =
                format!("user={builder},addr={addr},host={host},lport={lport},laddr={laddr}");
            evaluations += 1;
            let why = match sshd_output(sys, &[SSHD, "-T", "-C", &spec]) {
                Err(e) => format!("{e}, so whether sshd turns {builder} away cannot be proved"),
                Ok(out) => match turned_away(&out, builder) {
                    Ok(()) => continue,
                    Err(why) => why,
                },
            };
            match reasons.iter_mut().find(|(w, _, _)| *w == why) {
                Some((_, _, n)) => *n += 1,
                None => reasons.push((why, spec, 1)),
            }
        }
    }
    for (why, spec, n) in reasons {
        let more = if n > 1 {
            format!(", and {} other evaluations", n - 1)
        } else {
            String::new()
        };
        failures.push(format!("{why} (sshd -T -C {spec}{more}). {fix}"));
    }
    if !pairs.is_empty() {
        let mut ev = Evaluated {
            addrs: SSH_FROM.iter().map(|(a, _)| a.to_string()).collect(),
            hosts: SSH_FROM.iter().map(|(_, h)| h.to_string()).collect(),
            laddrs: pairs.iter().map(|(a, _)| a.clone()).collect(),
            lports: pairs.iter().map(|(_, p)| p.clone()).collect(),
        };
        for list in [&mut ev.hosts, &mut ev.laddrs, &mut ev.lports] {
            let mut seen = Vec::new();
            list.retain(|x| {
                let new = !seen.contains(x);
                seen.push(x.clone());
                new
            });
        }
        failures.extend(sshd_config_problems(sys, builder, &ev));
    }

    // The driver user's keys: where sshd reads them, and the root-owned file.
    let spec = format!("user={driver},addr=127.0.0.1,host=localhost");
    match sshd_output(sys, &[SSHD, "-T", "-C", &spec]) {
        Err(e) => warnings.push(format!(
            "{e}, so where sshd reads {driver}'s keys cannot be told. Check: sudo sshd -t"
        )),
        Ok(out) => {
            if !sshd_values(&out, "authorizedkeysfile").contains(&KEYS_FILE) {
                warnings.push(format!(
                    "sshd reads {driver}'s keys from elsewhere than {KEYS_FILE}, where {driver} \
                     could add its own. Set AuthorizedKeysFile {KEYS_FILE} in \
                     /etc/ssh/sshd_config."
                ));
            }
        }
    }
    let shown = format!("{KEYS_DIR}/{driver}");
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
    // The build user's key file is not checked: one left there is removed.
    let shown = format!("{KEYS_DIR}/{builder}");
    match lstat(&sys.at(&shown)) {
        Ok(None) => {}
        Err(e) => warnings.push(cannot(&shown, &e)),
        Ok(Some(_)) => warnings.push(format!(
            "{shown} is left from when {builder} had SSH; it has none now. Remove it: sudo rm -f \
             {shown}"
        )),
    }

    if failures.is_empty() && warnings.is_empty() {
        r.pass(
            "ssh",
            &format!("{builder} is turned away ({evaluations} evaluations of sshd -T -C)"),
        );
    }
    for f in failures {
        r.fail("ssh", &f);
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
                "the config lists the credential {id}, which is not one factoryctl writes. This is a \
                 bug in factoryctl: the credentials are worked out from the deploy keys. Report it."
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
            "{dir} holds {}, which the build's deploy keys do not call for, so \
             {unit} does not load them. Remove them, or add the repository with its deploy_key to \
             the build's config.",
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

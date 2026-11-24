//! `factoryctl accept config <build>`.

use super::{Env, plain};
use crate::config::HomeLookup;
use crate::events::Event;
use crate::fingerprint::{Entry, Fingerprint, collect_tree, content_hash, normalised, shown};
use crate::service::root_step::{
    instruction_files_with, mount_points, nearest_existing, open_staged, read_staged,
};
use crate::state::{DriverStatus, write_atomic};
use std::io::{BufRead, Write};
use std::path::Path;

/// How `accept config` gets the owner's confirmation of a staged copy's differences.
pub enum Confirm<'a> {
    /// On a terminal: `Accept these changes? [y/N]` is asked, and the answer read from here.
    Ask(&'a mut dyn BufRead),
    /// No terminal: a staged copy is refused, since every acceptance is confirmed at one.
    NoTerminal,
}

/// Where `accept config` finds what it checks a staged copy against.
pub struct Staging<'a> {
    /// The build's template (`/etc/factoryctl/templates/<build>` in production).
    pub template: &'a Path,
    /// The build user's home, for the check of instruction files above the checkout.
    pub homes: &'a dyn HomeLookup,
    /// Where that check stops (`/` in production).
    pub above_stop: &'a Path,
    /// Who must own every entry of the staged copy: the driver user running this (its
    /// effective user id in production).
    pub staged_owner: u32,
}

/// The largest file whose content is shown in the differences.
const SHOWN_FILE: usize = 64 * 1024;
/// The most cells the line diff of one file computes; a larger one shows every line as removed
/// and added.
const DIFF_CELLS: usize = 4_000_000;

/// Writes the accept request for the next session, logs and notifies it. The request's first
/// line is `nonce <32 lowercase hex>`, fresh each time: the root step echoes the nonce, and the
/// driver checks that the request it removes holds it. Refused (exit 1, nothing written) while
/// a session runs: `driver.json` shows a session and a driver holds the run lock. A request
/// given then would be withdrawn when that session ends. A `driver.json` that cannot be read
/// under the lock is refused too: whether a session runs cannot be told.
///
/// With a staged copy (`<state>/<build>/home-next`, from `stage config`), it is read and checked
/// as the root step reads and checks it (no secret-looking file, no git setting outside the
/// allow list, nothing at a persistent folder's mount point, no instruction file above the
/// checkout), refused naming the files, never showing them; its differences from the template
/// are printed file by file; and on the owner's confirmation (`confirm`) the request's second
/// line is `staged <hash>`, the hash the root step checks before it installs the copy. Without a
/// staged copy, the template is accepted as it is: the nonce line only, nothing asked.
pub fn config(
    env: &Env,
    staging: &Staging,
    confirm: Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let build = &env.cfg.name;
    env.require_driver_user(&format!("accept config {build}"))?;
    if env.driver_running()? {
        match DriverStatus::read(env.paths) {
            Ok(Some(s)) if s.session.is_some() => {
                return Err(format!(
                    "a session of build {build} is running; a request given now would be \
                     withdrawn when it ends. Give `factoryctl accept config {build}` after it \
                     ends, or after `factoryctl stop session {build}`."
                ));
            }
            Ok(_) => {}
            Err(e) => {
                return Err(format!(
                    "a driver of build {build} is running, and whether a session runs cannot be \
                     told: {e}. Give `factoryctl accept config {build}` once the run has ended."
                ));
            }
        }
    }
    let staged_path = env.paths.home_next();
    let staged = match std::fs::symlink_metadata(&staged_path) {
        Ok(_) => Some(review_staged(env, staging, confirm, out)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("the staged copy {}: {e}", staged_path.display())),
    };
    env.paths
        .ensure()
        .map_err(|e| format!("{}: {e}", env.paths.dir.display()))?;
    let file = env.paths.accept_config();
    let mut request = format!("nonce {}\n", nonce()?);
    if let Some(hash) = &staged {
        request.push_str(&format!("staged {hash}\n"));
    }
    write_atomic(&file, request.as_bytes()).map_err(|e| format!("{}: {e}", file.display()))?;
    // The request is written: a failed event write must not read as one that was not.
    env.record(Event::ConfigAcceptRequested {}, err).map_err(|e| {
        format!(
            "the accept request for build {build} was written (it applies at the next session), \
             but the event could not be written: {e}"
        )
    })?;
    let said = match staged {
        Some(_) => writeln!(
            out,
            "Accepted: at the next session of build {build} the staged copy is installed as the \
             template, and the build user's configuration becomes the new baseline (the changed \
             paths are printed then)."
        ),
        None => writeln!(
            out,
            "No staged copy: the template of build {build} is accepted as it is: at the next \
             session the build user's configuration becomes the new baseline (the changed paths \
             are printed then)."
        ),
    };
    said.map_err(|e| e.to_string())
}

/// Reads and checks the staged copy as the root step does, prints its differences from the
/// template, and asks for confirmation: the hash the request names, or why not (nothing written).
fn review_staged(
    env: &Env,
    staging: &Staging,
    confirm: Confirm,
    out: &mut dyn Write,
) -> Result<String, String> {
    let cfg = env.cfg;
    let build = &cfg.name;
    let path = env.paths.home_next();
    let refused = |errors: Vec<String>| {
        let mut text = format!(
            "the staged copy of build {build} is refused, and nothing was written; correct it in \
             {}, then run `factoryctl accept config {build}` again:",
            path.display()
        );
        for e in errors {
            text.push_str("\n  ");
            text.push_str(&plain(&e));
        }
        text
    };
    let home = staging
        .homes
        .home(&cfg.build_user)
        .ok_or_else(|| format!("the build user {} has no home folder", cfg.build_user))?;
    // Opened and read exactly as the root step reads it, so the hash is the one it checks.
    let dir = open_staged(&path).map_err(refused)?;
    let above_worktrees = nearest_existing(&cfg.worktrees);
    // Run as the driver user, who may not read the build user's home (`0750`, as the container's
    // `useradd` made it on Ubuntu 26.04): a persistent folder it cannot read is skipped and named; the root step, as
    // root, checks it at the install. The template's levels are checked here either way.
    let mut skipped = Vec::new();
    let above = instruction_files_with(
        cfg,
        &home,
        &above_worktrees,
        &path,
        staging.above_stop,
        Some(&mut skipped),
    );
    let points = mount_points(cfg, &home);
    let fp = read_staged(&dir, &path, above, &points, staging.staged_owner).map_err(refused)?;
    skipped.sort();
    for folder in &skipped {
        writeln!(
            out,
            "{}: not readable by the driver user; checked by the root step at install",
            folder.display()
        )
        .map_err(|e| e.to_string())?;
    }
    let hash = content_hash(&normalised(&fp));
    let template = staging.template;
    let current = match std::fs::symlink_metadata(template) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => Some(collect_tree(template).map_err(|errors| {
            let mut text = format!(
                "the template {} cannot be read, so the differences cannot be shown; nothing was \
                 written:",
                template.display()
            );
            for e in errors {
                text.push_str("\n  ");
                text.push_str(&plain(&e));
            }
            text
        })?),
    };
    let w = |e: std::io::Error| e.to_string();
    let header = match &current {
        Some(_) => writeln!(
            out,
            "Differences between the staged copy {} and the template {}:",
            path.display(),
            template.display()
        ),
        None => writeln!(
            out,
            "There is no template yet ({}): everything in the staged copy {} is added:",
            template.display(),
            path.display()
        ),
    };
    header.map_err(w)?;
    let empty = Fingerprint::default();
    let shown_any = differences(
        &normalised(current.as_ref().unwrap_or(&empty)),
        &normalised(&fp),
        template,
        &path,
        out,
    )?;
    if !shown_any {
        writeln!(
            out,
            "  The staged copy holds no differences from the template."
        )
        .map_err(w)?;
    }
    match confirm {
        Confirm::Ask(input) => {
            write!(out, "Accept these changes? [y/N] ").map_err(w)?;
            out.flush().map_err(w)?;
            let mut answer = String::new();
            input.read_line(&mut answer).map_err(w)?;
            let answer = answer.trim();
            if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
                Ok(hash)
            } else {
                Err("not accepted: nothing was written".into())
            }
        }
        Confirm::NoTerminal => Err(format!(
            "a staged copy is accepted only on confirmation at a terminal: run `factoryctl \
             accept config {build}` on a terminal; nothing was written"
        )),
    }
}

/// Prints, key by key, what differs between `old` (the template's fingerprint) and `new` (the
/// staged copy's), both normalised: added, removed, changed. Owners and groups never count, nor
/// does the top folder's own mode. A text file's changed lines are shown; a file that is not
/// UTF-8 is `binary`, one over [`SHOWN_FILE`] bytes `large`. Whether anything was printed.
fn differences(
    old: &Fingerprint,
    new: &Fingerprint,
    template: &Path,
    staged: &Path,
    out: &mut dyn Write,
) -> Result<bool, String> {
    let w = |e: std::io::Error| e.to_string();
    let mut keys: Vec<&String> = old.0.keys().chain(new.0.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut any = false;
    for key in keys {
        let Some(rel) = key.strip_prefix("template/") else {
            // The top folder itself: its mode is the install's, whatever the copy's.
            continue;
        };
        // Lines of both sides may be shown: the staged copy passed the secret check above, and
        // the template's only through `collect_tree`'s own (an installed template passed it at
        // install, and is read through it again here), so neither holds a secret-looking file.
        let (word, detail, lines) = match (old.0.get(key), new.0.get(key)) {
            (None, Some(n)) => {
                let (detail, lines) = added(n, &staged.join(rel))?;
                ("added", detail, lines)
            }
            (Some(o), None) => ("removed", what(o), Vec::new()),
            (Some(o), Some(n)) if !same(o, n) => {
                let (detail, lines) = changed(o, n, &template.join(rel), &staged.join(rel))?;
                ("changed", detail, lines)
            }
            _ => continue,
        };
        any = true;
        writeln!(out, "  {word:<8} {}{detail}", plain(&shown(key))).map_err(w)?;
        for line in lines {
            writeln!(out, "    {}", plain(&line)).map_err(w)?;
        }
    }
    Ok(any)
}

/// Whether two entries hold the same, owners and groups aside.
fn same(a: &Entry, b: &Entry) -> bool {
    match (a, b) {
        (
            Entry::File {
                mode: m1,
                sha256: s1,
                ..
            },
            Entry::File {
                mode: m2,
                sha256: s2,
                ..
            },
        ) => m1 == m2 && s1 == s2,
        (Entry::Dir { mode: m1, .. }, Entry::Dir { mode: m2, .. }) => m1 == m2,
        (Entry::Link { target: t1 }, Entry::Link { target: t2 }) => t1 == t2,
        (Entry::Absent, Entry::Absent) => true,
        _ => false,
    }
}

/// What an entry is, as a suffix: ` (folder)`, ` (link to <target>)`, nothing for a file.
fn what(e: &Entry) -> String {
    match e {
        Entry::File { .. } => String::new(),
        Entry::Dir { .. } => " (folder)".into(),
        Entry::Link { target } => format!(" (link to {target})"),
        Entry::Absent => " (absent)".into(),
    }
}

/// An added entry's suffix and its lines (a text file's content, each `+ `).
fn added(e: &Entry, path: &Path) -> Result<(String, Vec<String>), String> {
    match e {
        Entry::File { sha256, .. } => match shown_text(path, sha256)? {
            Shown::Text(text) => Ok((String::new(), line_diff("", &text))),
            other => Ok((other.suffix(), Vec::new())),
        },
        _ => Ok((what(e), Vec::new())),
    }
}

/// A changed entry's suffix and its lines (a text file's changed lines, `- ` and `+ `).
fn changed(
    o: &Entry,
    n: &Entry,
    old_path: &Path,
    new_path: &Path,
) -> Result<(String, Vec<String>), String> {
    match (o, n) {
        (
            Entry::File {
                mode: m1,
                sha256: s1,
                ..
            },
            Entry::File {
                mode: m2,
                sha256: s2,
                ..
            },
        ) => {
            let mut detail = String::new();
            if m1 != m2 {
                detail.push_str(&format!(" (mode {m1:04o} to {m2:04o})"));
            }
            if s1 == s2 {
                return Ok((detail, Vec::new()));
            }
            match (shown_text(old_path, s1)?, shown_text(new_path, s2)?) {
                (Shown::Text(a), Shown::Text(b)) => Ok((detail, line_diff(&a, &b))),
                (a, b) => {
                    let suffix = if matches!(a, Shown::Binary) || matches!(b, Shown::Binary) {
                        Shown::Binary.suffix()
                    } else {
                        Shown::Large.suffix()
                    };
                    detail.push_str(&suffix);
                    Ok((detail, Vec::new()))
                }
            }
        }
        (Entry::Link { target: a }, Entry::Link { target: b }) => {
            Ok((format!(" (link to {a}, now to {b})"), Vec::new()))
        }
        _ => Ok((
            format!(" ({}, was {})", kind_word(n), kind_word(o)),
            Vec::new(),
        )),
    }
}

fn kind_word(e: &Entry) -> String {
    match e {
        Entry::File { .. } => "a file".into(),
        Entry::Dir { .. } => "a folder".into(),
        Entry::Link { target } => format!("a link to {target}"),
        Entry::Absent => "absent".into(),
    }
}

/// How a file's content is shown.
enum Shown {
    Text(String),
    Binary,
    Large,
}

impl Shown {
    fn suffix(&self) -> String {
        match self {
            Shown::Text(_) => String::new(),
            Shown::Binary => " (binary)".into(),
            Shown::Large => " (large)".into(),
        }
    }
}

/// The file at `path` (never followed, never anything but a regular file), as it is shown: its
/// text, if it is UTF-8 and at most [`SHOWN_FILE`] bytes, and only if it is still what was hashed
/// (`sha256`), so what is shown is what is accepted.
fn shown_text(path: &Path, sha256: &str) -> Result<Shown, String> {
    use nix::fcntl::OFlag;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let err = |why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(path)
        .map_err(|e| err(&e))?;
    if !file.metadata().map_err(|e| err(&e))?.is_file() {
        return Err(err(&"changed while it was read: run accept config again"));
    }
    let mut bytes = Vec::new();
    file.take(SHOWN_FILE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| err(&e))?;
    if bytes.len() > SHOWN_FILE {
        return Ok(Shown::Large);
    }
    if crate::fingerprint::sha256_hex(&bytes) != sha256 {
        return Err(err(&"changed while it was read: run accept config again"));
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(Shown::Text(text)),
        Err(_) => Ok(Shown::Binary),
    }
}

/// The lines of `new` not in `old` (`+ `) and of `old` not in `new` (`- `), in order: the
/// longest common subsequence of lines kept out, the common start and end first trimmed.
fn line_diff(old: &str, new: &str) -> Vec<String> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let mut lines = Vec::new();
    if a.len().saturating_mul(b.len()) > DIFF_CELLS {
        lines.extend(a.iter().map(|l| format!("- {l}")));
        lines.extend(b.iter().map(|l| format!("+ {l}")));
        return lines;
    }
    // lcs[i][j]: the longest common subsequence of a[i..] and b[j..].
    let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            i += 1;
            j += 1;
        } else if i < a.len() && (j == b.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
            lines.push(format!("- {}", a[i]));
            i += 1;
        } else {
            lines.push(format!("+ {}", b[j]));
            j += 1;
        }
    }
    lines
}

/// A fresh nonce: 16 bytes from `/dev/urandom`, as 32 lowercase hex characters.
fn nonce() -> Result<String, String> {
    crate::state::random_hex()
        .map_err(|e| format!("reading /dev/urandom for the accept request's nonce: {e}"))
}

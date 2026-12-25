//! The one install path every `init` subcommand writes through: the folders on the way checked
//! with `lstat`, the file or the diff shown, `[y/N]` asked when R2 says to, and an atomic write
//! (a temporary file in the same folder or one above it, `fsync`, rename, `fsync` of the folder).
//! Nothing here follows a link or writes through one, and a temporary file is removed on every
//! error.

use crate::commands::plain;
use std::fs;
use std::io::{BufRead, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// The most an input or an installed file may hold.
pub const MAX_BYTES: u64 = 1024 * 1024;

pub struct Target<'a> {
    /// `/` in production; a test's folder in tests. Not itself checked.
    pub base: &'a Path,
    /// Who the folders and files must belong to: 0, or the test's uid.
    pub owner: u32,
}

pub enum Confirm<'a> {
    /// Standard input is a terminal: ask.
    Ask(&'a mut dyn BufRead),
    /// It is not: a new file is written, a change is refused.
    NoTerminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    Written,
    Unchanged,
    Declined,
}

/// Check every folder of `folders` (a path relative to `t.base`), from the top: it must be a
/// folder (by `lstat`, so not a link), owned by `t.owner`, and writable by neither group nor
/// others. A missing one is made with `make` (its mode, applied exactly, whatever the umask) when
/// that is `Some`; with `None` a missing folder ends the check and the answer is `Ok(false)`.
/// `Ok(true)` when every folder exists and passes.
pub(crate) fn check_folders(t: &Target, folders: &Path, make: Option<u32>) -> Result<bool, String> {
    let mut path = t.base.to_path_buf();
    for c in folders.components() {
        match c {
            Component::Normal(name) => path.push(name),
            Component::CurDir => continue,
            _ => {
                return Err(format!(
                    "{} is not a path below the base folder: this is a bug in factoryctl.",
                    folders.display()
                ));
            }
        }
        let shown = path.display().to_string();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(mode) = make else {
                    return Ok(false);
                };
                make_folder(&path, mode, t.owner)?;
                fs::symlink_metadata(&path).map_err(|e| {
                    format!("Cannot read {shown} after making it: {e}. Check the folder above it.")
                })?
            }
            Err(e) => {
                return Err(format!(
                    "Cannot read {shown}: {e}. Check it and the folders above it."
                ));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(format!(
                "{shown} is a link: init never follows or writes through a link. Replace it with \
                 a real folder owned by root (`sudo rm {shown}`, then run this again)."
            ));
        }
        if !meta.is_dir() {
            return Err(format!(
                "{shown} is not a folder: move it away (`sudo mv {shown} {shown}.old`), then run \
                 this again."
            ));
        }
        if meta.uid() != t.owner {
            return Err(format!(
                "{shown} is owned by uid {}, not {}: whoever owns it could change what is \
                 installed in it. Make it root's: `sudo chown root:root {shown}`.",
                meta.uid(),
                t.owner
            ));
        }
        if meta.mode() & 0o022 != 0 {
            return Err(format!(
                "{shown} can be written by its group or by others (mode {:04o}): a user other \
                 than root could change what is installed in it. `sudo chmod go-w {shown}`.",
                meta.mode() & 0o7777
            ));
        }
    }
    Ok(true)
}

fn make_folder(path: &Path, mode: u32, owner: u32) -> Result<(), String> {
    make_folder_with(path, mode, owner, &|| {})
}

/// Makes the folder `path` with `mode`, then sets the mode exactly (whatever the umask took
/// away) on a descriptor opened as a folder without following a link, after checking it is
/// `owner`'s: a path swapped for a link after the `mkdir` is refused, never written through.
/// `after_mkdir` runs between the two: a test's swap.
pub fn make_folder_with(
    path: &Path,
    mode: u32,
    owner: u32,
    after_mkdir: &dyn Fn(),
) -> Result<(), String> {
    let shown = path.display();
    // The mode is given at creation, so the folder is never briefly the umask's.
    fs::DirBuilder::new().mode(mode).create(path).map_err(|e| {
        format!(
            "Cannot make the folder {shown}: {e}. Check the folder above it, then run this again."
        )
    })?;
    after_mkdir();
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| {
            format!(
                "Cannot open the folder {shown} just made (a link or not a folder is refused): {e}. \
                 Remove it (`sudo rm -r {shown}`), then run this again."
            )
        })?;
    let m = f
        .metadata()
        .map_err(|e| format!("Cannot read {shown}: {e}. Check it and the folders above it."))?;
    if !m.is_dir() || m.uid() != owner {
        return Err(format!(
            "{shown} is owned by uid {}, not {owner}, right after it was made: someone else is \
             at work in that folder. Check it and run this again.",
            m.uid()
        ));
    }
    f.set_permissions(fs::Permissions::from_mode(mode)).map_err(|e| {
        format!("Cannot set the mode of {shown} to {mode:04o}: {e}. Set it by hand (`sudo chmod {mode:04o} {shown}`).")
    })
}

fn folder_of(rel: &Path) -> &Path {
    rel.parent().unwrap_or(Path::new(""))
}

/// The file at `base/rel` as text, if any: a regular file, not a link, at most 1 MiB, UTF-8. The
/// folders on the way are checked too (none are made).
pub fn read_installed(t: &Target, rel: &Path) -> Result<Option<String>, String> {
    if !check_folders(t, folder_of(rel), None)? {
        return Ok(None);
    }
    let path = t.base.join(rel);
    let shown = path.display().to_string();
    match fs::symlink_metadata(&path) {
        Ok(_) => read_regular(&path, &format!("The installed file {shown}")).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Cannot read {shown}: {e}.")),
    }
}

/// The builds' folder under the base.
fn builds_dir(t: &Target) -> PathBuf {
    t.base.join("etc/factoryctl/builds")
}

/// Every installed config other than `build`'s can be read (0.4.0, #80): `init` works beside
/// another build's config, never beside one that cannot be read, since the builds could not be
/// kept apart. `Err` names the file, with `nothing` (what was not done) at the end.
pub fn others_readable(t: &Target, build: &str, nothing: &str) -> Result<(), String> {
    let dir = builds_dir(t);
    crate::config::load_others(&dir, build)
        .map(|_| ())
        .map_err(|e| format!("{}. {nothing}", crate::config::other_unreadable(&dir, &e)))
}

/// `cfg` kept apart from every other installed config by what the configs show (0.4.0, choice 8,
/// #85; [`others_apart`](crate::config::others_apart)), in the words `run`, the root step and
/// `doctor` use, with `nothing` at the end.
pub fn apart_from_others(
    t: &Target,
    cfg: &crate::config::BuildConfig,
    nothing: &str,
) -> Result<(), String> {
    crate::config::others_apart(&builds_dir(t), cfg)
        .map(|_| ())
        .map_err(|e| format!("{e}. {nothing}"))
}

/// Where the config of `build` is installed, relative to the base.
pub fn config_rel(build: &str) -> PathBuf {
    Path::new("etc/factoryctl/builds").join(format!("{build}.toml"))
}

/// The installed config of `build` (`<base>/etc/factoryctl/builds/<build>.toml`), read through
/// [`read_installed`] (the folders checked, no link followed, a size cap, no blocking on a pipe)
/// and then the config's own validation. "Not installed" and "installed but invalid" are told
/// apart, after [`others_readable`]; then the other configs are kept apart from it
/// ([`apart_from_others`]).
pub fn load_installed_build(t: &Target, build: &str) -> Result<crate::config::BuildConfig, String> {
    load_installed_text(t, build).map(|(_, cfg)| cfg)
}

/// [`load_installed_build`], with the text it was read from.
pub fn load_installed_text(
    t: &Target,
    build: &str,
) -> Result<(String, crate::config::BuildConfig), String> {
    others_readable(t, build, "Nothing was written.")?;
    let rel = config_rel(build);
    let shown = t.base.join(&rel);
    let Some(text) = read_installed(t, &rel)? else {
        return Err(format!(
            "The config of {build} is not installed ({} is missing). Install it first: sudo \
             factoryctl init config file|ask {build}.",
            shown.display()
        ));
    };
    let cfg = crate::config::parse_build(build, &text, &shown).map_err(|e| {
        format!(
            "The config of {build} is installed but invalid: {e}. Correct it (sudo factoryctl \
             init config file {build} <file> installs a corrected one); nothing was written."
        )
    })?;
    apart_from_others(t, &cfg, "Nothing was written.")?;
    Ok((text, cfg))
}

/// Reads `<file>`: a regular file (`lstat`, not a link, not a FIFO), at most 1 MiB, UTF-8.
pub fn read_input(path: &Path) -> Result<String, String> {
    read_regular(path, &format!("The file {}", path.display()))
}

fn read_regular(path: &Path, what: &str) -> Result<String, String> {
    let shown = path.display().to_string();
    let meta = fs::symlink_metadata(path).map_err(|e| cannot_read(&shown, &e))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "{what} is a link: init never follows a link. Name the file itself."
        ));
    }
    if !meta.is_file() {
        return Err(format!(
            "{what} is not a regular file (a folder, a pipe or a device): name a regular file."
        ));
    }
    // O_NOFOLLOW and O_NONBLOCK so that a file swapped for a link or a pipe after the check
    // neither redirects the read nor blocks it; the open file is then checked again.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| cannot_read(&shown, &e))?;
    let meta = file.metadata().map_err(|e| cannot_read(&shown, &e))?;
    if !meta.is_file() {
        return Err(format!(
            "{what} is not a regular file: name a regular file."
        ));
    }
    let too_big = || {
        format!(
            "{what} is larger than 1 MiB: a config is a few kilobytes. Check that it is the right file."
        )
    };
    if meta.len() > MAX_BYTES {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| cannot_read(&shown, &e))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(too_big());
    }
    String::from_utf8(bytes).map_err(|_| {
        format!(
            "{what} is not UTF-8 text: save it as UTF-8 (no other encoding), then run this again."
        )
    })
}

/// The sentence for a read that failed: what failed and what to check.
fn cannot_read(shown: &str, e: &std::io::Error) -> String {
    format!(
        "Cannot read {shown}: {e}. Check that it exists and that this user may read it, then run \
         this again."
    )
}

/// Whether the installed file is owned by `t.owner` with mode exactly 0644.
fn owner_and_mode_right(t: &Target, path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.uid() == t.owner && m.mode() & 0o7777 == 0o644)
}

/// Install `text` at `base/rel` (root-owned, 0644) under R2: check every folder below `base`
/// (making missing ones 0755), show the file or the diff, ask when R2 says to, write atomically.
/// `old_note` is printed above the diff when the caller found the old file invalid.
pub fn install_file(
    t: &Target,
    rel: &Path,
    text: &str,
    old_note: Option<&str>,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    install_file_in(t, rel, text, old_note, confirm, out, None)
}

/// [`install_file`], with the temporary file written in `tmp_folder` (relative to `base`, a
/// folder above the file's own) and renamed into place, so a crash never leaves a second entry
/// in the file's folder. `None` writes it in the file's own folder.
pub fn install_file_in(
    t: &Target,
    rel: &Path,
    text: &str,
    old_note: Option<&str>,
    confirm: &mut Confirm,
    out: &mut dyn Write,
    tmp_folder: Option<&Path>,
) -> Result<Installed, String> {
    let how = How {
        old_note,
        tmp_folder,
        edited: None,
    };
    install(t, rel, text, &how, confirm, out)
}

/// What the new text of an edit was made from, and what must hold until it is in place.
pub struct Edited<'a> {
    /// The installed text that was edited.
    pub old: &'a str,
    /// Asked just before the file is replaced; an `Err` leaves it as it is.
    pub still: &'a dyn Fn() -> Result<(), String>,
}

/// [`install_file`] for an edit of the installed file: refused when that file is not, or no
/// longer, the text that was edited.
pub fn install_edit(
    t: &Target,
    rel: &Path,
    text: &str,
    edited: &Edited,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    let how = How {
        old_note: None,
        tmp_folder: None,
        edited: Some(edited),
    };
    install(t, rel, text, &how, confirm, out)
}

/// How [`install`] differs between its callers.
struct How<'a> {
    old_note: Option<&'a str>,
    tmp_folder: Option<&'a Path>,
    edited: Option<&'a Edited<'a>>,
}

fn install(
    t: &Target,
    rel: &Path,
    text: &str,
    how: &How,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    let tmp_folder = how.tmp_folder;
    if let Some(tf) = tmp_folder
        && !folder_of(rel).starts_with(tf)
    {
        return Err(format!(
            "{} is not a folder above {}: this is a bug in factoryctl.",
            tf.display(),
            rel.display()
        ));
    }
    let path = t.base.join(rel);
    let shown = path.display().to_string();
    let werr = |e: std::io::Error| format!("Cannot write to the terminal: {e}.");
    // Read first, before any folder is made, so a refusal leaves nothing behind.
    let old = read_installed(t, rel)?;
    let changed = || {
        format!(
            "{shown} was changed by someone else in the meantime. That change is kept, and \
             nothing was changed here: run this again."
        )
    };
    if how.edited.is_some_and(|e| old.as_deref() != Some(e.old)) {
        return Err(changed());
    }
    match &old {
        Some(old) if old == text && owner_and_mode_right(t, &path) => {
            writeln!(out, "{shown} is unchanged.").map_err(werr)?;
            return Ok(Installed::Unchanged);
        }
        Some(old) if old == text => {
            // The text is right but the file is not what init installs: rewrite it (R2).
            let (uid, mode) = fs::symlink_metadata(&path)
                .map(|m| (m.uid(), m.mode() & 0o7777))
                .unwrap_or((u32::MAX, 0));
            writeln!(
                out,
                "{shown} has the right text, but is owned by uid {uid} with mode {mode:04o}; it \
                 is installed owned by uid {} with mode 0644.",
                t.owner
            )
            .map_err(werr)?;
        }
        Some(old) => {
            if let Some(note) = how.old_note {
                writeln!(out, "{note}").map_err(werr)?;
            }
            writeln!(out, "Changes to {shown}:\n{}", diff(old, text)).map_err(werr)?;
        }
        None => {
            writeln!(out, "New file {shown}:\n{}", plain(text)).map_err(werr)?;
        }
    }
    match (confirm, old.is_some()) {
        (Confirm::NoTerminal, true) => {
            return Err(format!(
                "{shown} exists and differs, and there is no terminal to ask at: run this at a \
                 terminal, so the change is shown and asked about. {shown} was not written."
            ));
        }
        (Confirm::NoTerminal, false) => {}
        (Confirm::Ask(input), existing) => {
            let verb = if existing { "Replace" } else { "Write" };
            write!(out, "{verb} {shown}? [y/N] ").map_err(werr)?;
            out.flush().map_err(werr)?;
            let mut line = String::new();
            let n = input
                .read_line(&mut line)
                .map_err(|e| format!("Cannot read the answer: {e}."))?;
            let yes = n > 0 && matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes");
            if n == 0 {
                writeln!(out).map_err(werr)?;
            }
            if !yes {
                writeln!(out, "{shown} was not written.").map_err(werr)?;
                return Ok(Installed::Declined);
            }
        }
    }
    check_folders(t, folder_of(rel), Some(0o755))?;
    // The question may have waited for hours: the file must still be what was shown.
    let last_look = || {
        if let Some(edited) = how.edited {
            (edited.still)().map_err(|why| format!("{why}. {shown} was not changed."))?;
        }
        match read_installed(t, rel)? == old {
            true => Ok(()),
            false => Err(changed()),
        }
    };
    let tmp_folder = tmp_folder.map(|tf| t.base.join(tf));
    write_atomic(&path, text, tmp_folder.as_deref(), &last_look)?;
    writeln!(out, "Wrote {shown}.").map_err(werr)?;
    Ok(Installed::Written)
}

/// A temporary file in the same folder, or in `tmp_folder` above it (never through a link),
/// `fsync`, rename, `fsync` of the folder. The temporary is removed on every error. `last_look` is
/// asked just before the rename; its `Err` leaves the file as it is.
fn write_atomic(
    path: &Path,
    text: &str,
    tmp_folder: Option<&Path>,
    last_look: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    let shown = path.display().to_string();
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(format!(
            "{shown} has no folder or no name: this is a bug in factoryctl."
        ));
    };
    let mut tmp_name = std::ffi::OsString::from(".");
    if tmp_folder.is_some() {
        // Named after the file's folder too: one temporary name per target in a shared folder.
        if let Some(own) = folder.file_name() {
            tmp_name.push(own);
            tmp_name.push(".");
        }
    }
    tmp_name.push(name);
    tmp_name.push(format!(".tmp.{}", std::process::id()));
    let tmp: PathBuf = tmp_folder.unwrap_or(folder).join(tmp_name);
    // The temporary file is removed only when this run made it: `create_new` failing means the
    // name was taken by something else, which is left alone.
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&tmp)
        .map_err(|e| {
            format!(
                "Cannot make the temporary file {}: {e}. If it is left over from an earlier \
                 run, remove it (`sudo rm {}`), then run this again.",
                tmp.display(),
                tmp.display()
            )
        })?;
    let result = (|| {
        f.write_all(text.as_bytes()).map_err(|e| {
            format!(
                "Cannot write {}: {e}. Check the disk's free space, then run this again.",
                tmp.display()
            )
        })?;
        f.set_permissions(fs::Permissions::from_mode(0o644))
            .map_err(|e| {
                format!(
                    "Cannot set the mode of {}: {e}. Run this again.",
                    tmp.display()
                )
            })?;
        f.sync_all().map_err(|e| {
            format!(
                "Cannot sync {}: {e}. Check the disk, then run this again.",
                tmp.display()
            )
        })?;
        last_look()?;
        fs::rename(&tmp, path).map_err(|e| {
            format!(
                "Cannot move the new file onto {shown}: {e}. Check the folder, then run this again."
            )
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        return result;
    }
    // After the rename the file is in place: a failure here says so, and is not a failed write.
    // The rename changed both folders when the temporary file was in another: sync each.
    let mut synced = vec![folder];
    if let Some(tf) = tmp_folder
        && tf != folder
    {
        synced.push(tf);
    }
    for f in synced {
        fs::File::open(f)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| {
                format!(
                    "{shown} was written, but syncing {} failed: {e}. The file is in place; it \
                     may be lost if the machine stops before the disk catches up (run `sync`).",
                    f.display()
                )
            })?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Same,
    Del,
    Add,
}

/// The most lines either file may have for [`diff`] to compare them line by line.
pub const DIFF_MAX_LINES: usize = 2000;

/// git's marker for a last line with no newline.
const NO_NEWLINE: &str = "\\ No newline at end of file";

/// A line diff of `old` against `new`: lines prefixed ` `, `-`, `+`, three lines of context
/// around each change, `@@` where unchanged lines are left out, a removal before the addition
/// that replaces it. A last line with no newline is followed by git's `\ No newline at end of
/// file`, so a change of the trailing newline alone is visible. Above [`DIFF_MAX_LINES`] lines in
/// either file nothing is compared: both files are printed whole under `--- old` and `+++ new`.
/// Longest common subsequence on lines, quadratic, which the cap bounds.
pub fn diff(old: &str, new: &str) -> String {
    let a: Vec<&str> = old.split_inclusive('\n').collect();
    let b: Vec<&str> = new.split_inclusive('\n').collect();
    if a.len() > DIFF_MAX_LINES || b.len() > DIFF_MAX_LINES {
        return whole_files(&a, &b);
    }
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut ops: Vec<(Op, &str)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            ops.push((Op::Same, a[i]));
            i += 1;
            j += 1;
        } else if i < n && (j == m || lcs[i + 1][j] >= lcs[i][j + 1]) {
            ops.push((Op::Del, a[i]));
            i += 1;
        } else {
            ops.push((Op::Add, b[j]));
            j += 1;
        }
    }
    const CONTEXT: usize = 3;
    let shown: Vec<bool> = (0..ops.len())
        .map(|k| {
            let lo = k.saturating_sub(CONTEXT);
            let hi = (k + CONTEXT + 1).min(ops.len());
            ops[lo..hi].iter().any(|(op, _)| *op != Op::Same)
        })
        .collect();
    let mut out = String::new();
    let mut skipped = false;
    for (k, (op, line)) in ops.iter().enumerate() {
        if !shown[k] {
            skipped = true;
            continue;
        }
        if skipped {
            out.push_str("@@\n");
            skipped = false;
        }
        out.push(match op {
            Op::Same => ' ',
            Op::Del => '-',
            Op::Add => '+',
        });
        push_line(&mut out, line);
    }
    out
}

/// `line` as the diff shows it: control characters removed, a newline added, and the marker
/// under it when the file's last line has none.
fn push_line(out: &mut String, line: &str) {
    out.push_str(&plain(line.trim_end_matches('\n')));
    out.push('\n');
    if !line.ends_with('\n') {
        out.push_str(NO_NEWLINE);
        out.push('\n');
    }
}

/// Both files, whole, for a diff too large to compare.
fn whole_files(old: &[&str], new: &[&str]) -> String {
    let mut out = String::from("--- old\n");
    for line in old {
        push_line(&mut out, line);
    }
    out.push_str("+++ new\n");
    for line in new {
        push_line(&mut out, line);
    }
    out
}

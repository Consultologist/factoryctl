//! `factoryctl log show|follow <build>` and `factoryctl events <build>`: read-only views of
//! `driver.log`. Neither changes anything; stopping them never affects the build.

use super::{not_readable, plain};
use crate::events::{Envelope, FORMAT, render_text};
use crate::gate::run::Clock;
use crate::state::StatePaths;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The default for `--lines`.
pub const DEFAULT_LINES: usize = 20;

/// A file read from an offset on: the complete lines written since the last poll. A partial last
/// line waits for its newline, unless the file is replaced or removed first: then the old file's
/// last line is given as it stands, before the new file's lines.
pub struct Tail {
    path: PathBuf,
    /// The file being read, kept open so that what is left of it can be read after the path
    /// names another file.
    file: Option<File>,
    /// (device, inode) of `file`.
    ident: Option<(u64, u64)>,
    offset: u64,
}

impl Tail {
    pub fn new(path: &Path) -> Tail {
        Tail {
            path: path.to_path_buf(),
            file: None,
            ident: None,
            offset: 0,
        }
    }

    /// The new complete lines. A file that does not exist (yet) has none. A file that is another
    /// one than before (another device or inode, however long) or shorter than the offset was
    /// replaced, and is read from its start; the old file's rest, an unterminated last line
    /// included, comes first.
    pub fn poll(&mut self) -> io::Result<Vec<String>> {
        let opened = match File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(self.finish()),
            Err(e) => return Err(e),
        };
        let meta = opened.metadata()?;
        let ident = (meta.dev(), meta.ino());
        let mut lines = Vec::new();
        if self.file.is_some() && self.ident != Some(ident) {
            lines = self.finish();
        }
        // A first open, or a file shorter than what was read (truncated in place): from the start.
        if self.file.is_none() || meta.len() < self.offset {
            self.offset = 0;
        }
        self.file = Some(opened);
        self.ident = Some(ident);
        lines.extend(self.read_complete()?);
        Ok(lines)
    }

    /// What is left of the file read last, an unterminated last line included, and the file
    /// forgotten: for a switch to another log, and for a file that was removed.
    pub fn finish(&mut self) -> Vec<String> {
        let Some(mut file) = self.file.take() else {
            return Vec::new();
        };
        self.ident = None;
        let mut bytes = Vec::new();
        if file.seek(SeekFrom::Start(self.offset)).is_ok() {
            let _ = file.read_to_end(&mut bytes);
        }
        self.offset = 0;
        if bytes.is_empty() {
            return Vec::new();
        }
        let text = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        text.split(|&b| b == b'\n')
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .collect()
    }

    fn read_complete(&mut self) -> io::Result<Vec<String>> {
        let Some(file) = self.file.as_mut() else {
            return Ok(Vec::new());
        };
        file.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let Some(last) = bytes.iter().rposition(|&b| b == b'\n') else {
            return Ok(Vec::new());
        };
        self.offset += last as u64 + 1;
        Ok(bytes[..last]
            .split(|&b| b == b'\n')
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .collect())
    }
}

/// A failed write: a closed pipe (`| head`) ends the view quietly, anything else is an error.
pub(crate) fn wrote(r: io::Result<()>) -> Result<bool, String> {
    match r {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

/// What to do about a file that could not be read: nothing readable is said on `err`, and the
/// command still succeeds (it is not a failure of the view); any other problem is an error.
pub(crate) fn unreadable(
    file: &Path,
    user: &str,
    e: &io::Error,
    err: &mut dyn Write,
) -> Result<(), String> {
    if e.kind() == io::ErrorKind::PermissionDenied {
        writeln!(
            err,
            "factoryctl: {}: {}",
            file.display(),
            not_readable(user)
        )
        .map_err(|e| e.to_string())
    } else {
        Err(format!("{}: {e}", file.display()))
    }
}

/// Prints new lines until `stop` says so, polling each second.
pub(crate) fn follow_lines(
    tail: &mut Tail,
    clock: &dyn Clock,
    stop: &dyn Fn() -> bool,
    mut print: impl FnMut(&str) -> Result<bool, String>,
) -> Result<(), String> {
    loop {
        for line in tail
            .poll()
            .map_err(|e| format!("{}: {e}", tail.path.display()))?
        {
            if !print(&line)? {
                return Ok(());
            }
        }
        if stop() {
            return Ok(());
        }
        clock.sleep(Duration::from_secs(1));
    }
}

/// The events of `lines` that this version reads, and how many lines it did not.
fn parse(lines: &[String]) -> (Vec<Envelope>, usize) {
    let mut skipped = 0;
    let mut events = Vec::new();
    for l in lines.iter().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<Envelope>(l) {
            Ok(e) if e.format == FORMAT => events.push(e),
            _ => skipped += 1,
        }
    }
    (events, skipped)
}

fn text_line(line: &str) -> Option<String> {
    match serde_json::from_str::<Envelope>(line) {
        Ok(e) if e.format == FORMAT => Some(plain(&render_text(&e))),
        _ => None,
    }
}

/// `log show`: the last `lines` events as text. `follow` goes on with the new ones.
pub fn run(
    paths: &StatePaths,
    user: &str,
    lines: usize,
    follow: Option<(&dyn Clock, &dyn Fn() -> bool)>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let file = paths.driver_log();
    let mut tail = Tail::new(&file);
    let initial = match tail.poll() {
        Ok(l) => l,
        Err(e) => return unreadable(&file, user, &e, err),
    };
    let (events, skipped) = parse(&initial);
    if skipped > 0 {
        writeln!(
            err,
            "factoryctl: {skipped} lines of {} were not events this version understands; skipped",
            file.display()
        )
        .map_err(|e| e.to_string())?;
    }
    if initial.is_empty() && follow.is_none() {
        writeln!(err, "factoryctl: no events yet in {}", file.display())
            .map_err(|e| e.to_string())?;
    }
    for e in &events[events.len().saturating_sub(lines)..] {
        if !wrote(writeln!(out, "{}", plain(&render_text(e))))? {
            return Ok(());
        }
    }
    let Some((clock, stop)) = follow else {
        return Ok(());
    };
    follow_lines(&mut tail, clock, stop, |l| match text_line(l) {
        Some(t) => wrote(writeln!(out, "{t}").and_then(|()| out.flush())),
        None => Ok(true),
    })
}

fn field<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(serde_json::Value::as_str)
}

/// Where the current run starts in `lines`: the last `run_started`, or the first line of the
/// last run that has a `run_ended` and no `run_started` (the state folder could not be made,
/// exit 5), whichever is newer. `None` when there is no run in the file.
fn current_run_start(lines: &[String]) -> Option<usize> {
    use std::collections::{HashMap, HashSet};
    // One pass: the last run_started, each run's first line, the runs that have a run_started,
    // and the runs that ended.
    let mut started: Option<usize> = None;
    let mut first: HashMap<String, usize> = HashMap::new();
    let mut with_start: HashSet<String> = HashSet::new();
    let mut ended: Vec<(usize, String)> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else {
            continue;
        };
        let (Some(event), Some(run)) = (field(&v, "event"), field(&v, "run")) else {
            continue;
        };
        first.entry(run.to_string()).or_insert(i);
        match event {
            "run_started" => {
                started = Some(i);
                with_start.insert(run.to_string());
            }
            "run_ended" => ended.push((i, run.to_string())),
            _ => {}
        }
    }
    let orphan = ended
        .iter()
        .rev()
        .find(|(_, run)| !with_start.contains(run))
        .and_then(|(_, run)| first.get(run).copied());
    match (started, orphan) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// `events`: the current run's lines as they are, then each new line, as JSON lines.
pub fn events(
    paths: &StatePaths,
    user: &str,
    clock: &dyn Clock,
    stop: &dyn Fn() -> bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), String> {
    let file = paths.driver_log();
    let mut tail = Tail::new(&file);
    let initial = match tail.poll() {
        Ok(l) => l,
        Err(e) => return unreadable(&file, user, &e, err),
    };
    let start = current_run_start(&initial).unwrap_or(initial.len());
    for l in &initial[start..] {
        if !wrote(writeln!(out, "{l}"))? {
            return Ok(());
        }
    }
    wrote(out.flush())?;
    follow_lines(&mut tail, clock, stop, |l| {
        wrote(writeln!(out, "{l}").and_then(|()| out.flush()))
    })
}

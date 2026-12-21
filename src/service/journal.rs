//! The root step's decisions in factoryctl's own system journal (0.3.0, #94): the official record
//! of what it decided, which neither the driver user nor a session can change.
//!
//! One entry per request, written with journald's native protocol (systemd.io's "Native Journal
//! Protocol", named by sd_journal_print(3) of systemd 257): one datagram of `KEY=value` lines to
//! the namespace `factoryctl`'s socket, which only root can write to. Then the journal is asked to
//! save what it was sent (`journalctl --namespace=factoryctl --sync`, journalctl(1), 257), and the
//! entry is read back by an id of its own (`FACTORYCTL_ENTRY`), all within [`LIMIT`]. Only an entry
//! found with the same `MESSAGE`, factoryctl's identifier and journald's own `_UID=0` (a trusted
//! field, systemd.journal-fields(7), 257) counts as written: one refused, dropped, never stored, or
//! stored by anyone else is not.
//!
//! Every value is escaped as a control line's body is ([`escape_into`]), so no value holds a line
//! break and none can add a field. An entry names the build, the request, the decision, the
//! accepted entries (at most 20, then `and N more`, as the accepted line names them) and the
//! reason: never a secret or a file's content.

use super::escape_into;
use crate::service::wrapper::{Request, read_request_line};
use std::io::ErrorKind;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The namespace's native socket (`systemd-journald@.socket`'s `ListenDatagram=`, systemd 257).
pub const SOCKET: &str = "/run/systemd/journal.factoryctl/socket";
/// The journal's reader, by its root-owned absolute path.
pub const JOURNALCTL: &str = "/usr/bin/journalctl";
/// The namespace.
pub const NAMESPACE: &str = "factoryctl";
/// The entries' `SYSLOG_IDENTIFIER`.
pub const IDENTIFIER: &str = "factoryctl-root";
/// Sending, saving and reading back, in all.
pub const LIMIT: Duration = Duration::from_secs(5);
/// How long the read back waits before reading again when the entry is not there yet (#115).
pub const READ_AGAIN: Duration = Duration::from_millis(100);
/// The most reads of one entry: 40 reads with [`READ_AGAIN`] between them stay well inside
/// [`LIMIT`], which still bounds them.
pub const READS: usize = 40;
/// The most bytes of one datagram. An entry is a few kilobytes at most (its message is held to
/// [`MAX_MESSAGE`]); a larger one is refused, never sent through the native protocol's sealed
/// memfd, which this client does not use.
pub const MAX_DATAGRAM: usize = 32 * 1024;
/// The most bytes of an entry's `MESSAGE`: journalctl's JSON output shows a field over 4096
/// bytes as `null` unless `--all` is given (journalctl(1), 257); kept under it all the same.
pub const MAX_MESSAGE: usize = 3800;
/// The most bytes kept of journalctl's output when an entry is read back.
const MAX_READ: usize = 64 * 1024;

/// What the root step saw of the request it ran before: its line, peeked at on the connection
/// without reading it, so the service's own step still reads it whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    Session {
        area: String,
    },
    Update,
    Doctor,
    /// The line could not be seen, or is not a request: why.
    Unknown(String),
}

impl Seen {
    /// The request's word: `session`, `update`, `doctor` or `unknown`.
    pub fn word(&self) -> &'static str {
        match self {
            Seen::Session { .. } => "session",
            Seen::Update => "update",
            Seen::Doctor => "doctor",
            Seen::Unknown(_) => "unknown",
        }
    }
}

/// What the root step decided, as an entry names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decided {
    Ready,
    /// The accepted line's entries ([`super::root_step::summarise_changes`]'s lines, or `first
    /// baseline`, or `no change`).
    Accepted {
        names: Vec<String>,
    },
    Refused {
        reason: String,
    },
}

/// One entry: the build (when it was read), the request seen and the decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub build: Option<String>,
    pub request: Seen,
    pub decided: Decided,
}

/// One entry read back: the fields that decide whether it is ours, as journalctl gave them (a
/// field missing, or given as a list of values, is `None`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Found {
    pub entry: Option<Vec<u8>>,
    pub message: Option<Vec<u8>>,
    pub identifier: Option<Vec<u8>>,
    pub uid: Option<String>,
}

/// The journal, as the root step uses it: the real one in [`SystemJournal`], a fake in tests.
pub trait Journal {
    /// Sends `datagram` to the journal's socket, never waiting.
    fn send(&self, datagram: &[u8]) -> Result<(), String>;
    /// Asks the journal to save what it was sent, by `until`.
    fn sync(&self, until: Instant) -> Result<(), String>;
    /// The entries whose `FACTORYCTL_ENTRY` is `id`, by `until`.
    fn find(&self, id: &str, until: Instant) -> Result<Vec<Found>, String>;
    /// Waits `d` before the next read.
    fn pause(&self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// The system's journal namespace: its socket, and `journalctl` to save and read back.
#[derive(Debug, Clone)]
pub struct SystemJournal {
    pub socket: PathBuf,
    pub journalctl: PathBuf,
    pub namespace: String,
    pub max_datagram: usize,
}

impl SystemJournal {
    /// factoryctl's namespace, as installed.
    pub fn installed() -> Self {
        SystemJournal {
            socket: PathBuf::from(SOCKET),
            journalctl: PathBuf::from(JOURNALCTL),
            namespace: NAMESPACE.to_string(),
            max_datagram: MAX_DATAGRAM,
        }
    }
}

impl Journal for SystemJournal {
    fn send(&self, datagram: &[u8]) -> Result<(), String> {
        let shown = self.socket.display();
        if datagram.len() > self.max_datagram {
            return Err(format!(
                "the entry is {} bytes, more than the {} one datagram may hold: it was not sent",
                datagram.len(),
                self.max_datagram
            ));
        }
        let sock = UnixDatagram::unbound()
            .map_err(|e| format!("cannot make a socket to send the entry: {e}"))?;
        // Never waits: a journal that does not take the entry at once has not taken it.
        sock.set_nonblocking(true)
            .map_err(|e| format!("cannot make the socket non-blocking: {e}"))?;
        match sock.send_to(datagram, &self.socket) {
            Ok(n) if n == datagram.len() => Ok(()),
            Ok(n) => Err(format!(
                "only {n} of the entry's {} bytes were sent to {shown}",
                datagram.len()
            )),
            Err(e) => Err(match e.kind() {
                ErrorKind::NotFound => format!(
                    "no journal socket at {shown} (is systemd-journald@{}.socket enabled?)",
                    self.namespace
                ),
                ErrorKind::ConnectionRefused => format!("nothing listens on {shown}"),
                ErrorKind::WouldBlock => {
                    format!("the journal's socket {shown} is full: the entry was not sent")
                }
                ErrorKind::PermissionDenied => format!("{shown}: permission denied"),
                _ if e.raw_os_error() == Some(nix::libc::EMSGSIZE) => format!(
                    "the entry is {} bytes, too large for {shown}: it was not sent",
                    datagram.len()
                ),
                _ => format!("sending the entry to {shown}: {e}"),
            }),
        }
    }

    fn sync(&self, until: Instant) -> Result<(), String> {
        let args = [format!("--namespace={}", self.namespace), "--sync".into()];
        self.run(&args, until, "journalctl --sync").map(|_| ())
    }

    fn find(&self, id: &str, until: Instant) -> Result<Vec<Found>, String> {
        let args = [
            format!("--namespace={}", self.namespace),
            "--output=json".to_string(),
            "--output-fields=MESSAGE,SYSLOG_IDENTIFIER,_UID,FACTORYCTL_ENTRY".to_string(),
            "--all".to_string(),
            "--no-pager".to_string(),
            "--quiet".to_string(),
            format!("FACTORYCTL_ENTRY={id}"),
        ];
        let out = self.run(&args, until, "journalctl reading the entry back")?;
        // One JSON object per entry; any other line ("-- No entries --") is no entry.
        Ok(out
            .lines()
            .filter(|l| l.starts_with('{'))
            .map(found_in)
            .collect())
    }
}

impl SystemJournal {
    /// `journalctl` with `args`, done by `until`: its output, or why not.
    fn run(&self, args: &[String], until: Instant, what: &str) -> Result<String, String> {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!(
                "{what}: past the {} s limit before it ran",
                LIMIT.as_secs()
            ));
        }
        let ran = crate::doctor::sys::run_clean(&self.journalctl, args, what, left, MAX_READ)
            .map_err(|e| match e {
                crate::doctor::sys::Unfinished::TimedOut(_) => format!(
                    "{what} did not finish within the {} s limit",
                    LIMIT.as_secs()
                ),
                crate::doctor::sys::Unfinished::Failed(m) => m,
            })?;
        match ran.code {
            Some(0) => Ok(ran.stdout),
            code => {
                let code = code.map_or_else(|| "a signal".to_string(), |c| format!("exit {c}"));
                let mut said = String::new();
                escape_into(&mut said, ran.stderr.trim().as_bytes(), 300);
                Err(format!("{what} failed ({code}): {said}"))
            }
        }
    }
}

/// One entry of journalctl's JSON output. A field journalctl could not print as text is a list
/// of its bytes; a field the entry holds more than once is a list of values, never ours.
fn found_in(line: &str) -> Found {
    let Ok(serde_json::Value::Object(v)) = serde_json::from_str::<serde_json::Value>(line) else {
        return Found::default();
    };
    let bytes = |key: &str| -> Option<Vec<u8>> {
        match v.get(key)? {
            serde_json::Value::String(s) => Some(s.as_bytes().to_vec()),
            serde_json::Value::Array(items) => items
                .iter()
                .map(|b| b.as_u64().and_then(|b| u8::try_from(b).ok()))
                .collect(),
            _ => None,
        }
    };
    Found {
        entry: bytes("FACTORYCTL_ENTRY"),
        message: bytes("MESSAGE"),
        identifier: bytes("SYSLOG_IDENTIFIER"),
        uid: v.get("_UID").and_then(|u| u.as_str()).map(str::to_string),
    }
}

/// `text` escaped as a control line's body is, at most `limit` bytes, ended with `…` when cut.
fn escaped(text: &str, limit: usize) -> String {
    let mut out = String::new();
    if !escape_into(&mut out, text.as_bytes(), limit) {
        out.clear();
        escape_into(
            &mut out,
            text.as_bytes(),
            limit.saturating_sub('…'.len_utf8()),
        );
        out.push('…');
    }
    out
}

/// The most bytes of a field other than `MESSAGE`.
const MAX_FIELD: usize = 300;

/// How many changes an accept's names stand for: one per name, and the counts of `N entries too
/// long to show` and `and N more entries`; none for `first baseline` and `no change`.
fn changes_of(names: &[String]) -> u64 {
    names
        .iter()
        .map(|n| {
            let counted = |text: &str| text.parse::<u64>().ok();
            if n == "no change" || n.starts_with("first baseline") {
                0
            } else if let Some(k) = n
                .strip_prefix("and ")
                .and_then(|r| r.strip_suffix(" more entries"))
                .and_then(counted)
            {
                k
            } else {
                n.strip_suffix(" entries too long to show")
                    .or_else(|| n.strip_suffix(" entry too long to show"))
                    .and_then(counted)
                    .unwrap_or(1)
            }
        })
        .fold(0, u64::saturating_add)
}

impl Entry {
    /// The entry's `MESSAGE`: `<build>: <request>[ for area <a>]: <decision>`, escaped and at
    /// most [`MAX_MESSAGE`] bytes.
    pub fn message(&self) -> String {
        let build = self.build.as_deref().unwrap_or("(build not read)");
        let request = match &self.request {
            Seen::Session { area } => format!("session request for area {area}"),
            Seen::Unknown(why) => format!("unknown request ({why})"),
            other => format!("{} request", other.word()),
        };
        let decided = match &self.decided {
            Decided::Ready => "ready".to_string(),
            Decided::Accepted { names } => format!(
                "accepted {} changes: {}",
                changes_of(names),
                names.join(", ")
            ),
            Decided::Refused { reason } => format!("refused: {reason}"),
        };
        escaped(&format!("{build}: {request}: {decided}"), MAX_MESSAGE)
    }

    /// The datagram for this entry, with `id` as its `FACTORYCTL_ENTRY`: one `KEY=value` line
    /// for each field, every value escaped so that it holds no line break.
    pub fn datagram(&self, id: &str) -> Vec<u8> {
        let (decision, priority) = match &self.decided {
            Decided::Ready => ("ready", "6"),
            Decided::Accepted { .. } => ("accepted", "6"),
            Decided::Refused { .. } => ("refused", "4"),
        };
        let mut fields: Vec<(&str, String)> = vec![
            ("MESSAGE", self.message()),
            ("PRIORITY", priority.to_string()),
            ("SYSLOG_IDENTIFIER", IDENTIFIER.to_string()),
            ("FACTORYCTL_ENTRY", escaped(id, MAX_FIELD)),
        ];
        if let Some(build) = &self.build {
            fields.push(("FACTORYCTL_BUILD", escaped(build, MAX_FIELD)));
        }
        fields.push(("FACTORYCTL_REQUEST", self.request.word().to_string()));
        if let Seen::Session { area } = &self.request {
            fields.push(("FACTORYCTL_AREA", escaped(area, MAX_FIELD)));
        }
        fields.push(("FACTORYCTL_DECISION", decision.to_string()));
        if let Decided::Accepted { names } = &self.decided {
            fields.push(("FACTORYCTL_CHANGES", changes_of(names).to_string()));
        }
        let mut out = Vec::new();
        for (k, v) in fields {
            out.extend_from_slice(k.as_bytes());
            out.push(b'=');
            out.extend_from_slice(v.as_bytes());
            out.push(b'\n');
        }
        out
    }
}

/// Writes `entry` to `journal` and reads it back, within [`LIMIT`]: `Err` with why when it is not
/// known written.
pub fn record(journal: &dyn Journal, entry: &Entry) -> Result<(), String> {
    record_by(journal, entry, Instant::now() + LIMIT)
}

/// [`record`], by `until`: sent, saved, then found by its id with its message, factoryctl's
/// identifier and journald's own `_UID=0`. Past `until` at any step, it is not written.
///
/// An entry not found yet is read again, [`READ_AGAIN`] apart, at most [`READS`] times and never
/// past `until` (#115): the namespace's journald is socket-activated and stops when idle, and
/// `journalctl --sync` can answer before a journald that our entry has just started has stored it
/// (seen on the server, 2026-12-21). Only finding the entry, and checking it, counts as written; an
/// entry found but not ours to count is refused at once.
pub fn record_by(journal: &dyn Journal, entry: &Entry, until: Instant) -> Result<(), String> {
    let id = crate::state::random_hex()
        .map_err(|e| format!("cannot make the entry's id from /dev/urandom: {e}"))?;
    let datagram = entry.datagram(&id);
    journal.send(&datagram)?;
    let late = || {
        format!(
            "the journal did not save the entry and give it back within the {} s limit",
            LIMIT.as_secs()
        )
    };
    if Instant::now() >= until {
        return Err(late());
    }
    journal.sync(until)?;
    if Instant::now() >= until {
        return Err(late());
    }
    let mut reads = 0;
    let found: Vec<Found> = loop {
        // Only entries with our id: whatever else journalctl gave back is not ours.
        let found: Vec<Found> = journal
            .find(&id, until)?
            .into_iter()
            .filter(|f| f.entry.as_deref() == Some(id.as_bytes()))
            .collect();
        reads += 1;
        if Instant::now() > until {
            return Err(late());
        }
        if !found.is_empty() || reads >= READS || Instant::now() + READ_AGAIN >= until {
            break found;
        }
        journal.pause(READ_AGAIN);
    };
    let message = entry.message().into_bytes();
    let ours = found.iter().find(|f| f.message.as_ref() == Some(&message));
    let Some(f) = ours else {
        return Err(if found.is_empty() {
            format!(
                "the entry was sent, but the journal holds no entry with its id \
                 (FACTORYCTL_ENTRY={id}), read {reads} times"
            )
        } else {
            format!(
                "an entry with its id (FACTORYCTL_ENTRY={id}) is in the journal, but not with \
                 its message"
            )
        });
    };
    if f.identifier.as_deref() != Some(IDENTIFIER.as_bytes()) {
        return Err(format!(
            "the entry (FACTORYCTL_ENTRY={id}) is in the journal, but not under {IDENTIFIER}"
        ));
    }
    match f.uid.as_deref() {
        Some("0") => Ok(()),
        Some(uid) => Err(format!(
            "the entry (FACTORYCTL_ENTRY={id}) is in the journal, but written by user id {}, \
             not root",
            escaped(uid, MAX_FIELD)
        )),
        None => Err(format!(
            "the entry (FACTORYCTL_ENTRY={id}) is in the journal with no user id: it is not \
             known to be root's"
        )),
    }
}

/// What the request line at the start of `bytes` (the connection, peeked at) is: the wrapper's
/// own reading of a request line ([`read_request_line`]).
pub fn seen_in(bytes: &[u8]) -> Seen {
    let Some(end) = bytes.iter().position(|b| *b == b'\n') else {
        return Seen::Unknown("no whole request line".to_string());
    };
    let line = bytes.get(..=end).unwrap_or_default();
    match read_request_line(&mut &line[..]) {
        Ok((Request::Session { area, .. }, _)) => Seen::Session { area },
        Ok((Request::Update { .. }, _)) => Seen::Update,
        Ok((Request::Doctor { .. }, _)) => Seen::Doctor,
        Err(e) => Seen::Unknown(e),
    }
}

/// What the request on `fd`, the connection, is: its line peeked at (`MSG_PEEK`, never read, so
/// the service's own step reads it whole), waiting at most `wait` for the whole line to arrive.
pub fn seen_on(fd: BorrowedFd<'_>, wait: Duration) -> Seen {
    use nix::sys::socket::{MsgFlags, recv};
    let until = Instant::now() + wait;
    let mut buf = vec![0u8; crate::service::wrapper::MAX_REQUEST + 1];
    loop {
        let flags = MsgFlags::MSG_PEEK | MsgFlags::MSG_DONTWAIT;
        let why = match recv(fd.as_raw_fd(), &mut buf, flags) {
            Ok(n) => {
                let got = buf.get(..n).unwrap_or_default();
                if got.contains(&b'\n') || n == buf.len() {
                    return seen_in(got);
                }
                if n == 0 {
                    return Seen::Unknown("the connection closed before a request line".into());
                }
                "no whole request line".to_string()
            }
            Err(nix::errno::Errno::EAGAIN | nix::errno::Errno::EINTR) => {
                "no request line".to_string()
            }
            Err(e) => return Seen::Unknown(format!("the connection cannot be read: {e}")),
        };
        if Instant::now() >= until {
            return Seen::Unknown(format!("{why} within {} ms", wait.as_millis()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

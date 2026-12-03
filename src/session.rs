//! The driver's side of the session socket (docs/04, `factoryctl session`).
//!
//! The driver user connects to the build's root-owned socket; systemd starts `factoryctl
//! session` as the build user for the connection. The request is one line; the reply is lines.
//! A line starting `factoryctl: ` is a control line, every other line is output. The first line
//! is the root step's (`ready`, `accepted <nonce> <paths>` or `refused <reason>`), sent before
//! the session starts, so the session cannot write it. `<nonce>` (32 lowercase hex characters)
//! echoes the accept request's, so the driver can check the request it removes is the one the
//! root step used; `<paths>` is never blank (it may be `no change`). The last line (`exit <n>`,
//! or `refused`) is **advisory**: the session runs as the same user as the `factoryctl session`
//! wrapper and could write it. It decides whether the driver waits `wait_minutes` and the event's
//! reason word, and, from 0.2.0 (Task 14, decision 9), whether the owner's rulings can be marked
//! read: only `exit 0` (with a receipt when a ruling was unread) marks them. That relies on the
//! line: a session set on cheating could fake it (and its receipt), so it catches honest failures
//! (a crash, a limit, a lost login), not cheating, which the gate's other checks and the owner's
//! review still face. Merging stays the gate's, from GitHub. Every other line, control-shaped or
//! not, is output and goes to the log as it is.

use crate::events::SessionEndReason;
use crate::state::is_nonce;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Where each build's session socket is.
pub const SOCKET_DIR: &str = "/run/factoryctl";

/// How long connecting to the socket may take. A session itself has no timeout: it can run
/// for hours.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How often the driver looks at its watch (the stop file, a signal) while a session runs: the
/// read timeout on the session socket. The longest an `abort` or a signal waits to act.
pub const WATCH_EVERY: Duration = Duration::from_secs(2);

/// Why the driver ends a running session itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interrupt {
    /// `factoryctl stop abort` wrote `abort` to the stop file.
    Abort,
    /// The driver received SIGTERM or SIGINT.
    Signal,
}

impl Interrupt {
    /// The word for the session log's note.
    pub fn word(self) -> &'static str {
        match self {
            Interrupt::Abort => "abort",
            Interrupt::Signal => "signal",
        }
    }
}

/// How long `doctor` may stay silent before the driver gives up on it.
pub const DOCTOR_TIMEOUT: Duration = Duration::from_secs(120);

const CONTROL: &[u8] = b"factoryctl: ";

/// How a `doctor` error refused by the root step begins; the reason, as given, follows.
pub const DOCTOR_REFUSED: &str = "the doctor request was refused: ";

/// How a `doctor` error begins when the connection spent a pending accept request (one that
/// appeared after the caller looked): never a pass, and lasting, not a socket that may answer
/// later.
pub const DOCTOR_ACCEPTED: &str = "the doctor connection accepted the pending accept request ";

/// The most bytes kept of one doctor check line.
const DOCTOR_LINE_BYTES: usize = 64 * 1024;

/// The most bytes a control line holds, its `\n` included (docs/04, the reply): the session
/// service never writes a longer one, and the client holds no more of a line that may be one. A
/// longer line is output, streamed to the log in pieces as it arrives, never held whole.
pub const MAX_CONTROL_LINE: usize = 4096;

/// How a session's reply ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionReply {
    /// The last line was `factoryctl: exit <n>`. Only `Exited(0)` can mark rulings read (0.2.0,
    /// decision 9): the session could write the line itself.
    Exited(i32),
    /// The root step refused: the first line, sent before the session starts, so trusted.
    Refused(String),
    /// The last line was `factoryctl: refused <reason>` after a valid first line: advisory,
    /// since the session runs as the same user and could have written it. A failed session.
    LateRefused(String),
    /// The first line was not the root step's, or the connection closed (or failed) without
    /// a final exit or refused line: a failed session.
    Closed,
    /// The driver's watch said to stop (`stop abort`, or a signal): the driver shut the
    /// connection down both ways, which ends the session. No gate pass follows.
    Interrupted(Interrupt),
}

/// One session's reply, and what the root step accepted as a new baseline, if it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRun {
    pub reply: SessionReply,
    pub accepted: Option<Accepted>,
}

/// The root step's `accepted <nonce> <paths>`: the accept request's nonce it echoed, and the
/// paths it accepted (or `no change`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub nonce: String,
    pub paths: String,
}

/// Why a session call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// Nothing reached the service (no socket, a refused or timed-out connect, a request not
    /// sent or refused before sending): no session ran. Safe to try again.
    NotConnected(String),
    /// Something failed after the request was sent: a session may have run. Never retried.
    AfterConnect(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::NotConnected(e) | StartError::AfterConnect(e) => f.write_str(e),
        }
    }
}

/// Starts work as the build user. `SocketStarter` is the real one; tests script a fake.
pub trait SessionStarter {
    /// Runs one session of `area`, writing its output to `log` as it arrives. `watch` is called
    /// at least every [`WATCH_EVERY`] while the session runs; once it gives `Some`, the session
    /// is ended and the call returns `Interrupted`.
    fn session(
        &self,
        build: &str,
        area: &str,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
    ) -> Result<SessionRun, StartError>;
    /// The build user's side of `doctor`: its check lines and its exit code.
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String>;
}

/// The session socket client.
#[derive(Debug, Clone)]
pub struct SocketStarter {
    pub path: PathBuf,
}

/// The build's session socket: `/run/factoryctl/session-<build>.sock`.
pub fn socket_path(build: &str) -> PathBuf {
    Path::new(SOCKET_DIR).join(format!("session-{build}.sock"))
}

impl SocketStarter {
    pub fn for_build(build: &str) -> Self {
        SocketStarter {
            path: socket_path(build),
        }
    }

    /// Connects and sends `request`: `NotConnected` until it is sent, `AfterConnect` after
    /// ([`send_request`]).
    fn connect(&self, request: &str) -> Result<UnixStream, StartError> {
        let path = self.path.clone();
        let (tx, rx) = mpsc::channel();
        // std has no connect timeout for unix sockets: connect on a thread and stop waiting
        // after CONNECT_TIMEOUT (the thread ends when the connect does).
        thread::spawn(move || {
            let _ = tx.send(UnixStream::connect(&path));
        });
        let shown = self.path.display();
        let mut stream = match rx.recv_timeout(CONNECT_TIMEOUT) {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                return Err(StartError::NotConnected(format!(
                    "cannot connect to the session socket {shown}: {e}"
                )));
            }
            Err(_) => {
                return Err(StartError::NotConnected(format!(
                    "cannot connect to the session socket {shown}: no answer in {} seconds",
                    CONNECT_TIMEOUT.as_secs()
                )));
            }
        };
        send_request(&mut stream, request, &shown.to_string())?;
        Ok(stream)
    }
}

/// What sending a request needs of a connection: writing, and a write timeout.
pub trait Conn: Write {
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
}

impl Conn for UnixStream {
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_write_timeout(self, timeout)
    }
}

/// Sends `request` on a connected socket (`shown` names it in errors). Every failure before the
/// request is written and flushed is `NotConnected`: the service never read a whole request
/// line. Once it is, every later failure (clearing the write timeout included) is
/// `AfterConnect`: a session may be starting.
pub fn send_request(conn: &mut dyn Conn, request: &str, shown: &str) -> Result<(), StartError> {
    let sent = conn
        .set_write_timeout(Some(CONNECT_TIMEOUT))
        .and_then(|_| conn.write_all(request.as_bytes()))
        .and_then(|_| conn.flush());
    sent.map_err(|e| {
        StartError::NotConnected(format!(
            "cannot send the request to the session socket {shown}: {e}"
        ))
    })?;
    // From here the request was sent.
    conn.set_write_timeout(None).map_err(|e| {
        StartError::AfterConnect(format!(
            "the request was sent to the session socket {shown}, but clearing its write \
             timeout failed: {e}"
        ))
    })
}

/// A word of the request: not empty, and no whitespace or control characters, so a request
/// is always exactly one line of exactly its words.
fn check_word(what: &str, word: &str) -> Result<(), String> {
    if word.is_empty() || word.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!(
            "session request refused: the {what} {word:?} is empty or holds whitespace"
        ));
    }
    Ok(())
}

impl SocketStarter {
    /// `doctor` with the given read timeout (`DOCTOR_TIMEOUT` from the trait).
    pub fn doctor_within(
        &self,
        build: &str,
        timeout: Duration,
    ) -> Result<(Vec<String>, i32), String> {
        check_word("build", build)?;
        let stream = self
            .connect(&format!("doctor {build}\n"))
            .map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| format!("cannot set a read timeout on {}: {e}", self.path.display()))?;
        let mut lines = Vec::new();
        let mut partial = Vec::new();
        let mut sink = |bytes: &[u8]| -> io::Result<()> {
            // A check line is kept to its first DOCTOR_LINE_BYTES bytes: memory stays bounded.
            let room = DOCTOR_LINE_BYTES.saturating_sub(partial.len());
            let ends = bytes.ends_with(b"\n");
            let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
            partial.extend_from_slice(&body[..body.len().min(room)]);
            if ends {
                let line = std::mem::take(&mut partial);
                lines.push(String::from_utf8_lossy(&line).into_owned());
            }
            Ok(())
        };
        let outcome = read_reply(BufReader::new(stream), &mut sink, None)
            .map_err(|e| format!("reading the doctor reply from {}: {e}", self.path.display()))?;
        if let Some(e) = outcome.read_error {
            return Err(match e.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => format!(
                    "the build user's doctor gave no answer for {} seconds ({})",
                    timeout.as_secs_f64(),
                    self.path.display()
                ),
                _ => format!("reading the doctor reply from {}: {e}", self.path.display()),
            });
        }
        // The root step accepted a pending accept request on this connection (one written
        // after the caller found none pending): the baseline changed, and the driver did not
        // log it. Never a pass, whatever the exit code.
        if let Some(a) = outcome.run.accepted {
            return Err(format!(
                "{DOCTOR_ACCEPTED}{} ({}): the change is accepted, but the driver's log does \
                 not show it; run factoryctl accept config {build} again if the next session \
                 refuses",
                a.nonce, a.paths
            ));
        }
        match outcome.run.reply {
            // An exit counts only after a valid first line, which reached the sink first.
            SessionReply::Exited(code) => {
                if !lines.is_empty() {
                    lines.remove(0);
                }
                Ok((lines, code))
            }
            SessionReply::Refused(reason) | SessionReply::LateRefused(reason) => {
                Err(format!("{DOCTOR_REFUSED}{reason}"))
            }
            SessionReply::Closed | SessionReply::Interrupted(_) => Err(format!(
                "the build user's doctor ended without an exit line ({})",
                self.path.display()
            )),
        }
    }
}

impl SessionStarter for SocketStarter {
    fn session(
        &self,
        build: &str,
        area: &str,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
    ) -> Result<SessionRun, StartError> {
        check_word("build", build).map_err(StartError::NotConnected)?;
        check_word("area", area).map_err(StartError::NotConnected)?;
        let stream = self.connect(&format!("session {build} {area}\n"))?;
        // From here the request was sent: a session may be running.
        let shown = self.path.display();
        // The read wakes every WATCH_EVERY to look at the watch; a second handle shuts the
        // connection down when it says to stop.
        stream.set_read_timeout(Some(WATCH_EVERY)).map_err(|e| {
            StartError::AfterConnect(format!("cannot set a read timeout on {shown}: {e}"))
        })?;
        let hangup = stream.try_clone().map_err(|e| {
            StartError::AfterConnect(format!("cannot keep a second handle on {shown}: {e}"))
        })?;
        // Opened only once connected: an unreachable socket leaves no empty log.
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log)
            .map_err(|e| {
                StartError::AfterConnect(format!(
                    "cannot open the session log {}: {e}",
                    log.display()
                ))
            })?;
        let mut sink = |bytes: &[u8]| -> io::Result<()> { file.write_all(bytes) };
        let read = read_reply(BufReader::new(stream), &mut sink, Some(watch));
        // Hang up both ways: after an interrupt (or a log that failed mid-session) the session
        // service sees the driver gone and ends the session. A connection the other side has
        // already closed is fine, so the answer is not looked at.
        let _ = hangup.shutdown(Shutdown::Both);
        let outcome = read.map_err(|e| {
            StartError::AfterConnect(format!("writing the session log {}: {e}", log.display()))
        })?;
        Ok(outcome.run)
    }

    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.doctor_within(build, DOCTOR_TIMEOUT)
    }
}

/// What reading a reply gave: the run, and the read error that ended it early, if one did
/// (the run is then `Closed`, and a line noting the error has gone to the sink).
struct ReplyOutcome {
    run: SessionRun,
    read_error: Option<io::Error>,
}

/// The text after `factoryctl: <word> ` in a complete line, if the line is valid UTF-8.
fn control<'a>(line: &'a [u8], word: &str) -> Option<&'a str> {
    let body = line.strip_suffix(b"\n")?.strip_prefix(CONTROL)?;
    let text = std::str::from_utf8(body).ok()?;
    text.strip_prefix(word)?.strip_prefix(' ')
}

/// The exit code of a complete `factoryctl: exit <n>` line, `n` in canonical form only.
fn exit_code(line: &[u8]) -> Option<i32> {
    let text = control(line, "exit")?;
    let n: i32 = text.parse().ok()?;
    (n.to_string() == text).then_some(n)
}

/// The root step's first line, read.
enum First {
    Ready,
    Accepted(Accepted),
    Refused(String),
    /// Anything else: not the root step's, so the reply is `Closed`.
    Invalid,
}

fn first_line(line: &[u8]) -> First {
    if line == b"factoryctl: ready\n" {
        First::Ready
    } else if let Some(rest) = control(line, "accepted") {
        match rest.split_once(' ') {
            Some((nonce, paths)) if is_nonce(nonce) && !paths.trim().is_empty() => {
                First::Accepted(Accepted {
                    nonce: nonce.to_string(),
                    paths: paths.to_string(),
                })
            }
            _ => First::Invalid,
        }
    } else if let Some(reason) = control(line, "refused") {
        First::Refused(reason.to_string())
    } else {
        First::Invalid
    }
}

/// Could `bytes`, the start of a line, still be a control line we must hold?
fn may_be_control(bytes: &[u8]) -> bool {
    bytes.len() <= MAX_CONTROL_LINE && (bytes.starts_with(CONTROL) || CONTROL.starts_with(bytes))
}

/// Reads a reply to the end, passing every output byte to `sink` as it arrives. A line that
/// may be a control line (it starts `factoryctl: ` and is at most `MAX_CONTROL_LINE` bytes) is
/// held until the next line starts, so that the final control line never reaches `sink`;
/// every other line is streamed in pieces, so memory stays bounded whatever the session prints.
/// A read error ends the reply as `Closed`, with a line noting it sent to `sink`, except after a
/// first line that refused: then it ends the reply as the end of the connection would, and the
/// reply stays `Refused`. Only a `sink` error is an `Err`.
///
/// With a `watch`, a read that times out or is interrupted by a signal is not an error: the
/// watch is called, and once it gives `Some` the reply ends as `Interrupted`, with a line noting
/// it sent to `sink` (the caller then hangs up). It is also called after a read that gave data,
/// once [`WATCH_EVERY`] has passed since it was last called, so a session that never pauses is
/// still watched. Without one, a timeout is a read error.
fn read_reply<R: BufRead>(
    mut reader: R,
    sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    watch: Option<&dyn Fn() -> Option<Interrupt>>,
) -> io::Result<ReplyOutcome> {
    // The current line, while it may still be a control line (at most MAX_CONTROL_LINE bytes).
    let mut current: Vec<u8> = Vec::new();
    // The current line is output, already being streamed.
    let mut streaming = false;
    // The last complete control-shaped line, not yet sent: it may be the final one.
    let mut held: Option<Vec<u8>> = None;
    // How the first line read, once it is decided.
    let mut first: Option<First> = None;
    let mut read_error = None;
    let mut interrupted = None;
    // When the watch was last looked at: a session that keeps writing never lets a read time
    // out, so the watch is also looked at after a data read once WATCH_EVERY has passed.
    let mut watched = Instant::now();
    loop {
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(e)
                if watch.is_some()
                    && matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted
                            | io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                    ) =>
            {
                watched = Instant::now();
                match watch.and_then(|w| w()) {
                    Some(i) => {
                        interrupted = Some(i);
                        break;
                    }
                    None => continue,
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            // After the root step's refusal, a read error is the expected end: the service
            // closes without reading the request, and the kernel resets the connection. The
            // reply ends there as if closed cleanly.
            Err(_) if matches!(first, Some(First::Refused(_))) => break,
            Err(e) => {
                read_error = Some(e);
                break;
            }
        };
        if buf.is_empty() {
            break;
        }
        let (piece, line_done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..=i], true),
            None => (buf, false),
        };
        let used = piece.len();
        // The next line has begun: the held line was not the last.
        if let Some(h) = held.take() {
            sink(&h)?;
        }
        if streaming {
            sink(piece)?;
        } else {
            current.extend_from_slice(piece);
            if !may_be_control(&current) {
                if first.is_none() {
                    first = Some(First::Invalid);
                }
                sink(&current)?;
                current.clear();
                streaming = true;
            }
        }
        if line_done {
            if !streaming {
                let line = std::mem::take(&mut current);
                if first.is_none() {
                    first = Some(first_line(&line));
                }
                held = Some(line);
            }
            streaming = false;
        }
        reader.consume(used);
        if let Some(w) = watch.filter(|_| watched.elapsed() >= WATCH_EVERY) {
            watched = Instant::now();
            if let Some(i) = w() {
                interrupted = Some(i);
                break;
            }
        }
    }
    // What is left: a held complete line, or a partial last line (in `current` or streamed).
    // After a partial line or a read error there is no final control line.
    let partial = streaming || !current.is_empty();
    let last = if partial || read_error.is_some() || interrupted.is_some() {
        if let Some(h) = held.take() {
            sink(&h)?;
        }
        sink(&current)?;
        None
    } else {
        held.take()
    };
    if let Some(e) = &read_error {
        let sep = if partial { "\n" } else { "" };
        let note = format!("{sep}factoryctl-driver: reading the session socket failed: {e}\n");
        sink(note.as_bytes())?;
    }
    if let Some(i) = interrupted {
        let sep = if partial { "\n" } else { "" };
        let note = format!(
            "{sep}factoryctl-driver: the driver ended the session ({})\n",
            i.word()
        );
        sink(note.as_bytes())?;
    }
    let final_exit = last.as_deref().and_then(exit_code);
    let final_refused = last
        .as_deref()
        .and_then(|l| control(l, "refused"))
        .map(str::to_string);
    let is_final_control = final_exit.is_some() || final_refused.is_some();
    let mut accepted = None;
    let reply = match (first.unwrap_or(First::Invalid), interrupted) {
        // The root step refused: the session never started, whatever came after.
        (First::Refused(reason), _) => SessionReply::Refused(reason),
        // Ended by the driver: no exit line came. What the root step accepted stands.
        (valid, Some(i)) => {
            if let First::Accepted(a) = valid {
                accepted = Some(a);
            }
            SessionReply::Interrupted(i)
        }
        (First::Invalid, None) => SessionReply::Closed,
        (valid, None) => {
            if let First::Accepted(a) = valid {
                accepted = Some(a);
            }
            match (final_exit, final_refused) {
                (Some(code), _) => SessionReply::Exited(code),
                (None, Some(reason)) => SessionReply::LateRefused(reason),
                (None, None) => SessionReply::Closed,
            }
        }
    };
    // The final line reaches the log unless it was read as the final control line.
    let counted = is_final_control && reply != SessionReply::Closed;
    if let Some(l) = last.filter(|_| !counted) {
        sink(&l)?;
    }
    Ok(ReplyOutcome {
        run: SessionRun { reply, accepted },
        read_error,
    })
}

/// The most bytes of one log line `end_reason` reads; a longer line is skipped.
const MAX_LOG_LINE: usize = 1024 * 1024;

/// The next line of `reader` (without its `\n`): `Some(Some(line))`, `Some(None)` for a line
/// over [`MAX_LOG_LINE`] (skipped without being held), `None` at the end or on a read error.
fn bounded_line<R: BufRead>(reader: &mut R) -> Option<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if buf.is_empty() {
            if line.is_empty() && !too_long {
                return None;
            }
            break;
        }
        let (piece, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], Some(i + 1)),
            None => (buf, None),
        };
        if !too_long {
            if line.len() + piece.len() > MAX_LOG_LINE {
                too_long = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(piece);
            }
        }
        let used = done.unwrap_or(buf.len());
        reader.consume(used);
        if done.is_some() {
            break;
        }
    }
    Some((!too_long).then_some(line))
}

/// Why a session ended, for the `session_ended` event.
///
/// `Exited(0)` is `Finished`. A non-zero exit is `UsageLimit` when the log's last `result`
/// object failed (`is_error: true`, or a `subtype` other than `success`) and its `result` or
/// `subtype` mentions a limit, or when any `system` object with `subtype: "api_retry"` has an
/// `error` that mentions a limit (`rate_limit` included); otherwise `Failed`. `Refused`,
/// `LateRefused` and `Closed` are `Failed`, and so is a log that cannot be read.
///
/// *To verify:* the field names (`type`, `subtype`, `is_error`, `result`, `error`) and the
/// words Claude Code uses for a usage limit; its exit code for one is not documented
/// (`reference/claude-code-notes.md`). A wrong answer only changes the event's reason word:
/// the driver waits `wait_minutes` after a failed session either way.
pub fn end_reason(reply: &SessionReply, log: &Path) -> SessionEndReason {
    match reply {
        SessionReply::Exited(0) => return SessionEndReason::Finished,
        SessionReply::Exited(_) => {}
        SessionReply::Refused(_) | SessionReply::LateRefused(_) | SessionReply::Closed => {
            return SessionEndReason::Failed;
        }
        SessionReply::Interrupted(_) => return SessionEndReason::Aborted,
    }
    let Ok(file) = File::open(log) else {
        return SessionEndReason::Failed;
    };
    let mentions_limit = |v: Option<&serde_json::Value>| -> bool {
        match v {
            Some(serde_json::Value::String(s)) => s.to_lowercase().contains("limit"),
            Some(serde_json::Value::Null) | None => false,
            Some(other) => other.to_string().to_lowercase().contains("limit"),
        }
    };
    let is = |o: &serde_json::Value, k: &str, want: &str| {
        o.get(k).and_then(|v| v.as_str()) == Some(want)
    };
    // One pass: keep only the last `result` object and whether any retry was on a limit.
    let mut last_result: Option<serde_json::Value> = None;
    let mut retried_on_limit = false;
    let mut reader = BufReader::new(file);
    while let Some(line) = bounded_line(&mut reader) {
        let Some(line) = line else {
            continue;
        };
        let Ok(object) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        if is(&object, "type", "result") {
            last_result = Some(object);
        } else if is(&object, "type", "system")
            && is(&object, "subtype", "api_retry")
            && mentions_limit(object.get("error"))
        {
            retried_on_limit = true;
        }
    }
    if let Some(result) = last_result {
        let is_error = result.get("is_error").and_then(|v| v.as_bool()) == Some(true);
        let failed = is_error || !is(&result, "subtype", "success");
        if failed && (mentions_limit(result.get("result")) || mentions_limit(result.get("subtype")))
        {
            return SessionEndReason::UsageLimit;
        }
    }
    if retried_on_limit {
        return SessionEndReason::UsageLimit;
    }
    SessionEndReason::Failed
}

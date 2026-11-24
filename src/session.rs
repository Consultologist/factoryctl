//! The driver's side of the session socket (docs/04, `factoryctl session`).
//!
//! The driver user connects to the build's root-owned socket; systemd starts `factoryctl
//! session` as the build user for the connection. The request is one line; the reply is lines.
//! A line starting `factoryctl: ` is a control line, every other line is output. The session
//! runs as the build user and can print anything, so a control line counts only where the
//! session cannot have written it: `exit` and `refused` as the last line before the connection
//! closes, `accepted` and `refused` as the first line (the root step runs before the session).
//! Every other line, control-shaped or not, is output and goes to the log as it is.

use crate::events::SessionEndReason;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// Where each build's session socket is.
pub const SOCKET_DIR: &str = "/run/factoryctl";

/// How long connecting to the socket may take. A session itself has no timeout: it can run
/// for hours.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const CONTROL: &[u8] = b"factoryctl: ";

/// How a session's reply ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionReply {
    /// The last line was `factoryctl: exit <n>`.
    Exited(i32),
    /// The root step refused (the first line), or the service did (the last line).
    Refused(String),
    /// The connection closed without an exit or refused line: a failed session.
    Closed,
}

/// One session's reply, and the paths the root step accepted as a new baseline, if it did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRun {
    pub reply: SessionReply,
    pub accepted: Option<String>,
}

/// Starts work as the build user. `SocketStarter` is the real one; tests script a fake.
pub trait SessionStarter {
    /// Runs one session of `area`, writing its output to `log` as it arrives.
    fn session(&self, build: &str, area: &str, log: &Path) -> Result<SessionRun, String>;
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

    fn connect(&self, request: &str) -> Result<UnixStream, String> {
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
            Ok(Err(e)) => return Err(format!("cannot connect to the session socket {shown}: {e}")),
            Err(_) => {
                return Err(format!(
                    "cannot connect to the session socket {shown}: no answer in {} seconds",
                    CONNECT_TIMEOUT.as_secs()
                ));
            }
        };
        let sent = stream
            .set_write_timeout(Some(CONNECT_TIMEOUT))
            .and_then(|_| stream.write_all(request.as_bytes()))
            .and_then(|_| stream.flush())
            .and_then(|_| stream.set_write_timeout(None));
        sent.map_err(|e| format!("cannot send the request to the session socket {shown}: {e}"))?;
        Ok(stream)
    }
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

impl SessionStarter for SocketStarter {
    fn session(&self, build: &str, area: &str, log: &Path) -> Result<SessionRun, String> {
        check_word("build", build)?;
        check_word("area", area)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .map_err(|e| format!("cannot open the session log {}: {e}", log.display()))?;
        let stream = self.connect(&format!("session {build} {area}\n"))?;
        let mut sink = |bytes: &[u8]| -> io::Result<()> { file.write_all(bytes) };
        read_reply(BufReader::new(stream), &mut sink).map_err(|e| match e {
            ReplyError::Read(e) => {
                format!("reading the session socket {}: {e}", self.path.display())
            }
            ReplyError::Sink(e) => format!("writing the session log {}: {e}", log.display()),
        })
    }

    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        check_word("build", build)?;
        let stream = self.connect(&format!("doctor {build}\n"))?;
        let mut lines = Vec::new();
        let mut sink = |bytes: &[u8]| -> io::Result<()> {
            let line = bytes.strip_suffix(b"\n").unwrap_or(bytes);
            lines.push(String::from_utf8_lossy(line).into_owned());
            Ok(())
        };
        let run = read_reply(BufReader::new(stream), &mut sink).map_err(|e| match e {
            ReplyError::Read(e) | ReplyError::Sink(e) => {
                format!("reading the session socket {}: {e}", self.path.display())
            }
        })?;
        match run.reply {
            SessionReply::Exited(code) => Ok((lines, code)),
            SessionReply::Refused(reason) => {
                Err(format!("the doctor request was refused: {reason}"))
            }
            SessionReply::Closed => Err(format!(
                "the build user's doctor ended without an exit line ({})",
                self.path.display()
            )),
        }
    }
}

enum ReplyError {
    Read(io::Error),
    Sink(io::Error),
}

/// The text after `factoryctl: <word> ` in a complete line, if the line is valid UTF-8.
fn control<'a>(line: &'a [u8], word: &str) -> Option<&'a str> {
    let body = line.strip_suffix(b"\n")?.strip_prefix(CONTROL)?;
    let text = std::str::from_utf8(body).ok()?;
    text.strip_prefix(word)?.strip_prefix(' ')
}

/// Reads a reply to the end, passing every output line to `sink` as it arrives (complete
/// lines with their `\n`, a partial last line as it is). A control-shaped line is held back
/// until the next line arrives, so that the final control line never reaches `sink`.
fn read_reply<R: BufRead>(
    mut reader: R,
    sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> Result<SessionRun, ReplyError> {
    let mut accepted = None;
    let mut first_refused = None;
    let mut held: Option<Vec<u8>> = None;
    let mut first = true;
    loop {
        let mut line = Vec::new();
        let read = reader.read_until(b'\n', &mut line);
        let n = match read {
            Ok(n) => n,
            Err(e) => {
                if let Some(h) = held.take() {
                    sink(&h).map_err(ReplyError::Sink)?;
                }
                return Err(ReplyError::Read(e));
            }
        };
        if n == 0 {
            break;
        }
        if let Some(h) = held.take() {
            sink(&h).map_err(ReplyError::Sink)?;
        }
        if !line.ends_with(b"\n") {
            // A partial last line: output, and the reply has no final control line.
            sink(&line).map_err(ReplyError::Sink)?;
            return Ok(SessionRun {
                reply: first_refused.map_or(SessionReply::Closed, SessionReply::Refused),
                accepted,
            });
        }
        if first {
            first = false;
            if let Some(paths) = control(&line, "accepted") {
                accepted = Some(paths.to_string());
            } else if let Some(reason) = control(&line, "refused") {
                first_refused = Some(reason.to_string());
            }
        }
        if line.starts_with(CONTROL) {
            held = Some(line);
        } else {
            sink(&line).map_err(ReplyError::Sink)?;
        }
    }
    let mut reply = SessionReply::Closed;
    if let Some(last) = held {
        if let Some(code) = control(&last, "exit").and_then(|n| n.parse::<i32>().ok()) {
            reply = SessionReply::Exited(code);
        } else if let Some(reason) = control(&last, "refused") {
            reply = SessionReply::Refused(reason.to_string());
        } else {
            sink(&last).map_err(ReplyError::Sink)?;
        }
    }
    // A refusal by the root step means the session never started, whatever came after.
    if let Some(reason) = first_refused {
        reply = SessionReply::Refused(reason);
    }
    Ok(SessionRun { reply, accepted })
}

/// Why a session ended, for the `session_ended` event.
///
/// `Exited(0)` is `Finished`. A non-zero exit is `UsageLimit` when the log's last `result`
/// object failed (`is_error: true`, or a `subtype` other than `success`) and its `result` or
/// `subtype` mentions a limit, or when any `system` object with `subtype: "api_retry"` has an
/// `error` that mentions a limit (`rate_limit` included); otherwise `Failed`. `Refused` and
/// `Closed` are `Failed`, and so is a log that cannot be read.
///
/// *To verify:* the field names (`type`, `subtype`, `is_error`, `result`, `error`) and the
/// words Claude Code uses for a usage limit; its exit code for one is not documented
/// (`reference/claude-code-notes.md`). A wrong answer only changes the event's reason word:
/// the driver waits `wait_minutes` after a failed session either way.
pub fn end_reason(reply: &SessionReply, log: &Path) -> SessionEndReason {
    match reply {
        SessionReply::Exited(0) => return SessionEndReason::Finished,
        SessionReply::Exited(_) => {}
        SessionReply::Refused(_) | SessionReply::Closed => return SessionEndReason::Failed,
    }
    let Ok(file) = File::open(log) else {
        return SessionEndReason::Failed;
    };
    let objects: Vec<serde_json::Value> = BufReader::new(file)
        .split(b'\n')
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_slice(&line).ok())
        .collect();
    let mentions_limit = |v: Option<&serde_json::Value>| -> bool {
        match v {
            Some(serde_json::Value::String(s)) => s.to_lowercase().contains("limit"),
            Some(serde_json::Value::Null) | None => false,
            Some(other) => other.to_string().to_lowercase().contains("limit"),
        }
    };
    let field =
        |o: &serde_json::Value, k: &str| o.get(k).and_then(|v| v.as_str()).map(str::to_owned);
    if let Some(result) = objects
        .iter()
        .rev()
        .find(|o| field(o, "type").as_deref() == Some("result"))
    {
        let is_error = result.get("is_error").and_then(|v| v.as_bool()) == Some(true);
        let subtype = field(result, "subtype");
        let failed = is_error || subtype.as_deref() != Some("success");
        if failed && (mentions_limit(result.get("result")) || mentions_limit(result.get("subtype")))
        {
            return SessionEndReason::UsageLimit;
        }
    }
    let retried_on_limit = objects.iter().any(|o| {
        field(o, "type").as_deref() == Some("system")
            && field(o, "subtype").as_deref() == Some("api_retry")
            && mentions_limit(o.get("error"))
    });
    if retried_on_limit {
        return SessionEndReason::UsageLimit;
    }
    SessionEndReason::Failed
}

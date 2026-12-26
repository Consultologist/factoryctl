//! The driver's side of the session socket (docs/04, `factoryctl session`).
//!
//! The driver user connects to the build's root-owned socket; systemd starts `factoryctl
//! session` as the build user for the connection. The request is one line, and after a session's the
//! [`Body`] it announces; the reply is lines.
//! A line starting `factoryctl: ` is a control line, every other line is output. The first line
//! is the root step's (`ready`, `accepted <nonce> <paths>` or `refused <reason>`), sent before
//! the session starts, so the session cannot write it. `<nonce>` (32 lowercase hex characters)
//! echoes the accept request's, so the driver can check the request it removes is the one the
//! root step used; `<paths>` is never blank (it may be `no change`). The last line (`exit <n>`,
//! or `refused`) is **advisory**: the session runs as the same user as the `factoryctl session`
//! wrapper and could write it. With the log's own events ([`session_stop`], 0.2.0, Task 11) it
//! decides the event's reason word and how the driver goes on (a wait, a stop for the owner, or
//! `wait_minutes`), and, from 0.2.0 (Task 14, decision 9), whether the owner's rulings can be marked
//! read: only `exit 0` (with a receipt when a ruling was unread) marks them. That relies on the
//! line: a session set on cheating could fake it (and its receipt), so it catches honest failures
//! (a crash, a limit, a lost login), not cheating, which the gate's other checks and the owner's
//! review still face. Merging stays the gate's, from GitHub. Every other line, control-shaped or
//! not, is output and goes to the log as it is.

use crate::events::{Handed, SessionEndReason};
use crate::fingerprint::sha256_hex;
use crate::service::{control_line, escape_controls};
use crate::state::is_nonce;
use crate::tamper::is_commit;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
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

/// One of the owner's unread rulings, handed to the session with its request (0.2.0, Task 16):
/// the comment's id on the area's issue and its text exactly as recorded. The text is never put in
/// an argument, the environment, an event, a notice or factoryctl's messages: only in the request's
/// body, and then in the file the wrapper gives `claude` as its stdin.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ruling {
    pub id: u64,
    pub text: String,
}

/// Its id and length only: the text is never printed, not even in a test's failure.
impl std::fmt::Debug for Ruling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ruling")
            .field("id", &self.id)
            .field("text_bytes", &self.text.len())
            .finish()
    }
}

/// The plan the owner approved for an area, handed to each of its sessions with the request (0.3.0,
/// #63): the file's path in the repository, the SHA-256 of `text`'s bytes, and the text in full.
/// `changed` when an earlier session of the area was given another plan, or may have been. The
/// text goes where a [`Ruling`]'s goes, and nowhere else.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SentPlan {
    pub path: String,
    pub sha256: String,
    pub text: String,
    pub changed: bool,
}

/// The text's length only: it is never printed, not even in a test's failure.
impl std::fmt::Debug for SentPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SentPlan")
            .field("path", &self.path)
            .field("sha256", &self.sha256)
            .field("text_bytes", &self.text.len())
            .field("changed", &self.changed)
            .finish()
    }
}

/// What a session is handed with its request: the area's approved plan, if it has one, and the
/// owner's unread rulings by rising id. As JSON, one object: `plan` is left out when there is none,
/// `rulings` is always there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Body {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<SentPlan>,
    pub rulings: Vec<Ruling>,
}

impl Body {
    /// Nothing to hand over: the request is then its line alone.
    pub fn is_empty(&self) -> bool {
        self.plan.is_none() && self.rulings.is_empty()
    }

    /// What it hands over, for the `session_started` event.
    pub fn handed(&self) -> Handed {
        match (&self.plan, self.rulings.is_empty()) {
            (None, _) => Handed::Rulings,
            (Some(_), true) => Handed::Plan,
            (Some(_), false) => Handed::PlanAndRulings,
        }
    }
}

/// The most bytes a request's JSON body may hold (review B3, R3-10): nothing reads the
/// connection until the wrapper does, after the root step, so the whole request must fit in the
/// socket's buffers (a write stalled after 219,264 bytes on the laptop, 2026-12-01). A longer body
/// is never cut: the run stops for the owner (`request_too_long`).
pub const MAX_BODY: usize = 131072;

/// The `SO_SNDBUF` the driver asks for before it sends a request with a body (R3-10): at least
/// the longest request, with room. The kernel may give less (`net.core.wmem_max`; on the server,
/// *to verify*); the request is sent anyway, and the answer read after a failed write (B3).
pub const SEND_BUFFER: usize = 196608;

/// How long writing a request with a body may take: the service reads it only once the root
/// step is done, so a request larger than the buffer waits for that.
pub const SEND_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a request cannot be sent: its body would be over the limit. The sizes of its parts as JSON,
/// in bytes, `plan` 0 when there is none; the names and brackets around them count too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLong {
    pub plan: usize,
    pub rulings: usize,
    pub limit: usize,
}

impl std::fmt::Display for TooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.plan > 0 {
            write!(
                f,
                "the approved plan takes {} bytes of JSON and the unread rulings {}",
                self.plan, self.rulings
            )?;
        } else {
            write!(f, "the unread rulings take {} bytes of JSON", self.rulings)?;
        }
        write!(
            f,
            ", which with the JSON around them is over the {} bytes a session request takes",
            self.limit
        )
    }
}

impl std::error::Error for TooLong {}

/// The length of `value` as compact JSON; one that cannot be written is over every limit.
pub(crate) fn json_len(value: &impl Serialize) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |v| v.len())
}

/// The whole session request: `session <build> <area>\n` with nothing to hand over, or
/// `session <build> <area> body <bytes>\n` and then exactly `<bytes>` bytes, [`Body`] as compact
/// JSON. A body over [`MAX_BODY`] is an error, never cut. The build's and the area's names are the
/// sender's to check ([`SocketStarter::session_with`]).
pub fn session_request(build: &str, area: &str, body: &Body) -> Result<String, TooLong> {
    if body.is_empty() {
        return Ok(format!("session {build} {area}\n"));
    }
    match serde_json::to_string(body) {
        Ok(json) if json.len() <= MAX_BODY => Ok(format!(
            "session {build} {area} body {}\n{json}",
            json.len()
        )),
        _ => Err(TooLong {
            plan: body.plan.as_ref().map_or(0, json_len),
            rulings: json_len(&body.rulings),
            limit: MAX_BODY,
        }),
    }
}

/// The bytes the plan `text` at `path` leaves for an area's unread rulings: [`MAX_BODY`] less the
/// body of the request the driver would send with this plan and no rulings (0.3.0, #91). Measured with
/// `changed` false, the longer of the two, so a plan that has room here fits in both.
pub fn room_for_rulings(build: &str, area: &str, path: &str, text: &str) -> Result<usize, TooLong> {
    let body = Body {
        plan: Some(SentPlan {
            path: path.to_string(),
            sha256: sha256_hex(text.as_bytes()),
            text: text.to_string(),
            changed: false,
        }),
        rulings: Vec::new(),
    };
    let request = session_request(build, area, &body)?;
    let sent = request.split_once('\n').map_or(0, |(_, json)| json.len());
    Ok(MAX_BODY.saturating_sub(sent))
}

/// What the kernel gives a Unix stream socket that asks for [`SEND_BUFFER`] as its `SO_SNDBUF`
/// (Linux doubles the value asked for, up to twice `net.core.wmem_max`). Measured on a socket pair:
/// the connection asks for the same and gets the same.
pub fn send_buffer_given() -> Result<usize, String> {
    use nix::sys::socket::{AddressFamily, SockFlag, SockType, socketpair};
    let (a, _b) = socketpair(
        AddressFamily::Unix,
        SockType::Stream,
        None,
        SockFlag::SOCK_CLOEXEC,
    )
    .map_err(|e| format!("socketpair: {e}"))?;
    ask_send_buffer(&a, SEND_BUFFER)
}

/// Asks for `size` as `fd`'s `SO_SNDBUF`, and reads back what the kernel gave.
fn ask_send_buffer<F: std::os::fd::AsFd>(fd: &F, size: usize) -> Result<usize, String> {
    use nix::sys::socket::{getsockopt, setsockopt, sockopt::SndBuf};
    setsockopt(fd, SndBuf, &size).map_err(|e| format!("SO_SNDBUF {size}: {e}"))?;
    getsockopt(fd, SndBuf).map_err(|e| format!("reading SO_SNDBUF: {e}"))
}

/// How a request is sent: the `SO_SNDBUF` asked for and the write's time limit. The defaults are
/// [`SEND_BUFFER`] and [`SEND_TIMEOUT`]; tests make them small.
#[derive(Debug, Clone, Copy)]
pub struct SendOptions {
    pub buffer: usize,
    pub timeout: Duration,
}

impl Default for SendOptions {
    fn default() -> Self {
        SendOptions {
            buffer: SEND_BUFFER,
            timeout: SEND_TIMEOUT,
        }
    }
}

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

/// How long a whole `update` request may take (0.3.0, #72): more than the limits of the service's
/// own git calls together (330 s for the checkout, and 180 s for the area's worktree since 0.4.0,
/// #121), and the root step before them.
pub const UPDATE_TIMEOUT: Duration = Duration::from_secs(600);

const CONTROL: &[u8] = b"factoryctl: ";

/// The word a refusal by the root step begins with, `<word>: <text>`, when it is one the driver
/// stops on with its own reason (0.2.0, Task 15, review M2): another build's config that cannot
/// be read or clashes, or another build holding the server lock (`builds_clash`, 0.4.0, choice 9;
/// `several_builds` before), the build user's manager (`user_manager`), the groups the build user
/// shares with the driver user (`groups`), the tool's own config (`tool_config`, 0.3.0, #94), and
/// a decision that could not be written to factoryctl's journal with `stop_on_write_failure =
/// true` (`journal`, 0.3.0, #94). Any other refusal has no word.
pub const REFUSAL_WORDS: [&str; 5] = [
    "builds_clash",
    "user_manager",
    "groups",
    "tool_config",
    "journal",
];

/// How a `journal` refusal names the accept request the root step used before its entry could not
/// be written (0.3.0, #94, ruling R28): `<ACCEPT_USED><nonce>`.
pub const ACCEPT_USED: &str = "using accept request ";

/// The nonce of the accept request a root step's `journal` refusal says it used, its baseline
/// recorded ([`ACCEPT_USED`]). `None` for any other refusal: only the first line's refusal, the
/// root step's own, is ever given here.
pub fn accept_used_unjournaled(reason: &str) -> Option<&str> {
    if refusal_word(reason) != Some("journal") {
        return None;
    }
    let (_, rest) = reason.split_once(ACCEPT_USED)?;
    let nonce = rest.get(..32)?;
    is_nonce(nonce).then_some(nonce)
}

/// A refusal's text with its word in front: `<word>: <text>`.
pub fn worded_refusal(word: &str, text: &str) -> String {
    format!("{word}: {text}")
}

/// The word a refusal's text begins with ([`REFUSAL_WORDS`]), if it has one.
pub fn refusal_word(text: &str) -> Option<&'static str> {
    let (word, _) = text.split_once(": ")?;
    REFUSAL_WORDS.iter().copied().find(|w| *w == word)
}

/// How a `doctor` error refused by the root step begins; the reason, as given, follows.
pub const DOCTOR_REFUSED: &str = "the doctor request was refused: ";

/// How a `doctor` error begins when the root step answered `ready` and the build user's side
/// then refused (its last line, advisory: it runs as the build user, review C8).
pub const DOCTOR_LATE_REFUSED: &str =
    "the build user's side refused the doctor request (its own line, unverified): ";

/// How a `doctor` error begins when the connection spent a pending accept request (one that
/// appeared after the caller looked): never a pass, and lasting, not a socket that may answer
/// later.
pub const DOCTOR_ACCEPTED: &str = "the doctor connection accepted the pending accept request ";

/// Why one of the build user's `doctor` checks did not pass (0.2.0, Task 15): the word in square
/// brackets on its line, `✗ <name> [<why>]: <fix>`, which the driver's check after each session
/// reads (docs/04, "The login check").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorRowReason {
    /// The login or key was refused (`gh` `Rejected`; `Permission denied (publickey`).
    Rejected,
    /// The service could not be reached (`gh` `Unreachable` or `Busy`, `ssh`'s connection
    /// failures, either's timeout).
    Unreachable,
    /// The check ran and failed on its own terms (another login; a check's own failure).
    Failed,
    /// Anything else: it timed out, could not run, was not run, or answered something unknown.
    Unclear,
}

impl DoctorRowReason {
    /// The word on the line.
    pub fn as_str(self) -> &'static str {
        match self {
            DoctorRowReason::Rejected => "rejected",
            DoctorRowReason::Unreachable => "unreachable",
            DoctorRowReason::Failed => "failed",
            DoctorRowReason::Unclear => "unclear",
        }
    }

    /// The reason a word names, if it names one.
    pub fn parse(word: &str) -> Option<DoctorRowReason> {
        [
            DoctorRowReason::Rejected,
            DoctorRowReason::Unreachable,
            DoctorRowReason::Failed,
            DoctorRowReason::Unclear,
        ]
        .into_iter()
        .find(|r| r.as_str() == word)
    }
}

/// A failed check's line: `✗ <name> [<why>]: <fix>`.
pub fn failed_line(name: &str, why: DoctorRowReason, fix: &str) -> String {
    format!("✗ {name} [{}]: {fix}", why.as_str())
}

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
    /// The root step's `unjournaled <why>` line, directly before its first line (0.3.0, #94): its
    /// decision was not written to factoryctl's journal, and the reply goes on. A refusal's own
    /// reason carries it instead, so this is `None` when the root step refused.
    pub unjournaled: Option<String>,
}

/// The root step's `accepted <nonce> <paths>`: the accept request's nonce it echoed, and the
/// paths it accepted (or `no change`), and when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub nonce: String,
    pub paths: String,
    /// When the client read the `accepted` line, as the driver's clock gave it (RFC 3339 UTC,
    /// `YYYY-MM-DDTHH:MM:SSZ`). The root step records the baseline before the session starts,
    /// so this is when it was recorded, not when the session ended (0.2.2, #58).
    pub received: String,
}

/// Why a session call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// Nothing reached the service (no socket, a refused or timed-out connect, a request not
    /// sent or refused before sending): no session ran. Safe to try again.
    NotConnected(String),
    /// Something failed after the request was sent: a session may have run. Never retried.
    AfterConnect(String),
    /// The root step refused an `update` request (its first line, sent before anything of the
    /// build user's ran, so trusted): the reason as given. A session's refusal is
    /// [`SessionReply::Refused`], never this.
    Refused(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::NotConnected(e) | StartError::AfterConnect(e) | StartError::Refused(e) => {
                f.write_str(e)
            }
        }
    }
}

/// A `doctor` request's check lines and exit code (or why there are none), and the root step's
/// `unjournaled` note when it sent one ([`SessionStarter::doctor_noted`]).
pub type DoctorNoted = (Result<(Vec<String>, i32), String>, Option<String>);

/// Starts work as the build user. `SocketStarter` is the real one; tests script a fake.
pub trait SessionStarter {
    /// `now` is the driver's clock as an RFC 3339 time: it stamps the root step's `accepted`
    /// line when the line is read (0.2.2, #58).
    ///
    /// Runs one session of `area`, handing it `body` (with nothing in it, the request is its line
    /// alone), writing its output to `log` as it arrives. `watch` is called at least
    /// every [`WATCH_EVERY`] while the session runs; once it gives `Some`, the session is ended
    /// and the call returns `Interrupted`.
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError>;
    /// The `SO_SNDBUF` a request with a body gets ([`send_buffer_given`]), for the
    /// `session_started` event; `None` when it cannot be told.
    fn send_buffer(&self) -> Option<usize> {
        None
    }
    /// The build user's side of `doctor`: its check lines and its exit code.
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String>;
    /// [`SessionStarter::doctor`], with the root step's `unjournaled` note when it sent one before
    /// its first line (0.3.0, #94). By default, `doctor` and no note.
    fn doctor_noted(&self, build: &str) -> DoctorNoted {
        (self.doctor(build), None)
    }
    /// `doctor` as the driver sends it before a stop for the owner (0.2.0, Task 11): it carries
    /// a pending accept request (the root step's `accepted` line comes back, for the driver to
    /// spend), and `watch` is looked at while it runs: once it gives `Some`, the request is ended
    /// and the call returns `Interrupted`. By default, [`SessionStarter::doctor`], unwatched.
    fn doctor_watched(
        &self,
        build: &str,
        _watch: &dyn Fn() -> Option<Interrupt>,
        _now: &dyn Fn() -> String,
    ) -> DoctorRun {
        DoctorRun {
            accepted: None,
            result: self.doctor(build).map_err(DoctorFailure::Failed),
            unjournaled: None,
        }
    }
    /// Brings the build's checkout up to its base branch, before the tamper check (0.3.0, #72):
    /// prune, fetch, and a fast-forward when the checkout is on the base branch and clean; then
    /// makes or refreshes `area`'s worktree, where its session starts (0.4.0, #121). It
    /// carries a pending accept request as a session does, and `watch` is looked at while it
    /// runs. The whole request takes at most [`UPDATE_TIMEOUT`]. By default nothing is sent and
    /// the call fails.
    fn update(
        &self,
        _build: &str,
        _area: &str,
        _watch: &dyn Fn() -> Option<Interrupt>,
        _now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        Err(StartError::NotConnected(
            "this starter sends no update request".to_string(),
        ))
    }
}

/// What an `update` request did (0.3.0, #72). It is the build user's side's own word, sent after
/// the root step's line, and a session's leftover process could have written it: only a hint (docs/06,
/// review C8, as [`SessionReply::LateRefused`]). It decides nothing but whether to try again and
/// what to log; whether the checkout is right is the tamper check's to say, from GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Updated {
    /// The fast-forward moved the checkout's `HEAD` between these commits.
    Moved { from: String, to: String },
    /// The fetch worked and there was nothing to move.
    Current,
    /// `git fetch` failed, so nothing was moved: why.
    FetchFailed(String),
    /// The fetch worked, but the checkout was not fast-forwarded: why.
    NotMoved(String),
    /// The fetch worked, but the area's worktree could not be made or refreshed (0.4.0, #121):
    /// git's words. Whether the checkout moved is not said.
    WorktreeFailed(String),
}

impl Updated {
    /// Its control line, the reason escaped and cut as every control line's ([`control_line`]).
    pub fn line(&self) -> String {
        match self {
            Updated::Moved { from, to } => {
                control_line("updated ", format!("{from} {to}").as_bytes())
            }
            Updated::Current => control_line("update current", b""),
            Updated::FetchFailed(why) => control_line("update fetch-failed ", why.as_bytes()),
            Updated::NotMoved(why) => control_line("update not-moved ", why.as_bytes()),
            Updated::WorktreeFailed(why) => control_line("update worktree-failed ", why.as_bytes()),
        }
    }

    /// The answer a whole line (its `\n` included) holds: exactly one of the forms
    /// [`Updated::line`] writes, with two different full commit ids, or a reason that is not blank
    /// and holds no raw control character. `None` for anything else. A reason stays escaped.
    fn parse(line: &[u8]) -> Option<Updated> {
        if let Some(ids) = control(line, "updated") {
            let (from, to) = ids.split_once(' ')?;
            return (is_commit(from) && is_commit(to) && from != to).then(|| Updated::Moved {
                from: from.to_string(),
                to: to.to_string(),
            });
        }
        let text = control(line, "update")?;
        if text == "current" {
            return Some(Updated::Current);
        }
        let (word, why) = text.split_once(' ')?;
        if why.trim().is_empty() || why.contains('\t') || escape_controls(why) != why {
            return None;
        }
        match word {
            "fetch-failed" => Some(Updated::FetchFailed(why.to_string())),
            "not-moved" => Some(Updated::NotMoved(why.to_string())),
            "worktree-failed" => Some(Updated::WorktreeFailed(why.to_string())),
            _ => None,
        }
    }
}

/// An `update` request: what the root step accepted on the connection, if it did (whatever came
/// after), and the answer, or why there was none (a late refusal, the time limit, the driver's
/// watch, a connection that ended). No answer is never [`Updated::Current`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateRun {
    pub accepted: Option<Accepted>,
    pub answer: Result<Updated, String>,
    /// As [`SessionRun::unjournaled`].
    pub unjournaled: Option<String>,
    /// What the update said it did to the area's worktree (final review, item 4): the line just
    /// before the answer when it starts [`WORKTREE_LINE`], control characters escaped, for the
    /// session's log. The build user's side's word: a hint, never a decision.
    pub worktree: Option<String>,
}

/// How the wrapper's line naming what the update did to the area's worktree starts.
pub const WORKTREE_LINE: &str = "update: worktree ";

/// A watched `doctor` request: what the root step accepted on the connection, if it did
/// (whatever came after), and the check lines (the root step's first line left out) with the
/// exit code, or why there were none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorRun {
    pub accepted: Option<Accepted>,
    pub result: Result<(Vec<String>, i32), DoctorFailure>,
    /// As [`SessionRun::unjournaled`].
    pub unjournaled: Option<String>,
}

/// Why a watched `doctor` request gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoctorFailure {
    /// It could not be sent, or ended without an exit line.
    Failed(String),
    /// The root step refused it (its first line, sent before anything of the build user's ran,
    /// so trusted): the reason as given.
    Refused(String),
    /// The root step answered `ready`, then the last line said `refused` (the wrapper's, or the
    /// build user's: advisory, review C8): the reason as given.
    LateRefused(String),
    /// It was silent for [`DOCTOR_TIMEOUT`] in all.
    TimedOut,
    /// The driver's watch said to stop.
    Interrupted(Interrupt),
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
        let mut stream = self.open()?;
        send_request(&mut stream, request, &self.path.display().to_string())?;
        Ok(stream)
    }

    /// Connects, within [`CONNECT_TIMEOUT`]: `NotConnected` on any failure.
    fn open(&self) -> Result<UnixStream, StartError> {
        let path = self.path.clone();
        let (tx, rx) = mpsc::channel();
        // std has no connect timeout for unix sockets: connect on a thread and stop waiting
        // after CONNECT_TIMEOUT (the thread ends when the connect does).
        thread::spawn(move || {
            let _ = tx.send(UnixStream::connect(&path));
        });
        let shown = self.path.display();
        let stream = match rx.recv_timeout(CONNECT_TIMEOUT) {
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
    send_request_within(conn, request, shown, CONNECT_TIMEOUT)
}

/// [`send_request`] with the write's time limit given.
pub fn send_request_within(
    conn: &mut dyn Conn,
    request: &str,
    shown: &str,
    timeout: Duration,
) -> Result<(), StartError> {
    let sent = conn
        .set_write_timeout(Some(timeout))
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
        self.doctor_noted_within(build, timeout).0
    }

    /// [`SocketStarter::doctor_within`], with the root step's `unjournaled` note (0.3.0, #94).
    pub fn doctor_noted_within(&self, build: &str, timeout: Duration) -> DoctorNoted {
        let mut note = None;
        let result = self.doctor_reply(build, timeout, &mut note);
        (result, note)
    }

    fn doctor_reply(
        &self,
        build: &str,
        timeout: Duration,
        note: &mut Option<String>,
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
        let outcome = read_reply(BufReader::new(stream), &mut sink, None, &String::new)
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
        note.clone_from(&outcome.run.unjournaled);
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
            SessionReply::Refused(reason) => Err(format!("{DOCTOR_REFUSED}{reason}")),
            SessionReply::LateRefused(reason) => Err(format!("{DOCTOR_LATE_REFUSED}{reason}")),
            SessionReply::Closed | SessionReply::Interrupted(_) => Err(format!(
                "the build user's doctor ended without an exit line ({})",
                self.path.display()
            )),
        }
    }
}

impl SocketStarter {
    /// [`SessionStarter::session`] with how the request is sent given (a seam for tests).
    ///
    /// With a body, it asks for `send.buffer` as the socket's `SO_SNDBUF` and notes in the log
    /// when the kernel gave less than the request (it is sent anyway). A write that fails or
    /// times out is not the end (review B3): what the service sent is still read, so a refusal,
    /// or an accept request the root step acted on, is never lost. Only when the service sent
    /// nothing at all is it `NotConnected`.
    #[allow(clippy::too_many_arguments)]
    pub fn session_with(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
        send: SendOptions,
    ) -> Result<SessionRun, StartError> {
        check_word("build", build).map_err(StartError::NotConnected)?;
        check_word("area", area).map_err(StartError::NotConnected)?;
        let request = session_request(build, area, body)
            .map_err(|e| StartError::NotConnected(format!("session request refused: {e}")))?;
        let stream = self.open()?;
        let mut notes = Vec::new();
        if !body.is_empty() {
            match ask_send_buffer(&stream, send.buffer) {
                Ok(given) if given < request.len() => notes.push(format!(
                    "factoryctl-driver: the socket's send buffer is {given} bytes, less than the \
                     request's {}: sent anyway\n",
                    request.len()
                )),
                Ok(_) => {}
                Err(e) => notes.push(format!(
                    "factoryctl-driver: the socket's send buffer could not be set: {e}: sent \
                     anyway\n"
                )),
            }
        }
        let timeout = if body.is_empty() {
            CONNECT_TIMEOUT
        } else {
            send.timeout
        };
        let Sent {
            reader,
            got,
            hangup,
            failed_write,
        } = self.send_to_read(stream, &request, timeout, WATCH_EVERY)?;
        if let Some(e) = failed_write {
            return self.after_failed_write(reader, &got, &hangup, &e, notes, log, watch, now);
        }
        // Opened only once connected: an unreachable socket leaves no empty log.
        let mut file = open_log(log)?;
        let mut sink = |bytes: &[u8]| -> io::Result<()> { file.write_all(bytes) };
        for n in &notes {
            sink(n.as_bytes()).map_err(|e| log_error(log, e))?;
        }
        let read = read_reply(reader, &mut sink, Some(watch), now);
        // Hang up both ways: after an interrupt (or a log that failed mid-session) the session
        // service sees the driver gone and ends the session. A connection the other side has
        // already closed is fine, so the answer is not looked at.
        let _ = hangup.shutdown(Shutdown::Both);
        let outcome = read.map_err(|e| log_error(log, e))?;
        Ok(outcome.run)
    }

    /// After a write that failed: the answer, read whole (kept to [`FAILED_WRITE_KEPT`] bytes,
    /// since no session runs on a request that did not arrive whole), then logged with a note.
    /// Nothing at all from the service: `NotConnected`, as before (no session ran, nothing was
    /// acted on).
    #[allow(clippy::too_many_arguments)]
    fn after_failed_write<R: BufRead>(
        &self,
        reader: R,
        got: &Cell<usize>,
        hangup: &UnixStream,
        error: &str,
        notes: Vec<String>,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        let mut kept = Vec::new();
        let mut sink = |bytes: &[u8]| -> io::Result<()> {
            let room = FAILED_WRITE_KEPT.saturating_sub(kept.len());
            kept.extend_from_slice(&bytes[..bytes.len().min(room)]);
            Ok(())
        };
        let read = read_reply(reader, &mut sink, Some(watch), now);
        let _ = hangup.shutdown(Shutdown::Both);
        if got.get() == 0 {
            return Err(StartError::NotConnected(error.to_string()));
        }
        let outcome = read.map_err(|e| log_error(log, e))?;
        let mut file = open_log(log)?;
        let mut text = notes.concat().into_bytes();
        text.extend_from_slice(
            format!("factoryctl-driver: {error}; the service's answer was read all the same\n")
                .as_bytes(),
        );
        text.extend_from_slice(&kept);
        file.write_all(&text).map_err(|e| log_error(log, e))?;
        Ok(outcome.run)
    }
}

/// A request sent, or whose write failed, and the connection ready for its answer to be read.
struct Sent {
    reader: BufReader<Counted<UnixStream>>,
    /// The bytes read so far: none after a failed write means the service was not reached.
    got: Rc<Cell<usize>>,
    /// A second handle, to hang up with.
    hangup: UnixStream,
    /// Why the write failed, if it did: what the service sent before it closed is still read.
    failed_write: Option<String>,
}

impl SocketStarter {
    /// Writes `request` within `timeout` and makes the connection ready to read, each read ending
    /// after `read_timeout` at most. A write that fails is not an error here (review B3).
    fn send_to_read(
        &self,
        mut stream: UnixStream,
        request: &str,
        timeout: Duration,
        read_timeout: Duration,
    ) -> Result<Sent, StartError> {
        let shown = self.path.display().to_string();
        let failed_write = match send_request_within(&mut stream, request, &shown, timeout) {
            Ok(()) => None,
            Err(StartError::NotConnected(e)) => Some(e),
            Err(e) => return Err(e),
        };
        // From here the request was sent, or its write failed: the service's answer is read
        // either way.
        stream.set_read_timeout(Some(read_timeout)).map_err(|e| {
            StartError::AfterConnect(format!("cannot set a read timeout on {shown}: {e}"))
        })?;
        let hangup = stream.try_clone().map_err(|e| {
            StartError::AfterConnect(format!("cannot keep a second handle on {shown}: {e}"))
        })?;
        let got = Rc::new(Cell::new(0usize));
        let reader = BufReader::new(Counted {
            inner: stream,
            got: Rc::clone(&got),
        });
        Ok(Sent {
            reader,
            got,
            hangup,
            failed_write,
        })
    }
}

/// The most bytes of the answer kept after a failed write.
const FAILED_WRITE_KEPT: usize = 64 * 1024;

/// A reader that counts the bytes read from the connection.
struct Counted<R> {
    inner: R,
    got: Rc<Cell<usize>>,
}

impl<R: io::Read> io::Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.got.set(self.got.get() + n);
        Ok(n)
    }
}

/// The session log, created `0600` if new, opened to append.
fn open_log(log: &Path) -> Result<File, StartError> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log)
        .map_err(|e| {
            StartError::AfterConnect(format!(
                "cannot open the session log {}: {e}",
                log.display()
            ))
        })
}

fn log_error(log: &Path, e: io::Error) -> StartError {
    StartError::AfterConnect(format!("writing the session log {}: {e}", log.display()))
}

impl SocketStarter {
    /// Sends a watched request that has a time limit (`doctor`, `update`) and reads its reply:
    /// the run's `watch` first, then `limit` for the whole request. Every complete line but the
    /// final control line goes to `line`, without its `\n` and kept to [`DOCTOR_LINE_BYTES`]
    /// bytes, the root step's first line included. The reply is `Interrupted` at either end: with
    /// the watch's own answer beside it, or `None` when it was the limit. After a write that failed,
    /// what the service sent is still read, as for a session: only nothing at all is `NotConnected`.
    #[allow(clippy::too_many_arguments)]
    fn watched_request(
        &self,
        stream: UnixStream,
        request: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
        limit: Duration,
        line: &mut dyn FnMut(Vec<u8>),
    ) -> Result<(SessionRun, Option<Interrupt>), StartError> {
        let shown = self.path.display().to_string();
        let Sent {
            reader,
            got,
            hangup,
            failed_write,
        } = self.send_to_read(stream, request, CONNECT_TIMEOUT, WATCH_EVERY.min(limit))?;
        let started = Instant::now();
        let interrupted = Cell::new(None);
        // Either ends the reply as interrupted; which one it was is kept.
        let watching = || {
            if let Some(i) = watch() {
                interrupted.set(Some(i));
                return Some(i);
            }
            (started.elapsed() >= limit).then_some(Interrupt::Abort)
        };
        let mut partial = Vec::new();
        let mut sink = |bytes: &[u8]| -> io::Result<()> {
            let room = DOCTOR_LINE_BYTES.saturating_sub(partial.len());
            let ends = bytes.ends_with(b"\n");
            let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
            partial.extend_from_slice(&body[..body.len().min(room)]);
            if ends {
                line(std::mem::take(&mut partial));
            }
            Ok(())
        };
        let read = read_reply(reader, &mut sink, Some(&watching), now);
        let _ = hangup.shutdown(Shutdown::Both);
        if let Some(e) = failed_write.filter(|_| got.get() == 0) {
            return Err(StartError::NotConnected(e));
        }
        let outcome = read.map_err(|e| {
            StartError::AfterConnect(format!("reading the reply from {shown}: {e}"))
        })?;
        Ok((outcome.run, interrupted.get()))
    }

    /// [`SessionStarter::update`] with the whole request's time limit given. The answer is the
    /// last line before `exit 0`: any other exit code, or any other line there, is no answer. Nor is
    /// a line over [`MAX_CONTROL_LINE`], which the service never writes: it is neither read nor quoted.
    pub fn update_within(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
        limit: Duration,
    ) -> Result<UpdateRun, StartError> {
        check_word("build", build).map_err(StartError::NotConnected)?;
        check_word("area", area).map_err(StartError::NotConnected)?;
        self.update_on(self.open()?, build, area, watch, now, limit)
    }

    /// [`SocketStarter::update_within`] on a connection already open, `build` and `area` already
    /// checked to be one word each (a seam for tests).
    pub fn update_on(
        &self,
        stream: UnixStream,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
        limit: Duration,
    ) -> Result<UpdateRun, StartError> {
        let mut last = Vec::new();
        let mut before = Vec::new();
        let mut keep = |line: Vec<u8>| before = std::mem::replace(&mut last, line);
        let request = format!("update {build} {area}\n");
        let (run, ended) = self.watched_request(stream, &request, watch, now, limit, &mut keep)?;
        let worktree = before
            .starts_with(WORKTREE_LINE.as_bytes())
            .then(|| escape_controls(&String::from_utf8_lossy(&before)));
        last.push(b'\n');
        let shown = self.path.display();
        let answer = match run.reply {
            SessionReply::Refused(reason) => return Err(StartError::Refused(reason)),
            SessionReply::Exited(_) if last.len() > MAX_CONTROL_LINE => Err(format!(
                "the build user's side answered the update request with a line longer than a \
                 control line's {MAX_CONTROL_LINE} bytes ({shown})"
            )),
            SessionReply::Exited(0) => Updated::parse(&last).ok_or_else(|| {
                format!("the build user's side gave no answer to the update request ({shown})")
            }),
            // A refusal of the wrapper's comes here: systemd adds the exit line after it.
            SessionReply::Exited(code) => Err(match control(&last, "refused") {
                Some(reason) => update_late_refused(reason),
                None => format!("the update request ended with exit {code} ({shown})"),
            }),
            SessionReply::LateRefused(reason) => Err(update_late_refused(&reason)),
            SessionReply::Interrupted(_) => Err(match ended {
                Some(i) => format!("the driver ended the update ({})", i.word()),
                None => format!(
                    "the update request gave no answer within {} seconds ({shown})",
                    limit.as_secs_f64()
                ),
            }),
            SessionReply::Closed => Err(format!(
                "the update request ended without an exit line ({shown})"
            )),
        };
        Ok(UpdateRun {
            accepted: run.accepted,
            answer,
            unjournaled: run.unjournaled,
            worktree,
        })
    }

    /// [`SessionStarter::doctor_watched`] with the whole request's time limit given.
    pub fn doctor_watched_within(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
        limit: Duration,
    ) -> DoctorRun {
        let failed = |e: String| DoctorRun {
            accepted: None,
            result: Err(DoctorFailure::Failed(e)),
            unjournaled: None,
        };
        if let Err(e) = check_word("build", build) {
            return failed(e);
        }
        let mut lines = Vec::new();
        let mut keep = |line: Vec<u8>| lines.push(String::from_utf8_lossy(&line).into_owned());
        let request = format!("doctor {build}\n");
        let answered = self
            .open()
            .and_then(|s| self.watched_request(s, &request, watch, now, limit, &mut keep));
        let (run, ended) = match answered {
            Ok(r) => r,
            Err(e) => return failed(e.to_string()),
        };
        let result = match run.reply {
            SessionReply::Exited(code) => {
                if !lines.is_empty() {
                    lines.remove(0);
                }
                Ok((lines, code))
            }
            SessionReply::Interrupted(_) => match ended {
                Some(i) => Err(DoctorFailure::Interrupted(i)),
                None => Err(DoctorFailure::TimedOut),
            },
            SessionReply::Refused(reason) => Err(DoctorFailure::Refused(reason)),
            SessionReply::LateRefused(reason) => Err(DoctorFailure::LateRefused(reason)),
            SessionReply::Closed => Err(DoctorFailure::Failed(format!(
                "the build user's doctor ended without an exit line ({})",
                self.path.display()
            ))),
        };
        DoctorRun {
            accepted: run.accepted,
            result,
            unjournaled: run.unjournaled,
        }
    }
}

/// An `update` request refused after the root step's line: the build user's side's own word, so
/// unverified, with any raw control character escaped.
fn update_late_refused(reason: &str) -> String {
    format!(
        "the build user's side refused the update request (its own line, unverified): refused {}",
        escape_controls(reason)
    )
}

impl SessionStarter for SocketStarter {
    fn session(
        &self,
        build: &str,
        area: &str,
        body: &Body,
        log: &Path,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        self.session_with(build, area, body, log, watch, now, SendOptions::default())
    }

    fn send_buffer(&self) -> Option<usize> {
        send_buffer_given().ok()
    }

    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        self.doctor_within(build, DOCTOR_TIMEOUT)
    }

    fn doctor_noted(&self, build: &str) -> DoctorNoted {
        self.doctor_noted_within(build, DOCTOR_TIMEOUT)
    }

    fn doctor_watched(
        &self,
        build: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> DoctorRun {
        self.doctor_watched_within(build, watch, now, DOCTOR_TIMEOUT)
    }

    fn update(
        &self,
        build: &str,
        area: &str,
        watch: &dyn Fn() -> Option<Interrupt>,
        now: &dyn Fn() -> String,
    ) -> Result<UpdateRun, StartError> {
        self.update_within(build, area, watch, now, UPDATE_TIMEOUT)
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

fn first_line(line: &[u8], now: &dyn Fn() -> String) -> First {
    if line == b"factoryctl: ready\n" {
        First::Ready
    } else if let Some(rest) = control(line, "accepted") {
        match rest.split_once(' ') {
            Some((nonce, paths)) if is_nonce(nonce) && !paths.trim().is_empty() => {
                First::Accepted(Accepted {
                    nonce: nonce.to_string(),
                    paths: paths.to_string(),
                    received: now(),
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

/// The reason of a complete `factoryctl: unjournaled <why>` line: not blank, with no tab or raw
/// control character (the root step escapes it). `None` for anything else.
fn unjournaled_of(line: &[u8]) -> Option<String> {
    let why = control(line, "unjournaled")?;
    (!why.trim().is_empty() && !why.contains('\t') && escape_controls(why) == why)
        .then(|| why.to_string())
}

/// A refusal's reason, saying when the root step's decision was not written to factoryctl's
/// journal; a refusal for that reason (`journal: …`) says it already.
fn with_unjournaled(reason: String, unjournaled: Option<String>) -> String {
    match unjournaled {
        Some(why) if refusal_word(&reason) != Some("journal") => {
            format!("{reason} (this decision was not written to factoryctl's journal: {why})")
        }
        _ => reason,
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
    now: &dyn Fn() -> String,
) -> io::Result<ReplyOutcome> {
    // The current line, while it may still be a control line (at most MAX_CONTROL_LINE bytes).
    let mut current: Vec<u8> = Vec::new();
    // The current line is output, already being streamed.
    let mut streaming = false;
    // The last complete control-shaped line, not yet sent: it may be the final one.
    let mut held: Option<Vec<u8>> = None;
    // How the first line read, once it is decided.
    let mut first: Option<First> = None;
    // The root step's `unjournaled <why>`, when it came directly before its first line.
    let mut unjournaled: Option<String> = None;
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
                // The root step's `unjournaled` line, once, directly before its first line
                // (0.3.0, #94): kept, never logged, never held as a final line.
                let note = (first.is_none() && unjournaled.is_none())
                    .then(|| unjournaled_of(&line))
                    .flatten();
                if note.is_some() {
                    unjournaled = note;
                } else {
                    if first.is_none() {
                        first = Some(first_line(&line, now));
                    }
                    held = Some(line);
                }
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
        // The root step refused: the session never started, whatever came after. A decision
        // not written to the journal says so in the reason.
        (First::Refused(reason), _) => {
            SessionReply::Refused(with_unjournaled(reason, unjournaled.take()))
        }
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
        run: SessionRun {
            reply,
            accepted,
            unjournaled,
        },
        read_error,
    })
}

/// The most bytes of one log line [`session_stop`] reads. A longer line that is Claude Code's
/// (it starts with `{`) makes the answer [`SessionStop::Other`]; it is never held whole.
const MAX_LOG_LINE: usize = 1024 * 1024;

/// One line of the log, read with a bound.
enum LogLine {
    /// A whole line, without its `\n`.
    Line(Vec<u8>),
    /// A line over [`MAX_LOG_LINE`]: its first bytes (at most 1), so that whether it starts
    /// with `{` can be told; the rest was skipped without being held.
    TooLong(Option<u8>),
    /// The end of the log.
    End,
    /// The log could not be read further.
    Failed,
}

/// The next line of `reader`, held to [`MAX_LOG_LINE`] bytes.
fn bounded_line<R: BufRead>(reader: &mut R) -> LogLine {
    let mut line = Vec::new();
    let mut first: Option<u8> = None;
    let mut too_long = false;
    let mut any = false;
    loop {
        let buf = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return LogLine::Failed,
        };
        if buf.is_empty() {
            if !any {
                return LogLine::End;
            }
            break;
        }
        any = true;
        let (piece, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], Some(i + 1)),
            None => (buf, None),
        };
        if first.is_none() {
            first = piece.first().copied();
        }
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
    if too_long {
        LogLine::TooLong(first)
    } else {
        LogLine::Line(line)
    }
}

/// An account error Claude Code names, or `credits_required` on a limit's event: the session
/// cannot go on until the owner acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountError {
    AuthenticationFailed,
    OauthOrgNotAllowed,
    AccountOnHold,
    BillingError,
    ModelNotFound,
    CloudCredentialError,
    /// A `rate_limit` whose event has `errorCode: "credits_required"`.
    CreditsRequired,
}

impl AccountError {
    /// Claude Code's own name for it (`credits_required` is the event's `errorCode`).
    pub fn as_str(self) -> &'static str {
        match self {
            AccountError::AuthenticationFailed => "authentication_failed",
            AccountError::OauthOrgNotAllowed => "oauth_org_not_allowed",
            AccountError::AccountOnHold => "account_on_hold",
            AccountError::BillingError => "billing_error",
            AccountError::ModelNotFound => "model_not_found",
            AccountError::CloudCredentialError => "cloud_credential_error",
            AccountError::CreditsRequired => "credits_required",
        }
    }

    fn of(name: &str) -> Option<AccountError> {
        Some(match name {
            "authentication_failed" => AccountError::AuthenticationFailed,
            "oauth_org_not_allowed" => AccountError::OauthOrgNotAllowed,
            "account_on_hold" => AccountError::AccountOnHold,
            "billing_error" => AccountError::BillingError,
            "model_not_found" => AccountError::ModelNotFound,
            "cloud_credential_error" => AccountError::CloudCredentialError,
            _ => return None,
        })
    }
}

/// Why a session ended, read from Claude Code's own stream-json events (0.2.0, Task 11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStop {
    /// `Exited(0)`, whatever the log says.
    Finished,
    /// The plan's usage limit: `kind` is the event's `rateLimitType` (1 to 32 characters of
    /// `[a-z0-9_]`), `resets_at` its `resetsAt` (Unix seconds) when that is a whole number of 0
    /// or more.
    UsageLimit {
        resets_at: Option<i64>,
        kind: String,
    },
    /// The service failed or was unreachable (`server_error`, `overloaded`), or refused with a
    /// `rate_limit` that is not the plan's limit (servers busy, extra usage in use); or Claude
    /// Code would not start because the organisation's settings could not be loaded
    /// ([`SETTINGS_NOT_LOADED`]).
    Service,
    /// An account error: the owner must act.
    Account { error: AccountError },
    /// Everything else: another or unknown error, no error, no `result`, a log that cannot be
    /// read, a reply that is not `Exited`.
    Other,
}

/// What the log of a session says: why it ended, and whether it did any work (an `assistant`
/// object without an `error`, a subagent's included).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnd {
    pub stop: SessionStop,
    pub worked: bool,
    /// Claude Code would not start because the organisation's settings could not be loaded
    /// ([`SETTINGS_NOT_LOADED`]; then `stop` is `Service`): the driver skips the build user's
    /// `doctor` after it, which would find the same fetch failing (0.2.0, Task 13).
    pub settings_not_loaded: bool,
}

/// The last main-session `assistant` object seen: its `error` (`None` when it has none), and
/// the last `rate_limit_event` before it.
#[derive(Clone)]
struct Turn {
    error: Option<serde_json::Value>,
    event: Option<serde_json::Value>,
}

/// The first sentence of the one line Claude Code prints, on stderr, when it will not start
/// because the organisation's settings could not be loaded: their fetch failed, stalled or was
/// refused, with `forceRemoteSettingsRefresh` in the managed settings (2.1.330, against
/// `tests/claude-api/`, rows `settings-500`, `settings-stall`, `settings-401`). It exits 1
/// before any request for a model, and prints no stream-json.
pub const SETTINGS_NOT_LOADED: &str =
    "Your organization requires remote managed settings to load, but they could not be loaded.";

/// The most models a session's figures may name before they are taken as unknown.
const MAX_MODELS: usize = 20;

/// The longest name of a model kept, in bytes.
const MAX_MODEL_NAME: usize = 100;

/// The session's tokens and cost from the last `result` line of its `log` (0.3.0, #82): the
/// `result` object's `usage` (`input_tokens`, `output_tokens`, `cache_read_input_tokens`,
/// `cache_creation_input_tokens`), `total_cost_usd` and the names of `modelUsage`, as Claude Code
/// 2.1.330 writes them (`tests/claude-api/evidence/2.1.330/`; the figures are the whole session's,
/// summed over its requests, row `after-ok`).
///
/// `None`, unknown and never zero, when there is no such line, or the last is broken: a line that
/// starts with `{` but is not a JSON object or is longer than [`MAX_LOG_LINE`] after the last
/// `result` may have been one. Also when a figure is missing, not a whole number of 0 or more, or
/// above [`crate::state::usage::MAX_TOKENS`]; when the cost is not a number of 0 or more up to
/// [`crate::state::usage::MAX_COST_USD`]; and when `modelUsage` is not an object of at most 20
/// models, each named by 1 to 100 printable ASCII characters other than a space. A log that cannot
/// be read is unknown too.
///
/// The figures are the session's own report: its process writes the log, so they decide nothing.
pub fn usage_of(log: &Path) -> Option<crate::state::Usage> {
    let file = File::open(log).ok()?;
    let mut reader = BufReader::new(file);
    let mut last: Option<serde_json::Map<String, serde_json::Value>> = None;
    loop {
        let line = match bounded_line(&mut reader) {
            LogLine::End => break,
            LogLine::Failed => return None,
            LogLine::TooLong(first) => {
                if first == Some(b'{') {
                    last = None;
                }
                continue;
            }
            LogLine::Line(l) => l,
        };
        if line.first() != Some(&b'{') {
            continue;
        }
        match serde_json::from_slice(&line) {
            Ok(serde_json::Value::Object(object)) => {
                if object.get("type").and_then(|v| v.as_str()) == Some("result") {
                    last = Some(object);
                }
            }
            _ => last = None,
        }
    }
    usage_in(&last?)
}

/// The figures of one `result` object ([`usage_of`]'s rules).
fn usage_in(result: &serde_json::Map<String, serde_json::Value>) -> Option<crate::state::Usage> {
    use crate::state::usage::{MAX_TOKENS, cost_ok};
    let usage = result.get("usage")?.as_object()?;
    let count = |key: &str| {
        usage
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .filter(|n| *n <= MAX_TOKENS)
    };
    let cost_usd = result
        .get("total_cost_usd")
        .and_then(serde_json::Value::as_f64)
        .filter(|c| cost_ok(*c))?;
    let named = result.get("modelUsage")?.as_object()?;
    if named.len() > MAX_MODELS {
        return None;
    }
    let mut models = Vec::new();
    for name in named.keys() {
        let plain = (1..=MAX_MODEL_NAME).contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_graphic());
        if !plain {
            return None;
        }
        models.push(name.clone());
    }
    models.sort();
    Some(crate::state::Usage {
        input: count("input_tokens")?,
        output: count("output_tokens")?,
        cache_read: count("cache_read_input_tokens")?,
        cache_written: count("cache_creation_input_tokens")?,
        cost_usd,
        models,
        more_models: 0,
    })
}

/// Why session `reply` ended, from its `log` ([`session_end`]'s `stop`).
pub fn session_stop(reply: &SessionReply, log: &Path) -> SessionStop {
    session_end(reply, log).stop
}

/// Why a session ended, and whether it worked, from Claude Code's own events in its `log`
/// (docs/04, "Why a session ended"). No message text is ever searched, apart from one ending
/// that has no events: [`SETTINGS_NOT_LOADED`].
///
/// `Exited(0)` is `Finished`; every other reply that is not `Exited` is `Other` (its log is still
/// read for `worked`). A non-zero exit
/// is `UsageLimit`, `Service` or `Account` only when the log's last `result` object has
/// `is_error: true` and a `terminal_reason` that is missing or `api_error`; the error is that of
/// the last main-session `assistant` object (its `parent_tool_use_id` missing or null) before
/// that result, and the event read is the last `rate_limit_event` before that `assistant`.
///
/// A line that does not start with `{` is skipped (the log also holds `factoryctl: ready`,
/// stderr and the exit line). A line that does, but is not a JSON object or is longer than
/// [`MAX_LOG_LINE`], and a log that cannot be read, make it `Other`. The shapes are those Claude
/// Code wrote against a stand-in for the service (`tests/claude-api/`, which reruns them).
///
/// `Exited(1)` with no line starting with `{` at all (Claude Code never started a session) and a
/// line starting with [`SETTINGS_NOT_LOADED`] is `Service`: the organisation's settings could not
/// be loaded, which `forceRemoteSettingsRefresh` makes an ending (0.2.0, Task 13). No tool can
/// have run to write that line.
pub fn session_end(reply: &SessionReply, log: &Path) -> SessionEnd {
    let other = |worked| SessionEnd {
        stop: SessionStop::Other,
        worked,
        settings_not_loaded: false,
    };
    // Whether it worked is read whatever the reply, for the driver's count of quick failures.
    let code = match reply {
        SessionReply::Exited(c) => Some(*c),
        _ => None,
    };
    let Ok(file) = File::open(log) else {
        let stop = if code == Some(0) {
            SessionStop::Finished
        } else {
            SessionStop::Other
        };
        return SessionEnd {
            stop,
            worked: false,
            settings_not_loaded: false,
        };
    };
    let mut reader = BufReader::new(file);
    let mut worked = false;
    let mut broken = false;
    let mut last_event: Option<serde_json::Value> = None;
    let mut last_turn: Option<Turn> = None;
    // The last `result`, and the turn that came before it.
    let mut last_result: Option<(serde_json::Value, Option<Turn>)> = None;
    // Whether a line started with `{`, and whether one started with SETTINGS_NOT_LOADED.
    let mut events = false;
    let mut settings_not_loaded = false;
    loop {
        let line = match bounded_line(&mut reader) {
            LogLine::End => break,
            LogLine::Failed => {
                broken = true;
                break;
            }
            LogLine::TooLong(first) => {
                if first == Some(b'{') {
                    broken = true;
                    events = true;
                }
                continue;
            }
            LogLine::Line(l) => l,
        };
        if line.first() != Some(&b'{') {
            if line.starts_with(SETTINGS_NOT_LOADED.as_bytes()) {
                settings_not_loaded = true;
            }
            continue;
        }
        events = true;
        let Ok(serde_json::Value::Object(object)) = serde_json::from_slice(&line) else {
            broken = true;
            continue;
        };
        let kind = object.get("type").and_then(|v| v.as_str());
        match kind {
            Some("assistant") => {
                let error = object.get("error").filter(|e| !e.is_null()).cloned();
                if error.is_none() {
                    worked = true;
                }
                let main = object
                    .get("parent_tool_use_id")
                    .is_none_or(serde_json::Value::is_null);
                if main {
                    last_turn = Some(Turn {
                        error,
                        event: last_event.clone(),
                    });
                }
            }
            Some("rate_limit_event") => last_event = Some(serde_json::Value::Object(object)),
            Some("result") => {
                last_result = Some((serde_json::Value::Object(object), last_turn.clone()));
            }
            _ => {}
        }
    }
    match code {
        Some(0) => {
            return SessionEnd {
                stop: SessionStop::Finished,
                worked,
                settings_not_loaded: false,
            };
        }
        Some(_) => {}
        None => return other(worked),
    }
    if broken {
        return other(worked);
    }
    if code == Some(1) && !events && settings_not_loaded {
        return SessionEnd {
            stop: SessionStop::Service,
            worked,
            settings_not_loaded: true,
        };
    }
    let Some((result, turn)) = last_result else {
        return other(worked);
    };
    let failed = result.get("is_error").and_then(|v| v.as_bool()) == Some(true);
    let terminal = match result.get("terminal_reason") {
        None => true,
        Some(v) => v.as_str() == Some("api_error"),
    };
    if !failed || !terminal {
        return other(worked);
    }
    let Some(Turn {
        error: Some(error),
        event,
    }) = turn
    else {
        return other(worked);
    };
    let stop = match error.as_str() {
        Some("rate_limit") => limit_stop(event.as_ref()),
        Some("server_error" | "overloaded") => SessionStop::Service,
        Some(name) => match AccountError::of(name) {
            Some(error) => SessionStop::Account { error },
            None => SessionStop::Other,
        },
        None => SessionStop::Other,
    };
    SessionEnd {
        stop,
        worked,
        settings_not_loaded: false,
    }
}

/// A `rate_limit` error, by the last `rate_limit_event` before it: `credits_required` is an
/// account's; no event, no `rateLimitType`, or one that does not block, is the service's; a
/// `rateLimitType` that is not valid is `Other`; otherwise the plan's limit.
fn limit_stop(event: Option<&serde_json::Value>) -> SessionStop {
    let Some(event) = event else {
        return SessionStop::Service;
    };
    let empty = serde_json::Map::new();
    let info = event
        .get("rate_limit_info")
        .and_then(|v| v.as_object())
        .unwrap_or(&empty);
    let says = |k: &str, want: &str| info.get(k).and_then(|v| v.as_str()) == Some(want);
    let credits = says("errorCode", "credits_required")
        || event.get("errorCode").and_then(|v| v.as_str()) == Some("credits_required");
    if credits {
        return SessionStop::Account {
            error: AccountError::CreditsRequired,
        };
    }
    let kind = match info.get("rateLimitType") {
        None | Some(serde_json::Value::Null) => return SessionStop::Service,
        Some(serde_json::Value::String(k)) if valid_kind(k) => k.clone(),
        Some(_) => return SessionStop::Other,
    };
    let blocks = says("status", "rejected")
        && info.get("isUsingOverage").and_then(|v| v.as_bool()) != Some(true)
        && !says("overageStatus", "allowed")
        && !says("overageStatus", "allowed_warning");
    if !blocks {
        return SessionStop::Service;
    }
    let resets_at = info
        .get("resetsAt")
        .and_then(|v| v.as_i64())
        .filter(|t| *t >= 0);
    SessionStop::UsageLimit { resets_at, kind }
}

/// A `rateLimitType` factoryctl shows: 1 to 32 characters of `[a-z0-9_]`.
fn valid_kind(k: &str) -> bool {
    (1..=32).contains(&k.len())
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Why a session ended, for the `session_ended` event: [`session_stop`]'s answer as a word, and
/// `aborted` for a session the driver ended.
pub fn end_reason(reply: &SessionReply, log: &Path) -> SessionEndReason {
    if let SessionReply::Interrupted(_) = reply {
        return SessionEndReason::Aborted;
    }
    reason_of(&session_stop(reply, log))
}

/// The `session_ended` word for a [`SessionStop`].
pub fn reason_of(stop: &SessionStop) -> SessionEndReason {
    match stop {
        SessionStop::Finished => SessionEndReason::Finished,
        SessionStop::UsageLimit { .. } => SessionEndReason::UsageLimit,
        SessionStop::Service => SessionEndReason::Service,
        SessionStop::Account { .. } => SessionEndReason::Account,
        SessionStop::Other => SessionEndReason::Failed,
    }
}

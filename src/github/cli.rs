//! `gh api` as a child process: its arguments, its time limits, and how a failed run is read
//! ([`parse_failure`], [`gh_kind`]). `GhCli` is the `Gh` trait over it; the bounded runner that
//! `run`, `doctor`, `status` and `rulings` use is `doctor::sys::BoundedGh`, which reads failures
//! the same way. factoryctl never reads or passes a token; `gh` uses the calling user's own login.

use std::time::Duration;

use serde_json::Value;

use super::comments::CommentsVars;
use super::{Gh, GhError, GhErrorKind, Method};

/// The longest a read (`GET`, and the comments' GraphQL read) may take before `gh` is killed
/// (0.2.0, Task 15, review C3). A read that timed out is [`GhErrorKind::Unreachable`].
pub const READ_LIMIT: Duration = Duration::from_secs(60);

/// The longest a write may take before `gh` is killed. A write that timed out has an unknown
/// result: it is [`GhErrorKind::Unreachable`], and the driver never sends it again as it is
/// (a merge is read back first; a comment is looked for first).
pub const WRITE_LIMIT: Duration = Duration::from_secs(120);

/// `gh api` through `/usr/bin/gh` with [`READ_LIMIT`] and [`WRITE_LIMIT`]: the driver's GitHub.
pub struct GhCli;

/// The arguments of `gh`: `api --method <M> <path> -f k=v …`, nothing else.
pub fn gh_cli_args(method: Method, path: &str, fields: &[(&str, &str)]) -> Vec<String> {
    let mut args = vec![
        "api".to_string(),
        "--method".to_string(),
        method.as_str().to_string(),
        path.to_string(),
    ];
    for (k, v) in fields {
        args.push("-f".to_string());
        args.push(format!("{k}={v}"));
    }
    args
}

/// The error for a failed `gh` REST call ([`parse_failure_as`]).
pub fn parse_failure(stdout: &str, stderr: &str) -> GhError {
    parse_failure_as(stdout, stderr, false)
}

/// The error for a failed `gh` run (its exit not 0): the status is the NNN of `(HTTP NNN)` or
/// of a line `gh: HTTP NNN` on stderr ([`http_status`]); the message is the `message` of
/// stdout's JSON, followed by its `errors` when they hold text (`<message>: <error>; <error>`),
/// else the first line of stderr; the kind is [`gh_kind`]'s. GitHub sometimes puts the reason
/// only in `errors`: a private repository's interaction limits answer `"message":"Server
/// Error","errors":"Interaction limits are not available for private repositories."` (gh 2.46.0,
/// 2026-11-24). `graphql` when the call was the comments' GraphQL read: its `errors` decide.
pub fn parse_failure_as(stdout: &str, stderr: &str, graphql: bool) -> GhError {
    let status = http_status(stderr);
    let json = serde_json::from_str::<Value>(stdout).ok();
    let from_json = json.as_ref().and_then(|v| {
        let message = v.get("message").and_then(Value::as_str)?;
        let errors = errors_text(v.get("errors"));
        Some(if errors.is_empty() {
            message.to_string()
        } else {
            format!("{message}: {}", errors.join("; "))
        })
    });
    let from_graphql = || {
        let list = json.as_ref()?.get("errors")?.as_array()?;
        let text: Vec<String> = list
            .iter()
            .filter_map(|e| e.get("message").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        (!text.is_empty()).then(|| text.join("; "))
    };
    let message = from_json
        .or_else(|| graphql.then(from_graphql).flatten())
        .unwrap_or_else(|| {
            let line = first_line(stderr);
            if line.is_empty() {
                "gh failed without a message".to_string()
            } else {
                line.to_string()
            }
        });
    let kind = gh_kind(status, stdout, stderr, graphql);
    GhError {
        status,
        message,
        kind,
    }
}

/// The first line of `text` that is not blank, trimmed.
fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// The HTTP status `gh` printed on stderr, in either form it uses (review C2): a line ending in
/// gh's suffix ` (HTTP 502)`, when the body had a message, or a line beginning `gh: HTTP 502` (or
/// `HTTP 502`) when it had none. Only those places are read (review M6): a status-like text inside
/// GitHub's own message, echoed by gh, is not taken for it.
pub fn http_status(stderr: &str) -> Option<u16> {
    let digits = |rest: &str| -> Option<u16> {
        let d: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if d.len() == 3 { d.parse().ok() } else { None }
    };
    let suffix = |l: &str| -> Option<u16> {
        let body = l.strip_suffix(')')?;
        let i = body.rfind(" (HTTP ")?;
        let d = &body[i + " (HTTP ".len()..];
        if d.len() == 3 { digits(d) } else { None }
    };
    stderr.lines().map(str::trim).find_map(|l| {
        suffix(l).or_else(|| {
            let start = l.strip_prefix("gh: ").unwrap_or(l);
            digits(start.strip_prefix("HTTP ")?)
        })
    })
}

/// Why a failed `gh` run failed (0.2.0, Task 15; docs/06, "GitHub outages"), from its HTTP
/// status (if any), its stdout and its stderr. Seen with gh 2.46.0 on 2026-12-01, with no
/// network (`error connecting to api.github.com`), a closed port (`Get "https://…": dial tcp …:
/// connect: connection refused`) and a fake token (`gh: Bad credentials (HTTP 401)`).
///
/// - GraphQL (`graphql`): the answer's `errors` decide, whatever the status ([`graphql_kind`]).
/// - 500, 502, 503, 504 and 429 are `Busy`, whether or not the body can be read; a 403 whose
///   message says `rate limit` is `Busy`, any other 403 and a 401 are `Rejected`; any other
///   status is `Other`.
/// - With no status: stderr's first line `error connecting to <host>`, or `<Method>
///   "https://…": ` followed by a known network failure (`dial tcp`, `i/o timeout`, `TLS
///   handshake timeout`, `connection reset`, `EOF`), is `Unreachable`; an answer cut off
///   before its end (`unexpected EOF`, or a body that begins as JSON and does not parse) is
///   `Busy`; anything else (a certificate error, an unknown message) is `Other`. Only stderr's
///   first line is read for the network failure, so a message inside GitHub's own JSON never
///   makes an error `Unreachable`.
pub fn gh_kind(status: Option<u16>, stdout: &str, stderr: &str, graphql: bool) -> GhErrorKind {
    if graphql
        && let Ok(v) = serde_json::from_str::<Value>(stdout)
        && let Some(errors) = v.get("errors").and_then(Value::as_array)
        && !errors.is_empty()
    {
        return graphql_kind(errors);
    }
    match status {
        Some(500 | 502 | 503 | 504 | 429) => return GhErrorKind::Busy,
        Some(401) => return GhErrorKind::Rejected,
        Some(403) => {
            let said = serde_json::from_str::<Value>(stdout)
                .ok()
                .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| first_line(stderr).to_string());
            return if said.to_ascii_lowercase().contains("rate limit") {
                GhErrorKind::Busy
            } else {
                GhErrorKind::Rejected
            };
        }
        Some(_) => return GhErrorKind::Other,
        None => {}
    }
    let line = first_line(stderr);
    let line = line.strip_prefix("gh: ").unwrap_or(line);
    if line.starts_with("error connecting to ") {
        return GhErrorKind::Unreachable;
    }
    if let Some(failure) = request_failure(line) {
        if failure.contains("unexpected EOF") {
            return GhErrorKind::Busy;
        }
        let network = failure.starts_with("dial tcp")
            || failure.contains("i/o timeout")
            || failure.contains("TLS handshake timeout")
            || failure.contains("connection reset")
            || failure == "EOF"
            || failure.ends_with(": EOF");
        if network {
            return GhErrorKind::Unreachable;
        }
    }
    if line.contains("unexpected EOF") {
        return GhErrorKind::Busy;
    }
    let body = stdout.trim_start();
    if (body.starts_with('{') || body.starts_with('['))
        && serde_json::from_str::<Value>(stdout).is_err()
    {
        return GhErrorKind::Busy;
    }
    GhErrorKind::Other
}

/// The failure of a line `<Method> "https://…": <failure>`, as Go's HTTP client words a request
/// that got no answer.
fn request_failure(line: &str) -> Option<&str> {
    let (method, rest) = line.split_once(' ')?;
    if !matches!(
        method,
        "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "GET" | "POST" | "PUT" | "PATCH"
    ) {
        return None;
    }
    let rest = rest.strip_prefix("\"https://")?;
    let (_, failure) = rest.split_once("\": ")?;
    Some(failure)
}

/// The kind of a GraphQL answer's `errors`: each is `Busy` (`RATE_LIMITED`, a message saying
/// `rate limit`, or `Something went wrong while executing your query`, seen), `Rejected`
/// (`FORBIDDEN`, `NOT_FOUND` (seen), `INSUFFICIENT_SCOPES`) or `Other`; with several, the first
/// of `Rejected`, `Other`, `Busy` that any of them is. No error at all is `Other`.
pub fn graphql_kind(errors: &[Value]) -> GhErrorKind {
    let kinds: Vec<GhErrorKind> = errors
        .iter()
        .map(|e| {
            let kind = e.get("type").and_then(Value::as_str).unwrap_or("");
            let message = e.get("message").and_then(Value::as_str).unwrap_or("");
            if matches!(kind, "FORBIDDEN" | "NOT_FOUND" | "INSUFFICIENT_SCOPES") {
                GhErrorKind::Rejected
            } else if kind == "RATE_LIMITED"
                || message.to_ascii_lowercase().contains("rate limit")
                || message.contains("Something went wrong while executing your query")
            {
                GhErrorKind::Busy
            } else {
                GhErrorKind::Other
            }
        })
        .collect();
    for k in [GhErrorKind::Rejected, GhErrorKind::Other, GhErrorKind::Busy] {
        if kinds.contains(&k) {
            return k;
        }
    }
    GhErrorKind::Other
}

/// The texts of a JSON answer's `errors`: a string, or a list of strings or of objects with a
/// `message`. Anything else gives no text.
fn errors_text(errors: Option<&Value>) -> Vec<String> {
    match errors {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(|e| match e {
                Value::String(s) => Some(s.clone()),
                other => other
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The error for a `gh` that ran past its limit and was killed: `Unreachable`; for a write, its
/// result is unknown, and the message says so.
pub fn timed_out(method: Method, limit: Duration) -> GhError {
    let unknown = if method == Method::Get {
        ""
    } else {
        "; whether the write was made is not known"
    };
    GhError {
        status: None,
        message: format!("gh did not finish in {} s{unknown}", limit.as_secs()),
        kind: GhErrorKind::Unreachable,
    }
}

/// The answer of a `gh` that exited 0: its stdout's JSON (nothing at all is `null`). A whole
/// answer that cannot be read is `Other`.
pub fn parse_answer(stdout: &str) -> Result<Value, GhError> {
    if stdout.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(stdout).map_err(|e| {
        GhError::other(format!(
            "unparseable answer: {e}: {}",
            stdout.chars().take(200).collect::<String>()
        ))
    })
}

impl Gh for GhCli {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError> {
        crate::doctor::sys::BoundedGh::for_driver().call(method, path, fields)
    }

    fn comments_page(&self, vars: &CommentsVars) -> Result<Value, GhError> {
        crate::doctor::sys::BoundedGh::for_driver().comments_page(vars)
    }
}

//! GitHub, through `gh api` (REST), with one exception: the read of an issue's comments and
//! their history ([`comments::COMMENTS_QUERY`], GraphQL, docs/02). Everything that talks to
//! GitHub takes a `&dyn Gh`, so tests use `fake::FakeGh` and never run `gh`.

#![deny(clippy::indexing_slicing)]

pub mod area;
pub mod cli;
pub mod comments;
pub mod fake;
pub mod history;
pub mod meta;
pub mod writes;

use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// An HTTP method of the GitHub REST API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// A failed GitHub call: the HTTP status when known, a message, and why it failed, which says
/// whether it is waited out ([`GhErrorKind::waits`]).
#[derive(Debug, Clone, thiserror::Error)]
#[error("GitHub: {}{}", .message, status_suffix(.status))]
pub struct GhError {
    pub status: Option<u16>,
    pub message: String,
    pub kind: GhErrorKind,
}

impl GhError {
    /// An error of kind [`GhErrorKind::Other`] with no status: an answer that cannot be read, or
    /// is not the one asked for.
    pub fn other(message: impl Into<String>) -> GhError {
        GhError {
            status: None,
            message: message.into(),
            kind: GhErrorKind::Other,
        }
    }
}

/// Why a GitHub call failed (0.2.0, Task 15; docs/06, "GitHub outages"). Set where the error is
/// made ([`cli::gh_kind`] for `gh`'s own failures). Only `Unreachable` and `Busy` are waited
/// out; `Rejected` and `Other` stop the run as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GhErrorKind {
    /// GitHub could not be reached: no DNS, a refused or reset connection, a read that timed out.
    Unreachable,
    /// GitHub answered that it is busy: a 5xx, a 429, a rate limit, or an answer cut off.
    Busy,
    /// GitHub refused the login: a 401, a 403 that is not a rate limit, a GraphQL `FORBIDDEN`.
    Rejected,
    /// Anything else: an answer that cannot be read, another status, `gh` missing.
    Other,
}

impl GhErrorKind {
    /// Whether an error of this kind is waited out, within the area's cap.
    pub fn waits(self) -> bool {
        matches!(self, GhErrorKind::Unreachable | GhErrorKind::Busy)
    }

    /// The word for this kind in messages.
    pub fn as_str(self) -> &'static str {
        match self {
            GhErrorKind::Unreachable => "unreachable",
            GhErrorKind::Busy => "busy",
            GhErrorKind::Rejected => "rejected",
            GhErrorKind::Other => "other",
        }
    }
}

fn status_suffix(status: &Option<u16>) -> String {
    match status {
        Some(s) => format!(" (HTTP {s})"),
        None => String::new(),
    }
}

/// One REST call. `path` is relative (`repos/owner/repo/pulls/5`) and may carry a query string;
/// `fields` are string fields (`-f key=value`).
pub trait Gh {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Result<Value, GhError>;

    /// One page of [`comments::COMMENTS_QUERY`], the only GraphQL factoryctl sends: no other
    /// query can be given. The answer is GraphQL's whole JSON (`data`, and `errors` if any),
    /// which [`comments::look`] checks. A client that cannot send it fails, never answers empty.
    fn comments_page(&self, vars: &comments::CommentsVars) -> Result<Value, GhError> {
        Err(GhError {
            status: None,
            message: format!(
                "this GitHub client cannot read issue #{}'s comments' history",
                vars.number
            ),
            kind: crate::github::GhErrorKind::Other,
        })
    }
}

/// Percent-encodes everything but the RFC 3986 unreserved characters.
pub(crate) fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Standard base64 with padding; GitHub's line breaks are skipped. Anything else is `None`.
pub(crate) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    let mut padding = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                padding += 1;
                continue;
            }
            b'\n' | b'\r' => continue,
            _ => return None,
        };
        if padding > 0 {
            return None;
        }
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if padding > 2 || bits >= 6 {
        return None;
    }
    Some(out)
}

const PER_PAGE: usize = 100;
const MAX_PAGES: usize = 100;

/// Reads every page of a list endpoint with `per_page=100&page=N`, until a page is shorter than
/// 100. `key` names the array inside the answer (`check_runs`), or `None` when the answer is the
/// array. More than 100 pages, or a page of the wrong shape, is an error.
pub fn get_all(gh: &dyn Gh, path: &str, key: Option<&str>) -> Result<Vec<Value>, GhError> {
    get_pages(gh, path, key, |_| Ok(()))
}

/// [`get_all`], showing each whole answer to `page` first, for fields beside the list
/// (`total_count`). An error from `page` stops the reading.
pub(crate) fn get_pages(
    gh: &dyn Gh,
    path: &str,
    key: Option<&str>,
    mut page_seen: impl FnMut(&Value) -> Result<(), GhError>,
) -> Result<Vec<Value>, GhError> {
    let sep = if path.contains('?') { '&' } else { '?' };
    let mut all = Vec::new();
    for page in 1..=MAX_PAGES {
        let answer = gh.call(
            Method::Get,
            &format!("{path}{sep}per_page={PER_PAGE}&page={page}"),
            &[],
        )?;
        page_seen(&answer)?;
        let items = match key {
            None => answer.as_array(),
            Some(k) => answer.get(k).and_then(Value::as_array),
        };
        let Some(items) = items else {
            return Err(GhError {
                status: None,
                message: match key {
                    None => format!("{path}: page {page} is not a list"),
                    Some(k) => format!("{path}: page {page} has no list \"{k}\""),
                },
                kind: crate::github::GhErrorKind::Other,
            });
        };
        let short = items.len() < PER_PAGE;
        all.extend(items.iter().cloned());
        if short {
            return Ok(all);
        }
    }
    Err(GhError {
        status: None,
        message: format!("{path}: more than {MAX_PAGES} pages"),
        kind: crate::github::GhErrorKind::Other,
    })
}

/// An RFC 3339 time as GitHub gives it (`2026-11-20T07:30:00Z`).
pub fn parse_time(s: &str) -> Result<OffsetDateTime, GhError> {
    OffsetDateTime::parse(s, &Rfc3339).map_err(|e| GhError {
        status: None,
        message: format!("unreadable time \"{s}\": {e}"),
        kind: crate::github::GhErrorKind::Other,
    })
}

#[cfg(test)]
mod tests {
    use super::base64_decode;

    #[test]
    fn base64_round_trips() {
        assert_eq!(base64_decode("aGk=").as_deref(), Some(&b"hi"[..]));
        assert_eq!(
            base64_decode("aGkh\naGk=\n").as_deref(),
            Some(&b"hi!hi"[..])
        );
        assert_eq!(base64_decode("").as_deref(), Some(&b""[..]));
        assert!(base64_decode("!!!").is_none());
        assert!(base64_decode("aG=k").is_none());
        assert!(base64_decode("a").is_none());
    }
}

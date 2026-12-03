//! GitHub, through `gh api` (REST), with one exception: the read of an issue's comments and
//! their history ([`comments::COMMENTS_QUERY`], GraphQL, docs/02). Everything that talks to
//! GitHub takes a `&dyn Gh`, so tests use `fake::FakeGh` and never run `gh`.

pub mod area;
pub mod cli;
pub mod comments;
pub mod fake;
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

/// A failed GitHub call: the HTTP status when known, and a message.
#[derive(Debug, Clone, thiserror::Error)]
#[error("GitHub: {}{}", .message, status_suffix(.status))]
pub struct GhError {
    pub status: Option<u16>,
    pub message: String,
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
    })
}

/// An RFC 3339 time as GitHub gives it (`2026-11-20T07:30:00Z`).
pub fn parse_time(s: &str) -> Result<OffsetDateTime, GhError> {
    OffsetDateTime::parse(s, &Rfc3339).map_err(|e| GhError {
        status: None,
        message: format!("unreadable time \"{s}\": {e}"),
    })
}

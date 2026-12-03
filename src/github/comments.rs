//! An issue's comments and their history: the one GraphQL read in factoryctl (0.2.0, Task 14).
//!
//! REST names no editor of a comment, and keeps no record of who deleted one; GraphQL's
//! `userContentEdits` and `CommentDeletedEvent` do (docs/02, "Calling GitHub"; seen 2026-12-01,
//! `reference/github-notes.md`). So whether the owner's rulings were changed by someone else is
//! read here, with [`COMMENTS_QUERY`] alone, through [`Gh::comments_page`], which can send nothing
//! else.
//!
//! Every answer is checked: any `errors` (even beside data, even with HTTP 200), a missing or null
//! issue, list, id, body, author type, count or page field, or a page that does not move on, is a
//! failed read, never an empty list. `author`, `actor`, `deletedCommentAuthor` and `editor` may be
//! null: that is "not named".

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Gh, GhError};
use crate::config::BuildConfig;

/// The one GraphQL operation factoryctl sends: a read of one issue's comments (each with its
/// id, author, text, last edit and the editors of its edits) and of its comment deletion events.
/// The two lists are paged each with its own cursor; a list that is done is no longer asked for.
pub const COMMENTS_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!, \
$comments: String, $events: String, $readComments: Boolean!, $readEvents: Boolean!) { \
repository(owner: $owner, name: $name) { issue(number: $number) { \
comments(first: 100, after: $comments) @include(if: $readComments) { \
pageInfo { hasNextPage endCursor } \
nodes { fullDatabaseId author { login __typename } body lastEditedAt \
userContentEdits(first: 100) { totalCount nodes { id editor { login __typename } } } } } \
timelineItems(first: 100, after: $events, itemTypes: [COMMENT_DELETED_EVENT]) \
@include(if: $readEvents) { pageInfo { hasNextPage endCursor } \
nodes { ... on CommentDeletedEvent { id actor { login __typename } \
deletedCommentAuthor { login __typename } } } } } } }";

/// Where a list's next page starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cursor {
    /// The first page.
    Start,
    /// After this cursor.
    After(String),
    /// The list was read to its end: it is not asked for.
    Done,
}

/// The variables of one [`COMMENTS_QUERY`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentsVars {
    /// The repository's owner and name.
    pub owner: String,
    pub name: String,
    /// The issue's number.
    pub number: u64,
    pub comments: Cursor,
    pub events: Cursor,
}

/// A GitHub account as GraphQL names it: its login and its type (`User`, `Bot`,
/// `Organization`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    pub login: String,
    pub kind: String,
}

impl Actor {
    /// The owner: a `User` whose login is `owner`, ignoring case.
    pub fn is(&self, owner: &str) -> bool {
        self.kind == "User" && self.login.eq_ignore_ascii_case(owner)
    }
}

/// `Some(actor)` is the owner (see [`Actor::is`]); not named is never the owner.
pub fn is_owner(actor: &Option<Actor>, owner: &str) -> bool {
    actor.as_ref().is_some_and(|a| a.is(owner))
}

/// One entry of a comment's edit history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub id: String,
    /// Who made it; `None` when GitHub names nobody.
    pub editor: Option<Actor>,
}

/// One comment on the issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    /// Its id (`fullDatabaseId`, the same number as REST's `id`).
    pub id: u64,
    pub author: Option<Actor>,
    pub body: String,
    /// GitHub's `lastEditedAt`, as text: only ever compared for equality.
    pub last_edited_at: Option<String>,
    /// The edits listed (at most 100).
    pub edits: Vec<Edit>,
    /// How many edits GitHub says there are.
    pub edits_total: u64,
}

/// A comment deletion event on the issue. It names no comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deletion {
    pub id: String,
    /// Who deleted it.
    pub actor: Option<Actor>,
    /// Whose comment it was.
    pub author: Option<Actor>,
}

/// Everything one look read of an issue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueLook {
    pub comments: Vec<Comment>,
    pub deletions: Vec<Deletion>,
}

/// The most pages one read asks for, both lists together.
const MAX_PAGES: usize = 200;
/// How many whole reads a look may take when a list needed more than one page: the look is the
/// first of two in a row that match.
const MAX_READS: usize = 3;

fn bad(what: impl Into<String>) -> GhError {
    GhError {
        status: None,
        message: format!("the comments' read: {}", what.into()),
        kind: crate::github::GhErrorKind::Other,
    }
}

/// The issue's comments and deletion events. When either list needed more than one page, the
/// whole look is read again until two reads in a row match (a deletion between pages can shift
/// them), at most [`MAX_READS`] reads, then a failed read.
pub fn look(gh: &dyn Gh, cfg: &BuildConfig, issue: u64) -> Result<IssueLook, GhError> {
    let (first, paged) = read_once(gh, cfg, issue)?;
    if !paged {
        return Ok(first);
    }
    let mut last = first;
    for _ in 1..MAX_READS {
        let (next, _) = read_once(gh, cfg, issue)?;
        if next == last {
            return Ok(next);
        }
        last = next;
    }
    Err(bad(format!(
        "issue #{issue}'s comments kept changing while they were read, {MAX_READS} reads"
    )))
}

/// One whole read, every page of both lists; whether it took more than one page.
fn read_once(gh: &dyn Gh, cfg: &BuildConfig, issue: u64) -> Result<(IssueLook, bool), GhError> {
    let (owner, name) = cfg.repository.split_once('/').ok_or_else(|| {
        bad(format!(
            "repository \"{}\" is not owner/name",
            cfg.repository
        ))
    })?;
    let mut vars = CommentsVars {
        owner: owner.to_string(),
        name: name.to_string(),
        number: issue,
        comments: Cursor::Start,
        events: Cursor::Start,
    };
    let mut out = IssueLook::default();
    let mut pages = 0;
    while vars.comments != Cursor::Done || vars.events != Cursor::Done {
        pages += 1;
        if pages > MAX_PAGES {
            return Err(bad(format!("issue #{issue}: more than {MAX_PAGES} pages")));
        }
        let answer = gh.comments_page(&vars)?;
        let found = page(&answer, issue)?;
        if vars.comments != Cursor::Done {
            let (list, next) = found
                .comments
                .ok_or_else(|| bad(format!("issue #{issue}: no list \"comments\"")))?;
            out.comments.extend(list);
            vars.comments = moved(&vars.comments, next, issue, "comments")?;
        }
        if vars.events != Cursor::Done {
            let (list, next) = found
                .events
                .ok_or_else(|| bad(format!("issue #{issue}: no list \"timelineItems\"")))?;
            out.deletions.extend(list);
            vars.events = moved(&vars.events, next, issue, "timelineItems")?;
        }
    }
    // A comment or an event listed twice (pages that shifted while they were read): a failed
    // read, never one taken twice.
    let mut ids = std::collections::BTreeSet::new();
    if let Some(c) = out.comments.iter().find(|c| !ids.insert(c.id)) {
        return Err(bad(format!(
            "issue #{issue}: comment {} is listed twice",
            c.id
        )));
    }
    let mut events = std::collections::BTreeSet::new();
    if let Some(d) = out.deletions.iter().find(|d| !events.insert(d.id.clone())) {
        return Err(bad(format!(
            "issue #{issue}: event {} is listed twice",
            d.id
        )));
    }
    Ok((out, pages > 1))
}

/// The cursor after a page: `Done` at the last page; a next page whose cursor is missing, empty
/// or the one just asked with does not move on, and is a failed read.
fn moved(now: &Cursor, next: Option<String>, issue: u64, list: &str) -> Result<Cursor, GhError> {
    match next {
        None => Ok(Cursor::Done),
        Some(c) if c.is_empty() || *now == Cursor::After(c.clone()) => Err(bad(format!(
            "issue #{issue}: the {list} page does not move on"
        ))),
        Some(c) => Ok(Cursor::After(c)),
    }
}

/// What one page held: each list asked for, with the cursor of its next page if there is one.
struct Page {
    comments: Option<(Vec<Comment>, Option<String>)>,
    events: Option<(Vec<Deletion>, Option<String>)>,
}

/// Reads one answer. Any `errors` is a failed read, whatever else it holds, of the kind
/// [`super::cli::graphql_kind`] gives them.
fn page(answer: &Value, issue: u64) -> Result<Page, GhError> {
    if let Some(errors) = answer.get("errors")
        && !errors.is_null()
    {
        let text: Vec<String> = match errors {
            Value::Array(list) => list
                .iter()
                .map(|e| {
                    e.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("an error without a message")
                        .to_string()
                })
                .collect(),
            other => vec![other.to_string()],
        };
        // The errors decide whether the read is waited out (0.2.0, Task 15), whatever else the
        // answer holds.
        let kind = match errors {
            Value::Array(list) => super::cli::graphql_kind(list),
            _ => super::GhErrorKind::Other,
        };
        let mut e = bad(format!("GitHub answered errors: {}", text.join("; ")));
        e.kind = kind;
        return Err(e);
    }
    let found = answer
        .get("data")
        .and_then(|d| d.get("repository"))
        .and_then(|r| r.get("issue"))
        .filter(|i| i.is_object())
        .ok_or_else(|| bad(format!("issue #{issue}: no issue in the answer")))?;
    let comments = match found.get("comments") {
        None => None,
        Some(conn) => Some(connection(conn, "comments", comment)?),
    };
    let events = match found.get("timelineItems") {
        None => None,
        Some(conn) => Some(connection(conn, "timelineItems", deletion)?),
    };
    Ok(Page { comments, events })
}

/// A connection: its nodes, each read by `node`, and the next page's cursor (`None` at the end).
fn connection<T>(
    conn: &Value,
    what: &str,
    node: fn(&Value) -> Result<T, GhError>,
) -> Result<(Vec<T>, Option<String>), GhError> {
    if !conn.is_object() {
        return Err(bad(format!("\"{what}\" is not an object")));
    }
    let info = conn
        .get("pageInfo")
        .filter(|i| i.is_object())
        .ok_or_else(|| bad(format!("\"{what}\" has no pageInfo")))?;
    let more = info
        .get("hasNextPage")
        .and_then(Value::as_bool)
        .ok_or_else(|| bad(format!("\"{what}\" has no hasNextPage")))?;
    let next = if more {
        Some(
            info.get("endCursor")
                .and_then(Value::as_str)
                .ok_or_else(|| bad(format!("\"{what}\" has a next page but no endCursor")))?
                .to_string(),
        )
    } else {
        None
    };
    let nodes = conn
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| bad(format!("\"{what}\" has no list \"nodes\"")))?;
    let list = nodes.iter().map(node).collect::<Result<Vec<T>, _>>()?;
    Ok((list, next))
}

/// An account, or `None` for null (not named). Present but without a text `login` and
/// `__typename` is a failed read.
fn actor(v: Option<&Value>, what: &str) -> Result<Option<Actor>, GhError> {
    match v {
        None => Err(bad(format!("no \"{what}\""))),
        Some(Value::Null) => Ok(None),
        Some(a) => {
            let text = |k: &str| {
                a.get(k)
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| bad(format!("\"{what}\" has no text \"{k}\"")))
            };
            Ok(Some(Actor {
                login: text("login")?,
                kind: text("__typename")?,
            }))
        }
    }
}

/// A comment's id: GitHub's `BigInt` comes as decimal text; a JSON number is taken too. Anything
/// else (a sign, a fraction, past 64 bits) is a failed read.
fn comment_id(v: Option<&Value>) -> Result<u64, GhError> {
    match v {
        Some(Value::String(s))
            if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && !s.starts_with('0') =>
        {
            s.parse::<u64>()
                .map_err(|_| bad(format!("comment id \"{s}\" is out of range")))
        }
        Some(Value::Number(n)) => n
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| bad(format!("comment id {n} is not a positive whole number"))),
        Some(other) => Err(bad(format!(
            "comment id {other} is not a positive whole number"
        ))),
        None => Err(bad("a comment has no \"fullDatabaseId\"")),
    }
}

fn comment(v: &Value) -> Result<Comment, GhError> {
    let id = comment_id(v.get("fullDatabaseId"))?;
    let at = |m: String| bad(format!("comment {id}: {m}"));
    let body = v
        .get("body")
        .and_then(Value::as_str)
        .ok_or_else(|| at("no text \"body\"".into()))?
        .to_string();
    let last_edited_at = match v.get("lastEditedAt") {
        None => return Err(at("no \"lastEditedAt\"".into())),
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(at("\"lastEditedAt\" is not text".into())),
    };
    let history = v
        .get("userContentEdits")
        .filter(|h| h.is_object())
        .ok_or_else(|| at("no \"userContentEdits\"".into()))?;
    let edits_total = history
        .get("totalCount")
        .and_then(Value::as_u64)
        .ok_or_else(|| at("no number \"totalCount\"".into()))?;
    let edits = history
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| at("no list of edits".into()))?
        .iter()
        .map(|e| {
            Ok(Edit {
                id: e
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| at("an edit has no \"id\"".into()))?
                    .to_string(),
                editor: actor(e.get("editor"), "editor")?,
            })
        })
        .collect::<Result<Vec<_>, GhError>>()?;
    Ok(Comment {
        id,
        author: actor(v.get("author"), "author")?,
        body,
        last_edited_at,
        edits,
        edits_total,
    })
}

fn deletion(v: &Value) -> Result<Deletion, GhError> {
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad("a deletion event has no \"id\""))?
        .to_string();
    Ok(Deletion {
        actor: actor(v.get("actor"), "actor")?,
        author: actor(v.get("deletedCommentAuthor"), "deletedCommentAuthor")?,
        id,
    })
}

/// The arguments of `gh` for one [`COMMENTS_QUERY`] call: `api graphql -f query=<the query>`
/// and its variables. Text goes with `-f` (`gh` reads a file for a `-F` value starting with `@`);
/// only the issue number, a null cursor and the two fixed booleans use `-F`, which turns them
/// into JSON (none of them is ever text from outside).
pub fn graphql_args(vars: &CommentsVars) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={COMMENTS_QUERY}"),
        "-f".into(),
        format!("owner={}", vars.owner),
        "-f".into(),
        format!("name={}", vars.name),
        "-F".into(),
        format!("number={}", vars.number),
    ];
    for (key, read, cursor) in [
        ("comments", "readComments", &vars.comments),
        ("events", "readEvents", &vars.events),
    ] {
        match cursor {
            Cursor::After(c) => {
                args.push("-f".into());
                args.push(format!("{key}={c}"));
            }
            Cursor::Start | Cursor::Done => {
                args.push("-F".into());
                args.push(format!("{key}=null"));
            }
        }
        args.push("-F".into());
        args.push(format!("{read}={}", *cursor != Cursor::Done));
    }
    args
}

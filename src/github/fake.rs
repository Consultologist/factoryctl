//! `FakeGh`: scripted answers and a call log, for tests. Never touches the network.

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::Value;

use super::comments::{CommentsVars, Cursor};
use super::{Gh, GhError, Method};

type Answer = Result<Value, GhError>;
type Call = (Method, String, Vec<(String, String)>);

#[derive(Default)]
pub struct FakeGh {
    /// Per (method, full path with query): the answers in order.
    scripts: HashMap<(&'static str, String), Vec<Answer>>,
    log: RefCell<Vec<Call>>,
    served: RefCell<HashMap<(&'static str, String), usize>>,
    /// The comments' reads made so far, each as its [`comments_key`].
    comment_reads: RefCell<Vec<String>>,
}

/// The key a comments' read is scripted under: `issue=<n> comments=<c> events=<e>`, each cursor
/// `start`, `done` or the cursor's text.
pub fn comments_key(vars: &CommentsVars) -> String {
    let cur = |c: &Cursor| match c {
        Cursor::Start => "start".to_string(),
        Cursor::Done => "done".to_string(),
        Cursor::After(s) => s.clone(),
    };
    format!(
        "issue={} comments={} events={}",
        vars.number,
        cur(&vars.comments),
        cur(&vars.events)
    )
}

/// The first page's key of issue `n`'s comments.
pub fn first_page(n: u64) -> String {
    format!("issue={n} comments=start events=start")
}

/// An account as GraphQL gives it: a `User` named `login`.
pub fn user(login: &str) -> Value {
    serde_json::json!({"login": login, "__typename": "User"})
}

/// A whole one-page answer holding `comments` and `deletions`.
pub fn comments_answer(comments: Vec<Value>, deletions: Vec<Value>) -> Value {
    serde_json::json!({"data": {"repository": {"issue": {
        "comments": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": comments},
        "timelineItems": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": deletions}
    }}}})
}

/// A comment by the `User` `login` (`None`: not named), never edited.
pub fn comment(id: u64, login: Option<&str>, body: &str) -> Value {
    edited(id, login, body, None, &[])
}

/// A comment with its last edit time and its edits, each `(id, editor)` (`None`: not named).
pub fn edited(
    id: u64,
    login: Option<&str>,
    body: &str,
    last_edited_at: Option<&str>,
    edits: &[(&str, Option<&str>)],
) -> Value {
    let nodes: Vec<Value> = edits
        .iter()
        .map(|(e, by)| serde_json::json!({"id": e, "editor": by.map(user)}))
        .collect();
    serde_json::json!({
        "fullDatabaseId": id.to_string(),
        "author": login.map(user),
        "body": body,
        "lastEditedAt": last_edited_at,
        "userContentEdits": {"totalCount": nodes.len(), "nodes": nodes}
    })
}

/// A deletion event: `actor` deleted a comment of `author` (`None`: not named).
pub fn deletion(id: &str, actor: Option<&str>, author: Option<&str>) -> Value {
    serde_json::json!({
        "id": id,
        "actor": actor.map(user),
        "deletedCommentAuthor": author.map(user)
    })
}

impl FakeGh {
    pub fn new() -> FakeGh {
        FakeGh::default()
    }

    /// Scripts an answer. The same path may be scripted again: answers are served in order and
    /// the last one repeats.
    pub fn on(&mut self, method: Method, path: &str, answer: Answer) -> &mut Self {
        self.scripts
            .entry((method.as_str(), path.to_string()))
            .or_default()
            .push(answer);
        self
    }

    /// Every call made so far, in order (the comments' reads are apart: [`FakeGh::comment_reads`]).
    pub fn calls(&self) -> Vec<Call> {
        self.log.borrow().clone()
    }

    /// Scripts a comments' read under `key` ([`comments_key`], [`first_page`]), as [`FakeGh::on`].
    pub fn on_comments(&mut self, key: &str, answer: Answer) -> &mut Self {
        self.scripts
            .entry(("GRAPHQL", key.to_string()))
            .or_default()
            .push(answer);
        self
    }

    /// Whether `method path` is scripted.
    pub fn has(&self, method: Method, path: &str) -> bool {
        self.scripts
            .contains_key(&(method.as_str(), path.to_string()))
    }

    /// Whether a comments' read is scripted under `key`.
    pub fn has_comments(&self, key: &str) -> bool {
        self.scripts.contains_key(&("GRAPHQL", key.to_string()))
    }

    /// A comments' read answered from what is scripted under `key` (recorded as a read of
    /// `key`): for wrappers that pick among scripts.
    pub fn comments_by_key(&self, key: &str) -> Answer {
        self.comment_reads.borrow_mut().push(key.to_string());
        self.serve(("GRAPHQL", key.to_string()))
    }

    /// The comments' reads so far, each as its key.
    pub fn comment_reads(&self) -> Vec<String> {
        self.comment_reads.borrow().clone()
    }

    fn serve(&self, key: (&'static str, String)) -> Answer {
        let Some(answers) = self.scripts.get(&key) else {
            return Err(GhError {
                status: Some(404),
                message: format!("FakeGh: no answer for {} {}", key.0, key.1),
                kind: crate::github::GhErrorKind::Other,
            });
        };
        let mut served = self.served.borrow_mut();
        let n = served.entry(key).or_insert(0);
        #[allow(
            clippy::indexing_slicing,
            reason = "a scripted test double: a script always holds an answer"
        )]
        let answer = answers[(*n).min(answers.len() - 1)].clone();
        *n += 1;
        answer
    }
}

impl Gh for FakeGh {
    fn call(&self, method: Method, path: &str, fields: &[(&str, &str)]) -> Answer {
        self.log.borrow_mut().push((
            method,
            path.to_string(),
            fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        ));
        self.serve((method.as_str(), path.to_string()))
    }

    fn comments_page(&self, vars: &CommentsVars) -> Answer {
        let key = comments_key(vars);
        self.comment_reads.borrow_mut().push(key.clone());
        self.serve(("GRAPHQL", key))
    }
}

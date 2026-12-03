//! `comments.json`: what the driver knows of the owner's comments on each unbuilt area's issue
//! (0.2.0, Task 14; docs/06, "Rulings").
//!
//! Per area: the issue's number (none yet before the first session files it); each comment of
//! `[gate] owner` (author type `User`) as the exact version last seen, with whether a session
//! that finished has read it; and the deletion events the owner accepted. A comment is **the
//! same** only when its id, text, `lastEditedAt` and edit ids all match: no time is compared,
//! except for equality. Logins are compared ignoring case.
//!
//! [`AreaRecord::compare`] is the rule table of docs/06: the record as it would be saved, or the
//! changes that stop the run for the owner (`comments_changed`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{StateError, StatePaths, write_atomic};
use crate::github::comments::{Comment, IssueLook, is_owner};

/// The file's format.
pub const FORMAT: u32 = 1;

/// The most edits a comment may have: GitHub keeps 100 and drops the oldest between, so from
/// there who edited it can no longer be told.
pub const MAX_EDITS: u64 = 100;

/// One owner comment, as the exact version last seen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Known {
    pub id: u64,
    /// Its full text, so the owner can be shown what was there.
    pub body: String,
    pub last_edited_at: Option<String>,
    /// The ids of its edits, sorted.
    pub edits: Vec<String>,
    /// Marked read by a session that finished (with a valid receipt when it was unread).
    pub read: bool,
}

impl Known {
    /// `c` as seen now, read or not.
    pub fn of(c: &Comment, read: bool) -> Known {
        Known {
            id: c.id,
            body: c.body.clone(),
            last_edited_at: c.last_edited_at.clone(),
            edits: edit_ids(c),
            read,
        }
    }

    /// The same version as `c`: id, text, `lastEditedAt` and edit ids.
    pub fn same(&self, c: &Comment) -> bool {
        self.id == c.id
            && self.body == c.body
            && self.last_edited_at == c.last_edited_at
            && self.edits == edit_ids(c)
    }

    /// The same version as `other`, whether read or not.
    pub fn same_version(&self, other: &Known) -> bool {
        self.id == other.id
            && self.body == other.body
            && self.last_edited_at == other.last_edited_at
            && self.edits == other.edits
    }
}

fn edit_ids(c: &Comment) -> Vec<String> {
    let set: BTreeSet<String> = c.edits.iter().map(|e| e.id.clone()).collect();
    set.into_iter().collect()
}

/// One unbuilt area's record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaRecord {
    /// The area's issue, once there is one.
    pub issue: Option<u64>,
    /// The owner's comments, by id.
    pub comments: Vec<Known>,
    /// The deletion events the owner accepted (`accept comments`), by id.
    #[serde(default)]
    pub accepted_deletions: Vec<String>,
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub format: u32,
    /// Per unbuilt area.
    pub areas: BTreeMap<String, AreaRecord>,
}

impl Default for Record {
    fn default() -> Self {
        Record {
            format: FORMAT,
            areas: BTreeMap::new(),
        }
    }
}

impl Record {
    /// No file is no records (every comment unread, every edit and deletion in GitHub's history
    /// checked). A file that cannot be read, is empty, does not parse, has an unknown field or
    /// another format is an error, never "no records".
    pub fn load(p: &StatePaths) -> Result<Record, StateError> {
        let file = p.comments();
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Record::default()),
            Err(e) => return Err(StateError::io(&file, e)),
        };
        let record: Record =
            serde_json::from_str(&text).map_err(|e| StateError::corrupt(&file, e.to_string()))?;
        if record.format != FORMAT {
            return Err(StateError::corrupt(
                &file,
                format!("format {} (this factoryctl reads {FORMAT})", record.format),
            ));
        }
        Ok(record)
    }

    /// Writes the file atomically, mode 0600.
    pub fn save(&self, p: &StatePaths) -> Result<(), StateError> {
        let file = p.comments();
        let mut text = serde_json::to_string_pretty(self)
            .map_err(|e| StateError::corrupt(&file, e.to_string()))?;
        text.push('\n');
        write_atomic(&file, text.as_bytes()).map_err(|e| StateError::io(&file, e))
    }

    /// The area's record, empty when there is none.
    pub fn area(&self, area: &str) -> AreaRecord {
        self.areas.get(area).cloned().unwrap_or_default()
    }
}

/// A change that stops the run for the owner (`comments_changed`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Edits not by the owner (`None`: GitHub names nobody), not accepted.
    EditedBy {
        comment: u64,
        by: Vec<Option<String>>,
    },
    /// The comment differs from its record with no new edit, or has a `lastEditedAt` and no
    /// edits: what changed it cannot be told.
    Unexplained { comment: u64 },
    /// 100 edits or more, or fewer listed than counted: who edited it can no longer be told. It
    /// cannot be accepted.
    TooManyEdits {
        comment: u64,
        listed: usize,
        total: u64,
    },
    /// A recorded comment that is no longer there (or no longer the owner's).
    Missing { comment: u64 },
    /// A deletion event, not accepted, of the owner's comment or one whose author GitHub does
    /// not name, by someone else or not named.
    Deleted {
        event: String,
        actor: Option<String>,
        author: Option<String>,
    },
    /// The recorded issue is no longer the area's (`now` another, or none).
    IssueChanged { was: u64, now: Option<u64> },
    /// The area's issue is closed. It cannot be accepted: reopen it.
    IssueClosed { issue: u64 },
}

/// `login`, or "someone GitHub does not name".
fn who(by: &Option<String>) -> String {
    by.clone()
        .unwrap_or_else(|| "someone GitHub does not name".to_string())
}

impl Change {
    /// Read again twice, a minute apart, before it stops: GitHub's answer may be late.
    pub fn rereads(&self) -> bool {
        matches!(
            self,
            Change::Unexplained { .. }
                | Change::Missing { .. }
                | Change::IssueChanged { .. }
                | Change::IssueClosed { .. }
        )
    }

    /// `accept comments` can accept it.
    pub fn acceptable(&self) -> bool {
        !matches!(
            self,
            Change::TooManyEdits { .. } | Change::IssueClosed { .. }
        )
    }

    /// The comment it is about, if one.
    pub fn comment(&self) -> Option<u64> {
        match self {
            Change::EditedBy { comment, .. }
            | Change::Unexplained { comment }
            | Change::TooManyEdits { comment, .. }
            | Change::Missing { comment } => Some(*comment),
            _ => None,
        }
    }

    /// One sentence: the ids, what was found and who did it if known.
    pub fn describe(&self) -> String {
        match self {
            Change::EditedBy { comment, by } => {
                let names: BTreeSet<String> = by.iter().map(who).collect();
                format!(
                    "comment {comment} was edited by {}",
                    names.into_iter().collect::<Vec<_>>().join(", ")
                )
            }
            Change::Unexplained { comment } => format!(
                "comment {comment} changed with no edit in GitHub's history, so who changed it is \
                 not known"
            ),
            Change::TooManyEdits {
                comment,
                listed,
                total,
            } => format!(
                "comment {comment} has {total} edits ({listed} listed): who edited it can no \
                 longer be told, so it cannot be accepted; post a new comment with the ruling, \
                 delete this one, and accept that it has gone"
            ),
            Change::Missing { comment } => format!("comment {comment} is gone"),
            Change::Deleted {
                event,
                actor,
                author,
            } => format!(
                "{} deleted a comment of {} (event {event})",
                who(actor),
                match author {
                    Some(a) => a.clone(),
                    None => "someone GitHub does not name".to_string(),
                }
            ),
            Change::IssueChanged { was, now: Some(n) } => {
                format!("the area's issue is now #{n}, not #{was}")
            }
            Change::IssueChanged { was, now: None } => {
                format!("the area's issue #{was} is gone (deleted, retitled or no longer labelled)")
            }
            Change::IssueClosed { issue } => {
                format!("the area's issue #{issue} is closed; reopen it if it is still the area's")
            }
        }
    }
}

/// The changes as one text for `stopped_for_owner`: each change, then, when comments are gone and
/// no event names who removed them, that GitHub keeps no event when an author deletes their own
/// comment. An event gives no comment id, so the events and the missing comments are listed
/// apart, never matched.
pub fn describe(changes: &[Change]) -> String {
    let mut parts: Vec<String> = changes.iter().map(Change::describe).collect();
    let missing = changes.iter().any(|c| matches!(c, Change::Missing { .. }));
    let events = changes.iter().any(|c| matches!(c, Change::Deleted { .. }));
    if missing && !events {
        parts.push(
            "no deletion event names who removed it: GitHub keeps none when an author deletes \
             their own comment, so who did cannot be told"
                .to_string(),
        );
    }
    parts.join("; ")
}

impl AreaRecord {
    /// The record as it would be saved after this look, or the changes that stop. `issue` is
    /// the area's issue now (`None`: none), `now` what was read of it (empty without one).
    ///
    /// | Found | Then |
    /// |---|---|
    /// | a new comment with no edits, or only the owner's | added, unread |
    /// | a recorded comment with new edits, all by the owner | the new version, unread |
    /// | an edit by anyone else or not named, not accepted | stops |
    /// | a recorded comment missing | stops |
    /// | a deletion event, not accepted, of the owner's comment or an unnamed author's, by anyone else or not named | stops |
    /// | any other deletion event | nothing |
    /// | a recorded comment that differs with no new edit, or `lastEditedAt` with no edits | stops |
    /// | 100 edits or more, or fewer listed than counted | stops |
    /// | another issue, or none once one is recorded | stops |
    pub fn compare(
        &self,
        issue: Option<u64>,
        now: &IssueLook,
        owner: &str,
    ) -> Result<AreaRecord, Vec<Change>> {
        if let Some(was) = self.issue
            && issue != Some(was)
        {
            return Err(vec![Change::IssueChanged { was, now: issue }]);
        }
        let mut changes = Vec::new();
        let mut out = AreaRecord {
            issue,
            comments: Vec::new(),
            accepted_deletions: self.accepted_deletions.clone(),
        };
        let mine: Vec<&Comment> = now
            .comments
            .iter()
            .filter(|c| is_owner(&c.author, owner))
            .collect();
        for c in &mine {
            let known = self.comments.iter().find(|k| k.id == c.id);
            if let Some(k) = known
                && k.same(c)
            {
                out.comments.push(k.clone());
                continue;
            }
            if c.edits_total >= MAX_EDITS || (c.edits.len() as u64) < c.edits_total {
                changes.push(Change::TooManyEdits {
                    comment: c.id,
                    listed: c.edits.len(),
                    total: c.edits_total,
                });
                continue;
            }
            let before: BTreeSet<&str> = known
                .map(|k| k.edits.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let fresh: Vec<_> = c
                .edits
                .iter()
                .filter(|e| !before.contains(e.id.as_str()))
                .collect();
            let foreign: Vec<Option<String>> = fresh
                .iter()
                .filter(|e| !is_owner(&e.editor, owner))
                .map(|e| e.editor.as_ref().map(|a| a.login.clone()))
                .collect();
            if !foreign.is_empty() {
                changes.push(Change::EditedBy {
                    comment: c.id,
                    by: foreign,
                });
                continue;
            }
            if c.last_edited_at.is_some() && c.edits.is_empty() {
                changes.push(Change::Unexplained { comment: c.id });
                continue;
            }
            if known.is_some() && fresh.is_empty() {
                changes.push(Change::Unexplained { comment: c.id });
                continue;
            }
            out.comments.push(Known::of(c, false));
        }
        for k in &self.comments {
            if !mine.iter().any(|c| c.id == k.id) {
                changes.push(Change::Missing { comment: k.id });
            }
        }
        for d in &now.deletions {
            if self.accepted_deletions.contains(&d.id) {
                continue;
            }
            let theirs = d.author.as_ref().is_none_or(|a| a.is(owner));
            if theirs && !is_owner(&d.actor, owner) {
                changes.push(Change::Deleted {
                    event: d.id.clone(),
                    actor: d.actor.as_ref().map(|a| a.login.clone()),
                    author: d.author.as_ref().map(|a| a.login.clone()),
                });
            }
        }
        if changes.is_empty() {
            Ok(out)
        } else {
            Err(changes)
        }
    }

    /// What `accept comments` saves: every owner comment now as it is (one recorded and the
    /// same stays as it was; any other is known and unread), the missing ones removed, every
    /// deletion event now accepted. Changes it cannot accept are the `Err`.
    pub fn accept(
        &self,
        issue: Option<u64>,
        now: &IssueLook,
        owner: &str,
    ) -> Result<AreaRecord, Vec<Change>> {
        let mut refused: Vec<Change> = match self.compare(issue, now, owner) {
            Ok(r) => return Ok(r),
            Err(changes) => changes.into_iter().filter(|c| !c.acceptable()).collect(),
        };
        // Another issue: its comments are checked as new ones.
        if self.issue.is_some()
            && self.issue != issue
            && let Err(changes) = AreaRecord::default().compare(issue, now, owner)
        {
            refused.extend(changes.into_iter().filter(|c| !c.acceptable()));
        }
        if !refused.is_empty() {
            return Err(refused);
        }
        let same_issue = self.issue.is_none() || self.issue == issue;
        let comments = now
            .comments
            .iter()
            .filter(|c| is_owner(&c.author, owner))
            .map(|c| {
                match self
                    .comments
                    .iter()
                    .find(|k| same_issue && k.id == c.id && k.same(c))
                {
                    Some(k) => k.clone(),
                    None => Known::of(c, false),
                }
            })
            .collect();
        let mut deletions: BTreeSet<String> = if same_issue {
            self.accepted_deletions.iter().cloned().collect()
        } else {
            BTreeSet::new()
        };
        deletions.extend(now.deletions.iter().map(|d| d.id.clone()));
        Ok(AreaRecord {
            issue,
            comments,
            accepted_deletions: deletions.into_iter().collect(),
        })
    }

    /// The ids of the owner's comments not marked read.
    pub fn unread(&self) -> Vec<u64> {
        self.comments
            .iter()
            .filter(|k| !k.read)
            .map(|k| k.id)
            .collect()
    }

    /// The ids of comments recorded in `self` whose version in `next` is new (the owner edited
    /// them): what `comments_updated` names.
    pub fn edited_in(&self, next: &AreaRecord) -> Vec<u64> {
        next.comments
            .iter()
            .filter(|n| {
                self.comments
                    .iter()
                    .any(|k| k.id == n.id && !k.same_version(n))
            })
            .map(|n| n.id)
            .collect()
    }
}

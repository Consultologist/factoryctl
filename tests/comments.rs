//! 0.2.0, Task 14: the owner's comments, by exact comment and never by time. The record's rule
//! table ([`AreaRecord::compare`]), what `accept comments` saves ([`AreaRecord::accept`]), the
//! one GraphQL read ([`look`]) and its failed reads, and the record and after-session files.

mod common;

use factoryctl::config::BuildConfig;
use factoryctl::github::comments::{
    COMMENTS_QUERY, CommentsVars, Cursor, IssueLook, graphql_args, look,
};
use factoryctl::github::fake::{FakeGh, comment, comments_answer, deletion, edited, first_page};
use factoryctl::github::{Gh, GhError};
use factoryctl::state::StatePaths;
use factoryctl::state::after::{self, AfterSession, Snapshot};
use factoryctl::state::comments::{AreaRecord, Change, Known, Record};
use serde_json::{Value, json};

const OWNER: &str = "owner";

fn cfg() -> (tempfile::TempDir, BuildConfig) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    (tmp, cfg)
}

/// What GitHub answered, read as the driver reads it.
fn read(answer: Value) -> IssueLook {
    let (_t, cfg) = cfg();
    let mut gh = FakeGh::new();
    gh.on_comments(&first_page(5), Ok(answer));
    look(&gh, &cfg, 5).unwrap()
}

fn now(comments: Vec<Value>, deletions: Vec<Value>) -> IssueLook {
    read(comments_answer(comments, deletions))
}

fn known(id: u64, body: &str, edited_at: Option<&str>, edits: &[&str], read: bool) -> Known {
    Known {
        id,
        body: body.into(),
        last_edited_at: edited_at.map(str::to_string),
        edits: edits.iter().map(|e| e.to_string()).collect(),
        read,
    }
}

fn rec(comments: Vec<Known>) -> AreaRecord {
    AreaRecord {
        issue: Some(5),
        comments,
        accepted_deletions: vec![],
    }
}

fn kinds(changes: &[Change]) -> Vec<&'static str> {
    changes
        .iter()
        .map(|c| match c {
            Change::EditedBy { .. } => "edited_by",
            Change::Unexplained { .. } => "unexplained",
            Change::TooManyEdits { .. } => "too_many",
            Change::Missing { .. } => "missing",
            Change::Deleted { .. } => "deleted",
            Change::IssueChanged { .. } => "issue",
            Change::IssueClosed { .. } => "closed",
        })
        .collect()
}

/// The rule table, row by row: what is added (unread), kept, replaced, or what stops. Each
/// stopping row is also accepted, and then compares clean.
#[test]
fn compare_rows() {
    type Row = (
        &'static str,
        AreaRecord,
        IssueLook,
        Result<Vec<(u64, bool)>, Vec<&'static str>>,
    );
    let read_11 = || rec(vec![known(11, "ruling", None, &[], true)]);
    let rows: Vec<Row> = vec![
        (
            "a new comment, no edits: added unread",
            rec(vec![]),
            now(vec![comment(11, Some(OWNER), "ruling")], vec![]),
            Ok(vec![(11, false)]),
        ),
        (
            "a new comment with only the owner's edits: added unread",
            rec(vec![]),
            now(
                vec![edited(
                    11,
                    Some(OWNER),
                    "r2",
                    Some("t"),
                    &[("e1", Some(OWNER)), ("e2", Some(OWNER))],
                )],
                vec![],
            ),
            Ok(vec![(11, false)]),
        ),
        (
            "a recorded comment, the same: kept read",
            read_11(),
            now(vec![comment(11, Some(OWNER), "ruling")], vec![]),
            Ok(vec![(11, true)]),
        ),
        (
            "a recorded comment with new edits, all the owner's: the new version, unread",
            read_11(),
            now(
                vec![edited(
                    11,
                    Some(OWNER),
                    "withdrawn",
                    Some("t"),
                    &[("e1", Some(OWNER)), ("e2", Some(OWNER))],
                )],
                vec![],
            ),
            Ok(vec![(11, false)]),
        ),
        (
            "an edit by another account on a recorded comment: stops",
            read_11(),
            now(
                vec![edited(
                    11,
                    Some(OWNER),
                    "forged",
                    Some("t"),
                    &[("e1", Some(OWNER)), ("e2", Some("bot"))],
                )],
                vec![],
            ),
            Err(vec!["edited_by"]),
        ),
        (
            "an edit nobody is named for: stops",
            read_11(),
            now(
                vec![edited(
                    11,
                    Some(OWNER),
                    "forged",
                    Some("t"),
                    &[("e1", Some(OWNER)), ("e2", None)],
                )],
                vec![],
            ),
            Err(vec!["edited_by"]),
        ),
        (
            "another account's edit, then the owner's: still stops",
            read_11(),
            now(
                vec![edited(
                    11,
                    Some(OWNER),
                    "put right",
                    Some("t"),
                    &[
                        ("e1", Some(OWNER)),
                        ("e2", Some("bot")),
                        ("e3", Some(OWNER)),
                    ],
                )],
                vec![],
            ),
            Err(vec!["edited_by"]),
        ),
        (
            "another account's edit on a new comment: stops",
            rec(vec![]),
            now(
                vec![edited(
                    11,
                    Some(OWNER),
                    "forged",
                    Some("t"),
                    &[("e1", Some(OWNER)), ("e2", Some("bot"))],
                )],
                vec![],
            ),
            Err(vec!["edited_by"]),
        ),
        (
            "a recorded comment that differs with no new edit: stops",
            read_11(),
            now(vec![comment(11, Some(OWNER), "different")], vec![]),
            Err(vec!["unexplained"]),
        ),
        (
            "lastEditedAt with no edits: stops",
            rec(vec![]),
            now(vec![edited(11, Some(OWNER), "x", Some("t"), &[])], vec![]),
            Err(vec!["unexplained"]),
        ),
        (
            "a recorded comment missing, no event: stops",
            read_11(),
            now(vec![], vec![]),
            Err(vec!["missing"]),
        ),
        (
            "missing, with an event naming the owner: stops",
            read_11(),
            now(vec![], vec![deletion("D1", Some(OWNER), Some(OWNER))]),
            Err(vec!["missing"]),
        ),
        (
            "missing, with an event naming another account: stops",
            read_11(),
            now(vec![], vec![deletion("D1", Some("bot"), Some(OWNER))]),
            Err(vec!["missing", "deleted"]),
        ),
        (
            "missing, with an event naming nobody: stops",
            read_11(),
            now(vec![], vec![deletion("D1", None, None)]),
            Err(vec!["missing", "deleted"]),
        ),
        (
            "two missing, one event: stops naming both",
            rec(vec![
                known(11, "a", None, &[], true),
                known(12, "b", None, &[], true),
            ]),
            now(vec![], vec![deletion("D1", Some("bot"), Some(OWNER))]),
            Err(vec!["missing", "missing", "deleted"]),
        ),
        (
            "a deletion of the owner's comment by another account, never recorded: stops",
            rec(vec![]),
            now(vec![], vec![deletion("D1", Some("bot"), Some(OWNER))]),
            Err(vec!["deleted"]),
        ),
        (
            "a deletion of an unnamed author's comment by another account: stops",
            rec(vec![]),
            now(vec![], vec![deletion("D1", Some("bot"), None)]),
            Err(vec!["deleted"]),
        ),
        (
            "a deletion of someone else's comment: nothing",
            rec(vec![]),
            now(vec![], vec![deletion("D1", Some("bot"), Some("bot"))]),
            Ok(vec![]),
        ),
        (
            "the owner deleting a comment never recorded: nothing",
            rec(vec![]),
            now(vec![], vec![deletion("D1", Some(OWNER), Some(OWNER))]),
            Ok(vec![]),
        ),
        (
            "posted and deleted by the owner before any look (no event, no record): nothing",
            rec(vec![]),
            now(vec![], vec![]),
            Ok(vec![]),
        ),
        (
            "the owner's login in other letters",
            rec(vec![]),
            now(vec![comment(11, Some("OWNER"), "ruling")], vec![]),
            Ok(vec![(11, false)]),
        ),
        (
            "an edit by the owner in other letters: theirs",
            read_11(),
            now(
                vec![edited(
                    11,
                    Some(OWNER),
                    "r2",
                    Some("t"),
                    &[("e1", Some("Owner"))],
                )],
                vec![],
            ),
            Ok(vec![(11, false)]),
        ),
        (
            "100 edits: stops",
            rec(vec![]),
            read(json!({"data": {"repository": {"issue": {
                "comments": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": [{
                    "fullDatabaseId": "11", "author": {"login": OWNER, "__typename": "User"},
                    "body": "x", "lastEditedAt": "t",
                    "userContentEdits": {"totalCount": 100, "nodes": (0..100).map(|i| json!({"id": format!("e{i}"), "editor": {"login": OWNER, "__typename": "User"}})).collect::<Vec<_>>()}
                }]},
                "timelineItems": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []}
            }}}})),
            Err(vec!["too_many"]),
        ),
        (
            "fewer edits listed than counted: stops",
            rec(vec![]),
            read(json!({"data": {"repository": {"issue": {
                "comments": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": [{
                    "fullDatabaseId": "11", "author": {"login": OWNER, "__typename": "User"},
                    "body": "x", "lastEditedAt": "t",
                    "userContentEdits": {"totalCount": 3, "nodes": [{"id": "e1", "editor": null}]}
                }]},
                "timelineItems": {"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": []}
            }}}})),
            Err(vec!["too_many"]),
        ),
    ];
    let mut failures = Vec::new();
    for (name, record, seen, want) in rows {
        let got = record.compare(Some(5), &seen, OWNER);
        let ok = match (&got, &want) {
            (Ok(r), Ok(w)) => {
                r.comments
                    .iter()
                    .map(|k| (k.id, k.read))
                    .collect::<Vec<_>>()
                    == *w
            }
            (Err(c), Err(w)) => kinds(c) == *w,
            _ => false,
        };
        if !ok {
            failures.push(format!("{name}: want {want:?}, got {got:?}"));
            continue;
        }
        // Accepted, it compares clean (unless it cannot be accepted).
        if let Err(changes) = &got {
            match record.accept(Some(5), &seen, OWNER) {
                Ok(accepted) => {
                    if accepted.compare(Some(5), &seen, OWNER).is_err() {
                        failures.push(format!("{name}: accepted, it still stops"));
                    }
                    if accepted
                        .comments
                        .iter()
                        .any(|k| k.read && !record.comments.contains(k))
                    {
                        failures.push(format!("{name}: accepted, a changed comment is read"));
                    }
                }
                Err(refused) => {
                    if changes.iter().all(Change::acceptable) || refused.is_empty() {
                        failures.push(format!("{name}: refused {refused:?}"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// A comment whose author is not the owner's `User` is not a ruling: another account, a bot or an
/// organisation with the owner's login, or nobody named.
#[test]
fn only_the_owners_user_comments_are_rulings() {
    let typed = |id: &str, kind: &str| {
        json!({"fullDatabaseId": id, "author": {"login": OWNER, "__typename": kind},
            "body": "x", "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}})
    };
    let seen = now(
        vec![
            comment(21, Some("someone"), "x"),
            comment(22, None, "x"),
            typed("20", "Bot"),
            typed("23", "Organization"),
        ],
        vec![],
    );
    let got = rec(vec![]).compare(Some(5), &seen, OWNER).unwrap();
    assert!(got.comments.is_empty(), "{got:?}");
}

/// Times are only ever compared for equality: a `lastEditedAt` years in the past or the future
/// changes nothing but the version.
#[test]
fn times_change_nothing() {
    for at in ["1999-01-01T00:00:00Z", "2099-01-01T00:00:00Z"] {
        let r = rec(vec![known(11, "x", Some(at), &["e1"], true)]);
        let seen = now(
            vec![edited(
                11,
                Some(OWNER),
                "x",
                Some(at),
                &[("e1", Some(OWNER))],
            )],
            vec![],
        );
        assert_eq!(
            r.compare(Some(5), &seen, OWNER).unwrap().unread(),
            Vec::<u64>::new(),
            "{at}"
        );
    }
}

/// An already accepted deletion event stops nothing; the missing comment it went with is
/// removed by the acceptance.
#[test]
fn accepted_event_and_missing_comment() {
    let r = rec(vec![known(11, "x", None, &[], true)]);
    let seen = now(vec![], vec![deletion("D1", Some("bot"), Some(OWNER))]);
    let accepted = r.accept(Some(5), &seen, OWNER).unwrap();
    assert!(accepted.comments.is_empty());
    assert_eq!(accepted.accepted_deletions, ["D1"]);
    assert!(accepted.compare(Some(5), &seen, OWNER).is_ok());
}

/// A `lastEditedAt` with no edits is accepted as shown, and then compares clean.
#[test]
fn unexplained_accepted_as_shown() {
    let seen = now(vec![edited(11, Some(OWNER), "x", Some("t"), &[])], vec![]);
    let accepted = rec(vec![]).accept(Some(5), &seen, OWNER).unwrap();
    assert_eq!(accepted.comments, [known(11, "x", Some("t"), &[], false)]);
    assert!(accepted.compare(Some(5), &seen, OWNER).is_ok());
}

/// The issue: another one, or none once one is recorded, stops; accepted, the new issue's
/// comments are all unread and the old rulings dropped.
#[test]
fn issue_replaced_or_gone() {
    let r = rec(vec![known(11, "x", None, &[], true)]);
    let other = now(vec![comment(31, Some(OWNER), "y")], vec![]);
    assert_eq!(
        r.compare(Some(9), &other, OWNER).unwrap_err(),
        [Change::IssueChanged {
            was: 5,
            now: Some(9)
        }]
    );
    assert_eq!(
        r.compare(None, &IssueLook::default(), OWNER).unwrap_err(),
        [Change::IssueChanged { was: 5, now: None }]
    );
    let accepted = r.accept(Some(9), &other, OWNER).unwrap();
    assert_eq!(accepted.issue, Some(9));
    assert_eq!(accepted.comments, [known(31, "y", None, &[], false)]);
    // No issue recorded yet: one appearing is simply recorded.
    let fresh = AreaRecord::default()
        .compare(Some(9), &other, OWNER)
        .unwrap();
    assert_eq!(fresh.issue, Some(9));
}

/// The stop's text: ids, what was found, who if known; with comments gone and no event naming
/// anyone, that GitHub keeps none for an author's own deletion. Events and missing comments are
/// listed apart.
#[test]
fn stop_text() {
    use factoryctl::state::comments::describe;
    let r = rec(vec![known(11, "x", None, &[], true)]);
    let gone = r.compare(Some(5), &now(vec![], vec![]), OWNER).unwrap_err();
    let text = describe(&gone);
    assert!(text.contains("comment 11 is gone"), "{text}");
    assert!(
        text.contains("GitHub keeps none when an author deletes"),
        "{text}"
    );
    let both = r
        .compare(
            Some(5),
            &now(vec![], vec![deletion("D1", Some("bot"), Some(OWNER))]),
            OWNER,
        )
        .unwrap_err();
    let text = describe(&both);
    assert!(
        text.contains("comment 11 is gone")
            && text.contains("bot deleted a comment of owner (event D1)"),
        "{text}"
    );
    assert!(!text.contains("GitHub keeps none"), "{text}");
}

// ---- the query ----

/// The one GraphQL call sends exactly `COMMENTS_QUERY`, a single read-only `query`, with text as
/// `-f` and only the number, a null cursor and the fixed booleans as `-F`.
#[test]
fn only_the_comments_query() {
    assert!(COMMENTS_QUERY.starts_with("query("));
    assert!(!COMMENTS_QUERY.to_lowercase().contains("mutation"));
    assert!(!COMMENTS_QUERY.contains("subscription"));
    assert_eq!(COMMENTS_QUERY.matches("query").count(), 1);
    let vars = CommentsVars {
        owner: "o".into(),
        name: "@etc/passwd".into(),
        number: 5,
        comments: Cursor::After("@abc".into()),
        events: Cursor::Start,
    };
    let args = graphql_args(&vars);
    assert_eq!(
        args,
        [
            "api",
            "graphql",
            "-f",
            &format!("query={COMMENTS_QUERY}"),
            "-f",
            "owner=o",
            "-f",
            "name=@etc/passwd",
            "-F",
            "number=5",
            "-f",
            "comments=@abc",
            "-F",
            "readComments=true",
            "-F",
            "events=null",
            "-F",
            "readEvents=true",
        ]
    );
    let done = CommentsVars {
        events: Cursor::Done,
        ..vars
    };
    assert!(graphql_args(&done).contains(&"readEvents=false".to_string()));
    // Nothing else is sent through GraphQL: a client without it fails, never answers empty.
    struct RestOnly;
    impl Gh for RestOnly {
        fn call(
            &self,
            _: factoryctl::github::Method,
            _: &str,
            _: &[(&str, &str)],
        ) -> Result<Value, GhError> {
            Ok(json!([]))
        }
    }
    let (_t, cfg) = cfg();
    assert!(look(&RestOnly, &cfg, 5).is_err());
}

fn page(comments: Value, events: Value) -> Value {
    json!({"data": {"repository": {"issue": {"comments": comments, "timelineItems": events}}}})
}

fn list(nodes: Vec<Value>, next: Option<&str>) -> Value {
    json!({"pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}, "nodes": nodes})
}

/// Every failed read: errors (beside whole data too), a missing or null issue, list, id, body,
/// author type, count or page field. Never an empty list.
#[test]
fn comments_page_rows() {
    let (_t, cfg) = cfg();
    let ok_comment = || comment(11, Some(OWNER), "x");
    let fail_rows: Vec<(&str, Value)> = vec![
        ("errors beside whole data", {
            let mut v = comments_answer(vec![ok_comment()], vec![]);
            v["errors"] = json!([{"message": "something went wrong"}]);
            v
        }),
        (
            "errors alone (HTTP 200)",
            json!({"errors": [{"message": "x"}]}),
        ),
        ("errors not a list", json!({"data": null, "errors": "x"})),
        ("no data", json!({})),
        (
            "null issue",
            json!({"data": {"repository": {"issue": null}}}),
        ),
        ("null repository", json!({"data": {"repository": null}})),
        (
            "no comments list",
            json!({"data": {"repository": {"issue": {"timelineItems": list(vec![], None)}}}}),
        ),
        ("null comments list", page(Value::Null, list(vec![], None))),
        (
            "no events list",
            json!({"data": {"repository": {"issue": {"comments": list(vec![], None)}}}}),
        ),
        (
            "no pageInfo",
            page(json!({"nodes": []}), list(vec![], None)),
        ),
        (
            "no hasNextPage",
            page(json!({"pageInfo": {}, "nodes": []}), list(vec![], None)),
        ),
        (
            "a next page without a cursor",
            page(
                json!({"pageInfo": {"hasNextPage": true, "endCursor": null}, "nodes": []}),
                list(vec![], None),
            ),
        ),
        (
            "no nodes",
            page(
                json!({"pageInfo": {"hasNextPage": false}}),
                list(vec![], None),
            ),
        ),
        (
            "no id",
            page(
                list(
                    vec![
                        json!({"author": null, "body": "x", "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "a negative id",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "-1", "author": null, "body": "x", "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "an id past 64 bits",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "99999999999999999999999", "author": null, "body": "x", "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "no body",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "1", "author": null, "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "null body",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "1", "author": null, "body": null, "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "no lastEditedAt",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "1", "author": null, "body": "x", "userContentEdits": {"totalCount": 0, "nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "an author without a type",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "1", "author": {"login": "owner"}, "body": "x", "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "no author field",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "1", "body": "x", "lastEditedAt": null, "userContentEdits": {"totalCount": 0, "nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "no edit count",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "1", "author": null, "body": "x", "lastEditedAt": null, "userContentEdits": {"nodes": []}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "null edit history",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "1", "author": null, "body": "x", "lastEditedAt": null, "userContentEdits": null}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "an edit without an id",
            page(
                list(
                    vec![
                        json!({"fullDatabaseId": "1", "author": null, "body": "x", "lastEditedAt": "t", "userContentEdits": {"totalCount": 1, "nodes": [{"editor": null}]}}),
                    ],
                    None,
                ),
                list(vec![], None),
            ),
        ),
        (
            "an event without an id",
            page(
                list(vec![], None),
                list(
                    vec![json!({"actor": null, "deletedCommentAuthor": null})],
                    None,
                ),
            ),
        ),
        (
            "an event whose actor has no type",
            page(
                list(vec![], None),
                list(
                    vec![json!({"id": "D", "actor": {"login": "x"}, "deletedCommentAuthor": null})],
                    None,
                ),
            ),
        ),
    ];
    let mut failures = Vec::new();
    for (name, answer) in fail_rows {
        let mut gh = FakeGh::new();
        gh.on_comments(&first_page(5), Ok(answer));
        if let Ok(l) = look(&gh, &cfg, 5) {
            failures.push(format!("{name}: read as {l:?}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    // `gh` failing is a failed read too.
    let mut gh = FakeGh::new();
    gh.on_comments(
        &first_page(5),
        Err(GhError {
            status: Some(502),
            message: "Bad Gateway".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    assert!(look(&gh, &cfg, 5).is_err());
    // Ids as text and past 32 bits; null author, actor, editor and deleted author: not named.
    let l = read(page(
        list(
            vec![
                json!({"fullDatabaseId": "5000000000", "author": null, "body": "x", "lastEditedAt": "t",
                "userContentEdits": {"totalCount": 1, "nodes": [{"id": "e", "editor": null}]}}),
            ],
            None,
        ),
        list(vec![deletion("D", None, None)], None),
    ));
    assert_eq!(l.comments[0].id, 5_000_000_000);
    assert!(l.comments[0].author.is_none() && l.comments[0].edits[0].editor.is_none());
    assert!(l.deletions[0].actor.is_none() && l.deletions[0].author.is_none());
}

/// Each list is paged with its own cursor; a list that is done is no longer asked for. With
/// more than one page the whole look is read again until two reads match: a page that repeats
/// or shifts is read again, at most three reads, then a failed read.
#[test]
fn paging_rows() {
    let (_t, cfg) = cfg();
    let c = |id: u64| comment(id, Some(OWNER), "x");
    // Comments on two pages, events on one: once they are done, events are not asked for.
    let mut gh = FakeGh::new();
    {
        gh.on_comments(
            "issue=5 comments=start events=start",
            Ok(page(list(vec![c(1)], Some("C1")), list(vec![], None))),
        );
        gh.on_comments(
            "issue=5 comments=C1 events=done",
            Ok(json!({"data": {"repository": {"issue": {"comments": list(vec![c(2)], None)}}}})),
        );
    }
    let l = look(&gh, &cfg, 5).unwrap();
    assert_eq!(l.comments.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2]);
    // Two pages: read twice, and the two reads matched.
    assert_eq!(
        gh.comment_reads(),
        [
            "issue=5 comments=start events=start",
            "issue=5 comments=C1 events=done",
            "issue=5 comments=start events=start",
            "issue=5 comments=C1 events=done",
        ]
    );
    // A page that does not move on (the same cursor again): a failed read.
    let mut gh = FakeGh::new();
    gh.on_comments(
        "issue=5 comments=start events=start",
        Ok(page(list(vec![c(1)], Some("C1")), list(vec![], None))),
    );
    gh.on_comments(
        "issue=5 comments=C1 events=done",
        Ok(json!({"data": {"repository": {"issue": {"comments": list(vec![c(2)], Some("C1"))}}}})),
    );
    assert!(look(&gh, &cfg, 5).is_err());
    // Reads that never match (a comment shifting between pages): three reads, then failed.
    let mut gh = FakeGh::new();
    for first in [1, 2, 3, 4] {
        gh.on_comments(
            "issue=5 comments=start events=start",
            Ok(page(list(vec![c(first)], Some("C1")), list(vec![], None))),
        );
    }
    gh.on_comments(
        "issue=5 comments=C1 events=done",
        Ok(json!({"data": {"repository": {"issue": {"comments": list(vec![c(9)], None)}}}})),
    );
    let got = look(&gh, &cfg, 5);
    assert!(
        got.as_ref()
            .is_err_and(|e| e.message.contains("kept changing")),
        "{got:?}"
    );
    assert_eq!(gh.comment_reads().len(), 6);
    // A shift on the second read that is the same on the third: read as the third.
    let mut gh = FakeGh::new();
    for first in [1, 2, 2] {
        gh.on_comments(
            "issue=5 comments=start events=start",
            Ok(page(list(vec![c(first)], Some("C1")), list(vec![], None))),
        );
    }
    gh.on_comments(
        "issue=5 comments=C1 events=done",
        Ok(json!({"data": {"repository": {"issue": {"comments": list(vec![c(9)], None)}}}})),
    );
    let l = look(&gh, &cfg, 5).unwrap();
    assert_eq!(l.comments.iter().map(|c| c.id).collect::<Vec<_>>(), [2, 9]);
}

// ---- the files ----

fn paths() -> (tempfile::TempDir, StatePaths) {
    let tmp = tempfile::tempdir().unwrap();
    let p = StatePaths {
        dir: tmp.path().join("m39"),
    };
    p.ensure().unwrap();
    (tmp, p)
}

/// No file is no records; a broken file, an unknown field or another format is an error, never
/// "no records"; a save that cannot be made fails.
#[test]
fn record_file() {
    use std::os::unix::fs::PermissionsExt;
    let (_t, p) = paths();
    assert_eq!(Record::load(&p).unwrap(), Record::default());
    let mut r = Record::default();
    r.areas
        .insert("07".into(), rec(vec![known(11, "x", None, &["e"], true)]));
    r.save(&p).unwrap();
    assert_eq!(Record::load(&p).unwrap(), r);
    let mode = std::fs::metadata(p.comments())
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    for broken in [
        "",
        "{",
        r#"{"format":1,"areas":{},"extra":1}"#,
        r#"{"format":2,"areas":{}}"#,
        r#"{"format":1,"areas":{"07":{"issue":5,"comments":[],"odd":true}}}"#,
    ] {
        std::fs::write(p.comments(), broken).unwrap();
        assert!(Record::load(&p).is_err(), "{broken:?}");
    }
    // A folder that cannot be written: the save fails.
    std::fs::set_permissions(&p.dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let failed = r.save(&p);
    std::fs::set_permissions(&p.dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    if nix::unistd::geteuid().is_root() {
        return;
    }
    assert!(failed.is_err());
}

#[test]
fn after_session_file() {
    let (_t, p) = paths();
    assert_eq!(after::load(&p).unwrap(), None);
    let a = AfterSession {
        area: "07".into(),
        session: 2,
        snapshot: Snapshot {
            issue: Some(5),
            owner: vec![known(11, "x", None, &[], false)],
            all_ids: vec![10, 11],
        },
        exit: None,
        plan: None,
    };
    after::save(&p, &a).unwrap();
    assert_eq!(after::load(&p).unwrap(), Some(a.clone()));
    after::clear(&p).unwrap();
    after::clear(&p).unwrap();
    assert_eq!(after::load(&p).unwrap(), None);
    std::fs::write(p.after_session(), "{").unwrap();
    assert!(after::load(&p).is_err());
}

// ---- the receipt ----

use factoryctl::gate::{parse_receipt, receipt_ok};
use factoryctl::github::comments::{Actor, Comment};

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn by(login: Option<&str>, id: u64, body: &str) -> Comment {
    Comment {
        id,
        author: login.map(|l| Actor {
            login: l.into(),
            kind: "User".into(),
        }),
        body: body.into(),
        last_edited_at: None,
        edits: vec![],
        edits_total: 0,
    }
}

fn snap(unread: &[u64], all: &[u64]) -> Snapshot {
    Snapshot {
        issue: Some(5),
        owner: unread
            .iter()
            .map(|i| known(*i, "r", None, &[], false))
            .collect(),
        all_ids: all.to_vec(),
    }
}

/// The receipt's rows: right; none; the owner's, a stranger's, no author; in the snapshot;
/// another area; a missing id; more ids; another head; a short head; `none` with and without a
/// branch; text around it on its line, or in a quoted line; two, the older one right; a
/// trailing `\r` (taken), a trailing space, upper-case hex, ids with a leading zero or spaces
/// (refused).
#[test]
fn receipt_rows() {
    let line =
        |head: &str, ids: &str| format!("factoryctl receipt: area 07 head {head} rulings {ids}");
    let good = line(HEAD, "11,12");
    let s = snap(&[11, 12], &[10, 11, 12]);
    type Row = (
        &'static str,
        Snapshot,
        Vec<Comment>,
        Option<&'static str>,
        bool,
    );
    let rows: Vec<Row> = vec![
        (
            "right",
            s.clone(),
            vec![by(Some("session-bot"), 20, &good)],
            Some(HEAD),
            true,
        ),
        (
            "right, in other letters",
            s.clone(),
            vec![by(Some("Session-Bot"), 20, &good)],
            Some(HEAD),
            true,
        ),
        (
            "right, among other lines",
            s.clone(),
            vec![by(
                Some("session-bot"),
                20,
                &format!("Done.\n\n{good}\nThanks"),
            )],
            Some(HEAD),
            true,
        ),
        (
            "a trailing \\r",
            s.clone(),
            vec![by(Some("session-bot"), 20, &format!("{good}\r\n"))],
            Some(HEAD),
            true,
        ),
        ("none", s.clone(), vec![], Some(HEAD), false),
        (
            "the owner's",
            s.clone(),
            vec![by(Some("owner"), 20, &good)],
            Some(HEAD),
            false,
        ),
        (
            "a stranger's",
            s.clone(),
            vec![by(Some("someone"), 20, &good)],
            Some(HEAD),
            false,
        ),
        (
            "no author",
            s.clone(),
            vec![by(None, 20, &good)],
            Some(HEAD),
            false,
        ),
        (
            "in the snapshot (and edited since)",
            s.clone(),
            vec![by(Some("session-bot"), 10, &good)],
            Some(HEAD),
            false,
        ),
        (
            "another area",
            s.clone(),
            vec![by(
                Some("session-bot"),
                20,
                &good.replace("area 07", "area 08"),
            )],
            Some(HEAD),
            false,
        ),
        (
            "a missing id",
            s.clone(),
            vec![by(Some("session-bot"), 20, &line(HEAD, "11"))],
            Some(HEAD),
            false,
        ),
        (
            "more ids",
            s.clone(),
            vec![by(Some("session-bot"), 20, &line(HEAD, "11,12,13"))],
            Some(HEAD),
            true,
        ),
        (
            "another head",
            s.clone(),
            vec![by(Some("session-bot"), 20, &good)],
            Some("1111111111111111111111111111111111111111"),
            false,
        ),
        (
            "a short head",
            s.clone(),
            vec![by(Some("session-bot"), 20, &line(&HEAD[..12], "11,12"))],
            Some(HEAD),
            false,
        ),
        (
            "none with a branch",
            s.clone(),
            vec![by(Some("session-bot"), 20, &line("none", "11,12"))],
            Some(HEAD),
            false,
        ),
        (
            "none without one",
            s.clone(),
            vec![by(Some("session-bot"), 20, &line("none", "11,12"))],
            None,
            true,
        ),
        (
            "text before it on its line",
            s.clone(),
            vec![by(Some("session-bot"), 20, &format!("ok {good}"))],
            Some(HEAD),
            false,
        ),
        (
            "in a quoted line",
            s.clone(),
            vec![by(Some("session-bot"), 20, &format!("> {good}"))],
            Some(HEAD),
            false,
        ),
        (
            "a trailing space",
            s.clone(),
            vec![by(Some("session-bot"), 20, &format!("{good} "))],
            Some(HEAD),
            false,
        ),
        (
            "upper-case hex",
            s.clone(),
            vec![by(
                Some("session-bot"),
                20,
                &line(&HEAD.to_uppercase(), "11,12"),
            )],
            Some(HEAD),
            false,
        ),
        (
            "a leading zero",
            s.clone(),
            vec![by(Some("session-bot"), 20, &line(HEAD, "011,12"))],
            Some(HEAD),
            false,
        ),
        (
            "a space in the ids",
            s.clone(),
            vec![by(Some("session-bot"), 20, &line(HEAD, "11, 12"))],
            Some(HEAD),
            false,
        ),
        (
            "two, the older one right",
            s.clone(),
            vec![
                by(Some("session-bot"), 20, &good),
                by(Some("session-bot"), 21, &line(HEAD, "11")),
            ],
            Some(HEAD),
            false,
        ),
        (
            "two, the newer one right",
            s.clone(),
            vec![
                by(Some("session-bot"), 20, &line(HEAD, "11")),
                by(Some("session-bot"), 21, &good),
            ],
            Some(HEAD),
            true,
        ),
    ];
    let mut failures = Vec::new();
    for (name, snapshot, comments, head, want) in rows {
        let got = receipt_ok(&snapshot, &comments, "session-bot", "07", head, None);
        if got != want {
            failures.push(format!("{name}: want {want}, got {got}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    assert_eq!(
        parse_receipt("factoryctl receipt: area 07 head none rulings 1")
            .unwrap()
            .rulings,
        [1]
    );
    assert!(parse_receipt("factoryctl receipt: area 07 head none rulings ").is_none());
    assert!(parse_receipt("factoryctl  receipt: area 07 head none rulings 1").is_none());
}

/// The receipt of a session that was given an approved plan (0.3.0, #63): only the form with that
/// plan's hash, `none` for no rulings only there, and neither form where the other is asked for. The
/// newest receipt of either form counts alone.
#[test]
fn receipt_rows_with_a_plan() {
    let sha = "ab".repeat(32);
    let old = |ids: &str| format!("factoryctl receipt: area 07 head {HEAD} rulings {ids}");
    let new = |ids: &str, plan: &str| format!("{} plan {plan}", old(ids));
    let none = snap(&[], &[10]);
    let two = snap(&[11, 12], &[10, 11, 12]);
    let right = new("none", &sha);
    // The snapshot, the comments from the oldest, whether a plan was given, and whether it is valid.
    type Row<'a> = (&'a str, &'a Snapshot, Vec<String>, bool, bool);
    let rows: Vec<Row> = vec![
        ("no rulings", &none, vec![right.clone()], true, true),
        (
            "a trailing \\r",
            &none,
            vec![format!("{right}\r\n")],
            true,
            true,
        ),
        ("the rulings", &two, vec![new("11,12", &sha)], true, true),
        ("more ids", &none, vec![new("9", &sha)], true, true),
        ("a ruling missing", &two, vec![new("11", &sha)], true, false),
        (
            "none with rulings unread",
            &two,
            vec![right.clone()],
            true,
            false,
        ),
        ("no receipt", &none, vec!["Done.".into()], true, false),
        (
            "another plan",
            &none,
            vec![new("none", &"cd".repeat(32))],
            true,
            false,
        ),
        (
            "today's form, with a plan",
            &two,
            vec![old("11,12")],
            true,
            false,
        ),
        (
            "the new form, without a plan",
            &two,
            vec![new("11,12", &sha)],
            false,
            false,
        ),
        (
            "today's form, without a plan",
            &two,
            vec![old("11,12")],
            false,
            true,
        ),
        (
            "none in today's form",
            &none,
            vec![old("none")],
            false,
            false,
        ),
        (
            "upper-case hex",
            &none,
            vec![new("none", &sha.to_uppercase())],
            true,
            false,
        ),
        (
            "63 digits",
            &none,
            vec![new("none", &sha[1..])],
            true,
            false,
        ),
        (
            "65 digits",
            &none,
            vec![new("none", &format!("{sha}a"))],
            true,
            false,
        ),
        (
            "a trailing space",
            &none,
            vec![format!("{right} ")],
            true,
            false,
        ),
        (
            "more words",
            &none,
            vec![format!("{right} ok")],
            true,
            false,
        ),
        (
            "two spaces",
            &none,
            vec![right.replace(" plan", "  plan")],
            true,
            false,
        ),
        (
            "no hash",
            &none,
            vec![format!("{} plan", old("none"))],
            true,
            false,
        ),
        (
            "none among ids",
            &two,
            vec![new("11,12,none", &sha)],
            true,
            false,
        ),
        (
            "today's form after the right one",
            &two,
            vec![new("11,12", &sha), old("11,12")],
            true,
            false,
        ),
        (
            "the right one after today's form",
            &two,
            vec![old("11,12"), new("11,12", &sha)],
            true,
            true,
        ),
        (
            "the new form after the right one, without a plan",
            &two,
            vec![old("11,12"), new("11,12", &sha)],
            false,
            false,
        ),
    ];
    for (name, snapshot, bodies, given, want) in rows {
        let comments: Vec<Comment> = (20..)
            .zip(&bodies)
            .map(|(id, body)| by(Some("session-bot"), id, body))
            .collect();
        let plan = given.then_some(sha.as_str());
        let got = receipt_ok(snapshot, &comments, "session-bot", "07", Some(HEAD), plan);
        assert_eq!(got, want, "{name}");
    }
    // As strict for the rest of the line as without a plan.
    let comments = [by(Some("session-bot"), 20, &right)];
    let ok = |area, head| receipt_ok(&none, &comments, "session-bot", area, head, Some(&sha));
    assert!(ok("07", Some(HEAD)));
    assert!(!ok("08", Some(HEAD)));
    assert!(!ok("07", None));
    assert_eq!(parse_receipt(&right).unwrap().plan, Some(sha.clone()));
}

/// A comment or an event listed twice across pages is a failed read, never one taken twice.
#[test]
fn duplicate_ids_across_pages_fail() {
    let (_t, cfg) = cfg();
    let c = |id: u64| comment(id, Some(OWNER), "x");
    let mut gh = FakeGh::new();
    gh.on_comments(
        "issue=5 comments=start events=start",
        Ok(page(
            list(vec![c(1)], Some("C1")),
            list(vec![deletion("D", None, None)], Some("E1")),
        )),
    );
    gh.on_comments(
        "issue=5 comments=C1 events=E1",
        Ok(page(list(vec![c(1)], None), list(vec![], None))),
    );
    let got = look(&gh, &cfg, 5);
    assert!(
        got.as_ref()
            .is_err_and(|e| e.message.contains("comment 1 is listed twice")),
        "{got:?}"
    );
    let mut gh = FakeGh::new();
    gh.on_comments(
        "issue=5 comments=start events=start",
        Ok(page(
            list(vec![c(1)], Some("C1")),
            list(vec![deletion("D", None, None)], Some("E1")),
        )),
    );
    gh.on_comments(
        "issue=5 comments=C1 events=E1",
        Ok(page(
            list(vec![c(2)], None),
            list(vec![deletion("D", None, None)], None),
        )),
    );
    let got = look(&gh, &cfg, 5);
    assert!(
        got.as_ref()
            .is_err_and(|e| e.message.contains("event D is listed twice")),
        "{got:?}"
    );
}

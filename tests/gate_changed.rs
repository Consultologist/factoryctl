//! The changed paths of two trees, and a pull request's merge base (0.5.0, #83): every change the
//! gate reads in GitHub's file list of a pull request is read from the trees too.

use std::collections::BTreeSet;

use factoryctl::gate::changed::{changed_paths, merge_base};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, GhErrorKind, Method};
use factoryctl::tamper::{Entry, Tree};
use serde_json::{Value, json};

struct Row<'a> {
    name: &'a str,
    /// (path, mode, sha)
    base: &'a [(&'a str, &'a str, &'a str)],
    head: &'a [(&'a str, &'a str, &'a str)],
    /// GitHub's `pulls/<n>/files` for the same change: `filename` and `previous_filename`.
    github_files: &'a [(&'a str, Option<&'a str>)],
}

fn tree(entries: &[(&str, &str, &str)]) -> Tree {
    entries
        .iter()
        .map(|(path, mode, sha)| {
            let entry = Entry {
                mode: mode.to_string(),
                sha: sha.to_string(),
            };
            (path.to_string(), entry)
        })
        .collect()
}

#[test]
fn changed_paths_are_the_file_lists_paths() {
    let many: Vec<String> = (0..3001).map(|i| format!("src/f{i}")).collect();
    let many: Vec<(&str, &str, &str)> = many.iter().map(|p| (p.as_str(), "100644", "a")).collect();
    let rows = [
        Row {
            name: "added",
            base: &[("a", "100644", "1")],
            head: &[("a", "100644", "1"), ("b", "100644", "2")],
            github_files: &[("b", None)],
        },
        Row {
            name: "deleted",
            base: &[("a", "100644", "1"), ("b", "100644", "2")],
            head: &[("a", "100644", "1")],
            github_files: &[("b", None)],
        },
        Row {
            name: "modified",
            base: &[("a", "100644", "1")],
            head: &[("a", "100644", "2")],
            github_files: &[("a", None)],
        },
        Row {
            name: "mode_only",
            base: &[("run.sh", "100644", "1")],
            head: &[("run.sh", "100755", "1")],
            github_files: &[("run.sh", None)],
        },
        Row {
            name: "renamed",
            base: &[("old", "100644", "1")],
            head: &[("new", "100644", "1")],
            github_files: &[("new", Some("old"))],
        },
        Row {
            name: "renamed_into_protected",
            base: &[("src/x", "100644", "1")],
            head: &[(".github/x", "100644", "1")],
            github_files: &[(".github/x", Some("src/x"))],
        },
        Row {
            name: "renamed_out_of_protected",
            base: &[("CLAUDE.md", "100644", "1")],
            head: &[("docs/x.md", "100644", "1")],
            github_files: &[("docs/x.md", Some("CLAUDE.md"))],
        },
        Row {
            name: "submodule_pin_moved",
            base: &[("sub", "160000", "1")],
            head: &[("sub", "160000", "2")],
            github_files: &[("sub", None)],
        },
        Row {
            name: "submodule_added",
            base: &[],
            head: &[("sub", "160000", "1")],
            github_files: &[("sub", None)],
        },
        Row {
            name: "link_retargeted",
            base: &[("l", "120000", "1")],
            head: &[("l", "120000", "2")],
            github_files: &[("l", None)],
        },
        Row {
            name: "file_became_link",
            base: &[("f", "100644", "1")],
            head: &[("f", "120000", "2")],
            github_files: &[("f", None)],
        },
        Row {
            name: "file_became_folder",
            base: &[("a", "100644", "1")],
            head: &[("a/b", "100644", "1")],
            github_files: &[("a/b", Some("a"))],
        },
        Row {
            name: "space_in_path",
            base: &[],
            head: &[("docs/a b.md", "100644", "1")],
            github_files: &[("docs/a b.md", None)],
        },
        Row {
            name: "non_ascii_path",
            base: &[("docs/é.md", "100644", "1")],
            head: &[("docs/é.md", "100644", "2")],
            github_files: &[("docs/é.md", None)],
        },
        Row {
            name: "identical_trees",
            base: &[("a", "100644", "1"), ("sub", "160000", "2")],
            head: &[("a", "100644", "1"), ("sub", "160000", "2")],
            github_files: &[],
        },
        // GitHub's list is cut short at 3,000 files: only the count is checked.
        Row {
            name: "many_files",
            base: &[],
            head: &many,
            github_files: &[],
        },
    ];
    for row in &rows {
        let got = changed_paths(&tree(row.base), &tree(row.head));
        if row.name == "many_files" {
            assert_eq!(got.len(), 3001, "{}", row.name);
            continue;
        }
        let listed: BTreeSet<&str> = row
            .github_files
            .iter()
            .flat_map(|(name, previous)| std::iter::once(*name).chain(*previous))
            .collect();
        let listed: Vec<&str> = listed.into_iter().collect();
        assert_eq!(got, listed, "{}", row.name);
    }
}

const NEWEST: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "2222222222222222222222222222222222222222";
const BASE: &str = "0123456789abcdef0123456789abcdef01234567";

fn path() -> String {
    format!("repos/o/r/compare/{NEWEST}...{HEAD}?per_page=1")
}

fn answering(answer: Result<Value, GhError>) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &path(), answer);
    gh
}

fn failed(status: u16, kind: GhErrorKind) -> Result<Value, GhError> {
    Err(GhError {
        status: Some(status),
        message: "no".to_string(),
        kind,
    })
}

/// The answer holds no commit id: never waited out, and the text names the field.
fn assert_no_sha(answer: Value) {
    let gh = answering(Ok(answer.clone()));
    let fail = merge_base(&gh, "o/r", NEWEST, HEAD).unwrap_err();
    assert!(!fail.waits, "{answer}");
    assert_eq!(
        fail.text,
        format!(
            "reading the merge base of {HEAD} and {NEWEST}: GitHub's answer has no commit sha \
             \"merge_base_commit.sha\""
        ),
        "{answer}"
    );
}

#[test]
fn merge_base_read() {
    let gh = answering(Ok(json!({"merge_base_commit": {"sha": BASE}})));
    assert_eq!(merge_base(&gh, "o/r", NEWEST, HEAD).unwrap(), BASE);
}

#[test]
fn merge_base_missing() {
    assert_no_sha(json!({}));
    assert_no_sha(json!({"merge_base_commit": {}}));
    assert_no_sha(json!({"merge_base_commit": {"sha": 7}}));
}

#[test]
fn merge_base_short_sha() {
    assert_no_sha(json!({"merge_base_commit": {"sha": &BASE[..39]}}));
}

#[test]
fn merge_base_uppercase_sha() {
    assert_no_sha(json!({"merge_base_commit": {"sha": BASE.to_uppercase()}}));
}

#[test]
fn merge_base_outage_waits() {
    let gh = answering(failed(502, GhErrorKind::Busy));
    let fail = merge_base(&gh, "o/r", NEWEST, HEAD).unwrap_err();
    assert!(fail.waits);
    let what = format!("reading the merge base of {HEAD} and {NEWEST}: ");
    assert!(fail.text.starts_with(&what), "{}", fail.text);
}

#[test]
fn merge_base_404_does_not_wait() {
    let gh = answering(failed(404, GhErrorKind::Other));
    let fail = merge_base(&gh, "o/r", NEWEST, HEAD).unwrap_err();
    assert!(!fail.waits);
    assert!(fail.text.contains("404"), "{}", fail.text);
}

#[test]
fn merge_base_path_from_compare_path() {
    let gh = answering(Ok(json!({"merge_base_commit": {"sha": BASE}})));
    merge_base(&gh, "o/r", NEWEST, HEAD).unwrap();
    let paths: Vec<String> = gh.calls().into_iter().map(|c| c.1).collect();
    assert_eq!(paths, [path()]);
}

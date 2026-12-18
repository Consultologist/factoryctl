//! The gate's check of the links a pull request adds (0.3.0, #101): the table of links shared with
//! the worktree's tamper check (`common::links`), and what only the gate looks at.

mod common;

use common::links::{base_branch, link, rows};
use common::pins::{base64, blob_reads, file, tree};
use factoryctl::config::BuildConfig;
use factoryctl::events::OwnerReason;
use factoryctl::gate::commits::CommitsProblem;
use factoryctl::gate::links::{LinkOut, links_out};
use factoryctl::gate::run::ReadFail;
use factoryctl::github::area::PrFile;
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, GhErrorKind, Method};
use factoryctl::protected::Protected;
use factoryctl::tamper::git_blob_sha;
use serde_json::{Value, json};

const R: &str = "repos/Consultologist/Consultologist-Blazor";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn m39() -> (tempfile::TempDir, BuildConfig, Protected) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let protected = Protected::for_build(&cfg).unwrap();
    (tmp, cfg, protected)
}

/// The pull request's files, by name.
fn files(paths: &[&str]) -> Vec<PrFile> {
    paths
        .iter()
        .map(|p| PrFile {
            filename: p.to_string(),
            previous_filename: None,
        })
        .collect()
}

/// The head's tree holds `at_head`, every link in it can be read, and the base branch holds `base`.
fn script(cfg: &BuildConfig, at_head: &[(&str, &[u8])], base: Vec<Value>) -> FakeGh {
    let mut gh = FakeGh::new();
    let mut entries = vec![file("src/main.rs", b"fn main() {}\n")];
    entries.extend(at_head.iter().map(|(p, t)| link(p, t)));
    tree(&mut gh, cfg, HEAD, entries);
    let targets: Vec<&[u8]> = at_head.iter().map(|(_, t)| *t).collect();
    blob_reads(&mut gh, cfg, &targets);
    base_branch(&mut gh, cfg, base);
    gh
}

fn out(path: &str, target: &[u8], why: &str) -> LinkOut {
    LinkOut {
        path: path.to_string(),
        target: target.to_vec(),
        why: why.to_string(),
    }
}

/// The reads of the base branch.
fn base_reads(gh: &FakeGh, cfg: &BuildConfig) -> usize {
    let path = format!("{R}/branches/{}", cfg.base_branch);
    gh.calls().iter().filter(|c| c.1 == path).count()
}

/// The table shared with the worktree's tamper check: every row the gate stops names the path, the
/// target and why; every other merges.
#[test]
fn the_shared_table() {
    let (_t, cfg, protected) = m39();
    let mut bad = Vec::new();
    for row in rows() {
        let mut at_head: Vec<(&str, &[u8])> = vec![(row.path, row.target.as_bytes())];
        at_head.extend(row.also.iter().map(|(p, t)| (*p, t.as_bytes())));
        let gh = script(&cfg, &at_head, vec![]);
        let got = links_out(&gh, &cfg, &protected, HEAD, &files(&[row.path]));
        let want: Vec<LinkOut> = row
            .gate()
            .map(|why| out(row.path, row.target.as_bytes(), &why))
            .into_iter()
            .collect();
        if got != Ok(want) {
            bad.push(format!("{}: {got:?}", row.name));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A link with a protected path under it stops wherever it leads: the gate cannot tell a folder
/// from a file by the text, and a session reading the protected path would read the target's.
#[test]
fn links_above_a_protected_path_stop() {
    let (_t, mut cfg, _) = m39();
    cfg.protected_extra = vec!["gen/rules.md".into(), "**/ci/steps.md".into()];
    let protected = Protected::for_build(&cfg).unwrap();
    let gh = script(&cfg, &[("gen", b"src"), ("lib/ci", b"../src")], vec![]);
    let got = links_out(&gh, &cfg, &protected, HEAD, &files(&["gen", "lib/ci"])).unwrap();
    assert_eq!(
        got,
        [
            out(
                "gen",
                b"src",
                "the protected pattern gen/rules.md lies under it"
            ),
            out(
                "lib/ci",
                b"../src",
                "a protected pattern lies under it: **/ci/steps.md"
            ),
        ]
    );
}

/// A target the gate cannot read as a path stops: not UTF-8, empty, or holding a NUL byte.
#[test]
fn odd_targets_stop() {
    let (_t, cfg, protected) = m39();
    for (target, why) in [
        (&b"src/\xff"[..], "its target is not UTF-8"),
        (b"", "its target is empty"),
        (b"src/a\0b", "its target holds a NUL byte"),
    ] {
        let gh = script(&cfg, &[("x", target)], vec![]);
        let got = links_out(&gh, &cfg, &protected, HEAD, &files(&["x"]));
        assert_eq!(got, Ok(vec![out("x", target, why)]), "{target:?}");
    }
}

/// Only the links the pull request changes are read: a link it does not list, a plain file and a
/// file it removed are not, and nothing at all stops without reading the base branch.
#[test]
fn only_the_prs_links_are_read() {
    let (_t, cfg, protected) = m39();
    let gh = script(&cfg, &[("old", b"/etc"), ("x", b"src/main.rs")], vec![]);
    let got = links_out(
        &gh,
        &cfg,
        &protected,
        HEAD,
        &files(&["x", "src/main.rs", "removed.txt"]),
    );
    assert_eq!(got, Ok(vec![]));
    let blobs: Vec<String> = gh
        .calls()
        .iter()
        .filter(|c| c.1.contains("/git/blobs/"))
        .map(|c| c.1.clone())
        .collect();
    assert_eq!(
        blobs,
        [format!("{R}/git/blobs/{}", git_blob_sha(b"src/main.rs"))]
    );
    assert_eq!(base_reads(&gh, &cfg), 0);
}

/// A link the base branch holds at the same path with the same target is the owner's and passes;
/// another target, or a plain file of the same text, is not.
#[test]
fn the_base_branchs_own_links_pass() {
    let (_t, cfg, protected) = m39();
    let target: &[u8] = b"/opt/tool/bin/python3";
    let why = "its target is absolute";
    for (name, base, want) in [
        ("the same link", vec![link("x", target)], vec![]),
        (
            "another target",
            vec![link("x", b"/opt/tool/bin/python2")],
            vec![out("x", target, why)],
        ),
        (
            "a plain file of that text",
            vec![
                json!({"path": "x", "mode": "100644", "type": "blob", "sha": git_blob_sha(target)}),
            ],
            vec![out("x", target, why)],
        ),
        (
            "the same link at another path",
            vec![link("y", target)],
            vec![out("x", target, why)],
        ),
    ] {
        let gh = script(&cfg, &[("x", target)], base);
        let got = links_out(&gh, &cfg, &protected, HEAD, &files(&["x"]));
        assert_eq!(got, Ok(want), "{name}");
        assert_eq!(base_reads(&gh, &cfg), 1, "{name}");
    }
}

fn failed(kind: GhErrorKind, status: Option<u16>) -> Result<Value, GhError> {
    Err(GhError {
        status,
        message: "down".into(),
        kind,
    })
}

/// A read that fails keeps its kind: an outage is waited out, anything else is not; never "no link
/// leads out".
#[test]
fn failed_reads_keep_their_kind() {
    let (_t, cfg, protected) = m39();
    let target: &[u8] = b"../out";
    let blob = format!("{R}/git/blobs/{}", git_blob_sha(target));
    let commit = format!("{R}/git/commits/{HEAD}");
    let branch = format!("{R}/branches/{}", cfg.base_branch);
    type Change = Box<dyn Fn(&mut FakeGh)>;
    let rows: Vec<(&str, Change, bool)> = vec![
        (
            "the head's tree, an outage",
            Box::new(move |gh| {
                gh.on(Method::Get, &commit, failed(GhErrorKind::Unreachable, None));
            }),
            true,
        ),
        (
            "the link's blob, an outage",
            Box::new({
                let blob = blob.clone();
                move |gh| {
                    gh.on(Method::Get, &blob, failed(GhErrorKind::Busy, Some(502)));
                }
            }),
            true,
        ),
        (
            "the link's blob, not found",
            Box::new({
                let blob = blob.clone();
                move |gh| {
                    gh.on(Method::Get, &blob, failed(GhErrorKind::Other, Some(404)));
                }
            }),
            false,
        ),
        (
            "the link's blob, no content",
            Box::new({
                let blob = blob.clone();
                move |gh| {
                    gh.on(Method::Get, &blob, Ok(json!({"encoding": "utf-8"})));
                }
            }),
            false,
        ),
        (
            "the link's blob, another file",
            Box::new({
                let blob = blob.clone();
                move |gh| {
                    gh.on(
                        Method::Get,
                        &blob,
                        Ok(json!({"encoding": "base64", "content": base64(b"src")})),
                    );
                }
            }),
            false,
        ),
        (
            "the base branch, an outage",
            Box::new(move |gh| {
                gh.on(Method::Get, &branch, failed(GhErrorKind::Unreachable, None));
            }),
            true,
        ),
    ];
    for (name, change, waits) in rows {
        let mut gh = FakeGh::new();
        change(&mut gh);
        let gh = with_the_rest(gh, &cfg, target);
        match links_out(&gh, &cfg, &protected, HEAD, &files(&["x"])) {
            Err(CommitsProblem::Read(ReadFail { text, waits: w })) => {
                assert_eq!(w, waits, "{name}: {text}");
                assert!(!text.is_empty(), "{name}");
            }
            other => panic!("{name}: {other:?}"),
        }
    }
}

/// `gh`'s failure, and every other answer for a head holding the link `x` to `target` (nothing on the
/// base branch).
fn with_the_rest(gh: FakeGh, cfg: &BuildConfig, target: &[u8]) -> FakeGh {
    let mut gh = gh;
    let commit = format!("{R}/git/commits/{HEAD}");
    let blob = format!("{R}/git/blobs/{}", git_blob_sha(target));
    let branch = format!("{R}/branches/{}", cfg.base_branch);
    if !gh.has(Method::Get, &commit) {
        tree(
            &mut gh,
            cfg,
            HEAD,
            vec![file("src/main.rs", b"fn main() {}\n"), link("x", target)],
        );
    }
    if !gh.has(Method::Get, &blob) {
        blob_reads(&mut gh, cfg, &[target]);
    }
    if !gh.has(Method::Get, &branch) {
        base_branch(&mut gh, cfg, vec![]);
    }
    gh
}

/// Two pull requests in turn (the review of #101, R11): the first adds a link whose text, read
/// alone, stays inside; the second, of another area, makes a part of its way a link, after which
/// the first leads two folders above the root. The second is judged alone and passes; the first
/// must stop, since the gate never judges it again.
#[test]
fn a_link_whose_way_a_later_pr_changes() {
    let (_t, cfg, protected) = m39();
    let first: (&str, &[u8]) = ("p/q/r/x", b"../a/../../../src");
    let gh = script(&cfg, &[first], vec![]);
    let got = links_out(&gh, &cfg, &protected, HEAD, &files(&["p/q/r/x"]));
    assert_eq!(
        got,
        Ok(vec![out(first.0, first.1, common::links::DOWN_AND_UP)])
    );

    let second: (&str, &[u8]) = ("p/q/a", b"../../src");
    let gh = script(&cfg, &[first, second], vec![link(first.0, first.1)]);
    let got = links_out(&gh, &cfg, &protected, HEAD, &files(&["p/q/a"]));
    assert_eq!(got, Ok(vec![]));
}

/// The head's tree cut short (`truncated`) stops for the owner (`commit_list_short`), as the
/// commits' check does, rather than being read again until the gate's time runs out (final review
/// M2).
#[test]
fn a_truncated_head_tree_stops() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("{R}/git/commits/{HEAD}"),
        Ok(serde_json::json!({"sha": HEAD, "tree": {"sha": "t-head"}})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/git/trees/t-head?recursive=1"),
        Ok(serde_json::json!({"truncated": true, "tree": []})),
    );
    match links_out(&gh, &cfg, &protected, HEAD, &files(&["x"])) {
        Err(CommitsProblem::Stop(OwnerReason::CommitListShort, text))
            if text.contains(HEAD) && text.contains("truncated") => {}
        other => panic!("want a commit_list_short stop, got {other:?}"),
    }
}

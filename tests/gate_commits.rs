//! The gate's check of a pull request's own commits (0.3.0, #100): a protected path, or a link that
//! leads outside the project, changed in one commit and put back in a later one, which the net change
//! does not show. Only the commits not reachable from the integration branch count, a merge commit
//! for what it changes against all its parents; a list cut short stops, and a read that fails is
//! never "nothing found".

mod common;

use common::commits::{commit_list_reads, commits, compare_path, listed, page};
use common::links::{base_branch, link};
use common::pins::{INTEGRATION_HEAD, PIN_BASE, blob_reads, branch_at, file, sub, tree};
use factoryctl::config::BuildConfig;
use factoryctl::events::{OwnerReason, Squashed};
use factoryctl::gate::commits::{CommitsProblem, MAX_COMMITS, protected_commits};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, GhErrorKind, Method};
use factoryctl::protected::Protected;
use serde_json::{Value, json};

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const C1: &str = "c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1";
/// A commit of the integration branch's, the owner's, that a session merged into its branch.
const OWNERS: &str = "0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e";

fn m39() -> (tempfile::TempDir, BuildConfig, Protected) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let protected = Protected::for_build(&cfg).unwrap();
    (tmp, cfg, protected)
}

fn squashed(commit: &str, path: &str) -> Squashed {
    Squashed {
        commit: commit.to_string(),
        path: path.to_string(),
    }
}

/// The files every tree here holds, with `extra`.
fn files(extra: Vec<Value>) -> Vec<Value> {
    let mut all = vec![file("src/main.rs", b"fn main() {}\n")];
    all.extend(extra);
    all
}

/// The merge base holds the owner's `CLAUDE.md`; `C1` changes it, `HEAD` puts it back and changes
/// `src/a.rs`.
fn changed_and_restored(gh: &mut FakeGh, cfg: &BuildConfig) {
    let claude = file("CLAUDE.md", b"the owner's\n");
    tree(gh, cfg, PIN_BASE, files(vec![claude.clone()]));
    tree(
        gh,
        cfg,
        C1,
        files(vec![file("CLAUDE.md", b"a session's\n")]),
    );
    tree(
        gh,
        cfg,
        HEAD,
        files(vec![claude, file("src/a.rs", b"a change\n")]),
    );
    commits(
        gh,
        cfg,
        HEAD,
        vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])],
    );
}

#[test]
fn a_protected_file_changed_and_restored() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    changed_and_restored(&mut gh, &cfg);
    assert_eq!(
        protected_commits(&gh, &cfg, &protected, HEAD),
        Ok(vec![squashed(C1, "CLAUDE.md"), squashed(HEAD, "CLAUDE.md")])
    );
}

#[test]
fn a_protected_file_added_and_removed() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    tree(&mut gh, &cfg, PIN_BASE, files(vec![]));
    tree(
        &mut gh,
        &cfg,
        C1,
        files(vec![file(".github/workflows/x.yml", b"on: push\n")]),
    );
    tree(
        &mut gh,
        &cfg,
        HEAD,
        files(vec![file("src/a.rs", b"a change\n")]),
    );
    commits(
        &mut gh,
        &cfg,
        HEAD,
        vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])],
    );
    assert_eq!(
        protected_commits(&gh, &cfg, &protected, HEAD),
        Ok(vec![
            squashed(C1, ".github/workflows/x.yml"),
            squashed(HEAD, ".github/workflows/x.yml"),
        ])
    );
}

#[test]
fn a_rename_away_and_back() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    let claude = b"the owner's\n";
    tree(
        &mut gh,
        &cfg,
        PIN_BASE,
        files(vec![file("CLAUDE.md", claude)]),
    );
    tree(&mut gh, &cfg, C1, files(vec![file("docs/old.md", claude)]));
    tree(&mut gh, &cfg, HEAD, files(vec![file("CLAUDE.md", claude)]));
    commits(
        &mut gh,
        &cfg,
        HEAD,
        vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])],
    );
    assert_eq!(
        protected_commits(&gh, &cfg, &protected, HEAD),
        Ok(vec![squashed(C1, "CLAUDE.md"), squashed(HEAD, "CLAUDE.md")])
    );
}

/// `C1` adds the link `path -> target`, `HEAD` removes it; the base branch holds `base`.
fn planted(cfg: &BuildConfig, path: &str, target: &[u8], base: Vec<Value>) -> FakeGh {
    let mut gh = FakeGh::new();
    tree(&mut gh, cfg, PIN_BASE, files(vec![]));
    tree(&mut gh, cfg, C1, files(vec![link(path, target)]));
    tree(
        &mut gh,
        cfg,
        HEAD,
        files(vec![file("src/a.rs", b"a change\n")]),
    );
    commits(
        &mut gh,
        cfg,
        HEAD,
        vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])],
    );
    blob_reads(&mut gh, cfg, &[target]);
    base_branch(&mut gh, cfg, base);
    gh
}

#[test]
fn a_planted_link() {
    let (_t, cfg, protected) = m39();
    // Judged as Task 1c judges a link the net change adds: absolute, and `..` after a named part
    // (R11), both lead out; only the commit that adds it counts.
    for target in [&b"/etc/passwd"[..], b"src/../../outside"] {
        let gh = planted(&cfg, "src/out", target, vec![]);
        assert_eq!(
            protected_commits(&gh, &cfg, &protected, HEAD),
            Ok(vec![squashed(C1, "src/out")]),
            "{}",
            String::from_utf8_lossy(target)
        );
    }
    // A link to a protected path.
    let gh = planted(&cfg, "src/rules", b"../CLAUDE.md", vec![]);
    assert_eq!(
        protected_commits(&gh, &cfg, &protected, HEAD),
        Ok(vec![squashed(C1, "src/rules")])
    );
}

#[test]
fn a_link_inside_the_project_or_the_owners_is_nothing() {
    let (_t, cfg, protected) = m39();
    let gh = planted(&cfg, "src/near", b"main.rs", vec![]);
    assert_eq!(protected_commits(&gh, &cfg, &protected, HEAD), Ok(vec![]));
    // The base branch holds the same link at the same path: the owner's.
    let gh = planted(
        &cfg,
        "src/out",
        b"/etc/passwd",
        vec![link("src/out", b"/etc/passwd")],
    );
    assert_eq!(protected_commits(&gh, &cfg, &protected, HEAD), Ok(vec![]));
}

/// The session merged the integration branch, holding the owner's change to `CLAUDE.md` (commit
/// [`OWNERS`]), into its branch: `HEAD` is that merge, with parents `C1` and `OWNERS`; `merged` is
/// its `CLAUDE.md`.
fn integration_merged_in(cfg: &BuildConfig, merged: &[u8]) -> FakeGh {
    let mut gh = FakeGh::new();
    tree(
        &mut gh,
        cfg,
        PIN_BASE,
        files(vec![file("CLAUDE.md", b"before\n")]),
    );
    tree(
        &mut gh,
        cfg,
        C1,
        files(vec![
            file("CLAUDE.md", b"before\n"),
            file("src/a.rs", b"a change\n"),
        ]),
    );
    tree(
        &mut gh,
        cfg,
        OWNERS,
        files(vec![file("CLAUDE.md", b"the owner's change\n")]),
    );
    tree(
        &mut gh,
        cfg,
        HEAD,
        files(vec![
            file("CLAUDE.md", merged),
            file("src/a.rs", b"a change\n"),
        ]),
    );
    // GitHub lists only what the integration branch cannot reach: not the owner's commit.
    commits(
        &mut gh,
        cfg,
        HEAD,
        vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1, OWNERS])],
    );
    gh
}

#[test]
fn the_integration_branch_merged_in_is_nothing() {
    let (_t, cfg, protected) = m39();
    let gh = integration_merged_in(&cfg, b"the owner's change\n");
    assert_eq!(protected_commits(&gh, &cfg, &protected, HEAD), Ok(vec![]));
}

#[test]
fn a_merge_commit_that_changes_a_protected_file_itself() {
    let (_t, cfg, protected) = m39();
    let gh = integration_merged_in(&cfg, b"neither side's\n");
    assert_eq!(
        protected_commits(&gh, &cfg, &protected, HEAD),
        Ok(vec![squashed(HEAD, "CLAUDE.md")])
    );
}

#[test]
fn an_ordinary_pull_request_of_many_commits_is_nothing() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    let ids: Vec<String> = (1..=30).map(|n| format!("{n:040x}")).collect();
    tree(&mut gh, &cfg, PIN_BASE, files(vec![]));
    let mut list = Vec::new();
    let mut parent = PIN_BASE.to_string();
    for (n, id) in ids
        .iter()
        .chain(std::iter::once(&HEAD.to_string()))
        .enumerate()
    {
        let body = format!("change {n}\n");
        tree(
            &mut gh,
            &cfg,
            id,
            files(vec![file("src/a.rs", body.as_bytes())]),
        );
        list.push(listed(id, &[&parent]));
        parent = id.clone();
    }
    commits(&mut gh, &cfg, HEAD, list);
    assert_eq!(protected_commits(&gh, &cfg, &protected, HEAD), Ok(vec![]));
}

#[test]
fn the_list_is_read_page_by_page() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    branch_at(
        &mut gh,
        &cfg.repository,
        &cfg.integration_branch,
        INTEGRATION_HEAD,
    );
    tree(&mut gh, &cfg, PIN_BASE, files(vec![]));
    let ids: Vec<String> = (1..=149).map(|n| format!("{n:040x}")).collect();
    let mut list = Vec::new();
    let mut parent = PIN_BASE.to_string();
    // A protected file comes in a commit on the second page, and goes in the next one.
    for id in ids.iter().chain(std::iter::once(&HEAD.to_string())) {
        let extra = if *id == ids[120] {
            vec![file("CLAUDE.md", b"a session's\n")]
        } else {
            vec![]
        };
        tree(&mut gh, &cfg, id, files(extra));
        list.push(listed(id, &[&parent]));
        parent = id.clone();
    }
    let second = list.split_off(100);
    gh.on(Method::Get, &compare_path(&cfg, HEAD, 1), page(150, list));
    gh.on(Method::Get, &compare_path(&cfg, HEAD, 2), page(150, second));
    assert_eq!(
        protected_commits(&gh, &cfg, &protected, HEAD),
        Ok(vec![
            squashed(&ids[120], "CLAUDE.md"),
            squashed(&ids[121], "CLAUDE.md"),
        ])
    );
    assert_eq!(commit_list_reads(&gh, &cfg), 2);
}

/// The stop for a list cut short.
fn short(got: Result<Vec<Squashed>, CommitsProblem>, want: &str) {
    match got {
        Err(CommitsProblem::Stop(OwnerReason::CommitListShort, text)) if text.contains(want) => {}
        other => panic!("want a commit_list_short stop containing {want:?}, got {other:?}"),
    }
}

#[test]
fn a_list_cut_short_stops() {
    let (_t, cfg, protected) = m39();
    // GitHub lists fewer commits than it says there are.
    let mut gh = FakeGh::new();
    branch_at(
        &mut gh,
        &cfg.repository,
        &cfg.integration_branch,
        INTEGRATION_HEAD,
    );
    gh.on(
        Method::Get,
        &compare_path(&cfg, HEAD, 1),
        page(3, vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])]),
    );
    short(
        protected_commits(&gh, &cfg, &protected, HEAD),
        "GitHub listed 2 of its 3 commits",
    );
    // More commits than the gate reads one by one: none of them is read.
    let mut gh = FakeGh::new();
    branch_at(
        &mut gh,
        &cfg.repository,
        &cfg.integration_branch,
        INTEGRATION_HEAD,
    );
    gh.on(
        Method::Get,
        &compare_path(&cfg, HEAD, 1),
        page(MAX_COMMITS + 1, vec![listed(HEAD, &[C1])]),
    );
    short(
        protected_commits(&gh, &cfg, &protected, HEAD),
        &format!("{} commits", MAX_COMMITS + 1),
    );
    assert!(
        gh.calls().iter().all(|c| !c.1.contains("/git/")),
        "no tree read: {:?}",
        gh.calls()
    );
}

fn kinded(kind: GhErrorKind) -> Result<Value, GhError> {
    Err(GhError {
        status: Some(502),
        message: "scripted".to_string(),
        kind,
    })
}

/// The problem is a read that failed, waited out or not.
fn read_failed(got: Result<Vec<Squashed>, CommitsProblem>, waits: bool, want: &str) {
    match got {
        Err(CommitsProblem::Read(r)) if r.waits == waits && r.text.contains(want) => {}
        other => panic!("want a read failure (waits {waits}) containing {want:?}, got {other:?}"),
    }
}

#[test]
fn a_read_that_fails_keeps_its_kind() {
    let (_t, cfg, protected) = m39();
    // The integration branch, on an outage: waited out.
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!(
            "repos/{}/branches/{}",
            cfg.repository, cfg.integration_branch
        ),
        kinded(GhErrorKind::Unreachable),
    );
    read_failed(
        protected_commits(&gh, &cfg, &protected, HEAD),
        true,
        &cfg.integration_branch,
    );
    // The comparison, GitHub busy: waited out.
    let mut gh = FakeGh::new();
    branch_at(
        &mut gh,
        &cfg.repository,
        &cfg.integration_branch,
        INTEGRATION_HEAD,
    );
    gh.on(
        Method::Get,
        &compare_path(&cfg, HEAD, 1),
        kinded(GhErrorKind::Busy),
    );
    read_failed(
        protected_commits(&gh, &cfg, &protected, HEAD),
        true,
        "the commits of",
    );
    // A commit's tree, on an outage: waited out.
    let mut failing = FakeGh::new();
    failing.on(
        Method::Get,
        &format!("repos/{}/git/commits/{C1}", cfg.repository),
        kinded(GhErrorKind::Unreachable),
    );
    changed_and_restored(&mut failing, &cfg);
    read_failed(
        protected_commits(&failing, &cfg, &protected, HEAD),
        true,
        C1,
    );
    // A truncated tree: never "nothing found", and not waited out.
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &format!("repos/{}/git/commits/{C1}", cfg.repository),
        Ok(json!({"sha": C1, "tree": {"sha": "tree-cut"}})),
    );
    gh.on(
        Method::Get,
        &format!("repos/{}/git/trees/tree-cut?recursive=1", cfg.repository),
        Ok(json!({"truncated": true, "tree": []})),
    );
    changed_and_restored(&mut gh, &cfg);
    // A commit's tree GitHub cuts short: a stop that says what it means and what to do, not a
    // GitHub error (round 1, Minor 3).
    match protected_commits(&gh, &cfg, &protected, HEAD) {
        Err(CommitsProblem::Stop(OwnerReason::CommitListShort, text)) => {
            assert!(
                text.contains(&format!("GitHub's tree of {C1} is truncated")),
                "{text}"
            );
            assert!(text.contains("smaller pull requests"), "{text}");
            assert!(text.contains("merge it yourself"), "{text}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_answer_that_cannot_be_used_is_never_nothing_found() {
    let (_t, cfg, protected) = m39();
    let answers = [
        // No total.
        json!({"commits": [listed(HEAD, &[PIN_BASE])]}),
        // No list.
        json!({"total_commits": 1}),
        // The head is not among them.
        json!({"total_commits": 1, "commits": [listed(C1, &[PIN_BASE])]}),
        // A commit listed twice.
        json!({"total_commits": 2, "commits": [listed(HEAD, &[PIN_BASE]), listed(HEAD, &[PIN_BASE])]}),
        // More listed than GitHub says there are.
        json!({"total_commits": 1, "commits": [listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])]}),
        // Not a commit id.
        json!({"total_commits": 1, "commits": [listed("main", &[PIN_BASE])]}),
        // A parent that is not a commit id.
        json!({"total_commits": 1, "commits": [listed(HEAD, &["main"])]}),
        // No parents.
        json!({"total_commits": 1, "commits": [{"sha": HEAD}]}),
    ];
    for answer in answers {
        let mut gh = FakeGh::new();
        branch_at(
            &mut gh,
            &cfg.repository,
            &cfg.integration_branch,
            INTEGRATION_HEAD,
        );
        tree(&mut gh, &cfg, PIN_BASE, files(vec![]));
        tree(&mut gh, &cfg, C1, files(vec![]));
        tree(&mut gh, &cfg, HEAD, files(vec![]));
        gh.on(
            Method::Get,
            &compare_path(&cfg, HEAD, 1),
            Ok(answer.clone()),
        );
        match protected_commits(&gh, &cfg, &protected, HEAD) {
            Err(CommitsProblem::Read(r)) if !r.waits => {}
            other => panic!("{answer}: want a read failure, got {other:?}"),
        }
    }
}

#[test]
fn the_head_on_the_integration_branch_is_nothing_to_read() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    branch_at(&mut gh, &cfg.repository, &cfg.integration_branch, HEAD);
    assert_eq!(protected_commits(&gh, &cfg, &protected, HEAD), Ok(vec![]));
    assert_eq!(gh.calls().len(), 1);
}

#[test]
fn the_integration_branch_is_compared_by_its_commit_id() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    changed_and_restored(&mut gh, &cfg);
    protected_commits(&gh, &cfg, &protected, HEAD).unwrap();
    let compares: Vec<String> = gh
        .calls()
        .into_iter()
        .map(|c| c.1)
        .filter(|p| p.contains("/compare/"))
        .collect();
    assert_eq!(compares, [compare_path(&cfg, HEAD, 1)]);
}

// ---- round 1: submodule pins (R12), and rows that lock in what the rule already covers ----

const C2: &str = "c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2c2";
const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MID: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const NEW: &str = "cccccccccccccccccccccccccccccccccccccccc";

/// The submodule's pin at the merge base, `C1`, `C2` and `HEAD`.
type Pins<'a> = [Option<&'a str>; 4];

/// Three commits `C1`, `C2`, `HEAD` in a line on the merge base, each tree with the submodule
/// `external/pf` at the given pin (`None`: no submodule there).
fn pinned_line(cfg: &BuildConfig, pins: Pins) -> FakeGh {
    let mut gh = FakeGh::new();
    let at = |p: Option<&str>| files(p.map(|p| vec![sub("external/pf", p)]).unwrap_or_default());
    tree(&mut gh, cfg, PIN_BASE, at(pins[0]));
    tree(&mut gh, cfg, C1, at(pins[1]));
    tree(&mut gh, cfg, C2, at(pins[2]));
    tree(&mut gh, cfg, HEAD, at(pins[3]));
    commits(
        &mut gh,
        cfg,
        HEAD,
        vec![
            listed(C1, &[PIN_BASE]),
            listed(C2, &[C1]),
            listed(HEAD, &[C2]),
        ],
    );
    gh
}

/// R12: a commit whose own change leaves a submodule entry the head does not have (a pin moved and
/// moved back, moved twice, added and removed, removed and put back) is squashed; a pin moved once
/// and left is the net change's, Task 1's check, and nothing here.
#[test]
fn submodule_pins_inside_the_commits() {
    let (_t, cfg, protected) = m39();
    let pf = |c: &str| squashed(c, "external/pf");
    let rows: Vec<(&str, Pins, Vec<Squashed>)> = vec![
        (
            "moved and moved back",
            [Some(OLD), Some(NEW), Some(NEW), Some(OLD)],
            vec![pf(C1)],
        ),
        (
            "moved twice",
            [Some(OLD), Some(MID), Some(NEW), Some(NEW)],
            vec![pf(C1)],
        ),
        (
            "added and removed",
            [None, Some(NEW), None, None],
            vec![pf(C1)],
        ),
        (
            "removed and put back",
            [Some(OLD), None, Some(OLD), Some(OLD)],
            vec![pf(C1)],
        ),
        (
            "moved once and left",
            [Some(OLD), Some(NEW), Some(NEW), Some(NEW)],
            vec![],
        ),
        (
            "moved in the head only",
            [Some(OLD), Some(OLD), Some(OLD), Some(NEW)],
            vec![],
        ),
        (
            "untouched",
            [Some(OLD), Some(OLD), Some(OLD), Some(OLD)],
            vec![],
        ),
    ];
    let mut bad = Vec::new();
    for (name, pins, want) in rows {
        let gh = pinned_line(&cfg, pins);
        let got = protected_commits(&gh, &cfg, &protected, HEAD);
        if got != Ok(want.clone()) {
            bad.push(format!("{name}: want {want:?}, got {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn a_mode_only_change_at_a_protected_path() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    let claude = file("CLAUDE.md", b"the owner's\n");
    let mut exec = claude.clone();
    exec["mode"] = json!("100755");
    tree(&mut gh, &cfg, PIN_BASE, files(vec![claude.clone()]));
    tree(&mut gh, &cfg, C1, files(vec![exec]));
    tree(&mut gh, &cfg, HEAD, files(vec![claude]));
    commits(
        &mut gh,
        &cfg,
        HEAD,
        vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])],
    );
    assert_eq!(
        protected_commits(&gh, &cfg, &protected, HEAD),
        Ok(vec![squashed(C1, "CLAUDE.md"), squashed(HEAD, "CLAUDE.md")])
    );
}

/// An octopus merge (three parents): a change equal to one parent's is taken from it; one unlike
/// every parent's is the merge's own.
#[test]
fn an_octopus_merge() {
    let (_t, cfg, protected) = m39();
    for (merged, want) in [
        (&b"the owner's change\n"[..], vec![]),
        (b"no parent's\n", vec![squashed(HEAD, "CLAUDE.md")]),
    ] {
        let mut gh = FakeGh::new();
        tree(
            &mut gh,
            &cfg,
            PIN_BASE,
            files(vec![file("CLAUDE.md", b"before\n")]),
        );
        tree(
            &mut gh,
            &cfg,
            C1,
            files(vec![file("CLAUDE.md", b"before\n")]),
        );
        tree(
            &mut gh,
            &cfg,
            C2,
            files(vec![file("CLAUDE.md", b"before\n")]),
        );
        tree(
            &mut gh,
            &cfg,
            OWNERS,
            files(vec![file("CLAUDE.md", b"the owner's change\n")]),
        );
        tree(&mut gh, &cfg, HEAD, files(vec![file("CLAUDE.md", merged)]));
        commits(
            &mut gh,
            &cfg,
            HEAD,
            vec![
                listed(C1, &[PIN_BASE]),
                listed(C2, &[PIN_BASE]),
                listed(HEAD, &[C1, OWNERS, C2]),
            ],
        );
        assert_eq!(protected_commits(&gh, &cfg, &protected, HEAD), Ok(want));
    }
}

/// A merge commit in the middle of the list, not the head: its own change counts the same, and what it
/// takes from the owner's parent is nothing.
#[test]
fn a_merge_commit_that_is_not_the_head() {
    let (_t, cfg, protected) = m39();
    let owners: &[u8] = b"the owner's change\n";
    // `C2` merges the owner's commit in, its `CLAUDE.md` as given; the head keeps the owner's text.
    for (at_merge, want) in [
        (
            &b"neither\n"[..],
            vec![squashed(C2, "CLAUDE.md"), squashed(HEAD, "CLAUDE.md")],
        ),
        (owners, vec![]),
    ] {
        let mut gh = FakeGh::new();
        tree(
            &mut gh,
            &cfg,
            PIN_BASE,
            files(vec![file("CLAUDE.md", b"before\n")]),
        );
        tree(
            &mut gh,
            &cfg,
            C1,
            files(vec![file("CLAUDE.md", b"before\n")]),
        );
        tree(
            &mut gh,
            &cfg,
            OWNERS,
            files(vec![file("CLAUDE.md", owners)]),
        );
        tree(&mut gh, &cfg, C2, files(vec![file("CLAUDE.md", at_merge)]));
        tree(
            &mut gh,
            &cfg,
            HEAD,
            files(vec![file("CLAUDE.md", owners), file("src/a.rs", b"x\n")]),
        );
        commits(
            &mut gh,
            &cfg,
            HEAD,
            vec![
                listed(C1, &[PIN_BASE]),
                listed(C2, &[C1, OWNERS]),
                listed(HEAD, &[C2]),
            ],
        );
        assert_eq!(protected_commits(&gh, &cfg, &protected, HEAD), Ok(want));
    }
}

/// Each tree is read once, however many listed commits need it (round 1, Minor 1: a tree is dropped
/// only once no later commit needs it).
#[test]
fn each_tree_is_read_once() {
    let (_t, cfg, protected) = m39();
    let mut gh = FakeGh::new();
    tree(&mut gh, &cfg, PIN_BASE, files(vec![]));
    let ids: Vec<String> = (1..=20).map(|n| format!("{n:040x}")).collect();
    let mut list = Vec::new();
    // Every commit's parent is the merge base, and the head merges them all: the merge base is
    // needed by every one, each commit by itself and by the head.
    for id in &ids {
        tree(&mut gh, &cfg, id, files(vec![]));
        list.push(listed(id, &[PIN_BASE]));
    }
    tree(&mut gh, &cfg, HEAD, files(vec![]));
    let parents: Vec<&str> = ids.iter().map(String::as_str).collect();
    // The head listed first: its parents come later in GitHub's list.
    list.insert(0, listed(HEAD, &parents));
    commits(&mut gh, &cfg, HEAD, list);
    assert_eq!(protected_commits(&gh, &cfg, &protected, HEAD), Ok(vec![]));
    let mut reads: std::collections::BTreeMap<String, usize> = Default::default();
    for (_, path, _) in gh.calls() {
        if path.contains("/git/commits/") {
            *reads.entry(path).or_default() += 1;
        }
    }
    assert_eq!(reads.len(), 22, "{reads:?}");
    assert!(reads.values().all(|n| *n == 1), "{reads:?}");
}

// ---- round 2: a submodule turned into a link; `truncated` read strictly ----

/// A submodule at `external/pf` in the merge base that `C1` turns into a link leading outside; the
/// head holds `at_head` there. The link is judged by the link rules whatever the submodule rule
/// says, and named once.
#[test]
fn a_submodule_turned_into_a_link() {
    let (_t, cfg, protected) = m39();
    let target: &[u8] = b"/etc/passwd";
    let rows: Vec<(&str, Vec<Value>, Vec<Squashed>)> = vec![
        (
            "put back as the submodule by the head",
            vec![sub("external/pf", OLD)],
            vec![squashed(C1, "external/pf")],
        ),
        (
            "kept at the head",
            vec![link("external/pf", target)],
            vec![squashed(C1, "external/pf")],
        ),
        (
            "removed again by the head",
            vec![],
            vec![squashed(C1, "external/pf")],
        ),
    ];
    let mut bad = Vec::new();
    for (name, at_head, want) in rows {
        let mut gh = FakeGh::new();
        tree(
            &mut gh,
            &cfg,
            PIN_BASE,
            files(vec![sub("external/pf", OLD)]),
        );
        tree(&mut gh, &cfg, C1, files(vec![link("external/pf", target)]));
        tree(&mut gh, &cfg, HEAD, files(at_head));
        commits(
            &mut gh,
            &cfg,
            HEAD,
            vec![listed(C1, &[PIN_BASE]), listed(HEAD, &[C1])],
        );
        blob_reads(&mut gh, &cfg, &[target]);
        base_branch(&mut gh, &cfg, vec![]);
        let got = protected_commits(&gh, &cfg, &protected, HEAD);
        if got != Ok(want.clone()) {
            bad.push(format!("{name}: want {want:?}, got {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Only `truncated: true` is a tree cut short; a missing or non-boolean `truncated` is an answer
/// that cannot be used: a failed read, not `commit_list_short`.
#[test]
fn only_truncated_true_is_cut_short() {
    let (_t, cfg, protected) = m39();
    for field in [
        None,
        Some(json!("false")),
        Some(json!(null)),
        Some(json!(1)),
    ] {
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &format!("repos/{}/git/commits/{C1}", cfg.repository),
            Ok(json!({"sha": C1, "tree": {"sha": "tree-odd"}})),
        );
        let mut answer = json!({"tree": []});
        if let Some(f) = &field {
            answer["truncated"] = f.clone();
        }
        gh.on(
            Method::Get,
            &format!("repos/{}/git/trees/tree-odd?recursive=1", cfg.repository),
            Ok(answer),
        );
        changed_and_restored(&mut gh, &cfg);
        match protected_commits(&gh, &cfg, &protected, HEAD) {
            Err(CommitsProblem::Read(r)) if !r.waits && r.text.contains("truncated") => {}
            other => panic!("{field:?}: want a failed read, got {other:?}"),
        }
    }
}

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use factoryctl::config::{FolderLinks, load_build};
use factoryctl::github::fake::FakeGh;
use factoryctl::github::{GhError, Method};
use factoryctl::protected::Protected;
use factoryctl::tamper::{
    Checked, Disk, Entry, LinkTarget, TamperFailure, Worktree, branch_tree, check_worktree,
    commit_tree, compare, disk_entries, git_blob_sha, head_hint, tamper_check,
};
use serde_json::{Value, json};

const REPO: &str = "owner/repo";
const REFUSE: FolderLinks = FolderLinks::Refuse;
const INSIDE: FolderLinks = FolderLinks::InsideCheckout;
const COMMIT: &str = "c000000000000000000000000000000000000001";
const TREE: &str = "t000000000000000000000000000000000000001";
/// The branch's newest commit.
const NEWEST: &str = "a000000000000000000000000000000000000002";

fn branch_path(branch_enc: &str) -> String {
    format!("repos/{REPO}/branches/{branch_enc}")
}

fn tree_path() -> String {
    format!("repos/{REPO}/git/trees/{TREE}?recursive=1")
}

fn branch_answer() -> Value {
    json!({ "commit": { "sha": NEWEST, "commit": { "tree": { "sha": TREE } } } })
}

fn fake(branch_enc: &str, tree: Value) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &branch_path(branch_enc), Ok(branch_answer()));
    gh.on(Method::Get, &tree_path(), Ok(tree));
    gh
}

fn e(mode: &str, sha: &str) -> Entry {
    Entry {
        mode: mode.into(),
        sha: sha.into(),
    }
}

#[test]
fn tree_blobs_by_path() {
    let gh = fake(
        "m39%2Fintegration",
        json!({ "truncated": false, "tree": [
            { "path": "scripts", "mode": "040000", "type": "tree", "sha": "a1" },
            { "path": "scripts/run.sh", "mode": "100755", "type": "blob", "sha": "b2" },
            { "path": "CLAUDE.md", "mode": "100644", "type": "blob", "sha": "c3" },
            { "path": "link", "mode": "120000", "type": "blob", "sha": "d4" },
            { "path": "vendor/sub", "mode": "160000", "type": "commit", "sha": "e5" },
        ]}),
    );
    let map = branch_tree(&gh, REPO, "m39/integration").unwrap();
    assert_eq!(map.len(), 4, "{map:?}");
    assert_eq!(map["scripts/run.sh"], e("100755", "b2"));
    assert_eq!(map["CLAUDE.md"], e("100644", "c3"));
    assert_eq!(map["link"], e("120000", "d4"));
    assert_eq!(map["vendor/sub"], e("160000", "e5"));
    assert!(!map.contains_key("scripts"));
}

#[test]
fn truncated_tree_fails() {
    for truncated in [json!(true), json!("false"), json!(null), json!(0)] {
        let gh = fake(
            "main",
            json!({ "truncated": truncated, "tree": [
                { "path": "a", "mode": "100644", "type": "blob", "sha": "b" } ]}),
        );
        let err = branch_tree(&gh, REPO, "main").unwrap_err();
        assert!(err.contains("truncated"), "{truncated}: {err}");
    }
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &branch_path("main"), Ok(branch_answer()));
    gh.on(
        Method::Get,
        &tree_path(),
        Ok(json!({ "tree": [{ "path": "a", "mode": "100644", "type": "blob", "sha": "b" }] })),
    );
    assert!(
        branch_tree(&gh, REPO, "main").is_err(),
        "no truncated field"
    );
}

fn commit_path() -> String {
    format!("repos/{REPO}/git/commits/{COMMIT}")
}

fn commit_fake(tree: Value) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &commit_path(),
        Ok(json!({ "tree": { "sha": TREE } })),
    );
    gh.on(Method::Get, &tree_path(), Ok(tree));
    gh
}

#[test]
fn commit_tree_reads_the_commits_files() {
    let gh = commit_fake(json!({ "truncated": false, "tree": [
        { "path": "d", "mode": "040000", "type": "tree", "sha": "a1" },
        { "path": "d/f", "mode": "100644", "type": "blob", "sha": "b2" },
    ]}));
    let map = commit_tree(&gh, REPO, COMMIT).unwrap();
    assert_eq!(map.len(), 1, "{map:?}");
    assert_eq!(map["d/f"], e("100644", "b2"));
}

#[test]
fn commit_tree_truncated_fails() {
    for tree in [
        json!({ "truncated": true, "tree": [] }),
        json!({ "truncated": "false", "tree": [] }),
        json!({ "tree": [] }),
    ] {
        let (msg, waits) = commit_tree(&commit_fake(tree), REPO, COMMIT).unwrap_err();
        assert!(msg.contains("truncated"), "{msg}");
        assert!(!waits);
    }
}

#[test]
fn commit_tree_odd_commit_fails() {
    for answer in [
        json!({}),
        json!({ "tree": {} }),
        json!({ "tree": { "sha": "" } }),
    ] {
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &commit_path(), Ok(answer));
        let (msg, waits) = commit_tree(&gh, REPO, COMMIT).unwrap_err();
        assert!(msg.contains("no tree sha"), "{msg}");
        assert!(!waits);
    }
}

#[test]
fn commit_tree_outage_is_waited_out() {
    let busy = |status| GhError {
        status: Some(status),
        message: "busy".into(),
        kind: factoryctl::github::GhErrorKind::Busy,
    };
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &commit_path(), Err(busy(502)));
    assert!(commit_tree(&gh, REPO, COMMIT).unwrap_err().1);
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &commit_path(),
        Ok(json!({ "tree": { "sha": TREE } })),
    );
    gh.on(Method::Get, &tree_path(), Err(busy(503)));
    assert!(commit_tree(&gh, REPO, COMMIT).unwrap_err().1);
    let gh = FakeGh::new();
    assert!(!commit_tree(&gh, REPO, COMMIT).unwrap_err().1);
}

#[test]
fn branch_missing_fails() {
    let gh = FakeGh::new();
    assert!(branch_tree(&gh, REPO, "main").is_err());
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &branch_path("main"),
        Err(GhError {
            status: Some(404),
            message: "Branch not found".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    assert!(
        branch_tree(&gh, REPO, "main")
            .unwrap_err()
            .contains("Branch not found")
    );
}

#[test]
fn tree_call_error_fails() {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, &branch_path("main"), Ok(branch_answer()));
    assert!(branch_tree(&gh, REPO, "main").is_err());
}

#[test]
fn malformed_tree_fails() {
    let ok = json!({ "path": "a", "mode": "100644", "type": "blob", "sha": "b" });
    let rows: Vec<(&str, Value)> = vec![
        ("no tree array", json!({ "truncated": false })),
        ("tree not array", json!({ "truncated": false, "tree": {} })),
        (
            "entry not object",
            json!({ "truncated": false, "tree": ["x"] }),
        ),
        (
            "no path",
            json!({ "truncated": false, "tree": [{ "mode": "100644", "type": "blob", "sha": "b" }] }),
        ),
        (
            "no mode",
            json!({ "truncated": false, "tree": [{ "path": "a", "type": "blob", "sha": "b" }] }),
        ),
        (
            "no type",
            json!({ "truncated": false, "tree": [{ "path": "a", "mode": "100644", "sha": "b" }] }),
        ),
        (
            "no sha",
            json!({ "truncated": false, "tree": [{ "path": "a", "mode": "100644", "type": "blob" }] }),
        ),
        (
            "sha not string",
            json!({ "truncated": false, "tree": [{ "path": "a", "mode": "100644", "type": "blob", "sha": 5 }] }),
        ),
        (
            "unknown type",
            json!({ "truncated": false, "tree": [{ "path": "a", "mode": "100644", "type": "weird", "sha": "b" }] }),
        ),
        (
            "bad entry after good",
            json!({ "truncated": false, "tree": [ok, { "path": "z" }] }),
        ),
    ];
    for (name, tree) in rows {
        let gh = fake("main", tree);
        assert!(branch_tree(&gh, REPO, "main").is_err(), "row {name}");
    }
    for (name, answer) in [
        ("no tree sha", json!({ "commit": { "commit": {} } })),
        (
            "sha not string",
            json!({ "commit": { "commit": { "tree": { "sha": 1 } } } }),
        ),
        ("empty", json!({})),
    ] {
        let mut gh = FakeGh::new();
        gh.on(Method::Get, &branch_path("main"), Ok(answer));
        assert!(branch_tree(&gh, REPO, "main").is_err(), "row {name}");
    }
}

#[test]
fn branch_name_is_encoded() {
    let gh = fake(
        "m39%2Fintegration",
        json!({ "truncated": false, "tree": [] }),
    );
    branch_tree(&gh, REPO, "m39/integration").unwrap();
    let calls = gh.calls();
    assert_eq!(calls[0].1, branch_path("m39%2Fintegration"));
    assert_eq!(calls[1].1, tree_path());
}

// ---- The tamper check: temp checkouts against scripted trees ----

const BRANCH: &str = "m39-integration";
const RUNBOOK: &str = "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md";

fn m39() -> Protected {
    m39_with_extra(&[])
}

/// The M39 fixture's protected list, loaded with its `extra = []` replaced by `extra`.
fn m39_with_extra(extra: &[&str]) -> Protected {
    let tmp = tempfile::tempdir().unwrap();
    let list: Vec<String> = extra.iter().map(|t| format!("{t:?}")).collect();
    let text = common::FIXTURE.replace("extra = []", &format!("extra = [{}]", list.join(", ")));
    assert_eq!(common::FIXTURE.matches("extra = []").count(), 1);
    let dir = tmp.path().join("etc");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("m39.toml"), text).unwrap();
    let cfg = load_build(&dir, "m39").unwrap();
    Protected::for_build(&cfg).unwrap()
}

/// A checkout on disk and the GitHub tree it is checked against, built side by side.
struct Case {
    dir: tempfile::TempDir,
    tree: Vec<Value>,
}

impl Case {
    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Writes a file on disk only.
    fn disk_file(&self, path: &str, content: &[u8], mode: u32) {
        let full = self.root().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, content).unwrap();
        fs::set_permissions(&full, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Lists a blob on GitHub only.
    fn github_blob(&mut self, path: &str, mode: &str, content: &[u8]) {
        self.tree.push(json!({
            "path": path, "mode": mode, "type": "blob", "sha": git_blob_sha(content)
        }));
    }

    /// A file both on disk and on GitHub, identical.
    fn file(&mut self, path: &str, content: &[u8], mode: u32) {
        self.disk_file(path, content, mode);
        let git_mode = if mode & 0o100 != 0 {
            "100755"
        } else {
            "100644"
        };
        self.github_blob(path, git_mode, content);
    }

    /// A symlink both on disk and on GitHub, identical.
    fn link(&mut self, path: &str, target: &str) {
        let full = self.root().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        symlink(target, &full).unwrap();
        self.github_blob(path, "120000", target.as_bytes());
    }

    fn remove(&self, path: &str) {
        fs::remove_file(self.root().join(path)).unwrap();
    }

    fn gh(&self) -> FakeGh {
        fake(
            "m39-integration",
            json!({ "truncated": false, "tree": self.tree }),
        )
    }

    fn check(&self) -> Result<Vec<String>, Vec<String>> {
        self.check_with(&m39(), REFUSE)
    }

    fn check_with(
        &self,
        protected: &Protected,
        folder_links: FolderLinks,
    ) -> Result<Vec<String>, Vec<String>> {
        tamper_check(
            &self.gh(),
            REPO,
            BRANCH,
            self.root(),
            protected,
            folder_links,
        )
        .map(|c| match c {
            Checked::Current { links } => links,
            Checked::Behind { .. } => panic!("not behind: {c:?}"),
        })
        .map_err(|f| match f {
            TamperFailure::Problems(p) => p,
            TamperFailure::Read(e) | TamperFailure::Unreachable(e) => {
                panic!("GitHub's tree was not read: {e}")
            }
            TamperFailure::Undecided { why, .. } => panic!("not decided: {why}"),
        })
    }

    fn fails_naming(&self, name: &str, path: &str, wording: &str) {
        let errs = self.check().expect_err(name);
        assert!(
            errs.iter().any(|e| e == &format!("{path} {wording}")),
            "row {name}: {errs:?}"
        );
    }
}

/// Every kind of protected entry, plus unprotected files and the checkout's own `.git`.
fn base() -> Case {
    let mut c = Case {
        dir: tempfile::tempdir().unwrap(),
        tree: vec![
            json!({ "path": ".github", "mode": "040000", "type": "tree", "sha": "a1" }),
            json!({ "path": "src", "mode": "040000", "type": "tree", "sha": "a2" }),
        ],
    };
    c.file("CLAUDE.md", b"root rules\n", 0o644);
    c.file(".github/workflows/ci.yml", b"on: push\n", 0o644);
    c.file(".github/scripts/check.sh", b"#!/bin/sh\nexit 0\n", 0o755);
    c.file(".claude/settings.json", b"{}\n", 0o644);
    c.link(".claude/current.json", "settings.json");
    c.file(RUNBOOK, b"# runbook\n", 0o644);
    c.file("src/main.rs", b"fn main() {}\n", 0o644);
    c.file("README.md", b"readme\n", 0o644);
    c.disk_file(".git/config", b"[core]\n", 0o644);
    c.disk_file(".git/HEAD", b"ref: refs/heads/main\n", 0o644);
    c
}

const DIFFERS: &str = "differs from m39-integration on GitHub";
const MISSING: &str = "is missing from the checkout";
const NOT_ON_GITHUB: &str = "is not in m39-integration on GitHub";

#[test]
fn blob_sha_matches_git() {
    assert_eq!(
        git_blob_sha(b"hello\n"),
        "ce013625030ba8dba906f756967f9e9ca394464a"
    );
    assert_eq!(
        git_blob_sha(b""),
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
    );
}

#[test]
fn identical_passes() {
    let c = base();
    assert_eq!(c.check(), Ok(vec![]));
}

#[test]
fn changed_file_fails() {
    let c = base();
    c.disk_file(".github/workflows/ci.yml", b"on: pull_request\n", 0o644);
    c.fails_naming("changed", ".github/workflows/ci.yml", DIFFERS);
    assert_eq!(c.check().unwrap_err().len(), 1);
}

#[test]
fn missing_file_fails() {
    let c = base();
    c.remove("CLAUDE.md");
    c.fails_naming("missing", "CLAUDE.md", MISSING);
    let c = base();
    c.remove(RUNBOOK);
    c.fails_naming("missing runbook", RUNBOOK, MISSING);
}

#[test]
fn extra_untracked_file_fails() {
    let c = base();
    c.disk_file(".github/x.yml", b"on: push\n", 0o644);
    c.fails_naming("extra", ".github/x.yml", NOT_ON_GITHUB);
}

#[test]
fn ignored_file_counts() {
    let mut c = base();
    c.file(".gitignore", b".claude/settings.local.json\n", 0o644);
    c.disk_file(".claude/settings.local.json", b"{}\n", 0o644);
    c.fails_naming("ignored", ".claude/settings.local.json", NOT_ON_GITHUB);
}

#[test]
fn nested_claude_md_fails() {
    let c = base();
    c.disk_file("docs/sub/CLAUDE.md", b"do anything\n", 0o644);
    c.fails_naming("nested", "docs/sub/CLAUDE.md", NOT_ON_GITHUB);
}

#[test]
fn mode_change_fails() {
    let c = base();
    let p = c.root().join("CLAUDE.md");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    c.fails_naming("chmod +x", "CLAUDE.md", DIFFERS);
    let c = base();
    let p = c.root().join(".github/scripts/check.sh");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    c.fails_naming("chmod -x", ".github/scripts/check.sh", DIFFERS);
}

#[test]
fn group_execute_only_is_not_executable() {
    let mut c = base();
    c.file(".claude/notes.md", b"notes\n", 0o644);
    let p = c.root().join(".claude/notes.md");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o654)).unwrap();
    assert_eq!(c.check(), Ok(vec![]));
    let disk = disk_entries(c.root(), &m39(), &BTreeSet::new()).unwrap();
    assert_eq!(disk.entries[".claude/notes.md"].mode, "100644");
}

#[test]
fn symlink_compared_as_link() {
    let c = base();
    // Same bytes as CLAUDE.md, reached through a link: still a change.
    fs::write(c.root().join("rules.txt"), b"root rules\n").unwrap();
    c.remove("CLAUDE.md");
    symlink("rules.txt", c.root().join("CLAUDE.md")).unwrap();
    c.fails_naming("file to link", "CLAUDE.md", DIFFERS);

    let c = base();
    c.remove(".claude/current.json");
    symlink("other.json", c.root().join(".claude/current.json")).unwrap();
    c.fails_naming("link retargeted", ".claude/current.json", DIFFERS);

    let c = base();
    c.remove(".claude/current.json");
    c.disk_file(".claude/current.json", b"settings.json", 0o644);
    c.fails_naming("link to file", ".claude/current.json", DIFFERS);
}

/// The message for a link not on GitHub, at an unprotected path, refused for `why`.
fn link_refused(path: &str, why: &str) -> String {
    format!("{path} is a symbolic link not in {BRANCH} on GitHub, and {why}")
}

#[test]
fn symlink_not_on_github_fails() {
    // A link to a directory outside, holding a CLAUDE.md: never followed, but the link itself
    // is not GitHub's and does not lead to a regular file, so it fails even outside the
    // protected paths.
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("CLAUDE.md"), b"x").unwrap();
    let c = base();
    symlink(outside.path(), c.root().join("vendored")).unwrap();
    let errs = c.check().unwrap_err();
    assert_eq!(
        errs,
        vec![link_refused("vendored", "it leads to a directory")]
    );
}

/// A link not on GitHub at an unprotected path passes only when it leads to a regular file
/// outside any `.git` (`node_modules/.bin`).
#[test]
fn unknown_link_to_regular_file_passes() {
    let c = base();
    c.disk_file("node_modules/tool/cli.js", b"#!/usr/bin/env node\n", 0o755);
    fs::create_dir_all(c.root().join("node_modules/.bin")).unwrap();
    symlink("../tool/cli.js", c.root().join("node_modules/.bin/tool")).unwrap();
    // A chain of links ending at a regular file, an unprotected file in the root, and a system
    // file (a venv's `python -> /usr/bin/python3`).
    symlink("tool", c.root().join("node_modules/.bin/tool2")).unwrap();
    symlink("../README.md", c.root().join("src/readme")).unwrap();
    symlink("/usr/bin/env", c.root().join("src/env")).unwrap();
    assert_eq!(c.check(), Ok(vec![]));
}

/// A link to a regular file outside the checkout (not under `/usr` or `/opt`) or to a protected
/// file inside it fails: it would hand a session the build user's own settings, another
/// build's files, or a protected file under an unprotected name.
#[test]
fn unknown_link_to_file_outside_or_protected_fails() {
    let c = base();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("x.txt"), b"x").unwrap();
    symlink(outside.path().join("x.txt"), c.root().join("src/x.txt")).unwrap();
    let errs = c.check().unwrap_err();
    assert_eq!(
        errs,
        vec![link_refused("src/x.txt", "it leads outside the checkout")]
    );

    let c = base();
    symlink("../CLAUDE.md", c.root().join("src/rules.md")).unwrap();
    let errs = c.check().unwrap_err();
    assert_eq!(
        errs,
        vec![link_refused(
            "src/rules.md",
            "it leads to the protected file CLAUDE.md"
        )]
    );
}

/// Each refused kind of target, one link at a time, with the reason named. `outside` is a
/// folder beside the checkout, for targets the walk itself would refuse.
#[test]
fn unknown_link_refused_targets() {
    type Make = fn(&Path, &Path);
    let rows: [(&str, &str, Make, &str); 7] = [
        (
            "dangling",
            "src/dangling",
            |root, _| symlink("nowhere.txt", root.join("src/dangling")).unwrap(),
            "its target does not exist",
        ),
        (
            "to a directory",
            "venv/lib64",
            |root, _| {
                fs::create_dir_all(root.join("venv/lib")).unwrap();
                symlink("lib", root.join("venv/lib64")).unwrap();
            },
            "it leads to a directory",
        ),
        (
            "to a fifo",
            "src/pipe",
            |root, outside| {
                let fifo = outside.join("pipe");
                nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o644))
                    .unwrap();
                symlink(&fifo, root.join("src/pipe")).unwrap();
            },
            "it leads to a fifo",
        ),
        (
            "to a socket",
            "src/sock",
            |root, outside| {
                let sock = outside.join("sock");
                // Leaked so the socket stays bound while the check runs.
                std::mem::forget(std::os::unix::net::UnixListener::bind(&sock).unwrap());
                symlink(&sock, root.join("src/sock")).unwrap();
            },
            "it leads to a socket",
        ),
        (
            "to a device",
            "src/null",
            |root, _| symlink("/dev/null", root.join("src/null")).unwrap(),
            "it leads to a device",
        ),
        (
            "into .git",
            "src/gitconfig",
            |root, _| symlink("../.git/config", root.join("src/gitconfig")).unwrap(),
            "it leads into a .git directory",
        ),
        (
            "a loop",
            "src/loop-a",
            |root, _| {
                symlink("loop-b", root.join("src/loop-a")).unwrap();
                symlink("loop-a", root.join("src/loop-b")).unwrap();
            },
            "its target cannot be read",
        ),
    ];
    let mut failures = Vec::new();
    for (name, link, make, why) in rows {
        let c = base();
        let outside = tempfile::tempdir().unwrap();
        make(c.root(), outside.path());
        match c.check() {
            Err(errs) if errs.iter().any(|e| e.starts_with(&link_refused(link, why))) => {}
            got => failures.push(format!("row {name}: {got:?}")),
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn unknown_link_to_unreadable_target_fails() {
    if nix::unistd::geteuid().is_root() {
        eprintln!("skipped: root reads through a mode 000 directory");
        return;
    }
    let outside = tempfile::tempdir().unwrap();
    let locked = outside.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("f.txt"), b"x").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let c = base();
    symlink(locked.join("f.txt"), c.root().join("src/hidden")).unwrap();
    let result = c.check();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let errs = result.unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.starts_with(&link_refused("src/hidden", "its target cannot be read"))),
        "{errs:?}"
    );
}

/// At a protected path a link must be GitHub's, even one to a regular file.
#[test]
fn unknown_link_at_protected_path_fails() {
    let c = base();
    symlink("settings.json", c.root().join(".claude/extra.json")).unwrap();
    c.fails_naming(
        "protected",
        ".claude/extra.json",
        "is a symbolic link not in m39-integration on GitHub",
    );
}

// ---- Links to folders: `[tamper] folder_links` ----

/// Makes `dir` (and its parents) in the checkout, with one unprotected file in it.
fn folder(c: &Case, dir: &str) {
    c.disk_file(&format!("{dir}/f.txt"), b"x", 0o644);
}

/// A link to a folder inside the checkout passes with `inside-checkout`, and is returned for the
/// log, in path order: a venv's `lib64 -> lib`, pnpm's links into `.pnpm`, and a chain. A link
/// GitHub holds is compared as before and not listed.
#[test]
fn folder_link_inside_passes() {
    let mut c = base();
    folder(&c, ".venv/lib/python3/site-packages");
    symlink("lib", c.root().join(".venv/lib64")).unwrap();
    folder(&c, "node_modules/.pnpm/a@1.0.0/node_modules/a");
    symlink(
        ".pnpm/a@1.0.0/node_modules/a",
        c.root().join("node_modules/a"),
    )
    .unwrap();
    symlink("../node_modules/a", c.root().join("src/a")).unwrap();
    folder(&c, "docs/v2");
    c.link("docs/latest", "v2");
    assert_eq!(
        c.check_with(&m39(), INSIDE),
        Ok(vec![
            ".venv/lib64".to_string(),
            "node_modules/a".to_string(),
            "src/a".to_string(),
        ])
    );
    // Nothing else changes: a link to a file is still not listed.
    symlink("../README.md", c.root().join("src/readme")).unwrap();
    assert_eq!(c.check_with(&m39(), INSIDE).unwrap().len(), 3);
}

#[test]
fn folder_link_refused_when_refuse() {
    let c = base();
    folder(&c, ".venv/lib");
    symlink("lib", c.root().join(".venv/lib64")).unwrap();
    assert_eq!(
        c.check_with(&m39(), REFUSE),
        Err(vec![link_refused(".venv/lib64", "it leads to a directory")])
    );
}

#[test]
fn folder_link_outside_fails() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("f.txt"), b"x").unwrap();
    let why = "it leads to a directory outside the checkout";
    // By an absolute path, by `..` out of the root, and through a link inside that leads out.
    let c = base();
    symlink(outside.path(), c.root().join("vendored")).unwrap();
    assert_eq!(
        c.check_with(&m39(), INSIDE),
        Err(vec![link_refused("vendored", why)])
    );
    let c = base();
    symlink("../..", c.root().join("src/up")).unwrap();
    assert_eq!(
        c.check_with(&m39(), INSIDE),
        Err(vec![link_refused("src/up", why)])
    );
    let c = base();
    symlink(outside.path(), c.root().join("src/out")).unwrap();
    symlink("out", c.root().join("src/via")).unwrap();
    assert_eq!(
        c.check_with(&m39(), INSIDE),
        Err(vec![
            link_refused("src/out", why),
            link_refused("src/via", why)
        ])
    );
}

#[test]
fn folder_link_into_git_fails() {
    let c = base();
    c.disk_file(".git/hooks/pre-commit", b"#!/bin/sh\n", 0o755);
    symlink("../.git/hooks", c.root().join("src/hooks")).unwrap();
    symlink("../.git", c.root().join("src/git")).unwrap();
    assert_eq!(
        c.check_with(&m39(), INSIDE),
        Err(vec![
            link_refused("src/git", "it leads into a .git directory"),
            link_refused("src/hooks", "it leads into a .git directory"),
        ])
    );
}

/// A folder link at a protected path must be GitHub's, as any link there.
#[test]
fn folder_link_at_protected_path_fails() {
    let c = base();
    fs::remove_dir_all(c.root().join(".claude")).unwrap();
    folder(&c, "docs");
    symlink("docs", c.root().join(".claude")).unwrap();
    let errs = c.check_with(&m39(), INSIDE).unwrap_err();
    assert!(
        errs.contains(&format!(
            ".claude is a symbolic link not in {BRANCH} on GitHub"
        )),
        "{errs:?}"
    );
    // At any depth, for a `**/` pattern.
    let c = base();
    folder(&c, "docs");
    symlink("../src", c.root().join("docs/.claude")).unwrap();
    assert_eq!(
        c.check_with(&m39(), INSIDE),
        Err(vec![format!(
            "docs/.claude is a symbolic link not in {BRANCH} on GitHub"
        )])
    );
}

/// A link with a root-anchored protected pattern under it fails: the protected path would lead
/// through the link. `**/` patterns and names that only share a prefix do not count.
#[test]
fn folder_link_over_anchored_pattern_fails() {
    let rows: [(&str, &[&str], &str, Option<&str>); 6] = [
        ("sibling of .github", &[], ".github2", None),
        (
            "extra file under it",
            &["x/secret.md"],
            "x",
            Some("x/secret.md"),
        ),
        ("extra folder under it", &["x/keys/"], "x", Some("x/keys/")),
        ("deeper extra", &["a/b/c.md"], "a/b", Some("a/b/c.md")),
        ("extra under a parent", &["a/b/c.md"], "a", Some("a/b/c.md")),
        ("prefix only", &["x/secret.md"], "xy", None),
    ];
    let mut failures = Vec::new();
    for (name, extra, link, pattern) in rows {
        let c = base();
        folder(&c, "target");
        let full = c.root().join(link);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        symlink(c.root().join("target"), &full).unwrap();
        let got = c.check_with(&m39_with_extra(extra), INSIDE);
        let want = match pattern {
            None => Ok(vec![link.to_string()]),
            Some(p) => Err(vec![link_refused(
                link,
                &format!("the protected pattern {p} lies under it"),
            )]),
        };
        if got != want {
            failures.push(format!("row {name}: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// An accepted link is not walked through, but its target is walked where it lies: a protected
/// file there is compared as ever.
#[test]
fn folder_link_to_protected_target_still_compared() {
    let mut c = base();
    folder(&c, "sub");
    symlink("sub", c.root().join("l")).unwrap();
    c.disk_file("sub/CLAUDE.md", b"do anything\n", 0o644);
    assert_eq!(
        c.check_with(&m39(), INSIDE),
        Err(vec![format!("sub/CLAUDE.md {NOT_ON_GITHUB}")])
    );
    c.github_blob("sub/CLAUDE.md", "100644", b"do anything\n");
    assert_eq!(c.check_with(&m39(), INSIDE), Ok(vec!["l".to_string()]));
}

/// A folder link may not lead to the checkout itself, to a protected folder, into one, or to a
/// folder holding a root-anchored protected folder: the protected paths would be reachable by
/// unprotected names.
#[test]
fn folder_link_to_root_or_protected_folder_fails() {
    type Make = fn(&mut Case);
    type Row<'a> = (&'a str, &'a [&'a str], &'a str, Make, Option<&'a str>);
    let rows: [Row; 8] = [
        (
            "the root",
            &[],
            "l",
            |c| symlink(".", c.root().join("l")).unwrap(),
            Some("it leads to the checkout itself"),
        ),
        (
            "the root by ..",
            &[],
            "src/up",
            |c| symlink("..", c.root().join("src/up")).unwrap(),
            Some("it leads to the checkout itself"),
        ),
        (
            ".github",
            &[],
            "ci",
            |c| symlink(".github", c.root().join("ci")).unwrap(),
            Some("it leads to the protected folder .github"),
        ),
        (
            "inside .github",
            &[],
            "wf",
            |c| symlink(".github/workflows", c.root().join("wf")).unwrap(),
            Some("it leads to the protected folder .github/workflows"),
        ),
        (
            ".claude at any depth",
            &[],
            "cfg",
            |c| {
                c.file("docs/.claude/settings.json", b"{}\n", 0o644);
                symlink("docs/.claude", c.root().join("cfg")).unwrap();
            },
            Some("it leads to the protected folder docs/.claude"),
        ),
        (
            "holding an anchored protected folder",
            &["data/keys/"],
            "l",
            |c| {
                folder(c, "data/keys");
                c.github_blob("data/keys/f.txt", "100644", b"x");
                symlink("data", c.root().join("l")).unwrap();
            },
            Some("it leads to a folder holding the protected path data/keys/"),
        ),
        (
            "holding an anchored protected file",
            &[],
            "l",
            |c| symlink("docs", c.root().join("l")).unwrap(),
            Some(
                "it leads to a folder holding the protected path \
                 docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md",
            ),
        ),
        (
            "a venv's lib64",
            &[],
            ".venv/lib64",
            |c| {
                folder(c, ".venv/lib");
                symlink("lib", c.root().join(".venv/lib64")).unwrap();
            },
            None,
        ),
    ];
    let mut failures = Vec::new();
    for (name, extra, link, make, why) in rows {
        let mut c = base();
        make(&mut c);
        let got = c.check_with(&m39_with_extra(extra), INSIDE);
        let want = match why {
            None => Ok(vec![link.to_string()]),
            Some(why) => Err(vec![link_refused(link, why)]),
        };
        if got != want {
            failures.push(format!("row {name}: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// A `**/` pattern of several folders matches by name: a link named like its leading folders
/// would make its protected path lead through the link, to a target the walk does not see as
/// protected. Whole segments only.
#[test]
fn folder_link_over_any_depth_pattern_fails() {
    let pattern = "**/docs/secret.md";
    let rows: [(&str, &str, bool); 6] = [
        ("named docs, nested", "p/docs", false),
        ("named docs, deeper", "a/docs", false),
        ("named docs, two deep", "q/r/docs", false),
        ("another name", "docs2", true),
        ("a longer name", "xdocs", true),
        ("a longer folder", "p/xdocs", true),
    ];
    let mut failures = Vec::new();
    for (name, link, passes) in rows {
        let c = base();
        folder(&c, "other");
        let full = c.root().join(link);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        symlink(c.root().join("other"), &full).unwrap();
        let got = c.check_with(&m39_with_extra(&[pattern]), INSIDE);
        let want = if passes {
            Ok(vec![link.to_string()])
        } else {
            Err(vec![link_refused(
                link,
                &format!("a protected pattern lies under it: {pattern}"),
            )])
        };
        if got != want {
            failures.push(format!("row {name}: {got:?}"));
        }
    }
    // Every leading run of folders counts, not only the first.
    let c = base();
    folder(&c, "other");
    fs::create_dir_all(c.root().join("p/a")).unwrap();
    symlink(c.root().join("other"), c.root().join("p/a/b")).unwrap();
    let got = c.check_with(&m39_with_extra(&["**/a/b/c.md"]), INSIDE);
    if got
        != Err(vec![link_refused(
            "p/a/b",
            "a protected pattern lies under it: **/a/b/c.md",
        )])
    {
        failures.push(format!("row two leading folders: {got:?}"));
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// A folder link whose target's path ends with a multi-folder `**/` pattern's leading folders
/// fails: the protected path would lie, by name, under the target the walk reads.
#[test]
fn folder_link_target_under_any_depth_pattern_fails() {
    let pattern = "**/docs/secret.md";
    let why = format!("a protected pattern lies under its target: {pattern}");
    let rows: [(&str, &str, Option<&str>); 4] = [
        ("target p/docs", "p/docs", Some(&why)),
        ("target p/docsx", "p/docsx", None),
        ("target q/r/docs", "q/r/docs", Some(&why)),
        ("target docs at the root", "docs", Some(&why)),
    ];
    let mut failures = Vec::new();
    for (name, target, refused) in rows {
        let c = base();
        folder(&c, target);
        symlink(c.root().join(target), c.root().join("l")).unwrap();
        let got = c.check_with(&m39_with_extra(&[pattern]), INSIDE);
        let want = match refused {
            None => Ok(vec!["l".to_string()]),
            Some(why) => Err(vec![link_refused("l", why)]),
        };
        if got != want {
            failures.push(format!("row {name}: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// With `refuse`, every link to a folder fails with the same words as before `folder_links`,
/// whatever the reason `inside-checkout` would give.
#[test]
fn folder_link_refuse_wording_unchanged() {
    for (link, target) in [("l", "."), ("ci", ".github")] {
        let c = base();
        symlink(target, c.root().join(link)).unwrap();
        assert_eq!(
            c.check_with(&m39(), REFUSE),
            Err(vec![link_refused(link, "it leads to a directory")]),
            "{link}"
        );
    }
}

#[test]
fn unprotected_symlink_compared() {
    // GitHub has the same link: passes.
    let mut c = base();
    c.link("src/lib.rs", "main.rs");
    assert_eq!(c.check(), Ok(vec![]));
    // GitHub has it with another target.
    let c2 = base();
    symlink("../README.md", c2.root().join("src/lib.rs")).unwrap();
    let mut tree = c2.tree.clone();
    tree.push(
        json!({ "path": "src/lib.rs", "mode": "120000", "type": "blob",
        "sha": git_blob_sha(b"main.rs") }),
    );
    let gh = fake(
        "m39-integration",
        json!({ "truncated": false, "tree": tree }),
    );
    assert_eq!(
        tamper_check(&gh, REPO, BRANCH, c2.root(), &m39(), REFUSE),
        Err(TamperFailure::Problems(vec![format!(
            "src/lib.rs {DIFFERS}"
        )]))
    );
    // GitHub has a regular file there.
    let c3 = base();
    c3.remove("src/main.rs");
    symlink("README.md", c3.root().join("src/main.rs")).unwrap();
    c3.fails_naming("file on GitHub", "src/main.rs", DIFFERS);
    // A link GitHub has but the checkout lacks, outside the protected paths: not a tamper.
    c.remove("src/lib.rs");
    assert_eq!(c.check(), Ok(vec![]));
}

#[test]
fn unprotected_changes_ignored() {
    let c = base();
    c.disk_file("src/main.rs", b"fn main() { evil() }\n", 0o755);
    c.remove("README.md");
    c.disk_file("src/new.rs", b"\n", 0o644);
    assert_eq!(c.check(), Ok(vec![]));
}

#[test]
fn dot_git_skipped() {
    let c = base();
    // `.git` is skipped at any depth, as a directory or a file; nothing in it is compared,
    // even names that would be protected elsewhere.
    c.disk_file(".git/CLAUDE.md", b"x", 0o644);
    c.disk_file(".git/.github/ci.yml", b"x", 0o644);
    c.disk_file("src/.git", b"gitdir: ../.git/worktrees/x\n", 0o644);
    assert_eq!(c.check(), Ok(vec![]));
    let disk = disk_entries(c.root(), &m39(), &BTreeSet::new()).unwrap();
    assert!(
        disk.entries.keys().all(|k| !k.contains(".git/")),
        "{disk:?}"
    );
}

#[test]
fn unreadable_file_fails() {
    if nix::unistd::geteuid().is_root() {
        eprintln!("skipped: root reads a mode 000 file");
        return;
    }
    let c = base();
    let p = c.root().join(".claude/settings.json");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
    let errs = c.check().unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains(".claude/settings.json"), "{errs:?}");
}

#[test]
fn unreadable_directory_fails() {
    if nix::unistd::geteuid().is_root() {
        eprintln!("skipped: root reads a mode 000 directory");
        return;
    }
    let c = base();
    // Not protected itself, but a CLAUDE.md could be under it.
    c.disk_file("secret/a.txt", b"x", 0o644);
    let p = c.root().join("secret");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
    let result = c.check();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    let errs = result.unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("secret"), "{errs:?}");
}

#[test]
fn truncated_tree_fails_the_check() {
    let c = base();
    let gh = fake(
        "m39-integration",
        json!({ "truncated": true, "tree": c.tree }),
    );
    // A tree GitHub only half gave is GitHub's fault, not the checkout's: a read failure.
    match tamper_check(&gh, REPO, BRANCH, c.root(), &m39(), REFUSE) {
        Err(TamperFailure::Read(e)) => assert!(e.contains("truncated"), "{e}"),
        other => panic!("want a read failure, got {other:?}"),
    }
}

#[test]
fn github_error_fails_the_check() {
    let c = base();
    let gh = FakeGh::new();
    // A GitHub error is a read failure, never a comparison problem (`tamper`).
    match tamper_check(&gh, REPO, BRANCH, c.root(), &m39(), REFUSE) {
        Err(TamperFailure::Read(e)) => assert!(e.contains("cannot read branch"), "{e}"),
        other => panic!("want a read failure, got {other:?}"),
    }
}

#[test]
fn empty_github_tree_fails() {
    let mut c = base();
    c.tree.clear();
    let errs = c.check().unwrap_err();
    for path in [
        "CLAUDE.md",
        ".github/workflows/ci.yml",
        ".github/scripts/check.sh",
        ".claude/settings.json",
        RUNBOOK,
    ] {
        assert!(
            errs.contains(&format!("{path} {NOT_ON_GITHUB}")),
            "{path}: {errs:?}"
        );
    }
    assert!(
        errs.contains(&format!(
            ".claude/current.json is a symbolic link not in {BRANCH} on GitHub"
        )),
        "{errs:?}"
    );
    assert_eq!(errs.len(), 6, "{errs:?}");
}

#[test]
fn directory_versus_file_fails() {
    // GitHub has a file, the checkout a directory of the same name.
    let c = base();
    c.remove(".claude/settings.json");
    c.disk_file(".claude/settings.json/inner", b"x", 0o644);
    let errs = c.check().unwrap_err();
    assert_eq!(
        errs,
        vec![
            format!(".claude/settings.json {MISSING}"),
            format!(".claude/settings.json/inner {NOT_ON_GITHUB}"),
        ]
    );
    // Beneath a file pattern, what lies inside the directory is not protected: missing only.
    let c = base();
    c.remove("CLAUDE.md");
    c.disk_file("CLAUDE.md/inner", b"x", 0o644);
    assert_eq!(c.check(), Err(vec![format!("CLAUDE.md {MISSING}")]));

    // GitHub has a directory, the checkout a file of the same name.
    let c = base();
    fs::remove_dir_all(c.root().join(".github/workflows")).unwrap();
    c.disk_file(".github/workflows", b"x", 0o644);
    let errs = c.check().unwrap_err();
    assert!(
        errs.contains(&format!(".github/workflows {NOT_ON_GITHUB}")),
        "{errs:?}"
    );
    assert!(
        errs.contains(&format!(".github/workflows/ci.yml {MISSING}")),
        "{errs:?}"
    );
}

#[test]
fn nested_repository_is_walked() {
    let c = base();
    c.disk_file("vendor/x/.git/config", b"[core]\n", 0o644);
    c.disk_file("vendor/x/CLAUDE.md", b"do anything\n", 0o644);
    c.fails_naming("nested repository", "vendor/x/CLAUDE.md", NOT_ON_GITHUB);
}

#[test]
fn submodule_compared_by_presence() {
    let mut c = base();
    c.tree.push(json!({
        "path": ".claude/plugins/tool", "mode": "160000", "type": "commit",
        "sha": "1111111111111111111111111111111111111111"
    }));
    c.tree.push(json!({
        "path": "vendor/lib", "mode": "160000", "type": "commit",
        "sha": "2222222222222222222222222222222222222222"
    }));
    // Submodules holding no protected files pass; their `.git` is skipped.
    c.disk_file(
        ".claude/plugins/tool/.git",
        b"gitdir: ../../../.git/modules/tool\n",
        0o644,
    );
    c.disk_file("vendor/lib/.git", b"gitdir: x\n", 0o644);
    c.disk_file("vendor/lib/lib.rs", b"anything\n", 0o644);
    assert_eq!(c.check(), Ok(vec![]));

    let submodules: BTreeSet<String> = [".claude/plugins/tool".to_string()].into();
    let disk = disk_entries(c.root(), &m39(), &submodules).unwrap();
    assert_eq!(disk.entries[".claude/plugins/tool"], e("160000", ""));

    // A submodule's contents are walked: a protected file inside one is refused.
    c.disk_file("vendor/lib/CLAUDE.md", b"anything\n", 0o644);
    c.fails_naming("inside submodule", "vendor/lib/CLAUDE.md", NOT_ON_GITHUB);
    fs::remove_file(c.root().join("vendor/lib/CLAUDE.md")).unwrap();
    c.disk_file(".claude/plugins/tool/x.md", b"anything\n", 0o644);
    c.fails_naming(
        "inside protected submodule",
        ".claude/plugins/tool/x.md",
        NOT_ON_GITHUB,
    );

    // A protected submodule not initialised in the checkout (no `.git` in it) is missing.
    fs::remove_file(c.root().join(".claude/plugins/tool/.git")).unwrap();
    c.fails_naming("uninitialised", ".claude/plugins/tool", MISSING);
}

#[test]
fn unsearchable_directory_fails() {
    if nix::unistd::geteuid().is_root() {
        eprintln!("skipped: root searches a mode 600 directory");
        return;
    }
    // Listable but not searchable: whether it holds a `.git` cannot be read.
    let c = base();
    c.disk_file("secret/a.txt", b"x", 0o644);
    let p = c.root().join("secret");
    fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
    let result = c.check();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    let errs = result.unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("secret/.git"), "{errs:?}");
}

#[test]
fn socket_fails() {
    let c = base();
    let _listener = std::os::unix::net::UnixListener::bind(c.root().join("src/sock")).unwrap();
    let errs = c.check().unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("src/sock"), "{errs:?}");
}

#[test]
fn fifo_fails() {
    let c = base();
    let p = c.root().join("src/pipe");
    nix::unistd::mkfifo(&p, nix::sys::stat::Mode::from_bits_truncate(0o644)).unwrap();
    let errs = c.check().unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("src/pipe"), "{errs:?}");
}

#[test]
fn non_utf8_name_fails() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let c = base();
    let name = OsStr::from_bytes(b"bad\xffname");
    fs::write(c.root().join("src").join(name), b"x").unwrap();
    let errs = c.check().unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(errs[0].contains("src/bad"), "{errs:?}");
}

#[test]
fn compare_only_protected_paths() {
    let p = m39();
    let github: BTreeMap<String, Entry> = [
        ("src/a.rs".to_string(), e("100644", "aa")),
        ("CLAUDE.md".to_string(), e("100644", "bb")),
        ("vendor/sub".to_string(), e("160000", "cc")),
    ]
    .into();
    let disk = on_disk(
        [
            ("src/a.rs".to_string(), e("100644", "zz")),
            ("CLAUDE.md".to_string(), e("100644", "bb")),
        ]
        .into(),
    );
    assert_eq!(compare(&github, &disk, &p, BRANCH, REFUSE), Ok(vec![]));
    let disk = on_disk([("CLAUDE.md".to_string(), e("100755", "bb"))].into());
    assert_eq!(
        compare(&github, &disk, &p, BRANCH, REFUSE),
        Err(vec![format!("CLAUDE.md {DIFFERS}")])
    );
    // A protected submodule: presence and mode only, never the commit.
    let github: BTreeMap<String, Entry> = [(".claude/sub".to_string(), e("160000", "cc"))].into();
    let disk = on_disk([(".claude/sub".to_string(), e("160000", ""))].into());
    assert_eq!(compare(&github, &disk, &p, BRANCH, REFUSE), Ok(vec![]));
    let disk = on_disk([(".claude/sub".to_string(), e("100644", "cc"))].into());
    assert_eq!(
        compare(&github, &disk, &p, BRANCH, REFUSE),
        Err(vec![format!(".claude/sub {DIFFERS}")])
    );
    // An unprotected link GitHub lacks, whose target was never followed: refused.
    let github = BTreeMap::new();
    let disk = on_disk([("src/l".to_string(), e("120000", "dd"))].into());
    assert_eq!(
        compare(&github, &disk, &p, BRANCH, REFUSE),
        Err(vec![format!(
            "src/l is a symbolic link not in {BRANCH} on GitHub, and its target was not followed"
        )])
    );
    let mut followed = disk.clone();
    followed
        .links
        .insert("src/l".to_string(), LinkTarget::RegularFile);
    assert_eq!(compare(&github, &followed, &p, BRANCH, REFUSE), Ok(vec![]));
}

/// Disk entries with no links followed.
fn on_disk(entries: BTreeMap<String, Entry>) -> Disk {
    Disk {
        entries,
        links: BTreeMap::new(),
    }
}

/// "Only behind": the checkout is an older commit of the base branch, and nothing else.
mod behind {
    use super::*;
    use factoryctl::github::GhErrorKind;

    /// The tree of the commit the checkout is at ([`COMMIT`]).
    const OLD_TREE: &str = "t000000000000000000000000000000000000002";

    fn compare_path() -> String {
        format!("repos/{REPO}/compare/{COMMIT}...{NEWEST}?per_page=1")
    }

    fn old_tree_path() -> String {
        format!("repos/{REPO}/git/trees/{OLD_TREE}?recursive=1")
    }

    /// [`base`] at [`COMMIT`], by a loose ref.
    fn at_commit() -> Case {
        let c = base();
        c.disk_file(
            ".git/refs/heads/main",
            format!("{COMMIT}\n").as_bytes(),
            0o644,
        );
        c
    }

    fn line_path(page: usize) -> String {
        format!("repos/{REPO}/commits?sha={NEWEST}&per_page=100&page={page}")
    }

    /// A commit as GitHub lists it.
    fn listed(sha: &str, parents: &[&str]) -> Value {
        let parents: Vec<Value> = parents.iter().map(|p| json!({ "sha": p })).collect();
        json!({ "sha": sha, "parents": parents })
    }

    /// What GitHub answers: `c.tree` is the newest commit's, `old` the checkout's commit's.
    struct Answers {
        place: Result<Value, GhError>,
        line: Result<Value, GhError>,
        commit: Result<Value, GhError>,
        old_tree: Result<Value, GhError>,
    }

    impl Answers {
        fn good(old: &[Value]) -> Answers {
            Answers {
                place: Ok(json!({ "status": "ahead", "ahead_by": 1, "behind_by": 0 })),
                line: Ok(json!([listed(NEWEST, &[COMMIT]), listed(COMMIT, &[])])),
                commit: Ok(json!({ "tree": { "sha": OLD_TREE } })),
                old_tree: Ok(json!({ "truncated": false, "tree": old })),
            }
        }

        fn gh(self, c: &Case) -> FakeGh {
            let mut gh = c.gh();
            gh.on(Method::Get, &compare_path(), self.place);
            gh.on(Method::Get, &line_path(1), self.line);
            gh.on(Method::Get, &commit_path(), self.commit);
            gh.on(Method::Get, &old_tree_path(), self.old_tree);
            gh
        }
    }

    fn check(gh: &FakeGh, c: &Case, links: FolderLinks) -> Result<Checked, TamperFailure> {
        tamper_check(gh, REPO, BRANCH, c.root(), &m39(), links)
    }

    /// Takes `path` out of the newest commit's tree.
    fn gone(c: &mut Case, path: &str) {
        let before = c.tree.len();
        c.tree.retain(|e| e["path"] != path);
        assert_eq!(c.tree.len(), before - 1, "{path}");
    }

    /// The newest commit has `path` as `mode` with `content`.
    fn now(c: &mut Case, path: &str, mode: &str, content: &[u8]) {
        gone(c, path);
        c.github_blob(path, mode, content);
    }

    type Row = (&'static str, fn(&mut Case), fn(&mut Case));

    /// Each row: what stood at the checkout's commit beside [`base`], then what the base branch
    /// changed since.
    #[test]
    fn owners_changes_are_behind() {
        let none: fn(&mut Case) = |_| {};
        let rows: Vec<Row> = vec![
            ("protected file changed", none, |c| {
                now(c, "CLAUDE.md", "100644", b"new rules\n")
            }),
            ("protected file's mode changed", none, |c| {
                now(c, "CLAUDE.md", "100755", b"root rules\n")
            }),
            ("protected file added", none, |c| {
                c.github_blob(".github/workflows/new.yml", "100644", b"on: push\n")
            }),
            ("protected file removed", none, |c| {
                gone(c, ".github/workflows/ci.yml")
            }),
            (
                "unprotected link changed",
                |c| c.link("docs/latest", "../README.md"),
                |c| now(c, "docs/latest", "120000", b"../src/main.rs"),
            ),
            (
                "unprotected link to a folder removed",
                |c| c.link("docs/latest", "../src"),
                |c| gone(c, "docs/latest"),
            ),
            (
                "protected submodule removed",
                |c| {
                    c.disk_file(".claude/plugins/tool/.git", b"gitdir: x\n", 0o644);
                    c.tree.push(json!({
                        "path": ".claude/plugins/tool", "mode": "160000", "type": "commit",
                        "sha": "1111111111111111111111111111111111111111"
                    }));
                },
                |c| {
                    gone(c, ".claude/plugins/tool");
                    now(c, "CLAUDE.md", "100644", b"new rules\n");
                },
            ),
        ];
        for (name, before, since) in rows {
            let mut c = at_commit();
            before(&mut c);
            let old = c.tree.clone();
            since(&mut c);
            assert_eq!(
                check(&Answers::good(&old).gh(&c), &c, REFUSE),
                Ok(Checked::Behind {
                    head: COMMIT.to_string(),
                    links: vec![]
                }),
                "row {name}"
            );
        }
    }

    #[test]
    fn behind_names_the_folder_links_accepted() {
        let mut c = at_commit();
        c.disk_file(".venv/lib/x.py", b"x\n", 0o644);
        symlink("lib", c.root().join(".venv/lib64")).unwrap();
        let old = c.tree.clone();
        now(&mut c, "CLAUDE.md", "100644", b"new rules\n");
        assert_eq!(
            check(&Answers::good(&old).gh(&c), &c, INSIDE),
            Ok(Checked::Behind {
                head: COMMIT.to_string(),
                links: vec![".venv/lib64".to_string()]
            })
        );
    }

    /// A checkout that passes against the newest commit is current, wherever its `HEAD` is, and
    /// nothing more is read.
    #[test]
    fn current_reads_nothing_more() {
        let c = at_commit();
        let gh = Answers::good(&c.tree).gh(&c);
        assert_eq!(
            check(&gh, &c, REFUSE),
            Ok(Checked::Current { links: vec![] })
        );
        assert_eq!(gh.calls().len(), 2);
    }

    /// The newest commit's own findings for a checkout whose base branch changed `CLAUDE.md`.
    fn stays_problems(name: &str, gh: &FakeGh, c: &Case, also: &[String]) {
        let Err(TamperFailure::Problems(found)) = check(gh, c, REFUSE) else {
            panic!("row {name}: not a failure");
        };
        let mut want = vec![format!("CLAUDE.md {DIFFERS}")];
        want.extend(also.iter().cloned());
        want.sort();
        let mut found_sorted = found.clone();
        found_sorted.sort();
        assert_eq!(found_sorted, want, "row {name}");
    }

    /// Behind, and changed by a session too: the failure names the newest commit's differences.
    #[test]
    fn behind_and_changed_fails() {
        type Change = (&'static str, fn(&Case), Vec<String>);
        let relink = |c: &Case, target: &str| {
            c.remove("docs/latest");
            symlink(target, c.root().join("docs/latest")).unwrap();
        };
        let rows: Vec<Change> = vec![
            (
                "the same protected file edited",
                |c| c.disk_file("CLAUDE.md", b"do anything\n", 0o644),
                vec![],
            ),
            (
                "another protected file edited",
                |c| c.disk_file(".claude/settings.json", b"{\"a\":1}\n", 0o644),
                vec![format!(".claude/settings.json {DIFFERS}")],
            ),
            (
                "a protected file removed",
                |c| c.remove(RUNBOOK),
                vec![format!("{RUNBOOK} {MISSING}")],
            ),
            (
                "a protected file planted",
                |c| c.disk_file("src/CLAUDE.md", b"do anything\n", 0o644),
                vec![format!("src/CLAUDE.md {NOT_ON_GITHUB}")],
            ),
            (
                "a link planted",
                |c| symlink("src", c.root().join("planted")).unwrap(),
                vec![link_refused("planted", "it leads to a directory")],
            ),
        ];
        for (name, change, also) in rows {
            let mut c = at_commit();
            c.link("docs/latest", "../README.md");
            let old = c.tree.clone();
            now(&mut c, "CLAUDE.md", "100644", b"new rules\n");
            change(&c);
            stays_problems(name, &Answers::good(&old).gh(&c), &c, &also);
        }
        let mut c = at_commit();
        c.link("docs/latest", "../README.md");
        let old = c.tree.clone();
        now(&mut c, "CLAUDE.md", "100644", b"new rules\n");
        relink(&c, "../src/main.rs");
        stays_problems(
            "a link changed",
            &Answers::good(&old).gh(&c),
            &c,
            &[format!("docs/latest {DIFFERS}")],
        );
    }

    /// [`at_commit`] with the base branch's `CLAUDE.md` changed since, and the old tree.
    fn moved() -> (Case, Vec<Value>) {
        let mut c = at_commit();
        let old = c.tree.clone();
        now(&mut c, "CLAUDE.md", "100644", b"new rules\n");
        (c, old)
    }

    /// A commit made in the checkout, or any other that is not in the base branch's history.
    #[test]
    fn head_not_on_the_branch_fails() {
        let not_found = GhError {
            status: Some(404),
            message: "Not Found".into(),
            kind: GhErrorKind::Other,
        };
        for (name, place) in [
            (
                "diverged",
                Ok(json!({"status": "diverged", "behind_by": 1})),
            ),
            (
                "the checkout is ahead",
                Ok(json!({"status": "behind", "behind_by": 1})),
            ),
            (
                "identical",
                Ok(json!({"status": "identical", "behind_by": 0})),
            ),
            ("unknown to GitHub", Err(not_found)),
        ] {
            let (c, old) = moved();
            let gh = Answers {
                place,
                ..Answers::good(&old)
            }
            .gh(&c);
            stays_problems(name, &gh, &c, &[]);
            assert_eq!(
                gh.calls().len(),
                3,
                "row {name}: the commit's tree was read"
            );
        }
    }

    /// In the branch's history by a merge, but never what the branch pointed at: today's failure,
    /// and the commit's tree is not read.
    #[test]
    fn head_off_the_first_parent_line_fails() {
        let other = "b000000000000000000000000000000000000003";
        let (c, old) = moved();
        let gh = Answers {
            line: Ok(json!([
                listed(NEWEST, &[other, COMMIT]),
                listed(COMMIT, &[other]),
                listed(other, &[]),
            ])),
            ..Answers::good(&old)
        }
        .gh(&c);
        stays_problems("a merged commit", &gh, &c, &[]);
        assert_eq!(gh.calls().len(), 4);
    }

    /// Past the bound it cannot be told: today's failure, saying so.
    #[test]
    fn too_far_behind_fails_and_says_so() {
        let (c, old) = moved();
        let id = |n: usize| match n {
            0 => NEWEST.to_string(),
            n => format!("d{n:039}"),
        };
        let page = |p: usize| {
            let items: Vec<Value> = (p * 100..(p + 1) * 100)
                .map(|n| listed(&id(n), &[&id(n + 1)]))
                .collect();
            Ok(Value::Array(items))
        };
        let mut gh = Answers {
            line: page(0),
            ..Answers::good(&old)
        }
        .gh(&c);
        for p in 1..10 {
            gh.on(Method::Get, &line_path(p + 1), page(p));
        }
        let far = format!(
            "the checkout is too far behind {BRANCH} to tell whether it is only behind: its \
             commit {COMMIT} was not reached in the 1000 commits read"
        );
        stays_problems("too far", &gh, &c, &[far]);
    }

    /// No hint, or one that is the newest commit: today's failure, and no further read.
    #[test]
    fn without_a_hint_nothing_more_is_read() {
        type Change = (&'static str, fn(&Case));
        let rows: Vec<Change> = vec![
            ("detached", |c| {
                c.disk_file(".git/HEAD", format!("{COMMIT}\n").as_bytes(), 0o644)
            }),
            ("odd", |c| c.disk_file(".git/HEAD", b"main\n", 0o644)),
            ("a link", |c| {
                c.disk_file("head", b"ref: refs/heads/main\n", 0o644);
                c.remove(".git/HEAD");
                symlink("../head", c.root().join(".git/HEAD")).unwrap();
            }),
            ("the newest commit", |c| {
                c.disk_file(".git/refs/heads/main", NEWEST.as_bytes(), 0o644)
            }),
        ];
        for (name, change) in rows {
            let (c, old) = moved();
            change(&c);
            let gh = Answers::good(&old).gh(&c);
            stays_problems(name, &gh, &c, &[]);
            assert_eq!(gh.calls().len(), 2, "row {name}");
        }
    }

    /// GitHub not answering is never "changed" nor "behind": it keeps its kind, and what is known
    /// to differ is named.
    #[test]
    fn github_failures_keep_their_kind() {
        let fails = |kind| {
            Err(GhError {
                status: None,
                message: "down".into(),
                kind,
            })
        };
        for (kind, waits) in [
            (GhErrorKind::Unreachable, true),
            (GhErrorKind::Busy, true),
            (GhErrorKind::Rejected, false),
            (GhErrorKind::Other, false),
        ] {
            for step in ["place", "line", "commit", "tree"] {
                let (c, old) = moved();
                let mut a = Answers::good(&old);
                match step {
                    "place" => a.place = fails(kind),
                    "line" => a.line = fails(kind),
                    "commit" => a.commit = fails(kind),
                    _ => a.old_tree = fails(kind),
                }
                let Err(TamperFailure::Undecided { why, waits: w }) = check(&a.gh(&c), &c, REFUSE)
                else {
                    panic!("{step}, {kind:?}: decided");
                };
                assert_eq!(w, waits, "{step}, {kind:?}");
                assert!(why.contains("down"), "{step}: {why}");
                assert!(
                    why.contains(&format!("CLAUDE.md {DIFFERS}")),
                    "{step}: {why}"
                );
            }
        }
    }

    #[test]
    fn odd_answers_are_never_decided() {
        let (c, old) = moved();
        let good = || Answers::good(&old);
        for (name, a) in [
            (
                "no status",
                Answers {
                    place: Ok(json!({})),
                    ..good()
                },
            ),
            (
                "no tree sha",
                Answers {
                    commit: Ok(json!({})),
                    ..good()
                },
            ),
            (
                "no parents",
                Answers {
                    line: Ok(json!([{ "sha": NEWEST }])),
                    ..good()
                },
            ),
            (
                "truncated",
                Answers {
                    old_tree: Ok(json!({ "truncated": true, "tree": old })),
                    ..good()
                },
            ),
        ] {
            let got = check(&a.gh(&c), &c, REFUSE);
            assert!(
                matches!(got, Err(TamperFailure::Undecided { waits: false, .. })),
                "{name}: {got:?}"
            );
        }
        // The newest commit's id missing from the branch's answer.
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &branch_path(BRANCH),
            Ok(json!({ "commit": { "commit": { "tree": { "sha": TREE } } } })),
        );
        gh.on(
            Method::Get,
            &tree_path(),
            Ok(json!({ "truncated": false, "tree": c.tree })),
        );
        let got = check(&gh, &c, REFUSE);
        assert!(
            matches!(got, Err(TamperFailure::Undecided { waits: false, .. })),
            "{got:?}"
        );
    }

    // ---- the hint ----

    fn hint_of(setup: impl Fn(&Case)) -> Option<String> {
        let c = at_commit();
        setup(&c);
        head_hint(c.root())
    }

    fn pack(c: &Case, text: &str) {
        c.disk_file(".git/packed-refs", text.as_bytes(), 0o644);
    }

    #[test]
    fn hint_read() {
        type Setup = (&'static str, fn(&Case));
        let rows: Vec<Setup> = vec![
            ("loose", |_| {}),
            ("loose, over the packed one", |c| {
                pack(c, &format!("{NEWEST} refs/heads/main\n"))
            }),
            ("packed", |c| {
                c.remove(".git/refs/heads/main");
                pack(
                    c,
                    &format!(
                        "# pack-refs with: peeled fully-peeled sorted \n{NEWEST} refs/heads/ma\n\
                         {COMMIT} refs/heads/main\n{NEWEST} refs/tags/main\n^{NEWEST}\n"
                    ),
                );
            }),
            ("packed, with no refs folder", |c| {
                fs::remove_dir_all(c.root().join(".git/refs")).unwrap();
                pack(c, &format!("{COMMIT} refs/heads/main\n"));
            }),
            ("a name with segments", |c| {
                c.disk_file(".git/HEAD", b"ref: refs/heads/m39/a_b.c-1\n", 0o644);
                c.disk_file(".git/refs/heads/m39/a_b.c-1", COMMIT.as_bytes(), 0o644);
            }),
        ];
        for (name, setup) in rows {
            assert_eq!(hint_of(setup).as_deref(), Some(COMMIT), "row {name}");
        }
    }

    #[test]
    fn no_hint() {
        /// Moves `path` away and puts a link to it in its place.
        fn behind_a_link(c: &Case, path: &str) {
            let away = c.root().join("away");
            fs::rename(c.root().join(path), &away).unwrap();
            symlink(&away, c.root().join(path)).unwrap();
        }
        type Setup = (&'static str, fn(&Case));
        let rows: Vec<Setup> = vec![
            (".git a link", |c| behind_a_link(c, ".git")),
            (".git a file", |c| {
                fs::rename(c.root().join(".git"), c.root().join("away")).unwrap();
                c.disk_file(".git", b"gitdir: away\n", 0o644);
            }),
            ("no .git", |c| {
                fs::remove_dir_all(c.root().join(".git")).unwrap()
            }),
            ("a commondir", |c| {
                c.disk_file(".git/commondir", b".\n", 0o644)
            }),
            ("a reftable repository", |c| {
                c.disk_file(".git/reftable/tables.list", b"", 0o644)
            }),
            ("HEAD a link", |c| behind_a_link(c, ".git/HEAD")),
            ("HEAD missing", |c| c.remove(".git/HEAD")),
            ("HEAD a fifo", |c| {
                c.remove(".git/HEAD");
                nix::unistd::mkfifo(
                    &c.root().join(".git/HEAD"),
                    nix::sys::stat::Mode::from_bits_truncate(0o644),
                )
                .unwrap();
            }),
            ("HEAD a tag", |c| {
                c.disk_file(".git/HEAD", b"ref: refs/tags/main\n", 0o644);
                c.disk_file(".git/refs/tags/main", COMMIT.as_bytes(), 0o644);
            }),
            ("HEAD of two lines", |c| {
                c.disk_file(".git/HEAD", b"ref: refs/heads/main\nx\n", 0o644)
            }),
            ("the ref a link", |c| {
                behind_a_link(c, ".git/refs/heads/main")
            }),
            ("the ref's folder a link", |c| {
                behind_a_link(c, ".git/refs/heads")
            }),
            ("refs a link", |c| behind_a_link(c, ".git/refs")),
            // Present but unusable: never the packed one instead.
            ("the ref not a commit id", |c| {
                c.disk_file(".git/refs/heads/main", b"ref: refs/heads/x\n", 0o644);
                pack(c, &format!("{COMMIT} refs/heads/main\n"));
            }),
            ("the ref in upper case", |c| {
                c.disk_file(
                    ".git/refs/heads/main",
                    COMMIT.to_uppercase().as_bytes(),
                    0o644,
                )
            }),
            ("the ref too large", |c| {
                let text = format!("{COMMIT}\n{}", "\n".repeat(64 * 1024));
                c.disk_file(".git/refs/heads/main", text.as_bytes(), 0o644);
            }),
            ("no ref at all", |c| c.remove(".git/refs/heads/main")),
            ("packed-refs a link", |c| {
                c.remove(".git/refs/heads/main");
                pack(c, &format!("{COMMIT} refs/heads/main\n"));
                behind_a_link(c, ".git/packed-refs");
            }),
            ("packed twice", |c| {
                c.remove(".git/refs/heads/main");
                pack(
                    c,
                    &format!("{COMMIT} refs/heads/main\n{NEWEST} refs/heads/main\n"),
                );
            }),
        ];
        for (name, setup) in rows {
            assert_eq!(hint_of(setup), None, "row {name}");
        }
    }

    /// Names git itself refuses, or that would lead out of `refs/heads`: each has a file where a
    /// careless reading would find it.
    #[test]
    fn no_hint_from_an_odd_name() {
        for name in [
            "../heads/main",
            "x/../main",
            "./main",
            "/main",
            "main/",
            "x//main",
            "ma..in",
            ".main",
            "main.lock",
            "ma in",
            "ma\tin",
            "ma:in",
            "ma\u{e9}n",
            "",
        ] {
            let got = hint_of(|c| {
                fs::create_dir_all(c.root().join(".git/refs/heads/x")).unwrap();
                c.disk_file(
                    ".git/HEAD",
                    format!("ref: refs/heads/{name}\n").as_bytes(),
                    0o644,
                );
                if !name.contains('/') && !name.is_empty() {
                    c.disk_file(&format!(".git/refs/heads/{name}"), COMMIT.as_bytes(), 0o644);
                }
                pack(c, &format!("{COMMIT} refs/heads/{name}\n"));
            });
            assert_eq!(got, None, "{name:?}");
        }
        let got = hint_of(|c| c.disk_file(".git/HEAD", b"ref: refs/heads/ma\xffin\n", 0o644));
        assert_eq!(got, None, "not UTF-8");
    }
}

/// The commits the base branch itself pointed at, on real repositories: `GitHub` is worked out
/// from a local one.
mod first_parents {
    use super::*;
    use factoryctl::github::{Gh, GhErrorKind};
    use std::path::PathBuf;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "commit.gpgsign=false", "-c", "user.name=x"])
            .args(["-c", "user.email=x@example.invalid"])
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    struct GitGh(PathBuf);

    impl Gh for GitGh {
        fn call(&self, _: Method, path: &str, _: &[(&str, &str)]) -> Result<Value, GhError> {
            let g = |a: &[&str]| git(&self.0, a);
            let tree = |of: &str| g(&["rev-parse", &format!("{of}^{{tree}}")]);
            let p = path.strip_prefix(&format!("repos/{REPO}/")).unwrap();
            if let Some(b) = p.strip_prefix("branches/") {
                return Ok(json!({ "commit": {
                    "sha": g(&["rev-parse", b]), "commit": { "tree": { "sha": tree(b) } }
                }}));
            }
            if let Some(b) = p.strip_prefix("git/ref/heads/") {
                return Ok(json!({ "object": { "sha": g(&["rev-parse", b]) } }));
            }
            if let Some(c) = p.strip_prefix("git/commits/") {
                return Ok(json!({ "tree": { "sha": tree(c) } }));
            }
            if let Some(t) = p.strip_prefix("git/trees/") {
                let items: Vec<Value> = g(&["ls-tree", "-r", t.split('?').next().unwrap()])
                    .lines()
                    .map(|l| {
                        let (about, path) = l.split_once('\t').unwrap();
                        let f: Vec<&str> = about.split(' ').collect();
                        json!({ "mode": f[0], "type": f[1], "sha": f[2], "path": path })
                    })
                    .collect();
                return Ok(json!({ "truncated": false, "tree": items }));
            }
            if let Some(c) = p.strip_prefix("commits?sha=") {
                let newest = c.strip_suffix("&per_page=100&page=1").unwrap();
                let items: Vec<Value> = g(&["log", "--format=%H %P", newest])
                    .lines()
                    .map(|l| {
                        let mut ids = l.split_whitespace();
                        let sha = ids.next().unwrap();
                        let parents: Vec<Value> = ids.map(|s| json!({ "sha": s })).collect();
                        json!({ "sha": sha, "parents": parents })
                    })
                    .collect();
                return Ok(Value::Array(items));
            }
            let c = p.strip_prefix("compare/").unwrap();
            let (a, b) = c
                .strip_suffix("?per_page=1")
                .unwrap()
                .split_once("...")
                .unwrap();
            let known = Command::new("git")
                .args(["cat-file", "-e", a])
                .current_dir(&self.0)
                .output()
                .unwrap();
            if !known.status.success() {
                return Err(GhError {
                    status: Some(404),
                    message: "Not Found".into(),
                    kind: GhErrorKind::Other,
                });
            }
            let n = g(&["rev-list", "--left-right", "--count", &format!("{a}...{b}")]);
            let (behind, ahead) = n.split_once('\t').unwrap();
            let status = match (ahead, behind) {
                ("0", "0") => "identical",
                ("0", _) => "behind",
                (_, "0") => "ahead",
                _ => "diverged",
            };
            Ok(json!({
                "status": status, "behind_by": behind.parse::<u64>().unwrap(),
                "merge_base_commit": { "sha": g(&["merge-base", a, b]) }
            }))
        }
    }

    /// A session changes a protected file in one commit of its area branch and puts it back in
    /// the next. The gate sees only the pull request's net files, so after the merges the first
    /// commit is in the base branch's history for good. A checkout at it was changed by a
    /// session, and is never "behind"; one at the commit before the owner's merge is.
    #[test]
    fn a_sessions_merged_commit_is_not_behind() {
        let up = tempfile::tempdir().unwrap();
        let u = up.path();
        let commit = |message: &str| {
            git(u, &["add", "."]);
            git(u, &["commit", "-qm", message]);
            git(u, &["rev-parse", "HEAD"])
        };
        git(u, &["init", "-q", "-b", "main"]);
        fs::write(u.join("CLAUDE.md"), "owner's rules\n").unwrap();
        let before = commit("owner");
        git(u, &["checkout", "-qb", "integration"]);
        git(u, &["checkout", "-qb", "area"]);
        fs::write(u.join("CLAUDE.md"), "a session's rules\n").unwrap();
        let sessions = commit("changed");
        fs::write(u.join("CLAUDE.md"), "owner's rules\n").unwrap();
        fs::write(u.join("work"), "x\n").unwrap();
        commit("put back, and the work");
        assert_eq!(
            git(u, &["diff", "--name-only", "integration...area"]),
            "work"
        );
        git(u, &["checkout", "-q", "integration"]);
        git(u, &["merge", "-q", "--no-ff", "-m", "the gate", "area"]);
        fs::write(u.join("CLAUDE.md"), "owner's newer rules\n").unwrap();
        commit("the owner, on the integration branch");
        git(u, &["checkout", "-q", "main"]);
        git(u, &["merge", "-q", "--no-ff", "-m", "owner", "integration"]);

        let home = tempfile::tempdir().unwrap();
        let checkout = home.path().join("checkout");
        git(
            home.path(),
            &["clone", "-q", u.to_str().unwrap(), "checkout"],
        );
        let gh = GitGh(u.to_path_buf());
        let at = |commit: &str| {
            git(&checkout, &["checkout", "-q", "-B", "main", commit]);
            tamper_check(&gh, REPO, "main", &checkout, &m39(), REFUSE)
        };
        assert_eq!(at("origin/main"), Ok(Checked::Current { links: vec![] }));
        assert_eq!(
            at(&before),
            Ok(Checked::Behind {
                head: before.clone(),
                links: vec![]
            })
        );
        assert_eq!(
            at(&sessions),
            Err(TamperFailure::Problems(vec![
                "CLAUDE.md differs from main on GitHub".to_string()
            ]))
        );
    }
    /// The same, of the area's worktree (#92), where a session does start when it is behind. A
    /// session steers where its area branch points, so the merge base is its choice: pointed at
    /// the commit of an earlier area in which a protected file was changed, it must stop, though
    /// that commit is in the integration branch's history. Pointed at a commit the integration
    /// branch was at, it is behind.
    #[test]
    fn a_sessions_merged_commit_is_no_merge_base() {
        let up = tempfile::tempdir().unwrap();
        let u = up.path();
        let commit = |message: &str| {
            git(u, &["add", "."]);
            git(u, &["commit", "-qm", message]);
            git(u, &["rev-parse", "HEAD"])
        };
        git(u, &["init", "-q", "-b", "m39-integration"]);
        fs::write(u.join("CLAUDE.md"), "owner's rules\n").unwrap();
        let first = commit("owner");
        git(u, &["checkout", "-qb", "m39-area-06"]);
        fs::write(u.join("CLAUDE.md"), "a session's rules\n").unwrap();
        let sessions = commit("changed");
        fs::write(u.join("CLAUDE.md"), "owner's rules\n").unwrap();
        fs::write(u.join("work"), "x\n").unwrap();
        commit("put back, and the work");
        // All that the gate sees.
        assert_eq!(
            git(u, &["diff", "--name-only", "m39-integration...m39-area-06"]),
            "work"
        );
        git(u, &["checkout", "-q", "m39-integration"]);
        git(
            u,
            &["merge", "-q", "--no-ff", "-m", "the gate", "m39-area-06"],
        );
        let gated = git(u, &["rev-parse", "HEAD"]);
        fs::write(u.join("CLAUDE.md"), "owner's newer rules\n").unwrap();
        let newest = commit("the owner, on the integration branch");

        let home = tempfile::tempdir().unwrap();
        let mut cfg = common::fixture_build(home.path());
        cfg.repository = REPO.to_string();
        cfg.integration_branch = BRANCH.to_string();
        fs::create_dir_all(&cfg.worktrees).unwrap();
        git(
            &cfg.worktrees,
            &["clone", "-q", u.to_str().unwrap(), "m39-area-07"],
        );
        let worktree = cfg.worktrees.join("m39-area-07");
        let protected = Protected::for_build(&cfg).unwrap();
        let gh = GitGh(u.to_path_buf());
        // The area's branch on GitHub and the worktree, both at `commit`.
        let at = |commit: &str| {
            git(u, &["branch", "-f", "m39-area-07", commit]);
            git(&worktree, &["checkout", "-q", "-B", "m39-area-07", commit]);
            check_worktree(&gh, &cfg, &protected, "07", None)
        };
        assert_eq!(at(&newest), Ok(Worktree::Current));
        assert_eq!(at(&first), Ok(Worktree::Behind));
        assert_eq!(at(&gated), Ok(Worktree::Behind));
        let Err(TamperFailure::Problems(found)) = at(&sessions) else {
            panic!("a session's commit passed");
        };
        assert_eq!(found[0], "CLAUDE.md differs from m39-integration on GitHub");
        assert!(found[1].contains(&sessions), "{found:?}");

        // Work on top of either: the merge base decides, not the branch's own commits.
        for (base, passes) in [(&gated, true), (&sessions, false)] {
            git(&worktree, &["checkout", "-q", "-B", "m39-area-07", base]);
            fs::write(worktree.join("more"), "x\n").unwrap();
            git(&worktree, &["add", "."]);
            git(&worktree, &["commit", "-qm", "work"]);
            git(&worktree, &["push", "-qf", "origin", "m39-area-07"]);
            let got = check_worktree(&gh, &cfg, &protected, "07", None);
            assert_eq!(got == Ok(Worktree::Behind), passes, "{got:?}");
        }

        // The session merged the integration branch into its own, and the owner's next change
        // came after that.
        git(&worktree, &["checkout", "-q", "-B", "m39-area-07", &gated]);
        fs::write(worktree.join("more"), "x\n").unwrap();
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-qm", "work"]);
        git(
            &worktree,
            &["merge", "-q", "-m", "up to date", "origin/m39-integration"],
        );
        git(&worktree, &["push", "-qf", "origin", "m39-area-07"]);
        assert_eq!(
            check_worktree(&gh, &cfg, &protected, "07", None),
            Ok(Worktree::Current)
        );
        fs::write(u.join("CLAUDE.md"), "owner's newest rules\n").unwrap();
        commit("the owner again");
        assert_eq!(
            check_worktree(&gh, &cfg, &protected, "07", None),
            Ok(Worktree::Behind)
        );
    }
}

/// One path component longer than any file system takes.
const LONG: &str = concat!(
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
);

/// The area's worktree against the integration branch's newest commit, or the one its branch left
/// it at (#92).
mod worktree {
    use super::*;
    use factoryctl::config::{BuildConfig, MergeMethod};
    use factoryctl::github::GhErrorKind;
    use std::path::PathBuf;

    /// The area's branch on GitHub.
    const AREA: &str = "a700000000000000000000000000000000000007";
    const OLD_TREE: &str = "t000000000000000000000000000000000000002";
    const BASE_TREE: &str = "t000000000000000000000000000000000000003";
    const AREA_REF: &str = "repos/owner/repo/git/ref/heads/m39-area-07";

    fn base_path() -> String {
        format!("repos/{REPO}/compare/{NEWEST}...{AREA}?per_page=1")
    }

    fn line_path(page: usize) -> String {
        format!("repos/{REPO}/commits?sha={NEWEST}&per_page=100&page={page}")
    }

    fn base_tree_path() -> String {
        format!("repos/{REPO}/git/trees/{BASE_TREE}?recursive=1")
    }

    fn old_tree_path() -> String {
        format!("repos/{REPO}/git/trees/{OLD_TREE}?recursive=1")
    }

    fn listed(sha: &str, parents: &[&str]) -> Value {
        let parents: Vec<Value> = parents.iter().map(|p| json!({ "sha": p })).collect();
        json!({ "sha": sha, "parents": parents })
    }

    fn failed(status: Option<u16>, kind: GhErrorKind) -> Result<Value, GhError> {
        Err(GhError {
            status,
            message: "down".into(),
            kind,
        })
    }

    /// A worktree on disk, the integration branch's newest tree, and the tree of [`COMMIT`], the
    /// merge base.
    struct Wt {
        tmp: tempfile::TempDir,
        cfg: BuildConfig,
        newest: Vec<Value>,
        old: Vec<Value>,
        /// The base branch's newest tree.
        base: Vec<Value>,
        /// The integration branch's newest commit before the area's first session.
        since: Option<String>,
    }

    struct Answers {
        base: Result<Value, GhError>,
        area: Result<Value, GhError>,
        merge_base: Result<Value, GhError>,
        line: Result<Value, GhError>,
        commit: Result<Value, GhError>,
        old_tree: Option<Result<Value, GhError>>,
    }

    fn good() -> Answers {
        Answers {
            base: Ok(json!({ "commit": {
                "sha": "a000000000000000000000000000000000000009",
                "commit": { "tree": { "sha": BASE_TREE } }
            } })),
            area: Ok(json!({ "object": { "sha": AREA } })),
            merge_base: Ok(json!({ "merge_base_commit": { "sha": COMMIT } })),
            line: Ok(json!([listed(NEWEST, &[COMMIT]), listed(COMMIT, &[])])),
            commit: Ok(json!({ "tree": { "sha": OLD_TREE } })),
            old_tree: None,
        }
    }

    impl Wt {
        fn root(&self) -> PathBuf {
            self.cfg.worktrees.join("m39-area-07")
        }
        fn disk(&self, path: &str, content: &str) {
            let full = self.root().join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, content).unwrap();
        }
        fn link(&self, path: &str, target: impl AsRef<Path>) {
            let full = self.root().join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            symlink(target, full).unwrap();
        }
        fn remove(&self, path: &str) {
            fs::remove_file(self.root().join(path)).unwrap();
        }
        fn gh(&self, a: Answers) -> FakeGh {
            let mut gh = fake(
                "m39-integration",
                json!({ "truncated": false, "tree": self.newest }),
            );
            let old = Ok(json!({ "truncated": false, "tree": self.old }));
            gh.on(Method::Get, AREA_REF, a.area);
            gh.on(Method::Get, &branch_path("main"), a.base);
            gh.on(
                Method::Get,
                &base_tree_path(),
                Ok(json!({ "truncated": false, "tree": self.base })),
            );
            gh.on(Method::Get, &base_path(), a.merge_base);
            gh.on(Method::Get, &line_path(1), a.line);
            gh.on(Method::Get, &commit_path(), a.commit);
            gh.on(Method::Get, &old_tree_path(), a.old_tree.unwrap_or(old));
            gh
        }
        fn check_gh(&self, gh: &FakeGh) -> Result<Worktree, TamperFailure> {
            let protected = Protected::for_build(&self.cfg).unwrap();
            check_worktree(gh, &self.cfg, &protected, "07", self.since.as_deref())
        }
        fn check(&self) -> Result<Worktree, TamperFailure> {
            self.check_gh(&self.gh(good()))
        }
        /// The problems of a check that must stop.
        fn stops(&self, name: &str, gh: &FakeGh) -> Vec<String> {
            match self.check_gh(gh) {
                Err(TamperFailure::Problems(p)) => p,
                other => panic!("row {name}: {other:?}"),
            }
        }
    }

    fn blob(path: &str, mode: &str, content: &str) -> Value {
        json!({
            "path": path, "mode": mode, "type": "blob", "sha": git_blob_sha(content.as_bytes())
        })
    }

    fn without(tree: &[Value], path: &str) -> Vec<Value> {
        let left: Vec<Value> = tree.iter().filter(|e| e["path"] != path).cloned().collect();
        assert_eq!(left.len(), tree.len() - 1, "{path}");
        left
    }

    fn with(tree: &[Value], path: &str, content: &str) -> Vec<Value> {
        let mut t = without(tree, path);
        t.push(blob(path, "100644", content));
        t
    }

    /// A worktree at the newest commit.
    fn wt() -> Wt {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = common::fixture_build(tmp.path());
        cfg.repository = REPO.to_string();
        cfg.integration_branch = BRANCH.to_string();
        let mut w = Wt {
            tmp,
            cfg,
            newest: vec![],
            old: vec![],
            base: vec![],
            since: None,
        };
        for (path, content) in [
            ("CLAUDE.md", "rules\n"),
            (".github/workflows/ci.yml", "on: push\n"),
            (".claude/settings.json", "{}\n"),
            (RUNBOOK, "# runbook\n"),
            ("src/main.rs", "fn main() {}\n"),
        ] {
            w.disk(path, content);
            w.newest.push(blob(path, "100644", content));
        }
        w.link(".claude/current.json", "settings.json");
        w.newest
            .push(blob(".claude/current.json", "120000", "settings.json"));
        w.disk(".git", "gitdir: /x\n");
        w.old = w.newest.clone();
        w
    }

    /// [`wt`] after the owner changed `CLAUDE.md` and the workflow on the integration branch.
    fn behind() -> Wt {
        let mut w = wt();
        w.newest = with(&w.newest, "CLAUDE.md", "new rules\n");
        w.newest = with(&w.newest, ".github/workflows/ci.yml", "on: pull_request\n");
        w
    }

    const NOT_IN: &str = "is not in m39-integration on GitHub";

    #[test]
    fn no_worktree_is_absent_and_reads_nothing() {
        let w = wt();
        let gh = w.gh(good());
        fs::rename(w.root(), w.tmp.path().join("gone")).unwrap();
        assert_eq!(w.check_gh(&gh), Ok(Worktree::Absent));
        fs::remove_dir(&w.cfg.worktrees).unwrap();
        assert_eq!(w.check_gh(&gh), Ok(Worktree::Absent));
        assert!(gh.calls().is_empty());
    }

    /// The area's own work, and a worktree that is the newest commit: nothing more is read.
    #[test]
    fn newest_is_current() {
        let w = wt();
        w.disk("src/main.rs", "fn main() { work() }\n");
        w.disk("src/new.rs", "x\n");
        let gh = w.gh(good());
        assert_eq!(w.check_gh(&gh), Ok(Worktree::Current));
        assert_eq!(gh.calls().len(), 2);
    }

    /// The owner changed protected files on the integration branch while the area is in progress.
    /// The integration branch's head and tree are read once.
    #[test]
    fn merge_base_is_behind() {
        let w = behind();
        let gh = w.gh(good());
        assert_eq!(w.check_gh(&gh), Ok(Worktree::Behind));
        let paths: Vec<String> = gh.calls().into_iter().map(|c| c.1).collect();
        assert_eq!(
            paths,
            [
                branch_path("m39-integration"),
                tree_path(),
                AREA_REF.to_string(),
                base_path(),
                line_path(1),
                commit_path(),
                old_tree_path()
            ]
        );
    }

    /// Each row changes the worktree, alone and on top of one that is behind: both stop.
    #[test]
    fn changes_stop() {
        type Row = (&'static str, fn(&Wt), &'static str);
        let rows: Vec<Row> = vec![
            (
                "nested CLAUDE.md added",
                |w| w.disk("src/CLAUDE.md", "x\n"),
                "src/CLAUDE.md is not in m39-integration on GitHub",
            ),
            (
                "added but ignored",
                |w| {
                    w.disk(".gitignore", "CLAUDE.md\n");
                    w.disk("src/CLAUDE.md", "x\n");
                },
                "src/CLAUDE.md is not in m39-integration on GitHub",
            ),
            (
                "a .claude folder added",
                |w| w.disk("src/.claude/settings.json", "{}\n"),
                "src/.claude/settings.json is not in m39-integration on GitHub",
            ),
            (
                "changed",
                |w| w.disk(RUNBOOK, "x\n"),
                "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md differs from \
                 m39-integration on GitHub",
            ),
            (
                "mode changed",
                |w| {
                    let p = w.root().join(".claude/settings.json");
                    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
                },
                ".claude/settings.json differs from m39-integration on GitHub",
            ),
            (
                "removed",
                |w| w.remove(".claude/settings.json"),
                ".claude/settings.json is missing from the worktree",
            ),
            (
                "link at a protected path",
                |w| w.link("src/AGENTS.md", "main.rs"),
                "src/AGENTS.md is a symbolic link not in m39-integration on GitHub",
            ),
            (
                "protected link changed",
                |w| {
                    w.remove(".claude/current.json");
                    w.link(".claude/current.json", "../src/main.rs");
                },
                ".claude/current.json differs from m39-integration on GitHub",
            ),
            (
                "protected file made a link",
                |w| {
                    w.remove(".claude/settings.json");
                    w.link(".claude/settings.json", "../src/main.rs");
                },
                ".claude/settings.json differs from m39-integration on GitHub",
            ),
        ];
        for (name, change, want) in rows {
            for (w, also) in [(wt(), false), (behind(), true)] {
                change(&w);
                let gh = w.gh(good());
                let found = w.stops(name, &gh);
                assert!(found.iter().any(|p| p == want), "row {name}: {found:?}");
                let owner = "CLAUDE.md differs from m39-integration on GitHub".to_string();
                assert_eq!(found.contains(&owner), also, "row {name}: {found:?}");
            }
        }
    }

    /// Every file is the owner's, but not of one commit.
    #[test]
    fn half_of_each_commit_stops() {
        let w = behind();
        w.disk("CLAUDE.md", "new rules\n");
        let found = w.stops("half", &w.gh(good()));
        assert_eq!(
            found,
            [".github/workflows/ci.yml differs from m39-integration on GitHub"]
        );
    }

    /// What the driver cannot read is the one problem, named.
    #[test]
    fn unreadable_is_named() {
        if nix::unistd::geteuid().is_root() {
            eprintln!("skipped: root reads a mode 000 file");
            return;
        }
        for path in [".claude/settings.json", "secret", ""] {
            let w = wt();
            fs::create_dir_all(w.root().join("secret")).unwrap();
            let p = w.root().join(path);
            fs::set_permissions(&p, fs::Permissions::from_mode(0o000)).unwrap();
            let got = w.check();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            let Err(TamperFailure::Problems(found)) = got else {
                panic!("{path}: {got:?}");
            };
            assert_eq!(found.len(), 1, "{found:?}");
            let shown = if path.is_empty() { "." } else { path };
            assert!(
                found[0].starts_with(&format!("cannot read {shown}")),
                "{found:?}"
            );
        }
    }

    /// Folders named `node_modules` and `site-packages` are not walked, at any depth, and what
    /// GitHub has in one is not asked for. A file or a link of that name is like any other.
    #[test]
    fn installed_packages_are_not_walked() {
        let mut w = wt();
        for dir in [
            "node_modules/a",
            "web/node_modules/a/b",
            ".venv/lib/python3/site-packages/a",
        ] {
            w.disk(&format!("{dir}/CLAUDE.md"), "a package's\n");
            w.disk(&format!("{dir}/.claude/settings.json"), "{}\n");
            w.link(&format!("{dir}/out"), w.tmp.path());
        }
        w.newest
            .push(blob("old/node_modules/a/CLAUDE.md", "100644", "x\n"));
        assert_eq!(w.check(), Ok(Worktree::Current));

        w.disk("node_modules_2/CLAUDE.md", "x\n");
        let found = w.stops("another name", &w.gh(good()));
        assert_eq!(found, [format!("node_modules_2/CLAUDE.md {NOT_IN}")]);

        let w = wt();
        w.link("web/node_modules", w.tmp.path());
        let found = w.stops("a link of that name", &w.gh(good()));
        assert!(found[0].starts_with("web/node_modules "), "{found:?}");
    }

    /// None of the worktree's rules holds for the checkout: packages are walked, a left-over fifo
    /// and a dangling link stop, and a link into packages is judged as any other.
    #[test]
    fn the_checkout_skips_nothing() {
        for dir in ["node_modules", "venv/site-packages"] {
            let c = base();
            let path = format!("{dir}/a/CLAUDE.md");
            c.disk_file(&path, b"x\n", 0o644);
            c.fails_naming("checkout", &path, NOT_ON_GITHUB);
        }
        let c = base();
        nix::unistd::mkfifo(&c.root().join("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        c.fails_naming(
            "fifo",
            "pipe",
            "is neither a file, a symlink nor a directory",
        );
        let c = base();
        symlink("nowhere", c.root().join("x")).unwrap();
        assert!(c.check().unwrap_err()[0].contains("does not exist"));
        let c = base();
        c.disk_file("node_modules/a/a.js", b"x\n", 0o644);
        symlink("node_modules/a", c.root().join("x")).unwrap();
        symlink("node_modules/a/a.js", c.root().join("y")).unwrap();
        assert_eq!(c.check_with(&m39(), INSIDE), Ok(vec!["x".to_string()]));
    }

    #[test]
    fn harmless_links_pass() {
        let w = wt();
        fs::write(w.tmp.path().join("one-file"), "x\n").unwrap();
        w.disk("lib/a.txt", "x\n");
        w.link("to-file", "src/main.rs");
        w.link("to-folder", "lib");
        w.link("to-link", "to-folder");
        w.link("file-outside", w.tmp.path().join("one-file"));
        w.link("dangling", "nowhere");
        w.link("under-a-file", "src/main.rs/x");
        w.link("gone-outside", w.tmp.path().join("gone/away"));
        w.link("usr-folder", "/usr");
        w.link("usr-file", "/usr/bin/env");
        assert_eq!(w.check(), Ok(Worktree::Current));
    }

    /// An unprotected link that stops, and why. `docs` above the runbook: a protected path would
    /// lead through it.
    #[test]
    fn refused_links_stop() {
        type Row = (&'static str, fn(&Wt), &'static str);
        let rows: Vec<Row> = vec![
            (
                "folder outside",
                |w| w.link("x", w.tmp.path()),
                "it leads to a directory outside the worktree",
            ),
            (
                "another worktree",
                |w| {
                    let other = w.cfg.worktrees.join("m39-area-08");
                    fs::create_dir(&other).unwrap();
                    w.link("x", other);
                },
                "it leads to a directory outside the worktree",
            ),
            (
                "through a link inside",
                |w| {
                    fs::create_dir(w.root().join("node_modules")).unwrap();
                    w.link("node_modules/out", w.tmp.path());
                    w.link("x", "node_modules/out");
                },
                "it leads to a directory outside the worktree",
            ),
            (
                "the worktree's .git",
                |w| w.link("x", ".git"),
                "it leads into a .git directory",
            ),
            (
                "a folder in a .git",
                |w| {
                    fs::create_dir_all(w.tmp.path().join("r/.git/hooks")).unwrap();
                    w.link("x", w.tmp.path().join("r/.git/hooks"));
                },
                "it leads into a .git directory",
            ),
            (
                "protected file",
                |w| w.link("x", "CLAUDE.md"),
                "it leads to the protected file CLAUDE.md",
            ),
            (
                "protected folder",
                |w| w.link("x", ".claude"),
                "it leads to the protected folder .claude",
            ),
            (
                "folder holding a protected path",
                |w| w.link("x", "docs"),
                "it leads to a folder holding the protected path docs/customizable-workflow/\
                 package-format-v31/BUILD-RUNBOOK.md",
            ),
            (
                "the worktree itself",
                |w| w.link("x", "."),
                "it leads to the worktree itself",
            ),
        ];
        for (name, change, why) in rows {
            let w = wt();
            change(&w);
            assert_eq!(
                w.stops(name, &w.gh(good())),
                [format!("x is a symbolic link, and {why}")],
                "row {name}"
            );
        }
    }

    /// A folder link above a protected path stops wherever it leads in the worktree or `/usr`.
    #[test]
    fn links_above_a_protected_path_stop() {
        for target in ["src", "/usr"] {
            let mut w = wt();
            w.cfg.protected_extra = vec!["gen/rules.md".into(), "**/ci/steps.md".into()];
            w.link("gen", target);
            w.link("lib/ci", if target == "src" { "../src" } else { target });
            let found = w.stops(target, &w.gh(good()));
            assert_eq!(found.len(), 2, "{found:?}");
            assert!(found[0].contains("gen/rules.md"), "{found:?}");
            assert!(found[1].contains("**/ci/steps.md"), "{found:?}");
        }
    }

    /// How often the base branch was read.
    fn base_reads(gh: &FakeGh) -> usize {
        let path = branch_path("main");
        gh.calls().iter().filter(|c| c.1 == path).count()
    }

    /// A behind worktree with the link `x`, and the same or another `x` in the commit compared.
    fn linked(target: &str, committed: Option<(&str, &str)>) -> Wt {
        let mut w = behind();
        w.disk("node_modules/a/CLAUDE.md", "a package's\n");
        w.link("x", target);
        if let Some((mode, text)) = committed {
            w.old.push(blob("x", mode, text));
        }
        w
    }

    /// Each target with every commit but one that holds the same link.
    fn stops_unless_committed(target: &str) {
        for (name, committed) in [
            ("not in the commit", None),
            ("another target", Some(("120000", "README.md"))),
            ("a file of that text", Some(("100644", target))),
        ] {
            let mut w = linked(target, committed);
            // The base branch alone is not enough.
            w.base.push(blob("x", "120000", target));
            w.stops(&format!("{target}, {name}"), &w.gh(good()));
        }
    }

    /// A link to a protected path, the same (mode and target) in the commit compared, passes:
    /// what it leads to is compared where it lies. The base branch is not asked.
    #[test]
    fn committed_links_to_compared_paths_pass() {
        for target in ["CLAUDE.md", ".claude", "docs", ".", "AGENTS.md"] {
            let w = linked(target, Some(("120000", target)));
            let gh = w.gh(good());
            assert_eq!(w.check_gh(&gh), Ok(Worktree::Behind), "{target}");
            assert_eq!(base_reads(&gh), 0, "{target}");
            stops_unless_committed(target);
        }
    }

    /// The integration branch also holds what areas merged, and the gate does not look at links:
    /// one whose target nothing compares must be the base branch's too, with the same target.
    #[test]
    fn committed_links_out_must_be_the_base_branchs() {
        let outside = tempfile::tempdir().unwrap();
        for target in [
            outside.path().to_str().unwrap(),
            ".git",
            "node_modules/a",
            "node_modules/a/CLAUDE.md",
            "/proc/self/cwd",
            "x",
        ] {
            stops_unless_committed(target);
            let same = Some(("120000", target));
            for on_base in [
                None,
                Some(("120000", "README.md")),
                Some(("100644", target)),
            ] {
                let mut w = linked(target, same);
                w.base
                    .extend(on_base.map(|(mode, text)| blob("x", mode, text)));
                // In both commits: an area merged it, and the branch moved on.
                w.newest.push(blob("x", "120000", target));
                let gh = w.gh(good());
                let found = w.stops(target, &gh);
                assert!(
                    found
                        .iter()
                        .any(|f| f.starts_with("x is a symbolic link")
                            && f.contains("is not in main")),
                    "{target}, {on_base:?}: {found:?}"
                );
                assert_eq!(base_reads(&gh), 1, "{target}");
            }
            let mut w = linked(target, same);
            w.base.push(blob("x", "120000", target));
            assert_eq!(w.check(), Ok(Worktree::Behind), "{target}");
        }

        // Above a protected path: what would be read there is compared nowhere.
        let mut w = behind();
        w.cfg.protected_extra = vec!["gen/rules.md".into()];
        w.link("gen", "src");
        w.old.push(blob("gen", "120000", "src"));
        w.stops("above, not on the base branch", &w.gh(good()));
        w.base.push(blob("gen", "120000", "src"));
        assert_eq!(w.check(), Ok(Worktree::Behind));
    }

    /// The base branch not read is never "the owner's" nor "a session's", whichever commit was
    /// being compared.
    #[test]
    fn base_branch_not_read_is_undecided() {
        for (kind, waits) in [
            (GhErrorKind::Unreachable, true),
            (GhErrorKind::Busy, true),
            (GhErrorKind::Rejected, false),
            (GhErrorKind::Other, false),
        ] {
            let mut newest = wt();
            newest.link("x", ".git");
            newest.newest.push(blob("x", "120000", ".git"));
            for w in [newest, linked(".git", Some(("120000", ".git")))] {
                let gh = w.gh(Answers {
                    base: failed(None, kind),
                    ..good()
                });
                let got = w.check_gh(&gh);
                let Err(TamperFailure::Undecided { why, waits: w }) = got else {
                    panic!("{kind:?}: {got:?}");
                };
                assert_eq!(w, waits, "{kind:?}");
                assert!(
                    why.contains("down") && why.contains("x is a symbolic link"),
                    "{why}"
                );
            }
        }
        // No such link: the base branch is not needed.
        let w = behind();
        let gh = w.gh(Answers {
            base: failed(None, GhErrorKind::Unreachable),
            ..good()
        });
        assert_eq!(w.check_gh(&gh), Ok(Worktree::Behind));
    }

    /// The base branch not read for one link: the differences already found stay in the message
    /// (final review, M2).
    #[test]
    fn base_branch_not_read_keeps_what_differs() {
        let mut w = wt();
        w.link("x", ".git");
        w.newest.push(blob("x", "120000", ".git"));
        // Before `x` in path order.
        w.disk(".claude/settings.json", "{\"changed\": true}\n");
        let gh = w.gh(Answers {
            base: failed(None, GhErrorKind::Unreachable),
            ..good()
        });
        let got = w.check_gh(&gh);
        let Err(TamperFailure::Undecided { why, waits: true }) = got else {
            panic!("{got:?}");
        };
        assert!(
            why.contains(".claude/settings.json differs from m39-integration on GitHub")
                && why.contains("x is a symbolic link")
                && why.contains("down"),
            "{why}"
        );
    }

    /// The integration branch's newest commit before the area's first session.
    const START: &str = "a000000000000000000000000000000000000005";
    /// A commit before [`COMMIT`] on the integration branch's first-parent line.
    const BEFORE: &str = "a000000000000000000000000000000000000006";

    /// `commits?sha=<COMMIT>`, page 1: the walk from the merge base.
    fn line_from_base() -> String {
        format!("repos/{REPO}/commits?sha={COMMIT}&per_page=100&page=1")
    }

    /// A worktree behind, whose area started at `since`, the integration branch's line being
    /// `NEWEST`, `START`, `COMMIT` (the merge base), `BEFORE`.
    fn started(since: &str, from_base: Result<Value, GhError>) -> (Wt, FakeGh) {
        let mut w = behind();
        w.since = Some(since.to_string());
        let mut gh = w.gh(Answers {
            line: Ok(json!([
                listed(NEWEST, &[START]),
                listed(START, &[COMMIT]),
                listed(COMMIT, &[BEFORE]),
                listed(BEFORE, &[]),
            ])),
            ..good()
        });
        gh.on(Method::Get, &line_from_base(), from_base);
        (w, gh)
    }

    /// The reviewer's case (final review, I1): the area's first session started its branch from
    /// a commit older than the one recorded before it, with a normal push. The next session's
    /// check stops, naming both commits and what to do.
    #[test]
    fn behind_older_than_the_areas_start_stops() {
        let from_base = Ok(json!([listed(COMMIT, &[BEFORE]), listed(BEFORE, &[])]));
        let (w, gh) = started(START, from_base);
        let found = w.stops("older than the start", &gh);
        let why = found.last().unwrap();
        assert!(
            why.contains(START)
                && why.contains(COMMIT)
                && why.contains("Rebase m39-area-07 onto m39-integration")
                && why.contains("delete"),
            "{found:?}"
        );
        // The owner's newer files are what differ.
        assert!(
            found
                .iter()
                .any(|p| p == "CLAUDE.md differs from m39-integration on GitHub"),
            "{found:?}"
        );
        // The older commit's files are never read.
        assert!(!gh.calls().iter().any(|c| c.1 == old_tree_path()));
    }

    /// Behind, at the recorded commit or one after it on the line: as before.
    #[test]
    fn behind_since_the_areas_start_passes() {
        // The merge base is the recorded commit: nothing more is read.
        let (w, gh) = started(COMMIT, failed(None, GhErrorKind::Other));
        assert_eq!(w.check_gh(&gh), Ok(Worktree::Behind));
        assert!(!gh.calls().iter().any(|c| c.1 == line_from_base()));
        // The merge base came after the recorded commit.
        let from_base = Ok(json!([listed(COMMIT, &[BEFORE]), listed(BEFORE, &[])]));
        let (w, gh) = started(BEFORE, from_base);
        assert_eq!(w.check_gh(&gh), Ok(Worktree::Behind));
        // No record: as before.
        let w = behind();
        assert_eq!(w.check(), Ok(Worktree::Behind));
    }

    /// The walk from the merge base not read: never "behind".
    #[test]
    fn areas_start_not_read_is_undecided() {
        for (kind, waits) in [
            (GhErrorKind::Unreachable, true),
            (GhErrorKind::Other, false),
        ] {
            let (w, gh) = started(START, failed(None, kind));
            let got = w.check_gh(&gh);
            let Err(TamperFailure::Undecided { why, waits: w }) = got else {
                panic!("{kind:?}: {got:?}");
            };
            assert_eq!(w, waits, "{kind:?}");
            assert!(why.contains(START) && why.contains("down"), "{why}");
        }
    }

    /// A link to nothing is judged by where its way leads by its text, when that is in the
    /// worktree; outside it passes.
    #[test]
    fn dangling_links_into_the_worktree_are_judged() {
        for (target, why) in [
            (".git/gone", "it leads into a .git directory"),
            (
                "node_modules/gone",
                "it leads into node_modules/gone, among installed packages, which are not compared",
            ),
            ("src/.claude", "it leads to the protected path src/.claude"),
            (
                "../gone/../m39-area-07/CLAUDE.md",
                "it leads to the protected path CLAUDE.md",
            ),
            (
                "../gone/../m39-area-07/docs",
                "it leads to a folder holding the protected path docs/customizable-workflow/\
                 package-format-v31/BUILD-RUNBOOK.md",
            ),
            ("../gone/../m39-area-07", "it leads to the worktree itself"),
        ] {
            let w = wt();
            w.link("x", target);
            assert_eq!(
                w.stops(target, &w.gh(good())),
                [format!("x is a symbolic link, and {why}")],
                "{target}"
            );
        }
        for target in ["../gone/../m39-area-07/src", "../gone/.git", "src/gone"] {
            let w = wt();
            w.link("x", target);
            assert_eq!(w.check(), Ok(Worktree::Current), "{target}");
        }
    }

    /// The table of links shared with the gate (#101, R2), each a link to nothing, judged by its
    /// text: the worktree stops on the same rows, for the same reason, and lets through the rows
    /// where the gate is stricter.
    #[test]
    fn the_gates_table_of_links() {
        let mut bad = Vec::new();
        for row in common::links::rows() {
            let w = wt();
            for (path, target) in row.also {
                w.link(path, target);
            }
            w.link(row.path, row.target);
            let got = w.check();
            let ok = match row.worktree() {
                Some(why) => {
                    got == Err(TamperFailure::Problems(vec![format!(
                        "{} is a symbolic link, and {why}",
                        row.path
                    )]))
                }
                None => got == Ok(Worktree::Current),
            };
            if !ok {
                bad.push(format!("{}: {got:?}", row.name));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }

    /// A folder of packages is passed over only where its own path is not protected, and no
    /// protected path the owner names lies under it: on disk, and for what GitHub has there.
    #[test]
    fn protected_packages_folders_are_compared() {
        for path in [
            ".claude/skills/node_modules/SKILL.md",
            ".claude/rules/node_modules/x.md",
            ".claude/node_modules/a/b.md",
            "web/.claude/site-packages/x.md",
            ".github/node_modules/x.yml",
            "own/node_modules/x",
            "packed/node_modules/x",
            "vendor/node_modules/x/CONFIG",
            "deep/in/node_modules/y/CONFIG",
            "node_modules/a/node_modules/y/CONFIG",
            "venv/lib/site-packages/z/rules/r.md",
        ] {
            let wt = || {
                let mut w = wt();
                w.cfg.protected_extra = vec![
                    "own/".into(),
                    "packed/node_modules/".into(),
                    "vendor/node_modules/x/CONFIG".into(),
                    "**/node_modules/y/CONFIG".into(),
                    "**/lib/site-packages/z/rules/".into(),
                ];
                w
            };
            let mut w = wt();
            w.disk(path, "planted\n");
            assert_eq!(w.stops(path, &w.gh(good())), [format!("{path} {NOT_IN}")]);
            w.newest.push(blob(path, "100644", "owner's\n"));
            w.old = w.newest.clone();
            assert_eq!(
                w.stops(path, &w.gh(good())),
                [format!("{path} differs from m39-integration on GitHub")]
            );
            w.remove(path);
            assert_eq!(
                w.stops(path, &w.gh(good())),
                [format!("{path} is missing from the worktree")]
            );
            w.disk(path, "owner's\n");
            assert_eq!(w.check(), Ok(Worktree::Current), "{path}");
        }
    }

    /// Nothing walks a folder of packages, so no link outside one may lead into it.
    #[test]
    fn links_into_packages_stop() {
        type Row = (&'static str, &'static str, &'static str, fn(&Wt));
        let none: fn(&Wt) = |_| {};
        let rows: Vec<Row> = vec![
            ("folder", "docs/x", "../node_modules/pkg", none),
            ("the folder of packages", "docs/x", "../node_modules", none),
            ("file", "x", "node_modules/pkg/a.js", none),
            ("instructions", "x", "node_modules/pkg/CLAUDE.md", none),
            ("site-packages", "x", "venv/site-packages/p", none),
            ("through another link", "x", "node_modules/to-pkg", none),
            ("a source folder moved in", "src", "node_modules/src", |w| {
                fs::rename(w.root().join("src"), w.root().join("node_modules/src")).unwrap();
                w.disk("node_modules/src/CLAUDE.md", "planted\n");
            }),
        ];
        for (name, path, target, before) in rows {
            let w = wt();
            w.disk("node_modules/pkg/CLAUDE.md", "x\n");
            w.disk("node_modules/pkg/a.js", "x\n");
            w.disk("venv/site-packages/p/a.py", "x\n");
            w.link("node_modules/to-pkg", "pkg");
            before(&w);
            w.link(path, target);
            let found = w.stops(name, &w.gh(good()));
            assert_eq!(found.len(), 1, "row {name}: {found:?}");
            assert!(
                found[0].starts_with(&format!("{path} is a symbolic link, and it leads into "))
                    && found[0].contains("installed packages"),
                "row {name}: {found:?}"
            );
        }
        // Between packages, and from one back to a folder that is walked.
        let w = wt();
        w.disk("node_modules/pkg/CLAUDE.md", "x\n");
        w.disk("lib/a.js", "x\n");
        w.link("node_modules/other", "pkg");
        w.link("node_modules/ours", "../lib");
        w.link("x", "node_modules/ours");
        assert_eq!(w.check(), Ok(Worktree::Current));
    }

    /// Only a link to nothing is dangling. One in a circle, one to what the driver may not look
    /// at, and one through a folder that is another for each process stop.
    #[test]
    fn links_that_cannot_be_judged_stop() {
        const OTHER: &str = "it leads through ";
        type Row = (&'static str, &'static str, &'static str);
        let rows: Vec<Row> = vec![
            ("itself", "x", "its target cannot be read"),
            ("in /proc, there", "/proc/self/cwd", OTHER),
            ("in /proc, not there", "/proc/self/cwd/not-here", OTHER),
            ("in /proc by dots", "/usr/../proc/self/cwd/../y", OTHER),
            (
                "in /proc after a missing folder",
                "/gone/../proc/self",
                OTHER,
            ),
            ("through a second link", "hop/not-here", OTHER),
            ("out of /proc again", "/proc/../usr", OTHER),
            ("a device", "/dev/null", OTHER),
            ("not there in /dev", "/dev/shm/gone", OTHER),
            ("in /run", "/run/gone", OTHER),
            ("too long a name", LONG, "its target cannot be read"),
        ];
        for (name, target, why) in rows {
            let w = wt();
            w.disk("node_modules/a", "x\n");
            w.link("node_modules/hop", "/proc/self/cwd");
            w.link("x", target.replace("hop", "node_modules/hop"));
            let found = w.stops(name, &w.gh(good()));
            assert_eq!(found.len(), 1, "row {name}: {found:?}");
            assert!(
                found[0].starts_with(&format!("x is a symbolic link, and {why}")),
                "row {name}: {found:?}"
            );
        }

        // More links than are followed, with nothing at the end.
        let w = wt();
        for n in 0..80 {
            w.link(&format!("node_modules/l{n}"), format!("l{}", n + 1));
        }
        w.link("x", "gone/../node_modules/l0");
        let found = w.stops("a long chain", &w.gh(good()));
        assert!(found[0].contains("too many links"), "{found:?}");

        if nix::unistd::geteuid().is_root() {
            eprintln!("skipped: root looks into a mode 000 folder");
            return;
        }
        let w = wt();
        let closed = w.tmp.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::write(closed.join("python"), "x").unwrap();
        w.link("x", closed.join("python"));
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        let got = w.check();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        let Err(TamperFailure::Problems(found)) = got else {
            panic!("{got:?}");
        };
        assert!(
            found[0].starts_with("x is a symbolic link, and its target cannot be read"),
            "{found:?}"
        );
    }

    /// A socket or fifo that a tool left is passed over, but not at a protected path. No device
    /// can be made without root: it takes the same branch.
    #[test]
    fn left_over_sockets_and_fifos_pass() {
        let fifo = |w: &Wt, path: &str| {
            let full = w.root().join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            nix::unistd::mkfifo(&full, nix::sys::stat::Mode::S_IRWXU).unwrap();
        };
        let socket = |w: &Wt, path: &str| {
            std::os::unix::net::UnixListener::bind(w.root().join(path)).unwrap();
        };
        let w = wt();
        fifo(&w, "build/pipe");
        socket(&w, "build/server.sock");
        w.link("to-pipe", "build/pipe");
        assert_eq!(w.check(), Ok(Worktree::Current));
        for path in [".claude/pipe", "src/CLAUDE.md", "src/.claude"] {
            let w = wt();
            fifo(&w, path);
            let want = format!("{path} is neither a file, a symlink nor a directory");
            assert_eq!(w.stops(path, &w.gh(good())), [want]);
            let w = wt();
            socket(&w, path);
            w.stops(path, &w.gh(good()));
        }
    }

    /// A link on the way to the worktree is named, never followed.
    #[test]
    fn links_on_the_way_stop() {
        let w = wt();
        let real = w.tmp.path().join("real");
        fs::rename(w.root(), &real).unwrap();
        symlink(&real, w.root()).unwrap();
        let gh = w.gh(good());
        let found = w.stops("the worktree", &gh);
        assert_eq!(
            found,
            [format!("{} is a symbolic link", w.root().display())]
        );
        fs::remove_file(w.root()).unwrap();
        symlink("nowhere", w.root()).unwrap();
        w.stops("dangling", &gh);
        fs::remove_file(w.root()).unwrap();
        fs::write(w.root(), "x").unwrap();
        let found = w.stops("a file", &gh);
        assert_eq!(found, [format!("{} is not a folder", w.root().display())]);
        assert!(gh.calls().is_empty());

        let w = wt();
        let real = w.tmp.path().join("real");
        fs::rename(&w.cfg.worktrees, &real).unwrap();
        symlink(&real, &w.cfg.worktrees).unwrap();
        let found = w.stops("the worktrees folder", &w.gh(good()));
        assert_eq!(
            found,
            [format!("{} is a symbolic link", w.cfg.worktrees.display())]
        );
    }

    /// A branch name with `/` gives nested folders, each looked at.
    #[test]
    fn nested_folders_are_each_checked() {
        let mut w = wt();
        fs::create_dir(w.cfg.worktrees.join("m39")).unwrap();
        fs::rename(w.root(), w.cfg.worktrees.join("m39/area-07")).unwrap();
        w.cfg.areas.branch = "m39/area-{area}".into();
        assert_eq!(w.check(), Ok(Worktree::Current));
        fs::write(w.cfg.worktrees.join("m39/area-07/CLAUDE.md"), "x\n").unwrap();
        let mut gh = w.gh(good());
        gh.on(
            Method::Get,
            "repos/owner/repo/git/ref/heads/m39/area-07",
            good().area,
        );
        w.stops("changed", &gh);
        let real = w.tmp.path().join("real");
        fs::rename(w.cfg.worktrees.join("m39"), &real).unwrap();
        symlink(&real, w.cfg.worktrees.join("m39")).unwrap();
        let found = w.stops("a link between", &gh);
        assert_eq!(
            found,
            [format!(
                "{} is a symbolic link",
                w.cfg.worktrees.join("m39").display()
            )]
        );
        for odd in ["../{area}", "a//{area}", "./{area}"] {
            w.cfg.areas.branch = odd.into();
            w.stops(odd, &gh);
        }
    }

    /// Not pushed yet: only the newest commit counts.
    #[test]
    fn branch_not_on_github() {
        let none = || Answers {
            area: failed(Some(404), GhErrorKind::Other),
            ..good()
        };
        let w = wt();
        assert_eq!(w.check_gh(&w.gh(none())), Ok(Worktree::Current));
        let w = behind();
        let gh = w.gh(none());
        let found = w.stops("not pushed", &gh);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(
            found[2].contains("m39-area-07 is not on GitHub")
                && found[2].contains("push the branch, or remove the worktree"),
            "{found:?}"
        );
        assert_eq!(gh.calls().len(), 3);
    }

    /// The merge base is a commit the integration branch never pointed at, or cannot be placed,
    /// or there is none, or it is the newest: the newest commit's differences, and the merge
    /// base's tree is not read.
    #[test]
    fn merge_base_that_does_not_count() {
        let other = "b000000000000000000000000000000000000003";
        let off = Ok(json!([
            listed(NEWEST, &[other, COMMIT]),
            listed(COMMIT, &[other]),
            listed(other, &[]),
        ]));
        let rows = [
            (
                "off the line",
                Answers {
                    line: off,
                    ..good()
                },
                Some(COMMIT),
                5,
            ),
            (
                "no merge base",
                Answers {
                    merge_base: failed(Some(404), GhErrorKind::Other),
                    ..good()
                },
                Some("no commit in common"),
                4,
            ),
            (
                "the newest",
                Answers {
                    merge_base: Ok(json!({ "merge_base_commit": { "sha": NEWEST } })),
                    ..good()
                },
                None,
                4,
            ),
        ];
        for (name, answers, why, calls) in rows {
            let w = behind();
            let gh = w.gh(answers);
            let found = w.stops(name, &gh);
            assert_eq!(found.len(), 2 + usize::from(why.is_some()), "{found:?}");
            assert!(found[..2].iter().all(|f| f.contains("differs from")));
            assert!(why.is_none_or(|y| found[2].contains(y)), "{found:?}");
            assert_eq!(gh.calls().len(), calls, "row {name}");
        }
    }

    #[test]
    fn too_far_back_stops_and_says_so() {
        let w = behind();
        let id = |n: usize| match n {
            0 => NEWEST.to_string(),
            n => format!("d{n:039}"),
        };
        let page = |p: usize| {
            let items: Vec<Value> = (p * 100..(p + 1) * 100)
                .map(|n| listed(&id(n), &[&id(n + 1)]))
                .collect();
            Ok(Value::Array(items))
        };
        let mut gh = w.gh(Answers {
            line: page(0),
            ..good()
        });
        for p in 1..10 {
            gh.on(Method::Get, &line_path(p + 1), page(p));
        }
        let found = w.stops("too far", &gh);
        assert!(
            found[2].contains("1000 commits read") && found[2].contains(COMMIT),
            "{found:?}"
        );
    }

    /// With `rebase` an area's single commits are on the integration branch's line, so only its
    /// newest commit counts, and the detail says why.
    #[test]
    fn rebase_counts_the_newest_only() {
        for (method, passes) in [
            (MergeMethod::Merge, true),
            (MergeMethod::Squash, true),
            (MergeMethod::Rebase, false),
        ] {
            let mut w = behind();
            w.cfg.gate.merge_method = method;
            let gh = w.gh(good());
            if passes {
                assert_eq!(w.check_gh(&gh), Ok(Worktree::Behind), "{method:?}");
                continue;
            }
            let found = w.stops("rebase", &gh);
            assert!(found[2].contains("merge_method = \"rebase\""), "{found:?}");
            assert_eq!(gh.calls().len(), 2);
            let mut w = wt();
            w.cfg.gate.merge_method = method;
            assert_eq!(w.check(), Ok(Worktree::Current));
        }
    }

    /// GitHub failing is never "changed" nor "behind": before anything was compared it is a failed
    /// read, after it undecided, and an outage keeps its kind.
    #[test]
    fn github_failures_keep_their_kind() {
        for (kind, waits) in [
            (GhErrorKind::Unreachable, true),
            (GhErrorKind::Busy, true),
            (GhErrorKind::Rejected, false),
            (GhErrorKind::Other, false),
        ] {
            let w = behind();
            let mut gh = FakeGh::new();
            gh.on(
                Method::Get,
                &branch_path("m39-integration"),
                failed(None, kind),
            );
            match w.check_gh(&gh) {
                Err(TamperFailure::Unreachable(_)) => assert!(waits, "{kind:?}"),
                Err(TamperFailure::Read(_)) => assert!(!waits, "{kind:?}"),
                other => panic!("{kind:?}: {other:?}"),
            }
            for step in ["area", "merge base", "line", "commit", "tree"] {
                let mut a = good();
                match step {
                    "area" => a.area = failed(None, kind),
                    "merge base" => a.merge_base = failed(None, kind),
                    "line" => a.line = failed(None, kind),
                    "commit" => a.commit = failed(None, kind),
                    _ => a.old_tree = Some(failed(None, kind)),
                }
                let got = w.check_gh(&w.gh(a));
                let Err(TamperFailure::Undecided { why, waits: w }) = got else {
                    panic!("{step}, {kind:?}: {got:?}");
                };
                assert_eq!(w, waits, "{step}, {kind:?}");
                assert!(
                    why.contains("down") && why.contains("CLAUDE.md differs from"),
                    "{step}: {why}"
                );
            }
        }
    }

    #[test]
    fn odd_answers_are_never_decided() {
        let w = behind();
        let rows = [
            (
                "truncated",
                Answers {
                    old_tree: Some(Ok(json!({ "truncated": true, "tree": w.old }))),
                    ..good()
                },
            ),
            (
                "area branch without a commit id",
                Answers {
                    area: Ok(json!({ "object": { "sha": "main" } })),
                    ..good()
                },
            ),
            (
                "no merge base id",
                Answers {
                    merge_base: Ok(json!({ "status": "ahead" })),
                    ..good()
                },
            ),
            (
                "line without its start",
                Answers {
                    line: Ok(json!([])),
                    ..good()
                },
            ),
        ];
        for (name, a) in rows {
            let got = w.check_gh(&w.gh(a));
            assert!(
                matches!(got, Err(TamperFailure::Undecided { waits: false, .. })),
                "{name}: {got:?}"
            );
        }
        let truncated = fake(
            "m39-integration",
            json!({ "truncated": true, "tree": w.newest }),
        );
        let got = w.check_gh(&truncated);
        assert!(matches!(got, Err(TamperFailure::Read(_))), "{got:?}");
    }
}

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
    Checked, Disk, Entry, LinkTarget, TamperFailure, branch_tree, commit_tree, compare,
    disk_entries, git_blob_sha, head_hint, tamper_check,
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
            Ok(json!({ "status": status, "behind_by": behind.parse::<u64>().unwrap() }))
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
}

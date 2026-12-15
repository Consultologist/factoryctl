//! The git repositories found in the persistent folders (`[home] binds`), whose `.git` the root
//! step fingerprints so that no session can leave a hook in one for a later session.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use factoryctl::fingerprint::{Fingerprint, Sources, collect, compare};
use factoryctl::service::repos::{
    MAX_SEARCH_DEPTH, MAX_SEARCH_ENTRIES, find_repositories, find_repositories_limited,
};
use factoryctl::service::root_step::{Baseline, RootDecision, RootInputs, decide};

/// The build user's home in a temporary folder, with `~/Projects` as the one bind.
struct Home {
    tmp: tempfile::TempDir,
}

impl Home {
    fn new() -> Home {
        nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o022));
        let h = Home {
            tmp: tempfile::tempdir().unwrap(),
        };
        fs::create_dir_all(h.bind()).unwrap();
        h
    }
    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }
    fn bind(&self) -> PathBuf {
        self.home().join("Projects")
    }
    fn checkout(&self) -> PathBuf {
        self.bind().join("co")
    }
    fn worktrees(&self) -> PathBuf {
        self.bind().join("wt")
    }
    /// A repository at `rel` below the bind: a `.git` folder with a config.
    fn repo(&self, rel: &str) -> PathBuf {
        let path = self.bind().join(rel);
        fs::create_dir_all(path.join(".git/hooks")).unwrap();
        fs::write(path.join(".git/config"), "[core]\n").unwrap();
        path
    }
    fn find(&self) -> Result<Vec<PathBuf>, Vec<String>> {
        find_repositories(&[self.bind()], &self.checkout(), &self.worktrees())
    }
    /// A worktree as `git worktree add` makes one: a folder of the worktrees folder holding a
    /// `.git` file.
    fn worktree(&self, name: &str) -> PathBuf {
        let path = self.worktrees().join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(".git"), "gitdir: /x\n").unwrap();
        path
    }
}

fn joined(errors: &[String]) -> String {
    errors.join("\n")
}

/// The errors of a search that must fail, each checked to name `path` and hold `why`.
fn refused(h: &Home, path: &Path, why: &str) {
    let errors = h.find().expect_err("must be refused");
    let shown = path.display().to_string();
    assert!(
        errors.iter().any(|e| e.contains(&shown) && e.contains(why)),
        "{shown} / {why}: {}",
        joined(&errors)
    );
}

#[test]
fn repositories_found() {
    let h = Home::new();
    let want = vec![
        h.repo("a"),
        h.repo("a/inner"),
        h.repo("b/c"),
        h.repo("d/e/f"),
        h.repo(".hidden/x"),
    ];
    // Not repositories: a folder without `.git`, a file.
    fs::create_dir_all(h.bind().join("plain/folder")).unwrap();
    fs::write(h.bind().join("plain/file"), "").unwrap();
    let mut want = want;
    want.sort();
    assert_eq!(h.find().unwrap(), want);
    // The bind itself may be a repository.
    let top = Home::new();
    fs::create_dir_all(top.bind().join(".git")).unwrap();
    assert_eq!(top.find().unwrap(), vec![top.bind()]);
}

/// The search goes to the full depth of each bind: a repository however deep is found.
#[test]
fn deep_repository_found() {
    let h = Home::new();
    let deep = h.repo("a/b/c/d/e/f/g/h");
    assert_eq!(h.find().unwrap(), vec![deep]);
    // A `.git` file deep down is seen too.
    fs::create_dir_all(h.bind().join("p/q/r/s/t")).unwrap();
    fs::write(h.bind().join("p/q/r/s/t/.git"), "gitdir: /x\n").unwrap();
    refused(&h, &h.bind().join("p/q/r/s/t/.git"), "a file");
}

/// Deeper than [`MAX_SEARCH_DEPTH`] folders below a bind is a refusal naming the folder, never
/// a silent cut-off (each folder on the way is held open, never reopened by its path).
#[test]
fn too_deep_refused() {
    let h = Home::new();
    let mut deep = h.bind();
    for _ in 0..=MAX_SEARCH_DEPTH {
        deep.push("d");
    }
    fs::create_dir_all(&deep).unwrap();
    refused(&h, &deep, "deeper than");
}

/// Only the checkout's own `.git` and each worktree's own `.git` are left to the checkout's
/// rules: the rest of the checkout and of the worktrees, and the inside of those `.git` folders,
/// is searched like any folder.
#[test]
fn checkout_and_worktree_git_skipped_not_their_folders() {
    let h = Home::new();
    h.repo("co");
    h.worktree("w1");
    let mut want = vec![
        h.repo("co/tools"),
        h.repo("co/a/b/c/d/nested"),
        h.repo("wt/plain/sub"),
        h.repo("wt/w1/sub"),
        h.repo("other"),
    ];
    // The checkout's `.git` is left to its rules, but what is inside it is searched.
    fs::create_dir_all(h.checkout().join(".git/modules/m/.git")).unwrap();
    want.push(h.checkout().join(".git/modules/m"));
    want.sort();
    assert_eq!(h.find().unwrap(), want);
}

#[test]
fn git_file_outside_worktrees_refused() {
    let h = Home::new();
    let x = h.bind().join("x");
    fs::create_dir_all(&x).unwrap();
    fs::write(x.join(".git"), "gitdir: /elsewhere\n").unwrap();
    refused(&h, &x.join(".git"), "a file");
    // Only a direct child of the worktrees folder may hold a `.git` file.
    for rel in ["co/sub", "wt/w1/sub", "wt"] {
        let h = Home::new();
        h.repo("co");
        h.worktree("w1");
        let folder = h.bind().join(rel);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(".git"), "gitdir: /elsewhere\n").unwrap();
        refused(&h, &folder.join(".git"), "a file");
    }
}

type Plant = fn(&Home) -> PathBuf;

fn write(p: PathBuf, text: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// A folder holding `HEAD` with `objects`, `refs` or `commondir`, whatever their kinds, may be
/// a git dir to git (`is_git_directory` is looser than any check of kinds): refused by names
/// alone, naming the folder, wherever the search goes, inside a `.git` folder too.
#[test]
fn git_dir_by_names_refused() {
    let rows: Vec<(&str, Plant)> = vec![
        ("a bare repository", |h| {
            let b = h.bind().join("b.git");
            fs::create_dir_all(b.join("objects")).unwrap();
            fs::create_dir_all(b.join("refs")).unwrap();
            write(b.join("HEAD"), "ref: refs/heads/main\n");
            b
        }),
        ("(a) objects a link to a folder", |h| {
            let b = h.bind().join("co/sub/a");
            let elsewhere = h.tmp.path().join("objects");
            fs::create_dir_all(&elsewhere).unwrap();
            fs::create_dir_all(b.join("refs")).unwrap();
            write(b.join("HEAD"), "ref: refs/heads/main\n");
            symlink(&elsewhere, b.join("objects")).unwrap();
            b
        }),
        ("(b) HEAD and commondir only", |h| {
            let b = h.bind().join("wt/w1/b");
            write(b.join("HEAD"), "ref: refs/heads/main\n");
            write(b.join("commondir"), "../../co/.git\n");
            b
        }),
        ("(c) objects and refs executable files", |h| {
            let b = h.bind().join("deep/er/still/c");
            write(b.join("HEAD"), "ref: refs/heads/main\n");
            for name in ["objects", "refs"] {
                write(b.join(name), "");
                fs::set_permissions(b.join(name), fs::Permissions::from_mode(0o755)).unwrap();
            }
            b
        }),
        ("(d) HEAD a link", |h| {
            let b = h.bind().join("d");
            fs::create_dir_all(b.join("objects")).unwrap();
            write(b.join("refs/heads/main"), "0\n");
            symlink("refs/heads/main", b.join("HEAD")).unwrap();
            b
        }),
        ("planted in a found repository's .git", |h| {
            let b = h.repo("r").join(".git/foo/bar");
            write(b.join("HEAD"), "ref: refs/heads/main\n");
            write(b.join("commondir"), "../..\n");
            b
        }),
        ("planted in the checkout's .git", |h| {
            let b = h.checkout().join(".git/x");
            write(b.join("HEAD"), "ref: refs/heads/main\n");
            fs::create_dir_all(b.join("refs")).unwrap();
            b
        }),
        ("planted in a worktree admin folder", |h| {
            let b = h.checkout().join(".git/worktrees/w1/y");
            write(b.join("HEAD"), "ref: refs/heads/main\n");
            fs::create_dir_all(b.join("refs")).unwrap();
            b
        }),
        ("a .git's logs holding objects", |h| {
            let b = h.repo("r").join(".git/logs");
            write(b.join("HEAD"), "ref: refs/heads/main\n");
            fs::create_dir_all(b.join("refs")).unwrap();
            fs::create_dir_all(b.join("objects")).unwrap();
            b
        }),
    ];
    let mut failures = Vec::new();
    for (name, plant) in rows {
        let h = Home::new();
        h.repo("co");
        h.worktree("w1");
        let folder = plant(&h);
        let shown = folder.display().to_string();
        match h.find() {
            Ok(found) => failures.push(format!("{name}: accepted, {found:?}")),
            Err(errors) => {
                if !errors
                    .iter()
                    .any(|e| e.contains(&format!("{shown}: holds HEAD")))
                {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    // A folder holding only some of them is not one.
    let h = Home::new();
    fs::create_dir_all(h.bind().join("x/objects")).unwrap();
    fs::create_dir_all(h.bind().join("x/refs")).unwrap();
    write(h.bind().join("y/HEAD"), "");
    assert_eq!(h.find().unwrap(), Vec::<PathBuf>::new());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A `.git/worktrees/<n>` admin folder without a regular-file `commondir` is a git dir of its
/// own to git, with its own `hooks/`: refused, naming it, in every `.git` the search enters.
#[test]
fn admin_folder_without_commondir_refused() {
    let rows: Vec<(&str, Plant)> = vec![
        ("in the checkout's .git", |h| {
            h.checkout().join(".git/worktrees/evil")
        }),
        ("in a found repository's .git", |h| {
            h.repo("r").join(".git/worktrees/evil")
        }),
        ("in a worktree repository's .git", |h| {
            h.repo("wt/full").join(".git/worktrees/evil")
        }),
        ("commondir a folder", |h| {
            let admin = h.checkout().join(".git/worktrees/evil");
            fs::create_dir_all(admin.join("commondir")).unwrap();
            admin
        }),
        ("commondir a link", |h| {
            let admin = h.checkout().join(".git/worktrees/evil");
            fs::create_dir_all(&admin).unwrap();
            write(h.tmp.path().join("cd"), "../..\n");
            symlink(h.tmp.path().join("cd"), admin.join("commondir")).unwrap();
            admin
        }),
    ];
    let mut failures = Vec::new();
    for (name, plant) in rows {
        let h = Home::new();
        h.repo("co");
        let admin = plant(&h);
        write(admin.join("HEAD"), "ref: refs/heads/main\n");
        fs::create_dir_all(admin.join("objects")).unwrap();
        fs::create_dir_all(admin.join("refs")).unwrap();
        write(admin.join("hooks/pre-commit"), "#!/bin/sh\n");
        let want = format!("{}: a worktree admin folder", admin.display());
        match h.find() {
            Ok(found) => failures.push(format!("{name}: accepted, {found:?}")),
            Err(errors) => {
                if !errors.iter().any(|e| e.contains(&want)) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// In `refs/`, the names rule says a branch or tag may be the cause; still a refusal.
#[test]
fn names_rule_in_refs_explained() {
    let h = Home::new();
    let origin = h.repo("r").join(".git/refs/remotes/origin");
    write(origin.join("HEAD"), "ref: refs/remotes/origin/main\n");
    write(origin.join("objects"), "0\n");
    refused(
        &h,
        &origin,
        "a branch or tag named objects, refs or commondir",
    );
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// What git itself makes passes: a clone, with a worktree, and its logs (`logs/` holds `HEAD`
/// and `refs/`) and admin folders (`HEAD` with `commondir`).
#[test]
fn real_git_layout_passes() {
    let h = Home::new();
    let bind = h.bind();
    git(&bind, &["init", "-q", "up"]);
    git(
        &bind.join("up"),
        &["commit", "-q", "--allow-empty", "-m", "x"],
    );
    git(&bind, &["clone", "-q", "up", "co"]);
    fs::create_dir_all(h.worktrees()).unwrap();
    git(
        &h.checkout(),
        &["worktree", "add", "-q", "../wt/w1", "-b", "b1"],
    );
    git(
        &h.worktrees().join("w1"),
        &["commit", "-q", "--allow-empty", "-m", "y"],
    );
    assert_eq!(h.find().unwrap(), vec![bind.join("up")]);
}

#[test]
fn link_not_followed() {
    let h = Home::new();
    // A link to a folder holding a repository is not entered.
    let outside = h.tmp.path().join("outside");
    fs::create_dir_all(outside.join("r/.git")).unwrap();
    symlink(&outside, h.bind().join("l")).unwrap();
    symlink(outside.join("r"), h.bind().join("r")).unwrap();
    assert_eq!(h.find().unwrap(), Vec::<PathBuf>::new());
    // A link named `.git` is refused.
    let x = h.bind().join("x");
    fs::create_dir_all(&x).unwrap();
    symlink(outside.join("r/.git"), x.join(".git")).unwrap();
    refused(&h, &x.join(".git"), "a link");
    // A bind that is a link is refused, never followed.
    let linked = Home::new();
    fs::remove_dir(linked.bind()).unwrap();
    symlink(&outside, linked.bind()).unwrap();
    refused(&linked, &linked.bind(), "cannot open");
}

#[test]
fn unreadable_folder_refused() {
    if nix::unistd::geteuid().is_root() {
        eprintln!("unreadable_folder_refused: skipped as root: root reads any folder");
        return;
    }
    let h = Home::new();
    let locked = h.bind().join("a/locked");
    fs::create_dir_all(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let got = h.find();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let errors = got.expect_err("must be refused");
    assert!(
        errors
            .iter()
            .any(|e| e.contains(&locked.display().to_string())),
        "{}",
        joined(&errors)
    );
    // A missing bind is refused too: it is bound into every session.
    let missing = Home::new();
    fs::remove_dir(missing.bind()).unwrap();
    refused(&missing, &missing.bind(), "cannot open");
}

/// Going over the search's entry limit is a refusal naming the bind, never a silent cut-off.
/// The limit is its own, not the fingerprint's; tested here with a lower one.
#[test]
fn too_many_entries_refused() {
    assert_eq!(MAX_SEARCH_ENTRIES, 1_000_000);
    let h = Home::new();
    // 60 in each of two folders: no folder is over a limit of 100, all of them are.
    for half in ["a", "b"] {
        let many = h.bind().join(half);
        fs::create_dir_all(&many).unwrap();
        for i in 0..60 {
            fs::File::create(many.join(i.to_string())).unwrap();
        }
    }
    let binds = [h.bind()];
    let (co, wt) = (h.checkout(), h.worktrees());
    assert!(find_repositories_limited(&binds, &co, &wt, 200).is_ok());
    let errors = find_repositories_limited(&binds, &co, &wt, 100).expect_err("must be refused");
    let want = format!(
        "the persistent folder {}: more than 100 entries",
        h.bind().display()
    );
    assert!(
        errors.iter().any(|e| e.contains(&want)),
        "{}",
        joined(&errors)
    );
    // One folder alone over the limit: the error names the bind too.
    let one = Home::new();
    let many = one.bind().join("a/many");
    fs::create_dir_all(&many).unwrap();
    for i in 0..120 {
        fs::File::create(many.join(i.to_string())).unwrap();
    }
    let binds = [one.bind()];
    let errors = find_repositories_limited(&binds, &co, &wt, 100).expect_err("must be refused");
    let bind = format!("the persistent folder {}", one.bind().display());
    assert!(
        errors
            .iter()
            .any(|e| e.contains(&bind) && e.contains("more than 100")),
        "{}",
        joined(&errors)
    );
}

/// A minimal template and checkout beside the home, so a whole fingerprint can be collected.
fn sources(h: &Home, repositories: Vec<PathBuf>) -> Sources {
    let template = h.tmp.path().join("template");
    fs::create_dir_all(&template).unwrap();
    let git = h.checkout().join(".git");
    fs::create_dir_all(&git).unwrap();
    Sources {
        template,
        template_owner: nix::unistd::getuid().as_raw(),
        checkouts: vec![h.checkout()],
        home: h.home(),
        repositories,
    }
}

fn now(h: &Home) -> Result<Fingerprint, Vec<String>> {
    collect(&sources(h, h.find()?))
}

/// Review Focus 1: a repository that appears in a bind between two sessions, with a hook, is a
/// change the root step refuses.
#[test]
fn new_repository_in_binds_refused() {
    let h = Home::new();
    h.repo("old");
    let baseline = now(&h).unwrap();
    let new = h.repo("new");
    fs::write(new.join(".git/hooks/pre-commit"), "#!/bin/sh\n").unwrap();
    let after = now(&h).unwrap();
    let changes = compare(&baseline, &after);
    assert!(
        changes.contains(&"repo:Projects/new/.git/hooks/pre-commit (added)".to_string()),
        "{changes:?}"
    );
    let d = decide(RootInputs {
        build: "m39".into(),
        checkout: h.checkout(),
        worktrees: h.worktrees(),
        env_api_key: false,
        above: Ok(vec![]),
        now: Ok(after),
        now_raw: Default::default(),
        baseline: Ok(Some(Baseline {
            fingerprint: baseline,
            nonce: "0".repeat(32),
        })),
        request: Ok(None),
        staged: None,
        staged_path: std::path::PathBuf::from("/home/driver/home-next"),
    });
    match d {
        RootDecision::Refuse(reason) => assert!(
            reason.contains("repo:Projects/new/.git/hooks/pre-commit"),
            "{reason}"
        ),
        other => panic!("not refused: {other:?}"),
    }
}

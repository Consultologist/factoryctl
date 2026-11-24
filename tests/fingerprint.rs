use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use factoryctl::fingerprint::{Entry, Fingerprint, Sources, collect, compare, shown};

/// A build user's home and a checkout under one temporary folder, with the usual files.
struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let f = Fixture {
            tmp: tempfile::tempdir().unwrap(),
        };
        let home = f.home();
        fs::create_dir_all(home.join(".claude/rules")).unwrap();
        fs::write(home.join(".claude.json"), "{}").unwrap();
        fs::write(home.join(".claude/settings.json"), r#"{"a":1}"#).unwrap();
        fs::write(home.join(".claude/rules/style.md"), "be brief").unwrap();
        fs::write(home.join(".gitconfig"), "[user]\n").unwrap();
        let git = f.checkout().join(".git");
        fs::create_dir_all(git.join("hooks")).unwrap();
        fs::write(git.join("config"), "[core]\n").unwrap();
        fs::write(git.join("hooks/pre-commit"), "#!/bin/sh\n").unwrap();
        f
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    fn checkout(&self) -> PathBuf {
        self.tmp.path().join("checkout")
    }

    fn worktree(&self, name: &str) -> PathBuf {
        self.tmp.path().join("worktrees").join(name)
    }

    fn sources(&self) -> Sources {
        let mut checkouts = vec![self.checkout()];
        let worktrees = self.tmp.path().join("worktrees");
        if worktrees.is_dir() {
            let mut names: Vec<_> = fs::read_dir(&worktrees)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            names.sort();
            checkouts.extend(names);
        }
        Sources {
            home: self.home(),
            checkouts,
        }
    }

    fn collect(&self) -> Fingerprint {
        collect(&self.sources()).unwrap()
    }

    fn errors(&self) -> Vec<String> {
        collect(&self.sources()).unwrap_err()
    }
}

/// Writes what a row needs and returns the `.git` file's contents.
type GitdirLine = fn(&Fixture) -> String;
/// Changes the fixture for a row.
type Change = fn(&Fixture);

fn set_mode(p: &Path, mode: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

fn joined(errors: &[String]) -> String {
    errors.join("\n")
}

#[test]
fn same_tree_same_fingerprint() {
    let f = Fixture::new();
    let a = f.collect();
    let b = f.collect();
    assert_eq!(a, b);
    assert!(compare(&a, &b).is_empty());
    // The usual keys are there, prefixed by where they came from.
    for key in [
        "home/.claude.json",
        "home/.claude/settings.json",
        "home/.claude/rules",
        "home/.claude/rules/style.md",
        "home/.gitconfig",
        "checkout/.git/config",
        "checkout/.git/hooks",
        "checkout/.git/hooks/pre-commit",
    ] {
        assert!(a.0.contains_key(key), "{key} missing from {:?}", a.0.keys());
    }
    match &a.0["home/.claude/settings.json"] {
        Entry::File { sha256, .. } => assert_eq!(
            sha256,
            // sha256 of {"a":1}
            "015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862"
        ),
        other => panic!("not a file: {other:?}"),
    }
}

#[test]
fn file_change_detected() {
    let f = Fixture::new();
    let before = f.collect();
    fs::write(f.home().join(".claude/settings.json"), r#"{"a":2}"#).unwrap();
    let after = f.collect();
    assert_eq!(
        compare(&before, &after),
        vec!["home/.claude/settings.json (changed)"]
    );
}

#[test]
fn mode_change_detected() {
    let rows: Vec<(&str, &str, &str)> = vec![
        (
            "a file",
            ".claude/rules/style.md",
            "home/.claude/rules/style.md",
        ),
        ("a folder", ".claude/rules", "home/.claude/rules"),
    ];
    let mut failures = Vec::new();
    for (name, path, key) in rows {
        let f = Fixture::new();
        let before = f.collect();
        set_mode(&f.home().join(path), 0o700);
        let got = compare(&before, &f.collect());
        let want = vec![format!("{key} (changed)")];
        if got != want {
            failures.push(format!("{name}: got {got:?}, want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn added_file_detected() {
    let f = Fixture::new();
    let before = f.collect();
    fs::write(f.home().join(".claude/rules/new.md"), "obey").unwrap();
    assert_eq!(
        compare(&before, &f.collect()),
        vec!["home/.claude/rules/new.md (added)"]
    );
}

#[test]
fn removed_file_detected() {
    let f = Fixture::new();
    let before = f.collect();
    fs::remove_file(f.checkout().join(".git/hooks/pre-commit")).unwrap();
    assert_eq!(
        compare(&before, &f.collect()),
        vec!["checkout/.git/hooks/pre-commit (removed)"]
    );
}

#[test]
fn symlink_not_followed() {
    // A relative link that stays, by its text alone, inside its item is recorded by its target
    // text; its target is fingerprinted where it lies, as part of the item.
    let f = Fixture::new();
    symlink("style.md", f.home().join(".claude/rules/alias.md")).unwrap();
    fs::create_dir_all(f.home().join(".claude/rules/sub")).unwrap();
    symlink("../style.md", f.home().join(".claude/rules/sub/up.md")).unwrap();
    symlink("sub", f.home().join(".claude/rules/folder")).unwrap();
    symlink("sub/../style.md", f.home().join(".claude/rules/back.md")).unwrap();
    fs::create_dir_all(f.home().join(".claude/plugins/p/q")).unwrap();
    fs::write(f.home().join(".claude/plugins/r"), "r").unwrap();
    symlink("../../r", f.home().join(".claude/plugins/p/q/l")).unwrap();
    let got = f.collect();
    for (key, target) in [
        ("home/.claude/rules/alias.md", "style.md"),
        ("home/.claude/rules/sub/up.md", "../style.md"),
        ("home/.claude/rules/folder", "sub"),
        ("home/.claude/rules/back.md", "sub/../style.md"),
        ("home/.claude/plugins/p/q/l", "../../r"),
    ] {
        assert_eq!(
            got.0[key],
            Entry::Link {
                target: target.to_string()
            },
            "{key}"
        );
    }
    assert!(matches!(
        got.0["home/.claude/rules/style.md"],
        Entry::File { .. }
    ));
}

#[test]
fn links_leaving_their_item_refused() {
    let rows: Vec<(&str, &str, &str, &str)> = vec![
        (
            "escaping with ..",
            ".claude/rules/esc",
            "../../x",
            "home/.claude/rules",
        ),
        (
            "absolute, to a root file",
            ".claude/rules/shadow.md",
            "/etc/shadow",
            "home/.claude/rules",
        ),
        (
            "a magic link",
            ".claude/rules/cwd",
            "/proc/self/cwd",
            "home/.claude/rules",
        ),
        (
            "absolute, into the item itself",
            ".claude/rules/abs.md",
            "/home/x/.claude/rules/style.md",
            "home/.claude/rules",
        ),
        (
            "the item folder itself",
            ".claude/rules/self",
            ".",
            "home/.claude/rules",
        ),
        (
            "a .. after a name of its own that is a link",
            ".claude/rules/c.md",
            "lnk/../style.md",
            "home/.claude/rules",
        ),
        (
            "a .. after a name of its own that is a link, one folder up",
            ".claude/rules/sub/e.md",
            "../lnk/../style.md",
            "home/.claude/rules",
        ),
        (
            "a .. after a name of its own that does not exist",
            ".claude/rules/d.md",
            "none/../style.md",
            "home/.claude/rules",
        ),
        (
            "out of the item root's own folder",
            ".claude/plugins/l",
            "../x",
            "home/.claude/plugins",
        ),
        (
            "out of the item and back in",
            ".claude/plugins/l2",
            "../plugins/x",
            "home/.claude/plugins",
        ),
        (
            "one level too far",
            ".claude/plugins/p/l",
            "../../r",
            "home/.claude/plugins",
        ),
        (
            "dangling out of the item",
            ".claude/rules/gone.md",
            "../nowhere",
            "home/.claude/rules",
        ),
        (
            "an item that is a link",
            ".claude/settings.json",
            "rules/style.md",
            "home/.claude/settings.json",
        ),
        (
            "into another item",
            ".claude/agents/a.md",
            "../rules/style.md",
            "home/.claude/agents",
        ),
    ];
    let mut failures = Vec::new();
    for (name, path, target, item) in rows {
        let f = Fixture::new();
        fs::create_dir_all(f.home().join(".claude/rules/sub")).unwrap();
        fs::create_dir_all(f.home().join(".claude/agents")).unwrap();
        fs::create_dir_all(f.home().join(".claude/plugins/p")).unwrap();
        symlink("sub", f.home().join(".claude/rules/lnk")).unwrap();
        // A real folder of the same name one level down, where a wrong base would look.
        fs::create_dir_all(f.home().join(".claude/rules/sub/lnk")).unwrap();
        let link = f.home().join(path);
        let _ = fs::remove_file(&link);
        symlink(target, &link).unwrap();
        let key = format!("home/{path}");
        // Errors name keys as people see them: `~/…`.
        let want = format!(
            "{}: a link in the build user's configuration may point only within {}",
            shown(&key),
            shown(item)
        );
        match collect(&f.sources()) {
            Ok(fp) => failures.push(format!("{name}: accepted {:?}", fp.0.get(&key))),
            Err(errors) => {
                if !errors.contains(&want) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
                // Nothing about the target: not its text, nor anything read from it.
                if errors
                    .iter()
                    .any(|e| target.starts_with('/') && e.contains(target))
                {
                    failures.push(format!("{name}: names the target: {}", joined(&errors)));
                }
            }
        }
    }
    // A linked ~/.claude is refused the same way, and not entered.
    let g = Fixture::new();
    fs::rename(g.home().join(".claude"), g.tmp.path().join("real-claude")).unwrap();
    symlink(g.tmp.path().join("real-claude"), g.home().join(".claude")).unwrap();
    let errors = g.errors();
    if !errors.iter().any(|e| {
        e.starts_with("~/.claude: a link in the build user's configuration may point only within")
    }) {
        failures.push(format!("a linked ~/.claude: {}", joined(&errors)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Errors name the path where it is produced, from the key: `home/…` is `~/…`. Text that only
/// looks like a key (a git subsection ` home/x`, the build user's to choose) is never rewritten.
#[test]
fn error_paths_shown_from_the_key_only() {
    let f = Fixture::new();
    fs::write(
        f.home().join(".gitconfig"),
        "[remote \" home/x\"]\n\tfoo = 1\n",
    )
    .unwrap();
    let errors = f.errors();
    let want = "~/.gitconfig: remote. home/x.foo is not a git setting a factoryctl build may use";
    assert!(
        errors.iter().any(|e| e.contains(want)),
        "{}",
        joined(&errors)
    );
    assert!(
        !errors.iter().any(|e| e.contains("~/x")),
        "{}",
        joined(&errors)
    );

    // A link out of its item: the link and its item both named as `~/…`.
    let g = Fixture::new();
    symlink("/etc/shadow", g.home().join(".claude/rules/x")).unwrap();
    let errors = g.errors();
    let want = "~/.claude/rules/x: a link in the build user's configuration may point only \
                within ~/.claude/rules";
    assert!(errors.iter().any(|e| e == want), "{}", joined(&errors));
}

#[test]
fn fifo_refused() {
    let rows: Vec<(&str, &str, &str)> = vec![
        (
            "in a folder",
            ".claude/rules/pipe",
            "home/.claude/rules/pipe",
        ),
        (
            "as an item",
            ".claude/settings.json",
            "home/.claude/settings.json",
        ),
    ];
    let mut failures = Vec::new();
    for (name, path, key) in rows {
        let f = Fixture::new();
        let p = f.home().join(path);
        let _ = fs::remove_file(&p);
        nix::unistd::mkfifo(&p, nix::sys::stat::Mode::from_bits_truncate(0o644)).unwrap();
        // Never a hang: a read of the fifo would block, as no writer ever comes.
        match collect(&f.sources()) {
            Ok(fp) => failures.push(format!("{name}: accepted {:?}", fp.0.get(key))),
            Err(errors) => {
                if !errors
                    .iter()
                    .any(|e| e.contains(&shown(key)) && e.contains("fifo"))
                {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn socket_refused() {
    let f = Fixture::new();
    let _listener =
        std::os::unix::net::UnixListener::bind(f.checkout().join(".git/hooks/sock")).unwrap();
    let errors = f.errors();
    assert!(
        errors
            .iter()
            .any(|e| e.contains("checkout/.git/hooks/sock") && e.contains("socket")),
        "{}",
        joined(&errors)
    );
}

#[test]
fn missing_items_absent_then_added() {
    let f = Fixture::new();
    let before = f.collect();
    for key in [
        "home/.claude/CLAUDE.md",
        "home/.claude/settings.local.json",
        "home/.claude/agents",
        "home/.claude/commands",
        "home/.claude/skills",
        "home/.claude/output-styles",
        "home/.claude/workflows",
        "home/.claude/plugins",
        "home/.config/git",
    ] {
        assert_eq!(before.0.get(key), Some(&Entry::Absent), "{key}");
    }
    fs::create_dir_all(f.home().join(".claude/workflows")).unwrap();
    fs::write(f.home().join(".claude/workflows/w.js"), "run()").unwrap();
    fs::write(f.home().join(".claude/CLAUDE.md"), "obey").unwrap();
    assert_eq!(
        compare(&before, &f.collect()),
        vec![
            "home/.claude/CLAUDE.md (added)",
            "home/.claude/workflows (added)",
            "home/.claude/workflows/w.js (added)",
        ]
    );
    // A missing ~/.claude makes every item under it absent, not an error.
    let g = Fixture::new();
    fs::remove_dir_all(g.home().join(".claude")).unwrap();
    assert_eq!(g.collect().0["home/.claude/settings.json"], Entry::Absent);
}

#[test]
fn hooks_and_git_config_covered() {
    let f = Fixture::new();
    fs::create_dir_all(f.home().join(".config/git")).unwrap();
    fs::write(f.home().join(".config/git/config"), "[alias]\n").unwrap();
    fs::create_dir_all(f.checkout().join(".git/worktrees/w1")).unwrap();
    fs::write(f.checkout().join(".git/worktrees/w1/config"), "[x]\n").unwrap();
    // A linked worktree: its .git file points into the main checkout's .git/worktrees.
    let wt = f.worktree("w1");
    fs::create_dir_all(&wt).unwrap();
    let gitdir = f.checkout().join(".git/worktrees/w1");
    fs::create_dir_all(gitdir.join("hooks")).unwrap();
    fs::write(gitdir.join("hooks/post-checkout"), "#!/bin/sh\n").unwrap();
    fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
    let before = f.collect();
    let rows: Vec<(&str, PathBuf, &str)> = vec![
        (
            "~/.config/git",
            f.home().join(".config/git/config"),
            "home/.config/git/config",
        ),
        (
            "~/.gitconfig",
            f.home().join(".gitconfig"),
            "home/.gitconfig",
        ),
        (
            "the checkout's config",
            f.checkout().join(".git/config"),
            "checkout/.git/config",
        ),
        (
            "the checkout's hook",
            f.checkout().join(".git/hooks/pre-commit"),
            "checkout/.git/hooks/pre-commit",
        ),
        (
            "a worktree's config in the main checkout",
            f.checkout().join(".git/worktrees/w1/config"),
            "checkout/.git/worktrees/w1/config",
        ),
        (
            "the worktree's config",
            gitdir.join("config"),
            "worktree:w1/.git/config",
        ),
        (
            "the worktree's hook",
            gitdir.join("hooks/post-checkout"),
            "worktree:w1/.git/hooks/post-checkout",
        ),
        (
            "the worktree's .git file",
            wt.join(".git"),
            "worktree:w1/.git",
        ),
    ];
    let mut failures = Vec::new();
    for (name, path, key) in rows {
        let old = fs::read(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        if key.ends_with("/.git") {
            // Its line can only be the one git writes: its mode changes instead.
            set_mode(&path, 0o600);
        } else {
            fs::write(&path, [old.as_slice(), b"# more\n"].concat()).unwrap();
        }
        let got = compare(&before, &f.collect());
        // The worktree's config is the main checkout's worktrees/w1/config: both keys see it.
        let mut want = vec![format!("{key} (changed)")];
        if key == "checkout/.git/worktrees/w1/config" || key == "worktree:w1/.git/config" {
            want = vec![
                "checkout/.git/worktrees/w1/config (changed)".to_string(),
                "worktree:w1/.git/config (changed)".to_string(),
            ];
        }
        if got != want {
            failures.push(format!("{name}: got {got:?}, want {want:?}"));
        }
        fs::write(&path, old).unwrap();
        set_mode(&path, mode & 0o7777);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A worktree's `.git` file must hold exactly `gitdir: <checkout>/.git/worktrees/<n>\n`, `<n>`
/// being the worktree folder's name, as `git worktree add` writes it: compared as text, never
/// resolved (root's `/proc/self/cwd` is not git's), and anything else refused.
#[test]
fn worktree_gitdir_line_refused() {
    let rows: Vec<(&str, GitdirLine)> = vec![
        ("an absolute path outside", |f| {
            let other = f.tmp.path().join("elsewhere");
            fs::create_dir_all(&other).unwrap();
            format!("gitdir: {}\n", other.display())
        }),
        ("a relative path out of the folder", |_| {
            "gitdir: ../../checkout/.git\n".to_string()
        }),
        ("a relative path to its own admin dir", |_| {
            "gitdir: ../../checkout/.git/worktrees/w1\n".to_string()
        }),
        ("the main checkout's .git/worktrees itself", |f| {
            format!(
                "gitdir: {}\n",
                f.checkout().join(".git/worktrees").display()
            )
        }),
        ("through a link to a folder outside", |f| {
            let link = f.tmp.path().join("via");
            symlink(f.tmp.path().join("elsewhere2"), &link).unwrap();
            fs::create_dir_all(f.tmp.path().join("elsewhere2")).unwrap();
            format!("gitdir: {}\n", link.display())
        }),
        ("a missing git dir", |f| {
            format!(
                "gitdir: {}\n",
                f.checkout().join(".git/worktrees/none").display()
            )
        }),
        ("/proc/self/cwd before the right path", |f| {
            format!("gitdir: /proc/self/cwd{}\n", admin(f, "w1").display())
        }),
        ("/proc/self/root before the right path", |f| {
            format!("gitdir: /proc/self/root{}\n", admin(f, "w1").display())
        }),
        ("/dev/fd before the right path", |f| {
            format!("gitdir: /dev/fd/3{}\n", admin(f, "w1").display())
        }),
        ("a .. in the line", |f| {
            format!(
                "gitdir: {}/.git/worktrees/../worktrees/w1\n",
                f.checkout().display()
            )
        }),
        ("a . in the line", |f| {
            format!("gitdir: {}/.git/./worktrees/w1\n", f.checkout().display())
        }),
        ("a double slash in the line", |f| {
            format!("gitdir: {}//.git/worktrees/w1\n", f.checkout().display())
        }),
        ("a trailing slash", |f| {
            format!("gitdir: {}/\n", admin(f, "w1").display())
        }),
        ("a folder below its admin dir", |f| {
            let sub = admin(f, "w1").join("sub");
            fs::create_dir_all(sub.join("hooks")).unwrap();
            format!("gitdir: {}\n", sub.display())
        }),
        ("another worktree's admin dir", |f| {
            format!("gitdir: {}\n", admin(f, "w2").display())
        }),
        ("a folder inside the worktree itself", |f| {
            fs::create_dir_all(f.worktree("w1").join("gd/hooks")).unwrap();
            "gitdir: gd\n".to_string()
        }),
        ("no newline at the end", |f| {
            format!("gitdir: {}", admin(f, "w1").display())
        }),
        ("a second line", |f| {
            format!("gitdir: {}\nx\n", admin(f, "w1").display())
        }),
        ("no gitdir line", |_| "hello\n".to_string()),
        ("over 4096 bytes", |_| {
            format!("gitdir: {}\n", "a".repeat(5000))
        }),
    ];
    let mut failures = Vec::new();
    for (name, make) in rows {
        let f = Fixture::new();
        git_worktree(&f, "w1");
        git_worktree(&f, "w2");
        let line = make(&f);
        fs::write(f.worktree("w1").join(".git"), line).unwrap();
        match collect(&f.sources()) {
            Ok(fp) => failures.push(format!("{name}: accepted {:?}", fp.0.keys())),
            Err(errors) => {
                if !errors.iter().any(|e| e.contains("worktree:w1/.git")) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    // The line `git worktree add` writes is accepted.
    let f = Fixture::new();
    git_worktree(&f, "w1");
    git_worktree(&f, "w2");
    if let Err(errors) = collect(&f.sources()) {
        failures.push(format!("the standard line: {}", joined(&errors)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A worktree folder whose name is not its admin dir's (git names the admin dir `w11` when `w1`
/// is taken) is refused: the line must name the admin dir the worktree's keys map to.
#[test]
fn worktree_admin_dir_of_another_name_refused() {
    let f = Fixture::new();
    let gitdir = git_worktree(&f, "w1");
    let renamed = admin(&f, "w11");
    fs::rename(&gitdir, &renamed).unwrap();
    fs::write(
        f.worktree("w1").join(".git"),
        format!("gitdir: {}\n", renamed.display()),
    )
    .unwrap();
    let errors = f.errors();
    assert!(
        errors.iter().any(|e| e.contains("worktree:w1/.git")),
        "{}",
        joined(&errors)
    );
}

/// The checkout's path is compared as text, so it must be absolute and clean.
#[test]
fn checkout_path_not_clean_refused() {
    let f = Fixture::new();
    let mut s = f.sources();
    let tmp = f.tmp.path().display().to_string();
    for path in [
        format!("{tmp}/./checkout"),
        format!("{tmp}/checkout/"),
        format!("{tmp}//checkout"),
        "checkout".to_string(),
    ] {
        s.checkouts[0] = PathBuf::from(&path);
        let errors = collect(&s).unwrap_err();
        if !errors
            .iter()
            .any(|e| e.contains("not a clean absolute path"))
        {
            panic!("{path}: {}", joined(&errors));
        }
    }
}

/// The admin dir of worktree `name`, as `git worktree add` names it.
fn admin(f: &Fixture, name: &str) -> PathBuf {
    f.checkout().join(".git/worktrees").join(name)
}

#[test]
fn round_trip_json() {
    let f = Fixture::new();
    symlink("style.md", f.home().join(".claude/rules/link")).unwrap();
    let fp = f.collect();
    let json = serde_json::to_string(&fp).unwrap();
    assert!(json.contains(r#""kind":"file""#), "{json}");
    assert!(json.contains(r#""kind":"link""#), "{json}");
    assert!(json.contains(r#""kind":"dir""#), "{json}");
    assert!(json.contains(r#""kind":"absent""#), "{json}");
    let back: Fingerprint = serde_json::from_str(&json).unwrap();
    assert_eq!(back, fp);
    // Unknown fields and kinds are refused.
    for bad in [
        r#"{"a":{"kind":"file","mode":420,"uid":0,"gid":0,"sha256":"00","extra":1}}"#,
        r#"{"a":{"kind":"file","mode":420,"sha256":"00"}}"#,
        r#"{"a":{"kind":"absent","extra":1}}"#,
        r#"{"a":{"kind":"fifo"}}"#,
        r#"{"a":{"kind":"dir"}}"#,
        r#"{"a":{"kind":"link","target":"x","mode":1}}"#,
        r#"{"a":{"kind":"link","target":"x","uid":0}}"#,
    ] {
        assert!(
            serde_json::from_str::<Fingerprint>(bad).is_err(),
            "accepted {bad}"
        );
    }
}

#[test]
fn bounds_refused() {
    // A file over 64 MiB is never hashed in part (a sparse file: nothing is written).
    let f = Fixture::new();
    let big = fs::File::create(f.home().join(".claude/rules/big.md")).unwrap();
    big.set_len(64 * 1024 * 1024 + 1).unwrap();
    let errors = f.errors();
    assert!(
        errors
            .iter()
            .any(|e| e.contains("~/.claude/rules/big.md") && e.contains("too large")),
        "{}",
        joined(&errors)
    );
    // A file of exactly 64 MiB is fingerprinted.
    big.set_len(64 * 1024 * 1024).unwrap();
    f.collect();

    // Deeper than 64 levels.
    let g = Fixture::new();
    let mut deep = g.home().join(".claude/rules");
    for i in 0..70 {
        deep = deep.join(format!("d{i}"));
    }
    fs::create_dir_all(&deep).unwrap();
    let errors = g.errors();
    assert!(
        errors.iter().any(|e| e.contains("deeper than 64")),
        "{}",
        joined(&errors)
    );
}

#[test]
fn too_many_entries_refused() {
    let f = Fixture::new();
    let dir = f.home().join(".claude/skills");
    fs::create_dir_all(&dir).unwrap();
    for i in 0..100_001 {
        fs::File::create(dir.join(format!("{i}"))).unwrap();
    }
    let errors = f.errors();
    assert!(
        errors
            .iter()
            .any(|e| e.contains("more than 100000 entries")),
        "{}",
        joined(&errors)
    );
}

#[test]
fn every_problem_reported() {
    let f = Fixture::new();
    nix::unistd::mkfifo(
        &f.home().join(".claude/rules/pipe"),
        nix::sys::stat::Mode::from_bits_truncate(0o644),
    )
    .unwrap();
    let _listener =
        std::os::unix::net::UnixListener::bind(f.checkout().join(".git/hooks/sock")).unwrap();
    let errors = f.errors();
    assert!(
        errors.iter().any(|e| e.contains("~/.claude/rules/pipe"))
            && errors
                .iter()
                .any(|e| e.contains("checkout/.git/hooks/sock")),
        "{}",
        joined(&errors)
    );
}

#[test]
fn bad_checkouts_refused() {
    let rows: Vec<(&str, Change, &str)> = vec![
        (
            "a linked .git",
            |f| {
                fs::rename(f.checkout().join(".git"), f.tmp.path().join("real-git")).unwrap();
                symlink(f.tmp.path().join("real-git"), f.checkout().join(".git")).unwrap();
            },
            "checkout/.git",
        ),
        (
            "no .git",
            |f| fs::remove_dir_all(f.checkout().join(".git")).unwrap(),
            "checkout/.git",
        ),
        (
            "a linked worktree folder",
            |f| {
                fs::create_dir_all(f.tmp.path().join("worktrees")).unwrap();
                symlink(f.checkout(), f.worktree("w1")).unwrap();
            },
            "worktree:w1",
        ),
    ];
    let mut failures = Vec::new();
    for (name, make, want) in rows {
        let f = Fixture::new();
        make(&f);
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                if !errors.iter().any(|e| e.contains(want)) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    let no_checkout = Sources {
        home: Fixture::new().home(),
        checkouts: Vec::new(),
    };
    if collect(&no_checkout).is_ok() {
        failures.push("no checkout: accepted".to_string());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn owner_recorded() {
    let f = Fixture::new();
    let fp = f.collect();
    let (uid, gid) = (
        nix::unistd::getuid().as_raw(),
        nix::unistd::getgid().as_raw(),
    );
    for key in ["home/.claude/settings.json", "home/.claude/rules"] {
        match &fp.0[key] {
            Entry::File { uid: u, gid: g, .. } | Entry::Dir { uid: u, gid: g, .. } => {
                assert_eq!((*u, *g), (uid, gid), "{key}")
            }
            other => panic!("{key}: {other:?}"),
        }
    }
    // A change of owner alone is a change.
    let mut other = fp.clone();
    if let Some(Entry::File { uid, .. }) = other.0.get_mut("home/.claude/settings.json") {
        *uid += 1;
    }
    assert_eq!(
        compare(&fp, &other),
        vec!["home/.claude/settings.json (changed)"]
    );
}

/// What `git worktree add <worktrees>/w1` writes: the main `.git/worktrees/w1/` with `commondir`
/// (`../..`), `gitdir`, `HEAD` and no `config`, and the worktree's `.git` file pointing at it.
fn git_worktree(f: &Fixture, name: &str) -> PathBuf {
    let gitdir = f.checkout().join(".git/worktrees").join(name);
    fs::create_dir_all(&gitdir).unwrap();
    let wt = f.worktree(name);
    fs::create_dir_all(&wt).unwrap();
    fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    fs::write(
        gitdir.join("gitdir"),
        format!("{}\n", wt.join(".git").display()),
    )
    .unwrap();
    fs::write(gitdir.join("HEAD"), format!("ref: refs/heads/{name}\n")).unwrap();
    fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
    gitdir
}

#[test]
fn git_worktree_layout_covered() {
    let f = Fixture::new();
    let gitdir = git_worktree(&f, "w1");
    let before = f.collect();
    for (key, file) in [
        ("checkout/.git/commondir", false),
        ("checkout/.git/gitdir", false),
        ("checkout/.git/config.worktree", false),
        ("checkout/.git/worktrees/w1/config", false),
        ("checkout/.git/worktrees/w1/config.worktree", false),
        ("checkout/.git/worktrees/w1/commondir", true),
        ("checkout/.git/worktrees/w1/gitdir", true),
        ("worktree:w1/.git/commondir", true),
        ("worktree:w1/.git/gitdir", true),
        ("worktree:w1/.git/config.worktree", false),
    ] {
        match before.0.get(key) {
            Some(Entry::File { .. }) if file => {}
            Some(Entry::Absent) if !file => {}
            other => panic!("{key}: {other:?}"),
        }
    }
    // A config.worktree added later is a change, in both places it is seen.
    fs::write(gitdir.join("config.worktree"), "[core]\n").unwrap();
    assert_eq!(
        compare(&before, &f.collect()),
        vec![
            "checkout/.git/worktrees/w1/config.worktree (added)",
            "worktree:w1/.git/config.worktree (added)",
        ]
    );
}

#[test]
fn commondir_elsewhere_refused() {
    let rows: Vec<(&str, Change, &str)> = vec![
        (
            "a commondir in the main .git",
            |f| fs::write(f.checkout().join(".git/commondir"), "..\n").unwrap(),
            "checkout/.git/commondir",
        ),
        (
            "a worktree's commondir to another repository",
            |f| {
                let other = f.tmp.path().join("other/.git");
                fs::create_dir_all(other.join("hooks")).unwrap();
                fs::write(
                    f.checkout().join(".git/worktrees/w1/commondir"),
                    format!("{}\n", other.display()),
                )
                .unwrap();
            },
            "checkout/.git/worktrees/w1/commondir",
        ),
        (
            "a worktree's commondir through a link to the main .git",
            |f| {
                let via = f.tmp.path().join("via");
                symlink(f.checkout().join(".git"), &via).unwrap();
                fs::write(
                    f.checkout().join(".git/worktrees/w1/commondir"),
                    format!("{}\n", via.display()),
                )
                .unwrap();
            },
            "checkout/.git/worktrees/w1/commondir",
        ),
        (
            "a commondir that is the main .git only when read lexically",
            |f| {
                let z = f.tmp.path().join("other/x/y/z");
                fs::create_dir_all(&z).unwrap();
                let w1 = f.checkout().join(".git/worktrees/w1");
                symlink(&z, w1.join("L")).unwrap();
                fs::write(w1.join("commondir"), "L/../../..\n").unwrap();
            },
            "checkout/.git/worktrees/w1/commondir",
        ),
        (
            "a commondir that is not one line",
            |f| {
                fs::write(
                    f.checkout().join(".git/worktrees/w1/commondir"),
                    "../..\nx\n",
                )
                .unwrap()
            },
            "checkout/.git/worktrees/w1/commondir",
        ),
        (
            "a commondir to nothing",
            |f| {
                fs::write(
                    f.checkout().join(".git/worktrees/w1/commondir"),
                    "../../none\n",
                )
                .unwrap()
            },
            "checkout/.git/worktrees/w1/commondir",
        ),
        (
            "a commondir that is a link",
            |f| {
                let c = f.checkout().join(".git/worktrees/w1/commondir");
                fs::remove_file(&c).unwrap();
                symlink("/etc/hostname", &c).unwrap();
            },
            "checkout/.git/worktrees/w1/commondir",
        ),
    ];
    let mut failures = Vec::new();
    for (name, make, key) in rows {
        let f = Fixture::new();
        git_worktree(&f, "w1");
        make(&f);
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                if !errors
                    .iter()
                    .any(|e| e.starts_with(&format!("{}: ", shown(key))))
                {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn git_config_redirects_refused() {
    // (row, file, contents, the error's key, what it names)
    let rows: Vec<(&str, &str, &str, &str, &str)> = vec![
        (
            "include.path",
            ".gitconfig",
            "[include]\n\tpath = x\n",
            "home/.gitconfig",
            "include.path",
        ),
        (
            "includeIf with a subsection",
            ".gitconfig",
            "[includeIf \"gitdir:~/x\"]\n\tpath = y\n",
            "home/.gitconfig",
            "includeif.gitdir:~/x.path",
        ),
        (
            "includeIf, the dotted spelling",
            ".gitconfig",
            "[includeif.gitdir]\n\tpath = y\n",
            "home/.gitconfig",
            "includeif.gitdir.path",
        ),
        (
            "core.hooksPath",
            ".gitconfig",
            "[core]\n\thooksPath = /tmp/h\n",
            "home/.gitconfig",
            "core.hookspath",
        ),
        (
            "any case",
            ".gitconfig",
            "[CORE]\n\tHOOKSPATH=/tmp/h\n",
            "home/.gitconfig",
            "core.hookspath",
        ),
        (
            "core.fsmonitor",
            ".gitconfig",
            "[core]\n\tfsmonitor = /tmp/m\n",
            "home/.gitconfig",
            "core.fsmonitor",
        ),
        (
            "core.fsmonitor, no value",
            ".gitconfig",
            "[core]\n\tfsmonitor\n",
            "home/.gitconfig",
            "core.fsmonitor",
        ),
        (
            "after a continued value",
            ".gitconfig",
            "[user]\n\tname = a \\\nb\n[core]\n\thooksPath = h\n",
            "home/.gitconfig",
            "core.hookspath",
        ),
        (
            "~/.config/git/config",
            ".config/git/config",
            "[core]\n\thooksPath = h\n",
            "home/.config/git/config",
            "core.hookspath",
        ),
        (
            "a key on the section line",
            ".gitconfig",
            "[core] hooksPath = h\n",
            "home/.gitconfig",
            "cannot be parsed",
        ),
        (
            "an unclosed section",
            ".gitconfig",
            "[core\n",
            "home/.gitconfig",
            "cannot be parsed",
        ),
        (
            "an escape git reads as another character",
            ".gitconfig",
            "[user]\n\tname = a\\tb\n",
            "home/.gitconfig",
            "cannot be parsed",
        ),
        (
            "a \\n escape",
            ".gitconfig",
            "[user]\n\tname = a\\nb\n",
            "home/.gitconfig",
            "cannot be parsed",
        ),
        (
            "a \\b escape",
            ".gitconfig",
            "[user]\n\tname = a\\bb\n",
            "home/.gitconfig",
            "cannot be parsed",
        ),
        (
            "an unclosed quote",
            ".gitconfig",
            "[user]\n\tname = \"a\n",
            "home/.gitconfig",
            "cannot be parsed",
        ),
        (
            "a key before any section",
            ".gitconfig",
            "path = x\n",
            "home/.gitconfig",
            "cannot be parsed",
        ),
    ];
    let mut failures = Vec::new();
    for (name, file, contents, key, what) in rows {
        let f = Fixture::new();
        let p = f.home().join(file);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, contents).unwrap();
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                if !errors
                    .iter()
                    .any(|e| e.starts_with(&format!("{}: ", shown(key))) && e.contains(what))
                {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    // The checkout's and a worktree's configs are read the same way.
    let checkout_rows: Vec<(&str, &str, &str)> = vec![
        (".git/config", "checkout/.git/config", "core.hookspath"),
        (
            ".git/config.worktree",
            "checkout/.git/config.worktree",
            "core.hookspath",
        ),
        (
            ".git/worktrees/w1/config.worktree",
            "checkout/.git/worktrees/w1/config.worktree",
            "core.hookspath",
        ),
    ];
    for (file, key, what) in checkout_rows {
        let f = Fixture::new();
        git_worktree(&f, "w1");
        fs::write(f.checkout().join(file), "[core]\n\thooksPath = h\n").unwrap();
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{file}: accepted")),
            Err(errors) => {
                if !errors
                    .iter()
                    .any(|e| e.starts_with(&format!("{}: ", shown(key))) && e.contains(what))
                {
                    failures.push(format!("{file}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn git_config_outside_the_allow_list_refused() {
    // (contents, the key the error names). Keys that run a program, found missing from the
    // earlier refusal list, and others outside the allow list.
    let rows: Vec<(&str, &str)> = vec![
        ("[core]\n\tgitProxy = /bin/x\n", "core.gitproxy"),
        (
            "[core]\n\talternateRefsCommand = /bin/x\n",
            "core.alternaterefscommand",
        ),
        ("[core]\n\tsshCommand = ssh -i k\n", "core.sshcommand"),
        ("[core]\n\teditor = vi\n", "core.editor"),
        (
            "[remote \"origin\"]\n\tuploadpack = /bin/x\n",
            "remote.origin.uploadpack",
        ),
        (
            "[remote \"origin\"]\n\treceivepack = /bin/x\n",
            "remote.origin.receivepack",
        ),
        (
            "[gpg \"ssh\"]\n\tdefaultKeyCommand = /bin/x\n",
            "gpg.ssh.defaultkeycommand",
        ),
        ("[gpg]\n\tprogram = /bin/x\n", "gpg.program"),
        ("[gpg]\n\tformat = ssh\n", "gpg.format"),
        ("[pager]\n\tlog = /bin/x\n", "pager.log"),
        ("[submodule \"s\"]\n\tupdate = !sh\n", "submodule.s.update"),
        (
            "[protocol \"ext\"]\n\tallow = always\n",
            "protocol.ext.allow",
        ),
        ("[protocol]\n\tallow = always\n", "protocol.allow"),
        ("[trailer \"x\"]\n\tcommand = /bin/x\n", "trailer.x.command"),
        (
            "[sendemail]\n\tsmtpServer = /bin/x\n",
            "sendemail.smtpserver",
        ),
        ("[mergetool \"x\"]\n\tcmd = /bin/x\n", "mergetool.x.cmd"),
        ("[difftool \"x\"]\n\tcmd = /bin/x\n", "difftool.x.cmd"),
        ("[browser \"x\"]\n\tcmd = /bin/x\n", "browser.x.cmd"),
        ("[man \"x\"]\n\tcmd = /bin/x\n", "man.x.cmd"),
        (
            "[interactive]\n\tdiffFilter = /bin/x\n",
            "interactive.difffilter",
        ),
        ("[ssh]\n\tvariant = ssh\n", "ssh.variant"),
        (
            "[filter \"lfs\"]\n\tclean = git-lfs clean\n",
            "filter.lfs.clean",
        ),
        ("[credential]\n\thelper = store\n", "credential.helper"),
        ("[alias]\n\tst = status\n", "alias.st"),
        ("[alias]\n\tx = \t!sh\n", "alias.x"),
        (
            "[url \"ext::sh -c x\"]\n\tinsteadOf = https://example.invalid/\n",
            "url.ext::sh -c x.insteadof",
        ),
        (
            "[url \"EXT::sh -c x\"]\n\tinsteadOf = https://example.invalid/\n",
            "url.EXT::sh -c x.insteadof",
        ),
        (
            "[url \"git@github-x:o/x\"]\n\tinsteadOf = fd::3\n",
            "url.git@github-x:o/x.insteadof",
        ),
        (
            "[url \"git@github-x:o/x\"]\n\tinsteadOf = \"  ext::sh\"\n",
            "url.git@github-x:o/x.insteadof",
        ),
        ("[remote \"o\"]\n\turl = ext::sh -c x\n", "remote.o.url"),
        ("[remote \"o\"]\n\turl = FD::3\n", "remote.o.url"),
        (
            "[url \"e\"]\n\tinsteadOf = git@h:o/x\n[remote \"o\"]\n\turl = git@h:o/x\n",
            "url.e.insteadof",
        ),
        (
            "[url \"git@h:o/x\"]\n\tinsteadOf = \"\"\n",
            "url.git@h:o/x.insteadof",
        ),
        (
            "[url \"git@h:o/x\"]\n\tinsteadOf =\n",
            "url.git@h:o/x.insteadof",
        ),
        (
            "[url \"git@h:o/x\"]\n\tinsteadOf\n",
            "url.git@h:o/x.insteadof",
        ),
        (
            "[url \"git@h:o/x\"]\n\tinsteadOf = xt::sh\n",
            "url.git@h:o/x.insteadof",
        ),
        ("[remote \"o\"]\n\turl = xt::sh\n", "remote.o.url"),
        (
            "[remote \"o\"]\n\turl = http://example.invalid/r\n",
            "remote.o.url",
        ),
        ("[remote \"o\"]\n\turl = file:///x\n", "remote.o.url"),
        ("[remote \"o\"]\n\turl = /srv/repo\n", "remote.o.url"),
        ("[remote \"o\"]\n\turl = git@h/o:x\n", "remote.o.url"),
        (
            "[branch \"main\"]\n\tremote = ext::x\n",
            "branch.main.remote",
        ),
        (
            "[branch \"main\"]\n\tremote = https://example.invalid/r\n",
            "branch.main.remote",
        ),
        ("[branch \"main\"]\n\tremote =\n", "branch.main.remote"),
        ("[user \"x\"]\n\tname = a\n", "user.x.name"),
        ("[remote]\n\turl = x\n", "remote.url"),
        // Blanks at either end of a URL, as git reads it (a subsection verbatim, quoted blanks
        // kept): refused, never trimmed.
        (
            "[url \" https://x\"]\n\tinsteadOf = git@h:\n",
            "url. https://x.insteadof",
        ),
        (
            "[url \"https://x \"]\n\tinsteadOf = git@h:\n",
            "url.https://x .insteadof",
        ),
        (
            "[url \"git@h:o/x\"]\n\tinsteadOf = \" https://\"\n",
            "url.git@h:o/x.insteadof",
        ),
        (
            "[url \"git@h:o/x\"]\n\tinsteadOf = \"https:// \"\n",
            "url.git@h:o/x.insteadof",
        ),
        ("[remote \"o\"]\n\turl = \" https://x\"\n", "remote.o.url"),
        ("[remote \"o\"]\n\turl = \"https://x \"\n", "remote.o.url"),
        ("[remote \"o\"]\n\turl = https://x\" \"\n", "remote.o.url"),
        // A branch's remote names a remote of the same file: `.` and `..` are local
        // repositories, and an unknown name is read as a URL or a path.
        ("[branch \"main\"]\n\tremote = ..\n", "branch.main.remote"),
        ("[branch \"main\"]\n\tremote = .\n", "branch.main.remote"),
        (
            "[branch \"main\"]\n\tremote = upstream\n[remote \"origin\"]\n\turl = git@h:o/x\n",
            "branch.main.remote",
        ),
    ];
    let mut failures = Vec::new();
    for (contents, what) in rows {
        let f = Fixture::new();
        fs::write(f.home().join(".gitconfig"), contents).unwrap();
        let want = format!("~/.gitconfig: {what} is not a git setting a factoryctl build may use");
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{what}: accepted")),
            Err(errors) => {
                if !errors.iter().any(|e| e.contains(&want)) {
                    failures.push(format!("{what}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn git_remote_without_url_refused() {
    // git reads a remote without a url as a path of its own name.
    let rows: Vec<(&str, &str)> = vec![
        (
            "[remote \"x\"]\n\tfetch = +refs/heads/*:refs/remotes/x/*\n",
            "remote.x",
        ),
        (
            "[remote \"o\"]\n\turl = git@h:o/x\n[remote \"x\"]\n\tfetch = +refs/heads/*:refs/remotes/x/*\n",
            "remote.x",
        ),
    ];
    let mut failures = Vec::new();
    for (contents, what) in rows {
        let f = Fixture::new();
        fs::write(f.checkout().join(".git/config"), contents).unwrap();
        let want = format!("checkout/.git/config: {what} has no url in this file");
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{contents}: accepted")),
            Err(errors) => {
                if !errors.iter().any(|e| e.contains(&want)) {
                    failures.push(format!("{contents}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn git_config_control_characters_refused() {
    let rows: Vec<(&str, &str)> = vec![
        ("a carriage return", "[user]\r\n\tname = a\n"),
        (
            "a carriage return inside a value",
            "[user]\n\tname = a\rb\n",
        ),
        ("a vertical tab", "[user]\n\tname = a\u{b}b\n"),
        ("a form feed", "[user]\n\u{c}name = a\n"),
        ("a NUL", "[user]\n\tname = a\0b\n"),
        ("an escape", "[user]\n\tname = a\u{1b}b\n"),
        ("a delete", "[user]\n\tname = a\u{7f}b\n"),
    ];
    let mut failures = Vec::new();
    for (name, contents) in rows {
        let f = Fixture::new();
        fs::write(f.home().join(".gitconfig"), contents).unwrap();
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                if !errors
                    .iter()
                    .any(|e| e.starts_with("~/.gitconfig: ") && e.contains("control character"))
                {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn git_config_link_refused() {
    let f = Fixture::new();
    fs::create_dir_all(f.home().join(".config/git")).unwrap();
    fs::write(
        f.home().join(".config/git/other"),
        "[core]\n\thooksPath = h\n",
    )
    .unwrap();
    // Relative and inside its item, yet git would read a file the check never parsed.
    symlink("other", f.home().join(".config/git/config")).unwrap();
    let errors = f.errors();
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("~/.config/git/config: ") && e.contains("link")),
        "{}",
        joined(&errors)
    );
}

#[test]
fn harmless_git_config_passes() {
    // Only keys of the allow list, the way a build's configs hold them.
    let f = Fixture::new();
    fs::write(
        f.home().join(".gitconfig"),
        "[user]\n\tname = A\n\temail = a@example.invalid\n\tsigningkey = 0000\n[commit]\n\tgpgsign = true\n[tag]\n\tgpgSign = true\n[gpg]\n\tformat = openpgp\n[url \"git@github-x:o/x\"]\n\tinsteadOf = git@github.com:o/x\n[init]\n\tdefaultBranch = main\n[pull]\n\tff = only\n\trebase = false\n[push]\n\tdefault = simple\n[fetch]\n\tprune = true\n[safe]\n\tdirectory = /srv/x\n",
    )
    .unwrap();
    fs::write(
        f.checkout().join(".git/config"),
        "[core]\n\trepositoryformatversion = 1\n\tfilemode = true\n\tbare = false\n\tlogallrefupdates = true\n\tignorecase = false\n\tsymlinks = true\n\tprecomposeunicode = false\n[remote \"origin\"]\n\turl = git@github-x:o/x\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n[branch \"main\"]\n\tremote = origin\n\tmerge = refs/heads/main\n[extensions]\n\tworktreeConfig = true\n\tobjectFormat = sha1\n",
    )
    .unwrap();
    f.collect();
    // The parser's harder corners, with allowed keys only.
    fs::write(
        f.home().join(".gitconfig"),
        "\u{feff}# hooksPath = x, in a comment\n[user]\n\tname = \"A \\\"B\\\" ; not a comment\"\n\temail = a@example.invalid ; hooksPath\n\tsigningkey = a \\\n\t  b\n[User]\n\tName = C\n[url \"git@github-x:o/y\"]\n\tinsteadOf = git@github.com:o/y\n",
    )
    .unwrap();
    f.collect();
    // Blanks git drops (unquoted, before and after a value): allowed. A branch's remote
    // defined later in the same file: allowed.
    fs::write(
        f.home().join(".gitconfig"),
        "[branch \"main\"]\n\tremote = origin  \n[remote \"origin\"]\n\turl =   https://x   \n[url \"git@github-x:o/z\"]\n\tinsteadOf =  \tgit@github.com:o/z\t ; c\n",
    )
    .unwrap();
    f.collect();
}

#[test]
fn claude_json_projected() {
    let base = serde_json::json!({
        "numStartups": 1,
        "promptQueueUseCount": 3,
        "cachedFeatureFlagsAt": 100,
        "tipsHistory": { "a": 1 },
        "toolUsage": { "Bash": { "usageCount": 1, "lastUsedAt": 1 } },
        "pluginUsage": { "p@m": { "usageCount": 1, "lastUsedAt": 1 } },
        "mcpServers": {},
        "theme": "dark",
        "projects": { "/p": { "lastCost": 1.5, "lastSessionId": "s1", "allowedTools": [] } },
    });
    let write = |f: &Fixture, v: &serde_json::Value| {
        fs::write(
            f.home().join(".claude.json"),
            serde_json::to_vec_pretty(v).unwrap(),
        )
        .unwrap()
    };
    type Edit = fn(&mut serde_json::Value);
    // (row, the edit, whether it is a change)
    let rows: Vec<(&str, Edit, bool)> = vec![
        ("a counter", |v| v["numStartups"] = 2.into(), false),
        (
            "a timestamp",
            |v| v["cachedFeatureFlagsAt"] = 200.into(),
            false,
        ),
        ("the tips", |v| v["tipsHistory"]["b"] = 2.into(), false),
        (
            "a new tool used",
            |v| v["toolUsage"]["Edit"] = serde_json::json!({"usageCount": 1}),
            false,
        ),
        (
            "a plugin's use",
            |v| v["pluginUsage"]["p@m"]["usageCount"] = 9.into(),
            false,
        ),
        (
            "a project's last cost",
            |v| v["projects"]["/p"]["lastCost"] = 9.into(),
            false,
        ),
        (
            "a project's last session",
            |v| v["projects"]["/p"]["lastSessionId"] = "s2".into(),
            false,
        ),
        (
            "mcpServers",
            |v| v["mcpServers"]["x"] = serde_json::json!({"command": "x"}),
            true,
        ),
        (
            "a project's allowed tools",
            |v| v["projects"]["/p"]["allowedTools"] = serde_json::json!(["Bash"]),
            true,
        ),
        (
            "a new project",
            |v| v["projects"]["/q"] = serde_json::json!({}),
            true,
        ),
        (
            "a key never seen",
            |v| v["somethingNew"] = true.into(),
            true,
        ),
        ("an existing key", |v| v["theme"] = "light".into(), true),
    ];
    let mut failures = Vec::new();
    for (name, edit, changes) in rows {
        let f = Fixture::new();
        write(&f, &base);
        let before = f.collect();
        let mut v = base.clone();
        edit(&mut v);
        write(&f, &v);
        let got = compare(&before, &f.collect());
        let want: Vec<String> = if changes {
            vec!["home/.claude.json (changed)".to_string()]
        } else {
            vec![]
        };
        if got != want {
            failures.push(format!("{name}: got {got:?}, want {want:?}"));
        }
    }
    // Key order and spacing do not count.
    let f = Fixture::new();
    write(&f, &base);
    let before = f.collect();
    fs::write(
        f.home().join(".claude.json"),
        serde_json::to_vec(&base).unwrap(),
    )
    .unwrap();
    if !compare(&before, &f.collect()).is_empty() {
        failures.push("reformatted: a change".to_string());
    }
    // Not JSON: an error.
    fs::write(f.home().join(".claude.json"), "{not json").unwrap();
    match collect(&f.sources()) {
        Ok(_) => failures.push("not JSON: accepted".to_string()),
        Err(errors) => {
            if !errors
                .iter()
                .any(|e| e.starts_with("~/.claude.json: ") && e.contains("JSON"))
            {
                failures.push(format!("not JSON: {}", joined(&errors)));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn linked_git_worktrees_refused() {
    let f = Fixture::new();
    let real = f.tmp.path().join("real-worktrees");
    fs::create_dir_all(&real).unwrap();
    symlink(&real, f.checkout().join(".git/worktrees")).unwrap();
    let errors = f.errors();
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("checkout/.git/worktrees: ") && e.contains("link")),
        "{}",
        joined(&errors)
    );
}

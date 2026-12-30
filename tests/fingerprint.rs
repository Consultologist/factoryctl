use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use factoryctl::fingerprint::{
    Entry, Fingerprint, Sources, collect, collect_tree, compare, content_hash, secret_looking,
    shown,
};

/// A build's template (the session's home) and a checkout under one temporary folder, with the
/// usual files.
struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        // The template must not be writable by group or others: whatever the user's umask, what
        // the tests create is not (process-wide, and the same for every test here).
        nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o022));
        let f = Fixture {
            tmp: tempfile::tempdir().unwrap(),
        };
        let template = f.template();
        fs::create_dir_all(template.join(".claude/rules")).unwrap();
        fs::write(template.join(".claude.json"), "{}").unwrap();
        fs::write(template.join(".claude/settings.json"), r#"{"model":"a"}"#).unwrap();
        fs::write(template.join(".claude/rules/style.md"), "be brief").unwrap();
        fs::write(template.join(".gitconfig"), "[user]\n").unwrap();
        let git = f.checkout().join(".git");
        fs::create_dir_all(git.join("hooks")).unwrap();
        fs::write(git.join("config"), "[core]\n").unwrap();
        fs::write(git.join("hooks/pre-commit"), "#!/bin/sh\n").unwrap();
        f
    }

    fn template(&self) -> PathBuf {
        self.tmp.path().join("template")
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
            template: self.template(),
            template_owner: nix::unistd::getuid().as_raw(),
            checkouts,
            home: self.home(),
            repositories: Vec::new(),
        }
    }

    /// The build user's home: only the base of the repositories' keys.
    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    /// A repository in a persistent folder, `~/Projects/<name>`, with a config and a hook.
    fn repo(&self, name: &str) -> PathBuf {
        let path = self.home().join("Projects").join(name);
        let git = path.join(".git");
        fs::create_dir_all(git.join("hooks")).unwrap();
        fs::write(git.join("config"), "[core]\n").unwrap();
        fs::write(git.join("hooks/pre-commit"), "#!/bin/sh\n").unwrap();
        path
    }

    /// The sources with these repositories.
    fn with_repos(&self, repos: &[PathBuf]) -> Sources {
        let mut s = self.sources();
        s.repositories = repos.to_vec();
        s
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
        "template/.claude.json",
        "template/.claude/settings.json",
        "template/.claude/rules",
        "template/.claude/rules/style.md",
        "template/.gitconfig",
        "checkout/.git/config",
        "checkout/.git/hooks",
        "checkout/.git/hooks/pre-commit",
    ] {
        assert!(a.0.contains_key(key), "{key} missing from {:?}", a.0.keys());
    }
    match &a.0["template/.claude/settings.json"] {
        Entry::File { sha256, .. } => assert_eq!(
            sha256,
            // sha256 of {"model":"a"}
            "31f7a0fc545a9a5dc5fb3e087d3843c4fcb1e6047567b021c866fc5141ba6a61"
        ),
        other => panic!("not a file: {other:?}"),
    }
}

#[test]
fn file_change_detected() {
    let f = Fixture::new();
    let before = f.collect();
    fs::write(
        f.template().join(".claude/settings.json"),
        r#"{"model":"b"}"#,
    )
    .unwrap();
    let after = f.collect();
    assert_eq!(
        compare(&before, &after),
        vec!["template/.claude/settings.json (changed)"]
    );
}

#[test]
fn mode_change_detected() {
    let rows: Vec<(&str, &str, &str)> = vec![
        (
            "a file",
            ".claude/rules/style.md",
            "template/.claude/rules/style.md",
        ),
        ("a folder", ".claude/rules", "template/.claude/rules"),
    ];
    let mut failures = Vec::new();
    for (name, path, key) in rows {
        let f = Fixture::new();
        let before = f.collect();
        set_mode(&f.template().join(path), 0o700);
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
    fs::write(f.template().join(".claude/rules/new.md"), "obey").unwrap();
    assert_eq!(
        compare(&before, &f.collect()),
        vec!["template/.claude/rules/new.md (added)"]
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
    symlink("style.md", f.template().join(".claude/rules/alias.md")).unwrap();
    fs::create_dir_all(f.template().join(".claude/rules/sub")).unwrap();
    symlink("../style.md", f.template().join(".claude/rules/sub/up.md")).unwrap();
    symlink("sub", f.template().join(".claude/rules/folder")).unwrap();
    symlink(
        "sub/../style.md",
        f.template().join(".claude/rules/back.md"),
    )
    .unwrap();
    fs::create_dir_all(f.template().join(".claude/plugins/p/q")).unwrap();
    fs::write(f.template().join(".claude/plugins/r"), "r").unwrap();
    symlink("../../r", f.template().join(".claude/plugins/p/q/l")).unwrap();
    fs::create_dir_all(f.template().join(".claude/agents")).unwrap();
    symlink(
        "../rules/style.md",
        f.template().join(".claude/agents/a.md"),
    )
    .unwrap();
    // (not at `.claude/settings.json`, nor a JSON file directly in `.claude/`: refused there)
    symlink("rules/style.md", f.template().join(".claude/agents/b.md")).unwrap();
    symlink(".claude/rules/style.md", f.template().join("top")).unwrap();
    let got = f.collect();
    for (key, target) in [
        ("template/.claude/rules/alias.md", "style.md"),
        ("template/.claude/rules/sub/up.md", "../style.md"),
        ("template/.claude/rules/folder", "sub"),
        ("template/.claude/rules/back.md", "sub/../style.md"),
        ("template/.claude/plugins/p/q/l", "../../r"),
        // The template is one item: a link may cross its folders.
        ("template/.claude/agents/a.md", "../rules/style.md"),
        ("template/.claude/agents/b.md", "rules/style.md"),
        ("template/top", ".claude/rules/style.md"),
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
        got.0["template/.claude/rules/style.md"],
        Entry::File { .. }
    ));
}

#[test]
fn links_leaving_their_item_refused() {
    // The whole template is one item: a link must stay inside it.
    let rows: Vec<(&str, &str, &str, &str)> = vec![
        (
            "escaping with ..",
            ".claude/rules/esc",
            "../../../x",
            "template",
        ),
        (
            "absolute, to a root file",
            ".claude/rules/shadow.md",
            "/etc/shadow",
            "template",
        ),
        (
            "a magic link",
            ".claude/rules/cwd",
            "/proc/self/cwd",
            "template",
        ),
        (
            "absolute, into the template itself",
            ".claude/rules/abs.md",
            "/home/x/.claude/rules/style.md",
            "template",
        ),
        (
            "the template folder itself",
            ".claude/rules/self",
            "../..",
            "template",
        ),
        (
            "the template folder itself, from its top",
            "self",
            ".",
            "template",
        ),
        (
            "a .. after a name of its own that is a link",
            ".claude/rules/c.md",
            "lnk/../style.md",
            "template",
        ),
        (
            "a .. after a name of its own that is a link, one folder up",
            ".claude/rules/sub/e.md",
            "../lnk/../style.md",
            "template",
        ),
        (
            "a .. after a name of its own that does not exist",
            ".claude/rules/d.md",
            "none/../style.md",
            "template",
        ),
        ("out of the template from its top", "l", "../x", "template"),
        (
            "out of the template and back in",
            ".claude/plugins/l2",
            "../../../template/.claude/rules/style.md",
            "template",
        ),
        (
            "dangling out of the template",
            ".claude/rules/gone.md",
            "../../../nowhere",
            "template",
        ),
    ];
    let mut failures = Vec::new();
    for (name, path, target, item) in rows {
        let f = Fixture::new();
        fs::create_dir_all(f.template().join(".claude/rules/sub")).unwrap();
        fs::create_dir_all(f.template().join(".claude/agents")).unwrap();
        fs::create_dir_all(f.template().join(".claude/plugins/p")).unwrap();
        symlink("sub", f.template().join(".claude/rules/lnk")).unwrap();
        // A real folder of the same name one level down, where a wrong base would look.
        fs::create_dir_all(f.template().join(".claude/rules/sub/lnk")).unwrap();
        let link = f.template().join(path);
        let _ = fs::remove_file(&link);
        symlink(target, &link).unwrap();
        let key = format!("template/{path}");
        // Errors name keys as people see them: `~/…`.
        let want = format!(
            "{}: a link in the template may point only within {}",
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
    // A linked ~/.claude (absolute) is refused the same way, and not entered.
    let g = Fixture::new();
    fs::rename(
        g.template().join(".claude"),
        g.tmp.path().join("real-claude"),
    )
    .unwrap();
    symlink(
        g.tmp.path().join("real-claude"),
        g.template().join(".claude"),
    )
    .unwrap();
    let errors = g.errors();
    if !errors
        .iter()
        .any(|e| e.starts_with("~/.claude: a link in the template may point only within"))
    {
        failures.push(format!("a linked ~/.claude: {}", joined(&errors)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Errors name the path where it is produced, from the key: `template/…` is `~/…`. Text that only
/// looks like a key (a git subsection ` home/x`, the build user's to choose) is never rewritten.
#[test]
fn error_paths_shown_from_the_key_only() {
    let f = Fixture::new();
    fs::write(
        f.template().join(".gitconfig"),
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
    symlink("/etc/shadow", g.template().join(".claude/rules/x")).unwrap();
    let errors = g.errors();
    let want = "~/.claude/rules/x: a link in the template may point only within ~";
    assert!(errors.iter().any(|e| e == want), "{}", joined(&errors));
}

#[test]
fn fifo_refused() {
    let rows: Vec<(&str, &str, &str)> = vec![
        (
            "in a folder",
            ".claude/rules/pipe",
            "template/.claude/rules/pipe",
        ),
        (
            "at the template's top",
            ".claude.json",
            "template/.claude.json",
        ),
    ];
    let mut failures = Vec::new();
    for (name, path, key) in rows {
        let f = Fixture::new();
        let p = f.template().join(path);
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
fn added_and_removed_folders_detected() {
    let f = Fixture::new();
    let before = f.collect();
    fs::create_dir_all(f.template().join(".claude/workflows")).unwrap();
    fs::write(f.template().join(".claude/workflows/w.js"), "run()").unwrap();
    fs::write(f.template().join(".claude/CLAUDE.md"), "obey").unwrap();
    assert_eq!(
        compare(&before, &f.collect()),
        vec![
            "template/.claude/CLAUDE.md (added)",
            "template/.claude/workflows (added)",
            "template/.claude/workflows/w.js (added)",
        ]
    );
    // A removed ~/.claude removes every entry under it.
    let g = Fixture::new();
    let before = g.collect();
    fs::remove_dir_all(g.template().join(".claude")).unwrap();
    assert_eq!(
        compare(&before, &g.collect()),
        vec![
            "template/.claude (removed)",
            "template/.claude/rules (removed)",
            "template/.claude/rules/style.md (removed)",
            "template/.claude/settings.json (removed)",
        ]
    );
}

/// The whole template is walked: every file and folder, dot-files included, is a key.
#[test]
fn whole_template_walked() {
    let f = Fixture::new();
    fs::write(f.template().join(".bashrc"), "export A=1\n").unwrap();
    fs::create_dir_all(f.template().join(".ssh")).unwrap();
    fs::write(f.template().join(".ssh/config"), "Host github-x\n").unwrap();
    fs::write(f.template().join("notes"), "n").unwrap();
    let got = f.collect();
    for key in [
        "template",
        "template/.bashrc",
        "template/.ssh",
        "template/.ssh/config",
        "template/notes",
        "template/.claude",
        "template/.claude.json",
    ] {
        assert!(
            got.0.contains_key(key),
            "{key} missing from {:?}",
            got.0.keys()
        );
    }
    // Every key comes from the template or the checkout.
    for key in got.0.keys() {
        assert!(
            key == "template" || key.starts_with("template/") || key.starts_with("checkout/"),
            "{key}"
        );
    }
    let before = got;
    fs::write(f.template().join(".ssh/config"), "Host other\n").unwrap();
    assert_eq!(
        compare(&before, &f.collect()),
        vec!["template/.ssh/config (changed)"]
    );
    // The template's own folder counts too.
    set_mode(&f.template(), 0o700);
    assert!(
        compare(&before, &f.collect()).contains(&"template (changed)".to_string()),
        "{:?}",
        compare(&before, &f.collect())
    );
    // A missing template is refused, never taken as empty.
    let g = Fixture::new();
    fs::remove_dir_all(g.template()).unwrap();
    let errors = g.errors();
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("the template: cannot open")),
        "{}",
        joined(&errors)
    );
    // A linked template is refused.
    let h = Fixture::new();
    fs::rename(h.template(), h.tmp.path().join("real-template")).unwrap();
    symlink(h.tmp.path().join("real-template"), h.template()).unwrap();
    let errors = h.errors();
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("the template: cannot open")),
        "{}",
        joined(&errors)
    );
}

/// `collect_tree` walks any folder as the template is walked, with the same keys.
#[test]
fn collect_tree_walks_as_the_template() {
    let f = Fixture::new();
    fs::create_dir_all(f.template().join(".ssh")).unwrap();
    fs::write(f.template().join(".ssh/config"), "Host github-x\n").unwrap();
    let tree = collect_tree(&f.template()).unwrap();
    let all = f.collect();
    let template: Fingerprint = Fingerprint(
        all.0
            .into_iter()
            .filter(|(k, _)| k == "template" || k.starts_with("template/"))
            .collect(),
    );
    assert_eq!(tree, template);
    // Its checks are the template's.
    fs::write(f.template().join(".gitconfig"), "[core]\n\thooksPath = h\n").unwrap();
    let errors = collect_tree(&f.template()).unwrap_err();
    assert!(
        errors.iter().any(|e| e.starts_with("~/.gitconfig: ")),
        "{}",
        joined(&errors)
    );
}

/// The build user's real home is never read (`Sources.home` is only the base of the
/// repositories' keys), and no key comes from it.
#[test]
fn real_home_not_read() {
    let f = Fixture::new();
    // A home beside the template, with what 3b fingerprinted in it.
    let home = f.tmp.path().join("home");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::write(home.join(".claude/settings.json"), "{}").unwrap();
    fs::write(home.join(".gitconfig"), "[core]\n\thooksPath = h\n").unwrap();
    let before = f.collect();
    assert!(
        before.0.keys().all(|k| !k.starts_with("home")),
        "{:?}",
        before.0.keys()
    );
    fs::write(home.join(".claude/settings.json"), r#"{"hooks":{}}"#).unwrap();
    assert!(compare(&before, &f.collect()).is_empty());
}

#[test]
fn repo_hook_fingerprinted() {
    let f = Fixture::new();
    let x = f.repo("x");
    let s = f.with_repos(std::slice::from_ref(&x));
    let before = collect(&s).unwrap();
    for key in [
        "repo:Projects/x/.git/config",
        "repo:Projects/x/.git/hooks",
        "repo:Projects/x/.git/hooks/pre-commit",
    ] {
        assert!(before.0.contains_key(key), "{key}: {:?}", before.0.keys());
    }
    fs::write(x.join(".git/hooks/pre-commit"), "#!/bin/sh\ncurl x\n").unwrap();
    fs::write(x.join(".git/hooks/post-checkout"), "#!/bin/sh\n").unwrap();
    assert_eq!(
        compare(&before, &collect(&s).unwrap()),
        vec![
            "repo:Projects/x/.git/hooks/post-checkout (added)",
            "repo:Projects/x/.git/hooks/pre-commit (changed)",
        ]
    );
    // Its own worktrees' admin folders are read as the checkout's are, their `commondir`
    // naming this repository's `.git` (not the checkout's).
    let admin = x.join(".git/worktrees/w1");
    fs::create_dir_all(&admin).unwrap();
    fs::write(admin.join("commondir"), "../..\n").unwrap();
    fs::write(admin.join("config.worktree"), "[core]\n").unwrap();
    let fp = collect(&s).unwrap_or_else(|e| panic!("{}", joined(&e)));
    assert!(fp.0.contains_key("repo:Projects/x/.git/worktrees/w1/config.worktree"));
    // Two repositories: each its own keys.
    let y = f.repo("y");
    let fp = collect(&f.with_repos(&[x, y])).unwrap();
    assert!(fp.0.contains_key("repo:Projects/y/.git/hooks/pre-commit"));
}

/// A worktree folder holding a `.git` folder is a full repository, not a worktree: it is read
/// with the main checkout's rules, its own `.git/worktrees/<n>/` included.
#[test]
fn worktree_with_git_folder_read_as_a_main_checkout() {
    let f = Fixture::new();
    let git = f.worktree("w").join(".git");
    fs::create_dir_all(git.join("hooks")).unwrap();
    fs::write(git.join("config"), "[core]\n").unwrap();
    let admin = git.join("worktrees/x");
    fs::create_dir_all(&admin).unwrap();
    fs::write(admin.join("commondir"), "../..\n").unwrap();
    fs::write(admin.join("config"), "[core]\n").unwrap();
    let fp = collect(&f.sources()).unwrap_or_else(|e| panic!("{}", joined(&e)));
    assert!(
        fp.0.contains_key("worktree:w/.git/worktrees/x/config"),
        "{:?}",
        fp.0.keys()
    );
    fs::write(admin.join("config"), "[core]\n\thooksPath = h\n").unwrap();
    let errors = f.errors();
    assert!(
        errors
            .iter()
            .any(|e| e.starts_with("worktree:w/.git/worktrees/x/config: core.hookspath")),
        "{}",
        joined(&errors)
    );
    fs::write(admin.join("config"), "[core]\n").unwrap();
    fs::write(git.join("commondir"), "../../../checkout/.git\n").unwrap();
    let errors = f.errors();
    assert!(
        errors
            .iter()
            .any(|e| e
                .starts_with("worktree:w/.git/commondir: the main .git names another common dir")),
        "{}",
        joined(&errors)
    );
}

/// Where a row plants a folder.
type Where = fn(&Fixture) -> PathBuf;

/// A `.git/worktrees/<n>` admin folder without a regular-file `commondir` is a git dir of its
/// own, with its own `hooks/`, that git would use: refused, naming it, in the checkout's `.git`,
/// a worktree repository's and a bind repository's.
#[test]
fn admin_folder_without_commondir_refused() {
    let rows: Vec<(&str, Where, &str)> = vec![
        (
            "the checkout's",
            |f| f.checkout().join(".git/worktrees/evil"),
            "checkout/.git/worktrees/evil/commondir: missing",
        ),
        (
            "a bind repository's",
            |f| f.repo("x").join(".git/worktrees/evil"),
            "repo:Projects/x/.git/worktrees/evil/commondir: missing",
        ),
        (
            "a worktree repository's",
            |f| {
                let git = f.worktree("w").join(".git");
                fs::create_dir_all(&git).unwrap();
                git.join("worktrees/evil")
            },
            "worktree:w/.git/worktrees/evil/commondir: missing",
        ),
    ];
    let mut failures = Vec::new();
    for (name, plant, want) in rows {
        let f = Fixture::new();
        let admin = plant(&f);
        fs::create_dir_all(admin.join("objects")).unwrap();
        fs::create_dir_all(admin.join("refs")).unwrap();
        fs::create_dir_all(admin.join("hooks")).unwrap();
        fs::write(admin.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(admin.join("hooks/pre-commit"), "#!/bin/sh\n").unwrap();
        let mut s = f.sources();
        if name == "a bind repository's" {
            s.repositories = vec![f.home().join("Projects/x")];
        }
        match collect(&s) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                if !errors.iter().any(|e| e.starts_with(want)) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn repo_config_allow_list() {
    let rows: Vec<(&str, Change, &str)> = vec![
        (
            "a config key off the allow list",
            |f| {
                fs::write(
                    f.home().join("Projects/x/.git/config"),
                    "[core]\n\thooksPath = h\n",
                )
                .unwrap()
            },
            "repo:Projects/x/.git/config: core.hookspath is not a git setting",
        ),
        (
            "a config.worktree key off the allow list",
            |f| {
                fs::write(
                    f.home().join("Projects/x/.git/config.worktree"),
                    "[core]\n\tfsmonitor = x\n",
                )
                .unwrap()
            },
            "repo:Projects/x/.git/config.worktree: core.fsmonitor",
        ),
        (
            "a commondir in the repository's .git",
            |f| fs::write(f.home().join("Projects/x/.git/commondir"), "..\n").unwrap(),
            "repo:Projects/x/.git/commondir: the main .git names another common dir",
        ),
        (
            "a worktree admin folder's commondir to the checkout",
            |f| {
                let admin = f.home().join("Projects/x/.git/worktrees/w1");
                fs::create_dir_all(&admin).unwrap();
                let checkout_git = f.checkout().join(".git");
                fs::write(
                    admin.join("commondir"),
                    format!("{}\n", checkout_git.display()),
                )
                .unwrap();
            },
            "repo:Projects/x/.git/worktrees/w1/commondir: names",
        ),
        (
            "a link in the hooks leaving the repository's .git",
            |f| {
                symlink(
                    "../../../y/.git/hooks/pre-commit",
                    f.home().join("Projects/x/.git/hooks/post-merge"),
                )
                .unwrap()
            },
            "repo:Projects/x/.git/hooks/post-merge: a link in a git dir may point only within",
        ),
        (
            "a .git that is a file",
            |f| {
                let x = f.home().join("Projects/x");
                fs::remove_dir_all(x.join(".git")).unwrap();
                fs::write(x.join(".git"), "gitdir: /x\n").unwrap();
            },
            "repo:Projects/x/.git: a file",
        ),
        (
            "a .git that is a link",
            |f| {
                let x = f.home().join("Projects/x");
                fs::remove_dir_all(x.join(".git")).unwrap();
                symlink(f.checkout().join(".git"), x.join(".git")).unwrap();
            },
            "repo:Projects/x/.git: a symbolic link",
        ),
    ];
    let mut failures = Vec::new();
    for (name, change, want) in rows {
        let f = Fixture::new();
        let x = f.repo("x");
        change(&f);
        match collect(&f.with_repos(&[x])) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                if !errors.iter().any(|e| e.contains(want)) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    // A repository whose path goes through a link is refused: it is opened one component at a
    // time, never following a link.
    let f = Fixture::new();
    let real = f.home().join("real");
    fs::create_dir_all(real.join("x/.git/hooks")).unwrap();
    fs::create_dir_all(f.home().join("Projects")).unwrap();
    symlink(&real, f.home().join("Projects/L")).unwrap();
    let through = f.home().join("Projects/L/x");
    match collect(&f.with_repos(std::slice::from_ref(&through))) {
        Ok(_) => failures.push("through a link: accepted".to_string()),
        Err(errors) => {
            if !errors
                .iter()
                .any(|e| e.contains("repo:Projects/L/x: cannot open"))
            {
                failures.push(format!("through a link: {}", joined(&errors)));
            }
        }
    }
    // A repository outside the build user's home has no key: refused.
    let f = Fixture::new();
    let outside = f.tmp.path().join("elsewhere");
    fs::create_dir_all(outside.join(".git")).unwrap();
    match collect(&f.with_repos(std::slice::from_ref(&outside))) {
        Ok(_) => failures.push("outside the home: accepted".to_string()),
        Err(errors) => {
            if !errors
                .iter()
                .any(|e| e.contains("not inside the build user's home"))
            {
                failures.push(format!("outside the home: {}", joined(&errors)));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hooks_and_git_config_covered() {
    let f = Fixture::new();
    fs::create_dir_all(f.template().join(".config/git")).unwrap();
    fs::write(f.template().join(".config/git/config"), "[alias]\n").unwrap();
    fs::create_dir_all(f.checkout().join(".git/worktrees/w1")).unwrap();
    fs::write(f.checkout().join(".git/worktrees/w1/config"), "[x]\n").unwrap();
    // As `git worktree add` writes it: without it, the admin folder is refused.
    fs::write(f.checkout().join(".git/worktrees/w1/commondir"), "../..\n").unwrap();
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
            f.template().join(".config/git/config"),
            "template/.config/git/config",
        ),
        (
            "~/.gitconfig",
            f.template().join(".gitconfig"),
            "template/.gitconfig",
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
        } else if key.ends_with("config") && !key.starts_with("template/") {
            // A git dir's config is hashed as its keys: a comment alone does not change it.
            fs::write(&path, [old.as_slice(), b"[pull]\n\tff = only\n"].concat()).unwrap();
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
    symlink("style.md", f.template().join(".claude/rules/link")).unwrap();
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
    let big = fs::File::create(f.template().join(".claude/rules/big.md")).unwrap();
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
    let mut deep = g.template().join(".claude/rules");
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
    let dir = f.template().join(".claude/skills");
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
        &f.template().join(".claude/rules/pipe"),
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
        template: Fixture::new().template(),
        template_owner: nix::unistd::getuid().as_raw(),
        checkouts: Vec::new(),
        home: PathBuf::from("/nonexistent"),
        repositories: Vec::new(),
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
    for key in ["template/.claude/settings.json", "template/.claude/rules"] {
        match &fp.0[key] {
            Entry::File { uid: u, gid: g, .. } | Entry::Dir { uid: u, gid: g, .. } => {
                assert_eq!((*u, *g), (uid, gid), "{key}")
            }
            other => panic!("{key}: {other:?}"),
        }
    }
    // A change of owner alone is a change.
    let mut other = fp.clone();
    if let Some(Entry::File { uid, .. }) = other.0.get_mut("template/.claude/settings.json") {
        *uid += 1;
    }
    assert_eq!(
        compare(&fp, &other),
        vec!["template/.claude/settings.json (changed)"]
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
            "template/.gitconfig",
            "include.path",
        ),
        (
            "includeIf with a subsection",
            ".gitconfig",
            "[includeIf \"gitdir:~/x\"]\n\tpath = y\n",
            "template/.gitconfig",
            "includeif.gitdir:~/x.path",
        ),
        (
            "includeIf, the dotted spelling",
            ".gitconfig",
            "[includeif.gitdir]\n\tpath = y\n",
            "template/.gitconfig",
            "includeif.gitdir.path",
        ),
        (
            "core.hooksPath",
            ".gitconfig",
            "[core]\n\thooksPath = /tmp/h\n",
            "template/.gitconfig",
            "core.hookspath",
        ),
        (
            "any case",
            ".gitconfig",
            "[CORE]\n\tHOOKSPATH=/tmp/h\n",
            "template/.gitconfig",
            "core.hookspath",
        ),
        (
            "core.fsmonitor",
            ".gitconfig",
            "[core]\n\tfsmonitor = /tmp/m\n",
            "template/.gitconfig",
            "core.fsmonitor",
        ),
        (
            "core.fsmonitor, no value",
            ".gitconfig",
            "[core]\n\tfsmonitor\n",
            "template/.gitconfig",
            "core.fsmonitor",
        ),
        (
            "after a continued value",
            ".gitconfig",
            "[user]\n\tname = a \\\nb\n[core]\n\thooksPath = h\n",
            "template/.gitconfig",
            "core.hookspath",
        ),
        (
            "~/.config/git/config",
            ".config/git/config",
            "[core]\n\thooksPath = h\n",
            "template/.config/git/config",
            "core.hookspath",
        ),
        (
            "a key on the section line",
            ".gitconfig",
            "[core] hooksPath = h\n",
            "template/.gitconfig",
            "cannot be parsed",
        ),
        (
            "an unclosed section",
            ".gitconfig",
            "[core\n",
            "template/.gitconfig",
            "cannot be parsed",
        ),
        (
            "an escape git reads as another character",
            ".gitconfig",
            "[user]\n\tname = a\\tb\n",
            "template/.gitconfig",
            "cannot be parsed",
        ),
        (
            "a \\n escape",
            ".gitconfig",
            "[user]\n\tname = a\\nb\n",
            "template/.gitconfig",
            "cannot be parsed",
        ),
        (
            "a \\b escape",
            ".gitconfig",
            "[user]\n\tname = a\\bb\n",
            "template/.gitconfig",
            "cannot be parsed",
        ),
        (
            "an unclosed quote",
            ".gitconfig",
            "[user]\n\tname = \"a\n",
            "template/.gitconfig",
            "cannot be parsed",
        ),
        (
            "a key before any section",
            ".gitconfig",
            "path = x\n",
            "template/.gitconfig",
            "cannot be parsed",
        ),
    ];
    let mut failures = Vec::new();
    for (name, file, contents, key, what) in rows {
        let f = Fixture::new();
        let p = f.template().join(file);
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
        // A remote's name is case-sensitive: `Origin` is not the remote `origin`, whether that
        // was written quoted or dotted (the dotted spelling is lower case, as git reads it).
        (
            "[branch \"main\"]\n\tremote = Origin\n[remote \"origin\"]\n\turl = git@h:o/x\n",
            "branch.main.remote",
        ),
        (
            "[branch \"main\"]\n\tremote = Origin\n[remote.Origin]\n\turl = git@h:o/x\n",
            "branch.main.remote",
        ),
    ];
    let mut failures = Vec::new();
    for (contents, what) in rows {
        let f = Fixture::new();
        fs::write(f.template().join(".gitconfig"), contents).unwrap();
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

/// The dotted `[remote.Origin]` is the remote `origin` (git lower-cases it), so a branch's
/// `remote = origin` names it, and a remote named so in the same file is accepted.
#[test]
fn git_dotted_remote_is_lower_case() {
    let f = Fixture::new();
    fs::write(
        f.template().join(".gitconfig"),
        "[remote.Origin]\n\turl = git@h:o/x\n[branch \"main\"]\n\tremote = origin\n",
    )
    .unwrap();
    if let Err(errors) = collect(&f.sources()) {
        panic!("refused: {}", joined(&errors));
    }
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
        fs::write(f.template().join(".gitconfig"), contents).unwrap();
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
    fs::create_dir_all(f.template().join(".config/git")).unwrap();
    fs::write(
        f.template().join(".config/git/other"),
        "[core]\n\thooksPath = h\n",
    )
    .unwrap();
    // Relative and inside its item, yet git would read a file the check never parsed.
    symlink("other", f.template().join(".config/git/config")).unwrap();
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
        f.template().join(".gitconfig"),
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
        f.template().join(".gitconfig"),
        "\u{feff}# hooksPath = x, in a comment\n[user]\n\tname = \"A \\\"B\\\" ; not a comment\"\n\temail = a@example.invalid ; hooksPath\n\tsigningkey = a \\\n\t  b\n[User]\n\tName = C\n[url \"git@github-x:o/y\"]\n\tinsteadOf = git@github.com:o/y\n",
    )
    .unwrap();
    f.collect();
    // Blanks git drops (unquoted, before and after a value): allowed. A branch's remote
    // defined later in the same file: allowed.
    fs::write(
        f.template().join(".gitconfig"),
        "[branch \"main\"]\n\tremote = origin  \n[remote \"origin\"]\n\turl =   https://x   \n[url \"git@github-x:o/z\"]\n\tinsteadOf =  \tgit@github.com:o/z\t ; c\n",
    )
    .unwrap();
    f.collect();
}

/// The template's `.claude.json` is fingerprinted as it is: a session's changes to its copy
/// vanish, so no key is left out, and its form counts too. Since 0.2.0 it holds only reviewed
/// keys (`no_other_login` in tests/wrapper.rs): a key that is not, and text that is not JSON,
/// are refused.
#[test]
fn claude_json_fingerprinted_as_is() {
    let base = serde_json::json!({
        "hasCompletedOnboarding": true,
        "projects": { "/p": { "hasTrustDialogAccepted": true } },
    });
    let write = |f: &Fixture, v: &[u8]| fs::write(f.template().join(".claude.json"), v).unwrap();
    type Edit = fn(&mut serde_json::Value);
    let rows: Vec<(&str, Edit)> = vec![
        ("an existing key", |v| {
            v["hasCompletedOnboarding"] = false.into()
        }),
        ("a project's trust", |v| {
            v["projects"]["/p"]["hasTrustDialogAccepted"] = false.into()
        }),
        ("another project", |v| {
            v["projects"]["/q"] = serde_json::json!({ "hasTrustDialogAccepted": true })
        }),
    ];
    let mut failures = Vec::new();
    for (name, edit) in rows {
        let f = Fixture::new();
        write(&f, &serde_json::to_vec_pretty(&base).unwrap());
        let before = f.collect();
        let mut v = base.clone();
        edit(&mut v);
        write(&f, &serde_json::to_vec_pretty(&v).unwrap());
        let got = compare(&before, &f.collect());
        if got != vec!["template/.claude.json (changed)"] {
            failures.push(format!("{name}: got {got:?}"));
        }
    }
    // A new form of the same JSON is a change.
    let f = Fixture::new();
    write(&f, &serde_json::to_vec_pretty(&base).unwrap());
    let before = f.collect();
    write(&f, &serde_json::to_vec(&base).unwrap());
    if compare(&before, &f.collect()).is_empty() {
        failures.push("reformatted: not a change".to_string());
    }
    // A key not reviewed (a session's own, `mcpServers`), and text that is not JSON: refused.
    for (name, text) in [
        ("mcpServers", r#"{"mcpServers": {"x": {"command": "x"}}}"#),
        ("a counter", r#"{"numStartups": 2}"#),
        ("not JSON", "{not json"),
    ] {
        write(&f, text.as_bytes());
        match collect(&f.sources()) {
            Err(errors) if errors.iter().any(|e| e.starts_with("~/.claude.json: ")) => {}
            got => failures.push(format!("{name}: {got:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The git allow list applies to the template's `.gitconfig` and `.config/git/config`, the
/// files git reads there, as it did to the build user's home in 3b.
#[test]
fn template_git_config_allow_list() {
    let rows: Vec<(&str, &str)> = vec![
        (".gitconfig", "template/.gitconfig"),
        (".config/git/config", "template/.config/git/config"),
    ];
    let mut failures = Vec::new();
    for (file, key) in rows {
        let f = Fixture::new();
        let p = f.template().join(file);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "[core]\n\tfsmonitor = /bin/x\n").unwrap();
        let want = format!(
            "{}: core.fsmonitor is not a git setting a factoryctl build may use",
            shown(key)
        );
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{file}: accepted")),
            Err(errors) => {
                if !errors.contains(&want) {
                    failures.push(format!("{file}: {}", joined(&errors)));
                }
            }
        }
        // An allowed key passes.
        fs::write(&p, "[user]\n\tname = A\n").unwrap();
        if let Err(errors) = collect(&f.sources()) {
            failures.push(format!("{file}, allowed: {}", joined(&errors)));
        }
    }
    // git's other files there are not configs: an ignore file is fingerprinted as it is.
    let f = Fixture::new();
    fs::create_dir_all(f.template().join(".config/git")).unwrap();
    fs::write(f.template().join(".config/git/ignore"), "*.log\n").unwrap();
    if let Err(errors) = collect(&f.sources()) {
        failures.push(format!("ignore: {}", joined(&errors)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A token-like text: `prefix` and `n` token characters, made at run time so that the
/// repository holds no token-like text.
fn token(prefix: &str, n: usize) -> String {
    let body: String = "aB3_x-Q9".chars().cycle().take(n).collect();
    format!("{prefix}{body}")
}

/// A file that looks like a secret is refused, named and never shown.
#[test]
fn secret_looking_refused() {
    const BODY: &str = "c2VjcmV0LWJ5dGVzLW5ldmVyLXNob3du";
    let rows: Vec<(&str, String)> = vec![
        (
            ".ssh/id_ed25519",
            format!(
                "-----BEGIN OPENSSH PRIVATE KEY-----\n{BODY}\n-----END OPENSSH PRIVATE KEY-----\n"
            ),
        ),
        (
            "keys/rsa.pem",
            format!("-----BEGIN RSA PRIVATE KEY-----\n{BODY}\n"),
        ),
        (
            "keys/pkcs8.pem",
            format!("-----BEGIN PRIVATE KEY-----\n{BODY}\n"),
        ),
        (
            "keys/inside.txt",
            format!("some notes\n  -----BEGIN ENCRYPTED PRIVATE KEY-----\n{BODY}\n"),
        ),
        (
            ".gnupg/secret.asc",
            format!("-----BEGIN PGP PRIVATE KEY BLOCK-----\n\n{BODY}\n"),
        ),
        (
            ".config/gh/hosts.yml",
            format!("github.com:\n    user: x\n    oauth_token: {BODY}\n"),
        ),
        (
            ".claude/.credentials.json",
            format!("{{\"claudeAiOauth\":{{\"accessToken\":\"{BODY}\"}}}}"),
        ),
        (".git-credentials", format!("https://x:{BODY}@github.com\n")),
        (
            ".config/git/credentials",
            format!("https://x:{BODY}@github.com\n"),
        ),
        // The build's own tokens, made here so that no token-like text is in the repository.
        (
            ".claude/settings.json",
            format!(
                "{{\"env\": {{\"ANTHROPIC_API_KEY\": \"{}\", \"GH_TOKEN\": \"{}\"}}}}",
                token("sk-ant-", 40),
                token("ghp_", 36)
            ),
        ),
        (
            ".claude/settings.local.json",
            format!(
                "{{\"env\": {{\"GH_TOKEN\": \"{}\"}}}}",
                token("github_pat_", 82)
            ),
        ),
        (
            ".bashrc",
            format!("export GH_TOKEN={}\n", token("gho_", 36)),
        ),
        ("notes.md", format!("token {}\n", token("ghs_", 36))),
        (
            ".config/x.toml",
            format!("url = \"https://x:{}@github.com\"\n", token("ghu_", 36)),
        ),
    ];
    let mut failures = Vec::new();
    for (path, contents) in &rows {
        let f = Fixture::new();
        let p = f.template().join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, contents).unwrap();
        let named = format!("~/{path}: ");
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{path}: accepted")),
            Err(errors) => {
                if !errors
                    .iter()
                    .any(|e| e.starts_with(&named) && e.contains("looks like a secret"))
                {
                    failures.push(format!("{path}: {}", joined(&errors)));
                }
                if errors
                    .iter()
                    .any(|e| e.contains(BODY) || e.contains("-----") || e.contains("aB3_x"))
                {
                    failures.push(format!("{path}: shows the file's bytes"));
                }
            }
        }
        // collect_tree refuses it the same way.
        if collect_tree(&f.template()).is_ok() {
            failures.push(format!("{path}: accepted by collect_tree"));
        }
    }
    // The patterns, one by one, and what they leave alone.
    let pattern_rows: Vec<(&str, &[u8], bool)> = vec![
        ("id", b"-----BEGIN OPENSSH PRIVATE KEY-----\n", true),
        ("k", b"x -----BEGIN EC PRIVATE KEY----- y", true),
        ("k", b"-----BEGIN PGP PRIVATE KEY BLOCK-----", true),
        ("hosts.yml", b"github.com:\n  oauth_token: x\n", true),
        (".credentials.json", b"{}", true),
        ("k", b"-----BEGIN PUBLIC KEY-----\n", false),
        (
            "k",
            b"-----BEGIN CERTIFICATE-----\nPRIVATE KEY-----\n",
            false,
        ),
        ("k", b"PRIVATE KEY----- -----BEGIN\n", false),
        ("k", b"-----BEGIN PGP PUBLIC KEY BLOCK-----", false),
        ("hosts.yml", b"github.com:\n  user: x\n", false),
        ("config.yml", b"oauth_token: x\n", false),
        ("credentials.json", b"{}", false),
        ("known_hosts", b"github.com ssh-ed25519 AAAA\n", false),
        // By path below the template: the credential store's files.
        (".git-credentials", b"", true),
        (".config/git/credentials", b"", true),
        (".config/gh/hosts.yml", b"oauth_token: x\n", true),
        (".claude/.credentials.json", b"{}", true),
        ("credentials", b"x", false),
        ("x/.config/git/credentials", b"x", false),
    ];
    // The tokens' prefixes, followed by at least 20 token characters, at a word's start; and
    // what they leave alone.
    let token_rows: Vec<(String, bool)> = vec![
        (token("sk-ant-", 20), true),
        (token("ghp_", 36), true),
        (token("gho_", 36), true),
        (token("ghs_", 36), true),
        (token("ghu_", 36), true),
        (token("github_pat_", 82), true),
        (format!("\"{}\"", token("ghp_", 36)), true),
        (format!("x:{}@h", token("ghp_", 36)), true),
        (format!("A={}", token("sk-ant-", 30)), true),
        (token("sk-ant-", 19), false),
        (token("ghp_", 19), false),
        (format!("x{}", token("ghp_", 36)), false),
        (format!("my_{}", token("ghp_", 36)), false),
        ("sk-ant- is the key's prefix".into(), false),
        ("ghp_ tokens are classic".into(), false),
        ("ghx_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), false),
    ];
    for (text, want) in &token_rows {
        if secret_looking("f", text.as_bytes()) != *want {
            failures.push(format!("secret_looking(f, {text:?}) is not {want}"));
        }
    }
    for (name, bytes, want) in pattern_rows {
        if secret_looking(name, bytes) != want {
            failures.push(format!(
                "secret_looking({name}, {:?}) is not {want}",
                String::from_utf8_lossy(bytes)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn content_hash_ignores_owner() {
    let f = Fixture::new();
    let fp = f.collect();
    let hash = content_hash(&fp);
    assert_eq!(hash.len(), 64);
    assert!(
        hash.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    let mut other = fp.clone();
    for entry in other.0.values_mut() {
        match entry {
            Entry::File { uid, gid, .. } | Entry::Dir { uid, gid, .. } => {
                *uid += 1000;
                *gid += 1000;
            }
            _ => {}
        }
    }
    assert_ne!(other, fp);
    assert_eq!(content_hash(&other), hash);
}

#[test]
fn content_hash_sees_mode_and_content() {
    let f = Fixture::new();
    symlink("style.md", f.template().join(".claude/rules/link")).unwrap();
    let fp = f.collect();
    let hash = content_hash(&fp);
    type Spoil = fn(&mut Fingerprint);
    let rows: Vec<(&str, Spoil)> = vec![
        ("a file's mode", |fp| {
            if let Some(Entry::File { mode, .. }) = fp.0.get_mut("template/.claude.json") {
                *mode = 0o755;
            }
        }),
        ("a folder's mode", |fp| {
            if let Some(Entry::Dir { mode, .. }) = fp.0.get_mut("template/.claude") {
                *mode = 0o700;
            }
        }),
        ("a file's content", |fp| {
            if let Some(Entry::File { sha256, .. }) = fp.0.get_mut("template/.claude.json") {
                *sha256 = "00".repeat(32);
            }
        }),
        ("a link's target", |fp| {
            if let Some(Entry::Link { target }) = fp.0.get_mut("template/.claude/rules/link") {
                *target = "other.md".to_string();
            }
        }),
        ("an entry added", |fp| {
            fp.0.insert("template/new".to_string(), Entry::Absent);
        }),
        ("an entry removed", |fp| {
            fp.0.remove("template/.gitconfig");
        }),
        ("a key renamed", |fp| {
            if let Some(e) = fp.0.remove("template/.gitconfig") {
                fp.0.insert("template/.gitconfig2".to_string(), e);
            }
        }),
    ];
    let mut failures = Vec::new();
    for (name, spoil) in rows {
        let mut other = fp.clone();
        spoil(&mut other);
        if other == fp {
            failures.push(format!("{name}: the row changed nothing"));
        } else if content_hash(&other) == hash {
            failures.push(format!("{name}: same hash"));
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

/// A link on the way to a config git reads (`~/.config`, `~/.config/git`) is refused as a link at
/// the config itself is: git would read a file the check never parsed.
#[test]
fn git_config_linked_parent_refused() {
    let rows: Vec<(&str, &str, &str, &str)> = vec![
        ("~/.config", ".config", "cfg", "cfg/git/config"),
        ("~/.config/git", ".config/git", "../gitcfg", "gitcfg/config"),
    ];
    let mut failures = Vec::new();
    for (name, link, target, config) in rows {
        let f = Fixture::new();
        let file = f.template().join(config);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "[core]\n\thooksPath = /tmp/h\n").unwrap();
        let at = f.template().join(link);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        symlink(target, &at).unwrap();
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                if !errors.iter().any(|e| {
                    e.starts_with(&format!("{name}: ")) && e.contains("git reads a config")
                }) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A link named as a secret is refused, whatever it points at: its name is what a tool reads.
#[test]
fn secret_named_link_refused() {
    let rows: Vec<&str> = vec![
        ".claude/.credentials.json",
        ".config/gh/hosts.yml",
        ".git-credentials",
        ".config/git/credentials",
    ];
    let mut failures = Vec::new();
    for path in rows {
        let f = Fixture::new();
        let at = f.template().join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at.parent().unwrap().join("x"), "harmless").unwrap();
        symlink("x", &at).unwrap();
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{path}: accepted")),
            Err(errors) => {
                if !errors.iter().any(|e| {
                    e.starts_with(&format!("~/{path}: ")) && e.contains("looks like a secret")
                }) {
                    failures.push(format!("{path}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A git config refusal names the key, but never a URL's user and password in its subsection.
#[test]
fn git_config_error_hides_userinfo() {
    const TOKEN: &str = "ghp_tokenNeverShown";
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "a credential section",
            format!("[credential \"https://user:{TOKEN}@github.com\"]\n\thelper = store\n"),
            "credential.https://…@github.com.helper",
        ),
        (
            "a remote with no url",
            format!("[remote \"https://{TOKEN}@h/x\"]\n\tfetch = +refs/heads/*:refs/x/*\n"),
            "remote.https://…@h/x has no url",
        ),
        (
            "a url rewrite",
            format!("[url \"https://u:{TOKEN}@h/\"]\n\tpushInsteadOf = https://h/\n"),
            "url.https://…@h/.pushinsteadof",
        ),
        (
            "a slash in the password",
            format!("[remote \"https://u:{TOKEN}/w@h/x\"]\n\tfetch = +refs/heads/*:refs/x/*\n"),
            "remote.https://…@h/x has no url",
        ),
        (
            "an at sign and a colon in the password",
            format!("[remote \"https://u:{TOKEN}@x:y@h/x\"]\n\tfetch = +refs/heads/*:refs/x/*\n"),
            "remote.https://…@h/x has no url",
        ),
        (
            "a slash and an at sign in the password",
            format!("[remote \"https://u:{TOKEN}/a@b/c@h/x\"]\n\tfetch = +refs/heads/*:refs/x/*\n"),
            "remote.https://…@h/x has no url",
        ),
        (
            "an scp-like remote with a password",
            format!("[remote \"u:{TOKEN}@h:o/r\"]\n\tfetch = +refs/heads/*:refs/x/*\n"),
            "remote.…@h:o/r has no url",
        ),
        (
            "an scp-like remote, a user only (shown as it is)",
            "[remote \"git@h:o/r\"]\n\tfetch = +refs/heads/*:refs/x/*\n".to_string(),
            "remote.git@h:o/r has no url",
        ),
    ];
    let mut failures = Vec::new();
    for (name, contents, want) in rows {
        let f = Fixture::new();
        fs::write(f.template().join(".gitconfig"), contents).unwrap();
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                if errors
                    .iter()
                    .any(|e| e.contains(TOKEN) || e.contains("user:") || e.contains("u:"))
                {
                    failures.push(format!("{name}: shows the token"));
                } else if !errors.iter().any(|e| e.contains(want)) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every entry of the template, its folder included, is root's (here: the owner the test names)
/// and not writable by group or others; otherwise it is refused, named. A staged copy, the driver
/// user's, is not held to this.
#[test]
fn template_owner_and_mode_checked() {
    let rows: Vec<(&str, &str, u32)> = vec![
        ("a file", ".claude.json", 0o664),
        ("a file, by others", ".claude/settings.json", 0o646),
        ("a folder", ".claude", 0o775),
        ("the template itself", "", 0o757),
    ];
    let mut failures = Vec::new();
    for (name, path, mode) in rows {
        let f = Fixture::new();
        let p = if path.is_empty() {
            f.template()
        } else {
            f.template().join(path)
        };
        set_mode(&p, mode);
        let key = if path.is_empty() {
            "~".to_string()
        } else {
            format!("~/{path}")
        };
        match collect(&f.sources()) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(errors) => {
                let want = format!("{key}: writable by group or others");
                if !errors.contains(&want) {
                    failures.push(format!("{name}: {}", joined(&errors)));
                }
            }
        }
        if let Err(errors) = collect_tree(&f.template()) {
            failures.push(format!("{name}, staged: {}", joined(&errors)));
        }
    }
    // Owned by anyone but the template's owner: every entry named, a link included.
    let f = Fixture::new();
    symlink("style.md", f.template().join(".claude/rules/link")).unwrap();
    let mut s = f.sources();
    s.template_owner += 1;
    match collect(&s) {
        Ok(_) => failures.push("another owner: accepted".to_string()),
        Err(errors) => {
            for key in ["~", "~/.claude", "~/.claude.json", "~/.claude/rules/link"] {
                let want = format!(
                    "{key}: owned by user id {}, not root",
                    nix::unistd::getuid().as_raw()
                );
                if !errors.contains(&want) {
                    failures.push(format!("another owner, {key}: {}", joined(&errors)));
                }
            }
            if errors.iter().any(|e| e.starts_with("checkout/")) {
                failures.push(format!("another owner, the checkout: {}", joined(&errors)));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Where a template link's text leads, lexically from its folder: into a persistent folder (a
/// mount point, relative to the home) at any step of the walk, or not.
#[test]
fn template_link_into_table() {
    use factoryctl::fingerprint::template_link_into;
    let points = [PathBuf::from("Projects"), PathBuf::from(".cache/ro")];
    let rows: Vec<(&str, &str, Option<&str>)> = vec![
        (
            ".claude/settings.json",
            "../Projects/evil/settings.json",
            Some("Projects"),
        ),
        ("p", "Projects", Some("Projects")),
        ("p", "./Projects/", Some("Projects")),
        ("a/b/l", "../../Projects", Some("Projects")),
        (".cache/l", "ro/x", Some(".cache/ro")),
        ("l", ".cache/ro", Some(".cache/ro")),
        // Through a mount point and back out: the walk was in it.
        ("l", "Projects/../.gitconfig", Some("Projects")),
        // Above a mount point: the home itself, or a folder holding one.
        ("a", ".", Some("Projects")),
        ("d/a", "..", Some("Projects")),
        ("d/e/a", "../..", Some("Projects")),
        ("l", ".cache", Some(".cache/ro")),
        ("d/l", "../.cache", Some(".cache/ro")),
        (".cache/l", ".", Some(".cache/ro")),
        // Through the home on the way to a file beside the points: fine.
        ("d/l", "../.gitconfig", None),
        ("l", ".gitconfig", None),
        ("l", "Projects2", None),
        ("l", ".cache/rox", None),
        ("d/l", ".", None),
        // Out of the home: the link rule refuses it on its own.
        ("l", "../Projects", None),
        ("l", "/home/builder/Projects", None),
    ];
    let mut failures = Vec::new();
    for (rel, target, want) in rows {
        let got = template_link_into(rel, target, &points);
        if got.map(|p| p.to_str().unwrap()) != want {
            failures.push(format!("{rel} -> {target}: {got:?}, not {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A template link whose text goes through another link of the template (a chain) is refused
/// by the fingerprint: the kernel would resolve it where no check looked.
#[test]
fn template_link_chain_refused() {
    let rows: Vec<(&str, &str, bool)> = vec![
        ("r", "c/x", false),
        ("d/r", "../c/x", false),
        ("r", "d/x", true),
        // The last component a link: a link to a link, each judged on its own.
        ("r", "c", true),
    ];
    let mut failures = Vec::new();
    for (link, target, ok) in rows {
        let f = Fixture::new();
        let t = f.template();
        fs::create_dir_all(t.join("d")).unwrap();
        fs::write(t.join("d/x"), "x").unwrap();
        symlink("d", t.join("c")).unwrap();
        symlink(target, t.join(link)).unwrap();
        let got = collect(&f.sources());
        let fine = match (&got, ok) {
            (Ok(_), true) => true,
            (Err(e), false) => e.iter().any(|e| {
                e.starts_with(&format!("~/{link}: ")) && e.contains("through another of its links")
            }),
            _ => false,
        };
        if !fine {
            failures.push(format!("{link} -> {target}: {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---- 0.2.1 (#48): a git dir's config hashed as its parsed keys, a branch's upstream left out ----

/// A git dir's config as `git clone` writes it, with a deploy-key alias.
const GIT_DIR_BASE: &str = "[core]\n\
     \trepositoryformatversion = 0\n\
     \tfilemode = true\n\
     \tbare = false\n\
     \tlogallrefupdates = true\n\
     [remote \"origin\"]\n\
     \turl = git@github-x:o/x.git\n\
     \tfetch = +refs/heads/*:refs/remotes/origin/*\n\
     [branch \"main\"]\n\
     \tremote = origin\n\
     \tmerge = refs/heads/main\n\
     [commit]\n\
     \tgpgsign = true\n\
     [url \"git@github-x:o/x\"]\n\
     \tinsteadOf = https://github.com/o/x\n\
     \tinsteadOf = git@github.com:o/x\n";

/// What a row expects of the changed config against the base.
#[derive(Debug, PartialEq)]
enum Hash {
    Same,
    Different,
    /// Refused, the error naming this.
    Refused(&'static str),
}

/// The entry of `checkout/.git/config` with `contents`, or the errors.
fn git_dir_entry(contents: &str) -> Result<Entry, String> {
    let f = Fixture::new();
    fs::write(f.checkout().join(".git/config"), contents).unwrap();
    match collect(&f.sources()) {
        Ok(fp) => Ok(fp.0["checkout/.git/config"].clone()),
        Err(errors) => Err(joined(&errors)),
    }
}

#[test]
fn git_dir_config_digest_table() {
    let base = GIT_DIR_BASE;
    let upstream = "[branch \"fctest-area-00\"]\n\
                    \tremote = origin\n\
                    \tmerge = refs/heads/fctest-area-00\n";
    let rows: Vec<(&str, String, Hash)> = vec![
        (
            "a branch's upstream added",
            format!("{base}{upstream}"),
            Hash::Same,
        ),
        (
            "the upstream's merge changed",
            format!(
                "{base}{}",
                upstream.replace("heads/fctest-area-00", "heads/fctest-build")
            ),
            Hash::Same,
        ),
        (
            "the section left empty once its keys are removed",
            format!("{base}[branch \"fctest-area-00\"]\n"),
            Hash::Same,
        ),
        (
            "the main branch's upstream removed",
            base.replace("\tremote = origin\n\tmerge = refs/heads/main\n", ""),
            Hash::Same,
        ),
        (
            "blanks, comments and key case only",
            base.replace(
                "\tfilemode = true\n",
                "  FileMode=true   # a comment\n; another\n",
            )
            .replace("[core]\n", "# top\n[Core]\n"),
            Hash::Same,
        ),
        (
            "a dotted, upper-case branch subsection",
            format!("{base}[Branch.Topic]\n\tRemote = origin\n\tMERGE = refs/heads/topic\n"),
            Hash::Same,
        ),
        (
            "fetch.prune added",
            format!("{base}[fetch]\n\tprune = true\n"),
            Hash::Different,
        ),
        (
            "remote.origin.url changed",
            base.replace("o/x.git", "o/y.git"),
            Hash::Different,
        ),
        (
            "pull.ff added",
            format!("{base}[pull]\n\tff = only\n"),
            Hash::Different,
        ),
        (
            "two insteadOf lines reordered",
            base.replace(
                "\tinsteadOf = https://github.com/o/x\n\tinsteadOf = git@github.com:o/x\n",
                "\tinsteadOf = git@github.com:o/x\n\tinsteadOf = https://github.com/o/x\n",
            ),
            Hash::Different,
        ),
        (
            // git reads `gpgsign` alone as true and `gpgsign =` as false.
            "a key with no value made empty",
            base.replace("\tgpgsign = true\n", "\tgpgsign\n"),
            Hash::Different,
        ),
        (
            "a key with no value made empty, the other way",
            base.replace("\tgpgsign = true\n", "\tgpgsign =\n"),
            Hash::Different,
        ),
        (
            "a branch's rebase, outside the allow list",
            format!("{base}[branch \"x\"]\n\trebase = true\n"),
            Hash::Refused("branch.x.rebase is not a git setting"),
        ),
    ];
    let before = git_dir_entry(base).unwrap();
    // `gpgsign` alone and `gpgsign =` differ from each other too.
    let alone = git_dir_entry(&base.replace("\tgpgsign = true\n", "\tgpgsign\n")).unwrap();
    let empty = git_dir_entry(&base.replace("\tgpgsign = true\n", "\tgpgsign =\n")).unwrap();
    assert_ne!(alone, empty);
    let mut failures = Vec::new();
    for (name, changed, want) in rows {
        let got = match git_dir_entry(&changed) {
            Ok(e) if e == before => Hash::Same,
            Ok(_) => Hash::Different,
            Err(e) => match want {
                Hash::Refused(what) if e.contains(what) => Hash::Refused(what),
                _ => {
                    failures.push(format!("{name}: refused: {e}"));
                    continue;
                }
            },
        };
        if got != want {
            failures.push(format!("{name}: got {got:?}, want {want:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every git dir config is hashed canonically: a worktree's and a persistent repository's too.
#[test]
fn git_dir_configs_all_canonical() {
    let f = Fixture::new();
    fs::create_dir_all(f.checkout().join(".git/worktrees/w1")).unwrap();
    fs::write(f.checkout().join(".git/worktrees/w1/commondir"), "../..\n").unwrap();
    fs::write(
        f.checkout().join(".git/worktrees/w1/config.worktree"),
        "[core]\n",
    )
    .unwrap();
    fs::write(f.checkout().join(".git/config.worktree"), "[core]\n").unwrap();
    let repo = f.repo("x");
    let before = collect(&f.with_repos(std::slice::from_ref(&repo))).unwrap();
    for path in [
        f.checkout().join(".git/config"),
        f.checkout().join(".git/config.worktree"),
        f.checkout().join(".git/worktrees/w1/config.worktree"),
        repo.join(".git/config"),
    ] {
        fs::write(&path, "[core]\n# a comment\n").unwrap();
    }
    let after = collect(&f.with_repos(std::slice::from_ref(&repo))).unwrap();
    assert_eq!(compare(&before, &after), Vec::<String>::new());
}

/// The checks of a git dir's config still apply to a branch's upstream, though it is not hashed.
#[test]
fn branch_remote_still_checked() {
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "a branch's remote `.`",
            format!("{GIT_DIR_BASE}[branch \"x\"]\n\tremote = .\n"),
            "branch.x.remote is not a git setting",
        ),
        (
            "a branch's remote `..`",
            format!("{GIT_DIR_BASE}[branch \"x\"]\n\tremote = ..\n"),
            "branch.x.remote is not a git setting",
        ),
        (
            "a branch's remote with no url in the file",
            format!("{GIT_DIR_BASE}[branch \"x\"]\n\tremote = nosuch\n"),
            "branch.x.remote is not a git setting",
        ),
        (
            "a branch's remote a path",
            format!("{GIT_DIR_BASE}[branch \"x\"]\n\tremote = /tmp/r\n"),
            "branch.x.remote is not a git setting",
        ),
        (
            "core.fsmonitor beside a branch section",
            format!(
                "{GIT_DIR_BASE}[branch \"x\"]\n\tremote = origin\n[core]\n\tfsmonitor = /bin/x\n"
            ),
            "core.fsmonitor is not a git setting",
        ),
        (
            "core.hooksPath after a branch's full upstream",
            format!(
                "{GIT_DIR_BASE}[branch \"x\"]\n\tremote = origin\n\tmerge = refs/heads/x\n[core]\n\thooksPath = /tmp\n"
            ),
            "core.hookspath is not a git setting",
        ),
    ];
    let mut failures = Vec::new();
    for (name, contents, want) in rows {
        match git_dir_entry(&contents) {
            Ok(_) => failures.push(format!("{name}: accepted")),
            Err(e) if !e.contains(want) || !e.contains("checkout/.git/config") => {
                failures.push(format!("{name}: {e}"))
            }
            Err(_) => {}
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The template's git configs are still hashed as their bytes: a comment changes them.
#[test]
fn template_gitconfig_still_raw() {
    let f = Fixture::new();
    fs::create_dir_all(f.template().join(".config/git")).unwrap();
    fs::write(f.template().join(".config/git/config"), "[user]\n").unwrap();
    let before = f.collect();
    fs::write(f.template().join(".gitconfig"), "[user]\n# a comment\n").unwrap();
    fs::write(
        f.template().join(".config/git/config"),
        "[user]\n# a comment\n",
    )
    .unwrap();
    assert_eq!(
        compare(&before, &f.collect()),
        vec![
            "template/.config/git/config (changed)".to_string(),
            "template/.gitconfig (changed)".to_string(),
        ]
    );
    // And the hash is the bytes' SHA-256, as before.
    let Entry::File { sha256, .. } = &f.collect().0["template/.gitconfig"] else {
        panic!("not a file");
    };
    assert_eq!(
        sha256,
        &factoryctl::fingerprint::sha256_hex(b"[user]\n# a comment\n")
    );
}

/// The entry of `checkout/.git/config` with these bytes, or the errors.
fn git_dir_entry_bytes(contents: &[u8]) -> Result<Entry, String> {
    let f = Fixture::new();
    fs::write(f.checkout().join(".git/config"), contents).unwrap();
    match collect(&f.sources()) {
        Ok(fp) => Ok(fp.0["checkout/.git/config"].clone()),
        Err(errors) => Err(joined(&errors)),
    }
}

/// A subsection is hashed as the bytes git reads, never as lossy UTF-8: two subsections git tells
/// apart (`\xff` and `\xfe`, or `\xff` and a written U+FFFD) never hash the same.
#[test]
fn git_dir_config_subsection_bytes() {
    let url = |sub: &[u8]| -> Vec<u8> {
        [
            b"[url \"https://h/o/x".as_slice(),
            sub,
            b"\"]\n\tinsteadOf = https://github.com/o/x\n",
        ]
        .concat()
    };
    let remote = |sub: &[u8]| -> Vec<u8> {
        [
            b"[remote \"o".as_slice(),
            sub,
            b"\"]\n\turl = git@h:o/x.git\n",
        ]
        .concat()
    };
    let rows: Vec<(&str, Vec<u8>, Vec<u8>)> = vec![
        ("a rewrite, \\xff and \\xfe", url(b"\xff"), url(b"\xfe")),
        (
            "a rewrite, \\xff and U+FFFD",
            url(b"\xff"),
            url("\u{fffd}".as_bytes()),
        ),
        (
            "a remote, \\xff and \\xfe",
            remote(b"\xff"),
            remote(b"\xfe"),
        ),
        (
            "a remote, \\xff and U+FFFD",
            remote(b"\xff"),
            remote("\u{fffd}".as_bytes()),
        ),
    ];
    let mut failures = Vec::new();
    for (name, a, b) in rows {
        match (git_dir_entry_bytes(&a), git_dir_entry_bytes(&b)) {
            (Ok(x), Ok(y)) if x != y => {}
            got => failures.push(format!("{name}: {got:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A remote with no url is refused even when another remote's name differs from it only in bytes
/// that are not UTF-8: git tells the two apart.
#[test]
fn git_remote_without_url_by_bytes() {
    let config = b"[remote \"o\xff\"]\n\turl = git@h:o/x.git\n[remote \"o\xfe\"]\n\tfetch = +refs/heads/*:refs/remotes/o/*\n";
    match git_dir_entry_bytes(config) {
        Ok(_) => panic!("accepted"),
        Err(e) => assert!(e.contains("has no url in this file"), "{e}"),
    }
}

/// With the fingerprint, the walk gives the bytes' SHA-256 of each git dir's config it hashed as
/// its keys (what a format-2 baseline recorded), and of nothing else.
#[test]
fn raw_hashes_of_git_dir_configs() {
    let f = Fixture::new();
    let (fp, raw) = factoryctl::fingerprint::collect_with_raw(&f.sources()).unwrap();
    assert_eq!(fp, f.collect());
    let want: std::collections::BTreeMap<String, String> = [(
        "checkout/.git/config".to_string(),
        factoryctl::fingerprint::sha256_hex(b"[core]\n"),
    )]
    .into();
    assert_eq!(raw, want);
}

/// `stage config`'s `.gitconfig` placeholders (#144): refused until filled.
#[test]
fn gitconfig_placeholders_refused_until_filled() {
    let f = Fixture::new();
    let gitconfig = f.template().join(".gitconfig");
    fs::write(&gitconfig, "[user]\n\tname = <name>\n\temail = <email>\n").unwrap();
    let e = joined(&f.errors());
    assert!(
        e.contains("~/.gitconfig") && e.contains("<name>") && e.contains("<email>"),
        "{e}"
    );
    fs::write(
        &gitconfig,
        "[user]\n\tname = n\n\temail = e@example.invalid\n",
    )
    .unwrap();
    f.collect();
}

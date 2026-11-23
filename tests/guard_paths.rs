mod common;

use common::{TestHomes, fixture_build};
use factoryctl::config::BuildConfig;
use factoryctl::guard::paths::{Location, builds_for_cwd, locate, repo_roots};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

struct Tree {
    _tmp: tempfile::TempDir,
    root: PathBuf, // canonical tmp
    build: BuildConfig,
    homes: TestHomes,
}

impl Tree {
    fn new() -> Tree {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let build = fixture_build(&root);
        fs::create_dir_all(&build.checkout).unwrap();
        fs::create_dir_all(build.worktrees.join("m39-area-03/src")).unwrap();
        fs::write(build.worktrees.join("m39-area-03/.git"), "gitdir: x").unwrap();
        fs::create_dir_all(root.join("home/builder/.claude")).unwrap();
        let homes = TestHomes(root.clone());
        Tree {
            _tmp: tmp,
            root,
            build,
            homes,
        }
    }
    fn wt(&self) -> PathBuf {
        self.build.worktrees.join("m39-area-03")
    }
    fn loc(&self, path: &str, cwd: &Path) -> Vec<Location> {
        locate(path, cwd, std::slice::from_ref(&self.build), &self.homes)
    }
}

fn has_repo(locs: &[Location], root: &Path, rel: &str) -> bool {
    locs.iter()
        .any(|l| matches!(l, Location::Repo { root: r, rel: x, .. } if r == root && x == rel))
}

fn repo(locs: Vec<Location>) -> (PathBuf, String) {
    locs.iter()
        .find_map(|l| match l {
            Location::Repo { root, rel, .. } => Some((root.clone(), rel.clone())),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no repo location in {locs:?}"))
}

#[test]
fn relative_in_worktree() {
    let t = Tree::new();
    assert_eq!(
        repo(t.loc(".github/x", &t.wt())),
        (t.wt(), ".github/x".into())
    );
}

#[test]
fn absolute_in_checkout() {
    let t = Tree::new();
    let p = format!("{}/docs/CLAUDE.md", t.build.checkout.display());
    assert_eq!(
        repo(t.loc(&p, &t.wt())),
        (t.build.checkout.clone(), "docs/CLAUDE.md".into())
    );
}

#[test]
fn dotdot_escapes() {
    let t = Tree::new();
    let cwd = t.wt().join("src");
    assert_eq!(
        repo(t.loc("../../../Consultologist-Blazor/.github/a", &cwd)),
        (t.build.checkout.clone(), ".github/a".into())
    );
}

#[test]
fn symlink_into_protected() {
    let t = Tree::new();
    fs::create_dir_all(t.build.checkout.join(".github")).unwrap();
    fs::create_dir_all(t.wt().join("docs")).unwrap();
    symlink(t.build.checkout.join(".github"), t.wt().join("docs/x")).unwrap();
    assert!(has_repo(
        &t.loc("docs/x/ci.yml", &t.wt()),
        &t.build.checkout,
        ".github/ci.yml"
    ));
}

#[test]
fn dangling_and_relative_symlinks_are_followed() {
    let t = Tree::new();
    symlink("../../Consultologist-Blazor/.github", t.wt().join("link")).unwrap();
    assert!(has_repo(
        &t.loc("link/ci.yml", &t.wt()),
        &t.build.checkout,
        ".github/ci.yml"
    ));
}

#[test]
fn symlink_loop_does_not_panic() {
    let t = Tree::new();
    symlink("loop", t.wt().join("loop")).unwrap();
    let _ = t.loc("loop/x", &t.wt());
}

#[test]
fn not_yet_existing_file() {
    let t = Tree::new();
    assert_eq!(
        repo(t.loc("new/dir/CLAUDE.md", &t.wt())),
        (t.wt(), "new/dir/CLAUDE.md".into())
    );
}

#[test]
fn root_itself_has_empty_rel() {
    let t = Tree::new();
    assert_eq!(repo(t.loc(".", &t.wt())), (t.wt(), String::new()));
}

#[test]
fn claude_config() {
    let t = Tree::new();
    let home = t.root.join("home/builder");
    for p in [
        format!("{}/.claude/settings.json", home.display()),
        format!("{}/.claude.json", home.display()),
        format!("{}/.claude", home.display()),
        "~/.claude/CLAUDE.md".to_string(),
    ] {
        assert!(t.loc(&p, &t.wt()).contains(&Location::ClaudeConfig), "{p}");
    }
    let locs = t.loc(&format!("{}/.claude.jsonx", home.display()), &t.wt());
    assert!(locs.iter().all(|l| matches!(l, Location::Elsewhere(_))));
}

#[test]
fn elsewhere() {
    let t = Tree::new();
    assert_eq!(
        t.loc("/tmp/x", &t.wt()),
        vec![Location::Elsewhere("/tmp/x".into())]
    );
}

#[test]
fn tilde_into_a_repository() {
    let t = Tree::new();
    assert_eq!(
        repo(t.loc("~/Projects/Consultologist-Blazor/.github/a", &t.wt())),
        (t.build.checkout.clone(), ".github/a".into())
    );
}

#[test]
fn tilde_without_a_home_is_unchecked() {
    let t = Tree::new();
    let mut b = t.build.clone();
    b.build_user = "nobody-here".into();
    let loc = locate("~/x", Path::new("/work"), &[b], &t.homes);
    assert!(
        matches!(loc.as_slice(), [Location::Unchecked(_)]),
        "{loc:?}"
    );
}

#[test]
fn worktree_without_git_is_still_a_root() {
    let t = Tree::new();
    let w = t.build.worktrees.join("w");
    let p = format!("{}/.github/ci.yml", w.display());
    assert!(has_repo(&t.loc(&p, Path::new("/")), &w, ".github/ci.yml"));
}

#[test]
fn the_worktrees_folder_itself_is_unchecked() {
    let t = Tree::new();
    let locs = t.loc(t.build.worktrees.to_str().unwrap(), Path::new("/"));
    assert!(locs.iter().any(|l| matches!(l, Location::Unchecked(_))));
}

#[test]
fn resolved_nesting_is_unchecked() {
    let t = Tree::new();
    fs::create_dir_all(t.build.checkout.join("wt")).unwrap();
    fs::remove_dir_all(&t.build.worktrees).unwrap();
    symlink(t.build.checkout.join("wt"), &t.build.worktrees).unwrap();
    let locs = t.loc("x", &t.build.checkout);
    assert!(
        locs.iter()
            .any(|l| matches!(l, Location::Unchecked(r) if r.contains("nested"))),
        "{locs:?}"
    );
}

#[test]
fn symlinked_home_component() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().canonicalize().unwrap();
    let via = real.join("via");
    symlink(&real, &via).unwrap();
    let build = fixture_build(&via);
    fs::create_dir_all(&build.checkout).unwrap();
    symlink("/tmp/x", build.checkout.join("CLAUDE.md")).unwrap();
    let locs = locate(
        "CLAUDE.md",
        &build.checkout,
        std::slice::from_ref(&build),
        &TestHomes(via.clone()),
    );
    assert!(
        locs.iter()
            .any(|l| matches!(l, Location::Repo { rel, .. } if rel == "CLAUDE.md")),
        "{locs:?}"
    );
}

#[test]
fn repo_roots_lists_checkout_content_and_worktrees() {
    let t = Tree::new();
    let roots = repo_roots(&t.build);
    assert!(roots.contains(&t.build.checkout));
    assert!(roots.contains(&t.build.worktrees));
    assert_eq!(roots.len(), 1 + 3 + 1);
}

fn second_build(t: &Tree) -> BuildConfig {
    let mut b = t.build.clone();
    b.name = "other".into();
    b.checkout = t.root.join("other/checkout");
    b.worktrees = t.root.join("other/worktrees");
    b.content_repositories.clear();
    fs::create_dir_all(&b.checkout).unwrap();
    b
}

#[test]
fn cwd_selects_one_build() {
    let t = Tree::new();
    let other = second_build(&t);
    let builds = [t.build.clone(), other.clone()];
    let picked = builds_for_cwd(&other.checkout, &builds);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].name, "other");
}

#[test]
fn unknown_cwd_selects_all() {
    let t = Tree::new();
    let builds = [t.build.clone(), second_build(&t)];
    assert_eq!(builds_for_cwd(Path::new("/nowhere"), &builds).len(), 2);
}

#[test]
fn symlinked_worktree_is_not_a_root() {
    let t = Tree::new();
    fs::create_dir_all(t.build.checkout.join(".github")).unwrap();
    symlink(
        t.build.checkout.join(".github"),
        t.build.worktrees.join("evil"),
    )
    .unwrap();
    let via = t.build.worktrees.join("evil/ci.yml");
    assert!(has_repo(
        &t.loc(via.to_str().unwrap(), Path::new("/")),
        &t.build.checkout,
        ".github/ci.yml"
    ));
    let p = format!("{}/.github/ci.yml", t.build.checkout.display());
    let locs = t.loc(&p, &t.wt());
    assert_eq!(
        repo(locs.clone()),
        (t.build.checkout.clone(), ".github/ci.yml".into())
    );
    assert!(
        !locs
            .iter()
            .any(|l| matches!(l, Location::Repo { rel, .. } if rel == "ci.yml"))
    );
}

#[test]
fn final_symlink_both_locations() {
    let t = Tree::new();
    symlink("/tmp/x", t.build.checkout.join("CLAUDE.md")).unwrap();
    let locs = t.loc("CLAUDE.md", &t.build.checkout);
    assert!(locs.contains(&Location::Repo {
        build: "m39".into(),
        root: t.build.checkout.clone(),
        rel: "CLAUDE.md".into()
    }));
    assert!(locs.contains(&Location::Elsewhere("/tmp/x".into())));
}

#[test]
fn final_symlink_into_protected() {
    let t = Tree::new();
    symlink(
        t.build.checkout.join(".github/ci.yml"),
        t.wt().join("notes.md"),
    )
    .unwrap();
    let locs = t.loc("notes.md", &t.wt());
    assert!(locs.contains(&Location::Repo {
        build: "m39".into(),
        root: t.build.checkout.clone(),
        rel: ".github/ci.yml".into()
    }));
    assert!(
        locs.iter()
            .any(|l| matches!(l, Location::Repo { rel, .. } if rel == "notes.md"))
    );
}

#[test]
fn too_many_links_is_unchecked() {
    let t = Tree::new();
    let d = t.wt();
    symlink(d.join("end"), d.join("l0")).unwrap();
    for i in 1..41 {
        symlink(d.join(format!("l{}", i - 1)), d.join(format!("l{i}"))).unwrap();
    }
    let locs = t.loc("l40", &d);
    assert!(
        locs.iter().any(|l| matches!(l, Location::Unchecked(_))),
        "{locs:?}"
    );
}

#[test]
fn tilde_forms_are_unchecked() {
    let t = Tree::new();
    for p in ["~root/x", "~+/x", "~-/x"] {
        let locs = t.loc(p, &t.wt());
        assert!(
            locs.iter().any(|l| matches!(l, Location::Unchecked(_))),
            "{p}: {locs:?}"
        );
    }
}

#[test]
fn relative_cwd_is_unchecked() {
    let t = Tree::new();
    let locs = t.loc("x", Path::new("relative/dir"));
    assert!(
        locs.iter().any(|l| matches!(l, Location::Unchecked(_))),
        "{locs:?}"
    );
}

#[test]
fn non_utf8_component_is_unchecked() {
    use std::os::unix::ffi::OsStrExt;
    let t = Tree::new();
    let cwd = t.wt().join(std::ffi::OsStr::from_bytes(b"bad\xff"));
    let locs = t.loc("x", &cwd);
    assert!(
        locs.iter().any(|l| matches!(l, Location::Unchecked(_))),
        "{locs:?}"
    );
}

#[test]
fn dotdot_after_symlink_keeps_the_lexical_reading() {
    let t = Tree::new();
    let w = t.build.worktrees.join("w");
    let outside = t.root.join("outside/d");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&w).unwrap();
    symlink(&outside, w.join("link")).unwrap();
    let p = format!("{}/link/../.github/ci.yml", w.display());
    let locs = t.loc(&p, Path::new("/"));
    assert!(has_repo(&locs, &w, ".github/ci.yml"), "{locs:?}");
    assert!(locs.iter().any(|l| matches!(l, Location::Elsewhere(_))));
}

#[test]
fn dotdot_after_symlink_through_a_symlinked_prefix() {
    let t = Tree::new();
    let alias = t.root.join("alias");
    symlink(&t.root, &alias).unwrap();
    let w = t.build.worktrees.join("w");
    let outside = t.root.join("outside/d");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&w).unwrap();
    symlink(&outside, w.join("link")).unwrap();
    let via = alias.join(w.strip_prefix(&t.root).unwrap());
    let p = format!("{}/link/../.github/ci.yml", via.display());
    let locs = t.loc(&p, Path::new("/"));
    assert!(has_repo(&locs, &w, ".github/ci.yml"), "{locs:?}");
}

#[test]
fn symlinked_claude_dir_is_still_claude_config() {
    let t = Tree::new();
    let home = t.root.join("home/builder");
    let real = t.root.join("dotfiles/claude");
    fs::create_dir_all(&real).unwrap();
    fs::remove_dir_all(home.join(".claude")).unwrap();
    symlink(&real, home.join(".claude")).unwrap();
    for p in [
        "~/.claude/settings.json".to_string(),
        format!("{}/.claude/settings.json", home.display()),
        format!("{}/settings.json", real.display()),
    ] {
        let locs = t.loc(&p, &t.wt());
        assert!(locs.contains(&Location::ClaudeConfig), "{p}: {locs:?}");
    }
}

#[test]
fn protected_dir_symlinked_out_of_its_root() {
    let t = Tree::new();
    let out = t.root.join("x");
    fs::create_dir_all(&out).unwrap();
    symlink(&out, t.wt().join(".claude")).unwrap();
    let p = format!("{}/.claude/settings.json", t.wt().display());
    let locs = t.loc(&p, &t.wt());
    assert!(
        has_repo(&locs, &t.wt(), ".claude/settings.json"),
        "{locs:?}"
    );
}

#[test]
fn shared_roots_give_a_reading_per_build() {
    let t = Tree::new();
    let mut m40 = t.build.clone();
    m40.name = "m40".into();
    let builds = [t.build.clone(), m40];
    let p = format!("{}/docs/a.md", t.build.checkout.display());
    let locs = locate(&p, &t.wt(), &builds, &t.homes);
    for name in ["m39", "m40"] {
        assert!(
            locs.iter().any(|l| matches!(l,
                Location::Repo { build, rel, .. } if build == name && rel == "docs/a.md")),
            "{name}: {locs:?}"
        );
    }
    let p = format!("{}/src/a.rs", t.wt().display());
    let locs = locate(&p, &t.wt(), &builds, &t.homes);
    for name in ["m39", "m40"] {
        assert!(
            locs.iter().any(|l| matches!(l,
                Location::Repo { build, root, rel } if build == name && root == &t.wt() && rel == "src/a.rs")),
            "{name}: {locs:?}"
        );
    }
}

#[test]
fn tilde_reads_every_build_users_home() {
    let t = Tree::new();
    let mut other = t.build.clone();
    other.name = "other".into();
    other.build_user = "driver".into();
    fs::create_dir_all(t.root.join("home/driver/.claude")).unwrap();
    // builder's home first: its reading is Elsewhere, driver's is Claude config.
    let builds = [t.build.clone(), other.clone()];
    let locs = locate("~/.claude/settings.json", &t.wt(), &builds, &t.homes);
    assert!(locs.contains(&Location::ClaudeConfig), "{locs:?}");
    // A repository reading under one home does not hide another home's reading.
    let locs = locate("~/notes.md", &t.wt(), &builds, &t.homes);
    let homes: Vec<_> = locs
        .iter()
        .filter_map(|l| match l {
            Location::Elsewhere(p) => Some(p.clone()),
            _ => None,
        })
        .collect();
    assert!(
        homes.contains(&t.root.join("home/builder/notes.md")),
        "{locs:?}"
    );
    assert!(
        homes.contains(&t.root.join("home/driver/notes.md")),
        "{locs:?}"
    );
}

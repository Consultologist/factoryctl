use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use factoryctl::service::above::instruction_files_above;

/// With no template folder and no binds: every level above the home is real.
fn call(
    checkout: &std::path::Path,
    worktrees: Option<&std::path::Path>,
    stop: &std::path::Path,
    home: &std::path::Path,
) -> Result<Vec<PathBuf>, Vec<String>> {
    instruction_files_above(
        checkout,
        worktrees,
        home,
        &stop.join("no-such-template"),
        &[],
        &[],
        stop,
        None,
    )
}

/// `<tmp>/a/b/checkout`, with `<tmp>` as the stop folder.
fn layout() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let checkout = tmp.path().join("a/b/checkout");
    fs::create_dir_all(&checkout).unwrap();
    (tmp, checkout)
}

fn nohome(tmp: &tempfile::TempDir) -> PathBuf {
    tmp.path().join("no-such-home")
}

#[test]
fn none_found() {
    let (tmp, checkout) = layout();
    assert_eq!(call(&checkout, None, tmp.path(), &nohome(&tmp)), Ok(vec![]));
}

#[test]
fn claude_md_in_parent_found() {
    let (tmp, checkout) = layout();
    let found = tmp.path().join("a/b/CLAUDE.md");
    fs::write(&found, "x").unwrap();
    assert_eq!(
        call(&checkout, None, tmp.path(), &nohome(&tmp)),
        Ok(vec![found])
    );
}

#[test]
fn dot_claude_in_grandparent_found() {
    let (tmp, checkout) = layout();
    let found = tmp.path().join("a/.claude");
    fs::create_dir(&found).unwrap();
    fs::write(tmp.path().join("a/CLAUDE.local.md"), "x").unwrap();
    assert_eq!(
        call(&checkout, None, tmp.path(), &nohome(&tmp)),
        Ok(vec![found, tmp.path().join("a/CLAUDE.local.md")])
    );
}

#[test]
fn link_counts() {
    let (tmp, checkout) = layout();
    let found = tmp.path().join("a/CLAUDE.md");
    symlink("/nonexistent/target", &found).unwrap();
    assert_eq!(
        call(&checkout, None, tmp.path(), &nohome(&tmp)),
        Ok(vec![found])
    );
}

#[test]
fn the_checkout_itself_not_checked() {
    let (tmp, checkout) = layout();
    fs::write(checkout.join("CLAUDE.md"), "x").unwrap();
    assert_eq!(call(&checkout, None, tmp.path(), &nohome(&tmp)), Ok(vec![]));
}

#[test]
fn shared_ancestor_listed_once_and_stop_at_inclusive() {
    let (tmp, checkout) = layout();
    let other = tmp.path().join("a/worktrees");
    fs::create_dir_all(&other).unwrap();
    let found = tmp.path().join("CLAUDE.md");
    fs::write(&found, "x").unwrap();
    assert_eq!(
        call(&checkout, Some(&other), tmp.path(), &nohome(&tmp)),
        Ok(vec![found])
    );
}

#[test]
fn folder_not_under_stop_at_is_error() {
    let (_tmp, checkout) = layout();
    let other = tempfile::tempdir().unwrap();
    let errs = call(&checkout, None, other.path(), other.path()).unwrap_err();
    assert_eq!(errs.len(), 1);
}

#[test]
fn unreadable_ancestor_is_error() {
    if unsafe { libc_geteuid() } == 0 {
        return; // root ignores the mode
    }
    let (tmp, checkout) = layout();
    let blocked = tmp.path().join("a");
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();
    let result = call(&checkout, None, tmp.path(), &nohome(&tmp));
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o755)).unwrap();
    let errs = result.unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.contains("a/b") && e.contains("Permission denied")),
        "{errs:?}"
    );
}

unsafe extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
}

#[test]
fn link_in_configured_path_is_error() {
    let (tmp, _checkout) = layout();
    symlink(tmp.path().join("a/b"), tmp.path().join("l")).unwrap();
    let through = tmp.path().join("l/checkout");
    let errs = call(&through, None, tmp.path(), &nohome(&tmp)).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.contains("a link in the path of") && e.ends_with("/l")),
        "{errs:?}"
    );
}

#[test]
fn missing_component_is_error() {
    let (tmp, checkout) = layout();
    let missing = checkout.join("nope");
    let errs = call(&missing, None, tmp.path(), &nohome(&tmp)).unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
}

/// The worktrees folder is a parent of every worktree: its own instruction files count, as well
/// as those above it. Inside one worktree they are the repository's, not checked here.
#[test]
fn the_worktrees_folder_itself_checked() {
    let (tmp, checkout) = layout();
    let worktrees = tmp.path().join("a/worktrees");
    fs::create_dir_all(worktrees.join("w1")).unwrap();
    fs::write(worktrees.join("w1/CLAUDE.md"), "x").unwrap();
    let mut found = Vec::new();
    for name in ["CLAUDE.md", "CLAUDE.local.md", "AGENTS.md", ".claude"] {
        let file = worktrees.join(name);
        fs::write(&file, "x").unwrap();
        found.push(file);
    }
    found.sort();
    assert_eq!(
        call(&checkout, Some(&worktrees), tmp.path(), &nohome(&tmp)),
        Ok(found)
    );
}

/// Claude Code (v2.1.277 and later) reads `AGENTS.md` (and `.claude/AGENTS.md`, under `.claude`)
/// from its working folder and every folder above it.
#[test]
fn agents_md_above_found() {
    let (tmp, checkout) = layout();
    let found = tmp.path().join("a/AGENTS.md");
    fs::write(&found, "x").unwrap();
    assert_eq!(
        call(&checkout, None, tmp.path(), &nohome(&tmp)),
        Ok(vec![found])
    );
}

/// `<tmp>/home/Projects/x` is the checkout, `<tmp>/home/Projects` the bind, `<tmp>/tpl` the
/// template.
struct World {
    tmp: tempfile::TempDir,
    checkout: PathBuf,
    home: PathBuf,
    template: PathBuf,
    binds: Vec<PathBuf>,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let checkout = home.join("Projects/x");
    fs::create_dir_all(&checkout).unwrap();
    let template = tmp.path().join("tpl");
    fs::create_dir_all(&template).unwrap();
    let binds = vec![home.join("Projects")];
    World {
        tmp,
        checkout,
        home,
        template,
        binds,
    }
}

impl World {
    fn run(&self) -> Result<Vec<PathBuf>, Vec<String>> {
        instruction_files_above(
            &self.checkout,
            None,
            &self.home,
            &self.template,
            &self.binds,
            &[],
            self.tmp.path(),
            None,
        )
    }
}

#[test]
fn nothing_anywhere_is_clean() {
    assert_eq!(world().run(), Ok(vec![]));
}

#[test]
fn template_projects_claude_md_refused() {
    // The bind is the checkout itself, so `~/Projects` is a level of the template, not a bind.
    // (`decide` turns a found file into the refusal.)
    let mut w = world();
    w.binds = vec![w.checkout.clone()];
    fs::create_dir_all(w.template.join("Projects")).unwrap();
    let f = w.template.join("Projects/CLAUDE.md");
    fs::write(&f, "x").unwrap();
    assert_eq!(w.run(), Ok(vec![f]));
}

#[test]
fn template_top_claude_md_refused() {
    // (`decide` turns a found file into the refusal.)
    let w = world();
    let f = w.template.join("CLAUDE.md");
    fs::write(&f, "x").unwrap();
    assert_eq!(w.run(), Ok(vec![f]));
}

#[test]
fn template_top_dot_claude_allowed() {
    let w = world();
    fs::create_dir(w.template.join(".claude")).unwrap();
    assert_eq!(w.run(), Ok(vec![]));
}

#[test]
fn template_nested_dot_claude_refused() {
    let mut w = world();
    w.binds = vec![w.checkout.clone()];
    fs::create_dir_all(w.template.join("Projects/.claude")).unwrap();
    assert_eq!(w.run(), Ok(vec![w.template.join("Projects/.claude")]));
}

#[test]
fn real_bind_level_checked() {
    let w = world();
    let f = w.home.join("Projects/AGENTS.md");
    fs::write(&f, "x").unwrap();
    assert_eq!(w.run(), Ok(vec![f]));
}

#[test]
fn real_home_levels_not_counted_when_not_bound() {
    // The session's home is not the real one: only the template's levels count there.
    let w = world();
    fs::write(w.home.join("CLAUDE.md"), "x").unwrap();
    fs::create_dir(w.home.join(".claude")).unwrap();
    assert_eq!(w.run(), Ok(vec![]));
}

#[test]
fn above_the_home_real_folders_checked() {
    let w = world();
    let f = w.tmp.path().join("CLAUDE.md");
    fs::write(&f, "x").unwrap();
    assert_eq!(w.run(), Ok(vec![f]));
}

#[test]
fn template_content_at_mount_point_refused() {
    for make_dir in [true, false] {
        let w = world();
        let at = w.template.join("Projects");
        if make_dir {
            fs::create_dir(&at).unwrap();
        } else {
            symlink("/nonexistent", &at).unwrap();
        }
        let errs = w.run().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains(&at.display().to_string())),
            "{errs:?}"
        );
    }
}

#[test]
fn template_a_file_gives_a_real_error() {
    let w = world();
    fs::remove_dir(&w.template).unwrap();
    fs::write(&w.template, "x").unwrap();
    let errs = w.run().unwrap_err();
    assert!(
        errs.iter().any(|e| e.contains("Not a directory")),
        "{errs:?}"
    );
}

#[test]
fn template_link_on_the_way_refused() {
    let mut w = world();
    w.binds = vec![w.checkout.clone()];
    let elsewhere = w.tmp.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("CLAUDE.md"), "x").unwrap();
    symlink(&elsewhere, w.template.join("Projects")).unwrap();
    let errs = w.run().unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.contains("a link in the template") && e.ends_with("tpl/Projects")),
        "{errs:?}"
    );
}

#[test]
fn template_link_on_the_way_to_a_mount_point_refused() {
    let mut w = world();
    w.binds = vec![w.checkout.clone()];
    symlink("/nonexistent", w.template.join("Projects")).unwrap();
    let errs = w.run().unwrap_err();
    assert!(
        errs.iter().any(|e| e.contains("a link in the template")),
        "{errs:?}"
    );
}

#[test]
fn read_only_target_mount_point_checked() {
    let w = world();
    fs::create_dir_all(w.template.join(".ssh")).unwrap();
    let errs = instruction_files_above(
        &w.checkout,
        None,
        &w.home,
        &w.template,
        &w.binds,
        &[w.home.join(".ssh")],
        w.tmp.path(),
        None,
    )
    .unwrap_err();
    assert!(errs.iter().any(|e| e.ends_with("tpl/.ssh")), "{errs:?}");
}

#[test]
fn relative_bind_refused() {
    let w = world();
    let errs = instruction_files_above(
        &w.checkout,
        None,
        &w.home,
        &w.template,
        &[PathBuf::from("Projects")],
        &[],
        w.tmp.path(),
        None,
    )
    .unwrap_err();
    assert!(errs.iter().any(|e| e.contains("relative")), "{errs:?}");
}

/// The worktrees folder is under a bind, on a branch the checkout does not share: a level only
/// on that branch is found, so the row fails if `worktrees` is ignored.
#[test]
fn worktrees_under_a_bind_levels_checked() {
    let w = world();
    let worktrees = w.home.join("Projects/a/wt");
    fs::create_dir_all(&worktrees).unwrap();
    let t = w.template.join("CLAUDE.md");
    fs::write(&t, "x").unwrap();
    let real = w.home.join("Projects/a/AGENTS.md");
    fs::write(&real, "x").unwrap();
    let got = instruction_files_above(
        &w.checkout,
        Some(&worktrees),
        &w.home,
        &w.template,
        &w.binds,
        &[],
        w.tmp.path(),
        None,
    );
    let mut want = vec![t, real];
    want.sort();
    assert_eq!(got, Ok(want));
}

#[test]
fn template_itself_a_link_refused() {
    let w = world();
    let real = w.tmp.path().join("real-tpl");
    fs::create_dir_all(&real).unwrap();
    fs::remove_dir(&w.template).unwrap();
    symlink(&real, &w.template).unwrap();
    let errs = w.run().unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.contains("a link in the template") && e.ends_with("tpl")),
        "{errs:?}"
    );
}

/// With `skipped` (`accept config`, as the driver user), a persistent folder that cannot be looked
/// at for lack of permission is skipped and named, not an error; without it (the root step) it
/// stays an error. A level of the template is still checked.
#[test]
fn unreadable_bind_skipped_only_when_asked() {
    if unsafe { libc_geteuid() } == 0 {
        return; // root ignores the mode
    }
    let w = world();
    fs::write(w.template.join("CLAUDE.md"), "rules").unwrap();
    fs::set_permissions(&w.home, fs::Permissions::from_mode(0o600)).unwrap();
    let mut skipped = Vec::new();
    let asked = instruction_files_above(
        &w.checkout,
        None,
        &w.home,
        &w.template,
        &w.binds,
        &[],
        w.tmp.path(),
        Some(&mut skipped),
    );
    let root = w.run();
    fs::set_permissions(&w.home, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(asked, Ok(vec![w.template.join("CLAUDE.md")]));
    skipped.sort();
    assert_eq!(skipped, vec![w.home.join("Projects"), w.checkout.clone()]);
    let errs = root.unwrap_err();
    assert!(
        errs.iter().any(|e| e.contains("Permission denied")),
        "{errs:?}"
    );
}

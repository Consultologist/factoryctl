use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use factoryctl::service::above::instruction_files_above;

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
    assert_eq!(
        instruction_files_above(&checkout, None, tmp.path(), &nohome(&tmp)),
        Ok(vec![])
    );
}

#[test]
fn claude_md_in_parent_found() {
    let (tmp, checkout) = layout();
    let found = tmp.path().join("a/b/CLAUDE.md");
    fs::write(&found, "x").unwrap();
    assert_eq!(
        instruction_files_above(&checkout, None, tmp.path(), &nohome(&tmp)),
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
        instruction_files_above(&checkout, None, tmp.path(), &nohome(&tmp)),
        Ok(vec![found, tmp.path().join("a/CLAUDE.local.md")])
    );
}

#[test]
fn link_counts() {
    let (tmp, checkout) = layout();
    let found = tmp.path().join("a/CLAUDE.md");
    symlink("/nonexistent/target", &found).unwrap();
    assert_eq!(
        instruction_files_above(&checkout, None, tmp.path(), &nohome(&tmp)),
        Ok(vec![found])
    );
}

#[test]
fn the_checkout_itself_not_checked() {
    let (tmp, checkout) = layout();
    fs::write(checkout.join("CLAUDE.md"), "x").unwrap();
    assert_eq!(
        instruction_files_above(&checkout, None, tmp.path(), &nohome(&tmp)),
        Ok(vec![])
    );
}

#[test]
fn shared_ancestor_listed_once_and_stop_at_inclusive() {
    let (tmp, checkout) = layout();
    let other = tmp.path().join("a/worktrees");
    fs::create_dir_all(&other).unwrap();
    let found = tmp.path().join("CLAUDE.md");
    fs::write(&found, "x").unwrap();
    assert_eq!(
        instruction_files_above(&checkout, Some(&other), tmp.path(), &nohome(&tmp)),
        Ok(vec![found])
    );
}

#[test]
fn folder_not_under_stop_at_is_error() {
    let (_tmp, checkout) = layout();
    let other = tempfile::tempdir().unwrap();
    let errs = instruction_files_above(&checkout, None, other.path(), other.path()).unwrap_err();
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
    let result = instruction_files_above(&checkout, None, tmp.path(), &nohome(&tmp));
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
fn home_dot_claude_not_counted() {
    let (tmp, checkout) = layout();
    let home = tmp.path().join("a");
    fs::create_dir(home.join(".claude")).unwrap();
    let elsewhere = tmp.path().join("a/b/.claude");
    fs::create_dir(&elsewhere).unwrap();
    assert_eq!(
        instruction_files_above(&checkout, None, tmp.path(), &home),
        Ok(vec![elsewhere])
    );
}

#[test]
fn home_claude_md_counted() {
    let (tmp, checkout) = layout();
    let home = tmp.path().join("a");
    fs::write(home.join("CLAUDE.md"), "x").unwrap();
    fs::write(home.join("CLAUDE.local.md"), "x").unwrap();
    assert_eq!(
        instruction_files_above(&checkout, None, tmp.path(), &home),
        Ok(vec![home.join("CLAUDE.local.md"), home.join("CLAUDE.md")])
    );
}

#[test]
fn link_in_configured_path_is_error() {
    let (tmp, _checkout) = layout();
    symlink(tmp.path().join("a/b"), tmp.path().join("l")).unwrap();
    let through = tmp.path().join("l/checkout");
    let errs = instruction_files_above(&through, None, tmp.path(), &nohome(&tmp)).unwrap_err();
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
    let errs = instruction_files_above(&missing, None, tmp.path(), &nohome(&tmp)).unwrap_err();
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
        instruction_files_above(&checkout, Some(&worktrees), tmp.path(), &nohome(&tmp)),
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
    let home = tmp.path().join("a/b");
    fs::write(home.join("AGENTS.md"), "x").unwrap();
    assert_eq!(
        instruction_files_above(&checkout, None, tmp.path(), &home),
        Ok(vec![found, home.join("AGENTS.md")])
    );
}

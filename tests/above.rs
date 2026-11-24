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

#[test]
fn none_found() {
    let (tmp, checkout) = layout();
    assert_eq!(instruction_files_above(&[checkout], tmp.path()), Ok(vec![]));
}

#[test]
fn claude_md_in_parent_found() {
    let (tmp, checkout) = layout();
    let found = tmp.path().join("a/b/CLAUDE.md");
    fs::write(&found, "x").unwrap();
    assert_eq!(
        instruction_files_above(&[checkout], tmp.path()),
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
        instruction_files_above(&[checkout], tmp.path()),
        Ok(vec![found, tmp.path().join("a/CLAUDE.local.md")])
    );
}

#[test]
fn link_counts() {
    let (tmp, checkout) = layout();
    let found = tmp.path().join("a/CLAUDE.md");
    symlink("/nonexistent/target", &found).unwrap();
    assert_eq!(
        instruction_files_above(&[checkout], tmp.path()),
        Ok(vec![found])
    );
}

#[test]
fn the_checkout_itself_not_checked() {
    let (tmp, checkout) = layout();
    fs::write(checkout.join("CLAUDE.md"), "x").unwrap();
    assert_eq!(instruction_files_above(&[checkout], tmp.path()), Ok(vec![]));
}

#[test]
fn shared_ancestor_listed_once_and_stop_at_inclusive() {
    let (tmp, checkout) = layout();
    let other = tmp.path().join("a/worktrees");
    fs::create_dir_all(&other).unwrap();
    let found = tmp.path().join("CLAUDE.md");
    fs::write(&found, "x").unwrap();
    assert_eq!(
        instruction_files_above(&[checkout, other], tmp.path()),
        Ok(vec![found])
    );
}

#[test]
fn folder_not_under_stop_at_is_error() {
    let (_tmp, checkout) = layout();
    let other = tempfile::tempdir().unwrap();
    let errs = instruction_files_above(&[checkout], other.path()).unwrap_err();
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
    let result = instruction_files_above(&[checkout], tmp.path());
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o755)).unwrap();
    let errs = result.unwrap_err();
    assert!(errs.iter().any(|e| e.contains("a/b/CLAUDE.md")), "{errs:?}");
}

unsafe extern "C" {
    #[link_name = "geteuid"]
    fn libc_geteuid() -> u32;
}

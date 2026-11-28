//! scripts/release-check.sh against throwaway git repositories (no network).

use std::path::Path;
use std::process::{Command, Output};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A repository with `main` holding Cargo.toml at version 0.1.0.
fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(
        d.path().join("Cargo.toml"),
        "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-q", "-m", "one"]);
    d
}

fn check(d: &Path, tag: &str) -> Output {
    Command::new("sh")
        .arg(format!(
            "{}/scripts/release-check.sh",
            env!("CARGO_MANIFEST_DIR")
        ))
        .args([tag, "Cargo.toml", "main"])
        .current_dir(d)
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn tag_matching_on_main_passes() {
    let d = repo();
    git(d.path(), &["tag", "v0.1.0"]);
    let o = check(d.path(), "v0.1.0");
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn tag_not_matching_version_refused() {
    let d = repo();
    git(d.path(), &["tag", "v0.2.0"]);
    let o = check(d.path(), "v0.2.0");
    assert_eq!(o.status.code(), Some(1));
    let t = text(&o);
    assert!(t.contains("v0.2.0") && t.contains("0.1.0"), "{t}");
}

#[test]
fn tag_not_on_main_refused() {
    let d = repo();
    git(d.path(), &["checkout", "-q", "-b", "side"]);
    git(d.path(), &["commit", "-q", "--allow-empty", "-m", "side"]);
    git(d.path(), &["tag", "v0.1.0"]);
    git(d.path(), &["checkout", "-q", "main"]);
    let o = check(d.path(), "v0.1.0");
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("not on main"), "{}", text(&o));
}

#[test]
fn tag_without_v_refused() {
    let d = repo();
    git(d.path(), &["tag", "0.1.0"]);
    let o = check(d.path(), "0.1.0");
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("must start with v"), "{}", text(&o));
}

#[test]
fn tag_behind_main_head_passes() {
    let d = repo();
    git(d.path(), &["tag", "v0.1.0"]);
    git(d.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    let o = check(d.path(), "v0.1.0");
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn annotated_tag_passes() {
    let d = repo();
    git(d.path(), &["tag", "-a", "v0.1.0", "-m", "release"]);
    let o = check(d.path(), "v0.1.0");
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn branch_named_like_the_tag_refused() {
    let d = repo();
    git(d.path(), &["branch", "v0.1.0"]);
    let o = check(d.path(), "v0.1.0");
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("not on main"), "{}", text(&o));
}

#[test]
fn version_read_from_the_package_table_only() {
    let d = repo();
    std::fs::write(
        d.path().join("Cargo.toml"),
        "[dependencies.y]\nversion = \"9.9.9\"\n\n[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    git(d.path(), &["commit", "-q", "-a", "-m", "deps first"]);
    git(d.path(), &["tag", "v0.1.0"]);
    let o = check(d.path(), "v0.1.0");
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn prerelease_tag_refused_even_when_cargo_matches() {
    let d = repo();
    std::fs::write(
        d.path().join("Cargo.toml"),
        "[package]\nname = \"x\"\nversion = \"0.2.0-rc1\"\n",
    )
    .unwrap();
    git(d.path(), &["commit", "-q", "-a", "-m", "rc"]);
    git(d.path(), &["tag", "v0.2.0-rc1"]);
    let o = check(d.path(), "v0.2.0-rc1");
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("vX.Y.Z"), "{}", text(&o));
}

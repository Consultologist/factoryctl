use factoryctl::claude_version::{accepted, allowed, compare, write_accepted};
use factoryctl::commands::version::TESTED_CLAUDE_CODE;
use std::cmp::Ordering;
use std::os::unix::fs::{PermissionsExt, symlink};

fn me() -> u32 {
    nix::unistd::getuid().as_raw()
}

fn newer() -> String {
    "99.0.0".to_string()
}

#[test]
fn allowed_table() {
    let t = TESTED_CLAUDE_CODE;
    let n = newer();
    let rows: Vec<(&str, String, Option<&str>, bool)> = vec![
        ("equal to tested", t.to_string(), None, true),
        ("newer, none accepted", n.clone(), None, false),
        ("newer, accepted equal", n.clone(), Some("99.0.0"), true),
        (
            "newer than accepted",
            "99.0.1".into(),
            Some("99.0.0"),
            false,
        ),
        ("older than tested", "1.0.0".into(), None, true),
        (
            "accepted older than tested",
            t.to_string(),
            Some("1.0.0"),
            true,
        ),
        ("unparsable installed", "2.1.x".into(), None, false),
        ("unparsable accepted", t.to_string(), Some("zzz"), false),
        ("pre-release", "2.2.0-beta".into(), None, false),
        ("plus sign", "+2.2.0".into(), None, false),
        ("trailing dot", "2.1.330.".into(), None, false),
        (
            "overflowing part",
            "99999999999999999999999.0.0".into(),
            None,
            false,
        ),
        ("leading zero", "02.1.0".into(), None, false),
        (
            "leading zero accepted",
            "99.0.0".into(),
            Some("099.0.0"),
            false,
        ),
        (
            "extra field vs accepted",
            "99.0.0.1".into(),
            Some("99.0.0"),
            false,
        ),
    ];
    for (name, installed, acc, ok) in rows {
        assert_eq!(allowed(&installed, acc).is_ok(), ok, "row {name}");
    }
    let e = allowed(&n, None).unwrap_err();
    assert!(e.starts_with(&format!(
        "Claude Code {n} is newer than {t}, the newest this build accepts. Check the guard still \
         refuses (docs/guard-hook.md), then sudo factoryctl accept claude-version"
    )), "{e}");
}

#[test]
fn compare_is_numeric() {
    assert_eq!(compare("2.1.10", "2.1.9"), Some(Ordering::Greater));
    assert_eq!(compare("2.1", "2.1.0"), Some(Ordering::Equal));
    assert_eq!(compare("2.1.x", "2.1.0"), None);
}

#[test]
fn accepted_cases() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    let put = |p: std::path::PathBuf, t: &str| {
        std::fs::write(&p, t).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    };
    std::fs::set_permissions(r, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(accepted(r, "m39", me()), Ok(None));
    put(r.join("m39"), "99.0.0\n");
    assert_eq!(accepted(r, "m39", me()), Ok(Some("99.0.0".into())));
    put(r.join("two"), "99.0.0\n99.0.1\n");
    assert!(accepted(r, "two", me()).is_err());
    put(r.join("nonl"), "99.0.0");
    assert!(accepted(r, "nonl", me()).is_err());
    put(r.join("junk"), "latest\n");
    assert!(accepted(r, "junk", me()).is_err());
    put(r.join("real"), "99.0.0\n");
    symlink(r.join("real"), r.join("link")).unwrap();
    let e = accepted(r, "link", me()).unwrap_err();
    assert!(e.contains("link"), "{e}");
    put(r.join("locked"), "99.0.0\n");
    std::fs::set_permissions(r.join("locked"), std::fs::Permissions::from_mode(0o000)).unwrap();
    if !nix::unistd::getuid().is_root() {
        assert!(accepted(r, "locked", me()).is_err());
    }
}

#[test]
fn write_accepted_modes_and_replace() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("claude-version");
    write_accepted(&root, "m39", "99.0.0", me()).unwrap();
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&root), 0o755);
    assert_eq!(mode(&root.join("m39")), 0o644);
    assert_eq!(
        std::fs::read_to_string(root.join("m39")).unwrap(),
        "99.0.0\n"
    );
    write_accepted(&root, "m39", "99.1.0", me()).unwrap();
    assert_eq!(accepted(&root, "m39", me()), Ok(Some("99.1.0".into())));
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        1,
        "no temp file left"
    );
    assert!(write_accepted(&root, "../x", "99.0.0", me()).is_err());
    assert!(write_accepted(&root, "m39", "latest", me()).is_err());
}

#[test]
fn record_and_folder_must_be_roots() {
    // "root" here is the test's own user; "another user" is a uid that is not it.
    let other = me() + 1;
    let fresh = || {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("cv");
        write_accepted(&root, "m39", "99.0.0", me()).unwrap();
        (d, root)
    };
    let mode = |p: &std::path::Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
    };
    let (_d, root) = fresh();
    assert_eq!(accepted(&root, "m39", me()), Ok(Some("99.0.0".into())));
    // The record owned by another user.
    let e = accepted(&root, "m39", other).unwrap_err();
    assert!(e.contains("m39") && e.contains("chown root:root"), "{e}");
    // The record group-writable, then other-writable.
    for m in [0o664, 0o646] {
        mode(&root.join("m39"), m);
        let e = accepted(&root, "m39", me()).unwrap_err();
        assert!(e.contains("chmod go-w"), "mode {m:o}: {e}");
    }
    mode(&root.join("m39"), 0o644);
    // The folder other-writable, group-writable.
    for m in [0o757, 0o775] {
        mode(&root, m);
        let e = accepted(&root, "m39", me()).unwrap_err();
        assert!(
            e.contains("chmod go-w") && e.contains("cv"),
            "mode {m:o}: {e}"
        );
    }
    mode(&root, 0o755);
    // The folder not root's: the same check, and `write_accepted` refuses it too.
    assert!(accepted(&root, "m39", other).is_err());
    let e = write_accepted(&root, "m39", "99.1.0", other).unwrap_err();
    assert!(e.contains("nothing was written"), "{e}");
    assert_eq!(accepted(&root, "m39", me()), Ok(Some("99.0.0".into())));
    // The folder a link.
    let d2 = tempfile::tempdir().unwrap();
    let link = d2.path().join("cv");
    symlink(&root, &link).unwrap();
    assert!(accepted(&link, "m39", me()).is_err());
    assert!(write_accepted(&link, "m39", "99.1.0", me()).is_err());
}

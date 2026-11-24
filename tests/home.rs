//! The session's home, its credentials and its tools: `factoryctl::service::home`. The wrapper's
//! order and what it runs are in `tests/wrapper.rs`.

#[path = "common/runner.rs"]
mod runner;

use factoryctl::service::home::{check_tool, check_tool_owned_by, fill_home, place_credentials};
use factoryctl::service::wrapper::SYSTEM_PATH;
use runner::*;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---- the session's home, its credentials, its tools (plan 3c) ----

/// A template under `tmp/t`, and an empty home under `tmp/h` holding only the mount points
/// `Projects` and `.cache/ro`, as systemd makes them.
fn home_and_template(tmp: &Path) -> (PathBuf, PathBuf, Vec<PathBuf>) {
    let t = tmp.join("t");
    let h = tmp.join("h");
    fs::create_dir_all(h.join("Projects")).unwrap();
    fs::create_dir_all(h.join(".cache/ro")).unwrap();
    fs::create_dir(&t).unwrap();
    let points = vec![h.join("Projects"), h.join(".cache/ro")];
    (t, h, points)
}

#[test]
fn fill_home_copies_template() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let (t, h, points) = home_and_template(tmp.path());
    fs::create_dir_all(t.join(".config/git")).unwrap();
    fs::write(t.join(".gitconfig"), "[user]\n").unwrap();
    chmod(&t.join(".gitconfig"), 0o644);
    fs::write(t.join(".config/git/ignore"), "*.tmp\n").unwrap();
    chmod(&t.join(".config/git/ignore"), 0o600);
    chmod(&t.join(".config"), 0o750);
    fs::create_dir(t.join("bin")).unwrap();
    fs::write(t.join("bin/tool"), "#!/bin/sh\n").unwrap();
    chmod(&t.join("bin/tool"), 0o755);
    // A folder not even its owner may write to: filled before its mode is set.
    chmod(&t.join("bin"), 0o555);
    fs::create_dir(t.join(".claude")).unwrap();
    symlink("../.gitconfig", t.join(".claude/gitconfig")).unwrap();
    symlink(".config/git", t.join("git")).unwrap();
    // A parent of a mount point: the home's folder is kept, the rest of the template's added.
    fs::create_dir(t.join(".cache")).unwrap();
    fs::write(t.join(".cache/keep"), "k").unwrap();
    // A bind's content is the work: it stays, and is not the template's business.
    fs::create_dir(h.join("Projects/m39")).unwrap();
    fs::write(h.join("Projects/m39/work"), "w").unwrap();

    let got = fill_home(&t, &h, &points);
    let modes = (mode(&h.join("bin")), mode(&h.join("bin/tool")));
    chmod(&t.join("bin"), 0o755);
    if h.join("bin").exists() {
        chmod(&h.join("bin"), 0o755);
    }
    assert_eq!(got, Ok(()));
    assert_eq!(modes, (0o555, 0o755));
    assert_eq!(
        fs::read_to_string(h.join(".gitconfig")).unwrap(),
        "[user]\n"
    );
    assert_eq!(mode(&h.join(".gitconfig")), 0o644);
    assert_eq!(mode(&h.join(".config")), 0o750);
    assert_eq!(mode(&h.join(".config/git/ignore")), 0o600);
    assert_eq!(
        fs::read_to_string(h.join(".config/git/ignore")).unwrap(),
        "*.tmp\n"
    );
    assert_eq!(
        fs::read_link(h.join(".claude/gitconfig")).unwrap(),
        Path::new("../.gitconfig")
    );
    assert_eq!(
        fs::read_link(h.join("git")).unwrap(),
        Path::new(".config/git")
    );
    assert_eq!(fs::read_to_string(h.join(".cache/keep")).unwrap(), "k");
    assert!(h.join(".cache/ro").is_dir());
    assert_eq!(
        fs::read_to_string(h.join("Projects/m39/work")).unwrap(),
        "w"
    );
    let mut names: Vec<String> = fs::read_dir(&h)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            ".cache",
            ".claude",
            ".config",
            ".gitconfig",
            "Projects",
            "bin",
            "git"
        ]
    );
}

#[test]
fn fill_home_refuses_escaping_link() {
    let rows: Vec<(&str, &str, bool)> = vec![
        ("l", ".gitconfig", true),
        ("d/l", "../.gitconfig", true),
        ("d/l", "./x", true),
        ("l", "/etc/passwd", false),
        ("l", "../outside", false),
        ("d/l", "../../outside", false),
        ("l", ".", false),
        ("d/l", "..", false),
        ("l", "d/..", false),
        // `..` after a name: allowed through a real folder, as the fingerprint judges it.
        ("l", "d/../.gitconfig", true),
        ("l", "x/../.gitconfig", false),
        ("d/l", "./x/../../y", false),
    ];
    let mut bad = Vec::new();
    for (link, target, ok) in rows {
        let tmp = tempfile::tempdir().unwrap();
        let (t, h, points) = home_and_template(tmp.path());
        fs::write(t.join(".gitconfig"), "").unwrap();
        fs::create_dir(t.join("d")).unwrap();
        std::os::unix::fs::symlink(target, t.join(link)).unwrap();
        let got = fill_home(&t, &h, &points);
        let fine = match (&got, ok) {
            (Ok(()), true) => fs::read_link(h.join(link)).is_ok_and(|g| g == Path::new(target)),
            (Err(e), false) => e.contains(link) && e.contains("link"),
            _ => false,
        };
        if !fine {
            bad.push(format!("{link} -> {target}: {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn fill_home_refuses_mount_point_content() {
    type Setup = fn(&Path, &Path);
    let rows: Vec<(&str, Setup, &str)> = vec![
        (
            "the template holds a bind's folder",
            |t, _| fs::create_dir(t.join("Projects")).unwrap(),
            "Projects",
        ),
        (
            "the template holds a file in a bind",
            |t, _| {
                fs::create_dir(t.join("Projects")).unwrap();
                fs::write(t.join("Projects/CLAUDE.md"), "x").unwrap();
            },
            "Projects",
        ),
        (
            "the template holds a file at a bind as a file",
            |t, _| fs::write(t.join("Projects"), "x").unwrap(),
            "Projects",
        ),
        (
            "the template holds a file in a read-only bind",
            |t, _| {
                fs::create_dir_all(t.join(".cache/ro")).unwrap();
                fs::write(t.join(".cache/ro/x"), "x").unwrap();
            },
            ".cache/ro",
        ),
        (
            "the template holds a link at a read-only bind",
            |t, _| {
                fs::create_dir(t.join(".cache")).unwrap();
                std::os::unix::fs::symlink("elsewhere", t.join(".cache/ro")).unwrap();
            },
            ".cache/ro",
        ),
        (
            "a mount point's parent is a file in the template",
            |t, _| fs::write(t.join(".cache"), "x").unwrap(),
            ".cache",
        ),
        (
            "the home holds a file already",
            |_, h| fs::write(h.join(".bashrc"), "x").unwrap(),
            ".bashrc",
        ),
        (
            "the home holds a file beside a mount point",
            |_, h| fs::write(h.join(".cache/stray"), "x").unwrap(),
            ".cache/stray",
        ),
    ];
    let mut bad = Vec::new();
    for (name, setup, has) in rows {
        let tmp = tempfile::tempdir().unwrap();
        let (t, h, points) = home_and_template(tmp.path());
        setup(&t, &h);
        let got = fill_home(&t, &h, &points);
        if !got.as_ref().is_err_and(|e| e.contains(has)) {
            bad.push(format!("{name}: {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn ssh_keys_placed_0600() {
    let fake = Fake::new(|_| Ans::Code(0, ""));
    // No ~/.ssh in the template: made 0700.
    let tmp = tempfile::tempdir().unwrap();
    prepare(tmp.path());
    let (home, creds) = (tmp.path().join("home/builder"), tmp.path().join("creds"));
    fs::write(creds.join("ssh-github-a"), SSH_KEY).unwrap();
    fs::write(creds.join("ssh-github-b.x_y"), "other key\n").unwrap();
    let set = toolset(tmp.path());
    let got = place_credentials(&creds, &home, &fake, &set.tools()).unwrap();
    assert_eq!(got.claude_token, CLAUDE_TOKEN);
    assert_eq!(got.gh_token, GH_TOKEN);
    assert_eq!(mode(&home.join(".ssh")), 0o700);
    assert_eq!(mode(&home.join(".ssh/github-a")), 0o600);
    assert_eq!(
        fs::read_to_string(home.join(".ssh/github-a")).unwrap(),
        SSH_KEY
    );
    assert_eq!(mode(&home.join(".ssh/github-b.x_y")), 0o600);
    assert!(fake.calls.borrow().is_empty(), "no signing key: no gpg");

    // ~/.ssh from the template (0755): made 0700, its config kept.
    let tmp = tempfile::tempdir().unwrap();
    prepare(tmp.path());
    let (home, creds) = (tmp.path().join("home/builder"), tmp.path().join("creds"));
    fs::create_dir(home.join(".ssh")).unwrap();
    chmod(&home.join(".ssh"), 0o755);
    fs::write(home.join(".ssh/config"), "Host github-a\n").unwrap();
    fs::write(creds.join("ssh-github-a"), SSH_KEY).unwrap();
    let set = toolset(tmp.path());
    place_credentials(&creds, &home, &fake, &set.tools()).unwrap();
    assert_eq!(mode(&home.join(".ssh")), 0o700);
    assert_eq!(mode(&home.join(".ssh/github-a")), 0o600);
    assert!(home.join(".ssh/config").exists());

    // Refusals: a key where the template put a file, an alias that is no plain name, a
    // credential of no known kind. Each names the credential, never its content.
    type Setup = fn(&Path, &Path);
    let rows: Vec<(&str, Setup, &str)> = vec![
        (
            "the template has a file there",
            |h, c| {
                fs::create_dir(h.join(".ssh")).unwrap();
                fs::write(h.join(".ssh/github-a"), "x").unwrap();
                fs::write(c.join("ssh-github-a"), SSH_KEY).unwrap();
            },
            "ssh-github-a",
        ),
        (
            "the template has a link there",
            |h, c| {
                fs::create_dir(h.join(".ssh")).unwrap();
                std::os::unix::fs::symlink("../elsewhere", h.join(".ssh/github-a")).unwrap();
                fs::write(c.join("ssh-github-a"), SSH_KEY).unwrap();
            },
            "ssh-github-a",
        ),
        (
            "~/.ssh is a link",
            |h, c| {
                fs::create_dir(h.join("keys")).unwrap();
                std::os::unix::fs::symlink("keys", h.join(".ssh")).unwrap();
                fs::write(c.join("ssh-github-a"), SSH_KEY).unwrap();
            },
            ".ssh",
        ),
        (
            "an empty alias",
            |_, c| fs::write(c.join("ssh-"), SSH_KEY).unwrap(),
            "ssh-",
        ),
        (
            "an alias of dots",
            |_, c| fs::write(c.join("ssh-.."), SSH_KEY).unwrap(),
            "ssh-..",
        ),
        (
            "a hidden alias",
            |_, c| fs::write(c.join("ssh-.config"), SSH_KEY).unwrap(),
            "ssh-.config",
        ),
        (
            "an unknown credential",
            |_, c| fs::write(c.join("aws-token"), SSH_KEY).unwrap(),
            "aws-token",
        ),
    ];
    let mut bad = Vec::new();
    for (name, setup, has) in rows {
        let tmp = tempfile::tempdir().unwrap();
        prepare(tmp.path());
        let (home, creds) = (tmp.path().join("home/builder"), tmp.path().join("creds"));
        setup(&home, &creds);
        let set = toolset(tmp.path());
        let got = place_credentials(&creds, &home, &fake, &set.tools());
        match got {
            Err(e) if e.contains(has) && !MARKERS.iter().any(|m| e.contains(m)) => {}
            other => bad.push(format!("{name}: {:?}", other.map(|_| "placed"))),
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The signing key goes to `gpg --batch --import` on stdin from its credential file, never as an
/// argument, into `~/.gnupg` (`0700`); a failure shows gpg's exit status, never its output.
#[test]
fn signing_key_imported_from_stdin() {
    let tmp = tempfile::tempdir().unwrap();
    prepare(tmp.path());
    let (home, creds) = (tmp.path().join("home/builder"), tmp.path().join("creds"));
    fs::write(creds.join("signing-key"), SIGNING_KEY).unwrap();
    let set = toolset(tmp.path());
    let fake = Fake::new(|_| Ans::Code(0, ""));
    place_credentials(&creds, &home, &fake, &set.tools()).unwrap();
    let calls = fake.calls.borrow();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let c = &calls[0];
    assert_eq!(c.argv, format!("{} --batch --import", set.paths[4]));
    assert_eq!(
        c.stdin.as_deref(),
        Some(creds.join("signing-key").as_path())
    );
    let gnupg = home.join(".gnupg");
    assert_eq!(c.var("GNUPGHOME"), Some(gnupg.to_str().unwrap()));
    assert_eq!(c.var("PATH"), Some(SYSTEM_PATH));
    assert_eq!(c.var("CLAUDE_CODE_OAUTH_TOKEN"), None);
    assert_eq!(c.var("GH_TOKEN"), None);
    assert!(c.timeout.is_some_and(|t| t <= Duration::from_secs(30)));
    assert_eq!(mode(&gnupg), 0o700);

    let rows: Vec<(&str, Ans, &str)> = vec![
        (
            "gpg fails, echoing the key",
            Ans::Code(2, SIGNING_KEY),
            "exit 2",
        ),
        ("gpg hangs", Ans::Hang, "timed out"),
        ("gpg cannot start", Ans::Missing, "cannot run"),
    ];
    let mut bad = Vec::new();
    for (name, ans, has) in rows {
        let tmp = tempfile::tempdir().unwrap();
        prepare(tmp.path());
        let (home, creds) = (tmp.path().join("home/builder"), tmp.path().join("creds"));
        fs::write(creds.join("signing-key"), SIGNING_KEY).unwrap();
        let set = toolset(tmp.path());
        let fake = Fake::new(move |_| ans.clone());
        match place_credentials(&creds, &home, &fake, &set.tools()) {
            Err(e)
                if e.contains("signing-key")
                    && e.contains(has)
                    && !MARKERS.iter().any(|m| e.contains(m))
                    && !e.contains("BEGIN") => {}
            other => bad.push(format!("{name}: {:?}", other.map(|_| "placed"))),
        }
    }
    // A signing key that cannot be opened (a link, a folder) is named as such, and gpg is not run.
    type Setup = fn(&Path);
    let rows: Vec<(&str, Setup)> = vec![
        ("a link", |c| {
            let outside = c.parent().unwrap().join("key-file");
            fs::write(&outside, SIGNING_KEY).unwrap();
            std::os::unix::fs::symlink(&outside, c.join("signing-key")).unwrap();
        }),
        ("a folder", |c| {
            fs::create_dir(c.join("signing-key")).unwrap()
        }),
    ];
    for (name, setup) in rows {
        let tmp = tempfile::tempdir().unwrap();
        prepare(tmp.path());
        let (home, creds) = (tmp.path().join("home/builder"), tmp.path().join("creds"));
        setup(&creds);
        let set = toolset(tmp.path());
        let fake = Fake::new(|_| Ans::Code(0, ""));
        let got = place_credentials(&creds, &home, &fake, &set.tools());
        let ran = !fake.calls.borrow().is_empty();
        match got {
            Err(e) if e.contains("cannot open the credential signing-key") && !ran => {}
            other => bad.push(format!("{name}: {:?}, ran {ran}", other.map(|_| "placed"))),
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn check_tool_table() {
    use std::os::unix::fs::symlink;
    fn file(d: &Path, n: &str, m: u32) -> PathBuf {
        let p = d.join(n);
        fs::write(&p, "#!/bin/sh\n").unwrap();
        chmod(&p, m);
        p
    }
    type Setup = fn(&Path) -> PathBuf;
    let rows: Vec<(&str, Setup, bool)> = vec![
        (
            "a 0755 file in a 0755 folder",
            |d| file(d, "t", 0o755),
            true,
        ),
        ("a 0745 file", |d| file(d, "t", 0o745), true),
        ("group-writable", |d| file(d, "t", 0o775), false),
        ("other-writable", |d| file(d, "t", 0o757), false),
        (
            "the folder group-writable",
            |d| {
                chmod(d, 0o775);
                file(d, "t", 0o755)
            },
            false,
        ),
        (
            "the folder other-writable",
            |d| {
                chmod(d, 0o757);
                file(d, "t", 0o755)
            },
            false,
        ),
        ("missing", |d| d.join("none"), false),
        (
            "a folder, not a file",
            |d| {
                fs::create_dir(d.join("t")).unwrap();
                d.join("t")
            },
            false,
        ),
        (
            "a link to a good file",
            |d| {
                file(d, "real", 0o755);
                symlink("real", d.join("t")).unwrap();
                d.join("t")
            },
            true,
        ),
        (
            "a link to a good file in another folder",
            |d| {
                fs::create_dir(d.join("lib")).unwrap();
                chmod(&d.join("lib"), 0o755);
                file(&d.join("lib"), "real", 0o755);
                symlink("lib/real", d.join("t")).unwrap();
                d.join("t")
            },
            true,
        ),
        (
            "a link to a group-writable file",
            |d| {
                file(d, "real", 0o775);
                symlink("real", d.join("t")).unwrap();
                d.join("t")
            },
            false,
        ),
        (
            "a link into a writable folder",
            |d| {
                fs::create_dir(d.join("lib")).unwrap();
                file(&d.join("lib"), "real", 0o755);
                chmod(&d.join("lib"), 0o777);
                symlink("lib/real", d.join("t")).unwrap();
                d.join("t")
            },
            false,
        ),
        (
            "a link loop",
            |d| {
                symlink("t", d.join("t")).unwrap();
                d.join("t")
            },
            false,
        ),
        ("a relative path", |_| PathBuf::from("t"), false),
    ];
    let mut bad = Vec::new();
    for (name, setup, ok) in rows {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("bin");
        fs::create_dir(&d).unwrap();
        chmod(&d, 0o755);
        let path = setup(&d);
        let got = check_tool_owned_by(&path, my_uid());
        if got.is_ok() != ok {
            bad.push(format!("{name}: {got:?}"));
        }
        if ok {
            // Owned by someone else: refused. Root is someone else, here.
            if check_tool_owned_by(&path, my_uid() + 1).is_ok() {
                bad.push(format!("{name}: accepted for another owner"));
            }
            if my_uid() != 0 && check_tool(&path).is_ok() {
                bad.push(format!("{name}: accepted as root's"));
            }
        }
    }
    // A real root-owned tool, where the laptop has one.
    let env = Path::new("/usr/bin/env");
    if fs::symlink_metadata(env).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0) {
        assert_eq!(check_tool(env), Ok(()));
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

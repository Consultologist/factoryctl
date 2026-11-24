//! The session's home, its credentials and its tools: `factoryctl::service::home`. The wrapper's
//! order and what it runs are in `tests/wrapper.rs`.

#[path = "common/runner.rs"]
mod runner;

use factoryctl::service::home::{
    check_tool, check_tool_owned_by, fill_home, home_is_private, place_credentials,
};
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
        // Beside a mount point, not into it: allowed.
        ("l", "Projects2", true),
        // At or above a mount point (the home, or a folder holding one): refused.
        ("a", ".", false),
        ("d/a", "..", false),
        ("d/l", "../.cache", false),
        // A link through another link of the template: refused, whatever it reaches.
        ("l", "c/.gitconfig", false),
    ];
    let mut bad = Vec::new();
    for (link, target, ok) in rows {
        let tmp = tempfile::tempdir().unwrap();
        let (t, h, points) = home_and_template(tmp.path());
        fs::write(t.join(".gitconfig"), "").unwrap();
        fs::create_dir(t.join("d")).unwrap();
        // `c`: a link of the template's own to the folder `d`.
        std::os::unix::fs::symlink("d", t.join("c")).unwrap();
        fs::write(t.join("d/.gitconfig"), "").unwrap();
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
            "a link into a bind",
            |t, _| {
                fs::create_dir(t.join(".claude")).unwrap();
                std::os::unix::fs::symlink(
                    "../Projects/evil/settings.json",
                    t.join(".claude/settings.json"),
                )
                .unwrap();
            },
            "reaches the persistent folder ~/Projects",
        ),
        (
            "a link at a bind",
            |t, _| std::os::unix::fs::symlink("Projects", t.join("p")).unwrap(),
            "reaches the persistent folder ~/Projects",
        ),
        (
            "a link into a read-only bind",
            |t, _| {
                fs::create_dir(t.join(".cache")).unwrap();
                std::os::unix::fs::symlink("ro/x", t.join(".cache/l")).unwrap();
            },
            "reaches the persistent folder ~/.cache/ro",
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
            "an id with a space",
            |_, c| fs::write(c.join("ssh-a b"), SSH_KEY).unwrap(),
            "ssh-a b",
        ),
        (
            "an unknown credential",
            |_, c| fs::write(c.join("aws-token"), SSH_KEY).unwrap(),
            "aws-token",
        ),
        (
            "a bare ssh",
            |_, c| fs::write(c.join("ssh"), SSH_KEY).unwrap(),
            "ssh",
        ),
        (
            "the alias config, which ssh reads as its settings",
            |_, c| fs::write(c.join("ssh-config"), SSH_KEY).unwrap(),
            "ssh-config",
        ),
        (
            "the alias authorized_keys",
            |_, c| fs::write(c.join("ssh-authorized_keys"), SSH_KEY).unwrap(),
            "ssh-authorized_keys",
        ),
        (
            "the alias known_hosts",
            |_, c| fs::write(c.join("ssh-known_hosts"), SSH_KEY).unwrap(),
            "ssh-known_hosts",
        ),
        (
            "the alias rc",
            |_, c| fs::write(c.join("ssh-rc"), SSH_KEY).unwrap(),
            "ssh-rc",
        ),
        (
            "the alias environment",
            |_, c| fs::write(c.join("ssh-environment"), SSH_KEY).unwrap(),
            "ssh-environment",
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

/// A tool, every folder from the stop (`/` for real) down to it, and every link's target with
/// its folders: owned by the owner, not writable by group or others, no link on the way.
#[test]
fn check_tool_table() {
    use std::os::unix::fs::symlink;
    fn file(d: &Path, n: &str, m: u32) -> PathBuf {
        let p = d.join(n);
        // What a compiled tool starts with: never `#!`.
        fs::write(&p, b"\x7fELF\x02\x01\x01\0").unwrap();
        chmod(&p, m);
        p
    }
    fn folder(p: &Path, m: u32) -> PathBuf {
        fs::create_dir_all(p).unwrap();
        chmod(p, m);
        p.to_path_buf()
    }
    // Each gets the stop `s`, holding `s/bin` (0755), and returns the tool's path.
    type Setup = fn(&Path) -> PathBuf;
    let rows: Vec<(&str, Setup, bool)> = vec![
        (
            "a 0755 file in a 0755 folder",
            |s| file(&s.join("bin"), "t", 0o755),
            true,
        ),
        ("a 0745 file", |s| file(&s.join("bin"), "t", 0o745), true),
        (
            "group-writable",
            |s| file(&s.join("bin"), "t", 0o775),
            false,
        ),
        (
            "other-writable",
            |s| file(&s.join("bin"), "t", 0o757),
            false,
        ),
        (
            "its folder group-writable",
            |s| {
                chmod(&s.join("bin"), 0o775);
                file(&s.join("bin"), "t", 0o755)
            },
            false,
        ),
        (
            "its folder other-writable",
            |s| {
                chmod(&s.join("bin"), 0o757);
                file(&s.join("bin"), "t", 0o755)
            },
            false,
        ),
        (
            "the stop itself group-writable",
            |s| {
                chmod(s, 0o775);
                file(&s.join("bin"), "t", 0o755)
            },
            false,
        ),
        (
            "a folder further up other-writable",
            |s| {
                folder(&s.join("a"), 0o757);
                file(&folder(&s.join("a/bin"), 0o755), "t", 0o755)
            },
            false,
        ),
        (
            "a folder further up, all well",
            |s| {
                folder(&s.join("a"), 0o755);
                file(&folder(&s.join("a/bin"), 0o755), "t", 0o755)
            },
            true,
        ),
        (
            "a folder further up is a link",
            |s| {
                folder(&s.join("real/bin"), 0o755);
                chmod(&s.join("real"), 0o755);
                file(&s.join("real/bin"), "t", 0o755);
                symlink("real", s.join("a")).unwrap();
                s.join("a/bin/t")
            },
            false,
        ),
        ("missing", |s| s.join("bin/none"), false),
        (
            "a folder, not a file",
            |s| folder(&s.join("bin/t"), 0o755),
            false,
        ),
        (
            "a link to a good file",
            |s| {
                file(&s.join("bin"), "real", 0o755);
                symlink("real", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            true,
        ),
        (
            "a link up and into another folder",
            |s| {
                file(&folder(&s.join("lib/x"), 0o755), "real", 0o755);
                chmod(&s.join("lib"), 0o755);
                symlink("../lib/x/real", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            true,
        ),
        (
            "a link to a group-writable file",
            |s| {
                file(&s.join("bin"), "real", 0o775);
                symlink("real", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            false,
        ),
        (
            "a link whose target's folder further up is writable",
            |s| {
                file(&folder(&s.join("lib/x"), 0o755), "real", 0o755);
                chmod(&s.join("lib"), 0o777);
                symlink("../lib/x/real", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            false,
        ),
        (
            "a link whose target goes through a linked folder",
            |s| {
                file(&folder(&s.join("lib"), 0o755), "real", 0o755);
                symlink("lib", s.join("via")).unwrap();
                symlink("../via/real", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            false,
        ),
        (
            "a link out of the stop",
            |s| {
                symlink("/usr/bin/env", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            false,
        ),
        (
            "a link climbing out of the stop",
            |s| {
                symlink("../../../../../../../../usr/bin/env", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            false,
        ),
        (
            "a tool outside the stop",
            |_| PathBuf::from("/usr/bin/env"),
            false,
        ),
        (
            "a link loop",
            |s| {
                symlink("t", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            false,
        ),
        ("a relative path", |_| PathBuf::from("bin/t"), false),
        (
            "a script (its interpreter is not checked)",
            |s| {
                let p = file(&s.join("bin"), "t", 0o755);
                fs::write(&p, "#!/bin/sh\necho hi\n").unwrap();
                p
            },
            false,
        ),
        (
            "a link to a script",
            |s| {
                let p = file(&s.join("bin"), "real", 0o755);
                fs::write(&p, "#!/usr/bin/env python3\n").unwrap();
                symlink("real", s.join("bin/t")).unwrap();
                s.join("bin/t")
            },
            false,
        ),
        (
            "a file starting with #, not #!",
            |s| {
                let p = file(&s.join("bin"), "t", 0o755);
                fs::write(&p, "# x\n").unwrap();
                p
            },
            true,
        ),
        (
            "an empty file",
            |s| {
                let p = file(&s.join("bin"), "t", 0o755);
                fs::write(&p, "").unwrap();
                p
            },
            true,
        ),
    ];
    let mut bad = Vec::new();
    for (name, setup, ok) in rows {
        let tmp = tempfile::tempdir().unwrap();
        let stop = tmp.path().join("stop");
        folder(&stop, 0o755);
        folder(&stop.join("bin"), 0o755);
        let path = setup(&stop);
        let got = check_tool_owned_by(&path, my_uid(), &stop);
        if got.is_ok() != ok {
            bad.push(format!("{name}: {got:?}"));
        }
        if name.contains("script")
            && !got
                .as_ref()
                .is_err_and(|e| e.contains("a script") && e.contains(&*path.to_string_lossy()))
        {
            bad.push(format!(
                "{name}: not refused as a script naming it: {got:?}"
            ));
        }
        if ok {
            // Owned by someone else: refused. Root is someone else, here.
            if check_tool_owned_by(&path, my_uid() + 1, &stop).is_ok() {
                bad.push(format!("{name}: accepted for another owner"));
            }
            if my_uid() != 0 && check_tool(&path).is_ok() {
                bad.push(format!("{name}: accepted as root's"));
            }
        }
    }
    // Real root-owned tools, where the system has them: `/usr/bin/sh` is a link on most.
    for real in ["/usr/bin/env", "/usr/bin/sh"] {
        let p = Path::new(real);
        if fs::metadata(p).is_ok_and(|m| m.uid() == 0) {
            assert_eq!(check_tool(p), Ok(()), "{real}");
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The home must be the unit's private tmpfs: anything else is refused.
#[test]
fn home_is_private_requires_tmpfs() {
    use nix::sys::statfs::{TMPFS_MAGIC, statfs};
    let mut seen = Vec::new();
    for p in ["/dev/shm", "/tmp", "/run", env!("CARGO_MANIFEST_DIR")] {
        let Ok(st) = statfs(p) else { continue };
        let tmpfs = st.filesystem_type() == TMPFS_MAGIC;
        let got = home_is_private(Path::new(p));
        match (&got, tmpfs) {
            (Ok(()), true) => {}
            (Err(e), false) if e.contains("not the unit's private home") => {}
            _ => panic!("{p} (tmpfs: {tmpfs}): {got:?}"),
        }
        seen.push(tmpfs);
    }
    assert!(
        seen.contains(&false),
        "no file system that is not a tmpfs was tried"
    );
    assert!(home_is_private(Path::new("/nonexistent-factoryctl-home")).is_err());
}

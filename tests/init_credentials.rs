mod common;

use common::{FakeUsers, fixture_build};
use factoryctl::init::credentials::init_credentials;
use factoryctl::init::install::{Confirm, Target};
use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

fn uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

struct Env {
    tmp: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        Env {
            tmp: tempfile::tempdir().unwrap(),
        }
    }
    fn base(&self) -> PathBuf {
        let b = self.tmp.path().join("root");
        fs::create_dir_all(&b).unwrap();
        b
    }
}

fn mode(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().permissions().mode() & 0o7777
}

fn gid_of(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().gid()
}

/// A group the test user is in, other than its primary one when there is such a group: the
/// folders must come out with it, so a folder left in the primary group is seen.
fn drivers_gid() -> u32 {
    let primary = nix::unistd::getgid();
    nix::unistd::getgroups()
        .ok()
        .and_then(|g| g.into_iter().find(|g| *g != primary))
        .unwrap_or(primary)
        .as_raw()
}

fn users_with_group() -> FakeUsers {
    FakeUsers {
        users: vec![],
        groups: vec![("factoryctl-drivers".into(), drivers_gid(), vec![])],
    }
}

fn run(env: &Env, base: &Path, ids: &[&str]) -> (Result<(), String>, String) {
    run_with(
        env,
        base,
        ids,
        &users_with_group(),
        &mut Confirm::NoTerminal,
    )
}

fn run_with(
    env: &Env,
    base: &Path,
    ids: &[&str],
    users: &FakeUsers,
    confirm: &mut Confirm,
) -> (Result<(), String>, String) {
    let mut cfg = fixture_build(env.tmp.path());
    cfg.home.credentials = ids.iter().map(|s| s.to_string()).collect();
    let t = Target { base, owner: uid() };
    let mut out = Vec::new();
    let r = init_credentials(&t, &cfg, users, confirm, &mut out);
    (r, String::from_utf8(out).unwrap())
}

const ALL: [&str; 7] = [
    "claude-token",
    "gh-token",
    "signing-key",
    "ssh-blazor",
    "ssh-package-format",
    "ssh-agents",
    "ssh-provenance",
];

fn cred(base: &Path) -> PathBuf {
    base.join("etc/factoryctl/credentials")
}

#[test]
fn new_folders_are_0710_drivers() {
    let env = Env::new();
    let base = env.base();
    let (r, _) = run(&env, &base, &ALL);
    r.unwrap();
    for f in [
        cred(&base),
        cred(&base).join("m39"),
        cred(&base).join("m39/ssh"),
    ] {
        assert_eq!(mode(&f), 0o710, "{}", f.display());
        assert_eq!(gid_of(&f), drivers_gid(), "{}", f.display());
        assert_eq!(fs::symlink_metadata(&f).unwrap().uid(), uid());
    }
}

#[test]
fn no_ssh_folder_without_an_ssh_id() {
    let env = Env::new();
    let base = env.base();
    let (r, _) = run(&env, &base, &["claude-token", "gh-token"]);
    r.unwrap();
    assert!(cred(&base).join("m39").is_dir());
    assert!(!cred(&base).join("m39/ssh").exists());
}

#[test]
fn existing_right_folders_unchanged() {
    let env = Env::new();
    let base = env.base();
    run(&env, &base, &ALL).0.unwrap();
    let (r, out) = run(&env, &base, &ALL);
    r.unwrap();
    assert!(out.contains("unchanged"), "{out}");
    assert_eq!(mode(&cred(&base).join("m39")), 0o710);
}

/// Folders as an older build left them: root's, `0700`, the primary group.
fn old_folders(base: &Path) {
    for d in [
        base.join("etc"),
        base.join("etc/factoryctl"),
        cred(base),
        cred(base).join("m39"),
        cred(base).join("m39/ssh"),
    ] {
        fs::create_dir_all(&d).unwrap();
    }
    for d in [
        cred(base),
        cred(base).join("m39"),
        cred(base).join("m39/ssh"),
    ] {
        fs::set_permissions(d, fs::Permissions::from_mode(0o700)).unwrap();
    }
    for d in [base.join("etc"), base.join("etc/factoryctl")] {
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn existing_0700_asks_once_and_y_changes_them() {
    let env = Env::new();
    let base = env.base();
    old_folders(&base);
    let mut input: &[u8] = b"y\n";
    let (r, out) = run_with(
        &env,
        &base,
        &ALL,
        &users_with_group(),
        &mut Confirm::Ask(&mut input),
    );
    r.unwrap();
    assert_eq!(out.matches("[y/N]").count(), 1, "{out}");
    for f in [
        cred(&base),
        cred(&base).join("m39"),
        cred(&base).join("m39/ssh"),
    ] {
        assert!(out.contains(&format!("  - {}\n", f.display())), "{out}");
        assert_eq!(mode(&f), 0o710);
        assert_eq!(gid_of(&f), drivers_gid());
    }
}

#[test]
fn existing_0700_n_leaves_them_and_errors() {
    let env = Env::new();
    let base = env.base();
    old_folders(&base);
    let mut input: &[u8] = b"n\n";
    let (r, _) = run_with(
        &env,
        &base,
        &ALL,
        &users_with_group(),
        &mut Confirm::Ask(&mut input),
    );
    assert!(r.unwrap_err().contains("nothing was changed"));
    assert_eq!(mode(&cred(&base).join("m39")), 0o700);
    assert_eq!(mode(&cred(&base)), 0o700);
}

#[test]
fn existing_0700_without_a_terminal_is_refused_naming_the_folders() {
    let env = Env::new();
    let base = env.base();
    old_folders(&base);
    let (r, _) = run(&env, &base, &ALL);
    let e = r.unwrap_err();
    for f in [
        cred(&base),
        cred(&base).join("m39"),
        cred(&base).join("m39/ssh"),
    ] {
        assert!(e.contains(&f.display().to_string()), "{e}");
    }
    assert!(e.contains("terminal"), "{e}");
    assert_eq!(mode(&cred(&base).join("m39")), 0o700);
}

#[test]
fn loose_entry_in_an_old_folder_stops_before_any_change() {
    let env = Env::new();
    let base = env.base();
    old_folders(&base);
    let loose = cred(&base).join("m39/gh-token");
    fs::write(&loose, "x").unwrap();
    fs::set_permissions(&loose, fs::Permissions::from_mode(0o644)).unwrap();
    let ok = cred(&base).join("m39/ssh/blazor");
    fs::write(&ok, "x").unwrap();
    fs::set_permissions(&ok, fs::Permissions::from_mode(0o600)).unwrap();
    let mut input: &[u8] = b"y\n";
    let (r, out) = run_with(
        &env,
        &base,
        &ALL,
        &users_with_group(),
        &mut Confirm::Ask(&mut input),
    );
    let e = r.unwrap_err();
    assert!(
        e.contains(&loose.display().to_string())
            && e.contains("sudo chmod 600")
            && !e.contains("ssh/blazor"),
        "{e}"
    );
    assert!(!out.contains("[y/N]"), "{out}");
    for f in [
        cred(&base),
        cred(&base).join("m39"),
        cred(&base).join("m39/ssh"),
    ] {
        assert_eq!(mode(&f), 0o700, "{}", f.display());
    }
}

#[test]
fn link_entry_in_an_old_folder_stops_before_any_change() {
    let env = Env::new();
    let base = env.base();
    old_folders(&base);
    symlink(env.tmp.path(), cred(&base).join("m39/claude-token")).unwrap();
    let (r, _) = run(&env, &base, &ALL);
    assert!(r.unwrap_err().contains("is a link"));
    assert_eq!(mode(&cred(&base).join("m39")), 0o700);
}

/// Runs at a terminal with `y` over old folders, with a sibling build folder made by `make`.
fn with_sibling(make: impl FnOnce(&Path)) -> (Result<(), String>, PathBuf, PathBuf, Env) {
    let env = Env::new();
    let base = env.base();
    old_folders(&base);
    let other = cred(&base).join("other");
    fs::create_dir(&other).unwrap();
    fs::set_permissions(&other, fs::Permissions::from_mode(0o700)).unwrap();
    make(&other);
    let mut input: &[u8] = b"y\n";
    let (r, _) = run_with(
        &env,
        &base,
        &ALL,
        &users_with_group(),
        &mut Confirm::Ask(&mut input),
    );
    let mine = cred(&base).join("m39");
    (r, other, mine, env)
}

#[test]
fn clean_sibling_0700_passes() {
    let (r, _, mine, _env) = with_sibling(|o| {
        fs::write(o.join("gh-token"), "x").unwrap();
        fs::set_permissions(o.join("gh-token"), fs::Permissions::from_mode(0o600)).unwrap();
    });
    r.unwrap();
    assert_eq!(mode(&mine), 0o710);
}

#[test]
fn sibling_0755_refuses_and_changes_nothing() {
    let (r, other, mine, _env) = with_sibling(|o| {
        fs::set_permissions(o, fs::Permissions::from_mode(0o755)).unwrap();
    });
    let e = r.unwrap_err();
    assert!(
        e.contains(&other.display().to_string()) && e.contains("sudo chmod 700"),
        "{e}"
    );
    assert_eq!(mode(&mine), 0o700);
}

#[test]
fn loose_file_in_a_0710_sibling_refuses() {
    let (r, other, mine, _env) = with_sibling(|o| {
        fs::set_permissions(o, fs::Permissions::from_mode(0o710)).unwrap();
        fs::write(o.join("gh-token"), "x").unwrap();
        fs::set_permissions(o.join("gh-token"), fs::Permissions::from_mode(0o644)).unwrap();
    });
    let e = r.unwrap_err();
    assert!(
        e.contains(&other.join("gh-token").display().to_string()) && e.contains("sudo chmod 600"),
        "{e}"
    );
    assert_eq!(mode(&mine), 0o700);
}

#[test]
fn loose_file_in_a_siblings_ssh_refuses() {
    let (r, other, _, _env) = with_sibling(|o| {
        fs::create_dir(o.join("ssh")).unwrap();
        fs::set_permissions(o.join("ssh"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(o.join("ssh/key"), "x").unwrap();
        fs::set_permissions(o.join("ssh/key"), fs::Permissions::from_mode(0o640)).unwrap();
    });
    assert!(
        r.unwrap_err()
            .contains(&other.join("ssh/key").display().to_string())
    );
}

#[test]
fn missing_group_refused() {
    let env = Env::new();
    let base = env.base();
    let none = FakeUsers {
        users: vec![],
        groups: vec![],
    };
    let (r, _) = run_with(&env, &base, &ALL, &none, &mut Confirm::NoTerminal);
    let e = r.unwrap_err();
    assert!(e.contains("sudo factoryctl init accounts m39 first"), "{e}");
    assert!(!cred(&base).exists());
}

#[test]
fn link_refused() {
    let env = Env::new();
    let base = env.base();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(cred(&base))
        .unwrap();
    let elsewhere = env.tmp.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, cred(&base).join("m39")).unwrap();
    let (r, _) = run(&env, &base, &ALL);
    assert!(r.unwrap_err().contains("is a link"));
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn lists_present_and_missing() {
    let env = Env::new();
    let base = env.base();
    let (r, first) = run(&env, &base, &ALL);
    r.unwrap();
    assert!(first.contains("claude setup-token"), "{first}");
    fs::write(cred(&base).join("m39/claude-token"), "secret-value").unwrap();
    let (r, out) = run(&env, &base, &ALL);
    r.unwrap();
    assert!(
        out.contains("claude-token") && out.contains("present"),
        "{out}"
    );
    assert!(out.contains("gh-token") && out.contains("missing"), "{out}");
    assert!(
        out.contains(&format!(
            "sudo install -m 0600 -o root -g root /dev/stdin {}",
            cred(&base).join("m39/gh-token").display()
        )),
        "{out}"
    );
    assert!(out.contains("ASCII-armoured"), "{out}");
    assert!(out.contains("ssh/blazor"), "{out}");
    assert!(!out.contains("secret-value"), "{out}");
}

/// A credential that is a link is reported as one, never followed.
#[test]
fn a_linked_credential_is_reported_as_a_link() {
    let env = Env::new();
    let base = env.base();
    run(&env, &base, &ALL).0.unwrap();
    let f = cred(&base).join("m39/gh-token");
    std::os::unix::fs::symlink("/etc/hostname", &f).unwrap();
    let (r, out) = run(&env, &base, &ALL);
    r.unwrap();
    assert!(
        out.lines()
            .any(|l| l.starts_with("  gh-token: present (a link)") && l.contains("never followed")),
        "{out}"
    );
}

/// An inotify watch on one file, to see whether anything opens or reads it. (A file's content or
/// readability proves nothing as root; the kernel's own account of opens does.)
struct OpenWatch(i32);

impl OpenWatch {
    fn on(path: &Path) -> OpenWatch {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: plain system calls on a descriptor this struct owns and a NUL-ended path.
        unsafe {
            let fd = nix::libc::inotify_init1(nix::libc::IN_NONBLOCK | nix::libc::IN_CLOEXEC);
            assert!(fd >= 0, "inotify_init1 failed");
            let mask = nix::libc::IN_OPEN | nix::libc::IN_ACCESS | nix::libc::IN_MODIFY;
            assert!(
                nix::libc::inotify_add_watch(fd, c.as_ptr(), mask) >= 0,
                "inotify_add_watch failed"
            );
            OpenWatch(fd)
        }
    }
    /// How many bytes of events are waiting.
    fn pending(&self) -> isize {
        let mut buf = [0u8; 4096];
        // SAFETY: reads into a buffer of the length given, on the descriptor this struct owns.
        let n = unsafe { nix::libc::read(self.0, buf.as_mut_ptr().cast(), buf.len()) };
        n.max(0)
    }
}

impl Drop for OpenWatch {
    fn drop(&mut self) {
        // SAFETY: closes the descriptor this struct owns, once.
        unsafe {
            nix::libc::close(self.0);
        }
    }
}

#[test]
fn never_opens_a_credential() {
    let env = Env::new();
    let base = env.base();
    run(&env, &base, &ALL).0.unwrap();
    let f = cred(&base).join("m39/gh-token");
    let content = "SECRET-CONTENT-MARKER";
    fs::write(&f, content).unwrap();
    // Watched while readable (a watch needs it); then closed to everyone, as a credential is.
    let watch = OpenWatch::on(&f);
    fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
    let (r, out) = run(&env, &base, &ALL);
    r.unwrap();
    // The kernel saw no open, read or write of the credential during the run.
    assert_eq!(watch.pending(), 0, "the credential was opened");
    // The control: a real open is seen by the same watch, so the zero above means something.
    fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
    drop(fs::File::open(&f).unwrap());
    assert!(watch.pending() > 0, "the watch sees no open at all");
    // The exact line: only the name, the word and the path; no size, no time, no content.
    let want = format!("  gh-token: present ({})", f.display());
    assert!(out.lines().any(|l| l == want), "{out}");
    assert!(!out.contains("SECRET") && !out.contains("MARKER"), "{out}");
    // The size as a word of its own (a temp path cannot be split into words by a space).
    let size = content.len().to_string();
    assert!(
        !out.split_whitespace()
            .any(|w| w.trim_matches(['(', ')', ',', ':']) == size),
        "{out}"
    );
    assert!(!out.contains("bytes"), "{out}");
}

/// The `ssh/` folder as something it must not be: each is refused, and nothing is changed.
#[test]
fn a_bad_ssh_folder_is_refused() {
    type Make = fn(&Path, &Path);
    let rows: Vec<(&str, Make, &str)> = vec![
        (
            "a link",
            |ssh, elsewhere| symlink(elsewhere, ssh).unwrap(),
            "is a link",
        ),
        (
            "a file where the folder should be",
            |ssh, _| fs::write(ssh, "x").unwrap(),
            "is not a folder",
        ),
        (
            "a wrong mode",
            |ssh, _| {
                fs::create_dir(ssh).unwrap();
                fs::set_permissions(ssh, fs::Permissions::from_mode(0o755)).unwrap();
            },
            "another mode or group",
        ),
    ];
    for (name, make, want) in rows {
        let env = Env::new();
        let base = env.base();
        run(&env, &base, &ALL).0.unwrap();
        let ssh = cred(&base).join("m39/ssh");
        fs::remove_dir(&ssh).unwrap();
        let elsewhere = env.tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        make(&ssh, &elsewhere);
        let (r, _) = run(&env, &base, &ALL);
        let e = r.expect_err(name);
        assert!(e.contains(want) && e.contains("m39/ssh"), "{name}: {e}");
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0, "{name}");
    }
}

#[test]
fn a_link_in_a_sibling_refuses() {
    let (r, other, mine, env) = with_sibling(|o| {
        fs::set_permissions(o, fs::Permissions::from_mode(0o710)).unwrap();
        symlink("/etc/hostname", o.join("gh-token")).unwrap();
    });
    let e = r.unwrap_err();
    assert!(
        e.contains(&other.join("gh-token").display().to_string()) && e.contains("is a link"),
        "{e}"
    );
    assert_eq!(mode(&mine), 0o700);
    drop(env);
}

#[test]
fn a_link_in_a_siblings_ssh_refuses() {
    let (r, other, _, _env) = with_sibling(|o| {
        fs::create_dir(o.join("ssh")).unwrap();
        fs::set_permissions(o.join("ssh"), fs::Permissions::from_mode(0o700)).unwrap();
        symlink("/etc/hostname", o.join("ssh/key")).unwrap();
    });
    let e = r.unwrap_err();
    assert!(
        e.contains(&other.join("ssh/key").display().to_string()) && e.contains("is a link"),
        "{e}"
    );
}

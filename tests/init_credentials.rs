mod common;

use common::fixture_build;
use factoryctl::init::credentials::init_credentials;
use factoryctl::init::install::Target;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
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

fn run(env: &Env, base: &Path, ids: &[&str]) -> (Result<(), String>, String) {
    let mut cfg = fixture_build(env.tmp.path());
    cfg.home.credentials = ids.iter().map(|s| s.to_string()).collect();
    let t = Target { base, owner: uid() };
    let mut out = Vec::new();
    let r = init_credentials(&t, &cfg, &mut out);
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
fn folders_made_0700() {
    let env = Env::new();
    let base = env.base();
    let (r, _) = run(&env, &base, &ALL);
    r.unwrap();
    assert_eq!(mode(&cred(&base)), 0o700);
    assert_eq!(mode(&cred(&base).join("m39")), 0o700);
    assert_eq!(mode(&cred(&base).join("m39/ssh")), 0o700);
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
    assert_eq!(mode(&cred(&base).join("m39")), 0o700);
}

#[test]
fn existing_0755_refused_not_changed() {
    let env = Env::new();
    let base = env.base();
    fs::create_dir_all(cred(&base)).unwrap();
    for d in [base.join("etc"), base.join("etc/factoryctl"), cred(&base)] {
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (r, _) = run(&env, &base, &ALL);
    let e = r.unwrap_err();
    assert!(
        e.contains("sudo chmod 0700") && e.contains("etc/factoryctl/credentials"),
        "{e}"
    );
    assert_eq!(mode(&cred(&base)), 0o755);
    assert!(!cred(&base).join("m39").exists());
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

#[test]
fn never_opens_a_credential() {
    let env = Env::new();
    let base = env.base();
    run(&env, &base, &ALL).0.unwrap();
    let f = cred(&base).join("m39/gh-token");
    let content = "SECRET-CONTENT-MARKER";
    fs::write(&f, content).unwrap();
    fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
    let (r, out) = run(&env, &base, &ALL);
    r.unwrap();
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

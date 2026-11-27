mod common;

use common::FIXTURE;
use factoryctl::init::config_file;
use factoryctl::init::install::{Confirm, Installed, Target, install_file, read_input};
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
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
    fn target<'a>(&self, base: &'a Path) -> Target<'a> {
        Target { base, owner: uid() }
    }
    fn input(&self, text: &str) -> PathBuf {
        let p = self.tmp.path().join("input.toml");
        fs::write(&p, text).unwrap();
        p
    }
}

const REL: &str = "etc/factoryctl/builds/m39.toml";

fn builds(base: &Path) -> PathBuf {
    base.join("etc/factoryctl/builds")
}

fn installed(base: &Path) -> PathBuf {
    base.join(REL)
}

/// Make the folders as an earlier install would have.
fn make_folders(base: &Path) {
    fs::create_dir_all(builds(base)).unwrap();
    for d in [base.join("etc"), base.join("etc/factoryctl"), builds(base)] {
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn run_config(
    env: &Env,
    base: &Path,
    text: &str,
    answer: Option<&str>,
) -> (Result<Installed, String>, String) {
    let file = env.input(text);
    let mut out = Vec::new();
    let t = env.target(base);
    let r = match answer {
        Some(a) => {
            let mut cur = Cursor::new(a.as_bytes().to_vec());
            config_file(&t, "m39", &file, &mut Confirm::Ask(&mut cur), &mut out)
        }
        None => config_file(&t, "m39", &file, &mut Confirm::NoTerminal, &mut out),
    };
    (r, String::from_utf8(out).unwrap())
}

fn changed() -> String {
    FIXTURE.replace("check_minutes = 120", "check_minutes = 90")
}

#[test]
fn new_config_written() {
    let env = Env::new();
    let base = env.base();
    let (r, out) = run_config(&env, &base, FIXTURE, None);
    assert_eq!(r.unwrap(), Installed::Written);
    let p = installed(&base);
    assert_eq!(fs::read_to_string(&p).unwrap(), FIXTURE);
    assert_eq!(fs::metadata(&p).unwrap().mode() & 0o7777, 0o644);
    assert!(out.contains("Next: factoryctl setup m39"), "{out}");
}

#[test]
fn new_config_asked_at_terminal() {
    let env = Env::new();
    let base = env.base();
    let (r, out) = run_config(&env, &base, FIXTURE, Some("y\n"));
    assert_eq!(r.unwrap(), Installed::Written);
    assert!(out.contains("[y/N]"), "{out}");
    assert!(installed(&base).exists());
    for no in ["\n", "n\n", "no\n", "yes please\n"] {
        let env = Env::new();
        let base = env.base();
        let (r, _) = run_config(&env, &base, FIXTURE, Some(no));
        assert_eq!(r.unwrap(), Installed::Declined, "answer {no:?}");
        assert!(!installed(&base).exists());
    }
}

#[test]
fn eof_at_question_declines() {
    let env = Env::new();
    let base = env.base();
    let (r, _) = run_config(&env, &base, FIXTURE, Some(""));
    assert_eq!(r.unwrap(), Installed::Declined);
    assert!(!installed(&base).exists());
    // nothing at all was made: not a folder, not a temporary
    assert!(!base.join("etc").exists());
}

#[test]
fn identical_is_unchanged() {
    let env = Env::new();
    let base = env.base();
    run_config(&env, &base, FIXTURE, None).0.unwrap();
    let (r, out) = run_config(&env, &base, FIXTURE, None);
    assert_eq!(r.unwrap(), Installed::Unchanged);
    assert!(out.contains("unchanged"), "{out}");
}

#[test]
fn same_text_with_the_wrong_mode_is_not_unchanged() {
    let env = Env::new();
    let base = env.base();
    run_config(&env, &base, FIXTURE, None).0.unwrap();
    fs::set_permissions(installed(&base), fs::Permissions::from_mode(0o666)).unwrap();
    // Without a terminal the normal R2 path refuses.
    let (r, out) = run_config(&env, &base, FIXTURE, None);
    let e = r.unwrap_err();
    assert!(e.contains("terminal"), "{e}");
    assert!(!out.contains("is unchanged"), "{out}");
    assert_eq!(
        fs::metadata(installed(&base)).unwrap().mode() & 0o7777,
        0o666
    );
    // At a terminal the file is rewritten with the right mode.
    let (r, out) = run_config(&env, &base, FIXTURE, Some("y\n"));
    assert_eq!(r.unwrap(), Installed::Written);
    assert!(out.contains("mode 0666"), "{out}");
    assert_eq!(
        fs::metadata(installed(&base)).unwrap().mode() & 0o7777,
        0o644
    );
}

#[test]
fn different_without_terminal_refused() {
    let env = Env::new();
    let base = env.base();
    run_config(&env, &base, FIXTURE, None).0.unwrap();
    let (r, _) = run_config(&env, &base, &changed(), None);
    let e = r.unwrap_err();
    assert!(e.contains("terminal"), "{e}");
    assert_eq!(fs::read_to_string(installed(&base)).unwrap(), FIXTURE);
    assert_eq!(fs::read_dir(builds(&base)).unwrap().count(), 1);
}

#[test]
fn different_shows_diff_and_asks() {
    let env = Env::new();
    let base = env.base();
    run_config(&env, &base, FIXTURE, None).0.unwrap();
    let (r, out) = run_config(&env, &base, &changed(), Some("y\n"));
    assert_eq!(r.unwrap(), Installed::Written);
    assert!(out.contains("-check_minutes = 120"), "{out}");
    assert!(out.contains("+check_minutes = 90"), "{out}");
    assert!(out.contains("Replace"), "{out}");
    assert_eq!(fs::read_to_string(installed(&base)).unwrap(), changed());
    // a "no" leaves the file as it was
    let (r, _) = run_config(&env, &base, FIXTURE, Some("n\n"));
    assert_eq!(r.unwrap(), Installed::Declined);
    assert_eq!(fs::read_to_string(installed(&base)).unwrap(), changed());
}

#[test]
fn invalid_existing_config_still_asks() {
    let env = Env::new();
    let base = env.base();
    make_folders(&base);
    fs::write(installed(&base), "not toml").unwrap();
    let (r, out) = run_config(&env, &base, FIXTURE, Some("y\n"));
    assert_eq!(r.unwrap(), Installed::Written);
    assert!(out.contains("not valid"), "{out}");
    assert!(out.contains("-not toml"), "{out}");
    assert_eq!(fs::read_to_string(installed(&base)).unwrap(), FIXTURE);
}

#[test]
fn invalid_input_refused_naming_the_problem() {
    let env = Env::new();
    let base = env.base();
    let text = FIXTURE.replace("owner = \"owner\"\n", "");
    let (r, _) = run_config(&env, &base, &text, None);
    let e = r.unwrap_err();
    assert!(e.contains("owner"), "{e}");
    assert!(!installed(&base).exists());
    assert!(!base.join("etc").exists(), "no folder made for a bad input");
}

#[test]
fn folders_made_0755() {
    let env = Env::new();
    let base = env.base();
    run_config(&env, &base, FIXTURE, None).0.unwrap();
    for d in ["etc", "etc/factoryctl", "etc/factoryctl/builds"] {
        let m = fs::metadata(base.join(d)).unwrap().mode() & 0o7777;
        assert_eq!(m, 0o755, "{d}");
    }
}

#[test]
fn builds_folder_link_refused() {
    let env = Env::new();
    let base = env.base();
    fs::create_dir_all(base.join("etc/factoryctl")).unwrap();
    for d in [base.join("etc"), base.join("etc/factoryctl")] {
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let elsewhere = env.tmp.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, builds(&base)).unwrap();
    let (r, _) = run_config(&env, &base, FIXTURE, None);
    let e = r.unwrap_err();
    assert!(e.contains("builds") && e.contains("link"), "{e}");
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn builds_folder_group_writable_refused() {
    let env = Env::new();
    let base = env.base();
    make_folders(&base);
    fs::set_permissions(builds(&base), fs::Permissions::from_mode(0o775)).unwrap();
    let (r, _) = run_config(&env, &base, FIXTURE, None);
    let e = r.unwrap_err();
    assert!(e.contains("builds") && e.contains("chmod"), "{e}");
    assert!(!installed(&base).exists());
}

#[test]
fn folder_of_another_owner_refused() {
    let env = Env::new();
    let base = env.base();
    make_folders(&base);
    let t = Target {
        base: &base,
        owner: uid() + 1,
    };
    let mut out = Vec::new();
    let e = install_file(
        &t,
        Path::new(REL),
        FIXTURE,
        None,
        &mut Confirm::NoTerminal,
        &mut out,
    )
    .unwrap_err();
    assert!(e.contains("owned by") && e.contains("chown"), "{e}");
}

#[test]
fn installed_file_a_link_refused() {
    let env = Env::new();
    let base = env.base();
    make_folders(&base);
    let victim = env.tmp.path().join("victim");
    fs::write(&victim, "keep").unwrap();
    symlink(&victim, installed(&base)).unwrap();
    let (r, _) = run_config(&env, &base, FIXTURE, Some("y\n"));
    let e = r.unwrap_err();
    assert!(e.contains("link"), "{e}");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
}

#[test]
fn no_temporary_left_on_error() {
    let env = Env::new();
    let base = env.base();
    run_config(&env, &base, FIXTURE, None).0.unwrap();
    let text = FIXTURE.replace("owner = \"owner\"\n", "");
    let (r, _) = run_config(&env, &base, &text, None);
    assert!(r.is_err());
    let names: Vec<_> = fs::read_dir(builds(&base))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("m39.toml")]);
    assert_eq!(fs::read_to_string(installed(&base)).unwrap(), FIXTURE);
}

#[test]
fn no_temporary_left_when_the_rename_fails() {
    let env = Env::new();
    let base = env.base();
    make_folders(&base);
    // A folder where the file goes: the rename fails after the temporary was written.
    fs::create_dir(installed(&base)).unwrap();
    let t = env.target(&base);
    let mut out = Vec::new();
    let r = install_file(
        &t,
        Path::new(REL),
        FIXTURE,
        None,
        &mut Confirm::NoTerminal,
        &mut out,
    );
    assert!(r.is_err());
    assert_eq!(fs::read_dir(builds(&base)).unwrap().count(), 1);
}

#[test]
fn read_input_refuses_fifo_link_and_big() {
    let env = Env::new();
    let dir = env.tmp.path();
    let fifo = dir.join("fifo");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    let e = read_input(&fifo).unwrap_err();
    assert!(e.contains("regular file"), "{e}");

    let real = dir.join("real");
    fs::write(&real, "x").unwrap();
    let link = dir.join("link");
    symlink(&real, &link).unwrap();
    let e = read_input(&link).unwrap_err();
    assert!(e.contains("link"), "{e}");

    let big = dir.join("big");
    fs::write(&big, vec![b'a'; 1024 * 1024 + 1]).unwrap();
    let e = read_input(&big).unwrap_err();
    assert!(e.contains("1 MiB"), "{e}");

    let bad = dir.join("bad");
    fs::write(&bad, [0xff, 0xfe]).unwrap();
    let e = read_input(&bad).unwrap_err();
    assert!(e.contains("not UTF-8 text: save it as UTF-8"), "{e}");

    assert_eq!(read_input(&real).unwrap(), "x");
    assert!(read_input(&dir.join("missing")).is_err());
}

/// A folder swapped for a link after `mkdir` is refused, and the mode is never set through it.
#[test]
fn folder_swapped_for_a_link_after_mkdir_is_refused() {
    let env = Env::new();
    let elsewhere = env.tmp.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o755)).unwrap();
    let path = env.tmp.path().join("made");
    let swap = || {
        fs::remove_dir(&path).unwrap();
        symlink(&elsewhere, &path).unwrap();
    };
    let r = factoryctl::init::install::make_folder_with(&path, 0o700, uid(), &swap);
    assert!(r.is_err(), "{r:?}");
    assert_eq!(
        fs::metadata(&elsewhere).unwrap().mode() & 0o7777,
        0o755,
        "the mode was set through the link"
    );
}

/// A folder made and then handed to another owner is refused too.
#[test]
fn folder_of_another_owner_after_mkdir_is_refused() {
    let env = Env::new();
    let path = env.tmp.path().join("made");
    let r = factoryctl::init::install::make_folder_with(&path, 0o700, uid() + 1, &|| {});
    assert!(r.unwrap_err().contains("owned by uid"));
}

/// The temporary file is removed only when this run made it: one that was already there is left
/// in place, and the error names it.
#[test]
fn a_temporary_file_that_was_there_is_left_and_named() {
    let env = Env::new();
    let base = env.base();
    make_folders(&base);
    let tmp = builds(&base).join(format!(".m39.toml.tmp.{}", std::process::id()));
    fs::write(&tmp, "someone else's").unwrap();
    let t = env.target(&base);
    let mut out = Vec::new();
    let r = install_file(
        &t,
        Path::new(REL),
        FIXTURE,
        None,
        &mut Confirm::NoTerminal,
        &mut out,
    );
    let e = r.unwrap_err();
    assert!(e.contains(&tmp.display().to_string()), "{e}");
    assert_eq!(fs::read_to_string(&tmp).unwrap(), "someone else's");
}

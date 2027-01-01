//! `init checkouts <build>` (0.5.0, #143): the build's repositories cloned as the build user with
//! their deploy keys, the folders no key clones made, and the driver user's read access, with
//! nothing run for real: git, ssh, mkdir and setfacl are scripted, the meta is a closure, and
//! every file lives under a temporary `base`.

mod common;

use common::FakeUsers;
use factoryctl::config::BuildConfig;
use factoryctl::doctor::sys::{Ran, Runner, UserInfo};
use factoryctl::init::checkouts::{
    AsUser, Existing, Setter, acl_folders, acls, child_env, existing, init_checkouts, plan, setter,
};
use factoryctl::init::install::{Confirm, Target};
use nix::sys::pthread::{pthread_kill, pthread_self};
use nix::sys::signal::{SigSet, Signal};
use std::cell::RefCell;
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const META: &str = r#"{"ssh_keys":["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl"]}"#;
const KNOWN: &str =
    "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n";
const CHECKOUT: &str = "/home/builder/Projects/Consultologist-Blazor";
const WORKTREES: &str = "/home/builder/Projects/worktrees";
const FCTEST2: &str = "Consultologist/fctest2-sandbox";

fn me() -> (u32, u32) {
    (
        nix::unistd::getuid().as_raw(),
        nix::unistd::getgid().as_raw(),
    )
}

/// `/home/builder` is this test's own uid, so `fchown` to it works without root.
fn users() -> FakeUsers {
    let (uid, gid) = me();
    FakeUsers {
        users: vec![
            UserInfo {
                name: "builder".into(),
                uid,
                gid,
                home: PathBuf::from("/home/builder"),
            },
            UserInfo {
                name: "driver".into(),
                uid: 4242,
                gid: 4242,
                home: PathBuf::from("/home/driver"),
            },
        ],
        groups: vec![("factoryctl-drivers".into(), 900, vec!["driver".into()])],
    }
}

/// `path` (absolute) under `base`.
fn under(base: &Path, path: &str) -> PathBuf {
    base.join(path.trim_start_matches('/'))
}

/// One call of the build user's.
#[derive(Debug, Clone)]
struct Call {
    user: String,
    groups: Vec<u32>,
    env: Vec<(String, String)>,
    argv: Vec<String>,
}

/// The build user's side: `mkdir` makes the folder under `base`, a clone makes `<checkout>/.git`
/// unless `clone_code` says it failed, and the key a clone is given is recorded (its text and
/// mode) while the clone runs.
struct FakeAs {
    base: PathBuf,
    clone_code: i32,
    /// A signal this thread sends itself while the command whose words end with the given one
    /// runs, as Ctrl-C would during it.
    signal_at: Option<(&'static str, Signal)>,
    calls: RefCell<Vec<Call>>,
    keys: RefCell<Vec<(String, String, u32)>>,
    known: RefCell<Vec<String>>,
}

impl FakeAs {
    fn new(base: &Path) -> FakeAs {
        FakeAs {
            base: base.to_path_buf(),
            clone_code: 0,
            signal_at: None,
            calls: RefCell::default(),
            keys: RefCell::default(),
            known: RefCell::default(),
        }
    }
    fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }
    fn argvs(&self) -> Vec<String> {
        self.calls().iter().map(|c| c.argv.join(" ")).collect()
    }
}

impl AsUser for FakeAs {
    fn run(
        &self,
        user: &UserInfo,
        groups: &[u32],
        env: &[(&str, &str)],
        argv: &[&str],
    ) -> Result<Ran, String> {
        self.calls.borrow_mut().push(Call {
            user: user.name.clone(),
            groups: groups.to_vec(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            argv: argv.iter().map(|a| a.to_string()).collect(),
        });
        if let Some((last, sig)) = self.signal_at
            && argv.last() == Some(&last)
        {
            // To this thread only: init checkouts blocks it here, so it waits to be read.
            pthread_kill(pthread_self(), sig).unwrap();
        }
        let ok = |code: i32, stderr: &str| {
            Ok(Ran {
                code: Some(code),
                stdout: String::new(),
                stderr: stderr.to_string(),
            })
        };
        match argv {
            ["/usr/bin/mkdir", .., path] => {
                let p = under(&self.base, path);
                fs::create_dir_all(&p).unwrap();
                if argv.contains(&"0700") {
                    fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
                }
                ok(0, "")
            }
            ["/usr/bin/git", "clone", .., checkout] => {
                let ssh = env
                    .iter()
                    .find(|(k, _)| *k == "GIT_SSH_COMMAND")
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_default();
                let words: Vec<&str> = ssh.split(' ').collect();
                let at = words.iter().position(|w| *w == "-i").unwrap();
                let key = words[at + 1];
                let p = under(&self.base, key);
                let text = fs::read_to_string(&p).unwrap_or_default();
                let mode = fs::metadata(&p).map(|m| m.mode() & 0o7777).unwrap_or(0);
                self.keys.borrow_mut().push((key.to_string(), text, mode));
                let known = words
                    .iter()
                    .find_map(|w| w.strip_prefix("UserKnownHostsFile="))
                    .unwrap();
                self.known
                    .borrow_mut()
                    .push(fs::read_to_string(under(&self.base, known)).unwrap_or_default());
                if self.clone_code != 0 {
                    return ok(
                        self.clone_code,
                        "fatal: Could not read from remote repository.",
                    );
                }
                fs::create_dir_all(under(&self.base, checkout).join(".git")).unwrap();
                ok(0, "")
            }
            ["/usr/bin/git", "-C", ..] | ["/usr/bin/setfacl", ..] => ok(0, ""),
            _ => Err(format!("FakeAs: nothing scripted for {argv:?}")),
        }
    }
}

/// Root's runner: every `setfacl` succeeds, and every call is recorded.
#[derive(Default)]
struct FakeRoot {
    calls: RefCell<Vec<String>>,
}

impl Runner for FakeRoot {
    fn run(&self, argv: &[&str]) -> Result<Ran, String> {
        self.calls.borrow_mut().push(argv.join(" "));
        if argv.first() == Some(&"/usr/bin/setfacl") {
            Ok(Ran {
                code: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        } else {
            Err(format!("FakeRoot: nothing scripted for {argv:?}"))
        }
    }
}

struct Fx {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    cfg: BuildConfig,
}

/// The fixture as fctest2 has it (`one`): one repository, no content repository; else the
/// fixture's four repositories. The build user's home and `Projects` exist under `base`, and so
/// does each deploy key's credential.
fn fx(one: bool) -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("root");
    let mut text = common::FIXTURE.to_string();
    let name = if one {
        let a = text.find("[content_repositories]").unwrap();
        let b = text.find("[notify]").unwrap();
        text.replace_range(a..b, "[content_repositories]\n\n");
        text = text
            .replace("Consultologist/Consultologist-Blazor", FCTEST2)
            .replace("deploy_key = \"blazor\"", "deploy_key = \"fctest2\"");
        "fctest2"
    } else {
        "m39"
    };
    let dir = tmp.path().join("etc");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    let cfg = factoryctl::config::load_build(&dir, name).unwrap();
    fs::create_dir_all(under(&base, "/home/builder/Projects")).unwrap();
    let ssh = under(&base, &format!("/etc/factoryctl/credentials/{name}/ssh"));
    fs::create_dir_all(&ssh).unwrap();
    for (_, alias) in &cfg.home.deploy_keys {
        fs::write(ssh.join(alias), format!("PRIVATE KEY OF {alias}\n")).unwrap();
    }
    Fx {
        _tmp: tmp,
        base,
        cfg,
    }
}

struct Outcome {
    result: Result<(), String>,
    out: String,
    meta_calls: usize,
}

fn run_with(
    f: &Fx,
    users: &FakeUsers,
    meta: Result<&str, &str>,
    answer: Option<&str>,
    as_user: &FakeAs,
    root: &FakeRoot,
) -> Outcome {
    run_as_owner(f, me().0, users, meta, answer, as_user, root)
}

/// [`run_with`], with root's uid (`Target::owner`) given.
fn run_as_owner(
    f: &Fx,
    owner: u32,
    users: &FakeUsers,
    meta: Result<&str, &str>,
    answer: Option<&str>,
    as_user: &FakeAs,
    root: &FakeRoot,
) -> Outcome {
    let t = Target {
        base: &f.base,
        owner,
    };
    let count = RefCell::new(0usize);
    let meta_fn = || {
        *count.borrow_mut() += 1;
        meta.map(str::to_string).map_err(str::to_string)
    };
    let mut out = Vec::new();
    let result = match answer {
        Some(a) => {
            let mut cur = Cursor::new(a.as_bytes().to_vec());
            init_checkouts(
                &t,
                &f.cfg,
                users,
                &meta_fn,
                as_user,
                root,
                &mut Confirm::Ask(&mut cur),
                &mut out,
            )
        }
        None => init_checkouts(
            &t,
            &f.cfg,
            users,
            &meta_fn,
            as_user,
            root,
            &mut Confirm::NoTerminal,
            &mut out,
        ),
    };
    Outcome {
        result,
        out: String::from_utf8(out).unwrap(),
        meta_calls: *count.borrow(),
    }
}

fn run_yes(f: &Fx, as_user: &FakeAs, root: &FakeRoot) -> Outcome {
    run_with(f, &users(), Ok(META), Some("y\n"), as_user, root)
}

/// What the build user's `.ssh` holds, by name.
fn ssh_entries(f: &Fx) -> Vec<String> {
    match fs::read_dir(under(&f.base, "/home/builder/.ssh")) {
        Ok(rd) => {
            let mut v: Vec<String> = rd
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        }
        Err(_) => Vec::new(),
    }
}

/// A checkout under `base` as `git clone` and `remote set-url` leave it.
fn make_checkout(base: &Path, path: &str, url: &str, branch: &str) {
    let git = under(base, path).join(".git");
    fs::create_dir_all(&git).unwrap();
    fs::write(
        git.join("config"),
        format!(
            "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n"
        ),
    )
    .unwrap();
    fs::write(git.join("HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
}

#[test]
fn refused_without_root() {
    if nix::unistd::getuid().is_root() {
        return;
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_factoryctl"))
        .args(["init", "checkouts", "fctest2"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("run it with sudo"), "{err}");
    assert!(err.contains("the checkouts"), "{err}");
}

#[test]
fn refused_on_clash() {
    let f = fx(true);
    let mut u = users();
    u.users[0].home = PathBuf::from("/home/elsewhere");
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_with(&f, &u, Ok(META), Some("y\n"), &a, &root);
    let e = o.result.unwrap_err();
    assert!(e.contains("accounts.build.home"), "{e}");
    assert!(e.contains("nothing was done"), "{e}");
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
    assert_eq!(o.meta_calls, 0);
    // A missing account is refused the same way.
    let mut u = users();
    u.users.remove(0);
    let o = run_with(&f, &u, Ok(META), Some("y\n"), &a, &root);
    let e = o.result.unwrap_err();
    assert!(e.contains("init accounts fctest2"), "{e}");
    assert!(e.contains("nothing was done"), "{e}");
    assert!(a.calls().is_empty());
}

#[test]
fn refused_without_terminal() {
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_with(&f, &users(), Ok(META), None, &a, &root);
    let e = o.result.unwrap_err();
    assert!(e.contains("run it at a terminal"), "{e}");
    assert!(e.contains("nothing was done"), "{e}");
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
    assert_eq!(o.meta_calls, 0);
    assert!(ssh_entries(&f).is_empty());
}

#[test]
fn plan_lists_clones_mkdirs_acls() {
    let f = fx(true);
    let found = vec![
        (PathBuf::from(CHECKOUT), Existing::Missing),
        (PathBuf::from(WORKTREES), Existing::Missing),
    ];
    let t = Target {
        base: &f.base,
        owner: me().0,
    };
    let list = acls(&t, &f.cfg, me().0, &found).unwrap();
    assert!(list.iter().all(|a| a.by == Setter::BuildUser), "{list:?}");
    let lines = plan(&f.cfg, &found, &[], &list);
    let text = lines.join("\n");
    let clones: Vec<&String> = lines.iter().filter(|l| l.contains("clone ")).collect();
    assert_eq!(clones.len(), 1, "{text}");
    assert!(
        clones[0].contains(&format!("clone {FCTEST2} into {CHECKOUT} as builder")),
        "{text}"
    );
    assert!(clones[0].contains("on the branch main"), "{text}");
    assert!(clones[0].contains("deploy key fctest2"), "{text}");
    assert!(
        clones[0].contains(&format!("git@fctest2:{FCTEST2}.git")),
        "{text}"
    );
    assert!(
        text.contains(&format!("make the folder {WORKTREES} as builder")),
        "{text}"
    );
    for l in [
        "as builder: setfacl -P -m u:driver:x /home/builder",
        "as builder: setfacl -P -m u:driver:x /home/builder/Projects",
        &format!("as builder: setfacl -P -R -m u:driver:rX {CHECKOUT}"),
        &format!("as builder: setfacl -P -R -d -m u:driver:rX {CHECKOUT}"),
        &format!("as builder: setfacl -P -R -m u:driver:rX {WORKTREES}"),
        &format!("as builder: setfacl -P -R -d -m u:driver:rX {WORKTREES}"),
    ] {
        assert!(lines.iter().any(|x| x.trim() == l), "{l}: {text}");
    }
    assert!(text.contains("https://api.github.com/meta"), "{text}");
    assert!(text.contains("never trusted on first use"), "{text}");
    assert!(
        text.contains("as builder: mkdir -p -m 0700 /home/builder/.ssh"),
        "{text}"
    );
    assert!(
        text.contains("/home/builder/.ssh/known_hosts.factoryctl-init"),
        "{text}"
    );
}

#[test]
fn declined_does_nothing() {
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_with(&f, &users(), Ok(META), Some("n\n"), &a, &root);
    let e = o.result.unwrap_err();
    assert!(e.contains("nothing was done"), "{e}");
    assert!(o.out.contains("[y/N]"), "{}", o.out);
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
    assert_eq!(o.meta_calls, 0);
    assert!(ssh_entries(&f).is_empty());
    assert!(!under(&f.base, CHECKOUT).exists());
    assert!(!under(&f.base, WORKTREES).exists());
}

#[test]
fn meta_failure_clones_nothing() {
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    for meta in [
        Err("curl: (6) Could not resolve host"),
        Ok("{\"ssh_keys\":[]}"),
    ] {
        let o = run_with(&f, &users(), meta, Some("y\n"), &a, &root);
        let e = o.result.unwrap_err();
        assert!(e.contains("nothing was"), "{e}");
        assert_eq!(o.meta_calls, 1);
        assert!(a.calls().is_empty(), "{:?}", a.argvs());
        assert!(root.calls.borrow().is_empty());
        assert!(ssh_entries(&f).is_empty());
    }
}

#[test]
fn clone_as_build_user_with_its_key() {
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    o.result.unwrap();
    let calls = a.calls();
    assert_eq!(a.argvs()[0], "/usr/bin/mkdir -p -m 0700 /home/builder/.ssh");
    let clone = calls
        .iter()
        .find(|c| c.argv.get(1).map(String::as_str) == Some("clone"))
        .unwrap();
    assert_eq!(
        clone.argv,
        [
            "/usr/bin/git",
            "clone",
            "--branch",
            "main",
            "git@github.com:Consultologist/fctest2-sandbox.git",
            CHECKOUT
        ]
    );
    assert_eq!(clone.env.len(), 3, "{:?}", clone.env);
    assert_eq!(clone.env[0].0, "GIT_SSH_COMMAND");
    assert_eq!(clone.env[1..], no_git_config());
    let re = regex::Regex::new(
        r"^ssh -F /dev/null -i /home/builder/\.ssh/factoryctl-init-fctest2-[0-9a-f]{16} -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=/home/builder/\.ssh/known_hosts\.factoryctl-init -o ConnectTimeout=30$",
    )
    .unwrap();
    assert!(re.is_match(&clone.env[0].1), "{}", clone.env[0].1);
    // Every call is the build user's, with its groups.
    for c in &calls {
        assert_eq!(c.user, "builder");
        assert_eq!(c.groups, vec![me().1]);
    }
    // The key was the credential's text, 0600, while the clone ran; known_hosts the meta's.
    let keys = a.keys.borrow();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].1, "PRIVATE KEY OF fctest2\n");
    assert_eq!(keys[0].2, 0o600);
    assert_eq!(a.known.borrow()[0], KNOWN);
    let set_url = calls
        .iter()
        .position(|c| c.argv.get(1).map(String::as_str) == Some("-C"))
        .unwrap();
    assert_eq!(
        calls[set_url].argv,
        [
            "/usr/bin/git",
            "-C",
            CHECKOUT,
            "remote",
            "set-url",
            "origin",
            "git@fctest2:Consultologist/fctest2-sandbox.git"
        ]
    );
    assert_eq!(calls[set_url].env, no_git_config());
}

#[test]
fn content_repo_cloned_without_branch() {
    let f = fx(false);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    run_yes(&f, &a, &root).result.unwrap();
    let clones: Vec<Call> = a
        .calls()
        .into_iter()
        .filter(|c| c.argv.get(1).map(String::as_str) == Some("clone"))
        .collect();
    assert_eq!(clones.len(), 4);
    assert_eq!(clones[0].argv[2..4], ["--branch", "main"]);
    for c in &clones[1..] {
        assert!(!c.argv.contains(&"--branch".to_string()), "{:?}", c.argv);
        assert_eq!(c.argv.len(), 4, "{:?}", c.argv);
    }
    assert_eq!(
        clones[1].argv[2],
        "git@github.com:Consultologist/consultologist-agents.git"
    );
    // Each clone had its own key.
    let keys = a.keys.borrow();
    let texts: Vec<&str> = keys.iter().map(|k| k.1.as_str()).collect();
    assert_eq!(
        texts,
        [
            "PRIVATE KEY OF blazor\n",
            "PRIVATE KEY OF agents\n",
            "PRIVATE KEY OF package-format\n",
            "PRIVATE KEY OF provenance\n"
        ]
    );
}

#[test]
fn key_file_removed_on_success() {
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    run_yes(&f, &a, &root).result.unwrap();
    assert_eq!(a.keys.borrow().len(), 1);
    assert!(ssh_entries(&f).is_empty(), "{:?}", ssh_entries(&f));
}

#[test]
fn key_file_removed_on_failure() {
    let f = fx(true);
    let mut a = FakeAs::new(&f.base);
    a.clone_code = 128;
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    let e = o.result.unwrap_err();
    assert!(e.contains(FCTEST2), "{e}");
    assert!(e.contains("128"), "{e}");
    assert!(e.contains("Could not read from remote repository"), "{e}");
    assert_eq!(a.keys.borrow().len(), 1);
    assert!(ssh_entries(&f).is_empty(), "{:?}", ssh_entries(&f));
    assert!(e.contains("partial clone"), "{e}");
    assert!(e.contains(&format!("If {CHECKOUT} exists now")), "{e}");
    // Nothing after the failed clone: no set-url, no folder made, no ACL.
    assert!(!a.argvs().iter().any(|c| c.contains("set-url")));
    assert!(!a.argvs().iter().any(|c| c.ends_with(WORKTREES)));
    assert!(!a.argvs().iter().any(|c| c.contains("setfacl")));
    assert!(root.calls.borrow().is_empty());
}

/// A signal while the clone runs: the step after it is not started, the key and known_hosts
/// copies are removed, the error names the signal, and the mask is as before.
#[test]
fn signal_during_clone_stops_and_removes_the_key() {
    let f = fx(true);
    let mut a = FakeAs::new(&f.base);
    a.signal_at = Some((CHECKOUT, Signal::SIGINT));
    let root = FakeRoot::default();
    let before = SigSet::thread_get_mask().unwrap();
    let e = run_yes(&f, &a, &root).result.unwrap_err();
    assert!(e.contains("stopped by SIGINT"), "{e}");
    assert!(e.contains("origin was not set"), "{e}");
    assert_eq!(a.keys.borrow().len(), 1);
    assert!(ssh_entries(&f).is_empty(), "{:?}", ssh_entries(&f));
    assert!(!a.argvs().iter().any(|c| c.contains("set-url")));
    assert!(!a.argvs().iter().any(|c| c.ends_with(WORKTREES)));
    assert!(!a.argvs().iter().any(|c| c.contains("setfacl")));
    assert!(root.calls.borrow().is_empty());
    assert_eq!(SigSet::thread_get_mask().unwrap(), before);
}

/// A signal while a folder is made (after the clone): no ACL is set, and the error names the
/// signal and what was not run.
#[test]
fn signal_during_mkdir_sets_no_acl() {
    let f = fx(true);
    let mut a = FakeAs::new(&f.base);
    a.signal_at = Some((WORKTREES, Signal::SIGTERM));
    let root = FakeRoot::default();
    let e = run_yes(&f, &a, &root).result.unwrap_err();
    assert!(e.contains("stopped by SIGTERM"), "{e}");
    assert!(e.contains("ACLs from it on were not set"), "{e}");
    assert!(ssh_entries(&f).is_empty(), "{:?}", ssh_entries(&f));
    assert!(a.argvs().iter().any(|c| c.contains("set-url")));
    assert!(!a.argvs().iter().any(|c| c.contains("setfacl")));
    assert!(root.calls.borrow().is_empty());
}

/// A key copy left by an earlier run that did not end (a SIGKILL) is named before the question
/// and kept, and nothing is done.
#[test]
fn leftover_key_named_and_kept() {
    let f = fx(true);
    let ssh = under(&f.base, "/home/builder/.ssh");
    fs::create_dir_all(&ssh).unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let old = "factoryctl-init-fctest2-0123456789abcdef";
    fs::write(ssh.join(old), "OLD KEY\n").unwrap();
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    let e = o.result.unwrap_err();
    assert!(
        e.contains(&format!(
            "/home/builder/.ssh/{old}: left by an earlier init checkouts"
        )),
        "{e}"
    );
    assert!(e.contains("a copy of a deploy key"), "{e}");
    assert!(
        e.contains(&format!("sudo rm /home/builder/.ssh/{old}")),
        "{e}"
    );
    assert!(!o.out.contains("Go ahead?"), "{}", o.out);
    assert_eq!(o.meta_calls, 0);
    assert_eq!(fs::read_to_string(ssh.join(old)).unwrap(), "OLD KEY\n");
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
}

#[test]
fn stale_worktree_named_before_the_clone() {
    // fctest2 on the server (#153): the old checkout moved away, its worktree left in the
    // worktrees folder, its .git naming a git dir the new clone will not have.
    let f = fx(true);
    let wt = under(&f.base, &format!("{WORKTREES}/fctest2-area-01"));
    fs::create_dir_all(&wt).unwrap();
    fs::write(
        wt.join(".git"),
        format!("gitdir: {CHECKOUT}/.git/worktrees/fctest2-area-01\n"),
    )
    .unwrap();
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    o.result.unwrap();
    assert!(
        o.out.contains(&format!(
            "{WORKTREES} holds a worktree the next session would be refused for:"
        )),
        "{}",
        o.out
    );
    assert!(
        o.out.contains(&format!(
            "{WORKTREES}/fctest2-area-01: a worktree whose git dir is not in the checkout (its \
             git dir {CHECKOUT}/.git/worktrees/fctest2-area-01 is not there"
        )),
        "{}",
        o.out
    );
    assert!(
        o.out.contains(&format!(
            "(sudo -u builder mv -T -- {WORKTREES}/fctest2-area-01 <a new path>)"
        )),
        "{}",
        o.out
    );
    // Named only: the worktree is left where it is.
    assert!(wt.join(".git").exists());
    // The command shown is the build user's: a name is the build user's to choose.
    assert!(!o.out.contains("/root"), "{}", o.out);
}

#[test]
fn stale_entry_never_gets_a_root_command() {
    // A session can name an entry `.ssh`, or make a link: the move shown runs as the build
    // user and names no destination, and a link is only removed.
    let f = fx(true);
    let wt = under(&f.base, &format!("{WORKTREES}/.ssh"));
    fs::create_dir_all(&wt).unwrap();
    fs::write(wt.join(".git"), "gitdir: /elsewhere\n").unwrap();
    std::os::unix::fs::symlink(
        "/etc",
        under(&f.base, &format!("{WORKTREES}/.bash_profile")),
    )
    .unwrap();
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    o.result.unwrap();
    assert!(
        o.out.contains(&format!(
            "(sudo -u builder mv -T -- {WORKTREES}/.ssh <a new path>)"
        )),
        "{}",
        o.out
    );
    assert!(
        o.out.contains(&format!(
            "(sudo -u builder rm -- {WORKTREES}/.bash_profile)"
        )),
        "{}",
        o.out
    );
    assert!(!o.out.contains("sudo mv"), "{}", o.out);
    assert!(!o.out.contains("/root"), "{}", o.out);
}

#[test]
fn worktree_of_the_checkout_not_named() {
    let f = fx(true);
    make_checkout(
        &f.base,
        CHECKOUT,
        &format!("git@fctest2:{FCTEST2}.git"),
        "main",
    );
    fs::create_dir_all(under(
        &f.base,
        &format!("{CHECKOUT}/.git/worktrees/fctest2-area-02"),
    ))
    .unwrap();
    let wt = under(&f.base, &format!("{WORKTREES}/fctest2-area-02"));
    fs::create_dir_all(&wt).unwrap();
    fs::write(
        wt.join(".git"),
        format!("gitdir: {CHECKOUT}/.git/worktrees/fctest2-area-02\n"),
    )
    .unwrap();
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    o.result.unwrap();
    assert!(
        o.out
            .contains(&format!("{WORKTREES}: already there; it is left as it is")),
        "{}",
        o.out
    );
    assert!(!o.out.contains("would be refused"), "{}", o.out);
}

#[test]
fn existing_matching_checkout_skipped() {
    let f = fx(true);
    make_checkout(
        &f.base,
        CHECKOUT,
        &format!("git@fctest2:{FCTEST2}.git"),
        "main",
    );
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    o.result.unwrap();
    assert!(
        o.out
            .contains(&format!("{CHECKOUT}: already cloned, matches")),
        "{}",
        o.out
    );
    assert!(
        !a.argvs().iter().any(|c| c.contains("git")),
        "{:?}",
        a.argvs()
    );
    // No clone, so neither the meta nor a key is needed.
    assert_eq!(o.meta_calls, 0);
    // The checkout is the build user's, so the build user sets its ACLs; it is already there,
    // so they keep each mask (-n, #156): a run again changes no mode of its .git.
    assert!(root.calls.borrow().is_empty());
    let calls = a.argvs();
    assert!(
        calls.contains(&format!(
            "/usr/bin/setfacl -P -n -R -m u:driver:rX {CHECKOUT}"
        )),
        "{calls:?}"
    );
    assert!(
        calls.contains(&format!(
            "/usr/bin/setfacl -P -n -R -d -m u:driver:rX {CHECKOUT}"
        )),
        "{calls:?}"
    );
}

/// A checkout this run clones, and the search-only folders above, keep the recalculated mask: a
/// `0700` home or a clone under a `077` umask still gives the driver its access (#156's review).
#[test]
fn fresh_clone_keeps_the_recalculated_mask() {
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    run_yes(&f, &a, &root).result.unwrap();
    let set: Vec<String> = a
        .argvs()
        .into_iter()
        .filter(|c| c.starts_with("/usr/bin/setfacl"))
        .collect();
    assert_eq!(set.len(), 6, "{set:?}");
    assert!(set.iter().all(|c| !c.contains(" -n ")), "{set:?}");
}

#[test]
fn existing_checkout_https_remote_differs() {
    let f = fx(true);
    let https = format!("https://github.com/{FCTEST2}.git");
    make_checkout(&f.base, CHECKOUT, &https, "main");
    assert!(matches!(
        existing(
            &f.base,
            Path::new(CHECKOUT),
            "fctest2",
            FCTEST2,
            Some("main")
        ),
        Existing::Differs(_)
    ));
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    let e = o.result.unwrap_err();
    assert!(e.contains("remote"), "{e}");
    assert!(e.contains(&https), "{e}");
    assert!(e.contains(&format!("git@fctest2:{FCTEST2}.git")), "{e}");
    assert!(e.contains("nothing was done"), "{e}");
    assert!(!o.out.contains("[y/N]"), "{}", o.out);
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
    assert_eq!(o.meta_calls, 0);
}

#[test]
fn existing_checkout_other_branch_differs() {
    let f = fx(true);
    make_checkout(
        &f.base,
        CHECKOUT,
        &format!("git@fctest2:{FCTEST2}.git"),
        "fctest2-build",
    );
    let Existing::Differs(why) = existing(
        &f.base,
        Path::new(CHECKOUT),
        "fctest2",
        FCTEST2,
        Some("main"),
    ) else {
        panic!("not differs")
    };
    assert!(why.starts_with("checkout branch"), "{why}");
    assert!(why.contains("fctest2-build"), "{why}");
    // A content repository's branch is not checked.
    assert!(matches!(
        existing(&f.base, Path::new(CHECKOUT), "fctest2", FCTEST2, None),
        Existing::Matches
    ));
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let e = run_yes(&f, &a, &root).result.unwrap_err();
    assert!(e.contains("checkout branch"), "{e}");
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
}

#[test]
fn existing_git_is_link_differs() {
    let f = fx(true);
    // A matching repository elsewhere, and the checkout's .git a link to it.
    make_checkout(
        &f.base,
        "/home/builder/elsewhere",
        &format!("git@fctest2:{FCTEST2}.git"),
        "main",
    );
    fs::create_dir_all(under(&f.base, CHECKOUT)).unwrap();
    std::os::unix::fs::symlink(
        under(&f.base, "/home/builder/elsewhere/.git"),
        under(&f.base, CHECKOUT).join(".git"),
    )
    .unwrap();
    let Existing::Differs(why) = existing(
        &f.base,
        Path::new(CHECKOUT),
        "fctest2",
        FCTEST2,
        Some("main"),
    ) else {
        panic!("not differs")
    };
    assert!(why.contains("link"), "{why}");
    // The checkout itself a link is refused too.
    fs::remove_dir_all(under(&f.base, CHECKOUT)).unwrap();
    std::os::unix::fs::symlink(
        under(&f.base, "/home/builder/elsewhere"),
        under(&f.base, CHECKOUT),
    )
    .unwrap();
    let Existing::Differs(why) = existing(
        &f.base,
        Path::new(CHECKOUT),
        "fctest2",
        FCTEST2,
        Some("main"),
    ) else {
        panic!("not differs")
    };
    assert!(why.starts_with("checkout paths"), "{why}");
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    assert!(run_yes(&f, &a, &root).result.is_err());
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
}

#[test]
fn checkout_without_key_made_by_mkdir() {
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    run_yes(&f, &a, &root).result.unwrap();
    let argvs = a.argvs();
    assert!(
        argvs.contains(&format!("/usr/bin/mkdir -p {WORKTREES}")),
        "{argvs:?}"
    );
    // Made after the clone, and only once.
    let mkdir = |c: &&String| c.starts_with("/usr/bin/mkdir") && c.ends_with(WORKTREES);
    let mk = argvs.iter().position(|c| mkdir(&c)).unwrap();
    let clone = argvs.iter().position(|c| c.contains(" clone ")).unwrap();
    assert!(clone < mk);
    assert_eq!(argvs.iter().filter(mkdir).count(), 1);
}

/// What 0.4.0's `setup fctest2` printed in step 9 for the ACLs, kept before `acl_folders`
/// moved: the same folders and `setfacl` arguments, with `-P` added on purpose and the absolute
/// path the runner needs. Only who runs them changed (R9): every folder is the build user's, so
/// the build user sets each one and root none.
#[test]
fn acls_as_0_4_0_setup_printed() {
    const PRINTED_0_4_0: [&str; 6] = [
        "sudo setfacl -m u:driver:x /home/builder",
        "sudo setfacl -m u:driver:x /home/builder/Projects",
        "sudo setfacl -R -m u:driver:rX /home/builder/Projects/Consultologist-Blazor",
        "sudo setfacl -R -d -m u:driver:rX /home/builder/Projects/Consultologist-Blazor",
        "sudo setfacl -R -m u:driver:rX /home/builder/Projects/worktrees",
        "sudo setfacl -R -d -m u:driver:rX /home/builder/Projects/worktrees",
    ];
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    run_yes(&f, &a, &root).result.unwrap();
    let want: Vec<String> = PRINTED_0_4_0
        .iter()
        .map(|l| l.replacen("sudo setfacl ", "/usr/bin/setfacl -P ", 1))
        .collect();
    let set: Vec<Call> = a
        .calls()
        .into_iter()
        .filter(|c| c.argv[0] == "/usr/bin/setfacl")
        .collect();
    assert_eq!(
        set.iter().map(|c| c.argv.join(" ")).collect::<Vec<_>>(),
        want
    );
    assert!(set.iter().all(|c| c.user == "builder" && c.env.is_empty()));
    assert!(root.calls.borrow().is_empty());
    assert_eq!(
        acl_folders(
            Path::new("/home/builder"),
            &[PathBuf::from(CHECKOUT), PathBuf::from(WORKTREES)]
        ),
        [
            PathBuf::from("/home/builder"),
            PathBuf::from("/home/builder/Projects")
        ]
    );
}

#[test]
fn acl_folders_outside_home_walk_from_root() {
    assert_eq!(
        acl_folders(
            Path::new("/home/builder"),
            &[
                PathBuf::from("/srv/build/x"),
                PathBuf::from("/home/builder/a/b/c")
            ]
        ),
        [
            "/home/builder",
            "/srv",
            "/srv/build",
            "/home/builder/a",
            "/home/builder/a/b"
        ]
        .map(PathBuf::from)
    );
}

#[test]
fn acl_refuses_a_link() {
    let f = fx(true);
    // The worktrees folder is a link: the plan's ACL would follow it, so nothing is done.
    fs::create_dir_all(under(&f.base, "/home/builder/other")).unwrap();
    std::os::unix::fs::symlink(
        under(&f.base, "/home/builder/other"),
        under(&f.base, WORKTREES),
    )
    .unwrap();
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let e = run_yes(&f, &a, &root).result.unwrap_err();
    assert!(e.contains("checkout paths"), "{e}");
    assert!(e.contains("link"), "{e}");
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
}

#[test]
fn ssh_folder_link_refused() {
    let f = fx(true);
    let elsewhere = under(&f.base, "/home/builder/not-ssh");
    fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, under(&f.base, "/home/builder/.ssh")).unwrap();
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let e = run_yes(&f, &a, &root).result.unwrap_err();
    assert!(e.contains("/home/builder/.ssh"), "{e}");
    assert!(e.contains("link"), "{e}");
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    assert!(!a.argvs().iter().any(|c| c.contains("git")));
    assert!(root.calls.borrow().is_empty());
}

#[test]
fn leftover_known_hosts_refused_and_kept() {
    let f = fx(true);
    let ssh = under(&f.base, "/home/builder/.ssh");
    fs::create_dir_all(&ssh).unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(ssh.join("known_hosts.factoryctl-init"), "old\n").unwrap();
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let e = run_yes(&f, &a, &root).result.unwrap_err();
    assert!(e.contains("known_hosts.factoryctl-init"), "{e}");
    // Named by the look, before the question.
    assert!(e.contains("left by an earlier init checkouts"), "{e}");
    // Not ours, so not removed.
    assert_eq!(
        fs::read_to_string(ssh.join("known_hosts.factoryctl-init")).unwrap(),
        "old\n"
    );
    assert!(!a.argvs().iter().any(|c| c.contains("git")));
}

#[test]
fn missing_deploy_key_does_nothing() {
    let f = fx(true);
    fs::remove_file(under(
        &f.base,
        "/etc/factoryctl/credentials/fctest2/ssh/fctest2",
    ))
    .unwrap();
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let e = run_yes(&f, &a, &root).result.unwrap_err();
    assert!(
        e.contains("/etc/factoryctl/credentials/fctest2/ssh/fctest2"),
        "{e}"
    );
    assert!(e.contains("nothing was done"), "{e}");
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
}

#[test]
fn ends_with_doctor() {
    let f = fx(true);
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_yes(&f, &a, &root);
    o.result.unwrap();
    assert!(
        o.out.ends_with("Next: sudo factoryctl doctor fctest2\n"),
        "{}",
        o.out
    );
}

#[test]
fn child_env_is_the_build_users_only() {
    let u = &users().users[0];
    assert_eq!(
        child_env(u, &[("GIT_SSH_COMMAND", "ssh -i k")]),
        [
            ("HOME".to_string(), "/home/builder".to_string()),
            ("USER".to_string(), "builder".to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("GIT_SSH_COMMAND".to_string(), "ssh -i k".to_string()),
        ]
    );
}

fn no_git_config() -> Vec<(String, String)> {
    vec![
        ("GIT_CONFIG_GLOBAL".to_string(), "/dev/null".to_string()),
        ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
    ]
}

/// R9: a folder above the checkout that is neither the build user's nor (with its whole path)
/// root's is refused, named, before any change. Here root is uid 0 and the build user another
/// uid, so the test's own folders belong to a third user.
#[test]
fn folder_of_a_third_user_refused() {
    let f = fx(true);
    let mut u = users();
    u.users[0].uid = 4343;
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let o = run_as_owner(&f, 0, &u, Ok(META), Some("y\n"), &a, &root);
    let e = o.result.unwrap_err();
    assert!(e.contains("/home/builder/Projects belongs to uid"), "{e}");
    assert!(e.contains("/home/builder belongs to uid"), "{e}");
    assert!(e.contains("nothing was done"), "{e}");
    assert!(!o.out.contains("[y/N]"), "{}", o.out);
    assert!(a.calls().is_empty() && root.calls.borrow().is_empty());
    assert_eq!(o.meta_calls, 0);
    assert!(ssh_entries(&f).is_empty());
}

/// Who sets each ACL: the build user on its own folders; root only on a folder (not a checkout)
/// whose whole path is root's and not writable by others; anyone else refused.
#[test]
fn setter_by_owner() {
    let f = fx(true);
    let dir = Path::new("/home/builder/Projects");
    let mine = me().0;
    let t = |owner| Target {
        base: &f.base,
        owner,
    };
    // Whatever this machine's umask made them.
    for d in ["/home", "/home/builder", "/home/builder/Projects"] {
        fs::set_permissions(under(&f.base, d), fs::Permissions::from_mode(0o755)).unwrap();
    }
    // The build user's.
    assert_eq!(
        setter(&t(0), mine, dir, false).unwrap(),
        Some(Setter::BuildUser)
    );
    // Root's whole path (root here being this test's uid), the build user another.
    assert_eq!(
        setter(&t(mine), 4343, dir, false).unwrap(),
        Some(Setter::Root)
    );
    // A checkout is never root's to set.
    assert!(setter(&t(mine), 4343, dir, true).is_err());
    // A folder above writable by others is refused.
    let home = under(&f.base, "/home/builder");
    fs::set_permissions(&home, fs::Permissions::from_mode(0o777)).unwrap();
    let e = setter(&t(mine), 4343, dir, false).unwrap_err();
    assert!(e.contains("writable by others"), "{e}");
    fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
    // Not there yet: the build user makes it.
    assert_eq!(
        setter(
            &t(mine),
            4343,
            Path::new("/home/builder/Projects/new"),
            true
        )
        .unwrap(),
        None
    );
    // A link is refused whoever owns it.
    std::os::unix::fs::symlink(&home, under(&f.base, "/home/builder/Projects/l")).unwrap();
    let e = setter(&t(mine), mine, Path::new("/home/builder/Projects/l"), false).unwrap_err();
    assert!(e.contains("link"), "{e}");
}

/// Values read from a checkout reach the terminal escaped.
#[test]
fn differs_text_is_escaped() {
    let f = fx(true);
    make_checkout(
        &f.base,
        CHECKOUT,
        &format!("git@fctest2:{FCTEST2}.git"),
        "evil\x1b[2Jbranch",
    );
    let Existing::Differs(why) = existing(
        &f.base,
        Path::new(CHECKOUT),
        "fctest2",
        FCTEST2,
        Some("main"),
    ) else {
        panic!("not differs")
    };
    assert!(!why.contains('\x1b'), "{why:?}");
    assert!(why.contains("evil\\x1b[2Jbranch"), "{why}");
    let a = FakeAs::new(&f.base);
    let root = FakeRoot::default();
    let e = run_yes(&f, &a, &root).result.unwrap_err();
    assert!(!e.contains('\x1b'), "{e:?}");
}

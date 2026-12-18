//! The driver half's local rows (`doctor::local::driver_rows`) under a temporary root.

mod common;

use common::{FakeUsers, ScriptedRunner, healthy_users};
use factoryctl::commands::{ColorChoice, Style};
use factoryctl::config::BuildConfig;
use factoryctl::doctor::local::driver_rows;
use factoryctl::doctor::report::Report;
use factoryctl::doctor::sys::Sys;
use factoryctl::state::StatePaths;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

/// The checkouts the fixture names, with the repository each must be a remote of.
const CHECKOUTS: [(&str, &str, &str); 4] = [
    (
        "/home/builder/Projects/Consultologist-Blazor",
        "blazor",
        "Consultologist/Consultologist-Blazor",
    ),
    (
        "/home/builder/Projects/consultologist-package-format",
        "package-format",
        "Consultologist/consultologist-package-format",
    ),
    (
        "/home/builder/Projects/consultologist-agents",
        "agents",
        "Consultologist/consultologist-agents",
    ),
    (
        "/home/builder/Projects/consultologist-provenance",
        "provenance",
        "Consultologist/consultologist-provenance",
    ),
];

/// A checkout's `.git/config` with `url` as its origin.
fn git_config(url: &str) -> String {
    format!(
        "[core]\n\trepositoryformatversion = 0\n[remote \"origin\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n"
    )
}

fn config_path(checkout: &str) -> String {
    format!("{checkout}/.git/config")
}

struct World {
    _cfg_dir: tempfile::TempDir,
    root: tempfile::TempDir,
    cfg: BuildConfig,
    paths: StatePaths,
    users: FakeUsers,
    xdg: Option<String>,
    runner: ScriptedRunner,
}

impl World {
    /// A healthy server under a temporary root: linger, runtime folder, /proc/1, the
    /// state folders.
    fn new() -> World {
        let cfg_dir = tempfile::tempdir().unwrap();
        let cfg = common::fixture_build_declared(cfg_dir.path());
        let paths = StatePaths::for_build(&cfg);
        let w = World {
            _cfg_dir: cfg_dir,
            root: tempfile::tempdir().unwrap(),
            cfg,
            paths,
            users: healthy_users(),
            xdg: None,
            runner: ScriptedRunner::new(),
        };
        w.file("/var/lib/systemd/linger/driver", "");
        fs::set_permissions(w.root.path(), fs::Permissions::from_mode(0o755)).unwrap();
        for (checkout, alias, repo) in CHECKOUTS {
            w.file(
                &config_path(checkout),
                &git_config(&format!("git@{alias}:{repo}.git")),
            );
        }
        w.file(
            &format!("{}/.git/HEAD", w.cfg.checkout.display()),
            &format!("ref: refs/heads/{}\n", w.cfg.base_branch),
        );
        w.dir("/run/user/1001", 0o700);
        w.file("/proc/1/status", "Name: init\n");
        w.dir(&w.paths.dir.to_string_lossy(), 0o700);
        w.dir(&w.paths.logs().to_string_lossy(), 0o700);
        w
    }
    fn at(&self, p: &str) -> PathBuf {
        self.root.path().join(p.trim_start_matches('/'))
    }
    fn dir(&self, p: &str, mode: u32) {
        // Folders made on the way are 0755 whatever the umask; the last gets `mode`.
        let mut cur = self.root.path().to_path_buf();
        for part in p.trim_start_matches('/').split('/') {
            cur.push(part);
            if !cur.exists() {
                fs::create_dir(&cur).unwrap();
                fs::set_permissions(&cur, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        fs::set_permissions(self.at(p), fs::Permissions::from_mode(mode)).unwrap();
    }
    fn file(&self, p: &str, body: &str) {
        fs::create_dir_all(self.at(p).parent().unwrap()).unwrap();
        fs::write(self.at(p), body).unwrap();
    }
    /// A root-owned stand-in for a program the rows check before they run it.
    fn tool(&self, p: &str) {
        self.dir(Path::new(p).parent().unwrap().to_str().unwrap(), 0o755);
        self.file(p, "\x7fELF");
        fs::set_permissions(self.at(p), fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn rows(&self) -> (String, bool) {
        self.rows_owned_by(nix::unistd::getuid().as_raw())
    }
    fn rows_owned_by(&self, owner: u32) -> (String, bool) {
        let xdg = self.xdg.clone();
        let env = move |k: &str| {
            if k == "XDG_STATE_HOME" {
                xdg.clone()
            } else {
                None
            }
        };
        let sys = Sys {
            root: self.root.path(),
            owner,
            users: &self.users,
            runner: &self.runner,
            env: &env,
            now: time::OffsetDateTime::now_utc(),
            uid: 1001,
        };
        let mut buf = Vec::new();
        let failed = {
            let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
            driver_rows(&sys, &self.cfg, &self.paths, &mut r);
            r.failed()
        };
        (String::from_utf8(buf).unwrap(), failed)
    }
}

fn line_of<'a>(out: &'a str, mark: &str, name: &str) -> Option<&'a str> {
    out.lines()
        .find(|l| l.starts_with(&format!("{mark} {name}")))
}

fn assert_fail(out: &str, name: &str, needles: &[&str]) {
    let prefix = format!("✗ {name}");
    let any = out
        .lines()
        .filter(|l| l.starts_with(&prefix))
        .any(|l| needles.iter().all(|n| l.contains(n)));
    assert!(any, "no ✗ {name} line with {needles:?} in:\n{out}");
}

#[test]
fn healthy_world_passes_every_row() {
    let (out, failed) = World::new().rows();
    assert!(!failed, "{out}");
    for name in [
        "users",
        "groups",
        "lingering",
        "runtime folder",
        "process list",
        "state",
        "XDG_STATE_HOME",
        "checkout paths",
        "area ids",
        "system folders",
        "reboot",
        "automatic reboot",
        "remote",
        "checkout branch",
    ] {
        assert!(line_of(&out, "✓", name).is_some(), "no ✓ {name} in:\n{out}");
    }
    // The disk row reads the real file system the test's folders are on, so a full disk on the
    // machine running the tests warns (`!`) in an otherwise healthy world: either mark is right.
    assert!(
        line_of(&out, "✓", "disk").is_some() || line_of(&out, "!", "disk").is_some(),
        "no disk line in:\n{out}"
    );
}

#[test]
fn users_same_account_fails() {
    let mut w = World::new();
    w.users.users[1].uid = 1001;
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "users", &["same account"]);
}

#[test]
fn users_root_fails() {
    let mut w = World::new();
    w.users.users[1].uid = 0;
    let (out, _) = w.rows();
    assert_fail(&out, "users", &["builder", "uid 0"]);
}

#[test]
fn users_missing_fails() {
    let mut w = World::new();
    w.users.users.remove(0);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "users", &["driver", "does not exist"]);
}

#[test]
fn users_row_fails_on_another_home() {
    let mut w = World::new();
    w.users.users[1].home = PathBuf::from("/srv/builder");
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "users",
        &[
            "accounts.build.home is not the home",
            "which is /srv/builder",
        ],
    );
}

#[test]
fn groups_shared_primary_fails() {
    let mut w = World::new();
    w.users.groups[0].2.push("builder".into());
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "groups", &["sudo gpasswd -d builder driver"]);
}

#[test]
fn groups_driver_not_member_fails() {
    let mut w = World::new();
    w.users.groups[2].2.clear();
    let (out, _) = w.rows();
    assert_fail(&out, "groups", &["driver is not in factoryctl-drivers"]);
}

#[test]
fn groups_no_group_fails() {
    let mut w = World::new();
    w.users.groups.remove(2);
    let (out, _) = w.rows();
    assert_fail(&out, "groups", &["factoryctl-drivers does not exist"]);
}

#[test]
fn groups_builder_member_fails() {
    let mut w = World::new();
    w.users.groups[2].2.push("builder".into());
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "groups",
        &["builder is in factoryctl-drivers", "gpasswd -d builder"],
    );
}

#[test]
fn lingering_builder_fails() {
    let w = World::new();
    w.file("/var/lib/systemd/linger/builder", "");
    let (out, _) = w.rows();
    assert_fail(&out, "lingering", &["disable-linger builder"]);
}

#[test]
fn lingering_driver_missing_fails() {
    let w = World::new();
    fs::remove_file(w.at("/var/lib/systemd/linger/driver")).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "lingering", &["enable-linger driver"]);
}

#[test]
fn lingering_pass() {
    let (out, _) = World::new().rows();
    assert!(line_of(&out, "✓", "lingering").is_some());
}

#[test]
fn runtime_folder_missing_fails() {
    let w = World::new();
    fs::remove_dir(w.at("/run/user/1001")).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "runtime folder", &["/run/user/1001", "linger"]);
}

#[test]
fn process_list_hidden_fails() {
    let w = World::new();
    fs::remove_file(w.at("/proc/1/status")).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "process list", &["hidepid"]);
}

#[test]
fn state_file_0644_fails() {
    let w = World::new();
    let f = w.paths.logs().join("a.log");
    w.file(&f.to_string_lossy(), "x");
    fs::set_permissions(
        w.at(&f.to_string_lossy()),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "state", &["a.log", "chmod 600"]);
}

#[test]
fn state_folder_mode_fails() {
    let w = World::new();
    w.dir(&w.paths.home_next().to_string_lossy(), 0o755);
    let (out, _) = w.rows();
    assert_fail(&out, "state", &["home-next", "chmod 700"]);
}

#[test]
fn state_home_next_contents_are_not_scanned() {
    let w = World::new();
    w.dir(&w.paths.home_next().to_string_lossy(), 0o700);
    let f = w.paths.home_next().join("template");
    w.file(&f.to_string_lossy(), "x");
    fs::set_permissions(
        w.at(&f.to_string_lossy()),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let (out, _) = w.rows();
    assert!(line_of(&out, "✓", "state").is_some(), "{out}");
}

#[test]
fn state_link_fails() {
    let w = World::new();
    let l = w.paths.dir.join("stop");
    fs::create_dir_all(w.at(&w.paths.dir.to_string_lossy())).unwrap();
    symlink("/etc/shadow", w.at(&l.to_string_lossy())).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "state", &["stop", "is a link"]);
    assert!(
        !out.contains("/etc/shadow"),
        "the target is printed:\n{out}"
    );
}

#[test]
fn state_socket_fails() {
    let w = World::new();
    let p = w.at(&w.paths.dir.join("s.sock").to_string_lossy());
    let _l = std::os::unix::net::UnixListener::bind(&p).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "state", &["s.sock", "a socket"]);
}

#[test]
fn state_missing_passes() {
    let w = World::new();
    fs::remove_dir_all(w.at(&w.paths.dir.to_string_lossy())).unwrap();
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    assert!(line_of(&out, "✓", "state").is_some());
}

#[test]
fn xdg_outside_warns() {
    let mut w = World::new();
    w.xdg = Some("/elsewhere".into());
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    assert!(line_of(&out, "!", "XDG_STATE_HOME").is_some(), "{out}");
}

#[test]
fn xdg_containing_state_passes() {
    let mut w = World::new();
    w.xdg = Some(w.cfg.state.parent().unwrap().to_string_lossy().into_owned());
    let (out, _) = w.rows();
    assert!(line_of(&out, "✓", "XDG_STATE_HOME").is_some(), "{out}");
}

#[test]
fn checkout_through_link_fails() {
    let w = World::new();
    let checkout = w.cfg.checkout.clone();
    let above = checkout.parent().unwrap().to_path_buf();
    fs::create_dir_all(w.at(&above.parent().unwrap().to_string_lossy())).unwrap();
    fs::create_dir_all(w.at("/elsewhere")).unwrap();
    fs::remove_dir_all(w.at(&above.to_string_lossy())).unwrap();
    symlink("/elsewhere", w.at(&above.to_string_lossy())).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "checkout paths",
        &[&above.to_string_lossy(), "is a link"],
    );
}

#[test]
fn area_id_lock_fails() {
    for bad in ["x.lock", "a..b", "HEAD"] {
        let mut w = World::new();
        w.cfg.areas.ids.push(bad.into());
        let (out, failed) = w.rows();
        assert!(failed);
        assert_fail(&out, "area ids", &[bad]);
    }
}

#[test]
fn system_folder_writable_fails() {
    let w = World::new();
    w.dir("/opt/tool", 0o777);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "system folders", &["/opt/tool", "chmod go-w"]);
}

#[test]
fn system_folder_wrong_owner_fails() {
    let w = World::new();
    w.dir("/usr/bin", 0o755);
    let (mut out, _) = (String::new(), 0);
    // The test's uid is the owner; a second Sys with another owner sees every folder as foreign.
    let env = |_: &str| None;
    let sys = Sys {
        root: w.root.path(),
        owner: nix::unistd::getuid().as_raw() + 1,
        users: &w.users,
        runner: &w.runner,
        env: &env,
        now: time::OffsetDateTime::now_utc(),
        uid: 1001,
    };
    let mut buf = Vec::new();
    {
        let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
        driver_rows(&sys, &w.cfg, &w.paths, &mut r);
    }
    out.push_str(&String::from_utf8(buf).unwrap());
    assert_fail(&out, "system folders", &["/usr/bin", "chown root:root"]);
}

#[test]
fn system_folder_link_within_usr_passes() {
    let w = World::new();
    w.dir("/usr/bin", 0o755);
    symlink("bin", w.at("/usr/sbin")).unwrap();
    symlink("../bin", w.at("/usr/local/sbin")).ok();
    let (out, _) = w.rows();
    assert!(line_of(&out, "✓", "system folders").is_some(), "{out}");
}

#[test]
fn system_folder_link_outside_usr_fails() {
    let w = World::new();
    w.dir("/usr", 0o755);
    w.dir("/elsewhere", 0o755);
    symlink("/elsewhere", w.at("/usr/lib")).unwrap();
    symlink("../../elsewhere", w.at("/usr/sbin")).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "system folders", &["/usr/lib"]);
    assert!(out.contains("/usr/sbin"), "{out}");
}

#[test]
fn system_folder_link_in_opt_outside_fails() {
    let w = World::new();
    w.dir("/opt", 0o755);
    symlink("/tmp", w.at("/opt/l")).unwrap();
    symlink("/home/builder/tool", w.at("/opt/m")).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "system folders", &["/opt/l", "does not point within"]);
    assert_fail(&out, "system folders", &["/opt/m", "does not point within"]);
}

#[test]
fn system_folder_link_in_opt_within_passes() {
    let w = World::new();
    w.dir("/opt/real", 0o755);
    symlink("real", w.at("/opt/a")).unwrap();
    symlink("../usr/lib", w.at("/opt/b")).unwrap();
    let (out, _) = w.rows();
    assert!(line_of(&out, "✓", "system folders").is_some(), "{out}");
}

#[test]
fn system_folder_link_wrong_owner_names_chown() {
    let w = World::new();
    w.dir("/usr/bin", 0o755);
    symlink("bin", w.at("/usr/sbin")).unwrap();
    let uid = nix::unistd::getuid().as_raw();
    let (out, _) = w.rows_owned_by(uid + 1);
    assert_fail(
        &out,
        "system folders",
        &["/usr/sbin", "sudo chown -h root:root /usr/sbin"],
    );
    // Pointing within /usr, so the target message is not given for it.
    assert!(
        !out.contains("/usr/sbin is a link that does not point"),
        "{out}"
    );
}

#[test]
fn system_folder_link_target_message_does_not_say_chown() {
    let w = World::new();
    w.dir("/usr", 0o755);
    symlink("/elsewhere", w.at("/usr/lib")).unwrap();
    let (out, _) = w.rows();
    let l = out.lines().find(|l| l.contains("/usr/lib")).unwrap();
    assert!(
        l.contains("root-owned folder") && !l.contains("chown"),
        "{l}"
    );
}

/// Makes `p` unreadable for the test; the folder is restored when dropped.
struct Locked(PathBuf);
impl Drop for Locked {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

fn lock(w: &World, p: &str) -> Option<Locked> {
    if nix::unistd::getuid().is_root() {
        return None; // root reads everything: the case cannot be made
    }
    w.dir(p, 0o755);
    fs::set_permissions(w.at(p), fs::Permissions::from_mode(0o000)).unwrap();
    Some(Locked(w.at(p)))
}

#[test]
fn unreadable_checkout_parent_fails() {
    let w = World::new();
    let above = w.cfg.checkout.parent().unwrap().to_path_buf();
    let Some(_l) = lock(&w, &above.to_string_lossy()) else {
        return;
    };
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "checkout paths", &["cannot be read"]);
}

#[test]
fn unreadable_opt_fails() {
    let w = World::new();
    let Some(_l) = lock(&w, "/opt") else { return };
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "system folders", &["/opt", "cannot be read"]);
}

#[test]
fn unreadable_state_folder_fails() {
    let w = World::new();
    let Some(_l) = lock(&w, &w.paths.dir.to_string_lossy()) else {
        return;
    };
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "state", &["cannot be read"]);
}

#[test]
fn unreadable_linger_folder_fails() {
    let w = World::new();
    let Some(_l) = lock(&w, "/var/lib/systemd/linger") else {
        return;
    };
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "lingering", &["cannot be read"]);
}

#[test]
fn unreadable_reboot_path_warns() {
    let w = World::new();
    let Some(_l) = lock(&w, "/var/run") else {
        return;
    };
    let (out, _) = w.rows();
    let l = line_of(&out, "!", "reboot").unwrap_or_else(|| panic!("no warning:\n{out}"));
    assert!(l.contains("cannot be read"), "{l}");
    assert!(line_of(&out, "✓", "reboot").is_none());
}

#[test]
fn groups_driver_in_builders_primary_fails() {
    let mut w = World::new();
    w.users.groups[1].2.push("driver".into());
    let (out, _) = w.rows();
    assert_fail(&out, "groups", &["sudo gpasswd -d driver builder"]);
}

#[test]
fn groups_same_primary_fails() {
    let mut w = World::new();
    w.users.users[1].gid = 1001;
    let (out, _) = w.rows();
    assert_fail(&out, "groups", &["primary group of its own", "usermod -g"]);
}

#[test]
fn disk_row_is_written() {
    let (out, _) = World::new().rows();
    assert!(
        line_of(&out, "✓", "disk").is_some() || line_of(&out, "!", "disk").is_some(),
        "{out}"
    );
}

#[test]
fn reboot_pending_warns() {
    let w = World::new();
    w.file("/var/run/reboot-required", "");
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let l = line_of(&out, "!", "reboot").expect("reboot warning");
    assert!(l.contains("stop"), "{l}");
}

#[test]
fn remote_table() {
    let blazor = CHECKOUTS[0].0;
    let rows: Vec<(&str, &str, bool, &str)> = vec![
        (
            "the ssh url",
            "git@blazor:Consultologist/Consultologist-Blazor.git",
            true,
            "",
        ),
        (
            "without .git",
            "git@blazor:Consultologist/Consultologist-Blazor",
            true,
            "",
        ),
        (
            "case ignored",
            "git@BLAZOR:consultologist/CONSULTOLOGIST-blazor.git",
            true,
            "",
        ),
        (
            "https",
            "https://github.com/Consultologist/Consultologist-Blazor.git",
            false,
            "git@blazor:Consultologist/Consultologist-Blazor.git",
        ),
        (
            "the host itself",
            "git@github.com:Consultologist/Consultologist-Blazor.git",
            false,
            "git@blazor:",
        ),
        (
            "another alias",
            "git@agents:Consultologist/Consultologist-Blazor.git",
            false,
            "git@blazor:",
        ),
        (
            "another repository",
            "git@blazor:Consultologist/other.git",
            false,
            "git@blazor:",
        ),
        (
            "another user",
            "root@blazor:Consultologist/Consultologist-Blazor.git",
            false,
            "git@blazor:",
        ),
        (
            "a longer name",
            "git@blazor:Consultologist/Consultologist-Blazor.git.evil",
            false,
            "git@blazor:",
        ),
        (
            "a token in the url",
            "https://x-access-token:SECRET@github.com/o/r.git",
            false,
            "git@blazor:",
        ),
        (
            "a prefix of the alias",
            "git@blazor2:Consultologist/Consultologist-Blazor.git",
            false,
            "git@blazor:",
        ),
    ];
    let mut failures = Vec::new();
    for (name, url, passes, want) in rows {
        let w = World::new();
        w.file(&config_path(blazor), &git_config(url));
        let (out, failed) = w.rows();
        if out.contains("SECRET") {
            failures.push(format!("{name}: shows the token\n{out}"));
        }
        let bad = out
            .lines()
            .any(|l| l.starts_with("✗ remote") && l.contains(want));
        if passes && failed {
            failures.push(format!("{name}: failed\n{out}"));
        } else if !passes && !(failed && bad) {
            failures.push(format!("{name}: not refused with {want:?}\n{out}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn remote_of_a_content_repository_is_checked_too() {
    let w = World::new();
    w.file(
        &config_path(CHECKOUTS[2].0),
        &git_config("git@blazor:Consultologist/consultologist-agents.git"),
    );
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "remote",
        &[
            "consultologist-agents",
            "git@agents:Consultologist/consultologist-agents.git",
        ],
    );
}

/// A repository with no deploy key (the loader never lets one through): the row names where a key
/// is written, `deploy_key` with its repository, never `[home] deploy_keys`.
#[test]
fn remote_without_a_deploy_key_names_deploy_key() {
    let mut w = World::new();
    w.cfg
        .home
        .deploy_keys
        .retain(|(r, _)| r != "Consultologist/consultologist-agents");
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "remote",
        &["content_repositories.\"Consultologist/consultologist-agents\".deploy_key"],
    );
    assert!(!out.contains("[home] deploy_keys"), "{out}");
    w.cfg.home.deploy_keys.clear();
    let (out, _) = w.rows();
    assert_fail(&out, "remote", &["build.deploy_key"]);
}

/// What the row cannot know from the file is a failure, naming the key.
#[test]
fn remote_config_failures_table() {
    const GOOD: &str = "git@blazor:Consultologist/Consultologist-Blazor.git";
    let origin = format!("[remote \"origin\"]\n\turl = {GOOD}\n");
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "an include",
            format!("[include]\n\tpath = /tmp/x\n{origin}"),
            "include.path",
        ),
        (
            "an includeIf",
            format!("[includeIf \"gitdir:/\"]\n\tpath = /tmp/x\n{origin}"),
            "includeif.gitdir:/.path",
        ),
        (
            "an insteadOf",
            format!("{origin}[url \"https://h/\"]\n\tinsteadOf = git@blazor:\n"),
            "url.https://h/.insteadof",
        ),
        (
            "a pushInsteadOf",
            format!("{origin}[url \"https://h/\"]\n\tpushInsteadOf = git@blazor:\n"),
            "url.https://h/.pushinsteadof",
        ),
        (
            "no origin url",
            "[core]\n\tbare = false\n".to_string(),
            "no remote.origin.url",
        ),
        (
            "another remote only",
            "[remote \"up\"]\n\turl = git@blazor:Consultologist/Consultologist-Blazor.git\n"
                .to_string(),
            "no remote.origin.url",
        ),
        (
            "two urls",
            format!("{origin}\turl = {GOOD}\n"),
            "2 values of remote.origin.url",
        ),
        (
            "unparseable",
            "this is not git config\n".to_string(),
            "cannot be read as git config",
        ),
    ];
    let mut failures = Vec::new();
    for (name, text, want) in rows {
        let w = World::new();
        w.file(&config_path(CHECKOUTS[0].0), &text);
        let (out, failed) = w.rows();
        let ok = out
            .lines()
            .any(|l| l.starts_with("✗ remote") && l.contains(want) && l.contains(GOOD));
        if !failed || !ok {
            failures.push(format!("{name}: {out}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn remote_missing_config_or_links_fail() {
    // No config at all.
    let w = World::new();
    fs::remove_file(w.at(&config_path(CHECKOUTS[0].0))).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "remote", &["does not exist"]);
    // The config a link.
    let w = World::new();
    let at = w.at(&config_path(CHECKOUTS[0].0));
    fs::remove_file(&at).unwrap();
    fs::write(w.at("/elsewhere"), git_config("git@blazor:x/y.git")).unwrap_or(());
    symlink(w.at("/elsewhere"), &at).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "remote", &["config is a link"]);
    // The config a folder.
    let w = World::new();
    let at = w.at(&config_path(CHECKOUTS[0].0));
    fs::remove_file(&at).unwrap();
    fs::create_dir(&at).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "remote", &["not a regular file"]);
    // The .git a link.
    let w = World::new();
    let dot_git = w.at(&format!("{}/.git", CHECKOUTS[0].0));
    let real = w.at("/elsewhere-git");
    fs::rename(&dot_git, &real).unwrap();
    symlink(&real, &dot_git).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "remote", &[".git is a link"]);
}

/// The row reads files: no process is spawned for it, git included.
#[test]
fn remote_spawns_no_process() {
    let w = World::new();
    let (_, failed) = w.rows();
    assert!(!failed);
    assert!(
        w.runner.calls().iter().all(|c| !c.contains("git")),
        "{:?}",
        w.runner.calls()
    );
    assert!(w.runner.calls().is_empty(), "{:?}", w.runner.calls());
}

const REBOOT_WARNING: &str = "unattended-upgrades reboots the server by itself, which ends a running build: set Unattended-Upgrade::Automatic-Reboot \"false\"";

#[test]
fn automatic_reboot_table() {
    let rows: Vec<(&str, Option<&str>, bool)> = vec![
        (
            "on",
            Some(
                "APT::Get::Assume-Yes \"false\";\nUnattended-Upgrade::Automatic-Reboot \"true\";\n",
            ),
            true,
        ),
        (
            "True",
            Some("Unattended-Upgrade::Automatic-Reboot \"True\";\n"),
            true,
        ),
        (
            "yes",
            Some("Unattended-Upgrade::Automatic-Reboot \"yes\";\n"),
            true,
        ),
        (
            "with",
            Some("Unattended-Upgrade::Automatic-Reboot \"With\";\n"),
            true,
        ),
        (
            "on",
            Some("Unattended-Upgrade::Automatic-Reboot \"ON\";\n"),
            true,
        ),
        (
            "enable",
            Some("Unattended-Upgrade::Automatic-Reboot \"enable\";\n"),
            true,
        ),
        (
            "one",
            Some("Unattended-Upgrade::Automatic-Reboot \"1\";\n"),
            true,
        ),
        (
            "no",
            Some("Unattended-Upgrade::Automatic-Reboot \"no\";\n"),
            false,
        ),
        (
            "zero",
            Some("Unattended-Upgrade::Automatic-Reboot \"0\";\n"),
            false,
        ),
        (
            "off",
            Some("Unattended-Upgrade::Automatic-Reboot \"false\";\n"),
            false,
        ),
        ("absent", Some("APT::Get::Assume-Yes \"false\";\n"), false),
        (
            "only the time is set",
            Some("Unattended-Upgrade::Automatic-Reboot-Time \"02:00\";\n"),
            false,
        ),
        ("apt-config missing", None, false),
    ];
    let mut failures = Vec::new();
    for (name, dump, warns) in rows {
        let mut w = World::new();
        if let Some(d) = dump {
            w.tool("/usr/bin/apt-config");
            w.runner.answer("/usr/bin/apt-config dump", 0, d);
        }
        let (out, failed) = w.rows();
        let line = line_of(&out, if warns { "!" } else { "✓" }, "automatic reboot");
        let Some(line) = line else {
            failures.push(format!("{name}:\n{out}"));
            continue;
        };
        if warns != line.contains(REBOOT_WARNING) || failed {
            failures.push(format!("{name}: {line}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn automatic_reboot_unreadable_warns() {
    let mut w = World::new();
    w.tool("/usr/bin/apt-config");
    w.runner.error("/usr/bin/apt-config dump", "timed out");
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    assert!(line_of(&out, "!", "automatic reboot").is_some(), "{out}");
}

#[test]
fn checkout_branch_rows() {
    let head = |w: &World| format!("{}/.git/HEAD", w.cfg.checkout.display());
    // On the base branch.
    let w = World::new();
    let base = w.cfg.base_branch.clone();
    let (out, _) = w.rows();
    assert!(
        line_of(&out, "✓", "checkout branch").is_some_and(|l| l.contains(&base)),
        "{out}"
    );
    // On another branch.
    let w = World::new();
    w.file(&head(&w), "ref: refs/heads/other\n");
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    let sw = format!("git -C {} switch {base}", w.cfg.checkout.display());
    assert_fail(
        &out,
        "checkout branch",
        &[&format!("is on other, not {base}"), &sw],
    );
    // Detached.
    let w = World::new();
    w.file(&head(&w), "0123456789abcdef0123456789abcdef01234567\n");
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "checkout branch", &["detached at 0123456789ab"]);
    // A symbolic link.
    let w = World::new();
    w.file("/elsewhere/HEAD", &format!("ref: refs/heads/{base}\n"));
    fs::remove_file(w.at(&head(&w))).unwrap();
    symlink(w.at("/elsewhere/HEAD"), w.at(&head(&w))).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "checkout branch", &["a symbolic link"]);
    // Missing.
    let w = World::new();
    fs::remove_file(w.at(&head(&w))).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "checkout branch", &[".git/HEAD does not exist"]);
}

// ---- `logs` (0.3.0, #94) ----

mod logs_row {
    use super::*;
    use factoryctl::doctor::local::logs_row;
    use std::collections::BTreeSet;

    const MIB: u64 = 1024 * 1024;

    /// The tool's config under the world's root, its `[logs]` lines `logs`, the test's own.
    fn tool(w: &World, logs: &str) {
        w.dir("/etc/factoryctl", 0o755);
        w.file(
            "/etc/factoryctl/factoryctl.toml",
            &format!("format = 1\n[logs]\n{logs}\n[journal]\nstop_on_write_failure = false\n"),
        );
        fs::set_permissions(
            w.at("/etc/factoryctl/factoryctl.toml"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        fs::set_permissions(w.at("/etc"), fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A session log of `area` (started on day `day` of December 2026) of `bytes`.
    fn log(w: &World, area: &str, day: u32, bytes: u64) {
        let p = w.at(&format!(
            "{}/area-{area}-202612{day:02}T100000Z.jsonl",
            w.paths.logs().display()
        ));
        fs::File::create(&p).unwrap().set_len(bytes).unwrap();
    }

    fn driver_log(w: &World, bytes: u64) {
        let p = w.at(&w.paths.driver_log().to_string_lossy());
        fs::File::create(&p).unwrap().set_len(bytes).unwrap();
    }

    /// The row's lines, with `built` as which areas are built.
    fn row(w: &World, built: &dyn Fn() -> Result<BTreeSet<String>, String>) -> (String, bool) {
        let env = |_: &str| None;
        let sys = Sys {
            root: w.root.path(),
            owner: nix::unistd::getuid().as_raw(),
            users: &w.users,
            runner: &w.runner,
            env: &env,
            now: time::OffsetDateTime::now_utc(),
            uid: 1001,
        };
        let mut buf = Vec::new();
        let failed = {
            let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
            logs_row(&sys, &w.cfg, &w.paths, built, &mut r);
            r.failed()
        };
        (String::from_utf8(buf).unwrap(), failed)
    }

    fn never() -> Result<BTreeSet<String>, String> {
        panic!("GitHub read without a size limit")
    }

    #[test]
    fn shows_the_space_and_driver_logs_share() {
        let w = World::new();
        tool(&w, "keep_days = 30");
        log(&w, "07", 1, 3);
        log(&w, "99", 2, 5);
        driver_log(&w, 10);
        // Not a session log: not counted.
        w.file(
            &format!("{}/notes.txt", w.paths.logs().display()),
            "0123456789",
        );
        let (out, failed) = row(&w, &never);
        assert!(!failed, "{out}");
        let line = line_of(&out, "✓", "logs").unwrap_or_else(|| panic!("{out}"));
        assert!(
            line.contains("18 bytes in all: 2 session logs, 8 bytes, and driver.log, 10 bytes"),
            "{line}"
        );
    }

    #[test]
    fn no_logs_yet_passes() {
        let w = World::new();
        tool(&w, "max_megabytes = 1");
        let (out, failed) = row(&w, &|| Ok(BTreeSet::new()));
        assert!(!failed, "{out}");
        assert!(
            line_of(&out, "✓", "logs")
                .is_some_and(|l| l.contains("0 bytes in all: 0 session logs")),
            "{out}"
        );
    }

    /// What is never deleted (an unbuilt listed area's logs, and driver.log) passing the size
    /// limit by itself warns; a built area's logs, which the driver deletes, do not.
    #[test]
    fn warns_when_what_must_be_kept_passes_the_limit() {
        let w = World::new();
        tool(&w, "max_megabytes = 1");
        log(&w, "07", 1, 2 * MIB);
        driver_log(&w, 10);
        let (out, failed) = row(&w, &|| Ok(BTreeSet::new()));
        assert!(!failed, "{out}");
        let line = line_of(&out, "!", "logs").unwrap_or_else(|| panic!("{out}"));
        assert!(
            line.contains("2.0 MiB in all")
                && line.contains("passes [logs] max_megabytes = 1 by itself")
                && line.contains("area 07")
                && line.contains("sudo factoryctl init tool"),
            "{line}"
        );
        // Built: the driver deletes it, so nothing kept passes the limit.
        let (out, _) = row(&w, &|| Ok(["07".to_string()].into()));
        assert!(line_of(&out, "✓", "logs").is_some(), "{out}");
        // driver.log alone.
        let w = World::new();
        tool(&w, "max_megabytes = 1");
        driver_log(&w, 2 * MIB);
        let (out, _) = row(&w, &|| Ok(BTreeSet::new()));
        let line = line_of(&out, "!", "logs").unwrap_or_else(|| panic!("{out}"));
        assert!(line.contains("driver.log"), "{line}");
    }

    #[test]
    fn built_unreadable_is_said() {
        let w = World::new();
        tool(&w, "max_megabytes = 1");
        log(&w, "07", 1, 3);
        let (out, failed) = row(&w, &|| Err("GitHub said 502".into()));
        assert!(!failed, "{out}");
        let line = line_of(&out, "!", "logs").unwrap_or_else(|| panic!("{out}"));
        assert!(
            line.contains("3 bytes in all")
                && line.contains("could not be told")
                && line.contains("GitHub said 502"),
            "{line}"
        );
    }

    /// Ruling R21: the row names the line and the kind of error, never the line's value.
    #[test]
    fn a_bad_line_is_not_repeated() {
        let w = World::new();
        tool(&w, "keep_days = 1");
        w.file(
            "/etc/factoryctl/factoryctl.toml",
            &common::tool_toml_with_secret(),
        );
        let (out, _) = row(&w, &never);
        let line = line_of(&out, "!", "logs").unwrap_or_else(|| panic!("{out}"));
        assert!(line.contains("line 4, column 13"), "{line}");
        assert!(!out.contains(common::SECRET), "{out}");
    }

    #[test]
    fn no_tool_config_warns_and_still_shows_the_space() {
        let w = World::new();
        log(&w, "07", 1, 3);
        let (out, _) = row(&w, &never);
        let line = line_of(&out, "!", "logs").unwrap_or_else(|| panic!("{out}"));
        assert!(
            line.contains("3 bytes in all") && line.contains("sudo factoryctl init tool"),
            "{line}"
        );
    }
}

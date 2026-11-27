//! The driver half's local rows (`doctor::local::driver_rows`) under a temporary root.

mod common;

use common::{FakeUsers, healthy_users};
use factoryctl::commands::{ColorChoice, Style};
use factoryctl::config::BuildConfig;
use factoryctl::doctor::local::driver_rows;
use factoryctl::doctor::report::Report;
use factoryctl::doctor::sys::{Ran, Runner, Sys};
use factoryctl::state::StatePaths;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

struct NoRun;
impl Runner for NoRun {
    fn run(&self, _: &[&str]) -> Result<Ran, String> {
        panic!("local rows run no command");
    }
}

struct World {
    _cfg_dir: tempfile::TempDir,
    root: tempfile::TempDir,
    cfg: BuildConfig,
    paths: StatePaths,
    users: FakeUsers,
    xdg: Option<String>,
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
        };
        w.file("/var/lib/systemd/linger/driver", "");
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
            runner: &NoRun,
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
        &["builder's home is /srv/builder", "declares /home/builder"],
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
        runner: &NoRun,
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

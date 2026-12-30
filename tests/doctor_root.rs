//! The root half's rows (`doctor::root::root_rows`), under a temporary root with a scripted
//! runner and a table of users.

mod common;

use common::{FakeUsers, ScriptedRunner, healthy_users};
use factoryctl::commands::{ColorChoice, Style};
use factoryctl::config::BuildConfig;
use factoryctl::doctor::report::Report;
use factoryctl::doctor::root::{ROOT_ROWS, TOKEN_WARN_DAYS, root_rows};
use factoryctl::doctor::sys::{Ran, Runner, Sys};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use time::{Duration, OffsetDateTime};

const SHADOW: &str = "/etc/shadow";
const CREDS: &str = "/etc/factoryctl/credentials/m39";
const PARENT: &str = "/etc/factoryctl/credentials";
const TEMPLATE: &str = "/etc/factoryctl/templates/m39";
const HOME: &str = "/home/builder";
const TOKEN: &str = "sk-ant-oat01-SECRET";
const TOOL: &str = "/etc/factoryctl/factoryctl.toml";
const NAMESPACE: &str = "/etc/systemd/journald@factoryctl.conf";
const SOCKET_DIR: &str = "/run/systemd/journal.factoryctl";
const ANALYZE: &str = "/usr/bin/systemd-analyze";
const CAT_CMD: &str = "/usr/bin/systemd-analyze --no-pager cat-config systemd/journald.conf";
/// The server's journal limits: 2 GiB and 30 days, 1 GiB kept free.
const SERVER_CAT: &str = "# /etc/systemd/journald.conf\n[Journal]\nSystemMaxUse=2G\nMaxRetentionSec=30day\nSystemKeepFree=1G\n";

/// The namespace's settings for [`common::TOOL_TOML`] and [`SERVER_CAT`], as `init tool` writes
/// them: 64 MiB (the tool's), 30 days (the server's), 1 GiB kept free.
fn healthy_namespace() -> String {
    use factoryctl::init::journal::{render, server_limits, stricter};
    let tool = factoryctl::config::tool::parse_tool(common::TOOL_TOML, Path::new("x")).unwrap();
    render(&stricter(
        &tool.journal,
        &server_limits(SERVER_CAT).unwrap(),
    ))
}

/// The scripted runner, and gpg answered by its leading fixed arguments (the folder varies):
/// it checks the folder is a fresh 0700 one and records it, to see it removed after.
struct RootRunner {
    inner: ScriptedRunner,
    gpg: Option<Ran>,
    homedirs: Mutex<Vec<PathBuf>>,
    key: PathBuf,
    /// `sshd -T -C <spec>` for the build user, answered by the first entry, newest first, whose
    /// text is a prefix of the spec: one answer serves every port and listening address.
    sshd_c: Vec<(String, Ran)>,
}

impl Runner for RootRunner {
    fn run(&self, argv: &[&str]) -> Result<Ran, String> {
        if argv.first() == Some(&"/usr/bin/gpg") {
            assert_eq!(
                &argv[1..5],
                &["--batch", "--no-tty", "--no-autostart", "--homedir"]
            );
            let home = PathBuf::from(argv[5]);
            let m = fs::symlink_metadata(&home).unwrap();
            assert!(m.is_dir());
            assert_eq!(m.permissions().mode() & 0o7777, 0o700);
            assert_eq!(
                &argv[6..],
                &["--with-colons", "--show-keys", self.key.to_str().unwrap()]
            );
            self.homedirs.lock().unwrap().push(home);
            return self
                .gpg
                .clone()
                .ok_or_else(|| "no gpg scripted".to_string());
        }
        if argv.len() == 4
            && argv[..3] == ["/usr/sbin/sshd", "-T", "-C"]
            && argv[3].starts_with("user=builder,")
        {
            self.inner.calls.lock().unwrap().push(argv.join(" "));
            return self
                .sshd_c
                .iter()
                .rev()
                .find(|(prefix, _)| argv[3].starts_with(prefix.as_str()))
                .map(|(_, ran)| ran.clone())
                .ok_or_else(|| format!("no sshd answer for {}", argv[3]));
        }
        self.inner.run(argv)
    }
}

struct World {
    _cfg_dir: tempfile::TempDir,
    root: tempfile::TempDir,
    cfg: BuildConfig,
    users: FakeUsers,
    runner: RootRunner,
    now: OffsetDateTime,
}

/// The files a test makes have the test's group: let that be `factoryctl-drivers`.
fn drivers_group_is_mine(mut users: FakeUsers) -> FakeUsers {
    let my_gid = nix::unistd::getgid().as_raw();
    users
        .groups
        .retain(|g| g.0 != "factoryctl-drivers" && g.1 != my_gid);
    users
        .groups
        .push(("factoryctl-drivers".into(), my_gid, vec!["driver".into()]));
    users
}

/// `sshd -T` in sshd's own format (OpenSSH 10.2, Ubuntu 26.04): one listening address, the
/// admin, and the driver user from localhost only.
fn sshd_t() -> &'static str {
    "port 22\nlistenaddress 0.0.0.0:22\nauthenticationmethods publickey,keyboard-interactive\nallowusers admin\nallowusers driver@127.0.0.1\nallowusers driver@::1\n"
}

/// `sshd -T -C` for the build user on a healthy server: the same `AllowUsers`, which does not
/// name it.
const BUILDER_TURNED_AWAY: &str = "port 22\nauthorizedkeysfile .ssh/authorized_keys\nallowusers admin\nallowusers driver@127.0.0.1\nallowusers driver@::1\n";

fn gpg_line(expiry: &str) -> String {
    format!(
        "sec:-:255:22:89EC5F8E8501265F:1795571564:{expiry}::-:::scSC:::#::ed25519:::0:\nfpr:::::::::9661B5F923C98638F72C55D489EC5F8E8501265F:\nuid:-::::1795571564::531F::Test <t@example.invalid>::::::::::0:\n"
    )
}

impl World {
    fn new() -> World {
        let cfg_dir = tempfile::tempdir().unwrap();
        let cfg = common::fixture_build(cfg_dir.path());
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let now = OffsetDateTime::now_utc();
        let key = root
            .path()
            .join(CREDS.trim_start_matches('/'))
            .join("signing-key");
        let mut w = World {
            _cfg_dir: cfg_dir,
            root,
            cfg,
            users: drivers_group_is_mine(healthy_users()),
            runner: RootRunner {
                inner: ScriptedRunner::new(),
                gpg: None,
                homedirs: Mutex::new(Vec::new()),
                key,
                sshd_c: vec![("user=builder,".to_string(), ok(BUILDER_TURNED_AWAY))],
            },
            now,
        };
        w.file(
            SHADOW,
            "root:*:20000:0:99999:7:::\ndriver:!:20000:0:99999:7:::\nbuilder:*:20000:0:99999:7:::\n",
            0o640,
        );
        for u in ["driver", "builder"] {
            w.runner.inner.answer(
                &format!("/usr/bin/sudo -n -l -U {u}"),
                1,
                &format!("User {u} is not allowed to run sudo on host.\n"),
            );
        }
        w.runner.inner.answer(
            "/usr/sbin/sshd -T -C user=driver,addr=127.0.0.1,host=localhost",
            0,
            "authorizedkeysfile /etc/ssh/authorized_keys/%u\n",
        );
        // Every program the root half runs is checked before it runs: root-owned stand-ins.
        for tool in ["/usr/sbin/sshd", "/usr/bin/sudo", "/usr/bin/gpg"] {
            w.file(tool, "\x7fELF", 0o755);
        }
        w.runner.inner.answer("/usr/sbin/sshd -T", 0, sshd_t());
        w.file(
            "/etc/ssh/sshd_config",
            "Include /etc/ssh/sshd_config.d/*.conf\nKbdInteractiveAuthentication no\nUsePAM yes\n",
            0o644,
        );
        w.file(
            "/etc/ssh/sshd_config.d/04-driver-local.conf",
            "Match User driver Address 127.0.0.1,::1\n    AuthorizedKeysFile /etc/ssh/authorized_keys/%u\n    AuthenticationMethods publickey\n",
            0o644,
        );
        w.file(
            "/etc/ssh/sshd_config.d/10-allow-users.conf",
            "AllowUsers admin driver@127.0.0.1 driver@::1\n",
            0o644,
        );
        w.file(
            "/etc/ssh/authorized_keys/driver",
            "ssh-ed25519 AAAA\n",
            0o644,
        );
        w.dir(CREDS, 0o710);
        w.chmod(PARENT, 0o710);
        w.file(&format!("{CREDS}/claude-token"), TOKEN, 0o600);
        w.file(&format!("{CREDS}/gh-token"), "ghp_SECRET", 0o600);
        w.file(
            &format!("{CREDS}/signing-key"),
            "-----BEGIN PGP PRIVATE KEY BLOCK-----\nSECRET\n",
            0o600,
        );
        w.dir(&format!("{CREDS}/ssh"), 0o710);
        for alias in ["blazor", "package-format", "agents", "provenance"] {
            w.file(&format!("{CREDS}/ssh/{alias}"), "SECRET key", 0o600);
        }
        w.token_age_days(10);
        let year = (now + Duration::days(365)).unix_timestamp().to_string();
        w.runner.gpg = Some(ok(&gpg_line(&year)));
        w.file("/usr/bin/crontab", "\x7fELF", 0o755);
        w.file("/etc/cron.deny", "builder\n", 0o644);
        w.file("/usr/bin/at", "\x7fELF", 0o755);
        w.file("/etc/at.deny", "builder\n", 0o640);
        w.dir(TEMPLATE, 0o755);
        w.file(&format!("{TEMPLATE}/.gitconfig"), "[user]\n", 0o644);
        w.dir("/tmp", 0o1777);
        w.dir(HOME, 0o750);
        w.file(&format!("{HOME}/.gitconfig"), "[user]\n", 0o600);
        // The journal namespace factoryctl (0.3.0, #94): the tool's config, the server's limits
        // read through systemd-analyze, the namespace's settings as init tool writes them, and
        // its sockets root's alone.
        w.file(TOOL, common::TOOL_TOML, 0o644);
        w.file(ANALYZE, "\x7fELF", 0o755);
        w.runner.inner.answer(CAT_CMD, 0, SERVER_CAT);
        w.file(NAMESPACE, &healthy_namespace(), 0o644);
        w.dir(SOCKET_DIR, 0o755);
        for s in ["socket", "dev-log"] {
            w.socket(&format!("{SOCKET_DIR}/{s}"), true);
        }
        w.socket(&format!("{SOCKET_DIR}/stdout"), false);
        w.socket(&format!("{SOCKET_DIR}/io.systemd.journal"), false);
        w
    }
    /// A socket at `p`, root's alone (0600): a datagram one, or a stream one.
    fn socket(&self, p: &str, datagram: bool) {
        let at = self.at(p);
        let _ = fs::remove_file(&at);
        if datagram {
            std::os::unix::net::UnixDatagram::bind(&at).unwrap();
        } else {
            std::os::unix::net::UnixListener::bind(&at).unwrap();
        }
        self.chmod(p, 0o600);
    }
    fn at(&self, p: &str) -> PathBuf {
        self.root.path().join(p.trim_start_matches('/'))
    }
    /// Every missing folder of `p` made 0755 whatever the umask (the tools' folders are checked
    /// like a session's), then `p` given `mode`.
    fn dir(&self, p: &str, mode: u32) {
        let mut cur = self.root.path().to_path_buf();
        for part in p.trim_start_matches('/').split('/') {
            cur.push(part);
            if !cur.exists() {
                fs::create_dir(&cur).unwrap();
                fs::set_permissions(&cur, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        self.chmod(p, mode);
    }
    fn file(&self, p: &str, body: &str, mode: u32) {
        let parent = Path::new(p).parent().unwrap().to_str().unwrap().to_string();
        if !self.at(&parent).exists() {
            self.dir(&parent, 0o755);
        }
        let _ = fs::remove_file(self.at(p));
        fs::write(self.at(p), body).unwrap();
        self.chmod(p, mode);
    }
    fn chmod(&self, p: &str, mode: u32) {
        fs::set_permissions(self.at(p), fs::Permissions::from_mode(mode)).unwrap();
    }
    fn token_age_days(&self, days: i64) {
        let when = std::time::SystemTime::UNIX_EPOCH
            + std::time::Duration::from_secs(
                (self.now - Duration::days(days)).unix_timestamp() as u64
            );
        let f = fs::File::options()
            .write(true)
            .open(self.at(&format!("{CREDS}/claude-token")))
            .unwrap();
        f.set_modified(when).unwrap();
    }
    fn rows(&self) -> (String, bool) {
        self.rows_owned_by(nix::unistd::getuid().as_raw())
    }
    /// The rows with `owner` as "root": the test's own files then count as another user's.
    fn rows_owned_by(&self, owner: u32) -> (String, bool) {
        let env = |_: &str| None;
        let sys = Sys {
            root: self.root.path(),
            owner,
            users: &self.users,
            runner: &self.runner,
            env: &env,
            now: self.now,
            uid: 0,
        };
        let mut buf = Vec::new();
        let failed = {
            let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
            root_rows(&sys, &self.cfg, &mut r);
            r.failed()
        };
        (String::from_utf8(buf).unwrap(), failed)
    }
    /// The lines of the row `name`.
    fn row(&self, name: &str) -> Vec<String> {
        let (out, _) = self.rows();
        lines_of(&out, name)
    }
}

fn ok(stdout: &str) -> Ran {
    Ran {
        code: Some(0),
        stdout: stdout.to_string(),
        stderr: String::new(),
    }
}

fn lines_of(out: &str, name: &str) -> Vec<String> {
    out.lines()
        .filter(|l| {
            l.split_once(' ')
                .and_then(|(_, rest)| rest.strip_prefix(name))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        })
        .map(str::to_string)
        .collect()
}

fn users_with(home: &Path) -> FakeUsers {
    let mut u = healthy_users();
    for user in &mut u.users {
        if user.name == "builder" {
            user.home = home.to_path_buf();
        }
    }
    u
}

#[test]
fn healthy_server_passes_every_row_in_order() {
    let w = World::new();
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let names: Vec<&str> = out
        .lines()
        .map(|l| {
            let rest = &l[l.find(' ').unwrap() + 1..];
            rest.split(':').next().unwrap()
        })
        .collect();
    assert_eq!(names, ROOT_ROWS, "{out}");
    assert!(out.lines().all(|l| l.starts_with('✓')), "{out}");
    assert!(!out.contains("SECRET"), "{out}");
    // The gpg folder was made 0700 and removed after.
    let dirs = w.runner.homedirs.lock().unwrap().clone();
    assert_eq!(dirs.len(), 1);
    assert!(!dirs[0].exists());
}

#[test]
fn passwords_locked_pass() {
    let w = World::new();
    w.file(
        SHADOW,
        "driver:!*:20000::::::\nbuilder:*:20000::::::\n",
        0o600,
    );
    assert_eq!(w.row("passwords"), ["✓ passwords: driver, builder locked"]);
}

#[test]
fn passwords_hash_fails() {
    let w = World::new();
    w.file(
        SHADOW,
        "driver:!:20000::::::\nbuilder:$y$j9T$abcdefgh$HASHHASHHASH:20000::::::\n",
        0o640,
    );
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "passwords");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(lines[0].starts_with("✗ passwords: builder "), "{out}");
    assert!(lines[0].contains("sudo passwd -l builder"), "{out}");
    assert!(!out.contains("HASH") && !out.contains("$y$"), "{out}");
}

#[test]
fn passwords_empty_field_fails() {
    let w = World::new();
    w.file(SHADOW, "driver:!:1::::::\nbuilder::1::::::\n", 0o640);
    let lines = w.row("passwords");
    assert!(lines[0].starts_with("✗ passwords: builder "), "{lines:?}");
}

#[test]
fn passwords_missing_entry_fails() {
    let w = World::new();
    w.file(SHADOW, "driver:!:1::::::\n", 0o640);
    let lines = w.row("passwords");
    assert!(
        lines[0].contains("builder has no entry in /etc/shadow"),
        "{lines:?}"
    );
}

#[test]
fn passwords_shadow_too_open_fails() {
    let w = World::new();
    w.chmod(SHADOW, 0o644);
    let lines = w.row("passwords");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("mode 0644"), "{lines:?}");
    assert!(lines[0].contains("sudo chmod 640 /etc/shadow"), "{lines:?}");
}

#[test]
fn passwords_shadow_link_fails_unfollowed() {
    let w = World::new();
    w.file("/etc/elsewhere", "builder:$y$HASH:1::::::\n", 0o640);
    fs::remove_file(w.at(SHADOW)).unwrap();
    symlink(w.at("/etc/elsewhere"), w.at(SHADOW)).unwrap();
    let lines = w.row("passwords");
    assert!(
        lines[0].starts_with("✗ passwords: /etc/shadow is a link"),
        "{lines:?}"
    );
    assert!(!lines[0].contains("elsewhere"), "{lines:?}");
}

#[test]
fn sudo_not_allowed_passes() {
    let w = World::new();
    assert_eq!(w.row("sudo"), ["✓ sudo: driver, builder cannot use sudo"]);
}

#[test]
fn sudo_allowed_fails() {
    let mut w = World::new();
    w.runner.inner.answer(
        "/usr/bin/sudo -n -l -U builder",
        0,
        "Matching Defaults entries for factory on host:\n    env_reset\n\nUser factory may run the following commands on host:\n    (ALL) NOPASSWD: ALL\n",
    );
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "sudo");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].starts_with("✗ sudo: builder may use sudo"),
        "{out}"
    );
}

#[test]
fn sudo_unrecognised_fails_cannot_tell() {
    let mut w = World::new();
    w.runner.inner.answer(
        "/usr/bin/sudo -n -l -U driver",
        1,
        "sudo: something new\nmore\n",
    );
    assert_eq!(
        w.row("sudo"),
        ["✗ sudo: cannot tell whether driver can use sudo: sudo: something new"]
    );
}

#[test]
fn sudo_cannot_run_fails_cannot_tell() {
    let mut w = World::new();
    w.runner.inner.error(
        "/usr/bin/sudo -n -l -U driver",
        "/usr/bin/sudo did not finish in 15 s",
    );
    assert_eq!(
        w.row("sudo"),
        ["✗ sudo: cannot tell whether driver can use sudo: /usr/bin/sudo did not finish in 15 s"]
    );
}

#[test]
fn cloud_init_rule_warns() {
    let w = World::new();
    w.file(
        "/etc/sudoers.d/90-cloud-init-users",
        "x ALL=(ALL) NOPASSWD:ALL\n",
        0o440,
    );
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let lines = lines_of(&out, "cloud-init sudo rule");
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].starts_with("! cloud-init sudo rule: /etc/sudoers.d/90-cloud-init-users exists")
    );
    assert!(lines[0].contains("sudo rm /etc/sudoers.d/90-cloud-init-users"));
}

/// The build user's `sshd -T -C` answer, for every evaluation whose spec starts with `prefix`.
fn builder_answer(w: &mut World, prefix: &str, stdout: &str) {
    w.runner
        .sshd_c
        .push((format!("user=builder,{prefix}"), ok(stdout)));
}

#[test]
fn ssh_missing_passes_saying_so() {
    let w = World::new();
    fs::remove_file(w.at("/usr/sbin/sshd")).unwrap();
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let lines = lines_of(&out, "ssh");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].starts_with("✓ ssh: sshd is not installed"),
        "{out}"
    );
}

/// The build user is evaluated at 127.0.0.1, ::1 and an outside address, each with the local
/// port and address of every listening pair `sshd -T` names (R1-1, R1-5, R4-6).
#[test]
fn ssh_builder_evaluated_at_every_address_and_pair() {
    let mut w = World::new();
    w.runner.inner.answer(
        "/usr/sbin/sshd -T",
        0,
        "port 22\nport 2222\nlistenaddress [::]:22\nlistenaddress 0.0.0.0:2222\nauthenticationmethods publickey,keyboard-interactive\nallowusers admin\nallowusers driver@127.0.0.1\n",
    );
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let mut calls: Vec<String> = w
        .runner
        .inner
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("/usr/sbin/sshd -T -C user=builder,"))
        .collect();
    calls.sort();
    let mut want: Vec<String> = Vec::new();
    for (addr, host) in [
        ("127.0.0.1", "localhost"),
        ("::1", "localhost"),
        ("192.0.2.1", "example.invalid"),
    ] {
        for (laddr, lport) in [("::", "22"), ("0.0.0.0", "2222")] {
            want.push(format!(
                "/usr/sbin/sshd -T -C user=builder,addr={addr},host={host},lport={lport},laddr={laddr}"
            ));
        }
    }
    want.sort();
    assert_eq!(calls, want);
    assert!(lines_of(&out, "ssh")[0].starts_with("✓ ssh"), "{out}");
}

/// The `ssh` row's table for the build user (decision 3, 2026-12-01): it passes only when every
/// answer has an `allowusers` in which no entry's user part matches the build user, or a
/// `denyusers` entry naming it with no host part or host `*`. Answers are made up in `sshd -T`'s
/// real format (OpenSSH 10.2: one `allowusers` line per entry).
#[test]
fn doctor_ssh_rows() {
    // (what, the prefix of the specs answered, the answer, passes, a text the ✗ line holds)
    let table: &[(&str, &str, &str, bool, &str)] = &[
        ("healthy", "", BUILDER_TURNED_AWAY, true, ""),
        (
            "a leftover builder@::1",
            "",
            "allowusers admin\nallowusers driver@127.0.0.1\nallowusers builder@::1\n",
            false,
            "allowusers builder@::1",
        ),
        (
            "Match Address ::1 holding AllowUsers builder",
            "addr=::1,",
            "allowusers builder\n",
            false,
            "allowusers builder",
        ),
        (
            "DenyUsers builder@127.0.0.1 alone",
            "",
            "denyusers builder@127.0.0.1\n",
            false,
            "denyusers builder@127.0.0.1",
        ),
        ("DenyUsers builder", "", "denyusers builder\n", true, ""),
        ("DenyUsers builder@*", "", "denyusers builder@*\n", true, ""),
        ("DenyUsers by a pattern", "", "denyusers b*\n", true, ""),
        (
            "DenyUsers builder with a matching AllowUsers",
            "",
            "allowusers builder\ndenyusers builder\n",
            true,
            "",
        ),
        (
            "neither AllowUsers nor DenyUsers",
            "",
            "port 22\n",
            false,
            "neither AllowUsers nor a DenyUsers",
        ),
        (
            "DenyUsers of someone else only",
            "",
            "denyusers other\n",
            false,
            "neither AllowUsers nor a DenyUsers",
        ),
        (
            "an entry for any user, from a CIDR",
            "",
            "allowusers admin\nallowusers *@10.0.0.0/8\n",
            false,
            "allowusers *@10.0.0.0/8",
        ),
        (
            "a ? pattern",
            "",
            "allowusers build?r@127.0.0.1\n",
            false,
            "allowusers build?r@127.0.0.1",
        ),
        (
            "the name in another letter case",
            "",
            "allowusers Builder@127.0.0.1\n",
            false,
            "allowusers Builder@127.0.0.1",
        ),
        (
            "only from outside",
            "addr=192.0.2.1,",
            "allowusers builder@192.0.2.1\n",
            false,
            "allowusers builder@192.0.2.1",
        ),
        (
            "only at one listening pair",
            "addr=127.0.0.1,host=localhost,lport=22,laddr=0.0.0.0",
            "allowusers *\n",
            false,
            "allowusers *",
        ),
    ];
    for (what, prefix, answer, passes, says) in table {
        let mut w = World::new();
        builder_answer(&mut w, prefix, answer);
        let (out, failed) = w.rows();
        let lines = lines_of(&out, "ssh");
        if *passes {
            assert!(!failed, "{what}: {out}");
            assert_eq!(lines.len(), 1, "{what}: {lines:?}");
            assert!(lines[0].starts_with("✓ ssh"), "{what}: {lines:?}");
        } else {
            assert!(failed, "{what}: {out}");
            assert!(
                lines
                    .iter()
                    .any(|l| l.starts_with("✗ ssh: ") && l.contains(says) && l.contains("builder")),
                "{what}: {lines:?}"
            );
        }
    }
}

/// `sshd -T -C` that cannot be run, or exits other than 0, leaves the build user unproven.
#[test]
fn ssh_builder_unproven_when_sshd_fails() {
    let mut w = World::new();
    w.runner.sshd_c.push((
        "user=builder,addr=::1,".to_string(),
        Ran {
            code: Some(255),
            stdout: String::new(),
            stderr: "Bad Match condition\n".to_string(),
        },
    ));
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    let lines = lines_of(&out, "ssh");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("✗ ssh: ") && l.contains("exited 255: Bad Match condition")),
        "{lines:?}"
    );
    // Plain `sshd -T` failing: no listening pair, nothing proved.
    let mut w = World::new();
    w.runner.inner.error("/usr/sbin/sshd -T", "cannot run");
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert!(
        lines_of(&out, "ssh")
            .iter()
            .any(|l| l.starts_with("✗ ssh: ")),
        "{out}"
    );
}

/// A `Match` on a criterion `sshd -T -C` cannot evaluate here fails (R4-6); `-T -C user=`
/// resolves the user's real groups, so `Group` is evaluated.
#[test]
fn ssh_match_criteria() {
    for (block, passes) in [
        ("Match User admin\n    X11Forwarding no\n", true),
        ("Match Group sudo\n    X11Forwarding no\n", true),
        (
            "Match LocalPort 22 LocalAddress 0.0.0.0\n    X11Forwarding no\n",
            true,
        ),
        ("Match Host localhost\n    X11Forwarding no\n", true),
        ("Match All\n    X11Forwarding no\n", true),
        (
            "match user=admin address=127.0.0.1\n    X11Forwarding no\n",
            true,
        ),
        ("Match RDomain other\n    AllowUsers builder\n", false),
        (
            "Match User admin Version OpenSSH*\n    X11Forwarding no\n",
            false,
        ),
        ("Match Invalid-User\n    X11Forwarding no\n", false),
        ("  MATCH=PAMServiceName other\n", false),
    ] {
        let w = World::new();
        w.file("/etc/ssh/sshd_config.d/20-extra.conf", block, 0o644);
        let (out, failed) = w.rows();
        let lines = lines_of(&out, "ssh");
        if passes {
            assert!(!failed, "{block}: {out}");
        } else {
            assert!(failed, "{block}: {out}");
            assert!(
                lines.iter().any(|l| l.starts_with("✗ ssh: ")
                    && l.contains("/etc/ssh/sshd_config.d/20-extra.conf line ")
                    && l.contains("builder")),
                "{block}: {lines:?}"
            );
        }
    }
}

/// A `Match` block that sets `AllowUsers` or `DenyUsers` on an address or host doctor does not
/// evaluate cannot be proved by evaluation: it fails, unless its `User` list cannot name the
/// build user.
#[test]
fn ssh_match_on_an_unevaluated_address() {
    for (block, passes) in [
        ("Match Address 10.0.0.0/8\n    AllowUsers builder\n", false),
        ("Match Host *.example.com\n    DenyUsers nobody\n", false),
        ("Match LocalAddress 203.0.113.5\n    AllowUsers *\n", false),
        ("Match Address ::1,127.0.0.1\n    AllowUsers admin\n", true),
        (
            "Match User admin Address 10.0.0.0/8\n    AllowUsers admin\n",
            true,
        ),
        (
            "Match User !admin Address 10.0.0.0/8\n    AllowUsers admin\n",
            false,
        ),
        ("Match Address 10.0.0.0/8\n    X11Forwarding no\n", true),
    ] {
        let w = World::new();
        w.file("/etc/ssh/sshd_config.d/20-extra.conf", block, 0o644);
        let (out, failed) = w.rows();
        assert_eq!(failed, !passes, "{block}: {out}");
        if !passes {
            assert!(
                lines_of(&out, "ssh")
                    .iter()
                    .any(|l| l.contains("20-extra.conf line 1") && l.contains("builder")),
                "{block}: {out}"
            );
        }
    }
}

/// Only the standard `Include` of `sshd_config.d/*.conf` is followed; any other leaves the
/// `Match` blocks unread, and fails.
#[test]
fn ssh_include_elsewhere_fails() {
    let w = World::new();
    w.file(
        "/etc/ssh/sshd_config",
        "Include /etc/ssh/sshd_config.d/*.conf\nInclude /etc/ssh/other/*.conf\n",
        0o644,
    );
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert!(
        lines_of(&out, "ssh")
            .iter()
            .any(|l| l
                .starts_with("✗ ssh: /etc/ssh/sshd_config line 2: Include /etc/ssh/other/*.conf")),
        "{out}"
    );
    // A configuration file someone else could have written is not trusted.
    let w = World::new();
    w.chmod("/etc/ssh/sshd_config.d/10-allow-users.conf", 0o666);
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert!(out.contains("10-allow-users.conf is writable"), "{out}");
}

/// When denial is proved the build user's key file is not checked: one left there is a `!`
/// naming the line that removes it.
#[test]
fn ssh_builder_key_file_left_warns_with_rm() {
    let w = World::new();
    w.file(
        "/etc/ssh/authorized_keys/builder",
        "ssh-ed25519 AAAA\n",
        0o666,
    );
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let lines = lines_of(&out, "ssh");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("! ssh: "), "{lines:?}");
    assert!(
        lines[0].contains("sudo rm -f /etc/ssh/authorized_keys/builder"),
        "{lines:?}"
    );
}

/// The driver user: today's checks, and `@127.0.0.1`, `@::1` and `@localhost` with no warning.
#[test]
fn ssh_driver_from_localhost_only() {
    let mut w = World::new();
    w.runner.inner.answer(
        "/usr/sbin/sshd -T",
        0,
        "listenaddress 0.0.0.0:22\nauthenticationmethods publickey,keyboard-interactive\nallowusers admin driver@127.0.0.1 driver@::1 driver@localhost\n",
    );
    let lines = w.row("ssh");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("✓ ssh"), "{lines:?}");

    w.runner.inner.answer(
        "/usr/sbin/sshd -T",
        0,
        "listenaddress 0.0.0.0:22\nauthenticationmethods publickey,keyboard-interactive\nallowusers admin\nallowusers driver\n",
    );
    let (out, failed) = w.rows();
    assert!(!failed, "a driver warning only: {out}");
    let lines = lines_of(&out, "ssh");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("! ssh: "), "{lines:?}");
    assert!(lines[0].contains("allowusers driver "), "{lines:?}");
    assert!(lines[0].contains("driver@127.0.0.1"), "{lines:?}");
}

#[test]
fn ssh_no_allowusers_warns_for_the_driver() {
    let mut w = World::new();
    w.runner.inner.answer(
        "/usr/sbin/sshd -T",
        0,
        "listenaddress 0.0.0.0:22\nauthenticationmethods publickey,keyboard-interactive\n",
    );
    let lines = w.row("ssh");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("! ssh: sshd has no AllowUsers, so driver"),
        "{lines:?}"
    );
}

#[test]
fn ssh_methods_and_keys_file_warn() {
    let mut w = World::new();
    w.runner.inner.answer(
        "/usr/sbin/sshd -T",
        0,
        "listenaddress 0.0.0.0:22\nauthenticationmethods any\nallowusers driver@localhost\n",
    );
    w.runner.inner.answer(
        "/usr/sbin/sshd -T -C user=driver,addr=127.0.0.1,host=localhost",
        0,
        "authorizedkeysfile .ssh/authorized_keys\n",
    );
    let lines = w.row("ssh");
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains("publickey,keyboard-interactive"),
        "{lines:?}"
    );
    assert!(lines[1].contains("driver"), "{lines:?}");
    assert!(
        lines[1].contains("/etc/ssh/authorized_keys/%u"),
        "{lines:?}"
    );
}

#[test]
fn ssh_keys_file_link_warns_unfollowed() {
    let w = World::new();
    w.file("/etc/target-file", "x", 0o644);
    fs::remove_file(w.at("/etc/ssh/authorized_keys/driver")).unwrap();
    symlink(
        w.at("/etc/target-file"),
        w.at("/etc/ssh/authorized_keys/driver"),
    )
    .unwrap();
    let lines = w.row("ssh");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("/etc/ssh/authorized_keys/driver is a link"),
        "{lines:?}"
    );
    assert!(!lines[0].contains("target-file"), "{lines:?}");
}

#[test]
fn credential_file_0644_fails() {
    let w = World::new();
    w.chmod(&format!("{CREDS}/gh-token"), 0o644);
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].contains(&format!("{CREDS}/gh-token has mode 0644")),
        "{out}"
    );
    assert!(
        lines[0].contains(&format!("sudo chmod 600 {CREDS}/gh-token")),
        "{out}"
    );
}

#[test]
fn credential_link_fails() {
    let w = World::new();
    w.file("/var/lib/elsewhere-token", "SECRET", 0o600);
    fs::remove_file(w.at(&format!("{CREDS}/claude-token"))).unwrap();
    symlink(
        w.at("/var/lib/elsewhere-token"),
        w.at(&format!("{CREDS}/claude-token")),
    )
    .unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "credential files");
    assert!(
        lines[0].contains(&format!("{CREDS}/claude-token is a link")),
        "{out}"
    );
    assert!(!out.contains("elsewhere"), "{out}");
    assert!(!out.contains("SECRET"), "{out}");
}

#[test]
fn credential_missing_and_empty_fail() {
    let w = World::new();
    fs::remove_file(w.at(&format!("{CREDS}/ssh/blazor"))).unwrap();
    w.file(&format!("{CREDS}/gh-token"), "", 0o600);
    let lines = w.row("credential files");
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains(&format!("{CREDS}/gh-token is empty")))
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains(&format!("{CREDS}/ssh/blazor does not exist")))
    );
}

#[test]
fn credential_ssh_folder_mode_fails() {
    let w = World::new();
    w.chmod(&format!("{CREDS}/ssh"), 0o755);
    let lines = w.row("credential files");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("✗") && l.contains(&format!("{CREDS}/ssh has mode 0755"))),
        "{lines:?}"
    );
}

#[test]
fn credentials_dir_link_fails() {
    let w = World::new();
    // A full folder elsewhere, with healthy files: none of them is checked through the link.
    w.dir("/var/lib", 0o755);
    fs::rename(w.at(CREDS), w.at("/var/lib/elsewhere-creds")).unwrap();
    symlink(w.at("/var/lib/elsewhere-creds"), w.at(CREDS)).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].starts_with(&format!("✗ credential files: {CREDS} is a link")),
        "{out}"
    );
    assert!(lines[0].contains("no credential file was checked"), "{out}");
    assert!(!out.contains("elsewhere"), "{out}");
}

#[test]
fn credentials_dir_0755_fails() {
    let w = World::new();
    w.chmod(CREDS, 0o755);
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].contains(&format!("{CREDS} has mode 0755; it must be 0710"))
            && lines[0].contains("sudo factoryctl init credentials m39"),
        "{out}"
    );
}

#[test]
fn credentials_dir_not_root_fails() {
    let w = World::new();
    let other = nix::unistd::getuid().as_raw() + 1;
    let (out, failed) = w.rows_owned_by(other);
    assert!(failed);
    let me = nix::unistd::getuid().as_raw();
    assert!(
        lines_of(&out, "credential files")
            .iter()
            .any(|l| l.contains(&format!(
                "{CREDS} is owned by user id {me}, not root. Run: sudo chown root:root {CREDS}"
            ))),
        "{out}"
    );
}

#[test]
fn credentials_parent_builder_owned_fails() {
    // A parent of another user's, mode 0700: the driver half sees only Permission denied, so
    // this row must name it.
    let w = World::new();
    w.chmod(PARENT, 0o710);
    let other = nix::unistd::getuid().as_raw() + 1;
    let (out, failed) = w.rows_owned_by(other);
    assert!(failed);
    let me = nix::unistd::getuid().as_raw();
    assert!(
        lines_of(&out, "credential files")
            .iter()
            .any(|l| l.contains(&format!(
                "{PARENT} is owned by user id {me}, not root, so its owner could replace the \
             build's credentials. Run: sudo chown root:root {PARENT}"
            ))),
        "{out}"
    );
}

#[test]
fn credentials_parent_group_writable_fails() {
    let w = World::new();
    w.chmod(PARENT, 0o775);
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].contains(&format!("{PARENT} has mode 0775; it must be 0710"))
            && lines[0].contains(&format!("sudo chmod 710 {PARENT}")),
        "{out}"
    );
}

#[test]
fn credentials_parent_0755_fails() {
    let w = World::new();
    w.chmod(PARENT, 0o755);
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].starts_with("✗ credential files: ")
            && lines[0].contains(&format!("{PARENT} has mode 0755; it must be 0710"))
            && lines[0].contains(&format!("sudo chmod 710 {PARENT}")),
        "{out}"
    );
}

#[test]
fn credentials_parent_0710_passes() {
    let w = World::new();
    w.chmod(PARENT, 0o710);
    let (out, _) = w.rows();
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(lines[0].starts_with("✓ credential files: "), "{out}");
}

/// D10: an old 0700 folder (or any mode but 0710) fails, naming the new mode and group.
#[test]
fn credentials_folders_0700_fail_naming_the_new_mode() {
    for p in [PARENT, CREDS, &format!("{CREDS}/ssh")] {
        let w = World::new();
        w.chmod(p, 0o700);
        let (out, failed) = w.rows();
        assert!(failed, "{out}");
        let lines = lines_of(&out, "credential files");
        assert!(
            lines.iter().any(|l| l.starts_with("✗")
                && l.contains(&format!("{p} has mode 0700; it must be 0710"))
                && l.contains("sudo factoryctl init credentials m39")),
            "{out}"
        );
    }
}

/// D10: the group must be factoryctl-drivers, whichever folder.
#[test]
fn credentials_folders_wrong_group_fail() {
    // Every folder has the test's group here, so the first problem named is the parent's, then
    // the build folder's (ssh/ is not reached through a folder that failed).
    for p in [PARENT, CREDS] {
        let mut w = World::new();
        // The files have the test's group; make factoryctl-drivers another gid.
        let me = nix::unistd::getgid().as_raw();
        w.users.groups.retain(|g| g.0 != "factoryctl-drivers");
        w.users
            .groups
            .push(("factoryctl-drivers".into(), me + 1, vec!["driver".into()]));
        let (out, failed) = w.rows();
        assert!(failed, "{p}: {out}");
        let lines = lines_of(&out, "credential files");
        assert!(
            lines.iter().any(|l| l.starts_with("✗")
                && l.contains(&format!("{p} has the group"))
                && l.contains("it must be factoryctl-drivers")),
            "{p}: {out}"
        );
    }
}

#[test]
fn listed_credential_missing_fails() {
    let w = World::new();
    fs::remove_file(w.at(&format!("{CREDS}/gh-token"))).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].contains(&format!("{CREDS}/gh-token does not exist"))
            && lines[0].contains(&format!(
                "sudo install -m 0600 -o root -g root /dev/stdin {CREDS}/gh-token"
            )),
        "{out}"
    );
}

#[test]
fn unlisted_credential_warns() {
    let w = World::new();
    w.file(&format!("{CREDS}/old-token"), "x", 0o600);
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].starts_with("! credential files: ") && lines[0].contains("old-token"),
        "{out}"
    );
}

#[test]
fn ssh_alias_file_checked() {
    // `ssh-blazor` is listed in the config; `ssh/blazor` at 0600 passes.
    let w = World::new();
    let (out, _) = w.rows();
    let lines = lines_of(&out, "credential files");
    assert!(
        lines[0].starts_with("✓ credential files: ") && lines[0].contains("ssh/blazor"),
        "{out}"
    );
    // At 0644 it fails, naming it.
    w.chmod(&format!("{CREDS}/ssh/blazor"), 0o644);
    let (out, failed) = w.rows();
    assert!(failed);
    assert!(
        lines_of(&out, "credential files")
            .iter()
            .any(|l| l.contains(&format!("{CREDS}/ssh/blazor has mode 0644"))),
        "{out}"
    );
}

#[test]
fn credential_extra_entry_warns() {
    let w = World::new();
    w.file(&format!("{CREDS}/old-token"), "x", 0o600);
    w.file(&format!("{CREDS}/ssh/other"), "x", 0o600);
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let lines = lines_of(&out, "credential files");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(lines[0].starts_with("! credential files: "), "{out}");
    assert!(
        lines[0].contains("old-token") && lines[0].contains("ssh/other"),
        "{out}"
    );
}

#[test]
fn credential_content_never_printed() {
    // Every row that touches a credential, failing or not: the content is never printed.
    let mut w = World::new();
    w.chmod(&format!("{CREDS}/claude-token"), 0o644);
    w.token_age_days(400);
    w.runner.gpg = Some(Ran {
        code: Some(2),
        stdout: String::new(),
        stderr: "gpg: no valid OpenPGP data found.\n".into(),
    });
    let (out, _) = w.rows();
    assert!(!out.contains("SECRET"), "{out}");
    assert!(!out.contains("sk-ant"), "{out}");
}

#[test]
fn token_old_warns() {
    let w = World::new();
    w.token_age_days(340);
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let lines = lines_of(&out, "claude token age");
    assert_eq!(lines.len(), 1, "{out}");
    let date = (w.now - Duration::days(340)).date().to_string();
    assert!(lines[0].starts_with("! claude token age: "), "{out}");
    assert!(lines[0].contains(&date), "{out}");
    assert!(
        lines[0].contains("renew it with claude setup-token"),
        "{out}"
    );
    assert_eq!(TOKEN_WARN_DAYS, 330);
}

#[test]
fn token_young_passes() {
    let w = World::new();
    let lines = w.row("claude token age");
    let date = (w.now - Duration::days(10)).date().to_string();
    assert_eq!(
        lines,
        [format!("✓ claude token age: written {date}, 10 days ago")]
    );
}

#[test]
fn signing_expired_fails() {
    let mut w = World::new();
    let past = (w.now - Duration::days(1)).unix_timestamp().to_string();
    w.runner.gpg = Some(ok(&gpg_line(&past)));
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "signing key");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(lines[0].starts_with("✗ signing key: "), "{out}");
    assert!(lines[0].contains("expired"), "{out}");
}

#[test]
fn signing_expiring_warns() {
    let mut w = World::new();
    let soon = (w.now + Duration::days(10)).unix_timestamp().to_string();
    w.runner.gpg = Some(ok(&gpg_line(&soon)));
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let lines = lines_of(&out, "signing key");
    assert!(lines[0].starts_with("! signing key: "), "{out}");
    assert!(lines[0].contains("expires on"), "{out}");
}

#[test]
fn signing_no_expiry_passes() {
    let mut w = World::new();
    w.runner.gpg = Some(ok(&gpg_line("")));
    assert_eq!(w.row("signing key"), ["✓ signing key: no expiry"]);
}

#[test]
fn signing_pub_record_passes() {
    let mut w = World::new();
    w.runner.gpg = Some(ok(
        "pub:-:255:22:89EC5F8E8501265F:1795571564:::-:::scSC:::::ed25519:::0:\n",
    ));
    assert_eq!(w.row("signing key"), ["✓ signing key: no expiry"]);
}

#[test]
fn signing_no_key_fails() {
    let mut w = World::new();
    w.runner.gpg = Some(ok(""));
    let lines = w.row("signing key");
    assert!(
        lines[0].starts_with("✗ signing key: gpg lists no key in"),
        "{lines:?}"
    );
    let dirs = w.runner.homedirs.lock().unwrap().clone();
    assert!(dirs.iter().all(|d| !d.exists()));
}

#[test]
fn signing_key_link_is_not_given_to_gpg() {
    let w = World::new();
    w.file("/var/lib/other-key", "SECRET", 0o600);
    fs::remove_file(w.at(&format!("{CREDS}/signing-key"))).unwrap();
    symlink(
        w.at("/var/lib/other-key"),
        w.at(&format!("{CREDS}/signing-key")),
    )
    .unwrap();
    let (out, _) = w.rows();
    // The credential files row names the link; the signing key row does not look at it.
    assert!(
        lines_of(&out, "credential files")
            .iter()
            .any(|l| l.contains("signing-key is a link")),
        "{out}"
    );
    assert_eq!(
        lines_of(&out, "signing key"),
        ["! signing key: not checked (see credential files)"],
        "{out}"
    );
    assert!(!out.contains("other-key"), "{out}");
    assert!(w.runner.homedirs.lock().unwrap().is_empty());
}

/// gpg reads the signing key, and the token's age is read, only when nobody but root can have
/// put the file there: a key that is 0644, a credentials folder that is a link, or a parent
/// group or others can write, and neither row looks; gpg is never run.
#[test]
fn credentials_not_root_only_are_not_looked_at() {
    type Setup = fn(&World);
    let rows: [(&str, Setup); 3] = [
        ("the key is 0644", |w| {
            w.chmod(&format!("{CREDS}/signing-key"), 0o644)
        }),
        ("the folder is a link", |w| {
            w.dir("/var", 0o755);
            fs::rename(w.at(CREDS), w.at("/var/creds")).unwrap();
            symlink(w.at("/var/creds"), w.at(CREDS)).unwrap();
        }),
        ("the parent is group-writable", |w| w.chmod(PARENT, 0o775)),
    ];
    for (case, setup) in rows {
        let w = World::new();
        setup(&w);
        let (out, failed) = w.rows();
        assert!(failed, "{case}: {out}");
        assert_eq!(
            lines_of(&out, "signing key"),
            ["! signing key: not checked (see credential files)"],
            "{case}: {out}"
        );
        if case != "the key is 0644" {
            assert_eq!(
                lines_of(&out, "claude token age"),
                ["! claude token age: not checked (see credential files)"],
                "{case}: {out}"
            );
        }
        assert!(
            w.runner.homedirs.lock().unwrap().is_empty(),
            "{case}: gpg was run"
        );
        assert!(
            !w.runner
                .inner
                .calls()
                .iter()
                .any(|c| c.starts_with("/usr/bin/gpg")),
            "{case}"
        );
    }
}

#[test]
fn cron_allowed_fails() {
    let w = World::new();
    fs::remove_file(w.at("/etc/cron.deny")).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "cron and at");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(lines[0].starts_with("✗ cron and at: "), "{out}");
    assert!(
        lines[0].contains("echo builder | sudo tee -a /etc/cron.deny"),
        "{out}"
    );
}

#[test]
fn cron_denied_by_deny_passes() {
    let w = World::new();
    assert_eq!(
        w.row("cron and at"),
        ["✓ cron and at: builder can use neither"]
    );
}

#[test]
fn cron_allow_without_user_passes() {
    let w = World::new();
    fs::remove_file(w.at("/etc/cron.deny")).unwrap();
    w.file("/etc/cron.allow", "root\n", 0o644);
    assert_eq!(
        w.row("cron and at"),
        ["✓ cron and at: builder can use neither"]
    );
}

#[test]
fn cron_allow_with_user_fails() {
    let w = World::new();
    w.file("/etc/cron.allow", "root\nbuilder\n", 0o644);
    let lines = w.row("cron and at");
    assert!(lines[0].contains("/etc/cron.allow"), "{lines:?}");
    assert!(lines[0].starts_with("✗"), "{lines:?}");
}

#[test]
fn cron_not_installed_counts_as_denied() {
    let w = World::new();
    fs::remove_file(w.at("/etc/cron.deny")).unwrap();
    fs::remove_file(w.at("/usr/bin/crontab")).unwrap();
    assert_eq!(
        w.row("cron and at"),
        ["✓ cron and at: builder can use neither"]
    );
}

#[test]
fn at_neither_file_passes() {
    let w = World::new();
    fs::remove_file(w.at("/etc/at.deny")).unwrap();
    assert_eq!(
        w.row("cron and at"),
        ["✓ cron and at: builder can use neither"]
    );
}

#[test]
fn at_deny_without_user_fails() {
    let w = World::new();
    w.file("/etc/at.deny", "nobody\n", 0o640);
    let lines = w.row("cron and at");
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("✗ cron and at: "), "{lines:?}");
    assert!(
        lines[0].contains("echo builder | sudo tee -a /etc/at.deny"),
        "{lines:?}"
    );
}

#[test]
fn real_home_differs_warns() {
    let w = World::new();
    w.file(&format!("{HOME}/.gitconfig"), "[user]\n\tname = x\n", 0o644);
    w.file(
        &format!("{HOME}/.config/gh/config.yml"),
        "git_protocol: ssh\n",
        0o644,
    );
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    let lines = lines_of(&out, "real home");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(lines[0].starts_with("! real home: "), "{out}");
    assert!(
        lines[0].contains(&format!("{HOME}/.gitconfig (differs from the template)")),
        "{out}"
    );
    assert!(
        lines[0].contains(&format!("{HOME}/.config/gh (not in the template)")),
        "{out}"
    );
    assert!(
        lines[0].contains("an interactive login as builder sees them; no session does"),
        "{out}"
    );
}

#[test]
fn real_home_same_passes() {
    let w = World::new();
    // A folder the same in both, with only the modes the install normalises differing.
    w.file(&format!("{TEMPLATE}/.config/git/ignore"), "*.swp\n", 0o644);
    w.file(&format!("{HOME}/.config/git/ignore"), "*.swp\n", 0o600);
    w.chmod(&format!("{HOME}/.config/git"), 0o700);
    assert_eq!(w.row("real home"), ["✓ real home"]);
}

#[test]
fn real_home_missing_passes() {
    let mut w = World::new();
    w.users = users_with(Path::new("/home/nobody-here"));
    assert_eq!(w.row("real home"), ["✓ real home"]);
}

#[test]
fn real_home_link_not_followed() {
    let w = World::new();
    w.file("/etc/secret-target", "SECRET", 0o644);
    symlink(
        w.at("/etc/secret-target"),
        w.at(&format!("{HOME}/.claude.json")),
    )
    .unwrap();
    let (out, _) = w.rows();
    let lines = lines_of(&out, "real home");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].contains(&format!("{HOME}/.claude.json (a link")),
        "{out}"
    );
    assert!(!out.contains("SECRET"), "{out}");
    assert!(!out.contains("secret-target"), "{out}");
}

#[test]
fn real_home_parent_link_not_followed() {
    let w = World::new();
    w.dir("/etc/elsewhere/gh", 0o755);
    w.file("/etc/elsewhere/gh/hosts.yml", "SECRET", 0o644);
    symlink(w.at("/etc/elsewhere"), w.at(&format!("{HOME}/.config"))).unwrap();
    let (out, _) = w.rows();
    let lines = lines_of(&out, "real home");
    assert!(
        lines[0].contains(&format!("{HOME}/.config/gh (a link")),
        "{out}"
    );
    assert!(
        !out.contains("SECRET") && !out.contains("elsewhere"),
        "{out}"
    );
}

#[test]
fn gpg_homedir_under_root_when_safe_else_tmp() {
    // /root a folder of root's, closed to group and others: the folder is made there.
    let w = World::new();
    w.dir("/root", 0o700);
    let _ = w.rows();
    // /root writable by others: never used; /tmp instead.
    w.chmod("/root", 0o777);
    let _ = w.rows();
    // /root a link: never followed; /tmp instead.
    fs::remove_dir(w.at("/root")).unwrap();
    w.dir("/elsewhere", 0o700);
    symlink(w.at("/elsewhere"), w.at("/root")).unwrap();
    let _ = w.rows();
    let parents: Vec<PathBuf> = w
        .runner
        .homedirs
        .lock()
        .unwrap()
        .iter()
        .map(|d| d.parent().unwrap().to_path_buf())
        .collect();
    assert_eq!(parents, [w.at("/root"), w.at("/tmp"), w.at("/tmp")]);
}

#[test]
fn real_home_under_a_link_not_followed() {
    // The home's own path holds a link (a folder above the home): nothing under it is read.
    let mut w = World::new();
    w.file(
        &format!("{HOME}/.gitconfig"),
        "[user]\n\tname = SECRET\n",
        0o644,
    );
    symlink(w.at("/home"), w.at("/linkedhome")).unwrap();
    w.users = users_with(Path::new("/linkedhome/builder"));
    let (out, _) = w.rows();
    let lines = lines_of(&out, "real home");
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].starts_with(
            "! real home: /linkedhome/builder cannot be opened without following a link"
        ),
        "{out}"
    );
    assert!(!out.contains("SECRET"), "{out}");
}

// ---- a program is checked before it runs ----

/// A program the build user could have replaced (here group-writable) is never run as root:
/// its row says it was not run (the ssh row too: the build user is then not proved turned
/// away), and the runner records no call.
#[test]
fn unverified_programs_are_not_run() {
    for (program, row, mark) in [
        ("/usr/bin/sudo", "sudo", "✗"),
        ("/usr/sbin/sshd", "ssh", "✗"),
        ("/usr/bin/gpg", "signing key", "✗"),
    ] {
        let w = World::new();
        w.chmod(program, 0o775);
        let lines = w.row(row);
        assert!(
            lines.iter().any(
                |l| l.starts_with(&format!("{mark} {row}: {program} was not run: "))
                    && l.contains("mode 0775")
            ),
            "{lines:?}"
        );
        let mut calls = w.runner.inner.calls();
        calls.extend(
            w.runner
                .homedirs
                .lock()
                .unwrap()
                .iter()
                .map(|_| "/usr/bin/gpg ".to_string()),
        );
        assert!(
            !calls.iter().any(|c| c.starts_with(&format!("{program} "))),
            "{program} was run: {calls:?}"
        );
    }
}

/// A missing build folder: the fix is `init credentials`, never the old 0700 `install -d`.
#[test]
fn credentials_dir_missing_names_init_credentials() {
    let w = World::new();
    fs::remove_dir_all(w.at(CREDS)).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    let lines = lines_of(&out, "credential files");
    assert!(
        lines
            .iter()
            .any(|l| l.contains(&format!("{CREDS} does not exist"))
                && l.contains("sudo factoryctl init credentials m39")
                && !l.contains("install -d")),
        "{out}"
    );
}

// `gpg --with-colons --show-keys` of a secret key export (gpg 2.4.7, recorded): a primary that
// certifies (`cSC`, no signing of its own) and signing subkeys (`ssb` ... `s`). Times are the
// test's, in the fields where gpg writes them.
fn primary(validity: &str, expiry: &str) -> String {
    format!(
        "sec:{validity}:255:22:26CDC170D33D05A0:1795812828:{expiry}::u:::cSC:::::ed25519:::0:\nfpr:::::::::B373E652A4B4E2AE91FF642A26CDC170D33D05A0:\nuid:u::::1795812828::531F78EF29C64193253D34BEFB1E2049F5A4A492::Test <t@example.invalid>::::::::::0:\n"
    )
}

fn subkey(validity: &str, expiry: &str) -> String {
    format!(
        "ssb:{validity}:255:22:AAC38EAE07020433:1795812828:{expiry}:::::s:::::ed25519::\nfpr:::::::::07DAF69FA93B2E163AE7A755AAC38EAE07020433:\n"
    )
}

#[test]
fn signing_subkeys_table() {
    let ts = |w: &World, days: i64| (w.now + Duration::days(days)).unix_timestamp().to_string();
    // (name, listing, mark, text the row holds)
    type Row = (
        &'static str,
        Box<dyn Fn(&World) -> String>,
        &'static str,
        &'static str,
    );
    let rows: Vec<Row> = vec![
        (
            "a revoked primary",
            Box::new(|_| primary("r", "") + &subkey("u", "")),
            "✗",
            "revoked",
        ),
        (
            "a revoked primary by a rev record",
            Box::new(|_| primary("u", "") + "rev:::::::::::::::\n" + &subkey("u", "")),
            "✗",
            "revoked",
        ),
        (
            "the only signing subkey revoked",
            Box::new(|_| primary("u", "") + &subkey("r", "")),
            "✗",
            "revoked or expired",
        ),
        (
            "the only signing subkey revoked by a rev record",
            Box::new(|_| primary("u", "") + &subkey("u", "") + "rev:::::::::::::::\n"),
            "✗",
            "revoked or expired",
        ),
        (
            "the only signing subkey expired",
            Box::new(move |w| primary("u", "") + &subkey("e", &ts(w, -3))),
            "✗",
            "expired on",
        ),
        (
            "an expired subkey and a valid one",
            Box::new(move |w| {
                primary("u", "") + &subkey("e", &ts(w, -3)) + &subkey("u", &ts(w, 400))
            }),
            "✓",
            "expires ",
        ),
        (
            "a revoked subkey and a valid one with no expiry",
            Box::new(|_| primary("u", "") + &subkey("r", "") + &subkey("u", "")),
            "✓",
            "no expiry",
        ),
        (
            "the primary expires before the subkey",
            Box::new(move |w| primary("u", &ts(w, 10)) + &subkey("u", &ts(w, 400))),
            "!",
            "expires on",
        ),
        (
            "the subkey expires before the primary",
            Box::new(move |w| primary("u", &ts(w, 500)) + &subkey("u", &ts(w, 10))),
            "!",
            "in 9 days",
        ),
        (
            "an expired primary",
            Box::new(move |w| primary("e", &ts(w, -1)) + &subkey("u", &ts(w, 400))),
            "✗",
            "expired on",
        ),
        (
            "no key that can sign",
            Box::new(|_| primary("u", "")),
            "✗",
            "no key that can sign",
        ),
        (
            "a subkey that cannot sign",
            Box::new(|_| {
                primary("u", "") + "ssb:u:255:18:1111111111111111:1795812828::::::e:::::cv25519::\n"
            }),
            "✗",
            "no key that can sign",
        ),
    ];
    let mut failures = Vec::new();
    for (name, listing, mark, want) in rows {
        let mut w = World::new();
        w.runner.gpg = Some(ok(&listing(&w)));
        let lines = w.row("signing key");
        let line = lines.first().cloned().unwrap_or_default();
        if !line.starts_with(&format!("{mark} signing key: ")) || !line.contains(want) {
            failures.push(format!("{name}: {line}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ---- the journal namespace factoryctl (0.3.0, #94) ----

#[test]
fn journal_socket_rows() {
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, &str)> = vec![
        (
            "a socket missing",
            |w| fs::remove_file(w.at(&format!("{SOCKET_DIR}/socket"))).unwrap(),
            "/run/systemd/journal.factoryctl/socket is not there",
        ),
        (
            "the folder missing",
            |w| fs::remove_dir_all(w.at(SOCKET_DIR)).unwrap(),
            "Run: sudo factoryctl init tool if its journal drop-in is missing, otherwise sudo \
             systemctl daemon-reload; then sudo systemctl enable --now \
             systemd-journald@factoryctl.socket",
        ),
        (
            "others may write",
            |w| w.chmod(&format!("{SOCKET_DIR}/dev-log"), 0o666),
            "/run/systemd/journal.factoryctl/dev-log is mode 0666",
        ),
        (
            "the group may write",
            |w| w.chmod(&format!("{SOCKET_DIR}/stdout"), 0o660),
            "SocketMode=0600",
        ),
        (
            "not a socket",
            |w| {
                fs::remove_file(w.at(&format!("{SOCKET_DIR}/socket"))).unwrap();
                w.file(&format!("{SOCKET_DIR}/socket"), "", 0o600);
            },
            "is not a socket",
        ),
        (
            "others may use the varlink socket",
            |w| w.chmod(&format!("{SOCKET_DIR}/io.systemd.journal"), 0o666),
            "/run/systemd/journal.factoryctl/io.systemd.journal is mode 0666",
        ),
        (
            "the varlink socket's fix",
            |w| w.chmod(&format!("{SOCKET_DIR}/io.systemd.journal"), 0o660),
            "sudo systemctl restart systemd-journald-varlink@factoryctl.socket",
        ),
        (
            "the varlink socket not a socket",
            |w| {
                fs::remove_file(w.at(&format!("{SOCKET_DIR}/io.systemd.journal"))).unwrap();
                w.file(&format!("{SOCKET_DIR}/io.systemd.journal"), "", 0o600);
            },
            "/run/systemd/journal.factoryctl/io.systemd.journal is not a socket",
        ),
    ];
    for (name, spoil, says) in rows {
        let w = World::new();
        spoil(&w);
        let (out, failed) = w.rows();
        assert!(failed, "{name}: {out}");
        let lines = lines_of(&out, "journal socket");
        assert!(
            lines.iter().any(|l| l.starts_with('✗') && l.contains(says)),
            "{name}: {out}"
        );
    }
    // Another owner: not root's.
    let w = World::new();
    let (out, _) = w.rows_owned_by(nix::unistd::getuid().as_raw() + 1);
    assert!(
        lines_of(&out, "journal socket")
            .iter()
            .any(|l| l.starts_with('✗') && l.contains("not root's")),
        "{out}"
    );
}

/// The varlink socket's unit starts with the namespace's journald, on its first use (#130): until
/// then there is no file, and nothing to open.
#[test]
fn journal_varlink_socket_absent_passes() {
    let w = World::new();
    fs::remove_file(w.at(&format!("{SOCKET_DIR}/io.systemd.journal"))).unwrap();
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    assert!(
        lines_of(&out, "journal socket")
            .iter()
            .all(|l| l.starts_with('✓')),
        "{out}"
    );
}

#[test]
fn journal_settings_missing_fail() {
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, &str)> = vec![
        (
            "no namespace file",
            |w| fs::remove_file(w.at(NAMESPACE)).unwrap(),
            "sudo factoryctl init tool",
        ),
        (
            "not kept on disk",
            |w| {
                let text = healthy_namespace().replace("Storage=persistent", "Storage=volatile");
                w.file(NAMESPACE, &text, 0o644);
            },
            "Storage=persistent",
        ),
        (
            "no new file each day",
            |w| {
                let text = healthy_namespace().replace("MaxFileSec=1day\n", "");
                w.file(NAMESPACE, &text, 0o644);
            },
            "MaxFileSec=1day",
        ),
        (
            "a limit gone",
            |w| {
                let text = healthy_namespace().replace("SystemMaxUse=64M\n", "");
                w.file(NAMESPACE, &text, 0o644);
            },
            "SystemMaxUse",
        ),
        (
            "no file count",
            |w| {
                let text: String = healthy_namespace()
                    .lines()
                    .filter(|l| !l.starts_with("SystemMaxFiles="))
                    .map(|l| format!("{l}\n"))
                    .collect();
                w.file(NAMESPACE, &text, 0o644);
            },
            "SystemMaxFiles",
        ),
        (
            "writable by others",
            |w| w.chmod(NAMESPACE, 0o666),
            "sudo chmod go-w",
        ),
        (
            "a drop-in folder",
            |w| w.dir("/etc/systemd/journald@factoryctl.conf.d", 0o755),
            "/etc/systemd/journald@factoryctl.conf.d",
        ),
        (
            "the server's limits unreadable",
            |w| {
                w.file(NAMESPACE, &healthy_namespace(), 0o644);
                // Scripted below.
            },
            "",
        ),
    ];
    for (name, spoil, says) in rows {
        let mut w = World::new();
        spoil(&w);
        if name == "the server's limits unreadable" {
            w.runner
                .inner
                .answer(CAT_CMD, 0, "[Journal]\nSystemMaxUse=plenty\n");
        }
        let (out, failed) = w.rows();
        assert!(failed, "{name}: {out}");
        let lines = lines_of(&out, "journal settings");
        let says = if says.is_empty() {
            "SystemMaxUse=plenty"
        } else {
            says
        };
        assert!(
            lines.iter().any(|l| l.starts_with('✗') && l.contains(says)),
            "{name}: {out}"
        );
    }
}

/// The settings are no longer the stricter of the two: a warning naming `init tool`, and doctor
/// passes.
#[test]
fn journal_settings_no_longer_the_stricter_warn() {
    type Spoil = fn(&mut World);
    let rows: Vec<(&str, Spoil, &str)> = vec![
        (
            "the server's age shorter now",
            |w| {
                w.runner.inner.answer(
                    CAT_CMD,
                    0,
                    "[Journal]\nSystemMaxUse=2G\nMaxRetentionSec=7day\nSystemKeepFree=1G\n",
                )
            },
            "MaxRetentionSec",
        ),
        (
            "the tool's size changed",
            |w| {
                let text = common::TOOL_TOML.replace("max_megabytes = 64", "max_megabytes = 32");
                w.file(TOOL, &text, 0o644);
            },
            "SystemMaxUse",
        ),
        (
            "the file count changed by hand",
            |w| {
                let text: String = healthy_namespace()
                    .lines()
                    .map(|l| {
                        if l.starts_with("SystemMaxFiles=") {
                            "SystemMaxFiles=50\n".to_string()
                        } else {
                            format!("{l}\n")
                        }
                    })
                    .collect();
                w.file(NAMESPACE, &text, 0o644);
            },
            "SystemMaxFiles=50",
        ),
        (
            "the server's room kept free gone",
            |w| {
                w.runner.inner.answer(
                    CAT_CMD,
                    0,
                    "[Journal]\nSystemMaxUse=2G\nMaxRetentionSec=30day\n",
                )
            },
            "SystemKeepFree",
        ),
    ];
    for (name, spoil, says) in rows {
        let mut w = World::new();
        spoil(&mut w);
        let (out, failed) = w.rows();
        assert!(!failed, "{name}: {out}");
        let lines = lines_of(&out, "journal settings");
        assert!(
            lines.iter().any(|l| l.starts_with('!')
                && l.contains(says)
                && l.contains("sudo factoryctl init tool")),
            "{name}: {out}"
        );
    }
}

/// Ruling R21: a bad line in the tool config is named by its line and kind, its value never shown.
#[test]
fn journal_settings_never_repeat_a_bad_line() {
    let w = World::new();
    fs::write(w.at(TOOL), common::tool_toml_with_secret()).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert!(
        lines_of(&out, "journal settings")
            .iter()
            .any(|l| l.starts_with('✗') && l.contains("line 4, column 13")),
        "{out}"
    );
    assert!(!out.contains(common::SECRET), "{out}");
}

/// Without a valid tool config the settings cannot be compared: a failure naming `init tool`.
#[test]
fn journal_settings_without_the_tool_config_fail() {
    let w = World::new();
    fs::remove_file(w.at(TOOL)).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert!(
        lines_of(&out, "journal settings")
            .iter()
            .any(|l| l.starts_with('✗') && l.contains("sudo factoryctl init tool")),
        "{out}"
    );
}

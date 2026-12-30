//! The driver half's session-service rows (`doctor::service::driver_rows`) and the shared
//! probes (`doctor::probe`), under a temporary root with a scripted runner.

mod common;

use common::{FakeUsers, ScriptedRunner, healthy_users};
use factoryctl::commands::{ColorChoice, Style};
use factoryctl::config::BuildConfig;
use factoryctl::doctor::probe::{self, compare_versions};
use factoryctl::doctor::report::Report;
use factoryctl::doctor::service::driver_rows;
use factoryctl::doctor::sys::Sys;
use factoryctl::service::home::{SYSTEM_TOOLS, check_tool_owned_by};
use factoryctl::units::{render_service, render_socket};
use std::cmp::Ordering;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

const SOCKET_UNIT: &str = "/etc/systemd/system/factoryctl-session-m39.socket";
const SERVICE_UNIT: &str = "/etc/systemd/system/factoryctl-session-m39@.service";
const SOCKET: &str = "/run/factoryctl/session-m39.sock";
const CONFIG: &str = "/etc/factoryctl/builds/m39.toml";
const MANAGED: &str = "/etc/factoryctl/claude-code/m39/managed-settings.json";
const SETTINGS_DIR: &str = "/etc/factoryctl/claude-code/m39";
/// The server's own managed settings, which no session sees any more: `old settings` looks.
const SERVER_MANAGED: &str = "/etc/claude-code/managed-settings.json";
/// Run by the socket row; checked as every program is before it runs.
const SYSTEMCTL: &str = "/usr/bin/systemctl";
/// The build's own Claude Code (0.4.0, #86): `[sessions] claude_version`'s program, which the
/// session unit binds over `/usr/bin/claude`.
const PROGRAM: &str = "/opt/factoryctl/claude/2.1.330/usr/bin/claude";
const TOOLS: [&str; 6] = [
    "/usr/bin/claude",
    "/usr/bin/git",
    "/usr/bin/ssh",
    "/usr/bin/gh",
    "/usr/bin/gpg",
    "/usr/bin/sh",
];

/// docs/guard-hook.md's entry, plus the other keys the managed settings must hold.
const GOOD_MANAGED: &str = r#"{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "*",
        "hooks": [
          {
            "type": "command",
            "command": "/usr/bin/factoryctl guard m39",
            "timeout": 30,
            "onFailure": "block"
          }
        ]
      }
    ]
  },
  "allowManagedHooksOnly": true,
  "forceRemoteSettingsRefresh": true,
  "autoMemoryEnabled": false,
  "syncClaudeAiPlugins": false,
  "disableClaudeAiConnectors": true,
  "env": { "DISABLE_AUTOUPDATER": "1", "DISABLE_UPDATES": "1" },
  "allowManagedMcpServersOnly": true,
  "allowedMcpServers": [{ "serverName": "github" }],
  "enabledPlugins": { "superpowers@claude-plugins-official": true }
}"#;

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

const SERVER_LOCK: &str = "/run/factoryctl-drivers/server.lock";

fn all_ids() -> Vec<String> {
    ids(&[
        "claude-token",
        "gh-token",
        "signing-key",
        "ssh-blazor",
        "ssh-agents",
        "ssh-package-format",
        "ssh-provenance",
    ])
}

struct World {
    _cfg_dir: tempfile::TempDir,
    root: tempfile::TempDir,
    cfg: BuildConfig,
    users: FakeUsers,
    runner: ScriptedRunner,
    _listener: UnixListener,
}

impl World {
    /// A healthy server under a temporary root.
    fn new() -> World {
        let cfg_dir = tempfile::tempdir().unwrap();
        let cfg = common::fixture_build(cfg_dir.path());
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let mut users = healthy_users();
        // The socket a test binds gets the test's group: let that be factoryctl-drivers.
        let my_gid = nix::unistd::getgid().as_raw();
        users
            .groups
            .retain(|g| g.0 != "factoryctl-drivers" && g.1 != my_gid);
        users
            .groups
            .push(("factoryctl-drivers".into(), my_gid, vec!["driver".into()]));
        let at = |p: &str| root.path().join(p.trim_start_matches('/'));
        dirs(root.path(), "/run/factoryctl");
        let listener = UnixListener::bind(at(SOCKET)).unwrap();
        let mut w = World {
            _cfg_dir: cfg_dir,
            root,
            cfg,
            users,
            runner: ScriptedRunner::new(),
            _listener: listener,
        };
        w.chmod(SOCKET, 0o660);
        w.file(SOCKET_UNIT, &render_socket(&w.cfg).unwrap(), 0o644);
        w.install_service(&all_ids());
        w.dir("/etc/factoryctl/templates/m39", 0o755);
        w.file(
            "/etc/factoryctl/templates/m39/.gitconfig",
            "[user]\n",
            0o644,
        );
        w.dir("/etc/factoryctl/credentials/m39", 0o710);
        for t in TOOLS.iter().chain(&[SYSTEMCTL, PROGRAM]) {
            w.file(t, "\x7fELF\x02\x01\x01\0", 0o755);
        }
        w.file(MANAGED, GOOD_MANAGED, 0o644);
        w.file(CONFIG, common::FIXTURE, 0o644);
        w.file(
            "/etc/gitconfig",
            "[safe]\n\tbareRepository = explicit\n",
            0o644,
        );
        w.claude("2.1.330 (Claude Code)\n");
        w.runner.answer(
            "/usr/bin/systemctl is-enabled factoryctl-session-m39.socket",
            0,
            "enabled\n",
        );
        let git = w.git_argv();
        w.runner.answer(&git, 0, "explicit\n");
        // The server lock, as the package's tmpfiles.d makes it (choice 3, #80), free.
        w.dir("/run/factoryctl-drivers", 0o1770);
        w.file(SERVER_LOCK, "", 0o660);
        w
    }
    fn at(&self, p: &str) -> PathBuf {
        self.root.path().join(p.trim_start_matches('/'))
    }
    fn dir(&self, p: &str, mode: u32) {
        dirs(self.root.path(), p);
        self.chmod(p, mode);
    }
    fn file(&self, p: &str, body: &str, mode: u32) {
        dirs(
            self.root.path(),
            Path::new(p).parent().unwrap().to_str().unwrap(),
        );
        let _ = fs::remove_file(self.at(p));
        fs::write(self.at(p), body).unwrap();
        self.chmod(p, mode);
    }
    fn chmod(&self, p: &str, mode: u32) {
        fs::set_permissions(self.at(p), fs::Permissions::from_mode(mode)).unwrap();
    }
    fn rendered_service(&self, credentials: &[String]) -> String {
        render_service(
            &self.cfg,
            Path::new("/home/builder"),
            1002,
            1002,
            credentials,
        )
        .unwrap()
    }
    fn install_service(&self, credentials: &[String]) {
        self.file(SERVICE_UNIT, &self.rendered_service(credentials), 0o644);
    }
    /// What the build's program answers to `--version`.
    fn claude(&mut self, out: &str) {
        self.runner.answer(&format!("{PROGRAM} --version"), 0, out);
    }
    fn git_argv(&self) -> String {
        format!(
            "/usr/bin/git config --file {} --get safe.bareRepository",
            self.at("/etc/gitconfig").display()
        )
    }
    /// This build's `[guard] plugins`, in the config doctor is given and the installed one.
    fn plugins(&mut self, list: &[&str]) {
        self.cfg.plugins = list.iter().map(|p| p.to_string()).collect();
        self.file(CONFIG, &config_with_plugins(list), 0o644);
    }
    fn managed(&self, edit: impl FnOnce(&mut serde_json::Value)) {
        let mut v: serde_json::Value = serde_json::from_str(GOOD_MANAGED).unwrap();
        edit(&mut v);
        self.file(MANAGED, &serde_json::to_string_pretty(&v).unwrap(), 0o644);
    }
    fn rows(&self) -> (String, bool) {
        let env = |_: &str| None;
        let sys = Sys {
            root: self.root.path(),
            owner: nix::unistd::getuid().as_raw(),
            users: &self.users,
            runner: &self.runner,
            env: &env,
            now: time::OffsetDateTime::now_utc(),
            uid: 1001,
        };
        self.rows_on(&sys)
    }
    /// What the driver's own probe (the one `run` and the driver use) answers on this world.
    fn driver_probe(&self) -> Result<Option<String>, String> {
        let env = |_: &str| None;
        let sys = Sys {
            root: self.root.path(),
            owner: nix::unistd::getuid().as_raw(),
            users: &self.users,
            runner: &self.runner,
            env: &env,
            now: time::OffsetDateTime::now_utc(),
            uid: 1001,
        };
        factoryctl::driver::claude_version_in(&sys, Path::new(PROGRAM))
    }
    /// The `builds` row (0.4.0, #80) alone, with `in_progress` as the area in progress.
    fn builds(&self, in_progress: Result<Option<String>, String>) -> (String, bool) {
        let env = |_: &str| None;
        let sys = Sys {
            root: self.root.path(),
            owner: nix::unistd::getuid().as_raw(),
            users: &self.users,
            runner: &self.runner,
            env: &env,
            now: time::OffsetDateTime::now_utc(),
            uid: 1001,
        };
        let mut buf = Vec::new();
        let failed = {
            let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
            factoryctl::doctor::service::builds_row(
                &sys,
                &self.cfg,
                &|| in_progress.clone(),
                &mut r,
            );
            r.failed()
        };
        (String::from_utf8(buf).unwrap(), failed)
    }
    fn rows_on(&self, sys: &Sys) -> (String, bool) {
        let mut buf = Vec::new();
        let failed = {
            let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
            driver_rows(sys, &self.cfg, &mut r);
            r.failed()
        };
        (String::from_utf8(buf).unwrap(), failed)
    }
}

/// Every folder of `p` under `root`, made 0755 whatever the umask.
fn dirs(root: &Path, p: &str) {
    let mut cur = root.to_path_buf();
    for part in p.trim_start_matches('/').split('/') {
        cur.push(part);
        if !cur.exists() {
            fs::create_dir(&cur).unwrap();
            fs::set_permissions(&cur, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

const ROWS: [&str; 12] = [
    "builds apart",
    "server lock",
    "units",
    "socket",
    "template",
    "credentials folder",
    "tools",
    "claude version",
    "managed settings",
    "settings folder",
    "old settings",
    "git system config",
];

fn assert_pass(out: &str, name: &str) {
    let ok = out
        .lines()
        .any(|l| l == format!("✓ {name}") || l.starts_with(&format!("✓ {name}: ")));
    assert!(ok, "no ✓ {name} line in:\n{out}");
}

fn assert_fail(out: &str, name: &str, needles: &[&str]) {
    let prefix = format!("✗ {name}: ");
    let any = out
        .lines()
        .filter(|l| l.starts_with(&prefix))
        .any(|l| needles.iter().all(|n| l.contains(n)));
    assert!(any, "no ✗ {name} line with {needles:?} in:\n{out}");
}

fn assert_warn(out: &str, name: &str, needles: &[&str]) {
    let prefix = format!("! {name}: ");
    let any = out
        .lines()
        .filter(|l| l.starts_with(&prefix))
        .any(|l| needles.iter().all(|n| l.contains(n)));
    assert!(any, "no ! {name} line with {needles:?} in:\n{out}");
}

#[test]
fn healthy_world_passes_every_row() {
    let (out, failed) = World::new().rows();
    for name in ROWS {
        assert_pass(&out, name);
    }
    assert!(!failed, "{out}");
    assert!(!out.contains('✗') && !out.contains("! "), "{out}");
}

#[test]
fn units_pass() {
    let (out, _) = World::new().rows();
    assert_pass(&out, "units");
}

#[test]
fn units_differ_names_line() {
    let w = World::new();
    let rendered = w.rendered_service(&all_ids());
    let old = "Environment=PATH=/usr/local/bin:/usr/bin";
    let n = rendered.lines().position(|l| l == old).unwrap() + 1;
    let new = "Environment=PATH=/home/builder/bin:/usr/bin";
    w.file(SERVICE_UNIT, &rendered.replace(old, new), 0o644);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "units",
        &[
            "factoryctl-session-m39@.service",
            "the installed unit differs from what factoryctl renders for this config: reinstall \
             it with sudo factoryctl init units m39 (factoryctl setup prints how)",
        ],
    );
    assert!(
        out.contains(&format!("installed, line {n}: {new}")),
        "{out}"
    );
    assert!(out.contains(&format!("rendered, line {n}: {old}")), "{out}");
}

/// Task 10: an installed unit from before the namespace line fails `units`, naming the reinstall.
#[test]
fn unit_without_the_namespace_line_fails() {
    let w = World::new();
    let rendered = w.rendered_service(&all_ids());
    assert!(rendered.contains("RestrictNamespaces=~user\n"));
    let old = rendered.replace("RestrictNamespaces=~user\n", "");
    w.file(SERVICE_UNIT, &old, 0o644);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "units",
        &[
            "factoryctl-session-m39@.service",
            "sudo factoryctl init units m39",
        ],
    );
    assert!(out.contains(": RestrictNamespaces=~user"), "{out}");
}

/// Task 17: an installed unit without any one of the three lines that keep a session from user
/// managers, the system bus and other processes fails `units`, naming the line and the reinstall.
#[test]
fn unit_without_them_fails() {
    for line in [
        "TemporaryFileSystem=/run/user:ro\n",
        "InaccessiblePaths=-/run/dbus\n",
        "PrivatePIDs=yes\n",
    ] {
        let w = World::new();
        let rendered = w.rendered_service(&all_ids());
        assert!(rendered.contains(line), "{line}");
        w.file(SERVICE_UNIT, &rendered.replace(line, ""), 0o644);
        let (out, failed) = w.rows();
        assert!(failed, "{line}");
        assert_fail(
            &out,
            "units",
            &[
                "factoryctl-session-m39@.service",
                "sudo factoryctl init units m39",
            ],
        );
        assert!(
            out.contains(&format!(": {}", line.trim_end())),
            "{line}: {out}"
        );
    }
}

#[test]
fn unit_is_link_fails() {
    let w = World::new();
    w.file("/elsewhere/target-unit", "SECRET-UNIT-TEXT\n", 0o644);
    fs::remove_file(w.at(SERVICE_UNIT)).unwrap();
    symlink(w.at("/elsewhere/target-unit"), w.at(SERVICE_UNIT)).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "units",
        &["factoryctl-session-m39@.service", "a link"],
    );
    assert!(!out.contains("SECRET"), "{out}");
    assert!(!out.contains("elsewhere"), "{out}");
}

#[test]
fn unit_writable_by_group_fails() {
    let w = World::new();
    w.chmod(SOCKET_UNIT, 0o664);
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "units",
        &["factoryctl-session-m39.socket", "writable"],
    );
}

#[test]
fn unit_missing_fails() {
    let w = World::new();
    fs::remove_file(w.at(SOCKET_UNIT)).unwrap();
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "units",
        &["factoryctl-session-m39.socket", "does not exist"],
    );
}

#[test]
fn socket_mode_0666_fails() {
    let w = World::new();
    w.chmod(SOCKET, 0o666);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "socket", &["0666", "0660"]);
}

#[test]
fn socket_not_enabled_fails() {
    let mut w = World::new();
    w.runner.answer(
        "/usr/bin/systemctl is-enabled factoryctl-session-m39.socket",
        1,
        "disabled\n",
    );
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "socket",
        &[
            "disabled",
            "sudo systemctl enable --now factoryctl-session-m39.socket",
        ],
    );
}

#[test]
fn socket_missing_fails() {
    let w = World::new();
    fs::remove_file(w.at(SOCKET)).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "socket", &[SOCKET, "does not exist"]);
}

#[test]
fn template_writable_fails() {
    let w = World::new();
    w.chmod("/etc/factoryctl/templates/m39", 0o777);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "template", &["templates/m39", "writable"]);
}

/// `playwright browsers` (the owner, 2026-12-02): no row when `home.playwright_browsers_path` is
/// absent; with it, a pass for a folder all root's and not writable by group or others, and a
/// failure (with the fix) for anything in it a session could change, or a missing folder.
#[test]
fn playwright_browsers_row() {
    let (out, _) = World::new().rows();
    assert!(!out.contains("playwright browsers"), "{out}");
    let mut w = World::new();
    w.cfg.home.playwright_browsers_path = Some("/opt/ms-playwright".into());
    w.install_service(&all_ids());
    w.dir("/opt/ms-playwright/chromium-1", 0o755);
    w.file("/opt/ms-playwright/chromium-1/chrome", "x", 0o755);
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    assert!(
        out.lines()
            .any(|l| l == "✓ playwright browsers: /opt/ms-playwright"),
        "{out}"
    );
    // A link inside passes; a link out (an M39 move) fails, naming it (Fix round 2, I3).
    symlink("chrome", w.at("/opt/ms-playwright/chromium-1/shell")).unwrap();
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    w.dir("/home/builder/.cache/ms-playwright/chromium-1140", 0o755);
    symlink(
        w.at("/home/builder/.cache/ms-playwright/chromium-1140"),
        w.at("/opt/ms-playwright/chromium-1140"),
    )
    .unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "playwright browsers",
        &[
            "/opt/ms-playwright/chromium-1140 is a link to",
            "whose text leaves the folder",
        ],
    );
    fs::remove_file(w.at("/opt/ms-playwright/chromium-1140")).unwrap();
    w.chmod("/opt/ms-playwright/chromium-1/chrome", 0o757);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "playwright browsers",
        &[
            "/opt/ms-playwright/chromium-1/chrome is writable by group or others",
            "sudo chown -R root:root /opt/ms-playwright",
        ],
    );
    assert!(!out.contains(&w.root.path().display().to_string()), "{out}");
    fs::remove_dir_all(w.at("/opt/ms-playwright")).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "playwright browsers", &["does not exist"]);
}

#[test]
fn template_missing_fails() {
    let w = World::new();
    fs::remove_dir_all(w.at("/etc/factoryctl/templates/m39")).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "template", &["does not exist", "stage config m39"]);
}

#[test]
fn credentials_folder_0755_fails() {
    let w = World::new();
    w.chmod("/etc/factoryctl/credentials/m39", 0o755);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "credentials folder",
        &[
            "0755",
            "must be 0710",
            "sudo factoryctl init credentials m39",
        ],
    );
}

/// D10: the old 0700 is a failure now, and so is a folder in another group.
#[test]
fn credentials_folder_0700_fails() {
    let w = World::new();
    w.chmod("/etc/factoryctl/credentials/m39", 0o700);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "credentials folder",
        &[
            "0700",
            "must be 0710",
            "sudo factoryctl init credentials m39",
        ],
    );
}

#[test]
fn credentials_folder_wrong_group_fails() {
    let mut w = World::new();
    let me = nix::unistd::getgid().as_raw();
    w.users.groups.retain(|g| g.0 != "factoryctl-drivers");
    w.users
        .groups
        .push(("factoryctl-drivers".into(), me + 1, vec!["driver".into()]));
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "credentials folder",
        &["has the group", "must be factoryctl-drivers"],
    );
}

/// A folder above the credentials folder closed to the driver user (`/etc/factoryctl/credentials`
/// root `0700`, as the container test has it) is a warning naming the root half, never a `✗`
/// that would have the owner open it (found by the container test, plan 4a Task 9).
#[test]
fn credentials_folder_behind_a_closed_folder_warns() {
    if nix::unistd::getuid().is_root() {
        return; // root passes any folder's mode: nothing to show
    }
    let w = World::new();
    w.chmod("/etc/factoryctl/credentials", 0o000);
    let (out, failed) = w.rows();
    w.chmod("/etc/factoryctl/credentials", 0o755);
    assert!(!failed, "{out}");
    assert_warn(
        &out,
        "credentials folder",
        &[
            "/etc/factoryctl/credentials/m39 cannot be seen as driver (a folder above it is \
             closed to it); the root half checks it: sudo factoryctl doctor m39",
        ],
    );
    assert!(!out.contains("Fix its permissions"), "{out}");
    assert!(!out.contains("leave it so"), "{out}");
    let line = out
        .lines()
        .find(|l| l.starts_with("! credentials folder: "))
        .unwrap();
    assert!(!line.contains("  "), "a run of blanks in: {line}");
}

#[test]
fn credentials_folder_link_fails() {
    let w = World::new();
    fs::remove_dir(w.at("/etc/factoryctl/credentials/m39")).unwrap();
    w.dir("/elsewhere/creds", 0o700);
    symlink(
        w.at("/elsewhere/creds"),
        w.at("/etc/factoryctl/credentials/m39"),
    )
    .unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "credentials folder", &["a link"]);
    assert!(!out.contains("elsewhere"), "{out}");
}

#[test]
fn tool_group_writable_fails() {
    let w = World::new();
    w.chmod("/usr/bin/git", 0o775);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "tools", &["/usr/bin/git", "writable"]);
}

/// The row reads the build's own program (0.4.0, #86), not `/usr/bin/claude`: it passes only when
/// that program reports the build's `claude_version`, equal as a string; any other, older or
/// newer, fails naming both, the program and the step that unpacks it. A record left by 0.1.0's
/// `accept claude-version` is ignored and named with a `!`.
#[test]
fn claude_version_row_reads_the_builds_program() {
    let unpack = "factoryctl setup m39";
    let mut w = World::new();
    w.claude("2.1.200 (Claude Code)\n");
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "claude version",
        &["2.1.200", "2.1.330", PROGRAM, unpack],
    );

    w.claude("2.1.330 (Claude Code)\n");
    let (out, _) = w.rows();
    assert_pass(&out, "claude version");
    assert!(
        out.lines()
            .any(|l| l == format!("✓ claude version: 2.1.330 ({PROGRAM})")),
        "{out}"
    );
    assert!(!out.contains("! claude version"), "{out}");
    // The server's /usr/bin/claude is not asked its version: only the build's program is.
    assert!(
        !w.runner
            .calls()
            .iter()
            .any(|c| c == "/usr/bin/claude --version"),
        "{:?}",
        w.runner.calls()
    );

    // Newer than the build's version: a failure, not acceptance.
    w.claude("2.1.400 (Claude Code)\n");
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "claude version", &["2.1.400", "2.1.330", unpack]);
    assert!(!out.contains("accept claude-version <"), "{out}");

    // An old acceptance record for it: still a failure, and a `!` naming the record.
    w.file("/etc/factoryctl/claude-version/m39", "2.1.400\n", 0o644);
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "claude version", &["2.1.400"]);
    assert!(
        out.lines().any(|l| l.starts_with("! claude version: ")
            && l.contains("/etc/factoryctl/claude-version/m39")
            && l.contains("ignored")),
        "{out}"
    );
    // With the build's version the row passes, and the `!` stays until the record goes.
    w.claude("2.1.330 (Claude Code)\n");
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    assert_pass(&out, "claude version");
    assert!(out.contains("! claude version: "), "{out}");

    assert_eq!(compare_versions("2.1.10", "2.1.9"), Some(Ordering::Greater));
    assert_eq!(compare_versions("2.1.9", "2.1.10"), Some(Ordering::Less));
    assert_eq!(
        compare_versions("2.1.330", "2.1.330"),
        Some(Ordering::Equal)
    );
    assert_eq!(compare_versions("2.1.x", "2.1.9"), None);
    assert_eq!(compare_versions("", "2.1.9"), None);
}

/// A pre-release goes through the real parsing to the exact match: doctor's row, and the
/// driver's probe (`run`'s and the driver's check), name it.
#[test]
fn claude_pre_release_is_named() {
    let mut w = World::new();
    w.claude("2.1.331-beta (Claude Code)\n");
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "claude version", &["2.1.331-beta", "2.1.330"]);
    let got = w.driver_probe();
    assert_eq!(got, Ok(Some("2.1.331-beta".to_string())));
}

/// An answer that is no version, or nothing at all, still fails, naming the step that unpacks
/// the build's version; never a pass.
#[test]
fn claude_not_a_version_fails() {
    for answer in ["Claude Code\n", "latest\n", "\n", "   \n", ""] {
        let mut w = World::new();
        w.claude(answer);
        // A record left by 0.1.0 is named with a `!` even when the version cannot be read.
        w.file("/etc/factoryctl/claude-version/m39", "99.0.0\n", 0o644);
        let (out, failed) = w.rows();
        assert!(failed, "{answer:?}: {out}");
        assert_fail(&out, "claude version", &["factoryctl setup m39"]);
        assert!(!out.contains("✓ claude version"), "{answer:?}: {out}");
        assert!(out.contains("! claude version: "), "{answer:?}: {out}");
        if let Ok(Some(v)) = w.driver_probe() {
            assert_ne!(v, "2.1.330", "{answer:?}");
        }
    }
}

/// A tested version that is not unpacked: a `✗` naming the program and the step, and the
/// driver's probe fails (the session stops `claude_version`, tests/driver_loop.rs).
#[test]
fn claude_not_installed_fails() {
    let w = World::new();
    fs::remove_file(w.at(PROGRAM)).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(
        &out,
        "claude version",
        &[PROGRAM, "was not run", "factoryctl setup m39"],
    );
    assert!(w.driver_probe().is_err());
    assert!(w.runner.calls().iter().all(|c| !c.contains("--version")));
}

/// A program the build user could write (not root's, or writable by group or others, or a
/// folder on its way so): refused, never run, by doctor and the driver's probe alike.
#[test]
fn claude_program_writable_refused() {
    for (path, mode) in [
        (PROGRAM, 0o775),
        (PROGRAM, 0o757),
        ("/opt/factoryctl/claude/2.1.330/usr/bin", 0o777),
        ("/opt/factoryctl/claude/2.1.330", 0o775),
        ("/opt/factoryctl/claude", 0o777),
    ] {
        let w = World::new();
        w.chmod(path, mode);
        let (out, failed) = w.rows();
        assert!(failed, "{path}: {out}");
        assert_fail(
            &out,
            "claude version",
            &[PROGRAM, "writable", "factoryctl setup m39"],
        );
        let e = w.driver_probe().unwrap_err();
        assert!(e.contains("writable"), "{path}: {e}");
        assert!(w.runner.calls().iter().all(|c| !c.contains("--version")));
    }
}

/// `/usr/bin/claude` missing (0.4.0, choice 5): a `✗`, since the unit binds the build's program
/// over it and systemd would make it; the driver's probe fails too, naming it.
#[test]
fn usr_bin_claude_missing_fails() {
    let w = World::new();
    fs::remove_file(w.at("/usr/bin/claude")).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "tools", &["/usr/bin/claude", "binds", "claude-code"]);
    let e = w.driver_probe().unwrap_err();
    assert!(e.contains("/usr/bin/claude"), "{e}");
}

/// A copy of Claude Code at /usr/local/bin/claude (where 0.1.0's step put it): a `✗` since 0.4.0
/// (choice 5), since the session's `PATH` puts /usr/local/bin first, before the build's program
/// bound over /usr/bin/claude. A link there counts too.
#[test]
fn local_bin_claude_fails() {
    let w = World::new();
    w.dir("/usr/local/bin", 0o755);
    w.file("/usr/local/bin/claude", "x", 0o755);
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(
        &out,
        "tools",
        &[
            "/usr/local/bin/claude",
            "sudo rm /usr/local/bin/claude",
            "PATH",
        ],
    );
    std::fs::remove_file(w.at("/usr/local/bin/claude")).unwrap();
    std::os::unix::fs::symlink("/nowhere", w.at("/usr/local/bin/claude")).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "tools", &["/usr/local/bin/claude"]);
}

#[test]
fn claude_cannot_run_fails() {
    let mut w = World::new();
    w.runner.error(
        &format!("{PROGRAM} --version"),
        &format!("{PROGRAM} did not finish in 15 s"),
    );
    let (out, _) = w.rows();
    assert_fail(&out, "claude version", &["did not finish in 15 s"]);
}

#[test]
fn managed_settings_good_passes() {
    let (out, _) = World::new().rows();
    assert_pass(&out, "managed settings");
}

fn hook(v: &mut serde_json::Value) -> &mut serde_json::Value {
    &mut v["hooks"]["PreToolUse"][0]["hooks"][0]
}

#[test]
fn managed_no_onfailure_fails() {
    let w = World::new();
    w.managed(|v| {
        hook(v).as_object_mut().unwrap().remove("onFailure");
    });
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["onFailure", "\"block\""]);
}

#[test]
fn managed_timeout_5_fails() {
    let w = World::new();
    w.managed(|v| hook(v)["timeout"] = 5.into());
    let (out, _) = w.rows();
    assert_fail(&out, "managed settings", &["timeout", "at least 10"]);
}

#[test]
fn managed_other_command_fails() {
    let w = World::new();
    w.managed(|v| hook(v)["command"] = "factoryctl guard".into());
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "managed settings",
        &["hooks.PreToolUse", "\"/usr/bin/factoryctl guard m39\""],
    );
}

#[test]
fn managed_hooks_only_missing_fails() {
    let w = World::new();
    w.managed(|v| {
        v.as_object_mut().unwrap().remove("allowManagedHooksOnly");
    });
    let (out, _) = w.rows();
    assert_fail(&out, "managed settings", &["allowManagedHooksOnly", "true"]);
}

#[test]
fn managed_memory_on_fails() {
    let w = World::new();
    w.managed(|v| v["autoMemoryEnabled"] = true.into());
    let (out, _) = w.rows();
    assert_fail(&out, "managed settings", &["autoMemoryEnabled", "false"]);
}

#[test]
fn managed_plugins_sync_fails() {
    let w = World::new();
    w.managed(|v| v["syncClaudeAiPlugins"] = true.into());
    let (out, _) = w.rows();
    assert_fail(&out, "managed settings", &["syncClaudeAiPlugins", "false"]);
}

#[test]
fn managed_connectors_fails() {
    let w = World::new();
    w.managed(|v| v["disableClaudeAiConnectors"] = false.into());
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "managed settings",
        &["disableClaudeAiConnectors", "true"],
    );
}

#[test]
fn managed_mcp_unlisted_server_fails() {
    let w = World::new();
    w.managed(|v| {
        v["allowedMcpServers"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"serverName": "slack"}));
    });
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "managed settings",
        &["allowedMcpServers", "slack", "github"],
    );
}

#[test]
fn managed_force_remote_settings_refresh_missing_fails() {
    let w = World::new();
    w.managed(|v| {
        v.as_object_mut()
            .unwrap()
            .remove("forceRemoteSettingsRefresh");
    });
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "managed settings",
        &["forceRemoteSettingsRefresh", "true"],
    );
}

/// Only the JSON `true` passes: a string or a number does not (review Minor 1).
#[test]
fn managed_force_remote_settings_refresh_not_a_bool_fails() {
    for value in [serde_json::json!("true"), serde_json::json!(1)] {
        let w = World::new();
        w.managed(|v| {
            v["forceRemoteSettingsRefresh"] = value.clone();
        });
        let (out, _) = w.rows();
        assert_fail(
            &out,
            "managed settings",
            &["forceRemoteSettingsRefresh", "true"],
        );
    }
}

#[test]
fn managed_force_remote_settings_refresh_false_fails() {
    let w = World::new();
    w.managed(|v| {
        v["forceRemoteSettingsRefresh"] = serde_json::json!(false);
    });
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "managed settings",
        &["forceRemoteSettingsRefresh", "true"],
    );
}

#[test]
fn managed_mcp_only_missing_fails() {
    let w = World::new();
    w.managed(|v| {
        v.as_object_mut()
            .unwrap()
            .remove("allowManagedMcpServersOnly");
    });
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "managed settings",
        &["allowManagedMcpServersOnly", "true"],
    );
}

#[test]
fn managed_autoupdater_missing_fails() {
    let w = World::new();
    w.managed(|v| {
        v.as_object_mut().unwrap().remove("env");
    });
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "managed settings",
        &["env.DISABLE_AUTOUPDATER", "\"1\""],
    );
}

#[test]
fn doctor_requires_disable_updates() {
    for edit in [
        (|v: &mut serde_json::Value| {
            v["env"].as_object_mut().unwrap().remove("DISABLE_UPDATES");
        }) as fn(&mut serde_json::Value),
        |v| v["env"]["DISABLE_UPDATES"] = serde_json::json!("0"),
    ] {
        let w = World::new();
        w.managed(edit);
        let (out, _) = w.rows();
        assert_fail(
            &out,
            "managed settings",
            &[
                "env.DISABLE_UPDATES",
                "\"1\"",
                "sudo factoryctl init settings",
            ],
        );
    }
}

#[test]
fn managed_not_json_fails() {
    let w = World::new();
    w.file(MANAGED, "{ \"hooks\": ", 0o644);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["not JSON"]);
}

#[test]
fn managed_too_big_fails() {
    let w = World::new();
    let big = format!("{GOOD_MANAGED}{}", " ".repeat(1024 * 1024));
    w.file(MANAGED, &big, 0o644);
    let (out, _) = w.rows();
    assert_fail(&out, "managed settings", &["1 MiB"]);
}

#[test]
fn managed_link_fails() {
    let w = World::new();
    w.file("/elsewhere/settings.json", GOOD_MANAGED, 0o644);
    fs::remove_file(w.at(MANAGED)).unwrap();
    symlink(w.at("/elsewhere/settings.json"), w.at(MANAGED)).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "managed settings", &["a link"]);
    assert!(!out.contains("elsewhere"), "{out}");
}

#[test]
fn managed_missing_fails() {
    let w = World::new();
    fs::remove_file(w.at(MANAGED)).unwrap();
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "managed settings",
        &[
            MANAGED,
            "does not exist",
            "sudo factoryctl init settings m39",
        ],
    );
}

#[test]
fn gitconfig_without_bare_setting_fails() {
    let mut w = World::new();
    let git = w.git_argv();
    w.runner.answer(&git, 1, "");
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "git system config",
        &[
            "safe.bareRepository",
            "sudo git config --system safe.bareRepository explicit",
        ],
    );
}

#[test]
fn gitconfig_writable_fails() {
    let w = World::new();
    w.chmod("/etc/gitconfig", 0o666);
    let (out, _) = w.rows();
    assert_fail(&out, "git system config", &["/etc/gitconfig", "writable"]);
}

#[test]
fn managed_guard_async_fails() {
    let w = World::new();
    w.managed(|v| hook(v)["async"] = true.into());
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["hooks.PreToolUse", "async"]);
}

#[test]
fn managed_guard_if_fails() {
    let w = World::new();
    w.managed(|v| hook(v)["if"] = "Bash(git *)".into());
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["hooks.PreToolUse", "\"if\""]);
}

#[test]
fn managed_disable_all_hooks_fails() {
    let w = World::new();
    w.managed(|v| v["disableAllHooks"] = true.into());
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["disableAllHooks", "false"]);
    // Present and false is allowed.
    w.managed(|v| v["disableAllHooks"] = false.into());
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
}

/// The file must be readable by others: the root step's rule, so doctor never shows a ✓ where
/// the session would be refused. Being in the file's group is not enough.
#[test]
fn managed_not_readable_by_others_fails() {
    let mut w = World::new();
    w.chmod(MANAGED, 0o640);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "managed settings",
        &[MANAGED, "readable by others", "init settings m39"],
    );
    let my_gid = nix::unistd::getgid().as_raw();
    for g in &mut w.users.groups {
        if g.1 == my_gid {
            g.2.push("builder".into());
        }
    }
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(&out, "managed settings", &[MANAGED, "readable by others"]);
}

/// Every folder from / down to the build's settings must be searchable by others, as the root
/// step requires: a folder only its group can search fails, whoever is in the group.
#[test]
fn managed_folder_closed_to_others_fails() {
    let mut w = World::new();
    w.chmod("/etc/factoryctl/claude-code", 0o710);
    let my_gid = nix::unistd::getgid().as_raw();
    for g in &mut w.users.groups {
        if g.1 == my_gid {
            g.2.push("builder".into());
        }
    }
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "managed settings",
        &["/etc/factoryctl/claude-code cannot be searched", "0710"],
    );
}

/// A link on the way to the build's settings is a `✗`, never followed.
#[test]
fn managed_folder_link_fails() {
    let w = World::new();
    fs::rename(w.at(SETTINGS_DIR), w.at("/etc/factoryctl/claude-code/real")).unwrap();
    symlink(w.at("/etc/factoryctl/claude-code/real"), w.at(SETTINGS_DIR)).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &[SETTINGS_DIR, "is a link"]);
}

/// The test's root stands for `/`: closed to others, nothing under it is reached.
#[test]
fn managed_root_closed_to_others_fails() {
    let w = World::new();
    w.chmod("/", 0o750);
    let (out, _) = w.rows();
    assert_fail(&out, "managed settings", &["/ cannot be searched", "0750"]);
    w.chmod("/", 0o755);
}

/// The build's folder holds its file alone: any other entry, a hidden one included, fails
/// `settings folder`, naming it.
#[test]
fn settings_folder_other_entry_fails() {
    let w = World::new();
    let (out, _) = w.rows();
    assert_pass(&out, "settings folder");
    w.file(&format!("{SETTINGS_DIR}/managed-mcp.json"), "{}", 0o644);
    w.file(&format!("{SETTINGS_DIR}/.hidden"), "", 0o644);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "settings folder",
        &[SETTINGS_DIR, ".hidden, managed-mcp.json"],
    );
}

/// The server's own `/etc/claude-code/managed-settings.json`: a `!` when it still has the
/// guard's hook or cannot be read, saying nothing is removed; nothing to say when it is missing
/// or has no such hook.
/// Choice 1 (0.4.0): the hook names the build. One naming another build, or the old form
/// without a build (0.3.0's), fails the row, naming the command expected.
#[test]
fn managed_hook_naming_another_build_fails() {
    for cmd in ["/usr/bin/factoryctl guard par", "/usr/bin/factoryctl guard"] {
        let w = World::new();
        w.managed(|v| hook(v)["command"] = cmd.into());
        let (out, _) = w.rows();
        assert_fail(
            &out,
            "managed settings",
            &["\"/usr/bin/factoryctl guard m39\""],
        );
    }
}

/// The server's own file is looked at for any guard hook: 0.3.0's form without a build, and a
/// hook naming any build.
#[test]
fn old_settings_sees_every_form_of_the_hook() {
    for cmd in [
        "/usr/bin/factoryctl guard",
        "/usr/bin/factoryctl guard m39",
        "/usr/bin/factoryctl guard par",
    ] {
        let w = World::new();
        let mut v: serde_json::Value = serde_json::from_str(GOOD_MANAGED).unwrap();
        hook(&mut v)["command"] = cmd.into();
        w.file(SERVER_MANAGED, &v.to_string(), 0o644);
        let (out, _) = w.rows();
        assert_warn(&out, "old settings", &[SERVER_MANAGED, "guard's hook"]);
    }
}

#[test]
fn old_settings_rows() {
    let w = World::new();
    let (out, _) = w.rows();
    assert_pass(&out, "old settings");
    w.file(SERVER_MANAGED, "{}", 0o644);
    let (out, _) = w.rows();
    assert_pass(&out, "old settings");
    w.file(SERVER_MANAGED, "{ not json", 0o644);
    let (out, _) = w.rows();
    assert_pass(&out, "old settings");
    w.file(SERVER_MANAGED, GOOD_MANAGED, 0o644);
    let (out, failed) = w.rows();
    assert!(!failed, "a ! is not a failure: {out}");
    assert_warn(
        &out,
        "old settings",
        &[SERVER_MANAGED, "guard's hook", "nothing is removed"],
    );
    if !nix::unistd::getuid().is_root() {
        w.chmod(SERVER_MANAGED, 0o000);
        let (out, _) = w.rows();
        assert_warn(
            &out,
            "old settings",
            &[
                SERVER_MANAGED,
                "cannot be checked here",
                "nothing is removed",
            ],
        );
        // The server's file is not factoryctl's: no chown/chmod advice about it.
        assert!(
            !out.contains(&format!("chown root:root {SERVER_MANAGED}")),
            "{out}"
        );
        assert!(!out.contains("Fix its permissions"), "{out}");
        w.chmod(SERVER_MANAGED, 0o644);
    }
    // Owned by another user, or writable by others: still only looked at, never judged.
    w.file(SERVER_MANAGED, "{}", 0o666);
    let (out, _) = w.rows();
    assert_pass(&out, "old settings");
    // A link: not followed, and said so.
    fs::remove_file(w.at(SERVER_MANAGED)).unwrap();
    w.file("/elsewhere/server.json", GOOD_MANAGED, 0o644);
    symlink(w.at("/elsewhere/server.json"), w.at(SERVER_MANAGED)).unwrap();
    let (out, _) = w.rows();
    assert_warn(
        &out,
        "old settings",
        &[
            SERVER_MANAGED,
            "cannot be checked here: it is a link",
            "nothing is removed",
        ],
    );
}

/// A 0.1.0 unit, without the mount of the build's settings, fails `units`.
#[test]
fn unit_without_the_settings_mount_fails() {
    let w = World::new();
    let old: String = w
        .rendered_service(&all_ids())
        .lines()
        .filter(|l| !l.contains("/etc/claude-code") && !l.contains("missing source stops"))
        .filter(|l| !l.contains("this build's own Claude Code managed settings"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(!old.contains("claude-code"), "{old}");
    w.file(SERVICE_UNIT, &old, 0o644);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "units", &["factoryctl-session-m39@.service"]);
}

#[test]
fn managed_mcp_list_missing_fails() {
    let w = World::new();
    w.managed(|v| {
        v.as_object_mut().unwrap().remove("allowedMcpServers");
    });
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["allowedMcpServers", "github"]);
    // An empty list is allowed.
    w.managed(|v| v["allowedMcpServers"] = serde_json::json!([]));
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
}

// ---- a program is checked before it runs ----

/// A program the build user could have replaced (here group-writable) is never run as the
/// driver user: its row says it was not run, and the runner records no call of it.
#[test]
fn unverified_programs_are_not_run() {
    for (program, row) in [
        (PROGRAM, "claude version"),
        ("/usr/bin/git", "git system config"),
        (SYSTEMCTL, "socket"),
    ] {
        let w = World::new();
        w.chmod(program, 0o775);
        let (out, failed) = w.rows();
        assert!(failed, "{out}");
        assert_fail(
            &out,
            row,
            &[&format!("{program} was not run: "), "mode 0775"],
        );
        assert!(
            !w.runner
                .calls()
                .iter()
                .any(|c| c.starts_with(&format!("{program} "))),
            "{program} was run: {:?}",
            w.runner.calls()
        );
    }
}

const PLUGIN: &str = "superpowers@claude-plugins-official";

/// The build config with its `[guard] plugins` replaced.
fn config_with_plugins(list: &[&str]) -> String {
    let line = format!(
        "plugins = [{}]",
        list.iter()
            .map(|p| format!("\"{p}\""))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let old = common::FIXTURE
        .lines()
        .find(|l| l.starts_with("plugins = "))
        .unwrap();
    common::FIXTURE.replace(old, &line)
}

fn managed_with_plugins(w: &World, plugins: serde_json::Value) {
    w.managed(|v| v["enabledPlugins"] = plugins);
}

#[test]
fn plugins_exact_passes() {
    let mut w = World::new();
    w.plugins(&["a@m", "b@m"]);
    managed_with_plugins(&w, serde_json::json!({"a@m": true, "b@m": true}));
    let (out, failed) = w.rows();
    assert_pass(&out, "managed settings");
    assert!(!failed, "{out}");
}

#[test]
fn plugin_missing_fails() {
    let mut w = World::new();
    w.plugins(&["a@m", "b@m"]);
    managed_with_plugins(&w, serde_json::json!({"a@m": true}));
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["enabledPlugins", "b@m"]);
}

#[test]
fn plugin_extra_fails() {
    let mut w = World::new();
    w.plugins(&["a@m", "b@m"]);
    managed_with_plugins(
        &w,
        serde_json::json!({"a@m": true, "b@m": true, "c@m": true}),
    );
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["enabledPlugins", "c@m"]);
}

#[test]
fn false_block_outside_union_passes() {
    let mut w = World::new();
    w.plugins(&["a@m"]);
    managed_with_plugins(&w, serde_json::json!({"a@m": true, "blocked@m": false}));
    let (out, failed) = w.rows();
    assert_pass(&out, "managed settings");
    assert!(!failed, "{out}");
}

#[test]
fn non_false_value_outside_union_fails() {
    let mut w = World::new();
    w.plugins(&["a@m"]);
    managed_with_plugins(&w, serde_json::json!({"a@m": true, "x@m": "yes"}));
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["enabledPlugins", "x@m"]);
}

#[test]
fn plugin_disabled_fails() {
    let mut w = World::new();
    w.plugins(&["a@m", "b@m"]);
    managed_with_plugins(&w, serde_json::json!({"a@m": true, "b@m": false}));
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["enabledPlugins", "b@m", "true"]);
}

#[test]
fn enabled_plugins_absent_with_plugins_fails() {
    let w = World::new();
    w.managed(|v| {
        v.as_object_mut().unwrap().remove("enabledPlugins");
    });
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "managed settings", &["enabledPlugins", PLUGIN]);
}

#[test]
fn enabled_plugins_absent_and_none_configured_passes() {
    let mut w = World::new();
    w.plugins(&[]);
    w.managed(|v| {
        v.as_object_mut().unwrap().remove("enabledPlugins");
    });
    let (out, failed) = w.rows();
    assert_pass(&out, "managed settings");
    assert!(!failed, "{out}");
}

#[test]
fn service_rendered_from_config_credentials() {
    // The installed service loads one id fewer than the config lists: the units row names the
    // line.
    let w = World::new();
    w.install_service(&ids(&["claude-token", "gh-token", "signing-key"]));
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "units", &["factoryctl-session-m39@.service"]);
    assert!(
        out.lines()
            .any(|l| l.trim_start().starts_with("rendered, line ")
                && l.contains("LoadCredential=ssh-blazor")),
        "{out}"
    );
}

// ---- Claude Code comes from the apt package: /usr/bin/claude ----

#[test]
fn claude_path_is_the_apt_one() {
    assert_eq!(probe::CLAUDE, "/usr/bin/claude");
    assert_eq!(SYSTEM_TOOLS.claude, probe::CLAUDE);
}

#[test]
fn tools_row_names_the_apt_path() {
    let w = World::new();
    fs::remove_file(w.at("/usr/bin/claude")).unwrap();
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(
        &out,
        "tools",
        &["/usr/bin/claude", "sudo apt install claude-code"],
    );
}

/// `/usr/bin/claude` as a link, as the package may install it: followed like every tool's link
/// (`check_tool_owned_by`), by the tools row and the session's tool check alike.
#[test]
fn claude_link_rows() {
    let link = |w: &World, target: &str| {
        fs::remove_file(w.at("/usr/bin/claude")).unwrap();
        symlink(w.at(target), w.at("/usr/bin/claude")).unwrap();
    };
    let both = |w: &World| {
        let (out, _) = w.rows();
        let session = check_tool_owned_by(
            &w.at("/usr/bin/claude"),
            nix::unistd::getuid().as_raw(),
            w.root.path(),
        );
        (out, session)
    };

    // A link to a binary in folders only its owner may write: passes.
    let w = World::new();
    w.dir("/opt/claude", 0o755);
    w.file("/opt/claude/claude", "\x7fELF\x02\x01\x01\0", 0o755);
    link(&w, "/opt/claude/claude");
    let (out, session) = both(&w);
    assert_pass(&out, "tools");
    assert_eq!(session, Ok(()));

    // A target in a folder writable by others: fails.
    let w = World::new();
    w.dir("/opt/claude", 0o777);
    w.file("/opt/claude/claude", "\x7fELF\x02\x01\x01\0", 0o755);
    w.chmod("/opt/claude", 0o777);
    link(&w, "/opt/claude/claude");
    let (out, session) = both(&w);
    assert_fail(&out, "tools", &["/usr/bin/claude", "writable"]);
    assert!(session.is_err());

    // A target writable by others: fails.
    let w = World::new();
    w.dir("/opt/claude", 0o755);
    w.file("/opt/claude/claude", "\x7fELF\x02\x01\x01\0", 0o757);
    link(&w, "/opt/claude/claude");
    let (out, session) = both(&w);
    assert_fail(&out, "tools", &["/usr/bin/claude", "writable"]);
    assert!(session.is_err());

    // A chain longer than the limit: fails.
    let w = World::new();
    w.dir("/opt/claude", 0o755);
    w.file("/opt/claude/real", "\x7fELF\x02\x01\x01\0", 0o755);
    let mut prev = w.at("/opt/claude/real");
    for i in 0..10 {
        let at = w.at(&format!("/opt/claude/l{i}"));
        symlink(&prev, &at).unwrap();
        prev = at;
    }
    fs::remove_file(w.at("/usr/bin/claude")).unwrap();
    symlink(&prev, w.at("/usr/bin/claude")).unwrap();
    let (out, session) = both(&w);
    assert_fail(&out, "tools", &["/usr/bin/claude", "links"]);
    assert!(session.is_err());
}

/// Several builds installed (0.4.0, #80): `builds` lists every config in the builds' folder (a
/// `.bak` file and a `README` are not configs) and passes with a second one beside this build's;
/// a name that is not a build name fails it; this build's area in progress is a `!` (upgrade
/// between areas), and so is one that cannot be told.
#[test]
fn builds_row() {
    let w = World::new();
    w.file("/etc/factoryctl/builds/m39.toml.bak", "x", 0o644);
    w.file("/etc/factoryctl/builds/README", "x", 0o644);
    let (out, failed) = w.builds(Ok(None));
    assert!(!failed, "{out}");
    assert_eq!(
        out.trim(),
        "✓ builds: installed: m39; one build runs at a time"
    );
    // A second build installed, apart or not: listed (`builds apart` judges them).
    let w = World::new();
    w.file(
        "/etc/factoryctl/builds/par.toml",
        &common::par_text(w._cfg_dir.path()),
        0o644,
    );
    let (out, failed) = w.builds(Ok(None));
    assert!(!failed, "{out}");
    assert_pass(&out, "builds");
    assert!(out.contains("installed: m39, par;"), "{out}");
    // A name that is not a build name.
    let w = World::new();
    w.file("/etc/factoryctl/builds/.par.toml", "x", 0o644);
    let (out, failed) = w.builds(Ok(None));
    assert!(failed, "{out}");
    assert_fail(&out, "builds", &[".par.toml", "not a valid build name"]);
    // An area in progress: a `!`, not a fail.
    let w = World::new();
    let (out, failed) = w.builds(Ok(Some("03".into())));
    assert!(!failed, "{out}");
    assert_warn(
        &out,
        "builds",
        &[
            "installed: m39",
            "area 03 of build m39 is in progress",
            "upgrade factoryctl between areas",
        ],
    );
    let (out, failed) = w.builds(Err("no network".into()));
    assert!(!failed, "{out}");
    assert_warn(
        &out,
        "builds",
        &[
            "cannot be told (no network)",
            "upgrade factoryctl between areas",
        ],
    );
}

/// The area in progress: the area `driver.json` names, unless it is built; GitHub is read only
/// when there is one.
#[test]
fn area_in_progress_from_driver_json() {
    use factoryctl::doctor::service::area_in_progress;
    use factoryctl::state::{DriverStatus, Mode, StatePaths};
    use std::cell::Cell;
    use std::collections::BTreeSet;
    let tmp = tempfile::tempdir().unwrap();
    let paths = StatePaths {
        dir: tmp.path().to_path_buf(),
    };
    let reads = Cell::new(0);
    let built = || {
        reads.set(reads.get() + 1);
        Ok(BTreeSet::from(["01".to_string(), "02".to_string()]))
    };
    assert_eq!(area_in_progress(&paths, &built), Ok(None));
    let write = |area: Option<&str>| {
        DriverStatus {
            run: "2026-12-25T10:00:00Z".into(),
            mode: Mode::Background,
            area: area.map(str::to_string),
            session: None,
            session_started: None,
            last_exit: Some(0),
            waiting: None,
            wait_until: None,
        }
        .write(&paths)
        .unwrap();
    };
    write(None);
    assert_eq!(area_in_progress(&paths, &built), Ok(None));
    assert_eq!(reads.get(), 0, "GitHub read with no area");
    write(Some("02"));
    assert_eq!(area_in_progress(&paths, &built), Ok(None));
    write(Some("03"));
    assert_eq!(area_in_progress(&paths, &built), Ok(Some("03".to_string())));
    let failing = || Err("no network".to_string());
    assert_eq!(
        area_in_progress(&paths, &failing),
        Err("no network".to_string())
    );
    fs::write(paths.status(), "not json").unwrap();
    assert!(area_in_progress(&paths, &built).is_err());
}

/// Choice 8 (#85): `builds apart` reads every other config in the builds' folder and fails on
/// each clash with the words `config::check_builds_apart` gives every caller, and on a config
/// that cannot be read, naming it; a build apart from this one passes.
#[test]
fn builds_apart_row() {
    let par_file = "/etc/factoryctl/builds/par.toml";
    let mut w = World::new();
    common::add_par_users(&mut w.users);
    w.file(par_file, &common::par_text(w._cfg_dir.path()), 0o644);
    let (out, _) = w.rows();
    assert_pass(&out, "builds apart");
    let n = common::clashes(w._cfg_dir.path()).len();
    for i in 0..n {
        let mut w = World::new();
        let (name, text, edit, _) = common::clashes(w._cfg_dir.path()).swap_remove(i);
        common::add_par_users(&mut w.users);
        edit(&mut w.users);
        w.file(par_file, &text, 0o644);
        let want = factoryctl::config::check_builds_apart(
            &w.cfg,
            &[common::par_from(&text)],
            Some(&w.users),
        )
        .unwrap_err();
        let (out, failed) = w.rows();
        assert!(failed, "{name}: {out}");
        assert!(
            out.lines().any(|l| l == format!("✗ builds apart: {want}")),
            "{name}: no ✗ builds apart: {want}\nin:\n{out}"
        );
    }
    let w = World::new();
    w.file(par_file, "[x", 0o644);
    let (out, _) = w.rows();
    assert_fail(
        &out,
        "builds apart",
        &[
            "/etc/factoryctl/builds/par.toml",
            "every build config in /etc/factoryctl/builds is read, to keep the builds apart",
        ],
    );
}

/// The `template` row checks what the root step checks of the template's files: a placeholder
/// of `stage config`'s (#144, #57) fails it, naming it; filled, it passes.
#[test]
fn template_placeholders_fail_the_row() {
    let gitconfig = "/etc/factoryctl/templates/m39/.gitconfig";
    for placeholder in ["<name>", "<email>", "<signing key>"] {
        let w = World::new();
        w.file(
            gitconfig,
            &format!("[user]\n\tname = {placeholder}\n"),
            0o644,
        );
        let (out, failed) = w.rows();
        assert!(failed);
        assert_fail(
            &out,
            "template",
            &["~/.gitconfig", placeholder, "stage config m39"],
        );
    }
    let w = World::new();
    w.dir("/etc/factoryctl/templates/m39/.claude", 0o755);
    w.file(
        "/etc/factoryctl/templates/m39/.claude/settings.json",
        "{\"model\":\"<model>\"}",
        0o644,
    );
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "template", &["still a placeholder"]);
    let w = World::new();
    w.file(gitconfig, "[user]\n\tname = n\n", 0o644);
    let (out, _) = w.rows();
    assert_pass(&out, "template");
}

#[test]
fn template_missing_advice() {
    let state = |w: &World, f: &str| w.at(&format!("{}/m39/{f}", w.cfg.state.display()));
    let setup = |staged: bool, request: bool| {
        let w = World::new();
        fs::remove_dir_all(w.at("/etc/factoryctl/templates/m39")).unwrap();
        dirs(w.root.path(), &format!("{}/m39", w.cfg.state.display()));
        if staged {
            fs::create_dir(state(&w, "home-next")).unwrap();
        }
        if request {
            fs::write(state(&w, "accept-config"), "x").unwrap();
        }
        w
    };
    let w = setup(true, true);
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(
        &out,
        "template",
        &[
            "no template yet: the staged copy is installed at the build's first session (an accept request is pending)",
        ],
    );
    assert!(!out.contains("Make it"), "{out}");
    let w = setup(true, false);
    let (out, _) = w.rows();
    assert_fail(&out, "template", &["run factoryctl accept config m39"]);
    assert!(!out.contains("Make it"), "{out}");
    let w = setup(false, false);
    let (out, _) = w.rows();
    assert_fail(&out, "template", &["Make it: factoryctl stage config m39"]);
    let w = setup(true, false);
    let dir = state(&w, "");
    let dir = dir.parent().unwrap().to_path_buf();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
    let (out, _) = w.rows();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_fail(
        &out,
        "template",
        &["could not tell whether a staged copy is waiting ("],
    );
    assert!(!out.contains("Make it"), "{out}");
}

/// Choice 3 (#80): the `server lock` row. Free, or held by this build's driver: passes. Held by
/// another build: a `!` naming it, saying this build's run is refused until it ends. Not as the
/// package's tmpfiles.d makes it (missing, a link, another group, no sticky bit): fails with how
/// to make it again.
#[test]
fn server_lock_row() {
    let w = World::new();
    let lock = w.at(SERVER_LOCK);
    let at = factoryctl::state::lock::ServerLockAt {
        path: &lock,
        owner: nix::unistd::getuid().as_raw(),
        group: None,
    };
    let par = at.acquire("par").unwrap();
    let (out, failed) = w.rows();
    assert!(!failed, "{out}");
    assert_warn(
        &out,
        "server lock",
        &["build par is running; run m39 is refused until it ends"],
    );
    drop(par);
    let own = at.acquire("m39").unwrap();
    let (out, _) = w.rows();
    assert_pass(&out, "server lock");
    drop(own);
    let hint = "sudo systemd-tmpfiles --create factoryctl.conf";
    fs::remove_file(&lock).unwrap();
    let (out, failed) = w.rows();
    assert!(failed);
    assert_fail(&out, "server lock", &["does not exist", hint]);
    std::os::unix::fs::symlink(w.at("/etc/gitconfig"), &lock).unwrap();
    let (out, _) = w.rows();
    assert_fail(&out, "server lock", &["link", hint]);
    fs::remove_file(&lock).unwrap();
    w.file(SERVER_LOCK, "", 0o660);
    w.chmod("/run/factoryctl-drivers", 0o770);
    let (out, _) = w.rows();
    assert_fail(&out, "server lock", &["sticky", hint]);
    w.chmod("/run/factoryctl-drivers", 0o1770);
    // The group's modes a driver needs: `run` cannot open what lacks them.
    for mode in [0o600, 0o640] {
        w.chmod(SERVER_LOCK, mode);
        let (out, failed) = w.rows();
        assert!(failed, "{mode:o}: {out}");
        assert_fail(
            &out,
            "server lock",
            &[
                "server.lock is not readable and writable by its group",
                hint,
            ],
        );
    }
    w.chmod(SERVER_LOCK, 0o660);
    w.chmod("/run/factoryctl-drivers", 0o1700);
    let (out, failed) = w.rows();
    assert!(failed, "{out}");
    assert_fail(
        &out,
        "server lock",
        &[
            "its folder /run/factoryctl-drivers is not usable by its group",
            hint,
        ],
    );
    w.chmod("/run/factoryctl-drivers", 0o1770);
    // Another group than factoryctl-drivers: checked as root can tell it.
    let mut w = World::new();
    let me = nix::unistd::getgid().as_raw();
    w.users.groups.retain(|g| g.0 != "factoryctl-drivers");
    w.users
        .groups
        .push(("factoryctl-drivers".into(), me + 1, vec!["driver".into()]));
    let (out, _) = w.rows();
    assert_fail(&out, "server lock", &["not factoryctl-drivers", hint]);
}

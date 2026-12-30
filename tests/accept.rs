//! `stage config` and `accept config` with a staged copy of the template (plan 3c, Task 7).

mod common;

use factoryctl::commands::accept::{self, Confirm, Staging};
use factoryctl::commands::seed::seed;
use factoryctl::commands::{Env, stage};
use factoryctl::config::BuildConfig;
use factoryctl::driver::ConfigMeta;
use factoryctl::events::{Event, read_events};
use factoryctl::fingerprint::{collect_tree, content_hash, normalised};
use factoryctl::notify::NoNotify;
use factoryctl::state::{AcceptRequest, StatePaths, read_accept_request};
use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const DRIVER_UID: u32 = 1001;
/// The bytes of the private key `accept_refuses_secret` stages: never printed, never logged.
const KEY_BYTES: &str = "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2g";

/// GitHub's `meta`, with made-up keys of the real types.
const META: &str =
    r#"{"ssh_keys":["ssh-ed25519 AAAAC3NzaC1lZDI1NTE5","ssh-rsa AAAAB3NzaC1yc2E="]}"#;
/// What `known_hosts` makes of [`META`].
const KNOWN_HOSTS: &str = "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5\n\
                           github.com ssh-rsa AAAAB3NzaC1yc2E=\n";

struct Meta {
    current: u32,
}

impl ConfigMeta for Meta {
    fn owner_and_mode(&self, _path: &Path) -> io::Result<(u32, u32)> {
        Ok((0, 0o100644))
    }
    fn uid_of(&self, user: &str) -> Option<u32> {
        (user == "driver").then_some(DRIVER_UID)
    }
    fn home_of(&self, _user: &str) -> Option<std::path::PathBuf> {
        None
    }
    fn current_uid(&self) -> u32 {
        self.current
    }
}

/// A build in a temporary folder: the M39 fixture's config, its template under
/// `<tmp>/etc/templates/m39`, the checkout, and the driver's state folder.
struct Fx {
    tmp: tempfile::TempDir,
    cfg: BuildConfig,
    paths: StatePaths,
    lock_dir: PathBuf,
    meta: Meta,
}

impl Fx {
    fn new() -> Fx {
        // What the tests create is not writable by group or others, whatever the user's umask.
        nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o022));
        let tmp = tempfile::tempdir().unwrap();
        let cfg = common::fixture_build(tmp.path());
        let paths = StatePaths::for_build(&cfg);
        fs::create_dir_all(&cfg.checkout).unwrap();
        let lock_dir = tmp.path().join("run");
        let fx = Fx {
            tmp,
            cfg,
            paths,
            lock_dir,
            meta: Meta {
                current: DRIVER_UID,
            },
        };
        let t = fx.template();
        fs::create_dir_all(t.join(".claude/rules")).unwrap();
        fs::write(t.join(".claude.json"), "{}").unwrap();
        fs::write(t.join(".claude/settings.json"), "{\"model\":\"a\"}\n").unwrap();
        fs::write(t.join(".gitconfig"), "[user]\n\tname = builder\n").unwrap();
        fs::write(t.join(".claude/statusline.sh"), "#!/bin/sh\necho hi\n").unwrap();
        fs::set_permissions(
            t.join(".claude/statusline.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        symlink("settings.json", t.join(".claude/settings.link")).unwrap();
        fx
    }
    fn templates(&self) -> PathBuf {
        self.tmp.path().join("etc/templates")
    }
    fn template(&self) -> PathBuf {
        self.templates().join("m39")
    }
    fn staged(&self) -> PathBuf {
        self.paths.home_next()
    }
    fn env(&self) -> Env<'_> {
        Env {
            cfg: &self.cfg,
            paths: &self.paths,
            meta: &self.meta,
            lock_dir: &self.lock_dir,
            notifier: &NoNotify,
            now: OffsetDateTime::parse("2026-11-24T12:00:00Z", &Rfc3339).unwrap(),
            server_lock: common::unused_server_lock(),
        }
    }
    /// `stage config`: its output, or its error.
    fn stage(&self) -> Result<String, String> {
        let mut out = Vec::new();
        stage::config(
            &self.env(),
            &self.template(),
            &|| Ok(META.to_string()),
            &mut out,
        )
        .map(|()| String::from_utf8(out).unwrap())
    }
    /// The staged files of a build with no template, filled in as the owner would.
    fn fill(&self) {
        let s = self.staged();
        let git = fs::read_to_string(s.join(".gitconfig")).unwrap();
        let git = git
            .replace("<name>", "Example Builder")
            .replace("<email>", "builder@example.invalid")
            .replace("<signing key>", "0123456789ABCDEF");
        fs::write(s.join(".gitconfig"), git).unwrap();
        fs::write(s.join(".claude/settings.json"), "{\"model\":\"opus\"}\n").unwrap();
    }
    /// `accept config` answering `confirm`: the result, stdout and stderr.
    fn accept(&self, confirm: Confirm) -> (Result<(), String>, String, String) {
        self.accept_owned(confirm, nix::unistd::geteuid().as_raw())
    }
    /// `accept config` with the staged copy's entries expected to be `owner`'s.
    fn accept_owned(&self, confirm: Confirm, owner: u32) -> (Result<(), String>, String, String) {
        let template = self.template();
        let staging = Staging {
            template: &template,
            above_stop: self.tmp.path(),
            staged_owner: owner,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let r = accept::config(&self.env(), &staging, confirm, &mut out, &mut err);
        (
            r,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }
    fn request(&self) -> Option<AcceptRequest> {
        read_accept_request(&self.paths.accept_config()).unwrap()
    }
    fn events(&self) -> Vec<Event> {
        read_events(&self.paths.driver_log())
            .map(|(e, _)| e)
            .unwrap_or_default()
            .into_iter()
            .map(|e| e.event)
            .collect()
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

// ---- stage config ----

#[test]
fn stage_copies_template() {
    let fx = Fx::new();
    let out = fx.stage().unwrap();
    assert!(out.contains("factoryctl accept config m39"), "{out}");
    let s = fx.staged();
    assert_eq!(mode(&s), 0o700);
    assert_eq!(
        fs::read_to_string(s.join(".claude/settings.json")).unwrap(),
        "{\"model\":\"a\"}\n"
    );
    assert_eq!(fs::read_to_string(s.join(".claude.json")).unwrap(), "{}");
    assert_eq!(mode(&s.join(".claude/statusline.sh")), 0o755);
    assert_eq!(mode(&s.join(".gitconfig")), 0o644);
    assert!(s.join(".claude/rules").is_dir());
    // The link is copied as a link, with its text: never followed.
    let link = s.join(".claude/settings.link");
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("settings.json"));
    // The copy hashes as the template does.
    assert_eq!(
        content_hash(&normalised(&collect_tree(&s).unwrap())),
        content_hash(&normalised(&collect_tree(&fx.template()).unwrap()))
    );
    // Nothing else is left in the state folder.
    let mut names: Vec<_> = fs::read_dir(&fx.paths.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["home-next", "logs"]);
}

#[test]
fn stage_refuses_existing_copy() {
    let fx = Fx::new();
    fs::create_dir_all(fx.staged()).unwrap();
    fs::write(fx.staged().join("mine"), "edited").unwrap();
    let e = fx.stage().unwrap_err();
    assert!(
        e.contains("a staged copy already exists: edit it, or remove it"),
        "{e}"
    );
    assert_eq!(
        fs::read_to_string(fx.staged().join("mine")).unwrap(),
        "edited"
    );
    assert!(!fx.staged().join(".claude.json").exists());
}

/// fctest2's shape: one repository, no content repository.
const ONE_REPO: &str = "Consultologist/fctest2-sandbox";

/// The fixture with one repository (`one`: its content repositories dropped), loaded under `tmp`.
fn seed_config(tmp: &Path, one: bool) -> BuildConfig {
    let mut text = common::fixture_text(tmp);
    if one {
        let a = text.find("[content_repositories]").unwrap();
        let b = text.find("[notify]").unwrap();
        text.replace_range(a..b, "[content_repositories]\n\n");
        text = text
            .replace("Consultologist/Consultologist-Blazor", ONE_REPO)
            .replace("deploy_key = \"blazor\"", "deploy_key = \"fctest2\"");
    }
    let dir = tmp.join("seed-etc");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("m39.toml"), text).unwrap();
    factoryctl::config::load_build(&dir, "m39").unwrap()
}

fn texts(files: &[(PathBuf, String)]) -> Vec<(&str, &str)> {
    files
        .iter()
        .map(|(p, t)| (p.to_str().unwrap(), t.as_str()))
        .collect()
}

#[test]
fn seed_files_exact() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = seed_config(tmp.path(), true);
    let files = seed(&cfg, KNOWN_HOSTS);
    let claude_json = format!(
        "{{\"hasCompletedOnboarding\":true,\"projects\":{{\"{}\":{{\"hasTrustDialogAccepted\":true}}}}}}\n",
        cfg.checkout.display()
    );
    assert_eq!(
        texts(&files),
        [
            (
                ".gitconfig",
                "[user]\n\tname = <name>\n\temail = <email>\n\tsigningkey = <signing key>\n\
                 [commit]\n\tgpgsign = true\n\
                 [url \"git@fctest2:Consultologist/fctest2-sandbox\"]\n\
                 \tinsteadOf = https://github.com/Consultologist/fctest2-sandbox\n\
                 \tinsteadOf = git@github.com:Consultologist/fctest2-sandbox\n\
                 \tinsteadOf = ssh://git@github.com/Consultologist/fctest2-sandbox\n"
            ),
            (
                ".ssh/config",
                "Host fctest2\n\tHostName github.com\n\tIdentityFile ~/.ssh/fctest2\n\
                 \tIdentitiesOnly yes\n"
            ),
            (".ssh/known_hosts", KNOWN_HOSTS),
            (".config/gh/config.yml", "git_protocol: ssh\n"),
            (".claude.json", claude_json.as_str()),
            (".claude/settings.json", "{\"model\":\"<model>\"}\n"),
        ]
    );
}

#[test]
fn seed_two_repositories() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = seed_config(tmp.path(), false);
    let files = seed(&cfg, KNOWN_HOSTS);
    let files = texts(&files);
    let text = |p: &str| files.iter().find(|(q, _)| *q == p).unwrap().1;
    let git = text(".gitconfig");
    let first = git
        .find("[url \"git@blazor:Consultologist/Consultologist-Blazor\"]")
        .unwrap();
    let second = git
        .find(
            "[url \"git@agents:Consultologist/consultologist-agents\"]\n\
             \tinsteadOf = https://github.com/Consultologist/consultologist-agents\n\
             \tinsteadOf = git@github.com:Consultologist/consultologist-agents\n\
             \tinsteadOf = ssh://git@github.com/Consultologist/consultologist-agents\n",
        )
        .unwrap();
    assert!(first < second);
    assert!(text(".ssh/config").contains(
        "Host agents\n\tHostName github.com\n\tIdentityFile ~/.ssh/agents\n\tIdentitiesOnly yes\n"
    ));
}

/// The fixture's build with no template, and without its plugins.
fn without_template() -> Fx {
    let mut fx = Fx::new();
    fx.cfg.plugins.clear();
    fs::remove_dir_all(fx.template()).unwrap();
    fx
}

#[test]
fn stage_seeds_when_no_template() {
    let fx = without_template();
    let out = fx.stage().unwrap();
    let s = fx.staged();
    for part in [
        s.to_str().unwrap(),
        "no template",
        "<name>",
        "<email>",
        "<signing key>",
        "<model>",
        "factoryctl accept config m39",
    ] {
        assert!(out.contains(part), "{part:?}: {out}");
    }
    assert!(!out.contains("plugin"), "{out}");
    assert_eq!(mode(&s), 0o700);
    for dir in [".ssh", ".config", ".config/gh", ".claude"] {
        assert_eq!(mode(&s.join(dir)), 0o755, "{dir}");
    }
    for (file, text) in seed(&fx.cfg, KNOWN_HOSTS) {
        assert_eq!(mode(&s.join(&file)), 0o644, "{file:?}");
        assert_eq!(fs::read_to_string(s.join(&file)).unwrap(), text, "{file:?}");
    }
    let mut names: Vec<_> = fs::read_dir(&fx.paths.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["home-next", "logs"]);
}

#[test]
fn stage_with_plugins_says_install_them() {
    let fx = Fx::new();
    fs::remove_dir_all(fx.template()).unwrap();
    let out = fx.stage().unwrap();
    assert!(
        out.contains("install the plugins superpowers@claude-plugins-official"),
        "{out}"
    );
    assert!(out.contains("enabledPlugins"), "{out}");
}

#[test]
fn stage_copies_existing_template_unchanged() {
    let fx = Fx::new();
    let called = std::cell::Cell::new(false);
    let mut out = Vec::new();
    stage::config(
        &fx.env(),
        &fx.template(),
        &|| {
            called.set(true);
            Err("not to be read".to_string())
        },
        &mut out,
    )
    .unwrap();
    assert!(!called.get());
    assert!(!fx.staged().join(".ssh").exists());
    assert_eq!(
        content_hash(&normalised(&collect_tree(&fx.staged()).unwrap())),
        content_hash(&normalised(&collect_tree(&fx.template()).unwrap()))
    );
}

#[test]
fn stage_meta_failure_stages_nothing() {
    let fx = without_template();
    let rows: [(&str, Result<&str, &str>); 2] = [
        (
            "unread",
            Err("reading GitHub's host keys from its meta failed: no network"),
        ),
        ("odd", Ok("{}")),
    ];
    for (name, answer) in rows {
        let mut out = Vec::new();
        let e = stage::config(
            &fx.env(),
            &fx.template(),
            &|| answer.map(str::to_string).map_err(str::to_string),
            &mut out,
        )
        .unwrap_err();
        assert!(e.contains("meta"), "{name}: {e}");
        assert!(out.is_empty(), "{name}");
        let left: Vec<_> = fs::read_dir(&fx.paths.dir)
            .map(|d| {
                d.map(|e| e.unwrap().file_name().into_string().unwrap())
                    .filter(|n| n.contains("home-next"))
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(left, Vec::<String>::new(), "{name}");
    }
}

/// The seed holds nothing the checks refuse: filled, it passes the fingerprint walk (secret
/// check, git allow list) with the root step's template checks, and `accept config`.
#[test]
fn seeded_then_filled_passes_template_checks() {
    let fx = without_template();
    fx.stage().unwrap();
    fx.fill();
    collect_tree(&fx.staged()).unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    r.unwrap();
    assert!(fx.request().unwrap().staged.is_some());
}

#[test]
fn gitconfig_placeholder_refused() {
    for placeholder in ["<name>", "<email>", "<signing key>"] {
        let fx = without_template();
        fx.stage().unwrap();
        fx.fill();
        fs::write(
            fx.staged().join(".gitconfig"),
            format!("[user]\n\tname = {placeholder}\n"),
        )
        .unwrap();
        let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
        let e = r.unwrap_err();
        assert!(
            e.contains("~/.gitconfig") && e.contains(placeholder),
            "{placeholder}: {e}"
        );
        assert_eq!(fx.request(), None);
    }
}

#[test]
fn model_placeholder_still_refused() {
    let fx = without_template();
    fx.stage().unwrap();
    fx.fill();
    let settings = seed(&fx.cfg, KNOWN_HOSTS).pop().unwrap().1;
    fs::write(fx.staged().join(".claude/settings.json"), settings).unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(e.contains("\"model\" is still a placeholder"), "{e}");
}

// ---- accept config with a staged copy ----

#[test]
fn accept_shows_differences() {
    let fx = Fx::new();
    fx.stage().unwrap();
    let s = fx.staged();
    fs::write(s.join(".claude/settings.json"), "{\"model\":\"b\"}\n").unwrap();
    fs::write(s.join(".claude/rules/new.md"), "a rule\n").unwrap();
    fs::remove_file(s.join(".gitconfig")).unwrap();
    fs::write(s.join(".claude/tool.bin"), [0u8, 159, 146, 150, 0xff]).unwrap();
    fs::write(s.join(".claude/big.txt"), "x\n".repeat(40 * 1024)).unwrap();
    fs::set_permissions(s.join(".claude.json"), fs::Permissions::from_mode(0o755)).unwrap();
    // A umask-only difference is not one: `0664` is installed as `0644`.
    fs::set_permissions(
        s.join(".claude/statusline.sh"),
        fs::Permissions::from_mode(0o775),
    )
    .unwrap();
    let (r, out, err) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    r.unwrap();
    assert_eq!(err, "");
    for want in [
        "changed  ~/.claude/settings.json",
        "    - {\"model\":\"a\"}",
        "    + {\"model\":\"b\"}",
        "added    ~/.claude/rules/new.md",
        "    + a rule",
        "removed  ~/.gitconfig",
        "added    ~/.claude/tool.bin (binary)",
        "added    ~/.claude/big.txt (large)",
        "changed  ~/.claude.json (mode 0644 to 0755)",
    ] {
        assert!(out.contains(want), "{want:?} not in:\n{out}");
    }
    // The top folder's own mode (`0700` here, `0755` in the template) and the umask-only
    // difference are not shown; nor are the unchanged entries.
    for absent in [
        "~ ",
        "statusline.sh",
        "settings.link",
        "~/.claude/rules ",
        "- [user]",
    ] {
        assert!(!out.contains(absent), "{absent:?} in:\n{out}");
    }
    assert!(fx.request().unwrap().staged.is_some());
}

#[test]
fn accept_with_no_difference_says_so() {
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::set_permissions(
        fx.staged().join(".gitconfig"),
        fs::Permissions::from_mode(0o664),
    )
    .unwrap();
    let (r, out, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    r.unwrap();
    assert!(out.contains("no differences"), "{out}");
}

#[test]
fn accept_with_no_template_shows_everything_added() {
    let fx = Fx::new();
    fs::remove_dir_all(fx.template()).unwrap();
    fx.stage().unwrap();
    fx.fill();
    fs::write(fx.staged().join(".claude.json"), "{}\n").unwrap();
    let (r, out, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    r.unwrap();
    assert!(out.contains("no template yet"), "{out}");
    assert!(out.contains("added    ~/.claude.json"), "{out}");
    assert!(fx.request().unwrap().staged.is_some());
}

/// A secret-looking file is refused by name: its bytes are never printed, in the error, on
/// stdout or stderr, nor in the event log, and nothing is written.
#[test]
fn accept_refuses_secret() {
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::create_dir_all(fx.staged().join(".ssh")).unwrap();
    fs::write(
        fx.staged().join(".ssh/id_ed25519"),
        format!(
            "-----BEGIN OPENSSH PRIVATE KEY-----\n{KEY_BYTES}\n-----END OPENSSH PRIVATE KEY-----\n"
        ),
    )
    .unwrap();
    let (r, out, err) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(e.contains("~/.ssh/id_ed25519"), "{e}");
    assert!(e.contains("looks like a secret"), "{e}");
    secret_never_printed(&fx, &[&e, &out, &err]);
    assert_eq!(fx.request(), None);
    assert!(fx.events().is_empty());
}

/// A staged entry not the driver user's, or a file with another hard link (which someone else
/// could change through it), is refused, naming the path only; nothing is written.
#[test]
fn accept_refuses_foreign_or_hard_linked_entries() {
    let fx = Fx::new();
    fx.stage().unwrap();
    let me = nix::unistd::geteuid().as_raw();
    let (r, _, _) = fx.accept_owned(Confirm::Ask(&mut io::Cursor::new(b"y\n")), me + 1);
    let e = r.unwrap_err();
    assert!(
        e.contains("~/.gitconfig: owned by user id") && e.contains("not the driver user's"),
        "{e}"
    );
    assert_eq!(fx.request(), None);

    let fx = Fx::new();
    fx.stage().unwrap();
    fs::hard_link(
        fx.staged().join(".gitconfig"),
        fx.tmp.path().join("elsewhere"),
    )
    .unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(e.contains("~/.gitconfig: a file with 2 hard links"), "{e}");
    assert!(!e.contains("[user]"), "{e}");
    assert_eq!(fx.request(), None);
}

/// A staged link whose text leads into a persistent folder (`~/Projects`) is refused, naming
/// the link and the folder, and nothing is written.
#[test]
fn accept_refuses_link_into_a_bind() {
    let fx = Fx::new();
    fx.stage().unwrap();
    let at = fx.staged().join(".claude/rules/evil.md");
    symlink("../../Projects/evil/evil.md", &at).unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(
        e.contains(
            "~/.claude/rules/evil.md: a link in the template that reaches the persistent \
             folder ~/Projects"
        ),
        "{e}"
    );
    assert_eq!(fx.request(), None);
}

/// A staged file holding one of the build's own tokens (a Claude Code token in `env`) is
/// refused by name, the token never printed nor logged, and nothing is written.
#[test]
fn accept_refuses_token() {
    // Made here, so that the repository holds no token-like text.
    let token = format!("sk-ant-oat01-{}", "Zq7_x".repeat(12));
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::write(
        fx.staged().join(".claude/settings.json"),
        format!("{{\"env\": {{\"CLAUDE_CODE_OAUTH_TOKEN\": \"{token}\"}}}}\n"),
    )
    .unwrap();
    let (r, out, err) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(e.contains("~/.claude/settings.json"), "{e}");
    assert!(e.contains("looks like a secret"), "{e}");
    for t in [&e, &out, &err] {
        assert!(!t.contains("Zq7_x"), "the token printed: {t}");
    }
    let log = fs::read(fx.paths.driver_log()).unwrap_or_default();
    assert!(!String::from_utf8_lossy(&log).contains("Zq7_x"));
    assert_eq!(fx.request(), None);
    assert!(fx.events().is_empty());
}

fn secret_never_printed(fx: &Fx, texts: &[&str]) {
    for t in texts {
        assert!(!t.contains(KEY_BYTES), "the key's bytes printed: {t}");
        assert!(
            !t.contains("BEGIN OPENSSH"),
            "the key's header printed: {t}"
        );
    }
    let log = fs::read(fx.paths.driver_log()).unwrap_or_default();
    assert!(
        !String::from_utf8_lossy(&log).contains(KEY_BYTES),
        "the key's bytes in the event log"
    );
}

#[test]
fn accept_refuses_disallowed_git_key() {
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::write(
        fx.staged().join(".gitconfig"),
        "[user]\n\tname = builder\n[core]\n\thooksPath = /tmp/hooks\n",
    )
    .unwrap();
    let (r, out, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(e.contains("the staged copy"), "{e}");
    assert!(
        e.contains("core.hookspath is not a git setting a factoryctl build may use"),
        "{e}"
    );
    assert!(!out.contains("hooksPath = /tmp/hooks"), "{out}");
    assert!(!e.contains("/tmp/hooks"), "the value printed: {e}");
    assert_eq!(fx.request(), None);
    assert!(fx.events().is_empty());
}

/// Content at a persistent folder's mount point (`~/Projects` is bound) is refused early, with
/// the root step's own message.
#[test]
fn accept_refuses_content_at_a_mount_point() {
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::create_dir_all(fx.staged().join("Projects")).unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(
        e.contains("the template holds something at the mount point of the bind"),
        "{e}"
    );
    assert_eq!(fx.request(), None);
}

/// An instruction file a session would see above the checkout, from the staged copy: refused.
#[test]
fn accept_refuses_instruction_file_above_the_checkout() {
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::write(fx.staged().join("CLAUDE.md"), "rules").unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(
        e.contains("Claude Code instruction files a session would see above the checkout"),
        "{e}"
    );
    assert_eq!(fx.request(), None);
}

/// A staged `model` still a placeholder (`<model>`, setup's, #57): `accept config` refuses it,
/// naming the key and not the value, and writes nothing.
#[test]
fn accept_refuses_model_placeholder() {
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::create_dir_all(fx.staged().join(".claude")).unwrap();
    fs::write(
        fx.staged().join(".claude/settings.json"),
        r#"{"model":"<model>"}"#,
    )
    .unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(e.contains("\"model\" is still a placeholder"), "{e}");
    assert!(!e.contains("<model>"), "{e}");
    assert_eq!(fx.request(), None);
}

/// With a staged copy: on a terminal it asks, and writes only on `y`; with no terminal it
/// refuses (there is no `--yes`: every acceptance is confirmed at a terminal). Nothing is
/// written unless accepted.
#[test]
fn accept_needs_confirmation() {
    // (name, the answer typed, or None for no terminal, accepted)
    let rows: [(&str, Option<&str>, bool); 6] = [
        ("no terminal", None, false),
        ("y", Some("y\n"), true),
        ("yes", Some("Yes\n"), true),
        ("n", Some("n\n"), false),
        ("empty line", Some("\n"), false),
        ("end of input", Some(""), false),
    ];
    for (name, answer, accepted) in rows {
        let fx = Fx::new();
        fx.stage().unwrap();
        fs::write(
            fx.staged().join(".claude.json"),
            "{\"hasCompletedOnboarding\":true}",
        )
        .unwrap();
        let mut input = io::Cursor::new(answer.unwrap_or("").as_bytes().to_vec());
        let confirm = match answer {
            None => Confirm::NoTerminal,
            Some(_) => Confirm::Ask(&mut input),
        };
        let (r, out, _) = fx.accept(confirm);
        assert!(out.contains("changed  ~/.claude.json"), "row {name}: {out}");
        assert_eq!(
            out.contains("Accept these changes? [y/N]"),
            answer.is_some(),
            "row {name}: {out}"
        );
        if accepted {
            r.unwrap();
            assert!(fx.request().is_some(), "row {name}");
            assert_eq!(fx.events(), vec![Event::ConfigAcceptRequested {}]);
        } else {
            let e = r.unwrap_err();
            assert!(e.contains("nothing was written"), "row {name}: {e}");
            if answer.is_none() {
                assert!(e.contains("on a terminal"), "row {name}: {e}");
                assert!(!e.contains("--yes"), "row {name}: {e}");
            }
            assert_eq!(fx.request(), None, "row {name}");
            assert!(fx.events().is_empty(), "row {name}");
        }
    }
}

#[test]
fn accept_writes_staged_hash() {
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::write(fx.staged().join(".claude/rules/new.md"), "rule").unwrap();
    // The driver user's umask left a group-writable file: hashed as installed (`0644`).
    fs::set_permissions(
        fx.staged().join(".gitconfig"),
        fs::Permissions::from_mode(0o664),
    )
    .unwrap();
    let (r, out, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    r.unwrap();
    let text = fs::read_to_string(fx.paths.accept_config()).unwrap();
    let want = content_hash(&normalised(&collect_tree(&fx.staged()).unwrap()));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text:?}");
    assert!(lines[0].starts_with("nonce "), "{text:?}");
    assert_eq!(lines[1], format!("staged {want}"));
    assert_eq!(fx.request().unwrap().staged, Some(want));
    assert_eq!(
        fs::metadata(fx.paths.accept_config())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(out.contains("installed as the template"), "{out}");
    assert_eq!(fx.events(), vec![Event::ConfigAcceptRequested {}]);
}

#[test]
fn accept_without_staged_copy_nonce_only() {
    let fx = Fx::new();
    // No terminal: without a staged copy nothing is asked, as in 3b.
    let (r, out, _) = fx.accept(Confirm::NoTerminal);
    r.unwrap();
    let req = fx.request().unwrap();
    assert_eq!(req.staged, None);
    assert_eq!(
        fs::read_to_string(fx.paths.accept_config()).unwrap(),
        format!("nonce {}\n", req.nonce)
    );
    assert!(out.contains("accepted as it is"), "{out}");
    assert!(out.contains("at the next session"), "{out}");
}

/// A staged copy that is not a folder (a link to one, a file) is refused, never followed.
#[test]
fn accept_refuses_staged_copy_not_a_folder() {
    let fx = Fx::new();
    fx.paths.ensure().unwrap();
    symlink(fx.template(), fx.staged()).unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(e.contains("the staged copy"), "{e}");
    assert_eq!(fx.request(), None);
}

#[test]
fn stage_and_accept_require_driver_user() {
    let mut fx = Fx::new();
    fx.meta.current = 1002;
    let e = fx.stage().unwrap_err();
    assert!(
        e.contains("sudo -u driver factoryctl stage config m39"),
        "{e}"
    );
    assert!(!fx.staged().exists());
    fs::create_dir_all(fx.staged()).unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    let e = r.unwrap_err();
    assert!(
        e.contains("sudo -u driver factoryctl accept config m39"),
        "{e}"
    );
    assert!(!fx.paths.accept_config().exists());
}

/// The build user's home as the container's `useradd` made it (Ubuntu 26.04, `0750`) is closed
/// to the driver user, so `accept config` cannot read the real persistent folders above the
/// checkout. It skips each with a note (the root step, as root, checks them at the install), and still checks the
/// template's levels. Closed here with mode `0600`: the owner cannot pass through either.
#[test]
fn accept_skips_persistent_folders_the_driver_cannot_read() {
    if nix::unistd::geteuid().is_root() {
        eprintln!(
            "accept_skips_persistent_folders_the_driver_cannot_read: skipped as root: root ignores the mode"
        );
        return;
    }
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::write(
        fx.staged().join(".claude/settings.json"),
        "{\"model\":\"b\"}\n",
    )
    .unwrap();
    let home = fx.tmp.path().join("home/builder");
    fs::set_permissions(&home, fs::Permissions::from_mode(0o600)).unwrap();
    let (r, out, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
    r.unwrap();
    let note = format!(
        "{}: not readable by the driver user; checked by the root step at install",
        home.join("Projects").display()
    );
    assert!(out.contains(&note), "{out}");
    assert!(fx.request().unwrap().staged.is_some());
}

/// With the persistent folders closed to the driver user, an instruction file at a template level
/// above the checkout is still refused.
#[test]
fn accept_still_checks_the_template_levels_when_folders_are_closed() {
    if nix::unistd::geteuid().is_root() {
        eprintln!(
            "accept_still_checks_the_template_levels_when_folders_are_closed: skipped as root: root ignores the mode"
        );
        return;
    }
    let fx = Fx::new();
    fx.stage().unwrap();
    fs::write(fx.staged().join("CLAUDE.md"), "rules").unwrap();
    let home = fx.tmp.path().join("home/builder");
    fs::set_permissions(&home, fs::Permissions::from_mode(0o600)).unwrap();
    let (r, _, _) = fx.accept(Confirm::Ask(&mut io::Cursor::new(b"y\n")));
    fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
    let e = r.unwrap_err();
    assert!(
        e.contains("Claude Code instruction files a session would see above the checkout"),
        "{e}"
    );
    assert_eq!(fx.request(), None);
}

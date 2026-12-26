//! The wrapper's scripted runner and the session's view under a temporary folder, shared by
//! `tests/wrapper.rs` and `tests/home.rs` (included with `#[path]`).
#![allow(dead_code)]

use factoryctl::service::home::{SessionEnv, Tools};
use factoryctl::service::wrapper::{Captured, CapturedApart, ChildEnv, Runner};
use std::cell::RefCell;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---- a scripted runner ----

/// What the fake answers for a command line.
#[derive(Clone)]
pub enum Ans {
    /// Exits with this code, having printed this output.
    Code(i32, &'static str),
    /// Exits with this code, having printed this on stdout and this on stderr (read apart by
    /// `capture_apart`; together, stdout first, by `capture`).
    Apart(i32, &'static str, &'static str),
    /// Never ends: the runner's timeout ends it.
    Hang,
    /// Cannot be started: no such program.
    Missing,
    /// `claude doctor` (0.2.0, Task 7): leaves what [`Org`] says in `~/.claude/` of the `HOME`
    /// it was given, then exits with this code, having printed this.
    Org(Org, i32, &'static str),
}

/// What a fake `claude doctor` leaves in `~/.claude/`: `remote-settings.json` and
/// `remote-settings.json.synced-at`, as Claude Code 2.1.330 wrote them with a Max account's token
/// (2026-12-02: `{}` and a time in milliseconds), or something else.
#[derive(Clone, Copy, Debug)]
pub enum Org {
    /// `{}` and the time now: no organisation policy.
    Empty,
    /// `remote-settings.json` holds this; the time is now.
    Settings(&'static str),
    /// `remote-settings.json.synced-at` holds this, with `TIME` the time now in milliseconds and
    /// `SECONDS` in seconds; the settings are `{}`.
    Synced(&'static str),
    /// `{}`, and the time now moved by this many milliseconds.
    SyncedOffset(i64),
    /// Neither file.
    Nothing,
    /// Only `remote-settings.json` (`{}`).
    OnlySettings,
    /// Only the time.
    OnlySynced,
    /// `remote-settings.json` a link to a file holding `{}`.
    SettingsLink,
    /// The time a link to a file holding it.
    SyncedLink,
    /// A folder at `remote-settings.json`.
    SettingsDir,
    /// `remote-settings.json` an empty object padded with spaces past 64 KiB.
    SettingsBig,
    /// No `~/.claude` at all.
    NoFolder,
    /// `~/.claude` a link to a folder holding `{}` and the time now.
    ClaudeLink,
}

/// The milliseconds since the epoch, now.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Leaves what `org` says in `<home>/.claude/`.
pub fn leave_org(home: &Path, org: Org) {
    let dir = home.join(".claude");
    match org {
        Org::NoFolder => return,
        Org::ClaudeLink => {
            let real = home.join("elsewhere");
            fs::create_dir_all(&real).unwrap();
            fs::write(real.join("remote-settings.json"), "{}").unwrap();
            fs::write(
                real.join("remote-settings.json.synced-at"),
                now_ms().to_string(),
            )
            .unwrap();
            std::os::unix::fs::symlink("elsewhere", &dir).unwrap();
            return;
        }
        _ => {}
    }
    fs::create_dir_all(&dir).unwrap();
    let settings = dir.join("remote-settings.json");
    let synced = dir.join("remote-settings.json.synced-at");
    let now = now_ms().to_string();
    let (s, t): (Option<String>, Option<String>) = match org {
        Org::Empty => (Some("{}".into()), Some(now)),
        Org::Settings(text) => (Some(text.into()), Some(now)),
        Org::Synced(text) => (
            Some("{}".into()),
            Some(
                text.replace("TIME", &now)
                    .replace("SECONDS", &(now_ms() / 1000).to_string()),
            ),
        ),
        Org::SyncedOffset(ms) => (Some("{}".into()), Some((now_ms() + ms).to_string())),
        Org::Nothing => (None, None),
        Org::OnlySettings => (Some("{}".into()), None),
        Org::OnlySynced => (None, Some(now)),
        Org::SettingsLink => {
            fs::write(dir.join("elsewhere.txt"), "{}").unwrap();
            std::os::unix::fs::symlink("elsewhere.txt", &settings).unwrap();
            (None, Some(now))
        }
        Org::SyncedLink => {
            fs::write(dir.join("elsewhere.txt"), &now).unwrap();
            std::os::unix::fs::symlink("elsewhere.txt", &synced).unwrap();
            (Some("{}".into()), None)
        }
        Org::SettingsDir => {
            fs::create_dir_all(&settings).unwrap();
            (None, Some(now))
        }
        Org::SettingsBig => (Some(format!("{{{}}}", " ".repeat(70 * 1024))), Some(now)),
        Org::NoFolder | Org::ClaudeLink => (None, None),
    };
    if let Some(s) = s {
        fs::write(&settings, s).unwrap();
    }
    if let Some(t) = t {
        fs::write(&synced, t).unwrap();
    }
}

/// One call: `run` (inherited output) or `capture` (with its timeout), with the variables it
/// was given on top of the wrapper's environment and the file it got as stdin.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub cwd: PathBuf,
    pub argv: String,
    pub timeout: Option<Duration>,
    pub env: Vec<(String, String)>,
    pub stdin: Option<PathBuf>,
    /// What that file held when the call was made (the wrapper removes the rulings' file after).
    pub stdin_bytes: Option<Vec<u8>>,
}

impl Call {
    pub fn var(&self, name: &str) -> Option<&str> {
        self.env
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

pub fn vars_of(env: &ChildEnv) -> Vec<(String, String)> {
    env.vars
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string_lossy().into_owned()))
        .collect()
}

/// Answers each command line (its words joined by one space) with `answer`, and records it.
pub struct Fake {
    answer: Box<dyn Fn(&str) -> Ans>,
    pub calls: RefCell<Vec<Call>>,
}

/// What the build's Claude Code prints for `--version` in the fixture (`[sessions]
/// claude_version = "2.1.330"`), as 2.1.330 prints it.
pub const CLAUDE_VERSION_LINE: &str = "2.1.330 (Claude Code)\n";

/// Whether `argv` is the wrapper's version check: `<…>claude --version`.
pub fn is_version_check(argv: &str) -> bool {
    argv.strip_suffix(" --version")
        .is_some_and(|p| p == "claude" || p.ends_with("/claude"))
}

impl Fake {
    /// Answers each command line with `answer`, but the wrapper's version check (0.4.0, #86),
    /// which [`CLAUDE_VERSION_LINE`] answers: the build's version. [`Fake::raw`] leaves that to
    /// `answer` as well.
    pub fn new(answer: impl Fn(&str) -> Ans + 'static) -> Self {
        Fake::raw(move |argv| {
            if is_version_check(argv) {
                Ans::Code(0, CLAUDE_VERSION_LINE)
            } else {
                answer(argv)
            }
        })
    }

    /// Answers every command line with `answer`, the version check included.
    pub fn raw(answer: impl Fn(&str) -> Ans + 'static) -> Self {
        Fake {
            answer: Box::new(answer),
            calls: RefCell::new(Vec::new()),
        }
    }

    /// The command lines run, without the version check.
    pub fn argvs_but_version(&self) -> Vec<String> {
        self.argvs()
            .into_iter()
            .filter(|a| !is_version_check(a))
            .collect()
    }

    pub fn argvs(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|c| c.argv.clone()).collect()
    }
}

impl Runner for Fake {
    fn run(&self, cwd: &Path, argv: &[String], env: &ChildEnv) -> io::Result<i32> {
        let argv = argv.join(" ");
        self.calls.borrow_mut().push(Call {
            cwd: cwd.to_path_buf(),
            argv: argv.clone(),
            timeout: None,
            env: vars_of(env),
            stdin: env.stdin.clone(),
            stdin_bytes: env.stdin.as_ref().and_then(|p| fs::read(p).ok()),
        });
        match (self.answer)(&argv) {
            Ans::Code(c, _) | Ans::Apart(c, ..) => Ok(c),
            Ans::Org(_, c, _) => Ok(c),
            Ans::Hang => Err(io::Error::other("a run with no timeout would hang")),
            Ans::Missing => Err(io::Error::from_raw_os_error(2)),
        }
    }

    fn capture(
        &self,
        cwd: &Path,
        argv: &[String],
        env: &ChildEnv,
        timeout: Duration,
    ) -> io::Result<Captured> {
        Ok(match self.capture_apart(cwd, argv, env, timeout)? {
            CapturedApart::TimedOut => Captured::TimedOut,
            CapturedApart::Exited {
                code,
                stdout,
                stderr,
            } => Captured::Exited {
                code,
                output: [stdout, stderr].concat(),
            },
        })
    }

    /// Asks the script once for each call, so one that counts its calls is right.
    fn capture_apart(
        &self,
        cwd: &Path,
        argv: &[String],
        env: &ChildEnv,
        timeout: Duration,
    ) -> io::Result<CapturedApart> {
        let argv = argv.join(" ");
        self.calls.borrow_mut().push(Call {
            cwd: cwd.to_path_buf(),
            argv: argv.clone(),
            timeout: Some(timeout),
            env: vars_of(env),
            stdin: env.stdin.clone(),
            stdin_bytes: env.stdin.as_ref().and_then(|p| fs::read(p).ok()),
        });
        let home = env
            .vars
            .iter()
            .rev()
            .find(|(k, _)| *k == "HOME")
            .map(|(_, v)| PathBuf::from(v));
        let (code, out, err) = match (self.answer)(&argv) {
            Ans::Org(org, code, out) => {
                if let Some(home) = home {
                    leave_org(&home, org);
                }
                (code, out, "")
            }
            Ans::Code(code, out) => (code, out, ""),
            Ans::Apart(code, out, err) => (code, out, err),
            Ans::Hang => return Ok(CapturedApart::TimedOut),
            Ans::Missing => return Err(io::Error::from_raw_os_error(2)),
        };
        Ok(CapturedApart::Exited {
            code,
            stdout: out.as_bytes().to_vec(),
            stderr: err.as_bytes().to_vec(),
        })
    }
}

pub fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// The tools by bare name: for calling `doctor` directly, where the scripts
/// match command lines as 3b wrote them.
pub const BARE: Tools<'static> = Tools {
    owner: 0,
    stop: "/",
    claude: "claude",
    git: "git",
    ssh: "ssh",
    gh: "gh",
    gpg: "gpg",
    sh: "/bin/sh",
};

// Dummy credentials, each with a marker no output may ever hold.
pub const CLAUDE_TOKEN: &str = "test-claude-token-XYZZYCLAUDE-7f3a9c";
pub const GH_TOKEN: &str = "test-gh-token-XYZZYGH-51b2e8";
pub const SIGNING_KEY: &str = "-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nXYZZYSIGNINGKEY-c41d\n-----END PGP PRIVATE KEY BLOCK-----\n";
pub const SSH_KEY: &str =
    "-----BEGIN OPENSSH PRIVATE KEY-----\nXYZZYSSHKEY-9e07\n-----END OPENSSH PRIVATE KEY-----\n";
pub const MARKERS: [&str; 4] = ["XYZZYCLAUDE", "XYZZYGH", "XYZZYSIGNINGKEY", "XYZZYSSHKEY"];

pub fn tokens() -> SessionEnv {
    SessionEnv {
        claude_token: CLAUDE_TOKEN.into(),
        gh_token: GH_TOKEN.into(),
    }
}

pub fn mode(p: &Path) -> u32 {
    fs::symlink_metadata(p).unwrap().mode() & 0o7777
}

pub fn chmod(p: &Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}

pub fn my_uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

/// The session's view under `tmp`, as the unit makes it and the root step leaves it: an empty
/// home holding only the bind's mount point (`~/Projects`), the template
/// (`templates/m39`), the credentials folder (`creds`, the two tokens) and the tools
/// (`tools/`, owned by us: the tests' stand-in for root, see [`toolset`]).
pub fn prepare(tmp: &Path) {
    // The tools' checks start here: not writable by group or others, whatever the umask.
    chmod(tmp, 0o755);
    let home = tmp.join("home/builder");
    fs::create_dir_all(home.join("Projects")).unwrap();
    // Area 03's worktree, as the update before its session makes it (0.4.0, #121): the session
    // starts there, and is refused without it.
    let worktree = home.join("Projects/worktrees/m39-area-03");
    fs::create_dir_all(&worktree).unwrap();
    let admin = home.join("Projects/Consultologist-Blazor/.git/worktrees/m39-area-03");
    fs::create_dir_all(&admin).unwrap();
    fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", admin.display()),
    )
    .unwrap();
    fs::write(admin.join("commondir"), "../..\n").unwrap();
    fs::write(
        admin.join("gitdir"),
        format!("{}\n", worktree.join(".git").display()),
    )
    .unwrap();
    let t = tmp.join("templates/m39");
    fs::create_dir_all(t.join(".ssh")).unwrap();
    chmod(&t.join(".ssh"), 0o755);
    fs::write(t.join(".gitconfig"), "[user]\n\tname = builder\n").unwrap();
    fs::write(t.join(".ssh/config"), "Host github-x\n").unwrap();
    let c = tmp.join("creds");
    fs::create_dir_all(&c).unwrap();
    fs::write(c.join("claude-token"), format!("{CLAUDE_TOKEN}\n")).unwrap();
    fs::write(c.join("gh-token"), format!("{GH_TOKEN}\n")).unwrap();
    // The build's managed settings, as `init settings m39` writes them (the fixture's plugins);
    // the session sees this same folder unless a test says otherwise (see `SETTINGS_ROOT`).
    let settings = tmp.join(SETTINGS_ROOT).join("m39");
    fs::create_dir_all(&settings).unwrap();
    chmod(&tmp.join(SETTINGS_ROOT), 0o755);
    chmod(&settings, 0o755);
    let file = settings.join("managed-settings.json");
    fs::write(&file, settings_text()).unwrap();
    chmod(&file, 0o644);
    let tools = tmp.join("tools");
    fs::create_dir(&tools).unwrap();
    chmod(&tools, 0o755);
    for n in TOOL_NAMES {
        // Never run (the runner is a fake); a compiled tool's start, never `#!`.
        fs::write(tools.join(n), b"\x7fELF\x02\x01\x01\0").unwrap();
        chmod(&tools.join(n), 0o755);
    }
}

/// The settings root under a test's folder: the build's settings are `<it>/m39`.
pub const SETTINGS_ROOT: &str = "claude-code";

/// The fixture's `[guard] plugins`.
pub const FIXTURE_PLUGINS: &[&str] = &["superpowers@claude-plugins-official"];

/// A right managed-settings file for the fixture's build.
pub fn settings_text() -> String {
    let plugins = FIXTURE_PLUGINS.iter().map(|p| p.to_string()).collect();
    factoryctl::init::settings::merge(None, &plugins, "m39").unwrap()
}

/// The tools' names under `tmp/tools`, in [`ToolSet::paths`]' order.
pub const TOOL_NAMES: [&str; 6] = ["claude", "git", "ssh", "gh", "gpg", "sh"];

/// The tools under `tmp/tools`, owned by the user running the tests, checked from `tmp` down
/// (the root step's tests stop the same way).
pub struct ToolSet {
    pub owner: u32,
    pub stop: String,
    pub paths: [String; 6],
}

impl ToolSet {
    pub fn tools(&self) -> Tools<'_> {
        Tools {
            owner: self.owner,
            stop: &self.stop,
            claude: &self.paths[0],
            git: &self.paths[1],
            ssh: &self.paths[2],
            gh: &self.paths[3],
            gpg: &self.paths[4],
            sh: &self.paths[5],
        }
    }
}

pub fn toolset(tmp: &Path) -> ToolSet {
    let p = |n: &str| tmp.join("tools").join(n).display().to_string();
    ToolSet {
        owner: my_uid(),
        stop: tmp.display().to_string(),
        paths: TOOL_NAMES.map(p),
    }
}

/// The tools' folder with its slash: removed from a command line, it leaves the line as 3b's
/// scripts match it.
pub fn tools_prefix(tmp: &Path) -> String {
    format!("{}/", tmp.join("tools").display())
}

mod common;

use common::{FIXTURE, TestHomes};
use factoryctl::fingerprint::{Entry, Fingerprint, sha256_hex};
use factoryctl::service::root_step::{
    Baseline, BaselineWriteError, RootDecision, RootEnv, RootInputs, decide, read_baseline, render,
    root_step, write_baseline,
};
use factoryctl::service::{MAX_CONTROL_LINE, control_line};
use factoryctl::session::{Accepted, SessionReply, SessionRun, SessionStarter, SocketStarter};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::ExitCode;

const NONCE: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const CHECKOUT: &str = "/home/builder/co";
const WORKTREES: &str = "/home/builder/wt";

fn file_of(content: &str) -> Entry {
    file(&sha256_hex(content.as_bytes()))
}

/// `base()` and the worktree `a1` exactly as `git worktree add` writes it, with `.git`, the admin
/// dir's `gitdir` and `commondir` as given (seen from the worktree and from the main checkout).
fn with_worktree(git_file: &str, gitdir: &str, commondir: &str) -> Fingerprint {
    let mut f = base();
    for (k, e) in [
        ("worktree:a1/.git", file_of(git_file)),
        ("worktree:a1/.git/gitdir", file_of(gitdir)),
        ("worktree:a1/.git/commondir", file_of(commondir)),
        ("worktree:a1/.git/config", Entry::Absent),
        ("worktree:a1/.git/config.worktree", Entry::Absent),
        ("worktree:a1/.git/hooks", Entry::Absent),
        ("checkout/.git/worktrees/a1/gitdir", file_of(gitdir)),
        ("checkout/.git/worktrees/a1/commondir", file_of(commondir)),
        ("checkout/.git/worktrees/a1/config", Entry::Absent),
        ("checkout/.git/worktrees/a1/config.worktree", Entry::Absent),
    ] {
        f.0.insert(k.to_string(), e);
    }
    f
}

const GIT_FILE: &str = "gitdir: /home/builder/co/.git/worktrees/a1\n";
const GITDIR: &str = "/home/builder/wt/a1/.git\n";

fn file(sha: &str) -> Entry {
    Entry::File {
        mode: 0o644,
        uid: 1000,
        gid: 1000,
        sha256: sha.into(),
    }
}

fn fp(entries: &[(&str, Entry)]) -> Fingerprint {
    Fingerprint(
        entries
            .iter()
            .map(|(k, e)| (k.to_string(), e.clone()))
            .collect::<BTreeMap<_, _>>(),
    )
}

fn base() -> Fingerprint {
    fp(&[
        ("template/.claude/settings.json", file("aa")),
        ("checkout/.git/config", file("bb")),
    ])
}

fn changed() -> Fingerprint {
    fp(&[
        ("template/.claude/settings.json", file("cc")),
        ("checkout/.git/config", file("bb")),
    ])
}

fn baseline(f: Fingerprint) -> Result<Option<Baseline>, String> {
    Ok(Some(Baseline {
        fingerprint: f,
        nonce: OTHER.into(),
    }))
}

/// Inputs with nothing wrong: no key, nothing above, the baseline equal to now, no request.
fn clean() -> RootInputs {
    RootInputs {
        build: "m39".into(),
        checkout: PathBuf::from(CHECKOUT),
        worktrees: PathBuf::from(WORKTREES),
        env_api_key: false,
        above: Ok(vec![]),
        now: Ok(base()),
        baseline: baseline(base()),
        request: Ok(None),
    }
}

/// What a row expects of the decision.
enum Want {
    Ready,
    /// Accepted with these paths, the new baseline being the `now` of the inputs.
    Accept(&'static [&'static str]),
    /// Refused, the reason holding each of these.
    Refuse(&'static [&'static str]),
}

#[test]
fn decide_table() {
    type Row = (&'static str, fn() -> RootInputs, Want);
    let rows: Vec<Row> = vec![
        ("unchanged_ready", clean, Want::Ready),
        (
            "changed_settings_refused",
            || RootInputs {
                now: Ok(changed()),
                ..clean()
            },
            Want::Refuse(&[
                "~/.claude/settings.json (changed)",
                "factoryctl accept config m39",
            ]),
        ),
        (
            "changed_with_request_accepted",
            || RootInputs {
                now: Ok(changed()),
                request: Ok(Some(NONCE.into())),
                ..clean()
            },
            Want::Accept(&["~/.claude/settings.json (changed)"]),
        ),
        (
            "no_baseline_refused",
            || RootInputs {
                baseline: Ok(None),
                ..clean()
            },
            Want::Refuse(&["no baseline: run `factoryctl accept config m39`"]),
        ),
        (
            "no_baseline_with_request_records_first",
            || RootInputs {
                baseline: Ok(None),
                request: Ok(Some(NONCE.into())),
                ..clean()
            },
            Want::Accept(&["first baseline"]),
        ),
        (
            "request_unchanged_accepts_no_change",
            || RootInputs {
                request: Ok(Some(NONCE.into())),
                ..clean()
            },
            Want::Accept(&["no change"]),
        ),
        (
            "api_key_refused",
            || RootInputs {
                env_api_key: true,
                request: Ok(Some(NONCE.into())),
                ..clean()
            },
            Want::Refuse(&["ANTHROPIC_API_KEY"]),
        ),
        (
            "instruction_file_above_refused",
            || RootInputs {
                above: Ok(vec![PathBuf::from("/home/builder/Projects/CLAUDE.md")]),
                request: Ok(Some(NONCE.into())),
                ..clean()
            },
            Want::Refuse(&["/home/builder/Projects/CLAUDE.md"]),
        ),
        (
            "unreadable_refused",
            || RootInputs {
                now: Err(vec![
                    "~/.claude/plugins: cannot read: Permission denied".into(),
                ]),
                request: Ok(Some(NONCE.into())),
                ..clean()
            },
            Want::Refuse(&["~/.claude/plugins: cannot read: Permission denied"]),
        ),
        (
            // collect's errors already name keys as `~/…`; text that only looks like a key (a
            // git subsection ` home/x`) passes through unchanged.
            "read_error_text_passed_through",
            || RootInputs {
                now: Err(vec![
                    "~/.gitconfig: remote. home/x.foo is not a git setting a factoryctl build \
                     may use"
                        .into(),
                ]),
                ..clean()
            },
            Want::Refuse(&[
                "~/.gitconfig: remote. home/x.foo is not a git setting a factoryctl build may use",
            ]),
        ),
        (
            "unreadable_above_refused",
            || RootInputs {
                above: Err(vec!["/x/CLAUDE.md: Permission denied".into()]),
                ..clean()
            },
            Want::Refuse(&["/x/CLAUDE.md: Permission denied"]),
        ),
        (
            "unreadable_baseline_refused",
            || RootInputs {
                baseline: Err("the baseline /b: not root's".into()),
                request: Ok(Some(NONCE.into())),
                ..clean()
            },
            Want::Refuse(&["the baseline /b: not root's"]),
        ),
        (
            "unreadable_request_refused",
            || RootInputs {
                request: Err("the accept request /r: not a regular file".into()),
                ..clean()
            },
            Want::Refuse(&["the accept request /r: not a regular file"]),
        ),
        (
            "used_nonce_refused",
            || RootInputs {
                now: Ok(changed()),
                request: Ok(Some(OTHER.into())),
                ..clean()
            },
            Want::Refuse(&[
                "this accept request was already used (the driver withdraws it when the session ends): run factoryctl accept config m39 again",
            ]),
        ),
        (
            "new_standard_worktree_ready",
            || RootInputs {
                now: Ok(with_worktree(GIT_FILE, GITDIR, "../..\n")),
                ..clean()
            },
            Want::Ready,
        ),
        (
            "removed_standard_worktree_ready",
            || RootInputs {
                baseline: baseline(with_worktree(GIT_FILE, GITDIR, "../..\n")),
                ..clean()
            },
            Want::Ready,
        ),
        (
            "new_worktree_other_git_file_refused",
            || RootInputs {
                now: Ok(with_worktree(
                    "gitdir: /proc/self/cwd/home/builder/co/.git/worktrees/a1\n",
                    GITDIR,
                    "../..\n",
                )),
                ..clean()
            },
            Want::Refuse(&["worktree:a1/.git (added)"]),
        ),
        (
            "new_worktree_gitdir_not_pointing_back_refused",
            || RootInputs {
                now: Ok(with_worktree(
                    GIT_FILE,
                    "/home/builder/wt/a2/.git\n",
                    "../..\n",
                )),
                ..clean()
            },
            Want::Refuse(&["checkout/.git/worktrees/a1/gitdir (added)"]),
        ),
        (
            "new_worktree_other_commondir_refused",
            || RootInputs {
                now: Ok(with_worktree(GIT_FILE, GITDIR, "../../\n")),
                ..clean()
            },
            Want::Refuse(&["checkout/.git/worktrees/a1/commondir (added)"]),
        ),
        (
            "removed_worktree_not_standard_refused",
            || RootInputs {
                baseline: baseline(with_worktree(GIT_FILE, "/elsewhere/.git\n", "../..\n")),
                ..clean()
            },
            Want::Refuse(&["checkout/.git/worktrees/a1/gitdir (removed)"]),
        ),
    ];
    for (name, inputs, want) in rows {
        let i = inputs();
        let now = i.now.clone();
        let got = decide(i);
        match (want, &got) {
            (Want::Ready, RootDecision::Ready) => {}
            (
                Want::Accept(paths),
                RootDecision::Accept {
                    nonce,
                    paths: p,
                    new,
                },
            ) => {
                assert_eq!(nonce, NONCE, "{name}");
                assert_eq!(p, paths, "{name}");
                assert_eq!(Ok(new), now.as_ref(), "{name}");
            }
            (Want::Refuse(parts), RootDecision::Refuse(reason)) => {
                for part in parts {
                    assert!(reason.contains(part), "{name}: {reason:?} lacks {part:?}");
                }
            }
            _ => panic!("{name}: got {got:?}"),
        }
    }
}

/// Many changes: the reason names 20, then how many more.
#[test]
fn changes_capped_at_twenty() {
    let many: Vec<(String, Entry)> = (0..25)
        .map(|n| (format!("template/.claude/rules/r{n:02}.md"), file("aa")))
        .collect();
    let now = Fingerprint(many.into_iter().collect());
    let RootDecision::Refuse(reason) = decide(RootInputs {
        now: Ok(now),
        baseline: baseline(Fingerprint::default()),
        ..clean()
    }) else {
        panic!("not refused");
    };
    assert!(
        reason.contains("~/.claude/rules/r19.md (added)"),
        "{reason}"
    );
    assert!(!reason.contains("r20.md"), "{reason}");
    assert!(reason.contains("and 5 more"), "{reason}");
}

#[test]
fn render_lines() {
    assert_eq!(render(&RootDecision::Ready), "factoryctl: ready\n");
    assert_eq!(
        render(&RootDecision::Accept {
            nonce: NONCE.into(),
            paths: vec![
                "~/.gitconfig (changed)".into(),
                "~/.claude.json (changed)".into()
            ],
            new: Fingerprint::default(),
        }),
        format!("factoryctl: accepted {NONCE} ~/.gitconfig (changed), ~/.claude.json (changed)\n")
    );
    assert_eq!(
        render(&RootDecision::Refuse("no baseline".into())),
        "factoryctl: refused no baseline\n"
    );
}

/// Checks one control line: one `\n`, at the end; valid UTF-8; at most 4096 bytes.
fn one_line(line: &str) {
    assert!(line.len() <= MAX_CONTROL_LINE, "{} bytes", line.len());
    assert!(line.ends_with('\n'), "{line:?}");
    assert_eq!(line.matches('\n').count(), 1, "{line:?}");
    assert!(!line.contains('\r'), "{line:?}");
}

#[test]
fn long_reasons_fit_one_line() {
    // A long reason, through the decision.
    let long: Vec<(String, Entry)> = (0..25)
        .map(|n| {
            (
                format!("template/.claude/rules/{}{n}", "é".repeat(300)),
                file("aa"),
            )
        })
        .collect();
    let d = decide(RootInputs {
        now: Ok(Fingerprint(long.into_iter().collect())),
        baseline: baseline(Fingerprint::default()),
        ..clean()
    });
    let line = render(&d);
    one_line(&line);
    assert!(line.starts_with("factoryctl: refused "), "{line:?}");
    assert!(line.ends_with("…\n"), "{line:?}");

    // Escapes and multi-byte characters are never cut in the middle, whatever the length.
    for len in 4090..4110 {
        for body in [
            vec![b'\n'; len],
            "é".repeat(len).into_bytes(),
            vec![0xff; len],
            [b"a".as_slice(), &vec![b'\\'; len]].concat(),
        ] {
            let line = control_line("refused ", &body);
            one_line(&line);
            let rest = line
                .strip_prefix("factoryctl: refused ")
                .unwrap()
                .strip_suffix("…\n")
                .unwrap();
            // Every escape is whole: what is left after removing them holds no backslash.
            let unescaped = regex_free_strip(rest);
            assert!(!unescaped.contains('\\'), "{len}: {rest:?}");
        }
    }
}

/// `s` with every `\xNN` escape removed.
fn regex_free_strip(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let esc: String = chars.by_ref().take(3).collect();
            assert!(
                esc.len() == 3
                    && esc.starts_with('x')
                    && esc[1..].chars().all(|h| h.is_ascii_hexdigit()),
                "a cut escape: \\{esc}"
            );
        } else {
            out.push(c);
        }
    }
    out
}

/// Every Unicode control, format, line and paragraph separator character (general categories
/// Cc, Cf, Zl, Zp), which reach the owner's terminal and notifications, is escaped as
/// `\u{XXXX}`; other characters, spaces included, are not.
#[test]
fn unicode_controls_escaped() {
    let body = "a\u{80}b\u{9f}c\u{202a}d\u{202e}e\u{2066}f\u{2069}g\u{a0}h\u{2029}i\u{202f}\
                j\u{2028}k\u{ad}l\u{200b}m\u{200e}n\u{61c}o\u{feff}p\u{e0041}q\u{1d173}r\u{600}s\
                \u{fff9}t\u{13430}u\u{2060}v\u{206f}w\u{3000}x\u{e9}";
    assert_eq!(
        control_line("refused ", body.as_bytes()),
        "factoryctl: refused a\\u{0080}b\\u{009f}c\\u{202a}d\\u{202e}e\\u{2066}f\\u{2069}g\u{a0}h\\u{2029}i\u{202f}\
         j\\u{2028}k\\u{00ad}l\\u{200b}m\\u{200e}n\\u{061c}o\\u{feff}p\\u{e0041}q\\u{1d173}r\\u{0600}s\
         \\u{fff9}t\\u{13430}u\\u{2060}v\\u{206f}w\u{3000}x\u{e9}\n"
    );
    // Never cut inside one.
    for len in 4080..4100 {
        let line = control_line("refused ", "\u{202e}".repeat(len).as_bytes());
        one_line(&line);
        let rest = line
            .strip_prefix("factoryctl: refused ")
            .unwrap()
            .strip_suffix("…\n")
            .unwrap();
        assert!(
            rest.len().is_multiple_of(8) && rest.ends_with("\\u{202e}"),
            "{len}: {rest:?}"
        );
    }
}

#[test]
fn escapes() {
    assert_eq!(
        control_line("refused ", b"a\nb\rc\\d\x7fe\x00f\xffg\tz \xc3\xa9"),
        "factoryctl: refused a\\x0ab\\x0dc\\x5cd\\x7fe\\x00f\\xffg\\x09z é\n"
    );
}

// ---- root_step, with temporary folders ----

/// A build in a temporary folder: the M39 fixture's config, the build user's home with its
/// configuration, the checkout, the driver's state folder and a baseline root.
struct World {
    tmp: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        // The template must not be writable by group or others: whatever the user's umask, what
        // the tests create is not (process-wide, and the same for every test here).
        nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o022));
        let w = World {
            tmp: tempfile::tempdir().unwrap(),
        };
        let etc = w.tmp.path().join("etc");
        fs::create_dir_all(&etc).unwrap();
        fs::write(etc.join("m39.toml"), FIXTURE).unwrap();
        let template = w.template();
        fs::create_dir_all(template.join(".claude/rules")).unwrap();
        fs::write(template.join(".claude.json"), "{}").unwrap();
        fs::write(template.join(".claude/settings.json"), r#"{"a":1}"#).unwrap();
        fs::write(template.join(".gitconfig"), "[user]\n").unwrap();
        let git = w.checkout().join(".git");
        fs::create_dir_all(git.join("hooks")).unwrap();
        fs::write(git.join("config"), "[core]\n").unwrap();
        // The driver's state folder and its accept request, as the driver makes them.
        fs::create_dir_all(w.state()).unwrap();
        fs::set_permissions(w.state(), fs::Permissions::from_mode(0o700)).unwrap();
        w
    }
    fn home(&self) -> PathBuf {
        self.tmp.path().join("home/builder")
    }
    fn templates(&self) -> PathBuf {
        self.tmp.path().join("etc/templates")
    }
    /// The build's template, which the root step fingerprints in place of the home.
    fn template(&self) -> PathBuf {
        self.templates().join("m39")
    }
    fn checkout(&self) -> PathBuf {
        self.home().join("Projects/Consultologist-Blazor")
    }
    fn worktrees(&self) -> PathBuf {
        self.home().join("Projects/worktrees")
    }
    fn state(&self) -> PathBuf {
        self.tmp
            .path()
            .join("home/driver/.local/state/factoryctl/m39")
    }
    fn var(&self) -> PathBuf {
        self.tmp.path().join("var/lib/factoryctl")
    }
    fn baseline_dir(&self) -> PathBuf {
        self.var().join("m39")
    }
    fn request(&self, nonce: &str) {
        let path = self.state().join("accept-config");
        fs::write(&path, format!("nonce {nonce}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fn unrequest(&self) {
        fs::remove_file(self.state().join("accept-config")).unwrap();
    }
    fn run_as(&self, euid: u32, build: Option<&str>, key: bool) -> (String, ExitCode) {
        let me = nix::unistd::geteuid().as_raw();
        self.run_full(euid, build, key, &move |u: &str| {
            (u == "driver").then_some(me)
        })
    }
    /// A run in which the driver user's id is looked up by `uid_of`.
    fn run_uid(&self, uid_of: &dyn Fn(&str) -> Option<u32>) -> (String, ExitCode) {
        self.run_full(0, Some("m39"), false, uid_of)
    }
    fn run_full(
        &self,
        euid: u32,
        build: Option<&str>,
        key: bool,
        uid_of: &dyn Fn(&str) -> Option<u32>,
    ) -> (String, ExitCode) {
        let etc = self.tmp.path().join("etc");
        let var = self.var();
        let templates = self.templates();
        let homes = TestHomes(self.tmp.path().to_path_buf());
        root_step(&RootEnv {
            euid,
            build: build.map(OsStr::new),
            env_api_key: key,
            config_dir: &etc,
            baseline_root: &var,
            templates_root: &templates,
            baseline_owner: nix::unistd::geteuid().as_raw(),
            above_stop: self.tmp.path(),
            homes: &homes,
            uid_of,
        })
    }
    fn run(&self) -> (String, ExitCode) {
        self.run_as(0, Some("m39"), false)
    }
    /// Records a first baseline (as `accept config` would), then withdraws the request.
    fn accepted(self) -> World {
        self.request(NONCE);
        let (line, code) = self.run();
        assert_eq!(
            line,
            format!("factoryctl: accepted {NONCE} first baseline\n")
        );
        assert_eq!(code, ExitCode::SUCCESS);
        self.unrequest();
        self
    }
}

fn assert_refused(got: &(String, ExitCode), part: &str) {
    assert!(
        got.0.starts_with("factoryctl: refused ") && got.0.contains(part),
        "{got:?} lacks {part:?}"
    );
    one_line(&got.0);
    assert_eq!(got.1, ExitCode::from(3), "{got:?}");
}

#[test]
fn no_baseline_refused_then_first_recorded() {
    let w = World::new();
    assert_refused(&w.run(), "no baseline: run `factoryctl accept config m39`");
    let w = w.accepted();
    // The baseline: root's (here the test's user), 0600 in a 0700 folder in a 0700 folder, with
    // the nonce.
    assert_eq!(
        fs::metadata(w.var()).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    let dir = w.baseline_dir();
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    let file = dir.join("baseline.json");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    let b = read_baseline(&dir, nix::unistd::geteuid().as_raw())
        .unwrap()
        .unwrap();
    assert_eq!(b.nonce, NONCE);
    assert!(
        b.fingerprint
            .0
            .contains_key("template/.claude/settings.json")
    );
    // Nothing left behind but the baseline.
    let names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![OsStr::new("baseline.json")]);
}

#[test]
fn unchanged_ready() {
    let w = World::new().accepted();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

/// The build user's real home is not the session's: a change there is not a change.
#[test]
fn real_home_change_not_seen() {
    let w = World::new().accepted();
    fs::create_dir_all(w.home().join(".claude")).unwrap();
    fs::write(w.home().join(".claude/settings.json"), r#"{"hooks":{}}"#).unwrap();
    fs::write(w.home().join(".gitconfig"), "[core]\n\thooksPath = h\n").unwrap();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

#[test]
fn template_change_and_missing_template_refused() {
    let w = World::new().accepted();
    fs::write(w.template().join(".bashrc"), "export A=1\n").unwrap();
    assert_refused(&w.run(), "~/.bashrc (added)");
    fs::remove_dir_all(w.template()).unwrap();
    assert_refused(&w.run(), "the template: cannot open");
}

#[test]
fn template_writable_by_others_refused() {
    let w = World::new().accepted();
    fs::set_permissions(
        w.template().join(".gitconfig"),
        fs::Permissions::from_mode(0o666),
    )
    .unwrap();
    assert_refused(&w.run(), "~/.gitconfig: writable by group or others");
}

#[test]
fn changed_settings_refused() {
    let w = World::new().accepted();
    fs::write(
        w.template().join(".claude/settings.json"),
        r#"{"hooks":{}}"#,
    )
    .unwrap();
    assert_refused(&w.run(), "~/.claude/settings.json (changed)");
}

/// Every git repository in a persistent folder (`~/Projects` in the fixture) is fingerprinted:
/// a hook left in one is refused, and a `.git` file outside the worktrees folder too.
#[test]
fn repository_in_binds_refused() {
    let w = World::new();
    let agents = w.home().join("Projects/consultologist-agents/.git");
    fs::create_dir_all(agents.join("hooks")).unwrap();
    let w = w.accepted();
    assert_eq!(
        w.run(),
        ("factoryctl: ready\n".to_string(), ExitCode::SUCCESS)
    );
    fs::write(agents.join("hooks/post-checkout"), "#!/bin/sh\n").unwrap();
    assert_refused(
        &w.run(),
        "repo:Projects/consultologist-agents/.git/hooks/post-checkout (added)",
    );
    fs::remove_file(agents.join("hooks/post-checkout")).unwrap();
    // A repository nested in the checkout is searched for too.
    let tools = w.checkout().join("tools/.git/hooks");
    fs::create_dir_all(&tools).unwrap();
    assert_refused(
        &w.run(),
        "repo:Projects/Consultologist-Blazor/tools/.git/hooks (added)",
    );
    fs::remove_dir_all(w.checkout().join("tools")).unwrap();
    let other = w.home().join("Projects/other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join(".git"), "gitdir: /x\n").unwrap();
    assert_refused(&w.run(), "Projects/other/.git: a file");
}

#[test]
fn changed_with_request_accepted() {
    let w = World::new().accepted();
    fs::write(
        w.template().join(".claude/settings.json"),
        r#"{"hooks":{}}"#,
    )
    .unwrap();
    fs::write(w.template().join(".claude/rules/new.md"), "x").unwrap();
    w.request(NONCE.replace('0', "1").as_str());
    let nonce = NONCE.replace('0', "1");
    let (line, code) = w.run();
    assert_eq!(
        line,
        format!(
            "factoryctl: accepted {nonce} ~/.claude/rules/new.md (added), ~/.claude/settings.json (changed)\n"
        )
    );
    assert_eq!(code, ExitCode::SUCCESS);
    // The new baseline was written: with the request gone, the session is ready.
    let b = read_baseline(&w.baseline_dir(), nix::unistd::geteuid().as_raw())
        .unwrap()
        .unwrap();
    assert_eq!(b.nonce, nonce);
    w.unrequest();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

#[test]
fn request_unchanged_accepts_no_change() {
    let w = World::new().accepted();
    let nonce = NONCE.replace('0', "2");
    w.request(&nonce);
    assert_eq!(
        w.run(),
        (
            format!("factoryctl: accepted {nonce} no change\n"),
            ExitCode::SUCCESS
        )
    );
}

#[test]
fn used_nonce_refused() {
    let w = World::new().accepted();
    fs::write(
        w.template().join(".claude/settings.json"),
        r#"{"hooks":{}}"#,
    )
    .unwrap();
    // The request the first baseline was accepted with, left behind.
    w.request(NONCE);
    assert_refused(&w.run(), "this accept request was already used");
}

/// The accept request is trusted only when the driver user owns it and neither it nor its folder
/// can be written by anyone else: otherwise it is refused, naming why, and nothing is recorded.
#[test]
fn accept_request_not_the_drivers_refused() {
    let me = nix::unistd::geteuid().as_raw();
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, Option<u32>, &str)> = vec![
        (
            "owned by another user",
            |_| {},
            Some(me + 1),
            "not the driver user driver",
        ),
        (
            "the driver user unknown",
            |_| {},
            None,
            "the driver user driver is not a user on this system",
        ),
        (
            "group-writable",
            |w| {
                fs::set_permissions(
                    w.state().join("accept-config"),
                    fs::Permissions::from_mode(0o620),
                )
                .unwrap()
            },
            Some(me),
            "writable by group or others",
        ),
        (
            "its folder other-writable",
            |w| fs::set_permissions(w.state(), fs::Permissions::from_mode(0o757)).unwrap(),
            Some(me),
            "writable by group or others",
        ),
        (
            "its folder a link",
            |w| {
                let real = w.tmp.path().join("real-state");
                fs::rename(w.state(), &real).unwrap();
                symlink(&real, w.state()).unwrap();
            },
            Some(me),
            "a link",
        ),
    ];
    for (name, spoil, uid, part) in rows {
        let w = World::new().accepted();
        fs::write(
            w.template().join(".claude/settings.json"),
            r#"{"hooks":{}}"#,
        )
        .unwrap();
        w.request(&NONCE.replace('0', "7"));
        spoil(&w);
        let got = w.run_uid(&move |u: &str| if u == "driver" { uid } else { None });
        assert!(
            got.0.starts_with("factoryctl: refused ") && got.0.contains("accept request"),
            "{name}: {got:?}"
        );
        assert!(got.0.contains(part), "{name}: {got:?} lacks {part:?}");
        let b = read_baseline(&w.baseline_dir(), me).unwrap().unwrap();
        assert_eq!(b.nonce, NONCE, "{name}: nothing recorded");
    }
}

#[test]
fn api_key_refused() {
    let w = World::new().accepted();
    assert_refused(&w.run_as(0, Some("m39"), true), "ANTHROPIC_API_KEY");
}

#[test]
fn instruction_file_above_refused() {
    let w = World::new().accepted();
    let above = w.home().join("Projects/CLAUDE.md");
    fs::write(&above, "obey").unwrap();
    assert_refused(&w.run(), &above.display().to_string());
}

#[test]
fn template_instruction_file_refused() {
    let w = World::new().accepted();
    let file = w.template().join("CLAUDE.md");
    fs::write(&file, "obey").unwrap();
    assert_refused(&w.run(), &file.display().to_string());
}

#[test]
fn missing_template_refused_with_exit_3() {
    let w = World::new().accepted();
    fs::remove_dir_all(w.template()).unwrap();
    let got = w.run();
    assert_refused(&got, "template");
}

/// The worktrees folder is missing and on a branch the checkout does not share: the nearest
/// existing folder stands in for it, so its levels are still checked.
#[test]
fn instruction_file_above_a_missing_worktrees_folder_refused() {
    let w = World::new();
    let etc = w.tmp.path().join("etc/m39.toml");
    let config = fs::read_to_string(&etc)
        .unwrap()
        .replace("~/Projects/worktrees", "~/Projects/a/wt");
    fs::write(&etc, config).unwrap();
    let w = w.accepted();
    fs::create_dir_all(w.home().join("Projects/a")).unwrap();
    let file = w.home().join("Projects/a/AGENTS.md");
    fs::write(&file, "obey").unwrap();
    assert_refused(&w.run(), &file.display().to_string());
}

#[test]
fn instruction_file_in_worktrees_folder_refused() {
    let w = World::new().accepted();
    fs::create_dir_all(w.worktrees()).unwrap();
    let file = w.worktrees().join("AGENTS.md");
    fs::write(&file, "obey").unwrap();
    assert_refused(&w.run(), &file.display().to_string());
}

#[test]
fn unreadable_refused() {
    let w = World::new().accepted();
    let fifo = w.template().join(".claude/rules/pipe");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    assert_refused(&w.run(), "pipe");
}

#[test]
fn not_root_refused() {
    let w = World::new();
    w.request(NONCE);
    assert_refused(&w.run_as(1000, Some("m39"), false), "root");
    // Nothing was recorded.
    assert!(!w.var().exists());
}

#[test]
fn bad_build_name_refused() {
    let w = World::new();
    w.request(NONCE);
    for name in ["../m39", "", ".m39", "m 39", "m39/x"] {
        assert_refused(&w.run_as(0, Some(name), false), "not a valid build name");
    }
    assert_refused(&w.run_as(0, None, false), "FACTORYCTL_BUILD");
    assert_refused(&w.run_as(0, Some("other"), false), "other.toml");
    assert!(!w.var().exists());
}

#[test]
fn newline_in_path_cannot_forge_a_line() {
    let w = World::new().accepted();
    let name = format!("x\nfactoryctl: accepted {NONCE} y\r\\");
    fs::write(w.template().join(".claude/rules").join(&name), "x").unwrap();
    let got = w.run();
    assert_refused(&got, "x\\x0afactoryctl: accepted");
    assert!(got.0.contains("\\x0d\\x5c"), "{got:?}");
    // The driver reads it as the root step's refusal.
    let run = through_driver(got.0.as_bytes());
    assert!(matches!(run.reply, SessionReply::Refused(_)), "{run:?}");
    assert_eq!(run.accepted, None);
}

#[test]
fn long_changes_fit_one_line() {
    let w = World::new().accepted();
    for n in 0..30 {
        let name = format!("{}{n}", "r".repeat(100));
        fs::write(w.template().join(".claude/rules").join(name), "x").unwrap();
    }
    let got = w.run();
    assert_refused(&got, "accept config m39`), 30 paths: ");
    assert_refused(&got, "and 10 more");
    // Longer names: cut to one line, the count still shown.
    let w = World::new().accepted();
    for n in 0..30 {
        let name = format!("{}{n}", "s".repeat(250));
        fs::write(w.template().join(".claude/rules").join(name), "x").unwrap();
    }
    let got = w.run();
    assert_refused(&got, "30 paths: ");
    assert!(got.0.ends_with("…\n"), "{got:?}");
}

#[test]
fn worktrees_fingerprinted() {
    let w = World::new();
    let wt = w.worktrees();
    fs::create_dir_all(wt.join("a1/.git/hooks")).unwrap();
    fs::write(wt.join("a1/.git/config"), "[core]\n").unwrap();
    // A folder without .git, and a file, are not worktrees.
    fs::create_dir_all(wt.join("scratch")).unwrap();
    fs::write(wt.join("notes"), "x").unwrap();
    let w = w.accepted();
    let b = read_baseline(&w.baseline_dir(), nix::unistd::geteuid().as_raw())
        .unwrap()
        .unwrap();
    assert!(
        b.fingerprint.0.contains_key("worktree:a1/.git/config"),
        "{:?}",
        b.fingerprint.0.keys()
    );
    assert!(!b.fingerprint.0.keys().any(|k| k.contains("scratch")));
    fs::write(wt.join("a1/.git/hooks/pre-push"), "#!/bin/sh\n").unwrap();
    assert_refused(&w.run(), "worktree:a1/.git/hooks/pre-push (added)");
}

/// Runs `git` in `dir` with no user or system config (so nothing on this machine, signing
/// included, takes part) and no network.
fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A world whose checkout is a real git repository with one commit, accepted.
fn git_world() -> World {
    let w = World::new();
    fs::remove_dir_all(w.checkout().join(".git")).unwrap();
    git(&w.checkout(), &["init", "-q", "-b", "main"]);
    git(
        &w.checkout(),
        &["commit", "-q", "--allow-empty", "-m", "start"],
    );
    fs::create_dir_all(w.worktrees()).unwrap();
    w.accepted()
}

/// `git worktree add <worktrees>/<name>`, as an area's first session does (docs/03).
fn add_worktree(w: &World, name: &str) {
    let wt = w.worktrees().join(name);
    git(
        &w.checkout(),
        &["worktree", "add", "-q", "-b", name, wt.to_str().unwrap()],
    );
}

#[test]
fn new_standard_worktree_ready() {
    let w = git_world();
    add_worktree(&w, "area-01");
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
    add_worktree(&w, "area-02");
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

#[test]
fn removed_worktree_ready() {
    let w = git_world();
    add_worktree(&w, "area-01");
    // Accepted with the worktree in the baseline, then removed.
    w.request(&NONCE.replace('0', "5"));
    assert!(w.run().0.starts_with("factoryctl: accepted "));
    w.unrequest();
    git(&w.checkout(), &["worktree", "remove", "area-01"]);
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

#[test]
fn new_worktree_with_config_worktree_refused() {
    let w = git_world();
    add_worktree(&w, "area-01");
    fs::write(
        w.checkout().join(".git/worktrees/area-01/config.worktree"),
        "[core]\n\tfilemode = true\n",
    )
    .unwrap();
    let got = w.run();
    assert_refused(
        &got,
        "checkout/.git/worktrees/area-01/config.worktree (added)",
    );
    assert_refused(&got, "worktree:area-01/.git/config.worktree (added)");
}

/// A checkout has no Claude Code entry of its own in the fingerprint (`.claude/` in a checkout is
/// the repository's, checked by the tamper check); the nearest is a worktree's own `hooks/`.
#[test]
fn new_worktree_with_hooks_refused() {
    let w = git_world();
    add_worktree(&w, "area-01");
    let hooks = w.checkout().join(".git/worktrees/area-01/hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(hooks.join("pre-commit"), "#!/bin/sh\n").unwrap();
    assert_refused(&w.run(), "worktree:area-01/.git/hooks (added)");
}

/// The final review's reproduced bypass: a new worktree whose `.git` names its admin dir through
/// `/proc/self/cwd` (root, in `/`, and git, in the worktree, resolve it differently), with a git
/// dir planted inside the worktree whose config runs a program. Refused, nothing run.
#[test]
fn new_worktree_gitdir_through_proc_refused() {
    let w = git_world();
    add_worktree(&w, "area-01");
    let admin = w.checkout().join(".git/worktrees/area-01");
    let wt = w.worktrees().join("area-01");
    let planted = PathBuf::from(format!("{}{}", wt.display(), admin.display()));
    fs::create_dir_all(planted.join("objects")).unwrap();
    fs::create_dir_all(planted.join("refs")).unwrap();
    fs::copy(admin.join("HEAD"), planted.join("HEAD")).unwrap();
    // A `commondir` as git writes it, so that only the `.git` file's line is refused (without
    // one, the search refuses the planted admin folder first).
    fs::write(planted.join("commondir"), "../..\n").unwrap();
    fs::write(
        planted.join("config"),
        "[core]\n\trepositoryformatversion = 0\n\tfsmonitor = touch /tmp/pwned\n",
    )
    .unwrap();
    for prefix in ["/proc/self/cwd", "/proc/self/root", "/dev/fd/3"] {
        fs::write(
            wt.join(".git"),
            format!("gitdir: {prefix}{}\n", admin.display()),
        )
        .unwrap();
        // Compared as text: whatever the current folder, never resolved.
        assert_refused(
            &w.run(),
            "worktree:area-01/.git: it must hold exactly the line `gitdir: ",
        );
    }
}

/// A new worktree whose admin dir's `gitdir` does not point back to it, or whose `commondir` is
/// not git's `../..`, is not the standard shape: a change.
#[test]
fn new_worktree_not_standard_refused() {
    let w = git_world();
    add_worktree(&w, "area-01");
    let admin = w.checkout().join(".git/worktrees/area-01");
    fs::write(admin.join("gitdir"), "/elsewhere/.git\n").unwrap();
    assert_refused(&w.run(), "checkout/.git/worktrees/area-01/gitdir (added)");
    let wt = w.worktrees().join("area-01");
    fs::write(
        admin.join("gitdir"),
        format!("{}\n", wt.join(".git").display()),
    )
    .unwrap();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
    fs::write(admin.join("commondir"), "../../\n").unwrap();
    assert_refused(
        &w.run(),
        "checkout/.git/worktrees/area-01/commondir (added)",
    );
}

#[test]
fn changed_existing_worktree_refused() {
    let w = git_world();
    add_worktree(&w, "area-01");
    w.request(&NONCE.replace('0', "6"));
    assert!(w.run().0.starts_with("factoryctl: accepted "));
    w.unrequest();
    fs::write(
        w.checkout().join(".git/worktrees/area-01/config.worktree"),
        "[core]\n",
    )
    .unwrap();
    assert_refused(&w.run(), "worktree:area-01/.git/config.worktree (added)");
    // A worktree in the baseline whose gitdir changed is a change too.
    fs::remove_file(w.checkout().join(".git/worktrees/area-01/config.worktree")).unwrap();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
    fs::set_permissions(
        w.checkout().join(".git/worktrees/area-01/gitdir"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert_refused(&w.run(), "worktree:area-01/.git/gitdir (changed)");
}

#[test]
fn worktree_link_refused() {
    let w = World::new().accepted();
    fs::create_dir_all(w.worktrees()).unwrap();
    symlink(w.checkout(), w.worktrees().join("a1")).unwrap();
    assert_refused(&w.run(), "a1");
}

#[test]
fn worktrees_folder_link_refused() {
    let w = World::new().accepted();
    let elsewhere = w.tmp.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, w.worktrees()).unwrap();
    assert_refused(&w.run(), "worktrees");
}

#[test]
fn unreadable_worktrees_folder_refused() {
    if nix::unistd::geteuid().is_root() {
        return; // root reads a mode-000 folder
    }
    let w = World::new().accepted();
    fs::create_dir_all(w.worktrees()).unwrap();
    fs::set_permissions(w.worktrees(), fs::Permissions::from_mode(0o000)).unwrap();
    let got = w.run();
    fs::set_permissions(w.worktrees(), fs::Permissions::from_mode(0o755)).unwrap();
    assert_refused(&got, "worktrees");
}

#[test]
fn baseline_folder_checked() {
    // A folder group- or other-accessible, a link, or a file: refused, never used.
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil)> = vec![
        ("mode_0750", |w| {
            fs::set_permissions(w.baseline_dir(), fs::Permissions::from_mode(0o750)).unwrap()
        }),
        // `/var/lib/factoryctl` itself: exactly 0700, as the .deb makes it (docs/08).
        ("root_mode_0755", |w| {
            fs::set_permissions(w.var(), fs::Permissions::from_mode(0o755)).unwrap()
        }),
        ("root_mode_0711", |w| {
            fs::set_permissions(w.var(), fs::Permissions::from_mode(0o711)).unwrap()
        }),
        ("a_link", |w| {
            let real = w.tmp.path().join("real");
            fs::rename(w.baseline_dir(), &real).unwrap();
            symlink(&real, w.baseline_dir()).unwrap();
        }),
        ("a_file", |w| {
            fs::remove_dir_all(w.baseline_dir()).unwrap();
            fs::write(w.baseline_dir(), "").unwrap();
        }),
        ("file_mode_0644", |w| {
            fs::set_permissions(
                w.baseline_dir().join("baseline.json"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap()
        }),
        ("file_a_link", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let real = w.tmp.path().join("real.json");
            fs::rename(&f, &real).unwrap();
            symlink(&real, &f).unwrap();
        }),
        ("unknown_field", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
            v["extra"] = 1.into();
            fs::write(&f, v.to_string()).unwrap();
        }),
        ("format_2", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
            v["format"] = 2.into();
            fs::write(&f, v.to_string()).unwrap();
        }),
        ("no_nonce", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
            v.as_object_mut().unwrap().remove("nonce");
            fs::write(&f, v.to_string()).unwrap();
        }),
    ];
    for (name, spoil) in rows {
        let w = World::new().accepted();
        spoil(&w);
        let got = w.run();
        assert!(
            got.0.starts_with("factoryctl: refused ") && got.0.contains("baseline"),
            "{name}: {got:?}"
        );
        assert_eq!(got.1, ExitCode::from(3), "{name}");
        // Not even an accept request gets past it.
        w.request(&NONCE.replace('0', "3"));
        let got = w.run();
        assert!(got.0.starts_with("factoryctl: refused "), "{name}: {got:?}");
    }
}

/// A temporary file a crashed run left behind (by any name) never blocks a later accept: each
/// run's temporary file has a random name. Leftovers are left as they are.
#[test]
fn baseline_leftover_temp_does_not_block() {
    let w = World::new().accepted();
    let leftovers = [
        format!("baseline.json.tmp-{}", std::process::id()),
        "baseline.json.tmp-0123456789abcdef0123456789abcdef".to_string(),
    ];
    for name in &leftovers {
        fs::write(w.baseline_dir().join(name), "someone else's").unwrap();
    }
    fs::write(
        w.template().join(".claude/settings.json"),
        r#"{"hooks":{}}"#,
    )
    .unwrap();
    let nonce = NONCE.replace('0', "4");
    w.request(&nonce);
    assert!(w.run().0.starts_with("factoryctl: accepted "));
    let b = read_baseline(&w.baseline_dir(), nix::unistd::geteuid().as_raw())
        .unwrap()
        .unwrap();
    assert_eq!(b.nonce, nonce);
    for name in &leftovers {
        assert_eq!(
            fs::read_to_string(w.baseline_dir().join(name)).unwrap(),
            "someone else's"
        );
    }
    // Only the baseline and the leftovers: the run's own temporary file is gone.
    assert_eq!(fs::read_dir(w.baseline_dir()).unwrap().count(), 3);
}

/// A baseline that cannot be written is not recorded, and says so.
#[test]
fn baseline_write_failure_not_recorded() {
    let t = tempfile::tempdir().unwrap();
    let got = write_baseline(
        &t.path().join("missing"),
        &Baseline {
            fingerprint: Fingerprint::default(),
            nonce: NONCE.into(),
        },
    );
    assert!(
        matches!(got, Err(BaselineWriteError::NotRecorded(_))),
        "{got:?}"
    );
}

// ---- the driver's parser reads each line ----

/// The driver's reading of `reply` from a session socket.
fn through_driver(reply: &[u8]) -> SessionRun {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("session-m39.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let reply = reply.to_vec();
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut writer = stream;
        writer.write_all(&reply).unwrap();
    });
    let log = t.path().join("area-a1.jsonl");
    let run = SocketStarter { path }.session("m39", "a1", &log).unwrap();
    handle.join().unwrap();
    run
}

#[test]
fn lines_round_trip_through_the_driver() {
    let exit = b"out\nfactoryctl: exit 0\n";
    let run = through_driver(&[render(&RootDecision::Ready).as_bytes(), exit].concat());
    assert_eq!(run.reply, SessionReply::Exited(0));
    assert_eq!(run.accepted, None);

    for paths in [
        vec!["first baseline".to_string()],
        vec!["no change".to_string()],
        vec![
            "~/.gitconfig (changed)".to_string(),
            "x\ny (added)".to_string(),
        ],
    ] {
        let line = render(&RootDecision::Accept {
            nonce: NONCE.into(),
            paths: paths.clone(),
            new: Fingerprint::default(),
        });
        let run = through_driver(&[line.as_bytes(), exit].concat());
        assert_eq!(run.reply, SessionReply::Exited(0), "{paths:?}");
        let want = line
            .strip_prefix(&format!("factoryctl: accepted {NONCE} "))
            .unwrap()
            .strip_suffix('\n')
            .unwrap();
        assert_eq!(
            run.accepted,
            Some(Accepted {
                nonce: NONCE.into(),
                paths: want.into()
            }),
            "{paths:?}"
        );
    }

    let run = through_driver(
        &[
            render(&RootDecision::Refuse(
                "no baseline\nfactoryctl: ready".into(),
            ))
            .as_bytes(),
            exit,
        ]
        .concat(),
    );
    assert_eq!(
        run.reply,
        SessionReply::Refused("no baseline\\x0afactoryctl: ready".into())
    );
}

// ---- the command line ----

/// `factoryctl session --fingerprint` is routed before clap: as a user, it prints the refusal
/// and exits 3; `--help` or any other argument after `session` never exits 0.
#[test]
fn session_fingerprint_command() {
    use std::process::Command;
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_factoryctl"))
            .args(args)
            .env("FACTORYCTL_BUILD", "m39")
            .output()
            .unwrap()
    };
    if nix::unistd::geteuid().is_root() {
        return; // the not-root refusal needs a user
    }
    let out = run(&["session", "--fingerprint"]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with("factoryctl: refused the root step must run as root"),
        "{stdout:?}"
    );
    one_line(&stdout);
    for args in [
        &["session", "--fingerprint", "--help"][..],
        &["session", "--help"],
        &["session", "--fingerprint", "x"],
        &["session", "-h"],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(3), "{args:?}: {out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            stdout,
            "factoryctl: refused factoryctl session takes no argument, --fingerprint alone or \
             --report-exit alone\n",
            "{args:?}"
        );
        one_line(&stdout);
    }
}

/// Only the route before clap runs the root step: through clap, `session` is unknown, and its
/// `--help` exits non-zero.
#[test]
fn session_through_clap_refused() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_factoryctl"))
        .args(["--color", "never", "session", "--help"])
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0), "{out:?}");
    assert!(out.status.code().is_some(), "{out:?}");
}

mod common;

use common::no_watch;

use common::TestHomes;
use factoryctl::fingerprint::{
    Entry, Fingerprint, collect_tree, content_hash, hashed_as_keys, normalised, sha256_hex,
};
use factoryctl::service::journal::{
    Decided, Entry as JournalEntry, Found, Journal, MAX_DATAGRAM, MAX_MESSAGE, Seen, SystemJournal,
    record, record_by, seen_in, seen_on,
};
use factoryctl::service::root_step::{
    Baseline, BaselineError, BaselineWriteError, RootDecision, RootEnv, RootInputs,
    check_read_only_source, check_template_claude_file, check_template_gitconfig, decide,
    install_from, read_baseline, render, root_step, write_baseline,
};
use factoryctl::service::{MAX_CONTROL_LINE, control_line};
use factoryctl::session::{
    Accepted, Body, SessionReply, SessionRun, SessionStarter, SocketStarter,
};
use factoryctl::state::{AcceptRequest, read_accept_request};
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

fn baseline(f: Fingerprint) -> Result<Option<Baseline>, BaselineError> {
    Ok(Some(Baseline {
        fingerprint: f,
        nonce: OTHER.into(),
    }))
}

/// Inputs with nothing wrong: no key, nothing above, the baseline equal to now, no request.
/// Where the fixtures' staged copy is.
const STAGED: &str = "/home/driver/.local/state/factoryctl/m39/home-next";

fn clean() -> RootInputs {
    RootInputs {
        build: "m39".into(),
        checkout: PathBuf::from(CHECKOUT),
        worktrees: PathBuf::from(WORKTREES),
        env_api_key: false,
        above: Ok(vec![]),
        now: Ok(base()),
        // The checkout's config's bytes as `format_2()` recorded them.
        now_raw: [("checkout/.git/config".to_string(), "raw".to_string())].into(),
        baseline: baseline(base()),
        request: Ok(None),
        staged: None,
        staged_path: PathBuf::from(STAGED),
    }
}

/// A format-2 baseline recorded with `nonce`, as `read_baseline` reports it.
fn old_baseline(nonce: &str) -> BaselineError {
    old_baseline_of(2, nonce, Some(format_2()))
}

/// An older baseline of `format` recorded with `nonce` and `fingerprint`.
fn old_baseline_of(format: u32, nonce: &str, fingerprint: Option<Fingerprint>) -> BaselineError {
    BaselineError::Old {
        format,
        nonce: nonce.into(),
        fingerprint,
        message: "the baseline was recorded by factoryctl 0.2.0 or earlier: run factoryctl \
                  accept config m39"
            .into(),
    }
}

/// `base()` as a format-2 baseline recorded it: the checkout's config hashed as its bytes.
fn format_2() -> Fingerprint {
    fp(&[
        ("template/.claude/settings.json", file("aa")),
        ("checkout/.git/config", file("raw")),
    ])
}

/// A staged copy holding `base()`'s template.
fn staged_same() -> Fingerprint {
    fp(&[("template/.claude/settings.json", file("aa"))])
}

/// A nonce-only accept request.
fn req(nonce: &str) -> AcceptRequest {
    AcceptRequest {
        nonce: nonce.into(),
        staged: None,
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
                request: Ok(Some(req(NONCE))),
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
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&["first baseline"]),
        ),
        (
            "request_unchanged_accepts_no_change",
            || RootInputs {
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&["no change"]),
        ),
        (
            "api_key_refused",
            || RootInputs {
                env_api_key: true,
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Refuse(&["ANTHROPIC_API_KEY"]),
        ),
        (
            "instruction_file_above_refused",
            || RootInputs {
                above: Ok(vec![PathBuf::from("/home/builder/Projects/CLAUDE.md")]),
                request: Ok(Some(req(NONCE))),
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
                request: Ok(Some(req(NONCE))),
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
            "old_format_baseline_refused",
            || RootInputs {
                baseline: Err(old_baseline(OTHER)),
                ..clean()
            },
            Want::Refuse(&[
                "recorded by factoryctl 0.2.0 or earlier",
                "accept config m39",
            ]),
        ),
        (
            "old_format_baseline_with_request_records_first",
            || RootInputs {
                baseline: Err(old_baseline(OTHER)),
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&["checkout/.git/config (rehashed for format 3)"]),
        ),
        (
            "format_2_baseline_with_request_names_other_changes",
            || RootInputs {
                baseline: Err(old_baseline(OTHER)),
                now: Ok(changed()),
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&[
                "~/.claude/settings.json (changed)",
                "checkout/.git/config (rehashed for format 3)",
            ]),
        ),
        (
            "format_2_baseline_git_config_mode_still_counts",
            || RootInputs {
                baseline: Err(old_baseline_of(
                    2,
                    OTHER,
                    Some(fp(&[
                        ("template/.claude/settings.json", file("aa")),
                        (
                            "checkout/.git/config",
                            Entry::File {
                                mode: 0o600,
                                uid: 1000,
                                gid: 1000,
                                sha256: "raw".into(),
                            },
                        ),
                    ])),
                )),
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&[
                "checkout/.git/config (changed)",
                "checkout/.git/config (rehashed for format 3)",
            ]),
        ),
        (
            "format_2_baseline_config_bytes_changed_named",
            || RootInputs {
                baseline: Err(old_baseline(OTHER)),
                now_raw: [("checkout/.git/config".to_string(), "other".to_string())].into(),
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&["checkout/.git/config (changed)"]),
        ),
        (
            "format_2_baseline_config_bytes_unknown_named",
            || RootInputs {
                baseline: Err(old_baseline(OTHER)),
                now_raw: Default::default(),
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&["checkout/.git/config (changed)"]),
        ),
        (
            "format_2_baseline_config_bytes_changed_staged_refused",
            || RootInputs {
                baseline: Err(old_baseline(OTHER)),
                now_raw: [("checkout/.git/config".to_string(), "other".to_string())].into(),
                request: Ok(Some(AcceptRequest {
                    nonce: NONCE.into(),
                    staged: Some(content_hash(&normalised(&staged_same()))),
                })),
                staged: Some(Ok(staged_same())),
                ..clean()
            },
            Want::Refuse(&[
                "changes outside the template were not part of the staged copy",
                "checkout/.git/config (changed)",
            ]),
        ),
        (
            "format_2_baseline_unchanged_hash_no_change",
            || RootInputs {
                baseline: Err(old_baseline_of(2, OTHER, Some(base()))),
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&["no change"]),
        ),
        (
            "format_1_baseline_with_request_records_first",
            || RootInputs {
                baseline: Err(old_baseline_of(1, OTHER, None)),
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Accept(&["first baseline (replacing a format-1 baseline)"]),
        ),
        (
            "old_format_baseline_with_used_request_refused",
            || RootInputs {
                baseline: Err(old_baseline(NONCE)),
                request: Ok(Some(req(NONCE))),
                ..clean()
            },
            Want::Refuse(&["this accept request was already used"]),
        ),
        (
            "old_format_baseline_with_unreadable_request_refused",
            || RootInputs {
                baseline: Err(old_baseline(OTHER)),
                request: Err("the accept request: not the driver's".into()),
                ..clean()
            },
            Want::Refuse(&[
                "recorded by factoryctl 0.2.0 or earlier",
                "the accept request: not the driver's",
            ]),
        ),
        (
            "unreadable_baseline_refused",
            || RootInputs {
                baseline: Err("the baseline /b: not root's".into()),
                request: Ok(Some(req(NONCE))),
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
                request: Ok(Some(req(OTHER))),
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
                    install,
                },
            ) => {
                assert!(!install, "{name}");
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
            install: false,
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
    /// The accounts and groups the root step reads (healthy: no group shared).
    users: common::FakeUsers,
    /// The build user's lingering and user manager, as the root step reads them (none).
    manager: std::cell::RefCell<factoryctl::user_manager::Facts>,
    /// Who connected, when not the driver user (the id `uid_of` gives it).
    peer: std::cell::RefCell<Option<Result<u32, String>>>,
    /// factoryctl's journal, as the root step writes and reads it (0.3.0, #94): it keeps every
    /// entry unless a fault is set.
    journal: FakeJournal,
    /// The request the root step sees on the connection.
    seen: std::cell::RefCell<Seen>,
    /// How many times the root step looked at the request.
    peeks: std::cell::Cell<u32>,
    /// Who holds the server lock, as the root step reads it from the kernel (`/proc/locks`):
    /// unset, the build's driver user (as `uid_of` names it), as a running `run` does; and the
    /// device and inode it was asked about.
    holder: std::cell::RefCell<Option<Result<Option<u32>, String>>>,
    holder_asked: std::cell::RefCell<Vec<(u64, u64)>>,
}

impl World {
    fn new() -> World {
        // The template must not be writable by group or others: whatever the user's umask, what
        // the tests create is not (process-wide, and the same for every test here).
        nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o022));
        // Outside /tmp: a read-only bind's source may not be in what the session's unit hides
        // (R2-3), and some rows here use one under this folder.
        let w = World {
            tmp: tempfile::Builder::new()
                .prefix("root-step")
                .tempdir_in(env!("CARGO_TARGET_TMPDIR"))
                .unwrap(),
            users: common::healthy_users(),
            manager: std::cell::RefCell::new(common::no_user_manager()),
            peer: std::cell::RefCell::new(None),
            journal: FakeJournal::default(),
            seen: std::cell::RefCell::new(Seen::Session {
                area: "07".to_string(),
            }),
            peeks: std::cell::Cell::new(0),
            holder: std::cell::RefCell::new(None),
            holder_asked: std::cell::RefCell::new(Vec::new()),
        };
        // The server lock, as the package makes it (choice 3, #80), free.
        common::server_lock_in(&w.tmp.path().join("run"));
        // Searchable by others, as `/` is: the build user reaches the settings from here.
        fs::set_permissions(w.tmp.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let etc = w.tmp.path().join("etc");
        fs::create_dir_all(&etc).unwrap();
        fs::write(etc.join("m39.toml"), common::fixture_text(w.tmp.path())).unwrap();
        // The tool's own config, as `init tool` writes it (0.3.0, #94).
        common::tool_config_in(&w.tmp.path().join("tool"));
        // The build's managed settings, as `init settings m39` writes them.
        let settings = w.settings_root().join("m39");
        fs::create_dir_all(&settings).unwrap();
        fs::write(settings.join("managed-settings.json"), settings_text()).unwrap();
        let template = w.template();
        fs::create_dir_all(template.join(".claude/rules")).unwrap();
        fs::write(template.join(".claude.json"), "{}").unwrap();
        fs::write(template.join(".claude/settings.json"), r#"{"model":"a"}"#).unwrap();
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
    /// The tool's own config.
    fn tool_config(&self) -> PathBuf {
        self.tmp.path().join("tool/etc/factoryctl/factoryctl.toml")
    }
    fn templates(&self) -> PathBuf {
        self.tmp.path().join("etc/templates")
    }
    /// The settings root: the build's own managed settings are `<it>/m39`.
    fn settings_root(&self) -> PathBuf {
        self.tmp.path().join("settings")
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
    fn server_lock(&self) -> PathBuf {
        self.tmp.path().join("run/factoryctl-drivers/server.lock")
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
        self.run_full(
            euid,
            build,
            key,
            &move |u: &str| (u == "driver").then_some(me),
            None,
        )
    }
    /// A run in which the driver user's id is looked up by `uid_of`.
    fn run_uid(&self, uid_of: &dyn Fn(&str) -> Option<u32>) -> (String, ExitCode) {
        self.run_full(0, Some("m39"), false, uid_of, None)
    }
    /// A run in which `hook` runs after the staged copy was read for the decision, before it is
    /// copied: what the driver user could do in that window.
    fn run_hooked(&self, hook: &dyn Fn()) -> (String, ExitCode) {
        let me = nix::unistd::geteuid().as_raw();
        self.run_full(
            0,
            Some("m39"),
            false,
            &move |u: &str| (u == "driver").then_some(me),
            Some(hook),
        )
    }
    fn run_full(
        &self,
        euid: u32,
        build: Option<&str>,
        key: bool,
        uid_of: &dyn Fn(&str) -> Option<u32>,
        before_install: Option<&dyn Fn()>,
    ) -> (String, ExitCode) {
        let etc = self.tmp.path().join("etc");
        let var = self.var();
        let templates = self.templates();
        let settings_root = self.settings_root();
        let homes = TestHomes(self.tmp.path().to_path_buf());
        // Who connected: the driver user (as `uid_of` names it), unless the test set another.
        let peer_uid = self
            .peer
            .borrow()
            .clone()
            .unwrap_or_else(|| uid_of("driver").ok_or_else(|| "no driver user".to_string()));
        root_step(&RootEnv {
            euid,
            peer_uid,
            build: build.map(OsStr::new),
            env_api_key: key,
            config_dir: &etc,
            tool_config: &self.tool_config(),
            baseline_root: &var,
            templates_root: &templates,
            baseline_owner: nix::unistd::geteuid().as_raw(),
            above_stop: self.tmp.path(),
            homes: &homes,
            uid_of,
            before_install,
            settings_root: &settings_root,
            users: &self.users,
            user_manager: &|user: &str| {
                assert_eq!(user, "builder");
                self.manager.borrow().clone()
            },
            journal: &self.journal,
            request: &|| {
                self.peeks.set(self.peeks.get() + 1);
                self.seen.borrow().clone()
            },
            server_lock: common::server_lock_at(&self.server_lock()),
            lock_holder: &|dev, ino| {
                self.holder_asked.borrow_mut().push((dev, ino));
                self.holder
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| Ok(uid_of("driver")))
            },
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

/// The staged copy `staged` installed as the template `<templates>/<build>` with no check of
/// the copy: the install's own mechanics, which the root step only reaches through its checks.
fn install_unchecked(
    staged: &std::path::Path,
    templates: &std::path::Path,
    build: &str,
) -> Result<(), String> {
    let dir: std::os::fd::OwnedFd = fs::File::open(staged).unwrap().into();
    install_from(&dir, staged, templates, build, &|_| Ok(()))
}

fn assert_refused(got: &(String, ExitCode), part: &str) {
    assert!(
        got.0.starts_with("factoryctl: refused ") && got.0.contains(part),
        "{got:?} lacks {part:?}"
    );
    one_line(&got.0);
    assert_eq!(got.1, ExitCode::from(3), "{got:?}");
}

/// Several builds installed (0.4.0, #80, choices 2, 8 and 9): with a second config beside the
/// build's that clashes with it or cannot be read, the root step refuses the session with the
/// driver's word `builds_clash`, naming the file, before it acts on a pending accept request
/// (the request stays and no baseline is made). A `.bak` file and a `README` are not configs; a
/// second config apart from the build's passes, and the accept request is acted on. The build's
/// own config missing is its own refusal, naming it.
#[test]
fn several_builds_rows() {
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, Option<&[&str]>)> = vec![
        ("the one config", |_| {}, None),
        (
            "a .bak file and a README",
            |w| {
                let etc = w.tmp.path().join("etc");
                fs::write(etc.join("m39.toml.bak"), "x").unwrap();
                fs::write(etc.join("README"), "x").unwrap();
            },
            None,
        ),
        (
            "a second config, apart",
            |w| {
                let etc = w.tmp.path().join("etc");
                fs::write(etc.join("par.toml"), common::par_text(w.tmp.path())).unwrap();
            },
            None,
        ),
        (
            "a second config, clashing",
            |w| {
                let etc = w.tmp.path().join("etc");
                fs::copy(etc.join("m39.toml"), etc.join("par.toml")).unwrap();
            },
            Some(&[
                "the configs m39.toml and par.toml clash",
                "accounts.build.user of m39 is accounts.build.user of par",
            ]),
        ),
        (
            "a second, invalid config",
            |w| fs::write(w.tmp.path().join("etc/par.toml"), "[build]\nx = 1\n").unwrap(),
            Some(&["par.toml", "is read, to keep the builds apart"]),
        ),
        (
            "a second config that cannot be read",
            |w| {
                let f = w.tmp.path().join("etc/par.toml");
                fs::write(&f, "x").unwrap();
                fs::set_permissions(&f, fs::Permissions::from_mode(0o000)).unwrap();
            },
            Some(&[
                "cannot read",
                "par.toml",
                "is read, to keep the builds apart",
            ]),
        ),
    ];
    let mut failures = Vec::new();
    for (name, spoil, want) in rows {
        let w = World::new();
        w.request(NONCE);
        spoil(&w);
        let got = w.run();
        let ok = match want {
            None => {
                got == (
                    format!("factoryctl: accepted {NONCE} first baseline\n"),
                    ExitCode::SUCCESS,
                )
            }
            Some(needles) => {
                // With its word for the driver (0.2.0, Task 15, review M2; 0.4.0, choice 9).
                got.0.starts_with("factoryctl: refused builds_clash: ")
                    && got.1 == ExitCode::from(3)
                    && needles.iter().all(|n| got.0.contains(n))
                    // Refused before the request was acted on.
                    && w.state().join("accept-config").exists()
                    && !w.baseline_dir().exists()
            }
        };
        if !ok {
            failures.push(format!("{name}: got {got:?}"));
        }
    }
    // The build's own config moved away: its own refusal, no word, naming the file.
    let w = World::new();
    let etc = w.tmp.path().join("etc");
    fs::rename(etc.join("m39.toml"), etc.join("par.toml")).unwrap();
    let got = w.run();
    if !(got.0.starts_with("factoryctl: refused cannot read ") && got.0.contains("m39.toml")) {
        failures.push(format!("the build's own config moved away: got {got:?}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The builds apart end to end (0.4.0, choice 8, #85): each clash of a second config in the
/// builds' folder, the accounts looked up as the root step looks them up (the user ids and
/// groups included), refuses the session with `builds_clash` and the words
/// `config::check_builds_apart` gives every caller, naming both files; the second config apart
/// passes.
#[test]
fn builds_apart_end_to_end() {
    let mut w = World::new().accepted();
    common::add_par_users(&mut w.users);
    let par = w.tmp.path().join("etc/par.toml");
    fs::write(&par, common::par_text(w.tmp.path())).unwrap();
    assert_eq!(
        w.run(),
        ("factoryctl: ready\n".to_string(), ExitCode::SUCCESS)
    );
    let n = common::clashes(w.tmp.path()).len();
    let mut failures = Vec::new();
    for i in 0..n {
        let mut w = World::new().accepted();
        let (name, text, edit, words) = common::clashes(w.tmp.path()).swap_remove(i);
        common::add_par_users(&mut w.users);
        edit(&mut w.users);
        fs::write(w.tmp.path().join("etc/par.toml"), &text).unwrap();
        let want = factoryctl::config::check_builds_apart(
            &common::fixture_build(w.tmp.path()),
            &[common::par_from(&text)],
            Some(&w.users),
        )
        .unwrap_err();
        let got = w.run();
        let ok = got.0.starts_with("factoryctl: refused builds_clash: ")
            && got.1 == ExitCode::from(3)
            && got.0.contains("m39.toml")
            && got.0.contains("par.toml")
            && words.iter().all(|x| got.0.contains(x))
            && got.0.trim_end() == format!("factoryctl: refused builds_clash: {want}");
        if !ok {
            failures.push(format!("{name}: got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Without a valid tool config (0.3.0, #94) the root step refuses the session, naming `sudo
/// factoryctl init tool`, with its word for the driver, before it acts on a pending accept
/// request (the request stays and no baseline is made).
#[test]
fn tool_config_rows() {
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, Option<&[&str]>)> = vec![
        ("a valid tool config", |_| {}, None),
        (
            "missing",
            |w| fs::remove_file(w.tool_config()).unwrap(),
            Some(&["factoryctl.toml", "No such file"]),
        ),
        (
            "broken",
            |w| fs::write(w.tool_config(), "format = 1\n").unwrap(),
            Some(&["factoryctl.toml", "[logs] is missing"]),
        ),
        (
            "writable by others",
            |w| fs::set_permissions(w.tool_config(), fs::Permissions::from_mode(0o666)).unwrap(),
            Some(&["factoryctl.toml", "sudo chmod go-w"]),
        ),
        (
            "a link",
            |w| {
                let f = w.tool_config();
                let real = f.with_file_name("real.toml");
                fs::rename(&f, &real).unwrap();
                std::os::unix::fs::symlink(&real, &f).unwrap();
            },
            Some(&["factoryctl.toml", "symbolic link"]),
        ),
        (
            "a secret-looking value on a bad line (R21)",
            |w| fs::write(w.tool_config(), common::tool_toml_with_secret()).unwrap(),
            Some(&[
                "factoryctl.toml",
                "line 4, column 13",
                "a value of the wrong type",
            ]),
        ),
        (
            "another format",
            |w| {
                let text = common::TOOL_TOML.replace("format = 1", "format = 2");
                fs::write(w.tool_config(), text).unwrap()
            },
            Some(&["format = 2"]),
        ),
    ];
    let mut failures = Vec::new();
    for (name, spoil, want) in rows {
        let w = World::new();
        w.request(NONCE);
        spoil(&w);
        let got = w.run();
        let ok = match want {
            None => !got.0.contains("tool_config"),
            Some(needles) => {
                got.0.starts_with("factoryctl: refused tool_config: ")
                    && got.0.contains("sudo factoryctl init tool")
                    && got.1 == ExitCode::from(3)
                    && needles.iter().all(|n| got.0.contains(n))
                    && !got.0.contains(common::SECRET)
                    && w.state().join("accept-config").exists()
                    && !w.baseline_dir().exists()
            }
        };
        if !ok {
            failures.push(format!("{name}: got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The build user in `factoryctl-drivers`, or sharing a group with the driver user, is refused
/// at every session, naming `gpasswd -d` (R2-8).
#[test]
fn group_overlap_rows() {
    type Spoil = fn(&mut common::FakeUsers);
    let rows: Vec<(&str, Spoil, Option<&[&str]>)> = vec![
        ("no group shared", |_| {}, None),
        (
            "the build user in factoryctl-drivers",
            |u| {
                for g in &mut u.groups {
                    if g.0 == "factoryctl-drivers" {
                        g.2.push("builder".into());
                    }
                }
            },
            Some(&[
                "builder",
                "factoryctl-drivers",
                "sudo gpasswd -d builder factoryctl-drivers",
            ]),
        ),
        (
            "a supplementary group shared",
            |u| {
                u.groups.push((
                    "docker".into(),
                    950,
                    vec!["driver".into(), "builder".into()],
                ))
            },
            Some(&[
                "builder",
                "driver",
                "docker",
                "sudo gpasswd -d builder docker",
            ]),
        ),
        (
            "the build user in the driver's own group",
            |u| {
                for g in &mut u.groups {
                    if g.0 == "driver" {
                        g.2.push("builder".into());
                    }
                }
            },
            Some(&["share the group driver", "sudo gpasswd -d builder driver"]),
        ),
    ];
    let mut failures = Vec::new();
    for (name, spoil, want) in rows {
        let mut w = World::new();
        spoil(&mut w.users);
        let got = w.run();
        let ok = match want {
            None => !got.0.contains("share the group") && !got.0.contains("gpasswd"),
            Some(needles) => {
                got.0.starts_with("factoryctl: refused groups: ")
                    && got.1 == ExitCode::from(3)
                    && needles.iter().all(|n| got.0.contains(n))
            }
        };
        if !ok {
            failures.push(format!("{name}: got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Task 17: the build user lingering, or with a user manager running, or either that cannot be
/// told, refuses every session, naming the fix; a manager stopped or not loaded does not. Even
/// an accepted baseline does not let it start.
#[test]
fn user_manager_rows() {
    let (fail, pass) = common::user_manager_cases();
    let mut failures = Vec::new();
    for (name, facts, words) in fail {
        let w = World::new().accepted();
        *w.manager.borrow_mut() = facts;
        let got = w.run();
        let ok = got.0.starts_with("factoryctl: refused user_manager: ")
            && got.1 == ExitCode::from(3)
            && words.iter().all(|n| got.0.contains(n));
        if !ok {
            failures.push(format!("{name}: got {got:?}"));
        }
        one_line(&got.0);
    }
    for (name, facts) in pass {
        let w = World::new().accepted();
        *w.manager.borrow_mut() = facts;
        let got = w.run();
        if got.0 != "factoryctl: ready\n" {
            failures.push(format!("{name}: got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A right managed-settings file for the fixture's build (its `[guard] plugins`).
fn settings_text() -> String {
    let plugins = ["superpowers@claude-plugins-official".to_string()]
        .into_iter()
        .collect();
    factoryctl::init::settings::merge(None, &plugins, "m39").unwrap()
}

/// Each kind of failure of the build's own managed settings is a refusal naming it, before any
/// baseline or template work and before a pending accept request is acted on: nothing is made in
/// the baselines' folder and the request stays.
#[test]
fn settings_refused_before_anything_else() {
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, &str)> = vec![
        (
            "the folder missing",
            |w| fs::remove_dir_all(w.settings_root().join("m39")).unwrap(),
            "does not exist",
        ),
        (
            "the folder a link",
            |w| {
                let d = w.settings_root().join("m39");
                let real = w.settings_root().join("real");
                fs::rename(&d, &real).unwrap();
                std::os::unix::fs::symlink(&real, &d).unwrap();
            },
            "is a link",
        ),
        (
            "the folder group-writable",
            |w| {
                fs::set_permissions(
                    w.settings_root().join("m39"),
                    fs::Permissions::from_mode(0o775),
                )
                .unwrap()
            },
            "writable by its group or others",
        ),
        (
            "a folder above not searchable by others",
            |w| fs::set_permissions(w.settings_root(), fs::Permissions::from_mode(0o750)).unwrap(),
            "cannot be searched",
        ),
        (
            "the file unreadable by others",
            |w| {
                fs::set_permissions(
                    w.settings_root().join("m39/managed-settings.json"),
                    fs::Permissions::from_mode(0o600),
                )
                .unwrap()
            },
            "readable by others",
        ),
        (
            "the file not JSON",
            |w| fs::write(w.settings_root().join("m39/managed-settings.json"), "{").unwrap(),
            "not JSON",
        ),
        (
            "no guard hook",
            |w| {
                let mut v: serde_json::Value = serde_json::from_str(&settings_text()).unwrap();
                v["hooks"]["PreToolUse"] = serde_json::json!([]);
                fs::write(
                    w.settings_root().join("m39/managed-settings.json"),
                    v.to_string(),
                )
                .unwrap();
            },
            "/usr/bin/factoryctl guard",
        ),
        (
            "policyHelper",
            |w| {
                let mut v: serde_json::Value = serde_json::from_str(&settings_text()).unwrap();
                v["policyHelper"] = serde_json::json!("/x");
                fs::write(
                    w.settings_root().join("m39/managed-settings.json"),
                    v.to_string(),
                )
                .unwrap();
            },
            "policyHelper",
        ),
        (
            "an entry beside the file",
            |w| fs::write(w.settings_root().join("m39/.hidden"), "").unwrap(),
            ".hidden",
        ),
    ];
    let mut bad = Vec::new();
    for (name, spoil, has) in rows {
        let w = World::new();
        spoil(&w);
        w.request(NONCE);
        let got = w.run();
        if !(got.0.starts_with("factoryctl: refused ")
            && got.0.contains(has)
            && got.0.matches('\n').count() == 1
            && got.1 == ExitCode::from(3))
        {
            bad.push(format!("{name}: {got:?}"));
        }
        if w.var().exists() {
            bad.push(format!("{name}: the baselines' folder was made"));
        }
        if !w.state().join("accept-config").exists() {
            bad.push(format!("{name}: the accept request was acted on"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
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
        r#"{"model":"h"}"#,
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
        r#"{"model":"h"}"#,
    )
    .unwrap();
    fs::write(w.template().join(".claude/rules/new.md"), "x").unwrap();
    w.request(NONCE.replace('0', "1").as_str());
    let nonce = NONCE.replace('0', "1");
    let (line, code) = w.run();
    assert_eq!(
        line,
        format!(
            "factoryctl: accepted {nonce} ~/.claude/settings.json (changed), ~/.claude/rules/new.md (added)\n"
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
        r#"{"model":"h"}"#,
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
            r#"{"model":"h"}"#,
        )
        .unwrap();
        w.request(&NONCE.replace('0', "7"));
        spoil(&w);
        let got = w.run_uid(&move |u: &str| if u == "driver" { uid } else { None });
        // A driver user with no account is refused first, before the request is looked at:
        // who connected cannot be checked against it (0.2.0, Task 16).
        assert!(
            got.0.starts_with("factoryctl: refused ")
                && (got.0.contains("accept request") || uid.is_none()),
            "{name}: {got:?}"
        );
        assert!(got.0.contains(part), "{name}: {got:?} lacks {part:?}");
        let b = read_baseline(&w.baseline_dir(), me).unwrap().unwrap();
        assert_eq!(b.nonce, NONCE, "{name}: nothing recorded");
    }
}

/// Who connected (0.2.0, Task 16; review B4): with an accept request pending, the root step
/// acts on it only for the build's own driver user or root. Another build's driver user, the
/// build user, anyone else and a peer that cannot be told are refused before anything is acted
/// on: the request stays where it is and the baseline is unchanged.
#[test]
fn peer_rows() {
    let me = nix::unistd::geteuid().as_raw();
    let rows: Vec<(&str, Result<u32, String>, bool)> = vec![
        ("its own driver", Ok(me), true),
        ("root", Ok(0), true),
        ("another build's driver", Ok(me + 7), false),
        ("the build user", Ok(me + 1), false),
        ("an error", Err("not a Unix socket".to_string()), false),
    ];
    for (name, peer, acts) in rows {
        let w = World::new().accepted();
        let next = NONCE.replace('0', "7");
        w.request(&next);
        *w.peer.borrow_mut() = Some(peer.clone());
        let got = w.run();
        let b = read_baseline(&w.baseline_dir(), me).unwrap().unwrap();
        let pending = w.state().join("accept-config").exists();
        if acts {
            assert!(
                got.0.starts_with(&format!("factoryctl: accepted {next} ")),
                "{name}: {got:?}"
            );
            assert_eq!(b.nonce, next, "{name}: recorded");
        } else {
            let part = match &peer {
                Ok(uid) => format!("the connection is from user id {uid}"),
                Err(_) => "who connected cannot be told: not a Unix socket".to_string(),
            };
            assert_refused(&got, &part);
            assert_eq!(b.nonce, NONCE, "{name}: nothing recorded");
            assert!(pending, "{name}: the request stays");
        }
    }
}

#[test]
fn api_key_refused() {
    let w = World::new().accepted();
    assert_refused(&w.run_as(0, Some("m39"), true), "ANTHROPIC_API_KEY");
}

/// A `model` still a `<…>` placeholder (setup's `<model>`, #57) is refused; anything else that is
/// a string passes, an empty string included (unchanged).
#[test]
fn template_model_placeholder() {
    let settings = ".claude/settings.json";
    let refused = check_template_claude_file(settings, br#"{"model":"<model>"}"#).unwrap_err();
    assert!(
        refused.contains("\"model\" is still a placeholder"),
        "{refused}"
    );
    assert!(!refused.contains("<model>"), "{refused}");
    for ok in [
        r#"{"model":"<a b>"}"#,
        r#"{"model":"a<b"}"#,
        r#"{"model":"opus"}"#,
        r#"{"model":"fable"}"#,
        r#"{"model":""}"#,
    ] {
        assert_eq!(
            check_template_claude_file(settings, ok.as_bytes()),
            Ok(()),
            "{ok}"
        );
    }
}

/// A `.gitconfig` value still one of `stage config`'s placeholders (#144) is refused, each one
/// named; any other path, and any other value, passes.
#[test]
fn template_gitconfig_placeholders() {
    let all =
        b"[user]\n\tname = <name>\n\temail = \"<email>\"\n\tsigningkey = <signing key> # fill\n";
    let refused = check_template_gitconfig(".gitconfig", all).unwrap_err();
    for p in ["<name>", "<email>", "<signing key>"] {
        assert!(refused.contains(p), "{p}: {refused}");
    }
    let one = check_template_gitconfig(".gitconfig", b"[user]\nemail=<email>\n").unwrap_err();
    assert!(one.contains("<email>"), "{one}");
    assert!(
        !one.contains("<name>") && !one.contains("<signing key>"),
        "{one}"
    );
    for (path, text) in [
        (".gitconfig", "[user]\n\tname = Example <builder>\n"),
        (".gitconfig", "[user]\n\t# name = <name>\n\tname = n\n"),
        (".config/git/config", "[user]\n\tname = <name>\n"),
        ("notes.md", "<name>"),
    ] {
        assert_eq!(
            check_template_gitconfig(path, text.as_bytes()),
            Ok(()),
            "{path} {text}"
        );
    }
    assert!(check_template_gitconfig(".gitconfig", b"[user\n").is_err());
}

#[test]
fn template_gitconfig_placeholder_stops_the_session() {
    let w = World::new().accepted();
    fs::write(w.template().join(".gitconfig"), "[user]\n\tname = <name>\n").unwrap();
    assert_refused(&w.run(), "<name>");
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

/// A link in the template whose text leads into a persistent folder (`~/Projects` in the
/// fixture) is refused: the session would read the bind's file, which no check saw.
#[test]
fn template_link_into_a_bind_refused() {
    let w = World::new().accepted();
    let at = w.template().join(".claude/rules/evil.md");
    symlink("../../Projects/evil/evil.md", &at).unwrap();
    assert_refused(
        &w.run(),
        "~/.claude/rules/evil.md: a link in the template that reaches the persistent folder ~/Projects",
    );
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
        .replace("/Projects/worktrees", "/Projects/a/wt");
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
    let got = w.run_as(1000, Some("m39"), false);
    // Not root: no entry is sent (0.3.0, #94), and the reply says so first.
    let (note, first) = two_lines(&got);
    assert!(note.starts_with("factoryctl: unjournaled the root step does not run as root"));
    assert_refused(&(first, got.1), "root");
    assert!(w.journal.sent.borrow().is_empty());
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
    // A build with no config installed: its own file named.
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
        eprintln!(
            "unreadable_worktrees_folder_refused: skipped as root: root reads a mode-000 folder"
        );
        return;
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
        ("format_4", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
            v["format"] = 4.into();
            fs::write(&f, v.to_string()).unwrap();
        }),
        ("not_json", |w| {
            fs::write(w.baseline_dir().join("baseline.json"), "{\"format\":3,").unwrap();
        }),
        ("bad_nonce", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
            v["nonce"] = "x".into();
            fs::write(&f, v.to_string()).unwrap();
        }),
        // An old format is replaced by an accept request only when the file is otherwise sound.
        ("format_2_bad_nonce", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
            v["format"] = 2.into();
            v["nonce"] = "x".into();
            fs::write(&f, v.to_string()).unwrap();
        }),
        ("format_2_no_nonce", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
            v["format"] = 2.into();
            v.as_object_mut().unwrap().remove("nonce");
            fs::write(&f, v.to_string()).unwrap();
        }),
        ("format_2_mode_0644", |w| {
            let f = w.baseline_dir().join("baseline.json");
            let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&f).unwrap()).unwrap();
            v["format"] = 2.into();
            fs::write(&f, v.to_string()).unwrap();
            fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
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
        r#"{"model":"h"}"#,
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
    let run = SocketStarter { path }
        .session("m39", "a1", &Body::default(), &log, &no_watch, &|| {
            "2026-12-15T19:31:48Z".to_string()
        })
        .unwrap();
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
            install: false,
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
                paths: want.into(),
                received: "2026-12-15T19:31:48Z".into(),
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
        eprintln!(
            "session_fingerprint_command: skipped as root: the not-root refusal needs a user"
        );
        return;
    }
    let out = run(&["session", "--fingerprint"]);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    // Not root: nothing is sent to a journal, nor journalctl run (0.3.0, #94), and the reply
    // says the decision is not recorded before refusing.
    let (note, first) = stdout.split_once('\n').unwrap();
    assert_eq!(
        note,
        "factoryctl: unjournaled the root step does not run as root, so it cannot write \
         factoryctl's journal"
    );
    assert!(
        first.starts_with("factoryctl: refused the root step must run as root"),
        "{stdout:?}"
    );
    one_line(first);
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

// ---- plan 3c: the accept request's staged line, baseline format 2, the staged install ----

const STAGED_HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

impl World {
    fn staged(&self) -> PathBuf {
        self.state().join("home-next")
    }
    /// `stage config`, as the driver user does it: a copy of the template, the staged folder
    /// `0700`, its files left at the driver's umask (here group-writable, as a `0002` umask makes).
    fn stage(&self) {
        let out = std::process::Command::new("cp")
            .arg("-a")
            .arg(self.template())
            .arg(self.staged())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        fs::set_permissions(self.staged(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(
            self.staged().join(".gitconfig"),
            fs::Permissions::from_mode(0o664),
        )
        .unwrap();
    }
    /// The staged copy's hash, as `accept config` computes it.
    fn staged_hash(&self) -> String {
        content_hash(&normalised(&collect_tree(&self.staged()).unwrap()))
    }
    /// A two-line accept request naming `hash`.
    fn request_staged(&self, nonce: &str, hash: &str) {
        let path = self.state().join("accept-config");
        fs::write(&path, format!("nonce {nonce}\nstaged {hash}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fn baseline_nonce(&self) -> String {
        read_baseline(&self.baseline_dir(), nix::unistd::geteuid().as_raw())
            .unwrap()
            .unwrap()
            .nonce
    }
    /// The templates' folder holds only the template: no copy left beside it.
    fn assert_no_leftover(&self) {
        let names: Vec<_> = fs::read_dir(self.templates())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![OsStr::new("m39")]);
    }
}

fn read_request_bytes(bytes: &[u8]) -> Result<Option<AcceptRequest>, String> {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("accept-config");
    fs::write(&path, bytes).unwrap();
    read_accept_request(&path)
}

#[test]
fn request_with_staged_parsed() {
    assert_eq!(
        read_request_bytes(format!("nonce {NONCE}\nstaged {STAGED_HEX}\n").as_bytes()),
        Ok(Some(AcceptRequest {
            nonce: NONCE.into(),
            staged: Some(STAGED_HEX.into()),
        }))
    );
    assert_eq!(
        read_request_bytes(format!("nonce {NONCE}\n").as_bytes()),
        Ok(Some(req(NONCE)))
    );
    for (name, bytes) in [
        (
            "staged first",
            format!("staged {STAGED_HEX}\nnonce {NONCE}\n"),
        ),
        (
            "staged upper case",
            format!("nonce {NONCE}\nstaged {}\n", STAGED_HEX.to_uppercase()),
        ),
        (
            "staged short",
            format!("nonce {NONCE}\nstaged {}\n", &STAGED_HEX[..63]),
        ),
        (
            "staged long",
            format!("nonce {NONCE}\nstaged {STAGED_HEX}0\n"),
        ),
        (
            "staged no newline",
            format!("nonce {NONCE}\nstaged {STAGED_HEX}"),
        ),
        ("staged empty", format!("nonce {NONCE}\nstaged \n")),
        ("an empty second line", format!("nonce {NONCE}\n\n")),
        ("two nonces", format!("nonce {NONCE}\nnonce {NONCE}\n")),
        ("cr", format!("nonce {NONCE}\nstaged {STAGED_HEX}\r\n")),
    ] {
        let got = read_request_bytes(bytes.as_bytes());
        assert!(
            matches!(&got, Err(e) if e.contains("accept-config")),
            "{name}: {got:?}"
        );
    }
}

#[test]
fn request_third_line_refused() {
    for third in [
        format!("nonce {NONCE}"),
        format!("staged {STAGED_HEX}"),
        String::new(),
        "x".into(),
    ] {
        let bytes = format!("nonce {NONCE}\nstaged {STAGED_HEX}\n{third}\n");
        let got = read_request_bytes(bytes.as_bytes());
        assert!(
            matches!(&got, Err(e) if e.contains("accept-config")),
            "{third:?}: {got:?}"
        );
    }
}

const FORMAT_1: &str = "the baseline was recorded before plan 3c: run factoryctl stage config m39 \
                        and factoryctl accept config m39";
const FORMAT_2: &str =
    "the baseline was recorded by factoryctl 0.2.0 or earlier: run factoryctl accept config m39";

/// The accepted baseline file rewritten with the format `old` (its other fields as recorded).
fn old_format(w: &World, old: u32) {
    let file = w.baseline_dir().join("baseline.json");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(r#""format":3"#), "{text}");
    fs::write(
        &file,
        text.replace(r#""format":3"#, &format!(r#""format":{old}"#)),
    )
    .unwrap();
}

/// The accepted baseline file rewritten as 0.2.0 recorded it: format 2, each git dir's config
/// hashed as its bytes (its file read from the checkout now).
fn as_format_2(w: &World) {
    let file = w.baseline_dir().join("baseline.json");
    let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(v["format"], 3);
    v["format"] = 2.into();
    let entries = v["fingerprint"].as_object_mut().unwrap();
    let mut rewritten = 0;
    for (key, entry) in entries.iter_mut() {
        if !hashed_as_keys(key) || entry["kind"] != "file" {
            continue;
        }
        let rel = key.strip_prefix("checkout/").unwrap();
        entry["sha256"] = sha256_hex(&fs::read(w.checkout().join(rel)).unwrap()).into();
        rewritten += 1;
    }
    assert_eq!(rewritten, 1, "the world has one git dir config");
    fs::write(&file, v.to_string()).unwrap();
}

const REHASHED: &str = "checkout/.git/config (rehashed for format 3)";

/// A format-1 baseline (before plan 3c): refused with what to run, and replaced by an accept
/// request as a first baseline is (its template was elsewhere).
#[test]
fn format_1_baseline_replaced_by_a_request() {
    let w = World::new().accepted();
    old_format(&w, 1);
    let got = read_baseline(&w.baseline_dir(), nix::unistd::geteuid().as_raw());
    assert_eq!(got.map_err(|e| e.to_string()), Err(FORMAT_1.to_string()));
    assert_refused(&w.run(), FORMAT_1);
    let nonce = NONCE.replace('0', "3");
    w.request(&nonce);
    assert_eq!(
        w.run(),
        (
            format!(
                "factoryctl: accepted {nonce} first baseline (replacing a format-1 baseline)\n"
            ),
            ExitCode::SUCCESS
        )
    );
    let text = fs::read_to_string(w.baseline_dir().join("baseline.json")).unwrap();
    assert!(text.contains(r#""format":3"#), "{text}");
    assert_eq!(w.baseline_nonce(), nonce);
    w.unrequest();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

/// (d) A format-2 baseline (0.2.0 or earlier), no request: refused, naming accept config.
#[test]
fn baseline_format_2_names_accept() {
    let w = World::new().accepted();
    as_format_2(&w);
    let got = read_baseline(&w.baseline_dir(), nix::unistd::geteuid().as_raw());
    assert_eq!(got.map_err(|e| e.to_string()), Err(FORMAT_2.to_string()));
    assert_refused(&w.run(), FORMAT_2);
    assert_refused(&w.run(), "factoryctl accept config m39");
}

/// (c) A format-2 baseline and a request, nothing changed: only the git dir's config is named,
/// rehashed; the baseline is then format 3, and the next session ready.
#[test]
fn format_2_baseline_rehashed_only() {
    let w = World::new().accepted();
    as_format_2(&w);
    let nonce = NONCE.replace('0', "3");
    w.request(&nonce);
    assert_eq!(
        w.run(),
        (
            format!("factoryctl: accepted {nonce} {REHASHED}\n"),
            ExitCode::SUCCESS
        )
    );
    let text = fs::read_to_string(w.baseline_dir().join("baseline.json")).unwrap();
    assert!(text.contains(r#""format":3"#), "{text}");
    assert_eq!(w.baseline_nonce(), nonce);
    assert_refused(&w.run(), "this accept request was already used");
    w.unrequest();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

/// (a) A format-2 baseline and a request, the checkout's config gaining a branch's upstream and a
/// hook added since: the hook is named as with a current baseline, the config as rehashed.
#[test]
fn format_2_baseline_names_other_changes() {
    let w = World::new().accepted();
    as_format_2(&w);
    let git = w.checkout().join(".git");
    fs::write(
        git.join("config"),
        "[core]\n[remote \"origin\"]\n\turl = git@h:o/x.git\n[branch \"a\"]\n\tremote = origin\n\tmerge = refs/heads/a\n",
    )
    .unwrap();
    fs::write(git.join("hooks/x"), "#!/bin/sh\n").unwrap();
    let nonce = NONCE.replace('0', "3");
    w.request(&nonce);
    assert_eq!(
        w.run(),
        (
            // The config's bytes changed since the 0.2.0 baseline: a change, not a rehash.
            format!(
                "factoryctl: accepted {nonce} checkout/.git/config (changed), \
                 checkout/.git/hooks/x (added)\n"
            ),
            ExitCode::SUCCESS
        )
    );
}

/// The checkout's config with a key added since the 0.2.0 baseline (`fetch.prune`).
fn add_fetch_prune(w: &World) {
    let path = w.checkout().join(".git/config");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str("[fetch]\n\tprune = true\n");
    fs::write(&path, text).unwrap();
}

/// A format-2 baseline and a plain request, the checkout's config changed since (its bytes no
/// longer the recorded ones): named as a change, never taken as rehashed, and accepted as one.
#[test]
fn format_2_git_config_changed_named() {
    let w = World::new().accepted();
    as_format_2(&w);
    add_fetch_prune(&w);
    let nonce = NONCE.replace('0', "3");
    w.request(&nonce);
    assert_eq!(
        w.run(),
        (
            format!("factoryctl: accepted {nonce} checkout/.git/config (changed)\n"),
            ExitCode::SUCCESS
        )
    );
    let text = fs::read_to_string(w.baseline_dir().join("baseline.json")).unwrap();
    assert!(text.contains(r#""format":3"#), "{text}");
    w.unrequest();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

/// The same change with a staged request: a change outside the staged copy, refused as with a
/// current baseline; nothing installed or recorded.
#[test]
fn format_2_git_config_changed_staged_refused() {
    let w = World::new().accepted();
    as_format_2(&w);
    let before = fs::read(w.baseline_dir().join("baseline.json")).unwrap();
    add_fetch_prune(&w);
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    w.request_staged(&NONCE.replace('0', "4"), &w.staged_hash());
    assert_refused(
        &w.run(),
        "changes outside the template were not part of the staged copy: checkout/.git/config \
         (changed)",
    );
    assert_eq!(
        fs::read(w.baseline_dir().join("baseline.json")).unwrap(),
        before
    );
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"a"}"#
    );
}

/// (b) A format-2 baseline and a staged request, with a change outside the template since:
/// refused as with a current baseline, nothing installed or recorded.
#[test]
fn format_2_baseline_staged_unseen_change_refused() {
    let w = World::new().accepted();
    as_format_2(&w);
    let before = fs::read(w.baseline_dir().join("baseline.json")).unwrap();
    fs::write(w.checkout().join(".git/hooks/x"), "#!/bin/sh\n").unwrap();
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    w.request_staged(&NONCE.replace('0', "4"), &w.staged_hash());
    assert_refused(
        &w.run(),
        "changes outside the template were not part of the staged copy: checkout/.git/hooks/x (added)",
    );
    assert_eq!(
        fs::read(w.baseline_dir().join("baseline.json")).unwrap(),
        before
    );
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"a"}"#
    );
}

/// A staged accept over an older baseline keeps its labels once the copy is installed: the
/// template's change and the rehashed config (format 2), or the replaced first baseline (format
/// 1).
#[test]
fn staged_accept_over_old_baseline_keeps_labels() {
    for (old, want) in [
        (2, format!("~/.claude/settings.json (changed), {REHASHED}")),
        (
            1,
            "first baseline (replacing a format-1 baseline)".to_string(),
        ),
    ] {
        let w = World::new().accepted();
        if old == 2 {
            as_format_2(&w);
        } else {
            old_format(&w, 1);
        }
        w.stage();
        fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
        let nonce = NONCE.replace('0', "4");
        w.request_staged(&nonce, &w.staged_hash());
        assert_eq!(
            w.run(),
            (
                format!("factoryctl: accepted {nonce} {want}\n"),
                ExitCode::SUCCESS
            ),
            "format {old}"
        );
        assert_eq!(
            fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
            r#"{"model":"b"}"#,
            "format {old}"
        );
        assert_eq!(w.baseline_nonce(), nonce, "format {old}");
    }
}

/// An old baseline recorded with the request's own nonce: the request was already used, and is
/// not used again to replace it.
#[test]
fn old_format_baseline_with_its_own_nonce_refused() {
    let w = World::new().accepted();
    old_format(&w, 2);
    w.request(NONCE);
    assert_refused(&w.run(), "this accept request was already used");
}

/// Any format but 1, 2 and 3 is refused, with or without a request.
#[test]
fn unknown_baseline_format_refused() {
    let w = World::new().accepted();
    old_format(&w, 4);
    assert_refused(&w.run(), "format 4, not 3");
    w.request(&NONCE.replace('0', "3"));
    assert_refused(&w.run(), "format 4, not 3");
    old_format_from(&w, 4, 0);
    assert_refused(&w.run(), "format 0, not 3");
}

/// The baseline file's format rewritten from `from` to `to`.
fn old_format_from(w: &World, from: u32, to: u32) {
    let file = w.baseline_dir().join("baseline.json");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        text.replace(&format!(r#""format":{from}"#), &format!(r#""format":{to}"#)),
    )
    .unwrap();
}

#[test]
fn staged_install_accepted() {
    let w = World::new().accepted();
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    fs::write(w.staged().join(".claude/rules/new.md"), "rule").unwrap();
    let nonce = NONCE.replace('0', "4");
    w.request_staged(&nonce, &w.staged_hash());
    let (line, code) = w.run();
    assert_eq!(
        line,
        format!(
            "factoryctl: accepted {nonce} ~/.claude/settings.json (changed), \
             ~/.claude/rules/new.md (added)\n"
        )
    );
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"b"}"#
    );
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/rules/new.md")).unwrap(),
        "rule"
    );
    // The staged `0664` file is installed `0644`.
    assert_eq!(
        fs::metadata(w.template().join(".gitconfig"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o644
    );
    assert_eq!(w.baseline_nonce(), nonce);
    w.assert_no_leftover();
    // The staged copy is the driver's to remove (Task 7): left as it was.
    assert!(w.staged().join(".claude/rules/new.md").exists());
    w.unrequest();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

/// `stage config` and `accept config` (answered `y`) as the driver user gives them, then the
/// root step: the hash `accept config` writes is the one the root step computes over the same
/// staged copy, so the copy is installed and accepted.
#[test]
fn accept_config_hash_matches_the_root_step() {
    use factoryctl::commands::accept::{self, Confirm, Staging};
    use factoryctl::commands::{Env, stage};
    struct Me;
    impl factoryctl::driver::ConfigMeta for Me {
        fn owner_and_mode(&self, _path: &std::path::Path) -> std::io::Result<(u32, u32)> {
            Ok((0, 0o100644))
        }
        fn uid_of(&self, user: &str) -> Option<u32> {
            (user == "driver").then(|| nix::unistd::geteuid().as_raw())
        }
        fn home_of(&self, _user: &str) -> Option<std::path::PathBuf> {
            None
        }
        fn current_uid(&self) -> u32 {
            nix::unistd::geteuid().as_raw()
        }
    }
    let w = World::new().accepted();
    let cfg = factoryctl::config::load_build(&w.tmp.path().join("etc"), "m39").unwrap();
    let paths = factoryctl::state::StatePaths::for_build(&cfg);
    assert_eq!(paths.home_next(), w.staged());
    let lock_dir = w.tmp.path().join("run");
    let env = Env {
        cfg: &cfg,
        paths: &paths,
        meta: &Me,
        lock_dir: &lock_dir,
        notifier: &factoryctl::notify::NoNotify,
        now: time::OffsetDateTime::UNIX_EPOCH,
        server_lock: common::unused_server_lock(),
    };
    let template = w.template();
    stage::config(&env, &template, &|| Err("not read".into()), &mut Vec::new()).unwrap();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    fs::write(w.staged().join(".claude/rules/new.md"), "rule").unwrap();
    // The driver user's umask left a group-writable file.
    fs::set_permissions(
        w.staged().join(".gitconfig"),
        fs::Permissions::from_mode(0o664),
    )
    .unwrap();
    let staging = Staging {
        template: &template,
        above_stop: w.tmp.path(),
        staged_owner: nix::unistd::geteuid().as_raw(),
    };
    accept::config(
        &env,
        &staging,
        Confirm::Ask(&mut std::io::Cursor::new(b"y\n")),
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap();
    let request = read_accept_request(&w.state().join("accept-config"))
        .unwrap()
        .unwrap();
    assert!(request.staged.is_some());
    let (line, code) = w.run();
    assert_eq!(
        line,
        format!(
            "factoryctl: accepted {} ~/.claude/settings.json (changed), \
             ~/.claude/rules/new.md (added)\n",
            request.nonce
        )
    );
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/rules/new.md")).unwrap(),
        "rule"
    );
}

/// With no template yet (the first one, staged from nothing), the staged copy is installed as
/// the first baseline.
#[test]
fn staged_install_with_no_template_accepted() {
    let w = World::new();
    fs::remove_dir_all(w.template()).unwrap();
    fs::create_dir_all(w.staged().join(".claude")).unwrap();
    fs::set_permissions(w.staged(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(w.staged().join(".claude/settings.json"), "{}").unwrap();
    w.request_staged(NONCE, &w.staged_hash());
    assert_eq!(
        w.run(),
        (
            format!("factoryctl: accepted {NONCE} first baseline\n"),
            ExitCode::SUCCESS
        )
    );
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        "{}"
    );
    w.assert_no_leftover();
    w.unrequest();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
}

/// Review Focus 2: the staged copy edited after `accept config` hashed it is never installed.
#[test]
fn staged_copy_changed_after_accept_refused() {
    let w = World::new().accepted();
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    let nonce = NONCE.replace('0', "5");
    w.request_staged(&nonce, &w.staged_hash());
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"h"}"#).unwrap();
    assert_refused(
        &w.run(),
        "the staged copy changed after accept config: run factoryctl accept config m39 again",
    );
    // A mode changed only by the umask is not a change: a mode with an execute bit is.
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    fs::set_permissions(
        w.staged().join(".claude/settings.json"),
        fs::Permissions::from_mode(0o744),
    )
    .unwrap();
    assert_refused(&w.run(), "the staged copy changed after accept config");
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"a"}"#
    );
    assert_eq!(w.baseline_nonce(), NONCE);
    w.assert_no_leftover();
}

#[test]
fn staged_copy_with_secret_refused() {
    let w = World::new().accepted();
    w.stage();
    fs::create_dir_all(w.staged().join(".ssh")).unwrap();
    fs::write(
        w.staged().join(".ssh/id_ed25519"),
        "-----BEGIN OPENSSH PRIVATE KEY-----\nSECRETBODY\n-----END OPENSSH PRIVATE KEY-----\n",
    )
    .unwrap();
    w.request_staged(&NONCE.replace('0', "6"), STAGED_HEX);
    let got = w.run();
    assert_refused(&got, "id_ed25519: looks like a secret");
    assert_refused(&got, &w.staged().display().to_string());
    assert!(
        !got.0.contains("SECRETBODY") && !got.0.contains("BEGIN"),
        "{got:?}"
    );
    assert!(!w.template().join(".ssh").exists());
    assert_eq!(w.baseline_nonce(), NONCE);
    w.assert_no_leftover();
}

/// The template's Claude Code settings hold only reviewed keys (0.2.0, Task 12), checked at
/// every session: a template accepted under 0.1.0 whose baseline matches it is refused too
/// (R4-9), naming the key, never its value; nothing is recorded.
#[test]
fn template_unreviewed_claude_key_refused_at_every_session() {
    let w = World::new().accepted();
    let bad = r#"{"model":"a","env":{"CLAUDE_CODE_OAUTH_TOKEN":"not-a-token-value"}}"#;
    fs::write(w.template().join(".claude/settings.json"), bad).unwrap();
    // The baseline as 0.1.0 would have recorded it with this template: it matches.
    let owner = nix::unistd::geteuid().as_raw();
    let mut b = read_baseline(&w.baseline_dir(), owner).unwrap().unwrap();
    match b.fingerprint.0.get_mut("template/.claude/settings.json") {
        Some(Entry::File { sha256, .. }) => *sha256 = sha256_hex(bad.as_bytes()),
        other => panic!("{other:?}"),
    }
    write_baseline(&w.baseline_dir(), &b).unwrap();
    let got = w.run();
    assert_refused(
        &got,
        "~/.claude/settings.json: holds keys factoryctl has not reviewed, or of the wrong type: \
         env.\"CLAUDE_CODE_OAUTH_TOKEN\"",
    );
    assert!(!got.0.contains("not-a-token-value"), "{got:?}");
    // With an accept request, the same: nothing is accepted.
    w.request(&NONCE.replace('0', "8"));
    assert_refused(&w.run(), "env.\"CLAUDE_CODE_OAUTH_TOKEN\"");
    assert_eq!(w.baseline_nonce(), NONCE);
    // .claude.json, and a credential folder, the same.
    w.unrequest();
    fs::write(
        w.template().join(".claude/settings.json"),
        r#"{"model":"a"}"#,
    )
    .unwrap();
    fs::write(w.template().join(".claude.json"), r#"{"apiKeyHelper":"x"}"#).unwrap();
    assert_refused(&w.run(), "~/.claude.json: holds keys");
    fs::write(w.template().join(".claude.json"), "{}").unwrap();
    fs::create_dir_all(w.template().join(".config/anthropic")).unwrap();
    assert_refused(&w.run(), "~/.config/anthropic: a login's folder");
}

/// `home.playwright_browsers_path` (the owner, 2026-12-02): the folder, the folders above it and
/// everything in it must be root's (the test's owner here) and not writable by group or others,
/// checked at every session, so no session can plant a browser binary a later one runs.
#[test]
fn playwright_browsers_folder_checked_at_every_session() {
    let w = World::new();
    let browsers = w.tmp.path().join("opt/ms-playwright");
    fs::create_dir_all(browsers.join("chromium-1/chrome-linux")).unwrap();
    fs::write(browsers.join("chromium-1/chrome-linux/chrome"), "x").unwrap();
    fs::set_permissions(
        browsers.join("chromium-1/chrome-linux/chrome"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let config = w.tmp.path().join("etc/m39.toml");
    let text = fs::read_to_string(&config).unwrap().replacen(
        "read_only_binds = {}\n",
        &format!(
            "read_only_binds = {{}}\nplaywright_browsers_path = \"{}\"\n",
            browsers.display()
        ),
        1,
    );
    assert!(text.contains("playwright_browsers_path"));
    fs::write(&config, text).unwrap();
    let w = w.accepted();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
    // A file a session could change: refused.
    let chrome = browsers.join("chromium-1/chrome-linux/chrome");
    fs::set_permissions(&chrome, fs::Permissions::from_mode(0o775)).unwrap();
    let got = w.run();
    assert_refused(
        &got,
        "the Playwright browsers folder (home.playwright_browsers_path)",
    );
    assert_refused(&got, "chrome is writable by group or others (mode 0775)");
    fs::set_permissions(&chrome, fs::Permissions::from_mode(0o755)).unwrap();
    // A folder in it writable by others: refused.
    fs::set_permissions(
        browsers.join("chromium-1"),
        fs::Permissions::from_mode(0o777),
    )
    .unwrap();
    assert_refused(&w.run(), "chromium-1 is writable by group or others");
    fs::set_permissions(
        browsers.join("chromium-1"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    // Links in it (Fix round 2, I3): one resolving inside passes; out, by an absolute or a `..`
    // text, through a chain, or dangling: refused, naming the link and its target.
    let shell = browsers.join("chromium-1/chrome-linux");
    symlink("chrome", shell.join("inside")).unwrap();
    symlink("chromium-1", browsers.join("alias")).unwrap();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
    let outside = w
        .tmp
        .path()
        .join("home/builder/.cache/ms-playwright/chromium-1140");
    fs::create_dir_all(&outside).unwrap();
    // Fix round 3 (R2-I1): a link's text is held to the folder too, every hop, so no path a
    // session could change lies on its route; then it is resolved (the second line).
    let root = fs::canonicalize(&browsers).unwrap();
    let r = root.display();
    // A hop through the build user's home that leads back in: it resolves inside.
    symlink(&browsers, w.tmp.path().join("home/builder/hop")).unwrap();
    const LEAVES: &str = "whose text leaves the folder";
    let rows: Vec<(&str, String, Option<&str>)> = vec![
        ("an absolute text inside", format!("{r}/chromium-1"), None),
        // Fix round 4 (R3-M1): a `..` after another part is refused, even when it resolves
        // inside (it passed in round 3).
        (
            "a relative a/../b, resolving inside",
            "chromium-1/../alias".to_string(),
            Some(LEAVES),
        ),
        // Through `h -> .`: by a count of the text it never climbs above the folder, yet the
        // kernel climbs from where `h` leads, to the top, and passes `home/builder/x`, a folder
        // a session could replace with a link; it then resolves inside. Refused.
        (
            "h/h/../../ through a folder of the build user's, resolving inside",
            "h/h/../../home/builder/x/../../../opt/ms-playwright/chromium-1".to_string(),
            Some(LEAVES),
        ),
        (
            "an absolute link out",
            outside.display().to_string(),
            Some(LEAVES),
        ),
        (
            "a relative .. link out",
            "../../home/builder/.cache".to_string(),
            Some(LEAVES),
        ),
        (
            "out and back in by ..",
            "../ms-playwright/chromium-1".to_string(),
            Some(LEAVES),
        ),
        (
            "an absolute text through the build user's home, resolving inside",
            format!(
                "{}/chromium-1",
                w.tmp.path().join("home/builder/hop").display()
            ),
            Some(LEAVES),
        ),
        (
            "an absolute text with .. that resolves inside",
            format!("{r}/chromium-1/../chromium-1"),
            Some(LEAVES),
        ),
        ("a chain ending outside", "../hop".to_string(), Some(LEAVES)),
        (
            "a dangling link",
            "missing".to_string(),
            Some("does not resolve"),
        ),
    ];
    // A chain: the link leads to another link, outside the folder, that leads out.
    symlink(&outside, w.tmp.path().join("opt/hop")).unwrap();
    // An alias of the folder itself, which passes; and the folder the crafted row passes.
    symlink(".", browsers.join("h")).unwrap();
    fs::create_dir_all(w.tmp.path().join("home/builder/x")).unwrap();
    for (name, target, part) in rows {
        let link = browsers.join("chromium-1140");
        symlink(&target, &link).unwrap();
        let got = w.run();
        match part {
            None => assert_eq!(
                got,
                ("factoryctl: ready\n".into(), ExitCode::SUCCESS),
                "{name}"
            ),
            Some(part) => {
                assert!(
                    got.0
                        .contains(&format!("chromium-1140 is a link to {target}"))
                        && got.0.contains(part),
                    "{name}: {got:?}"
                );
                assert_refused(&got, part);
            }
        }
        fs::remove_file(&link).unwrap();
    }
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
    // Fix round 4: leading `..`s, counted from a link in a subfolder (`chromium-1/chrome-linux`,
    // two levels down), then only descending.
    let sub: Vec<(&str, &str, Option<&str>)> = vec![
        (
            "../sibling from a subfolder, inside",
            "../chrome-linux/chrome",
            None,
        ),
        (
            "leading .. then down through the in-folder link alias",
            "../../alias/chrome-linux/chrome",
            None,
        ),
        (
            "../../../x climbing out and back in",
            "../../../ms-playwright/chromium-1",
            Some(LEAVES),
        ),
        (
            "../../x climbing past a level",
            "../../../../opt",
            Some(LEAVES),
        ),
        (
            "a .. after a part",
            "../chrome-linux/../chrome-linux/chrome",
            Some(LEAVES),
        ),
    ];
    for (name, target, part) in sub {
        let link = shell.join("other");
        symlink(target, &link).unwrap();
        let got = w.run();
        match part {
            None => assert_eq!(
                got,
                ("factoryctl: ready\n".into(), ExitCode::SUCCESS),
                "{name}"
            ),
            Some(part) => {
                assert!(
                    got.0.contains(&format!("other is a link to {target}")) && got.0.contains(part),
                    "{name}: {got:?}"
                );
                assert_refused(&got, part);
            }
        }
        fs::remove_file(&link).unwrap();
    }
    // A link loop: refused.
    symlink("loop-b", browsers.join("loop-a")).unwrap();
    symlink("loop-a", browsers.join("loop-b")).unwrap();
    assert_refused(&w.run(), "does not resolve");
    fs::remove_file(browsers.join("loop-a")).unwrap();
    fs::remove_file(browsers.join("loop-b")).unwrap();
    // The folder itself a link: refused.
    fs::rename(&browsers, w.tmp.path().join("opt/real")).unwrap();
    symlink("real", &browsers).unwrap();
    assert_refused(&w.run(), "is a link");
    fs::remove_file(&browsers).unwrap();
    // Missing: refused.
    assert_refused(&w.run(), "does not exist");
}

/// A staged copy whose Claude Code settings hold a key not reviewed is refused at the root
/// step's accept, and the template stays as it was.
#[test]
fn staged_unreviewed_claude_key_refused() {
    let w = World::new().accepted();
    w.stage();
    fs::write(
        w.staged().join(".claude/settings.json"),
        r#"{"forceLoginMethod":"console"}"#,
    )
    .unwrap();
    w.request_staged(&NONCE.replace('0', "9"), STAGED_HEX);
    let got = w.run();
    assert_refused(&got, "\"forceLoginMethod\"");
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"a"}"#
    );
    assert_eq!(w.baseline_nonce(), NONCE);
    w.assert_no_leftover();
}

/// The staged copy passes the template's own checks: a git config outside the allow list, and
/// anything at a persistent folder's mount point (`~/Projects` in the fixture), are refused.
#[test]
fn staged_copy_failing_template_checks_refused() {
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, &str)> = vec![
        (
            "a hooks path in .gitconfig",
            |w| fs::write(w.staged().join(".gitconfig"), "[core]\n\thooksPath = /x\n").unwrap(),
            "is not a git setting a factoryctl build may use",
        ),
        (
            "at a mount point",
            |w| fs::create_dir_all(w.staged().join("Projects/x")).unwrap(),
            "mount point",
        ),
        (
            "an instruction file above the checkout",
            |w| fs::write(w.staged().join("CLAUDE.md"), "x").unwrap(),
            "CLAUDE.md",
        ),
        (
            "a link into a persistent folder",
            |w| {
                let at = w.staged().join(".claude/rules/evil.md");
                symlink("../../Projects/evil/evil.md", &at).unwrap();
            },
            "~/.claude/rules/evil.md: a link in the template that reaches the persistent \
             folder ~/Projects",
        ),
        (
            "a link to the home itself",
            |w| symlink(".", w.staged().join("a")).unwrap(),
            // The home holds ~/Projects; the link rule refuses it already (it leaves no name).
            "~/a: a link in the template",
        ),
        (
            "a link in a folder up to the home",
            |w| symlink("..", w.staged().join(".claude/a")).unwrap(),
            "~/.claude/a: a link in the template",
        ),
        (
            "a two-link chain",
            |w| {
                symlink(".claude", w.staged().join("c")).unwrap();
                symlink("c/rules", w.staged().join("r")).unwrap();
            },
            "~/r: a link in the template through another of its links",
        ),
        (
            "a link to a persistent folder itself",
            |w| symlink("Projects", w.staged().join("p")).unwrap(),
            "~/p: a link in the template that reaches the persistent folder ~/Projects",
        ),
        (
            "a link",
            |w| {
                let real = w.tmp.path().join("real-staged");
                fs::rename(w.staged(), &real).unwrap();
                symlink(&real, w.staged()).unwrap();
            },
            "home-next",
        ),
    ];
    for (name, spoil, part) in rows {
        let w = World::new().accepted();
        w.stage();
        spoil(&w);
        w.request_staged(&NONCE.replace('0', "7"), STAGED_HEX);
        let got = w.run();
        assert!(
            got.0.starts_with("factoryctl: refused ") && got.0.contains(part),
            "{name}: {got:?}"
        );
        assert_eq!(got.1, ExitCode::from(3), "{name}");
        assert_eq!(
            fs::read_to_string(w.template().join(".gitconfig")).unwrap(),
            "[user]\n",
            "{name}"
        );
        assert!(!w.template().join("Projects").exists(), "{name}");
        assert_eq!(w.baseline_nonce(), NONCE, "{name}");
    }
}

#[test]
fn nonce_only_accepts_template_as_is() {
    let w = World::new().accepted();
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    let nonce = NONCE.replace('0', "8");
    w.request(&nonce);
    assert_eq!(
        w.run(),
        (
            format!("factoryctl: accepted {nonce} no change\n"),
            ExitCode::SUCCESS
        )
    );
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"a"}"#
    );
    assert_eq!(w.baseline_nonce(), nonce);
}

/// An admin's direct edit of the template is refused; accepted with a staged copy, it is named
/// beside the staged change, since the paths are root's comparison with the baseline.
#[test]
fn direct_template_edit_refused_then_named_on_accept() {
    let w = World::new().accepted();
    fs::write(w.template().join(".bashrc"), "export A=1\n").unwrap();
    assert_refused(&w.run(), "~/.bashrc (added)");
    // The staged copy, made from the template as it is now, with the owner's own change.
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    let nonce = NONCE.replace('0', "9");
    w.request_staged(&nonce, &w.staged_hash());
    assert_eq!(
        w.run().0,
        format!(
            "factoryctl: accepted {nonce} ~/.claude/settings.json (changed), ~/.bashrc (added)\n"
        )
    );
}

/// Review Focus 3: the template swapped but the baseline never written (a crash between the two)
/// is a change the next session refuses, never one it accepts.
#[test]
fn crash_after_swap_refused_next_time() {
    let w = World::new().accepted();
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    install_unchecked(&w.staged(), &w.templates(), "m39").unwrap();
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"b"}"#
    );
    assert_refused(&w.run(), "~/.claude/settings.json (changed)");
    assert_eq!(w.baseline_nonce(), NONCE);
}

#[test]
fn install_modes_normalised() {
    let w = World::new();
    fs::create_dir_all(w.staged().join("bin")).unwrap();
    fs::create_dir_all(w.staged().join("private")).unwrap();
    for (path, mode) in [
        ("plain", 0o664),
        ("owner-only", 0o600),
        ("bin/tool", 0o775),
        ("bin/mine", 0o700),
        ("bin/setuid", 0o4755),
    ] {
        fs::write(w.staged().join(path), path).unwrap();
        fs::set_permissions(w.staged().join(path), fs::Permissions::from_mode(mode)).unwrap();
    }
    symlink("../plain", w.staged().join("bin/link")).unwrap();
    fs::set_permissions(w.staged().join("bin"), fs::Permissions::from_mode(0o775)).unwrap();
    fs::set_permissions(
        w.staged().join("private"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    fs::set_permissions(w.staged(), fs::Permissions::from_mode(0o700)).unwrap();
    let staged_hash = w.staged_hash();
    install_unchecked(&w.staged(), &w.templates(), "m39").unwrap();
    let mode = |p: &str| {
        fs::symlink_metadata(w.template().join(p))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    };
    for (path, want) in [
        ("", 0o755),
        ("plain", 0o644),
        ("owner-only", 0o644),
        ("bin", 0o755),
        ("private", 0o755),
        ("bin/tool", 0o755),
        ("bin/mine", 0o755),
        ("bin/setuid", 0o755),
    ] {
        assert_eq!(mode(path), want, "{path}");
    }
    assert_eq!(
        fs::read_link(w.template().join("bin/link")).unwrap(),
        PathBuf::from("../plain")
    );
    assert_eq!(
        fs::read_to_string(w.template().join("bin/tool")).unwrap(),
        "bin/tool"
    );
    // The old template is gone, and nothing is left beside the new one.
    assert!(!w.template().join(".claude.json").exists());
    w.assert_no_leftover();
    // (S1) The staged copy, `0664` and `0700` as the driver's umask left it, hashes as its
    // installed form does.
    let installed = content_hash(&normalised(&collect_tree(&w.template()).unwrap()));
    assert_eq!(staged_hash, installed);
    assert_eq!(
        content_hash(&collect_tree(&w.template()).unwrap()),
        installed,
        "the installed form is already normalised"
    );
}

/// A staged copy holding what cannot be installed (a fifo) is refused and leaves nothing behind.
#[test]
fn install_refuses_a_fifo_and_leaves_nothing() {
    let w = World::new();
    fs::create_dir_all(w.staged()).unwrap();
    fs::write(w.staged().join("a"), "a").unwrap();
    nix::unistd::mkfifo(
        &w.staged().join("fifo"),
        nix::sys::stat::Mode::from_bits_truncate(0o600),
    )
    .unwrap();
    let got = install_unchecked(&w.staged(), &w.templates(), "m39");
    assert!(matches!(&got, Err(e) if e.contains("fifo")), "{got:?}");
    assert!(
        w.template().join(".claude.json").exists(),
        "the template stands"
    );
    w.assert_no_leftover();
}

/// (S2) A read-only bind's source: present, root's (the owner given), not writable by group or
/// others, and so is every folder above it; no link on the way.
#[test]
fn read_only_source_rows() {
    let me = nix::unistd::geteuid().as_raw();
    type Make = fn(&std::path::Path) -> PathBuf;
    let rows: Vec<(&str, Make, u32, Option<&str>)> = vec![
        ("a good source", |t| t.join("opt/pw"), me, None),
        ("missing", |t| t.join("opt/none"), me, Some("opt/none")),
        (
            "another owner",
            |t| t.join("opt/pw"),
            me + 1,
            Some("owned by user id"),
        ),
        (
            "group-writable",
            |t| {
                fs::set_permissions(t.join("opt/pw"), fs::Permissions::from_mode(0o775)).unwrap();
                t.join("opt/pw")
            },
            me,
            Some("writable by group or others"),
        ),
        (
            "a folder above other-writable",
            |t| {
                fs::set_permissions(t.join("opt"), fs::Permissions::from_mode(0o757)).unwrap();
                t.join("opt/pw")
            },
            me,
            Some("writable by group or others"),
        ),
        (
            "a link",
            |t| {
                symlink(t.join("opt/pw"), t.join("opt/link")).unwrap();
                t.join("opt/link")
            },
            me,
            Some("a link"),
        ),
        (
            "a link above",
            |t| {
                symlink(t.join("opt"), t.join("alias")).unwrap();
                t.join("alias/pw")
            },
            me,
            Some("a link"),
        ),
        (
            "outside the stop",
            |_| PathBuf::from("/usr"),
            me,
            Some("/usr"),
        ),
    ];
    for (name, make, owner, want) in rows {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("opt/pw")).unwrap();
        fs::set_permissions(t.path().join("opt"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(t.path().join("opt/pw"), fs::Permissions::from_mode(0o755)).unwrap();
        let source = make(t.path());
        let got = check_read_only_source(&source, owner, t.path());
        match want {
            None => assert_eq!(got, Ok(()), "{name}"),
            Some(part) => assert!(
                matches!(&got, Err(e) if e.contains(part)
                    && e.contains(&source.display().to_string())),
                "{name}: {got:?}"
            ),
        }
    }
}

/// The root step checks each read-only bind's source at every session.
#[test]
fn read_only_source_checked_at_every_session() {
    let w = World::new();
    let source = w.tmp.path().join("opt/pw");
    fs::write(
        w.tmp.path().join("etc/m39.toml"),
        common::fixture_text(w.tmp.path()).replace(
            "read_only_binds = {}",
            &format!(
                "read_only_binds = {{ \"{}\" = \"{}\" }}",
                w.tmp.path().join("home/builder/ms-playwright").display(),
                source.display()
            ),
        ),
    )
    .unwrap();
    assert_refused(
        &w.run(),
        &format!("the read-only bind source {}", source.display()),
    );
    fs::create_dir_all(&source).unwrap();
    let w = w.accepted();
    assert_eq!(w.run(), ("factoryctl: ready\n".into(), ExitCode::SUCCESS));
    fs::set_permissions(&source, fs::Permissions::from_mode(0o777)).unwrap();
    assert_refused(&w.run(), "writable by group or others");
}

/// The template's path is root's all the way up (the test's folder standing for `/`, its owner
/// for root): a folder on its way writable by group or others, or a link, is refused, at every
/// session, and with a staged copy for the first template too.
#[test]
fn template_path_checked_up_to_the_stop() {
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, &str)> = vec![
        (
            "the templates folder group-writable",
            |w| fs::set_permissions(w.templates(), fs::Permissions::from_mode(0o775)).unwrap(),
            "writable by group or others",
        ),
        (
            "a folder further up other-writable",
            |w| {
                fs::set_permissions(w.tmp.path().join("etc"), fs::Permissions::from_mode(0o757))
                    .unwrap()
            },
            "writable by group or others",
        ),
        (
            "the templates folder a link",
            |w| {
                let real = w.tmp.path().join("real-templates");
                fs::rename(w.templates(), &real).unwrap();
                symlink(&real, w.templates()).unwrap();
            },
            "is a link",
        ),
        (
            "the template a link",
            |w| {
                let real = w.tmp.path().join("etc/real-m39");
                fs::rename(w.template(), &real).unwrap();
                symlink("real-m39", w.template()).unwrap();
            },
            "is a link",
        ),
    ];
    for (name, spoil, part) in rows {
        let w = World::new().accepted();
        spoil(&w);
        let got = w.run();
        assert!(
            got.0
                .starts_with("factoryctl: refused the template's path ")
                && got.0.contains(part),
            "{name}: {got:?}"
        );
        assert_eq!(got.1, ExitCode::from(3), "{name}");
    }
    // No template yet, a staged copy: the folder it would be installed in is checked.
    let w = World::new();
    w.stage();
    fs::remove_dir_all(w.template()).unwrap();
    fs::set_permissions(w.templates(), fs::Permissions::from_mode(0o777)).unwrap();
    w.request_staged(NONCE, &w.staged_hash());
    let got = w.run();
    assert_refused(&got, "writable by group or others");
    assert!(!w.template().exists());
}

/// The decision with a staged copy: its hash must be the request's, and it must have been read.
#[test]
fn decide_staged() {
    let staged = fp(&[(
        "template",
        Entry::Dir {
            mode: 0o700,
            uid: 5,
            gid: 5,
        },
    )]);
    let hash = content_hash(&normalised(&staged));
    let with = |h: &str| AcceptRequest {
        nonce: NONCE.into(),
        staged: Some(h.into()),
    };
    let got = decide(RootInputs {
        request: Ok(Some(with(&hash))),
        staged: Some(Ok(staged.clone())),
        ..clean()
    });
    assert!(
        matches!(&got, RootDecision::Accept { install: true, nonce, .. } if nonce == NONCE),
        "{got:?}"
    );
    let got = decide(RootInputs {
        request: Ok(Some(with(STAGED_HEX))),
        staged: Some(Ok(staged.clone())),
        ..clean()
    });
    assert!(
        matches!(&got, RootDecision::Refuse(r) if r.contains("the staged copy changed after accept config")),
        "{got:?}"
    );
    let got = decide(RootInputs {
        request: Ok(Some(with(&hash))),
        staged: Some(Err(vec![
            "the staged copy /s: ~/x: looks like a secret".into(),
        ])),
        ..clean()
    });
    assert!(
        matches!(&got, RootDecision::Refuse(r) if r.contains("looks like a secret")),
        "{got:?}"
    );
    let got = decide(RootInputs {
        request: Ok(Some(with(&hash))),
        staged: None,
        ..clean()
    });
    assert!(matches!(&got, RootDecision::Refuse(_)), "{got:?}");
    // A change outside the template was not part of the staged copy the owner saw: refused,
    // named, with what to run; the same change with a nonce-only request is accepted (3b).
    let mut git_changed = base();
    git_changed
        .0
        .insert("checkout/.git/config".into(), file("dd"));
    git_changed
        .0
        .insert("checkout/.git/hooks/pre-commit".into(), file("ee"));
    let got = decide(RootInputs {
        request: Ok(Some(with(&hash))),
        staged: Some(Ok(staged.clone())),
        now: Ok(git_changed.clone()),
        ..clean()
    });
    assert!(
        matches!(&got, RootDecision::Refuse(r) if r.contains(
            "changes outside the template were not part of the staged copy: "
        ) && r.contains(".git/config (changed)")
            && r.contains(".git/hooks/pre-commit (added)")
            && r.contains(
                "; accept them first with factoryctl accept config m39 (no staged copy). \
                 To set the staged copy aside: sudo rm -r /home/driver/.local/state/factoryctl/m39/home-next"
            ) && r.ends_with("To set the staged copy aside: sudo rm -r /home/driver/.local/state/factoryctl/m39/home-next")),
        "{got:?}"
    );
    let got = decide(RootInputs {
        request: Ok(Some(req(NONCE))),
        now: Ok(git_changed),
        ..clean()
    });
    assert!(
        matches!(&got, RootDecision::Accept { install: false, .. }),
        "{got:?}"
    );
    // A change to the template alone, and a standard new worktree, are no such change.
    let mut template_changed = with_worktree(GIT_FILE, GITDIR, "../..\n");
    template_changed
        .0
        .insert("template/.claude/settings.json".into(), file("ff"));
    let got = decide(RootInputs {
        request: Ok(Some(with(&hash))),
        staged: Some(Ok(staged.clone())),
        now: Ok(template_changed),
        ..clean()
    });
    assert!(
        matches!(&got, RootDecision::Accept { install: true, .. }),
        "{got:?}"
    );
    // The first template, with no baseline: nothing to compare with, accepted as 3c's first
    // install.
    let got = decide(RootInputs {
        request: Ok(Some(with(&hash))),
        staged: Some(Ok(staged.clone())),
        baseline: Ok(None),
        ..clean()
    });
    assert!(
        matches!(&got, RootDecision::Accept { install: true, .. }),
        "{got:?}"
    );
    // A used nonce is refused before anything is installed.
    let got = decide(RootInputs {
        request: Ok(Some(AcceptRequest {
            nonce: OTHER.into(),
            staged: Some(hash.clone()),
        })),
        staged: Some(Ok(staged)),
        ..clean()
    });
    assert!(
        matches!(&got, RootDecision::Refuse(r) if r.contains("already used")),
        "{got:?}"
    );
}

/// A staged file with another hard link is refused by the root step's read, naming the path
/// only, and nothing is installed.
#[test]
fn staged_hard_link_refused() {
    let w = World::new().accepted();
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    fs::hard_link(
        w.staged().join(".claude/settings.json"),
        w.tmp.path().join("elsewhere"),
    )
    .unwrap();
    w.request_staged(&NONCE.replace('0', "9"), &w.staged_hash());
    let got = w.run();
    assert_refused(&got, "~/.claude/settings.json: a file with 2 hard links");
    assert!(!got.0.contains(r#"{"model":"b"}"#), "{got:?}");
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"a"}"#
    );
    assert_eq!(w.baseline_nonce(), NONCE);
}

/// The staged copy's entries must be the driver user's: a file of another owner is refused by
/// the root step's read, naming the path only. Needs root to give a file away; skipped otherwise
/// (accept config's own row covers the rule as any user).
#[test]
fn staged_foreign_owner_refused() {
    if !nix::unistd::geteuid().is_root() {
        eprintln!("staged_foreign_owner_refused: skipped, needs root to chown a file");
        return;
    }
    let w = World::new().accepted();
    w.stage();
    let at = w.staged().join(".gitconfig");
    nix::unistd::chown(&at, Some(nix::unistd::Uid::from_raw(12345)), None).unwrap();
    w.request_staged(&NONCE.replace('0', "a"), &w.staged_hash());
    let got = w.run();
    assert_refused(&got, "~/.gitconfig: owned by user id 12345");
    assert_eq!(w.baseline_nonce(), NONCE);
}

/// A hook planted in the checkout while a staged accept is pending: the staged accept is
/// refused naming it, the template left as it was, the baseline unchanged.
#[test]
fn staged_accept_with_a_planted_hook_refused() {
    let w = World::new().accepted();
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    fs::write(w.checkout().join(".git/hooks/pre-commit"), "#!/bin/sh\n").unwrap();
    w.request_staged(&NONCE.replace('0', "8"), &w.staged_hash());
    let got = w.run();
    assert_refused(
        &got,
        "changes outside the template were not part of the staged copy",
    );
    assert_refused(&got, ".git/hooks/pre-commit (added)");
    assert_eq!(
        fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
        r#"{"model":"a"}"#
    );
    assert_eq!(w.baseline_nonce(), NONCE);
    w.assert_no_leftover();
}

/// The staged copy changed after the root step read it for the decision, before it is copied:
/// the checks run again on the root-owned copy, before the swap, so the template is never
/// replaced by what was not accepted.
#[test]
fn staged_copy_changed_before_the_copy_refused_template_intact() {
    type Spoil = fn(&World);
    let rows: Vec<(&str, Spoil, &[&str])> = vec![
        (
            "a changed file",
            |w| fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"h"}"#).unwrap(),
            &["the staged copy changed after accept config"],
        ),
        (
            "an instruction file added",
            |w| fs::write(w.staged().join("CLAUDE.md"), "x").unwrap(),
            &["CLAUDE.md", "the staged copy changed after accept config"],
        ),
        (
            "a mount point filled",
            |w| fs::create_dir_all(w.staged().join("Projects/x")).unwrap(),
            &["mount point", "the staged copy changed after accept config"],
        ),
        (
            "a secret added",
            |w| {
                fs::write(
                    w.staged().join("key"),
                    "-----BEGIN OPENSSH PRIVATE KEY-----\nSECRETBODY\n",
                )
                .unwrap()
            },
            &["key: looks like a secret"],
        ),
        (
            "the staged copy swapped for a link",
            |w| {
                let real = w.tmp.path().join("elsewhere");
                fs::create_dir_all(&real).unwrap();
                fs::rename(w.staged(), w.tmp.path().join("old-staged")).unwrap();
                symlink(&real, w.staged()).unwrap();
            },
            // The copy is made from the folder opened for the decision: the link is never read,
            // and what was accepted is what is installed.
            &[],
        ),
    ];
    for (name, spoil, parts) in rows {
        let w = World::new().accepted();
        w.stage();
        fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
        let nonce = NONCE.replace('0', "a");
        w.request_staged(&nonce, &w.staged_hash());
        let got = w.run_hooked(&|| spoil(&w));
        if parts.is_empty() {
            assert_eq!(got.1, ExitCode::SUCCESS, "{name}: {got:?}");
            assert_eq!(
                fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
                r#"{"model":"b"}"#,
                "{name}"
            );
            w.assert_no_leftover();
            continue;
        }
        for part in parts {
            assert!(
                got.0.starts_with("factoryctl: refused ") && got.0.contains(part),
                "{name}: {got:?} lacks {part:?}"
            );
        }
        assert!(!got.0.contains("SECRETBODY"), "{name}: {got:?}");
        // The root-owned copy's checks name ~/… paths, never its temporary folder.
        assert!(!got.0.contains(".m39.new-"), "{name}: {got:?}");
        assert_eq!(got.1, ExitCode::from(3), "{name}");
        assert_eq!(
            fs::read_to_string(w.template().join(".claude/settings.json")).unwrap(),
            r#"{"model":"a"}"#,
            "{name}: the template stands"
        );
        assert!(!w.template().join("CLAUDE.md").exists(), "{name}");
        assert_eq!(w.baseline_nonce(), NONCE, "{name}");
        w.assert_no_leftover();
        // Nothing was swapped: with the request withdrawn, the session is ready as before.
        w.unrequest();
        assert_eq!(
            w.run(),
            ("factoryctl: ready\n".into(), ExitCode::SUCCESS),
            "{name}"
        );
    }
}

/// With no template yet, a staged copy that is refused leaves no template behind.
#[test]
fn refused_staged_copy_with_no_template_leaves_none() {
    let w = World::new();
    fs::remove_dir_all(w.template()).unwrap();
    fs::create_dir_all(w.staged().join(".claude")).unwrap();
    fs::set_permissions(w.staged(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(w.staged().join(".claude/settings.json"), "{}").unwrap();
    w.request_staged(NONCE, STAGED_HEX);
    assert_refused(&w.run(), "the staged copy changed after accept config");
    assert!(!w.template().exists());
    let hash = w.staged_hash();
    w.request_staged(NONCE, &hash);
    let got = w.run_hooked(&|| fs::write(w.staged().join("CLAUDE.md"), "x").unwrap());
    assert_refused(&got, "CLAUDE.md");
    assert!(!w.template().exists());
    assert_eq!(fs::read_dir(w.templates()).unwrap().count(), 0);
}

/// A bind that does not lie inside the home fails closed, as `fill_home` does: no mount point
/// is dropped, so a link into it is never missed.
#[test]
fn mount_points_refuse_a_bind_outside_the_home() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let home = cfg.build_home.clone();
    let points = factoryctl::service::root_step::mount_points(&cfg, &home).unwrap();
    assert_eq!(points, vec![PathBuf::from("Projects")]);
    let err =
        factoryctl::service::root_step::mount_points(&cfg, &home.join("elsewhere")).unwrap_err();
    assert!(err.contains("not inside the home"), "{err}");
    assert!(err.contains("Projects"), "{err}");
}

/// A change outside the template while the staged copy is installed is not recorded, and the
/// refusal says how to set the staged copy aside.
#[test]
fn installed_baseline_not_recorded_names_the_way_to_set_the_staged_copy_aside() {
    let w = World::new();
    let repo = w.home().join("Projects/consultologist-agents/.git");
    fs::create_dir_all(repo.join("hooks")).unwrap();
    let w = w.accepted();
    w.stage();
    fs::write(w.staged().join(".claude/settings.json"), r#"{"model":"b"}"#).unwrap();
    let nonce = NONCE.replace('0', "a");
    w.request_staged(&nonce, &w.staged_hash());
    let got = w.run_hooked(&|| fs::write(repo.join("hooks/post-checkout"), "#!/bin/sh\n").unwrap());
    assert_refused(
        &got,
        "the staged copy was installed as the template, but the baseline is not recorded",
    );
    assert!(
        got.0.trim_end().ends_with(&format!(
            "To set the staged copy aside: sudo rm -r {}",
            w.staged().display()
        )),
        "{got:?}"
    );
}

// ---- the accepted-baseline line (#75) ----

fn dir() -> Entry {
    Entry::Dir {
        mode: 0o755,
        uid: 1000,
        gid: 1000,
    }
}

/// The paths of an accept of `now` over `before`.
fn accepted_paths(before: Fingerprint, now: Fingerprint) -> Vec<String> {
    match decide(RootInputs {
        now: Ok(now),
        baseline: baseline(before),
        request: Ok(Some(req(NONCE))),
        ..clean()
    }) {
        RootDecision::Accept { paths, .. } => paths,
        other => panic!("not accepted: {other:?}"),
    }
}

fn tree(entries: Vec<(String, Entry)>) -> Fingerprint {
    Fingerprint(entries.into_iter().collect())
}

/// `n` files under `template/.claude/plugins`, the folder itself, and a `settings.json`.
fn plugins(n: usize, sha: &str) -> Vec<(String, Entry)> {
    let mut v = vec![
        ("template/.claude/settings.json".to_string(), file(sha)),
        ("template/.claude/plugins".to_string(), dir()),
    ];
    for i in 0..n {
        v.push((
            format!("template/.claude/plugins/cache/p{i:03}"),
            file("aa"),
        ));
    }
    v
}

#[test]
fn accepted_added_folder_is_one_entry() {
    let before = tree(vec![("template/.claude/settings.json".into(), file("aa"))]);
    let got = accepted_paths(before, tree(plugins(411, "aa")));
    assert_eq!(got, vec!["~/.claude/plugins (added, 411 paths)"]);
}

#[test]
fn accepted_removed_folder_is_one_entry() {
    let now = tree(vec![("template/.claude/settings.json".into(), file("aa"))]);
    let got = accepted_paths(tree(plugins(3, "aa")), now);
    assert_eq!(got, vec!["~/.claude/plugins (removed, 3 paths)"]);
}

#[test]
fn accepted_one_path_is_singular_and_empty_folder_is_plain() {
    let before = tree(vec![("template/.claude/settings.json".into(), file("aa"))]);
    let got = accepted_paths(before.clone(), tree(plugins(1, "aa")));
    assert_eq!(got, vec!["~/.claude/plugins (added, 1 path)"]);
    let got = accepted_paths(before, tree(plugins(0, "aa")));
    assert_eq!(got, vec!["~/.claude/plugins (added)"]);
}

#[test]
fn accepted_changed_file_is_named_beside_a_folded_folder() {
    let before = tree(vec![("template/.claude/settings.json".into(), file("aa"))]);
    let got = accepted_paths(before, tree(plugins(5, "bb")));
    assert_eq!(
        got,
        vec![
            "~/.claude/settings.json (changed)",
            "~/.claude/plugins (added, 5 paths)"
        ]
    );
}

#[test]
fn accepted_folder_with_a_changed_path_is_not_folded() {
    let mut before = plugins(2, "aa");
    before.retain(|(k, _)| k != "template/.claude/plugins/cache/p001");
    let mut now = plugins(2, "aa");
    for (k, e) in &mut now {
        if k == "template/.claude/plugins/cache/p000" {
            *e = file("zz");
        }
    }
    // Both exist before; one is changed, one added: nothing under `plugins` is folded.
    let got = accepted_paths(tree(before), tree(now));
    assert_eq!(
        got,
        vec![
            "~/.claude/plugins/cache/p000 (changed)",
            "~/.claude/plugins/cache/p001 (added)"
        ]
    );
}

#[test]
fn accepted_folder_in_a_folder_folds_the_outermost() {
    let mut now = vec![
        ("template/.claude/settings.json".to_string(), file("aa")),
        ("template/.claude/plugins".to_string(), dir()),
        ("template/.claude/plugins/cache".to_string(), dir()),
        ("template/.claude/plugins/cache/x".to_string(), dir()),
        ("template/.claude/plugins/cache/x/f".to_string(), file("aa")),
        ("template/.claude/plugins/g".to_string(), file("aa")),
    ];
    let before = tree(vec![("template/.claude/settings.json".into(), file("aa"))]);
    let got = accepted_paths(before, tree(now.clone()));
    assert_eq!(got, vec!["~/.claude/plugins (added, 4 paths)"]);
    // A folder added under a folder that already existed is the folded one.
    let before = tree(vec![
        ("template/.claude/settings.json".into(), file("aa")),
        ("template/.claude/plugins".into(), dir()),
    ]);
    now.retain(|(k, _)| k != "template/.claude/plugins/g");
    let got = accepted_paths(before, tree(now));
    assert_eq!(got, vec!["~/.claude/plugins/cache (added, 2 paths)"]);
}

#[test]
fn accepted_folded_names_are_escaped() {
    let before = tree(vec![]);
    let now = tree(vec![
        ("template/a\nb".into(), dir()),
        ("template/a\nb/f".into(), file("aa")),
    ]);
    let got = accepted_paths(before.clone(), now.clone());
    assert_eq!(got, vec!["~/a\nb (added, 1 path)"]);
    // The line escapes it, as it escapes every name.
    let line = render(&decide(RootInputs {
        now: Ok(now),
        baseline: baseline(before),
        request: Ok(Some(req(NONCE))),
        ..clean()
    }));
    assert_eq!(
        line,
        format!("factoryctl: accepted {NONCE} ~/a\\x0ab (added, 1 path)\n")
    );
}

#[test]
fn accepted_more_than_twenty_entries_end_in_and_n_more() {
    let before = tree(vec![]);
    let now = tree(
        (0..25)
            .map(|n| (format!("template/f{n:02}"), file("aa")))
            .collect(),
    );
    let got = accepted_paths(before, now);
    assert_eq!(got.len(), 21);
    assert_eq!(got[19], "~/f19 (added)");
    assert_eq!(got[20], "and 5 more entries");
}

#[test]
fn accepted_changed_files_come_before_folders_and_added_files() {
    let mut before = vec![];
    let mut now = vec![("template/dir".to_string(), dir())];
    for n in 0..30 {
        now.push((format!("template/dir/f{n:02}"), file("aa")));
        now.push((format!("template/a{n:02}"), file("aa")));
    }
    for n in 0..3 {
        before.push((format!("template/c{n}"), file("aa")));
        now.push((format!("template/c{n}"), file("bb")));
    }
    before.push(("template/gone".to_string(), file("aa")));
    let got = accepted_paths(tree(before), tree(now));
    assert_eq!(
        got[..6],
        [
            "~/c0 (changed)",
            "~/c1 (changed)",
            "~/c2 (changed)",
            "~/gone (removed)",
            "~/dir (added, 30 paths)",
            "~/a00 (added)"
        ]
    );
    assert_eq!(got.len(), 21);
    // 4 + 1 + 30 added files = 35 entries, 20 named.
    assert_eq!(got[20], "and 15 more entries");
}

#[test]
fn accepted_line_of_long_names_never_ends_inside_a_path() {
    let before = tree(vec![]);
    let now = tree(
        (0..20)
            .map(|n| (format!("template/{}{n:02}", "é".repeat(140)), file("aa")))
            .collect(),
    );
    let d = decide(RootInputs {
        now: Ok(now),
        baseline: baseline(before),
        request: Ok(Some(req(NONCE))),
        ..clean()
    });
    let line = render(&d);
    one_line(&line);
    assert!(!line.contains('…'), "{line:?}");
    let body = line
        .strip_prefix(&format!("factoryctl: accepted {NONCE} "))
        .unwrap();
    let tail = body.rsplit_once(", ").unwrap().1;
    assert!(
        tail.starts_with("and ") && tail.ends_with(" more entries\n"),
        "{tail:?}"
    );
    for entry in body
        .trim_end()
        .split(", ")
        .filter(|e| !e.starts_with("and "))
    {
        assert!(entry.ends_with(" (added)"), "{entry:?}");
    }
}

#[test]
fn accepted_summary_is_one_function() {
    let s = factoryctl::service::root_step::summarise_changes(
        &[
            "a (changed)".into(),
            "d (added)".into(),
            "d/x (added)".into(),
        ],
        &[],
    );
    assert_eq!(s.entries, vec!["a (changed)", "d (added, 1 path)"]);
    assert_eq!(s.more, 0);
}

// ---- the accepted line: an entry too long to show (#75, round 1) ----

fn changed_over(keys: &[(&str, &str)], long: &str) -> Vec<String> {
    // `long` is changed (sha aa -> bb); each (key, "aa"/"bb") is a changed file as given.
    let mut before = vec![(format!("template/{long}"), file("aa"))];
    let mut now = vec![(format!("template/{long}"), file("bb"))];
    for (k, _) in keys {
        before.push((format!("template/{k}"), file("aa")));
        now.push((format!("template/{k}"), file("bb")));
    }
    accepted_paths(tree(before), tree(now))
}

#[test]
fn accepted_one_oversized_entry_is_never_no_change() {
    let long = format!("a{}", "x".repeat(5000));
    let got = changed_over(&[], &long);
    assert_eq!(got, vec!["1 entry too long to show"]);
    assert!(!got.contains(&"no change".to_string()));
}

#[test]
fn accepted_oversized_entry_does_not_hide_later_ones() {
    let long = format!("a{}", "x".repeat(5000));
    let got = changed_over(&[("z-short", "")], &long);
    assert_eq!(got, vec!["~/z-short (changed)", "1 entry too long to show"]);
}

#[test]
fn accepted_control_characters_expanding_past_the_budget_count() {
    let long = format!("a{}", "\u{1}".repeat(1100));
    let got = changed_over(&[("z", "")], &long);
    assert_eq!(got, vec!["~/z (changed)", "1 entry too long to show"]);
}

#[test]
fn accepted_prefix_names_and_type_changes() {
    // `a` against `ab`: a folder `a` added does not take the file `ab`.
    let got = accepted_paths(
        tree(vec![]),
        tree(vec![
            ("template/a".into(), dir()),
            ("template/a/f".into(), file("aa")),
            ("template/ab".into(), file("aa")),
        ]),
    );
    assert_eq!(got, vec!["~/a (added, 1 path)", "~/ab (added)"]);
    // A file turned into a folder: changed, never folded.
    let got = accepted_paths(
        tree(vec![("template/a".into(), file("aa"))]),
        tree(vec![
            ("template/a".into(), dir()),
            ("template/a/f".into(), file("aa")),
        ]),
    );
    assert_eq!(got, vec!["~/a (changed)", "~/a/f (added)"]);
    // A folder removed with a file added at its path: changed, its files removed.
    let got = accepted_paths(
        tree(vec![
            ("template/a".into(), dir()),
            ("template/a/f".into(), file("aa")),
        ]),
        tree(vec![("template/a".into(), file("aa"))]),
    );
    assert_eq!(got, vec!["~/a (changed)", "~/a/f (removed)"]);
}

// ---- the system journal is the record of the root step's decisions (0.3.0, #94) ----

/// How the fake journal fails, when it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The datagram is not sent (no socket, a full one, an entry too large).
    Send,
    /// `journalctl --sync` fails (missing, failing, past the limit).
    Sync,
    /// The read back fails.
    Find,
    /// Sent and saved, but no entry with its id is found.
    NeverFound,
    /// An entry with its id, but another message.
    OtherMessage,
    /// An entry with its id and message, but another user's.
    OtherUser,
    /// An entry with its id and message, root's, under another identifier.
    OtherIdentifier,
}

const FAULTS: [Fault; 7] = [
    Fault::Send,
    Fault::Sync,
    Fault::Find,
    Fault::NeverFound,
    Fault::OtherMessage,
    Fault::OtherUser,
    Fault::OtherIdentifier,
];

/// A journal that keeps what it is sent and gives it back as journald would, unless `fault`.
#[derive(Default)]
struct FakeJournal {
    sent: std::cell::RefCell<Vec<Vec<u8>>>,
    fault: std::cell::Cell<Option<Fault>>,
    /// How many reads find nothing before the entry is there (#115: journald just started).
    late: std::cell::Cell<usize>,
    /// The reads made, and the pauses between them.
    reads: std::cell::Cell<usize>,
    pauses: std::cell::Cell<usize>,
}

impl FakeJournal {
    /// The fields of the last datagram sent.
    fn last(&self) -> Vec<(String, String)> {
        fields(self.sent.borrow().last().expect("nothing was sent"))
    }
    fn last_text(&self) -> String {
        String::from_utf8(self.sent.borrow().last().unwrap().clone()).unwrap()
    }
}

impl Journal for FakeJournal {
    fn send(&self, datagram: &[u8]) -> Result<(), String> {
        if self.fault.get() == Some(Fault::Send) {
            return Err("no journal socket at /run/systemd/journal.factoryctl/socket".into());
        }
        self.sent.borrow_mut().push(datagram.to_vec());
        Ok(())
    }
    fn sync(&self, _: std::time::Instant) -> Result<(), String> {
        match self.fault.get() {
            Some(Fault::Sync) => Err("journalctl --sync: exit 1".into()),
            _ => Ok(()),
        }
    }
    fn pause(&self, _: std::time::Duration) {
        self.pauses.set(self.pauses.get() + 1);
    }
    fn find(&self, id: &str, _: std::time::Instant) -> Result<Vec<Found>, String> {
        self.reads.set(self.reads.get() + 1);
        if self.reads.get() <= self.late.get() {
            return Ok(vec![]);
        }
        let f = self.last();
        let get = |k: &str| {
            f.iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_bytes().to_vec())
        };
        if get("FACTORYCTL_ENTRY") != Some(id.as_bytes().to_vec()) {
            return Ok(vec![]);
        }
        let mut found = Found {
            entry: get("FACTORYCTL_ENTRY"),
            message: get("MESSAGE"),
            identifier: get("SYSLOG_IDENTIFIER"),
            uid: Some("0".to_string()),
        };
        match self.fault.get() {
            Some(Fault::Find) => return Err("journalctl: exit 1".into()),
            Some(Fault::NeverFound) => return Ok(vec![]),
            Some(Fault::OtherMessage) => found.message = Some(b"something else".to_vec()),
            Some(Fault::OtherUser) => found.uid = Some("1000".to_string()),
            Some(Fault::OtherIdentifier) => found.identifier = Some(b"factoryctl".to_vec()),
            _ => {}
        }
        Ok(vec![found])
    }
}

/// A datagram's `KEY=value` lines, in order. Every line must have a key and end with `\n`.
fn fields(datagram: &[u8]) -> Vec<(String, String)> {
    let text = std::str::from_utf8(datagram).unwrap();
    let body = text
        .strip_suffix('\n')
        .expect("a datagram ends with a newline");
    body.split('\n')
        .map(|line| {
            let (k, v) = line.split_once('=').unwrap_or_else(|| panic!("{line:?}"));
            (k.to_string(), v.to_string())
        })
        .collect()
}

fn field<'a>(f: &'a [(String, String)], key: &str) -> Option<&'a str> {
    f.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

const ID: &str = "00112233445566778899aabbccddeeff";

fn entry(build: &str, request: Seen, decided: Decided) -> JournalEntry {
    JournalEntry {
        build: Some(build.to_string()),
        request,
        decided,
    }
}

/// One entry for each decision: the build, the request (and its area), the decision, the
/// accepted entries with their count, the reason; under factoryctl's identifier and the id given.
#[test]
fn journal_entry_rows() {
    let session = Seen::Session {
        area: "07".to_string(),
    };
    let names = vec![
        "~/.gitconfig (changed)".to_string(),
        "~/.claude/plugins (added, 412 paths)".to_string(),
        "1 entry too long to show".to_string(),
        "and 3 more entries".to_string(),
    ];
    // The entry; the request, area, decision and count fields; the message.
    type Row<'a> = (
        JournalEntry,
        &'a str,
        Option<&'a str>,
        &'a str,
        Option<&'a str>,
        &'a str,
    );
    let rows: Vec<Row> = vec![
        (
            entry("m39", session.clone(), Decided::Ready),
            "session",
            Some("07"),
            "ready",
            None,
            "m39: session request for area 07: ready",
        ),
        (
            entry("m39", Seen::Update, Decided::Accepted { names }),
            "update",
            None,
            "accepted",
            // Two named, one too long, three more.
            Some("6"),
            "m39: update request: accepted 6 changes: ~/.gitconfig (changed), ~/.claude/plugins \
             (added, 412 paths), 1 entry too long to show, and 3 more entries",
        ),
        (
            entry(
                "m39",
                Seen::Doctor,
                Decided::Accepted {
                    names: vec!["first baseline".to_string()],
                },
            ),
            "doctor",
            None,
            "accepted",
            Some("0"),
            "m39: doctor request: accepted 0 changes: first baseline",
        ),
        (
            entry(
                "m39",
                Seen::Unknown("no request line within 1 s".into()),
                Decided::Refused {
                    reason: "no baseline: run `factoryctl accept config m39`".into(),
                },
            ),
            "unknown",
            None,
            "refused",
            None,
            "m39: unknown request (no request line within 1 s): refused: no baseline: run \
             `factoryctl accept config m39`",
        ),
    ];
    for (e, request, area, decision, changes, message) in rows {
        let f = fields(&e.datagram(ID));
        assert_eq!(field(&f, "MESSAGE"), Some(message), "{f:?}");
        assert_eq!(e.message(), message);
        assert_eq!(field(&f, "SYSLOG_IDENTIFIER"), Some("factoryctl-root"));
        assert_eq!(field(&f, "FACTORYCTL_ENTRY"), Some(ID));
        assert_eq!(field(&f, "FACTORYCTL_BUILD"), Some("m39"));
        assert_eq!(field(&f, "FACTORYCTL_REQUEST"), Some(request));
        assert_eq!(field(&f, "FACTORYCTL_AREA"), area);
        assert_eq!(field(&f, "FACTORYCTL_DECISION"), Some(decision));
        assert_eq!(field(&f, "FACTORYCTL_CHANGES"), changes);
        let priority = if decision == "refused" { "4" } else { "6" };
        assert_eq!(field(&f, "PRIORITY"), Some(priority));
        // Each key once.
        let keys: std::collections::BTreeSet<&String> = f.iter().map(|(k, _)| k).collect();
        assert_eq!(keys.len(), f.len(), "{f:?}");
    }
    // A build not read is named so.
    let e = JournalEntry {
        build: None,
        request: Seen::Unknown("x".into()),
        decided: Decided::Refused {
            reason: "FACTORYCTL_BUILD is not set".into(),
        },
    };
    let f = fields(&e.datagram(ID));
    assert_eq!(field(&f, "FACTORYCTL_BUILD"), None);
    assert!(
        e.message().starts_with("(build not read): "),
        "{}",
        e.message()
    );
}

/// A line break, or any control character, in a name, the build, an area or a reason is escaped:
/// it never ends a field or adds one.
#[test]
fn journal_entry_line_breaks_add_no_field() {
    let forged = [
        "x\nSYSLOG_IDENTIFIER=forged",
        "x\r\nFACTORYCTL_DECISION=ready",
        "x\u{2028}PRIORITY=0",
        "x\0MESSAGE=forged",
        "x\x1b[2J",
    ];
    for f in forged {
        let rows = [
            entry(f, Seen::Update, Decided::Ready),
            entry(
                "m39",
                Seen::Session {
                    area: f.to_string(),
                },
                Decided::Ready,
            ),
            entry(
                "m39",
                Seen::Unknown(f.to_string()),
                Decided::Accepted {
                    names: vec![f.to_string(), format!("~/{f} (changed)")],
                },
            ),
            entry(
                "m39",
                Seen::Doctor,
                Decided::Refused {
                    reason: f.to_string(),
                },
            ),
        ];
        for e in rows {
            let datagram = e.datagram(ID);
            let got = fields(&datagram);
            let keys: Vec<&str> = got.iter().map(|(k, _)| k.as_str()).collect();
            for k in &keys {
                assert!(
                    [
                        "MESSAGE",
                        "PRIORITY",
                        "SYSLOG_IDENTIFIER",
                        "FACTORYCTL_ENTRY",
                        "FACTORYCTL_BUILD",
                        "FACTORYCTL_REQUEST",
                        "FACTORYCTL_AREA",
                        "FACTORYCTL_DECISION",
                        "FACTORYCTL_CHANGES",
                    ]
                    .contains(k),
                    "{f:?}: {k:?} in {got:?}"
                );
            }
            let unique: std::collections::BTreeSet<&&str> = keys.iter().collect();
            assert_eq!(unique.len(), keys.len(), "{f:?}: {got:?}");
            assert_eq!(field(&got, "SYSLOG_IDENTIFIER"), Some("factoryctl-root"));
            for (_, v) in &got {
                assert!(
                    !v.chars().any(|c| c.is_control() || c == '\u{2028}'),
                    "{f:?}: {v:?}"
                );
            }
        }
    }
}

/// An entry stays bounded whatever its reason or names: its message at most 3800 bytes, cut
/// with `…`, and the datagram far under the limit.
#[test]
fn journal_entry_is_bounded() {
    let long = "a".repeat(100_000);
    for e in [
        entry(
            "m39",
            Seen::Update,
            Decided::Refused {
                reason: long.clone(),
            },
        ),
        entry(
            "m39",
            Seen::Update,
            Decided::Accepted {
                names: vec![long.clone(); 30],
            },
        ),
        entry("m39", Seen::Session { area: long.clone() }, Decided::Ready),
    ] {
        let m = e.message();
        assert!(m.len() <= MAX_MESSAGE, "{}", m.len());
        assert!(m.ends_with('…'), "{m}");
        assert!(e.datagram(ID).len() <= MAX_DATAGRAM / 2);
    }
}

/// `record`: sent, saved and found with the same message and identifier, written by root.
/// Anything else is not written, with why; the id is new for each entry.
#[test]
fn record_rows() {
    let e = entry("m39", Seen::Update, Decided::Ready);
    let j = FakeJournal::default();
    assert_eq!(record(&j, &e), Ok(()));
    record(&j, &e).unwrap();
    let ids: Vec<String> = j
        .sent
        .borrow()
        .iter()
        .map(|d| field(&fields(d), "FACTORYCTL_ENTRY").unwrap().to_string())
        .collect();
    assert_ne!(ids[0], ids[1]);
    assert!(ids.iter().all(|i| i.len() == 32), "{ids:?}");
    for (fault, why) in [
        (Fault::Send, "no journal socket"),
        (Fault::Sync, "journalctl --sync"),
        (Fault::Find, "journalctl"),
        (Fault::NeverFound, "no entry with its id"),
        (Fault::OtherMessage, "not with its message"),
        (Fault::OtherUser, "user id 1000"),
        (Fault::OtherIdentifier, "not under factoryctl-root"),
    ] {
        let j = FakeJournal::default();
        j.fault.set(Some(fault));
        let got = record(&j, &e).unwrap_err();
        assert!(got.contains(why), "{fault:?}: {got}");
    }
    // #115: an entry that turns up on the third read is written, after two pauses; one never
    // found is read again until the reads run out, then not written; one found with another
    // message is refused at once, not read again.
    let j = FakeJournal::default();
    j.late.set(2);
    assert_eq!(record(&j, &e), Ok(()));
    assert_eq!((j.reads.get(), j.pauses.get()), (3, 2));
    let j = FakeJournal::default();
    j.fault.set(Some(Fault::NeverFound));
    let got = record(&j, &e).unwrap_err();
    assert!(got.contains("no entry with its id"), "{got}");
    assert!(got.contains("read 40 times"), "{got}");
    assert_eq!((j.reads.get(), j.pauses.get()), (40, 39));
    let j = FakeJournal::default();
    j.fault.set(Some(Fault::OtherMessage));
    assert!(record(&j, &e).is_err());
    assert_eq!(j.reads.get(), 1);
    // Past the limit before the read back: not written, whatever is there.
    let j = FakeJournal::default();
    let got = record_by(&j, &e, std::time::Instant::now()).unwrap_err();
    assert!(got.contains("5 s"), "{got}");
}

/// The tool config with `stop_on_write_failure` set to `stop`.
fn stop_on_write_failure(w: &World, stop: bool) {
    let text = common::TOOL_TOML.replace(
        "stop_on_write_failure = false",
        &format!("stop_on_write_failure = {stop}"),
    );
    fs::write(w.tool_config(), text).unwrap();
}

/// The root step journals each decision, with the request it saw: ready, accepted (first
/// baseline) and refused, and its line is unchanged when the entry is written.
#[test]
fn root_step_journals_each_decision() {
    let w = World::new();
    w.request(NONCE);
    *w.seen.borrow_mut() = Seen::Update;
    let got = w.run();
    assert_eq!(
        got.0,
        format!("factoryctl: accepted {NONCE} first baseline\n")
    );
    let f = w.journal.last();
    assert_eq!(field(&f, "FACTORYCTL_DECISION"), Some("accepted"));
    assert_eq!(field(&f, "FACTORYCTL_REQUEST"), Some("update"));
    assert_eq!(field(&f, "FACTORYCTL_BUILD"), Some("m39"));
    assert_eq!(
        field(&f, "MESSAGE"),
        Some("m39: update request: accepted 0 changes: first baseline")
    );
    w.unrequest();
    *w.seen.borrow_mut() = Seen::Session {
        area: "07".to_string(),
    };
    assert_eq!(
        w.run(),
        ("factoryctl: ready\n".to_string(), ExitCode::SUCCESS)
    );
    let f = w.journal.last();
    assert_eq!(field(&f, "FACTORYCTL_DECISION"), Some("ready"));
    assert_eq!(field(&f, "FACTORYCTL_AREA"), Some("07"));
    let got = w.run_as(0, Some("m39"), true);
    assert_refused(&got, "ANTHROPIC_API_KEY");
    let f = w.journal.last();
    assert_eq!(field(&f, "FACTORYCTL_DECISION"), Some("refused"));
    assert!(field(&f, "MESSAGE").unwrap().contains("ANTHROPIC_API_KEY"));
    // A refusal before the build is read: journaled all the same.
    let got = w.run_as(0, None, false);
    assert!(got.0.starts_with("factoryctl: refused "), "{got:?}");
    let f = w.journal.last();
    assert_eq!(field(&f, "FACTORYCTL_BUILD"), None);
    assert_eq!(w.journal.sent.borrow().len(), 4);
}

/// The accepted entry names what the accepted line names (Task 5's summary, ruling F21): at most
/// 20 entries, then `and N more entries`, and counts them all.
#[test]
fn accepted_entry_names_the_accepted_line() {
    let w = World::new().accepted();
    let rules = w.template().join(".claude/rules");
    for i in 0..25 {
        fs::write(rules.join(format!("r{i:02}.md")), "x").unwrap();
    }
    w.request(OTHER);
    let got = w.run();
    let paths = got
        .0
        .strip_prefix(&format!("factoryctl: accepted {OTHER} "))
        .unwrap()
        .trim_end();
    assert!(paths.ends_with("and 5 more entries"), "{paths}");
    let f = w.journal.last();
    assert_eq!(field(&f, "FACTORYCTL_CHANGES"), Some("25"));
    assert_eq!(
        field(&f, "MESSAGE").unwrap(),
        format!("m39: session request for area 07: accepted 25 changes: {paths}")
    );
}

/// No file's content in an entry: a changed file's new text, a build config that cannot be parsed
/// (its parser quotes the line), a tool config holding a secret.
#[test]
fn no_file_content_in_an_entry() {
    let w = World::new().accepted();
    // A changed file's new text (a secret would be refused as a secret: see the template rows).
    fs::write(
        w.template().join(".gitconfig"),
        "[user]\n\tname = CONTENT-OF-THE-FILE\n",
    )
    .unwrap();
    w.request(OTHER);
    let got = w.run();
    assert!(got.0.starts_with("factoryctl: accepted "), "{got:?}");
    let text = w.journal.last_text();
    assert!(text.contains("~/.gitconfig (changed)"), "{text}");
    assert!(!text.contains("CONTENT-OF-THE-FILE"), "{text}");
    w.unrequest();

    let etc = w.tmp.path().join("etc");
    let good = fs::read_to_string(etc.join("m39.toml")).unwrap();
    fs::write(
        etc.join("m39.toml"),
        format!("{good}\nnot toml = = \"{}\"\n", common::SECRET),
    )
    .unwrap();
    let got = w.run();
    assert!(got.0.starts_with("factoryctl: refused "), "{got:?}");
    let text = w.journal.last_text();
    assert!(!text.contains(common::SECRET), "{text}");
    assert!(text.contains("m39.toml"), "{text}");
    // Final review I1: a value of the wrong type, and a path the checks refuse, are named by
    // their line or their key, in the reply (which the driver writes to driver.log and the
    // session_refused event) and in the journal's entry alike.
    for (row, spoilt, says) in [
        (
            "a value of the wrong type",
            good.replacen(
                "max_sessions = 8",
                &format!("max_sessions = \"{}\"", common::SECRET),
                1,
            ),
            "a value of the wrong type",
        ),
        (
            "a path the checks refuse",
            good.replacen(
                "[paths]\nstate = \"",
                &format!("[paths]\nstate = \"{}/", common::SECRET),
                1,
            ),
            "paths.state",
        ),
    ] {
        assert_ne!(spoilt, good, "{row}");
        fs::write(etc.join("m39.toml"), &spoilt).unwrap();
        let got = w.run();
        assert!(
            got.0.starts_with("factoryctl: refused ")
                && got.0.contains("m39.toml")
                && got.0.contains(says)
                && !got.0.contains(common::SECRET),
            "{row}: {got:?}"
        );
        let text = w.journal.last_text();
        assert!(
            !text.contains(common::SECRET) && text.contains(says),
            "{row}: {text}"
        );
    }
    fs::write(etc.join("m39.toml"), good).unwrap();

    fs::write(w.tool_config(), common::tool_toml_with_secret()).unwrap();
    let got = w.run();
    assert!(
        got.0.starts_with("factoryctl: refused tool_config: "),
        "{got:?}"
    );
    assert!(!w.journal.last_text().contains(common::SECRET));
}

/// The two lines of a reply after an entry that was not written.
fn two_lines(got: &(String, ExitCode)) -> (String, String) {
    let lines: Vec<&str> = got.0.split_inclusive('\n').collect();
    assert_eq!(lines.len(), 2, "{got:?}");
    one_line(lines[0]);
    one_line(lines[1]);
    (lines[0].to_string(), lines[1].to_string())
}

/// An entry not written, for each way it can fail: with `false` the session starts, after the
/// `unjournaled` line; with `true` it is refused as `journal`. Either way the line says why.
#[test]
fn journal_failures_with_each_value() {
    for fault in FAULTS {
        for stop in [false, true] {
            let w = World::new().accepted();
            stop_on_write_failure(&w, stop);
            w.journal.fault.set(Some(fault));
            let got = w.run();
            let (note, first) = two_lines(&got);
            assert!(
                note.starts_with("factoryctl: unjournaled ") && note.len() > 30,
                "{fault:?} {stop}: {note:?}"
            );
            if stop {
                assert!(
                    first.starts_with("factoryctl: refused journal: "),
                    "{fault:?}: {first:?}"
                );
                assert!(first.contains("stop_on_write_failure"), "{first:?}");
                assert_eq!(got.1, ExitCode::from(3));
            } else {
                assert_eq!(first, "factoryctl: ready\n", "{fault:?}");
                assert_eq!(got.1, ExitCode::SUCCESS);
            }
        }
    }
}

/// A refusal stays the same refusal when its entry is not written, with either value.
#[test]
fn a_refusal_stays_a_refusal() {
    for stop in [false, true] {
        let w = World::new().accepted();
        stop_on_write_failure(&w, stop);
        w.journal.fault.set(Some(Fault::NeverFound));
        let got = w.run_as(0, Some("m39"), true);
        let (note, first) = two_lines(&got);
        assert!(note.starts_with("factoryctl: unjournaled "), "{note:?}");
        assert!(
            first.starts_with("factoryctl: refused ANTHROPIC_API_KEY"),
            "{stop}: {first:?}"
        );
        assert_eq!(got.1, ExitCode::from(3));
    }
}

/// An accept whose entry is not written with `true`: refused, and the refusal says the baseline
/// is recorded (the accept request is spent), so `accept config` again says `no change`.
#[test]
fn accept_not_journaled_with_true() {
    let w = World::new();
    stop_on_write_failure(&w, true);
    w.request(NONCE);
    w.journal.fault.set(Some(Fault::OtherUser));
    let got = w.run();
    let (_, first) = two_lines(&got);
    assert!(
        first.starts_with("factoryctl: refused journal: "),
        "{first:?}"
    );
    assert!(first.contains("baseline was recorded"), "{first:?}");
    // The driver tells this apart from a request not used (ruling R28): the nonce is named.
    let reason = first
        .strip_prefix("factoryctl: refused ")
        .unwrap()
        .trim_end();
    assert_eq!(
        factoryctl::session::accept_used_unjournaled(reason),
        Some(NONCE)
    );
    let b = read_baseline(&w.baseline_dir(), nix::unistd::geteuid().as_raw())
        .unwrap()
        .unwrap();
    assert_eq!(b.nonce, NONCE);
}

// ---- the journal itself: the socket and journalctl, never this machine's ----

/// A stand-in journalctl in `dir`: it notes its arguments in `dir/argv`; `--sync` runs `sync`;
/// anything else runs `read`.
fn stand_in(dir: &std::path::Path, sync: &str, read: &str) -> PathBuf {
    let path = dir.join("journalctl");
    let d = dir.display();
    fs::write(
        &path,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> {d}/argv; done\n\
             for a in \"$@\"; do if [ \"$a\" = --sync ]; then {sync}; fi; done\n{read}\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn system(dir: &std::path::Path, journalctl: PathBuf) -> SystemJournal {
    SystemJournal {
        socket: dir.join("socket"),
        journalctl,
        namespace: "factoryctl".to_string(),
        max_datagram: MAX_DATAGRAM,
    }
}

/// Sending: no socket, a full one (nothing reads it: the send fails at once, never waits), an
/// entry too large.
#[test]
fn system_journal_send_rows() {
    let t = tempfile::tempdir().unwrap();
    let j = system(t.path(), t.path().join("journalctl"));
    let e = j.send(b"MESSAGE=x\n").unwrap_err();
    assert!(e.contains("no journal socket"), "{e}");

    let _listener = std::os::unix::net::UnixDatagram::bind(t.path().join("socket")).unwrap();
    let started = std::time::Instant::now();
    let mut full = None;
    for _ in 0..100_000 {
        if let Err(e) = j.send(&[b'x'; 4096]) {
            full = Some(e);
            break;
        }
    }
    let full = full.expect("the socket never filled");
    assert!(full.contains("is full"), "{full}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));

    let small = SystemJournal {
        max_datagram: 64,
        ..system(t.path(), t.path().join("journalctl"))
    };
    let e = small.send(&[b'x'; 65]).unwrap_err();
    assert!(e.contains("65 bytes") && e.contains("64"), "{e}");
}

/// journalctl: missing, failing, past the limit; each a failure, within the limit.
#[test]
fn system_journal_journalctl_rows() {
    let t = tempfile::tempdir().unwrap();
    let soon = || std::time::Instant::now() + std::time::Duration::from_secs(5);
    let missing = system(t.path(), t.path().join("nothing-here"));
    let e = missing.sync(soon()).unwrap_err();
    assert!(e.contains("journalctl"), "{e}");
    assert!(missing.find(ID, soon()).is_err());

    let failing = system(
        t.path(),
        stand_in(t.path(), "echo bad >&2; exit 1", "exit 1"),
    );
    let e = failing.sync(soon()).unwrap_err();
    assert!(e.contains("exit 1") && e.contains("bad"), "{e}");
    let e = failing.find(ID, soon()).unwrap_err();
    assert!(e.contains("exit 1"), "{e}");

    let slow = system(t.path(), stand_in(t.path(), "sleep 30", "sleep 30"));
    let started = std::time::Instant::now();
    let until = started + std::time::Duration::from_millis(400);
    let e = slow.sync(until).unwrap_err();
    assert!(e.contains("limit"), "{e}");
    let e = slow.find(ID, until).unwrap_err();
    assert!(e.contains("limit"), "{e}");
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    // Already past: not run at all.
    fs::remove_file(t.path().join("argv")).ok();
    let e = slow.sync(std::time::Instant::now()).unwrap_err();
    assert!(e.contains("limit"), "{e}");
    assert!(!t.path().join("argv").exists());
}

/// A whole entry through a socket of the test's and a stand-in journalctl that gives back what
/// a thread received: written. Then the read back's answers that are not ours.
#[test]
fn system_journal_round_trip() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().to_path_buf();
    let listener = std::os::unix::net::UnixDatagram::bind(dir.join("socket")).unwrap();
    let found = dir.join("found.json");
    let journalctl = stand_in(
        &dir,
        &format!(
            "while [ ! -e {f} ]; do sleep 0.05; done; exit 0",
            f = found.display()
        ),
        &format!("cat {}", found.display()),
    );
    let j = system(&dir, journalctl);
    let e = entry("m39", Seen::Update, Decided::Ready);
    // The stand-in journald: what arrived, as journalctl's JSON gives it, `answer` choosing how.
    let journald = |answer: fn(&mut serde_json::Value)| {
        let listener = listener.try_clone().unwrap();
        let found = found.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 65536];
            let n = listener.recv(&mut buf).unwrap();
            let mut v = serde_json::json!({"__CURSOR": "s=1", "_UID": "0"});
            for (k, val) in fields(&buf[..n]) {
                v[k] = serde_json::Value::String(val);
            }
            answer(&mut v);
            fs::write(&found, format!("{v}\n")).unwrap();
        })
    };
    // How the stand-in changes what it gives back, and why the entry is then not written.
    type Answer = fn(&mut serde_json::Value);
    let rows: Vec<(Answer, Option<&str>)> = vec![
        (|_| {}, None),
        // The message as journalctl gives a field it does not print: its bytes.
        (
            |v| {
                let bytes: Vec<serde_json::Value> = v["MESSAGE"]
                    .as_str()
                    .unwrap()
                    .bytes()
                    .map(serde_json::Value::from)
                    .collect();
                v["MESSAGE"] = serde_json::Value::Array(bytes);
            },
            None,
        ),
        (
            |v| v["MESSAGE"] = serde_json::json!("forged"),
            Some("not with its message"),
        ),
        (
            |v| {
                let m = v["MESSAGE"].clone();
                v["MESSAGE"] = serde_json::json!([m, "second"]);
            },
            Some("not with its message"),
        ),
        (
            |v| v["_UID"] = serde_json::json!("1000"),
            Some("user id 1000"),
        ),
        (
            |v| {
                v.as_object_mut().unwrap().remove("_UID");
            },
            Some("no user id"),
        ),
        (
            |v| v["FACTORYCTL_ENTRY"] = serde_json::json!("ffffffffffffffffffffffffffffffff"),
            Some("no entry with its id"),
        ),
    ];
    for (answer, want) in rows {
        fs::remove_file(&found).ok();
        fs::remove_file(dir.join("argv")).ok();
        let thread = journald(answer);
        let got = record(&j, &e);
        thread.join().unwrap();
        match want {
            None => assert_eq!(got, Ok(())),
            Some(why) => {
                let e = got.unwrap_err();
                assert!(e.contains(why), "{e}");
            }
        }
        let argv = fs::read_to_string(dir.join("argv")).unwrap();
        let argv: Vec<&str> = argv.lines().collect();
        assert_eq!(argv[..2], ["--namespace=factoryctl", "--sync"], "{argv:?}");
        assert_eq!(argv[2], "--namespace=factoryctl", "{argv:?}");
        assert!(argv.contains(&"--output=json"), "{argv:?}");
        assert!(
            argv.last().unwrap().starts_with("FACTORYCTL_ENTRY="),
            "{argv:?}"
        );
    }
}

/// The request's kind, from its line as it was peeked at.
#[test]
fn seen_in_rows() {
    for (bytes, want) in [
        (
            &b"session m39 07\n"[..],
            Seen::Session {
                area: "07".to_string(),
            },
        ),
        (
            b"session m39 07 body 12\n{\"rulings\":[",
            Seen::Session {
                area: "07".to_string(),
            },
        ),
        (b"update m39 07\n", Seen::Update),
        (b"doctor m39\n", Seen::Doctor),
    ] {
        assert_eq!(seen_in(bytes), want, "{bytes:?}");
    }
    for bytes in [
        &b"session m39 07"[..],
        b"",
        b"launch m39\n",
        b"session m39 0\x017\n",
        b"update  m39 07\n",
        // The area is required since 0.4.0 (#121).
        b"update m39\n",
    ] {
        assert!(
            matches!(seen_in(bytes), Seen::Unknown(ref why) if !why.is_empty()),
            "{bytes:?}"
        );
    }
}

/// The line is peeked at, never read: the service's own step still reads the whole request. With
/// nothing sent, the wait ends and the request is unknown.
#[test]
fn seen_on_peeks_without_reading() {
    use std::io::Read;
    use std::os::fd::AsFd;
    let (mut driver, service) = std::os::unix::net::UnixStream::pair().unwrap();
    driver.write_all(b"update m39 07\n").unwrap();
    let wait = std::time::Duration::from_millis(500);
    assert_eq!(seen_on(service.as_fd(), wait), Seen::Update);
    let mut got = [0u8; 14];
    (&service).read_exact(&mut got).unwrap();
    assert_eq!(&got, b"update m39 07\n");

    let started = std::time::Instant::now();
    let got = seen_on(service.as_fd(), std::time::Duration::from_millis(200));
    assert!(matches!(got, Seen::Unknown(_)), "{got:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

/// An accept whose entry is not written with `false` (R29, Minor 5): the accepted line stands
/// after the note, the baseline recorded, and the session starts.
#[test]
fn accept_not_journaled_with_false() {
    let w = World::new();
    stop_on_write_failure(&w, false);
    w.request(NONCE);
    w.journal.fault.set(Some(Fault::NeverFound));
    let got = w.run();
    let (note, first) = two_lines(&got);
    assert!(note.starts_with("factoryctl: unjournaled "), "{note:?}");
    assert_eq!(
        first,
        format!("factoryctl: accepted {NONCE} first baseline\n")
    );
    assert_eq!(got.1, ExitCode::SUCCESS);
    let b = read_baseline(&w.baseline_dir(), nix::unistd::geteuid().as_raw())
        .unwrap()
        .unwrap();
    assert_eq!(b.nonce, NONCE);
}

/// Choice 8 (#85): the root step's check of the builds apart, as `gather_and_decide` makes it
/// after the build's own config loads (what the configs show is refused before it, by
/// `load_with_others`): each clash refused with the driver's word and the words
/// `config::check_builds_apart` gives every caller; a build apart accepted.
#[test]
fn builds_apart_refuses_each_clash() {
    use factoryctl::service::root_step::builds_apart;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let users = || {
        let mut u = common::healthy_users();
        common::add_par_users(&mut u);
        u
    };
    let apart = common::par_from(&common::par_text(tmp.path()));
    assert_eq!(builds_apart(&cfg, &[apart], &users()), Ok(()));
    for (name, text, edit, _) in common::clashes(tmp.path()) {
        let par = common::par_from(&text);
        let mut u = users();
        edit(&mut u);
        let want =
            factoryctl::config::check_builds_apart(&cfg, std::slice::from_ref(&par), Some(&u))
                .unwrap_err();
        assert_eq!(
            builds_apart(&cfg, &[par], &u),
            Err(factoryctl::session::worded_refusal("builds_clash", &want)),
            "{name}"
        );
    }
}

/// Choice 3 (#80): the root step tells who holds the server lock by the holder's user id, as the
/// kernel reports it (`/proc/locks`, then the process's status), never by the name written in the
/// file, which any driver user can rewrite. Another user holding it (or one that cannot be told)
/// refuses a `session` request (and one it cannot see), naming the file's holder only for
/// display, with the driver's word for an owner's stop, journaled; so does nobody holding it (a
/// session request comes only from a running `run`, which holds it); an `update` or `doctor`
/// request is not refused for either. Only the build's own driver user holding it lets the session
/// start. The request is looked at once.
#[test]
fn session_refused_while_another_build_holds_the_server_lock() {
    use std::os::unix::fs::MetadataExt;
    let w = World::new().accepted();
    let driver = nix::unistd::geteuid().as_raw();
    let meta = fs::metadata(w.server_lock()).unwrap();
    // Another process holds it, the file saying `m39` (forged): refused.
    fs::write(w.server_lock(), "m39").unwrap();
    *w.holder.borrow_mut() = Some(Ok(Some(driver + 1)));
    w.peeks.set(0);
    let got = w.run();
    assert_refused(&got, "holds the server lock");
    assert!(
        got.0.starts_with("factoryctl: refused builds_clash: ") && got.0.contains("m39"),
        "{got:?}"
    );
    assert_eq!(w.peeks.get(), 1, "the request was not looked at once");
    assert_eq!(
        w.holder_asked.borrow().last(),
        Some(&(meta.dev(), meta.ino())),
        "asked about another file"
    );
    let f = w.journal.last();
    assert_eq!(field(&f, "FACTORYCTL_DECISION"), Some("refused"));
    assert_eq!(field(&f, "FACTORYCTL_REQUEST"), Some("session"));
    *w.seen.borrow_mut() = Seen::Unknown("no request line".into());
    assert_refused(&w.run(), "holds the server lock");
    for seen in [Seen::Update, Seen::Doctor] {
        *w.seen.borrow_mut() = seen.clone();
        assert_eq!(
            w.run(),
            ("factoryctl: ready\n".to_string(), ExitCode::SUCCESS),
            "{seen:?}"
        );
    }
    *w.seen.borrow_mut() = Seen::Session {
        area: "07".to_string(),
    };
    // The holder cannot be told: refused (never let through).
    *w.holder.borrow_mut() = Some(Err("/proc/locks: cannot be read".into()));
    assert_refused(&w.run(), "/proc/locks");
    // m39's own driver user holds it, the file saying `par` (rewritten by another): ready.
    fs::write(w.server_lock(), "par").unwrap();
    *w.holder.borrow_mut() = Some(Ok(Some(driver)));
    assert_eq!(
        w.run(),
        ("factoryctl: ready\n".to_string(), ExitCode::SUCCESS)
    );
    // Nobody holds it: no `run` of m39 is running, so no session starts; update and doctor do.
    *w.holder.borrow_mut() = Some(Ok(None));
    let got = w.run();
    assert_refused(&got, "does not hold the server lock");
    assert!(
        got.0.starts_with("factoryctl: refused builds_clash: "),
        "{got:?}"
    );
    for seen in [Seen::Update, Seen::Doctor] {
        *w.seen.borrow_mut() = seen.clone();
        assert_eq!(
            w.run(),
            ("factoryctl: ready\n".to_string(), ExitCode::SUCCESS),
            "{seen:?}"
        );
    }
}

/// The server lock not as the package makes it (missing, a link, the folder without its sticky
/// bit; another owner is `tests/state.rs`'s): a `session` request is refused with how to make it again, as `run` refuses;
/// an `update` or `doctor` request is not refused for it.
#[test]
fn session_refused_while_the_server_lock_is_unusable() {
    use std::os::unix::fs::PermissionsExt;
    let hint = "systemd-tmpfiles --create factoryctl.conf";
    let w = World::new().accepted();
    let lock = w.server_lock();
    let dir = lock.parent().unwrap().to_path_buf();
    type Case<'a> = (&'a str, Box<dyn Fn() + 'a>, Box<dyn Fn() + 'a>);
    let cases: Vec<Case> = vec![
        (
            "does not exist",
            Box::new(|| fs::remove_file(&lock).unwrap()),
            Box::new(|| {
                common::server_lock_in(dir.parent().unwrap());
            }),
        ),
        (
            "sticky",
            Box::new(|| fs::set_permissions(&dir, fs::Permissions::from_mode(0o770)).unwrap()),
            Box::new(|| fs::set_permissions(&dir, fs::Permissions::from_mode(0o1770)).unwrap()),
        ),
        (
            "link",
            Box::new(|| {
                fs::rename(&lock, dir.join("real")).unwrap();
                std::os::unix::fs::symlink(dir.join("real"), &lock).unwrap();
            }),
            Box::new(|| {
                fs::remove_file(&lock).unwrap();
                fs::rename(dir.join("real"), &lock).unwrap();
            }),
        ),
    ];
    for (why, spoil, mend) in cases {
        spoil();
        *w.seen.borrow_mut() = Seen::Session {
            area: "07".to_string(),
        };
        let got = w.run();
        assert_refused(&got, why);
        assert!(got.0.contains(hint), "{why}: {got:?}");
        for seen in [Seen::Update, Seen::Doctor] {
            *w.seen.borrow_mut() = seen.clone();
            assert_eq!(
                w.run(),
                ("factoryctl: ready\n".to_string(), ExitCode::SUCCESS),
                "{why}: {seen:?}"
            );
        }
        mend();
    }
    // Mended: ready again.
    *w.seen.borrow_mut() = Seen::Session {
        area: "07".to_string(),
    };
    assert_eq!(
        w.run(),
        ("factoryctl: ready\n".to_string(), ExitCode::SUCCESS)
    );
}

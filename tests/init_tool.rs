//! `init tool` (0.3.0, #94): the tool's own config, asked for at a terminal, and the journal
//! namespace `factoryctl`'s settings, the stricter of the tool's and the server's limits. Under a
//! temporary base with a scripted `systemd-analyze`: nothing here reads or writes the real /etc.

mod common;

use common::ScriptedRunner;
use factoryctl::config::tool::{Limits, load_tool_owned};
use factoryctl::init::install::Target;
use factoryctl::init::journal::{
    CAT_CONFIG, JournalLimits, ServerLimits, namespace_settings, parse_size, parse_timespan,
    render, server_limits, stricter,
};
use factoryctl::init::tool::{init_tool, may_run};
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const MIB: u64 = 1024 * 1024;
const DAY: u64 = 86_400;

fn uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

// ---- the server's limits, read from `systemd-analyze cat-config` ----

#[test]
fn sizes_as_systemd_reads_them() {
    assert_eq!(parse_size("64M"), Ok(Some(64 * MIB)));
    assert_eq!(parse_size("1G"), Ok(Some(1024 * MIB)));
    assert_eq!(parse_size("512K"), Ok(Some(512 * 1024)));
    assert_eq!(parse_size("1024"), Ok(Some(1024)));
    assert_eq!(parse_size("1024B"), Ok(Some(1024)));
    assert_eq!(parse_size("1.5G"), Ok(Some(1536 * MIB)));
    assert_eq!(parse_size("2T"), Ok(Some(2 * 1024 * 1024 * MIB)));
    // Empty resets the setting; 0 is read as 0, never as no limit (R18).
    assert_eq!(parse_size(""), Ok(None));
    assert_eq!(parse_size("0"), Ok(Some(0)));
    assert_eq!(parse_size("0K"), Ok(Some(0)));
    for bad in ["10%", "abc", "-1M", "1Q", "M", "1.2.3G", "99999999999E"] {
        assert!(parse_size(bad).is_err(), "{bad}");
    }
}

#[test]
fn time_spans_as_systemd_reads_them() {
    assert_eq!(parse_timespan("3600"), Ok(Some(3600)));
    assert_eq!(parse_timespan("1day"), Ok(Some(DAY)));
    assert_eq!(parse_timespan("2d"), Ok(Some(2 * DAY)));
    assert_eq!(parse_timespan("1d 12h"), Ok(Some(DAY + 12 * 3600)));
    assert_eq!(parse_timespan("1d12h"), Ok(Some(DAY + 12 * 3600)));
    assert_eq!(parse_timespan("1week"), Ok(Some(7 * DAY)));
    assert_eq!(parse_timespan("90min"), Ok(Some(5400)));
    assert_eq!(parse_timespan("1month"), Ok(Some(2_629_800)));
    assert_eq!(parse_timespan("1year"), Ok(Some(31_557_600)));
    assert_eq!(parse_timespan("1y"), Ok(Some(31_557_600)));
    assert_eq!(parse_timespan("1.5h"), Ok(Some(5400)));
    // 0 turns the limit off; so does infinity; empty resets it.
    assert_eq!(parse_timespan("0"), Ok(None));
    assert_eq!(parse_timespan("infinity"), Ok(None));
    assert_eq!(parse_timespan(""), Ok(None));
    for bad in ["5x", "day", "1 fortnight", "-1d", "1d-"] {
        assert!(parse_timespan(bad).is_err(), "{bad}");
    }
}

/// `systemd-analyze cat-config systemd/journald.conf`'s shape: each file after a `# <path>` line,
/// the main file first, then its drop-ins in order; the last assignment wins.
const CAT: &str = "# /etc/systemd/journald.conf
#  This file is part of systemd.
[Journal]
#SystemMaxUse=
SystemMaxUse=4G
MaxRetentionSec=1month
SystemKeepFree=1G

# /etc/systemd/journald.conf.d/10-local.conf
[Journal]
SystemMaxUse=2G
; a comment
MaxRetentionSec=

[Other]
SystemKeepFree=99G
";

#[test]
fn server_limits_follow_the_drop_ins() {
    assert_eq!(
        server_limits(CAT),
        Ok(ServerLimits {
            max_use: Some(2048 * MIB),
            retention_secs: None,
            keep_free: Some(1024 * MIB),
        })
    );
    assert_eq!(server_limits(""), Ok(ServerLimits::default()));
    assert_eq!(
        server_limits("# /etc/systemd/journald.conf\n[Journal]\n#SystemMaxUse=10M\n"),
        Ok(ServerLimits::default())
    );
}

#[test]
fn a_server_value_that_cannot_be_read_is_named() {
    let text = "# /etc/systemd/journald.conf\n[Journal]\nSystemMaxUse=4G\n\n# /etc/systemd/journald.conf.d/x.conf\n[Journal]\nMaxRetentionSec=soon\n";
    let e = server_limits(text).unwrap_err();
    assert!(e.contains("MaxRetentionSec=soon"), "{e}");
    assert!(e.contains("/etc/systemd/journald.conf.d/x.conf"), "{e}");
    let e = server_limits("[Journal]\nSystemKeepFree=10%\n").unwrap_err();
    assert!(e.contains("SystemKeepFree=10%"), "{e}");
}

/// The stock journald.conf (systemd 257's, as Debian 13 ships it; upstream text): every setting
/// commented out, and a comment line that begins `# /etc/ if the original file …`.
const STOCK: &str = include_str!("fixtures/journald.conf");

/// `cat-config`'s shape for the stock file alone, with `extra` appended to it.
fn stock_cat(extra: &str) -> String {
    format!("# /etc/systemd/journald.conf\n{STOCK}{extra}")
}

#[test]
fn the_stock_file_sets_nothing_and_names_itself() {
    assert!(STOCK.contains("\n# /etc/ if the original file is shipped in /usr/)"));
    assert_eq!(server_limits(&stock_cat("")), Ok(ServerLimits::default()));
    // A value that cannot be read is named with the real file, not the comment's text.
    let e = server_limits(&stock_cat("SystemMaxUse=lots\n")).unwrap_err();
    assert!(
        e.contains("SystemMaxUse=lots in /etc/systemd/journald.conf cannot be read"),
        "{e}"
    );
    assert!(!e.contains("original file"), "{e}");
    assert_eq!(
        server_limits(&stock_cat("SystemMaxUse=200M\n"))
            .unwrap()
            .max_use,
        Some(200 * MIB)
    );
}

/// A comment inside `[Journal]` never turns off the reading of what follows it: one that is not
/// a header is skipped; one shaped like a header makes what follows unreadable, an error, never
/// a limit counted as unset.
#[test]
fn a_comment_never_hides_a_limit() {
    let text = "# /etc/systemd/journald.conf\n[Journal]\n# /var is small: keep the journal small\nSystemMaxUse=200M\n";
    assert_eq!(server_limits(text).unwrap().max_use, Some(200 * MIB));
    let text = "# /etc/systemd/journald.conf\n[Journal]\n# /var/log/journal\nSystemMaxUse=200M\n";
    let e = server_limits(text).unwrap_err();
    assert!(
        e.contains("SystemMaxUse=200M") && e.contains("before any section"),
        "{e}"
    );
    // Before any section line, in a drop-in or alone: an error too.
    let e = server_limits("SystemKeepFree=1G\n").unwrap_err();
    assert!(e.contains("before any section"), "{e}");
    // A line continued on the next one: an error, not a value read in part.
    let e = server_limits("[Journal]\nSystemMaxUse=2\\\nG\n").unwrap_err();
    assert!(e.contains("continued"), "{e}");
    // Another section's assignment is not the journal's.
    assert_eq!(
        server_limits("[Journal]\nSystemMaxUse=1G\n[Other]\nSystemMaxUse=9G\n")
            .unwrap()
            .max_use,
        Some(1024 * MIB)
    );
}

/// A server size of `0` is never read as no limit: it is named, with its meaning to verify (R18).
#[test]
fn a_server_size_of_zero_stops_it() {
    for (line, key) in [
        ("SystemMaxUse=0", "SystemMaxUse=0"),
        ("SystemKeepFree=0", "SystemKeepFree=0"),
        ("SystemMaxUse=0K", "SystemMaxUse=0K"),
    ] {
        let e = server_limits(&stock_cat(&format!("{line}\n"))).unwrap_err();
        assert!(e.contains(key), "{e}");
        assert!(e.contains("to verify"), "{e}");
        assert!(e.contains("set a size, or remove the line"), "{e}");
        assert!(e.contains("/etc/systemd/journald.conf"), "{e}");
    }
    // MaxRetentionSec=0 is "off" by journald.conf(5) itself.
    assert_eq!(
        server_limits("[Journal]\nMaxRetentionSec=0\n")
            .unwrap()
            .retention_secs,
        None
    );
}

// ---- the stricter of each pair ----

/// The three limits alone, `SystemMaxFiles` left out (it has rows of its own).
fn three(l: JournalLimits) -> JournalLimits {
    JournalLimits {
        max_files: None,
        ..l
    }
}

fn tool(days: Option<u32>, mb: Option<u32>) -> Limits {
    Limits {
        keep_days: days,
        max_megabytes: mb,
    }
}

fn server(max_use: Option<u64>, retention: Option<u64>, keep_free: Option<u64>) -> ServerLimits {
    ServerLimits {
        max_use,
        retention_secs: retention,
        keep_free,
    }
}

#[test]
fn the_stricter_of_each_pair_counts() {
    // (tool, server) -> the namespace's, for the size and the age alike.
    let cases: &[(Limits, ServerLimits, JournalLimits)] = &[
        // Both set: the smaller.
        (
            tool(Some(365), Some(64)),
            server(Some(4096 * MIB), Some(30 * DAY), None),
            JournalLimits {
                max_use: Some(64 * MIB),
                retention_secs: Some(30 * DAY),
                keep_free: None,
                ..JournalLimits::default()
            },
        ),
        (
            tool(Some(7), Some(8192)),
            server(Some(1024 * MIB), Some(365 * DAY), None),
            JournalLimits {
                max_use: Some(1024 * MIB),
                retention_secs: Some(7 * DAY),
                keep_free: None,
                ..JournalLimits::default()
            },
        ),
        // The tool's only.
        (
            tool(Some(365), Some(64)),
            server(None, None, None),
            JournalLimits {
                max_use: Some(64 * MIB),
                retention_secs: Some(365 * DAY),
                keep_free: None,
                ..JournalLimits::default()
            },
        ),
        // The server's only.
        (
            tool(None, None),
            server(Some(2048 * MIB), Some(90 * DAY), Some(512 * MIB)),
            JournalLimits {
                max_use: Some(2048 * MIB),
                retention_secs: Some(90 * DAY),
                keep_free: Some(512 * MIB),
                ..JournalLimits::default()
            },
        ),
        // Neither.
        (
            tool(None, None),
            server(None, None, None),
            JournalLimits::default(),
        ),
        // One of each.
        (
            tool(Some(10), None),
            server(Some(100 * MIB), None, None),
            JournalLimits {
                max_use: Some(100 * MIB),
                retention_secs: Some(10 * DAY),
                keep_free: None,
                ..JournalLimits::default()
            },
        ),
    ];
    for (t, s, want) in cases {
        assert_eq!(three(stricter(t, s)), *want, "{t:?} {s:?}");
    }
}

#[test]
fn the_namespace_file_holds_what_is_set() {
    let text = render(&JournalLimits {
        max_use: Some(64 * MIB),
        retention_secs: Some(365 * DAY),
        keep_free: Some(1024 * MIB),
        ..JournalLimits::default()
    });
    for line in [
        "[Journal]",
        "Storage=persistent",
        "MaxFileSec=1day",
        "SystemMaxUse=64M",
        "MaxRetentionSec=365day",
        "SystemKeepFree=1024M",
    ] {
        assert!(text.lines().any(|l| l == line), "{line}:\n{text}");
    }
    let none = render(&JournalLimits::default());
    assert!(!none.contains("SystemMaxUse"), "{none}");
    assert!(!none.contains("MaxRetentionSec"), "{none}");
    assert!(!none.contains("SystemKeepFree"), "{none}");
    assert!(none.contains("Storage=persistent") && none.contains("MaxFileSec=1day"));
    // An age the server set in seconds stays exact.
    let odd = render(&JournalLimits {
        max_use: Some(1_000_000),
        retention_secs: Some(2_629_800),
        keep_free: None,
        ..JournalLimits::default()
    });
    assert!(odd.contains("SystemMaxUse=1000000\n"), "{odd}");
    assert!(odd.contains("MaxRetentionSec=2629800s\n"), "{odd}");
    // What doctor reads back is what was written.
    for limits in [
        JournalLimits {
            max_use: Some(64 * MIB),
            retention_secs: Some(365 * DAY),
            keep_free: Some(1024 * MIB),
            ..JournalLimits::default()
        },
        JournalLimits {
            max_use: Some(1_000_000),
            retention_secs: Some(2_629_800),
            keep_free: None,
            ..JournalLimits::default()
        },
        JournalLimits::default(),
    ] {
        let s = namespace_settings(&render(&limits)).unwrap();
        assert_eq!(s.limits, limits);
        assert_eq!(s.storage.as_deref(), Some("persistent"));
        assert_eq!(s.max_file_sec, Some(DAY));
    }
}

// ---- `init tool` ----

#[test]
fn root_only_and_at_a_terminal() {
    let e = may_run(false, true).unwrap_err();
    assert!(e.contains("run it with sudo"), "{e}");
    assert!(e.contains("/etc/factoryctl/factoryctl.toml"), "{e}");
    assert!(e.contains("/etc/systemd/journald@factoryctl.conf"), "{e}");
    let e = may_run(true, false).unwrap_err();
    assert!(e.contains("needs a terminal"), "{e}");
    assert!(may_run(true, true).is_ok());
}

struct World {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    runner: ScriptedRunner,
}

const RELOAD: &str = "/usr/bin/systemctl daemon-reload";
const RELOADED: &str = "Reloaded systemd (systemctl daemon-reload).";
const ANALYZE: &str = "/usr/bin/systemd-analyze --no-pager cat-config systemd/journald.conf";

impl World {
    fn new() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("root");
        for d in ["", "etc", "etc/factoryctl", "etc/systemd", "usr", "usr/bin"] {
            let p = base.join(d);
            fs::create_dir_all(&p).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let analyze = base.join("usr/bin/systemd-analyze");
        fs::write(&analyze, "\x7fELF").unwrap();
        fs::set_permissions(&analyze, fs::Permissions::from_mode(0o755)).unwrap();
        let mut runner = ScriptedRunner::new();
        runner.answer(ANALYZE, 0, CAT);
        runner.answer(RELOAD, 0, "");
        World {
            _tmp: tmp,
            base,
            runner,
        }
    }
    fn tool_file(&self) -> PathBuf {
        self.base.join("etc/factoryctl/factoryctl.toml")
    }
    fn journal_file(&self) -> PathBuf {
        self.base.join("etc/systemd/journald@factoryctl.conf")
    }
    fn run(&self, answers: &str) -> (Result<(), String>, String) {
        self.run_owned(answers, uid())
    }
    fn run_owned(&self, answers: &str, owner: u32) -> (Result<(), String>, String) {
        let t = Target {
            base: &self.base,
            owner,
        };
        let mut input = Cursor::new(answers.as_bytes().to_vec());
        let mut out = Vec::new();
        let r = init_tool(&t, &self.runner, &mut input, &mut out);
        (r, String::from_utf8(out).unwrap())
    }
    fn reloads(&self) -> usize {
        self.runner.calls().iter().filter(|c| *c == RELOAD).count()
    }
    fn nothing_written(&self) {
        assert!(!self.tool_file().exists());
        assert!(!self.journal_file().exists());
    }
}

fn mode_and_owner(p: &Path) -> (u32, u32) {
    let m = fs::symlink_metadata(p).unwrap();
    (m.mode() & 0o7777, m.uid())
}

/// The design's example values, then yes to both files.
const EXAMPLE: &str = "90\n1024\n365\n64\nno\nhigh\ny\ny\n";

#[test]
fn both_files_written_on_yes_root_0644() {
    let w = World::new();
    let (r, out) = w.run(EXAMPLE);
    r.unwrap();
    let cfg = load_tool_owned(&w.tool_file(), uid()).unwrap();
    assert_eq!(cfg.logs, tool(Some(90), Some(1024)));
    assert_eq!(cfg.journal, tool(Some(365), Some(64)));
    assert!(!cfg.stop_on_write_failure);
    assert_eq!(mode_and_owner(&w.tool_file()), (0o644, uid()));
    assert_eq!(mode_and_owner(&w.journal_file()), (0o644, uid()));
    // The stricter of each pair: the tool's 64 MiB under the server's 2 GiB; the tool's age, the
    // server having none; the server's room to keep free.
    let journal = fs::read_to_string(w.journal_file()).unwrap();
    assert_eq!(
        three(namespace_settings(&journal).unwrap().limits),
        JournalLimits {
            max_use: Some(64 * MIB),
            retention_secs: Some(365 * DAY),
            keep_free: Some(1024 * MIB),
            ..JournalLimits::default()
        }
    );
    // Each file shown before it is asked about, the result shown, the commands to run printed.
    let shown = out.find("New file").unwrap();
    assert!(out[shown..].contains("format = 1"), "{out}");
    assert!(out.contains("Storage=persistent"), "{out}");
    assert!(out.contains("the stricter"), "{out}");
    assert!(
        out.contains("sudo systemctl enable --now systemd-journald@factoryctl.socket"),
        "{out}"
    );
    assert!(w.runner.calls().contains(&ANALYZE.to_string()));
}

#[test]
fn each_answer_is_checked_and_asked_again() {
    let w = World::new();
    let answers = "-1\nabc\n1.5\n90\n1024\n0\n365\n0\n3\n64\nmaybe\nyes\n\ny\ny\n";
    let (r, out) = w.run(answers);
    r.unwrap();
    let cfg = load_tool_owned(&w.tool_file(), uid()).unwrap();
    assert_eq!(cfg.logs, tool(Some(90), Some(1024)));
    assert_eq!(cfg.journal, tool(Some(365), Some(64)));
    assert!(cfg.stop_on_write_failure);
    assert!(out.contains("\"-1\" is not a whole number"), "{out}");
    assert!(out.contains("\"1.5\" is not a whole number"), "{out}");
    // R32: the age's 0 is systemd's "no limit", the size's 0 a limit of nothing.
    assert!(out.contains("an age of 0 as no limit"), "{out}");
    assert!(out.contains("a size of 0 as a limit of nothing"), "{out}");
    assert!(out.contains("at least 4"), "{out}");
    assert!(out.contains("Answer yes or no"), "{out}");
}

#[test]
fn an_empty_answer_leaves_a_limit_out_but_not_both_logs_limits() {
    let w = World::new();
    // Both log limits empty: asked again; then the age only. The journal's both empty: the
    // server's limits alone.
    let (r, out) = w.run("\n\n30\n\n\n\nno\n\ny\ny\n");
    r.unwrap();
    assert!(out.contains("At least one"), "{out}");
    let cfg = load_tool_owned(&w.tool_file(), uid()).unwrap();
    assert_eq!(cfg.logs, tool(Some(30), None));
    assert_eq!(cfg.journal, tool(None, None));
    let text = fs::read_to_string(w.tool_file()).unwrap();
    assert!(
        !text.lines().any(|l| l.starts_with("max_megabytes")),
        "{text}"
    );
    let journal = fs::read_to_string(w.journal_file()).unwrap();
    assert_eq!(
        three(namespace_settings(&journal).unwrap().limits),
        JournalLimits {
            max_use: Some(2048 * MIB),
            retention_secs: None,
            keep_free: Some(1024 * MIB),
            ..JournalLimits::default()
        }
    );
}

#[test]
fn a_no_writes_nothing() {
    let w = World::new();
    let (r, out) = w.run("90\n1024\n365\n64\nno\n\nn\n");
    let e = r.unwrap_err();
    assert!(e.contains("not written"), "{e}");
    assert!(out.contains("format = 1"), "{out}");
    w.nothing_written();
    // Yes to the tool's file, no to the journal's: only the first is written.
    let (r, _) = w.run("90\n1024\n365\n64\nno\n\ny\nn\n");
    let e = r.unwrap_err();
    assert!(e.contains("journald@factoryctl.conf"), "{e}");
    assert!(w.tool_file().exists());
    assert!(!w.journal_file().exists());
}

#[test]
fn an_existing_file_is_shown_with_its_change() {
    let w = World::new();
    w.run(EXAMPLE).0.unwrap();
    let (r, out) = w.run("90\n2048\n365\n32\nno\nhigh\ny\ny\n");
    r.unwrap();
    assert!(out.contains("Changes to"), "{out}");
    assert!(out.contains("-max_megabytes = 1024"), "{out}");
    assert!(out.contains("+max_megabytes = 2048"), "{out}");
    assert!(out.contains("-SystemMaxUse=64M"), "{out}");
    assert!(out.contains("+SystemMaxUse=32M"), "{out}");
    let cfg = load_tool_owned(&w.tool_file(), uid()).unwrap();
    assert_eq!(cfg.logs.max_megabytes, Some(2048));
}

#[test]
fn the_end_of_input_writes_nothing() {
    let w = World::new();
    let (r, _) = w.run("90\n1024\n");
    assert!(r.unwrap_err().contains("nothing was written"));
    w.nothing_written();
}

#[test]
fn a_server_value_it_cannot_read_writes_nothing() {
    let mut w = World::new();
    w.runner.answer(
        ANALYZE,
        0,
        "# /etc/systemd/journald.conf\n[Journal]\nSystemMaxUse=lots\n",
    );
    let (r, out) = w.run(EXAMPLE);
    let e = r.unwrap_err();
    assert!(e.contains("SystemMaxUse=lots"), "{e}");
    assert!(e.contains("nothing was"), "{e}");
    assert!(!out.contains("Session logs"), "nothing asked: {out}");
    w.nothing_written();
}

#[test]
fn systemd_analyze_failing_writes_nothing() {
    let mut w = World::new();
    w.runner.answer(ANALYZE, 1, "");
    let (r, _) = w.run(EXAMPLE);
    let e = r.unwrap_err();
    assert!(e.contains("exited 1"), "{e}");
    w.nothing_written();
    w.runner.error(ANALYZE, "cannot start");
    let (r, _) = w.run(EXAMPLE);
    assert!(r.unwrap_err().contains("cannot start"));
    w.nothing_written();
}

/// The program is checked before it runs as root: one root does not own is never run.
#[test]
fn systemd_analyze_not_roots_is_not_run() {
    let w = World::new();
    let (r, _) = w.run_owned(EXAMPLE, uid() + 1);
    let e = r.unwrap_err();
    assert!(e.contains("was not run"), "{e}");
    assert!(w.runner.calls().is_empty());
    w.nothing_written();
}

#[test]
fn a_server_size_of_zero_writes_nothing() {
    for line in ["SystemMaxUse=0", "SystemKeepFree=0"] {
        let mut w = World::new();
        w.runner.answer(
            ANALYZE,
            0,
            &format!("# /etc/systemd/journald.conf\n[Journal]\n{line}\n"),
        );
        let (r, out) = w.run(EXAMPLE);
        let e = r.unwrap_err();
        assert!(e.contains(line) && e.contains("to verify"), "{e}");
        assert!(e.contains("nothing was asked or written"), "{e}");
        assert!(!out.contains("Session logs"), "{out}");
        w.nothing_written();
    }
}

/// `SystemMaxFiles` (R16): never the limit that binds. At least as many files as fit in the size
/// limit at the smallest file, at least the age limit's days with today's file and nine rotated by
/// size, never below journald's default of 100.
#[test]
fn max_files_never_binds() {
    use factoryctl::init::journal::{DEFAULT_MAX_USE_CAP, MIN_FILE_BYTES, max_files};
    let rows: &[(Option<u64>, Option<u64>, u64)] = &[
        (Some(64 * MIB), Some(365 * DAY), 365 + 10 + 2),
        (Some(2048 * MIB), None, 4096 + 2),
        (None, None, 8192 + 2),
        (Some(4 * MIB), Some(7 * DAY), 100),
        (Some(4 * MIB), None, 100),
        (None, Some(30 * DAY), 8192 + 2),
        (Some(1_000_000), Some(DAY + 1), 100),
    ];
    for &(max_use, retention, want) in rows {
        let l = JournalLimits {
            max_use,
            retention_secs: retention,
            ..JournalLimits::default()
        };
        let n = max_files(&l);
        assert_eq!(n, want, "{l:?}");
        let size = max_use.unwrap_or(DEFAULT_MAX_USE_CAP);
        assert!(n > size / MIN_FILE_BYTES, "{l:?}");
        if let Some(r) = retention {
            assert!(n > r / DAY + 1, "{l:?}");
        }
    }
    // stricter() and the namespace's file carry it.
    let l = stricter(&tool(Some(365), Some(64)), &ServerLimits::default());
    assert_eq!(l.max_files, Some(377));
    let text = render(&l);
    assert!(text.lines().any(|x| x == "SystemMaxFiles=377"), "{text}");
    assert_eq!(namespace_settings(&text).unwrap().limits, l);
    assert!(namespace_settings("[Journal]\nSystemMaxFiles=many\n").is_err());
}

/// The text sent to the commands uses this constant.
#[test]
fn the_command_is_systemd_analyze_cat_config() {
    assert_eq!(
        CAT_CONFIG,
        [
            "/usr/bin/systemd-analyze",
            "--no-pager",
            "cat-config",
            "systemd/journald.conf"
        ]
    );
}

/// #123: the server's effort level is asked for, checked and written; an empty answer leaves
/// `[sessions]` out.
#[test]
fn the_effort_level_is_asked_and_may_be_left_out() {
    let w = World::new();
    let (r, out) = w.run("90\n1024\n365\n64\nno\nhigher\nxhigh\ny\ny\n");
    r.unwrap();
    assert!(out.contains("low, medium, high, xhigh or max"), "{out}");
    let text = fs::read_to_string(w.tool_file()).unwrap();
    assert!(text.contains("[sessions]\neffort = \"xhigh\"\n"), "{text}");

    let w = World::new();
    let (r, _) = w.run("90\n1024\n365\n64\nno\n\ny\ny\n");
    r.unwrap();
    let text = fs::read_to_string(w.tool_file()).unwrap();
    assert!(!text.contains("[sessions]"), "{text}");
}

// ---- systemd reloaded after the drop-in is written (0.5.0, #145) ----

#[test]
fn reloads_after_writing() {
    let w = World::new();
    let (r, out) = w.run(EXAMPLE);
    r.unwrap();
    assert_eq!(w.reloads(), 1);
    assert!(
        out.contains(&format!(
            "{RELOADED}\nNext: sudo systemctl enable --now systemd-journald@factoryctl.socket; if \
             systemd-journald@factoryctl.service already runs, sudo systemctl restart \
             systemd-journald@factoryctl.service, so it reads its new limits."
        )),
        "{out}"
    );
    assert!(!out.contains("sudo systemctl daemon-reload"), "{out}");
}

#[test]
fn no_reload_when_unchanged() {
    let w = World::new();
    w.run(EXAMPLE).0.unwrap();
    let (r, out) = w.run(EXAMPLE);
    r.unwrap();
    assert_eq!(w.reloads(), 1, "the first run's only");
    assert!(!out.contains("Next:"), "{out}");
    assert!(!out.contains(RELOADED), "{out}");
}

#[test]
fn no_reload_when_declined() {
    let w = World::new();
    let (r, out) = w.run("90\n1024\n365\n64\nno\n\nn\n");
    assert!(r.unwrap_err().contains("not written"));
    assert_eq!(w.reloads(), 0);
    assert!(!out.contains(RELOADED), "{out}");
}

/// The tool's config is no unit or drop-in: written alone, there is nothing to reload for.
#[test]
fn no_reload_when_only_the_tool_config_is_written() {
    let w = World::new();
    let (r, out) = w.run("90\n1024\n365\n64\nno\n\ny\nn\n");
    assert!(r.unwrap_err().contains("journald@factoryctl.conf"));
    assert!(w.tool_file().exists());
    assert_eq!(w.reloads(), 0);
    assert!(!out.contains(RELOADED), "{out}");
}

#[test]
fn reload_failure_reported() {
    let mut w = World::new();
    w.runner.ran(RELOAD, Some(1), "boom\n");
    let (r, out) = w.run(EXAMPLE);
    let e = r.unwrap_err();
    assert!(e.contains("boom"), "{e}");
    assert!(e.contains("the unit files are written"), "{e}");
    assert!(w.tool_file().exists() && w.journal_file().exists());
    assert!(!out.contains(RELOADED), "{out}");
    assert!(out.contains("Next: sudo systemctl enable --now"), "{out}");
}

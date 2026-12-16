use factoryctl::commands::{ColorChoice, Style};
use factoryctl::doctor::report::Report;
use factoryctl::doctor::sys::{Runner, Sys, SystemRunner, SystemUsers};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

fn plain() -> Style {
    Style::resolve(ColorChoice::Never, false, None)
}

fn text(f: impl FnOnce(&mut Report)) -> String {
    let mut buf = Vec::new();
    {
        let mut r = Report::new(&mut buf, plain());
        f(&mut r);
    }
    String::from_utf8(buf).unwrap()
}

#[test]
fn lines_have_their_marks() {
    let out = text(|r| {
        r.pass("config", "");
        r.pass("users", "2 users");
        r.fail("tools", "make it root's");
        r.warn("server", "a reboot is pending");
    });
    assert_eq!(
        out,
        "✓ config\n✓ users: 2 users\n✗ tools: make it root's\n! server: a reboot is pending\n"
    );
}

#[test]
fn failed_only_on_fail() {
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, plain());
    r.pass("a", "");
    r.warn("b", "w");
    assert!(!r.failed());
    r.fail("c", "f");
    assert!(r.failed());
}

#[test]
fn reminder_collects_names() {
    let out = text(|r| {
        r.needs_root("passwords");
        r.needs_root("sudo");
        r.finish_reminder("m39");
    });
    assert_eq!(
        out,
        "! 2 checks need root (passwords, sudo): sudo factoryctl doctor m39\n"
    );
    assert_eq!(text(|r| r.finish_reminder("m39")), "");
}

#[test]
fn needs_root_does_not_fail() {
    let mut buf = Vec::new();
    let mut r = Report::new(&mut buf, plain());
    r.needs_root("x");
    assert!(!r.failed());
    assert_eq!(r.needs_root_names(), ["x"]);
}

#[test]
fn newline_still_splits() {
    assert_eq!(text(|r| r.fail("x", "a\nb")), "✗ x: a\n    b\n");
}

#[test]
fn colours_when_asked() {
    let run = |c| {
        let mut buf = Vec::new();
        Report::new(&mut buf, Style::resolve(c, false, None)).pass("a", "");
        String::from_utf8(buf).unwrap()
    };
    assert!(run(ColorChoice::Always).contains("\x1b["));
    assert!(!run(ColorChoice::Never).contains('\x1b'));
}

#[test]
fn streams_each_line() {
    struct Rec {
        log: Vec<String>,
        cur: String,
    }
    impl Write for Rec {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.cur.push_str(&String::from_utf8_lossy(b));
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.log.push(std::mem::take(&mut self.cur));
            Ok(())
        }
    }
    let mut rec = Rec {
        log: vec![],
        cur: String::new(),
    };
    {
        let mut r = Report::new(&mut rec, plain());
        r.pass("a", "");
        r.fail("b", "x");
    }
    assert_eq!(rec.log, ["✓ a\n", "✗ b: x\n"]);
}

#[test]
fn a_write_error_fails_the_report() {
    struct Bad;
    impl Write for Bad {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("closed"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut bad = Bad;
    let mut r = Report::new(&mut bad, plain());
    r.pass("a", "");
    assert!(r.failed());
}

fn runner() -> SystemRunner {
    SystemRunner {
        timeout: Duration::from_secs(1),
    }
}

#[test]
fn runner_times_out() {
    let t = Instant::now();
    let e = runner().run(&["/usr/bin/sleep", "30"]).unwrap_err();
    assert!(e.contains("did not finish"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn runner_refuses_relative() {
    assert!(runner().run(&["sleep", "1"]).is_err());
}

#[test]
fn runner_clears_environment() {
    let ran = runner().run(&["/usr/bin/env"]).unwrap();
    let mut names: Vec<&str> = ran
        .stdout
        .lines()
        .map(|l| l.split('=').next().unwrap_or(""))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "HOME",
            "LC_ALL",
            "PATH",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME"
        ]
    );
    assert!(ran.stdout.contains("LC_ALL=C\n"));
    assert!(ran.stdout.contains("PATH=/usr/local/bin:/usr/bin\n"));
}

#[test]
fn runner_stdin_is_null() {
    let t = Instant::now();
    let ran = runner().run(&["/usr/bin/cat"]).unwrap();
    assert!(ran.stdout.is_empty());
    assert!(t.elapsed() < Duration::from_millis(900));
}

#[test]
fn sys_at_joins_under_root() {
    let env = |_: &str| None;
    let mk = |root: &'static Path| Sys {
        root,
        owner: 0,
        users: &SystemUsers,
        runner: &SystemRunnerRef,
        env: &env,
        now: time::OffsetDateTime::UNIX_EPOCH,
        uid: 0,
    };
    assert_eq!(
        mk(Path::new("/tmp/x")).at("/etc/a"),
        Path::new("/tmp/x/etc/a")
    );
    assert_eq!(mk(Path::new("/")).at("/etc/a"), Path::new("/etc/a"));
}

struct SystemRunnerRef;
impl Runner for SystemRunnerRef {
    fn run(&self, _: &[&str]) -> Result<factoryctl::doctor::sys::Ran, String> {
        Err("unused".into())
    }
}

#[test]
fn runner_grandchild_holding_pipe_times_out() {
    let t = Instant::now();
    let e = runner()
        .run(&["/usr/bin/sh", "-c", "/usr/bin/sleep 30 & echo started"])
        .unwrap_err();
    assert!(e.contains("did not finish"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(5));
}

#[test]
fn runner_bounds_output() {
    let ran = runner()
        .run(&["/usr/bin/head", "-c", "200000", "/dev/zero"])
        .unwrap();
    assert_eq!(ran.stdout.len(), 65536);
}

/// Another side's line is written as it came, indented, and is no check of the report's.
#[test]
fn indented_line_never_fails() {
    let mut buf = Vec::new();
    let failed = {
        let mut r = Report::new(&mut buf, plain());
        r.indented("✗ gh login: x");
        r.failed()
    };
    assert!(!failed);
    assert_eq!(String::from_utf8(buf).unwrap(), "  ✗ gh login: x\n");
}

/// Text from another side (the build user's, a refusal reason) may hold escape bytes: no
/// control byte reaches the terminal, each shown as a visible escape; a tab is kept.
#[test]
fn escapes_control_bytes() {
    let out = text(|r| r.fail("x", "\x1b[31mX\r\tend"));
    assert!(!out.as_bytes().contains(&0x1b), "{out:?}");
    assert!(!out.as_bytes().contains(&b'\r'), "{out:?}");
    assert_eq!(out, "✗ x: \\x1b[31mX\\x0d\tend\n");
}

#[test]
fn escapes_bidi() {
    let out = text(|r| r.warn("a\u{202e}b", "c\u{202e}d"));
    assert!(!out.contains('\u{202e}'), "{out:?}");
    assert_eq!(out, "! a\\u{202e}b: c\\u{202e}d\n");
}

#[test]
fn indented_escapes() {
    let out = text(|r| r.indented("\u{9b}31m\x7f ok"));
    assert_eq!(out, "  \\u{009b}31m\\x7f ok\n");
}

#[test]
fn every_method_escapes() {
    let out = text(|r| {
        r.pass("p\x1b", "d\x07");
        r.needs_root("n\x1b");
        r.finish_reminder("m39");
    });
    assert!(
        !out.as_bytes().iter().any(|b| *b < 0x20 && *b != b'\n'),
        "{out:?}"
    );
}

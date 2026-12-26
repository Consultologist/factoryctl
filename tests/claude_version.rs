//! Only tested Claude Code versions run (0.2.0, decision 6): the list, the string match, the
//! messages, and 0.1.0's acceptance records ignored.

use factoryctl::claude_version::{allowed, install_line, left_over_record, newest, tested_list};
use factoryctl::commands::version::TESTED_CLAUDE_CODE;
use factoryctl::doctor::probe::compare_versions;
use factoryctl::events::OwnerReason;
use std::cmp::Ordering;

/// A listed version passes; any other, newer or older, a pre-release or an unreadable answer,
/// fails with the advice: the installed version, the list and the install line.
#[test]
fn only_tested_versions_run() {
    for t in TESTED_CLAUDE_CODE {
        assert_eq!(allowed(t.version), Ok(()), "{}", t.version);
    }
    let install = format!(
        "sudo apt install claude-code={} then sudo apt-mark hold claude-code",
        newest().apt
    );
    assert_eq!(install_line(), install);
    for v in [
        "99.0.0",
        "2.1.331",
        "2.1.200",
        "1.0.0",
        "2.1.331-beta",
        "2.1.330-beta",
        "",
        "latest",
        "2.1.x",
        " 2.1.330",
        "2.1.330 ",
        "2.1.330\n",
        "2.1.330-1",
    ] {
        let e = allowed(v).unwrap_err();
        assert!(
            e.contains(&format!("{v:?}")) && e.contains(&tested_list()) && e.contains(&install),
            "{v:?}: {e}"
        );
    }
}

/// The match is on the string, not the numbers: `2.1` and `2.1.330.0` are not `2.1.330`.
#[test]
fn exact_string_match() {
    assert_eq!(compare_versions("2.1", "2.1.0"), Some(Ordering::Equal));
    for v in ["2.1", "2.1.330.0", "02.1.330", "2.01.330", "2.1.0330"] {
        assert!(allowed(v).is_err(), "{v}");
    }
    assert!(allowed("2.1.330").is_ok());
}

/// The list runs oldest to newest with no repeat, `newest` is its last entry, each apt version
/// is its version with a Debian revision, and each is at least 2.1.295, the first Claude Code
/// whose hooks understand `onFailure` (docs/guard-hook.md).
#[test]
fn tested_list_is_ordered_and_sound() {
    assert!(!TESTED_CLAUDE_CODE.is_empty());
    assert_eq!(newest(), &TESTED_CLAUDE_CODE[TESTED_CLAUDE_CODE.len() - 1]);
    // The stub of `--features test-versions` is no real version: it is first, and left out of
    // the checks of real ones.
    let real: Vec<_> = TESTED_CLAUDE_CODE
        .iter()
        .copied()
        .filter(|t| t.version != "0.0.0-test")
        .collect();
    if cfg!(feature = "test-versions") {
        assert_eq!(TESTED_CLAUDE_CODE[0].version, "0.0.0-test");
    }
    for pair in real.windows(2) {
        assert_eq!(
            compare_versions(pair[0].version, pair[1].version),
            Some(Ordering::Less),
            "{pair:?}"
        );
    }
    for t in &real {
        assert_ne!(
            compare_versions(t.version, "2.1.295"),
            Some(Ordering::Less),
            "{t:?}"
        );
        assert!(compare_versions(t.version, t.version).is_some(), "{t:?}");
        let rev = t.apt.strip_prefix(&format!("{}-", t.version));
        assert!(
            rev.is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric())),
            "{t:?}"
        );
    }
    assert_eq!(
        tested_list(),
        TESTED_CLAUDE_CODE
            .iter()
            .map(|t| t.version)
            .collect::<Vec<_>>()
            .join(", ")
    );
}

/// A record left by 0.1.0 is named for removal, never read: a link or junk is named the same.
#[test]
fn left_over_records_are_named_not_read() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("claude-version");
    assert_eq!(left_over_record(&root, "m39"), None);
    std::fs::create_dir(&root).unwrap();
    assert_eq!(left_over_record(&root, "m39"), None);
    std::fs::write(root.join("m39"), "latest\n").unwrap();
    let w = left_over_record(&root, "m39").unwrap();
    assert!(
        w.contains("ignored") && w.contains(&format!("sudo rm {}", root.join("m39").display())),
        "{w}"
    );
    std::os::unix::fs::symlink("/nonexistent", root.join("link")).unwrap();
    assert!(left_over_record(&root, "link").is_some());
    assert_eq!(left_over_record(&root, "other"), None);
}

/// No message or advice names a refusal test in docs/guard-hook.md (it has none) or tells the
/// owner to run `accept claude-version` (it is off): the advice, the check's sentence, the
/// command's own refusal, and every string in the source.
#[test]
fn no_pointer_to_a_missing_check() {
    let bad = |t: &str| {
        t.contains("guard still refuses")
            || t.contains("managed-hook test")
            || t.contains("sudo factoryctl accept claude-version")
            || t.contains("run accept claude-version")
    };
    let advice = OwnerReason::ClaudeVersion.advice();
    assert!(!bad(advice), "{advice}");
    assert!(
        advice.contains("/opt/factoryctl/claude") && advice.contains("factoryctl setup <build>"),
        "{advice}"
    );
    let e = allowed("99.0.0").unwrap_err();
    assert!(!bad(&e), "{e}");
    let e = factoryctl::commands::accept_version::run("m39").unwrap_err();
    assert!(!bad(&e), "{e}");
    let mut stack = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                seen += 1;
                // Joined across line ends, so a sentence split by `\` is still found.
                let text = std::fs::read_to_string(&p).unwrap();
                let joined = text
                    .lines()
                    .map(|l| l.trim().trim_end_matches('\\').trim_start_matches("///"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let joined = joined.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(
                    !bad(&joined),
                    "{} points at a check that does not exist",
                    p.display()
                );
            }
        }
    }
    assert!(seen > 10, "the source was not found");
}

/// Every tested version takes the same effort levels (0.4.0, choice 4): a build's level does not
/// change with its version, so each one's `--effort` takes exactly `Effort::WORDS`.
#[test]
fn every_tested_version_takes_the_same_effort_levels() {
    for t in TESTED_CLAUDE_CODE {
        assert_eq!(
            t.efforts,
            factoryctl::config::Effort::WORDS,
            "{}",
            t.version
        );
    }
}

/// At most two tested versions (also a compile-time check), and the wizard's words are the
/// list's versions in its order.
#[test]
fn at_most_two_tested_versions() {
    assert!(TESTED_CLAUDE_CODE.len() <= 2);
    assert_eq!(
        factoryctl::commands::version::TESTED_CLAUDE_VERSIONS,
        TESTED_CLAUDE_CODE
            .iter()
            .map(|t| t.version)
            .collect::<Vec<_>>()
    );
}

/// A build's program (Step 0, 2026-12-25: the package holds one program, `usr/bin/claude`):
/// `/opt/factoryctl/claude/<version>/usr/bin/claude`, unpacked by `dpkg-deb -x`.
#[test]
fn a_versions_program() {
    use factoryctl::claude_version::{CLAUDE_VERSIONS_ROOT, claude_program};
    assert_eq!(CLAUDE_VERSIONS_ROOT, "/opt/factoryctl/claude");
    assert_eq!(
        claude_program("2.1.330"),
        std::path::Path::new("/opt/factoryctl/claude/2.1.330/usr/bin/claude")
    );
}

/// The shipped list holds 2.1.330 alone; `--features test-versions` adds the stub `0.0.0-test`,
/// oldest, so the newest stays the real one (0.4.0, choice 4).
#[test]
fn the_test_version_only_with_its_feature() {
    let versions: Vec<&str> = TESTED_CLAUDE_CODE.iter().map(|t| t.version).collect();
    if cfg!(feature = "test-versions") {
        assert_eq!(versions, ["0.0.0-test", "2.1.330"]);
    } else {
        assert_eq!(versions, ["2.1.330"]);
    }
    assert_eq!(newest().version, "2.1.330");
}

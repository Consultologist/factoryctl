//! The login check's verdict on the build user's `doctor` answer (0.2.0, Task 15; docs/04, "The
//! login check"): every order of the rows, mixed rows, and every answer it refuses to read.

mod common;

use factoryctl::driver::{LoginVerdict, ORGANISATION_POLICY, expected_rows, judge_login};

const FIX: &str = "SECRET-FIX-TEXT do this";

/// The fixture's rows, each passing, with the named rows changed to `✗ <name> [<why>]: <fix>`.
fn answer(changed: &[(&str, &str)]) -> Vec<String> {
    common::FIXTURE_ROWS
        .iter()
        .map(|r| match changed.iter().find(|(n, _)| n == r) {
            Some((n, why)) => format!("✗ {n} [{why}]: {FIX}"),
            None => format!("✓ {r}"),
        })
        .collect()
}

fn expected() -> Vec<String> {
    common::FIXTURE_ROWS.iter().map(|r| r.to_string()).collect()
}

/// A row changed to fail, and its word.
type Changed = (&'static str, &'static str);

const KEY: &str = "deploy key Consultologist/consultologist-agents";

#[test]
fn login_check_rows() {
    use LoginVerdict::*;
    let stop = |s: &str| Stop(s.to_string());
    let unreachable = |s: &str| Unreachable(s.to_string());
    let unclear = |s: &str| Unclear(s.to_string());
    let rows: Vec<(&str, Vec<Changed>, LoginVerdict)> = vec![
        ("all pass", vec![], Pass),
        // 1. rejected, or a failed login or signing: stop at once.
        (
            "gh login rejected",
            vec![("gh login", "rejected")],
            stop("gh login rejected"),
        ),
        (
            "a key rejected",
            vec![(KEY, "rejected")],
            stop(&format!("{KEY} rejected")),
        ),
        (
            "gh login another account",
            vec![("gh login", "failed")],
            stop("gh login failed"),
        ),
        (
            "claude login failed",
            vec![("claude login", "failed")],
            stop("claude login failed"),
        ),
        (
            "signing failed",
            vec![("signing", "failed")],
            stop("signing failed"),
        ),
        (
            "a config check failed",
            vec![("playwright-browser", "failed")],
            stop("playwright-browser failed"),
        ),
        // ... unless a row is unreachable, which may be its cause.
        (
            "a config check failed, a key unreachable",
            vec![(KEY, "unreachable"), ("playwright-browser", "failed")],
            unreachable(&format!("{KEY} unreachable")),
        ),
        (
            "signing failed, gh unreachable: still a stop",
            vec![("gh login", "unreachable"), ("signing", "failed")],
            stop("signing failed"),
        ),
        (
            "rejected and unreachable",
            vec![("gh login", "rejected"), (KEY, "unreachable")],
            stop("gh login rejected"),
        ),
        // 2. unreachable: the wait.
        (
            "gh unreachable",
            vec![("gh login", "unreachable")],
            unreachable("gh login unreachable"),
        ),
        (
            "gh and a key unreachable",
            vec![("gh login", "unreachable"), (KEY, "unreachable")],
            unreachable(&format!("gh login unreachable, {KEY} unreachable")),
        ),
        (
            "unreachable and unclear",
            vec![(KEY, "unreachable"), ("claude login", "unclear")],
            unreachable(&format!("{KEY} unreachable")),
        ),
        // 3. unclear: again after a minute.
        (
            "signing unclear",
            vec![("signing", "unclear")],
            unclear("signing unclear"),
        ),
        (
            "gh unclear",
            vec![("gh login", "unclear")],
            unclear("gh login unclear"),
        ),
        (
            "a config check unclear",
            vec![("playwright-browser", "unclear")],
            unclear("playwright-browser unclear"),
        ),
    ];
    let mut bad = Vec::new();
    for (name, changed, want) in rows {
        let lines = answer(&changed);
        let code = i32::from(!changed.is_empty());
        let got = judge_login(&lines, code, &expected());
        if got != want {
            bad.push(format!("{name}: {got:?}, want {want:?}"));
        }
        if format!("{got:?}").contains("SECRET") {
            bad.push(format!("{name}: a line's text in the verdict"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Task 7's `organisation policy` row, required as every row the build user's `doctor` makes:
/// any non-pass is `failed` (a stop), its timeout or a check that cannot run `unclear`; an answer
/// without it, or with it twice, is not read.
#[test]
fn organisation_policy_row() {
    assert!(expected().iter().any(|r| r == ORGANISATION_POLICY));
    assert_eq!(
        judge_login(&answer(&[]), 0, &expected()),
        LoginVerdict::Pass
    );
    assert_eq!(
        judge_login(&answer(&[(ORGANISATION_POLICY, "failed")]), 1, &expected()),
        LoginVerdict::Stop("organisation policy failed".into())
    );
    assert_eq!(
        judge_login(&answer(&[(ORGANISATION_POLICY, "unclear")]), 1, &expected()),
        LoginVerdict::Unclear("organisation policy unclear".into())
    );
    let without: Vec<String> = answer(&[])
        .into_iter()
        .filter(|l| l != &format!("✓ {ORGANISATION_POLICY}"))
        .collect();
    assert_eq!(without.len(), expected().len() - 1);
    assert!(matches!(
        judge_login(&without, 0, &expected()),
        LoginVerdict::Unclear(_)
    ));
    let mut twice = answer(&[]);
    twice.push(format!("✓ {ORGANISATION_POLICY}"));
    assert!(matches!(
        judge_login(&twice, 0, &expected()),
        LoginVerdict::Unclear(_)
    ));
    // Fix round 1: nothing written by `claude doctor` is `unclear`; beside an `unreachable` row it
    // waits (rule 2), never stops.
    assert_eq!(
        judge_login(
            &answer(&[
                (ORGANISATION_POLICY, "unclear"),
                ("gh login", "unreachable")
            ]),
            1,
            &expected()
        ),
        LoginVerdict::Unreachable("gh login unreachable".into())
    );
    // Its only words are failed and unclear.
    for word in ["rejected", "unreachable"] {
        assert!(
            matches!(
                judge_login(&answer(&[(ORGANISATION_POLICY, word)]), 1, &expected()),
                LoginVerdict::Unclear(_)
            ),
            "{word}"
        );
    }
}

/// An answer that is not exactly the config's rows is `unclear`, whatever it holds: a missing,
/// repeated, unknown or extra line, a word a row cannot say, the format before 0.2.0, or an exit
/// code that does not match the lines.
#[test]
fn answers_not_read() {
    let all = answer(&[]);
    let mut cases: Vec<(&str, Vec<String>, i32)> = Vec::new();
    cases.push(("a row missing", all[1..].to_vec(), 0));
    let mut repeated = all.clone();
    repeated.push("✓ gh login".into());
    cases.push(("a row twice", repeated, 0));
    let mut unknown = all.clone();
    unknown.push("✓ made-up".into());
    cases.push(("an unknown row", unknown, 0));
    let mut extra = all.clone();
    extra.push("housekeeping: something".into());
    cases.push(("another line", extra, 0));
    let mut empty = all.clone();
    empty.push(String::new());
    cases.push(("an empty line", empty, 0));
    cases.push(("every row passed, exit 1", all.clone(), 1));
    cases.push(("a failure, exit 0", answer(&[("signing", "failed")]), 0));
    cases.push(("a failure, exit 2", answer(&[("signing", "failed")]), 2));
    cases.push(("a key cannot be failed", answer(&[(KEY, "failed")]), 1));
    cases.push((
        "signing cannot be rejected",
        answer(&[("signing", "rejected")]),
        1,
    ));
    cases.push((
        "a config check cannot be unreachable",
        answer(&[("playwright-browser", "unreachable")]),
        1,
    ));
    cases.push(("an unknown word", answer(&[("gh login", "busy")]), 1));
    let mut old = all.clone();
    old[2] = format!("✗ gh login: {FIX}");
    cases.push(("the format before 0.2.0", old, 1));
    let mut no_space = all.clone();
    no_space[2] = "✓gh login".into();
    cases.push(("no space after the mark", no_space, 0));
    cases.push(("nothing at all", vec![], 0));
    for (name, lines, code) in cases {
        let got = judge_login(&lines, code, &expected());
        match &got {
            LoginVerdict::Unclear(why) => assert!(
                why.contains("could not be read") && !why.contains("SECRET"),
                "{name}: {why}"
            ),
            other => panic!("{name}: {other:?}"),
        }
    }
}

/// The rows the config makes: the three logins, each repository's key, then its checks.
#[test]
fn expected_rows_of_the_fixture() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let mut got = expected_rows(&cfg);
    let mut want = expected();
    got.sort();
    want.sort();
    assert_eq!(got, want);
}

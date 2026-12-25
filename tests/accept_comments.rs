//! `factoryctl accept comments <build> <area>` (0.2.0, Task 14): the owner confirms a change to
//! their comments that stopped the run. It saves only what was shown, on confirmation at a
//! terminal, as the driver user, with no driver running.

mod common;

use factoryctl::commands::Env;
use factoryctl::commands::accept::Confirm;
use factoryctl::commands::accept_comments;
use factoryctl::config::BuildConfig;
use factoryctl::driver::ConfigMeta;
use factoryctl::events::{Event, read_events};
use factoryctl::github::Method;
use factoryctl::github::fake::{FakeGh, comment, comments_answer, deletion, edited, first_page};
use factoryctl::notify::NoNotify;
use factoryctl::state::comments::{AreaRecord, Known, Record};
use factoryctl::state::{RunLock, StatePaths};
use serde_json::{Value, json};
use std::io;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const DRIVER_UID: u32 = 1001;
const ISSUES: &str = "repos/Consultologist/Consultologist-Blazor/issues?labels=m39-area&state=all&per_page=100&page=1";

struct Meta {
    current: u32,
}

impl ConfigMeta for Meta {
    fn owner_and_mode(&self, _: &Path) -> io::Result<(u32, u32)> {
        Ok((0, 0o100644))
    }
    fn uid_of(&self, user: &str) -> Option<u32> {
        (user == "driver").then_some(DRIVER_UID)
    }
    fn home_of(&self, _: &str) -> Option<PathBuf> {
        None
    }
    fn current_uid(&self) -> u32 {
        self.current
    }
}

struct Fx {
    _tmp: tempfile::TempDir,
    cfg: BuildConfig,
    paths: StatePaths,
    lock_dir: PathBuf,
    meta: Meta,
}

impl Fx {
    fn new() -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = common::fixture_build(tmp.path());
        let paths = StatePaths::for_build(&cfg);
        paths.ensure().unwrap();
        Fx {
            lock_dir: tmp.path().join("run"),
            _tmp: tmp,
            cfg,
            paths,
            meta: Meta {
                current: DRIVER_UID,
            },
        }
    }

    fn env(&self) -> Env<'_> {
        Env {
            cfg: &self.cfg,
            paths: &self.paths,
            meta: &self.meta,
            lock_dir: &self.lock_dir,
            notifier: &NoNotify,
            now: OffsetDateTime::parse("2026-12-01T12:00:00Z", &Rfc3339).unwrap(),
            server_lock: factoryctl::state::lock::ServerLockAt::installed(),
        }
    }

    /// Area 03's record: issue `issue` and these comments.
    fn record(&self, issue: u64, comments: Vec<Known>) {
        let mut r = Record::default();
        r.areas.insert(
            "03".into(),
            AreaRecord {
                issue: Some(issue),
                comments,
                accepted_deletions: vec![],
            },
        );
        r.save(&self.paths).unwrap();
    }

    fn saved(&self) -> AreaRecord {
        Record::load(&self.paths).unwrap().area("03")
    }

    /// Runs the command with `answer` typed (`None`: no terminal): its output and result.
    fn accept(&self, gh: &FakeGh, answer: Option<&str>) -> (String, Result<(), String>) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut input = answer.unwrap_or("").as_bytes();
        let confirm = match answer {
            Some(_) => Confirm::Ask(&mut input),
            None => Confirm::NoTerminal,
        };
        let got = accept_comments::run(&self.env(), gh, "03", confirm, &mut out, &mut err);
        (String::from_utf8(out).unwrap(), got)
    }

    fn accepted_events(&self) -> Vec<Vec<String>> {
        match read_events(&self.paths.driver_log()) {
            Ok((evs, _)) => evs
                .into_iter()
                .filter_map(|e| match e.event {
                    Event::CommentsAccepted { ids, .. } => Some(ids),
                    _ => None,
                })
                .collect(),
            Err(_) => vec![],
        }
    }
}

fn known(id: u64, body: &str, read: bool) -> Known {
    Known {
        id,
        body: body.into(),
        last_edited_at: None,
        edits: vec![],
        read,
    }
}

fn issue(n: u64) -> Value {
    json!({"number": n, "title": "M39 build, area 03: x", "labels": [{"name": "m39-area"}], "state": "open"})
}

/// GitHub: area 03's issue `n`, its comments answered in order (the last repeats).
fn github(n: u64, answers: Vec<Value>) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(Method::Get, ISSUES, Ok(json!([issue(n)])));
    for a in answers {
        gh.on_comments(&first_page(n), Ok(a));
    }
    gh
}

fn forged() -> Value {
    edited(
        11,
        Some("owner"),
        "forged \u{1b}[2Jtext",
        Some("2026-12-01T10:00:00Z"),
        &[("e1", Some("owner")), ("e2", Some("bot"))],
    )
}

/// It shows both texts, escaped, who did it and the link; on `y` the edited comment is known and
/// unread, and `comments_accepted` names it.
#[test]
fn shows_both_texts_and_accepts_unread() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "the ruling", true)]);
    let gh = github(9, vec![comments_answer(vec![forged()], vec![])]);
    let (out, got) = fx.accept(&gh, Some("y\n"));
    got.unwrap();
    for want in [
        "comment 11 was edited by bot",
        "https://github.com/Consultologist/Consultologist-Blazor/issues/9#issuecomment-11",
        "recorded text:\n      | the ruling",
        "present text:\n      | forged \u{241b}[2Jtext",
        "If you did not expect a change, do not accept it",
        "Accept these changes? [y/N]",
    ] {
        assert!(out.contains(want), "no {want:?} in\n{out}");
    }
    assert!(!out.contains('\u{1b}'), "{out:?}");
    let saved = fx.saved();
    assert_eq!(saved.comments.len(), 1);
    assert_eq!(saved.comments[0].body, "forged \u{1b}[2Jtext");
    assert!(!saved.comments[0].read);
    assert_eq!(fx.accepted_events(), [vec!["11".to_string()]]);
    // Accepted, the next look is clean.
    assert!(
        saved
            .compare(
                Some(9),
                &factoryctl::github::comments::look(&gh, &fx.cfg, 9).unwrap(),
                "owner"
            )
            .is_ok()
    );
}

/// What a refusal row sets up: GitHub, the answer typed, and a run lock held.
type Setup = Box<dyn Fn(&mut Fx) -> (FakeGh, Option<&'static str>, Option<RunLock>)>;

/// `n`, no terminal, the wrong user, a running driver, or GitHub changing after it was shown:
/// nothing saved.
#[test]
fn refusals_save_nothing() {
    let rows: Vec<(&str, Setup, &str)> = vec![
        (
            "n",
            Box::new(|_| {
                (
                    github(9, vec![comments_answer(vec![forged()], vec![])]),
                    Some("n\n"),
                    None,
                )
            }),
            "not accepted",
        ),
        (
            "no terminal",
            Box::new(|_| {
                (
                    github(9, vec![comments_answer(vec![forged()], vec![])]),
                    None,
                    None,
                )
            }),
            "at a terminal",
        ),
        (
            "the wrong user",
            Box::new(|fx| {
                fx.meta.current = 0;
                (
                    github(9, vec![comments_answer(vec![forged()], vec![])]),
                    Some("y\n"),
                    None,
                )
            }),
            "sudo -u driver factoryctl accept comments m39 03",
        ),
        (
            "a running driver",
            Box::new(|fx| {
                let lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
                (
                    github(9, vec![comments_answer(vec![forged()], vec![])]),
                    Some("y\n"),
                    Some(lock),
                )
            }),
            "a driver of build m39 is running",
        ),
        (
            "GitHub changed after it was shown",
            Box::new(|_| {
                (
                    github(
                        9,
                        vec![
                            comments_answer(vec![forged()], vec![]),
                            comments_answer(
                                vec![forged(), comment(12, Some("owner"), "new")],
                                vec![],
                            ),
                        ],
                    ),
                    Some("y\n"),
                    None,
                )
            }),
            "changed on GitHub after it was shown",
        ),
    ];
    for (name, setup, want) in rows {
        let mut fx = Fx::new();
        fx.record(9, vec![known(11, "the ruling", true)]);
        let before = std::fs::read(fx.paths.comments()).unwrap();
        let (gh, answer, _lock) = setup(&mut fx);
        let (_, got) = fx.accept(&gh, answer);
        let e = got.expect_err(name);
        assert!(e.contains(want), "{name}: {e}");
        assert_eq!(
            std::fs::read(fx.paths.comments()).unwrap(),
            before,
            "{name}"
        );
        assert!(fx.accepted_events().is_empty(), "{name}");
    }
}

/// A missing comment is accepted with and without an event; then it holds nothing (it is no
/// longer in the record), and the command says so before it asks.
#[test]
fn missing_accepted_with_and_without_an_event() {
    for (name, deletions) in [
        ("no event", vec![]),
        (
            "an event by another account",
            vec![deletion("D1", Some("bot"), Some("owner"))],
        ),
    ] {
        let fx = Fx::new();
        fx.record(
            9,
            vec![known(11, "the ruling", true), known(12, "kept", true)],
        );
        let gh = github(
            9,
            vec![comments_answer(
                vec![comment(12, Some("owner"), "kept")],
                deletions,
            )],
        );
        let (out, got) = fx.accept(&gh, Some("yes\n"));
        got.unwrap();
        assert!(out.contains("comment 11 is gone"), "{name}: {out}");
        assert!(
            out.contains(
                "present text: deleted. Once accepted, its ruling no longer holds a merge."
            ),
            "{name}: {out}"
        );
        let saved = fx.saved();
        assert_eq!(saved.comments, [known(12, "kept", true)], "{name}");
        assert!(saved.unread().is_empty(), "{name}");
    }
}

/// 100 edits cannot be accepted; once the owner posts the ruling anew and deletes that one,
/// accepting that it has gone works.
#[test]
fn too_many_edits_refused_then_replaced() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "the ruling", true)]);
    let many: Vec<(String, Option<&str>)> =
        (0..100).map(|i| (format!("e{i}"), Some("owner"))).collect();
    let many: Vec<(&str, Option<&str>)> = many.iter().map(|(e, w)| (e.as_str(), *w)).collect();
    let gh = github(
        9,
        vec![comments_answer(
            vec![edited(11, Some("owner"), "x", Some("t"), &many)],
            vec![],
        )],
    );
    let (_, got) = fx.accept(&gh, Some("y\n"));
    let e = got.unwrap_err();
    assert!(
        e.contains("cannot be accepted") && e.contains("100 edits"),
        "{e}"
    );
    let gh = github(
        9,
        vec![comments_answer(
            vec![comment(12, Some("owner"), "the ruling again")],
            vec![],
        )],
    );
    let (_, got) = fx.accept(&gh, Some("y\n"));
    got.unwrap();
    assert_eq!(fx.saved().comments, [known(12, "the ruling again", false)]);
}

/// A `lastEditedAt` with no edits is accepted as shown.
#[test]
fn unexplained_accepted_as_shown() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "the ruling", true)]);
    let gh = github(
        9,
        vec![comments_answer(
            vec![edited(
                11,
                Some("owner"),
                "the ruling",
                Some("2026-12-01T10:00:00Z"),
                &[],
            )],
            vec![],
        )],
    );
    let (out, got) = fx.accept(&gh, Some("y\n"));
    got.unwrap();
    assert!(out.contains("not known"), "{out}");
    let saved = fx.saved();
    assert_eq!(
        saved.comments[0].last_edited_at.as_deref(),
        Some("2026-12-01T10:00:00Z")
    );
    assert!(!saved.comments[0].read);
}

/// A replaced issue lists the recorded rulings it drops; accepted, the new issue's comments are
/// all unread.
#[test]
fn replaced_issue_lists_what_it_drops() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "the old ruling", true)]);
    let gh = github(
        14,
        vec![comments_answer(
            vec![comment(31, Some("owner"), "a new one")],
            vec![],
        )],
    );
    let (out, got) = fx.accept(&gh, Some("y\n"));
    got.unwrap();
    assert!(out.contains("the area's issue is now #14, not #9"), "{out}");
    assert!(
        out.contains("these rulings recorded on issue #9 no longer hold a merge")
            && out.contains("the old ruling"),
        "{out}"
    );
    let saved = fx.saved();
    assert_eq!(saved.issue, Some(14));
    assert_eq!(saved.comments, [known(31, "a new one", false)]);
}

/// Nothing changed: it says so, and saves nothing.
#[test]
fn nothing_changed_says_so() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "the ruling", true)]);
    let before = std::fs::read(fx.paths.comments()).unwrap();
    let gh = github(
        9,
        vec![comments_answer(
            vec![comment(11, Some("owner"), "the ruling")],
            vec![],
        )],
    );
    let (out, got) = fx.accept(&gh, Some("y\n"));
    got.unwrap();
    assert!(out.contains("Nothing changed"), "{out}");
    assert_eq!(std::fs::read(fx.paths.comments()).unwrap(), before);
}

/// Two issues for the area, or a closed one, cannot be settled here: nothing saved.
#[test]
fn ambiguous_or_closed_issue_refused() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "the ruling", true)]);
    let mut gh = FakeGh::new();
    gh.on(Method::Get, ISSUES, Ok(json!([issue(9), issue(12)])));
    let (_, got) = fx.accept(&gh, Some("y\n"));
    assert!(
        got.unwrap_err()
            .contains("retitle all but one, or take the area label off")
    );
    let mut gh = FakeGh::new();
    let mut closed = issue(9);
    closed["state"] = json!("closed");
    gh.on(Method::Get, ISSUES, Ok(json!([closed])));
    let (_, got) = fx.accept(&gh, Some("y\n"));
    assert!(got.unwrap_err().contains("reopen it"));
}

/// A replaced issue whose new issue carries another account's edit of an owner comment and a
/// deletion by another account: both are shown before the question, never saved unseen.
#[test]
fn replaced_issue_shows_its_own_changes() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "the old ruling", true)]);
    let gh = github(
        14,
        vec![comments_answer(
            vec![edited(
                31,
                Some("owner"),
                "forged",
                Some("t"),
                &[("e1", Some("owner")), ("e2", Some("bot"))],
            )],
            vec![deletion("D9", Some("bot"), Some("owner"))],
        )],
    );
    let (out, got) = fx.accept(&gh, Some("n\n"));
    assert!(got.is_err());
    let asked = out.find("Accept these changes?").unwrap();
    for want in [
        "the area's issue is now #14, not #9",
        "comment 31 was edited by bot",
        "bot deleted a comment of owner (event D9)",
    ] {
        let at = out
            .find(want)
            .unwrap_or_else(|| panic!("no {want:?} in\n{out}"));
        assert!(at < asked, "{want:?} after the question");
    }
    let (_, got) = fx.accept(&gh, Some("y\n"));
    got.unwrap();
    let ids = fx.accepted_events();
    assert_eq!(ids, [vec!["#9->#14".to_string(), "31".into(), "D9".into()]]);
}

/// An edit by another account that only adds a right-to-left override (U+202E) and a pop
/// (U+202C): the present text shows them as `\u{202E}` and `\u{202C}`, never as they are, and it
/// says the two texts differ only by characters that are not seen.
#[test]
fn an_rlo_edit_is_shown() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "Use the second design.", true)]);
    let gh = github(
        9,
        vec![comments_answer(
            vec![edited(
                11,
                Some("owner"),
                "Use the \u{202E}second design.\u{202C}",
                Some("t"),
                &[("e1", Some("owner")), ("e2", Some("bot"))],
            )],
            vec![],
        )],
    );
    let (out, got) = fx.accept(&gh, Some("n\n"));
    assert!(got.is_err());
    assert!(
        !out.contains('\u{202E}') && !out.contains('\u{202C}'),
        "{out:?}"
    );
    assert!(
        out.contains("Use the \\u{202E}second design.\\u{202C}"),
        "{out}"
    );
    assert!(
        out.contains("differ only by characters that are not seen"),
        "{out}"
    );
}

/// The hidden characters `plain` escapes: bidi controls and isolates, zero-width ones, the byte
/// order mark, the line and paragraph separators, a tag.
#[test]
fn plain_escapes_hidden_characters() {
    use factoryctl::commands::plain;
    for c in [
        '\u{202A}',
        '\u{202B}',
        '\u{202D}',
        '\u{202E}',
        '\u{2066}',
        '\u{2069}',
        '\u{200B}',
        '\u{200D}',
        '\u{200E}',
        '\u{FEFF}',
        '\u{2028}',
        '\u{2029}',
        '\u{00AD}',
        '\u{E0041}',
    ] {
        let got = plain(&format!("a{c}b"));
        assert_eq!(got, format!("a\\u{{{:04X}}}b", c as u32));
    }
    assert_eq!(plain("é ü 日本"), "é ü 日本");
}

/// Each range of the hidden-character table (Unicode 16.0's Default_Ignorable_Code_Point, Cf, Zl,
/// Zp and U+2800), by its two ends, written here apart from the table: escaped as `\u{XXXX}`. The
/// characters just outside a few ranges print as they are.
#[test]
fn every_hidden_range_end_is_escaped() {
    use factoryctl::commands::plain;
    let ends: &[(u32, u32)] = &[
        (0x00AD, 0x00AD),
        (0x034F, 0x034F),
        (0x0600, 0x0605),
        (0x061C, 0x061C),
        (0x06DD, 0x06DD),
        (0x070F, 0x070F),
        (0x0890, 0x0891),
        (0x08E2, 0x08E2),
        (0x115F, 0x1160),
        (0x17B4, 0x17B5),
        (0x180B, 0x180F),
        (0x200B, 0x200F),
        (0x2028, 0x202E),
        (0x2060, 0x206F),
        (0x2800, 0x2800),
        (0x3164, 0x3164),
        (0xFE00, 0xFE0F),
        (0xFEFF, 0xFEFF),
        (0xFFA0, 0xFFA0),
        (0xFFF0, 0xFFFB),
        (0x110BD, 0x110BD),
        (0x110CD, 0x110CD),
        (0x13430, 0x1343F),
        (0x1BCA0, 0x1BCA3),
        (0x1D173, 0x1D17A),
        (0xE0000, 0xE0FFF),
        // ones inside the ranges named by the review: tags, the variation selectors supplement
        (0xE0041, 0xE0041),
        (0xE0100, 0xE01EF),
    ];
    let mut failures = Vec::new();
    for (lo, hi) in ends {
        for cp in [*lo, *hi] {
            // U+FFF0..FFF8 are unassigned but valid chars; every end here is a char.
            let Some(c) = char::from_u32(cp) else {
                failures.push(format!("U+{cp:04X} is no char"));
                continue;
            };
            let got = plain(&format!("a{c}b"));
            if got != format!("a\\u{{{cp:04X}}}b") {
                failures.push(format!("U+{cp:04X}: {got:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
    for visible in [
        '\u{00AC}', '\u{00AE}', '\u{2027}', '\u{202F}', '\u{FE10}', 'é', '日', 'а',
    ] {
        assert_eq!(plain(&format!("a{visible}b")), format!("a{visible}b"));
    }
}

/// An edit that adds a variation selector after a visible letter: escaped, said to differ only by
/// characters that are not seen, and where it first differs.
#[test]
fn a_variation_selector_edit_is_shown() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "Use the second design.", true)]);
    let gh = github(
        9,
        vec![comments_answer(
            vec![edited(
                11,
                Some("owner"),
                "Use\u{FE0F}\u{E0101} the second design.",
                Some("t"),
                &[("e1", Some("owner")), ("e2", Some("bot"))],
            )],
            vec![],
        )],
    );
    let (out, _) = fx.accept(&gh, Some("n\n"));
    assert!(out.contains("Use\\u{FE0F}\\u{E0101} the"), "{out}");
    assert!(
        out.contains("differ only by characters that are not seen"),
        "{out}"
    );
    assert!(
        out.contains("the texts first differ at character 3: recorded U+0055 U+0073 U+0065 U+0020")
            && out.contains("present U+0055 U+0073 U+0065 U+FE0F U+E0101"),
        "{out}"
    );
}

/// A character no table could call hidden, a Cyrillic look-alike (U+0430 for `a`): the texts
/// differ, so where they first differ is shown, by code point.
#[test]
fn a_look_alike_letter_is_shown() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "Use plan a.", true)]);
    let gh = github(
        9,
        vec![comments_answer(
            vec![edited(
                11,
                Some("owner"),
                "Use pl\u{0430}n a.",
                Some("t"),
                &[("e1", Some("owner")), ("e2", Some("bot"))],
            )],
            vec![],
        )],
    );
    let (out, _) = fx.accept(&gh, Some("n\n"));
    assert!(
        out.contains("the texts first differ at character 6:")
            && out.contains("recorded U+0020 U+0070 U+006C U+0061")
            && out.contains("present U+0020 U+0070 U+006C U+0430"),
        "{out}"
    );
    assert!(
        !out.contains("differ only by characters that are not seen"),
        "{out}"
    );
}

/// Two texts that differ in bytes but print alike (an ESC, shown as its Control Pictures symbol,
/// against that symbol itself): said so, with where they first differ.
#[test]
fn texts_that_print_alike_are_said_to() {
    let fx = Fx::new();
    fx.record(9, vec![known(11, "stop \u{241B} here", true)]);
    let gh = github(
        9,
        vec![comments_answer(
            vec![edited(
                11,
                Some("owner"),
                "stop \u{1b} here",
                Some("t"),
                &[("e1", Some("owner")), ("e2", Some("bot"))],
            )],
            vec![],
        )],
    );
    let (out, _) = fx.accept(&gh, Some("n\n"));
    assert!(
        out.contains("the two texts differ but print alike"),
        "{out}"
    );
    assert!(
        out.contains("recorded U+006F U+0070 U+0020 U+241B"),
        "{out}"
    );
    assert!(out.contains("present U+006F U+0070 U+0020 U+001B"), "{out}");
}

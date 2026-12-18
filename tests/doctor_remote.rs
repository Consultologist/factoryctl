//! doctor's build-user side, over the session socket (`doctor::remote::driver_rows`), through a
//! fake starter: the pending-request rule (no connection while an accept request is pending),
//! the root step's answer, the build user's lines, and the race where the reply is `accepted`.

mod common;

use factoryctl::commands::{ColorChoice, Style};
use factoryctl::doctor::remote::driver_rows;
use factoryctl::doctor::report::Report;
use factoryctl::session::{Body, Interrupt, SessionRun, SessionStarter, StartError};
use factoryctl::state::StatePaths;
use std::path::Path;

/// A starter whose doctor gives one fixed answer, or panics when there is none.
struct Fake(Option<Result<(Vec<String>, i32), String>>);

impl SessionStarter for Fake {
    fn session(
        &self,
        _: &str,
        _: &str,
        _: &Body,
        _: &Path,
        _: &dyn Fn() -> Option<Interrupt>,
        _now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        panic!("doctor never starts a session");
    }
    fn doctor(&self, build: &str) -> Result<(Vec<String>, i32), String> {
        match &self.0 {
            Some(a) => a.clone(),
            None => panic!("doctor connected for {build}, which it must not"),
        }
    }
}

/// The report's text and `failed()`, with a request written first when `request` is given.
fn rows(request: Option<&str>, fake: impl SessionStarter) -> (String, bool) {
    let t = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(t.path());
    let paths = StatePaths::for_build(&cfg);
    if let Some(body) = request {
        std::fs::create_dir_all(&paths.dir).unwrap();
        std::fs::write(paths.accept_config(), body).unwrap();
    }
    let mut buf = Vec::new();
    let failed = {
        let mut r = Report::new(&mut buf, Style::resolve(ColorChoice::Never, false, None));
        driver_rows(&cfg, &paths, &fake, &mut r);
        r.failed()
    };
    (String::from_utf8(buf).unwrap(), failed)
}

#[test]
fn pending_request_refuses_without_connecting() {
    let (out, failed) = rows(Some("nonce 0123456789abcdef0123456789abcdef\n"), Fake(None));
    assert!(failed);
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(
        out.starts_with("✗ session service: an accept request is pending ("),
        "{out}"
    );
    assert!(out.contains("accept-config"), "{out}");
    assert!(out.contains("rm "), "{out}");
}

#[test]
fn unreadable_request_refuses_without_connecting() {
    let (out, failed) = rows(Some("garbage\n"), Fake(None));
    assert!(failed);
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(
        out.starts_with("✗ session service: the accept request "),
        "{out}"
    );
    assert!(out.contains("; look at "), "{out}");
    assert!(out.trim_end().ends_with("accept-config"), "{out}");
    assert!(out.contains("then remove it with rm "), "{out}");
}

#[test]
fn ready_and_passing() {
    let (out, failed) = rows(None, Fake(Some(Ok((vec!["✓ claude login".into()], 0)))));
    assert!(!failed, "{out}");
    assert_eq!(
        out,
        "✓ session service: the root step answered ready (the template and the repositories \
         match the baseline)\n  ✓ claude login\n✓ build user's side\n"
    );
}

#[test]
fn ready_prints_build_user_lines() {
    let (out, failed) = rows(
        None,
        Fake(Some(Ok((
            vec!["✓ claude login".into(), "✗ gh login: x".into()],
            1,
        )))),
    );
    assert!(failed);
    assert_eq!(
        out,
        "✓ session service: the root step answered ready (the template and the repositories \
         match the baseline)\n  ✓ claude login\n  ✗ gh login: x\n✗ build user's side: exit 1; \
         fix what the lines above name\n"
    );
}

#[test]
fn refusal_names_reason() {
    let (out, failed) = rows(
        None,
        Fake(Some(Err(
            "the doctor request was refused: no baseline recorded".into(),
        ))),
    );
    assert!(failed);
    assert_eq!(
        out,
        "✗ session service: the root step refused: no baseline recorded; factoryctl accept \
         config m39 after checking the change, or fix what it names\n"
    );
}

#[test]
fn other_error_is_named() {
    let (out, failed) = rows(None, Fake(Some(Err("cannot connect to the socket".into()))));
    assert!(failed);
    assert_eq!(out, "✗ session service: cannot connect to the socket\n");
}

/// Review Focus 4: a request that appeared between the pending check and the connection is
/// spent by it; the reply names it, and the line is a ✗, never a ✓.
#[test]
fn accepted_race_is_a_failure() {
    let e = "the doctor connection accepted the pending accept request \
             0123456789abcdef0123456789abcdef (no change): the change is accepted, but the \
             driver's log does not show it; run factoryctl accept config m39 again if the next \
             session refuses";
    let (out, failed) = rows(None, Fake(Some(Err(e.into()))));
    assert!(failed);
    assert_eq!(out, format!("✗ session service: {e}\n"));
    assert!(!out.contains('✓'), "{out}");
}

/// A refusal reason from the root step reaches the terminal escaped.
#[test]
fn refusal_reason_is_escaped() {
    let (out, _) = rows(
        None,
        Fake(Some(Err(
            "the doctor request was refused: bad\x1b]0;x\x07".into()
        ))),
    );
    assert!(!out.as_bytes().contains(&0x1b), "{out:?}");
    assert!(out.contains("bad\\x1b]0;x\\x07"), "{out:?}");
}

/// A starter whose doctor answers with the root step's `unjournaled` note (0.3.0, #94).
struct Noted(Result<(Vec<String>, i32), String>, Option<String>);

impl SessionStarter for Noted {
    fn session(
        &self,
        _: &str,
        _: &str,
        _: &Body,
        _: &Path,
        _: &dyn Fn() -> Option<Interrupt>,
        _now: &dyn Fn() -> String,
    ) -> Result<SessionRun, StartError> {
        panic!("doctor never starts a session");
    }
    fn doctor(&self, _: &str) -> Result<(Vec<String>, i32), String> {
        panic!("doctor asks for the note too");
    }
    fn doctor_noted(&self, _: &str) -> factoryctl::session::DoctorNoted {
        (self.0.clone(), self.1.clone())
    }
}

/// The root step's decision on doctor's request not written to factoryctl's journal: a warning
/// row after the session service's, naming why and where to look; the rows go on as before.
#[test]
fn unjournaled_doctor_request_warns() {
    let (out, failed) = rows(
        None,
        Noted(
            Ok((vec!["✓ claude login".into()], 0)),
            Some("no journal socket at /run/systemd/journal.factoryctl/socket".into()),
        ),
    );
    assert!(!failed, "{out}");
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("✓ session service: "), "{out}");
    assert_eq!(
        lines[1],
        "! journal entry: the root step's decision on this doctor request was not written to \
         factoryctl's journal: no journal socket at /run/systemd/journal.factoryctl/socket; \
         sudo factoryctl doctor m39 checks the rows journal socket and journal settings"
    );
    assert_eq!(lines[2], "  ✓ claude login");
    // Without a note, no such row.
    let (out, _) = rows(None, Noted(Ok((vec![], 0)), None));
    assert!(!out.contains("journal entry"), "{out}");
}

mod common;

use factoryctl::commands::{ColorChoice, Style};

#[test]
fn style_resolve_table() {
    use ColorChoice::*;
    // (name, choice, terminal, NO_COLOR, colour)
    let rows = [
        ("auto on a terminal", Auto, true, None, true),
        ("auto piped", Auto, false, None, false),
        ("auto, NO_COLOR=1", Auto, true, Some("1"), false),
        ("auto, NO_COLOR empty", Auto, true, Some(""), true),
        ("always piped", Always, false, None, true),
        ("always, NO_COLOR=1", Always, false, Some("1"), true),
        ("never on a terminal", Never, true, None, false),
    ];
    for (name, choice, tty, no_color, want) in rows {
        assert_eq!(
            Style::resolve(choice, tty, no_color).color,
            want,
            "row {name}"
        );
    }
}

#[test]
fn style_paints_only_when_on() {
    assert_eq!(Style { color: false }.red("x"), "x");
    assert_eq!(Style { color: true }.red("x"), "\x1b[31mx\x1b[0m");
}

// ---- the commands that change state ----

use factoryctl::commands::{Env, accept, grant, stop, stop::StopCmd};
use factoryctl::config::BuildConfig;
use factoryctl::driver::ConfigMeta;
use factoryctl::events::{Event, read_events};
use factoryctl::notify::Notifier;
use factoryctl::state::{
    Counts, DriverStatus, Mode, RunLock, StatePaths, Stop, StopMode, read_stop, write_stop,
};
use std::io;
use std::path::Path;
use std::sync::Mutex;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const DRIVER_UID: u32 = 1001;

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

#[derive(Default)]
struct Rec {
    sent: Mutex<Vec<(String, String)>>,
    fail: bool,
}

impl Notifier for Rec {
    fn notify(&self, title: &str, message: &str) -> Result<(), String> {
        self.sent
            .lock()
            .unwrap()
            .push((title.to_string(), message.to_string()));
        if self.fail {
            Err("no network".into())
        } else {
            Ok(())
        }
    }
}

struct Fx {
    /// Keeps the temporary folder alive.
    _tmp: tempfile::TempDir,
    cfg: BuildConfig,
    paths: StatePaths,
    lock_dir: std::path::PathBuf,
    /// The server lock (choice 3, #80), as the package makes it, the test user's.
    server_lock: std::path::PathBuf,
    meta: Meta,
    notifier: Rec,
    now: OffsetDateTime,
}

impl Fx {
    fn new() -> Fx {
        Fx::with_notifier(Rec::default())
    }
    fn with_notifier(notifier: Rec) -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let mut cfg = common::fixture_build(tmp.path());
        cfg.state = tmp.path().join("state");
        let paths = StatePaths::for_build(&cfg);
        let lock_dir = tmp.path().join("run");
        let server_lock = common::server_lock_in(tmp.path());
        Fx {
            _tmp: tmp,
            cfg,
            paths,
            lock_dir,
            server_lock,
            meta: Meta {
                current: DRIVER_UID,
            },
            notifier,
            now: OffsetDateTime::parse("2026-11-23T12:00:00Z", &Rfc3339).unwrap(),
        }
    }
    fn env(&self) -> Env<'_> {
        Env {
            cfg: &self.cfg,
            paths: &self.paths,
            meta: &self.meta,
            lock_dir: &self.lock_dir,
            notifier: &self.notifier,
            now: self.now,
            server_lock: common::server_lock_at(&self.server_lock),
        }
    }
    fn events(&self) -> Vec<factoryctl::events::Envelope> {
        read_events(&self.paths.driver_log())
            .map(|(e, _)| e)
            .unwrap_or_default()
    }
}

const PLAIN: Style = Style { color: false };

fn stop_out(fx: &Fx, cmd: StopCmd, confirm: accept::Confirm) -> Result<String, String> {
    let mut out = Vec::new();
    stop::run(
        &fx.env(),
        &FakeGh::new(),
        cmd,
        None,
        confirm,
        PLAIN,
        &mut out,
    )?;
    Ok(String::from_utf8(out).unwrap())
}

/// A "y" typed at the terminal.
fn yes() -> accept::Confirm<'static> {
    accept::Confirm::Ask(Box::leak(Box::new("y\n".as_bytes())))
}

const NO_DRIVER_ASKS: &str = "No driver of build m39 is running now: a stop set now ends your \
                              next run before it starts. Set the stop anyway? [y/N] ";

#[test]
fn stop_with_no_driver_asks_and_y_sets_it() {
    for (cmd, mode) in [
        (StopCmd::Session, StopMode::Session),
        (StopCmd::Area, StopMode::Area),
        (StopCmd::Abort, StopMode::Abort),
    ] {
        for answer in ["y\n", "Y\n", " yes \n", "YES"] {
            let fx = Fx::new();
            let mut input = answer.as_bytes();
            let text = stop_out(&fx, cmd, accept::Confirm::Ask(&mut input)).unwrap();
            assert!(
                text.starts_with(NO_DRIVER_ASKS),
                "{cmd:?} {answer:?}: {text}"
            );
            assert!(
                text.contains(
                    "`run` refuses to start while a stop file exists; withdraw it with \
                     `factoryctl stop clear m39`."
                ),
                "{cmd:?} {answer:?}: {text}"
            );
            assert_eq!(
                read_stop(&fx.paths).unwrap(),
                Some(Stop::from(mode)),
                "{cmd:?} {answer:?}"
            );
        }
    }
}

#[test]
fn stop_with_no_driver_no_sets_nothing() {
    for cmd in [StopCmd::Session, StopCmd::Area, StopCmd::Abort] {
        for answer in ["n\n", "\n", "", "no\n", "yy\n"] {
            let fx = Fx::new();
            let mut input = answer.as_bytes();
            let mut out = Vec::new();
            let err = stop::run(
                &fx.env(),
                &FakeGh::new(),
                cmd,
                None,
                accept::Confirm::Ask(&mut input),
                PLAIN,
                &mut out,
            )
            .unwrap_err();
            assert_eq!(err, "not set: no stop was written", "{cmd:?} {answer:?}");
            assert_eq!(String::from_utf8(out).unwrap(), NO_DRIVER_ASKS);
            assert!(
                !fx.paths.dir.exists(),
                "{cmd:?} {answer:?}: nothing was created"
            );
            assert_eq!(read_stop(&fx.paths).unwrap(), None);
        }
    }
}

#[test]
fn stop_with_no_driver_no_terminal_sets_nothing() {
    for cmd in [StopCmd::Session, StopCmd::Area, StopCmd::Abort] {
        let fx = Fx::new();
        let mut out = Vec::new();
        let err = stop::run(
            &fx.env(),
            &FakeGh::new(),
            cmd,
            None,
            accept::Confirm::NoTerminal,
            PLAIN,
            &mut out,
        )
        .unwrap_err();
        assert_eq!(
            err,
            format!(
                "a stop with no driver running is set only on confirmation at a terminal: run \
                 `factoryctl stop {} m39` on a terminal; no stop was written",
                cmd.word()
            )
        );
        assert!(out.is_empty(), "{cmd:?}");
        assert!(!fx.paths.stop().exists(), "{cmd:?}");
    }
}

#[test]
fn stop_with_a_driver_running_asks_nothing() {
    for (cmd, mode) in [
        (StopCmd::Session, StopMode::Session),
        (StopCmd::Area, StopMode::Area),
        (StopCmd::Abort, StopMode::Abort),
    ] {
        let fx = Fx::new();
        let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
        // No terminal and no answer: a running driver needs neither.
        let text = stop_out(&fx, cmd, accept::Confirm::NoTerminal).unwrap();
        assert!(!text.contains("[y/N]"), "{cmd:?}: {text}");
        assert!(
            text.starts_with(&format!("Stop {} set for build m39", mode.as_str())),
            "{text}"
        );
        assert!(
            text.contains("Withdraw it with `factoryctl stop clear m39`."),
            "{cmd:?}: {text}"
        );
        assert_eq!(
            read_stop(&fx.paths).unwrap(),
            Some(Stop::from(mode)),
            "{cmd:?}"
        );
        // And an answer given is never read.
        let mut input: &[u8] = b"n\n";
        stop_out(&fx, cmd, accept::Confirm::Ask(&mut input)).unwrap();
        assert_eq!(input, b"n\n", "{cmd:?}: the answer was read");
    }
}

fn grant_out(fx: &Fx, area: &str, n: u32) -> (Result<(), String>, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let r = grant::sessions(&fx.env(), area, n, &mut out, &mut err);
    (
        r,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

#[test]
fn stop_modes_print_when() {
    let rows = [
        (
            StopCmd::Session,
            StopMode::Session,
            "when the running session ends",
        ),
        (
            StopCmd::Area,
            StopMode::Area,
            "once the current area is merged",
        ),
    ];
    for (cmd, mode, words) in rows {
        let fx = Fx::new();
        let text = stop_out(&fx, cmd, yes()).unwrap();
        assert!(text.contains(words), "row {cmd:?}: {text}");
        assert_eq!(
            read_stop(&fx.paths).unwrap(),
            Some(Stop::from(mode)),
            "row {cmd:?}"
        );
    }
}

#[test]
fn stop_abort_prints_what_it_does() {
    let fx = Fx::new();
    let text = stop_out(&fx, StopCmd::Abort, yes()).unwrap();
    assert!(
        text.contains(
            "The running session is ended now, then the driver stops. Only the task in progress \
             is lost; the next run resumes from what was pushed."
        ),
        "{text}"
    );
    assert_eq!(
        read_stop(&fx.paths).unwrap(),
        Some(Stop::from(StopMode::Abort))
    );
    let status = stop_out(&fx, StopCmd::Status, accept::Confirm::NoTerminal).unwrap();
    assert!(status.contains("Stop: abort pending"), "{status}");
    let text = stop_out(&fx, StopCmd::Clear, accept::Confirm::NoTerminal).unwrap();
    assert!(
        text.contains("The abort stop of build m39 is withdrawn"),
        "{text}"
    );
}

#[test]
fn stop_replaces_mode_and_clear_withdraws() {
    let fx = Fx::new();
    stop_out(&fx, StopCmd::Session, yes()).unwrap();
    stop_out(&fx, StopCmd::Area, yes()).unwrap();
    assert_eq!(
        read_stop(&fx.paths).unwrap(),
        Some(Stop::from(StopMode::Area))
    );
    let text = stop_out(&fx, StopCmd::Clear, accept::Confirm::NoTerminal).unwrap();
    assert!(text.contains("withdrawn"), "{text}");
    assert_eq!(read_stop(&fx.paths).unwrap(), None);
}

#[test]
fn stop_clear_with_nothing_pending_says_so() {
    let fx = Fx::new();
    let text = stop_out(&fx, StopCmd::Clear, accept::Confirm::NoTerminal).unwrap();
    assert!(text.contains("No stop is pending"), "{text}");
}

#[test]
fn stop_status_shows_stop_and_lock() {
    let fx = Fx::new();
    let text = stop_out(&fx, StopCmd::Status, accept::Confirm::NoTerminal).unwrap();
    assert!(
        text.contains("Stop: none") && text.contains("Driver: not running"),
        "{text}"
    );
    assert!(!fx.paths.stop().exists(), "status changes nothing");

    stop_out(&fx, StopCmd::Area, yes()).unwrap();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    fx.paths.ensure().unwrap();
    DriverStatus {
        run: "2026-11-23T10:00:00Z".into(),
        mode: Mode::Background,
        area: Some("03".into()),
        session: Some(2),
        session_started: None,
        last_exit: None,
        waiting: None,
        wait_until: None,
    }
    .write(&fx.paths)
    .unwrap();
    let text = stop_out(&fx, StopCmd::Status, accept::Confirm::NoTerminal).unwrap();
    assert!(text.contains("Stop: area pending"), "{text}");
    assert!(text.contains("Driver: running"), "{text}");
    assert!(text.contains("area 03, session 2"), "{text}");
}

#[test]
fn no_color_respected() {
    let fx = Fx::new();
    stop_out(&fx, StopCmd::Area, yes()).unwrap();
    let run = |style: Style| {
        let mut out = Vec::new();
        stop::run(
            &fx.env(),
            &FakeGh::new(),
            StopCmd::Status,
            None,
            accept::Confirm::NoTerminal,
            style,
            &mut out,
        )
        .unwrap();
        String::from_utf8(out).unwrap()
    };
    let no = run(Style::resolve(ColorChoice::Auto, true, Some("1")));
    assert!(!no.contains('\x1b'), "NO_COLOR=1: {no:?}");
    let yes = run(Style::resolve(ColorChoice::Auto, true, None));
    assert!(yes.contains('\x1b'), "terminal, NO_COLOR unset: {yes:?}");
}

#[test]
fn state_commands_need_the_driver_user() {
    let mut fx = Fx::new();
    fx.meta.current = 0;
    let err = stop_out(&fx, StopCmd::Session, accept::Confirm::NoTerminal).unwrap_err();
    assert!(
        err.contains("sudo -u driver factoryctl stop session m39"),
        "{err}"
    );
    let (r, _, _) = grant_out(&fx, "03", 2);
    assert!(
        r.unwrap_err()
            .contains("sudo -u driver factoryctl grant sessions m39 03 --count 2")
    );
    let mut out = Vec::new();
    let mut err = Vec::new();
    let e = accept_config(&fx, &mut out, &mut err).unwrap_err();
    assert!(
        e.contains("sudo -u driver factoryctl accept config m39"),
        "{e}"
    );
    assert!(!fx.paths.dir.exists(), "nothing was touched");
}

#[test]
fn grant_adds() {
    let fx = Fx::new();
    let (r, out, _) = grant_out(&fx, "03", 2);
    r.unwrap();
    assert!(out.contains("2 more sessions"), "{out}");
    grant_out(&fx, "03", 3).0.unwrap();
    assert_eq!(Counts::load(&fx.paths).unwrap().granted("03"), 5);
    assert_eq!(Counts::load(&fx.paths).unwrap().granted("04"), 0);
}

#[test]
fn grant_refuses_unknown_area() {
    let fx = Fx::new();
    let (r, _, _) = grant_out(&fx, "99", 2);
    assert!(r.unwrap_err().contains("no area 99"));
    assert!(!fx.paths.counts().exists());
    assert!(fx.events().is_empty());
}

#[test]
fn grant_refuses_zero() {
    let fx = Fx::new();
    let (r, _, _) = grant_out(&fx, "03", 0);
    assert!(r.unwrap_err().contains("positive"));
    assert!(!fx.paths.counts().exists());
    assert!(fx.events().is_empty());
}

#[test]
fn grant_logs_event() {
    let fx = Fx::new();
    grant_out(&fx, "03", 2).0.unwrap();
    let events = fx.events();
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].event,
        Event::SessionsGranted {
            area: "03".into(),
            count: 2
        }
    );
    // No driver runs: the run is the command's own time.
    assert_eq!(events[0].run, "2026-11-23T12:00:00Z");
    assert_eq!(events[0].time, "2026-11-23T12:00:00Z");
    let sent = fx.notifier.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "notified");
    assert!(
        sent[0].1.contains("area 03: 2 more sessions granted"),
        "{sent:?}"
    );
}

fn grant_wait_out(fx: &Fx, area: &str, hours: u32) -> (Result<(), String>, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let r = grant::wait(&fx.env(), area, hours, &mut out, &mut err);
    (
        r,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

/// `grant wait` (0.2.0, Task 11): as the driver user, as `grant sessions`; 1 to 720 hours,
/// added as minutes to the area's `wait_granted_minutes`; it leaves the sessions alone, and
/// `grant sessions` leaves the waiting alone.
#[test]
fn grant_wait_rows() {
    // The wrong user: refused, naming the command to run, nothing touched.
    let mut fx = Fx::new();
    fx.meta.current = 0;
    let (r, _, _) = grant_wait_out(&fx, "03", 2);
    assert!(
        r.unwrap_err()
            .contains("sudo -u driver factoryctl grant wait m39 03 --hours 2")
    );
    assert!(!fx.paths.dir.exists());
    // The hours' limits and an unknown area.
    let fx = Fx::new();
    for h in [0, 721] {
        let (r, _, _) = grant_wait_out(&fx, "03", h);
        assert!(r.unwrap_err().contains("1 to 720"), "{h}");
    }
    let (r, _, _) = grant_wait_out(&fx, "99", 2);
    assert!(r.unwrap_err().contains("no area 99"));
    assert!(!fx.paths.counts().exists());
    assert!(fx.events().is_empty());
    // 1 and 720 accepted, added as minutes.
    let (r, out, _) = grant_wait_out(&fx, "03", 1);
    r.unwrap();
    assert!(out.contains("1 more hours"), "{out}");
    grant_wait_out(&fx, "03", 720).0.unwrap();
    let c = Counts::load(&fx.paths).unwrap();
    assert_eq!(c.wait_granted_minutes("03"), 721 * 60);
    assert_eq!(c.wait_left("03", 192), (192 + 721) * 60);
    assert_eq!((c.granted("03"), c.used("03")), (0, 0), "no session given");
    assert_eq!(
        fx.events().last().unwrap().event,
        Event::WaitGranted {
            area: "03".into(),
            hours: 720
        }
    );
    assert!(
        fx.notifier
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|(_, m)| m.contains("area 03: 720 more hours of waiting on limits granted"))
    );
    // `grant sessions` leaves the waiting as it was.
    grant_out(&fx, "03", 2).0.unwrap();
    let c = Counts::load(&fx.paths).unwrap();
    assert_eq!(c.wait_granted_minutes("03"), 721 * 60);
    assert_eq!(c.granted("03"), 2);
}

#[test]
fn event_run_is_the_running_drivers_run() {
    let fx = Fx::new();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    fx.paths.ensure().unwrap();
    DriverStatus {
        run: "2026-11-23T10:00:00Z".into(),
        mode: Mode::Foreground,
        area: None,
        session: None,
        session_started: None,
        last_exit: None,
        waiting: None,
        wait_until: None,
    }
    .write(&fx.paths)
    .unwrap();
    grant_out(&fx, "03", 1).0.unwrap();
    assert_eq!(fx.events()[0].run, "2026-11-23T10:00:00Z");
    assert_eq!(fx.events()[0].time, "2026-11-23T12:00:00Z");
}

#[test]
fn failed_notification_is_a_warning_not_a_failure() {
    let fx = Fx::with_notifier(Rec {
        fail: true,
        ..Rec::default()
    });
    let (r, _, err) = grant_out(&fx, "03", 1);
    r.unwrap();
    assert!(err.contains("the notification failed: no network"), "{err}");
    assert_eq!(Counts::load(&fx.paths).unwrap().granted("03"), 1);
    assert_eq!(fx.events().len(), 1);
}

#[test]
fn accept_writes_request() {
    let fx = Fx::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    accept_config(&fx, &mut out, &mut err).unwrap();
    assert!(fx.paths.accept_config().exists());
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("at the next session"), "{out}");
}

/// The request holds one line `nonce <32 lowercase hex>`, fresh at every call, so a leftover
/// request can never pass for a later one.
#[test]
fn accept_writes_a_nonce() {
    let fx = Fx::new();
    let mut nonces = Vec::new();
    for _ in 0..2 {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        accept_config(&fx, &mut out, &mut err).unwrap();
        let text = std::fs::read_to_string(fx.paths.accept_config()).unwrap();
        let hex = text
            .strip_prefix("nonce ")
            .and_then(|t| t.strip_suffix('\n'))
            .unwrap_or_else(|| panic!("not `nonce <hex>`: {text:?}"));
        assert_eq!(hex.len(), 32, "{text:?}");
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{text:?}"
        );
        assert_eq!(
            factoryctl::state::read_accept_request(&fx.paths.accept_config()).unwrap(),
            Some(factoryctl::state::AcceptRequest {
                nonce: hex.to_string(),
                staged: None
            })
        );
        nonces.push(hex.to_string());
    }
    assert_ne!(nonces[0], nonces[1]);
}

#[test]
fn accept_logs_event() {
    let fx = Fx::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    accept_config(&fx, &mut out, &mut err).unwrap();
    let events = fx.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, Event::ConfigAcceptRequested {});
    assert_eq!(fx.notifier.sent.lock().unwrap().len(), 1);
}

/// `driver.json` showing a running session of area 07 (or none), from a run in the background.
fn status_with_session(fx: &Fx, session: Option<u32>) {
    fx.paths.ensure().unwrap();
    DriverStatus {
        run: "2026-11-23T11:00:00Z".into(),
        mode: Mode::Background,
        area: Some("07".into()),
        session,
        session_started: session.map(|_| "2026-11-23T11:30:00Z".to_string()),
        last_exit: None,
        waiting: None,
        wait_until: None,
    }
    .write(&fx.paths)
    .unwrap();
}

/// `accept config` is refused while a session runs (`driver.json` shows one and the run lock
/// is held): a request given then would be withdrawn when the session ends. Exit 1, nothing
/// written. With no session shown, or with the lock free (a stale `driver.json`), it is
/// accepted.
#[test]
fn accept_refused_while_a_session_runs() {
    // (name, the session shown, the lock held, refused)
    let rows = [
        ("a session, the lock held", Some(2), true, true),
        ("no session, the lock held", None, true, false),
        ("a session, the lock free", Some(2), false, false),
    ];
    for (name, session, held, refused) in rows {
        let fx = Fx::new();
        status_with_session(&fx, session);
        let _lock = held.then(|| RunLock::acquire_in(&fx.lock_dir, "m39").unwrap());
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let got = accept_config(&fx, &mut out, &mut err);
        if refused {
            let e = got.unwrap_err();
            assert_eq!(
                e,
                "a session of build m39 is running; a request given now would be withdrawn when \
                 it ends. Give `factoryctl accept config m39` after it ends, or after \
                 `factoryctl stop session m39`.",
                "row {name}"
            );
            assert!(!fx.paths.accept_config().exists(), "row {name}");
            assert!(fx.events().is_empty(), "row {name}");
            assert!(fx.notifier.sent.lock().unwrap().is_empty(), "row {name}");
        } else {
            got.unwrap();
            assert!(fx.paths.accept_config().exists(), "row {name}");
            assert_eq!(fx.events().len(), 1, "row {name}");
        }
    }
}

/// A `driver.json` that cannot be read while the lock is held: whether a session runs cannot be
/// told, so `accept config` refuses (fails closed) and writes nothing.
#[test]
fn accept_refused_when_driver_json_cannot_be_read_under_the_lock() {
    let fx = Fx::new();
    fx.paths.ensure().unwrap();
    std::fs::write(fx.paths.status(), "not json").unwrap();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let e = accept_config(&fx, &mut out, &mut err).unwrap_err();
    assert!(e.contains("driver.json"), "{e}");
    assert!(!fx.paths.accept_config().exists());
    assert!(fx.events().is_empty());
}

/// `accept config` with no staged copy (none is made here), with no terminal.
fn accept_config(fx: &Fx, out: &mut Vec<u8>, err: &mut Vec<u8>) -> Result<(), String> {
    let template = fx._tmp.path().join("etc/templates/m39");
    let staging = accept::Staging {
        template: &template,
        above_stop: fx._tmp.path(),
        staged_owner: nix::unistd::geteuid().as_raw(),
    };
    accept::config(&fx.env(), &staging, accept::Confirm::NoTerminal, out, err)
}

// ---- the commands that read ----

use factoryctl::commands::{list, log, rulings, status, watch};
use factoryctl::events::{EventLog, RunEndReason};
use factoryctl::gate::run::Clock;
use factoryctl::github::Method;
use factoryctl::github::fake::FakeGh;
use serde_json::{Value, json};
use std::cell::Cell;
use std::time::Duration;

/// A clock whose `sleep` runs a script: what happens while a follow waits.
struct ScriptClock {
    n: Cell<usize>,
    on_sleep: Box<dyn Fn(usize)>,
}

impl ScriptClock {
    fn new(on_sleep: impl Fn(usize) + 'static) -> ScriptClock {
        ScriptClock {
            n: Cell::new(0),
            on_sleep: Box::new(on_sleep),
        }
    }
    fn sleeps(&self) -> usize {
        self.n.get()
    }
}

impl Clock for ScriptClock {
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::parse("2026-11-23T12:00:00Z", &Rfc3339).unwrap()
    }
    fn sleep(&self, _d: Duration) {
        let n = self.n.get() + 1;
        self.n.set(n);
        (self.on_sleep)(n);
    }
}

fn at(s: &str) -> OffsetDateTime {
    OffsetDateTime::parse(s, &Rfc3339).unwrap()
}

fn started(areas: &[&str]) -> Event {
    Event::RunStarted {
        version: "0.1.0".into(),
        from_area: areas[0].into(),
        areas: areas.iter().map(|a| a.to_string()).collect(),
    }
}

fn built(area: &str, pr: u64) -> Event {
    Event::AreaBuilt {
        area: area.into(),
        pr,
        merge_sha: "abc1234".into(),
        head_sha: "def5678".into(),
        pins: vec![],
        pins_unknown: false,
        pins_refused: false,
        totals: None,
    }
}

/// Appends events to the build's `driver.log`, one run starting at `run`.
fn write_events(fx: &Fx, run: &str, events: Vec<(&str, Event)>) {
    let log = EventLog::open(&fx.paths, &fx.cfg.name, at(run)).unwrap();
    for (t, e) in events {
        log.write_at(at(t), e).unwrap();
    }
}

fn string(out: Vec<u8>) -> String {
    String::from_utf8(out).unwrap()
}

fn log_show(fx: &Fx, lines: usize) -> (String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    log::run(&fx.paths, "tester", lines, None, &mut out, &mut err).unwrap();
    (string(out), string(err))
}

#[test]
fn log_show_last_n() {
    let fx = Fx::new();
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![
            ("2026-11-23T08:00:00Z", started(&["00", "01"])),
            ("2026-11-23T09:00:00Z", built("00", 12)),
            ("2026-11-23T10:00:00Z", built("01", 13)),
        ],
    );
    let (out, _) = log_show(&fx, 2);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert!(lines[0].contains("area 00: built, PR #12"), "{out}");
    assert!(lines[1].contains("area 01: built, PR #13"), "{out}");
    let (all, _) = log_show(&fx, 20);
    assert_eq!(all.lines().count(), 3, "{all}");
}

#[test]
fn log_show_skips_lines_it_does_not_know_and_says_so() {
    let fx = Fx::new();
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![("2026-11-23T09:00:00Z", built("00", 12))],
    );
    let mut text = std::fs::read_to_string(fx.paths.driver_log()).unwrap();
    text.push_str("not json\n{\"format\":2,\"event\":\"x\"}\n");
    std::fs::write(fx.paths.driver_log(), text).unwrap();
    let (out, err) = log_show(&fx, 20);
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(err.contains("2 lines"), "{err}");
}

#[test]
fn log_follow_prints_new_lines() {
    let fx = Fx::new();
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![("2026-11-23T08:00:00Z", started(&["00", "01"]))],
    );
    let paths = fx.paths.clone();
    let cfg_name = fx.cfg.name.clone();
    let clock = ScriptClock::new(move |n| {
        if n == 1 {
            let log = EventLog::open(&paths, &cfg_name, at("2026-11-23T08:00:00Z")).unwrap();
            log.write_at(at("2026-11-23T09:00:00Z"), built("00", 12))
                .unwrap();
            log.write_at(at("2026-11-23T10:00:00Z"), built("01", 13))
                .unwrap();
        }
    });
    let (mut out, mut err) = (Vec::new(), Vec::new());
    log::run(
        &fx.paths,
        "tester",
        20,
        Some((&clock, &|| clock.sleeps() >= 2)),
        &mut out,
        &mut err,
    )
    .unwrap();
    let out = string(out);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out}");
    assert!(lines[0].contains("run started"), "{out}");
    assert!(
        lines[1].contains("PR #12") && lines[2].contains("PR #13"),
        "{out}"
    );
}

const ASSISTANT: &str = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Reading the plan."},{"type":"tool_use","name":"Bash","input":{"command":"cargo test","description":"run tests"}}]}}"#;
const EDIT: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"src/a.rs","old_string":"x"}}]}}"#;
const OTHER: &str =
    r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#;

fn write_session_log(fx: &Fx, area: &str, stamp: &str, lines: &[&str]) -> std::path::PathBuf {
    fx.paths.ensure().unwrap();
    let path = fx.paths.logs().join(format!("area-{area}-{stamp}.jsonl"));
    let mut text = lines.join("\n");
    text.push('\n');
    std::fs::write(&path, text).unwrap();
    path
}

fn watch_out(fx: &Fx, mode: watch::WatchMode, area: Option<&str>) -> String {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let clock = ScriptClock::new(|_| {});
    watch::run(
        &fx.paths,
        "tester",
        mode,
        false,
        area,
        &clock,
        &|| clock.sleeps() >= 1,
        &mut out,
        &mut err,
    )
    .unwrap();
    string(out)
}

#[test]
fn watch_text_renders_tool_calls() {
    let fx = Fx::new();
    write_session_log(
        &fx,
        "00",
        "20261123T080000Z",
        &[
            ASSISTANT,
            "error: something on stderr",
            OTHER,
            EDIT,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Task","input":{"prompt":"look around"}}]}}"#,
        ],
    );
    let out = watch_out(&fx, watch::WatchMode::Text, None);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        vec![
            "Reading the plan.",
            "→ Bash: cargo test",
            "→ Edit: src/a.rs",
            "→ Task: look around",
        ],
        "{out}"
    );
}

#[test]
fn watch_raw_prints_lines_as_they_are() {
    let fx = Fx::new();
    write_session_log(
        &fx,
        "00",
        "20261123T080000Z",
        &[ASSISTANT, "not json", OTHER],
    );
    let out = watch_out(&fx, watch::WatchMode::Raw, None);
    assert_eq!(out, format!("{ASSISTANT}\nnot json\n{OTHER}\n"));
}

#[test]
fn watch_starts_with_the_last_20_entries_and_filters_by_area() {
    let fx = Fx::new();
    let many: Vec<String> = (0..30)
        .map(|i| {
            format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"line {i}"}}]}}}}"#
            )
        })
        .collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    write_session_log(&fx, "00", "20261123T080000Z", &refs);
    write_session_log(&fx, "01", "20261123T070000Z", &[EDIT]);
    // The newest of area 00, though area 01's log exists; area 01's is older anyway.
    let out = watch_out(&fx, watch::WatchMode::Text, Some("00"));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 20, "{out}");
    assert_eq!(lines[0], "line 10");
    assert_eq!(lines[19], "line 29");
    let out = watch_out(&fx, watch::WatchMode::Text, Some("01"));
    assert_eq!(out, "→ Edit: src/a.rs\n");
}

#[test]
fn watch_switches_logs() {
    let fx = Fx::new();
    write_session_log(&fx, "00", "20261123T080000Z", &[EDIT]);
    let logs = fx.paths.logs();
    let clock = ScriptClock::new(move |n| {
        use std::io::Write;
        if n == 1 {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(logs.join("area-00-20261123T080000Z.jsonl"))
                .unwrap();
            writeln!(f, "{ASSISTANT}").unwrap();
        }
        if n == 2 {
            std::fs::write(
                logs.join("area-01-20261123T090000Z.jsonl"),
                format!("{EDIT}\n"),
            )
            .unwrap();
        }
    });
    let (mut out, mut err) = (Vec::new(), Vec::new());
    watch::run(
        &fx.paths,
        "tester",
        watch::WatchMode::Text,
        false,
        None,
        &clock,
        &|| clock.sleeps() >= 4,
        &mut out,
        &mut err,
    )
    .unwrap();
    let out = string(out);
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        vec![
            "→ Edit: src/a.rs",
            "Reading the plan.",
            "→ Bash: cargo test",
            "=== area-01-20261123T090000Z.jsonl ===",
            "→ Edit: src/a.rs",
        ],
        "{out}"
    );
}

fn events_out(fx: &Fx) -> String {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let clock = ScriptClock::new(|_| {});
    log::events(
        &fx.paths,
        "tester",
        &clock,
        &|| clock.sleeps() >= 1,
        &mut out,
        &mut err,
    )
    .unwrap();
    string(out)
}

#[test]
fn events_passes_json_through() {
    let fx = Fx::new();
    write_events(
        &fx,
        "2026-11-22T08:00:00Z",
        vec![
            ("2026-11-22T08:00:00Z", started(&["00"])),
            (
                "2026-11-22T09:00:00Z",
                Event::RunEnded {
                    exit_code: 0,
                    reason: RunEndReason::Built,
                    detail: String::new(),
                    totals: None,
                    after: None,
                },
            ),
        ],
    );
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![
            ("2026-11-23T08:00:00Z", started(&["01"])),
            ("2026-11-23T09:00:00Z", built("01", 13)),
        ],
    );
    let all = std::fs::read_to_string(fx.paths.driver_log()).unwrap();
    let expected: Vec<&str> = all.lines().skip(2).collect();
    let out = events_out(&fx);
    assert_eq!(out.lines().collect::<Vec<_>>(), expected, "{out}");
    for l in out.lines() {
        let v: Value = serde_json::from_str(l).unwrap();
        assert_eq!(v["format"], 1);
    }
}

#[test]
fn events_current_run_may_be_an_ended_only_run() {
    let fx = Fx::new();
    write_events(
        &fx,
        "2026-11-22T08:00:00Z",
        vec![("2026-11-22T08:00:00Z", started(&["00"]))],
    );
    // A later run that could not make its state folder: run_ended with no run_started.
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![(
            "2026-11-23T08:00:00Z",
            Event::RunEnded {
                exit_code: 5,
                reason: RunEndReason::Setup,
                detail: String::new(),
                totals: None,
                after: None,
            },
        )],
    );
    let out = events_out(&fx);
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(out.contains("\"run_ended\""), "{out}");
    // An older ended-only run before a run_started is not the current run.
    let fx = Fx::new();
    write_events(
        &fx,
        "2026-11-21T08:00:00Z",
        vec![(
            "2026-11-21T08:00:00Z",
            Event::RunEnded {
                exit_code: 5,
                reason: RunEndReason::Setup,
                detail: String::new(),
                totals: None,
                after: None,
            },
        )],
    );
    write_events(
        &fx,
        "2026-11-22T08:00:00Z",
        vec![("2026-11-22T08:00:00Z", started(&["00"]))],
    );
    let out = events_out(&fx);
    assert_eq!(out.lines().count(), 1, "{out}");
    assert!(out.contains("\"run_started\""), "{out}");
}

#[test]
fn log_without_a_file_says_so_and_unreadable_says_whose() {
    let fx = Fx::new();
    let (out, err) = log_show(&fx, 20);
    assert!(
        out.is_empty() && err.contains("no events yet"),
        "{out} {err}"
    );
}

#[test]
fn unreadable_state_says_not_readable_as_the_user() {
    use std::os::unix::fs::PermissionsExt;
    if nix::unistd::getuid().is_root() {
        eprintln!("unreadable_state_says_not_readable_as_the_user: skipped as root: root reads it");
        return;
    }
    let fx = list_fx();
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![("2026-11-23T08:00:00Z", started(&["00"]))],
    );
    std::fs::set_permissions(&fx.paths.dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (out, err) = log_show(&fx, 20);
    let mut list_out = Vec::new();
    list::run(
        &fx.cfg_dir(),
        &|_| Ok(fx.lock_dir.clone()),
        common::server_lock_at(&fx.server_lock),
        "tester",
        false,
        PLAIN,
        &mut list_out,
    )
    .unwrap();
    let json_status = status_json(&fx, FakeGh::new());
    std::fs::set_permissions(&fx.paths.dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        out.is_empty() && err.contains("not readable as tester"),
        "{out} {err}"
    );
    let list_out = string(list_out);
    assert!(
        list_out.contains("last exit: not readable as tester"),
        "{list_out}"
    );
    assert!(
        list_out.contains("stop: not readable as tester"),
        "{list_out}"
    );
    let unreadable = &json_status["driver"]["unreadable"];
    assert_eq!(
        unreadable["stop"], "not readable as tester",
        "{json_status}"
    );
    assert_eq!(json_status["driver"]["grants"], Value::Null);
}

// ---- list ----

impl Fx {
    fn root(&self) -> std::path::PathBuf {
        self._tmp.path().to_path_buf()
    }
    fn cfg_dir(&self) -> std::path::PathBuf {
        self._tmp.path().join("etc")
    }
}

/// A fixture whose state folder is the one `list` finds by loading the config from disk.
fn list_fx() -> Fx {
    let mut fx = Fx::new();
    fx.cfg = common::fixture_build(&fx.root());
    fx.paths = StatePaths::for_build(&fx.cfg);
    fx
}

fn list_out(fx: &Fx, json: bool) -> String {
    let mut out = Vec::new();
    list::run(
        &fx.cfg_dir(),
        &|_| Ok(fx.lock_dir.clone()),
        common::server_lock_at(&fx.server_lock),
        "tester",
        json,
        PLAIN,
        &mut out,
    )
    .unwrap();
    string(out)
}

fn driver_status(last_exit: Option<i32>) -> DriverStatus {
    DriverStatus {
        run: "2026-11-23T08:00:00Z".into(),
        mode: Mode::Background,
        area: Some("03".into()),
        session: Some(2),
        session_started: Some("2026-11-23T11:00:00Z".into()),
        last_exit,
        waiting: None,
        wait_until: None,
    }
}

#[test]
fn list_shows_running_and_stop() {
    let fx = list_fx();
    fx.paths.ensure().unwrap();
    let quiet = list_out(&fx, false);
    assert!(
        quiet.contains("m39  Consultologist/Consultologist-Blazor"),
        "{quiet}"
    );
    assert!(quiet.contains("driver: not running"), "{quiet}");
    assert!(quiet.contains("last exit: none yet"), "{quiet}");
    assert!(quiet.contains("stop: none pending"), "{quiet}");

    driver_status(Some(3)).write(&fx.paths).unwrap();
    factoryctl::state::write_stop(&fx.paths, StopMode::Area).unwrap();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let busy = list_out(&fx, false);
    assert!(busy.contains("driver: running (background)"), "{busy}");
    assert!(busy.contains("last exit: 3"), "{busy}");
    assert!(busy.contains("stop: area pending"), "{busy}");
}

/// Several builds installed (0.4.0, #80): `list` shows every build, a result per file. One whose
/// config cannot be read is named with its error beside the others, in the text and the JSON
/// (`repository` null, `unreadable.config` its error), and never hides them.
#[test]
fn list_shows_every_build_and_names_a_bad_config() {
    let fx = list_fx();
    fx.paths.ensure().unwrap();
    std::fs::write(fx.cfg_dir().join("par.toml"), common::par_text(&fx.root())).unwrap();
    std::fs::write(fx.cfg_dir().join("bad.toml"), "[build]\nnot_a_key = 1\n").unwrap();
    let text = list_out(&fx, false);
    assert!(
        text.contains("m39  Consultologist/Consultologist-Blazor"),
        "{text}"
    );
    assert!(text.contains("par  Consultologist/par"), "{text}");
    let bad = text
        .lines()
        .find(|l| l.starts_with("bad  "))
        .unwrap_or_else(|| panic!("no line for bad in {text}"));
    assert!(
        bad.contains("the config cannot be read") && bad.contains("bad.toml"),
        "{bad}"
    );
    // The listing order is the files' order: bad, m39, par.
    let order: Vec<&str> = text
        .lines()
        .filter(|l| !l.starts_with(' ') && !l.starts_with("server:"))
        .map(|l| l.split("  ").next().unwrap_or_default())
        .collect();
    assert_eq!(order, ["bad", "m39", "par"], "{text}");
    let got: Value = serde_json::from_str(&list_out(&fx, true)).unwrap();
    let rows = got.as_array().unwrap();
    assert_eq!(rows.len(), 3, "{got}");
    assert_eq!(rows[0]["build"], "bad");
    assert_eq!(rows[0]["repository"], Value::Null);
    assert_eq!(rows[0]["driver_running"], Value::Null);
    let why = rows[0]["unreadable"]["config"].as_str().unwrap();
    assert!(why.contains("bad.toml"), "{why}");
    assert_eq!(rows[1]["build"], "m39");
    assert_eq!(rows[1]["driver_running"], false);
    assert_eq!(rows[2]["build"], "par");
    assert_eq!(rows[2]["repository"], "Consultologist/par");
}

#[test]
fn list_json_shape() {
    let fx = list_fx();
    fx.paths.ensure().unwrap();
    driver_status(Some(0)).write(&fx.paths).unwrap();
    factoryctl::state::write_stop(&fx.paths, StopMode::Session).unwrap();
    let got: Value = serde_json::from_str(&list_out(&fx, true)).unwrap();
    assert_eq!(
        got,
        json!([{
            "build": "m39",
            "repository": "Consultologist/Consultologist-Blazor",
            "driver_running": false,
            "mode": "background",
            "last_exit": 0,
            "waiting": null,
            "wait_until": null,
            "stop": "session",
            "server_lock_held_by": null,
            "unreadable": {}
        }])
    );
    // A wait in driver.json shows, in JSON and in text (0.2.0, Task 11).
    let mut s = driver_status(Some(0));
    s.waiting = Some(factoryctl::events::WaitWhy::UsageLimit);
    s.wait_until = Some("2026-11-23T23:02:00Z".into());
    s.write(&fx.paths).unwrap();
    let got: Value = serde_json::from_str(&list_out(&fx, true)).unwrap();
    assert_eq!(got[0]["waiting"], "usage_limit");
    assert_eq!(got[0]["wait_until"], "2026-11-23T23:02:00Z");
    let text = list_out(&fx, false);
    assert!(
        text.contains("waiting: after usage_limit until 2026-11-23T23:02:00Z"),
        "{text}"
    );
}

// ---- status ----

const REPO: &str = "repos/Consultologist/Consultologist-Blazor";

fn status_fx() -> Fx {
    let mut fx = Fx::new();
    fx.cfg.areas.ids = vec!["00".into(), "01".into(), "02".into(), "03".into()];
    fx
}

fn issues_path(fx: &Fx) -> String {
    format!(
        "{REPO}/issues?labels={}&state=all&per_page=100&page=1",
        fx.cfg.labels.area
    )
}

fn prs_path(state: &str, area: &str) -> String {
    format!(
        "{REPO}/pulls?state={state}&base=m39-build&head=Consultologist%3Am39-area-{area}&per_page=100&page=1"
    )
}

fn issue_json(fx: &Fx, area: &str, number: u64, labels: &[&str]) -> Value {
    let mut all = vec![fx.cfg.labels.area.clone()];
    all.extend(labels.iter().map(|s| s.to_string()));
    json!({
        "number": number,
        "title": format!("M39 build, area {area}: something"),
        "labels": all.iter().map(|n| json!({"name": n})).collect::<Vec<_>>(),
        "state": "open"
    })
}

const BASE_AT: &str = "b00000000000000000000000000000000000000b";
const BUILD_AT: &str = "c00000000000000000000000000000000000000c";
const MET_AT: &str = "d00000000000000000000000000000000000000d";

/// The base and the integration branch at their commits, where they meet, and the protected files of
/// the three trees, each `(path, sha)`.
fn branches_at(
    gh: &mut FakeGh,
    met: &[(&str, &str)],
    base: &[(&str, &str)],
    build: &[(&str, &str)],
) {
    for (branch, at) in [("main", BASE_AT), ("m39-build", BUILD_AT)] {
        gh.on(
            Method::Get,
            &format!("{REPO}/branches/{branch}"),
            Ok(json!({"commit": {"sha": at}})),
        );
    }
    gh.on(
        Method::Get,
        &format!("{REPO}/compare/{BASE_AT}...{BUILD_AT}?per_page=1"),
        Ok(json!({"merge_base_commit": {"sha": MET_AT}})),
    );
    for (at, files) in [(MET_AT, met), (BASE_AT, base), (BUILD_AT, build)] {
        let entries: Vec<Value> = files
            .iter()
            .map(|(p, sha)| json!({"path": p, "mode": "100644", "type": "blob", "sha": sha}))
            .collect();
        gh.on(
            Method::Get,
            &format!("{REPO}/git/commits/{at}"),
            Ok(json!({"tree": {"sha": format!("tree-{at}")}})),
        );
        gh.on(
            Method::Get,
            &format!("{REPO}/git/trees/tree-{at}?recursive=1"),
            Ok(json!({"truncated": false, "tree": entries})),
        );
    }
}

/// Area 00 built, 01 in progress with a PR whose checks pass, 02 blocked, 03 not started.
fn status_gh(fx: &Fx) -> FakeGh {
    let mut gh = status_gh_alone(fx);
    branches_at(
        &mut gh,
        &[],
        &[("CLAUDE.md", "new"), (".github/a.yml", "new"), ("a", "new")],
        &[("CLAUDE.md", "own")],
    );
    gh
}

/// [`status_gh`] without the branches' trees.
fn status_gh_alone(fx: &Fx) -> FakeGh {
    let mut gh = status_gh_areas(fx);
    gh.on(
        Method::Get,
        &format!("{REPO}/compare/main...m39-build"),
        Ok(json!({"behind_by": 0, "ahead_by": 5})),
    );
    gh
}

/// [`status_gh_alone`] without the comparison of the base and the integration branch.
fn status_gh_areas(fx: &Fx) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(fx),
        Ok(json!([
            issue_json(fx, "00", 5, &[&fx.cfg.labels.built]),
            issue_json(fx, "01", 6, &[]),
            issue_json(fx, "02", 7, &[&fx.cfg.labels.needs_decision]),
        ])),
    );
    gh.on(
        Method::Get,
        &prs_path("closed", "00"),
        Ok(json!([{"number": 12, "merged_at": "2026-11-22T10:00:00Z"}])),
    );
    gh.on(
        Method::Get,
        &prs_path("open", "01"),
        Ok(json!([{"number": 14}])),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/pulls/14"),
        Ok(json!({
            "number": 14, "draft": false, "labels": [], "changed_files": 3,
            "head": {"sha": "abc1234def5678", "ref": "m39-area-01"},
            "base": {"ref": "m39-build"}
        })),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/commits/abc1234def5678/check-runs?per_page=100&page=1"),
        Ok(json!({"total_count": 1, "check_runs": [
            {"id": 1, "name": "test", "status": "completed", "conclusion": "success"}
        ]})),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/branches/m39-area-01"),
        Ok(json!({"commit": {"sha": "abc1234def5678",
            "commit": {"committer": {"date": "2026-11-23T09:30:00Z"}}}})),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/compare/m39-build...m39-area-01"),
        Ok(json!({"behind_by": 2, "ahead_by": 3})),
    );
    gh
}

fn status_json_of(fx: &Fx, gh: &FakeGh) -> Value {
    let mut out = Vec::new();
    status::run(&fx.env(), gh, "tester", true, PLAIN, &mut out).unwrap();
    serde_json::from_slice(&out).unwrap()
}

fn status_json(fx: &Fx, gh: FakeGh) -> Value {
    let mut out = Vec::new();
    status::run(&fx.env(), &gh, "tester", true, PLAIN, &mut out).unwrap();
    serde_json::from_slice(&out).unwrap()
}

#[test]
fn status_json_shape() {
    let fx = status_fx();
    fx.paths.ensure().unwrap();
    let mut s = driver_status(Some(3));
    s.waiting = Some(factoryctl::events::WaitWhy::Service);
    s.wait_until = Some("2026-11-23T12:00:00Z".into());
    s.write(&fx.paths).unwrap();
    factoryctl::state::write_stop(&fx.paths, StopMode::Area).unwrap();
    std::fs::write(fx.paths.accept_config(), "").unwrap();
    Counts::update(&fx.paths, |c| {
        c.grant("01", 2);
        c.charge_wait("01", 30);
        c.grant_wait("02", 60);
        Ok::<_, factoryctl::state::StateError>(())
    })
    .unwrap();
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![("2026-11-23T09:00:00Z", built("00", 12))],
    );
    status_usage(&fx);
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let got = status_json(&fx, status_gh(&fx));
    assert_eq!(
        got,
        json!({
            "driver": {
                "running": true,
                "run": "2026-11-23T08:00:00Z",
                "mode": "background",
                "area": "03",
                "session": 2,
                "session_started": "2026-11-23T11:00:00Z",
                "last_exit": 3,
                "stop": "area",
                "accept_config_pending": true,
                "grants": {"01": 2},
                "waiting": "service",
                "wait_until": "2026-11-23T12:00:00Z",
                "waits": {
                    "01": {"used_minutes": 30, "left_minutes": 192 * 60 - 30},
                    "02": {"used_minutes": 0, "left_minutes": 192 * 60 + 60}
                },
                "last_event": "2026-11-23 09:00:00Z  area 00: built, PR #12 merged as abc1234 (head def5678)",
                "usage": {
                    "00": {"sessions": 1, "unknown": 0, "usage": {
                        "input": 100, "output": 50, "cache_read": 1000, "cache_written": 200,
                        "cost_usd": 2.5, "models": ["claude-sonnet-5-5"]}},
                    "01": {"sessions": 2, "unknown": 1, "usage": {
                        "input": 10, "output": 5, "cache_read": 100, "cache_written": 20,
                        "cost_usd": 0.25, "models": ["claude-haiku-5"]}},
                    "02": {"sessions": 1, "unknown": 1, "usage": null}
                },
                "server_lock_held_by": null,
                "unreadable": {}
            },
            "areas": [
                {"area": "00", "state": "built", "issue": 5, "pr": 12, "checks": null,
                 "last_commit": null, "behind_integration": null, "error": null},
                {"area": "01", "state": "in_progress", "issue": 6, "pr": 14, "checks": "passing",
                 "last_commit": {"sha": "abc1234def5678", "date": "2026-11-23T09:30:00Z"},
                 "behind_integration": 2, "error": null},
                {"area": "02", "state": "blocked", "issue": 7, "pr": null, "checks": null,
                 "last_commit": null, "behind_integration": null, "error": null},
                {"area": "03", "state": "not_started", "issue": null, "pr": null, "checks": null,
                 "last_commit": null, "behind_integration": null, "error": null}
            ],
            "integration": {"branch": "m39-build", "base": "main", "behind_by": 0,
                            "ahead_by": 5, "error": null},
            "base_changes": {
                "files": [{"path": ".github/a.yml", "both_sides": false},
                          {"path": "CLAUDE.md", "both_sides": true}],
                "error": null
            }
        })
    );
}

/// `usage.json` for the status tests: area 00 one session, 01 two, one of them unknown, 02 one
/// unknown, and an area that is not the build's, which is not shown.
fn status_usage(fx: &Fx) {
    use factoryctl::state::{SessionUsage, Usage, UsageRecord};
    let used = |n: u64, cost_usd: f64, model: &str| Usage {
        input: n,
        output: n / 2,
        cache_read: n * 10,
        cache_written: n * 2,
        cost_usd,
        models: vec![model.into()],
        more_models: 0,
    };
    let entry = |area: &str, session, usage| SessionUsage {
        area: area.into(),
        session,
        run: "2026-11-23T08:00:00Z".into(),
        usage,
    };
    UsageRecord {
        format: 1,
        sessions: vec![
            entry("00", 1, Some(used(100, 2.5, "claude-sonnet-5-5"))),
            entry("01", 1, None),
            entry("01", 2, Some(used(10, 0.25, "claude-haiku-5"))),
            entry("02", 1, None),
            entry("99", 1, Some(used(7, 7.0, "claude-x"))),
        ],
    }
    .save(&fx.paths)
    .unwrap();
}

/// 0.3.0 (#82): each area's tokens and cost, with its sessions that are unknown, and what the cost
/// is; none recorded is said so, and a file that cannot be read is said, never shown as none.
#[test]
fn status_shows_usage() {
    let fx = status_fx();
    fx.paths.ensure().unwrap();
    let text = |fx: &Fx| {
        let mut out = Vec::new();
        status::run(&fx.env(), &status_gh(fx), "tester", false, PLAIN, &mut out).unwrap();
        string(out)
    };
    let head = "Tokens and cost (Claude Code's own estimate at list prices; under a subscription \
                nothing is billed by it):";
    let got = text(&fx);
    assert!(got.contains(&format!("{head}\n  none recorded\n")), "{got}");
    status_usage(&fx);
    let got = text(&fx);
    let want = format!(
        "{head}\n  00  1 session: 100 input, 50 output, 1000 cache read and 200 cache written \
         tokens, $2.50 (claude-sonnet-5-5)\n  01  2 sessions, 1 of them unknown: 10 input, 5 \
         output, 100 cache read and 20 cache written tokens, $0.25 (claude-haiku-5)\n  02  1 \
         session, all unknown\n"
    );
    assert!(got.contains(&want), "{got}");
    assert!(!got.contains("claude-x"), "{got}");
    std::fs::write(fx.paths.usage(), "{").unwrap();
    let got = text(&fx);
    assert!(
        got.contains("Tokens and cost: could not read: ") && got.contains("usage.json"),
        "{got}"
    );
    let json = status_json(&fx, status_gh(&fx));
    assert!(json["driver"]["usage"].is_null(), "{json}");
    let why = json["driver"]["unreadable"]["usage"].as_str().unwrap();
    assert!(why.contains("usage.json"), "{json}");
}

/// Carried from plan 2 (C6a): an integration branch not made yet has no protected files to report,
/// and its comparison is said to be unreadable; the rest of the status stays.
#[test]
fn status_without_an_integration_branch() {
    let fx = status_fx();
    let mut gh = status_gh_areas(&fx);
    gh.on(
        Method::Get,
        &format!("{REPO}/branches/main"),
        Ok(json!({"commit": {"sha": BASE_AT}})),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/branches/m39-build"),
        Err(factoryctl::github::GhError {
            status: Some(404),
            message: "Branch not found".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/compare/main...m39-build"),
        Err(factoryctl::github::GhError {
            status: Some(404),
            message: "Not Found".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    let got = status_json_of(&fx, &gh);
    assert_eq!(
        got["base_changes"],
        json!({"files": [], "error": null}),
        "{got}"
    );
    assert!(got["integration"]["behind_by"].is_null(), "{got}");
    assert!(
        got["integration"]["error"]
            .as_str()
            .unwrap()
            .contains("Not Found"),
        "{got}"
    );
    assert_eq!(got["areas"][0]["state"], "built", "{got}");
    let mut out = Vec::new();
    status::run(&fx.env(), &gh, "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    assert!(
        text.contains("Protected files changed on main that m39-build does not have: none"),
        "{text}"
    );
    assert!(
        text.contains("Integration branch m39-build: could not read: "),
        "{text}"
    );
    // No tree was read.
    assert!(
        !gh.calls().iter().any(|(_, p, _)| p.contains("/git/")),
        "{:?}",
        gh.calls()
    );
}

/// Carried from plan 2 (C6a): protected paths that cannot be worked out from the config are said,
/// never shown as no change; nothing is read for them, and the rest of the status stays.
#[test]
fn status_when_the_protected_paths_cannot_be_worked_out() {
    let mut fx = status_fx();
    fx.cfg.protected_extra = vec!["src/*.rs".into()];
    let gh = status_gh(&fx);
    let got = status_json_of(&fx, &gh);
    assert!(got["base_changes"]["files"].is_null(), "{got}");
    let error = got["base_changes"]["error"].as_str().unwrap();
    assert!(error.contains("protected.extra \"src/*.rs\""), "{got}");
    assert_eq!(got["integration"]["ahead_by"], 5, "{got}");
    assert_eq!(got["areas"][1]["state"], "in_progress", "{got}");
    assert!(
        !gh.calls().iter().any(|(_, p, _)| p.contains("/git/")),
        "{:?}",
        gh.calls()
    );
    let mut out = Vec::new();
    status::run(&fx.env(), &gh, "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    assert!(
        text.contains("that m39-build does not have: could not read: protected.extra"),
        "{text}"
    );
}

/// 0.3.0 (#84): the protected files changed on the base branch, whatever `stop_on_base_change` says
/// and whatever the areas' states; each commit's tree is read once.
#[test]
fn status_shows_base_changes() {
    let paths: Vec<String> = (0..23).map(|n| format!(".github/f{n:02}")).collect();
    let many: Vec<(&str, &str)> = paths.iter().map(|p| (p.as_str(), "new")).collect();
    for stop in [true, false] {
        let mut fx = status_fx();
        fx.cfg.stop_on_base_change = stop;
        let head = "Protected files changed on main that m39-build does not have: ";
        for (base, want) in [
            (&[][..], "none".to_string()),
            (
                &[("CLAUDE.md", "new"), ("src/a\u{1b}/AGENTS.md", "new")],
                "CLAUDE.md (changed on both sides), src/a\\x1b/AGENTS.md".to_string(),
            ),
            (&many, ".github/f19 and 3 more".to_string()),
        ] {
            let mut gh = status_gh_alone(&fx);
            branches_at(&mut gh, &[], base, &[("CLAUDE.md", "own")]);
            let mut out = Vec::new();
            status::run(&fx.env(), &gh, "tester", false, PLAIN, &mut out).unwrap();
            let text = string(out);
            let line = text.lines().find(|l| l.starts_with(head));
            let line = line.unwrap_or_else(|| panic!("no line in\n{text}"));
            assert!(line.ends_with(&want), "{line}");
            let trees = gh
                .calls()
                .iter()
                .filter(|(_, p, _)| p.contains("/git/trees/"))
                .count();
            assert_eq!(trees, 3);
            // `--json` lists them all.
            let got = status_json(&fx, gh);
            let files = got["base_changes"]["files"].as_array().unwrap();
            assert_eq!(files.len(), base.len(), "{got}");
        }
    }
}

/// The files could not be read: said, never shown as none, and the rest of the status stays.
#[test]
fn status_says_when_base_changes_cannot_be_read() {
    let fx = status_fx();
    let gh = || {
        let mut gh = status_gh_alone(&fx);
        gh.on(
            Method::Get,
            &format!("{REPO}/git/trees/tree-{BUILD_AT}?recursive=1"),
            Ok(json!({"truncated": true, "tree": []})),
        );
        branches_at(&mut gh, &[], &[("CLAUDE.md", "new")], &[]);
        gh
    };
    let got = status_json(&fx, gh());
    assert!(got["base_changes"]["files"].is_null(), "{got}");
    let error = got["base_changes"]["error"].as_str().unwrap();
    assert!(error.contains("truncated"), "{got}");
    assert_eq!(got["integration"]["ahead_by"], 5, "{got}");
    let mut out = Vec::new();
    status::run(&fx.env(), &gh(), "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    assert!(
        text.contains("that m39-build does not have: could not read: "),
        "{text}"
    );
}

#[test]
fn status_text_says_what_each_area_is() {
    let fx = status_fx();
    let mut out = Vec::new();
    status::run(&fx.env(), &status_gh(&fx), "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    for want in [
        "Driver: not running",
        "00  built (PR #12)",
        "01  in progress: PR #14, checks passing; last commit abc1234 at 2026-11-23T09:30:00Z, 2 behind m39-build",
        "02  blocked: issue #7 needs a decision",
        "03  not started",
        "m39-build: 0 behind and 5 ahead of main",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

/// The wait in `driver.json` and the minutes each area waited and has left (0.2.0, Task 11).
#[test]
fn status_text_shows_the_wait() {
    let fx = status_fx();
    let mut out = Vec::new();
    status::run(&fx.env(), &status_gh(&fx), "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    assert!(
        text.contains("limit waits: none used (192 h per area)"),
        "{text}"
    );
    assert!(!text.contains("waiting:"), "{text}");
    fx.paths.ensure().unwrap();
    let mut s = driver_status(None);
    s.waiting = Some(factoryctl::events::WaitWhy::UsageLimit);
    s.wait_until = Some("2026-11-23T23:02:00Z".into());
    s.write(&fx.paths).unwrap();
    Counts::update(&fx.paths, |c| {
        c.charge_wait("01", 90);
        Ok::<_, factoryctl::state::StateError>(())
    })
    .unwrap();
    let mut out = Vec::new();
    status::run(&fx.env(), &status_gh(&fx), "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    for want in [
        "waiting: after usage_limit until 2026-11-23T23:02:00Z",
        "limit waits: area 01: 1 h 30 min used, 190 h 30 min left",
    ] {
        assert!(text.contains(want), "missing {want:?} in\n{text}");
    }
}

#[test]
fn status_built_area_without_branch_ok() {
    // The area branch is gone after its PR merged: a 404 is normal, not an error.
    let fx = status_fx();
    let got = status_json(&fx, status_gh(&fx));
    let a = &got["areas"][0];
    assert_eq!(a["state"], "built");
    assert_eq!(a["error"], Value::Null);
    // An area with an issue but no branch and no PR is not started, and not an error.
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(&fx),
        Ok(json!([issue_json(&fx, "01", 6, &[])])),
    );
    gh.on(Method::Get, &prs_path("open", "01"), Ok(json!([])));
    let got = status_json(&fx, gh);
    let a = &got["areas"][1];
    assert_eq!(a["state"], "not_started");
    assert_eq!(a["last_commit"], Value::Null);
    assert_eq!(a["error"], Value::Null);
}

/// An area's state by what GitHub shows of it (0.2.2, #55): an issue alone is "not started".
#[derive(Clone, Copy)]
enum Case {
    IssueOnly,
    IssueAndBranch,
    PrBranchDeleted,
    NeedsDecision,
    NeedsDecisionMixed,
    Built,
    NoIssue,
}

fn area_case_gh(fx: &Fx, case: Case) -> FakeGh {
    let mut gh = FakeGh::new();
    let labels: Vec<&str> = match case {
        Case::NeedsDecision => vec![&fx.cfg.labels.needs_decision],
        // GitHub's label names are case-insensitive (final review, item 2).
        Case::NeedsDecisionMixed => vec!["Needs-Decision"],
        Case::Built => vec![&fx.cfg.labels.built],
        _ => vec![],
    };
    let issues = match case {
        Case::NoIssue => json!([]),
        _ => json!([issue_json(fx, "01", 6, &labels)]),
    };
    gh.on(Method::Get, &issues_path(fx), Ok(issues));
    if matches!(case, Case::Built) {
        gh.on(
            Method::Get,
            &prs_path("closed", "01"),
            Ok(json!([{"number": 12, "merged_at": "2026-11-22T10:00:00Z"}])),
        );
    }
    let with_pr = matches!(case, Case::PrBranchDeleted);
    gh.on(
        Method::Get,
        &prs_path("open", "01"),
        Ok(if with_pr {
            json!([{"number": 14}])
        } else {
            json!([])
        }),
    );
    if with_pr {
        gh.on(
            Method::Get,
            &format!("{REPO}/pulls/14"),
            Ok(json!({
                "number": 14, "draft": false, "labels": [], "changed_files": 3,
                "head": {"sha": "abc1234def5678", "ref": "m39-area-01"},
                "base": {"ref": "m39-build"}
            })),
        );
        gh.on(
            Method::Get,
            &format!("{REPO}/commits/abc1234def5678/check-runs?per_page=100&page=1"),
            Ok(json!({"total_count": 1, "check_runs": [
                {"id": 1, "name": "test", "status": "completed", "conclusion": "success"}
            ]})),
        );
    }
    if matches!(case, Case::IssueAndBranch) {
        gh.on(
            Method::Get,
            &format!("{REPO}/branches/m39-area-01"),
            Ok(json!({"commit": {"sha": "abc1234def5678",
                "commit": {"committer": {"date": "2026-11-23T09:30:00Z"}}}})),
        );
    }
    gh
}

#[test]
fn status_area_states() {
    let fx = status_fx();
    let cases = [
        (Case::IssueOnly, "not_started", "01  not started"),
        (
            Case::IssueAndBranch,
            "in_progress",
            "01  in progress: no PR yet; last commit abc1234 at 2026-11-23T09:30:00Z",
        ),
        (
            Case::PrBranchDeleted,
            "in_progress",
            "01  in progress: PR #14, checks passing; no branch yet",
        ),
        (
            Case::NeedsDecision,
            "blocked",
            "01  blocked: issue #6 needs a decision",
        ),
        (
            Case::NeedsDecisionMixed,
            "blocked",
            "01  blocked: issue #6 needs a decision",
        ),
        (Case::Built, "built", "01  built (PR #12)"),
        (Case::NoIssue, "not_started", "01  not started"),
    ];
    for (i, (case, state, text)) in cases.into_iter().enumerate() {
        let mut out = Vec::new();
        status::run(
            &fx.env(),
            &area_case_gh(&fx, case),
            "tester",
            true,
            PLAIN,
            &mut out,
        )
        .unwrap();
        let got: Value = serde_json::from_slice(&out).unwrap();
        let a = got["areas"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["area"] == "01")
            .unwrap();
        assert_eq!(a["state"], state, "row {i}: {got}");
        let mut out = Vec::new();
        status::run(
            &fx.env(),
            &area_case_gh(&fx, case),
            "tester",
            false,
            PLAIN,
            &mut out,
        )
        .unwrap();
        let t = string(out);
        assert!(t.contains(text), "row {i}: missing {text:?} in\n{t}");
    }
}

#[test]
fn status_one_area_failing_does_not_stop_the_others() {
    let fx = status_fx();
    let mut gh2 = FakeGh::new();
    gh2.on(
        Method::Get,
        &issues_path(&fx),
        Ok(json!([
            issue_json(&fx, "00", 5, &[&fx.cfg.labels.built]),
            issue_json(&fx, "02", 7, &[&fx.cfg.labels.needs_decision]),
        ])),
    );
    gh2.on(
        Method::Get,
        &prs_path("closed", "00"),
        Err(factoryctl::github::GhError {
            status: Some(502),
            message: "bad gateway".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    let got = status_json(&fx, gh2);
    assert_eq!(got["areas"][0]["state"], "unreadable");
    assert!(
        got["areas"][0]["error"].as_str().unwrap().contains("502"),
        "{got}"
    );
    assert_eq!(got["areas"][2]["state"], "blocked");
    assert_eq!(got["areas"][3]["state"], "not_started");
    // The comparison was never scripted: the integration line says so, and nothing else breaks.
    assert!(got["integration"]["error"].is_string(), "{got}");
    let mut out = Vec::new();
    let mut gh3 = FakeGh::new();
    gh3.on(Method::Get, &issues_path(&fx), Ok(json!([])));
    status::run(&fx.env(), &gh3, "tester", false, PLAIN, &mut out).unwrap();
    assert!(
        string(out).contains("could not read"),
        "text view hides the error"
    );
}

#[test]
fn status_checks_summary_table() {
    // (name, runs, total_count, wanted)
    let done = |conclusion: &str| json!({"id": 1, "name": "test", "status": "completed", "conclusion": conclusion});
    let rows: Vec<(&str, Vec<Value>, u64, &str)> = vec![
        ("success", vec![done("success")], 1, "passing"),
        ("failure", vec![done("failure")], 1, "failing"),
        (
            "still running",
            vec![json!({"id": 1, "name": "test", "status": "in_progress", "conclusion": null})],
            1,
            "pending",
        ),
        ("none yet", vec![], 0, "pending"),
        (
            "a run missing from the pages",
            vec![done("success")],
            2,
            "pending",
        ),
        // The gate wants `success` from a required check; `skipped` is accepted only for
        // the others.
        (
            "required check skipped",
            vec![done("skipped")],
            1,
            "failing",
        ),
        (
            "required check absent",
            vec![json!({"id": 1, "name": "lint", "status": "completed", "conclusion": "success"})],
            1,
            "pending",
        ),
    ];
    for (name, runs, total, want) in rows {
        let fx = status_fx();
        let mut gh = FakeGh::new();
        gh.on(
            Method::Get,
            &issues_path(&fx),
            Ok(json!([issue_json(&fx, "01", 6, &[])])),
        );
        gh.on(
            Method::Get,
            &prs_path("open", "01"),
            Ok(json!([{"number": 14}])),
        );
        gh.on(
            Method::Get,
            &format!("{REPO}/pulls/14"),
            Ok(json!({"number": 14, "draft": false, "labels": [], "changed_files": 3,
                "head": {"sha": "abc1234def5678", "ref": "m39-area-01"}, "base": {"ref": "m39-build"}})),
        );
        gh.on(
            Method::Get,
            &format!("{REPO}/commits/abc1234def5678/check-runs?per_page=100&page=1"),
            Ok(json!({"total_count": total, "check_runs": runs})),
        );
        let got = status_json(&fx, gh);
        assert_eq!(got["areas"][1]["checks"], want, "row {name}");
    }
}

// ---- rulings ----

use factoryctl::github::fake::{
    comment as gq_comment, comments_answer, deletion as gq_deletion, edited as gq_edited,
    first_page,
};
use factoryctl::state::comments::{AreaRecord, Known, Record};

/// A comment of `user` (a `User`), never edited.
fn comment(user: &str, id: u64, body: &str) -> Value {
    gq_comment(id, Some(user), body)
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

/// Saves the record of area 03: issue #9 and these comments.
fn record_03(fx: &Fx, comments: Vec<Known>) {
    fx.paths.ensure().unwrap();
    let mut r = Record::default();
    r.areas.insert(
        "03".into(),
        AreaRecord {
            issue: Some(9),
            comments,
            accepted_deletions: vec![],
        },
    );
    r.save(&fx.paths).unwrap();
}

fn rulings_out(fx: &Fx, gh: &FakeGh, running: Result<bool, String>, area: Option<&str>) -> String {
    let mut out = Vec::new();
    rulings::run(&fx.cfg, &fx.paths, gh, running, "tester", area, &mut out).unwrap();
    string(out)
}

fn rulings_gh_with(fx: &Fx, comments: Vec<Value>, deletions: Vec<Value>) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(fx),
        Ok(json!([issue_json(fx, "03", 9, &[])])),
    );
    gh.on_comments(&first_page(9), Ok(comments_answer(comments, deletions)));
    gh
}

fn rulings_gh(fx: &Fx, comments: Vec<Value>) -> FakeGh {
    rulings_gh_with(fx, comments, vec![])
}

/// A gh whose area 03 issue (#9) has `labels`, one owner comment 21, and the closed-PR read as
/// given; no record is saved.
fn rulings_built_gh(
    fx: &Fx,
    labels: &[&str],
    closed: Result<Value, factoryctl::github::GhError>,
) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(fx),
        Ok(json!([issue_json(fx, "03", 9, labels)])),
    );
    gh.on_comments(
        &first_page(9),
        Ok(comments_answer(
            vec![comment("owner", 21, "a ruling\nmore")],
            vec![],
        )),
    );
    gh.on(Method::Get, &prs_path("closed", "03"), closed);
    gh
}

#[test]
fn rulings_built_area_says_built() {
    let fx = status_fx();
    let built = fx.cfg.labels.built.clone();
    let gh = rulings_built_gh(
        &fx,
        &[&built],
        Ok(json!([{"number": 16, "merged_at": "2026-11-22T10:00:00Z"}])),
    );
    let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(
        out.contains("  built (PR #16); no longer watched\n"),
        "{out}"
    );
    assert!(out.contains("\n  21  a ruling\n"), "{out}");
    assert!(
        !out.contains("not yet read") && !out.contains("the gate holds"),
        "{out}"
    );
}

/// Two issues for one area: both commands say what settles it. A closed issue still counts, so closing
/// one is not it.
#[test]
fn two_issues_for_an_area_say_what_to_do() {
    let fx = status_fx();
    let mut gh = FakeGh::new();
    let two = json!([
        issue_json(&fx, "03", 9, &[]),
        issue_json(&fx, "03", 10, &[])
    ]);
    gh.on(Method::Get, &issues_path(&fx), Ok(two));
    let rulings = rulings_out(&fx, &gh, Ok(false), Some("03"));
    let status = status_json(&fx, gh)["areas"][3]["error"].to_string();
    for (name, text) in [("rulings", rulings), ("status", status)] {
        let advice = "retitle all but one, or take the area label off";
        assert!(
            text.contains("#9, #10") && text.contains(advice) && !text.contains("close"),
            "{name}: {text}"
        );
    }
}

#[test]
fn rulings_unbuilt_area_without_record_still_unread() {
    let fx = status_fx();
    let gh = rulings_built_gh(&fx, &[], Ok(json!([])));
    let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(out.contains("not yet read"), "{out}");
    assert!(
        out.contains("the gate holds this area's merge until read"),
        "{out}"
    );
}

#[test]
fn rulings_built_label_without_merged_pr_is_unbuilt() {
    let fx = status_fx();
    let built = fx.cfg.labels.built.clone();
    let gh = rulings_built_gh(
        &fx,
        &[&built],
        Ok(json!([{"number": 16, "merged_at": null}])),
    );
    let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(out.contains("not yet read"), "{out}");
    assert!(
        out.contains("the gate holds this area's merge until read"),
        "{out}"
    );
    assert!(!out.contains("built (PR"), "{out}");
}

#[test]
fn rulings_merged_pr_read_failure_says_unknown() {
    let fx = status_fx();
    let built = fx.cfg.labels.built.clone();
    let gh = rulings_built_gh(
        &fx,
        &[&built],
        Err(factoryctl::github::GhError {
            status: Some(502),
            message: "bad gateway".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(out.contains("could not tell whether built ("), "{out}");
    assert!(
        !out.contains("built (PR") && !out.contains("not yet read"),
        "{out}"
    );
    assert!(out.contains("\n  21  a ruling\n"), "{out}");
}

/// Each owner comment by id, with its state by exact comparison with the record: read, not yet
/// read, edited by you, changed by another account; recorded ones that are gone; others' comments
/// left out. Never by time.
#[test]
fn rulings_marks_unread() {
    let fx = status_fx();
    record_03(
        &fx,
        vec![
            known(11, "read one", true),
            known(12, "unread one", false),
            known(13, "before your edit", true),
            known(16, "gone one", true),
        ],
    );
    let gh = rulings_gh(
        &fx,
        vec![
            comment("someone-else", 10, "chatter"),
            comment("owner", 11, "read one"),
            comment("owner", 12, "unread one"),
            gq_edited(
                13,
                Some("Owner"),
                "after your edit",
                Some("2026-11-23T10:30:00Z"),
                &[("e1", Some("owner")), ("e2", Some("OWNER"))],
            ),
            comment("owner", 14, "new\nsecond line"),
        ],
    );
    let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("Area 03 (issue #9)"), "{out}");
    assert_eq!(lines[1], "  11  read  read one", "{out}");
    assert_eq!(lines[2], "  12  not yet read  unread one", "{out}");
    assert_eq!(
        lines[3], "  13  edited by you, not yet read  after your edit",
        "{out}"
    );
    assert_eq!(lines[4], "  14  not yet read  new", "{out}");
    assert_eq!(lines[5], "  16  gone  gone one", "{out}");
    assert!(
        !out.contains("chatter") && !out.contains("second line"),
        "{out}"
    );
    assert!(out.contains("accept comments m39 03"), "{out}");
}

#[test]
fn rulings_without_a_session_are_all_unread() {
    let fx = status_fx();
    let gh = rulings_gh(&fx, vec![comment("owner", 11, "early")]);
    let out = rulings_out(&fx, &gh, Ok(true), Some("03"));
    assert!(
        out.contains("11  not yet read  early") && out.contains("a driver is running"),
        "{out}"
    );
}

/// A record that cannot be read: "unknown whether read", never "read".
#[test]
fn rulings_unreadable_record_is_unknown() {
    let fx = status_fx();
    fx.paths.ensure().unwrap();
    std::fs::write(fx.paths.comments(), "not json").unwrap();
    let gh = rulings_gh(&fx, vec![comment("owner", 11, "early")]);
    let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(out.contains("11  unknown whether read ("), "{out}");
    assert!(!out.contains("  read  "), "{out}");
}

/// Edits and deletions by other accounts: "changed by <login>", "changed, not known by whom",
/// and the deletion events that stop on lines of their own.
#[test]
fn rulings_names_who_changed() {
    let fx = status_fx();
    record_03(&fx, vec![known(11, "one", true), known(12, "two", true)]);
    let gh = rulings_gh_with(
        &fx,
        vec![
            gq_edited(
                11,
                Some("owner"),
                "forged",
                Some("t"),
                &[("e1", Some("owner")), ("e2", Some("bot"))],
            ),
            gq_edited(12, Some("owner"), "two", Some("t"), &[("e3", None)]),
        ],
        vec![gq_deletion("D1", Some("bot"), Some("owner"))],
    );
    let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(out.contains("  11  changed by bot  forged"), "{out}");
    assert!(
        out.contains("  12  changed, not known by whom  two"),
        "{out}"
    );
    assert!(
        out.contains("  bot deleted a comment of owner (event D1)"),
        "{out}"
    );
    assert!(out.contains("the run stops for the owner"), "{out}");
}

/// `rulings` gives the gate's answer for every row: it says the merge is held exactly when the
/// gate's comparison says unread, and that the run stops exactly when it says changed.
#[test]
fn rulings_gives_the_gates_answer() {
    use factoryctl::gate::{Rulings, rulings_of};
    use factoryctl::github::area::AreaIssue;
    use factoryctl::github::comments::{Actor, Comment, Edit, IssueLook};
    let fx = status_fx();
    let c = |id: u64, by: &str, body: &str, edits: &[(&str, Option<&str>)]| Comment {
        id,
        author: Some(Actor {
            login: by.into(),
            kind: "User".into(),
        }),
        body: body.into(),
        last_edited_at: (!edits.is_empty()).then(|| "t".to_string()),
        edits: edits
            .iter()
            .map(|(e, w)| Edit {
                id: e.to_string(),
                editor: w.map(|w| Actor {
                    login: w.into(),
                    kind: "User".into(),
                }),
            })
            .collect(),
        edits_total: edits.len() as u64,
    };
    let rows: Vec<(&str, Vec<Known>, Vec<Comment>)> = vec![
        (
            "all read",
            vec![known(11, "a", true)],
            vec![c(11, "owner", "a", &[])],
        ),
        ("new", vec![], vec![c(11, "owner", "a", &[])]),
        (
            "recorded unread",
            vec![known(11, "a", false)],
            vec![c(11, "owner", "a", &[])],
        ),
        (
            "edited by you",
            vec![known(11, "a", true)],
            vec![c(11, "owner", "b", &[("e1", Some("owner"))])],
        ),
        (
            "edited by another",
            vec![known(11, "a", true)],
            vec![c(11, "owner", "b", &[("e1", Some("bot"))])],
        ),
        ("gone", vec![known(11, "a", true)], vec![]),
        ("someone else's", vec![], vec![c(12, "bot", "x", &[])]),
    ];
    for (name, recorded, now) in rows {
        record_03(&fx, recorded.clone());
        let rec = AreaRecord {
            issue: Some(9),
            comments: recorded,
            accepted_deletions: vec![],
        };
        let look = IssueLook {
            comments: now.clone(),
            deletions: vec![],
        };
        let issue = AreaIssue {
            number: 9,
            labels: vec![],
            open: true,
            author: None,
        };
        let gate = rulings_of(&rec, &[issue], &look, "owner");
        let values: Vec<Value> = now
            .iter()
            .map(|x| {
                gq_edited(
                    x.id,
                    x.author.as_ref().map(|a| a.login.as_str()),
                    &x.body,
                    x.last_edited_at.as_deref(),
                    &x.edits
                        .iter()
                        .map(|e| (e.id.as_str(), e.editor.as_ref().map(|a| a.login.as_str())))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let gh = rulings_gh(&fx, values);
        let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
        let held = out.contains("holds this area's merge");
        let stops = out.contains("the run stops for the owner");
        match gate {
            Rulings::Read => assert!(!held && !stops, "{name}: {out}"),
            Rulings::Unread(_) => assert!(held && !stops, "{name}: {out}"),
            Rulings::Changed { .. } => assert!(stops && !held, "{name}: {out}"),
            Rulings::Ambiguous(_) => panic!("{name}"),
        }
    }
}

#[test]
fn rulings_refuses_an_unknown_area() {
    let fx = status_fx();
    let mut out = Vec::new();
    let err = rulings::run(
        &fx.cfg,
        &fx.paths,
        &FakeGh::new(),
        Ok(false),
        "tester",
        Some("99"),
        &mut out,
    )
    .unwrap_err();
    assert!(err.contains("no area 99"), "{err}");
}

// ---- run foreground|background ----

use factoryctl::commands::run;
use factoryctl::driver::{Driver, ProcessProbe, Refusal, Tamper};
use factoryctl::protected::Protected;
use factoryctl::session::{SessionReply, SessionRun};

#[test]
fn systemctl_args_enable() {
    assert_eq!(
        run::systemctl_args("enable", "m39"),
        ["--user", "enable", "--now", "factoryctl-driver@m39.service"]
    );
}

#[test]
fn systemctl_args_disable() {
    assert_eq!(
        run::systemctl_args("disable", "m39"),
        ["--user", "disable", "factoryctl-driver@m39.service"]
    );
}

#[test]
fn unit_file_contents() {
    let text = include_str!("../packaging/systemd/factoryctl-driver@.service");
    let lines: Vec<&str> = text.lines().collect();
    for want in [
        "Environment=FACTORYCTL_MODE=background",
        "ExecStart=/usr/bin/factoryctl run foreground %i",
        "Restart=no",
        "WantedBy=default.target",
        "Type=simple",
        // SIGTERM to the driver alone: a `gh` it is running finishes before the rest is killed
        "KillMode=mixed",
    ] {
        assert!(lines.contains(&want), "missing line {want:?} in {text}");
    }
    assert!(
        !lines
            .iter()
            .any(|l| l.starts_with("Restart=") && *l != "Restart=no")
    );
}

#[test]
fn from_unknown_area_exits_2() {
    let fx = Fx::new();
    assert_eq!(run::check_from(&fx.cfg, None), Ok(()));
    let first = fx.cfg.areas.ids[0].clone();
    assert_eq!(run::check_from(&fx.cfg, Some(&first)), Ok(()));
    let err = run::check_from(&fx.cfg, Some("99")).unwrap_err();
    assert!(
        err.starts_with("error: invalid value '99' for '--from <AREA>'"),
        "{err}"
    );
    assert!(err.contains(&first), "{err}");
}

#[test]
fn env_lookup_counts_a_non_utf8_value_as_set() {
    use std::os::unix::ffi::OsStringExt;
    let get = |k: &str| match k {
        "ANTHROPIC_API_KEY" => Some(std::ffi::OsString::from_vec(vec![b's', b'k', 0xff])),
        "EMPTY" => Some(std::ffi::OsString::new()),
        _ => None,
    };
    // The lookup `real_env` makes: `var_os`, then `env_text`.
    let env = |k: &str| get(k).map(run::env_text);
    assert!(env("ANTHROPIC_API_KEY").is_some());
    assert_eq!(env("EMPTY").as_deref(), Some(""));
    assert_eq!(env("OTHER"), None);
}

#[test]
fn take_from_reads_then_deletes() {
    let fx = Fx::new();
    fx.paths.ensure().unwrap();
    assert_eq!(run::take_from(&fx.paths), Ok(None));
    std::fs::write(run::from_file(&fx.paths), "08\n").unwrap();
    assert_eq!(run::take_from(&fx.paths), Ok(Some("08".to_string())));
    assert!(!run::from_file(&fx.paths).exists());
}

struct WiringClock;
impl Clock for WiringClock {
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::parse("2026-11-23T12:00:00Z", &Rfc3339).unwrap()
    }
    fn sleep(&self, _: std::time::Duration) {}
}

struct NoProc;
impl ProcessProbe for NoProc {
    fn build_user_processes(&self, _: &str) -> Result<Vec<u32>, String> {
        Ok(vec![])
    }
    fn claude_version(&self, _program: &std::path::Path) -> Result<Option<String>, String> {
        Ok(Some(
            factoryctl::claude_version::newest().version.to_string(),
        ))
    }
    fn user_manager(&self, _: &str) -> factoryctl::user_manager::Facts {
        common::no_user_manager()
    }
}
struct Untouched;
impl Tamper for Untouched {
    fn check(&self) -> Result<factoryctl::tamper::Checked, factoryctl::tamper::TamperFailure> {
        Ok(factoryctl::tamper::Checked::Current { links: vec![] })
    }

    fn check_worktree(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<factoryctl::tamper::Worktree, factoryctl::tamper::TamperFailure> {
        Ok(factoryctl::tamper::Worktree::Current)
    }
}

#[test]
fn foreground_wiring() {
    const R: &str = "repos/Consultologist/Consultologist-Blazor";
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    let mut fx = Fx::new();
    fx.cfg.areas.ids = vec!["07".to_string()];
    fx.paths.ensure().unwrap();
    let cfg = &fx.cfg;
    let mut gh = FakeGh::new();
    let issues = format!(
        "{R}/issues?labels={}&state=all&per_page=100&page=1",
        cfg.labels.area
    );
    let issue = json!({"number": 47, "title": "M39 build, area 07: the thing",
        "labels": [{"name": cfg.labels.area}], "state": "open"});
    gh.on(Method::Get, &issues, Ok(json!([])));
    gh.on(Method::Get, &issues, Ok(json!([issue])));
    gh.on(
        Method::Get,
        &format!(
            "{R}/pulls?state=open&base={}&head=Consultologist%3Am39-area-07&per_page=100&page=1",
            cfg.integration_branch
        ),
        Ok(json!([{"number": 17}])),
    );
    gh.on(
        Method::Get,
        &format!("{R}/pulls/17"),
        Ok(json!({"number": 17, "draft": false,
            "head": {"sha": HEAD, "ref": "m39-area-07"},
            "base": {"ref": cfg.integration_branch},
            "labels": [{"name": cfg.labels.area}],
            "changed_files": 2, "merge_commit_sha": HEAD})),
    );
    gh.on(
        Method::Get,
        &format!("{R}/pulls/17/files?per_page=100&page=1"),
        Ok(json!([{"filename": "src/a.rs"}, {"filename": "src/b.rs"}])),
    );
    gh.on(
        Method::Get,
        &format!("{R}/commits/{HEAD}/check-runs?per_page=100&page=1"),
        Ok(json!({"total_count": 1, "check_runs": [
            {"id": 1, "name": "test", "status": "completed", "conclusion": "success"}]})),
    );
    gh.on_comments(&first_page(47), Ok(comments_answer(vec![], vec![])));
    gh.on(
        Method::Put,
        &format!("{R}/pulls/17/merge"),
        Ok(json!({"sha": HEAD, "merged": true})),
    );
    common::pins::no_pins(&mut gh, cfg, HEAD);
    common::commits::one_commit(&mut gh, cfg, HEAD);
    gh.on(
        Method::Post,
        &format!("{R}/issues/47/labels"),
        Ok(json!([])),
    );
    gh.on(
        Method::Post,
        &format!("{R}/issues/47/comments"),
        Ok(json!({"id": 1})),
    );
    let starter = common::FakeStarter::new();
    starter.push_session(
        SessionRun {
            reply: SessionReply::Exited(0),
            accepted: None,
            unjournaled: None,
        },
        &["{\"type\":\"result\"}"],
    );
    let printed = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = std::sync::Arc::clone(&printed);
    let log = EventLog::open(&fx.paths, &fx.cfg.name, fx.now)
        .unwrap()
        .with_echo(move |l| sink.lock().unwrap().push(l.to_string()));
    let protected = Protected::for_build(&fx.cfg).unwrap();
    // The tool's own config (0.3.0, #94): its folder and file the test's, written by no other.
    let tool_dir = fx._tmp.path().join("tool/etc");
    std::fs::create_dir_all(&tool_dir).unwrap();
    let tool_config = tool_dir.join("factoryctl.toml");
    std::fs::write(
        &tool_config,
        "format = 1\n[logs]\nkeep_days = 3650\n[journal]\nstop_on_write_failure = false\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        for d in [tool_dir.parent().unwrap(), &tool_dir] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::set_permissions(&tool_config, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let d = Driver {
        gh: &gh,
        clock: &WiringClock,
        starter: &starter,
        notifier: &fx.notifier,
        probe: &NoProc,
        tamper: &Untouched,
        cfg: &fx.cfg,
        protected: &protected,
        paths: &fx.paths,
        log: &log,
        mode: Mode::Background,
        config_dir: &fx._tmp.path().join("etc"),
        usage_missed: Default::default(),
        tool_config: &tool_config,
        tool_config_owner: nix::unistd::getuid().as_raw(),
        built_seen: Default::default(),
        journal_told: Default::default(),
        named_stop: Default::default(),
    };
    let lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let disabled = Mutex::new(0);
    let disable = || {
        *disabled.lock().unwrap() += 1;
        Ok(())
    };
    let mut err = Vec::new();
    let code = run::with_disable(true, &disable, &mut err, |_| run::run_with(&d, None, lock));
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let lines = printed.lock().unwrap().clone();
    let all = lines.join("\n");
    for want in ["run started", "07", "run ended"] {
        assert!(all.to_lowercase().contains(want), "no {want:?} in\n{all}");
    }
    // Every event written was printed once.
    assert_eq!(lines.len(), fx.events().len(), "{all}");
    assert!(
        fx.events()
            .iter()
            .any(|e| matches!(e.event, Event::AreaBuilt { .. }))
    );
    // A background run disables its service; the lock is free afterwards.
    assert_eq!(*disabled.lock().unwrap(), 1);
    assert!(!RunLock::is_held_in(&fx.lock_dir, "m39").unwrap());
}

// ---- fix round 1 ----

/// Appends `text` to the file.
fn append(path: &Path, text: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

const EVENT_LINE: &str = r#"{"format":1,"time":"2026-11-23T09:00:00Z","build":"m39","run":"2026-11-23T08:00:00Z","event":"area_built","area":"00","pr":12,"merge_sha":"abc1234","head_sha":"def5678"}"#;

#[test]
fn events_and_watch_raw_print_a_split_line_once_when_whole() {
    // One follower throughout: the first poll sees half a line, the second the rest.
    let fx = Fx::new();
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![("2026-11-23T08:00:00Z", started(&["00"]))],
    );
    let log_file = fx.paths.driver_log();
    let (first, rest) = EVENT_LINE.split_at(40);
    let (first, rest) = (first.to_string(), format!("{rest}\n"));
    let printed_at = std::rc::Rc::new(std::cell::RefCell::new(Vec::<usize>::new()));
    let out = std::rc::Rc::new(std::cell::RefCell::new(Vec::<u8>::new()));
    struct Shared(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);
    impl std::io::Write for Shared {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (out_c, at_c) = (out.clone(), printed_at.clone());
    let clock = ScriptClock::new(move |n| {
        // Called after the poll of round n-1: record how many lines were printed so far.
        at_c.borrow_mut()
            .push(String::from_utf8_lossy(&out_c.borrow()).lines().count());
        match n {
            1 => append(&log_file, &first),
            3 => append(&log_file, &rest),
            _ => {}
        }
    });
    let mut err = Vec::new();
    log::events(
        &fx.paths,
        "tester",
        &clock,
        &|| clock.sleeps() >= 5,
        &mut Shared(out.clone()),
        &mut err,
    )
    .unwrap();
    let counts = printed_at.borrow().clone();
    // Initial poll: the started line. After the half line (sleep 2 sees it): still 1. Whole: 2.
    assert_eq!(
        counts[..3],
        [1, 1, 1],
        "half a line was printed early: {counts:?}"
    );
    let text = String::from_utf8(out.borrow().clone()).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert_eq!(
        text.lines().filter(|l| *l == EVENT_LINE).count(),
        1,
        "{text}"
    );

    // The same through watch raw, over a session log.
    let fx = Fx::new();
    let path = write_session_log(&fx, "00", "20261123T080000Z", &[OTHER]);
    let (first, rest) = ASSISTANT.split_at(25);
    let (first, rest) = (first.to_string(), format!("{rest}\n"));
    let out = std::rc::Rc::new(std::cell::RefCell::new(Vec::<u8>::new()));
    let counts = std::rc::Rc::new(std::cell::RefCell::new(Vec::<usize>::new()));
    let (out_c, counts_c, p) = (out.clone(), counts.clone(), path.clone());
    let clock = ScriptClock::new(move |n| {
        counts_c
            .borrow_mut()
            .push(String::from_utf8_lossy(&out_c.borrow()).lines().count());
        match n {
            1 => append(&p, &first),
            3 => append(&p, &rest),
            _ => {}
        }
    });
    watch::run(
        &fx.paths,
        "tester",
        watch::WatchMode::Raw,
        false,
        None,
        &clock,
        &|| clock.sleeps() >= 5,
        &mut Shared(out.clone()),
        &mut err,
    )
    .unwrap();
    let counts = counts.borrow().clone();
    assert_eq!(
        counts[..3],
        [1, 1, 1],
        "half a line was printed early: {counts:?}"
    );
    let text = String::from_utf8(out.borrow().clone()).unwrap();
    assert_eq!(text, format!("{OTHER}\n{ASSISTANT}\n"), "once, whole");
}

#[test]
fn events_follow_prints_a_line_appended_after_the_first_poll() {
    let fx = Fx::new();
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![("2026-11-23T08:00:00Z", started(&["00"]))],
    );
    let file = fx.paths.driver_log();
    let clock = ScriptClock::new(move |n| {
        if n == 1 {
            append(&file, &format!("{EVENT_LINE}\n"));
        }
    });
    let (mut out, mut err) = (Vec::new(), Vec::new());
    log::events(
        &fx.paths,
        "tester",
        &clock,
        &|| clock.sleeps() >= 2,
        &mut out,
        &mut err,
    )
    .unwrap();
    let text = string(out);
    assert_eq!(text.lines().count(), 2, "{text}");
    assert_eq!(text.lines().last(), Some(EVENT_LINE));
}

const OSC: &str = "\u{1b}]52;c;aGk=\u{7}";

#[test]
fn plain_makes_controls_visible() {
    use factoryctl::commands::plain;
    let rows = [
        ("escape", "a\u{1b}[31mb", "a\u{241b}[31mb"),
        ("bell", "a\u{7}b", "a\u{2407}b"),
        ("carriage return", "a\rb", "a\u{240d}b"),
        ("DEL", "a\u{7f}b", "a\u{2421}b"),
        ("C1 CSI", "a\u{9b}b", "a\\x9bb"),
        ("tab and newline stay", "a\tb\nc", "a\tb\nc"),
        ("ordinary text", "naïve 日本", "naïve 日本"),
    ];
    for (name, input, want) in rows {
        assert_eq!(plain(input), want, "row {name}");
    }
}

#[test]
fn watch_raw_is_unchanged_off_a_terminal_and_visible_on_one() {
    let fx = Fx::new();
    let line = format!(
        r#"{{"type":"user","note":"x{}y"}}"#,
        OSC.replace('\u{1b}', "\\u001b").replace('\u{7}', "\\u0007")
    );
    // A raw control byte in a non-JSON line (error output goes to the same file).
    let hostile = format!("oops {OSC} done");
    write_session_log(&fx, "00", "20261123T080000Z", &[&line, &hostile]);
    let run = |terminal: bool| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let clock = ScriptClock::new(|_| {});
        watch::run(
            &fx.paths,
            "tester",
            watch::WatchMode::Raw,
            terminal,
            None,
            &clock,
            &|| clock.sleeps() >= 1,
            &mut out,
            &mut err,
        )
        .unwrap();
        string(out)
    };
    assert_eq!(run(false), format!("{line}\n{hostile}\n"));
    let shown = run(true);
    assert!(
        !shown.contains('\u{1b}') && !shown.contains('\u{7}'),
        "{shown:?}"
    );
    assert!(
        shown.contains("oops \u{241b}]52;c;aGk=\u{2407} done"),
        "{shown:?}"
    );
}

#[test]
fn text_views_never_print_a_control_character_from_outside() {
    // watch text: a text block and a tool call carrying escapes.
    let fx = status_fx();
    let msg = json!({"type": "assistant", "message": {"content": [
        {"type": "text", "text": format!("hi {OSC}")},
        {"type": "tool_use", "name": "Bash", "input": {"command": format!("echo {OSC}")}}
    ]}})
    .to_string();
    write_session_log(&fx, "00", "20261123T080000Z", &[&msg]);
    let out = watch_out(&fx, watch::WatchMode::Text, None);
    assert!(!out.contains('\u{1b}') && !out.contains('\u{7}'), "{out:?}");
    assert!(out.contains("hi \u{241b}]52"), "{out:?}");

    // log: a GitHub-derived detail in an event.
    write_events(
        &fx,
        "2026-11-23T08:00:00Z",
        vec![(
            "2026-11-23T09:00:00Z",
            Event::StoppedForOwner {
                area: "00".into(),
                pr: None,
                reason: factoryctl::events::OwnerReason::GithubError,
                detail: format!("title {OSC}"),
            },
        )],
    );
    let (text, _) = log_show(&fx, 20);
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{7}') && text.contains("title \u{241b}"),
        "{text:?}"
    );
    // status shows the same last event, and a GitHub error text, plain.
    let mut out = Vec::new();
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(&fx),
        Err(factoryctl::github::GhError {
            status: Some(500),
            message: format!("boom {OSC}"),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    status::run(&fx.env(), &gh, "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{7}'),
        "{text:?}"
    );
    assert!(text.contains("boom \u{241b}"), "{text:?}");
    // rulings: a comment's first line and a GitHub error.
    let gh = rulings_gh(&fx, vec![comment("owner", 11, &format!("rule {OSC}"))]);
    let text = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{7}') && text.contains("rule \u{241b}"),
        "{text:?}"
    );
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(&fx),
        Err(factoryctl::github::GhError {
            status: Some(500),
            message: format!("boom {OSC}"),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    let text = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(
        !text.contains('\u{1b}') && text.contains("boom \u{241b}"),
        "{text:?}"
    );
}

#[test]
fn status_compare_paths_keep_slashes_between_segments() {
    let mut fx = status_fx();
    fx.cfg.base_branch = "release/2026 q4".into();
    fx.cfg.integration_branch = "build/m39".into();
    fx.cfg.areas.branch = "build/m39-area-{area}".into();
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(&fx),
        Ok(json!([issue_json(&fx, "01", 6, &[])])),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/pulls?state=open&base=build%2Fm39&head=Consultologist%3Abuild%2Fm39-area-01&per_page=100&page=1"),
        Ok(json!([])),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/branches/build%2Fm39-area-01"),
        Ok(json!({"commit": {"sha": "abc1234def5678",
            "commit": {"committer": {"date": "2026-11-23T09:30:00Z"}}}})),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/compare/release/2026%20q4...build/m39"),
        Ok(json!({"behind_by": 1, "ahead_by": 4})),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/compare/build/m39...build/m39-area-01"),
        Ok(json!({"behind_by": 7, "ahead_by": 1})),
    );
    let got = status_json(&fx, gh);
    assert_eq!(got["integration"]["behind_by"], 1, "{got}");
    assert_eq!(got["integration"]["ahead_by"], 4, "{got}");
    assert_eq!(got["areas"][1]["behind_integration"], 7, "{got}");
}

#[test]
fn watch_prints_the_old_logs_last_lines_before_switching() {
    let fx = Fx::new();
    let old = write_session_log(&fx, "00", "20261123T080000Z", &[EDIT]);
    let logs = fx.paths.logs();
    let clock = ScriptClock::new(move |n| {
        if n == 1 {
            // In one step: the old log gets its last line and a newer log appears.
            append(&old, &format!("{ASSISTANT}\n"));
            std::fs::write(
                logs.join("area-01-20261123T090000Z.jsonl"),
                format!("{OTHER}\n{EDIT}\n"),
            )
            .unwrap();
        }
    });
    let (mut out, mut err) = (Vec::new(), Vec::new());
    watch::run(
        &fx.paths,
        "tester",
        watch::WatchMode::Text,
        false,
        None,
        &clock,
        &|| clock.sleeps() >= 3,
        &mut out,
        &mut err,
    )
    .unwrap();
    assert_eq!(
        string(out).lines().collect::<Vec<_>>(),
        vec![
            "→ Edit: src/a.rs",
            "Reading the plan.",
            "→ Bash: cargo test",
            "=== area-01-20261123T090000Z.jsonl ===",
            "→ Edit: src/a.rs",
        ]
    );
}

type TestLoader<'a> = &'a dyn Fn(&str) -> Result<(BuildConfig, StatePaths), String>;
type TestChecker<'a> = &'a dyn Fn(
    &BuildConfig,
    &StatePaths,
    &dyn factoryctl::github::Gh,
    &Protected,
    run::Unchanged,
) -> Result<RunLock, Refusal>;

/// `run`'s wiring with `load` and `check`, a notifier that sends nothing and a clock that does
/// not wait.
fn wiring<'a>(load: TestLoader<'a>, check: TestChecker<'a>) -> run::Wiring<'a> {
    run::Wiring {
        load,
        check,
        builds_apart: &|_| Ok(()),
        notifier: &|_| Box::new(factoryctl::notify::NoNotify),
        clock: &WiringClock,
    }
}

/// Several builds installed (0.4.0, #80): with a second config that clashes or cannot be read,
/// `run foreground` and `run background` stop before any check that could reach a session (exit
/// 3, `builds_clash`, naming the file and what to do), and a background run is notified and
/// disabled. With a second config apart, the run goes on to its checks.
#[test]
fn run_stops_when_builds_clash() {
    for (case_name, apart, par) in [
        ("clashing", false, None),
        ("not valid", false, Some("[build]\nnot_a_key = 1\n")),
        ("apart", true, None),
    ] {
        for background_cmd in [false, true] {
            for background in [false, true] {
                if background_cmd && background {
                    continue;
                }
                let fx = Fx::new();
                let etc = fx._tmp.path().join("etc");
                let text = match (apart, par) {
                    (true, _) => common::par_text(fx._tmp.path()),
                    (false, Some(t)) => t.to_string(),
                    (false, None) => std::fs::read_to_string(etc.join("m39.toml")).unwrap(),
                };
                std::fs::write(etc.join("par.toml"), text).unwrap();
                let load = |_: &str| Ok((fx.cfg.clone(), fx.paths.clone()));
                let checked = std::cell::Cell::new(false);
                let check = |_: &BuildConfig,
                             _: &StatePaths,
                             _: &dyn factoryctl::github::Gh,
                             _: &Protected,
                             _: run::Unchanged|
                 -> Result<RunLock, Refusal> {
                    assert!(apart, "no check may run beside a config that clashes");
                    checked.set(true);
                    Err(Refusal {
                        problems: vec!["checks reached".into()],
                        lock: None,
                        transient: false,
                    })
                };
                let builds_apart = |b: &str| run::builds_apart_in(&etc, b);
                let w = run::Wiring {
                    load: &load,
                    check: &check,
                    builds_apart: &builds_apart,
                    notifier: &|_| Box::new(factoryctl::notify::NoNotify),
                    clock: &WiringClock,
                };
                let (count, f) = disable_counter();
                let toggle = || f(&count);
                let mut err = Vec::new();
                let code = if background_cmd {
                    run::background_with("m39", None, &w, &toggle, &mut err)
                } else {
                    run::foreground_with("m39", None, background, &w, &toggle, &mut err)
                };
                let err = String::from_utf8(err).unwrap();
                let case = format!(
                    "{case_name}: background_cmd {background_cmd}, background {background}"
                );
                if apart {
                    assert!(checked.get(), "{case}: {err}");
                    assert_ne!(code, 3, "{case}: {err}");
                    assert!(!err.contains("par.toml"), "{case}: {err}");
                    continue;
                }
                assert_eq!(code, 3, "{case}: {err}");
                for want in ["par.toml", "only when no build runs", "run the build again"] {
                    assert!(err.contains(want), "{case}: no {want:?} in {err}");
                }
                let why = if par.is_some() {
                    "is read, to keep the builds apart"
                } else {
                    "the configs m39.toml and par.toml clash"
                };
                assert!(err.contains(why), "{case}: no {why:?} in {err}");
                // Nothing enabled; a background run's service disabled once, as on every path out.
                let toggled = *count.lock().unwrap();
                assert_eq!(toggled, u32::from(background), "{case}");
            }
        }
    }
}

fn disable_counter() -> (Mutex<u32>, impl Fn(&Mutex<u32>) -> Result<(), String>) {
    (Mutex::new(0), |c| {
        *c.lock().unwrap() += 1;
        Ok(())
    })
}

/// Runs `foreground_with` over the fixture, with `load` and `check` as given; the exit code and
/// how often the service was disabled.
fn foreground_case(
    fx: &Fx,
    background: bool,
    from: Option<&str>,
    load_fails: bool,
    check_fails: bool,
) -> (u8, u32) {
    let (count, f) = disable_counter();
    let disable = || f(&count);
    let load = |_: &str| {
        if load_fails {
            Err("the config is bad".to_string())
        } else {
            Ok((fx.cfg.clone(), fx.paths.clone()))
        }
    };
    let check = |_: &BuildConfig,
                 _: &StatePaths,
                 _: &dyn factoryctl::github::Gh,
                 _: &Protected,
                 _: run::Unchanged| {
        if check_fails {
            Err(Refusal {
                problems: vec!["a check failed".to_string()],
                lock: None,
                transient: false,
            })
        } else {
            panic!("the check is meant to fail")
        }
    };
    let code = run::foreground_with(
        "m39",
        from,
        background,
        &wiring(&load, &check),
        &disable,
        &mut Vec::new(),
    );
    let n = *count.lock().unwrap();
    (code, n)
}

#[test]
fn background_run_disables_its_service_on_every_early_exit() {
    let fx = Fx::new();
    // (name, load fails, check fails, from, code)
    let rows = [
        ("bad config", true, false, None, 5),
        ("failing preflight", false, true, None, 5),
        ("unknown --from", false, false, Some("99"), 2),
    ];
    for (name, load_fails, check_fails, from, code) in rows {
        assert_eq!(
            foreground_case(&fx, true, from, load_fails, check_fails),
            (code, 1),
            "row {name}"
        );
    }
    // A foreground run has no service of its own to disable.
    assert_eq!(foreground_case(&fx, false, None, false, true), (5, 0));
}

fn background_case(fx: &Fx, from: Option<&str>, enable: Result<(), String>) -> (u8, bool, bool) {
    let load = |_: &str| Ok((fx.cfg.clone(), fx.paths.clone()));
    let check = |_: &BuildConfig,
                 _: &StatePaths,
                 _: &dyn factoryctl::github::Gh,
                 _: &Protected,
                 _: run::Unchanged| {
        RunLock::acquire_in(&fx.lock_dir, "m39").map_err(|e| Refusal {
            problems: vec![e.to_string()],
            lock: None,
            transient: false,
        })
    };
    let seen = std::cell::Cell::new(false);
    let enable = || {
        seen.set(run::from_file(&fx.paths).exists());
        enable.clone()
    };
    let code = run::background_with(
        "m39",
        from,
        &wiring(&load, &check),
        &enable,
        &mut Vec::new(),
    );
    (code, seen.get(), run::from_file(&fx.paths).exists())
}

#[test]
fn background_from_on_a_first_run_creates_the_state_folder() {
    let fx = Fx::new();
    assert!(!fx.paths.dir.exists());
    let first = fx.cfg.areas.ids[0].clone();
    let (code, existed_at_enable, left) = background_case(&fx, Some(&first), Ok(()));
    assert_eq!(code, 0);
    assert!(existed_at_enable);
    assert!(left, "the service reads and deletes it");
    assert_eq!(
        std::fs::read_to_string(run::from_file(&fx.paths)).unwrap(),
        first
    );
    assert!(!RunLock::is_held_in(&fx.lock_dir, "m39").unwrap());
}

#[test]
fn background_failed_enable_removes_the_from_file() {
    let fx = Fx::new();
    let first = fx.cfg.areas.ids[0].clone();
    let (code, seen, left) = background_case(&fx, Some(&first), Err("no bus".into()));
    assert_eq!(code, 5);
    assert!(seen, "the file was there when enable ran");
    assert!(!left);
}

#[test]
fn background_unknown_from_exits_2_and_writes_nothing() {
    let fx = Fx::new();
    let (code, seen, left) = background_case(&fx, Some("99"), Ok(()));
    assert_eq!((code, seen, left), (2, false, false));
}

#[test]
fn real_env_conversion_keeps_a_non_utf8_value() {
    use std::os::unix::ffi::OsStringExt;
    // `real_env` is `var_os` then `env_text`; setting a variable here would be `unsafe` and
    // racy with other tests' threads, so the conversion is tested on the value itself.
    assert_eq!(
        run::env_text(std::ffi::OsString::from_vec(vec![b's', 0xff])),
        "s\u{fffd}"
    );
    assert_eq!(run::real_env("FACTORYCTL_TEST_SURELY_UNSET_VARIABLE"), None);
}

// ---- the final fix wave: a run whose checks fail is never silent ----

/// A clock whose `sleep` advances `now` and is logged.
struct SleepClock {
    now: Cell<OffsetDateTime>,
    sleeps: std::cell::RefCell<Vec<Duration>>,
}

impl SleepClock {
    fn new() -> SleepClock {
        SleepClock {
            now: Cell::new(OffsetDateTime::parse("2026-11-23T12:00:00Z", &Rfc3339).unwrap()),
            sleeps: Default::default(),
        }
    }
}

impl Clock for SleepClock {
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn now(&self) -> OffsetDateTime {
        self.now.get()
    }
    fn sleep(&self, d: Duration) {
        self.sleeps.borrow_mut().push(d);
        self.now
            .set(self.now.get() + time::Duration::try_from(d).unwrap());
    }
}

/// Runs `checked` over the fixture with the scripted refusals (`None` passes), `background`
/// as given; the outcome, the sleeps and what went to standard error.
fn checked_case(
    fx: &Fx,
    background: bool,
    script: Vec<Option<(bool, bool)>>,
) -> (Result<RunLock, u8>, Vec<Duration>, String) {
    // (after the lock, transient), or None to pass.
    let clock = SleepClock::new();
    let script = std::cell::RefCell::new(std::collections::VecDeque::from(script));
    let mut check = || {
        let next = {
            let mut q = script.borrow_mut();
            if q.len() > 1 {
                q.pop_front().unwrap()
            } else {
                *q.front().unwrap()
            }
        };
        let lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
        match next {
            None => Ok(lock),
            Some((after_lock, transient)) => Err(Refusal {
                problems: vec![
                    "The session socket did not answer doctor".to_string(),
                    "Cannot read the rules on branch main".to_string(),
                ],
                lock: after_lock.then_some(lock),
                transient: after_lock && transient,
            }),
        }
    };
    let setup = run::Setup {
        cfg: &fx.cfg,
        paths: &fx.paths,
        clock: &clock,
        notifier: &fx.notifier,
        mode: if background {
            Mode::Background
        } else {
            Mode::Foreground
        },
        unattended: background,
    };
    let mut err = Vec::new();
    let got = run::checked(&setup, &mut check, &mut err);
    let sleeps = clock.sleeps.borrow().clone();
    (got, sleeps, String::from_utf8(err).unwrap())
}

/// The Critical: a failure after the lock writes `run_ended` (`setup`, the problems), notifies
/// once and sets `last_exit` 5, in the background and in the foreground alike; the lock is free
/// afterwards.
#[test]
fn setup_failure_after_the_lock_is_recorded() {
    for (row, background) in [("background", true), ("foreground", false)] {
        let fx = Fx::new();
        let (got, sleeps, err) = checked_case(&fx, background, vec![Some((true, false))]);
        assert!(matches!(got, Err(5)), "row {row}");
        assert!(
            sleeps.is_empty(),
            "row {row}: a lasting failure is not retried"
        );
        assert!(err.contains("did not answer doctor"), "row {row}: {err}");
        let events = fx.events();
        assert_eq!(events.len(), 1, "row {row}");
        assert_eq!(
            events[0].event,
            Event::RunEnded {
                exit_code: 5,
                reason: RunEndReason::Setup,
                detail: "The session socket did not answer doctor; Cannot read the rules on \
                         branch main"
                    .to_string(),
                totals: Some(factoryctl::state::Totals::default()),
                after: None,
            },
            "row {row}"
        );
        let sent = fx.notifier.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), 1, "row {row}: {sent:?}");
        assert_eq!(sent[0].0, "factoryctl m39", "row {row}");
        assert!(sent[0].1.contains("setup"), "row {row}: {sent:?}");
        assert!(sent[0].1.contains("did not answer doctor"), "row {row}");
        let status = DriverStatus::read(&fx.paths).unwrap().unwrap();
        assert_eq!(status.last_exit, Some(5), "row {row}");
        let mode = if background {
            Mode::Background
        } else {
            Mode::Foreground
        };
        assert_eq!(status.mode, mode, "row {row}");
        assert!(
            !RunLock::is_held_in(&fx.lock_dir, "m39").unwrap(),
            "row {row}"
        );
    }
}

/// A background run tries a transient failure again a minute later; when it clears, the run
/// starts, and nothing was written or notified for the failed try.
#[test]
fn background_transient_failure_retried_then_starts() {
    let fx = Fx::new();
    let (got, sleeps, err) = checked_case(&fx, true, vec![Some((true, true)), None]);
    let lock = got.expect("the second try passed");
    assert!(RunLock::is_held_in(&fx.lock_dir, "m39").unwrap());
    drop(lock);
    assert_eq!(sleeps, [Duration::from_secs(60)]);
    assert!(err.contains("run again"), "{err}");
    assert!(fx.events().is_empty());
    assert!(fx.notifier.sent.lock().unwrap().is_empty());
}

/// A transient failure that lasts: ten minutes of tries a minute apart, then `run_ended`.
#[test]
fn background_transient_failure_gives_up_after_ten_minutes() {
    let fx = Fx::new();
    let (got, sleeps, _) = checked_case(&fx, true, vec![Some((true, true))]);
    assert!(matches!(got, Err(5)));
    assert_eq!(sleeps, vec![Duration::from_secs(60); 10]);
    assert_eq!(fx.events().len(), 1);
    assert_eq!(fx.notifier.sent.lock().unwrap().len(), 1);
    assert_eq!(
        DriverStatus::read(&fx.paths).unwrap().unwrap().last_exit,
        Some(5)
    );
}

/// At a terminal, nothing is retried: the owner reads the problems now.
#[test]
fn foreground_transient_failure_not_retried() {
    let fx = Fx::new();
    let (got, sleeps, _) = checked_case(&fx, false, vec![Some((true, true)), None]);
    assert!(matches!(got, Err(5)));
    assert!(sleeps.is_empty());
    assert_eq!(fx.events().len(), 1);
}

/// Before the lock (check 1, the lock itself): one message, nothing written; a background run
/// also notifies, since nobody is at a terminal.
#[test]
fn failure_before_the_lock_writes_nothing() {
    for (row, background, notified) in [("background", true, 1), ("foreground", false, 0)] {
        let fx = Fx::new();
        let (got, sleeps, err) = checked_case(&fx, background, vec![Some((false, true))]);
        assert!(matches!(got, Err(5)), "row {row}");
        assert!(sleeps.is_empty(), "row {row}");
        assert!(err.contains("did not answer doctor"), "row {row}: {err}");
        assert!(!fx.paths.driver_log().exists(), "row {row}");
        assert!(!fx.paths.status().exists(), "row {row}");
        let sent = fx.notifier.sent.lock().unwrap().clone();
        assert_eq!(sent.len(), notified, "row {row}: {sent:?}");
        if notified == 1 {
            assert_eq!(sent[0].0, "factoryctl m39");
            assert!(sent[0].1.contains("did not answer doctor"), "{sent:?}");
        }
    }
}

/// Through `run foreground`: a check failing after the lock writes `run_ended` with the
/// problems.
#[test]
fn foreground_with_records_a_failure_after_the_lock() {
    let fx = Fx::new();
    let load = |_: &str| Ok((fx.cfg.clone(), fx.paths.clone()));
    let check = |_: &BuildConfig,
                 _: &StatePaths,
                 _: &dyn factoryctl::github::Gh,
                 _: &Protected,
                 _: run::Unchanged| {
        Err(Refusal {
            problems: vec!["A stop is pending".to_string()],
            lock: Some(RunLock::acquire_in(&fx.lock_dir, "m39").unwrap()),
            transient: false,
        })
    };
    let code = run::foreground_with(
        "m39",
        None,
        false,
        &wiring(&load, &check),
        &|| Ok(()),
        &mut Vec::new(),
    );
    assert_eq!(code, 5);
    let events = fx.events();
    assert!(
        matches!(&events[..], [e] if matches!(&e.event,
            Event::RunEnded { reason: RunEndReason::Setup, detail, .. } if detail == "A stop is pending")),
        "{events:?}"
    );
}

/// A notifier that can be handed out as a `Box<dyn Notifier>` and still read afterwards.
#[derive(Clone, Default)]
struct SharedRec(std::sync::Arc<Mutex<Vec<(String, String)>>>);

impl Notifier for SharedRec {
    fn notify(&self, title: &str, message: &str) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .push((title.to_string(), message.to_string()));
        Ok(())
    }
}

/// A run is never silent: when the event log cannot be opened after the lock, a background
/// run notifies the error (nobody is at a terminal); a foreground run prints it, as before.
/// Both exit 5.
#[test]
fn log_not_opened_after_the_lock_notifies_in_the_background() {
    for (row, background, notified) in [("background", true, 1), ("foreground", false, 0)] {
        let fx = Fx::new();
        fx.paths.ensure().unwrap();
        // A folder in the log's place: opening it to append fails.
        std::fs::create_dir_all(fx.paths.driver_log()).unwrap();
        let rec = SharedRec::default();
        let factory = {
            let rec = rec.clone();
            move |_: &BuildConfig| Box::new(rec.clone()) as Box<dyn Notifier>
        };
        let load = |_: &str| Ok((fx.cfg.clone(), fx.paths.clone()));
        let check = |_: &BuildConfig,
                     _: &StatePaths,
                     _: &dyn factoryctl::github::Gh,
                     _: &Protected,
                     _: run::Unchanged| {
            Ok(RunLock::acquire_in(&fx.lock_dir, "m39").unwrap())
        };
        let w = run::Wiring {
            load: &load,
            check: &check,
            builds_apart: &|_| Ok(()),
            notifier: &factory,
            clock: &WiringClock,
        };
        let mut err = Vec::new();
        let code = run::foreground_with("m39", None, background, &w, &|| Ok(()), &mut err);
        assert_eq!(code, 5, "row {row}");
        let err = String::from_utf8(err).unwrap();
        assert!(err.contains("driver.log"), "row {row}: {err}");
        let sent = rec.0.lock().unwrap().clone();
        assert_eq!(sent.len(), notified, "row {row}: {sent:?}");
        if notified == 1 {
            assert_eq!(sent[0].0, "factoryctl m39", "row {row}");
            assert!(sent[0].1.contains("driver.log"), "row {row}: {sent:?}");
        }
        assert!(
            !RunLock::is_held_in(&fx.lock_dir, "m39").unwrap(),
            "row {row}"
        );
        // Best effort, in the background: `driver.json` names the exit.
        let last_exit = DriverStatus::read(&fx.paths)
            .unwrap()
            .and_then(|s| s.last_exit);
        let want = background.then_some(5);
        assert_eq!(last_exit, want, "row {row}");
        if let Some(s) = DriverStatus::read(&fx.paths).unwrap() {
            assert_eq!(s.mode, Mode::Background, "row {row}");
            assert_eq!((s.session, s.area), (None, None), "row {row}");
        }
    }
}

/// What a run of [`changed_config_case`] left.
struct ChangedConfig {
    code: u8,
    checks: u32,
    loads: u32,
    err: String,
    sent: Vec<(String, String)>,
}

/// `run` with a `load` that gives the fixture's config `same` times and then `then`, over a check
/// that, as preflight does, takes the lock, asks whether the config is unchanged, and only then
/// fails for GitHub `transient` times. It must be refused before a check passes.
fn changed_config_case(
    fx: &Fx,
    background: bool,
    same: u32,
    then: Result<BuildConfig, String>,
    transient: u32,
) -> ChangedConfig {
    let (loads, checks) = (Cell::new(0), Cell::new(0));
    let load = |_: &str| {
        loads.set(loads.get() + 1);
        let cfg = if loads.get() <= same {
            fx.cfg.clone()
        } else {
            then.clone()?
        };
        let paths = StatePaths::for_build(&cfg);
        Ok((cfg, paths))
    };
    let check = |_: &BuildConfig,
                 _: &StatePaths,
                 _: &dyn factoryctl::github::Gh,
                 _: &Protected,
                 unchanged: run::Unchanged| {
        checks.set(checks.get() + 1);
        let lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
        let (problem, transient) = match unchanged() {
            Err(e) => (e, false),
            Ok(()) if checks.get() <= transient => ("GitHub is down".to_string(), true),
            Ok(()) => panic!("the run would start on the config from before the change"),
        };
        Err(Refusal {
            problems: vec![problem],
            lock: Some(lock),
            transient,
        })
    };
    let rec = SharedRec::default();
    let notifier = {
        let rec = rec.clone();
        move |_: &BuildConfig| Box::new(rec.clone()) as Box<dyn Notifier>
    };
    let w = run::Wiring {
        notifier: &notifier,
        ..wiring(&load, &check)
    };
    let mut err = Vec::new();
    let code = run::foreground_with("m39", None, background, &w, &|| Ok(()), &mut err);
    ChangedConfig {
        code,
        checks: checks.get(),
        loads: loads.get(),
        err: String::from_utf8(err).unwrap(),
        sent: rec.0.lock().unwrap().clone(),
    }
}

/// A config that changed, or no longer loads, between the run's first read and the lock (an `add`
/// in a background run's retry wait, say) refuses the run as a setup failure, whichever try of the
/// checks finds it: recorded, notified, not tried again.
#[test]
fn a_config_changed_while_the_run_starts_is_refused() {
    const CHANGED: &str =
        "the config changed while the run started; nothing was started: run again";
    // (row, background, loads that give the same config, tries that fail for GitHub)
    for (row, background, same, transient) in [
        ("foreground", false, 1, 0),
        ("background", true, 1, 0),
        ("background, in the retry wait", true, 2, 1),
        ("background, in the third wait", true, 4, 3),
    ] {
        for loads in [true, false] {
            let fx = Fx::new();
            let then = if loads {
                let mut cfg = fx.cfg.clone();
                cfg.protected_extra.push("spec/".to_string());
                Ok(cfg)
            } else {
                Err("m39.toml: expected a value".to_string())
            };
            let got = changed_config_case(&fx, background, same, then, transient);
            let case = format!("{row}, loads {loads}: {}", got.err);
            assert_eq!(got.code, 5, "{case}");
            assert_eq!((got.checks, got.loads), (transient + 1, same + 1), "{case}");
            assert!(got.err.contains(CHANGED), "{case}");
            assert_eq!(got.err.contains("expected a value"), !loads, "{case}");
            let events = fx.events();
            assert!(
                matches!(&events[..], [e] if matches!(&e.event,
                    Event::RunEnded { exit_code: 5, reason: RunEndReason::Setup, detail, .. }
                        if detail.starts_with(CHANGED))),
                "{case}: {events:?}"
            );
            assert_eq!(got.sent.len(), 1, "{case}: {:?}", got.sent);
            assert!(got.sent[0].1.contains(CHANGED), "{case}: {:?}", got.sent);
            assert!(!RunLock::is_held_in(&fx.lock_dir, "m39").unwrap(), "{case}");
        }
    }
}

/// `run background`'s own checks at the terminal make the same comparison, and enable nothing.
#[test]
fn run_background_does_not_enable_after_a_changed_config() {
    let fx = Fx::new();
    let loads = Cell::new(0);
    let load = |_: &str| {
        loads.set(loads.get() + 1);
        let mut cfg = fx.cfg.clone();
        if loads.get() > 1 {
            cfg.protected_extra.push("spec/".to_string());
        }
        Ok((cfg, fx.paths.clone()))
    };
    let check = |_: &BuildConfig,
                 _: &StatePaths,
                 _: &dyn factoryctl::github::Gh,
                 _: &Protected,
                 unchanged: run::Unchanged| {
        let lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
        match unchanged() {
            Ok(()) => Ok(lock),
            Err(e) => Err(Refusal {
                problems: vec![e],
                lock: Some(lock),
                transient: false,
            }),
        }
    };
    let enable = || -> Result<(), String> { panic!("the service must not be enabled") };
    let mut err = Vec::new();
    let code = run::background_with("m39", None, &wiring(&load, &check), &enable, &mut err);
    let err = string(err);
    assert_eq!(code, 5, "{err}");
    assert!(
        err.contains("the config changed while the run started"),
        "{err}"
    );
}

// ---- grant and accept when the event cannot be written ----

/// The change was made, but the event could not be written: said as such, and an error.
#[test]
fn grant_made_but_event_not_written() {
    let fx = Fx::new();
    fx.paths.ensure().unwrap();
    // A folder in the log's place: opening it to append fails.
    std::fs::create_dir_all(fx.paths.driver_log()).unwrap();
    let (r, _, _) = grant_out(&fx, "00", 2);
    let e = r.unwrap_err();
    assert!(
        e.starts_with(
            "granted 2 more sessions to area 00 (2 in all), but the event could not be written: "
        ),
        "{e}"
    );
    assert_eq!(Counts::load(&fx.paths).unwrap().granted("00"), 2);
}

#[test]
fn accept_made_but_event_not_written() {
    let fx = Fx::new();
    fx.paths.ensure().unwrap();
    std::fs::create_dir_all(fx.paths.driver_log()).unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let e = accept_config(&fx, &mut out, &mut err).unwrap_err();
    assert!(
        e.starts_with("the accept request for build m39 was written (it applies at the next session), but the event could not be written: "),
        "{e}"
    );
    assert!(fx.paths.accept_config().exists());
}

// ---- the final wave's minors ----

/// What `status` could not read is printed through `plain()`: a state path holding an escape
/// cannot reach the terminal raw.
#[test]
fn status_unreadable_text_is_plain() {
    let mut fx = status_fx();
    fx.cfg.state = fx.root().join("st\x1bate");
    fx.paths = StatePaths::for_build(&fx.cfg);
    fx.paths.ensure().unwrap();
    std::fs::write(fx.paths.status(), "not json").unwrap();
    let mut out = Vec::new();
    status::run(&fx.env(), &status_gh(&fx), "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    assert!(!text.contains('\x1b'), "{text:?}");
    assert!(text.contains("st\u{241b}ate"), "{text}");
}

/// A panic in the body still disables a background run's service.
#[test]
fn with_disable_runs_on_panic() {
    let disabled = std::sync::atomic::AtomicU32::new(0);
    let disable = || {
        disabled.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    };
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run::with_disable(true, &disable, &mut Vec::new(), |_| {
            panic!("the driver panicked")
        })
    }));
    assert!(got.is_err());
    assert_eq!(disabled.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// `systemctl --user` without the driver user's runtime folder: the error says how to run it.
#[test]
fn systemctl_error_hints_the_runtime_folder() {
    let hint = run::runtime_hint("Failed to connect to bus: No medium found", "driver", 1001);
    assert!(hint.contains("machinectl shell driver@"), "{hint}");
    assert!(hint.contains("XDG_RUNTIME_DIR=/run/user/1001"), "{hint}");
    // Read right for both uses: a `systemctl` failure and the run lock.
    assert!(
        hint.contains(
            "The driver user's runtime folder /run/user/1001 is needed (for `systemctl --user` \
             and the run lock)"
        ),
        "{hint}"
    );
    assert_eq!(run::runtime_hint("Unit not found", "driver", 1001), "");
}

/// A compare error that is not a 404 marks only `behind` as unreadable: the area keeps its state,
/// its pull request, its checks and its last commit.
fn compare_error_gh(fx: &Fx) -> FakeGh {
    let mut gh = FakeGh::new();
    gh.on(
        Method::Get,
        &issues_path(fx),
        Ok(json!([issue_json(fx, "01", 6, &[])])),
    );
    gh.on(
        Method::Get,
        &prs_path("open", "01"),
        Ok(json!([{"number": 14}])),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/pulls/14"),
        Ok(json!({
            "number": 14, "draft": false, "labels": [], "changed_files": 3,
            "head": {"sha": "abc1234def5678", "ref": "m39-area-01"},
            "base": {"ref": "m39-build"}
        })),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/commits/abc1234def5678/check-runs?per_page=100&page=1"),
        Ok(json!({"total_count": 1, "check_runs": [
            {"id": 1, "name": "test", "status": "completed", "conclusion": "success"}
        ]})),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/branches/m39-area-01"),
        Ok(json!({"commit": {"sha": "abc1234def5678",
            "commit": {"committer": {"date": "2026-11-23T09:30:00Z"}}}})),
    );
    gh.on(
        Method::Get,
        &format!("{REPO}/compare/m39-build...m39-area-01"),
        Err(factoryctl::github::GhError {
            status: Some(500),
            message: "compare boom".into(),
            kind: factoryctl::github::GhErrorKind::Other,
        }),
    );
    gh
}

#[test]
fn status_compare_error_marks_only_behind() {
    let fx = status_fx();
    let gh = compare_error_gh(&fx);
    let got = status_json(&fx, gh);
    let area = &got["areas"][1];
    assert_eq!(area["state"], "in_progress", "{got}");
    assert_eq!(area["pr"], 14, "{got}");
    assert_eq!(area["checks"], "passing", "{got}");
    assert_eq!(area["last_commit"]["sha"], "abc1234def5678", "{got}");
    assert!(area["behind_integration"].is_null(), "{got}");
    assert!(
        area["behind_error"]
            .as_str()
            .unwrap()
            .contains("compare boom"),
        "{got}"
    );
    assert!(area["error"].is_null(), "{got}");
    // Text: the line keeps the rest and says the comparison could not be read.
    let mut out = Vec::new();
    status::run(
        &fx.env(),
        &compare_error_gh(&fx),
        "tester",
        false,
        PLAIN,
        &mut out,
    )
    .unwrap();
    let text = string(out);
    assert!(
        text.contains("last commit abc1234 at 2026-11-23T09:30:00Z, behind m39-build: could not read (GitHub: compare boom"),
        "{text}"
    );
}

/// A log replaced by another file (a new inode) is followed from its start, even when the new
/// file is as long as or longer than the old one.
#[test]
fn tail_follows_a_replaced_file_of_equal_or_larger_size() {
    for (name, new_text) in [
        ("equal", "c\nd\n"),
        ("larger", "c\nd\ne\nf\n"),
        ("much larger", "c\nd\ne\nf\ng\nh\n"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        std::fs::write(&path, "a\nb\n").unwrap();
        let mut tail = factoryctl::commands::log::Tail::new(&path);
        assert_eq!(tail.poll().unwrap(), vec!["a", "b"], "{name}");
        let next = dir.path().join("log.next");
        std::fs::write(&next, new_text).unwrap();
        std::fs::rename(&next, &path).unwrap();
        let want: Vec<&str> = new_text.lines().collect();
        assert_eq!(tail.poll().unwrap(), want, "{name}");
        assert!(tail.poll().unwrap().is_empty(), "{name}");
    }
}

/// An unterminated last line of the old file is printed before the switch to its replacement,
/// and a file that is gone and comes back is read from its start.
#[test]
fn tail_keeps_the_old_files_unterminated_last_line_at_a_switch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log");
    std::fs::write(&path, "a\nb").unwrap();
    let mut tail = factoryctl::commands::log::Tail::new(&path);
    assert_eq!(tail.poll().unwrap(), vec!["a"]);
    let next = dir.path().join("log.next");
    std::fs::write(&next, "c\n").unwrap();
    std::fs::rename(&next, &path).unwrap();
    assert_eq!(tail.poll().unwrap(), vec!["b", "c"]);
    // Gone, then back.
    std::fs::write(&path, "c\nd").unwrap();
    assert!(tail.poll().unwrap().is_empty());
    std::fs::remove_file(&path).unwrap();
    assert_eq!(tail.poll().unwrap(), vec!["d"]);
    std::fs::write(&path, "e\n").unwrap();
    assert_eq!(tail.poll().unwrap(), vec!["e"]);
    // Truncated in place: read from the start.
    std::fs::write(&path, "e\nfff\n").unwrap();
    assert_eq!(tail.poll().unwrap(), vec!["fff"]);
    std::fs::write(&path, "x\n").unwrap();
    assert_eq!(tail.poll().unwrap(), vec!["x"]);
}

/// `watch` prints the old log's unterminated last line before the header of the newer log.
#[test]
fn watch_keeps_the_old_logs_unterminated_line_at_a_switch() {
    let fx = Fx::new();
    let old = write_session_log(&fx, "00", "20261123T080000Z", &[EDIT]);
    let logs = fx.paths.logs();
    let clock = ScriptClock::new(move |n| {
        if n == 1 {
            append(&old, ASSISTANT);
            std::fs::write(
                logs.join("area-01-20261123T090000Z.jsonl"),
                format!("{EDIT}\n"),
            )
            .unwrap();
        }
    });
    let (mut out, mut err) = (Vec::new(), Vec::new());
    watch::run(
        &fx.paths,
        "tester",
        watch::WatchMode::Text,
        false,
        None,
        &clock,
        &|| clock.sleeps() >= 3,
        &mut out,
        &mut err,
    )
    .unwrap();
    assert_eq!(
        string(out).lines().collect::<Vec<_>>(),
        vec![
            "→ Edit: src/a.rs",
            "Reading the plan.",
            "→ Bash: cargo test",
            "=== area-01-20261123T090000Z.jsonl ===",
            "→ Edit: src/a.rs",
        ]
    );
}

/// `rulings` shows a ruling's hidden characters escaped (a right-to-left override).
#[test]
fn rulings_escape_hidden_characters() {
    let fx = status_fx();
    let gh = rulings_gh(&fx, vec![comment("owner", 11, "Use \u{202E}this\u{202C}")]);
    let out = rulings_out(&fx, &gh, Ok(false), Some("03"));
    assert!(out.contains("Use \\u{202E}this\\u{202C}"), "{out}");
    assert!(!out.contains('\u{202E}'), "{out:?}");
}

// ---- 0.4.0, #114: a stop naming an area ----

/// `stop <cmd> m39 --after <area>`, with `gh` for the read of whether the area is built.
fn stop_after_out(
    fx: &Fx,
    gh: &FakeGh,
    cmd: StopCmd,
    area: &str,
    confirm: accept::Confirm,
) -> (Result<(), String>, String) {
    let mut out = Vec::new();
    let r = stop::run(&fx.env(), gh, cmd, Some(area), confirm, PLAIN, &mut out);
    (r, String::from_utf8(out).unwrap())
}

fn named(mode: StopMode, area: &str) -> Option<Stop> {
    Some(Stop {
        mode,
        after: Some(area.into()),
    })
}

#[test]
fn stop_after_refuses_an_area_not_in_ids() {
    for running in [false, true] {
        let fx = status_fx();
        let _lock = running.then(|| RunLock::acquire_in(&fx.lock_dir, "m39").unwrap());
        for cmd in [StopCmd::Session, StopCmd::Area] {
            let (r, text) = stop_after_out(&fx, &FakeGh::new(), cmd, "99", yes());
            assert_eq!(
                r.unwrap_err(),
                "area 99 is not an area of build m39 (its areas: 00, 01, 02, 03); no stop was \
                 written",
                "{cmd:?} {running}"
            );
            assert!(text.is_empty(), "{cmd:?} {running}: nothing asked: {text}");
            assert!(!fx.paths.stop().exists(), "{cmd:?} {running}");
        }
    }
}

/// With a driver running, the running area and the order of `ids` tell what the run has passed:
/// GitHub is not read (the fake has no answer scripted, so a read would warn).
#[test]
fn stop_after_with_a_driver_refuses_an_area_before_the_running_one() {
    let fx = status_fx();
    fx.paths.ensure().unwrap();
    driver_status(None).write(&fx.paths).unwrap();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let (r, _) = stop_after_out(
        &fx,
        &FakeGh::new(),
        StopCmd::Area,
        "02",
        accept::Confirm::NoTerminal,
    );
    assert_eq!(
        r.unwrap_err(),
        "area 02 comes before area 03, the one running now, so the run has passed it; no stop \
         was written"
    );
    assert!(!fx.paths.stop().exists());
    for (cmd, mode) in [
        (StopCmd::Area, StopMode::Area),
        (StopCmd::Session, StopMode::Session),
    ] {
        // The running area itself may be named.
        {
            let area = "03";
            let (r, text) =
                stop_after_out(&fx, &FakeGh::new(), cmd, area, accept::Confirm::NoTerminal);
            r.unwrap();
            assert!(!text.contains("Warning"), "{text}");
            assert!(!text.contains("[y/N]"), "{text}");
            assert!(
                text.starts_with(&format!(
                    "Stop {} after {area} set for build m39",
                    mode.as_str()
                )),
                "{text}"
            );
            assert!(
                text.contains("Withdraw it with `factoryctl stop clear m39`."),
                "{text}"
            );
            assert_eq!(read_stop(&fx.paths).unwrap(), named(mode, area));
        }
    }
    assert_eq!(
        std::fs::read_to_string(fx.paths.stop()).unwrap(),
        "session after 03\n"
    );
}

/// With no driver running, GitHub says whether the area is built: a built one is refused before
/// anything is asked.
#[test]
fn stop_after_with_no_driver_refuses_a_built_area() {
    let fx = status_fx();
    let gh = status_gh_areas(&fx);
    for cmd in [StopCmd::Session, StopCmd::Area] {
        let (r, text) = stop_after_out(&fx, &gh, cmd, "00", yes());
        assert_eq!(
            r.unwrap_err(),
            "area 00 is already built; no stop was written",
            "{cmd:?}"
        );
        assert!(text.is_empty(), "{cmd:?}: {text}");
        assert!(!fx.paths.stop().exists(), "{cmd:?}");
    }
}

/// An unbuilt area with no driver running: plan 1's question, in words that fit a stop kept for
/// the next run, and `run` goes on with it.
#[test]
fn stop_after_with_no_driver_asks_then_sets() {
    let fx = status_fx();
    let gh = status_gh_areas(&fx);
    let (r, text) = stop_after_out(&fx, &gh, StopCmd::Area, "01", yes());
    r.unwrap();
    assert!(
        text.starts_with(
            "No driver of build m39 is running now: a stop set now is kept for your next run, \
             which stops at area 01. Set the stop anyway? [y/N] "
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "Stop area after 01 set for build m39: the driver stops once area 01 is built, \
             before the next area's first session."
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "A run started now goes on, and obeys it; withdraw it with `factoryctl stop clear \
             m39`."
        ),
        "{text}"
    );
    assert!(!text.contains("refuses to start"), "{text}");
    assert_eq!(read_stop(&fx.paths).unwrap(), named(StopMode::Area, "01"));

    // No terminal: nothing set, and the command to run names the area.
    let fx = status_fx();
    let (r, _) = stop_after_out(
        &fx,
        &gh,
        StopCmd::Session,
        "02",
        accept::Confirm::NoTerminal,
    );
    assert_eq!(
        r.unwrap_err(),
        "a stop with no driver running is set only on confirmation at a terminal: run \
         `factoryctl stop session m39 --after 02` on a terminal; no stop was written"
    );
    assert!(!fx.paths.stop().exists());
}

/// Choice 7: with no driver running, a read of GitHub that fails sets the stop with a warning.
#[test]
fn stop_after_with_no_driver_and_github_unreadable_warns_and_sets() {
    let fx = status_fx();
    let (r, text) = stop_after_out(&fx, &FakeGh::new(), StopCmd::Session, "02", yes());
    r.unwrap();
    assert!(
        text.starts_with("Warning: whether area 02 is built could not be read from GitHub ("),
        "{text}"
    );
    assert!(text.contains("the stop is set all the same."), "{text}");
    assert!(
        text.contains(
            "Stop session after 02 set for build m39: the driver stops when the next session of \
             area 02 ends (or a wait in it), before the next session or gate pass."
        ),
        "{text}"
    );
    assert_eq!(
        read_stop(&fx.paths).unwrap(),
        named(StopMode::Session, "02")
    );
}

/// A new stop replaces the one pending, and says what it replaced.
#[test]
fn stop_after_replaces_the_pending_stop_and_says_so() {
    let fx = status_fx();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let gh = FakeGh::new();
    let none = accept::Confirm::NoTerminal;
    let (r, text) = stop_after_out(&fx, &gh, StopCmd::Area, "02", none);
    r.unwrap();
    assert!(!text.contains("replaces"), "{text}");
    let (r, text) = stop_after_out(
        &fx,
        &gh,
        StopCmd::Session,
        "03",
        accept::Confirm::NoTerminal,
    );
    r.unwrap();
    assert!(
        text.contains("It replaces the pending area after 02 stop."),
        "{text}"
    );
    let text = stop_out(&fx, StopCmd::Area, accept::Confirm::NoTerminal).unwrap();
    assert!(
        text.contains("It replaces the pending session after 03 stop."),
        "{text}"
    );
    assert_eq!(
        read_stop(&fx.paths).unwrap(),
        Some(Stop::from(StopMode::Area))
    );
    // The same stop again replaces nothing.
    let text = stop_out(&fx, StopCmd::Area, accept::Confirm::NoTerminal).unwrap();
    assert!(!text.contains("replaces"), "{text}");
    // A stop file that cannot be read is replaced, and named.
    std::fs::write(fx.paths.stop(), "later\n").unwrap();
    let (r, text) = stop_after_out(&fx, &gh, StopCmd::Area, "03", accept::Confirm::NoTerminal);
    r.unwrap();
    assert!(
        text.contains("It replaces the stop file, which could not be read ("),
        "{text}"
    );
    assert_eq!(read_stop(&fx.paths).unwrap(), named(StopMode::Area, "03"));
}

#[test]
fn stop_abort_names_no_area() {
    let fx = status_fx();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let (r, _) = stop_after_out(
        &fx,
        &FakeGh::new(),
        StopCmd::Abort,
        "02",
        accept::Confirm::NoTerminal,
    );
    assert_eq!(
        r.unwrap_err(),
        "`stop abort` names no area; no stop was written"
    );
    assert!(!fx.paths.stop().exists());
}

#[test]
fn stop_status_and_clear_name_the_area() {
    let fx = status_fx();
    fx.paths.ensure().unwrap();
    write_stop(&fx.paths, named(StopMode::Area, "02").unwrap()).unwrap();
    let text = stop_out(&fx, StopCmd::Status, accept::Confirm::NoTerminal).unwrap();
    assert!(
        text.contains(
            "Stop: area after 02 pending: the driver stops once area 02 is built, before the \
             next area's first session"
        ),
        "{text}"
    );
    write_stop(&fx.paths, named(StopMode::Session, "03").unwrap()).unwrap();
    let text = stop_out(&fx, StopCmd::Status, accept::Confirm::NoTerminal).unwrap();
    assert!(
        text.contains("Stop: session after 03 pending: the driver stops when the next session"),
        "{text}"
    );
    let text = stop_out(&fx, StopCmd::Clear, accept::Confirm::NoTerminal).unwrap();
    assert!(
        text.contains("The session after 03 stop of build m39 is withdrawn."),
        "{text}"
    );
    assert!(!fx.paths.stop().exists());
}

/// `status` and `list` show the area a pending stop names: `stop` keeps the mode, and
/// `stop_after` is added (omitted when none, as `status_json_shape` and `list_json_shape` show).
#[test]
fn status_and_list_show_the_area_a_stop_names() {
    let fx = status_fx();
    fx.paths.ensure().unwrap();
    write_stop(&fx.paths, named(StopMode::Area, "02").unwrap()).unwrap();
    let got = status_json(&fx, status_gh(&fx));
    assert_eq!(got["driver"]["stop"], json!("area"), "{got}");
    assert_eq!(got["driver"]["stop_after"], json!("02"), "{got}");
    let mut out = Vec::new();
    status::run(&fx.env(), &status_gh(&fx), "tester", false, PLAIN, &mut out).unwrap();
    let text = string(out);
    assert!(text.contains("  stop: area after 02 pending"), "{text}");

    let fx = list_fx();
    fx.paths.ensure().unwrap();
    write_stop(&fx.paths, named(StopMode::Session, "05").unwrap()).unwrap();
    let text = list_out(&fx, false);
    assert!(text.contains("stop: session after 05 pending"), "{text}");
    let got: Value = serde_json::from_str(&list_out(&fx, true)).unwrap();
    assert_eq!(got[0]["stop"], json!("session"), "{got}");
    assert_eq!(got[0]["stop_after"], json!("05"), "{got}");
}

/// Fix round 1: with a driver running whose `driver.json` names no area yet (it is starting),
/// a stop naming an area of the build is set; GitHub is not read.
#[test]
fn stop_after_with_a_driver_naming_no_area_yet_sets_it() {
    let fx = status_fx();
    fx.paths.ensure().unwrap();
    let mut s = driver_status(None);
    s.area = None;
    s.session = None;
    s.write(&fx.paths).unwrap();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    let (r, text) = stop_after_out(
        &fx,
        &FakeGh::new(),
        StopCmd::Area,
        "00",
        accept::Confirm::NoTerminal,
    );
    r.unwrap();
    assert!(!text.contains("Warning"), "{text}");
    assert!(
        text.starts_with("Stop area after 00 set for build m39"),
        "{text}"
    );
    assert_eq!(read_stop(&fx.paths).unwrap(), named(StopMode::Area, "00"));
}

// ---- the server lock (choice 3, #80) ----

/// `list` names the build holding the server lock, in its text and in each row's JSON; free, it
/// says no build is running; not as the package makes it, it says why.
#[test]
fn list_names_the_server_lock_holder() {
    let fx = list_fx();
    let out = list_out(&fx, false);
    assert!(out.contains("server: no build is running"), "{out}");
    let rows: Value = serde_json::from_str(&list_out(&fx, true)).unwrap();
    assert_eq!(rows[0]["server_lock_held_by"], Value::Null, "{rows}");
    let par = common::server_lock_at(&fx.server_lock)
        .acquire("par")
        .unwrap();
    let out = list_out(&fx, false);
    assert!(
        out.contains(
            "server: build par is running; any other build's run is refused until it ends"
        ),
        "{out}"
    );
    let rows: Value = serde_json::from_str(&list_out(&fx, true)).unwrap();
    assert_eq!(rows[0]["server_lock_held_by"], "par", "{rows}");
    // The probe does not take the lock from its holder.
    assert_eq!(
        common::server_lock_at(&fx.server_lock).probe(),
        Ok(Some("par".to_string()))
    );
    drop(par);
    std::fs::remove_file(&fx.server_lock).unwrap();
    let out = list_out(&fx, false);
    assert!(
        out.contains("server: ") && out.contains("does not exist"),
        "{out}"
    );
    let rows: Value = serde_json::from_str(&list_out(&fx, true)).unwrap();
    assert!(
        rows[0]["unreadable"]["server_lock"]
            .as_str()
            .unwrap()
            .contains("does not exist"),
        "{rows}"
    );
}

/// `status` of m39 while build par holds the server lock: named in the JSON, and its text says
/// m39's run is refused until par ends; held by m39 itself, nothing more is said.
#[test]
fn status_names_another_build_holding_the_server_lock() {
    let fx = status_fx();
    let got = status_json(&fx, status_gh(&fx));
    assert_eq!(got["driver"]["server_lock_held_by"], Value::Null, "{got}");
    let par = common::server_lock_at(&fx.server_lock)
        .acquire("par")
        .unwrap();
    let got = status_json(&fx, status_gh(&fx));
    assert_eq!(got["driver"]["server_lock_held_by"], "par", "{got}");
    let mut out = Vec::new();
    status::run(&fx.env(), &status_gh(&fx), "tester", false, PLAIN, &mut out).unwrap();
    let out = string(out);
    assert!(
        out.contains("Server: build par is running; run m39 is refused until it ends"),
        "{out}"
    );
    drop(par);
    let own = common::server_lock_at(&fx.server_lock)
        .acquire("m39")
        .unwrap();
    let mut out = Vec::new();
    status::run(&fx.env(), &status_gh(&fx), "tester", false, PLAIN, &mut out).unwrap();
    assert!(!string(out).contains("Server:"));
    drop(own);
    std::fs::remove_file(&fx.server_lock).unwrap();
    let got = status_json(&fx, status_gh(&fx));
    assert!(
        got["driver"]["unreadable"]["server_lock"]
            .as_str()
            .unwrap()
            .contains("does not exist"),
        "{got}"
    );
}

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
use factoryctl::state::{Counts, DriverStatus, Mode, RunLock, StatePaths, StopMode, read_stop};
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
        Fx {
            _tmp: tmp,
            cfg,
            paths,
            lock_dir,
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
        }
    }
    fn events(&self) -> Vec<factoryctl::events::Envelope> {
        read_events(&self.paths.driver_log())
            .map(|(e, _)| e)
            .unwrap_or_default()
    }
}

const PLAIN: Style = Style { color: false };

fn stop_out(fx: &Fx, cmd: StopCmd) -> Result<String, String> {
    let mut out = Vec::new();
    stop::run(&fx.env(), cmd, PLAIN, &mut out)?;
    Ok(String::from_utf8(out).unwrap())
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
        let text = stop_out(&fx, cmd).unwrap();
        assert!(text.contains(words), "row {cmd:?}: {text}");
        assert_eq!(read_stop(&fx.paths).unwrap(), Some(mode), "row {cmd:?}");
    }
}

#[test]
fn stop_replaces_mode_and_clear_withdraws() {
    let fx = Fx::new();
    stop_out(&fx, StopCmd::Session).unwrap();
    stop_out(&fx, StopCmd::Area).unwrap();
    assert_eq!(read_stop(&fx.paths).unwrap(), Some(StopMode::Area));
    let text = stop_out(&fx, StopCmd::Clear).unwrap();
    assert!(text.contains("withdrawn"), "{text}");
    assert_eq!(read_stop(&fx.paths).unwrap(), None);
}

#[test]
fn stop_clear_with_nothing_pending_says_so() {
    let fx = Fx::new();
    let text = stop_out(&fx, StopCmd::Clear).unwrap();
    assert!(text.contains("No stop is pending"), "{text}");
}

#[test]
fn stop_status_shows_stop_and_lock() {
    let fx = Fx::new();
    let text = stop_out(&fx, StopCmd::Status).unwrap();
    assert!(
        text.contains("Stop: none") && text.contains("Driver: not running"),
        "{text}"
    );
    assert!(!fx.paths.stop().exists(), "status changes nothing");

    stop_out(&fx, StopCmd::Area).unwrap();
    let _lock = RunLock::acquire_in(&fx.lock_dir, "m39").unwrap();
    fx.paths.ensure().unwrap();
    DriverStatus {
        run: "2026-11-23T10:00:00Z".into(),
        mode: Mode::Background,
        area: Some("03".into()),
        session: Some(2),
        session_started: None,
        last_exit: None,
    }
    .write(&fx.paths)
    .unwrap();
    let text = stop_out(&fx, StopCmd::Status).unwrap();
    assert!(text.contains("Stop: area pending"), "{text}");
    assert!(text.contains("Driver: running"), "{text}");
    assert!(text.contains("area 03, session 2"), "{text}");
}

#[test]
fn no_color_respected() {
    let fx = Fx::new();
    stop_out(&fx, StopCmd::Area).unwrap();
    let run = |style: Style| {
        let mut out = Vec::new();
        stop::run(&fx.env(), StopCmd::Status, style, &mut out).unwrap();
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
    let err = stop_out(&fx, StopCmd::Session).unwrap_err();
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
    let e = accept::config(&fx.env(), &mut out, &mut err).unwrap_err();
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
    accept::config(&fx.env(), &mut out, &mut err).unwrap();
    assert!(fx.paths.accept_config().exists());
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("at the next session"), "{out}");
}

#[test]
fn accept_logs_event() {
    let fx = Fx::new();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    accept::config(&fx.env(), &mut out, &mut err).unwrap();
    let events = fx.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, Event::ConfigAcceptRequested {});
    assert_eq!(fx.notifier.sent.lock().unwrap().len(), 1);
}

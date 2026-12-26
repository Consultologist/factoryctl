use factoryctl::events::*;
use factoryctl::notify::*;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

fn t(s: &str) -> OffsetDateTime {
    OffsetDateTime::parse(s, &Rfc3339).unwrap()
}

#[test]
fn notifies_table() {
    let rows: Vec<(&str, Event, bool)> = vec![
        (
            "run_started",
            Event::RunStarted {
                version: "v".into(),
                from_area: "1".into(),
                areas: vec![],
            },
            true,
        ),
        (
            "session_started",
            Event::SessionStarted {
                area: "1".into(),
                session: 1,
                log: "l".into(),
                folder_links: vec![],
                handed: Default::default(),
                request_bytes: None,
                send_buffer: None,
                effort: None,
                claude_version: None,
            },
            false,
        ),
        (
            "session_ended",
            Event::SessionEnded {
                area: "1".into(),
                session: 1,
                exit_code: 0,
                reason: SessionEndReason::Finished,
                detail: String::new(),
                usage: None,
            },
            false,
        ),
        (
            "gate_waiting",
            Event::GateWaiting {
                area: "1".into(),
                pr: None,
                reason: WaitReason::NoPr,
                detail: String::new(),
            },
            false,
        ),
        (
            "area_built",
            Event::AreaBuilt {
                area: "1".into(),
                pr: 1,
                merge_sha: "s".into(),
                head_sha: "h".into(),
                pins: vec![],
                pins_unknown: false,
                pins_refused: false,
                totals: None,
            },
            true,
        ),
        (
            "stopped_for_owner",
            Event::StoppedForOwner {
                area: "1".into(),
                pr: None,
                reason: OwnerReason::Tamper,
                detail: String::new(),
            },
            true,
        ),
        (
            "run_ended",
            Event::RunEnded {
                exit_code: 0,
                reason: RunEndReason::Built,
                detail: String::new(),
                totals: None,
                after: None,
            },
            true,
        ),
        (
            "sessions_granted",
            Event::SessionsGranted {
                area: "1".into(),
                count: 2,
            },
            true,
        ),
        (
            "config_accept_requested",
            Event::ConfigAcceptRequested {},
            true,
        ),
        (
            "config_accepted",
            Event::ConfigAccepted {
                paths: ".claude/settings.json".into(),
                received: None,
            },
            true,
        ),
        (
            "config_accept_withdrawn",
            Event::ConfigAcceptWithdrawn {},
            true,
        ),
        // 0.3.0 (#94, R28).
        (
            "config_accepted_unjournaled",
            Event::ConfigAcceptedUnjournaled {},
            true,
        ),
        // 0.3.0 (#94): the driver notifies the first of each session only.
        (
            "journal_missed",
            Event::JournalMissed {
                area: "07".into(),
                request: "session".into(),
                detail: "journal full".into(),
            },
            true,
        ),
        // 0.3.0 (#72): logged only.
        (
            "checkout_updated",
            Event::CheckoutUpdated {
                from: "1111111111111111111111111111111111111111".into(),
                to: "2222222222222222222222222222222222222222".into(),
            },
            false,
        ),
        // 0.3.0 (#63): as the owner's own edits of their comments are.
        (
            "plan_changed",
            Event::PlanChanged {
                area: "07".into(),
                from: None,
                to: "b".repeat(64),
            },
            true,
        ),
        // 0.3.0 (#84).
        (
            "base_changed",
            Event::BaseChanged {
                area: "07".into(),
                files: vec![],
            },
            true,
        ),
        // 0.2.0, Task 11: a wait's start is notified (the driver decides each time whether it
        // goes: not again for the same reason in a row); its end only when the start was missed.
        (
            "session_wait_started",
            Event::SessionWaitStarted {
                area: "07".into(),
                session: 1,
                why: factoryctl::events::WaitWhy::Service,
                counted: false,
                kind: None,
                until: None,
                left_minutes: 60,
                detail: String::new(),
            },
            true,
        ),
        (
            "session_wait_ended",
            Event::SessionWaitEnded {
                area: "07".into(),
                why: factoryctl::events::WaitWhy::Service,
                notice_missed: false,
            },
            false,
        ),
        (
            "wait_granted",
            Event::WaitGranted {
                area: "07".into(),
                hours: 2,
            },
            true,
        ),
    ];
    for (name, ev, want) in rows {
        assert_eq!(notifies(&ev), want, "row {name}");
    }
}

#[test]
fn ntfy_argv() {
    let rows = [
        (
            "plain",
            "https://ntfy.sh",
            "topic",
            "Built 07",
            "Title: Built 07",
            "https://ntfy.sh/topic",
        ),
        (
            "trailing slash",
            "https://ntfy.sh/",
            "topic",
            "T",
            "Title: T",
            "https://ntfy.sh/topic",
        ),
        (
            "newline stripped",
            "https://ntfy.sh",
            "topic",
            "a\r\nX-Evil: 1\nb",
            "Title: aX-Evil: 1b",
            "https://ntfy.sh/topic",
        ),
        (
            "nul and tab dropped",
            "https://ntfy.sh",
            "topic",
            "a\0b\tc",
            "Title: abc",
            "https://ntfy.sh/topic",
        ),
        (
            "server starting with a dash",
            "-evil",
            "topic",
            "T",
            "Title: T",
            "-evil/topic",
        ),
        (
            "topic starting with a dash",
            "https://ntfy.sh",
            "-evil",
            "T",
            "Title: T",
            "https://ntfy.sh/-evil",
        ),
    ];
    for (name, server, topic, title, header, url) in rows {
        let args = ntfy_args(server, topic, title);
        let at = args.iter().position(|a| a == url).expect("url present");
        assert_eq!(args[at - 1], "--url", "row {name}");
        assert!(
            !args.iter().any(|a| a == server || a == topic),
            "row {name}: a bare server or topic is an argument"
        );
        assert_eq!(
            args,
            [
                "-fsS",
                "-m",
                "10",
                "-H",
                header,
                "--data-binary",
                "@-",
                "--url",
                url
            ],
            "row {name}"
        );
    }
    let long = "x".repeat(300);
    assert_eq!(
        ntfy_args("s", "t", &long)[4],
        format!("Title: {}", "x".repeat(200))
    );
}

#[test]
fn silence_fires_once() {
    let mut s = SilenceState::default();
    let e0 = t("2026-11-23T00:00:00Z");
    let h = |n: i64| e0 + Duration::hours(n);
    assert!(!s.tick(h(5), e0, 6), "5h: not yet");
    assert!(s.tick(h(6), e0, 6), "6h: fires");
    assert!(!s.tick(h(7), e0, 6), "still silent: no repeat");
    assert!(!s.tick(h(12), e0, 6), "still silent: no repeat");
    let e1 = h(12);
    assert!(!s.tick(h(13), e1, 6), "an event re-arms, not yet silent");
    assert!(s.tick(h(18), e1, 6), "silent again: fires once more");
    assert!(!s.tick(h(19), e1, 6));
}

#[test]
fn no_notify_is_ok() {
    assert_eq!(NoNotify.notify("a", "b"), Ok(()));
}

struct Rec(std::sync::Mutex<Vec<String>>);
impl Notifier for Rec {
    fn notify(&self, title: &str, m: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(format!("{title}|{m}"));
        Ok(())
    }
}
struct Fixed(OffsetDateTime);
impl factoryctl::gate::run::Clock for Fixed {
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn now(&self) -> OffsetDateTime {
        self.0
    }
    fn sleep(&self, _d: std::time::Duration) {}
}

#[test]
fn silence_watch_ticks_once_and_stops_on_drop() {
    use std::sync::Arc;
    let rec = Arc::new(Rec(Default::default()));
    let last = t("2026-11-23T00:00:00Z");
    let watch = SilenceWatch::start(
        "m39",
        rec.clone(),
        Arc::new(move || last),
        6,
        Arc::new(Fixed(last + Duration::hours(7))),
        Arc::new(|_| {}),
    );
    drop(watch); // joins: the first check has run, the thread has ended
    let sent = rec.0.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    // The build's title, as every other notification, and the build named in the text.
    assert!(sent[0].starts_with("factoryctl m39|"), "{sent:?}");
    assert!(sent[0].contains("build m39"), "{sent:?}");
}

struct Failing;
impl Notifier for Failing {
    fn notify(&self, _t: &str, _m: &str) -> Result<(), String> {
        Err("curl failed".into())
    }
}

#[test]
fn silence_failure_reported() {
    use std::sync::{Arc, Mutex};
    let errors: Arc<Mutex<Vec<String>>> = Default::default();
    let sink = errors.clone();
    let last = t("2026-11-23T00:00:00Z");
    let watch = SilenceWatch::start(
        "m39",
        Arc::new(Failing),
        Arc::new(move || last),
        6,
        Arc::new(Fixed(last + Duration::hours(7))),
        Arc::new(move |e| sink.lock().unwrap().push(e)),
    );
    drop(watch);
    assert_eq!(*errors.lock().unwrap(), vec!["curl failed".to_string()]);
}

/// A clock the test moves.
struct Moving(std::sync::Mutex<OffsetDateTime>);
impl factoryctl::gate::run::Clock for Moving {
    fn monotonic(&self) -> std::time::Duration {
        std::time::Duration::ZERO
    }
    fn now(&self) -> OffsetDateTime {
        *self.0.lock().unwrap()
    }
    fn sleep(&self, _d: std::time::Duration) {}
}

/// Waits (at most 5 s) until `rec` holds `n` notifications.
fn wait_for(rec: &Rec, n: usize) {
    for _ in 0..500 {
        if rec.0.lock().unwrap().len() >= n {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("no {n} notifications: {:?}", rec.0.lock().unwrap());
}

/// The watch's later checks (not only its first): silence that begins after the thread has
/// started fires once, stays quiet while it lasts over many checks, and an event re-arms it.
/// The clock and the last event are the test's; the checks come every 5 ms.
#[test]
fn silence_watch_periodic_path() {
    use std::sync::{Arc, Mutex};
    let every = std::time::Duration::from_millis(5);
    let rec = Arc::new(Rec(Default::default()));
    let e0 = t("2026-11-23T00:00:00Z");
    let last = Arc::new(Mutex::new(e0));
    let clock = Arc::new(Moving(Mutex::new(e0 + Duration::hours(1))));
    let l = last.clone();
    let watch = SilenceWatch::start_every(
        "m39",
        rec.clone(),
        Arc::new(move || *l.lock().unwrap()),
        6,
        clock.clone(),
        Arc::new(|_| {}),
        every,
    );
    // Not silent yet: several checks pass, nothing is sent.
    std::thread::sleep(every * 10);
    assert!(rec.0.lock().unwrap().is_empty(), "sent before 6 hours");
    // The silence reaches 6 hours after the thread started: the periodic check sends once.
    *clock.0.lock().unwrap() = e0 + Duration::hours(7);
    wait_for(&rec, 1);
    // Many more checks of the same silence: no repeat.
    std::thread::sleep(every * 10);
    assert_eq!(
        rec.0.lock().unwrap().len(),
        1,
        "repeated within one silence"
    );
    // An event re-arms it: not silent for the new event, then silent again, once more.
    let e1 = e0 + Duration::hours(8);
    *last.lock().unwrap() = e1;
    *clock.0.lock().unwrap() = e1 + Duration::hours(1);
    std::thread::sleep(every * 10);
    assert_eq!(
        rec.0.lock().unwrap().len(),
        1,
        "sent before the new silence"
    );
    *clock.0.lock().unwrap() = e1 + Duration::hours(7);
    wait_for(&rec, 2);
    std::thread::sleep(every * 10);
    drop(watch);
    let sent = rec.0.lock().unwrap().clone();
    assert_eq!(sent.len(), 2, "{sent:?}");
}

/// No silence while the driver waits out a failed session (0.2.0, Task 11, review M2): the
/// silence begins now while `driver.json` says `waiting`; once the wait is over it is measured from
/// the last event again (`session_wait_ended`, written when the wait ends).
#[test]
fn no_silence_while_waiting() {
    use factoryctl::notify::silent_since;
    let t = |s: &str| factoryctl::github::parse_time(s).unwrap();
    let last = t("2026-11-23T00:00:00Z");
    let now = t("2026-11-23T11:00:00Z");
    assert_eq!(silent_since(last, true, now), now);
    assert_eq!(silent_since(last, false, now), last);
    // An 11-hour wait with silent_hours = 6: no notice during it.
    let mut s = SilenceState::default();
    for h in 0..11 {
        let at = last + time::Duration::hours(h);
        assert!(!s.tick(at, silent_since(last, true, at), 6), "hour {h}");
    }
    // The wait ended at 11:00 with `session_wait_ended`: silence counts from there.
    let ended = now;
    assert!(!s.tick(
        t("2026-11-23T16:59:00Z"),
        silent_since(ended, false, now),
        6
    ));
    assert!(s.tick(
        t("2026-11-23T17:00:00Z"),
        silent_since(ended, false, now),
        6
    ));
}

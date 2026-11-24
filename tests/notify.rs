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
            },
            true,
        ),
        (
            "config_accept_withdrawn",
            Event::ConfigAcceptWithdrawn {},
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

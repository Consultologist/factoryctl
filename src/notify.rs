//! Notifications through ntfy (`curl`, argv only, no shell) and the silence watch.

use crate::events::Event;
use crate::gate::run::Clock;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::Duration;
use time::OffsetDateTime;

pub trait Notifier: Send + Sync {
    /// Sends one notification. Never panics; an error is for the caller to record.
    fn notify(&self, title: &str, message: &str) -> Result<(), String>;
}

pub struct NoNotify;

impl Notifier for NoNotify {
    fn notify(&self, _title: &str, _message: &str) -> Result<(), String> {
        Ok(())
    }
}

pub struct Ntfy {
    pub server: String,
    pub topic: String,
}

/// The header value: no control character (a CR or LF could start a second header), at most 200 characters.
fn clean_title(title: &str) -> String {
    title
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

/// The arguments of `curl` (the message goes on standard input).
pub fn ntfy_args(server: &str, topic: &str, title: &str) -> Vec<String> {
    vec![
        "-fsS".into(),
        "-m".into(),
        "10".into(),
        "-H".into(),
        format!("Title: {}", clean_title(title)),
        "--data-binary".into(),
        "@-".into(),
        "--url".into(),
        format!("{}/{}", server.trim_end_matches('/'), topic),
    ]
}

impl Notifier for Ntfy {
    fn notify(&self, title: &str, message: &str) -> Result<(), String> {
        let mut child = Command::new("curl")
            .args(ntfy_args(&self.server, &self.topic, title))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("curl did not start: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            // A write error shows as curl's own failure below.
            let _ = stdin.write_all(message.as_bytes());
        }
        let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "curl failed ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }
}

/// Whether an event goes to the owner's phone.
pub fn notifies(e: &Event) -> bool {
    matches!(
        e,
        Event::RunStarted { .. }
            | Event::AreaBuilt { .. }
            | Event::StoppedForOwner { .. }
            | Event::RunEnded { .. }
            | Event::SessionsGranted { .. }
            | Event::SessionWaitStarted { .. }
            | Event::WaitGranted { .. }
            | Event::ConfigAcceptRequested { .. }
            | Event::ConfigAccepted { .. }
            | Event::ConfigAcceptWithdrawn { .. }
            | Event::ConfigAcceptedUnjournaled { .. }
            | Event::PlanChanged { .. }
            | Event::PlanAccepted { .. }
            | Event::BaseChanged { .. }
            | Event::CommentsUpdated { .. }
            | Event::CommentsAccepted { .. }
            | Event::RulingsAfterMerge { .. }
            // The owner's stop will not act (0.4.0, #114).
            | Event::StopCleared { .. }
            // Once per session: the driver says when (0.3.0, #94).
            | Event::JournalMissed { .. }
    )
}

/// The pure part of the silence watch: one notification per silence, re-armed when
/// `last_event` changes.
#[derive(Debug, Default)]
pub struct SilenceState {
    fired_for: Option<OffsetDateTime>,
}

impl SilenceState {
    /// True exactly when a notification should go out now.
    pub fn tick(
        &mut self,
        now: OffsetDateTime,
        last_event: OffsetDateTime,
        silent_hours: u32,
    ) -> bool {
        if self.fired_for == Some(last_event) {
            return false;
        }
        if now - last_event >= time::Duration::hours(i64::from(silent_hours)) {
            self.fired_for = Some(last_event);
            return true;
        }
        false
    }
}

/// When the silence the watch measures began: the last event, or `now` while the driver waits out
/// a failed session (0.2.0, Task 11: a limit or an outage, announced with its end), so a long
/// wait the owner was told of is not reported as silence. The wait's end writes
/// `session_wait_ended`, which starts the silence again from there.
pub fn silent_since(
    last_event: OffsetDateTime,
    waiting: bool,
    now: OffsetDateTime,
) -> OffsetDateTime {
    if waiting { now } else { last_event }
}

/// The time between two checks of the silence watch.
const CHECK_EVERY: Duration = Duration::from_secs(60);

/// Checks every minute on its own thread; stops (and joins) on drop.
pub struct SilenceWatch {
    stop: Option<Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl SilenceWatch {
    pub fn start(
        build: &str,
        notifier: Arc<dyn Notifier>,
        last_event: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
        silent_hours: u32,
        clock: Arc<dyn Clock + Send + Sync>,
        on_error: Arc<dyn Fn(String) + Send + Sync>,
    ) -> SilenceWatch {
        Self::start_every(
            build,
            notifier,
            last_event,
            silent_hours,
            clock,
            on_error,
            CHECK_EVERY,
        )
    }

    /// `start` with the time between checks given, so a test can see the periodic path in
    /// milliseconds.
    pub fn start_every(
        build: &str,
        notifier: Arc<dyn Notifier>,
        last_event: Arc<dyn Fn() -> OffsetDateTime + Send + Sync>,
        silent_hours: u32,
        clock: Arc<dyn Clock + Send + Sync>,
        on_error: Arc<dyn Fn(String) + Send + Sync>,
        every: Duration,
    ) -> SilenceWatch {
        let (tx, rx) = mpsc::channel::<()>();
        let title = format!("factoryctl {build}");
        let build = build.to_string();
        let handle = std::thread::spawn(move || {
            let mut state = SilenceState::default();
            loop {
                let last = last_event();
                if state.tick(clock.now(), last, silent_hours)
                    && let Err(e) = notifier.notify(
                        &title,
                        &format!(
                            "The driver of build {build} has written no event for \
                             {silent_hours} hours."
                        ),
                    )
                {
                    on_error(e);
                }
                match rx.recv_timeout(every) {
                    Err(RecvTimeoutError::Timeout) => {}
                    _ => return,
                }
            }
        });
        SilenceWatch {
            stop: Some(tx),
            handle: Some(handle),
        }
    }
}

impl Drop for SilenceWatch {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

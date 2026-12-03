//! One file per command group; `main` calls these. Everything a command prints goes through
//! a writer, and everything it needs from the system is passed in, so tests use fakes.

pub mod accept;
pub mod accept_comments;
pub mod accept_version;
pub mod grant;
pub mod info;
pub mod list;
pub mod log;
pub mod rulings;
pub mod run;
pub mod stage;
pub mod status;
pub mod stop;
pub mod version;
pub mod watch;

use crate::config::{BuildConfig, Notify, load_build};
use crate::driver::ConfigMeta;
use crate::events::{Envelope, Event, EventLog, FORMAT, render_text, rfc3339};
use crate::guard::CONFIG_DIR;
use crate::notify::{NoNotify, Notifier, Ntfy, notifies};
use crate::state::{DriverStatus, RunLock, StateError, StatePaths, lock};
use std::io::{IsTerminal, Write};
use std::path::Path;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// What a command that changes state works with. Every dependency is passed in, so tests use
/// fakes for the users, the lock folder, the notifier and the clock.
pub struct Env<'a> {
    pub cfg: &'a BuildConfig,
    pub paths: &'a StatePaths,
    pub meta: &'a dyn ConfigMeta,
    /// Where the build's run lock is: `/run/user/<driver uid>/factoryctl` in production.
    pub lock_dir: &'a Path,
    pub notifier: &'a dyn Notifier,
    pub now: OffsetDateTime,
}

/// Loads the build's config from `/etc/factoryctl/builds` and its state paths.
pub fn load(build: &str) -> Result<(BuildConfig, StatePaths), String> {
    let cfg = load_build(Path::new(CONFIG_DIR), build).map_err(|e| e.to_string())?;
    let paths = StatePaths::for_build(&cfg);
    Ok((cfg, paths))
}

/// The build's notifier: ntfy as configured, or none.
pub fn notifier_for(cfg: &BuildConfig) -> Box<dyn Notifier> {
    match &cfg.notify {
        Notify::None => Box::new(NoNotify),
        Notify::Ntfy { topic, server, .. } => Box::new(Ntfy {
            server: server.clone(),
            topic: topic.clone(),
        }),
    }
}

/// The lock folder of the build's driver user, or the problem.
pub fn lock_dir_for(
    cfg: &BuildConfig,
    meta: &dyn ConfigMeta,
) -> Result<std::path::PathBuf, String> {
    let uid = meta.uid_lookup(&cfg.driver_user)?.ok_or_else(|| {
        format!(
            "The driver user {} of build {} does not exist. Create it (`sudo factoryctl init \
             accounts {1}`) or correct accounts.driver.",
            cfg.driver_user, cfg.name
        )
    })?;
    Ok(lock::dir_for(uid))
}

impl Env<'_> {
    /// These commands change the driver user's files, so they run as the driver user; anyone
    /// else is told what to type, and nothing is touched. `again` is the command's words after
    /// `factoryctl`.
    pub fn require_driver_user(&self, again: &str) -> Result<(), String> {
        let driver = &self.cfg.driver_user;
        match self.meta.uid_lookup(driver)? {
            None => Err(format!(
                "The driver user {driver} of build {} does not exist. Create it (`sudo factoryctl \
                 init accounts {0}`) or correct accounts.driver.",
                self.cfg.name
            )),
            Some(uid) if uid == self.meta.current_uid() => Ok(()),
            Some(_) => Err(format!(
                "This command changes the state of build {}, which belongs to the driver user \
                 {driver}. Run it as that user: sudo -u {driver} factoryctl {again}",
                self.cfg.name
            )),
        }
    }

    /// Whether a driver holds the build's run lock.
    pub fn driver_running(&self) -> Result<bool, String> {
        RunLock::is_held_in(self.lock_dir, &self.cfg.name).map_err(|e| e.to_string())
    }

    /// Writes `event` to `driver.log`, then notifies. Its `run` is the running driver's run
    /// start when a driver holds the lock, otherwise this command's own time. A failed
    /// notification goes to `err` and the command still succeeds.
    pub fn record(&self, event: Event, err: &mut dyn Write) -> Result<(), String> {
        let run = match self.driver_running()? {
            true => match DriverStatus::read(self.paths) {
                Ok(Some(s)) => OffsetDateTime::parse(&s.run, &Rfc3339).unwrap_or(self.now),
                _ => self.now,
            },
            false => self.now,
        };
        self.paths
            .ensure()
            .map_err(|e| format!("{}: {e}", self.paths.dir.display()))?;
        let log = EventLog::open(self.paths, &self.cfg.name, run)
            .map_err(|e| format!("{}: {e}", self.paths.driver_log().display()))?;
        let message = notifies(&event).then(|| {
            render_text(&Envelope {
                format: FORMAT,
                time: rfc3339(self.now),
                build: self.cfg.name.clone(),
                run: log.run().to_string(),
                event: event.clone(),
            })
        });
        log.write_at(self.now, event)
            .map_err(|e| format!("{}: {e}", self.paths.driver_log().display()))?;
        if let Some(message) = message
            && let Err(e) = self
                .notifier
                .notify(&format!("factoryctl {}", self.cfg.name), &message)
        {
            let _ = writeln!(err, "factoryctl: the notification failed: {e}");
        }
        Ok(())
    }
}

/// `--color`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

/// The one place colour is decided and applied; every command's output goes through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub color: bool,
}

impl Style {
    /// `always` and `never` are as said. `auto` is colour only on a terminal and with
    /// `NO_COLOR` unset or empty (no-color.org: a non-empty value turns colour off).
    pub fn resolve(choice: ColorChoice, is_terminal: bool, no_color: Option<&str>) -> Style {
        let color = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => is_terminal && no_color.is_none_or(str::is_empty),
        };
        Style { color }
    }

    /// For standard output.
    pub fn for_stdout(choice: ColorChoice) -> Style {
        let no_color = std::env::var("NO_COLOR").ok();
        Style::resolve(choice, std::io::stdout().is_terminal(), no_color.as_deref())
    }

    /// For standard error (the error lines).
    pub fn for_stderr(choice: ColorChoice) -> Style {
        let no_color = std::env::var("NO_COLOR").ok();
        Style::resolve(choice, std::io::stderr().is_terminal(), no_color.as_deref())
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn red(self, text: &str) -> String {
        self.paint("31", text)
    }
    pub fn green(self, text: &str) -> String {
        self.paint("32", text)
    }
    pub fn yellow(self, text: &str) -> String {
        self.paint("33", text)
    }
}

/// What a read-only command found when it looked at something it may not be allowed to see.
/// A view says what it could not read; it never shows a missing value as an empty one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read<T> {
    Ok(T),
    /// The file system refused: another user's state.
    Denied,
    Failed(String),
}

impl<T> Read<T> {
    pub fn from_state(r: Result<T, StateError>) -> Read<T> {
        match r {
            Ok(v) => Read::Ok(v),
            Err(StateError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                Read::Denied
            }
            Err(e) => Read::Failed(e.to_string()),
        }
    }

    pub fn from_io(file: &Path, r: std::io::Result<T>) -> Read<T> {
        match r {
            Ok(v) => Read::Ok(v),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Read::Denied,
            Err(e) => Read::Failed(format!("{}: {e}", file.display())),
        }
    }

    /// The value; otherwise `None`, with what to say instead handed to `noted`.
    pub fn or_note(self, user: &str, noted: impl FnOnce(String)) -> Option<T> {
        match self.value(user) {
            Ok(v) => Some(v),
            Err(why) => {
                noted(why);
                None
            }
        }
    }

    /// The value, or what to say instead of it.
    pub fn value(self, user: &str) -> Result<T, String> {
        match self {
            Read::Ok(v) => Ok(v),
            Read::Denied => Err(not_readable(user)),
            Read::Failed(e) => Err(format!("unreadable: {e}")),
        }
    }
}

/// `not readable as <user>`
pub fn not_readable(user: &str) -> String {
    format!("not readable as {user}")
}

/// The name of the user this process runs as (its uid when the name cannot be told).
pub fn current_user() -> String {
    let uid = nix::unistd::getuid();
    match nix::unistd::User::from_uid(uid) {
        Ok(Some(u)) => u.name,
        _ => uid.as_raw().to_string(),
    }
}

/// Text from outside the process (a session's words, a GitHub title) with every control
/// character other than newline and tab made visible, so printing it cannot move the cursor,
/// rewrite the screen or reach the clipboard. A C0 character becomes its Control Pictures
/// symbol (ESC is U+241B), DEL becomes U+2421, and a C1 character becomes `\xNN`. A character
/// that changes how text reads without being seen ([`hidden`]: format characters, bidi controls,
/// zero-width characters, the line and paragraph separators) becomes `\u{XXXX}`, so two texts that
/// differ only by one never print alike (0.2.0, Task 14). Every view that prints such text goes
/// through it.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' => out.push(c),
            '\u{0}'..='\u{1f}' => out.push(char::from_u32(0x2400 + c as u32).unwrap_or('?')),
            '\u{7f}' => out.push('\u{2421}'),
            '\u{80}'..='\u{9f}' => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if hidden(c) => out.push_str(&format!("\\u{{{:04X}}}", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

/// A character that is not seen but changes how text reads or where it breaks: Unicode's format
/// characters (Cf, bidi controls and isolates, zero-width spaces and joiners, the byte order mark,
/// tags, ...), and U+2028 and U+2029, the line and paragraph separators.
pub fn hidden(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x2028..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

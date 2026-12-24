//! The stop file: `session` (stop after the current session), `area` (after the current area)
//! or `abort` (end the running session now, then stop). `session` and `area` may name an area
//! (0.4.0, #114): `area after 14` stops once area 14 is built, before the next area starts;
//! `session after 14` stops after area 14's next session ends.

use super::{StateError, StatePaths, write_atomic};
use std::io::ErrorKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopMode {
    Session,
    Area,
    Abort,
}

impl StopMode {
    pub fn as_str(self) -> &'static str {
        match self {
            StopMode::Session => "session",
            StopMode::Area => "area",
            StopMode::Abort => "abort",
        }
    }
}

/// A stop: its mode, and the area it waits for (`None`: the running one). `abort` names none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub mode: StopMode,
    pub after: Option<String>,
}

impl From<StopMode> for Stop {
    fn from(mode: StopMode) -> Stop {
        Stop { mode, after: None }
    }
}

impl Stop {
    /// As the stop file holds it, without the newline: `area`, `area after 14`.
    pub fn text(&self) -> String {
        match &self.after {
            None => self.mode.as_str().to_string(),
            Some(a) => format!("{} after {a}", self.mode.as_str()),
        }
    }

    /// Reads the file's text (trimmed); `None` for anything else.
    fn parse(text: &str) -> Option<Stop> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let mode = |w: &str| match w {
            "session" => Some(StopMode::Session),
            "area" => Some(StopMode::Area),
            "abort" => Some(StopMode::Abort),
            _ => None,
        };
        match words.as_slice() {
            [m] => mode(m).map(Stop::from),
            [m, "after", a] => match mode(m)? {
                StopMode::Abort => None,
                mode => Some(Stop {
                    mode,
                    after: Some((*a).to_string()),
                }),
            },
            _ => None,
        }
    }
}

/// No file is no stop; a file holding anything but `session`, `area` or `abort`, the first two
/// optionally followed by `after <area>`, is an error.
pub fn read_stop(p: &StatePaths) -> Result<Option<Stop>, StateError> {
    let file = p.stop();
    let text = match std::fs::read(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(StateError::io(&file, e)),
    };
    let text = String::from_utf8_lossy(&text);
    let text = text.trim();
    match Stop::parse(text) {
        Some(s) => Ok(Some(s)),
        None => Err(StateError::corrupt(
            &file,
            format!(
                "the stop file holds {text:?}, not `session`, `area` or `abort` (the first two \
                 may be followed by `after <area>`)"
            ),
        )),
    }
}

pub fn write_stop(p: &StatePaths, stop: impl Into<Stop>) -> Result<(), StateError> {
    let file = p.stop();
    write_atomic(&file, format!("{}\n", stop.into().text()).as_bytes())
        .map_err(|e| StateError::io(&file, e))
}

pub fn clear_stop(p: &StatePaths) -> Result<(), StateError> {
    let file = p.stop();
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StateError::io(&file, e)),
    }
}

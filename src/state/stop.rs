//! The stop file: `session` (stop after the current session), `area` (after the current area)
//! or `abort` (end the running session now, then stop).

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

/// No file is no stop; a file holding anything but `session`, `area` or `abort` is an error.
pub fn read_stop(p: &StatePaths) -> Result<Option<StopMode>, StateError> {
    let file = p.stop();
    let text = match std::fs::read(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(StateError::io(&file, e)),
    };
    match String::from_utf8_lossy(&text).trim() {
        "session" => Ok(Some(StopMode::Session)),
        "area" => Ok(Some(StopMode::Area)),
        "abort" => Ok(Some(StopMode::Abort)),
        other => Err(StateError::corrupt(
            &file,
            format!("the stop file holds {other:?}, not `session`, `area` or `abort`"),
        )),
    }
}

pub fn write_stop(p: &StatePaths, mode: StopMode) -> Result<(), StateError> {
    let file = p.stop();
    write_atomic(&file, format!("{}\n", mode.as_str()).as_bytes())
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

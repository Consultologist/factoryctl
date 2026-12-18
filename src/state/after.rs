//! `after-session.json`: what the step after a session needs, saved before the session is
//! counted, so a restart keeps it (0.2.0, Task 14; docs/03, "After a session").
//!
//! The look just before a session gives a [`Snapshot`]: the owner's comments on the area's issue
//! (each with whether it was read) and the ids of **all** comments there. When the reply comes,
//! its exit is saved (`Some(code)` for an exit line, otherwise it stays `None`). The step after
//! the session reads it: only an exit of 0 can mark rulings read. A run that starts with the file
//! saved does the step first; the file is cleared once the step is done.

use serde::{Deserialize, Serialize};

use super::comments::Known;
use super::{StateError, StatePaths, write_atomic};

/// The comments as the look before the session saw them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// The area's issue, if there was one.
    pub issue: Option<u64>,
    /// The owner's comments, each as seen, read or not.
    pub owner: Vec<Known>,
    /// The ids of every comment on the issue, anyone's.
    pub all_ids: Vec<u64>,
}

impl Snapshot {
    /// The owner's comments not yet read: the rulings a receipt must name.
    pub fn unread(&self) -> Vec<u64> {
        self.owner
            .iter()
            .filter(|k| !k.read)
            .map(|k| k.id)
            .collect()
    }
}

/// The approved plan a session was given (0.3.0, #63): its SHA-256, and whether the session was told
/// that it replaced another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GivenPlan {
    pub sha256: String,
    pub changed: bool,
}

/// One session's saved state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AfterSession {
    pub area: String,
    pub session: u32,
    pub snapshot: Snapshot,
    /// The session's exit code, once its exit line came; `None` before, or when none came.
    pub exit: Option<i32>,
    /// The approved plan it was given; left out without one, as in every file from before 0.3.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<GivenPlan>,
}

/// The saved state, if any. A file that cannot be read or does not parse is an error, never
/// "none".
pub fn load(p: &StatePaths) -> Result<Option<AfterSession>, StateError> {
    let file = p.after_session();
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(StateError::io(&file, e)),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| StateError::corrupt(&file, e.to_string()))
}

/// Writes the file atomically, mode 0600.
pub fn save(p: &StatePaths, after: &AfterSession) -> Result<(), StateError> {
    let file = p.after_session();
    let mut text = serde_json::to_string_pretty(after)
        .map_err(|e| StateError::corrupt(&file, e.to_string()))?;
    text.push('\n');
    write_atomic(&file, text.as_bytes()).map_err(|e| StateError::io(&file, e))
}

/// Removes the file; already gone is fine.
pub fn clear(p: &StatePaths) -> Result<(), StateError> {
    let file = p.after_session();
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(StateError::io(&file, e)),
    }
}

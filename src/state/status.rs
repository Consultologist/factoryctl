//! `driver.json`: what the driver is doing now.

use super::{StateError, StatePaths, write_atomic};
use crate::events::WaitWhy;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Foreground,
    Background,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverStatus {
    /// The run's start time.
    pub run: String,
    pub mode: Mode,
    pub area: Option<String>,
    pub session: Option<u32>,
    pub session_started: Option<String>,
    pub last_exit: Option<i32>,
    /// Why the driver is waiting out a failed session (0.2.0, Task 11), or `null`; absent in an
    /// older file.
    #[serde(default)]
    pub waiting: Option<WaitWhy>,
    /// When that wait ends, RFC 3339, or `null`; absent in an older file.
    #[serde(default)]
    pub wait_until: Option<String>,
}

impl DriverStatus {
    /// No file is `None`; an unreadable or unparseable one is an error.
    pub fn read(p: &StatePaths) -> Result<Option<DriverStatus>, StateError> {
        let file = p.status();
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(StateError::io(&file, e)),
        };
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| StateError::corrupt(&file, e.to_string()))
    }

    pub fn write(&self, p: &StatePaths) -> Result<(), StateError> {
        let file = p.status();
        let text =
            serde_json::to_string(self).map_err(|e| StateError::corrupt(&file, e.to_string()))?;
        write_atomic(&file, text.as_bytes()).map_err(|e| StateError::io(&file, e))
    }
}

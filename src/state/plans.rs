//! `plans.json`: which approved plan each area's sessions were given, with `plans_by = "owner"`
//! (0.3.0, #63; docs/superpowers/specs/2026-12-17-0.3.0-design.md, section 3).
//!
//! Per area, each a plan's SHA-256 or absent: the one last given to a session, the one last read (by
//! a session that finished with a right receipt), and the one the owner accepted as a replacement and
//! no session was given yet; with them, whether the plan given replaced another and is still unread, and
//! which session it was given to. The plans' texts are never here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{StateError, StatePaths, write_atomic};

/// The file's format.
pub const FORMAT: u32 = 1;

/// One area's plans, each by its SHA-256.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaPlans {
    /// Last given to a session, saved before that session was counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given: Option<String>,
    /// Last read by a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<String>,
    /// Accepted by the owner as a replacement: good for one, so the next plan given clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<String>,
    /// The plan given replaced one that an earlier session had or may have had, and no session has
    /// read it yet: each session is told so until one has.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replaced: bool,
    /// The number of the session `given` was last given to, lowered when that session is given back, so
    /// that the next one to take its number is not mistaken for it. With more sessions counted than this,
    /// some ran without an approved plan in between (`plans_by = "session"`).
    #[serde(default)]
    pub session: u32,
}

/// A plan that takes the place of the one an area's earlier sessions had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    /// The plan last given; `None` when the area had sessions and which plan the last of them had
    /// cannot be told.
    pub from: Option<String>,
    /// The owner accepted the new plan.
    pub accepted: bool,
}

impl AreaPlans {
    /// Whether `now`, the plan in the config, replaces the one the area's sessions were given.
    /// `sessions` is how many are counted for the area, and decides first: with none, nothing is
    /// replaced, whatever was given (the driver died before it counted that session, or gave it back).
    /// With some and no record, or more than the session the plan was given to, which plan the last
    /// of them had cannot be told, so it counts as replaced.
    pub fn replaced_by(&self, now: &str, sessions: u32) -> Option<Replaced> {
        if sessions == 0 {
            return None;
        }
        let from = self.given.clone().filter(|_| sessions <= self.session);
        if from.as_deref() == Some(now) {
            return None;
        }
        Some(Replaced {
            from,
            accepted: self.accepted.as_deref() == Some(now),
        })
    }

    /// Whether a session read `now`, the plan in the config: it is the one last read, it does not count
    /// as replacing another ([`AreaPlans::replaced_by`]), and no plan given since is still unread
    /// (`replaced`). A plan read once, replaced, then put back must be read again, also once it was
    /// given again, since sessions worked with another, or may have, in between.
    pub fn is_read(&self, now: &str, sessions: u32) -> bool {
        !self.replaced
            && self.read.as_deref() == Some(now)
            && self.replaced_by(now, sessions).is_none()
    }

    /// The record once a session that finished left a right receipt for the plan `sha256`.
    pub fn after_reading(&self, sha256: &str) -> AreaPlans {
        AreaPlans {
            read: Some(sha256.to_string()),
            replaced: false,
            ..self.clone()
        }
    }

    /// The record once session number `session` is given the plan `sha256`, which `replaced`
    /// another or not.
    pub fn after_giving(&self, sha256: &str, replaced: bool, session: u32) -> AreaPlans {
        AreaPlans {
            given: Some(sha256.to_string()),
            read: self.read.clone(),
            accepted: None,
            replaced: self.replaced || replaced,
            session,
        }
    }
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlansRecord {
    pub format: u32,
    /// Per area. One no longer in the build's areas stays as it is.
    pub areas: BTreeMap<String, AreaPlans>,
}

impl Default for PlansRecord {
    fn default() -> Self {
        PlansRecord {
            format: FORMAT,
            areas: BTreeMap::new(),
        }
    }
}

impl PlansRecord {
    /// No file is no records. A file that cannot be read, is empty, does not parse, has an unknown
    /// field or another format is an error, never "no records".
    pub fn load(p: &StatePaths) -> Result<PlansRecord, StateError> {
        let file = p.plans();
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(PlansRecord::default());
            }
            Err(e) => return Err(StateError::io(&file, e)),
        };
        let record: PlansRecord =
            serde_json::from_str(&text).map_err(|e| StateError::corrupt(&file, e.to_string()))?;
        if record.format != FORMAT {
            return Err(StateError::corrupt(
                &file,
                format!("format {} (this factoryctl reads {FORMAT})", record.format),
            ));
        }
        Ok(record)
    }

    /// Writes the file atomically, mode 0600.
    pub fn save(&self, p: &StatePaths) -> Result<(), StateError> {
        let file = p.plans();
        let mut text = serde_json::to_string_pretty(self)
            .map_err(|e| StateError::corrupt(&file, e.to_string()))?;
        text.push('\n');
        write_atomic(&file, text.as_bytes()).map_err(|e| StateError::io(&file, e))
    }

    /// The area's record, empty when there is none.
    pub fn area(&self, area: &str) -> AreaPlans {
        self.areas.get(area).cloned().unwrap_or_default()
    }
}

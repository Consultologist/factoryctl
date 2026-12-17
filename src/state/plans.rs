//! `plans.json`: which approved plan each area's sessions were given, with `plans_by = "owner"`
//! (0.3.0, #63; docs/superpowers/specs/2026-12-17-0.3.0-design.md, section 3).
//!
//! Per area, each the plan's SHA-256 or absent: the one last given to a session, the one last read
//! (by a session that finished with a right receipt), and the one the owner last accepted as a
//! replacement. The plans' texts are never here.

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
    /// Last accepted by the owner as a replacement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<String>,
}

/// A plan that takes the place of the one an area's earlier sessions had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    /// The plan last given; `None` when the area had sessions and no record says which plan.
    pub from: Option<String>,
    /// The owner accepted the new plan.
    pub accepted: bool,
}

impl AreaPlans {
    /// Whether `now`, the plan in the config, replaces the one the area's sessions were given.
    /// `sessions` is how many are counted for the area: with one or more and no record, which plan
    /// they had cannot be told, so it counts as replaced.
    pub fn replaced_by(&self, now: &str, sessions: u32) -> Option<Replaced> {
        match &self.given {
            Some(given) if given == now => None,
            None if sessions == 0 => None,
            from => Some(Replaced {
                from: from.clone(),
                accepted: self.accepted.as_deref() == Some(now),
            }),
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

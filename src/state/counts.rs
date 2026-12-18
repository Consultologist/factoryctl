//! `sessions.toml`: sessions used and granted per area, across runs.
//! `[areas."<id>"]` with `used = n` and `granted = m`; either key may be omitted when 0. From
//! 0.2.0 (Task 11) also `waited_minutes` (the minutes charged to waits on usage limits, outages
//! and sign-in retries) and `wait_granted_minutes` (`grant wait`'s minutes), each omitted when 0,
//! so a 0.1.0 file still loads. From 0.3.0 (final review, I1) also `integration_at_start`, the
//! integration branch's newest commit recorded before the area's first session, and at the top
//! `starts_recorded = true` once any is: from then on an area with sessions and no record has lost
//! it, unless it is marked `"unrecorded"` (it had sessions before the first record was kept).

use super::{StateError, StatePaths, write_atomic};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AreaCounts {
    #[serde(default)]
    used: u32,
    #[serde(default)]
    granted: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    waited_minutes: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    wait_granted_minutes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    integration_at_start: Option<String>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The value of `integration_at_start` for an area that had sessions before the first record was
/// kept.
const UNRECORDED: &str = "unrecorded";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    #[serde(default, skip_serializing_if = "is_false")]
    starts_recorded: bool,
    #[serde(default)]
    areas: BTreeMap<String, AreaCounts>,
}

/// What `sessions.toml` holds of the commit an area started from (final review, I1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// The integration branch's newest commit before the area's first session.
    Recorded(String),
    /// No session counted and nothing recorded: the next session is the area's first.
    NotYet,
    /// The area had sessions before records were kept: its next session records one.
    Unrecorded,
    /// The area has had sessions, but its record is gone: the owner's.
    Missing,
    /// The record is not a commit id: the owner's.
    Unreadable(String),
}

impl Counts {
    /// A missing file is empty counts; an unreadable or unparseable one is an error.
    pub fn load(p: &StatePaths) -> Result<Counts, StateError> {
        let file = p.counts();
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Counts::default()),
            Err(e) => return Err(StateError::io(&file, e)),
        };
        if text.trim().is_empty() {
            return Err(StateError::corrupt(&file, "the file is empty"));
        }
        toml::from_str(&text).map_err(|e| StateError::corrupt(&file, e.to_string()))
    }

    /// Loads the counts, applies `f` and saves them, holding an exclusive `flock` on
    /// `sessions.toml.lock` from the load to the save, so that two writers (the driver recording
    /// a session, `grant sessions`) never lose each other's change. Waits for the lock. When `f`
    /// fails nothing is saved and its error is returned; a state error converts into `E`.
    pub fn update<T, E: From<StateError>>(
        p: &StatePaths,
        f: impl FnOnce(&mut Counts) -> Result<T, E>,
    ) -> Result<T, E> {
        let file = p.dir.join("sessions.toml.lock");
        let handle = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&file)
            .map_err(|e| StateError::io(&file, e))?;
        let _lock = Flock::lock(handle, FlockArg::LockExclusive)
            .map_err(|(_, e)| StateError::io(&file, e.into()))?;
        let mut counts = Counts::load(p)?;
        let out = f(&mut counts)?;
        counts.save(p)?;
        Ok(out)
        // The lock is released when `_lock` drops, after the save.
    }

    pub fn used(&self, area: &str) -> u32 {
        self.areas.get(area).map_or(0, |a| a.used)
    }

    pub fn granted(&self, area: &str) -> u32 {
        self.areas.get(area).map_or(0, |a| a.granted)
    }

    pub fn record_session(&mut self, area: &str) {
        let a = self.areas.entry(area.to_string()).or_default();
        a.used = a.used.saturating_add(1);
    }

    pub fn grant(&mut self, area: &str, n: u32) {
        let a = self.areas.entry(area.to_string()).or_default();
        a.granted = a.granted.saturating_add(n);
    }

    /// A session that is not counted after all (0.2.0, Task 11): `used` less one, never below 0.
    pub fn refund_session(&mut self, area: &str) {
        let a = self.areas.entry(area.to_string()).or_default();
        a.used = a.used.saturating_sub(1);
    }

    /// The minutes charged to `area`'s waits, across runs.
    pub fn waited_minutes(&self, area: &str) -> u32 {
        self.areas.get(area).map_or(0, |a| a.waited_minutes)
    }

    /// The minutes `grant wait` gave `area`, across runs.
    pub fn wait_granted_minutes(&self, area: &str) -> u32 {
        self.areas.get(area).map_or(0, |a| a.wait_granted_minutes)
    }

    /// Charges `minutes` to `area`'s waits (with saturation).
    pub fn charge_wait(&mut self, area: &str, minutes: u32) {
        let a = self.areas.entry(area.to_string()).or_default();
        a.waited_minutes = a.waited_minutes.saturating_add(minutes);
    }

    /// Adds `minutes` to what `area` may wait (with saturation).
    pub fn grant_wait(&mut self, area: &str, minutes: u32) {
        let a = self.areas.entry(area.to_string()).or_default();
        a.wait_granted_minutes = a.wait_granted_minutes.saturating_add(minutes);
    }

    /// What `area` may still wait, in minutes: `cap_hours × 60 + wait_granted_minutes −
    /// waited_minutes`, never below 0.
    pub fn wait_left(&self, area: &str, cap_hours: u32) -> u64 {
        (u64::from(cap_hours) * 60 + u64::from(self.wait_granted_minutes(area)))
            .saturating_sub(u64::from(self.waited_minutes(area)))
    }

    /// The commit `area` started from, as recorded.
    pub fn start(&self, area: &str) -> Start {
        let recorded = self
            .areas
            .get(area)
            .and_then(|a| a.integration_at_start.as_deref());
        match recorded {
            Some(UNRECORDED) => Start::Unrecorded,
            Some(commit) if crate::tamper::is_commit(commit) => Start::Recorded(commit.to_string()),
            Some(other) => Start::Unreadable(other.to_string()),
            None if self.used(area) == 0 => Start::NotYet,
            None if self.starts_recorded => Start::Missing,
            None => Start::Unrecorded,
        }
    }

    /// Records `commit` as the one `area` started from. The first record in the file marks every
    /// other area that has had sessions as [`Start::Unrecorded`], so that from then on a record
    /// that is gone is told apart from one never kept.
    pub fn record_start(&mut self, area: &str, commit: &str) {
        if !self.starts_recorded {
            for (id, a) in &mut self.areas {
                if id != area && a.used > 0 && a.integration_at_start.is_none() {
                    a.integration_at_start = Some(UNRECORDED.to_string());
                }
            }
            self.starts_recorded = true;
        }
        let a = self.areas.entry(area.to_string()).or_default();
        a.integration_at_start = Some(commit.to_string());
    }

    /// `used < max + granted`
    pub fn allowed(&self, area: &str, max: u32) -> bool {
        u64::from(self.used(area)) < u64::from(max) + u64::from(self.granted(area))
    }

    pub fn save(&self, p: &StatePaths) -> Result<(), StateError> {
        let file = p.counts();
        let text = toml::to_string(self).map_err(|e| StateError::corrupt(&file, e.to_string()))?;
        write_atomic(&file, text.as_bytes()).map_err(|e| StateError::io(&file, e))
    }
}

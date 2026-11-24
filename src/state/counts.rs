//! `sessions.toml`: sessions used and granted per area, across runs.
//! `[areas."<id>"]` with `used = n` and `granted = m`; either key may be omitted when 0.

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
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    #[serde(default)]
    areas: BTreeMap<String, AreaCounts>,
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

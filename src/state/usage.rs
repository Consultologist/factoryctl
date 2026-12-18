//! `usage.json`: each session's tokens and cost, as Claude Code reported them in the last `result`
//! line of the session's log (0.3.0, #82; docs/superpowers/specs/2026-12-17-0.3.0-design.md, section 5).
//!
//! One entry per session, appended when the session ends, before any clean-up of its log, so the
//! figures stay when the logs are deleted. The file is beside `sessions.toml`, never in `logs/`.
//! The figures are advisory: the session's own process writes them, so nothing is decided on them,
//! and a file that cannot be read or written never stops a run.

use serde::{Deserialize, Serialize};

use super::{StateError, StatePaths, write_atomic};

/// The file's format.
pub const FORMAT: u32 = 1;

/// The most a token count may be before it is taken as unknown (10^12).
pub const MAX_TOKENS: u64 = 1_000_000_000_000;

/// The most a cost may be, in US dollars, before it is taken as unknown (10^6).
pub const MAX_COST_USD: f64 = 1_000_000.0;

/// Whether `cost` is one a session can have reported: finite, 0 or more, at most [`MAX_COST_USD`].
pub fn cost_ok(cost: f64) -> bool {
    cost.is_finite() && (0.0..=MAX_COST_USD).contains(&cost)
}

/// The most model names [`Usage::add`] keeps; the others are counted in `more_models`.
pub const MAX_MODELS: usize = 20;

/// A session's tokens and cost, or the sum of several sessions'. It goes into events too, so it
/// reads leniently: a field a later version adds does not make a line unreadable.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// Input tokens, not read from or written to the cache.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_written: u64,
    /// Claude Code's own estimate, at list prices.
    pub cost_usd: f64,
    /// The models used, sorted, each once, at most [`MAX_MODELS`].
    pub models: Vec<String>,
    /// In a sum: the model names left out once [`MAX_MODELS`] were kept, each counted again for
    /// every session that names it. Omitted when 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_models: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl Usage {
    /// `self` with `other` added: the counts with saturation, the cost summed, the models joined.
    pub fn add(&mut self, other: &Usage) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_written = self.cache_written.saturating_add(other.cache_written);
        self.cost_usd += other.cost_usd;
        self.more_models = self.more_models.saturating_add(other.more_models);
        for m in &other.models {
            if self.models.contains(m) {
                continue;
            }
            if self.models.len() < MAX_MODELS {
                self.models.push(m.clone());
            } else {
                self.more_models = self.more_models.saturating_add(1);
            }
        }
        self.models.sort();
    }
}

/// The sum of several sessions' usage: `sessions` of them, `unknown` of which had no figures, so
/// `usage` is the sum of the others'. In JSON `usage` is `null` when every session is unknown, so
/// that no zero stands for figures nobody knows; it reads leniently, as [`Usage`] does.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(into = "TotalsJson", from = "TotalsJson")]
pub struct Totals {
    pub sessions: u32,
    pub unknown: u32,
    pub usage: Usage,
}

/// [`Totals`] as JSON.
#[derive(Serialize, Deserialize)]
struct TotalsJson {
    sessions: u32,
    unknown: u32,
    usage: Option<Usage>,
}

impl From<Totals> for TotalsJson {
    fn from(t: Totals) -> Self {
        let all_unknown = t.sessions > 0 && t.unknown >= t.sessions;
        TotalsJson {
            sessions: t.sessions,
            unknown: t.unknown,
            usage: (!all_unknown).then_some(t.usage),
        }
    }
}

impl From<TotalsJson> for Totals {
    fn from(t: TotalsJson) -> Self {
        Totals {
            sessions: t.sessions,
            unknown: t.unknown,
            usage: t.usage.unwrap_or_default(),
        }
    }
}

impl Totals {
    /// `n` more sessions whose figures are unknown.
    pub fn add_unknown(&mut self, n: u32) {
        self.sessions = self.sessions.saturating_add(n);
        self.unknown = self.unknown.saturating_add(n);
    }

    fn add(&mut self, usage: Option<&Usage>) {
        self.sessions = self.sessions.saturating_add(1);
        match usage {
            Some(u) => self.usage.add(u),
            None => self.unknown = self.unknown.saturating_add(1),
        }
    }
}

/// One session's entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionUsage {
    pub area: String,
    /// The session's number in the area.
    pub session: u32,
    /// The run it was part of: the run's start, as the events give it.
    pub run: String,
    /// `None` when the log had no `result` line that could be read.
    pub usage: Option<Usage>,
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageRecord {
    pub format: u32,
    /// In the order the sessions ended.
    pub sessions: Vec<SessionUsage>,
}

impl Default for UsageRecord {
    fn default() -> Self {
        UsageRecord {
            format: FORMAT,
            sessions: Vec::new(),
        }
    }
}

impl UsageRecord {
    /// No file is no sessions. A file that cannot be read, does not parse, has an unknown field or
    /// another format is an error, never "no sessions".
    pub fn load(p: &StatePaths) -> Result<UsageRecord, StateError> {
        let file = p.usage();
        let text = match std::fs::read_to_string(&file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(UsageRecord::default());
            }
            Err(e) => return Err(StateError::io(&file, e)),
        };
        let record: UsageRecord =
            serde_json::from_str(&text).map_err(|e| StateError::corrupt(&file, e.to_string()))?;
        if record.format != FORMAT {
            return Err(StateError::corrupt(
                &file,
                format!("format {} (this factoryctl reads {FORMAT})", record.format),
            ));
        }
        if let Some(s) = record
            .sessions
            .iter()
            .find(|s| s.usage.as_ref().is_some_and(|u| !cost_ok(u.cost_usd)))
        {
            return Err(StateError::corrupt(
                &file,
                format!(
                    "session {} of area {} has a cost that is negative, not finite or above \
                     {MAX_COST_USD} USD",
                    s.session, s.area
                ),
            ));
        }
        Ok(record)
    }

    /// Writes the file atomically, mode 0600.
    pub fn save(&self, p: &StatePaths) -> Result<(), StateError> {
        let file = p.usage();
        let mut text = serde_json::to_string_pretty(self)
            .map_err(|e| StateError::corrupt(&file, e.to_string()))?;
        text.push('\n');
        write_atomic(&file, text.as_bytes()).map_err(|e| StateError::io(&file, e))
    }

    /// Loads the file, appends `entry` and saves it. On an error nothing is written.
    pub fn append(p: &StatePaths, entry: SessionUsage) -> Result<(), StateError> {
        let mut record = UsageRecord::load(p)?;
        record.sessions.push(entry);
        record.save(p)
    }

    /// The totals of the sessions `keep` chooses.
    fn totals(&self, keep: impl Fn(&SessionUsage) -> bool) -> Totals {
        let mut t = Totals::default();
        for s in self.sessions.iter().filter(|s| keep(s)) {
            t.add(s.usage.as_ref());
        }
        t
    }

    /// The area's totals, across runs.
    pub fn area(&self, area: &str) -> Totals {
        self.totals(|s| s.area == area)
    }

    /// The run's totals (`run` as the events give the run's start).
    pub fn run(&self, run: &str) -> Totals {
        self.totals(|s| s.run == run)
    }
}

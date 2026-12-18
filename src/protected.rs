//! The one list of protected repository paths a build has, and its matcher.
//!
//! The guard, the gate and the tamper check all match against this list, so a plan the owner
//! approved is protected by being named in the config (0.3.0, #62).

use crate::config::{BuildConfig, Plans};

/// The protected set every build has, before its runbook and `protected.extra`.
pub const FIXED: &[&str] = &[
    ".github/",
    "**/.claude/",
    "**/AGENTS.md",
    "**/CLAUDE.md",
    "**/CLAUDE.local.md",
    "**/.mcp.json",
];

/// One protected pattern. A trailing `/` makes it a directory (it matches the
/// directory itself and everything under it); a leading `**/` matches at any depth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    /// As written, e.g. `**/CLAUDE.md`.
    pub text: String,
    pub dir: bool,
    pub anywhere: bool,
    /// Without the leading `**/` and the trailing `/`, e.g. `CLAUDE.md`, `.github`.
    pub body: String,
}

impl Pattern {
    /// Refuses empty text, a leading `/`, empty, `.` or `..` segments, and `*`
    /// anywhere but a leading `**/`.
    pub fn parse(text: &str) -> Result<Pattern, String> {
        if text.is_empty() {
            return Err("a protected pattern must not be empty".to_string());
        }
        if text.starts_with('/') {
            return Err(format!(
                "protected pattern \"{text}\" must be relative to the repository root"
            ));
        }
        let (anywhere, rest) = match text.strip_prefix("**/") {
            Some(r) => (true, r),
            None => (false, text),
        };
        let (dir, body) = match rest.strip_suffix('/') {
            Some(b) => (true, b),
            None => (false, rest),
        };
        if body.contains('*') {
            return Err(format!(
                "protected pattern \"{text}\" may only use * as a leading **/"
            ));
        }
        if body.is_empty()
            || body
                .split('/')
                .any(|s| s.is_empty() || s == "." || s == "..")
        {
            return Err(format!(
                "protected pattern \"{text}\" has an empty, \".\" or \"..\" segment"
            ));
        }
        Ok(Pattern {
            text: text.to_string(),
            dir,
            anywhere,
            body: body.to_string(),
        })
    }

    fn matches_at(&self, candidate: &str) -> bool {
        if candidate == self.body {
            return true;
        }
        self.dir
            && candidate
                .strip_prefix(self.body.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    }

    /// `repo_path` is relative to the repository root, `/`-separated, no leading `./`.
    pub fn matches(&self, repo_path: &str) -> bool {
        if self.matches_at(repo_path) {
            return true;
        }
        if !self.anywhere {
            return false;
        }
        repo_path
            .match_indices('/')
            .any(|(i, _)| self.matches_at(&repo_path[i + 1..]))
    }

    /// Whether `repo_path` is under a folder this pattern names, whether or not it is written as one
    /// (with its trailing `/`).
    pub fn names_folder_above(&self, repo_path: &str) -> bool {
        let under = |path: &str| {
            path.strip_prefix(self.body.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        };
        under(repo_path)
            || self.anywhere
                && repo_path
                    .match_indices('/')
                    .any(|(i, _)| under(&repo_path[i + 1..]))
    }

    /// Whether this pattern matches every path `other` does. `other`'s body is the shortest of
    /// them; the rest are that body at any depth (`**/`), which only a `**/` pattern matches, and
    /// what is under it (a directory), which only a directory pattern matches.
    pub fn covers(&self, other: &Pattern) -> bool {
        (self.anywhere || !other.anywhere) && (self.dir || !other.dir) && self.matches(&other.body)
    }
}

/// A build's protected list: the fixed set, its runbook, its areas' approved plans and
/// `protected.extra`.
#[derive(Debug, Clone)]
pub struct Protected {
    pub patterns: Vec<Pattern>,
    /// Returned for a path that cannot be normalised safely (fail closed).
    unchecked: Pattern,
}

impl Protected {
    /// Errors, naming the pattern, if the runbook, a plan's path or an `extra` entry does
    /// not parse: a pattern is never dropped.
    pub fn for_build(cfg: &BuildConfig) -> Result<Protected, String> {
        let mut patterns = Vec::new();
        for t in FIXED {
            patterns.push(Pattern::parse(t)?);
        }
        patterns.push(
            Pattern::parse(&cfg.runbook)
                .map_err(|e| format!("build.runbook \"{}\": {e}", cfg.runbook))?,
        );
        if let Plans::ByOwner { approved, .. } = &cfg.areas.plans {
            for (area, plan) in approved {
                patterns.push(
                    Pattern::parse(&plan.path)
                        .map_err(|e| format!("areas.plans.\"{area}\" \"{}\": {e}", plan.path))?,
                );
            }
        }
        for t in &cfg.protected_extra {
            patterns.push(Pattern::parse(t).map_err(|e| format!("protected.extra \"{t}\": {e}"))?);
        }
        Ok(Protected {
            patterns,
            unchecked: Pattern {
                text: "<a path that cannot be checked>".to_string(),
                dir: false,
                anywhere: false,
                body: String::new(),
            },
        })
    }

    /// The first pattern `repo_path` falls under, if any. The path is normalised
    /// first (leading `./`, repeated `/`, `.` segments and a trailing `/` are
    /// dropped). A path that cannot be normalised safely (empty, absolute, or
    /// with a `..` segment) counts as protected: the "cannot be checked" pattern.
    pub fn matches(&self, repo_path: &str) -> Option<&Pattern> {
        if repo_path.starts_with('/') || repo_path.split('/').any(|s| s == "..") {
            return Some(&self.unchecked);
        }
        let normal = repo_path
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect::<Vec<_>>()
            .join("/");
        if normal.is_empty() {
            return Some(&self.unchecked);
        }
        self.patterns.iter().find(|p| p.matches(&normal))
    }

    /// The first pattern that alone protects everything `pattern` would, if any.
    pub fn covering(&self, pattern: &Pattern) -> Option<&Pattern> {
        self.patterns.iter().find(|p| p.covers(pattern))
    }
}

//! `factoryctl session --fingerprint`: the session service's root step (docs/06-safety.md,
//! layer 6). systemd runs it as root (`ExecStartPre=+`) before every session. It fingerprints the
//! build's template (the session's home) and what git reads in the checkout and in every git
//! repository of the persistent folders ([`find_repositories`]), compares it with
//! the baseline the owner accepted, and prints the reply's mandatory first line: `factoryctl:
//! ready`, `factoryctl: accepted <nonce> <paths>` (after `factoryctl accept config`: the staged
//! copy it names, if any, checked and installed as the template ([`install_from`]), then the new
//! baseline recorded) or `factoryctl: refused <reason>` (exit 3, so the session does not
//! start).
//!
//! It never fails open: anything it cannot read, check or record is a refusal. It makes no
//! network call and runs nothing it reads.

use crate::config::{
    BuildConfig, HomeLookup, SystemHomes, TEMPLATES_ROOT, check_accounts, template_dir_in,
};
use crate::fingerprint::{
    self, Entry, Fingerprint, Kind, MAX_DEPTH, MAX_ENTRIES, MAX_FILE, RawHashes, Sources,
    TEMPLATE_DIR_MODE, collect_tree, collect_tree_in, content_hash, kind, list, normalised,
    open_canonical_dir, open_dir, open_source, sha256_hex, shown, template_file_mode,
    template_link_into, worktree_git_file,
};
use crate::service::above::instruction_files_above;
use crate::service::journal::{self, Decided};
use crate::service::repos::find_repositories;
use crate::service::{build_from_env, control_line, escape_into, peer_allowed, peer_uid_of};
use crate::session::worded_refusal;
use crate::session_settings::{
    SETTINGS_ROOT, check as check_settings, searchable_by_others, source_dir,
};
use crate::state::{AcceptRequest, StatePaths, is_nonce, random_hex, read_accept_request};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Where each build's baseline folder is: `/var/lib/factoryctl/<build>/`.
pub const BASELINE_ROOT: &str = "/var/lib/factoryctl";
/// The baseline's file in a build's baseline folder.
pub const BASELINE_FILE: &str = "baseline.json";
/// The baseline file's format: 2 since plan 3c (the template under `/etc/factoryctl/templates`),
/// 3 since 0.2.1 (a git dir's config hashed as its keys, a branch's upstream left out, #48).
const BASELINE_FORMAT: u32 = 3;
/// The most bytes one entry of the baseline file takes: its key and a link's target are paths,
/// each at most PATH_MAX (4096) bytes, and its other fields (kind, mode, owner, group, a 64-digit
/// hash, the JSON around them) under 256 bytes: 2 * 4096 + 256 = 8448, rounded up to 8 KiB + 256.
const MAX_BASELINE_ENTRY: u64 = 2 * 4096 + 256;
/// The largest baseline file read: `MAX_ENTRIES` (100 000) entries of at most
/// `MAX_BASELINE_ENTRY` bytes, 844.8 MB, plus 4 KiB for the format and the nonce. A larger file
/// (a key JSON-escaped past PATH_MAX, say) is refused, never read in part.
const MAX_BASELINE: u64 = MAX_ENTRIES as u64 * MAX_BASELINE_ENTRY + 4096;
/// The most changed paths, errors or files named in one reason; the rest are counted.
const MAX_NAMED: usize = 20;
/// The exit code of a refusal: the session does not start.
const REFUSED: u8 = 3;

/// The top-level keys the template's `.claude/settings.json` may hold (decision 21; review
/// R3-5): `model` alone, a string. A settings key can choose what a session may do or which login,
/// provider or server it uses (`apiKeyHelper`, `forceLoginMethod`, `permissions`, …), and a
/// deny-list keeps missing new names, so only reviewed keys pass. Adding one is a factoryctl
/// change, reviewed like any other.
pub const TEMPLATE_ALLOWED_KEYS: &[&str] = &["model"];
/// The `env` names the template's `.claude/settings.json` may set: none. A settings `env` value
/// wins over the session's environment (as the 0.2.0 plan states it; *to verify* against Claude
/// Code's settings docs), so `env.CLAUDE_CODE_OAUTH_TOKEN` would run sessions under another
/// account while `claude auth status` still says `oauth_token`. Playwright's browsers are not set
/// here but in the session's unit (`home.playwright_browsers_path`; the owner, 2026-12-02). `env` itself passes only
/// as an object whose every name is on this list (so, for now, only empty).
pub const TEMPLATE_ALLOWED_ENV: &[&str] = &[];
/// The top-level keys the template's `.claude.json` may hold: what Claude Code writes for itself
/// that names no login, provider or server, and that a template made by `setup`'s steps holds:
/// `hasCompletedOnboarding` (a boolean; the container suite's template) and `projects` (the
/// checkout trusted, `setup`'s step; each entry holds only [`TEMPLATE_PROJECT_KEYS`]).
pub const TEMPLATE_CLAUDE_JSON_KEYS: &[&str] = &["hasCompletedOnboarding", "projects"];
/// The keys of one entry of the template's `.claude.json` `projects`: the trust alone
/// (`hasTrustDialogAccepted`, a boolean; the key's name is to verify against a real Claude Code,
/// Task 13). A project's own `mcpServers`, `allowedTools` or `env` is refused.
pub const TEMPLATE_PROJECT_KEYS: &[&str] = &["hasTrustDialogAccepted"];
/// The template's files whose JSON is checked ([`check_template_claude_file`]), relative to the
/// template (the session's home).
pub const TEMPLATE_CLAUDE_FILES: &[&str] = &[".claude/settings.json", ".claude.json"];
/// Folders of the template that hold a login of another tool's own and are refused whatever
/// they hold (Claude Code's stored login, `.credentials.json`, is refused by name anywhere).
pub const TEMPLATE_CREDENTIAL_FOLDERS: &[&str] = &[".config/anthropic"];
/// The values `stage config` seeds `.gitconfig` with, for the owner to fill.
const GITCONFIG_PLACEHOLDERS: &[&str] = &["<name>", "<email>", "<signing key>"];
/// The most characters of a key's name shown in a refusal.
const MAX_KEY_SHOWN: usize = 64;

/// A key's name as shown in a refusal: quoted, escaped, at most [`MAX_KEY_SHOWN`] characters.
fn key_shown(k: &str) -> String {
    let cut: String = k.chars().take(MAX_KEY_SHOWN).collect();
    let more = if cut.len() < k.len() { "…" } else { "" };
    format!("\"{}{more}\"", cut.escape_debug())
}

/// Whether a settings `model` is still a placeholder such as setup's `<model>` (#57): a string
/// starting with `<`, ending with `>`, with at least one character between them and no whitespace.
/// A value like `<a b>` or `a<b` is a real string, and so is an empty one.
fn is_placeholder(v: &serde_json::Value) -> bool {
    match v.as_str() {
        Some(s) => {
            s.len() >= 3
                && s.starts_with('<')
                && s.ends_with('>')
                && !s.chars().any(char::is_whitespace)
        }
        None => false,
    }
}

/// The template's file at `path` (relative to the template, as `.claude/settings.json`) holding
/// `bytes`: for one of [`TEMPLATE_CLAUDE_FILES`], whether it is a JSON object holding only the
/// reviewed keys ([`TEMPLATE_ALLOWED_KEYS`] and [`TEMPLATE_ALLOWED_ENV`]; [`TEMPLATE_CLAUDE_JSON_KEYS`]
/// and [`TEMPLATE_PROJECT_KEYS`]), each of its type. Any other path passes. The error names the
/// keys, never a value. Text that is not JSON, or JSON that is not an object, is refused.
pub fn check_template_claude_file(path: &str, bytes: &[u8]) -> Result<(), String> {
    use serde_json::Value;
    #[allow(
        clippy::indexing_slicing,
        reason = "a constant array of two names, index 0"
    )]
    let settings = path == TEMPLATE_CLAUDE_FILES[0];
    if !TEMPLATE_CLAUDE_FILES.contains(&path) {
        return Ok(());
    }
    let fix = "only reviewed keys may be there, since a key could choose another login, provider \
               or server, or what a session may do: edit the file in the staged copy (factoryctl \
               stage config, then accept config) to leave only the allowed keys, or have the key \
               reviewed into factoryctl. A plugin install adds enabledPlugins: remove it, the \
               build's managed settings enable the plugins";
    let Ok(Value::Object(top)) = serde_json::from_slice::<Value>(bytes) else {
        return Err(format!(
            "~/{path}: not a JSON object, which Claude Code would read in a way no check saw"
        ));
    };
    let mut refused = Vec::new();
    let mut placeholder = false;
    for (k, v) in &top {
        let ok = if settings {
            match k.as_str() {
                "env" => match v {
                    Value::Object(env) => {
                        for name in env.keys() {
                            if !TEMPLATE_ALLOWED_ENV.contains(&name.as_str()) {
                                refused.push(format!("env.{}", key_shown(name)));
                            }
                        }
                        true
                    }
                    _ => false,
                },
                "model" if is_placeholder(v) => {
                    placeholder = true;
                    true
                }
                k if TEMPLATE_ALLOWED_KEYS.contains(&k) => k != "model" || v.is_string(),
                _ => false,
            }
        } else {
            match k.as_str() {
                k if !TEMPLATE_CLAUDE_JSON_KEYS.contains(&k) => false,
                "hasCompletedOnboarding" => v.is_boolean(),
                "projects" => match v {
                    Value::Object(projects) => {
                        for (dir, entry) in projects {
                            match entry {
                                Value::Object(entry) => {
                                    for (pk, pv) in entry {
                                        let ok = TEMPLATE_PROJECT_KEYS.contains(&pk.as_str())
                                            && pv.is_boolean();
                                        if !ok {
                                            refused.push(format!(
                                                "projects.{}.{}",
                                                key_shown(dir),
                                                key_shown(pk)
                                            ));
                                        }
                                    }
                                }
                                _ => refused.push(format!("projects.{}", key_shown(dir))),
                            }
                        }
                        true
                    }
                    _ => false,
                },
                _ => false,
            }
        };
        if !ok {
            refused.push(key_shown(k));
        }
    }
    let placeholder_note = "\"model\" is still a placeholder; fill it in";
    if refused.is_empty() {
        return if placeholder {
            Err(format!("~/{path}: {placeholder_note}"))
        } else {
            Ok(())
        };
    }
    let allowed = if settings {
        format!(
            "{} (a string), and env with only these names: {}",
            TEMPLATE_ALLOWED_KEYS.join(", "),
            if TEMPLATE_ALLOWED_ENV.is_empty() {
                "none".to_string()
            } else {
                TEMPLATE_ALLOWED_ENV.join(", ")
            }
        )
    } else {
        format!(
            "{} (hasCompletedOnboarding a boolean; projects, each with only {}, a boolean)",
            TEMPLATE_CLAUDE_JSON_KEYS.join(", "),
            TEMPLATE_PROJECT_KEYS.join(", ")
        )
    };
    let also = if placeholder {
        format!("; ~/{path}: {placeholder_note}")
    } else {
        String::new()
    };
    Err(format!(
        "~/{path}: holds keys factoryctl has not reviewed, or of the wrong type: {} (allowed: \
         {allowed}); {fix}{also}",
        named(&refused, ", ")
    ))
}

/// The template's git config at `path` (relative to the template) holding `bytes`: for
/// `.gitconfig`, whether no value is still one of `stage config`'s placeholders (#144), each one
/// found named. Read as git reads it, so a quoted placeholder counts and a comment does not. Any
/// other path passes. What a git config may set at all is the fingerprint's own check.
pub fn check_template_gitconfig(path: &str, bytes: &[u8]) -> Result<(), String> {
    if path != ".gitconfig" {
        return Ok(());
    }
    let keys = fingerprint::parse_git_config(bytes).map_err(|e| format!("~/{path}: {e}"))?;
    let found: Vec<&str> = GITCONFIG_PLACEHOLDERS
        .iter()
        .copied()
        .filter(|p| keys.iter().any(|k| k.value == p.as_bytes()))
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    Err(format!(
        "~/{path}: still holds the placeholder(s) {}; fill each in, in the staged copy \
         (factoryctl stage config, then accept config)",
        found.join(", ")
    ))
}

/// Why the template's entry at `path` (relative to the template), whatever it holds, is refused
/// before it is read: one of [`TEMPLATE_CREDENTIAL_FOLDERS`] or below one; a JSON file directly in
/// `.claude/` but `settings.json` (Claude Code's legacy `.claude/.config.json`, which it may read
/// in place of `.claude.json`, and `settings.local.json`: whether it reads either from the home
/// is *to verify* on 2.1.330; `.credentials.json` is refused by name elsewhere); or, when it is not a
/// regular file (`file` false: a folder or a link), one of [`TEMPLATE_CLAUDE_FILES`] or the
/// `.claude` folder as a link, which Claude Code would read through where
/// [`check_template_claude_file`] does not look.
pub fn template_entry_refused(path: &str, file: bool, link: bool) -> Option<String> {
    if TEMPLATE_CREDENTIAL_FOLDERS
        .iter()
        .any(|f| path == *f || path.strip_prefix(f).is_some_and(|r| r.starts_with('/')))
    {
        return Some(format!(
            "~/{path}: a login's folder of another tool, which the template must never hold"
        ));
    }
    if let Some(name) = path.strip_prefix(".claude/")
        && !name.contains('/')
        && name.ends_with(".json")
        && !TEMPLATE_CLAUDE_FILES.contains(&path)
        // Refused by name as Claude Code's stored login, with its own message.
        && name != ".credentials.json"
    {
        return Some(format!(
            "~/{path}: a JSON file directly in ~/.claude/ other than settings.json, which Claude \
             Code may read as settings or configuration (the legacy ~/.claude/.config.json, \
             settings.local.json) and no check reads; remove it from the template"
        ));
    }
    if !file && TEMPLATE_CLAUDE_FILES.contains(&path) {
        return Some(format!(
            "~/{path}: not a regular file where Claude Code reads its settings, which the check \
             would not have read"
        ));
    }
    if link && path == ".claude" {
        return Some(
            "~/.claude: a link where Claude Code reads its settings, which the check would not \
             have read"
                .to_string(),
        );
    }
    None
}

/// The baseline the owner accepted, and the accept request's nonce it was accepted with (so a
/// request left behind is never accepted twice).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    pub fingerprint: Fingerprint,
    pub nonce: String,
}

/// The baseline file as written: `{"format": 2, "fingerprint": …, "nonce": "<hex>"}`.
#[derive(Serialize)]
struct BaselineOut<'a> {
    format: u32,
    fingerprint: &'a Fingerprint,
    nonce: &'a str,
}

/// The baseline file's format alone, read first: a file of another format is refused before
/// its fields are.
#[derive(Deserialize)]
struct BaselineFormat {
    format: u32,
}

/// A format-1 baseline file's nonce, read only to tell whether the accept request replacing it
/// was already used: its other fields are never used.
#[derive(Deserialize)]
struct OldBaselineIn {
    nonce: String,
}

/// Why there is no baseline to compare with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaselineError {
    /// A sound baseline file recorded by an older factoryctl (format 1 or 2): refused with
    /// `message` without an accept request. With one, a format-2 baseline (`fingerprint`, read as
    /// strictly as a current one) is compared as a current one is but for each git dir's config,
    /// whose hash changed in format 3 and which is rehashed only if its raw bytes are unchanged,
    /// else named `(changed)` ([`Prior::Format2`]); a format-1 baseline (`fingerprint`
    /// `None`: its template was elsewhere) is replaced as no baseline is. `nonce` is the nonce it
    /// was accepted with.
    Old {
        format: u32,
        nonce: String,
        fingerprint: Option<Fingerprint>,
        message: String,
    },
    /// Anything else: refused, with a request or without.
    Unreadable(String),
}

impl std::fmt::Display for BaselineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BaselineError::Old { message, .. } => f.write_str(message),
            BaselineError::Unreadable(why) => f.write_str(why),
        }
    }
}

impl From<String> for BaselineError {
    fn from(why: String) -> Self {
        BaselineError::Unreadable(why)
    }
}

impl From<&str> for BaselineError {
    fn from(why: &str) -> Self {
        BaselineError::Unreadable(why.to_string())
    }
}

/// The baseline file as read: strictly, an unknown field refused.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BaselineIn {
    // Checked first, through `BaselineFormat`; here so that it is not an unknown field.
    #[serde(rename = "format")]
    _format: u32,
    fingerprint: Fingerprint,
    nonce: String,
}

/// What the decision is made from, each as read (or why it could not be).
pub struct RootInputs {
    /// The build, named in the reasons.
    pub build: String,
    /// The checkout, as configured: a new worktree's `.git` file names its `.git/worktrees/<n>`.
    pub checkout: PathBuf,
    /// The worktrees folder, as configured: a new worktree's admin dir names `<it>/<n>/.git`.
    pub worktrees: PathBuf,
    /// `ANTHROPIC_API_KEY` is in the service's environment.
    pub env_api_key: bool,
    /// Claude Code instruction files above the checkout, and in or above the worktrees folder.
    pub above: Result<Vec<PathBuf>, Vec<String>>,
    /// The build user's configuration now.
    pub now: Result<Fingerprint, Vec<String>>,
    /// The bytes' SHA-256 of each git dir's config read for `now`, by key
    /// ([`fingerprint::RawHashes`]): a format-2 baseline's entry is moved to format 3 only when
    /// it matches ([`rehashed`]). Empty when `now` could not be read.
    pub now_raw: RawHashes,
    /// The accepted baseline (`None`: none recorded yet).
    pub baseline: Result<Option<Baseline>, BaselineError>,
    /// The driver's accept request (`None`: no request).
    pub request: Result<Option<AcceptRequest>, String>,
    /// The staged copy's fingerprint, read (and checked as the template is) when the request
    /// names one; `None` otherwise.
    pub staged: Option<Result<Fingerprint, Vec<String>>>,
    /// Where the staged copy is (the driver's `home-next` folder), named in the way to set it
    /// aside.
    pub staged_path: PathBuf,
}

/// What the root step does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootDecision {
    /// The configuration is the accepted one: the session starts.
    Ready,
    /// Record `new` as the baseline, accepted with `nonce`; `paths` is what changed (or `first
    /// baseline`, or `no change`), never empty. The session starts. With `install`, the staged
    /// copy is installed as the template first: `paths` and `new` are then as before the
    /// install, and the root step collects again after it and records what it finds.
    Accept {
        nonce: String,
        paths: Vec<String>,
        new: Fingerprint,
        install: bool,
    },
    /// The session does not start.
    Refuse(String),
}

/// The decision, in this order: an API key in the service's environment; anything that could
/// not be read (the staged copy, when the request names one, included: it is checked as the
/// template is; a baseline of an older format, unless an accept request replaces it); an accept
/// request already used; instruction files above the checkout; a staged
/// copy whose hash is not the request's; no baseline; with a staged copy, a change outside the
/// template ([`unseen_changes`]); a changed configuration; none of these.
pub fn decide(i: RootInputs) -> RootDecision {
    use RootDecision::{Accept, Ready, Refuse};
    if i.env_api_key {
        return Refuse(
            "ANTHROPIC_API_KEY is set in the session service's environment: a session uses the \
             build user's Claude Code login, never an API key"
                .into(),
        );
    }
    let mut errors = Vec::new();
    let now_raw = i.now_raw;
    let above = i.above.map_err(|e| errors.extend(e)).ok();
    let now = i.now.map_err(|e| errors.extend(e)).ok();
    // An older baseline is compared (format 2) or replaced (format 1) when a request is there,
    // and unreadable otherwise.
    let mut old: Option<(u32, String, Option<Fingerprint>)> = None;
    let baseline = match i.baseline {
        Ok(b) => Some(b),
        Err(BaselineError::Old {
            format,
            nonce,
            fingerprint,
            message,
        }) => {
            if matches!(i.request, Ok(Some(_))) {
                old = Some((format, nonce, fingerprint));
                Some(None)
            } else {
                errors.push(message);
                None
            }
        }
        Err(BaselineError::Unreadable(e)) => {
            errors.push(e);
            None
        }
    };
    let request = i.request.map_err(|e| errors.push(e)).ok();
    let staged = match i.staged {
        Some(Err(e)) => {
            errors.extend(e);
            None
        }
        Some(Ok(f)) => Some(f),
        None => None,
    };
    let cannot = |errors: &[String]| {
        Refuse(format!(
            "cannot check the build user's configuration: {}",
            named(errors, "; ")
        ))
    };
    let (Some(above), Some(now), Some(baseline), Some(request)) = (above, now, baseline, request)
    else {
        return cannot(&errors);
    };
    if !errors.is_empty() {
        return cannot(&errors);
    }
    let used = baseline
        .as_ref()
        .map(|b| &b.nonce)
        .or(old.as_ref().map(|(_, nonce, _)| nonce));
    if let (Some(used), Some(r)) = (used, &request)
        && *used == r.nonce
    {
        return Refuse(format!(
            "this accept request was already used (the driver withdraws it when the session \
             ends): run factoryctl accept config {} again",
            i.build
        ));
    }
    if !above.is_empty() {
        let files: Vec<String> = above.iter().map(|p| p.display().to_string()).collect();
        return Refuse(format!(
            "Claude Code instruction files above the checkout, or in or above the worktrees \
             folder, which a build never uses: {}",
            named(&files, ", ")
        ));
    }
    let install = match (request.as_ref().and_then(|r| r.staged.as_ref()), &staged) {
        (None, _) => false,
        (Some(want), Some(fp)) if content_hash(&normalised(fp)) == *want => true,
        (Some(_), Some(_)) => {
            return Refuse(format!(
                "the staged copy changed after accept config: run factoryctl accept config {} \
                 again",
                i.build
            ));
        }
        (Some(_), None) => {
            return Refuse("the staged copy the accept request names was not read".into());
        }
    };
    let nonce = request.map(|r| r.nonce);
    let shape = Shape {
        checkout: &i.checkout,
        worktrees: &i.worktrees,
    };
    let prior = match (baseline, old) {
        (Some(b), _) => Prior::Current(b.fingerprint),
        (None, Some((_, _, Some(fp)))) => Prior::Format2(fp),
        (None, Some((_, _, None))) => Prior::Replaced,
        (None, None) => Prior::None,
    };
    let (compared_with, paths) = compared(&prior, &now, &now_raw, &shape);
    let Some(baseline) = compared_with else {
        return match nonce {
            Some(nonce) => Accept {
                nonce,
                paths,
                new: now,
                install,
            },
            None => Refuse(format!(
                "no baseline: run `factoryctl accept config {}`",
                i.build
            )),
        };
    };
    let changes = changes(&baseline, &now, &shape);
    if install
        && let Some(refused) = unseen_changes(&baseline, &now, &shape, &i.build, &i.staged_path)
    {
        return Refuse(refused);
    }
    match (nonce, changes.is_empty()) {
        (Some(nonce), _) => Accept {
            nonce,
            paths,
            new: now,
            install,
        },
        (None, false) => Refuse(format!(
            "the build user's configuration changed since it was accepted (if the change is the \
             owner's, run `factoryctl accept config {}`), {} paths: {}",
            i.build,
            changes.len(),
            named(&changes, ", ")
        )),
        (None, true) => Ready,
    }
}

/// What changed from `baseline` to `now`, `<key> (added|removed|changed)`, keys as they are, a
/// standard worktree added or removed left out.
fn raw_changes(baseline: &Fingerprint, now: &Fingerprint, shape: &Shape) -> Vec<String> {
    let standard = standard_worktrees(baseline, now, shape);
    fingerprint::compare(baseline, now)
        .into_iter()
        .filter(|c| {
            let key = c.rsplit_once(" (").map_or(c.as_str(), |(k, _)| k);
            !worktree_of(key).is_some_and(|n| standard.contains(n))
        })
        .collect()
}

/// What changed from `baseline` to `now`, as shown to people, a standard worktree added or
/// removed left out.
fn changes(baseline: &Fingerprint, now: &Fingerprint, shape: &Shape) -> Vec<String> {
    raw_changes(baseline, now, shape)
        .iter()
        .map(|k| shown(k))
        .collect()
}

/// With a staged copy, what the owner reviewed is the template's change alone: a change outside
/// the template (in the checkout's or a persistent folder's git, a standard new worktree aside)
/// was never shown, so the staged accept is refused naming it, until a nonce-only accept takes
/// it. `None` when there is none.
fn unseen_changes(
    baseline: &Fingerprint,
    now: &Fingerprint,
    shape: &Shape,
    build: &str,
    staged: &Path,
) -> Option<String> {
    let outside = |f: &Fingerprint| {
        Fingerprint(
            f.0.iter()
                .filter(|(k, _)| !is_template_key(k))
                .map(|(k, e)| (k.clone(), e.clone()))
                .collect(),
        )
    };
    let unseen = changes(&outside(baseline), &outside(now), shape);
    (!unseen.is_empty()).then(|| {
        format!(
            "changes outside the template were not part of the staged copy: {}; accept them \
             first with factoryctl accept config {build} (no staged copy). To set the staged copy \
             aside: sudo rm -r {}",
            named(&unseen, ", "),
            staged.display()
        )
    })
}

/// A key of the template: `template` or `template/…`.
fn is_template_key(key: &str) -> bool {
    key == "template" || key.starts_with("template/")
}

/// What an accept compares the configuration with.
#[derive(Debug, Clone)]
enum Prior {
    /// No baseline: `first baseline`.
    None,
    /// A format-1 baseline (before plan 3c, its template elsewhere; the only format that reaches
    /// here), replaced as no baseline is:
    /// `first baseline (replacing a format-1 baseline)`.
    Replaced,
    /// A baseline of the current format.
    Current(Fingerprint),
    /// A format-2 baseline (0.2.0 or earlier): compared as a current one, but each git dir's
    /// config, hashed as its bytes then and as its keys now, is taken as it is now and named
    /// `<path> (rehashed for format 3)` only if its raw bytes are unchanged since then; if they
    /// changed it is named `<path> (changed)` ([`rehashed`]). Decided (owner, 2026-12-15, 0.2.1).
    Format2(Fingerprint),
}

/// The fingerprint `prior` is compared with `now` as (`None`: there is none), and the paths an
/// accept names: `first baseline` with none before, the changes, or `no change`.
fn compared(
    prior: &Prior,
    now: &Fingerprint,
    now_raw: &RawHashes,
    shape: &Shape,
) -> (Option<Fingerprint>, Vec<String>) {
    let paths = |baseline: &Fingerprint, rehashed: &[String]| {
        let notes: Vec<String> = rehashed
            .iter()
            .map(|k| format!("{} (rehashed for format 3)", shown(k)))
            .collect();
        let summary = summarise_changes(&raw_changes(baseline, now, shape), &notes);
        if summary.entries.is_empty() && summary.more == 0 {
            vec!["no change".into()]
        } else {
            summary.lines()
        }
    };
    match prior {
        Prior::None => (None, vec!["first baseline".into()]),
        Prior::Replaced => (
            None,
            vec!["first baseline (replacing a format-1 baseline)".into()],
        ),
        Prior::Current(fp) => (Some(fp.clone()), paths(fp, &[])),
        Prior::Format2(fp) => {
            let (fp, keys) = rehashed(fp, now, now_raw);
            let named = paths(&fp, &keys);
            (Some(fp), named)
        }
    }
}

/// A format-2 fingerprint made comparable with `now`: each git dir's config
/// ([`fingerprint::hashed_as_keys`]) that is a file in both, whose hash differs, and whose bytes
/// are still the ones the format-2 baseline hashed (`now_raw`, read in the same walk as `now`,
/// equal to the recorded hash) takes `now`'s hash, its mode, owner and group kept (so a change to
/// them is still one); and those keys. A config whose bytes changed keeps its old hash, so it is
/// a change, named and, with a staged copy, refused as any other. Every other entry, a git dir's
/// config added or removed included, is compared as it is.
fn rehashed(
    old: &Fingerprint,
    now: &Fingerprint,
    now_raw: &RawHashes,
) -> (Fingerprint, Vec<String>) {
    let mut fp = old.clone();
    let mut keys = Vec::new();
    for (key, entry) in fp.0.iter_mut() {
        if !fingerprint::hashed_as_keys(key) {
            continue;
        }
        if let (Entry::File { sha256, .. }, Some(Entry::File { sha256: new, .. })) =
            (entry, now.0.get(key))
            && sha256 != new
            && now_raw.get(key) == Some(sha256)
        {
            sha256.clone_from(new);
            keys.push(key.clone());
        }
    }
    (fp, keys)
}

/// The fingerprint keys of a worktree named `<n>`: `worktree:<n>/…` (seen from its folder), and
/// `checkout/.git/worktrees/<n>` and below (its git dir in the main checkout).
const WORKTREE_GIT_DIRS: &str = "checkout/.git/worktrees/";

/// The worktree a fingerprint key belongs to, if it is one of a worktree's keys.
fn worktree_of(key: &str) -> Option<&str> {
    if let Some(rest) = key.strip_prefix("worktree:") {
        return rest.split_once('/').map(|(n, _)| n);
    }
    let rest = key.strip_prefix(WORKTREE_GIT_DIRS)?;
    Some(rest.split_once('/').map_or(rest, |(n, _)| n))
}

/// Where a standard worktree's files point: the checkout and the worktrees folder, as configured.
struct Shape<'p> {
    checkout: &'p Path,
    worktrees: &'p Path,
}

/// The worktrees added or removed since the baseline exactly as `git worktree add` makes one, so
/// that each area's new worktree (docs/03) is not a change. A worktree counts when it is in only
/// one of the two fingerprints and its entries there are the standard shape ([`standard_shape`]).
/// Any other entry, and any change to a worktree in both, counts.
fn standard_worktrees<'a>(
    baseline: &'a Fingerprint,
    now: &'a Fingerprint,
    shape: &Shape,
) -> BTreeSet<&'a str> {
    let present = |f: &'a Fingerprint| -> BTreeSet<&'a str> {
        f.0.iter()
            .filter(|(_, e)| !matches!(e, Entry::Absent))
            .filter_map(|(k, _)| worktree_of(k))
            .collect()
    };
    let (before, after) = (present(baseline), present(now));
    before
        .symmetric_difference(&after)
        .copied()
        .filter(|n| {
            let side = if after.contains(n) { now } else { baseline };
            standard_shape(side, n, shape)
        })
        .collect()
}

/// Are `n`'s entries in `f` exactly the standard shape of a new worktree, as `git worktree add`
/// writes it? The worktree's `.git` file holding exactly `gitdir: <checkout>/.git/worktrees/<n>\n`;
/// its admin dir's `gitdir` holding `<worktrees>/<n>/.git\n` (pointing back to it) and its
/// `commondir` `../..\n`, each seen from the worktree and from the main checkout; every other
/// entry absent (`config`, `config.worktree`, `hooks`). The contents are compared by hash here:
/// `collect` only checks that the `.git` line names the admin dir, and hashes the rest.
fn standard_shape(f: &Fingerprint, n: &str, shape: &Shape) -> bool {
    let git_file = worktree_git_file(&shape.checkout.join(".git"), n);
    let mut gitdir = shape.worktrees.join(n).join(".git").into_os_string();
    gitdir.push("\n");
    let gitdir = gitdir.as_encoded_bytes();
    let files: [(String, &[u8]); 5] = [
        (format!("worktree:{n}/.git"), &git_file),
        (format!("worktree:{n}/.git/commondir"), b"../..\n"),
        (format!("worktree:{n}/.git/gitdir"), gitdir),
        (format!("{WORKTREE_GIT_DIRS}{n}/commondir"), b"../..\n"),
        (format!("{WORKTREE_GIT_DIRS}{n}/gitdir"), gitdir),
    ];
    let mut seen = 0;
    for (key, entry) in &f.0 {
        if worktree_of(key) != Some(n) {
            continue;
        }
        match entry {
            Entry::Absent => {}
            Entry::File { sha256, .. } => match files.iter().find(|(k, _)| k == key) {
                Some((_, want)) if *sha256 == sha256_hex(want) => seen += 1,
                _ => return false,
            },
            _ => return false,
        }
    }
    seen == files.len()
}

/// The most bytes of entries the accepted line carries: the line's 4096 less its head
/// (`factoryctl: accepted <nonce> `, 53 bytes), the closing `and N more entries` and a margin.
/// An entry that would pass it is counted instead, so the line is never cut inside a path.
const ACCEPT_ENTRIES_BUDGET: usize = 3900;

/// What an accept names: at most [`MAX_NAMED`] entries, and how many entries were left out.
/// One function for the log's accepted line and the journal's accepted entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSummary {
    /// The entries, shown (`~/…`), in the order they are read. They are **not** escaped: the
    /// caller that writes them (the log line through `control_line`, the journal) escapes them.
    pub entries: Vec<String>,
    /// How many entries are not named (those too long to show included).
    pub more: usize,
    /// How many of those were left out because one entry alone does not fit the line.
    pub too_long: usize,
}

impl ChangeSummary {
    /// The entries, then `N entries too long to show` and `and N more entries` when some are
    /// left out.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.entries.clone();
        if self.too_long > 0 {
            let what = if self.too_long == 1 {
                "entry"
            } else {
                "entries"
            };
            lines.push(format!("{} {what} too long to show", self.too_long));
        }
        let rest = self.more.saturating_sub(self.too_long);
        if rest > 0 {
            lines.push(format!("and {rest} more entries"));
        }
        lines
    }
}

/// The folders a key lies in, outermost first: `a/b/c` is in `a` and `a/b`.
fn folders_of(key: &str) -> impl Iterator<Item = &str> {
    key.match_indices('/')
        .filter_map(move |(at, _)| key.get(..at))
}

/// The accepted line's entries. `changes` are the differences as [`fingerprint::compare`] writes
/// them (`<key> (added)`, `(removed)`, `(changed)`; keys as they are); `notes` are entries
/// already shown (a rehashed file). A folder wholly added, or wholly removed (it and every path
/// under it), is one entry with the count of paths under it, `~/x (added, 412 paths)`; the
/// outermost such folder stands for the folders and files in it. A folder with any other change
/// under it is not folded: its paths are named. Read order: changed and removed single paths,
/// then folded folders, then the added single paths and the notes, so a cut falls on the
/// least telling entries and a changed file is never hidden by a folder. At most [`MAX_NAMED`]
/// entries and [`ACCEPT_ENTRIES_BUDGET`] bytes are named; the rest are counted.
pub fn summarise_changes(changes: &[String], notes: &[String]) -> ChangeSummary {
    let parsed: Vec<(&str, &str)> = changes
        .iter()
        .map(|c| {
            let (key, kind) = c.rsplit_once(" (").unwrap_or((c.as_str(), ""));
            (key, kind.strip_suffix(')').unwrap_or(kind))
        })
        .collect();
    // For each folder on the way to a change: how many paths under it were added, removed or
    // changed.
    let mut under: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
    for (key, kind) in &parsed {
        for folder in folders_of(key) {
            let n = under.entry(folder).or_default();
            match *kind {
                "added" => n.0 += 1,
                "removed" => n.1 += 1,
                _ => n.2 += 1,
            }
        }
    }
    // A folder that is itself added or removed, with only that under it.
    let folded: BTreeMap<&str, (&str, usize)> = parsed
        .iter()
        .filter_map(|(key, kind)| {
            let (added, removed, other) = *under.get(key)?;
            let (what, count) = match *kind {
                "added" if removed == 0 && other == 0 => ("added", added),
                "removed" if added == 0 && other == 0 => ("removed", removed),
                _ => return None,
            };
            (count > 0).then_some((*key, (what, count)))
        })
        .collect();
    let inside_folded = |key: &str| folders_of(key).any(|f| folded.contains_key(f));
    let (mut first, mut folders, mut last) = (Vec::new(), Vec::new(), Vec::new());
    for (key, kind) in &parsed {
        if inside_folded(key) {
            continue;
        }
        if let Some((what, count)) = folded.get(key) {
            let paths = if *count == 1 { "path" } else { "paths" };
            folders.push(format!("{} ({what}, {count} {paths})", shown(key)));
        } else if *kind == "added" {
            last.push(format!("{} (added)", shown(key)));
        } else {
            first.push(format!("{} ({kind})", shown(key)));
        }
    }
    let all: Vec<String> = first
        .into_iter()
        .chain(folders)
        .chain(last)
        .chain(notes.iter().cloned())
        .collect();
    let mut entries = Vec::new();
    let mut bytes = 0;
    let mut too_long = 0;
    for entry in &all {
        if entries.len() == MAX_NAMED {
            break;
        }
        // The line escapes its body again, so measure each entry as it will be written there.
        let mut escaped = String::new();
        escape_into(&mut escaped, entry.as_bytes(), usize::MAX);
        if escaped.len() + 2 > ACCEPT_ENTRIES_BUDGET {
            // One entry that can never fit: not named, but the entries after it still are.
            too_long += 1;
            continue;
        }
        if bytes + escaped.len() + 2 > ACCEPT_ENTRIES_BUDGET {
            break;
        }
        bytes += escaped.len() + 2;
        entries.push(entry.clone());
    }
    ChangeSummary {
        more: all.len() - entries.len(),
        too_long,
        entries,
    }
}

/// The first `MAX_NAMED` items joined by `sep`, then `and N more`.
pub(crate) fn named(items: &[String], sep: &str) -> String {
    let mut text = items
        .iter()
        .take(MAX_NAMED)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(sep);
    if items.len() > MAX_NAMED {
        text.push_str(&format!(" and {} more", items.len() - MAX_NAMED));
    }
    text
}

/// The decision's control line, at most `MAX_CONTROL_LINE` (4096) bytes, its reason or paths escaped.
pub fn render(d: &RootDecision) -> String {
    match d {
        RootDecision::Ready => control_line("ready", b""),
        RootDecision::Accept { nonce, paths, .. } => {
            control_line(&format!("accepted {nonce} "), paths.join(", ").as_bytes())
        }
        RootDecision::Refuse(reason) => control_line("refused ", reason.as_bytes()),
    }
}

/// The exit code of a decision: 0 for ready or accepted, 3 for refused.
fn exit_code(d: &RootDecision) -> ExitCode {
    match d {
        RootDecision::Refuse(_) => ExitCode::from(REFUSED),
        _ => ExitCode::SUCCESS,
    }
}

/// What the root step runs in: the real values in [`root_main`], temporary ones in tests.
pub struct RootEnv<'a> {
    /// The effective user id (it must be 0).
    pub euid: u32,
    /// The user id of the process that connected ([`peer_uid_of`] on the connection), read
    /// once, first: it must be the build's driver user or root ([`peer_allowed`]), before
    /// anything is acted on.
    pub peer_uid: Result<u32, String>,
    /// `FACTORYCTL_BUILD`.
    pub build: Option<&'a OsStr>,
    /// `ANTHROPIC_API_KEY` is set.
    pub env_api_key: bool,
    /// The build configurations (`/etc/factoryctl/builds`).
    pub config_dir: &'a Path,
    /// The tool's own config ([`TOOL_CONFIG`](crate::config::tool::TOOL_CONFIG)), which must be
    /// `baseline_owner`'s (0.3.0, #94).
    pub tool_config: &'a Path,
    /// The baseline folders' parent (`/var/lib/factoryctl`).
    pub baseline_root: &'a Path,
    /// The templates' parent ([`TEMPLATES_ROOT`]): the build's template is `<it>/<build>`, as
    /// [`BuildConfig::template_dir`](crate::config::BuildConfig::template_dir) names it.
    pub templates_root: &'a Path,
    /// Who must own the baseline folders and file, and every entry of the template (root, 0).
    pub baseline_owner: u32,
    /// Where the search for instruction files above the checkout stops (`/`).
    pub above_stop: &'a Path,
    pub homes: &'a dyn HomeLookup,
    /// The user id of a user name (the driver user, who must own the accept request), `None`
    /// for no such user: the account database in [`root_main`].
    pub uid_of: &'a dyn Fn(&str) -> Option<u32>,
    /// Called after the staged copy was read for the decision and before it is copied: a test's
    /// change in that window. `None` in [`root_main`].
    pub before_install: Option<&'a dyn Fn()>,
    /// The builds' settings folders' parent ([`SETTINGS_ROOT`]): the build's own managed
    /// settings are `<it>/<build>`, mounted over `/etc/claude-code` in its sessions.
    pub settings_root: &'a Path,
    /// The accounts and their groups: the build user must share no group with the driver user
    /// and not be in `factoryctl-drivers`.
    pub users: &'a dyn crate::doctor::sys::Users,
    /// The build user's lingering and user manager, read by name.
    pub user_manager: &'a dyn Fn(&str) -> crate::user_manager::Facts,
    /// factoryctl's journal, where each decision is recorded (0.3.0, #94).
    pub journal: &'a dyn crate::service::journal::Journal,
    /// What the request is, as its line is peeked at on the connection: called at most once,
    /// when the decision needs it (another build holds the server lock) or after the decision.
    pub request: &'a dyn Fn() -> crate::service::journal::Seen,
    /// The server lock (choice 3, #80), the installed one
    /// ([`ServerLockAt::installed`](crate::state::lock::ServerLockAt::installed)) in production:
    /// a `session` request is refused while another build holds it.
    pub server_lock: crate::state::lock::ServerLockAt<'a>,
    /// Who holds the server lock, by the kernel's word: its user id
    /// ([`holder_uid`](crate::state::lock::holder_uid) in production).
    pub lock_holder: LockHolder<'a>,
}

/// The build's own managed settings: [`check_settings`] from `stop` with `owner`, then
/// [`searchable_by_others`], so the build user (not their owner) can reach them. Claude Code
/// skips a managed file it cannot read. doctor applies the same rule.
fn check_builds_settings(
    settings_root: &Path,
    cfg: &BuildConfig,
    owner: u32,
    stop: &Path,
) -> Result<(), String> {
    let dir = source_dir(settings_root, &cfg.name);
    let fix = format!("run sudo factoryctl init settings {}", cfg.name);
    let plugins: BTreeSet<String> = cfg.plugins.iter().cloned().collect();
    check_settings(&dir, owner, stop, &plugins, &cfg.name).map_err(|e| {
        format!("the build's managed settings are not right ({fix}): {e}").replace('\n', " ")
    })?;
    searchable_by_others(&dir, stop)?;
    Ok(())
}

/// What the decision's journal entry needs beside the decision, found while it is made.
#[derive(Debug, Default)]
struct Found {
    /// The build, once read from the environment.
    build: Option<String>,
    /// The tool config's `stop_on_write_failure`, once it is read: always read before anything
    /// but a refusal can be decided.
    stop_on_write_failure: Option<bool>,
    /// The entry's reason in place of the refusal's, when the refusal quotes a file's content
    /// (the build config's parser quotes the line it refuses).
    reason: Option<String>,
}

/// The root step: its control line and exit code, its decision recorded in factoryctl's journal
/// (0.3.0, #94). On `Accept` the new baseline is recorded before the line is made; if it cannot
/// be, the line is a refusal.
///
/// The entry is written after the decision is made, and read back ([`journal::record`]). When
/// it is not known written, the reply starts with `factoryctl: unjournaled <why>`, then the line:
/// a refusal stays the same refusal; anything else stands with `stop_on_write_failure = false`,
/// and is refused (`journal: …`) with `true`, an accepted baseline staying recorded.
pub fn root_step(env: &RootEnv) -> (String, ExitCode) {
    let mut found = Found::default();
    // The request, looked at once, when first needed.
    let looked = std::cell::OnceCell::new();
    let seen = || looked.get_or_init(|| (env.request)()).clone();
    let d = gather_and_decide(env, &mut found, &seen);
    let decided = match &d {
        RootDecision::Ready => Decided::Ready,
        RootDecision::Accept { paths, .. } => Decided::Accepted {
            names: paths.clone(),
        },
        RootDecision::Refuse(reason) => Decided::Refused {
            reason: found.reason.clone().unwrap_or_else(|| reason.clone()),
        },
    };
    // Only root can write factoryctl's journal: a root step that is not root does not try (nor
    // asks journalctl anything), and says so.
    let written = if env.euid == 0 {
        let entry = journal::Entry {
            build: found.build.clone(),
            request: seen(),
            decided,
        };
        journal::record(env.journal, &entry)
    } else {
        Err("the root step does not run as root, so it cannot write factoryctl's journal".into())
    };
    let Err(why) = written else {
        return (render(&d), exit_code(&d));
    };
    let note = control_line("unjournaled ", why.as_bytes());
    let d = match (d, found.stop_on_write_failure) {
        (d @ RootDecision::Refuse(_), _) | (d, Some(false)) => d,
        // `true`, or (never: it is read before anything else is decided) not read: refused.
        (d, _) => {
            let what = match &d {
                RootDecision::Accept { nonce, .. } => format!(
                    "; the new baseline was recorded all the same, {}{nonce} (a new accept \
                     config says no change)",
                    crate::session::ACCEPT_USED
                ),
                _ => String::new(),
            };
            RootDecision::Refuse(worded_refusal(
                "journal",
                &format!(
                    "the root step's decision could not be written to factoryctl's journal, and \
                     stop_on_write_failure = true in {}, so nothing starts{what}: {why}",
                    crate::config::tool::TOOL_CONFIG
                ),
            ))
        }
    };
    (format!("{note}{}", render(&d)), exit_code(&d))
}

/// The root step's check of the builds kept apart (choice 8, #85): `cfg` against every other
/// installed config, the accounts looked up in `users`. `Err` is the refusal, worded for the
/// driver (`builds_clash`, an owner's stop), around the text
/// [`check_builds_apart`](crate::config::check_builds_apart) gives every caller.
pub fn builds_apart(
    cfg: &BuildConfig,
    others: &[BuildConfig],
    users: &dyn crate::doctor::sys::Users,
) -> Result<(), String> {
    crate::config::check_builds_apart(cfg, others, Some(users))
        .map_err(|e| worded_refusal("builds_clash", &e))
}

/// Who holds the lock on a file, by its device and inode: the holder's user id, `None` while
/// nobody holds it ([`holder_uid`](crate::state::lock::holder_uid) in production).
pub type LockHolder<'a> = &'a dyn Fn(u64, u64) -> Result<Option<u32>, String>;

/// The root step's check of the server lock (choice 3, #80). The holder is told by its user id,
/// as the kernel reports it (`holder`), never by the name in the file, which every driver user
/// can rewrite: the name is for display only. `Err` is the refusal, worded for the driver
/// (`builds_clash`, an owner's stop), of a `session` request (or one that cannot be seen, so
/// never let through unseen) unless the build's driver user (`driver_uid`) holds the lock, as
/// its running `run` does: held by another user, held by nobody, a holder that cannot be told,
/// and a lock not as the package makes it are all refused. An `update` or `doctor` request passes; `seen` is asked only when the session would be
/// refused.
pub fn server_lock_free(
    at: crate::state::lock::ServerLockAt,
    build: &str,
    driver_uid: u32,
    seen: &dyn Fn() -> crate::service::journal::Seen,
    holder: LockHolder,
) -> Result<(), String> {
    use crate::service::journal::Seen;
    let why = match at.identity() {
        Err(e) => e,
        Ok((dev, ino)) => match holder(dev, ino) {
            Ok(Some(uid)) if uid == driver_uid => return Ok(()),
            // A session request comes only from a running `run`, which holds the lock.
            Ok(None) => format!(
                "build {build}'s driver does not hold the server lock {}: a session starts only \
                 while its `run` holds it, so that one build runs at a time",
                at.path.display()
            ),
            Ok(Some(uid)) => {
                let named = at.probe().ok().flatten().unwrap_or_else(|| "?".to_string());
                format!(
                    "another build is running on this server: user id {uid}, not build \
                     {build}'s driver user, holds the server lock {} (its file names build \
                     {named}), and one build runs at a time: no session of build {build} starts \
                     until it ends",
                    at.path.display()
                )
            }
            Err(e) => format!(
                "who holds the server lock {} cannot be told ({e}), so no session of build \
                 {build} starts: one build runs at a time",
                at.path.display()
            ),
        },
    };
    if matches!(seen(), Seen::Update | Seen::Doctor) {
        return Ok(());
    }
    Err(worded_refusal("builds_clash", &why))
}

fn gather_and_decide(
    env: &RootEnv,
    found: &mut Found,
    seen: &dyn Fn() -> crate::service::journal::Seen,
) -> RootDecision {
    use RootDecision::Refuse;
    if env.euid != 0 {
        return Refuse(format!(
            "the root step must run as root (ExecStartPre=+ in the session service), not as \
             user id {}",
            env.euid
        ));
    }
    let build = match build_from_env(env.build) {
        Ok(b) => b,
        Err(e) => return Refuse(e),
    };
    found.build = Some(build.clone());
    // The build's config, and every other installed one read and kept apart by what the configs
    // show (0.4.0, choices 2, 8 and 9): before anything else is read or acted on, a pending
    // accept request included. The accounts are looked up below, once who connected is known.
    let (cfg, others) = match crate::config::load_with_others(env.config_dir, &build) {
        Ok(x) => x,
        // Another build's config, with its word for the driver (0.2.0, Task 15, review M2).
        Err(e @ crate::config::ConfigError::BuildsClash { .. }) => {
            return Refuse(worded_refusal("builds_clash", &e.to_string()));
        }
        // A refusal of the config names the file, the line or the key, and the rule broken,
        // never a value of the file (final review I1), so the reply and the journal's entry may
        // carry it as it is.
        Err(e) => return Refuse(e.to_string()),
    };
    // Who connected (0.2.0, Task 16; review B4): only the build's own driver user or root,
    // checked before anything else is read or acted on, a pending accept request included. The
    // socket is open to every build's driver user; another's could otherwise spend this build's
    // accept request.
    let Some(driver_uid) = (env.uid_of)(&cfg.driver_user) else {
        return Refuse(format!(
            "the driver user {} is not a user on this system",
            cfg.driver_user
        ));
    };
    let peer = match &env.peer_uid {
        Ok(uid) => *uid,
        Err(e) => return Refuse(format!("who connected cannot be told: {e}")),
    };
    if let Err(e) = peer_allowed(peer, driver_uid) {
        return Refuse(e);
    }
    // The tool's own config (0.3.0, #94): without a valid one no session starts, and a pending
    // accept request is not acted on.
    match crate::config::tool::load_tool_owned(env.tool_config, env.baseline_owner) {
        Ok(tool) => found.stop_on_write_failure = Some(tool.stop_on_write_failure),
        Err(e) => {
            return Refuse(worded_refusal(
                "tool_config",
                &crate::config::tool::refusal(&e),
            ));
        }
    }
    if let Err(e) = check_accounts(&cfg, env.homes) {
        return Refuse(e);
    }
    let groups = crate::doctor::sys::groups_apart(env.users, &cfg.driver_user, &cfg.build_user);
    if !groups.is_empty() {
        return Refuse(worded_refusal("groups", &groups.join("; ")));
    }
    // The builds kept apart (choice 8, #85), the accounts looked up by user id and group.
    if let Err(e) = builds_apart(&cfg, &others, env.users) {
        return Refuse(e);
    }
    // One build running at a time (choice 3, #80): no session while another build holds the
    // server lock, before anything is acted on, a pending accept request included.
    if let Err(e) = server_lock_free(
        env.server_lock,
        &cfg.name,
        driver_uid,
        seen,
        env.lock_holder,
    ) {
        return Refuse(e);
    }
    // No user manager of the build user (0.2.0, Task 17), before anything is acted on.
    let manager =
        crate::user_manager::problems(&cfg.build_user, &(env.user_manager)(&cfg.build_user));
    if !manager.is_empty() {
        return Refuse(worded_refusal("user_manager", &manager.join("; ")));
    }
    let home = cfg.build_home.clone();
    let owner = env.baseline_owner;
    // The guard's hook comes from the build's own managed settings: checked before any baseline
    // or template work, and before an accept request is acted on.
    if let Err(e) = check_builds_settings(env.settings_root, &cfg, owner, env.above_stop) {
        return Refuse(e);
    }
    // A read-only bind's source is bound into every session: it must be root's, all the way up.
    let sources: Vec<String> = cfg
        .home
        .read_only_binds
        .iter()
        .filter_map(|(_, source)| check_read_only_source(source, owner, env.above_stop).err())
        .collect();
    if !sources.is_empty() {
        return Refuse(named(&sources, "; "));
    }
    // Playwright's browsers run in every session: root's, all of it (owner, 2026-12-02).
    if let Some(browsers) = &cfg.home.playwright_browsers_path
        && let Err(e) = check_browsers_folder(browsers, owner, env.above_stop)
    {
        return Refuse(format!(
            "{e}; make it root's and not writable by group or others (sudo chown -R root:root, \
             sudo chmod -R go-w), with no link in it leading outside it (copy the target in)"
        ));
    }
    // The template is copied into every session: its path must be root's, all the way up. With
    // no template yet, the nearest folder that exists, where it will be installed.
    let template = template_dir_in(env.templates_root, &cfg.name);
    if let Err(e) = check_owned_up_to(
        "the template's path",
        &nearest_existing(&template),
        owner,
        env.above_stop,
    ) {
        return Refuse(e);
    }
    let dir = ensure_baseline_dir(env.baseline_root, &cfg.name, owner);
    let baseline = dir
        .as_ref()
        .map_err(|e| BaselineError::Unreadable(e.clone()))
        .and_then(|d| read_baseline(d, owner));

    let state = StatePaths::for_build(&cfg);
    let request_path = state.accept_config();
    let request = read_accept_request(&request_path).and_then(|r| match r {
        None => Ok(None),
        Some(r) => check_request(&request_path, &cfg.driver_user, env.uid_of).map(|()| Some(r)),
    });
    let staged_hash = match &request {
        Ok(Some(r)) => r.staged.clone(),
        _ => None,
    };
    let staged_path = state.home_next();
    let points = match mount_points(&cfg, &home) {
        Ok(p) => p,
        Err(e) => return Refuse(e),
    };

    // The instruction files a session would see above the checkout with `template` as its home.
    // Found once, for the three checks below.
    let above_worktrees = nearest_existing(&cfg.worktrees);
    let above_with = |template: &Path| {
        instruction_files_with(
            &cfg,
            &home,
            &above_worktrees,
            template,
            env.above_stop,
            None,
        )
    };
    // The staged copy, opened once from `/` one component at a time without following a link
    // (the driver user owns the folders on its path): read for the decision, then copied, from
    // this descriptor.
    let staged_dir = staged_hash.as_ref().map(|_| open_staged(&staged_path));
    let staged = staged_dir.as_ref().map(|dir| match dir {
        Ok(fd) => match (env.uid_of)(&cfg.driver_user) {
            Some(driver) => {
                read_staged(fd, &staged_path, above_with(&staged_path), &points, driver)
            }
            None => Err(vec![format!(
                "the staged copy {}: the driver user {} is not a user on this system",
                staged_path.display(),
                cfg.driver_user
            )]),
        },
        Err(e) => Err(e.clone()),
    });
    // The first template, staged from nothing: until it is installed the template is absent,
    // and the rest is checked as at any other session.
    let first_template = staged_hash.is_some()
        && matches!(fs::symlink_metadata(&template), Err(e) if e.kind() == ErrorKind::NotFound);
    let above = above_with(&template);
    let collect_now = |template_absent: bool| {
        let worktrees = find_worktrees(&cfg.worktrees);
        let repositories = find_repositories(&cfg.home.binds, &cfg.checkout, &cfg.worktrees);
        match (worktrees, repositories) {
            (Ok(w), Ok(repositories)) => {
                let mut checkouts = vec![cfg.checkout.clone()];
                checkouts.extend(w);
                let sources = Sources {
                    template: template.clone(),
                    template_owner: env.baseline_owner,
                    checkouts,
                    home: home.clone(),
                    repositories,
                };
                if template_absent {
                    fingerprint::collect_template_absent_with_raw(&sources)
                } else {
                    fingerprint::collect_with_raw(&sources)
                }
                .and_then(|(fp, raw)| without_links_into_binds(fp, &points).map(|fp| (fp, raw)))
            }
            (w, r) => Err(w.err().into_iter().chain(r.err()).flatten().collect()),
        }
    };
    let (now, now_raw) = match collect_now(first_template) {
        Ok((fp, raw)) => (Ok(fp), raw),
        Err(e) => (Err(e), RawHashes::new()),
    };
    // The baseline the installed template is compared with, after the install.
    let prior = match (&staged_hash, &baseline) {
        (Some(_), Ok(Some(b))) => Prior::Current(b.fingerprint.clone()),
        (
            Some(_),
            Err(BaselineError::Old {
                fingerprint: Some(fp),
                ..
            }),
        ) => Prior::Format2(fp.clone()),
        (Some(_), Err(BaselineError::Old { .. })) => Prior::Replaced,
        _ => Prior::None,
    };

    let mut d = decide(RootInputs {
        build: cfg.name.clone(),
        checkout: cfg.checkout.clone(),
        worktrees: cfg.worktrees.clone(),
        env_api_key: env.env_api_key,
        above,
        now,
        now_raw,
        baseline,
        request,
        staged,
        staged_path: staged_path.clone(),
    });
    if let RootDecision::Accept {
        nonce,
        paths,
        new,
        install,
    } = &mut d
    {
        if *install {
            // Copied to a root-owned folder, checked there (what the driver user changed after
            // the read above is in the copy, and only the copy is installed), swapped in,
            // collected again, and only then recorded: a crash before the record leaves a
            // template that differs from the baseline, which the next session refuses.
            if let Some(hook) = env.before_install {
                hook();
            }
            let Some(Ok(staged_fd)) = &staged_dir else {
                return Refuse("the staged copy the accept request names was not read".into());
            };
            let check_copy = |copy: &Path| {
                let mut errors = Vec::new();
                match collect_tree(copy).and_then(|fp| without_links_into_binds(fp, &points)) {
                    Ok(fp) if staged_hash.as_deref() == Some(&content_hash(&normalised(&fp))) => {}
                    Ok(_) => errors.push(format!(
                        "the staged copy changed after accept config: run factoryctl accept \
                         config {} again",
                        cfg.name
                    )),
                    Err(e) => errors.extend(e),
                }
                match above_with(copy) {
                    Ok(found) if found.is_empty() => {}
                    Ok(found) => {
                        let files: Vec<String> =
                            found.iter().map(|p| p.display().to_string()).collect();
                        errors.push(format!(
                            "Claude Code instruction files a session would see above the \
                             checkout: {}",
                            named(&files, ", ")
                        ));
                    }
                    Err(e) => errors.extend(e),
                }
                if errors.is_empty() {
                    Ok(())
                } else {
                    // The copy is the session's home to be: its paths are named `~/…`, never
                    // by the temporary folder.
                    let copy = copy.display().to_string();
                    let errors: Vec<String> =
                        errors.iter().map(|e| e.replace(&copy, "~")).collect();
                    Err(named(&errors, "; "))
                }
            };
            if let Err(e) = install_from(
                staged_fd,
                &staged_path,
                env.templates_root,
                &cfg.name,
                &check_copy,
            ) {
                return Refuse(format!(
                    "the staged copy could not be installed as the template: {e}"
                ));
            }
            let (installed, installed_raw) = match collect_now(false) {
                Ok(f) => f,
                Err(e) => {
                    return Refuse(format!(
                        "the staged copy was installed as the template, but the configuration \
                         cannot be checked now, so the baseline is not recorded: {}",
                        named(&e, "; ")
                    ));
                }
            };
            if staged_hash.as_deref()
                != Some(&content_hash(&normalised(&template_part(&installed))))
            {
                return Refuse(format!(
                    "the template installed is not the staged copy accepted (it changed while it \
                     was copied), so the baseline is not recorded: run factoryctl accept config {} \
                     again",
                    cfg.name
                ));
            }
            let shape = Shape {
                checkout: &cfg.checkout,
                worktrees: &cfg.worktrees,
            };
            // What changed outside the template while the copy was installed was not seen either.
            let (compared_with, named) = compared(&prior, &installed, &installed_raw, &shape);
            if let Some(prior) = &compared_with
                && let Some(refused) =
                    unseen_changes(prior, &installed, &shape, &cfg.name, &staged_path)
            {
                return Refuse(format!(
                    "the staged copy was installed as the template, but the baseline is not \
                     recorded: {refused}"
                ));
            }
            *paths = named;
            *new = installed;
        }
        // `dir` is Ok here: an error reading the baseline is a refusal.
        let written = dir.map_err(BaselineWriteError::NotRecorded).and_then(|d| {
            write_baseline(
                &d,
                &Baseline {
                    fingerprint: new.clone(),
                    nonce: nonce.clone(),
                },
            )
        });
        match written {
            Ok(()) => {}
            Err(BaselineWriteError::NotRecorded(e)) => {
                return Refuse(format!("the new baseline could not be recorded: {e}"));
            }
            Err(BaselineWriteError::MaybeRecorded(e)) => {
                return Refuse(format!(
                    "the new baseline could not be made durable: {e}; the baseline may already \
                     be recorded; if the next session says the request was already used, run \
                     factoryctl accept config {} again",
                    cfg.name
                ));
            }
        }
    }
    d
}

/// The template's entries of `fp` (`template` and `template/…`).
fn template_part(fp: &Fingerprint) -> Fingerprint {
    Fingerprint(
        fp.0.iter()
            .filter(|(k, _)| is_template_key(k))
            .map(|(k, e)| (k.clone(), e.clone()))
            .collect(),
    )
}

/// The worktrees folder `worktrees`, or, when it is missing, the nearest folder above it that
/// exists: a missing worktrees folder holds no worktrees, but the folders above it are still
/// parents of any worktree made there.
pub(crate) fn nearest_existing(worktrees: &Path) -> PathBuf {
    let mut at = worktrees;
    while matches!(fs::symlink_metadata(at), Err(e) if e.kind() == ErrorKind::NotFound) {
        match at.parent() {
            Some(p) => at = p,
            None => break,
        }
    }
    at.to_path_buf()
}

/// The instruction files a session of `cfg` would see above the checkout and the worktrees
/// folder (`above_worktrees`, from [`nearest_existing`]) with `template` as its home (`home` the
/// build user's), searched up to `stop` ([`instruction_files_above`]): for the template, and for
/// a staged copy (by the root step and by `accept config` alike). `skipped`: `None` for the root
/// step; `accept config`'s list of the persistent folders it may not read
/// ([`instruction_files_above`]).
pub(crate) fn instruction_files_with(
    cfg: &BuildConfig,
    home: &Path,
    above_worktrees: &Path,
    template: &Path,
    stop: &Path,
    skipped: Option<&mut Vec<PathBuf>>,
) -> Result<Vec<PathBuf>, Vec<String>> {
    let read_only_targets: Vec<PathBuf> = cfg
        .home
        .read_only_binds
        .iter()
        .map(|(t, _)| t.clone())
        .collect();
    instruction_files_above(
        &cfg.checkout,
        Some(above_worktrees),
        home,
        template,
        &cfg.home.binds,
        &read_only_targets,
        stop,
        skipped,
    )
}

/// The persistent folders' mount points of `cfg` (`home.binds` and `home.read_only_binds`'
/// targets), relative to the build user's `home`, for [`links_into_binds`].
pub fn mount_points(cfg: &BuildConfig, home: &Path) -> Result<Vec<PathBuf>, String> {
    cfg.home
        .binds
        .iter()
        .chain(cfg.home.read_only_binds.iter().map(|(t, _)| t))
        .map(|p| {
            p.strip_prefix(home)
                .ok()
                .filter(|r| !r.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .ok_or_else(|| {
                    format!(
                        "the mount point {} is not inside the home {}",
                        p.display(),
                        home.display()
                    )
                })
        })
        .collect()
}

/// The template's links in `fp` (its `template/…` keys) that lead into a persistent folder, one
/// of `points` ([`mount_points`], [`template_link_into`]), each named with the folder.
pub(crate) fn links_into_binds(fp: &Fingerprint, points: &[PathBuf]) -> Vec<String> {
    fp.0.iter()
        .filter_map(
            |(key, entry)| match (key.strip_prefix("template/"), entry) {
                (Some(rel), Entry::Link { target }) => {
                    template_link_into(rel, target, points).map(|p| {
                        format!(
                            "{}: a link in the template that reaches the persistent folder ~/{}, whose \
                         files no check of the template sees",
                            shown(key),
                            p.display()
                        )
                    })
                }
                _ => None,
            },
        )
        .collect()
}

/// `fp`, or the links in it into a persistent folder ([`links_into_binds`]) as errors.
pub(crate) fn without_links_into_binds(
    fp: Fingerprint,
    points: &[PathBuf],
) -> Result<Fingerprint, Vec<String>> {
    let found = links_into_binds(&fp, points);
    if found.is_empty() { Ok(fp) } else { Err(found) }
}

/// The staged copy at `path`, opened from `/` one component at a time without following a link.
pub(crate) fn open_staged(path: &Path) -> Result<std::os::fd::OwnedFd, Vec<String>> {
    open_canonical_dir(path).map_err(|e| {
        vec![format!(
            "the staged copy {}: cannot open it without following a link: {e}",
            path.display()
        )]
    })
}

/// The staged copy open as `dir` (at `path`, for messages), read as the template is
/// ([`collect_tree`]: its secret and git config checks, its link rule; no link into a
/// persistent folder, [`links_into_binds`]; every entry `owner`'s, the driver user's, and no file
/// with another hard link, [`staged_entries_owned`]), and passing the template's mount point and
/// instruction file check (`above`, [`instruction_files_above`] run
/// with it as the template). Every error names the staged copy and a path in it, never what a
/// file holds. This read decides; the root-owned copy is checked again before it is installed.
pub(crate) fn read_staged(
    dir: &std::os::fd::OwnedFd,
    path: &Path,
    above: Result<Vec<PathBuf>, Vec<String>>,
    points: &[PathBuf],
    owner: u32,
) -> Result<Fingerprint, Vec<String>> {
    let err = |why: String| format!("the staged copy {}: {why}", path.display());
    let fp = collect_tree_in(dir, path)
        .and_then(|fp| {
            let mut found = Vec::new();
            staged_entries_owned(dir, "", owner, &mut found);
            if found.is_empty() { Ok(fp) } else { Err(found) }
        })
        .and_then(|fp| without_links_into_binds(fp, points))
        .map_err(|e| e.into_iter().map(err).collect::<Vec<_>>())?;
    match above {
        Ok(found) if found.is_empty() => Ok(fp),
        Ok(found) => {
            let files: Vec<String> = found.iter().map(|p| p.display().to_string()).collect();
            Err(vec![err(format!(
                "Claude Code instruction files a session would see above the checkout: {}",
                named(&files, ", ")
            ))])
        }
        Err(e) => Err(e.into_iter().map(err).collect()),
    }
}

/// Every entry of the staged copy's folder `dir` (at `rel` below it, `""` at the top) is
/// `owner`'s (the driver user's, who made it), and no regular file has another hard link (whose
/// other name someone else could change it through): each that is not is pushed to `found`,
/// named `~/<rel>` (the top folder `~`), never with what it holds. Read without following a
/// link; run after [`collect_tree_in`], which bounds the walk.
fn staged_entries_owned(
    dir: &std::os::fd::OwnedFd,
    rel: &str,
    owner: u32,
    found: &mut Vec<String>,
) {
    use nix::fcntl::AtFlags;
    use nix::sys::stat::{FileStat, fstat, fstatat};
    let shown_at = |rel: &str| {
        if rel.is_empty() {
            "~".to_string()
        } else {
            format!("~/{rel}")
        }
    };
    let check = |rel: &str, st: &FileStat, found: &mut Vec<String>| {
        if st.st_uid != owner {
            found.push(format!(
                "{}: owned by user id {}, not the driver user's ({owner})",
                shown_at(rel),
                st.st_uid
            ));
        }
        if st.st_mode & nix::libc::S_IFMT == nix::libc::S_IFREG && st.st_nlink > 1 {
            found.push(format!(
                "{}: a file with {} hard links: another name could change it",
                shown_at(rel),
                st.st_nlink
            ));
        }
    };
    if rel.is_empty() {
        match fstat(dir) {
            Ok(st) => check(rel, &st, found),
            Err(e) => found.push(format!("~: {e}")),
        }
    }
    let names = match list(dir) {
        Ok(names) => names,
        Err(e) => return found.push(format!("{}: {e}", shown_at(rel))),
    };
    for name in names {
        let child = match (rel.is_empty(), name.to_str()) {
            (_, None) => {
                found.push(format!("{}: a name that is not UTF-8", shown_at(rel)));
                continue;
            }
            (true, Some(n)) => n.to_string(),
            (false, Some(n)) => format!("{rel}/{n}"),
        };
        let st = match fstatat(dir, name.as_os_str(), AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(e) => {
                found.push(format!("{}: {e}", shown_at(&child)));
                continue;
            }
        };
        check(&child, &st, found);
        if st.st_mode & nix::libc::S_IFMT == nix::libc::S_IFDIR {
            match open_dir(dir, &name) {
                Ok(sub) => staged_entries_owned(&sub, &child, owner, found),
                Err(e) => found.push(format!("{}: {e}", shown_at(&child))),
            }
        }
    }
}

/// A read-only bind's `source` (absolute), checked at every session: it exists, and it and every
/// folder above it up to `stop` (`/`; the test's folder in tests) are owned by `owner` (root),
/// not writable by group or others, and not links. Why not, naming the source, otherwise.
pub fn check_read_only_source(source: &Path, owner: u32, stop: &Path) -> Result<(), String> {
    check_owned_up_to("the read-only bind source", source, owner, stop)
}

/// The Playwright browsers folder (`home.playwright_browsers_path`), checked at every session and
/// by `doctor`: it and every folder above it up to `stop` as [`check_read_only_source`] wants
/// them (root's, not writable by group or others, not links), then everything in it, walked
/// without following a link: each entry `owner`'s and, but for a link, not writable by group or
/// others; a link only when its text stays inside the folder ([`link_text_inside`]: no hop a
/// session could change) and its fully resolved target lies inside the (resolved) folder, which
/// the walk covers (a link out, a dangling link, a loop or any error resolving it is refused,
/// naming the link and its target). So the build user can plant no browser binary that a later
/// session runs. At most
/// [`MAX_ENTRIES`] entries and [`MAX_DEPTH`] levels: more is refused, never checked in part.
pub fn check_browsers_folder(path: &Path, owner: u32, stop: &Path) -> Result<(), String> {
    let what = "the Playwright browsers folder (home.playwright_browsers_path)";
    check_owned_up_to(what, path, owner, stop)?;
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{what} {}: not a folder", path.display()));
    }
    // The folder as the kernel resolves it: every link in it must resolve inside this.
    let resolved = fs::canonicalize(path).map_err(|e| format!("{what} {}: {e}", path.display()))?;
    let mut seen = 0usize;
    let mut stack = vec![(path.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("{what}: {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("{what}: {}: {e}", dir.display()))?;
            let at = entry.path();
            seen += 1;
            if seen > MAX_ENTRIES {
                return Err(format!(
                    "{what} {}: more than {MAX_ENTRIES} entries, not checked",
                    path.display()
                ));
            }
            let m =
                fs::symlink_metadata(&at).map_err(|e| format!("{what}: {}: {e}", at.display()))?;
            if m.uid() != owner {
                return Err(format!(
                    "{what}: {} is owned by user id {}, not {owner}: a session could change it",
                    at.display(),
                    m.uid()
                ));
            }
            if m.file_type().is_symlink() {
                // A link passes only if its fully resolved target lies inside the folder
                // (already walked there); dangling, a loop or any error: refused.
                let text = fs::read_link(&at)
                    .map(|t| t.display().to_string())
                    .unwrap_or_else(|e| format!("(unreadable: {e})"));
                // First, by its text alone: every hop stays inside the folder, so no path a
                // session could change lies on its route.
                let from = at.parent().and_then(|d| d.strip_prefix(path).ok());
                if !from.is_some_and(|from| link_text_inside(&text, from, &resolved)) {
                    return Err(format!(
                        "{what}: {} is a link to {text}, whose text leaves the folder (an \
                         absolute text must start with {} and hold no . or .., a relative one \
                         may hold .. only at its start and must never climb above the folder): \
                         a session could change a path on its way",
                        at.display(),
                        resolved.display()
                    ));
                }
                // Then, as the kernel resolves it.
                match fs::canonicalize(&at) {
                    Ok(t) if t.starts_with(&resolved) => {}
                    Ok(t) => {
                        return Err(format!(
                            "{what}: {} is a link to {text}, which resolves to {}, outside the \
                             folder: a session could replace what it leads to",
                            at.display(),
                            t.display()
                        ));
                    }
                    Err(e) => {
                        return Err(format!(
                            "{what}: {} is a link to {text}, which does not resolve ({e})",
                            at.display()
                        ));
                    }
                }
            } else if m.mode() & 0o022 != 0 {
                return Err(format!(
                    "{what}: {} is writable by group or others (mode {:04o})",
                    at.display(),
                    m.mode() & 0o7777
                ));
            }
            if m.is_dir() {
                if depth + 1 >= MAX_DEPTH {
                    return Err(format!(
                        "{what}: {} is deeper than {MAX_DEPTH} levels",
                        at.display()
                    ));
                }
                stack.push((at, depth + 1));
            }
        }
    }
    Ok(())
}

/// Whether a link's `text`, read in its folder `from` (relative to the browsers folder, whose
/// resolved path is `root`), stays inside the folder by its text alone, the file system never
/// touched: an absolute text holds no `.` or `..` part and starts, by whole components, with
/// `root`; a relative one holds `..` only as its leading parts (empty and `.` parts ignored),
/// and those never climb above the folder from `from`. A `..` after any other part is refused
/// (R3-M1): that part may be a link (such as `h -> .`) the kernel follows first, so a `..` after
/// it climbs from where the link leads, which the text cannot tell. The leading `..`s climb
/// from the link's own real folder (the walk never follows a link), and after them the text
/// only descends, through links in the folder each held to this same rule.
fn link_text_inside(text: &str, from: &Path, root: &Path) -> bool {
    let parts = || text.split('/').filter(|p| !p.is_empty() && *p != ".");
    if text.starts_with('/') {
        return text.split('/').all(|p| p != "." && p != "..") && Path::new(text).starts_with(root);
    }
    let up = parts().take_while(|p| *p == "..").count();
    up <= from.components().count() && parts().skip(up).all(|p| p != "..")
}

/// `path` (absolute, named `what`) exists, and it and every folder above it up to `stop` are
/// owned by `owner`, not writable by group or others, and not links; every one but `path` a
/// folder. Why not, naming `what` and the path, otherwise: the rule for a read-only bind's
/// source and for the template's path.
fn check_owned_up_to(what: &str, source: &Path, owner: u32, stop: &Path) -> Result<(), String> {
    let err = |why: String| format!("{what} {}: {why}", source.display());
    if !source.is_absolute() {
        return Err(err("not an absolute path".into()));
    }
    let stop = std::path::absolute(stop).map_err(|e| err(format!("{}: {e}", stop.display())))?;
    if !source.starts_with(&stop) {
        return Err(err(format!("not under {}", stop.display())));
    }
    let mut parts: Vec<&Path> = source
        .ancestors()
        .take_while(|a| a.starts_with(&stop))
        .collect();
    parts.reverse();
    for part in parts {
        let shown = part.display();
        let m = match fs::symlink_metadata(part) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(err(format!("{shown} does not exist")));
            }
            Err(e) => return Err(err(format!("{shown}: {e}"))),
        };
        if m.file_type().is_symlink() {
            return Err(err(format!("{shown} is a link")));
        }
        if part != source && !m.is_dir() {
            return Err(err(format!("{shown} is not a folder")));
        }
        if m.uid() != owner {
            return Err(err(format!(
                "{shown} is owned by user id {}, not {owner}",
                m.uid()
            )));
        }
        if m.mode() & 0o022 != 0 {
            return Err(err(format!(
                "{shown} is writable by group or others (mode {:04o})",
                m.mode() & 0o7777
            )));
        }
    }
    Ok(())
}

/// Installs the staged copy open as `src` (at `staged`, for messages) as the template
/// `<templates_root>/<build>`, atomically:
/// 1. copies it, never following a link, to `<templates_root>/.<build>.new-<32 hex>`, owned by
///    whoever runs this (root), folders `0755`, files `0755` with any execute bit else `0644`
///    ([`template_file_mode`]), links kept as links, each file and folder synced;
/// 2. runs `check` on that copy: an error removes it, and the template stands as it was;
/// 3. exchanges it with `<build>` (`renameat2(RENAME_EXCHANGE)`), or with no template yet renames
///    it into place, then syncs `templates_root`;
/// 4. removes the old template, now under the temporary name.
///
/// Before step 3 a failure leaves the template as it was (the copy is removed); after it, the
/// new template stands and the error says so. Errors name paths, never what a file holds.
pub fn install_from(
    src: &std::os::fd::OwnedFd,
    staged: &Path,
    templates_root: &Path,
    build: &str,
    check: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<(), String> {
    use nix::errno::Errno;
    use nix::fcntl::{RenameFlags, renameat2};
    let suffix =
        random_hex().map_err(|e| format!("reading /dev/urandom for a temporary name: {e}"))?;
    let new_name = format!(".{build}.new-{suffix}");
    let new_path = templates_root.join(&new_name);
    let root_err = |e: &dyn std::fmt::Display| {
        format!("the templates folder {}: {e}", templates_root.display())
    };
    DirBuilder::new()
        .recursive(true)
        .mode(TEMPLATE_DIR_MODE)
        .create(templates_root)
        .map_err(|e| root_err(&e))?;
    let root = open_source(templates_root).map_err(|e| root_err(&e))?;
    nix::sys::stat::mkdirat(&root, new_name.as_str(), dir_mode())
        .map_err(|e| format!("{}: {e}", new_path.display()))?;
    let copied = (|| {
        let dst = open_dir(&root, new_name.as_str())
            .map_err(|e| format!("{}: {e}", new_path.display()))?;
        nix::sys::stat::fchmod(&dst, dir_mode())
            .map_err(|e| format!("{}: {e}", new_path.display()))?;
        let mut count = 0;
        copy_tree(src, &dst, staged, 1, &mut count)?;
        nix::unistd::fsync(&dst).map_err(|e| format!("{}: {e}", new_path.display()))?;
        check(&new_path)
            .map_err(|e| format!("it is not what was accepted, and the template is as it was: {e}"))
    })();
    if let Err(e) = copied {
        let _ = fs::remove_dir_all(&new_path);
        return Err(e);
    }
    let swapped = match renameat2(
        &root,
        new_name.as_str(),
        &root,
        build,
        RenameFlags::RENAME_EXCHANGE,
    ) {
        Ok(()) => Ok(true),
        Err(Errno::ENOENT) => renameat2(
            &root,
            new_name.as_str(),
            &root,
            build,
            RenameFlags::RENAME_NOREPLACE,
        )
        .map(|()| false),
        Err(e) => Err(e),
    };
    let had_old = match swapped {
        Ok(had_old) => had_old,
        Err(e) => {
            let _ = fs::remove_dir_all(&new_path);
            return Err(format!(
                "installing {} as {}: {e}",
                new_path.display(),
                templates_root.join(build).display()
            ));
        }
    };
    let installed = |what: String| {
        format!(
            "the new template {} is installed, but {what}",
            templates_root.join(build).display()
        )
    };
    nix::unistd::fsync(&root).map_err(|e| installed(format!("syncing its folder failed: {e}")))?;
    if had_old {
        fs::remove_dir_all(&new_path).map_err(|e| {
            installed(format!(
                "the old one, now {}, could not be removed: {e}",
                new_path.display()
            ))
        })?;
    }
    Ok(())
}

pub(crate) fn dir_mode() -> nix::sys::stat::Mode {
    nix::sys::stat::Mode::from_bits_truncate(TEMPLATE_DIR_MODE)
}

/// Copies the folder `src` (at `at`, for errors) into the empty folder `dst`, as
/// [`install_from`] says; `depth` is that of `src`'s entries (1 at the top), `count` the
/// entries copied so far.
pub(crate) fn copy_tree(
    src: &std::os::fd::OwnedFd,
    dst: &std::os::fd::OwnedFd,
    at: &Path,
    depth: usize,
    count: &mut usize,
) -> Result<(), String> {
    for name in list(src).map_err(|e| format!("{}: {e}", at.display()))? {
        let path = at.join(&name);
        let err = |why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
        *count += 1;
        if *count > MAX_ENTRIES {
            return Err(err(&format!("more than {MAX_ENTRIES} entries to copy")));
        }
        match kind(src, &name).map_err(|e| err(&e))? {
            Kind::Missing => return Err(err(&"vanished while it was copied")),
            Kind::Other(what) => return Err(err(&format!("{what}, never copied"))),
            Kind::Link => {
                let target = nix::fcntl::readlinkat(src, name.as_os_str()).map_err(|e| err(&e))?;
                nix::unistd::symlinkat(target.as_os_str(), dst, name.as_os_str())
                    .map_err(|e| err(&e))?;
            }
            Kind::File => copy_file(src, dst, &name, &path)?,
            Kind::Dir(_) => {
                if depth >= MAX_DEPTH {
                    return Err(err(&format!("deeper than {MAX_DEPTH} levels")));
                }
                let from = open_dir(src, &name).map_err(|e| err(&e))?;
                nix::sys::stat::mkdirat(dst, name.as_os_str(), dir_mode()).map_err(|e| err(&e))?;
                let to = open_dir(dst, &name).map_err(|e| err(&e))?;
                nix::sys::stat::fchmod(&to, dir_mode()).map_err(|e| err(&e))?;
                copy_tree(&from, &to, &path, depth + 1, count)?;
                nix::unistd::fsync(&to).map_err(|e| err(&e))?;
            }
        }
    }
    Ok(())
}

/// Copies the regular file `name` of `src` to a new file `name` in `dst`, at most [`MAX_FILE`]
/// bytes, its mode [`template_file_mode`], synced.
fn copy_file(
    src: &std::os::fd::OwnedFd,
    dst: &std::os::fd::OwnedFd,
    name: &OsStr,
    path: &Path,
) -> Result<(), String> {
    use nix::fcntl::{OFlag, openat};
    use nix::sys::stat::{Mode, fstat};
    let err = |why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
    let fd = openat(
        src,
        name,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| err(&e))?;
    let st = fstat(&fd).map_err(|e| err(&e))?;
    if st.st_mode & nix::libc::S_IFMT != nix::libc::S_IFREG {
        return Err(err(&"changed while it was copied"));
    }
    let mut bytes = Vec::new();
    File::from(fd)
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| err(&e))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(err(&format!("larger than {MAX_FILE} bytes")));
    }
    let out = openat(
        dst,
        name,
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .map_err(|e| err(&e))?;
    let mut out = File::from(out);
    out.write_all(&bytes).map_err(|e| err(&e))?;
    out.set_permissions(fs::Permissions::from_mode(template_file_mode(
        st.st_mode & 0o7777,
    )))
    .map_err(|e| err(&e))?;
    out.sync_all().map_err(|e| err(&e))
}

/// How long the root step waits for the request's line to arrive, to name it in the journal's
/// entry: the driver sends it as it connects, so it is there long before the decision is made.
const PEEK_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// `factoryctl session --fingerprint`: the root step with the real system, its line on stdout.
pub fn root_main() -> ExitCode {
    let build = std::env::var_os("FACTORYCTL_BUILD");
    // Who connected, first: the connection is the root step's stdin (`StandardInput=socket`).
    let peer_uid = {
        use std::os::fd::AsFd;
        peer_uid_of(io::stdin().as_fd())
    };
    let (line, code) = root_step(&RootEnv {
        euid: nix::unistd::geteuid().as_raw(),
        peer_uid,
        build: build.as_deref(),
        env_api_key: std::env::var_os("ANTHROPIC_API_KEY").is_some(),
        config_dir: Path::new(crate::guard::CONFIG_DIR),
        tool_config: Path::new(crate::config::tool::TOOL_CONFIG),
        baseline_root: Path::new(BASELINE_ROOT),
        templates_root: Path::new(TEMPLATES_ROOT),
        baseline_owner: 0,
        above_stop: Path::new("/"),
        homes: &SystemHomes,
        uid_of: &|user| {
            nix::unistd::User::from_name(user)
                .ok()
                .flatten()
                .map(|u| u.uid.as_raw())
        },
        before_install: None,
        settings_root: Path::new(SETTINGS_ROOT),
        users: &crate::doctor::sys::SystemUsers,
        user_manager: &crate::user_manager::read_system,
        journal: &crate::service::journal::SystemJournal::installed(),
        request: &|| {
            use std::os::fd::AsFd;
            crate::service::journal::seen_on(io::stdin().as_fd(), PEEK_WAIT)
        },
        server_lock: crate::state::lock::ServerLockAt::installed(),
        lock_holder: &crate::state::lock::holder_uid,
    });
    let mut out = io::stdout().lock();
    if out
        .write_all(line.as_bytes())
        .and_then(|()| out.flush())
        .is_err()
    {
        return ExitCode::from(REFUSED);
    }
    code
}

/// The accept request at `path` is trusted only as the driver user's (`user`): owned by them, and
/// neither it nor its folder (not a link) writable by group or others. Why not, otherwise.
fn check_request(
    path: &Path,
    user: &str,
    uid_of: &dyn Fn(&str) -> Option<u32>,
) -> Result<(), String> {
    let err = |why: String| format!("the accept request {}: {why}", path.display());
    let Some(uid) = uid_of(user) else {
        return Err(err(format!(
            "the driver user {user} is not a user on this system"
        )));
    };
    let Some(folder) = path.parent() else {
        return Err(err("it has no folder".into()));
    };
    let f = fs::symlink_metadata(folder).map_err(|e| err(e.to_string()))?;
    if f.file_type().is_symlink() {
        return Err(err(format!("its folder {} is a link", folder.display())));
    }
    if !f.is_dir() {
        return Err(err(format!(
            "its folder {} is not a folder",
            folder.display()
        )));
    }
    if f.mode() & 0o022 != 0 {
        return Err(err(format!(
            "its folder {} is writable by group or others (mode {:04o})",
            folder.display(),
            f.mode() & 0o7777
        )));
    }
    let m = fs::symlink_metadata(path).map_err(|e| err(e.to_string()))?;
    if m.uid() != uid {
        return Err(err(format!(
            "owned by user id {}, not the driver user {user} ({uid})",
            m.uid()
        )));
    }
    if m.mode() & 0o022 != 0 {
        return Err(err(format!(
            "writable by group or others (mode {:04o})",
            m.mode() & 0o7777
        )));
    }
    Ok(())
}

/// The worktree folders in `folder`, sorted by name: each entry that is a folder holding a
/// `.git`. Read without following a link: the folder or an entry being a link is an error, a
/// folder without `.git` (or anything but a folder) is not a worktree, a missing folder holds
/// none.
pub fn find_worktrees(folder: &Path) -> Result<Vec<PathBuf>, Vec<String>> {
    let shown = folder.display();
    let err = |why: String| vec![format!("the worktrees folder {shown}: {why}")];
    match fs::symlink_metadata(folder) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(err(e.to_string())),
        Ok(m) if m.file_type().is_symlink() => return Err(err("a link, not a folder".into())),
        Ok(m) if !m.is_dir() => return Err(err("not a folder".into())),
        Ok(_) => {}
    }
    let entries = fs::read_dir(folder).map_err(|e| err(e.to_string()))?;
    let mut found = Vec::new();
    let mut errors = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                errors.push(format!("the worktrees folder {shown}: {e}"));
                continue;
            }
        };
        let path = entry.path();
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_symlink() => errors.push(format!(
                "the worktrees folder {shown}: {} is a link, never followed",
                path.display()
            )),
            Ok(m) if m.is_dir() => match fs::symlink_metadata(path.join(".git")) {
                Ok(_) => found.push(path),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => errors.push(format!("{}: {e}", path.join(".git").display())),
            },
            Ok(_) => {}
            Err(e) => errors.push(format!("{}: {e}", path.display())),
        }
    }
    if errors.is_empty() {
        found.sort();
        Ok(found)
    } else {
        Err(errors)
    }
}

/// `<root>/<build>/`, each created `0700` if missing; each, when it exists, must be a folder (not
/// a link) owned by `owner`, mode exactly `0700` (as the `.deb` makes `<root>`, docs/08). The
/// folder, or why it cannot be used.
pub fn ensure_baseline_dir(root: &Path, build: &str, owner: u32) -> Result<PathBuf, String> {
    let dir = root.join(build);
    make_dir(root, 0o700, true)?;
    check_dir(root, owner, |mode| mode == 0o700, "mode 0700")?;
    make_dir(&dir, 0o700, false)?;
    check_dir(&dir, owner, |mode| mode == 0o700, "mode 0700")?;
    Ok(dir)
}

fn make_dir(path: &Path, mode: u32, parents: bool) -> Result<(), String> {
    match DirBuilder::new().recursive(parents).mode(mode).create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!("the baseline folder {}: {e}", path.display())),
    }
}

fn check_dir(path: &Path, owner: u32, mode_ok: fn(u32) -> bool, want: &str) -> Result<(), String> {
    let err = |why: String| format!("the baseline folder {}: {why}", path.display());
    let m = fs::symlink_metadata(path).map_err(|e| err(e.to_string()))?;
    if m.file_type().is_symlink() {
        return Err(err("a link, not a folder".into()));
    }
    if !m.is_dir() {
        return Err(err("not a folder".into()));
    }
    if m.uid() != owner {
        return Err(err(format!("owned by user id {}, not {owner}", m.uid())));
    }
    let mode = m.mode() & 0o7777;
    if !mode_ok(mode) {
        return Err(err(format!("mode {mode:04o}, not {want}")));
    }
    Ok(())
}

/// The baseline in `dir` (`None`: no baseline file). Opened without following a link; it must
/// be a regular file owned by `owner` that no one else can read or write, and hold exactly the
/// format-3 fields, the nonce a nonce. A format-1 file (before plan 3c) or format-2 file (up to
/// 0.2.0), otherwise sound and with a nonce, is [`BaselineError::Old`], naming what to run.
pub fn read_baseline(dir: &Path, owner: u32) -> Result<Option<Baseline>, BaselineError> {
    use nix::fcntl::OFlag;
    let path = dir.join(BASELINE_FILE);
    let err =
        |why: String| BaselineError::Unreadable(format!("the baseline {}: {why}", path.display()));
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK).bits())
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(e.to_string())),
    };
    let m = file.metadata().map_err(|e| err(e.to_string()))?;
    if !m.is_file() {
        return Err(err("not a regular file".into()));
    }
    if m.uid() != owner {
        return Err(err(format!("owned by user id {}, not {owner}", m.uid())));
    }
    if m.mode() & 0o077 != 0 {
        return Err(err(format!(
            "mode {:04o}: others may read or write it",
            m.mode() & 0o7777
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BASELINE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| err(e.to_string()))?;
    if bytes.len() as u64 > MAX_BASELINE {
        return Err(err(format!("more than {MAX_BASELINE} bytes")));
    }
    let format: BaselineFormat = serde_json::from_slice(&bytes).map_err(|e| err(e.to_string()))?;
    if format.format == 1 || format.format == 2 {
        // A format-2 file is read as strictly as a current one: its fingerprint is compared. A
        // format-1 file's fingerprint is never used (its template was elsewhere): its nonce only.
        let (nonce, fingerprint) = if format.format == 2 {
            let b: BaselineIn = serde_json::from_slice(&bytes).map_err(|e| err(e.to_string()))?;
            (b.nonce, Some(b.fingerprint))
        } else {
            let b: OldBaselineIn =
                serde_json::from_slice(&bytes).map_err(|e| err(e.to_string()))?;
            (b.nonce, None)
        };
        if !is_nonce(&nonce) {
            return Err(err("its nonce is not 32 lowercase hex characters".into()));
        }
        let build = dir.file_name().map_or_else(
            || "<build>".to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let message = if format.format == 1 {
            format!(
                "the baseline was recorded before plan 3c: run factoryctl stage config {build} \
                 and factoryctl accept config {build}"
            )
        } else {
            format!(
                "the baseline was recorded by factoryctl 0.2.0 or earlier: run factoryctl \
                 accept config {build}"
            )
        };
        return Err(BaselineError::Old {
            format: format.format,
            nonce,
            fingerprint,
            message,
        });
    }
    if format.format != BASELINE_FORMAT {
        return Err(err(format!(
            "format {}, not {BASELINE_FORMAT}",
            format.format
        )));
    }
    let b: BaselineIn = serde_json::from_slice(&bytes).map_err(|e| err(e.to_string()))?;
    if !is_nonce(&b.nonce) {
        return Err(err("its nonce is not 32 lowercase hex characters".into()));
    }
    Ok(Some(Baseline {
        fingerprint: b.fingerprint,
        nonce: b.nonce,
    }))
}

/// Why the baseline was not recorded: before the rename (the old baseline stands), or after it
/// (syncing the folder failed: the new baseline may or may not survive a crash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaselineWriteError {
    NotRecorded(String),
    MaybeRecorded(String),
}

/// Records `b` as the baseline in `dir`, atomically: a new temporary file in `dir` (never one
/// that exists, never through a link, named with 16 random bytes so that a file a crashed run
/// left behind never blocks a later one; such leftovers are left alone), mode `0600`, written
/// and synced, renamed over the baseline, then `dir` synced. A temporary file it made is removed
/// on failure.
pub fn write_baseline(dir: &Path, b: &Baseline) -> Result<(), BaselineWriteError> {
    use BaselineWriteError::{MaybeRecorded, NotRecorded};
    let path = dir.join(BASELINE_FILE);
    let suffix = random_hex()
        .map_err(|e| NotRecorded(format!("reading /dev/urandom for a temporary name: {e}")))?;
    let tmp = dir.join(format!("{BASELINE_FILE}.tmp-{suffix}"));
    let bytes = serde_json::to_vec(&BaselineOut {
        format: BASELINE_FORMAT,
        fingerprint: &b.fingerprint,
        nonce: &b.nonce,
    })
    .map_err(|e| NotRecorded(format!("the baseline {}: {e}", path.display())))?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits())
        .open(&tmp)
        .map_err(|e| NotRecorded(format!("{}: {e}", tmp.display())))?;
    let result = (|| {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, &path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(NotRecorded(format!("the baseline {}: {e}", path.display())));
    }
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| MaybeRecorded(format!("syncing the folder {}: {e}", dir.display())))
}

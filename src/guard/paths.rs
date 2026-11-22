//! A tool's path, located: which repository it is in and where, the build user's
//! Claude Code configuration, or somewhere else. See docs/06-safety.md, "Paths (B10)".

use crate::config::{BuildConfig, HomeLookup};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// The most symbolic links followed in one path; past it the path is `Unchecked`.
const MAX_LINKS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// Inside a repository root of build `build`; `rel` is a clean `/`-separated
    /// path from `root` ("" for the root itself).
    Repo {
        build: String,
        root: PathBuf,
        rel: String,
    },
    /// Inside a build user's Claude Code configuration.
    ClaudeConfig,
    /// Anywhere else.
    Elsewhere(PathBuf),
    /// The path could not be checked (the reason); the guard refuses it.
    Unchecked(String),
}

/// A build's roots: the checkout, each content repository's checkout and the
/// worktrees folder (a worktree is rooted by position below it, never by listing).
pub fn repo_roots(build: &BuildConfig) -> Vec<PathBuf> {
    let mut roots = vec![build.checkout.clone()];
    roots.extend(build.content_repositories.iter().map(|(_, p)| p.clone()));
    roots.push(build.worktrees.clone());
    roots
}

/// The builds whose repository roots contain `cwd`; if not exactly one, all of them.
pub fn builds_for_cwd<'a>(cwd: &Path, builds: &'a [BuildConfig]) -> Vec<&'a BuildConfig> {
    let hits: Vec<&BuildConfig> = match resolve(cwd, Path::new("/")) {
        Ok(cwd) => builds
            .iter()
            .filter(|b| {
                repo_roots(b)
                    .iter()
                    .any(|r| resolve(r, Path::new("/")).is_ok_and(|r| cwd.starts_with(r)))
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    if hits.len() == 1 {
        hits
    } else {
        builds.iter().collect()
    }
}

/// Queue the components of `p` (in front of `pending`); an absolute `p` resets `resolved`.
fn push_all(
    p: &Path,
    pending: &mut VecDeque<OsString>,
    resolved: &mut PathBuf,
) -> Result<(), String> {
    let mut front = Vec::new();
    for c in p.components() {
        match c {
            Component::RootDir | Component::Prefix(_) => {
                *resolved = PathBuf::from("/");
                front.clear();
            }
            Component::CurDir => {}
            Component::ParentDir => front.push(OsString::from("..")),
            Component::Normal(n) => {
                if n.to_str().is_none() {
                    return Err(format!("a path component is not valid UTF-8: {n:?}"));
                }
                front.push(n.to_owned());
            }
        }
    }
    for c in front.into_iter().rev() {
        pending.push_front(c);
    }
    Ok(())
}

/// Resolve `path` (joined to `base`): `.` and `..` are applied and symbolic links
/// followed in the part that exists. A component that does not exist is kept as
/// written; anything else that cannot be checked is an error with its reason.
fn resolve(path: &Path, base: &Path) -> Result<PathBuf, String> {
    resolve_with(path, base, false)
}

/// As `resolve`; with `keep_last` the last component is kept exactly as written
/// (a final symbolic link is not followed).
fn resolve_with(path: &Path, base: &Path, keep_last: bool) -> Result<PathBuf, String> {
    if !base.is_absolute() {
        return Err(format!(
            "the working directory is not absolute: {}",
            base.display()
        ));
    }
    let mut resolved = PathBuf::from("/");
    let mut pending: VecDeque<OsString> = VecDeque::new();
    push_all(&base.join(path), &mut pending, &mut resolved)?;
    let mut links = 0;
    while let Some(c) = pending.pop_front() {
        if c == ".." {
            resolved.pop();
            continue;
        }
        let candidate = resolved.join(&c);
        if keep_last && pending.is_empty() {
            resolved = candidate;
            continue;
        }
        match std::fs::symlink_metadata(&candidate) {
            Ok(m) if m.file_type().is_symlink() => {
                links += 1;
                if links > MAX_LINKS {
                    return Err(format!("more than {MAX_LINKS} symbolic links in a path"));
                }
                let target = std::fs::read_link(&candidate)
                    .map_err(|e| format!("cannot read the link {}: {e}", candidate.display()))?;
                push_all(&target, &mut pending, &mut resolved)?;
            }
            Ok(_) => resolved = candidate,
            Err(e) if e.kind() == ErrorKind::NotFound => resolved = candidate,
            Err(e) => return Err(format!("cannot check {}: {e}", candidate.display())),
        }
    }
    Ok(resolved)
}

/// `.` and `..` applied lexically, no file system access.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(n) => out.push(n),
            _ => {}
        }
    }
    out
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let rest = path.strip_prefix(root).ok()?;
    Some(
        rest.components()
            .filter_map(|c| match c {
                Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/"),
    )
}

/// Which form of the roots `classify` compares against.
#[derive(Clone, Copy)]
enum Roots {
    /// Each root resolved (its symbolic links followed).
    Resolved,
    /// Each root as configured, no file system access.
    Written,
}

/// Classify an absolute path against the builds' Claude config (always matched
/// both as written and resolved) and their roots, in the form `roots`.
fn classify(abs: &Path, builds: &[&BuildConfig], homes: &dyn HomeLookup, roots: Roots) -> Location {
    let root = Path::new("/");
    for b in builds {
        if let Some(home) = homes.home(&b.build_user) {
            let dir = home.join(".claude");
            let file = home.join(".claude.json");
            let (rdir, rfile) = match (resolve(&dir, root), resolve(&file, root)) {
                (Ok(d), Ok(f)) => (d, f),
                (Err(e), _) | (_, Err(e)) => return Location::Unchecked(e),
            };
            let rhome = match resolve(&home, root) {
                Ok(h) => h,
                Err(e) => return Location::Unchecked(e),
            };
            for (d, f) in [
                (dir, file),
                (rdir, rfile),
                (rhome.join(".claude"), rhome.join(".claude.json")),
            ] {
                if abs.starts_with(&d) || abs == f {
                    return Location::ClaudeConfig;
                }
            }
        }
    }
    let mut best: Option<(usize, Location)> = None;
    for b in builds {
        let mut resolved = Vec::new();
        for r in repo_roots(b) {
            match roots {
                Roots::Written => resolved.push(clean(&r)),
                Roots::Resolved => match resolve(&r, root) {
                    Ok(r) => resolved.push(r),
                    Err(e) => return Location::Unchecked(e),
                },
            }
        }
        for (i, a) in resolved.iter().enumerate() {
            for c in &resolved[i + 1..] {
                if a.starts_with(c) || c.starts_with(a) {
                    return Location::Unchecked(format!(
                        "the roots {} and {} are nested",
                        a.display(),
                        c.display()
                    ));
                }
            }
        }
        // The last root is the worktrees folder.
        let folder = resolved.pop().unwrap_or_default();
        let mut candidates: Vec<(PathBuf, String)> = Vec::new();
        for r in resolved {
            if let Some(rel) = relative(&r, abs) {
                candidates.push((r, rel));
            }
        }
        if let Some(below) = relative(&folder, abs) {
            let (child, rest) = match below.split_once('/') {
                Some((c, r)) => (c.to_string(), r.to_string()),
                None => (below.clone(), String::new()),
            };
            if child.is_empty() {
                return Location::Unchecked(format!(
                    "{} is the worktrees folder itself",
                    abs.display()
                ));
            }
            candidates.push((folder.join(child), rest));
        }
        for (r, rel) in candidates {
            let depth = r.components().count();
            if best.as_ref().is_none_or(|(d, _)| depth > *d) {
                best = Some((
                    depth,
                    Location::Repo {
                        build: b.name.clone(),
                        root: r,
                        rel,
                    },
                ));
            }
        }
    }
    match best {
        Some((_, loc)) => loc,
        None => Location::Elsewhere(abs.to_path_buf()),
    }
}

/// Every reading of `path`: two candidate absolute paths, as written
/// (`cwd.join(path)`) and lexically cleaned (`clean(cwd.join(path))`), each read
/// parent-resolved (last component as written) and fully resolved, classified
/// against the resolved roots; and the cleaned path read with no file system
/// access at all, classified against the roots both as configured and resolved,
/// so a refusal never depends only on the current symbolic links.
fn readings(
    path: &Path,
    cwd: &Path,
    builds: &[&BuildConfig],
    homes: &dyn HomeLookup,
) -> Vec<Location> {
    let one = |r: Result<PathBuf, String>| match r {
        Ok(abs) => classify(&abs, builds, homes, Roots::Resolved),
        Err(e) => Location::Unchecked(e),
    };
    let mut out = vec![one(resolve_with(path, cwd, true)), one(resolve(path, cwd))];
    if cwd.is_absolute() {
        let cleaned = clean(&cwd.join(path));
        out.push(one(resolve_with(&cleaned, cwd, true)));
        out.push(one(resolve(&cleaned, cwd)));
        out.push(classify(&cleaned, builds, homes, Roots::Written));
        out.push(classify(&cleaned, builds, homes, Roots::Resolved));
    }
    dedupe(out)
}

fn dedupe(v: Vec<Location>) -> Vec<Location> {
    let mut out: Vec<Location> = Vec::new();
    for l in v {
        if !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

/// Where the path a tool names is, as the guard matches it: the path as written
/// and lexically cleaned, each parent-resolved (last component as written) and
/// fully resolved, plus the cleaned path unresolved against the roots as
/// configured and resolved (up to six locations, deduplicated, never empty). The guard
/// refuses if any of them is protected or `Unchecked`.
pub fn locate(
    path: &str,
    cwd: &Path,
    builds: &[BuildConfig],
    homes: &dyn HomeLookup,
) -> Vec<Location> {
    let all: Vec<&BuildConfig> = builds.iter().collect();
    if path.starts_with('~') && path != "~" && !path.starts_with("~/") {
        return vec![Location::Unchecked(format!(
            "the path form {path:?} cannot be expanded"
        ))];
    }
    if path != "~" && !path.starts_with("~/") {
        return readings(Path::new(path), cwd, &all, homes);
    }
    let rest = path
        .strip_prefix("~")
        .unwrap_or(path)
        .trim_start_matches('/');
    let mut first_elsewhere = None;
    for b in &all {
        let Some(home) = homes.home(&b.build_user) else {
            continue;
        };
        let locs = readings(&home.join(rest), cwd, &all, homes);
        if locs.iter().any(|l| !matches!(l, Location::Elsewhere(_))) {
            return locs;
        }
        first_elsewhere.get_or_insert(locs);
    }
    first_elsewhere.unwrap_or_else(|| {
        vec![Location::Unchecked(format!(
            "no build user has a home to expand {path:?}"
        ))]
    })
}

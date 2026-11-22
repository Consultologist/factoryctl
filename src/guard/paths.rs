//! A tool's path, located: which repository it is in and where, the build user's
//! Claude Code configuration, or somewhere else. See docs/06-safety.md, "Paths (B10)".

use crate::config::{BuildConfig, HomeLookup};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// The most symbolic links followed in one path; past it the rest is read lexically.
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
    /// Anywhere else (resolved).
    Elsewhere(PathBuf),
}

/// A build's repository roots: the checkout, each content repository's checkout and
/// each existing direct child of `worktrees`.
pub fn repo_roots(build: &BuildConfig) -> Vec<PathBuf> {
    let mut roots = vec![build.checkout.clone()];
    roots.extend(build.content_repositories.iter().map(|(_, p)| p.clone()));
    if let Ok(entries) = std::fs::read_dir(&build.worktrees) {
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        children.sort();
        roots.extend(children);
    }
    roots
}

/// The builds whose repository roots contain `cwd`; if not exactly one, all of them.
pub fn builds_for_cwd<'a>(cwd: &Path, builds: &'a [BuildConfig]) -> Vec<&'a BuildConfig> {
    let cwd = resolve(cwd, Path::new("/"));
    let hits: Vec<&BuildConfig> = builds
        .iter()
        .filter(|b| {
            repo_roots(b)
                .iter()
                .any(|r| cwd.starts_with(resolve(r, Path::new("/"))))
        })
        .collect();
    if hits.len() == 1 {
        hits
    } else {
        builds.iter().collect()
    }
}

/// Resolve `path` (joined to `base` when relative): `.` and `..` are applied and
/// symbolic links followed in the part that exists. Whatever cannot be resolved
/// (missing, unreadable, too many links) is kept as written, lexically.
fn resolve(path: &Path, base: &Path) -> PathBuf {
    let mut resolved = PathBuf::from("/");
    let mut pending: VecDeque<OsString> = VecDeque::new();
    let push_all = |p: &Path, pending: &mut VecDeque<OsString>, resolved: &mut PathBuf| {
        let mut front = Vec::new();
        for c in p.components() {
            match c {
                Component::RootDir | Component::Prefix(_) => {
                    *resolved = PathBuf::from("/");
                    front.clear();
                }
                Component::CurDir => {}
                Component::ParentDir => front.push(OsString::from("..")),
                Component::Normal(n) => front.push(n.to_owned()),
            }
        }
        for c in front.into_iter().rev() {
            pending.push_front(c);
        }
    };
    push_all(&base.join(path), &mut pending, &mut resolved);
    let mut links = 0;
    while let Some(c) = pending.pop_front() {
        if c == ".." {
            resolved.pop();
            continue;
        }
        let candidate = resolved.join(&c);
        let is_link = std::fs::symlink_metadata(&candidate)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if is_link && links < MAX_LINKS {
            if let Ok(target) = std::fs::read_link(&candidate) {
                links += 1;
                push_all(&target, &mut pending, &mut resolved);
                continue;
            }
        }
        resolved = candidate;
    }
    resolved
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

fn locate_resolved(abs: &Path, builds: &[&BuildConfig], homes: &dyn HomeLookup) -> Location {
    let root = Path::new("/");
    for b in builds {
        if let Some(home) = homes.home(&b.build_user) {
            let home = resolve(&home, root);
            if abs.starts_with(home.join(".claude")) || abs == home.join(".claude.json") {
                return Location::ClaudeConfig;
            }
        }
    }
    let mut best: Option<(usize, Location)> = None;
    for b in builds {
        for r in repo_roots(b) {
            let r = resolve(&r, root);
            if let Some(rel) = relative(&r, abs) {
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
    }
    match best {
        Some((_, loc)) => loc,
        None => Location::Elsewhere(abs.to_path_buf()),
    }
}

/// Where the path a tool names is, as the guard matches it.
pub fn locate(path: &str, cwd: &Path, builds: &[BuildConfig], homes: &dyn HomeLookup) -> Location {
    let all: Vec<&BuildConfig> = builds.iter().collect();
    let tilde = path == "~" || path.starts_with("~/");
    if !tilde {
        return locate_resolved(&resolve(Path::new(path), cwd), &all, homes);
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
        let abs = resolve(&home.join(rest), cwd);
        match locate_resolved(&abs, &all, homes) {
            Location::Elsewhere(p) => {
                first_elsewhere.get_or_insert(p);
            }
            found => return found,
        }
    }
    Location::Elsewhere(first_elsewhere.unwrap_or_else(|| resolve(Path::new(path), cwd)))
}

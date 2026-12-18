use factoryctl::config::{ApprovedPlan, BuildConfig, ConfigError, HomeLookup, Plans, load_build};
use factoryctl::guard::shell::ShellRules;
use factoryctl::protected::{Pattern, Protected};
use std::path::PathBuf;

struct Homes;
impl HomeLookup for Homes {
    fn home(&self, user: &str) -> Option<PathBuf> {
        match user {
            "builder" => Some("/home/builder".into()),
            "driver" => Some("/home/driver".into()),
            _ => None,
        }
    }
}

fn m39() -> Result<BuildConfig, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("m39.toml"),
        include_str!("fixtures/m39.toml"),
    )
    .unwrap();
    load_build(dir.path(), "m39")
}

const RUNBOOK: &str = "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md";

/// Task 3's table: a repository path and the pattern it falls under.
const REPO_PATHS: &[(&str, Option<&str>)] = &[
    (".github/workflows/ci.yml", Some(".github/")),
    (".github", Some(".github/")),
    ("src/.github/x", None),
    (".claude/settings.json", Some("**/.claude/")),
    ("a/b/.claude/x", Some("**/.claude/")),
    ("CLAUDE.md", Some("**/CLAUDE.md")),
    ("docs/CLAUDE.md", Some("**/CLAUDE.md")),
    ("docs/CLAUDE.md.bak", None),
    ("docs/MY-CLAUDE.md", None),
    ("claude.md", None),
    ("CLAUDE.local.md", Some("**/CLAUDE.local.md")),
    ("x/AGENTS.md", Some("**/AGENTS.md")),
    (".mcp.json", Some("**/.mcp.json")),
    ("tools/.mcp.json", Some("**/.mcp.json")),
    (RUNBOOK, Some(RUNBOOK)),
    ("docs/customizable-workflow/other.md", None),
    ("scripts/m39-build/run-areas.sh", None),
    // Boundaries: a directory pattern is a whole component; a file pattern is
    // not a directory.
    (".github-foo/x", None),
    (".githubx", None),
    (".claude/", Some("**/.claude/")),
    ("CLAUDE.md/x", None),
];

#[test]
fn matches() {
    let p = Protected::for_build(&m39().unwrap()).expect("fixture patterns parse");
    let cases = REPO_PATHS;
    for (path, want) in cases {
        let got = p.matches(path).map(|x| x.text.as_str());
        assert_eq!(got, *want, "{path}");
    }
}

#[test]
fn extra_patterns_are_added() {
    let mut cfg = m39().unwrap();
    cfg.protected_extra = vec!["scripts/".into(), "**/secrets.env".into()];
    let p = Protected::for_build(&cfg).expect("patterns parse");
    assert!(p.matches("scripts/m39-build/run-areas.sh").is_some());
    assert!(p.matches("a/secrets.env").is_some());
}

/// A plan the owner approved is protected by being named in `[areas.plans]`, whatever
/// `stop_on_plan_change` says: the guard, the gate and the tamper check read this list.
#[test]
fn approved_plans_are_protected() {
    let mut cfg = m39().unwrap();
    let path = "docs/plans/area-07.md";
    let matched = |cfg: &BuildConfig, at: &str| {
        let p = Protected::for_build(cfg).expect("patterns parse");
        p.matches(at).map(|x| x.text.clone())
    };
    assert_eq!(matched(&cfg, path), None);
    for stop_on_change in [false, true] {
        let plan = ApprovedPlan {
            path: path.into(),
            sha256: "a".repeat(64),
            commit: None,
        };
        cfg.areas.plans = Plans::ByOwner {
            stop_on_change,
            approved: [("07".to_string(), plan)].into(),
        };
        assert_eq!(matched(&cfg, path).as_deref(), Some(path));
        assert_eq!(matched(&cfg, "docs/plans/area-08.md"), None);
        assert_eq!(matched(&cfg, "x/docs/plans/area-07.md"), None);
    }
    cfg.areas.plans = Plans::ByOwner {
        stop_on_change: false,
        approved: [(
            "07".to_string(),
            ApprovedPlan {
                path: "docs/*.md".into(),
                sha256: "a".repeat(64),
                commit: None,
            },
        )]
        .into(),
    };
    let err = Protected::for_build(&cfg).unwrap_err();
    assert!(err.contains("07") && err.contains("docs/*.md"), "{err}");
}

#[test]
fn parse_fields() {
    let d = Pattern::parse(".github/").unwrap();
    assert!(d.dir && !d.anywhere);
    assert_eq!(d.body, ".github");
    let a = Pattern::parse("**/CLAUDE.md").unwrap();
    assert!(!a.dir && a.anywhere);
    assert_eq!(a.body, "CLAUDE.md");
    assert_eq!(a.text, "**/CLAUDE.md");
}

#[test]
fn parse_refuses() {
    for bad in [
        "", "/abs", "a/../b", "src/*.rs", "..", "**/", "**", "**/**/x", "a//b",
    ] {
        assert!(Pattern::parse(bad).is_err(), "{bad:?} should be refused");
    }
}

#[test]
fn for_build_refuses_an_unparseable_pattern() {
    let mut cfg = m39().unwrap();
    cfg.protected_extra = vec!["src/*.rs".into()];
    let err = Protected::for_build(&cfg).unwrap_err();
    assert!(err.contains("src/*.rs"), "{err}");
}

#[test]
fn matches_normalises_or_refuses() {
    let p = Protected::for_build(&m39().unwrap()).expect("fixture patterns parse");
    let cannot = "<a path that cannot be checked>";
    let cases: &[(&str, Option<&str>)] = &[
        ("./CLAUDE.md", Some("**/CLAUDE.md")),
        ("a//CLAUDE.md", Some("**/CLAUDE.md")),
        ("docs/./CLAUDE.md", Some("**/CLAUDE.md")),
        (".github//workflows/ci.yml", Some(".github/")),
        (".claude/", Some("**/.claude/")),
        ("./src/main.rs", None),
        ("", Some(cannot)),
        ("/etc/passwd", Some(cannot)),
        ("a/../CLAUDE.md", Some(cannot)),
        ("../x", Some(cannot)),
    ];
    for (path, want) in cases {
        let got = p.matches(path).map(|x| x.text.as_str());
        assert_eq!(got, *want, "{path:?}");
    }
}

/// Paths the shell rules refuse though the repository matcher does not: a
/// root-anchored pattern's body after a `/`. Shell text has no working
/// directory, so from the checkout's parent the same shape
/// (`Consultologist-Blazor/.github/ci.yml`) names a real protected path; the M39
/// guard refused it too. A file pattern's body followed by `/` (`CLAUDE.md/x`)
/// is refused as well: the shell text cannot tell a file from a directory.
const SHELL_OVER_REFUSALS: &[&str] = &["src/.github/x", "CLAUDE.md/x"];

/// `body` occurs in `path` as whole components: after start or `/`, before end
/// or `/` (`docs/CLAUDE.md.bak` does not name `CLAUDE.md`).
fn names_body(path: &str, body: &str) -> bool {
    path.match_indices(body).any(|(i, _)| {
        let before = i == 0 || path[..i].ends_with('/');
        let rest = &path[i + body.len()..];
        before && (rest.is_empty() || rest.starts_with('/'))
    })
}

#[test]
fn shell_and_repo_matchers_agree() {
    let cfg = m39().unwrap();
    let p = Protected::for_build(&cfg).expect("fixture patterns parse");
    let rules = ShellRules::for_builds(&[&cfg], &Homes).expect("the fixture's rules build");
    let mut over = Vec::new();
    for (path, _) in REPO_PATHS {
        let cmd = format!("rm {path}");
        let refused = rules.check(&cmd).is_err();
        if p.matches(path).is_some() {
            assert!(refused, "{cmd}: protected, so the shell must refuse");
        } else if !p.patterns.iter().any(|x| names_body(path, &x.body)) {
            assert!(!refused, "{cmd}: names no pattern, so the shell must allow");
        } else {
            assert!(refused, "{cmd}: a known over-refusal, still refused");
            over.push(*path);
        }
    }
    assert_eq!(over, SHELL_OVER_REFUSALS, "the over-refusals are listed");
}

/// A pattern covers another when it alone matches everything the other does.
#[test]
fn covers() {
    for (one, other, want) in [
        (".github/", ".github/", true),
        (".github/", ".github/workflows/", true),
        (".github/", ".github/workflows/ci.yml", true),
        (".github/", ".github", true),
        (".github/", "**/.github/", false),
        (".github/", ".githubx/", false),
        (".github/workflows/", ".github/", false),
        ("**/CLAUDE.md", "CLAUDE.md", true),
        ("**/CLAUDE.md", "docs/CLAUDE.md", true),
        ("**/CLAUDE.md", "**/docs/CLAUDE.md", true),
        // As a folder it holds files the file pattern does not match.
        ("**/CLAUDE.md", "CLAUDE.md/", false),
        ("CLAUDE.md", "**/CLAUDE.md", false),
        ("**/.claude/", "a/.claude/x", true),
        ("**/.claude/", "**/.claude/x/", true),
        ("docs/a.md", "docs/a.md", true),
        ("docs/a.md", "docs/", false),
    ] {
        let p = |t| Pattern::parse(t).unwrap();
        assert_eq!(p(one).covers(&p(other)), want, "{one} covers {other}");
    }
}

/// A path under a folder the pattern's words name, whether or not the pattern ends in `/`.
#[test]
fn names_folder_above() {
    for (pattern, path, want) in [
        ("spec", "spec/a.md", true),
        ("spec", "spec/deep/a.md", true),
        ("spec/", "spec/a.md", true),
        ("spec", "spec", false),
        ("spec", "spec.md", false),
        ("spec", "specs/a.md", false),
        ("spec", "docs/spec/a.md", false),
        ("docs/spec", "docs/spec/a.md", true),
        ("**/spec", "spec/a.md", true),
        ("**/spec", "docs/spec/a.md", true),
        // A file of the folder's own name does not hide the folder.
        ("**/spec", "spec/spec", true),
        ("**/spec", "docs/spec", false),
        ("**/spec", "docs/myspec/a.md", false),
        ("**/docs/spec", "a/docs/spec/b", true),
    ] {
        let p = Pattern::parse(pattern).unwrap();
        assert_eq!(p.names_folder_above(path), want, "{pattern} and {path}");
    }
}

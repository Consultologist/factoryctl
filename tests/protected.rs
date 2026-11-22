use factoryctl::config::{BuildConfig, ConfigError, HomeLookup, load_build};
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
    load_build(dir.path(), "m39", &Homes)
}

const RUNBOOK: &str = "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md";

#[test]
fn matches() {
    let p = Protected::for_build(&m39().unwrap()).expect("fixture patterns parse");
    let cases: &[(&str, Option<&str>)] = &[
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
    ];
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

mod common;

use factoryctl::config::{
    ApprovedPlan, Author, ConfigError, FolderLinks, HomeLookup, Notify, Plans, Submodules,
    check_plan, check_skill, load_all, load_build,
};
use std::fs;
use std::path::{Path, PathBuf};

const FIXTURE: &str = include_str!("fixtures/m39.toml");

fn write(dir: &Path, name: &str, text: &str) {
    fs::write(dir.join(format!("{name}.toml")), text).unwrap();
}

fn load_text(text: &str) -> Result<factoryctl::config::BuildConfig, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39", text);
    load_build(dir.path(), "m39")
}

#[test]
fn loads_m39() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(c.integration_branch, "m39-build");
    assert_eq!(c.areas.branch, "m39-area-{area}");
    assert_eq!(c.labels.built, "m39-built");
    assert_eq!(c.labels.needs_decision, "needs-decision");
    assert_eq!(
        c.checkout,
        PathBuf::from("/home/builder/Projects/Consultologist-Blazor")
    );
    assert_eq!(
        c.state,
        PathBuf::from("/home/driver/.local/state/factoryctl")
    );
    assert_eq!(c.areas.ids.len(), 14);
    assert_eq!(c.gate.required_checks, ["test"]);
    assert!(matches!(
        c.notify,
        Notify::Ntfy {
            silent_hours: 6,
            ..
        }
    ));
    assert_eq!(c.tamper.folder_links, FolderLinks::Refuse);
    assert_eq!(c.tamper.submodules, Submodules::Refuse);
    assert_eq!(c.content_repositories.len(), 3);
    assert_eq!(
        c.content_repositories[0].0,
        "Consultologist/consultologist-agents"
    );
}

/// 0.3.0 reads config format 3: the fixture is a format 3 config and loads.
#[test]
fn format_3_loads() {
    assert!(
        FIXTURE.contains("\nformat = 3\n"),
        "the fixture is not format 3"
    );
    assert_eq!(factoryctl::commands::version::CONFIG_FORMAT, 3);
    let c = load_text(FIXTURE).unwrap();
    assert!(c.stop_on_base_change);
    assert_eq!(c.areas.issues_by, Author::Session);
    assert_eq!(c.areas.plans, Plans::BySession);
    assert!(c.skills_refused.is_empty());
    assert!(!c.sessions.stop_on_skill_choice);
    // Each of the other values is read too, and not mixed with its neighbour.
    let c = load_text(
        &edit("stop_on_base_change = true", "stop_on_base_change = false")
            .replace("issues_by = \"session\"", "issues_by = \"owner\"")
            .replace(
                "skills_refused = []",
                "skills_refused = [\"superpowers:brainstorming\", \"brainstorming\"]",
            )
            .replace(
                "stop_on_skill_choice = false",
                "stop_on_skill_choice = true",
            ),
    )
    .unwrap();
    assert!(!c.stop_on_base_change);
    assert_eq!(c.areas.issues_by, Author::Owner);
    assert_eq!(c.areas.plans, Plans::BySession);
    assert_eq!(
        c.skills_refused,
        ["superpowers:brainstorming", "brainstorming"]
    );
    assert!(c.sessions.stop_on_skill_choice);
}

/// The fixture as a 0.2.x config: `format = 2`, the keys where they were, none of the new ones.
fn format_2_text() -> String {
    let mut s = FIXTURE.replace("format = 3", "format = 2").replace(
        "[home]\n",
        "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = { \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }\n",
    );
    for line in [
        "deploy_key = \"blazor\"\n",
        "stop_on_base_change = true\n",
        "issues_by = \"session\"\n",
        "plans_by = \"session\"\n",
        "skills_refused = []\n",
        "stop_on_skill_choice = false\n",
    ] {
        assert!(s.contains(line), "{line}");
        s = s.replace(line, "");
    }
    for x in ["package-format", "agents", "provenance"] {
        let path = format!("\"/home/builder/Projects/consultologist-{x}\"");
        let table = format!("{{ checkout = {path}, deploy_key = \"{x}\" }}");
        assert!(s.contains(&table), "{table}");
        s = s.replace(&table, &path);
    }
    s
}

/// What the conversion message must name: every key that moves, goes or is new, the allowed
/// values, and where the docs show a config before and after.
const CONVERSION: &[&str] = &[
    "[home] credentials",
    "[home] deploy_keys",
    "[content_repositories]",
    "[build] deploy_key",
    "[build] stop_on_base_change",
    "[areas] issues_by",
    "[areas] plans_by",
    "[areas] stop_on_plan_change",
    "[guard] skills_refused",
    "[sessions] stop_on_skill_choice",
    "[sessions] claude_version",
    "[areas.plans]",
    "true or false",
    "\"owner\" or \"session\"",
    "may be empty",
    "format = 3",
    "docs/05-configuration.md",
];

/// A 0.2.x config (`format = 2`) is refused with one message naming every change, before any
/// other check that reads a key: whatever else is wrong with the file, the message is the same.
#[test]
fn format_2_refused_with_every_change() {
    let old = format_2_text();
    let e = problem(&old);
    assert!(e.contains("format = 2"), "{e}");
    for want in CONVERSION {
        assert!(e.contains(want), "{want:?} missing from {e}");
    }
    assert!(!e.contains("limit_wait_hours"), "{e}");
    assert!(!e.contains("missing field"), "{e}");
    // The folder of each `load_text` differs: compare from the file's name on.
    let said = |text: &str| {
        let e = problem(text);
        e[e.find("m39.toml").unwrap()..].to_string()
    };
    let want = said(&old);
    for (row, text) in [
        (
            "an unknown key",
            old.replace("[build]\n", "[build]\ncolour = \"x\"\n"),
        ),
        ("a missing key", old.replace("base_branch = \"main\"\n", "")),
        (
            "the old build_user",
            old.replace("[build]\n", "[build]\nbuild_user = \"x\"\n"),
        ),
        (
            "only the number is old",
            FIXTURE.replace("format = 3", "format = 2"),
        ),
        ("nothing but the number", "format = 2\n".to_string()),
    ] {
        assert_eq!(said(&text), want, "{row}");
    }
}

/// A 0.1.0 config (`format = 1`, with or without 0.2.0's required keys) gets the same message,
/// and the two keys 0.2.0 added.
#[test]
fn format_1_refused_with_every_change() {
    let old = format_2_text().replace("format = 2", "format = 1");
    let older = old
        .replace("session_account = \"session-bot\"\n", "")
        .replace("limit_wait_hours = 192\n", "");
    assert!(!older.contains("session_account") && !older.contains("limit_wait_hours"));
    for text in [older, old] {
        let e = problem(&text);
        for want in CONVERSION.iter().chain(&[
            "format = 1",
            "[sessions] limit_wait_hours",
            "1 to 720",
            "[gate] session_account",
        ]) {
            assert!(e.contains(want), "{want:?} missing from {e}");
        }
        assert!(!e.contains("missing field"), "{e}");
    }
}

/// Text that is not TOML keeps the parser's own error.
#[test]
fn text_that_is_not_toml_is_a_parse_error() {
    for text in ["not = [toml", "format = 2\nnot = [toml"] {
        let e = load_text(text).unwrap_err();
        assert!(matches!(e, ConfigError::Parse { .. }), "{text:?}: {e}");
    }
}

fn edit(from: &str, to: &str) -> String {
    assert!(FIXTURE.contains(from), "fixture lacks {from:?}");
    FIXTURE.replacen(from, to, 1)
}

#[test]
fn invalid_configs() {
    let cases: Vec<(String, &str)> = vec![
        (
            edit("[build]\n", "[build]\ncolour = \"x\"\n"),
            "an unknown key",
        ),
        (
            edit(
                "repository = \"Consultologist/Consultologist-Blazor\"\n",
                "",
            ),
            "a missing key",
        ),
        (
            edit(
                "repository = \"Consultologist/Consultologist-Blazor\"",
                "repository = \"noslash\"",
            ),
            "repository",
        ),
        (
            edit(
                "repository = \"Consultologist/Consultologist-Blazor\"",
                "repository = \"a/b/c\"",
            ),
            "repository",
        ),
        (
            edit(
                "repository = \"Consultologist/Consultologist-Blazor\"",
                "repository = \"/name\"",
            ),
            "repository",
        ),
        (
            edit(
                "repository = \"Consultologist/Consultologist-Blazor\"",
                "repository = \"owner/\"",
            ),
            "repository",
        ),
        (
            edit(
                "repository = \"Consultologist/Consultologist-Blazor\"",
                "repository = \"own er/x\"",
            ),
            "repository",
        ),
        (
            edit("required_checks = [\"test\"]", "required_checks = []"),
            "required_checks",
        ),
        (
            edit("check_minutes = 120", "check_minutes = 0"),
            "check_minutes",
        ),
        // 0.2.0, Task 11: the cap on waiting, required, 1 to 720, no default.
        (edit("limit_wait_hours = 192\n", ""), "limit_wait_hours"),
        (
            edit("limit_wait_hours = 192", "limit_wait_hours = 0"),
            "limit_wait_hours",
        ),
        (
            edit("limit_wait_hours = 192", "limit_wait_hours = 721"),
            "limit_wait_hours",
        ),
        (
            edit("limit_wait_hours = 192", "limit_wait_hours = \"192\""),
            "limit_wait_hours",
        ),
        (
            edit("limit_wait_hours = 192", "limit_wait_hours = 1.5"),
            "limit_wait_hours",
        ),
        // 0.2.0, Task 14: the sessions' account, required, a login, never the owner's.
        (
            edit("session_account = \"session-bot\"\n", ""),
            "session_account",
        ),
        (
            edit(
                "session_account = \"session-bot\"",
                "session_account = \"\"",
            ),
            "session_account",
        ),
        (
            edit(
                "session_account = \"session-bot\"",
                "session_account = \"bad name\"",
            ),
            "session_account",
        ),
        (
            edit(
                "session_account = \"session-bot\"",
                "session_account = \"-bot\"",
            ),
            "session_account",
        ),
        (
            edit(
                "session_account = \"session-bot\"",
                "session_account = \"OWNER\"",
            ),
            "the owner's account",
        ),
        // One issue per area (decision 17): no prefix may begin another area's.
        (
            edit(
                "issue_title_prefix = \"M39 build, area {area}:\"",
                "issue_title_prefix = \"M39 build, area {area}\"",
            ),
            "must not end with {area}",
        ),
        (
            edit(
                "issue_title_prefix = \"M39 build, area {area}:\"",
                "issue_title_prefix = \"Area {area}-x\"",
            ),
            "the character after {area}",
        ),
        (
            edit(
                "issue_title_prefix = \"M39 build, area {area}:\"",
                "issue_title_prefix = \"Area {area}a:\"",
            ),
            "the character after {area}",
        ),
        (
            edit(
                "base_branch = \"main\"\n",
                "base_branch = \"main\"\nintegration_branch = \"main\"\n",
            ),
            "integration branch",
        ),
        (
            edit(
                "driver = { user = \"driver\"",
                "driver = { user = \"builder\"",
            ),
            "different accounts",
        ),
        (
            edit("build = { user = \"builder\"", "build = { user = \"root\""),
            "root",
        ),
        (
            edit("ids = [\"00\", \"01\"", "ids = [\"00\", \"00\""),
            "unique",
        ),
        (
            edit("ids = [\"00\", \"01\"", "ids = [\"00\", \"a/b\""),
            "areas.ids",
        ),
        (
            edit("ids = [\"00\", \"01\"", "ids = [\"00\", \"..\""),
            "areas.ids",
        ),
        (
            edit("ids = [\"00\", \"01\"", "ids = [\"00\", \"\""),
            "areas.ids",
        ),
        (
            edit("ids = [\"00\", \"01\"", "ids = [\"00\", \"a b\""),
            "areas.ids",
        ),
        (
            edit("ids = [\"00\", \"01\"", "ids = [\"00\", \".hidden\""),
            "areas.ids",
        ),
        (edit("[areas]\n", "[areas]\nbranch = \"x\"\n"), "{area}"),
        // The worktree is one folder down (0.4.0, #121).
        (
            edit("[areas]\n", "[areas]\nbranch = \"build/area-{area}\"\n"),
            "must not hold /",
        ),
        (
            edit("[areas]\n", "[areas]\nbranch = \"{build}/{area}\"\n"),
            "must not hold /",
        ),
        (
            edit(
                "issue_title_prefix = \"M39 build, area {area}:\"",
                "issue_title_prefix = \"M39:\"",
            ),
            "{area}",
        ),
        (edit("ntfy_topic = \"test-topic\"\n", ""), "ntfy_topic"),
        (
            edit("method = \"ntfy\"", "method = \"none\"")
                .replace("ntfy_server = \"https://ntfy.sh\"\n", ""),
            "ntfy_topic",
        ),
        (
            edit("claude_args = []", "claude_args = [\"--settings\", \"x\"]"),
            "claude_args",
        ),
        (
            edit(
                "claude_args = []",
                "claude_args = [\"--setting-sources=project\"]",
            ),
            "claude_args",
        ),
        (
            edit("claude_args = []", "claude_args = [\"-p\"]"),
            "claude_args",
        ),
        (
            edit("claude_args = []", "claude_args = [\"--bare\"]"),
            "claude_args",
        ),
        (edit("extra = []", "extra = [\"src/*.rs\"]"), "extra"),
        (
            edit(
                "runbook = \"docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md\"",
                "runbook = \"../x.md\"",
            ),
            "runbook",
        ),
        (
            edit(
                "worktrees = \"/home/builder/Projects/worktrees\"",
                "worktrees = \"/home/builder/Projects/Consultologist-Blazor/wt\"",
            ),
            "nested",
        ),
        (edit("format = 3\n", ""), "a missing key, format"),
        (
            edit("format = 3", "format = 4"),
            "format must be 3 (this factoryctl reads format 3)",
        ),
        (
            edit("format = 3", "format = 0"),
            "format must be 3 (this factoryctl reads format 3)",
        ),
        (
            edit(
                "[tamper]\nfolder_links = \"refuse\"\nsubmodules = \"refuse\"\n",
                "",
            ),
            "a missing key, tamper",
        ),
        (
            edit("folder_links = \"refuse\"", "folder_links = \"sometimes\""),
            "folder_links",
        ),
        (
            edit("submodules = \"refuse\"", "submodules = \"compare\""),
            "submodules",
        ),
        (edit("silent_hours = 6\n", ""), "silent_hours"),
        (edit("silent_hours = 6", "silent_hours = 0"), "silent_hours"),
        (
            edit("method = \"ntfy\"", "method = \"none\"")
                .replace("ntfy_topic = \"test-topic\"\n", "")
                .replace("ntfy_server = \"https://ntfy.sh\"\n", ""),
            "silent_hours",
        ),
        (
            FIXTURE
                .lines()
                .map(|l| {
                    if l.starts_with("ids = ") {
                        "ids = []"
                    } else {
                        l
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            "areas.ids",
        ),
        (
            edit(
                "checkout = \"/home/builder/Projects/Consultologist-Blazor\"",
                "checkout = \"/home/builder/Projects/worktrees/co\"",
            ),
            "worktrees",
        ),
        (
            edit(
                "worktrees = \"/home/builder/Projects/worktrees\"",
                "worktrees = \"/home/builder/Projects/Consultologist-Blazor\"",
            ),
            "worktrees",
        ),
        (
            edit(
                "checkout = \"/home/builder/Projects/Consultologist-Blazor\"",
                "checkout = \"relative/path\"",
            ),
            "absolute",
        ),
    ];
    for (text, expect) in cases {
        match load_text(&text) {
            Err(ConfigError::Invalid { problem, .. }) => {
                assert!(problem.contains(expect), "{problem:?} lacks {expect:?}")
            }
            Err(ConfigError::Parse { message, .. }) => {
                assert!(message.contains(expect), "{message:?} lacks {expect:?}")
            }
            other => panic!("expected an error containing {expect:?}, got {other:?}"),
        }
    }
}

/// `limit_wait_hours` from 1 to 720 loads.
#[test]
fn limit_wait_hours_bounds_load() {
    for h in [1, 192, 720] {
        let c = load_text(&edit(
            "limit_wait_hours = 192",
            &format!("limit_wait_hours = {h}"),
        ))
        .unwrap();
        assert_eq!(c.sessions.limit_wait_hours, h);
    }
}

#[test]
fn claude_args_model_is_valid() {
    let text = edit("claude_args = []", "claude_args = [\"--model\", \"haiku\"]");
    let c = load_text(&text).unwrap();
    assert_eq!(c.sessions.claude_args, ["--model", "haiku"]);
}

#[test]
fn ntfy_server_required_with_ntfy() {
    let text = edit("ntfy_server = \"https://ntfy.sh\"\n", "");
    match load_text(&text) {
        Err(ConfigError::Invalid { problem, .. }) => assert!(problem.contains("ntfy_server")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn load_all_fails_on_one_bad_file() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39", FIXTURE);
    write(
        dir.path(),
        "m40",
        &edit("required_checks = [\"test\"]", "required_checks = []"),
    );
    let err = load_all(dir.path()).unwrap_err();
    assert!(err.to_string().contains("m40.toml"), "{err}");
}

#[test]
fn load_all_loads_sorted() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39", FIXTURE);
    let all = load_all(dir.path()).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name, "m39");
}

#[test]
fn load_all_empty_dir_is_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        load_all(dir.path()),
        Err(ConfigError::NoBuilds { .. })
    ));
}

/// The owner's unread rulings come on claude's stdin as text (0.2.0, Task 16, B11): a config
/// cannot change how claude reads it.
#[test]
fn input_format_refused() {
    for args in [
        r#"["--input-format", "stream-json"]"#,
        r#"["--input-format=text"]"#,
    ] {
        let text = edit("claude_args = []", &format!("claude_args = {args}"));
        match load_text(&text) {
            Err(ConfigError::Invalid { problem, .. }) => {
                assert!(problem.contains("--input-format"), "{args}: {problem}")
            }
            other => panic!("{args} should be refused, got {other:?}"),
        }
    }
}

#[test]
fn every_forbidden_claude_arg_is_refused_in_both_spellings() {
    // Hard-coded on purpose: a typo or deletion in the rule must fail here.
    let valued = [
        "--settings",
        "--setting-sources",
        "--permission-mode",
        "--allowedTools",
        "--allowed-tools",
        "--disallowedTools",
        "--disallowed-tools",
        "--mcp-config",
        "--add-dir",
        "--output-format",
        "--input-format",
    ];
    let bare = [
        "--dangerously-skip-permissions",
        "--strict-mcp-config",
        "-p",
        "--print",
        "--bare",
    ];
    let mut forms: Vec<String> = Vec::new();
    for f in valued {
        forms.push(format!("[\"{f}\", \"value\"]"));
        forms.push(format!("[\"{f}=value\"]"));
    }
    for f in bare {
        forms.push(format!("[\"{f}\"]"));
    }
    assert_eq!(forms.len(), 27);
    for args in forms {
        let text = edit("claude_args = []", &format!("claude_args = {args}"));
        match load_text(&text) {
            Err(ConfigError::Invalid { problem, .. }) => {
                assert!(problem.contains("claude_args"), "{args}: {problem}")
            }
            other => panic!("{args} should be refused, got {other:?}"),
        }
    }
}

#[test]
fn load_all_fails_on_a_file_name_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39", FIXTURE);
    let name = OsStr::from_bytes(b"m4\xff.toml");
    fs::write(dir.path().join(name), FIXTURE).unwrap();
    assert!(matches!(
        load_all(dir.path()),
        Err(ConfigError::Invalid { .. })
    ));
}

#[test]
fn load_build_refuses_bad_names() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["", "a/b", "..", ".hidden", "a b"] {
        match load_build(dir.path(), name) {
            Err(e @ ConfigError::BadName { .. }) => {
                assert!(e.to_string().contains("build name"), "{name:?}: {e}");
                assert!(
                    e.to_string()
                        .ends_with("Use letters, digits and ._-, not starting with . _ or -."),
                    "{name:?}: {e}"
                )
            }
            other => panic!("{name:?} should be refused, got {other:?}"),
        }
    }
}

#[test]
fn load_all_names_a_file_with_a_bad_stem() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39", FIXTURE);
    write(dir.path(), ".hidden", FIXTURE);
    let err = load_all(dir.path()).unwrap_err();
    assert!(err.to_string().contains(".hidden.toml"), "{err}");
}

fn with_home(home_table: &str) -> String {
    edit(
        "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {}\n",
        home_table,
    )
}

fn problem(text: &str) -> String {
    load_text(text).expect_err("must be refused").to_string()
}

#[test]
fn home_table_required() {
    let e = problem(&with_home(""));
    assert!(e.contains("a missing key, home"), "{e}");
}

#[test]
fn binds_resolved_against_build_user_home() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(c.home.binds, [PathBuf::from("/home/builder/Projects")]);
    assert!(c.home.read_only_binds.is_empty());
    let c = load_text(&with_home(
        "[home]\nbinds = [\"/home/builder/Projects/./\"]\nread_only_binds = {}\n",
    ))
    .unwrap();
    assert_eq!(c.home.binds, [PathBuf::from("/home/builder/Projects")]);
}

#[test]
fn binds_must_be_under_home() {
    for (row, bind) in [
        ("outside", "/srv/x"),
        ("home itself", "/home/builder/"),
        ("dotdot", "/home/builder/../x"),
        ("other user's home", "/home/driver/Projects"),
    ] {
        let e = problem(&with_home(&format!(
            "[home]\nbinds = [\"{bind}\"]\nread_only_binds = {{}}\n"
        )));
        assert!(e.contains("home.binds"), "{row}: {e}");
    }
}

#[test]
fn binds_not_nested() {
    for list in [
        "[\"/home/builder/a\", \"/home/builder/a\"]",
        "[\"/home/builder/a\", \"/home/builder/a/\"]",
    ] {
        let e = problem(&with_home(&format!(
            "[home]\nbinds = {list}\nread_only_binds = {{}}\n"
        )));
        assert!(
            e.contains("home.binds") && e.contains("nested"),
            "{list}: {e}"
        );
    }
}

/// systemd makes the folders on the way to a bind's mount point in the session's home root's
/// (`root:root 0755`), so the session could write nothing there: every bind and read-only bind
/// target is a folder directly in the home.
#[test]
fn binds_directly_in_the_home() {
    for list in [
        "[\"/home/builder/a/b\"]",
        "[\"/home/builder/a\", \"/home/builder/a/b\"]",
        "[\"/home/builder/a/b\", \"/home/builder/a\"]",
        "[\"/home/builder/Projects/x\"]",
    ] {
        let e = problem(&with_home(&format!(
            "[home]\nbinds = {list}\nread_only_binds = {{}}\n"
        )));
        assert!(
            e.contains("home.binds") && e.contains("directly in the build user's home"),
            "{list}: {e}"
        );
    }
    for target in [
        "/home/builder/tools/x",
        "/home/builder/a/b/c",
        "/home/builder/Projects/x",
    ] {
        let e = ro(
            "[\"/home/builder/Projects\"]",
            &format!("\"{target}\" = \"/var/cache/x\"\n"),
        );
        assert!(
            e.contains("home.read_only_binds") && e.contains("directly in the build user's home"),
            "{target}: {e}"
        );
    }
}

#[test]
fn checkout_worktrees_content_inside_a_bind() {
    for (row, text, name) in [
        (
            "checkout",
            edit(
                "checkout = \"/home/builder/Projects/",
                "checkout = \"/home/builder/Elsewhere/",
            ),
            "build.checkout",
        ),
        (
            "worktrees",
            edit(
                "worktrees = \"/home/builder/Projects/",
                "worktrees = \"/home/builder/Elsewhere/",
            ),
            "build.worktrees",
        ),
        (
            "content",
            edit(
                "checkout = \"/home/builder/Projects/consultologist-agents\"",
                "checkout = \"/home/builder/Elsewhere/consultologist-agents\"",
            ),
            "consultologist-agents",
        ),
    ] {
        let e = problem(&text);
        assert!(e.contains(name) && e.contains("home.binds"), "{row}: {e}");
    }
}

#[test]
fn read_only_binds_source_absolute_target_under_home() {
    let good = load_text(&with_home(
        "[home]\nbinds = [\"/home/builder/Projects\"]\n[home.read_only_binds]\n\"/home/builder/nuget\" = \"/var/cache/factoryctl/m39/nuget\"\n",
    ))
    .unwrap();
    assert_eq!(
        good.home.read_only_binds,
        [(
            PathBuf::from("/home/builder/nuget"),
            PathBuf::from("/var/cache/factoryctl/m39/nuget")
        )]
    );
    for (row, target, source) in [
        ("relative source", "/home/builder/nuget", "cache/nuget"),
        ("tilde source", "/home/builder/nuget", "/home/builder/cache"),
        ("target outside home", "/opt/x", "/var/cache/x"),
        ("target is home", "/home/builder/", "/var/cache/x"),
        ("target dotdot", "/home/builder/../x", "/var/cache/x"),
        ("source dotdot", "/home/builder/nuget", "/var/cache/../x"),
    ] {
        let e = problem(&with_home(&format!(
            "[home]\nbinds = [\"/home/builder/Projects\"]\n[home.read_only_binds]\n\"{target}\" = \"{source}\"\n"
        )));
        assert!(e.contains("home.read_only_binds"), "{row}: {e}");
    }
}

fn ro(binds: &str, entries: &str) -> String {
    problem(&with_home(&format!(
        "[home]\nbinds = {binds}\n[home.read_only_binds]\n{entries}"
    )))
}

#[test]
fn read_only_bind_target_not_in_a_bind() {
    for target in ["/home/builder/Projects", "/home/builder/Projects/"] {
        let e = ro(
            "[\"/home/builder/Projects\"]",
            &format!("\"{target}\" = \"/var/cache/x\"\n"),
        );
        assert!(
            e.contains("home.read_only_binds") && e.contains("overlaps"),
            "{target}: {e}"
        );
    }
}

#[test]
fn bare_tilde_target_refused() {
    let e = ro("[\"/home/builder/Projects\"]", "\"~\" = \"/var/cache/x\"\n");
    assert!(
        e.contains("home.read_only_binds") && e.contains("write the absolute path"),
        "{e}"
    );
}

#[test]
fn read_only_targets_not_duplicated_or_nested() {
    for (row, entries) in [
        (
            "duplicate",
            "\"/home/builder/n\" = \"/var/cache/x\"\n\"/home/builder/n/\" = \"/var/cache/y\"\n",
        ),
        (
            "same folder",
            "\"/home/builder/n\" = \"/var/cache/x\"\n\"/home/builder/./n\" = \"/var/cache/y\"\n",
        ),
    ] {
        let e = ro("[\"/home/builder/Projects\"]", entries);
        assert!(
            e.contains("home.read_only_binds") && e.contains("nested"),
            "{row}: {e}"
        );
    }
}

#[test]
fn read_only_source_not_in_the_home() {
    for (row, source) in [
        ("in the home", "/home/builder/cache"),
        ("in a bind", "/home/builder/Projects/cache"),
        ("the home itself", "/home/builder"),
    ] {
        let e = ro(
            "[\"/home/builder/Projects\"]",
            &format!("\"/home/builder/n\" = \"{source}\"\n"),
        );
        assert!(
            e.contains("home.read_only_binds") && e.contains("inside the build user's home"),
            "{row}: {e}"
        );
    }
}

#[test]
fn binds_not_configuration_paths() {
    for bind in [
        "/home/builder/.config",
        "/home/builder/Projects/.x",
        "/home/builder/.local/share/x",
        "/home/builder/.cache/x",
    ] {
        let e = problem(&with_home(&format!(
            "[home]\nbinds = [\"{bind}\"]\nread_only_binds = {{}}\n"
        )));
        assert!(
            e.contains("home.binds") && e.contains("configuration"),
            "{bind}: {e}"
        );
    }
}

#[test]
fn read_only_targets_not_configuration_paths() {
    for target in [
        "/home/builder/.config/git",
        "/home/builder/.gitconfig",
        "/home/builder/.nuget",
        "/home/builder/.cache",
        "/home/builder/.cache/ms-playwright",
        "/home/builder/.cache/a/.b",
        "/home/builder/tools/.x",
        "/home/builder/.local/share/x",
    ] {
        let e = ro(
            "[\"/home/builder/Projects\"]",
            &format!("\"{target}\" = \"/var/cache/x\"\n"),
        );
        assert!(
            e.contains("home.read_only_binds") && e.contains("configuration"),
            "{target}: {e}"
        );
    }
    for (target, want) in [
        ("/home/builder/ms-playwright", "/home/builder/ms-playwright"),
        ("/home/builder/tools", "/home/builder/tools"),
    ] {
        let c = load_text(&with_home(&format!(
            "[home]\nbinds = [\"/home/builder/Projects\"]\n[home.read_only_binds]\n\"{target}\" = \"/var/cache/x\"\n"
        )))
        .unwrap_or_else(|e| panic!("{target}: {e}"));
        assert_eq!(
            c.home.read_only_binds,
            [(PathBuf::from(want), PathBuf::from("/var/cache/x"))],
            "{target}"
        );
    }
}

#[test]
fn home_unknown_key_refused() {
    let e = problem(&with_home(
        "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {}\ncolour = 1\n",
    ));
    assert!(e.contains("an unknown key"), "{e}");
}

#[test]
fn fixed_paths() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(
        c.template_dir(),
        PathBuf::from("/etc/factoryctl/templates/m39")
    );
    assert_eq!(
        c.credentials_dir(),
        PathBuf::from("/etc/factoryctl/credentials/m39")
    );
    // The one helper both the config and the root step name the template with.
    assert_eq!(
        factoryctl::config::template_dir_in(Path::new("/tmp/t"), "m39"),
        PathBuf::from("/tmp/t/m39")
    );
    assert_eq!(
        factoryctl::config::TEMPLATES_ROOT,
        "/etc/factoryctl/templates"
    );
    assert_eq!(
        factoryctl::config::CREDENTIALS_ROOT,
        "/etc/factoryctl/credentials"
    );
}

// ---- plan 4b task 1: [guard] plugins, area ids git renames ----

const PLUGINS_LINE: &str = "plugins = [\"superpowers@claude-plugins-official\"]\n";

#[test]
fn plugins_required() {
    let e = problem(&edit(PLUGINS_LINE, ""));
    assert!(e.contains("a missing key, plugins"), "{e}");
}

#[test]
fn plugins_empty_allowed() {
    let c = load_text(&edit(PLUGINS_LINE, "plugins = []\n")).unwrap();
    assert!(c.plugins.is_empty());
}

#[test]
fn plugins_loaded() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(c.plugins, ["superpowers@claude-plugins-official"]);
}

#[test]
fn plugin_bad_forms_refused() {
    for bad in [
        "superpowers",
        "@m",
        "@",
        "p@",
        "p@m@x",
        "p m@x",
        "p@m/x",
        "é@m",
        "p@é",
    ] {
        let e = problem(&edit(PLUGINS_LINE, &format!("plugins = [\"{bad}\"]\n")));
        // Named by its place, never by its value (final review I1).
        assert!(e.contains("guard.plugins entry 1"), "{bad}: {e}");
    }
}

#[test]
fn area_id_git_names_refused() {
    for bad in ["x.lock", "a..b", "HEAD"] {
        let e = problem(&edit("ids = [", &format!("ids = [\"{bad}\", ")));
        assert!(
            e.contains("areas.ids entry 1") && e.contains("git renames"),
            "{bad}: {e}"
        );
    }
}

// ---- 0.3.0 plan 1 task 3: config format 3 ----

/// What a session loads is worked out: the tokens, the signing key, the build's deploy key, then
/// each content repository's by repository name. `deploy_keys` has the same order.
#[test]
fn credentials_are_worked_out() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(
        c.home.credentials,
        [
            "claude-token",
            "gh-token",
            "signing-key",
            "ssh-blazor",
            "ssh-agents",
            "ssh-package-format",
            "ssh-provenance"
        ]
    );
    assert_eq!(
        c.home.deploy_keys,
        [
            ("Consultologist/Consultologist-Blazor", "blazor"),
            ("Consultologist/consultologist-agents", "agents"),
            (
                "Consultologist/consultologist-package-format",
                "package-format"
            ),
            ("Consultologist/consultologist-provenance", "provenance"),
        ]
        .map(|(r, a)| (r.to_string(), a.to_string()))
    );
    // The order is the repositories', not the aliases'.
    let c = load_text(&edit(
        "deploy_key = \"agents\"",
        "deploy_key = \"zz-agents\"",
    ))
    .unwrap();
    assert_eq!(c.home.credentials[4], "ssh-zz-agents");
    // With no content repository, the build's key is the only one.
    let start = FIXTURE.find("[content_repositories]\n").unwrap();
    let end = FIXTURE.find("[notify]\n").unwrap();
    let alone = format!(
        "{}[content_repositories]\n\n{}",
        &FIXTURE[..start],
        &FIXTURE[end..]
    );
    let c = load_text(&alone).unwrap();
    assert_eq!(
        c.home.credentials,
        ["claude-token", "gh-token", "signing-key", "ssh-blazor"]
    );
}

/// The build's key comes first even when a content repository sorts before the build's own name.
#[test]
fn credentials_have_the_builds_key_first() {
    let c = load_text(&edit(
        "\"Consultologist/consultologist-agents\" = ",
        "\"A/first\" = ",
    ))
    .unwrap();
    assert_eq!(
        c.home.deploy_keys[0].0,
        "Consultologist/Consultologist-Blazor"
    );
    assert_eq!(c.home.deploy_keys[1].0, "A/first");
    assert_eq!(c.home.credentials[3], "ssh-blazor");
    assert_eq!(c.home.credentials[4], "ssh-agents");
}

/// A content repository's name is `owner/name` in full: a trailing space or `/` is refused, naming the
/// entry, not slipped past the rule against the build's own repository.
#[test]
fn content_repository_names_are_owner_slash_name() {
    for bad in [
        "Consultologist/Consultologist-Blazor ",
        "Consultologist/Consultologist-Blazor/",
        "Consultologist/",
        "noslash",
        "a/b/c",
    ] {
        let e = problem(&edit(
            "\"Consultologist/consultologist-agents\" = ",
            &format!("\"{bad}\" = "),
        ));
        assert!(
            e.contains("content_repositories entry") && e.contains("owner/name"),
            "{bad:?}: {e}"
        );
    }
}

/// The six keys every format 3 config holds, and each repository's deploy key: none has a
/// default, and the refusal names the one that is missing.
#[test]
fn new_keys_required() {
    for (line, key) in [
        ("deploy_key = \"blazor\"\n", "deploy_key"),
        ("stop_on_base_change = true\n", "stop_on_base_change"),
        ("issues_by = \"session\"\n", "issues_by"),
        ("plans_by = \"session\"\n", "plans_by"),
        ("skills_refused = []\n", "skills_refused"),
        ("stop_on_skill_choice = false\n", "stop_on_skill_choice"),
        (", deploy_key = \"agents\"", "deploy_key"),
        (
            "checkout = \"/home/builder/Projects/consultologist-agents\", ",
            "checkout",
        ),
    ] {
        let e = problem(&edit(line, ""));
        assert!(e.contains(&format!("a missing key, {key}")), "{key}: {e}");
    }
}

/// A new key's value of another type, or another word, is refused.
#[test]
fn new_keys_take_only_their_values() {
    for (from, to, want) in [
        (
            "stop_on_base_change = true",
            "stop_on_base_change = \"yes\"",
            "stop_on_base_change",
        ),
        (
            "stop_on_skill_choice = false",
            "stop_on_skill_choice = 0",
            "stop_on_skill_choice",
        ),
        (
            "issues_by = \"session\"",
            "issues_by = \"Owner\"",
            "issues_by",
        ),
        ("plans_by = \"session\"", "plans_by = \"none\"", "plans_by"),
        // 0.2.x's form of a content repository says what is written now.
        (
            "{ checkout = \"/home/builder/Projects/consultologist-agents\", deploy_key = \"agents\" }",
            "\"/home/builder/Projects/consultologist-agents\"",
            "{ checkout = \"/absolute/path\", deploy_key = \"<alias>\" }",
        ),
        (
            "deploy_key = \"agents\" }",
            "deploy_key = \"agents\", branch = \"x\" }",
            "an unknown key",
        ),
    ] {
        let e = problem(&edit(from, to));
        assert!(e.contains(want), "{to}: {e}");
    }
}

const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// The fixture with `plans_by = "owner"`, the lines `more` after it, and `table` after `[areas]`.
fn owner_plans(more: &str, table: &str) -> String {
    let s = edit(
        "plans_by = \"session\"\n",
        &format!("plans_by = \"owner\"\n{more}"),
    );
    assert!(s.contains("\n[labels]\n"));
    s.replacen("\n[labels]\n", &format!("\n{table}\n[labels]\n"), 1)
}

/// `plans_by` decides whether `stop_on_plan_change` and `[areas.plans]` are required or refused.
#[test]
fn plans_by_rules() {
    const STOP: &str = "stop_on_plan_change = true\n";
    let e = problem(&owner_plans("", "[areas.plans]\n"));
    assert!(
        e.contains("areas.stop_on_plan_change") && e.contains("required"),
        "{e}"
    );
    let e = problem(&owner_plans(STOP, ""));
    assert!(e.contains("[areas.plans]") && e.contains("required"), "{e}");
    for (line, stop) in [(STOP, true), ("stop_on_plan_change = false\n", false)] {
        let c = load_text(&owner_plans(line, "[areas.plans]\n")).unwrap();
        assert_eq!(
            c.areas.plans,
            Plans::ByOwner {
                stop_on_change: stop,
                approved: Default::default()
            }
        );
    }
    let plan = format!(
        "[areas.plans]\n\"02\" = {{ path = \"docs/plans/02.md\", sha256 = \"{SHA}\", commit = \"{COMMIT}\" }}\n\
         \"03\" = {{ path = \"docs/plans/03.md\", sha256 = \"{SHA}\" }}\n"
    );
    let Plans::ByOwner { approved, .. } = load_text(&owner_plans(STOP, &plan)).unwrap().areas.plans
    else {
        panic!("not the owner's plans");
    };
    let want = |path: &str, commit: Option<&str>| ApprovedPlan {
        path: path.to_string(),
        sha256: SHA.to_string(),
        commit: commit.map(str::to_string),
    };
    assert_eq!(approved.len(), 2);
    assert_eq!(approved["02"], want("docs/plans/02.md", Some(COMMIT)));
    assert_eq!(approved["03"], want("docs/plans/03.md", None));
    // With the session's plans, either one present is refused, whatever its value.
    for line in [STOP, "stop_on_plan_change = false\n"] {
        let e = problem(&edit(
            "plans_by = \"session\"\n",
            &format!("plans_by = \"session\"\n{line}"),
        ));
        assert!(
            e.contains("areas.stop_on_plan_change") && e.contains("must not be set"),
            "{e}"
        );
    }
    for table in ["[areas.plans]\n", plan.as_str()] {
        let e = problem(&edit("\n[labels]\n", &format!("\n{table}\n[labels]\n")));
        assert!(
            e.contains("[areas.plans]") && e.contains("must not be set"),
            "{e}"
        );
    }
}

/// Each rule of one `[areas.plans]` entry, through the loader, and the same refusal from
/// `check_plan` alone.
#[test]
fn approved_plan_rules() {
    const RUNBOOK: &str = "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md";
    let good = "docs/plans/02.md";
    let short = &SHA[1..];
    let upper = SHA.replace('a', "A");
    let cases: Vec<(&str, &str, &str, Option<&str>, &str)> = vec![
        ("area not in ids", "99", good, None, "areas.ids"),
        ("absolute", "02", "/docs/02.md", None, "path"),
        ("dot", "02", "docs/./02.md", None, "path"),
        ("leading dot", "02", "./docs/02.md", None, "path"),
        ("dotdot", "02", "docs/../02.md", None, "path"),
        ("empty part", "02", "docs//02.md", None, "path"),
        ("empty", "02", "", None, "path"),
        ("a folder", "02", "docs/plans/", None, "path"),
        ("a star", "02", "docs/plans/*.md", None, "path"),
        ("a leading **/", "02", "**/02.md", None, "path"),
        ("two lines", "02", "docs/a\\nb.md", None, "path"),
        ("the runbook", "02", RUNBOOK, None, "runbook"),
        (
            "commit of 39",
            "02",
            good,
            Some("0123456789abcdef0123456789abcdef0123456"),
            "commit",
        ),
        (
            "commit with an upper-case letter",
            "02",
            good,
            Some("0123456789Abcdef0123456789abcdef01234567"),
            "commit",
        ),
    ];
    let entry = |area: &str, path: &str, sha: &str, commit: Option<&str>| {
        let commit = commit.map_or(String::new(), |c| format!(", commit = \"{c}\""));
        format!("\"{area}\" = {{ path = \"{path}\", sha256 = \"{sha}\"{commit} }}\n")
    };
    let refused = |row: &str, area: &str, entries: &str, want: &str| {
        let e = problem(&owner_plans(
            "stop_on_plan_change = true\n",
            &format!("[areas.plans]\n{entries}"),
        ));
        // An area not in areas.ids is named by its place, never by its key (final review I1).
        let key = if area == "99" {
            "areas.plans entry 1".to_string()
        } else {
            format!("areas.plans.\"{area}\"")
        };
        assert!(e.contains(&key) && e.contains(want), "{row}: {e}");
    };
    for (row, area, path, commit, want) in cases {
        refused(row, area, &entry(area, path, SHA, commit), want);
    }
    for (row, sha) in [
        ("63 digits", short),
        ("an upper-case letter", upper.as_str()),
        ("empty", ""),
        ("not hex", &SHA.replace('a', "g")),
    ] {
        refused(row, "02", &entry("02", good, sha, None), "sha256");
    }
    // One path for two areas names both.
    let two = entry("02", good, SHA, None) + &entry("03", good, SHA, None);
    refused("one path, two areas", "03", &two, "02");
    // An entry's unknown key.
    let e = problem(&owner_plans(
        "stop_on_plan_change = true\n",
        &format!(
            "[areas.plans]\n\"02\" = {{ path = \"{good}\", sha256 = \"{SHA}\", by = \"x\" }}\n"
        ),
    ));
    assert!(e.contains("an unknown key"), "{e}");

    // The function alone: an area may take its own path again (its entry is being replaced).
    let ids = ["02".to_string(), "03".to_string()];
    let plan = ApprovedPlan {
        path: good.to_string(),
        sha256: SHA.to_string(),
        commit: None,
    };
    let earlier = [("02".to_string(), plan.clone())];
    assert_eq!(check_plan(&ids, RUNBOOK, &[], "02", &plan), Ok(()));
    assert_eq!(check_plan(&ids, RUNBOOK, &earlier, "02", &plan), Ok(()));
    assert!(check_plan(&ids, RUNBOOK, &earlier, "03", &plan).is_err());
}

/// `[guard] skills_refused`: each a skill's name, none twice.
#[test]
fn skills_refused_rules() {
    // The second of each pair is the value, which the refusal no longer repeats (final review
    // I1): it names the entry by its place.
    for (list, _value) in [
        ("\"\"", "\"\""),
        ("\"a b\"", "a b"),
        ("\"a:b:c\"", "a:b:c"),
        ("\":b\"", ":b"),
        ("\"a:\"", "a:"),
        ("\"a@b\"", "a@b"),
        // A `/` only between the folders before the `:`.
        ("\"a/b\"", "a/b"),
        ("\"/a:b\"", "/a:b"),
        ("\"a/:b\"", "a/:b"),
        ("\"a//b:c\"", "a//b:c"),
        ("\"a:b/c\"", "a:b/c"),
        ("\"a/b:\"", "a/b:"),
        // A part `.` or `..`, which the guard refuses before it reads the list (final review
        // M-12): an entry that could never act.
        ("\".\"", "."),
        ("\"..\"", ".."),
        ("\"a:..\"", "a:.."),
        ("\"./b:c\"", "./b:c"),
        ("\"a/../b:c\"", "a/../b:c"),
        ("\"x:y\", \"z\", \"x:y\"", "twice"),
    ] {
        let e = problem(&edit(
            "skills_refused = []",
            &format!("skills_refused = [{list}]"),
        ));
        let named = if list.contains(", ") {
            "guard.skills_refused entry 3 is guard.skills_refused entry 1 again"
        } else {
            "guard.skills_refused entry 1 is not a skill's name"
        };
        assert!(e.contains(named), "{list}: {e}");
    }
    for good in [
        "superpowers:brainstorming",
        "simplify",
        "a.b_c-1:D",
        "apps/web:deploy",
        "a/b/c:d",
    ] {
        assert_eq!(check_skill(good), Ok(()), "{good}");
    }
}

/// The alias rules of 0.2.x's `[home] deploy_keys`, at each place an alias is written now. The
/// refusal names that place.
#[test]
fn alias_rules_kept() {
    const AGENTS: &str = "content_repositories.\"Consultologist/consultologist-agents\".deploy_key";
    let long = "a".repeat(252);
    for bad in [
        "config",
        ".hidden",
        "",
        "a b",
        "a/b",
        "id_ed25519",
        "known_hosts",
        &long,
    ] {
        for (from, key) in [("blazor", "build.deploy_key"), ("agents", AGENTS)] {
            let e = problem(&edit(
                &format!("deploy_key = \"{from}\""),
                &format!("deploy_key = \"{bad}\""),
            ));
            assert!(
                e.contains(&format!("{key} is not a host alias")),
                "{key} {bad:?}: {e}"
            );
        }
    }
    // One alias for two repositories: the build's and a content repository's, and two content
    // repositories'. Both places are named.
    for (alias, other) in [
        ("blazor", "build.deploy_key"),
        (
            "package-format",
            "content_repositories.\"Consultologist/consultologist-package-format\".deploy_key",
        ),
    ] {
        let e = problem(&edit(
            "deploy_key = \"agents\"",
            &format!("deploy_key = \"{alias}\""),
        ));
        assert!(
            e.contains(AGENTS) && e.contains("alias too") && e.contains(other),
            "{alias}: {e}"
        );
    }
    // Aliases that differ only in case are two, as before.
    load_text(&edit("deploy_key = \"agents\"", "deploy_key = \"Blazor\"")).unwrap();
}

/// One repository has one entry, so one key: `[content_repositories]` may not name the build's own
/// repository, nor one repository twice, in any letter case (GitHub's names ignore it).
#[test]
fn a_repository_has_one_entry() {
    let agents = "\"Consultologist/consultologist-agents\" = ";
    for name in [
        "Consultologist/Consultologist-Blazor",
        "consultologist/consultologist-BLAZOR",
    ] {
        // With a key of its own, and with the build's.
        for alias in ["agents", "blazor"] {
            let e = problem(&edit(agents, &format!("\"{name}\" = ")).replace(
                "deploy_key = \"agents\"",
                &format!("deploy_key = \"{alias}\""),
            ));
            assert!(
                e.contains(&format!("content_repositories.\"{name}\""))
                    && e.contains("build.repository")
                    && e.contains("build.deploy_key"),
                "{name} {alias}: {e}"
            );
        }
    }
    let e = problem(&edit(
        agents,
        "\"consultologist/Consultologist-Provenance\" = ",
    ));
    assert!(
        e.contains("content_repositories.\"consultologist/Consultologist-Provenance\"")
            && e.contains("\"Consultologist/consultologist-provenance\"")
            && e.contains("letter case"),
        "{e}"
    );
}

/// 0.2.x's `[home] credentials` and `[home] deploy_keys` in a format 3 file: refused, saying what
/// replaces each, not as an unknown field.
#[test]
fn home_credentials_and_deploy_keys_are_gone() {
    for (line, key, want) in [
        (
            "credentials = [\"claude-token\"]\n",
            "home.credentials",
            "worked out",
        ),
        ("credentials = []\n", "home.credentials", "worked out"),
        (
            "deploy_keys = { \"o/r\" = \"x\" }\n",
            "home.deploy_keys",
            "[build] deploy_key",
        ),
        (
            "deploy_keys = {}\n",
            "home.deploy_keys",
            "[content_repositories]",
        ),
    ] {
        let e = problem(&edit("[home]\n", &format!("[home]\n{line}")));
        assert!(
            e.contains(key) && e.contains("no longer a setting") && e.contains(want),
            "{line}: {e}"
        );
        assert!(!e.contains("unknown field"), "{line}: {e}");
    }
}

#[test]
fn build_home_is_the_declared_home() {
    let tmp = tempfile::tempdir().unwrap();
    let c = common::fixture_build(tmp.path());
    let want = common::TestHomes(tmp.path().to_path_buf())
        .home("builder")
        .unwrap();
    assert_eq!(c.build_home, want);
}

// ---- plan 4d task 1: absolute paths and [accounts] ----

#[test]
fn accounts_table_loads() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(c.build_user, "builder");
    assert_eq!(c.build_home, PathBuf::from("/home/builder"));
    assert_eq!(c.driver_user, "driver");
    assert_eq!(c.driver_home, PathBuf::from("/home/driver"));
    assert_eq!(
        c.checkout,
        PathBuf::from("/home/builder/Projects/Consultologist-Blazor")
    );
    assert_eq!(
        c.state,
        PathBuf::from("/home/driver/.local/state/factoryctl")
    );
}

/// Every path key given as `~/x` is refused, naming the key and saying to write the absolute path.
#[test]
fn tilde_path_refused() {
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "build.checkout",
            edit(
                "checkout = \"/home/builder/Projects/Consultologist-Blazor\"",
                "checkout = \"~/x\"",
            ),
            "build.checkout",
        ),
        (
            "build.worktrees",
            edit(
                "worktrees = \"/home/builder/Projects/worktrees\"",
                "worktrees = \"~/x\"",
            ),
            "build.worktrees",
        ),
        (
            "content_repositories",
            edit(
                "checkout = \"/home/builder/Projects/consultologist-agents\"",
                "checkout = \"~/x\"",
            ),
            "content_repositories.\"Consultologist/consultologist-agents\".checkout",
        ),
        (
            "home.binds",
            edit("binds = [\"/home/builder/Projects\"]", "binds = [\"~/x\"]"),
            "home.binds",
        ),
        (
            "read_only target",
            edit(
                "read_only_binds = {}",
                "read_only_binds = { \"~/n\" = \"/var/cache/x\" }",
            ),
            "home.read_only_binds",
        ),
        (
            "read_only source",
            edit(
                "read_only_binds = {}",
                "read_only_binds = { \"/home/builder/n\" = \"~/x\" }",
            ),
            "home.read_only_binds",
        ),
        (
            "paths.state",
            edit(
                "state = \"/home/driver/.local/state/factoryctl\"",
                "state = \"~/x\"",
            ),
            "paths.state",
        ),
    ];
    for (row, text, key) in rows {
        let e = problem(&text);
        assert!(
            e.contains(key) && e.contains("write the absolute path"),
            "{row}: {e}"
        );
    }
}

#[test]
fn relative_path_refused() {
    let e = problem(&edit(
        "checkout = \"/home/builder/Projects/Consultologist-Blazor\"",
        "checkout = \"Projects/x\"",
    ));
    assert!(
        e.contains("build.checkout") && e.contains("absolute"),
        "{e}"
    );
}

#[test]
fn old_user_keys_refused() {
    for key in ["build_user", "driver_user"] {
        let e = problem(&edit("[build]\n", &format!("[build]\n{key} = \"x\"\n")));
        assert!(
            e.contains(key) && e.contains("[accounts] replaces it"),
            "{key}: {e}"
        );
    }
}

#[test]
fn accounts_rules() {
    let both = "build = { user = \"builder\", home = \"/home/builder\" }\ndriver = { user = \"driver\", home = \"/home/driver\" }\n";
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "a role missing",
            edit(
                both,
                "build = { user = \"builder\", home = \"/home/builder\" }\n",
            ),
            "accounts.driver is missing",
        ),
        (
            "an unknown role",
            edit(
                both,
                &format!("{both}review = {{ user = \"rev\", home = \"/home/rev\" }}\n"),
            ),
            "unknown role",
        ),
        (
            "equal users",
            edit(
                "driver = { user = \"driver\"",
                "driver = { user = \"builder\"",
            ),
            "different accounts",
        ),
        (
            "equal homes",
            edit(
                "driver = { user = \"driver\", home = \"/home/driver\"",
                "driver = { user = \"driver\", home = \"/home/builder\"",
            ),
            "different",
        ),
        (
            "one home inside the other",
            edit("home = \"/home/builder\"", "home = \"/home\""),
            "one inside the other",
        ),
        (
            "home is /",
            edit("home = \"/home/driver\"", "home = \"/\""),
            "accounts.driver.home",
        ),
        (
            "home is /root",
            edit("home = \"/home/driver\"", "home = \"/root\""),
            "accounts.driver.home",
        ),
        (
            "home is /root/",
            edit("home = \"/home/driver\"", "home = \"/root/\""),
            "accounts.driver.home",
        ),
        (
            "home relative",
            edit("home = \"/home/driver\"", "home = \"home/driver\""),
            "absolute",
        ),
        (
            "home with a tilde",
            edit("home = \"/home/driver\"", "home = \"~driver\""),
            "absolute",
        ),
        (
            "invalid user name",
            edit(
                "driver = { user = \"driver\"",
                "driver = { user = \"Dri ver\"",
            ),
            "not a valid user name",
        ),
        (
            "empty user name",
            edit("driver = { user = \"driver\"", "driver = { user = \"\""),
            "not a valid user name",
        ),
        (
            "root as a user",
            edit("driver = { user = \"driver\"", "driver = { user = \"root\""),
            "must not be root",
        ),
        (
            "an unknown key of a role",
            edit(
                "home = \"/home/driver\" }",
                "home = \"/home/driver\", uid = 1 }",
            ),
            "an unknown key",
        ),
        (
            "accounts missing",
            edit(both, "").replace("[accounts]\n", ""),
            "accounts",
        ),
    ];
    for (row, text, want) in rows {
        let e = problem(&text);
        assert!(e.contains(want), "{row}: wanted {want:?}: {e}");
    }
}

/// The path rules use the declared homes: no account exists on this system by these names.
#[test]
fn paths_checked_against_declared_homes() {
    let rows: Vec<(&str, String, &str)> = vec![
        (
            "a bind not directly under the build home",
            edit(
                "binds = [\"/home/builder/Projects\"]",
                "binds = [\"/home/builder/a/b\"]",
            ),
            "home.binds entry 1 must be a folder directly in the build user's home",
        ),
        (
            "a bind under the driver's home",
            edit(
                "binds = [\"/home/builder/Projects\"]",
                "binds = [\"/home/driver/Projects\"]",
            ),
            "home.binds entry 1 must be inside the build user's home (accounts.build.home)",
        ),
        (
            "a checkout not under a bind",
            edit(
                "checkout = \"/home/builder/Projects/Consultologist-Blazor\"",
                "checkout = \"/home/builder/Elsewhere/x\"",
            ),
            "build.checkout",
        ),
        (
            "state not under the driver home",
            edit(
                "state = \"/home/driver/.local/state/factoryctl\"",
                "state = \"/var/lib/x\"",
            ),
            "paths.state must be inside the driver user's home (accounts.driver.home)",
        ),
    ];
    for (row, text, want) in rows {
        let e = problem(&text);
        assert!(e.contains(want), "{row}: wanted {want:?}: {e}");
    }
}

struct Fake(Vec<(&'static str, &'static str)>);
impl HomeLookup for Fake {
    fn home(&self, user: &str) -> Option<PathBuf> {
        self.0
            .iter()
            .find(|(u, _)| *u == user)
            .map(|(_, h)| PathBuf::from(h))
    }
}

#[test]
fn check_accounts_cases() {
    use factoryctl::config::check_accounts;
    let cfg = load_text(FIXTURE).unwrap();
    let ok = Fake(vec![
        ("builder", "/home/builder"),
        ("driver", "/home/driver"),
    ]);
    assert_eq!(check_accounts(&cfg, &ok), Ok(()));
    let no_builder = Fake(vec![("driver", "/home/driver")]);
    assert_eq!(
        check_accounts(&cfg, &no_builder),
        Err(
            "the build account, accounts.build.user, does not exist: run sudo factoryctl init \
             accounts m39"
                .to_string()
        )
    );
    let other_home = Fake(vec![
        ("builder", "/srv/builder"),
        ("driver", "/home/driver"),
    ]);
    assert_eq!(
        check_accounts(&cfg, &other_home),
        Err(
            "accounts.build.home is not the home the system gives the build account \
             (accounts.build.user), which is /srv/builder"
                .to_string()
        )
    );
    let no_driver = Fake(vec![("builder", "/home/builder")]);
    assert_eq!(
        check_accounts(&cfg, &no_driver),
        Err(
            "the driver account, accounts.driver.user, does not exist: run sudo factoryctl init \
             accounts m39"
                .to_string()
        )
    );
    let other_driver = Fake(vec![("builder", "/home/builder"), ("driver", "/srv/d")]);
    assert!(
        check_accounts(&cfg, &other_driver)
            .unwrap_err()
            .contains("accounts.driver.home is not the home the system gives the driver account (accounts.driver.user), which is /srv/d")
    );
}

/// ssh's default identity names are read from `~/.ssh` by name, so never a host alias.
#[test]
fn ssh_default_identity_refused() {
    let mut failures = Vec::new();
    for name in [
        "id_rsa",
        "id_ecdsa",
        "id_ecdsa_sk",
        "id_ed25519",
        "id_ed25519_sk",
        "id_dsa",
    ] {
        if factoryctl::config::valid_credential_id(&format!("ssh-{name}")) {
            failures.push(format!("ssh-{name} accepted"));
        }
        if !factoryctl::config::RESERVED_SSH_ALIASES.contains(&name) {
            failures.push(format!("{name} not listed"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// No `[home]` bind and no read-only bind's target may be, hold or be inside `/etc/claude-code`
/// or `/etc/factoryctl`; no read-only bind's source may bring back what the session's unit hides
/// (R2-3); and the build home may not be at or above either settings folder (A5).
#[test]
fn no_bind_covers_the_settings() {
    const HOME_TABLE: &str = "[home]\n";
    const BUILD_ACCOUNT: &str = "build = { user = \"builder\", home = \"/home/builder\" }";
    // The fixture with the build home `home`, and the [home] table's binds and read-only binds.
    let config = |home: &str, binds: &str, ro: &str| {
        with_home(&format!(
            "{HOME_TABLE}binds = [{binds}]\n[home.read_only_binds]\n{ro}"
        ))
        .replacen(
            BUILD_ACCOUNT,
            &format!("build = {{ user = \"builder\", home = \"{home}\" }}"),
            1,
        )
    };
    let mut bad = Vec::new();
    // What is wrong with refusing `text`, if anything.
    let refused = |row: String, text: String, words: &[&str]| match load_text(&text) {
        Ok(_) => Some(format!("{row}: accepted")),
        Err(e) => {
            let e = e.to_string();
            (!words.iter().all(|w| e.contains(w)))
                .then(|| format!("{row}: does not say {words:?}: {e}"))
        }
    };
    // The build home at, above or inside a settings folder.
    for home in [
        "/etc",
        "/etc/claude-code",
        "/etc/factoryctl",
        "/etc/factoryctl/claude-code",
        "/etc/claude-code/builder",
        "/etc/factoryctl/builder",
    ] {
        bad.extend(refused(
            format!("home {home}"),
            config(home, "\"/home/builder/Projects\"", ""),
            &["accounts.build.home", "is, holds or is inside"],
        ));
    }
    // The bind and target rules on their own (the home rule above already keeps a home's binds
    // and targets out of the folders): what `init config ask` calls too.
    for folder in ["/etc/claude-code", "/etc/factoryctl"] {
        let home = PathBuf::from(format!("{folder}/builder"));
        let inside = format!("{folder}/builder/Projects");
        match factoryctl::config::check_bind(&inside, &home, &[]) {
            Ok(_) => bad.push(format!("the bind {inside}: accepted")),
            Err(e) if !(e.contains("home.binds") && e.contains(folder)) => {
                bad.push(format!("the bind {inside}: {e}"))
            }
            Err(_) => {}
        }
        match factoryctl::config::check_read_only_bind(&inside, "/var/cache/x", &home, &[], &[]) {
            Ok(_) => bad.push(format!("the target {inside}: accepted")),
            Err(e) if !(e.contains("home.read_only_binds") && e.contains(folder)) => {
                bad.push(format!("the target {inside}: {e}"))
            }
            Err(_) => {}
        }
    }
    // A home of `/`, the one way a bind could be a settings folder itself, is refused already.
    bad.extend(refused(
        "home /".to_string(),
        config("/", "\"/home/builder/Projects\"", ""),
        &["accounts.build.home"],
    ));
    // A read-only bind's source that is `/`, or is, holds or is inside what the unit hides.
    for source in [
        "/",
        "/run",
        "/run/user",
        "/var/run",
        "/var/run/dbus",
        "/var",
        "/proc",
        "/proc/1/root",
        "/sys",
        "/dev",
        "/dev/shm",
        "/tmp",
        "/tmp/x",
        "/etc",
        "/etc/factoryctl",
        "/etc/factoryctl/claude-code/m39",
        "/etc/factoryctl/credentials/m39",
        "/etc/claude-code",
        "/etc/claude-code/managed-settings.d",
    ] {
        bad.extend(refused(
            format!("source {source}"),
            config(
                "/home/builder",
                "\"/home/builder/Projects\"",
                &format!("\"/home/builder/n\" = \"{source}\"\n"),
            ),
            &["home.read_only_binds entry 1: the source"],
        ));
    }
    // A source beside them is still fine.
    let ok = config(
        "/home/builder",
        "\"/home/builder/Projects\"",
        "\"/home/builder/n\" = \"/var/cache/runner\"\n",
    );
    if let Err(e) = load_text(&ok) {
        bad.push(format!("/var/cache/runner: {e}"));
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// `home.playwright_browsers_path` (the owner, 2026-12-02): optional, absent by default; when set,
/// absolute, clean, plain (it goes into the unit), outside the build user's home and outside what
/// the session's unit hides.
#[test]
fn playwright_browsers_path_rows() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(c.home.playwright_browsers_path, None);
    let with = |v: &str| {
        edit(
            "read_only_binds = {}\n",
            &format!("read_only_binds = {{}}\nplaywright_browsers_path = \"{v}\"\n"),
        )
    };
    let c = load_text(&with("/opt/ms-playwright")).unwrap();
    assert_eq!(
        c.home.playwright_browsers_path,
        Some(PathBuf::from("/opt/ms-playwright"))
    );
    for (row, v, part) in [
        (
            "relative",
            "opt/ms-playwright",
            "home.playwright_browsers_path",
        ),
        ("dotdot", "/opt/../home/builder/x", "clean"),
        ("a dot", "/opt/./ms", "clean"),
        ("trailing /", "/opt/ms-playwright/", "clean"),
        ("a space", "/opt/ms playwright", "letters, digits"),
        ("the whole system", "/", "clean"),
        (
            "in the home",
            "/home/builder/.cache/ms-playwright",
            "inside the build user's home",
        ),
        ("hidden by the unit", "/run/user/1000/pw", "hides"),
        ("empty", "", "home.playwright_browsers_path"),
    ] {
        let e = problem(&with(v));
        assert!(
            e.contains("home.playwright_browsers_path") && e.contains(part),
            "{row}: {e}"
        );
    }
}

/// One issue per area (decision 17): area `1`'s expanded prefix beginning area `10`'s is refused,
/// even when the character after `{area}` is allowed (here `.`, with areas `1` and `1.b`).
#[test]
fn overlapping_title_prefixes_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("etc");
    std::fs::create_dir_all(&dir).unwrap();
    let text = common::fixture_text(tmp.path())
        .replace(
            "ids = [\"00\", \"01\", \"02\", \"03\", \"04\", \"05\", \"06\", \"07\", \"08\", \"09\", \"10\", \"11\", \"12\", \"13\"]",
            "ids = [\"1\", \"1.b\"]",
        )
        .replace(
            "issue_title_prefix = \"M39 build, area {area}:\"",
            "issue_title_prefix = \"Area {area}.\"",
        );
    std::fs::write(dir.join("m39.toml"), text).unwrap();
    let err = factoryctl::config::load_build(&dir, "m39")
        .err()
        .map(|e| e.to_string());
    assert!(
        err.as_deref().is_some_and(|e| e.contains("begins area")),
        "{err:?}"
    );
}

/// `[doctor] checks` names and fixes (0.2.0, Task 15, review C9): the driver reads the names back
/// from the build user's answer, and they reach events and notices.
#[test]
fn doctor_check_names() {
    let line = r#"  { name = "playwright-browser", command = "ls -d ~/.cache/ms-playwright/chromium_headless_shell-*", fix = "copy it from the laptop: scripts/copy-playwright-browsers.sh in vps-setup" },"#;
    assert!(common::FIXTURE.contains(line));
    let with = |entries: &str| common::FIXTURE.replace(line, entries);
    let entry = |name: &str, fix: &str| {
        format!(
            "  {{ name = {}, command = \"true\", fix = {} }},",
            toml::Value::String(name.to_string()),
            toml::Value::String(fix.to_string())
        )
    };
    let forty = "a".repeat(40);
    for name in ["a", "playwright-browser", "check-1", "0", forty.as_str()] {
        let r = load_text(&with(&entry(name, "do this")));
        assert!(r.is_ok(), "{name}: {r:?}");
    }
    let forty_one = "a".repeat(41);
    for (name, want) in [
        ("Playwright browser", "must be 1 to 40 characters"),
        ("", "must be 1 to 40 characters"),
        (forty_one.as_str(), "must be 1 to 40 characters"),
        ("a_b", "must be 1 to 40 characters"),
        ("a.b", "must be 1 to 40 characters"),
        ("a\nb", "must be 1 to 40 characters"),
        ("caf\u{e9}", "must be 1 to 40 characters"),
        ("[failed]", "must be 1 to 40 characters"),
        ("signing", "one of factoryctl's own rows"),
    ] {
        let e = load_text(&with(&entry(name, "do this")))
            .unwrap_err()
            .to_string();
        assert!(e.contains(want), "{name:?}: {e}");
    }
    for fix in ["two\nlines", "a\u{1b}[2J", "tab\there", "\u{85}next line"] {
        let e = load_text(&with(&entry("x", fix))).unwrap_err().to_string();
        assert!(
            e.contains("must be one line, with no control character"),
            "{fix:?}: {e}"
        );
    }
    let twice = format!("{}\n{}", entry("x", "a"), entry("x", "b"));
    let e = load_text(&with(&twice)).unwrap_err().to_string();
    assert!(
        e.contains("doctor.checks entry 2: the name is doctor.checks entry 1's"),
        "{e}"
    );
    // factoryctl's own rows are refused by name, organisation policy (Task 7's) included; its
    // words have a space, which the form refuses first.
    for own in factoryctl::config::validate::OWN_DOCTOR_ROWS {
        assert!(load_text(&with(&entry(own, "x"))).is_err(), "{own}");
    }
}

/// The `toml` blocks of docs/05 that begin `# /etc/factoryctl/builds/<name>.toml`: each a whole
/// config, as `(name, text)`.
fn docs_configs() -> Vec<(String, String)> {
    let docs = include_str!("../docs/05-configuration.md");
    let mut found = Vec::new();
    let mut block: Option<Vec<&str>> = None;
    for line in docs.lines() {
        match (&mut block, line) {
            (None, "```toml") => block = Some(Vec::new()),
            (Some(lines), "```") => {
                let first = lines.first().copied().unwrap_or_default();
                if let Some(name) = first
                    .strip_prefix("# /etc/factoryctl/builds/")
                    .and_then(|n| n.strip_suffix(".toml"))
                {
                    found.push((name.to_string(), lines.join("\n") + "\n"));
                }
                block = None;
            }
            (Some(lines), l) => lines.push(l),
            (None, _) => {}
        }
    }
    found
}

/// The configs shown in docs/05 cannot drift from the loader: every format 3 one loads, and the
/// format 2 one, the "before" of the conversion, is refused with the pointer to its section.
#[test]
fn docs_example_loads() {
    let (mut loaded, mut refused) = (Vec::new(), 0);
    for (name, text) in docs_configs() {
        // The docs write the two GitHub logins as placeholders; the loader wants a login.
        let text = text
            .replace("\"<owner>\"", "\"owner\"")
            .replace("\"<session-account>\"", "\"session-bot\"");
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &name, &text);
        let result = load_build(dir.path(), &name);
        if text.contains("\nformat = 3\n") {
            if let Err(e) = result {
                panic!("docs/05's example {name} does not load: {e}");
            }
            loaded.push(name);
        } else {
            assert!(text.contains("\nformat = 2\n"), "{name} is neither format");
            let e = result
                .expect_err("a format 2 config must be refused")
                .to_string();
            assert!(e.contains("Converting a format 2 config"), "{e}");
            refused += 1;
        }
    }
    assert_eq!(
        loaded,
        ["m39", "fctest"],
        "the format 3 examples of docs/05"
    );
    assert_eq!(refused, 1, "the format 2 example of the conversion");
}

/// The section the refusal names is in docs/05, under that title.
#[test]
fn docs_has_the_conversion_section() {
    let docs = include_str!("../docs/05-configuration.md");
    assert!(docs.contains("\n## Converting a format 2 config\n"));
}

// ---- the tool's own config, /etc/factoryctl/factoryctl.toml (0.3.0, #94) ----

mod tool {
    use factoryctl::config::tool::{
        Limits, TOOL_CONFIG, ToolConfig, load_tool, load_tool_owned, parse_tool, refusal,
        render_tool,
    };
    use factoryctl::config::{config_files, load_all, load_with_others};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    /// The design's example.
    const EXAMPLE: &str = "format = 1\n\n[logs]                  # session logs\nkeep_days = 90          # example values\nmax_megabytes = 1024\n\n[journal]               # the root step's decisions\nkeep_days = 365\nmax_megabytes = 64\nstop_on_write_failure = false\n";

    fn uid() -> u32 {
        nix::unistd::getuid().as_raw()
    }

    /// Ruling R21: a refusal names the file, the line (and column) and the kind of error, never a
    /// key, a value or a line of the file.
    #[test]
    fn a_refusal_quotes_nothing_of_the_file() {
        let secret = super::common::SECRET;
        let rows: Vec<(&str, String, &str, &str)> = vec![
            (
                "a value of the wrong type",
                super::common::tool_toml_with_secret(),
                "line 4",
                "a value of the wrong type",
            ),
            (
                "an unknown key",
                format!("format = 1\n[logs]\nkeep_days = 1\n{secret} = 2\n"),
                "line 4",
                "an unknown key",
            ),
            (
                "an unknown key holding a string",
                format!("format = 1\ntoken = \"{secret}\"\n[logs]\nkeep_days = 1\n"),
                "line 2",
                "an unknown key",
            ),
            (
                "not TOML",
                format!("format = 1\n[logs]\nkeep_days = 1 {secret}\n"),
                "line 3",
                "not valid TOML",
            ),
            (
                "a key given twice",
                format!("format = 1\n[logs]\nkeep_days = 1\nkeep_days = 2 # {secret}\n"),
                "line 4",
                "given twice",
            ),
            (
                "an unclosed string",
                format!("format = 1\n[logs]\nkeep_days = \"{secret}\n"),
                "line 3",
                "not valid TOML",
            ),
        ];
        for (row, text, line, kind) in rows {
            let e = parse_tool(&text, Path::new("/etc/factoryctl/factoryctl.toml")).unwrap_err();
            let said = refusal(&e);
            assert!(
                !said.contains(secret) && !said.contains("MADEUP"),
                "{row}: {said}"
            );
            assert!(
                said.contains("/etc/factoryctl/factoryctl.toml")
                    && said.contains(line)
                    && said.contains("column")
                    && said.contains(kind)
                    && said.contains("sudo factoryctl init tool"),
                "{row}: {said}"
            );
            // The raw error, as every caller prints it, holds nothing more.
            assert!(!e.to_string().contains(secret), "{row}: {e}");
        }
    }

    /// `<tmp>/etc/factoryctl/factoryctl.toml` holding `text`, the folders 0755 and the file 0644.
    fn installed(text: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("etc/factoryctl");
        fs::create_dir_all(&dir).unwrap();
        for d in [tmp.path().join("etc"), dir.clone()] {
            fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let f = dir.join("factoryctl.toml");
        fs::write(&f, text).unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        (tmp, f)
    }

    fn load(text: &str) -> Result<ToolConfig, String> {
        let (_tmp, f) = installed(text);
        load_tool_owned(&f, uid()).map_err(|e| e.to_string())
    }

    /// The example with `old` replaced by `new` (which must occur once).
    fn with(old: &str, new: &str) -> String {
        assert_eq!(EXAMPLE.matches(old).count(), 1, "{old}");
        EXAMPLE.replace(old, new)
    }

    fn refused(text: &str, says: &str) {
        match load(text) {
            Ok(c) => panic!("accepted {c:?} from:\n{text}"),
            Err(e) => assert!(e.contains(says), "{e:?} should say {says:?}"),
        }
    }

    #[test]
    fn the_path_is_the_designs() {
        assert_eq!(TOOL_CONFIG, "/etc/factoryctl/factoryctl.toml");
    }

    #[test]
    fn the_designs_example_loads() {
        assert_eq!(
            load(EXAMPLE).unwrap(),
            ToolConfig {
                logs: Limits {
                    keep_days: Some(90),
                    max_megabytes: Some(1024),
                },
                journal: Limits {
                    keep_days: Some(365),
                    max_megabytes: Some(64),
                },
                stop_on_write_failure: false,
                sessions_effort: None,
            }
        );
        let c = load(&with("= false", "= true")).unwrap();
        assert!(c.stop_on_write_failure);
    }

    #[test]
    fn logs_need_one_limit_and_take_zero() {
        let age_only = load(&with("max_megabytes = 1024\n", "")).unwrap();
        assert_eq!(
            age_only.logs,
            Limits {
                keep_days: Some(90),
                max_megabytes: None
            }
        );
        let size_only = load(&with("keep_days = 90          # example values\n", "")).unwrap();
        assert_eq!(
            size_only.logs,
            Limits {
                keep_days: None,
                max_megabytes: Some(1024)
            }
        );
        // `0`: no session log kept once the whole build is finished.
        let zero = load(&with("keep_days = 90 ", "keep_days = 0 ")).unwrap();
        assert_eq!(zero.logs.keep_days, Some(0));
        let zero = load(&with("max_megabytes = 1024", "max_megabytes = 0")).unwrap();
        assert_eq!(zero.logs.max_megabytes, Some(0));
        refused(
            &with(
                "keep_days = 90          # example values\nmax_megabytes = 1024\n",
                "",
            ),
            "at least one",
        );
    }

    #[test]
    fn journal_limits_are_optional_and_never_zero_or_too_small() {
        let neither = load(&with("keep_days = 365\nmax_megabytes = 64\n", "")).unwrap();
        assert_eq!(
            neither.journal,
            Limits {
                keep_days: None,
                max_megabytes: None
            }
        );
        let one = load(&with("keep_days = 365\n", "")).unwrap();
        assert_eq!(
            one.journal,
            Limits {
                keep_days: None,
                max_megabytes: Some(64)
            }
        );
        // An age of 0 is systemd's "no limit"; a size of 0 a limit of nothing (R32: seen on
        // systemd 259.9 in the container, `max 0B`). Both are refused, each for its own reason.
        refused(
            &with("keep_days = 365", "keep_days = 0"),
            "an age of 0 as no limit",
        );
        refused(
            &with("max_megabytes = 64", "max_megabytes = 0"),
            "a size of 0 as a limit of nothing",
        );
        match load(&with("max_megabytes = 64", "max_megabytes = 0")) {
            Ok(c) => panic!("accepted {c:?}"),
            Err(e) => assert!(!e.contains("no limit"), "{e}"),
        }
        refused(
            &with("max_megabytes = 64", "max_megabytes = 3"),
            "at least 4",
        );
        assert_eq!(
            load(&with("max_megabytes = 64", "max_megabytes = 4"))
                .unwrap()
                .journal
                .max_megabytes,
            Some(4)
        );
    }

    #[test]
    fn stop_on_write_failure_is_required() {
        refused(
            &with("stop_on_write_failure = false\n", ""),
            "stop_on_write_failure",
        );
        refused(
            &with(
                "[journal]               # the root step's decisions\nkeep_days = 365\nmax_megabytes = 64\nstop_on_write_failure = false\n",
                "",
            ),
            "[journal]",
        );
        refused(&with("= false", "= \"no\""), "stop_on_write_failure");
    }

    /// Refused as an unknown key, at its line, without naming it (ruling R21: a refusal repeats
    /// nothing of the file).
    #[test]
    fn unknown_keys_and_tables_are_refused() {
        let unknown = |text: &str, at: &str, name: &str| match load(text) {
            Ok(c) => panic!("accepted {c:?} from:\n{text}"),
            Err(e) => assert!(
                e.contains(&format!("{at}an unknown key")) && !e.contains(name),
                "{e:?} should say {at:?} and not {name:?}"
            ),
        };
        unknown(
            &with(
                "max_megabytes = 1024\n",
                "max_megabytes = 1024\nkeep_files = 3\n",
            ),
            "line 6, column 1: ",
            "keep_files",
        );
        unknown(&format!("{EXAMPLE}\n[other]\nx = 1\n"), "", "other");
        unknown(
            &with("format = 1\n", "format = 1\nbuild = \"m39\"\n"),
            "line 2, column 1: ",
            "build",
        );
        unknown(
            &with(
                "stop_on_write_failure = false\n",
                "stop_on_write_failure = false\nidentifier = \"x\"\n",
            ),
            "line 11, column 1: ",
            "identifier",
        );
    }

    #[test]
    fn only_format_1() {
        refused(&with("format = 1", "format = 3"), "format 1");
        refused(&with("format = 1\n", ""), "format");
        refused(&with("format = 1", "format = \"1\""), "format");
    }

    #[test]
    fn numbers_are_whole_and_not_negative() {
        refused(&with("keep_days = 90 ", "keep_days = -1 "), "keep_days");
        refused(
            &with("max_megabytes = 64", "max_megabytes = -64"),
            "max_megabytes",
        );
        refused(&with("keep_days = 90 ", "keep_days = 1.5 "), "keep_days");
        refused(&with("keep_days = 365", "keep_days = 36.5"), "keep_days");
        refused(
            &with("max_megabytes = 1024", "max_megabytes = 4294967296"),
            "max_megabytes",
        );
        refused(&with("keep_days = 90 ", "keep_days = \"90\" "), "keep_days");
    }

    #[test]
    fn a_missing_file_is_named_with_the_command_that_makes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let e = load_tool_owned(&tmp.path().join("factoryctl.toml"), uid()).unwrap_err();
        let shown = refusal(&e);
        assert!(shown.contains("factoryctl.toml"), "{shown}");
        assert!(shown.contains("sudo factoryctl init tool"), "{shown}");
    }

    #[test]
    fn a_link_is_refused() {
        let (tmp, f) = installed(EXAMPLE);
        let link = tmp.path().join("etc/factoryctl/linked.toml");
        symlink(&f, &link).unwrap();
        let e = load_tool_owned(&link, uid()).unwrap_err().to_string();
        assert!(e.contains("link"), "{e}");
    }

    #[test]
    fn not_the_owners_or_writable_by_others_is_refused() {
        let (_tmp, f) = installed(EXAMPLE);
        let e = load_tool_owned(&f, uid() + 1).unwrap_err().to_string();
        assert!(e.contains("owned by"), "{e}");
        // In production the owner is root.
        if uid() != 0 {
            let e = load_tool(&f).unwrap_err().to_string();
            assert!(e.contains("owned by"), "{e}");
        }
        for mode in [0o664, 0o646, 0o666] {
            fs::set_permissions(&f, fs::Permissions::from_mode(mode)).unwrap();
            let e = load_tool_owned(&f, uid()).unwrap_err().to_string();
            assert!(e.contains("writ"), "{mode:o}: {e}");
        }
        fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load_tool_owned(&f, uid()).is_ok());
    }

    #[test]
    fn a_folder_others_can_write_is_refused() {
        let (tmp, f) = installed(EXAMPLE);
        for d in ["etc/factoryctl", "etc"] {
            let d = tmp.path().join(d);
            fs::set_permissions(&d, fs::Permissions::from_mode(0o777)).unwrap();
            let e = load_tool_owned(&f, uid()).unwrap_err().to_string();
            assert!(e.contains("writ"), "{e}");
            fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(load_tool_owned(&f, uid()).is_ok());
    }

    #[test]
    fn the_rendered_text_loads_as_itself() {
        for c in [
            ToolConfig {
                logs: Limits {
                    keep_days: Some(90),
                    max_megabytes: None,
                },
                journal: Limits {
                    keep_days: None,
                    max_megabytes: None,
                },
                stop_on_write_failure: true,
                sessions_effort: None,
            },
            ToolConfig {
                logs: Limits {
                    keep_days: Some(0),
                    max_megabytes: Some(1024),
                },
                journal: Limits {
                    keep_days: Some(365),
                    max_megabytes: Some(64),
                },
                stop_on_write_failure: false,
                sessions_effort: None,
            },
        ] {
            let text = render_tool(&c);
            assert_eq!(parse_tool(&text, Path::new("x")).unwrap(), c, "{text}");
        }
    }

    /// The tool's file sits beside the builds' folder: `load_with_others`, `list` and the guard
    /// (which all count with `config_files`) still see only the builds.
    #[test]
    fn the_builds_folder_still_holds_only_builds() {
        let (tmp, _f) = installed(EXAMPLE);
        let builds = tmp.path().join("etc/factoryctl/builds");
        fs::create_dir(&builds).unwrap();
        fs::write(builds.join("m39.toml"), super::FIXTURE).unwrap();
        let files = config_files(&builds).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "m39");
        assert_eq!(load_all(&builds).unwrap().len(), 1);
        let (cfg, others) = load_with_others(&builds, "m39").unwrap();
        assert!(cfg.name == "m39" && others.is_empty());
    }
}

// ---- a build config's refusal quotes nothing of the file (final review I1, ruling R21) ----

/// Each row puts a made-up secret into one value (or key) of the build config so that the config
/// is refused there. The refusal, as every caller shows it (the root step's reply and its journal
/// entry, `driver.log`, the events, `doctor`, `run`, the guard), must name the file and the key,
/// and never repeat the secret.
#[test]
fn a_build_config_refusal_quotes_nothing_of_the_file() {
    let s = common::SECRET;
    // A user name, a skill, a login: lower case, so only the rule broken refuses it.
    let low = "madeupsecretvalue";
    let owner_plans = |entries: &str| {
        edit(
            "plans_by = \"session\"\n",
            &format!("plans_by = \"owner\"\nstop_on_plan_change = true\nplans = {{ {entries} }}\n"),
        )
    };
    let sha = "a".repeat(64);
    let rows: Vec<(&str, String, &str, &str)> = vec![
        // The parser's own refusals: line, column and kind only.
        (
            "a value of the wrong type",
            edit("max_sessions = 8", &format!("max_sessions = \"{s}\"")),
            "line ",
            "a value of the wrong type",
        ),
        (
            "an unknown key",
            edit("[build]\n", &format!("[build]\n{s} = 1\n")),
            "line ",
            "an unknown key",
        ),
        (
            "an unknown key holding a string",
            edit("[build]\n", &format!("[build]\ntoken = \"{s}\"\n")),
            "line ",
            "an unknown key",
        ),
        (
            "an unknown key that reads like serde's words",
            edit("[build]\n", &format!("[build]\n\"x, expected {s}\" = 1\n")),
            "line ",
            "an unknown key; expected one of",
        ),
        (
            "a value that reads like serde's words",
            edit("checkout = \"/home/builder/Projects/consultologist-agents\", ", &format!("checkout = [\"x, expected {s}\"], ")),
            "line ",
            "a value of the wrong type; expected a string",
        ),
        (
            "an unclosed string",
            edit("base_branch = \"main\"", &format!("base_branch = \"{s}")),
            "line ",
            "not valid TOML",
        ),
        (
            "an unknown variant",
            edit("merge_method = \"merge\"", &format!("merge_method = \"{s}\"")),
            "line ",
            "a value that is not allowed",
        ),
        // The checks after the parser: the key, never the value.
        (
            "build.repository",
            edit(
                "repository = \"Consultologist/Consultologist-Blazor\"",
                &format!("repository = \"{s}\""),
            ),
            "build.repository",
            "owner/name",
        ),
        (
            "areas.ids",
            edit("ids = [\"00\",", &format!("ids = [\"{s}!\", \"00\",")),
            "areas.ids",
            "entry 1",
        ),
        (
            "guard.plugins",
            edit(
                "plugins = [\"superpowers@claude-plugins-official\"]",
                &format!("plugins = [\"{s}\"]"),
            ),
            "guard.plugins",
            "entry 1",
        ),
        (
            "guard.skills_refused",
            edit("skills_refused = []", &format!("skills_refused = [\"{s}!\"]")),
            "guard.skills_refused",
            "entry 1",
        ),
        (
            "content_repositories, a name",
            edit(
                "\"Consultologist/consultologist-agents\" =",
                &format!("\"{s}\" ="),
            ),
            "content_repositories",
            "owner/name",
        ),
        (
            "build.deploy_key",
            edit("deploy_key = \"blazor\"", &format!("deploy_key = \"{s}/x\"")),
            "build.deploy_key",
            "host alias",
        ),
        (
            "areas.issue_title_prefix",
            edit(
                "issue_title_prefix = \"M39 build, area {area}:\"",
                &format!("issue_title_prefix = \"{s} {{area}}x\""),
            ),
            "areas.issue_title_prefix",
            "after {area}",
        ),
        (
            "gate.session_account",
            edit(
                "session_account = \"session-bot\"",
                &format!("session_account = \"{s}!\""),
            ),
            "gate.session_account",
            "GitHub login",
        ),
        (
            "the integration branch",
            edit(
                "base_branch = \"main\"",
                &format!("base_branch = \"{s}\"\nintegration_branch = \"{s}\""),
            ),
            "build.base_branch",
            "integration branch",
        ),
        (
            "accounts.build.user",
            edit("user = \"builder\"", &format!("user = \"{s}\"")),
            "accounts.build.user",
            "user name",
        ),
        (
            "accounts.build.home, relative",
            edit("home = \"/home/builder\"", &format!("home = \"{s}\"")),
            "accounts.build.home",
            "absolute",
        ),
        (
            "accounts.build.home, a .. part",
            edit(
                "home = \"/home/builder\"",
                &format!("home = \"/home/{s}/..\""),
            ),
            "accounts.build.home",
            ". or ..",
        ),
        (
            "an unknown role",
            edit("[accounts]\n", &format!("[accounts]\n{low} = {{ user = \"x\", home = \"/x\" }}\n")),
            "accounts",
            "unknown role",
        ),
        (
            "the same user twice",
            edit("user = \"builder\"", &format!("user = \"{low}\""))
                .replacen("user = \"driver\"", &format!("user = \"{low}\""), 1),
            "accounts.build.user",
            "different",
        ),
        (
            "sessions.claude_args",
            edit("claude_args = []", &format!("claude_args = [\"--settings={s}\"]")),
            "sessions.claude_args",
            "--settings",
        ),
        (
            "protected.extra",
            edit("extra = []", &format!("extra = [\"/{s}\"]")),
            "protected.extra",
            "entry 1",
        ),
        (
            "build.runbook",
            edit(
                "runbook = \"docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md\"",
                &format!("runbook = \"/{s}\""),
            ),
            "build.runbook",
            "relative",
        ),
        (
            "doctor.checks, a name",
            edit(
                "{ name = \"playwright-browser\"",
                &format!("{{ name = \"{s}\""),
            ),
            "doctor.checks",
            "entry 1",
        ),
        (
            "doctor.checks, a fix",
            edit(
                "fix = \"copy it from",
                &format!("fix = \"{s}\\ncopy it from"),
            ),
            "doctor.checks",
            "one line",
        ),
        (
            "areas.plans, an area",
            owner_plans(&format!("\"{s}\" = {{ path = \"p.md\", sha256 = \"{sha}\" }}")),
            "areas.plans",
            "areas.ids",
        ),
        (
            "areas.plans, a path",
            owner_plans(&format!("\"07\" = {{ path = \"/{s}\", sha256 = \"{sha}\" }}")),
            "areas.plans.\"07\"",
            "path",
        ),
        (
            "areas.plans, the runbook",
            edit(
                "runbook = \"docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md\"",
                &format!("runbook = \"{s}.md\""),
            )
            .replacen(
                "plans_by = \"session\"\n",
                &format!(
                    "plans_by = \"owner\"\nstop_on_plan_change = true\nplans = {{ \"07\" = {{ path = \"{s}.md\", sha256 = \"{sha}\" }} }}\n"
                ),
                1,
            ),
            "areas.plans.\"07\"",
            "build.runbook",
        ),
        (
            "areas.plans, a sha256",
            owner_plans(&format!("\"07\" = {{ path = \"p.md\", sha256 = \"{s}\" }}")),
            "areas.plans.\"07\"",
            "sha256",
        ),
        (
            "areas.plans, a commit",
            owner_plans(&format!(
                "\"07\" = {{ path = \"p.md\", sha256 = \"{sha}\", commit = \"{s}\" }}"
            )),
            "areas.plans.\"07\"",
            "commit",
        ),
        (
            "build.checkout, relative",
            edit(
                "checkout = \"/home/builder/Projects/Consultologist-Blazor\"",
                &format!("checkout = \"{s}\""),
            ),
            "build.checkout",
            "absolute",
        ),
        (
            "build.checkout, ~",
            edit(
                "checkout = \"/home/builder/Projects/Consultologist-Blazor\"",
                &format!("checkout = \"~/{s}\""),
            ),
            "build.checkout",
            "~",
        ),
        (
            "build.worktrees, outside every bind",
            edit(
                "worktrees = \"/home/builder/Projects/worktrees\"",
                &format!("worktrees = \"/home/builder/{s}\""),
            ),
            "build.worktrees",
            "home.binds",
        ),
        (
            "paths.state, outside the driver's home",
            edit(
                "state = \"/home/driver/.local/state/factoryctl\"",
                &format!("state = \"/var/{s}\""),
            ),
            "paths.state",
            "accounts.driver.home",
        ),
        (
            "home.binds, outside the home",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\", \"/srv/{s}\"]\nread_only_binds = {{}}\n"
            )),
            "home.binds entry 2",
            "accounts.build.home",
        ),
        (
            "home.binds, not directly in the home",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\", \"/home/builder/{s}/x\"]\nread_only_binds = {{}}\n"
            )),
            "home.binds entry 2",
            "directly",
        ),
        (
            "home.binds, a dot folder",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\", \"/home/builder/.{s}\"]\nread_only_binds = {{}}\n"
            )),
            "home.binds entry 2",
            "`.`",
        ),
        (
            "home.binds, nested",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\", \"/home/builder/{s}\", \"/home/builder/{s}\"]\nread_only_binds = {{}}\n"
            )),
            "home.binds entry 3",
            "entry 2",
        ),
        (
            "home.read_only_binds, a relative source",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {{ \"/home/builder/{s}\" = \"{s}\" }}\n"
            )),
            "home.read_only_binds entry 1",
            "absolute",
        ),
        (
            "home.read_only_binds, a source in the home",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {{ \"/home/builder/{s}\" = \"/home/builder/x{s}\" }}\n"
            )),
            "home.read_only_binds entry 1",
            "inside the build user's home",
        ),
        (
            "home.read_only_binds, a source with ..",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {{ \"/home/builder/{s}\" = \"/opt/{s}/..\" }}\n"
            )),
            "home.read_only_binds entry 1",
            ". or ..",
        ),
        (
            "home.read_only_binds, a hidden source",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {{ \"/home/builder/{s}\" = \"/tmp/{s}\" }}\n"
            )),
            "home.read_only_binds entry 1",
            "hides or makes its own",
        ),
        (
            "home.read_only_binds, a target over a bind",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {{ \"/home/builder/Projects\" = \"/opt/{s}\" }}\n"
            )),
            "home.read_only_binds entry 1",
            "home.binds entry 1",
        ),
        (
            "home.playwright_browsers_path, not clean",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {{}}\nplaywright_browsers_path = \"/opt/{s}/\"\n"
            )),
            "home.playwright_browsers_path",
            "clean",
        ),
        (
            "home.playwright_browsers_path, in the home",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {{}}\nplaywright_browsers_path = \"/home/builder/{s}\"\n"
            )),
            "home.playwright_browsers_path",
            "inside the build user's home",
        ),
        (
            "home.playwright_browsers_path, hidden",
            with_home(&format!(
                "[home]\nbinds = [\"/home/builder/Projects\"]\nread_only_binds = {{}}\nplaywright_browsers_path = \"/tmp/{s}\"\n"
            )),
            "home.playwright_browsers_path",
            "hides or makes its own",
        ),
    ];
    let mut failures = Vec::new();
    for (row, text, key, rule) in rows {
        let said = match load_text(&text) {
            Ok(_) => {
                failures.push(format!("{row}: loaded"));
                continue;
            }
            Err(e) => e.to_string(),
        };
        let quiet = !said.contains(s) && !said.contains("MADEUP") && !said.contains(low);
        if !(quiet && said.contains("m39.toml") && said.contains(key) && said.contains(rule)) {
            failures.push(format!("{row}: {said}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The declared accounts against the system's, and against the other builds' configs: the keys,
/// never the user names or the homes.
#[test]
fn an_account_refusal_names_the_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let low = "madeupsecretvalue";
    let text = FIXTURE
        .replace("\"builder\"", &format!("\"{low}b\""))
        .replace("\"driver\"", &format!("\"{low}d\""));
    let cfg = load_text(&text).unwrap();
    struct Homes(Option<PathBuf>);
    impl HomeLookup for Homes {
        fn home(&self, _: &str) -> Option<PathBuf> {
            self.0.clone()
        }
    }
    for (homes, says) in [
        (Homes(None), "accounts.build.user"),
        (
            Homes(Some(tmp.path().join("elsewhere"))),
            "accounts.build.home",
        ),
    ] {
        let e = factoryctl::config::check_accounts(&cfg, &homes).unwrap_err();
        assert!(e.contains(says) && !e.contains(low), "{e}");
    }
    let mut other = cfg.clone();
    other.name = "other".into();
    other.build_user = cfg.driver_user.clone();
    let e = factoryctl::config::check_builds_apart(&cfg, &[other], None).unwrap_err();
    assert!(
        e.contains("accounts.driver.user") && e.contains("accounts.build.user") && !e.contains(low),
        "{e}"
    );
}

// ---- the effort level (#123) ----

mod effort {
    use super::{edit, load_text};
    use crate::common::{FIXTURE, TOOL_TOML};
    use factoryctl::config::tool::{ToolConfig, parse_tool, render_tool};
    use factoryctl::config::{ConfigError, Effort, EffortFrom, effort_in_force};
    use std::path::Path;

    const LEVELS: [(&str, Effort); 5] = [
        ("low", Effort::Low),
        ("medium", Effort::Medium),
        ("high", Effort::High),
        ("xhigh", Effort::Xhigh),
        ("max", Effort::Max),
    ];

    fn build_with(level: &str) -> String {
        edit(
            "claude_args = []",
            &format!("claude_args = []\neffort = \"{level}\""),
        )
    }

    fn tool(level: Option<&str>) -> ToolConfig {
        let base = TOOL_TOML.split("\n[sessions]").next().unwrap();
        let text = match level {
            Some(l) => format!("{base}\n[sessions]\neffort = \"{l}\"\n"),
            None => base.to_string(),
        };
        parse_tool(&text, Path::new("t")).unwrap()
    }

    fn refused(r: Result<impl std::fmt::Debug, ConfigError>) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn each_level_is_read_from_both_files() {
        for (word, level) in LEVELS {
            let build = load_text(&build_with(word)).unwrap();
            assert_eq!(build.sessions.effort, Some(level));
            assert_eq!(tool(Some(word)).sessions_effort, Some(level));
        }
        assert_eq!(load_text(FIXTURE).unwrap().sessions.effort, None);
        assert_eq!(tool(None).sessions_effort, None);
    }

    #[test]
    fn an_unknown_level_is_refused_naming_the_five() {
        let build = refused(load_text(&build_with("ultra-secret")));
        let text = format!(
            "{}\n[sessions]\neffort = \"ultra-secret\"\n",
            TOOL_TOML.split("\n[sessions]").next().unwrap()
        );
        let server = refused(parse_tool(&text, Path::new("t")));
        for e in [build, server] {
            assert!(e.contains("for effort"), "{e}");
            for (word, _) in LEVELS {
                assert!(e.contains(&format!("`{word}`")), "{word}: {e}");
            }
            assert!(!e.contains("ultra-secret"), "{e}");
        }
    }

    #[test]
    fn the_builds_level_wins_and_neither_is_refused() {
        let unset = load_text(FIXTURE).unwrap();
        let set = load_text(&build_with("low")).unwrap();
        assert_eq!(
            effort_in_force(&set, &tool(None)),
            Ok((Effort::Low, EffortFrom::Build))
        );
        assert_eq!(
            effort_in_force(&unset, &tool(Some("max"))),
            Ok((Effort::Max, EffortFrom::Server))
        );
        assert_eq!(
            effort_in_force(&set, &tool(Some("max"))),
            Ok((Effort::Low, EffortFrom::Build))
        );
        let e = effort_in_force(&unset, &tool(None)).unwrap_err();
        assert!(e.contains("[sessions] effort in the build's config"), "{e}");
        assert!(
            e.contains("[sessions] effort in /etc/factoryctl/factoryctl.toml"),
            "{e}"
        );
    }

    #[test]
    fn effort_in_claude_args_is_refused_in_both_spellings() {
        for args in [r#"["--effort", "high"]"#, r#"["--effort=high"]"#] {
            let e = refused(load_text(&edit(
                "claude_args = []",
                &format!("claude_args = {args}"),
            )));
            assert!(e.contains("must not contain --effort"), "{args}: {e}");
            assert!(e.contains("[sessions] effort"), "{args}: {e}");
        }
    }

    #[test]
    fn a_bare_double_dash_in_claude_args_is_refused() {
        let e = refused(load_text(&edit(
            "claude_args = []",
            r#"claude_args = ["--model", "opus", "--"]"#,
        )));
        assert!(e.contains("must not contain --"), "{e}");
        assert!(factoryctl::config::check_claude_arg("--").is_err());
        assert!(factoryctl::config::check_claude_arg("--model").is_ok());
    }

    #[test]
    fn an_unset_server_level_is_left_out_of_the_rendered_file() {
        let none = render_tool(&tool(None));
        assert!(!none.contains("[sessions]"), "{none}");
        assert!(!none.contains("effort"), "{none}");
        let set = tool(Some("xhigh"));
        let text = render_tool(&set);
        assert!(
            text.contains("\n[sessions]\neffort = \"xhigh\"\n"),
            "{text}"
        );
        assert_eq!(parse_tool(&text, Path::new("t")).unwrap(), set);
    }
}

// ---- [sessions] claude_version (0.4.0, #86, choices 4 and 7) ----

/// The key missing is refused by name, with docs/08's upgrade step, and no default: not even
/// with every other key right, and before the parser's own "missing field".
#[test]
fn claude_version_missing_refused_by_name() {
    let text = edit("claude_version = \"2.1.330\"\n", "");
    let e = problem(&text);
    for want in [
        "[sessions] claude_version",
        "2.1.330",
        "/usr/share/doc/factoryctl/docs/08-distribution.md",
        "Upgrading from 0.3.0 to 0.4.0",
    ] {
        assert!(e.contains(want), "{want:?} missing from {e}");
    }
    assert!(!e.contains("missing field"), "{e}");
}

/// A version this factoryctl was not tested with is refused, naming the tested ones; the match is
/// on the string, so `2.1` or `2.1.330 ` is no tested version.
#[test]
fn claude_version_not_tested_refused() {
    for v in [
        "2.1.331",
        "2.1",
        "2.1.330 ",
        "latest",
        "",
        "2.1.330-1",
        "../2.1.330",
    ] {
        let text = edit(
            "claude_version = \"2.1.330\"",
            &format!("claude_version = {}", toml::Value::String(v.to_string())),
        );
        let e = problem(&text);
        assert!(
            e.contains("sessions.claude_version")
                && e.contains(&factoryctl::claude_version::tested_list()),
            "{v:?}: {e}"
        );
    }
    let e = problem(&edit("claude_version = \"2.1.330\"", "claude_version = 2"));
    assert!(e.contains("claude_version"), "{e}");
}

/// The fixture's version is the build's; with `--features test-versions`, the stub loads too.
#[test]
fn claude_version_loads() {
    assert_eq!(
        load_text(FIXTURE).unwrap().sessions.claude_version,
        "2.1.330"
    );
    let stub = load_text(&edit(
        "claude_version = \"2.1.330\"",
        "claude_version = \"0.0.0-test\"",
    ));
    if cfg!(feature = "test-versions") {
        assert_eq!(stub.unwrap().sessions.claude_version, "0.0.0-test");
    } else {
        assert!(stub.is_err());
    }
}

/// Another installed config without the key is refused as Task 4's loader reports any bad other
/// config: `builds_clash`, naming its file.
#[test]
fn another_config_without_claude_version_refused() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39", FIXTURE);
    let other = common::par_text(dir.path()).replace("claude_version = \"2.1.330\"\n", "");
    assert!(!other.contains("claude_version"));
    write(dir.path(), "par", &other);
    let e = factoryctl::config::load_with_others(dir.path(), "m39").unwrap_err();
    assert!(matches!(e, ConfigError::BuildsClash { .. }), "{e}");
    let e = e.to_string();
    assert!(
        e.contains("par.toml") && e.contains("[sessions] claude_version"),
        "{e}"
    );
}

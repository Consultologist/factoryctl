mod common;

use factoryctl::config::{
    ConfigError, FolderLinks, HomeLookup, Notify, Submodules, load_all, load_build,
};
use std::fs;
use std::path::{Path, PathBuf};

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

const FIXTURE: &str = include_str!("fixtures/m39.toml");

fn write(dir: &Path, name: &str, text: &str) {
    fs::write(dir.join(format!("{name}.toml")), text).unwrap();
}

fn load_text(text: &str) -> Result<factoryctl::config::BuildConfig, ConfigError> {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39", text);
    load_build(dir.path(), "m39", &Homes)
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

fn edit(from: &str, to: &str) -> String {
    assert!(FIXTURE.contains(from), "fixture lacks {from:?}");
    FIXTURE.replacen(from, to, 1)
}

#[test]
fn invalid_configs() {
    let cases: Vec<(String, &str)> = vec![
        (
            edit("[build]\n", "[build]\ncolour = \"x\"\n"),
            "unknown field",
        ),
        (
            edit(
                "repository = \"Consultologist/Consultologist-Blazor\"\n",
                "",
            ),
            "missing field",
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
        (
            edit(
                "base_branch = \"main\"\n",
                "base_branch = \"main\"\nintegration_branch = \"main\"\n",
            ),
            "integration branch",
        ),
        (
            edit("driver_user = \"driver\"", "driver_user = \"builder\""),
            "different accounts",
        ),
        (
            edit("build_user = \"builder\"", "build_user = \"root\""),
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
                "worktrees = \"~/Projects/worktrees\"",
                "worktrees = \"~/Projects/Consultologist-Blazor/wt\"",
            ),
            "nested",
        ),
        (edit("format = 1\n", ""), "format"),
        (edit("format = 1", "format = 2"), "format"),
        (
            edit(
                "[tamper]\nfolder_links = \"refuse\"\nsubmodules = \"refuse\"\n",
                "",
            ),
            "missing field `tamper`",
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
                "checkout = \"~/Projects/Consultologist-Blazor\"",
                "checkout = \"~/Projects/worktrees/co\"",
            ),
            "worktrees",
        ),
        (
            edit(
                "worktrees = \"~/Projects/worktrees\"",
                "worktrees = \"~/Projects/Consultologist-Blazor\"",
            ),
            "worktrees",
        ),
        (
            edit("build_user = \"builder\"", "build_user = \"ghost\""),
            "ghost",
        ),
        (
            edit(
                "checkout = \"~/Projects/Consultologist-Blazor\"",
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
    let err = load_all(dir.path(), &Homes).unwrap_err();
    assert!(err.to_string().contains("m40.toml"), "{err}");
}

#[test]
fn load_all_loads_sorted() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "m39", FIXTURE);
    let all = load_all(dir.path(), &Homes).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].name, "m39");
}

#[test]
fn load_all_empty_dir_is_error() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        load_all(dir.path(), &Homes),
        Err(ConfigError::NoBuilds { .. })
    ));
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
    ];
    let bare = [
        "--dangerously-skip-permissions",
        "--strict-mcp-config",
        "-p",
        "--print",
    ];
    let mut forms: Vec<String> = Vec::new();
    for f in valued {
        forms.push(format!("[\"{f}\", \"value\"]"));
        forms.push(format!("[\"{f}=value\"]"));
    }
    for f in bare {
        forms.push(format!("[\"{f}\"]"));
    }
    assert_eq!(forms.len(), 24);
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
        load_all(dir.path(), &Homes),
        Err(ConfigError::Invalid { .. })
    ));
}

#[test]
fn load_build_refuses_bad_names() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["", "a/b", "..", ".hidden", "a b"] {
        match load_build(dir.path(), name, &Homes) {
            Err(e @ ConfigError::BadName { .. }) => {
                assert!(e.to_string().contains("build name"), "{name:?}: {e}")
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
    let err = load_all(dir.path(), &Homes).unwrap_err();
    assert!(err.to_string().contains(".hidden.toml"), "{err}");
}

fn with_home(home_table: &str) -> String {
    edit(
        "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = { \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }\nbinds = [\"~/Projects\"]\nread_only_binds = {}\n",
        home_table,
    )
}

fn problem(text: &str) -> String {
    load_text(text).expect_err("must be refused").to_string()
}

#[test]
fn home_table_required() {
    let e = problem(&with_home(""));
    assert!(e.contains("missing field `home`"), "{e}");
}

#[test]
fn binds_resolved_against_build_user_home() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(c.home.binds, [PathBuf::from("/home/builder/Projects")]);
    assert!(c.home.read_only_binds.is_empty());
    let c = load_text(&with_home(
        "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = { \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }\nbinds = [\"~/Projects/./\"]\nread_only_binds = {}\n",
    ))
    .unwrap();
    assert_eq!(c.home.binds, [PathBuf::from("/home/builder/Projects")]);
}

#[test]
fn binds_must_be_under_home() {
    for (row, bind) in [
        ("outside", "/srv/x"),
        ("home itself", "~/"),
        ("dotdot", "~/../x"),
        ("other user's home", "/home/driver/Projects"),
    ] {
        let e = problem(&with_home(&format!(
            "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = {{ \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }}\nbinds = [\"{bind}\"]\nread_only_binds = {{}}\n"
        )));
        assert!(e.contains("home.binds"), "{row}: {e}");
    }
}

#[test]
fn binds_not_nested() {
    for list in ["[\"~/a\", \"~/a\"]", "[\"~/a\", \"~/a/\"]"] {
        let e = problem(&with_home(&format!(
            "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = {{ \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }}\nbinds = {list}\nread_only_binds = {{}}\n"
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
        "[\"~/a/b\"]",
        "[\"~/a\", \"~/a/b\"]",
        "[\"~/a/b\", \"~/a\"]",
        "[\"~/Projects/x\"]",
    ] {
        let e = problem(&with_home(&format!(
            "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = {{ \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }}\nbinds = {list}\nread_only_binds = {{}}\n"
        )));
        assert!(
            e.contains("home.binds") && e.contains("directly in the build user's home"),
            "{list}: {e}"
        );
    }
    for target in ["~/tools/x", "~/a/b/c", "~/Projects/x"] {
        let e = ro(
            "[\"~/Projects\"]",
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
            edit("checkout = \"~/Projects/", "checkout = \"~/Elsewhere/"),
            "build.checkout",
        ),
        (
            "worktrees",
            edit("worktrees = \"~/Projects/", "worktrees = \"~/Elsewhere/"),
            "build.worktrees",
        ),
        (
            "content",
            edit(
                "= \"~/Projects/consultologist-agents\"",
                "= \"~/Elsewhere/consultologist-agents\"",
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
        "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = { \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }\nbinds = [\"~/Projects\"]\n[home.read_only_binds]\n\"~/nuget\" = \"/var/cache/factoryctl/m39/nuget\"\n",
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
        ("relative source", "~/nuget", "cache/nuget"),
        ("tilde source", "~/nuget", "~/cache"),
        ("target outside home", "/opt/x", "/var/cache/x"),
        ("target is home", "~/", "/var/cache/x"),
        ("target dotdot", "~/../x", "/var/cache/x"),
        ("source dotdot", "~/nuget", "/var/cache/../x"),
    ] {
        let e = problem(&with_home(&format!(
            "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = {{ \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }}\nbinds = [\"~/Projects\"]\n[home.read_only_binds]\n\"{target}\" = \"{source}\"\n"
        )));
        assert!(e.contains("home.read_only_binds"), "{row}: {e}");
    }
}

fn ro(binds: &str, entries: &str) -> String {
    problem(&with_home(&format!(
        "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = {{ \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }}\nbinds = {binds}\n[home.read_only_binds]\n{entries}"
    )))
}

#[test]
fn read_only_bind_target_not_in_a_bind() {
    for target in ["~/Projects", "~/Projects/"] {
        let e = ro(
            "[\"~/Projects\"]",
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
    let e = ro("[\"~/Projects\"]", "\"~\" = \"/var/cache/x\"\n");
    assert!(
        e.contains("home.read_only_binds") && e.contains("must start with ~/"),
        "{e}"
    );
}

#[test]
fn read_only_targets_not_duplicated_or_nested() {
    for (row, entries) in [
        (
            "duplicate",
            "\"~/n\" = \"/var/cache/x\"\n\"~/n/\" = \"/var/cache/y\"\n",
        ),
        (
            "same folder",
            "\"~/n\" = \"/var/cache/x\"\n\"~/./n\" = \"/var/cache/y\"\n",
        ),
    ] {
        let e = ro("[\"~/Projects\"]", entries);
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
        let e = ro("[\"~/Projects\"]", &format!("\"~/n\" = \"{source}\"\n"));
        assert!(
            e.contains("home.read_only_binds") && e.contains("inside the build user's home"),
            "{row}: {e}"
        );
    }
}

#[test]
fn binds_not_configuration_paths() {
    for bind in [
        "~/.config",
        "~/Projects/.x",
        "~/.local/share/x",
        "~/.cache/x",
    ] {
        let e = problem(&with_home(&format!(
            "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = {{ \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }}\nbinds = [\"{bind}\"]\nread_only_binds = {{}}\n"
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
        "~/.config/git",
        "~/.gitconfig",
        "~/.nuget",
        "~/.cache",
        "~/.cache/ms-playwright",
        "~/.cache/a/.b",
        "~/tools/.x",
        "~/.local/share/x",
    ] {
        let e = ro(
            "[\"~/Projects\"]",
            &format!("\"{target}\" = \"/var/cache/x\"\n"),
        );
        assert!(
            e.contains("home.read_only_binds") && e.contains("configuration"),
            "{target}: {e}"
        );
    }
    for (target, want) in [
        ("~/ms-playwright", "/home/builder/ms-playwright"),
        ("~/tools", "/home/builder/tools"),
    ] {
        let c = load_text(&with_home(&format!(
            "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = {{ \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }}\nbinds = [\"~/Projects\"]\n[home.read_only_binds]\n\"{target}\" = \"/var/cache/x\"\n"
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
        "[home]\ncredentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\ndeploy_keys = { \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }\nbinds = [\"~/Projects\"]\nread_only_binds = {}\ncolour = 1\n",
    ));
    assert!(e.contains("unknown field"), "{e}");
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

// ---- plan 4b task 1: [guard] plugins, [home] credentials, area ids git renames ----

const PLUGINS_LINE: &str = "plugins = [\"superpowers@claude-plugins-official\"]\n";
const CREDS_LINE: &str = "credentials = [\"claude-token\", \"gh-token\", \"signing-key\", \"ssh-blazor\", \"ssh-package-format\", \"ssh-agents\", \"ssh-provenance\"]\n";

#[test]
fn plugins_required() {
    let e = problem(&edit(PLUGINS_LINE, ""));
    assert!(e.contains("missing field `plugins`"), "{e}");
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
    for bad in ["superpowers", "@m", "p@", "p@m@x", "p m@x", "p@m/x"] {
        let e = problem(&edit(PLUGINS_LINE, &format!("plugins = [\"{bad}\"]\n")));
        assert!(e.contains("guard.plugins") && e.contains(bad), "{bad}: {e}");
    }
}

#[test]
fn credentials_required() {
    let e = problem(&edit(CREDS_LINE, ""));
    assert!(e.contains("missing field `credentials`"), "{e}");
}

#[test]
fn credentials_need_both_tokens() {
    for (list, missing) in [
        ("[\"claude-token\"]", "gh-token"),
        ("[\"gh-token\"]", "claude-token"),
        (
            "[\"claude-token\", \"gh-token\", \"ssh-blazor\"]",
            "signing-key",
        ),
        (
            "[\"claude-token\", \"gh-token\", \"signing-key\"]",
            "ssh-<alias>",
        ),
    ] {
        let e = problem(&edit(CREDS_LINE, &format!("credentials = {list}\n")));
        assert!(
            e.contains("home.credentials") && e.contains(missing),
            "{list}: {e}"
        );
    }
}

#[test]
fn credentials_bad_ids_refused() {
    for (list, bad) in [
        ("\"ssh\"", "ssh"),
        ("\"ssh-config\"", "ssh-config"),
        ("\"other\"", "other"),
        ("\"gh-token\"", "gh-token"),
    ] {
        let e = problem(&edit(
            CREDS_LINE,
            &format!("credentials = [\"claude-token\", \"gh-token\", {list}]\n"),
        ));
        assert!(
            e.contains("home.credentials") && e.contains(bad),
            "{list}: {e}"
        );
    }
}

#[test]
fn credentials_loaded() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(
        c.home.credentials,
        [
            "claude-token",
            "gh-token",
            "signing-key",
            "ssh-blazor",
            "ssh-package-format",
            "ssh-agents",
            "ssh-provenance"
        ]
    );
}

#[test]
fn area_id_git_names_refused() {
    for bad in ["x.lock", "a..b", "HEAD"] {
        let e = problem(&edit("ids = [", &format!("ids = [\"{bad}\", ")));
        assert!(e.contains(bad) && e.contains("git renames"), "{bad}: {e}");
    }
}

#[test]
fn fixture_loads_with_both_keys() {
    let c = load_text(FIXTURE).unwrap();
    assert_eq!(c.plugins.len(), 1);
    assert_eq!(c.home.credentials.len(), 7);
}

// ---- plan 4c task 1: [home] deploy_keys ----

const DEPLOY_KEYS_LINE: &str = "deploy_keys = { \"Consultologist/Consultologist-Blazor\" = \"blazor\", \"Consultologist/consultologist-package-format\" = \"package-format\", \"Consultologist/consultologist-agents\" = \"agents\", \"Consultologist/consultologist-provenance\" = \"provenance\" }\n";

#[test]
fn deploy_keys_rules() {
    let with_keys = |pairs: &str| edit(DEPLOY_KEYS_LINE, &format!("deploy_keys = {{ {pairs} }}\n"));
    let blazor = "\"Consultologist/Consultologist-Blazor\" = \"blazor\"";
    let package = "\"Consultologist/consultologist-package-format\" = \"package-format\"";
    let provenance = "\"Consultologist/consultologist-provenance\" = \"provenance\"";
    let keys = |agents_entry: &str| format!("{blazor}, {package}, {agents_entry}, {provenance}");
    let cases: Vec<(String, Option<&str>)> = vec![
        (FIXTURE.to_string(), None),
        (edit(DEPLOY_KEYS_LINE, ""), Some("deploy_keys")),
        (
            with_keys(&format!("{blazor}, {package}, {provenance}")),
            Some("has no key for \"Consultologist/consultologist-agents\""),
        ),
        (
            edit(
                DEPLOY_KEYS_LINE,
                &DEPLOY_KEYS_LINE.replace(" }\n", ", \"Consultologist/other\" = \"other\" }\n"),
            )
            .replacen(
                "\"ssh-provenance\"]",
                "\"ssh-provenance\", \"ssh-other\"]",
                1,
            ),
            Some("\"Consultologist/other\" is not the build's repository"),
        ),
        (
            with_keys(&keys(
                "\"consultologist/consultologist-agents\" = \"agents\"",
            )),
            Some("is not the build's repository"),
        ),
        (
            with_keys(&keys(
                "\"Consultologist/consultologist-agents\" = \"blazor\"",
            )),
            Some("serves both"),
        ),
        (
            with_keys(&keys(
                "\"Consultologist/consultologist-agents\" = \".hidden\"",
            )),
            Some("is not a host alias"),
        ),
        (
            with_keys(&keys(
                "\"Consultologist/consultologist-agents\" = \"config\"",
            )),
            Some("is not a host alias"),
        ),
        (
            edit(", \"ssh-provenance\"]", "]"),
            Some("lacks \"ssh-provenance\""),
        ),
        (
            edit("\"ssh-provenance\"]", "\"ssh-provenance\", \"ssh-spare\"]"),
            Some("\"ssh-spare\" is no home.deploy_keys alias"),
        ),
    ];
    for (text, want) in cases {
        let got = load_text(&text);
        match want {
            None => {
                let c = got.unwrap();
                let alias_of = |r: &str| {
                    c.home
                        .deploy_keys
                        .iter()
                        .find(|(x, _)| x == r)
                        .map(|(_, a)| a.clone())
                };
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
                assert_eq!(
                    alias_of("Consultologist/consultologist-agents").unwrap(),
                    "agents"
                );
            }
            Some(m) => {
                let e = got.expect_err(m).to_string();
                assert!(e.contains(m), "wanted {m:?}: {e}");
            }
        }
    }
}

#[test]
fn build_home_is_the_resolved_home() {
    let tmp = tempfile::tempdir().unwrap();
    let c = common::fixture_build(tmp.path());
    let want = common::TestHomes(tmp.path().to_path_buf())
        .home("builder")
        .unwrap();
    assert_eq!(c.build_home, want);
}

#[test]
fn missing_user_points_at_setup() {
    let e = problem(&edit("build_user = \"builder\"", "build_user = \"nobody\""));
    assert!(
        e.contains("no home directory for user \"nobody\"")
            && e.contains("Create the accounts first: factoryctl setup, steps 1 to 6."),
        "{e}"
    );
}

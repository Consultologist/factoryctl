//! `factoryctl setup [<build>]`: prints the one-time server setup steps, with a build's values
//! filled in or as placeholders. It runs nothing, opens no file but the build's config, and
//! prints no secret.

pub mod build;
pub mod github;
pub mod server;
pub mod shell;

use crate::config::{self, BuildConfig, Notify};
use crate::guard::CONFIG_DIR;
use crate::service::escape_controls;
use crate::state::StatePaths;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

pub use shell::shell_quote;

/// Where a build's notices go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Ntfy { server: String, topic: String },
    None,
    Placeholder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeployKey {
    pub repository: String,
    pub alias: String,
    pub checkout: String,
}

/// One Claude Code version to unpack under `/opt/factoryctl/claude` (0.4.0, #86), with the builds
/// that name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeInstall {
    /// As `claude --version` prints it: the folder's name.
    pub version: String,
    /// The apt package's version, which `apt-get download` takes.
    pub apt: String,
    pub builds: Vec<String>,
}

/// `list` with one entry per version, its builds joined in the order they come, the versions in
/// the tested list's order (oldest first), any other after.
pub(crate) fn merge_installs(list: Vec<ClaudeInstall>) -> Vec<ClaudeInstall> {
    let mut merged: Vec<ClaudeInstall> = Vec::new();
    for item in list {
        match merged.iter_mut().find(|m| m.version == item.version) {
            Some(m) => {
                for b in item.builds {
                    if !m.builds.contains(&b) {
                        m.builds.push(b);
                    }
                }
            }
            None => merged.push(item),
        }
    }
    let rank = |v: &str| {
        crate::commands::version::TESTED_CLAUDE_CODE
            .iter()
            .position(|t| t.version == v)
            .unwrap_or(usize::MAX)
    };
    merged.sort_by_key(|m| rank(&m.version));
    merged
}

fn install_of(cfg: &BuildConfig) -> ClaudeInstall {
    let version = cfg.sessions.claude_version.clone();
    let apt = crate::claude_version::tested(&version)
        .map(|t| t.apt.to_string())
        .unwrap_or_default();
    ClaudeInstall {
        version,
        apt,
        builds: vec![cfg.name.clone()],
    }
}

/// Every value a step prints, from a build's config or as placeholders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Values {
    /// False: placeholders, printed as they are and never quoted.
    pub filled: bool,
    pub build: String,
    pub builder: String,
    pub driver: String,
    pub home: String,
    /// `[build] repository`, then the content repositories.
    pub repositories: Vec<String>,
    /// The same order; `checkout` is the repository's checkout.
    pub deploy_keys: Vec<DeployKey>,
    /// The checkout, the worktrees, then each content checkout.
    pub checkouts: Vec<String>,
    pub staged: String,
    pub credentials: Vec<String>,
    pub read_only_sources: Vec<String>,
    pub base: String,
    pub integration: String,
    /// `[areas] branch`, `{area}` as written.
    pub area_branch: String,
    /// `[build] runbook`: the runbook's path in the checkout.
    pub runbook: String,
    pub issue_title_prefix: String,
    /// area, parent, built, needs_decision.
    pub labels: [String; 4],
    pub required_checks: Vec<String>,
    pub owner: String,
    /// `[gate] session_account`: the sessions' machine account, whose receipts count.
    pub session_account: String,
    pub plugins: Vec<String>,
    pub notify: Notice,
    /// The Claude Code versions to unpack: the build's own, then the other installed builds'
    /// (0.4.0, #86).
    pub claude: Vec<ClaudeInstall>,
    /// Why the other builds' versions are not all shown: another config could not be read.
    pub others_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Text(String),
    Command(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// `doctor` rows that check the step.
    Rows(Vec<&'static str>),
    /// Why nothing checks it.
    Not(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub title: String,
    pub lines: Vec<Line>,
    pub check: Check,
}

/// Where the printed steps point for the design's docs: the copies the `.deb` installs
/// (`Cargo.toml`'s assets), which match the installed version. A bare `docs/…` path names the
/// source tree, which a server does not have.
pub const DOCS_DIR: &str = "/usr/share/doc/factoryctl/docs/";

/// The installed path of `file` in the design's docs ([`DOCS_DIR`]).
pub fn doc(file: &str) -> String {
    format!("{DOCS_DIR}{file}")
}

const PLACEHOLDER_NOTE: &str = "These are placeholders, for writing the build's config (step 2). Install it, then run factoryctl setup <build>: every step is then filled in from it.";

fn path_text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn s(x: &str) -> String {
    x.to_string()
}

impl Values {
    pub fn placeholders() -> Values {
        Values {
            filled: false,
            build: s("<build>"),
            builder: s("<builder>"),
            driver: s("<driver>"),
            home: s("<home>"),
            repositories: vec![s("<owner>/<repo>")],
            deploy_keys: vec![DeployKey {
                repository: s("<owner>/<repo>"),
                alias: s("<host-alias>"),
                checkout: s("<checkout>"),
            }],
            checkouts: vec![s("<checkout>"), s("<worktrees>")],
            staged: s("<staged>"),
            credentials: [
                "claude-token",
                "gh-token",
                "signing-key",
                "ssh-<host-alias>",
            ]
            .iter()
            .map(|c| s(c))
            .collect(),
            read_only_sources: vec![s("<source>")],
            base: s("<base>"),
            integration: s("<integration>"),
            area_branch: s("<area-branch>"),
            runbook: s("<runbook>"),
            issue_title_prefix: s("<issue-title-prefix>"),
            labels: [
                s("<area-label>"),
                s("<parent-label>"),
                s("<built-label>"),
                s("<needs-decision-label>"),
            ],
            required_checks: vec![s("<check>")],
            owner: s("<owner-login>"),
            session_account: s("<session-account-login>"),
            plugins: vec![s("<plugin>@<marketplace>")],
            notify: Notice::Placeholder,
            claude: vec![ClaudeInstall {
                version: s("<claude-version>"),
                apt: s("<apt-version>"),
                builds: vec![s("<build>")],
            }],
            others_note: None,
        }
    }

    pub fn from_config(cfg: &BuildConfig) -> Values {
        let mut repositories = vec![cfg.repository.clone()];
        repositories.extend(cfg.content_repositories.iter().map(|(r, _)| r.clone()));
        let checkout_of = |repo: &str| -> String {
            if repo == cfg.repository {
                path_text(&cfg.checkout)
            } else {
                cfg.content_repositories
                    .iter()
                    .find(|(r, _)| r == repo)
                    .map(|(_, p)| path_text(p))
                    .unwrap_or_default()
            }
        };
        let deploy_keys = cfg
            .home
            .deploy_keys
            .iter()
            .map(|(repository, alias)| DeployKey {
                repository: repository.clone(),
                alias: alias.clone(),
                checkout: checkout_of(repository),
            })
            .collect();
        let mut checkouts = vec![path_text(&cfg.checkout), path_text(&cfg.worktrees)];
        checkouts.extend(cfg.content_repositories.iter().map(|(_, p)| path_text(p)));
        Values {
            filled: true,
            build: cfg.name.clone(),
            builder: cfg.build_user.clone(),
            driver: cfg.driver_user.clone(),
            home: path_text(&cfg.build_home),
            repositories,
            deploy_keys,
            checkouts,
            staged: path_text(&StatePaths::for_build(cfg).home_next()),
            credentials: cfg.home.credentials.clone(),
            read_only_sources: cfg
                .home
                .read_only_binds
                .iter()
                .map(|(_, source)| path_text(source))
                .collect(),
            base: cfg.base_branch.clone(),
            integration: cfg.integration_branch.clone(),
            area_branch: cfg.areas.branch.clone(),
            runbook: cfg.runbook.clone(),
            issue_title_prefix: cfg.areas.issue_title_prefix.clone(),
            labels: [
                cfg.labels.area.clone(),
                cfg.labels.parent.clone(),
                cfg.labels.built.clone(),
                cfg.labels.needs_decision.clone(),
            ],
            required_checks: cfg.gate.required_checks.clone(),
            owner: cfg.gate.owner.clone(),
            session_account: cfg.gate.session_account.clone(),
            plugins: cfg.plugins.clone(),
            notify: match &cfg.notify {
                Notify::None => Notice::None,
                Notify::Ntfy { topic, server, .. } => Notice::Ntfy {
                    server: server.clone(),
                    topic: topic.clone(),
                },
            },
            claude: vec![install_of(cfg)],
            others_note: None,
        }
    }

    /// The other installed builds' Claude Code versions, after the build's own.
    pub fn add_builds(&mut self, others: &[BuildConfig]) {
        let mut all = std::mem::take(&mut self.claude);
        all.extend(others.iter().map(install_of));
        self.claude = merge_installs(all);
    }

    /// `x` as a word of a command: quoted when filled in, as it is for a placeholder.
    pub fn q(&self, x: &str) -> String {
        if self.filled {
            shell_quote(x)
        } else {
            x.to_string()
        }
    }
}

/// The steps, in order.
pub fn steps(v: &Values) -> Vec<Step> {
    let mut all = vec![server::factoryctl_step(), build::config_step(v)];
    all.extend(server::steps(v));
    all.extend(build::before_caches(v));
    all.push(server::tool_step());
    all.extend(server::caches(v));
    all.push(build::template(v));
    all.extend(github::steps(v));
    all
}

/// Writes the heading, the placeholder note when `v` holds placeholders, then each step, with
/// every control character escaped.
pub fn render(v: &Values, steps: &[Step], out: &mut dyn Write) -> std::io::Result<()> {
    let mut text = String::new();
    text.push_str(&format!(
        "factoryctl setup {}: the one-time steps, in order. Nothing here is run for you.\n",
        v.build
    ));
    if !v.filled {
        text.push('\n');
        text.push_str(PLACEHOLDER_NOTE);
        text.push('\n');
    }
    for (i, step) in steps.iter().enumerate() {
        text.push('\n');
        text.push_str(&format!("{}. {}\n", i + 1, step.title));
        let mut in_block = false;
        for line in &step.lines {
            match line {
                Line::Text(t) => {
                    if in_block {
                        text.push('\n');
                        in_block = false;
                    }
                    text.push_str(&format!("   {t}\n"));
                }
                Line::Command(c) => {
                    if !in_block {
                        text.push('\n');
                        in_block = true;
                    }
                    // A here-document's end is found only at the first column (#146).
                    let indent = if c == "EOF" { "" } else { "      " };
                    text.push_str(&format!("{indent}{c}\n"));
                }
            }
        }
        if in_block {
            text.push('\n');
        }
        match &step.check {
            Check::Rows(rows) => text.push_str(&format!(
                "   Checked by: sudo factoryctl doctor {}: {}.\n",
                v.build,
                rows.join(", ")
            )),
            Check::Not(why) => text.push_str(&format!("   Not checked: {why}.\n")),
        }
    }
    let escaped: String = text
        .split_inclusive('\n')
        .map(|l| match l.strip_suffix('\n') {
            Some(body) => format!("{}\n", escape_controls(body)),
            None => escape_controls(l),
        })
        .collect();
    out.write_all(escaped.as_bytes())
}

/// The text of `setup`, reading the config of `build` from `dir`.
pub fn setup_text_in(dir: &Path, build: Option<&str>) -> Result<String, String> {
    let values = match build {
        None => Values::placeholders(),
        Some(b) => {
            let cfg = config::load_build(dir, b).map_err(|e| {
                format!(
                    "{e}. Run factoryctl setup without a build for the steps with placeholders."
                )
            })?;
            let mut values = Values::from_config(&cfg);
            // Every installed build's version is unpacked (0.4.0, #86); a config that cannot be
            // read is named, and only the versions read are shown.
            match config::load_others(dir, b) {
                Ok(others) => values.add_builds(&others),
                Err(e) => {
                    values.others_note = Some(format!(
                        "Another build's config cannot be read ({e}), so its Claude Code version \
                         is not shown here: correct it, then run factoryctl setup again."
                    ))
                }
            }
            values
        }
    };
    let mut out = Vec::new();
    render(&values, &steps(&values), &mut out).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub fn setup_text(build: Option<&str>) -> Result<String, String> {
    setup_text_in(Path::new(CONFIG_DIR), build)
}

/// Writes `text` to `out`; a failed write is said on `err` (exit 1), never silent.
fn print_text(text: &str, out: &mut dyn Write, err: &mut dyn Write) -> ExitCode {
    match out.write_all(text.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(err, "Cannot write to standard output: {e}");
            ExitCode::from(1)
        }
    }
}

pub fn setup_main(build: Option<String>) -> ExitCode {
    match setup_text(build.as_deref()) {
        Ok(text) => print_text(&text, &mut std::io::stdout(), &mut std::io::stderr()),
        Err(e) => {
            eprintln!("factoryctl setup: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    pub fn fixture_values() -> Values {
        let text = include_str!("../../tests/fixtures/m39.toml");
        let cfg = config::parse_build("m39", text, Path::new("m39.toml")).unwrap();
        Values::from_config(&cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::fixture_values;
    use super::*;

    fn rendered(v: &Values, steps: &[Step]) -> String {
        let mut out = Vec::new();
        render(v, steps, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("No space left on device"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The printed steps name a doc only by its installed path ([`DOCS_DIR`]), never by a bare
    /// `docs/…` path, in both forms; and they do name some, each a file the `.deb` installs.
    #[test]
    fn docs_named_by_installed_path() {
        let by_path = regex::Regex::new(r"(?:^|[^/\w])docs/(?:\d\d-|guard-hook|README)").unwrap();
        for v in [fixture_values(), Values::placeholders()] {
            let text = rendered(&v, &steps(&v));
            if let Some(m) = by_path.find(&text) {
                panic!("a doc named by path, not by URL: {:?}", &text[m.start()..]);
            }
            let named: Vec<&str> = text
                .match_indices(DOCS_DIR)
                .map(|(i, _)| {
                    let rest = &text[i + DOCS_DIR.len()..];
                    let end = rest.find(".md").expect("a .md file after the docs folder");
                    &rest[..end + 3]
                })
                .collect();
            assert!(named.len() >= 5, "{named:?}");
            for f in &named {
                assert!(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("docs")
                        .join(f)
                        .is_file(),
                    "{f} is not one of the docs the .deb installs"
                );
            }
            assert!(text.contains(&doc("07-build-server.md")));
        }
    }

    /// `setup <build>` prints one block per version every installed build names (0.4.0, #86):
    /// the build's own, then the others'. Another config that cannot be read leaves only the
    /// build's own, with a line naming that file.
    #[test]
    fn setup_reads_every_builds_version() {
        let dir = tempfile::tempdir().unwrap();
        let m39 = include_str!("../../tests/fixtures/m39.toml");
        std::fs::write(dir.path().join("m39.toml"), m39).unwrap();
        let par = m39
            .replace("user = \"builder\"", "user = \"builder2\"")
            .replace("user = \"driver\"", "user = \"driver2\"")
            .replace("/home/builder", "/home/builder2")
            .replace("/home/driver", "/home/driver2")
            .replace("Consultologist/Consultologist-Blazor", "Consultologist/par")
            .replace("Consultologist/consultologist-", "Consultologist/par-");
        std::fs::write(dir.path().join("par.toml"), &par).unwrap();
        let text = setup_text_in(dir.path(), Some("m39")).unwrap();
        assert!(
            text.contains("Claude Code 2.1.330, for the builds m39 and par:"),
            "{text}"
        );
        assert_eq!(text.matches("apt-get download claude-code=").count(), 1);
        if cfg!(feature = "test-versions") {
            let stub = par.replace(
                "claude_version = \"2.1.330\"",
                "claude_version = \"0.0.0-test\"",
            );
            std::fs::write(dir.path().join("par.toml"), stub).unwrap();
            let text = setup_text_in(dir.path(), Some("m39")).unwrap();
            assert!(
                text.contains("Claude Code 2.1.330, for the build m39:"),
                "{text}"
            );
            assert!(
                text.contains("Claude Code 0.0.0-test, for the build par:"),
                "{text}"
            );
            assert_eq!(text.matches("apt-get download claude-code=").count(), 2);
        }
        std::fs::write(dir.path().join("par.toml"), "format = 3\n").unwrap();
        let text = setup_text_in(dir.path(), Some("m39")).unwrap();
        assert!(
            text.contains("Claude Code 2.1.330, for the build m39:"),
            "{text}"
        );
        assert!(text.contains("par.toml"), "{text}");
        assert_eq!(text.matches("apt-get download claude-code=").count(), 1);
    }

    #[test]
    fn a_failed_write_to_standard_output_is_said_on_standard_error() {
        let mut err = Vec::new();
        let code = print_text("x", &mut Full, &mut err);
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "Cannot write to standard output: No space left on device\n"
        );
        let mut out = Vec::new();
        assert_eq!(
            print_text("x", &mut out, &mut Vec::new()),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn prose_names_values_unquoted() {
        let mut v = fixture_values();
        v.driver = "d r".to_string();
        v.staged = "/home/d r/staged".to_string();
        for step in steps(&v) {
            for l in &step.lines {
                if let Line::Text(t) = l {
                    assert!(!t.contains("'d r"), "{}: {t}", step.title);
                }
            }
        }
        let text = rendered(&v, &steps(&v));
        assert!(text.contains("As d r (machinectl shell d r@):"), "{text}");
        assert!(
            text.contains("Fill the staged copy at /home/d r/staged, with"),
            "{text}"
        );
    }

    #[test]
    fn placeholders_hold_no_fixture_value() {
        let v = Values::placeholders();
        let text = rendered(&v, &steps(&v));
        for word in [
            "Consultologist",
            "m39",
            "test-topic",
            "/home/builder",
            "u:driver",
            "ntfy.sh",
        ] {
            assert!(!text.contains(word), "{word}");
        }
        assert!(text.contains("<builder>"));
    }

    #[test]
    fn render_layout() {
        let v = fixture_values();
        let step = Step {
            title: s("The accounts"),
            lines: vec![
                Line::Text(s("t")),
                Line::Command(s("sudo x")),
                Line::Command(s("sudo y")),
            ],
            check: Check::Rows(vec!["users"]),
        };
        let want = "factoryctl setup m39: the one-time steps, in order. Nothing here is run for you.\n\n1. The accounts\n   t\n\n      sudo x\n      sudo y\n\n   Checked by: sudo factoryctl doctor m39: users.\n";
        assert_eq!(rendered(&v, &[step]), want);
    }

    #[test]
    fn render_placeholder_note() {
        let v = Values::placeholders();
        let text = rendered(&v, &[]);
        let want = format!(
            "factoryctl setup <build>: the one-time steps, in order. Nothing here is run for you.\n\n{PLACEHOLDER_NOTE}\n"
        );
        assert_eq!(text, want);
        assert!(text.contains("for writing the build's config (step 2)"));
    }

    #[test]
    fn render_escapes_controls() {
        let v = fixture_values();
        let step = Step {
            title: s("T"),
            lines: vec![Line::Command(s("ls '\u{1b}[2J'"))],
            check: Check::Not(s("x")),
        };
        let text = rendered(&v, &[step]);
        assert!(!text.contains('\u{1b}'));
        assert!(text.contains(&escape_controls("\u{1b}")));
    }

    #[test]
    fn from_dir_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m39.toml");
        std::fs::write(&path, "x").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            return;
        }
        let err = setup_text_in(dir.path(), Some("m39")).unwrap_err();
        assert!(err.contains(&path.display().to_string()), "{err}");
    }

    fn all_titles() -> Vec<String> {
        steps(&fixture_values())
            .into_iter()
            .map(|s| s.title)
            .collect()
    }

    /// "auto-update goes off in step N" names the managed settings step, wherever it sits.
    #[test]
    fn auto_update_step_is_the_settings_step() {
        let steps = steps(&fixture_values());
        let n = steps
            .iter()
            .position(|s| s.title == "The managed settings")
            .unwrap()
            + 1;
        let claude = steps
            .iter()
            .find(|s| s.title == "Claude Code, from Anthropic's apt package")
            .unwrap();
        let text: Vec<String> = claude
            .lines
            .iter()
            .map(|l| match l {
                Line::Command(c) | Line::Text(c) => c.clone(),
            })
            .collect();
        assert!(
            text.iter()
                .any(|l| l.contains(&format!("auto-update goes off in step {n}."))),
            "{text:?}"
        );
    }

    #[test]
    fn all_titles_in_order() {
        let want = [
            "factoryctl itself",
            "The build's config",
            "The accounts",
            "The admin's sudo",
            "SSH",
            "Git ignores bare repositories",
            "Claude Code, from Anthropic's apt package",
            "The credentials: tokens and keys",
            "The checkouts, and the driver user's read access",
            "The managed settings",
            "The session units",
            "factoryctl's own settings, and its journal",
            "The template, and its first baseline",
            "GitHub: Consultologist/Consultologist-Blazor",
            "GitHub: Consultologist/consultologist-agents",
            "GitHub: Consultologist/consultologist-package-format",
            "GitHub: Consultologist/consultologist-provenance",
            "Notifications",
            "The runbook",
            "The full check, then the first run",
        ];
        assert_eq!(all_titles(), want);
    }

    /// The names the driver half's rows are reported under: the first argument of every
    /// `pass`, `fail` or `warn` call in the doctor's row modules and a row function's `NAME`
    /// constant or `name` binding (not any string that happens to hold a name), and the lists the root half and `run`'s preflight export.
    fn doctor_row_names() -> std::collections::BTreeSet<String> {
        let calls = regex::Regex::new(
            r#"\b(?:pass|fail|warn|write)\(\s*"([^"]+)"|\b(?:const NAME: &str|let name) = "([^"]+)""#,
        )
        .unwrap();
        let mut names: std::collections::BTreeSet<String> = [
            include_str!("../doctor/local.rs"),
            include_str!("../doctor/service.rs"),
            include_str!("../doctor/github.rs"),
            include_str!("../doctor/remote.rs"),
        ]
        .iter()
        .flat_map(|src| {
            calls.captures_iter(src).filter_map(|c| {
                c.get(1)
                    .or_else(|| c.get(2))
                    .map(|m| m.as_str().to_string())
            })
        })
        .collect();
        names.extend(crate::doctor::root::ROOT_ROWS.iter().map(|r| r.to_string()));
        names.extend(
            crate::driver::READ_ONLY_CHECKS
                .iter()
                .map(|r| r.to_string()),
        );
        names
    }

    /// The config step points at the keys of format 3: a deploy key sits with its repository, and
    /// `[home] deploy_keys` is gone.
    #[test]
    fn config_step_names_deploy_key_with_its_repository() {
        let all = steps(&fixture_values());
        let text: String = all[1]
            .lines
            .iter()
            .filter_map(|l| match l {
                Line::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("deploy_key"), "{text}");
        assert!(!text.contains("[home] deploy_keys"), "{text}");
    }

    /// Several builds installed, one running at a time (0.4.0, #80): before step 2's commands
    /// (the config), the text says so, names the build's own file, and says a config changes only
    /// when no build is running; `doctor`'s `builds` and `builds apart` rows check it.
    #[test]
    fn setup_says_several_builds_one_at_a_time() {
        for (v, file) in [
            (fixture_values(), "/etc/factoryctl/builds/m39.toml"),
            (
                Values::placeholders(),
                "/etc/factoryctl/builds/<build>.toml",
            ),
        ] {
            let all = steps(&v);
            let config = &all[1];
            assert_eq!(config.title, "The build's config");
            let Some(Line::Text(first)) = config.lines.first() else {
                panic!("step 2 starts with no text: {:?}", config.lines);
            };
            for want in [
                "several builds may be installed",
                "one runs at a time",
                file,
                "change a config only when no build is running",
            ] {
                assert!(first.contains(want), "{want:?} not in {first:?}");
            }
            assert!(
                matches!(&config.check, Check::Rows(r) if r.contains(&"builds")
                    && r.contains(&"builds apart")
                    && !r.contains(&"one build")),
                "{:?}",
                config.check
            );
        }
    }

    #[test]
    fn rows_are_doctors_rows() {
        let known = doctor_row_names();
        assert!(known.len() > 20, "too few row names found: {known:?}");
        let mut named = 0;
        let mut missing: Vec<String> = Vec::new();
        for v in [fixture_values(), Values::placeholders()] {
            for step in steps(&v) {
                if let Check::Rows(rows) = &step.check {
                    for r in rows {
                        if !known.contains(*r) {
                            missing.push(format!("{}: {r}", step.title));
                        }
                        named += 1;
                    }
                }
            }
        }
        assert!(missing.is_empty(), "not doctor rows: {missing:?}");
        assert!(named > 20, "only {named} rows were checked");
    }

    fn blocks(steps: &[Step], placeholder: bool) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for step in steps {
            let mut cur: Vec<String> = Vec::new();
            let mut flush = |cur: &mut Vec<String>| {
                if !cur.is_empty() {
                    out.push((step.title.clone(), cur.join("\n")));
                    cur.clear();
                }
            };
            for l in &step.lines {
                match l {
                    Line::Command(c) => cur.push(c.clone()),
                    Line::Text(_) => flush(&mut cur),
                }
            }
            flush(&mut cur);
        }
        // A placeholder: every `<…>` in the placeholders' form; in a filled-in one, only the
        // ones the admin is told to replace (`<admin>`, `<your address>`, `<file>`).
        // No `<` or quote inside, so that a here-document's `<<'EOF'` is left as it is.
        let re = regex::Regex::new(if placeholder {
            "<[^<>'\\n]*>"
        } else {
            "<[A-Za-z][A-Za-z -]*>"
        })
        .unwrap();
        for (_, b) in &mut out {
            *b = re.replace_all(b, "x").into_owned();
        }
        out
    }

    #[test]
    fn every_block_parses() {
        for (v, ph) in [(fixture_values(), false), (Values::placeholders(), true)] {
            for (title, block) in blocks(&steps(&v), ph) {
                let st = std::process::Command::new("/usr/bin/sh")
                    .args(["-n", "-c", &block])
                    .status()
                    .unwrap();
                assert!(st.success(), "{title}:\n{block}");
            }
        }
    }

    #[test]
    fn whose_shell_is_named() {
        const PREFIXES: &[&str] = &[
            "sudo ",
            "echo ",
            "curl ",
            "(type -p wget ",
            "printf ",
            "gh ",
            "{ gh api meta ",
            "ssh-keygen ",
            "gpg ",
            "gpgconf ",
            "unset ",
            "export ",
            "d=",
            "key=",
            "rm ",
            "factoryctl ",
            "sudoedit ",
            "grep ",
            "test ",
            "name=",
            "email=",
            "(umask ",
            "sysctl ",
            "g= ",
            // The admin's own folder for each Claude Code version unpacked (0.4.0, #86).
            "w=",
            "dpkg-deb ",
            "cd ",
        ];
        for v in [fixture_values(), Values::placeholders()] {
            for step in steps(&v) {
                let mut named = false;
                let mut last_as: Option<&str> = None;
                let mut last_text = "";
                // A here-document's lines are a command's input, not commands.
                let mut in_document = false;
                for l in &step.lines {
                    match l {
                        Line::Text(t) => {
                            last_text = t;
                            named = t.starts_with("As ");
                            if named {
                                last_as = Some(t);
                            }
                        }
                        Line::Command(c) if in_document => in_document = c != "EOF",
                        Line::Command(c) => {
                            in_document = c.ends_with("<<'EOF'");
                            assert!(
                                named || PREFIXES.iter().any(|p| c.starts_with(p)),
                                "{}: {c}",
                                step.title
                            );
                            // A `gh api` line runs with the owner's login: under an `As the
                            // owner` line, or (the `gh api meta` line, run in the admin's
                            // shell) right after a line saying gh must be logged in as the owner.
                            if c.contains("gh api ") {
                                let under_owner =
                                    last_as.is_some_and(|a| a.starts_with("As the owner"));
                                let says_owner = last_text.contains("logged in as the owner");
                                assert!(
                                    under_owner || says_owner,
                                    "{}: a gh api line with no owner named: {c}",
                                    step.title
                                );
                            }
                            if c.starts_with("gh auth logout") {
                                let a = last_as.unwrap_or_else(|| {
                                    panic!("{}: logout with no As line", step.title)
                                });
                                assert!(
                                    !a.contains("machinectl"),
                                    "{}: logout in the driver's shell",
                                    step.title
                                );
                                assert!(
                                    a.starts_with("As the owner") || a.starts_with("As the admin"),
                                    "{}: {a}",
                                    step.title
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_driver_block_is_followed_by_the_admin_line() {
        // Every step opening after a step that ends in the driver's shell says whose shell it is.
        for v in [fixture_values(), Values::placeholders()] {
            let all = steps(&v);
            let in_driver = |s: &Step| {
                let mut d = false;
                for l in &s.lines {
                    if let Line::Text(t) = l
                        && t.starts_with("As ")
                    {
                        d = t.contains("machinectl");
                    }
                }
                d
            };
            for w in all.windows(2) {
                if in_driver(&w[0]) {
                    let first_block_line = w[1].lines.iter().find_map(|l| match l {
                        Line::Text(t) if t.starts_with("As ") => Some(t.as_str()),
                        _ => None,
                    });
                    let first_cmd = w[1]
                        .lines
                        .iter()
                        .position(|l| matches!(l, Line::Command(_)));
                    let first_as = w[1]
                        .lines
                        .iter()
                        .position(|l| matches!(l, Line::Text(t) if t.starts_with("As ")));
                    // A step with a command names whose shell it is before the first one; a
                    // step with none has nothing to run, so it needs no such line.
                    if let Some(cmd) = first_cmd {
                        assert!(
                            first_as.is_some_and(|i| i < cmd),
                            "{}: no As line before its first command",
                            w[1].title
                        );
                    }
                    assert!(
                        first_cmd.is_none()
                            || first_block_line.is_some_and(|a| a.starts_with("As the admin")
                                || a.starts_with("As the owner, in the admin's shell")
                                || a.contains("machinectl")),
                        "{}: {first_block_line:?}",
                        w[1].title
                    );
                }
            }
        }
    }

    #[test]
    fn a_placeholder_left_in_a_command_is_told_to_be_replaced() {
        let re = regex::Regex::new("<[A-Za-z][A-Za-z -]*>").unwrap();
        let v = fixture_values();
        for step in steps(&v) {
            let mut last_text = String::new();
            for l in &step.lines {
                match l {
                    Line::Text(t) => {
                        last_text = t.clone();
                    }
                    Line::Command(c) => {
                        let mut found: Vec<&str> = re.find_iter(c).map(|m| m.as_str()).collect();
                        // `<(` and `<&` are not placeholders; the regex needs a name.
                        found.dedup();
                        for ph in found {
                            assert!(
                                last_text.contains("Replace") && last_text.contains(ph),
                                "{}: {ph} in `{c}`, prose: {last_text}",
                                step.title
                            );
                        }
                    }
                }
            }
        }
    }
}

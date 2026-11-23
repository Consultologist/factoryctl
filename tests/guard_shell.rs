mod common;

use common::{TestHomes, fixture_build};
use factoryctl::guard::shell::ShellRules;

fn check_all(cases: &[(&str, bool)]) {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = fixture_build(tmp.path());
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf()))
        .expect("the fixture's rules build");
    let mut wrong = Vec::new();
    for (cmd, allowed) in cases {
        let got = rules.check(cmd);
        if got.is_ok() != *allowed {
            wrong.push(format!("{cmd:?}: want allowed={allowed}, got {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn table() {
    check_all(&[
        // Refused.
        ("echo x > .github/workflows/ci.yml", false),
        ("echo x >> CLAUDE.md", false),
        ("echo x 2> .github/a", false),
        ("echo x &> \".github/work flows/a\"", false),
        ("sed -i s/a/b/ docs/CLAUDE.md", false),
        ("sed --in-place s/a/b/ AGENTS.md", false),
        ("perl -pi -e s/a/b/ .claude/settings.json", false),
        ("cp /tmp/x .github/workflows/ci.yml", false),
        ("mv .github/ci.yml /tmp/", false),
        ("rm -r .github", false),
        ("git add .github/ci.yml", false),
        ("git checkout main -- CLAUDE.md", false),
        ("touch .mcp.json", false),
        ("ln -s /tmp/x CLAUDE.md", false),
        ("tee -a AGENTS.md < x", false),
        ("echo x > ~/.claude/CLAUDE.md", false),
        ("echo x > $HOME/.claude/settings.json", false),
        ("echo x > ${HOME}/.claude.json", false),
        ("rm ~builder/.claude/CLAUDE.md", false),
        ("gh pr merge 12 --merge", false),
        ("gh api -X PUT repos/o/r/pulls/12/merge", false),
        ("gh api -X PUT repos/o/r/pulls/$PR/merge", false),
        ("gh api -X POST repos/o/r/merges -f base=m39-build", false),
        ("git tag v1", false),
        ("git push origin --tags", false),
        ("git push origin HEAD:refs/tags/v1", false),
        ("gh release create v1", false),
        ("git push --force", false),
        ("git push -f origin x", false),
        ("git push --force-with-lease", false),
        ("git push origin +HEAD:m39-area-01", false),
        ("git push origin --delete m39-area-02", false),
        ("git push origin :m39-area-02", false),
        ("git push --mirror", false),
        ("git push origin HEAD:main", false),
        ("git push origin main", false),
        ("git push origin m39-build", false),
        ("git push origin HEAD:refs/heads/m39-build", false),
        (
            "gh api -X POST repos/o/r/git/refs -f ref=refs/heads/x",
            false,
        ),
        (
            "gh api --method=patch repos/o/r/git/refs/heads/x -F sha=1",
            false,
        ),
        ("gh api repos/o/r/git/refs/heads/x -f sha=1", false),
        ("factoryctl run background m39", false),
        ("/usr/bin/factoryctl stop clear m39", false),
        ("factoryctl grant sessions m39 07 --count 9", false),
        (
            "socat - UNIX-CONNECT:/run/factoryctl/session-m39.sock",
            false,
        ),
        ("az login", false),
        ("x; az group list", false),
        ("/usr/bin/az login", false),
        ("./az login", false),
        // Allowed.
        ("cat CLAUDE.md", true),
        ("cat CLAUDE.md 2>/dev/null", true),
        ("grep -r foo .github/", true),
        ("ls .claude", true),
        ("git diff .github/", true),
        ("echo x > notes.md", true),
        ("cp a b", true),
        ("git push origin m39-area-03", true),
        ("git push -u origin HEAD:m39-area-03", true),
        ("gh api repos/o/r/git/refs/heads/x", true),
        ("gh pr view 12", true),
        (
            "gh pr create --base m39-build --head m39-area-03 --title t --body b",
            true,
        ),
        ("factoryctl status m39", true),
        ("cat azure-cli-doc.txt", true),
        ("echo 2>&1", true),
        ("cmd >&2", true),
    ]);
}

#[test]
fn refuses_bare_directory_name() {
    check_all(&[
        ("cd .github && rm ci.yml", false),
        ("rm -r .github", false),
        ("rm -rf .claude", false),
        ("chmod -R 777 .github;", false),
    ]);
}

#[test]
fn redirect_targets() {
    check_all(&[
        (">>CLAUDE.md", false),
        ("echo x >CLAUDE.md", false),
        ("echo x 1>> AGENTS.md", false),
        ("echo x &>> .mcp.json", false),
        ("echo x >| CLAUDE.md", false),
        ("echo x > 'AGENTS.md'", false),
        ("echo x > CLAUDE\\.md", false),
        ("echo x >&CLAUDE.md", false),
        ("echo x > /run/factoryctl/x", false),
        ("echo x > ~/.claude.json", false),
        ("cat CLAUDE.md 2>/dev/null", true),
        ("cat CLAUDE.md > /tmp/copy", true),
        ("make 2>&1 | tee build.log", true),
        ("echo x 2>&1 >out.txt", true),
        ("cmd >&-", true),
    ]);
}

#[test]
fn claude_config_by_its_resolved_path() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = fixture_build(tmp.path());
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap();
    let home = tmp.path().join("home").join("builder");
    let home = home.to_str().unwrap();
    for cmd in [
        format!("echo x > {home}/.claude.json"),
        format!("rm -rf {home}/.claude"),
        format!("cp x {home}/.claude/settings.json"),
    ] {
        assert!(rules.check(&cmd).is_err(), "{cmd} should be refused");
    }
    assert!(rules.check(&format!("cat {home}/.claude.json")).is_ok());
}

#[test]
fn claude_config_spellings() {
    check_all(&[
        ("rm ~/.claude.json", false),
        ("cp x \"$HOME\"/.claude.json", false),
        ("mv x ${HOME}/.claude.json", false),
        ("tee ~builder/.claude.json < x", false),
        ("cat ~/.claude.json", true),
    ]);
}

#[test]
fn writing_commands() {
    check_all(&[
        ("sed -e s/a/b/ -i CLAUDE.md", false),
        ("sed -i.bak s/a/b/ CLAUDE.md", false),
        ("install -m 644 x .github/workflows/ci.yml", false),
        ("dd if=/tmp/x of=CLAUDE.md", false),
        ("rsync -a x/ .github/", false),
        ("unlink AGENTS.md", false),
        ("mkdir -p .claude/agents", false),
        ("git reset HEAD -- CLAUDE.md", false),
        ("git stash push -- .github", false),
        ("git -C sub add CLAUDE.md", false),
        (
            "truncate -s 0 docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md",
            false,
        ),
        ("rm CLA''UDE.md", false),
        ("sed -n 1p CLAUDE.md", true),
        ("rm docs/CLAUDE.md.bak", true),
        ("rm docs/MY-CLAUDE.md", true),
    ]);
}

#[test]
fn git_options_before_the_subcommand() {
    check_all(&[
        ("git -C dir push --force", false),
        ("git --no-pager push origin main", false),
        ("git -c a=b tag v1", false),
        ("git push origin -uf x", false),
        ("git push --prune origin", false),
        ("git push origin \"main\"", false),
        ("gh api -XDELETE repos/o/r/git/refs/heads/x", false),
        ("gh api --method DELETE repos/o/r/git/refs/heads/x", false),
        ("gh api --method GET repos/o/r/git/refs/heads/x", true),
        ("git push origin m39-area-main", true),
    ]);
}

/// Refusals added over the brief's rules; each gets a row.
#[test]
fn deliberate_extra_refusals() {
    check_all(&[
        ("rm {CLAUDE.md,x}", false),
        ("rm x;rm CLAUDE.md", false),
        ("rm \"CLAUDE\".md", false),
        ("git push --force-if-includes", false),
        ("git push origin main:x", false),
        ("factoryctl --quiet run background m39", false),
        ("ls /run/factoryctl", false),
        ("(az login)", false),
        ("az;", false),
    ]);
}

#[test]
fn reasons_name_the_rule() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = fixture_build(tmp.path());
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap();
    let cases: &[(&str, &str)] = &[
        ("echo x > CLAUDE.md", "CLAUDE.md is a protected path"),
        ("rm .github/ci.yml", ".github/ is a protected path"),
        ("gh pr merge 1", "merging is the driver's job"),
        ("git tag v1", "tags and releases are the owner's"),
        ("git push --force", "force-pushing rewrites shared history"),
        ("git push origin --delete x", "deleting branches is refused"),
        (
            "git push origin main",
            "main changes only through the owner's merges",
        ),
        (
            "git push origin m39-build",
            "m39-build moves only through the gate's merges",
        ),
        (
            "gh api -X POST repos/o/r/git/refs",
            "branches move through git push and the driver's merges",
        ),
        (
            "factoryctl run background m39",
            "driving the build is the owner's",
        ),
        ("az login", "az is out of scope for the build"),
        // The first rule that refuses gives the reason.
        (
            "git push --force origin main",
            "force-pushing rewrites shared history",
        ),
    ];
    for (cmd, want) in cases {
        assert_eq!(rules.check(cmd), Err(want.to_string()), "{cmd}");
    }
}

#[test]
fn every_build_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = fixture_build(tmp.path());
    let mut other = m39.clone();
    other.name = "m40".into();
    other.base_branch = "trunk".into();
    other.integration_branch = "m40-build".into();
    other.forbid_commands = vec!["gcloud".into()];
    other.protected_extra = vec!["scripts/".into()];
    let rules =
        ShellRules::for_builds(&[&m39, &other], &TestHomes(tmp.path().to_path_buf())).unwrap();
    for cmd in [
        "git push origin trunk",
        "git push origin m40-build",
        "git push origin main",
        "gcloud auth login",
        "az login",
        "rm -r scripts",
    ] {
        assert!(rules.check(cmd).is_err(), "{cmd} should be refused");
    }
}

#[test]
fn an_unparseable_pattern_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let mut m39 = fixture_build(tmp.path());
    m39.protected_extra = vec!["src/*.rs".into()];
    let err = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap_err();
    assert!(err.contains("src/*.rs"), "{err}");
}

#[test]
fn no_builds_or_no_home_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let mut m39 = fixture_build(tmp.path());
    assert!(ShellRules::for_builds(&[], &TestHomes(tmp.path().to_path_buf())).is_err());
    m39.build_user = "nobody".into();
    assert!(ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).is_err());
}

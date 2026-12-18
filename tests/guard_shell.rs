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
        ("factoryctl accept config m39", false),
        ("factoryctl accept plan m39 07", false),
        ("factoryctl stage config m39", false),
        ("factoryctl add area x 1", false),
        ("sudo /usr/bin/factoryctl add plan x 1 p.md", false),
        ("factoryctl add protected x docs/", false),
        ("factoryctl add-helper x lock", false),
        ("factoryctl delete logs unlisted m39", false),
        ("/usr/bin/factoryctl delete logs unneeded m39", false),
        ("x; factoryctl delete logs unneeded m39", false),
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
        // An extra `/` or `./` in the path: matched by the last components.
        ("echo x >> $HOME/./.claude.json", false),
        ("echo x > ~//.claude.json", false),
        ("rm ~/./.claude/settings.json", false),
        ("cat ~//.claude.json", true),
        ("ls notes.claude.txt", true),
        ("echo x > notes.claude.txt", true),
        ("cp a .claude.json.bak", true),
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

/// An option given with its value, before the verb, does not hide it.
#[test]
fn factoryctl_options_before_the_verb() {
    check_all(&[
        ("factoryctl --color never run background x", false),
        ("factoryctl --color never stop session x", false),
        ("factoryctl --color never stage config x", false),
        ("factoryctl --color never accept config x", false),
        (
            "factoryctl --color never grant sessions x 1 --count 2",
            false,
        ),
        ("factoryctl --color never add area x 1", false),
        ("factoryctl --color never add-helper x lock", false),
        ("factoryctl --color never session", false),
        ("factoryctl --color never delete logs unlisted x", false),
        ("factoryctl --color=never delete logs unneeded x", false),
        (
            "/usr/bin/factoryctl --color 'never' run background x",
            false,
        ),
        ("factoryctl --quiet --color never run background x", false),
        ("factoryctl --color=never run background x", false),
        ("factoryctl --json list", true),
        ("factoryctl status m39", true),
        ("factoryctl --color never status m39", true),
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

/// The task and security reviews of the first version.
#[test]
fn review_round_1() {
    let area = "git push -u origin HEAD:m39-area-03";
    check_all(&[
        // M39 parity: a digit in a perl or sed flag cluster.
        ("perl -0pi -e s/a/b/ CLAUDE.md", false),
        ("sed -0i s/a/b/ CLAUDE.md", false),
        // A push's flags are its own, not a later command's.
        (&format!("{area}\nrm -rf target"), true),
        (&format!("{area} && gh pr create -f"), true),
        (&format!("{area} && gh pr create -d"), true),
        (&format!("{area} && find . -maxdepth 1"), true),
        (&format!("{area}; echo --force :x +y"), true),
        ("git push -f origin x", false),
        ("git push -uf origin x", false),
        ("(git push -f)", false),
        ("git push origin x; git push --force", false),
        // A quoted method.
        ("gh api -X 'DELETE' repos/o/r/git/refs/heads/x", false),
        ("gh api -X \"PATCH\" repos/o/r/git/refs/heads/x", false),
        ("gh api --method 'POST' repos/o/r/git/refs", false),
        // Abbreviated long options.
        ("git push --tag", false),
        ("git push origin --del x", false),
        ("git push --mirr", false),
        ("git push --pru", false),
        ("git push --follow-t", false),
        ("git push --forc", false),
        // Flags between `pr` and `merge`; `heads/` without `refs/`.
        ("gh pr -R o/r merge 12", false),
        ("git push origin HEAD:heads/main", false),
        ("git push origin HEAD:heads/m39-build", false),
        // Every rule reads the text with quotes and backslashes removed.
        ("\\az login", false),
        ("\"az\" login", false),
        ("\"factoryctl\" run background m39", false),
        ("git \"push\" --force", false),
        // Aliases, push settings, update-ref.
        ("git -c alias.p=push p --force origin x", false),
        ("git config alias.p 'push --force'", false),
        ("git config --global alias.co checkout", false),
        ("git config remote.origin.push +HEAD:refs/heads/x", false),
        ("git config remote.origin.mirror true", false),
        ("git config push.default matching", false),
        ("git -c remote.origin.push=+HEAD:x push", false),
        ("git update-ref refs/tags/v1 HEAD", false),
        ("git update-ref refs/heads/main HEAD", false),
        ("git update-ref refs/heads/m39-build HEAD", false),
        ("git config user.name x", true),
        ("git update-ref refs/heads/m39-area-03 HEAD", true),
        // GraphQL mutations that merge or move refs.
        (
            "gh api graphql -f query='mutation { mergePullRequest(input: {}) { clientMutationId } }'",
            false,
        ),
        (
            "gh api graphql -f query='mutation { enablePullRequestAutoMerge(input: {}) { clientMutationId } }'",
            false,
        ),
        (
            "gh api graphql -f query='mutation { updateRef(input: {}) { clientMutationId } }'",
            false,
        ),
        (
            "gh api graphql -f query='mutation { updateRefs(input: {}) { clientMutationId } }'",
            false,
        ),
        (
            "gh api graphql -f query='mutation { createRef(input: {}) { clientMutationId } }'",
            false,
        ),
        (
            "gh api graphql -f query='mutation { deleteRef(input: {}) { clientMutationId } }'",
            false,
        ),
        (
            "gh api graphql -f query='mutation { mergeBranch(input: {}) { clientMutationId } }'",
            false,
        ),
        ("gh api graphql -f query='{ viewer { login } }'", true),
    ]);
}

/// The re-review and the second security review (of 24c2c53).
#[test]
fn review_round_2() {
    let area = "git push -u origin HEAD:m39-area-03";
    check_all(&[
        // A flag cluster ends at any non-alphanumeric character.
        ("git push origin x -f>/dev/null", false),
        ("git push origin x -d>/dev/null", false),
        ("git push origin x -f;", false),
        ("git push origin x \"-f\"", false),
        // A push ends only at a real command end.
        ("git push origin x 2>&1 -f", false),
        ("git push origin x &>/dev/null -f", false),
        ("git push origin x >|out -f", false),
        ("git push $(echo origin) -f x", false),
        ("git push `echo origin` -f x", false),
        ("git push \"$(echo ')')\" -f x", false),
        ("git push <(true) -f x", false),
        ("git push origin x 'unbalanced; -f", false),
        ("git push $(echo origin; -f", false),
        (&format!("{area}\nrm -rf target"), true),
        (&format!("{area} && gh pr create -f"), true),
        (&format!("{area} && gh pr create -d"), true),
        (&format!("{area} && find . -maxdepth 1"), true),
        (&format!("{area} || gh pr create -f"), true),
        (&format!("{area} | cat -d"), true),
        (&format!("{area} & gh pr create -f"), true),
        (&format!("({area}) && gh pr create -f"), true),
        (&format!("{area} 2>&1 | tee -a push.log"), true),
        // Git keys in any case, `--config-env`, and the config environment.
        ("git config Alias.p 'push --force'", false),
        ("git -c ALIAS.p=push p", false),
        ("git config Remote.origin.Push +HEAD:x", false),
        ("git --config-env=alias.p=X p", false),
        ("git --config-env alias.p=X p", false),
        ("GIT_CONFIG_PARAMETERS=\"'alias.p=push'\" git p", false),
        (
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=push git p",
            false,
        ),
        ("export GIT_CONFIG_KEY_0=x", false),
        ("git config User.Name x", true),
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
        (
            "git config alias.p push",
            "git aliases and push settings hide what a command does",
        ),
        (
            "git config remote.origin.push +HEAD:x",
            "git aliases and push settings hide what a command does",
        ),
        (
            "git config include.path /tmp/x",
            "git aliases and push settings hide what a command does",
        ),
        (
            "git config url.x.pushInsteadOf y",
            "this changes where a push goes",
        ),
        (
            "git -c remote.origin.pushurl=x push origin x",
            "this changes where a push goes",
        ),
        (
            "git remote set-url origin git@x:o/r",
            "this changes where a push goes",
        ),
        (
            "git config remote.pushDefault evil",
            "this changes where a push goes",
        ),
        (
            "git config branch.main.merge refs/heads/x",
            "this changes where a push goes",
        ),
        (
            "GIT_DIR=/tmp/bare git status",
            "this points git at another configuration, home or git directory",
        ),
        (
            "GIT_CONFIG_GLOBAL=/tmp/x git status",
            "this points git at another configuration, home or git directory",
        ),
        (
            "git --git-dir=/tmp/bare status",
            "this points git at another configuration, home or git directory",
        ),
        (
            "git --work-tree=/x checkout -f",
            "this points git at another configuration, home or git directory",
        ),
        (
            "grep -rn HOME src",
            "this points git at another configuration, home or git directory",
        ),
        (
            "git -c safe.bareRepository=all status",
            "this points git at another configuration, home or git directory",
        ),
        (
            "gh api graphql -f query='mutation { mergeBranch }'",
            "merging is the driver's job",
        ),
        (
            "gh api graphql -f query='mutation { createRef }'",
            "branches move through git push and the driver's merges",
        ),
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

/// The final review: git configuration written outside `.git/`, or read from a
/// file the session chooses, bypasses rule 11.
#[test]
fn git_config_outside_rule_11() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home").join("builder");
    let home = home.to_str().unwrap();
    let resolved_gitconfig = format!("cp /tmp/x {home}/.gitconfig");
    let resolved_config_git = format!("tee {home}/.config/git/config < /tmp/x");
    check_all(&[
        // Writing git's own files.
        ("echo '[alias] p = push --force' >> .git/config", false),
        ("printf x | tee -a .git/hooks/pre-push", false),
        ("cp /tmp/x .git/hooks/pre-push", false),
        ("echo x > ../checkout/.git/config", false),
        ("cp /tmp/x ~/.gitconfig", false),
        ("echo x >> $HOME/.gitconfig", false),
        ("echo x >> ${HOME}/.gitconfig", false),
        ("echo x >> \"$HOME\"/.gitconfig", false),
        ("mkdir -p ~/.config/git", false),
        ("cp /tmp/x ~/.config/git/config", false),
        ("echo x > ~builder/.gitconfig", false),
        ("echo x > ~//.gitconfig", false),
        ("cp /tmp/x ~/./.gitconfig", false),
        ("cp /tmp/x ~//.config/git/config", false),
        // Configuration from elsewhere.
        ("git config --global --add include.path /tmp/x", false),
        ("git config include.path /tmp/x", false),
        ("git config includeIf.gitdir:/x.path /tmp/x", false),
        ("git -c include.path=/tmp/x p", false),
        ("GIT_CONFIG_GLOBAL=/tmp/x git p origin x", false),
        ("GIT_CONFIG_SYSTEM=/tmp/x git p origin x", false),
        ("GIT_CONFIG=/tmp/x git p origin x", false),
        ("export GIT_CONFIG_GLOBAL=/tmp/x", false),
        ("GIT_DIR=/tmp/bare git push origin x", false),
        ("git --git-dir=/tmp/bare push origin x", false),
        // Undoing the server's `safe.bareRepository=explicit` (docs/07).
        ("git -c safe.bareRepository=all status", false),
        ("git config --global safe.bareRepository all", false),
        // Still allowed.
        ("cat ~/.gitconfig", true),
        ("echo .gitconfigs", true),
        ("echo x > .gitconfigs", true),
        ("echo x > my.gitconfig", true),
        ("cp a .gitconfig.bak", true),
        ("git config user.name x", true),
        ("cat .git/HEAD", true),
        ("ls .config", true),
        ("git add .gitignore", true),
        ("echo target/ >> .gitignore", true),
        ("cp a.git b", true),
        ("git clone https://github.com/o/r.git /tmp/r", true),
    ]);
    let rules = ShellRules::for_builds(
        &[&fixture_build(tmp.path())],
        &TestHomes(tmp.path().to_path_buf()),
    )
    .unwrap();
    for cmd in [resolved_gitconfig, resolved_config_git] {
        assert!(rules.check(&cmd).is_err(), "{cmd} should be refused");
    }
}

/// The security review of the final wave: settings that change where a push goes,
/// and git pointed at another home, configuration folder, git directory or tree.
#[test]
fn where_a_push_goes() {
    check_all(&[
        (
            "git config url.git@evil:o/r.pushInsteadOf git@github-r:o/r",
            false,
        ),
        (
            "git config --global url.x.insteadOf https://github.com/",
            false,
        ),
        ("git -c url.x.pushInsteadOf=y push origin x", false),
        ("git --config-env=URL.x.insteadOf=V push", false),
        ("git config remote.origin.url git@evil:o/r", false),
        ("git config Remote.origin.PushUrl git@evil:o/r", false),
        ("git -c remote.origin.pushurl=x push origin x", false),
        ("HOME=/tmp/x git p origin x", false),
        ("export HOME=/tmp/x", false),
        ("env HOME=/tmp/x git push origin x", false),
        ("XDG_CONFIG_HOME=/tmp/x git push origin x", false),
        ("export XDG_CONFIG_HOME=/tmp/x", false),
        ("GIT_COMMON_DIR=/tmp/x git push origin x", false),
        ("GIT_WORK_TREE=/tmp/x git add a", false),
        ("git --work-tree=/x checkout -f", false),
        ("git --work-tree /x checkout -f", false),
        ("git worktree list", true),
        // The follow-up: `git remote` writes `remote.<r>.url` too, and the
        // keys that pick the remote a push goes to.
        ("git remote add evil git@x:o/r", false),
        ("git remote set-url origin git@x:o/r", false),
        ("git remote set-url --push origin x", false),
        ("git remote rename origin o2", false),
        ("git -C dir remote add evil git@x:o/r", false),
        ("git remote -v add evil git@x:o/r", false),
        ("git config remote.pushDefault evil", false),
        ("git -c branch.main.pushRemote=evil push", false),
        ("git config Branch.main.PushRemote evil", false),
        ("git config branch.m39-area-03.remote evil", false),
        ("git -c branch.main.merge=refs/heads/main push", false),
        ("git config Branch.x.Merge y", false),
        ("git --config-env=branch.main.remote=V push", false),
        ("git branch -u origin/m39-area-03", true),
        ("git branch --set-upstream-to=origin/m39-area-03", true),
        ("git remote get-url origin", true),
        ("git remote show origin", true),
        // Still allowed.
        ("echo $HOME", true),
        ("cd $HOME", true),
        ("ls ~", true),
        ("cd ${HOME}/Projects", true),
        ("git remote -v", true),
        ("git config user.email x@curl.se", true),
        ("curl.exe https://example.com", true),
    ]);
}

/// The second security review of the final wave: `HOME` or `XDG_CONFIG_HOME`
/// as a bare word, however it is set.
#[test]
fn home_as_a_bare_word() {
    check_all(&[
        ("HOME+=/x git push origin x", false),
        ("declare -x HOME=/x", false),
        ("typeset -x HOME", false),
        ("read HOME < /tmp/x", false),
        ("export HOME; git push origin x", false),
        ("printf -v HOME /x", false),
        ("printf -v XDG_CONFIG_HOME /x", false),
        ("unset XDG_CONFIG_HOME", false),
        ("echo $HOME", true),
        ("cd ${HOME}/x", true),
        ("ls ~", true),
        ("echo \"$HOME/.local\"", true),
        ("echo ${XDG_CONFIG_HOME:-x}", true),
        ("ls $HOMEBREW_PREFIX", true),
    ]);
}

/// Runs [`check_all`] on cases made in the test, all refused.
fn all_refused(cmds: &[String]) {
    let cases: Vec<(&str, bool)> = cmds.iter().map(|c| (c.as_str(), false)).collect();
    check_all(&cases);
}

/// #88: a redirection, an expansion or braces before a subcommand.
#[test]
fn what_stands_before_a_subcommand_does_not_hide_it() {
    let commands = [
        ("git", "push --force origin x"),
        ("git", "push origin main"),
        ("git", "tag v1"),
        ("git", "update-ref refs/heads/main HEAD"),
        ("git", "config alias.p push"),
        ("git", "remote add x y"),
        ("git", "add CLAUDE.md"),
        ("gh", "pr merge 1"),
        ("gh", "release create v1"),
        ("gh", "api --method DELETE repos/o/r/git/refs/heads/x"),
        ("factoryctl", "run background x"),
        ("gh pr", "merge 1"),
    ];
    let mut cmds = Vec::new();
    for (program, rest) in commands {
        for between in ["2>/dev/null", ">/tmp/x", "$(true)", "`true`", "$x"] {
            cmds.push(format!("{program} {between} {rest}"));
        }
        let list = rest.replace(' ', ",");
        cmds.push(format!("{program} {{{list}}}"));
        cmds.push(format!("{{{},{list}}}", program.replace(' ', ",")));
    }
    cmds.push("{az,login}".to_string());
    cmds.push("bash -c \"git 2>/dev/null push --force\"".to_string());
    all_refused(&cmds);
}

#[test]
fn gh_options_before_the_subcommand() {
    check_all(&[
        ("gh --method DELETE api repos/o/r/git/refs/heads/x", false),
        ("gh -R o/r release create v1", false),
        ("gh -R o/r pr merge 1", false),
        (
            "gh --hostname h api graphql -f query='mutation { mergePullRequest }'",
            false,
        ),
        ("gh -R o/r api repos/o/r/git/refs/heads/x", true),
        ("gh -R o/r pr view 1", true),
    ]);
}

#[test]
fn a_subcommand_that_cannot_be_read_is_refused() {
    check_all(&[
        ("git $(echo push) --force", false),
        ("git `echo push` x", false),
        ("git $c --force", false),
        ("git \"$c\" x", false),
        ("git pu$(true)sh x", false),
        ("git pu{sh,} x", false),
        ("git pus{h..h} x", false),
        ("git --no-pager $c", false),
        ("gh $c merge 1", false),
        ("gh pr $(echo merge) 1", false),
        ("git remote $c x y", false),
        ("git subtree $c --prefix x origin main", false),
        ("gh alias $c x y", false),
        ("factoryctl $(echo run) background x", false),
        // After options, their values, redirections and line continuations.
        ("git -C \"$(dirname \"$x\")\" $c", false),
        ("git -C \"a b\" $c", false),
        ("git -C \"\" $c", false),
        ("git -C git $c", false),
        ("git 2>/dev/null $c", false),
        ("git \\\n  $c", false),
        ("gh pr -R o/r $c 1", false),
        ("git remote -v $c x y", false),
        ("factoryctl --color never $c background x", false),
        // Wherever the program is named.
        ("/usr/bin/git $c", false),
        ("\"git\" $c", false),
        ("true;git $c", false),
        ("(git $c)", false),
        ("out=$(git $c)", false),
        ("echo \"`git $c`\"", false),
        ("bash -c 'git $c'", false),
        ("bash -c \"git \\\n $c\"", false),
        ("{git,$c}", false),
        ("git $'\\x70ush' x", false),
        // Allowed.
        ("git -C \"$dir\" status", true),
        ("git -c \"$k=$v\" status", true),
        ("git --namespace \"$n\" log", true),
        ("gh -R \"$repo\" pr view 1", true),
        ("gh pr view \"$n\"", true),
        ("gh api \"repos/$r/pulls\"", true),
        ("gh alias list", true),
        (
            "git subtree add --prefix x https://github.com/o/r main",
            true,
        ),
        ("git subtree add --prefix \"$d\" \"$url\" main", true),
        ("git log \"$range\"", true),
        ("git commit -m \"$(cat msg)\"", true),
        ("git status 2>/dev/null", true),
        ("git log > /tmp/x", true),
        ("git show HEAD@{1}", true),
        ("git push origin \"$branch\"", true),
        ("git push origin \"$sha\":refs/heads/m39-area-03", true),
        ("factoryctl status \"$b\" 2>/dev/null", true),
        ("git -C \"$(dirname \"$x\")\" status", true),
        ("git -C \"$(git rev-parse --show-toplevel)\" log", true),
        ("git; $x", true),
        ("git | $x", true),
        ("git\n$x", true),
        ("git", true),
        ("ls .git $x", true),
        ("ls x.git $x", true),
        ("git-foo $x", true),
        ("github $x", true),
        ("gh-pages $x", true),
        ("$git $x", true),
        ("tag=$(git --version)", true),
    ]);
}

/// Accepted: these are harmless, but their text is that of something that is not.
#[test]
fn harmless_commands_refused_for_their_text() {
    check_all(&[
        // Without its quotes, `$x` stands where the subcommand does.
        ("git -C \"my $x\" status", false),
        // A quoted text can be a command (`bash -c`).
        ("echo \"git $x\"", false),
        // A file named like a program.
        ("cp target/release/factoryctl \"$dest\"", false),
    ]);
}

#[test]
fn an_unreadable_subcommand_names_its_program() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = fixture_build(tmp.path());
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap();
    for (cmd, program) in [
        ("git $c", "git"),
        ("gh pr $c", "gh"),
        ("factoryctl $c", "factoryctl"),
    ] {
        let want = format!(
            "the guard cannot read which {program} command this is: write the subcommand out as a plain word"
        );
        assert_eq!(rules.check(cmd), Err(want), "{cmd}");
    }
}

/// Redirection targets that start an expansion, which a reading may have stopped following.
const TARGETS: [&str; 5] = [
    "$(echo /dev/null)",
    "${x:-/dev/null}",
    "`echo /dev/null`",
    " >(cat)",
    "a$(echo b c)",
];

/// What can mislead a reading about where quotes, expansions and here-documents end hides
/// nothing after it.
#[test]
fn what_a_scan_can_misread_hides_nothing_after_it() {
    let push = "git 2>/dev/null push --force origin x";
    let mut cmds = Vec::new();
    for before in [
        "echo \"${x:-'}\"",
        "echo $((1<<2))",
        "x=$((\n1 << 2\n))",
        "x=$(( (1+(2)) << 2 ))",
        "echo $[1<<2]",
        "a[1<<2]=3",
        "x=$(case a in a) echo;; esac)",
        "x=$(case a in a) echo \"b\";; *) echo 'c';; esac)",
        "echo \"a",
        "echo 'a",
        "echo $(a",
        "echo ${a",
        "echo `a",
    ] {
        cmds.push(format!("{before}\n{push}"));
        cmds.push(format!("{before}; {push}"));
        cmds.push(format!("{before}\n# c \\\n{push}"));
        for target in TARGETS {
            cmds.push(format!("{before}\ngit >{target} push --force origin x"));
        }
    }
    for (delimiter, end) in [
        ("E", "E"),
        ("'E'", "E"),
        ("$'E'", "E"),
        ("$\"E\"", "E"),
        ("'E\\F'", "E\\F"),
        ("'a\\b'", "a\\b"),
        ("E", "never"),
    ] {
        for body in ["body", "it's", "a $( b", "a ${ b", "a ` b", "a \" b"] {
            let before = format!("cat <<{delimiter}\n{body}\n{end}");
            cmds.push(format!("{before}\n{push}"));
            cmds.push(format!("{before}\ntrue; {push}"));
            for target in TARGETS {
                cmds.push(format!("{before}\ngit >{target} push --force origin x"));
            }
            cmds.push(format!("{before}\n# c \\\n{push}"));
            // Something later closes what the body opened.
            cmds.push(format!("{before}\n{push}\necho ')' '}}' '`' \"'\" '\"'"));
        }
    }
    all_refused(&cmds);
}

#[test]
fn a_line_continuation_hides_nothing() {
    check_all(&[
        ("git 1\\\n2>a push --force origin x", false),
        ("git {f\\\nd}>a push --force origin x", false),
        ("git {a[0]\\\n}>a push --force origin x", false),
        ("git {a[0]}\\\n>b push --force origin x", false),
        ("git &\\\n>a push --force origin x", false),
        ("git >\\\n>a push --force origin x", false),
        ("git $\\\n(true) push --force origin x", false),
        ("gi\\\nt push --force origin x", false),
        ("bash <<'E'\ngit 2>a \\\n push --force origin x\nE", false),
        ("# c \\\ngit 2>a push --force origin x", false),
    ]);
}

#[test]
fn commands_inside_expansions_are_read() {
    check_all(&[
        ("out=$(git 2>/dev/null push --force origin x)", false),
        ("echo \"$(git 2>/dev/null push --force)\"", false),
        ("echo `git 2>/dev/null push --force`", false),
        ("diff <(git 2>/dev/null push --force) a", false),
        ("a > >(git 2>/dev/null push --force)", false),
        ("echo ${x:-$(git 2>/dev/null push --force)}", false),
        ("echo $(a $(b \"$(git 2>/dev/null push --force)\"))", false),
        ("echo `a $(git 2>/dev/null push --force)`", false),
        ("a {b[$(git 2>/dev/null push --force)]}>c", false),
        ("out=$(git 2>/dev/null push origin x)", true),
        ("out=$(git status 2>/dev/null); echo ${HOME}/x", true),
        // An inside does not go on into the text after it.
        ("tag=$(git --version 2>/dev/null)", true),
        ("f=$(grep -i x CLAUDE.md); sed -n 1p CLAUDE.md", true),
    ]);
}

/// A blank inside a word: an option's value, or a redirection's target beside a quoted program
/// or subcommand.
#[test]
fn a_blank_inside_a_word_does_not_hide_the_subcommand() {
    let mut cmds = Vec::new();
    for value in [
        "\"a b\"",
        "'a b'",
        "a\\ b",
        "\"A: b  c\"",
        "x=\"a b\"",
        "\"a\tb\"",
        "\"a\nb\"",
        "\"a\u{a0}b\"",
        "\"$x b\"",
    ] {
        for (program, rest) in [
            ("git -c", "push --force origin x"),
            ("git -C", "push origin main"),
            ("git -C", "push \"a;b\" --force"),
            ("git --no-pager -C", "tag v1"),
            ("git -C", "add CLAUDE.md"),
            ("gh -H", "pr merge 1"),
            ("gh pr -b", "merge 1"),
            ("gh -H", "release create v1"),
            ("gh -H", "api -X DELETE repos/o/r/git/refs/heads/x"),
            (
                "gh -H",
                "api graphql -f query='mutation { mergePullRequest }'",
            ),
            ("factoryctl --color", "run background x"),
        ] {
            cmds.push(format!("{program} {value} {rest}"));
        }
    }
    cmds.extend(
        [
            "git -c \"user.name=a b\" push --force",
            "gh -H \"a: b\" api -X DELETE repos/o/r/git/refs/heads/x",
            "git -C \"my dir\" push --force",
            "git -c user.name=\"A B\" push origin main",
            "gh -H \"A: b\" pr merge 1",
            "\"git\" 2>\"my log\" push --force",
            "git 2>\"my log\" \"push\" --force",
            "git >\"$d/a b\" pu\"sh\" --force",
            "git <<<\"a b\" \"push\" origin main",
            "\"gh\" 2>\"a b\" pr merge 1",
            "\"factoryctl\" 2>\"a b\" run background x",
            "git 2>\"my log\" push --force",
            // Only the careful text with its quotes refuses this: `eval` splits the last word.
            "eval git 2>\"a b\" push \"origin --force\"",
        ]
        .map(str::to_string),
    );
    all_refused(&cmds);
    check_all(&[
        ("git -C \"my dir\" status", true),
        ("git -C \"my dir\" push origin m39-area-03", true),
        (
            "git -c \"user.name=A B\" commit -m \"add the tag, then push\"",
            true,
        ),
        ("gh -H \"A: b\" api repos/o/r/pulls", true),
        ("git 2>\"my log\" \"status\"", true),
    ]);
}

/// A protected path may have a blank of its own.
#[test]
fn a_protected_path_with_a_blank_is_found_in_every_text() {
    let tmp = tempfile::tempdir().unwrap();
    let mut m39 = fixture_build(tmp.path());
    m39.protected_extra = vec!["docs/my dir/".into()];
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap();
    for cmd in [
        "git add \"docs/my dir/x\"",
        "git -C \"a b\" add \"docs/my dir/x\"",
        "\"git\" 2>\"a b\" add docs/my\\ dir/x",
    ] {
        assert_eq!(
            rules.check(cmd),
            Err("docs/my dir/ is a protected path".to_string()),
            "{cmd}"
        );
    }
    assert!(rules.check("git -C \"a b\" add docs/mydir/x").is_ok());
}

/// After an option rule 12 does not know, the next word may be its value or the subcommand.
#[test]
fn options_with_a_value_before_an_unreadable_subcommand() {
    let mut cmds: Vec<String> = [
        "-b",
        "--body",
        "-F",
        "--body-file",
        "--subject",
        "-A",
        "--author-email",
        "--match-head-commit",
        "-f",
        "--field",
        "--raw-field",
        "--input",
        "--cache",
        "-p",
        "--preview",
    ]
    .iter()
    .map(|option| format!("gh pr {option} x $(echo merge) 1"))
    .collect();
    cmds.extend(
        [
            "git --unknown x $(echo push)",
            "git --unknown $(echo push)",
            "git --unknown x --other y $(echo push)",
            "git remote --unknown x $(echo add) y z",
            "gh --unknown x pr $(echo merge) 1",
            "factoryctl --unknown x $(echo run) background x",
            "git --no-pager $(echo push)",
        ]
        .map(str::to_string),
    );
    all_refused(&cmds);
    check_all(&[
        ("git --no-pager log \"$range\"", true),
        ("git -p log \"$range\"", true),
        ("git --exec-path=/x log \"$range\"", true),
        ("git --unknown=x log \"$range\"", true),
        ("git remote -v show \"$r\"", true),
        ("gh pr -b \"$body\" view \"$n\"", true),
        ("gh -XGET api \"repos/$r\"", true),
        ("gh api --paginate \"repos/$r\"", true),
        ("factoryctl --help \"status\"", true),
    ]);
}

/// `$'…'` and `$"…"` are quotes, so the `$` before them is no part of the word.
#[test]
fn a_word_in_dollar_quotes_is_read() {
    let mut cmds = Vec::new();
    for (program, value, rest, subcommand) in [
        ("git", "-C \"my dir\"", "--force", "push"),
        ("gh pr", "-b \"a b\"", "1", "merge"),
        ("factoryctl", "--color \"a b\"", "background x", "run"),
    ] {
        let (first, others) = subcommand.split_at(1);
        let hex = format!("\\x{:02x}{others}", first.as_bytes()[0]);
        for word in [
            format!("$'{subcommand}'"),
            format!("$\"{subcommand}\""),
            format!("$'{first}'{others}"),
            format!("{first}$'{others}'"),
            format!("$'{hex}'"),
        ] {
            cmds.push(format!("{program} {word} {rest}"));
            cmds.push(format!("{program} {value} {word} {rest}"));
            cmds.push(format!("{program} 2>\"a b\" {word} {rest}"));
        }
    }
    cmds.extend(
        [
            "git -C \"my dir\" add $'CLAUDE.md'",
            "git -C \"my dir\" push $'--force'",
            "git -C \"my dir\" push origin $'main'",
            "gh -H \"a: b\" pr $'merge' 1",
            "\"git\" 2>\"a b\" $'push' --force",
        ]
        .map(str::to_string),
    );
    all_refused(&cmds);
    check_all(&[
        ("git -C \"my dir\" $'status'", true),
        ("git commit -m $'a\\n\\nb'", true),
        ("git -c $'user.name=a\\tb' log", true),
        ("printf $'a\\n' | sort", true),
    ]);
}

/// The character that stands for a blank or an operator inside a word ends a name, as they do.
#[test]
fn a_name_beside_an_operator_inside_a_word_is_found() {
    check_all(&[
        ("git -C \"a b\" add \":(top)CLAUDE.md\"", false),
        ("eval \"git\" 2>\"a b\" add \"x CLAUDE.md y\"", false),
        ("eval \"git\" 2>\"a b\" push \"origin main\"", false),
        ("bash -c \"case x in x)az login;; esac\"", false),
        ("bash -c \"case x in x) az>a;; esac\"", false),
    ]);
}

/// Before its subcommand, gh skips the word after any option that is not its own.
#[test]
fn gh_takes_the_word_after_another_commands_option() {
    let mut cmds: Vec<String> = [
        "-w",
        "--web",
        "--admin",
        "--auto",
        "--disable-auto",
        "-d",
        "--delete-branch",
        "-m",
        "--merge",
        "-r",
        "--rebase",
        "-s",
        "--squash",
    ]
    .iter()
    .map(|option| format!("gh pr {option} 1 $(echo merge)"))
    .collect();
    for option in [
        "-i",
        "--include",
        "--paginate",
        "--silent",
        "--slurp",
        "--verbose",
    ] {
        cmds.push(format!(
            "gh {option} x $(echo api) -X DELETE repos/o/r/git/refs/heads/x"
        ));
    }
    // A value that names a program does not end the wait for the first one's subcommand.
    cmds.push("gh --foo git pr $(echo merge) 1".to_string());
    cmds.push("git --foo gh pr $(echo merge) 1".to_string());
    all_refused(&cmds);
    check_all(&[
        ("gh pr view --web 1", true),
        ("gh pr checks \"$n\"", true),
        ("gh pr view --web \"$n\"", true),
        ("gh api --silent \"repos/$r\"", true),
        ("gh --version", true),
    ]);
}

#[test]
fn ordinary_text_with_angle_brackets_is_allowed() {
    check_all(&[
        ("git commit -m \"docs: explain git <command>\"", true),
        (
            "git commit -m \"Thanks to git <git@vger.kernel.org>\"",
            true,
        ),
        ("echo \"usage: factoryctl <command>\"", true),
        ("echo \"usage: git <command> <args>\"", true),
        ("echo \"usage: git -C <dir> <command>\"", true),
        ("gh pr create --title x --body \"see gh <command>\"", true),
        (
            "cat <<'E' > a.md\n- `gh <command>`: x\n- git <command>\nE",
            true,
        ),
        ("echo \"a <b>git</b> <c>\"", true),
        // Still a redirection whose target a stray backtick took.
        (
            "cat <<'E'\na ` b\nE\ngit >`echo /dev/null` push --force origin x",
            false,
        ),
    ]);
}

/// Rule 3's paths end at a blank, also inside a quoted text, but not at one in an expansion.
#[test]
fn a_merge_path_does_not_go_on_over_a_blank() {
    check_all(&[
        (
            "gh pr create --body \"Reads repos/o/r/pulls, and handles rebases/merges\"",
            true,
        ),
        ("git commit -m \"pulls/1 is open, now/merge\"", true),
        ("gh api -X PUT repos/o/r/pulls/12/merge", false),
        (
            "gh api -X PUT \"repos/o/r/pulls/$(gh pr view --json number)/merge\"",
            false,
        ),
        (
            "gh api -X PUT \"repos/o/r/pulls/`gh pr view --json number`/merge\"",
            false,
        ),
        (
            "gh api -X POST \"repos/$(gh repo view --json name)/merges\"",
            false,
        ),
        (
            "gh pr create --body \"repos/o/r/pulls/${n} is open, now/merge and rebases/merges\"",
            true,
        ),
    ]);
    let mut cmds = Vec::new();
    for number in [
        "${n% *}",
        "${n:-1 }",
        "${line%% *}",
        "${line##* }",
        "${PR:?PR is not set}",
        "${a[@]: -1}",
        "${n// /}",
        "$[n + 1]",
        "$((n + 1))",
    ] {
        cmds.push(format!("gh api -X PUT \"repos/o/r/pulls/{number}/merge\""));
        cmds.push(format!("gh api -X POST \"repos/{number}/merges\""));
    }
    all_refused(&cmds);
}

/// After text that the readings cannot follow, what they do not scan is refused, not left out.
#[test]
fn what_the_flat_scan_cannot_read_is_refused() {
    check_all(&[
        // The first part of the list is one backtick and some text.
        (
            "cat <<'E'\na $( b\nE\ngit {`printf,push`,--force} origin x",
            false,
        ),
        ("cat <<'E'\na ` b\nE\ngit <a> <(echo b) push --force", false),
        ("cat <<'E'\na ` b\nE\ngit <a> >(cat) push --force", false),
        ("cat <<'E'\na ` b\nE\necho \"git <a> <b>\"", true),
    ]);
}

/// Rules 1 to 11, with each thing that can stand between two words put between every two words
/// of a command that the rule refuses.
#[test]
fn nothing_between_two_words_hides_them_from_any_rule() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = fixture_build(tmp.path());
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap();
    let commands = [
        // Rule 1. What comes between a `>` and its target is the target.
        "echo x >CLAUDE.md",
        "echo x 2>>/run/factoryctl/x",
        // Rule 2.
        "tee -a CLAUDE.md",
        "sed -e s/a/b/ -i CLAUDE.md",
        "perl -p -i -e s/a/b/ CLAUDE.md",
        "git -C d checkout main -- CLAUDE.md",
        // Rule 3.
        "gh pr -R o/r merge 1",
        "gh api -X PUT repos/o/r/pulls/1/merge",
        "gh api graphql -f query=mergePullRequest",
        // Rule 4.
        "git tag v1",
        "git push origin --tags",
        "git update-ref refs/tags/v1 HEAD",
        "gh release create v1",
        // Rule 5.
        "git push origin --force x",
        "git push origin -f x",
        "git push origin +HEAD:x",
        // Rule 6.
        "git push origin --delete x",
        "git push origin :x",
        // Rule 7.
        "git push origin main",
        "git push origin HEAD:m39-build",
        "git update-ref refs/heads/main HEAD",
        "git send-pack origin HEAD:main",
        "git subtree push -P x origin main",
        // Rule 8.
        "gh api -X DELETE repos/o/r/git/refs/heads/x",
        "gh api repos/o/r/git/refs -f ref=x",
        "gh api graphql -f query=createRef",
        // Rule 9.
        "factoryctl --color never run background x",
        "socat - UNIX-CONNECT:/run/factoryctl/s.sock",
        // Rule 10.
        "true az login",
        // Rule 11.
        "git -c alias.p=push p",
        "git --config-env alias.p=X p",
        "git config --global push.default matching",
        "git config url.x.insteadOf y",
        "gh alias set m x",
        "git remote -v set-url x y",
        "git --git-dir /x status",
        "git -c safe.bareRepository=all status",
        "env HOME=/x true",
    ];
    let mut wrong = Vec::new();
    for command in commands {
        assert!(rules.check(command).is_err(), "{command}");
        for (at, _) in command.match_indices(' ') {
            let (before, after) = (&command[..at], &command[at + 1..]);
            for between in [
                " 2>/dev/null ",
                ">/tmp/x ",
                " $(true) ",
                " `true` ",
                " $x ",
                " \\\n ",
                "\t",
            ] {
                let cmd = format!("{before}{between}{after}");
                // Whichever rule refuses it.
                if rules.check(&cmd).is_ok() {
                    wrong.push(format!("{cmd:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "allowed:\n{}", wrong.join("\n"));
}

#[test]
fn a_line_continuation_does_not_hide_a_redirections_target() {
    check_all(&[
        ("echo x > \\\n  CLAUDE.md", false),
        ("echo x >\\\nCLAUDE.md", false),
        ("echo x >>\\\n~/.claude/settings.json", false),
        ("echo x >\\\n>CLAUDE.md", false),
        ("echo x > CLAU\\\nDE.md", false),
        ("echo x > \"CLAU\\\nDE.md\"", false),
        ("echo x > \\\n  out.txt", true),
        ("cat CLAUDE.md \\\n  > \\\n  /tmp/copy", true),
    ]);
}

/// A redirection's target ends with the text it is in: the inside of an expansion does not go on
/// into the command around it.
#[test]
fn a_target_does_not_go_on_into_another_text() {
    check_all(&[
        (
            "f=CLAUDE.md\ncat <<'E' > /tmp/body.md\nThe purple lamp says `my '<cat>' naps`.\nE\ngrep -c x \"$f\"",
            true,
        ),
        ("f=CLAUDE.md; echo \"`my '<cat>' naps`\"", true),
        ("f=a; echo \"`echo '<id>' >CLAUDE.md`\"", false),
        ("f=a; echo \"$(echo x 2>a >'CLAUDE.md')\"", false),
    ]);
}

#[test]
fn a_redirections_reason_names_one_short_line() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = fixture_build(tmp.path());
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap();
    let exact = format!("{}/CLAUDE.md", "é".repeat(90));
    let long = format!("{}/CLAUDE.md", "é".repeat(91));
    for (target, reason) in [
        (
            "CLAUDE.md".to_string(),
            "CLAUDE.md is a protected path".to_string(),
        ),
        (exact.clone(), format!("{exact} is a protected path")),
        (
            "\n\nCLAUDE.md c".to_string(),
            "CLAUDE.md c is a protected path".to_string(),
        ),
        // What is shown does not have the path, so the reason says which it is.
        (
            long,
            format!(
                "{}/CLAUDE.m… names a protected path: **/CLAUDE.md",
                "é".repeat(91)
            ),
        ),
        (
            "a b\nCLAUDE.md c\nd".to_string(),
            "a b… names a protected path: **/CLAUDE.md".to_string(),
        ),
        (
            "a\n/run/factoryctl/x".to_string(),
            "a… names a protected path: /run/factoryctl".to_string(),
        ),
    ] {
        assert_eq!(
            rules.check(&format!("echo x > '{target}'")),
            Err(reason),
            "{target:?}"
        );
    }
}

/// An expansion in a redirection's target, with blanks and brackets of its own, is part of it.
#[test]
fn an_expansion_in_a_target_does_not_hide_the_path_after_it() {
    let mut cmds = Vec::new();
    for expansion in [
        "$(git rev-parse --show-toplevel)",
        "`git rev-parse --show-toplevel`",
        "$(pwd)",
        "$(dirname \"$(pwd)\")",
        "$(cd \"$d\" && pwd)",
        "${ROOT:-/a b}",
        "$x$(pwd)",
        "/a/$(id -un)",
    ] {
        for path in [
            "/.github/workflows/ci.yml",
            "/CLAUDE.md",
            "/.claude/settings.json",
            "/.git/config",
        ] {
            cmds.push(format!("cat x > {expansion}{path}"));
            cmds.push(format!("echo x >>{expansion}{path}"));
            cmds.push(format!("make &> {expansion}{path}"));
            cmds.push(format!("y=$(cat x 2>{expansion}{path})"));
            cmds.push(format!("cat > {expansion}{path} <<'E'\nit's\nE"));
            cmds.push(format!(
                "cat <<'E' > /tmp/a\nit's\nE\ncat x > {expansion}{path}"
            ));
            cmds.push(format!("bash -c 'cat x > {expansion}{path}'"));
        }
    }
    all_refused(&cmds);
    check_all(&[
        ("cat x > $(git rev-parse --show-toplevel)/src/a.rs", true),
        ("cat x > `git rev-parse --show-toplevel`/src/a.rs", true),
        ("cat > $(pwd)/src/a.rs <<'E'\nit's\nE", true),
        ("cat CLAUDE.md > $(mktemp)", true),
        // Read, not written.
        ("grep x < $(pwd)/CLAUDE.md > $(mktemp -d)/out", true),
        ("cat <<CLAUDE.md\nx\nCLAUDE.md", true),
    ]);
}

/// Ordinary text that misleads the careful reading about where a quote ends: what follows it is
/// read only as written and by the readings that know no quotes.
const MISLEADING: [&str; 3] = [
    "git commit -m \"$(cat <<'EOF'\nfix: it's done\nEOF\n)\" && ",
    "cat <<'E' > /tmp/a\nit's\nE\n",
    "cat <<'E' > /tmp/a\na ` b\nE\n",
];

#[test]
fn a_merge_path_with_blanks_after_misleading_text() {
    let mut cmds = Vec::new();
    for before in MISLEADING {
        for number in [
            "$(gh pr view --json number -q .number)",
            "`gh pr view --json number -q .number`",
            "${n:-1 }",
            "$[n + 1]",
        ] {
            for quote in ["\"", ""] {
                cmds.push(format!(
                    "{before}gh api -X PUT {quote}repos/o/r/pulls/{number}/merge{quote}"
                ));
                cmds.push(format!(
                    "{before}gh api -X POST {quote}repos/{number}/merges{quote} -f base=x"
                ));
            }
        }
        cmds.push(format!(
            "{before}gh api -X POST repos/$(gh repo view --json nameWithOwner -q .nameWithOwner)/merges"
        ));
    }
    // Old arithmetic, with nothing before it.
    cmds.push("gh api -X PUT repos/o/r/pulls/$[n + 1]/merge".to_string());
    all_refused(&cmds);
    for before in MISLEADING {
        for after in [
            "gh api \"repos/o/r/pulls/$(gh pr view --json number -q .number)/files\"",
            "echo \"pulls/$(cat n) is open, now/merge\"",
        ] {
            check_all(&[(&format!("{before}{after}"), true)]);
        }
    }
}

#[test]
fn a_quoted_option_value_with_a_blank_in_every_text() {
    let commands = [
        "git -C \"my dir\" push --force",
        "git -C 'my dir' push --force origin x",
        "git -c \"user.name=A B\" push --force",
        "git -c \"user.name=A B\" push origin main",
        "git -c \"user.name=A B\" tag v1",
        "gh -R \"o/r x\" pr merge 1",
        "gh pr -b \"a b\" merge 1",
        "factoryctl --color \"a b\" run background x",
    ];
    let mut cmds = Vec::new();
    for command in commands {
        for before in MISLEADING {
            cmds.push(format!("{before}{command}"));
        }
        let outer = if command.contains('"') { '\'' } else { '"' };
        cmds.push(format!("bash -c {outer}{command}{outer}"));
    }
    cmds.push("eval \"git -c 'x=a b' push\" --force".to_string());
    all_refused(&cmds);
    for before in MISLEADING {
        for after in [
            "git -C \"my dir\" status",
            "git -C \"my dir\" push origin m39-area-03",
            "git -c \"user.name=A B\" commit -m \"add the tag, then push\"",
            "gh -H \"A: b\" api repos/o/r/pulls",
        ] {
            check_all(&[(&format!("{before}{after}"), true)]);
        }
    }
}

/// An option or its value made of bare and quoted pieces.
#[test]
fn an_option_quoted_in_part_in_every_text() {
    let commands = [
        "git -c user.name=\"A B\" push --force",
        "git -C \"my dir\"/sub push --force",
        "git -C a/\"my dir\" push origin main",
        "git -C\"my dir\" push --force",
        "git --git-dir=\"a b\" push --force",
        "git --namespace=\"a b\" push --force",
        "git -c user.name=\"A B\" -c user.email=\"a b\"@x push --force",
        "git -C my\\ dir push --force",
        "git -c user.name=\"A B\" tag v1",
        "gh --repo=\"o/r x\" pr merge 1",
        "gh pr --body=\"a b\" merge 1",
        "factoryctl --color=\"a b\" run background x",
    ];
    let mut cmds = Vec::new();
    for command in commands {
        for before in MISLEADING {
            cmds.push(format!("{before}{command}"));
            cmds.push(format!("{before}{}", command.replace('"', "'")));
        }
        cmds.push(format!("bash -c '{command}'"));
        cmds.push(format!("bash -c \"{}\"", command.replace('"', "'")));
    }
    all_refused(&cmds);
    for before in MISLEADING {
        for after in [
            "git -c user.name=\"A B\" status",
            "git -c user.name=\"A B\" push origin m39-area-03",
            "git -c user.name=\"A B\" commit -m \"add the tag, then push\"",
            "git -C \"my dir\"/sub log --format=\"push %h\"",
        ] {
            check_all(&[(&format!("{before}{after}"), true)]);
        }
    }
}

#[test]
fn a_merge_path_with_a_nested_expansion_after_misleading_text() {
    let mut cmds = Vec::new();
    for before in MISLEADING {
        for inside in [
            "gh pr view $(git branch --show-current) --json number",
            "gh pr view \"$(git branch --show-current)\" --json number -q .number",
            "gh pr list --json number -q '.[] | select(.x) | .number'",
        ] {
            for quote in ["\"", ""] {
                cmds.push(format!(
                    "{before}gh api -X PUT {quote}repos/o/r/pulls/$({inside})/merge{quote}"
                ));
                cmds.push(format!(
                    "{before}gh api -X POST {quote}repos/$({inside})/merges{quote} -f base=x"
                ));
            }
        }
    }
    all_refused(&cmds);
    for before in MISLEADING {
        check_all(&[(
            &format!(
                "{before}gh api \"repos/o/r/pulls/$(gh pr view $(git branch --show-current) --json number)/files\""
            ),
            true,
        )]);
    }
}

/// `-i` has no value, so another short option can be joined to it.
#[test]
fn a_method_or_a_field_after_a_joined_flag() {
    check_all(&[
        ("gh api -iX DELETE repos/o/r/git/refs/heads/x", false),
        ("gh api -iXDELETE repos/o/r/git/refs/heads/x", false),
        ("gh api -iX=DELETE repos/o/r/git/refs/heads/x", false),
        ("gh api -iX \"$M\" repos/o/r/git/refs/heads/x", false),
        ("gh api repos/o/r/git/refs -if ref=x", false),
        ("gh api repos/o/r/git/refs -iF ref=x", false),
        ("gh api repos/o/r/git/refs -ifref=x", false),
        ("gh api -iX GET repos/o/r/git/refs/heads/x", true),
        ("gh api -iXGET repos/o/r/git/refs/heads/x", true),
        ("gh api -i repos/o/r/git/refs/heads/x", true),
        ("gh api -i repos/o/r/git/refs/heads/a-fix", true),
    ]);
}

#[test]
fn a_method_that_cannot_be_read_may_write() {
    check_all(&[
        ("gh api repos/o/r/git/refs/heads/x -X \"$M\"", false),
        ("gh api repos/o/r/git/refs/heads/x -X $M", false),
        ("gh api repos/o/r/git/refs/heads/x -X $(echo DELETE)", false),
        ("gh api repos/o/r/git/refs/heads/x -X `echo DELETE`", false),
        ("gh api repos/o/r/git/refs/heads/x --method=\"$M\"", false),
        ("gh api -X GET repos/o/r/git/refs/heads/x", true),
        ("gh api repos/o/r/git/refs/heads/x", true),
        ("gh api repos/o/r/issues/1 -X \"$M\"", false),
    ]);
}

#[test]
fn gh_aliases_are_refused() {
    check_all(&[
        ("gh alias set m \"pr merge\"", false),
        ("gh alias set m \"pr merge\"; gh m 1", false),
        ("gh alias set --shell m \"gh pr merge\"", false),
        ("gh alias --clobber set m \"pr merge\"", false),
        ("gh alias import /tmp/a.yml", false),
        ("gh 2>/dev/null alias set m \"pr merge\"", false),
        ("gh alias list", true),
        ("gh alias delete m", false),
        ("gh issue list --search \"alias set\"", true),
    ]);
}

/// They push as `git push` does, so the same rules hold for them.
#[test]
fn git_send_pack_and_subtree_push_are_pushes() {
    check_all(&[
        ("git send-pack --force origin HEAD:x", false),
        ("git send-pack origin +HEAD:x", false),
        ("git send-pack origin HEAD:main", false),
        ("git send-pack origin HEAD:m39-build", false),
        ("git send-pack origin HEAD:refs/tags/v1", false),
        ("git send-pack origin :x", false),
        ("git -C \"my dir\" send-pack --force origin HEAD:x", false),
        ("git subtree push --prefix x origin main", false),
        ("git subtree push --prefix=x origin m39-build", false),
        (
            "git subtree push --force --prefix x origin m39-area-03",
            false,
        ),
        ("git subtree --prefix x push origin main", false),
        ("git subtree -P \"a b\" push origin main", false),
        ("git subtree push --prefix x origin +HEAD:x", false),
        ("git subtree push --prefix x origin m39-area-03", true),
        ("git send-pack origin HEAD:m39-area-03", true),
        ("git subtree split --prefix x main", true),
        ("git subtree pull --prefix x origin main", true),
        // The refs come from its input, where no rule can see them.
        ("git send-pack --stdin origin", false),
        ("git send-pack origin --std < /tmp/refs", false),
    ]);
}

/// An option before a push may take the push for its value, and go on to a later one.
#[test]
fn every_push_on_a_line_is_read() {
    check_all(&[
        (
            "git --no-pager push --force; git push origin m39-area-03",
            false,
        ),
        (
            "git --no-pager push --force\ngit push origin m39-area-03",
            false,
        ),
        (
            "git --no-pager push --tags; git push origin m39-area-03",
            false,
        ),
        ("git --no-pager push --force origin push", false),
        ("git --no-pager push --delete origin push", false),
        ("git --no-pager push --repo=origin +x push", false),
        // Between a push that is a value and a last one that is harmless.
        (
            "bash -c 'git -c \"a push; b\" push --force; git push origin m39-area-03'",
            false,
        ),
        (
            "bash -c 'echo \"git --foo\" && git push \"a|b\" --force && echo \" push\"'",
            false,
        ),
        // One command: the first push's arguments hold the later push and what follows it.
        ("git push origin x git push origin y --force", false),
        ("git push origin \"a b\" git push origin --delete y", false),
        ("git push origin x 'git push' origin y --tags", false),
        ("git push origin x \"git push\" origin main", false),
        ("git --no-pager push origin x; git push origin y", true),
        (
            "git --no-pager log --oneline | cat; git push origin HEAD",
            true,
        ),
    ]);
}

#[test]
fn a_forbidden_command_after_a_case_pattern() {
    check_all(&[
        ("case x in x)az login;; esac", false),
        ("case x in (x)az login;; esac", false),
        ("case x in x) az login;; esac", false),
        ("case x in x)azure;; esac", true),
        ("f(x)azote", true),
    ]);
}

/// A forbidden command can be two words.
#[test]
fn a_forbidden_command_with_a_blank() {
    let tmp = tempfile::tempdir().unwrap();
    let mut m39 = fixture_build(tmp.path());
    m39.forbid_commands = vec!["npm publish".into()];
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap();
    for cmd in [
        "npm publish",
        "npm  publish x",
        "npm\tpublish",
        "npm \\\n  publish",
        "npm 2>/dev/null publish",
        "npm >/tmp/x publish",
        "npm $(true) publish",
        "npm `true` publish",
        "npm $x publish",
        "{npm,publish}",
        "bash -c \"npm publish\"",
    ] {
        assert!(rules.check(cmd).is_err(), "{cmd:?} should be refused");
    }
    for cmd in ["npm test", "npm run publish-docs", "npm\npublish"] {
        assert!(rules.check(cmd).is_ok(), "{cmd:?} should be allowed");
    }
}

/// The gh commands a session may run (#97): an allow list, the owner's of 2026-12-18. Every row is
/// made up.
#[test]
fn gh_commands_on_the_allow_list() {
    check_all(&[
        ("gh pr view 12", true),
        ("gh pr view 12 --json state,mergeable --jq .state", true),
        ("gh pr list --state open --head m39-area-03", true),
        ("gh pr checks 12", true),
        ("gh pr diff 12 --name-only", true),
        ("gh pr status", true),
        (
            "gh pr create --base m39-build --head m39-area-03 --title t --body-file /tmp/b.md",
            true,
        ),
        ("gh pr comment 12 --body done", true),
        ("gh pr edit 12 --title t --add-label needs_decision", true),
        ("gh pr edit 12 --body-file /tmp/b.md", true),
        ("gh pr ready 12", true),
        ("gh issue view 7 --comments", true),
        ("gh issue list --label m39-area --state all", true),
        ("gh issue status", true),
        ("gh issue create --title t --body b --label m39-area", true),
        ("gh issue comment 7 --body-file /tmp/c.md", true),
        ("gh issue edit 7 --add-label needs_decision", true),
        ("gh run view 99 --log-failed", true),
        ("gh run list --branch m39-area-03", true),
        ("gh run watch 99 --exit-status", true),
        ("gh workflow view ci.yml", true),
        ("gh workflow list", true),
        ("gh label list", true),
        ("gh label create needs_decision --color d93f0b", true),
        ("gh release view v1.2.0", true),
        ("gh release list --limit 5", true),
        ("gh repo view o/r --json name", true),
        ("gh search issues \"a bug\" --repo o/r", true),
        ("gh search prs --state open x", true),
        ("gh status", true),
        ("gh auth status", true),
        ("gh alias list", true),
        ("gh version", true),
        ("gh help", true),
        ("gh help pr", true),
        ("gh --version", true),
        ("gh --help", true),
        ("gh -h", true),
        ("gh pr --help", true),
        ("gh issue -h", true),
        ("gh api --help", true),
        ("gh issue close --help", true),
        ("gh --version && gh auth status", true),
        ("gh -R o/r pr view 1", true),
        ("gh pr -R o/r view 1", true),
        ("gh pr view 1 --repo o/r", true),
        ("/usr/bin/gh pr view 1", true),
        ("x=$(gh pr view 12 --json number --jq .number)", true),
        // Named word for word by the runbook and the session's prompt.
        ("gh pr checks 12 --watch", true),
        (
            "gh api -X POST repos/o/r/issues/7/sub_issues -F sub_issue_id=4242",
            true,
        ),
        (
            "gh api --paginate repos/o/r/issues/7/comments --jq '.[] | select((.user.login // \"\" | ascii_downcase) == \"owner\") | .id'",
            true,
        ),
        ("git ls-remote origin refs/heads/m39-area-03", true),
        (
            "git worktree add --no-track -b m39-area-03 /srv/wt/m39-area-03 origin/m39-build",
            true,
        ),
        ("git push origin HEAD", true),
    ]);
}

#[test]
fn gh_commands_off_the_allow_list() {
    check_all(&[
        // #97, section 2.
        ("gh pr close 12", false),
        ("gh pr close 12 --delete-branch", false),
        ("gh issue close 7", false),
        ("gh issue delete 7 --yes", false),
        ("gh issue transfer 7 o/x", false),
        ("gh repo delete o/r --yes", false),
        ("gh repo edit --visibility public", false),
        ("gh repo sync", false),
        ("gh workflow run ci.yml", false),
        ("gh secret set TOKEN", false),
        ("gh variable set X --body y", false),
        ("gh ruleset list", false),
        // Others, read or write.
        ("gh pr reopen 12", false),
        ("gh pr checkout 12", false),
        ("gh pr review 12 --approve", false),
        ("gh issue reopen 7", false),
        ("gh issue lock 7", false),
        ("gh run rerun 99", false),
        ("gh run cancel 99", false),
        ("gh repo clone o/r", false),
        ("gh repo list", false),
        ("gh auth logout", false),
        ("gh auth logout -h github.com", false),
        ("gh auth token", false),
        ("gh alias delete m", false),
        ("gh release download v1", false),
        ("gh release edit v1 --draft", false),
        ("gh label delete needs_decision --yes", false),
        ("gh label edit needs_decision --name x", false),
        ("gh secret list", false),
        ("gh variable list", false),
        ("gh ssh-key list", false),
        ("gh extension install o/gh-x", false),
        ("gh codespace list", false),
        ("gh config set editor vi", false),
        ("gh browse", false),
        // A subcommand from an expansion, or an option before it that cannot be read.
        ("gh issue $c 7", false),
        ("gh run \"$c\" 99", false),
        ("gh $(echo issue) close 7", false),
        ("gh {issue,close} 7", false),
        ("gh --frob issue close 7", false),
        ("gh pr --frob view 1", false),
        // Wherever it stands.
        ("x; gh issue close 7", false),
        ("true && gh pr close 12", false),
        ("bash -c 'gh issue close 7'", false),
        ("out=$(gh pr close 12)", false),
        ("echo \"don't\"; gh issue close 7", false),
        ("sudo -u x gh repo delete o/r", false),
        ("timeout 9 gh workflow run ci.yml", false),
        // Labels are only added, and a base is set when the pull request is made.
        ("gh pr edit 12 --remove-label needs_decision", false),
        ("gh pr edit 12 --remove-label=needs_decision", false),
        ("gh issue edit 7 --remove-label needs_decision", false),
        ("gh pr edit 12 --title t --remove-label x", false),
        ("gh pr edit 12 --base main", false),
        ("gh pr edit 12 --base=main", false),
        ("gh pr edit 12 -B main", false),
        ("gh pr edit 12 -Bmain", false),
        ("gh -R o/r pr edit 12 --base m39-build", false),
    ]);
}

#[test]
fn gh_api_reads_anywhere() {
    check_all(&[
        ("gh api repos/o/r/pulls/12", true),
        (
            "gh api /repos/o/r/issues/7/comments --paginate --jq '.[].id'",
            true,
        ),
        ("gh api repos/o/r/commits/abc123/check-runs", true),
        ("gh api \"repos/$R/issues/$N\"", true),
        ("gh api \"$url\"", true),
        ("gh api -X GET search/issues -f q=is:open", true),
        ("gh api --method GET repos/o/r/issues -f state=closed", true),
        ("gh api user", true),
        ("gh api -i repos/o/r", true),
        (
            "gh api -H 'Accept: application/vnd.github+json' repos/o/r/rulesets",
            true,
        ),
        ("gh api graphql -f query='query { viewer { login } }'", true),
        (
            "gh api graphql -F n=12 -f query='query($n: Int!) { repository(owner: \"o\", name: \"r\") { pullRequest(number: $n) { id } } }'",
            true,
        ),
    ]);
}

#[test]
fn gh_api_writes_only_on_the_listed_paths() {
    check_all(&[
        // Allowed.
        ("gh api -X POST repos/o/r/issues -f title=t -f body=b", true),
        (
            "gh api repos/o/r/issues -f title=t -f 'labels[]=m39-area'",
            true,
        ),
        (
            "gh api -X PATCH repos/o/r/issues/7 -f body=b -f title=t",
            true,
        ),
        ("gh api -X PATCH repos/o/r/issues/7 -f state=open", true),
        ("gh api -X PATCH repos/o/r/issues/7 -F milestone=3", true),
        (
            "gh api -X POST repos/o/r/issues/7/comments -F body=@/tmp/c.md",
            true,
        ),
        (
            "gh api -XPOST repos/o/r/issues/7/comments -fbody=done",
            true,
        ),
        (
            "gh api --method=post repos/o/r/issues/7/comments --raw-field body=x",
            true,
        ),
        (
            "gh api -X POST repos/o/r/issues/7/labels -f 'labels[]=needs_decision'",
            true,
        ),
        (
            "gh api -X POST repos/o/r/labels -f name=m39-area -f color=ededed",
            true,
        ),
        (
            "gh api -X POST repos/o/r/pulls -f base=m39-build -f head=m39-area-03 -f title=t",
            true,
        ),
        ("gh api -X PATCH repos/o/r/pulls/12 -f body=b", true),
        ("gh api -X PATCH /repos/o/r/pulls/12 -f title=\"$T\"", true),
        (
            "gh api -X POST 'repos/{owner}/{repo}/issues/7/comments' -f body=x",
            true,
        ),
        (
            "gh api -X POST repos/o/r/issues/7/comments -f body=\"$(cat /tmp/c.md)\"",
            true,
        ),
        // #97's API list.
        ("gh api -X PUT repos/o/r/pulls/12/%6Derge", false),
        ("gh api -X PUT repos/o/r/pulls//12/merge", false),
        ("gh api -X DELETE repos/o/r/git//refs/heads/x", false),
        ("gh api -X DELETE repos/o/r/git/{refs,x}/heads/x", false),
        ("R=repos/o/r/pulls/12; gh api -X PUT $R/merge", false),
        ("R=repos/o/r; gh api -X POST $R/merges -f base=x", false),
        ("gh api repos/o/r/releases -f tag_name=v1", false),
        ("gh api -X PUT repos/o/r/contents/a.md -f message=m", false),
        ("gh api -X POST repos/o/r/merge-upstream -f branch=x", false),
        ("gh api -X POST repos/o/r/rulesets -f name=x", false),
        ("gh api -X PUT repos/o/r/environments/x", false),
        // Other paths and methods.
        (
            "gh api -X PATCH repos/o/r/issues/comments/99 -f body=x",
            false,
        ),
        (
            "gh api -X DELETE repos/o/r/issues/7/labels/needs_decision",
            false,
        ),
        (
            "gh api -X PUT repos/o/r/issues/7/labels -f 'labels[]=x'",
            false,
        ),
        ("gh api -X DELETE repos/o/r/issues/comments/99", false),
        (
            "gh api -X POST repos/o/r/issues/7/dependencies/blocked_by -F issue_id=9",
            false,
        ),
        ("gh api -X POST repos/o/r/milestones -f title=x", false),
        (
            "gh api -X PATCH repos/o/r/milestones/3 -f state=closed",
            false,
        ),
        (
            "gh api -X POST repos/o/r/actions/workflows/ci.yml/dispatches -f ref=x",
            false,
        ),
        (
            "gh api -X PATCH repos/o/r -F allow_squash_merge=true",
            false,
        ),
        ("gh api -X POST repos/o/r/issues/7 -f body=x", false),
        (
            "gh api -X PATCH repos/o/r/issues/7/comments -f body=x",
            false,
        ),
        ("gh api -X POST repos/../x/issues -f title=t", false),
        (
            "gh api -X POST repos/o/r/issues/7/comments/ -f body=x",
            false,
        ),
        (
            "gh api -X PATCH 'repos/o/r/issues/7?state=closed' -f body=x",
            false,
        ),
        (
            "gh api -X POST https://api.github.com/repos/o/r/issues -f title=t",
            false,
        ),
        (
            "gh api -X POST repos/o/r/issues/7/comments repos/o/r/issues/8/comments -f body=x",
            false,
        ),
        // Closing, removing labels and changing a base.
        ("gh api -X PATCH repos/o/r/issues/7 -f state=closed", false),
        (
            "gh api -X PATCH repos/o/r/issues/7 -F state=closed -f state_reason=completed",
            false,
        ),
        ("gh api repos/o/r/issues/7 -X PATCH -f state=\"$S\"", false),
        ("gh api -X PATCH repos/o/r/issues/7 -F state=@/tmp/s", false),
        ("gh api -X PATCH repos/o/r/pulls/12 -f state=closed", false),
        (
            "gh api -X PATCH repos/o/r/issues/7 -f 'labels[]=m39-area'",
            false,
        ),
        ("gh api -X PATCH repos/o/r/pulls/12 -f labels[]=x", false),
        ("gh api -X PATCH repos/o/r/pulls/12 -f base=main", false),
        (
            "gh api -X PATCH repos/o/r/pulls/12 -F base=m39-build",
            false,
        ),
        // A body, a path, a method or an option the guard cannot read.
        (
            "gh api -X PATCH repos/o/r/issues/7 --input /tmp/b.json",
            false,
        ),
        ("gh api repos/o/r/issues --input /tmp/b.json", false),
        (
            "gh api -X POST \"repos/$R/issues/7/comments\" -f body=x",
            false,
        ),
        ("gh api -X PATCH repos/o/r/issues/$N -f body=x", false),
        ("gh api \"$P\" -f body=x", false),
        ("gh api repos/o/r/issues/1 -X \"$M\"", false),
        ("gh api -X \"$M\" repos/o/r/issues/7 -f body=x", false),
        ("gh api -X PATCH repos/o/r/issues/7 -f \"$K=closed\"", false),
        (
            "gh api -X PATCH repos/o/r/issues/7 --frob x -f body=b",
            false,
        ),
        ("gh api -X PATCH repos/o/r/issues/7 $opts", false),
    ]);
}

#[test]
fn gh_api_graphql_only_reads() {
    check_all(&[
        (
            "gh api graphql -f query='mutation { markPullRequestReadyForReview(input: {pullRequestId: \"x\"}) { clientMutationId } }'",
            false,
        ),
        (
            "gh api graphql -f query='mutation { convertPullRequestToDraft(input: {pullRequestId: \"x\"}) { clientMutationId } }'",
            false,
        ),
        ("gh api graphql -F query=@/tmp/q.graphql", false),
        ("gh api graphql --input /tmp/q.json", false),
        ("gh api graphql -f query=\"$Q\"", false),
        ("gh api graphql -f query='{ viewer { login } }'", true),
    ]);
}

/// A refusal says what to use instead.
#[test]
fn gh_refusals_say_what_to_use_instead() {
    let tmp = tempfile::tempdir().unwrap();
    let m39 = fixture_build(tmp.path());
    let rules = ShellRules::for_builds(&[&m39], &TestHomes(tmp.path().to_path_buf())).unwrap();
    let cases: &[(&str, &str)] = &[
        (
            "gh issue close 7",
            "gh issue close is not one of the gh commands a session may run",
        ),
        (
            "gh issue close 7",
            "pr view|list|checks|diff|status|create|comment|edit|ready",
        ),
        ("gh secret set X", "gh secret is not one of the gh commands"),
        (
            "gh issue $c 7",
            "the guard cannot read which gh command this is",
        ),
        (
            "gh pr edit 1 --remove-label x",
            "removing labels is refused: add them",
        ),
        (
            "gh pr edit 1 --base main",
            "a pull request's base is set when it is created",
        ),
        (
            "gh api -X PATCH repos/o/r/issues/7 -f state=closed",
            "closing an issue or a pull request is the owner's",
        ),
        (
            "gh api -X PATCH repos/o/r/issues/7 -f labels[]=x",
            "removing labels is refused",
        ),
        (
            "gh api -X PATCH repos/o/r/pulls/7 -f base=main",
            "a pull request's base is set when it is created",
        ),
        (
            "gh api -X POST \"repos/$R/issues/7/comments\" -f body=x",
            "write the path out, or use repos/{owner}/{repo}/",
        ),
        (
            "gh api -X POST repos/o/r/milestones -f title=x",
            "gh api writes only POST repos/<owner>/<repo>/issues",
        ),
        (
            "gh api -X PATCH repos/o/r/issues/7 --input b.json",
            "give each field with -f or -F",
        ),
        (
            "gh api -X \"$M\" repos/o/r/issues/7",
            "the guard cannot read the method",
        ),
        (
            "gh api graphql -f query='mutation { x }'",
            "GraphQL mutations are refused",
        ),
        ("gh api graphql -f query=\"$Q\"", "write the query out"),
    ];
    let mut wrong = Vec::new();
    for (cmd, want) in cases {
        match rules.check(cmd) {
            Err(reason) if reason.contains(want) => {}
            got => wrong.push(format!("{cmd:?}: want a reason with {want:?}, got {got:?}")),
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// More ways of writing a file (#97, section 1): each refused on a protected path, and allowed
/// reading it or writing elsewhere.
#[test]
fn more_ways_of_writing_a_file() {
    check_all(&[
        ("sort -o CLAUDE.md notes.txt", false),
        ("sort -uo .github/CODEOWNERS x", false),
        ("sort --output=AGENTS.md x", false),
        ("sort CLAUDE.md", true),
        ("sort -o /tmp/out.txt notes.txt", true),
        (
            "curl -o .github/workflows/ci.yml https://example.com/ci.yml",
            false,
        ),
        (
            "curl -fsSLo .claude/settings.json https://example.com/s",
            false,
        ),
        ("curl --output CLAUDE.md https://example.com/c", false),
        ("cd .github && curl -O https://example.com/ci.yml", false),
        ("curl -o /tmp/x https://example.com/x", true),
        ("curl -s https://example.com/CLAUDE.md", true),
        ("wget -O CLAUDE.md https://example.com/c", false),
        ("wget -P .github https://example.com/ci.yml", false),
        ("wget -O /tmp/x https://example.com/x", true),
        ("awk -i inplace '{print}' CLAUDE.md", false),
        ("gawk -i inplace '{print}' AGENTS.md", false),
        ("awk '{print $1}' CLAUDE.md", true),
        ("ruby -i -pe 'x' CLAUDE.md", false),
        ("ruby -pi -e 'x' .github/ci.yml", false),
        ("ruby -ne 'puts $_' CLAUDE.md", true),
        ("prettier --write .github/workflows/ci.yml", false),
        ("npx prettier -w CLAUDE.md", false),
        ("prettier --check .github/workflows/ci.yml", true),
        ("eslint --fix .claude/hooks/x.js", false),
        ("eslint .claude/hooks/x.js", true),
        ("dotnet format --include .github/x.cs", false),
        ("dotnet format src/App.csproj", true),
        ("dotnet build .github/x.csproj", true),
        ("find .github -name '*.bak' -delete", false),
        ("find .github -name '*.yml'", true),
        ("shred -u CLAUDE.md", false),
        ("shred -u /tmp/x", true),
        ("rmdir .claude/agents", false),
        ("rmdir /tmp/x", true),
        ("jq . .mcp.json | sponge .mcp.json", false),
        ("jq . a.json | sponge a.json", true),
        ("tar -xf /tmp/a.tar .github", false),
        ("tar xzf /tmp/a.tgz CLAUDE.md", false),
        ("tar --extract -f /tmp/a.tar .claude", false),
        ("tar -tf /tmp/a.tar .github", true),
        ("tar -czf /tmp/a.tgz .github", true),
        ("unzip -o /tmp/a.zip .github/ci.yml", false),
        ("unzip -o /tmp/a.zip -d /tmp/x", true),
        ("ed CLAUDE.md < /tmp/script", false),
        ("x; ex -s CLAUDE.md < /tmp/script", false),
        ("printf '%s\\n' w | ed -s .github/ci.yml", false),
        ("echo ed CLAUDE.md", false),
        ("git log --grep ex CLAUDE.md", false),
    ]);
}

/// A help flag allows only as the last word; `-h` is a value's option in some subcommands.
#[test]
fn a_gh_help_flag_allows_only_as_the_last_word() {
    check_all(&[
        ("gh auth -h github.com logout", false),
        ("gh auth -h github.com token", false),
        ("gh repo -h x delete o/r --yes", false),
        ("gh pr --help close 12", false),
        ("gh --help issue close 7", false),
        ("gh -h issue close 7", false),
        ("gh --version issue close 7", false),
        ("gh issue close --help 7", false),
        ("gh issue close -h 7", false),
        ("gh auth logout -h github.com", false),
        ("gh auth -h", true),
        ("gh pr --help", true),
        ("gh issue close --help", true),
        ("gh --help", true),
        ("gh --version", true),
        ("gh -h pr view 12", true),
    ]);
}

/// `gh auth status` may run, but not print the token.
#[test]
fn gh_auth_status_does_not_show_the_token() {
    check_all(&[
        ("gh auth status -t", false),
        ("gh auth status --show-token", false),
        ("gh auth status --show-token=true", false),
        ("gh auth status -ht", false),
        ("gh auth status --hostname github.com -t", false),
        ("gh auth status", true),
        ("gh auth status --hostname github.com", true),
    ]);
}

/// A `gh` with nothing after it only prints help, but after another word that program can give it
/// arguments the guard never sees (`xargs gh`).
#[test]
fn a_gh_with_no_group_is_refused() {
    check_all(&[
        ("echo issue close 7 | xargs gh", false),
        ("find . -name x -exec gh \\;", false),
        ("x=1 gh", false),
        ("echo close 7 | xargs gh issue", false),
        ("gh issue", true),
        ("command -v gh", false),
        ("which gh", false),
        // Alone, it only prints help.
        ("gh", true),
        ("gh --version", true),
        ("gh status", true),
        ("command -v git", true),
    ]);
}

/// GraphQL is read wherever gh sends it, whatever the method; a method cannot be overridden.
#[test]
fn graphql_and_method_overrides_whatever_the_path_or_method() {
    check_all(&[
        ("gh api -X GET /graphql -f query='mutation { x }'", false),
        (
            "gh api https://api.github.com/graphql -X GET -f query='mutation { x }'",
            false,
        ),
        ("gh api -X GET graphql -f query='mutation { x }'", false),
        ("gh api '/graphql?query=mutation%20{x}'", false),
        ("gh api -X GET /graphql -f query=\"$Q\"", false),
        ("gh api \"$U\" -X GET -f query='mutation { x }'", false),
        (
            "gh api -X GET /graphql -f query='{ viewer { login } }'",
            true,
        ),
        (
            "gh api -X POST repos/o/r/issues/7/labels -H 'X-HTTP-Method-Override: PUT' -f 'labels[]=x'",
            false,
        ),
        (
            "gh api repos/o/r/git/refs/heads/x --header 'x-http-method-override: DELETE'",
            false,
        ),
        (
            "gh api repos/o/r/issues/7 -H\"X-Http-Method-Override: PATCH\"",
            false,
        ),
        (
            "gh api -X POST repos/o/r/issues/7/comments -f _method=DELETE",
            false,
        ),
        (
            "gh api -X POST repos/o/r/issues/7/comments -H \"$H\" -f body=x",
            false,
        ),
        (
            "gh api repos/o/r/pulls/12 -H 'Accept: application/vnd.github.v3.diff'",
            true,
        ),
        ("gh api repos/o/r -H \"Authorization: token $T\"", true),
    ]);
}

/// The session's GitHub token is reached through gh, whose commands the guard reads, not named
/// by a command (#97, ruling R23).
#[test]
fn the_tokens_names_are_refused() {
    check_all(&[
        (
            "curl -X PATCH -H \"Authorization: Bearer $GH_TOKEN\" https://api.github.com/repos/o/r/issues/7 -d '{\"state\":\"closed\"}'",
            false,
        ),
        (
            "curl -H \"Authorization: token ${GITHUB_TOKEN}\" https://api.github.com/user",
            false,
        ),
        ("echo ${GH_TOKEN:-none}", false),
        ("printenv GH_TOKEN", false),
        ("env | grep GITHUB_TOKEN", false),
        ("echo ${!GH_*}", false),
        ("echo ${!G@}", false),
        (
            "python3 -c 'import os; print(os.environ[\"GH_TOKEN\"])'",
            false,
        ),
        ("echo $MY_GH_TOKEN_NOTE", true),
        ("echo ${!PATH*}", true),
        ("curl -s https://example.com/x", true),
        ("gh auth status", true),
    ]);
}

/// In the careful reading, a `gh` after another word of its command is refused, whatever follows:
/// that program may give it more words (#97, S4).
#[test]
fn a_gh_led_by_another_word_is_refused() {
    check_all(&[
        ("echo 7 | xargs gh issue close", false),
        ("echo 7 | xargs gh issue view", false),
        ("find . -name x -exec gh pr view {} \\;", false),
        ("parallel gh pr view ::: 1 2", false),
        ("timeout 60 gh run watch 99", false),
        ("GH_PAGER=cat gh pr view 12", false),
        ("gh pr view 12", true),
        ("x; gh pr view 12", true),
        ("true && gh run watch 99", true),
        ("x=$(gh pr view 12 --json number)", true),
    ]);
}

/// The token is not shown whatever stands before `status` (#97, S5).
#[test]
fn gh_auth_status_options_anywhere() {
    check_all(&[
        ("gh --show-token auth status", false),
        ("gh auth -t status", false),
        ("gh auth --show-token=1 status", false),
        ("gh auth status --hostname github.com", true),
    ]);
}

/// A GraphQL path is read as gh sends it, and a query field that cannot be read is refused
/// wherever it goes (#97, S6).
#[test]
fn a_graphql_path_however_written() {
    check_all(&[
        ("gh api -X GET /GraphQL -f query='mutation { x }'", false),
        ("gh api -X GET /graphql/ -f query='mutation { x }'", false),
        (
            "gh api -X GET '/graphql#x' -f query='mutation { x }'",
            false,
        ),
        ("gh api -X GET /graph%71l -f query='mutation { x }'", false),
        (
            "gh api -X GET HTTPS://API.GITHUB.COM/GRAPHQL -f query='mutation { x }'",
            false,
        ),
        ("gh api -X GET repos/o/r/issues -F query=@/tmp/q", false),
        ("gh api -X GET repos/o/r/issues -F query=@-", false),
        ("gh api -X GET repos/o/r/issues -f query", false),
        ("gh api -X GET repos/o/r/issues -f q=x", true),
        (
            "gh api -X GET /GraphQL -f query='{ viewer { login } }'",
            true,
        ),
    ]);
}

/// What a shell is given on its input is read as a command, as `bash -c` is (#97, R24).
#[test]
fn a_shell_fed_text_reads_it_as_a_command() {
    check_all(&[
        ("bash <<< 'gh issue close 7'", false),
        ("sh <<< \"gh pr close 12\"", false),
        ("dash -s <<<'gh issue close 7'", false),
        ("/bin/zsh <<< 'gh repo delete o/r'", false),
        ("bash <<< \"$cmd\"", false),
        ("bash <<< `cat /tmp/c`", false),
        ("bash <<EOF\n$cmd\nEOF", false),
        ("sh <<-EOF\n\techo $(date)\n\tEOF", false),
        ("bash <<'EOF'\ngh issue close 7\nEOF", false),
        ("bash <<< 'echo hi'", true),
        ("bash <<< 'gh pr view 1'", true),
        ("grep -c x <<< \"$var\"", true),
        ("bash <<'EOF'\necho $HOME\nEOF", true),
        ("cat <<EOF\n$x\nEOF", true),
        ("python3 <<EOF\nprint($x)\nEOF", true),
    ]);
}

/// A program that runs git, gh or factoryctl with words of its own hides the subcommand (#97, R24).
#[test]
fn runners_of_git_gh_and_factoryctl_are_refused() {
    check_all(&[
        ("git ls-files -m | xargs git add", false),
        ("echo push --force | xargs git", false),
        ("xargs -n1 factoryctl status < /tmp/b", false),
        ("parallel git push origin ::: a b", false),
        ("find . -name '*.rs' -exec git add {} +", false),
        ("find . -execdir gh pr view \\;", false),
        ("find . -name x -okdir git rm {} \\;", false),
        ("find . -name x -ok /usr/bin/git rm {} \\;", false),
        ("git ls-files | xargs grep -n foo", true),
        ("find . -name '*.rs' -exec grep -l x {} +", true),
        ("xargs -n1 echo < /tmp/b", true),
        ("find . -name '*.git'", true),
    ]);
}

/// A path is read as GitHub would read it: exactly `graphql` is GraphQL, anything else naming
/// `graphql` is refused as ambiguous, and a REST write never reaches the GraphQL checks (#97, S12).
#[test]
fn a_graphql_path_is_read_as_github_reads_it() {
    check_all(&[
        // A REST write that names graphql elsewhere is refused.
        (
            "gh api -X PATCH 'repos/o/r/issues/7?x=graphql' -f state=closed",
            false,
        ),
        (
            "gh api -X PATCH 'repos/o/r/issues/7?q=graphql' -f body=x",
            false,
        ),
        (
            "gh api -X PATCH 'repos/o/r/issues/7#graphql' -f body=x",
            false,
        ),
        (
            "gh api -X PATCH repos/o/r/graphql/../issues/7 -f state=closed",
            false,
        ),
        ("gh api -X GET 'search/issues?q=graphql'", false),
        ("gh api -X GET graphql/x -f query='{ a }'", false),
        (
            "bash -c \"gh api -X PATCH repos/o/r/issues/7 -f state=closed -f body=graphql\"",
            false,
        ),
        // GraphQL however written: its checks hold.
        ("gh api graphql -f query='mutation { x }'", false),
        ("gh api /graphql -f query='mutation { x }'", false),
        (
            "gh api https://api.github.com/graphql -X GET -f query='mutation { x }'",
            false,
        ),
        ("gh api GraphQL/ -f query='mutation { x }'", false),
        ("gh api 'graphql?x' -f query='mutation { x }'", false),
        ("gh api x/../graphql -f query='mutation { x }'", false),
        ("gh api './graphql;p' --input /tmp/q.json", false),
        ("gh api /Graph%51L/ --input /tmp/q.json", false),
        ("gh api graphql -f query='{ viewer { login } }'", true),
        ("gh api /graphql -f query='{ viewer { login } }'", true),
        // The blunt reading takes only a plain graphql word as a path beside a query (S23).
        (
            "gh api https://api.github.com/graphql -f query='{ viewer { login } }'",
            false,
        ),
        ("gh api GraphQL/ -f query='{ viewer { login } }'", true),
        // The blunt reading takes only a plain graphql word as a path beside a query (S23).
        ("gh api 'graphql?x' -f query='{ viewer { login } }'", false),
        // Dot segments are not resolved: a path naming graphql that is not exactly it is
        // refused (S16).
        ("gh api x/../graphql -f query='{ viewer { login } }'", false),
        ("gh api -X PATCH repos/o/r/issues/7 -f body=x", true),
    ]);
}

/// A here-string or here-document is read as a command unless its command is a known non-shell,
/// however the command is written (#97, S8).
#[test]
fn what_a_command_is_fed_is_read_unless_it_is_a_known_non_shell() {
    check_all(&[
        ("\"ba\"sh <<< 'gh issue close 7'", false),
        ("b\\ash <<< 'gh issue close 7'", false),
        ("{ bash; } <<< 'gh issue close 7'", false),
        ("( bash ) <<< 'gh issue close 7'", false),
        ("X=1 bash <<< 'gh issue close 7'", false),
        ("frob <<< 'gh issue close 7'", false),
        ("frob <<< \"$x\"", false),
        ("frob <<EOF\n$x\nEOF", false),
        ("cat <<< 'gh issue close 7'", true),
        ("grep -c x <<< \"$var\"", true),
        ("while read -r l; do echo \"$l\"; done <<< \"$list\"", false),
        ("jq . <<< \"$json\"", true),
        ("cat > /tmp/a.md <<EOF\n$x\nEOF", true),
        ("python3 <<EOF\nprint($x)\nEOF", true),
    ]);
}

/// Several here-documents on one line: the bodies follow in the operators' order (#97, S9).
#[test]
fn here_documents_are_read_in_their_queue() {
    check_all(&[
        ("cat <<A; bash <<B\nx\nA\n$cmd\nB", false),
        ("cat <<'A'; bash <<B\n$x\nA\n$cmd\nB", false),
        ("cat <<A; bash <<'B'\n$x\nA\ngh issue close 7\nB", false),
        ("bash <<A\necho hi\n", false),
        // R26b: a line with a separator or a pipe reads what the here-document or here-string holds.
        ("cat <<A; bash <<B\n$x\nA\necho hi\nB", false),
        // R26b: a line with a separator or a pipe reads what the here-document or here-string holds.
        ("cat <<A; cat <<B\n$x\nA\n$y\nB", false),
    ]);
}

/// `find -exec` with words before the program (#97, S10).
#[test]
fn find_exec_with_words_before_the_program() {
    check_all(&[
        ("find . -exec env gh pr view {} \\;", false),
        ("find . -exec timeout 5 git push origin {} \\;", false),
        ("find . -execdir nice -n 5 factoryctl status {} +", false),
        ("find . -exec grep -l x {} \\; -print", true),
        ("find . -exec grep x {} + ; git status", true),
    ]);
}

/// xargs or parallel whose command is its placeholder or an expansion (#97, S11).
#[test]
fn a_runners_command_from_a_placeholder_or_an_expansion() {
    check_all(&[
        ("cat /tmp/cmds | xargs -I{} sh -c {}", false),
        ("cat /tmp/cmds | xargs bash -c", false),
        ("parallel sh -c ::: 'a b'", false),
        ("echo x | xargs -I CMD CMD arg", false),
        ("echo x | xargs -i {} arg", false),
        ("echo x | xargs --replace=R R arg", false),
        ("echo x | xargs $cmd", false),
        ("parallel {} ::: 'a b'", false),
        ("parallel -j 4 \"$c\" ::: a", false),
        ("echo x | xargs", true),
        ("echo x | xargs -n1", true),
        ("echo x | xargs -I{} echo {}", true),
        ("parallel -j 4 echo {} ::: a", true),
    ]);
}

/// xargs, parallel and find -exec run only programs on a short read-only list (#97, S13-S15).
#[test]
fn runners_run_only_listed_programs() {
    check_all(&[
        ("echo x | xargs env gh issue close", false),
        ("echo x | xargs timeout 5 git push", false),
        ("echo x | xargs nice git push", false),
        ("echo x | xargs nohup git push", false),
        ("echo x | xargs stdbuf -o0 git push", false),
        ("echo x | xargs command git push", false),
        ("echo x | xargs sudo git push", false),
        ("echo x | xargs setsid git push", false),
        ("echo x | xargs time git push", false),
        ("echo x | xargs rm", false),
        ("echo x | xargs --frob grep x", false),
        ("parallel ::: 'gh issue close 7'", false),
        ("parallel :::+ 'gh issue close 7'", false),
        ("parallel :::: /tmp/cmds", false),
        ("parallel < /tmp/cmds", false),
        ("find . -exec rm {} \\;", false),
        (
            "find . -name x -exec grep -l y {} \\; -exec sh -c x \\;",
            false,
        ),
        ("find . -okdir mv {} /tmp \\;", false),
        ("echo x | xargs", true),
        ("git ls-files | xargs grep -n foo", true),
        ("echo x | xargs -n1 wc -l", true),
        ("printf '%s\\n' a b | xargs -I{} echo {}", true),
        ("parallel -j 4 echo {} ::: a b", true),
        ("find . -name '*.rs' -exec grep -l x {} +", true),
        ("find . -name x -exec sha256sum {} \\; -print", true),
        ("find . -type f -execdir wc -l {} +", true),
    ]);
}

/// done, sed and awk can run commands; a here-document whose pipeline goes on to a shell is
/// read (#97, S15).
#[test]
fn input_to_a_pipeline_that_reaches_a_shell_is_read() {
    check_all(&[
        ("cat <<EOF | bash\n$x\nEOF", false),
        ("cat <<'EOF' | bash\ngh issue close 7\nEOF", false),
        ("cat <<< 'gh issue close 7' | sh", false),
        ("cat <<< 'gh issue close 7' | grep gh | sh -s", false),
        ("sed 1p <<< \"$x\"", false),
        ("awk '{print}' <<< \"$x\"", false),
        // R26b: a line with a separator or a pipe reads what the here-document or here-string holds.
        ("cat <<EOF | grep x\n$x\nEOF", false),
        // R26b: a line with a separator or a pipe reads what the here-document or here-string holds.
        ("cat <<< 'gh issue close 7' | wc -l", false),
        ("cat <<EOF || bash\nhi\nEOF", true),
    ]);
}

/// The GraphQL path is judged on the raw path; an encoded `/`, `?`, `#`, `;` or `.` is refused,
/// and in the blunt reading any path word naming graphql brings the GraphQL checks (#97, S16-S17).
#[test]
fn graphql_on_the_raw_path_and_every_split_word() {
    check_all(&[
        (
            "gh api -X PATCH 'repos/o/r/issues/7%3Fgraphql' -f state=closed",
            false,
        ),
        ("gh api -X PATCH 'repos/o/r/issues/7%23x' -f body=x", false),
        ("gh api -X PATCH 'repos%2Fo/r/issues/7' -f body=x", false),
        ("gh api -X GET 'repos/o/r/issues%3b7'", false),
        ("gh api -X GET 'repos/o/r/%2e%2e/x'", false),
        (
            "gh api -X PATCH 'graphql%3F/repos/o/r/issues/7' -f state=closed",
            false,
        ),
        ("gh api './graphql'", false),
        ("gh api 'graphql;p' -f query='{ a }'", false),
        // The blunt reading takes only a plain graphql word as a path beside a query (S23).
        ("gh api 'graphql?x' -f query='{ viewer { login } }'", false),
        ("gh api //graphql// -f query='{ viewer { login } }'", true),
        ("gh api -X GET 'repos/o/r/issues?q=a%20b'", true),
        // The blunt reading: whatever word comes first.
        (
            "bash -c \"gh api -f x='a b' graphql -f query='mutation { y }'\"",
            false,
        ),
        (
            "bash -c \"gh api -X PATCH -f body='a b' repos/o/r/issues/7 graphql -f state=closed\"",
            false,
        ),
        // Since S23 `graphql` after a field's value may be that value: refused, fail closed.
        (
            "bash -c \"gh api -f x='a b' graphql -f query='{ y }'\"",
            false,
        ),
    ]);
}

/// A long option may be written as any unambiguous prefix (GNU getopt), and `ed` and `ex` run
/// after a wrapper or an assignment (#97, R25).
#[test]
fn writers_with_abbreviated_options_and_after_wrappers() {
    check_all(&[
        ("sort --o=CLAUDE.md x", false),
        ("sort --out CLAUDE.md x", false),
        ("sort --outp=AGENTS.md x", false),
        ("tar --extr -f /tmp/a.tar CLAUDE.md", false),
        ("tar --ext -f /tmp/a.tar .github", false),
        ("sed --in-pl s/a/b/ CLAUDE.md", false),
        ("sed --i s/a/b/ AGENTS.md", false),
        ("curl --out .github/ci.yml https://example.com/x", false),
        ("gawk --inc inplace '{print}' CLAUDE.md", false),
        ("timeout 5 ed CLAUDE.md < /tmp/s", false),
        ("env ed CLAUDE.md < /tmp/s", false),
        ("nice -n 5 ex -s CLAUDE.md < /tmp/s", false),
        ("command ed CLAUDE.md < /tmp/s", false),
        ("exec ed CLAUDE.md < /tmp/s", false),
        ("X=1 ed CLAUDE.md < /tmp/s", false),
        ("sort --numeric-sort CLAUDE.md", true),
        ("tar --exclude=x -cf /tmp/a.tar .github", true),
        ("sed --quiet 1p CLAUDE.md", true),
        ("timeout 5 cat CLAUDE.md", true),
        // `ed` anywhere beside a protected path refuses (S22).
        ("X=1 echo ed CLAUDE.md", false),
    ]);
}

/// In the blunt reading a call is GraphQL only when every path word is exactly graphql, the
/// split words of its query aside; GraphQL takes only GET and POST (#97, S18).
#[test]
fn graphql_only_when_every_path_word_is_graphql() {
    check_all(&[
        (
            "bash -c \"gh api -X PATCH user -f body='a graphql'\"",
            false,
        ),
        (
            "bash -c \"gh api -X PATCH user -f query='a graphql'\"",
            false,
        ),
        ("bash -c \"gh api user graphql -f query='{ x }'\"", false),
        (
            "bash -c \"gh api -X DELETE graphql -f query='{ x }'\"",
            false,
        ),
        ("gh api -X PATCH graphql -f query='{ x }'", false),
        ("gh api -X PUT /graphql -f query='{ x }'", false),
        (
            "bash -c \"gh api graphql -f query='{ viewer { login } }'\"",
            true,
        ),
        (
            "gh api graphql -f query='{ viewer { login } }' -F n=1",
            true,
        ),
        ("gh api -X GET graphql -f query='{ x }'", true),
    ]);
}

/// No word is dropped from the blunt reading's paths, and a gh api call holding `mutation` in any
/// word, in any case, is refused whatever its path or method (#97, S19).
#[test]
fn every_word_counts_and_mutation_anywhere_refuses() {
    check_all(&[
        ("gh api repos/o/r/issues -X GET -f q='MUTATION'", false),
        (
            "gh api repos/o/r/issues --jq '.[] | select(.title | test(\"Mutation\"))'",
            false,
        ),
        ("gh api \"$U\" -f x=mUtAtIoN", false),
        // The words after a value may be that value (S23); the real calls only read, or gh
        // refuses a second path.
        // S24: a value's words count too; this one holds a REST path.
        (
            "bash -c \"gh api graphql -f query='{ x } repos/o/r/issues/7' -X POST -f state=closed\"",
            false,
        ),
        // R26a reads the -c argument strictly: two paths, refused (gh would refuse it too).
        (
            "bash -c \"gh api graphql -f query='{ a }' gists -f x=y\"",
            false,
        ),
        // R26a reads the -c argument strictly: two paths, refused (gh would refuse it too).
        (
            "bash -c \"gh api -X POST graphql -f query='{ a b }' /markdown\"",
            false,
        ),
        (
            "bash -c \"gh api graphql -f query='{ viewer { login } }'\"",
            true,
        ),
        ("gh api repos/o/r/issues -X GET -f q='a b'", true),
    ]);
}

/// A writer's option ends at any shell terminator, counts from its shortest unambiguous prefix,
/// and `ed` or `ex` anywhere beside a protected path refuses (#97, S20-S22).
#[test]
fn writer_options_end_anywhere_and_ed_anywhere() {
    check_all(&[
        ("sed s/a/b/ CLAUDE.md --in-place; true", false),
        ("sed s/a/b/ CLAUDE.md --i&& true", false),
        ("tar -f a.tar CLAUDE.md --extract>/dev/null", false),
        ("tar -f a.tar CLAUDE.md --ge|cat", false),
        ("sort x --output=CLAUDE.md;true", false),
        ("sort x CLAUDE.md --o)", false),
        ("curl https://example.com/x .github/a --output;true", false),
        ("eslint .claude/x.js --fix;true", false),
        ("prettier CLAUDE.md --write;true", false),
        ("prettier CLAUDE.md -w|cat", false),
        ("gawk --i inplace '{print}' CLAUDE.md", false),
        ("gawk --in inplace '{print}' CLAUDE.md", false),
        ("tar --ge -f a.tar CLAUDE.md", false),
        ("timeout -s KILL 5 ed CLAUDE.md < /tmp/s", false),
        ("/usr/bin/timeout 5 ed CLAUDE.md < /tmp/s", false),
        ("X='a b' ed CLAUDE.md < /tmp/s", false),
        ("echo ed CLAUDE.md", false),
        ("tar --gzip -cf /tmp/a.tgz .github", true),
        ("sed --quiet 1p CLAUDE.md; true", true),
        ("eslint .claude/x.js --fix-dry-run", true),
        ("ed /tmp/notes.txt < /tmp/s", true),
        ("cat CLAUDE.md", true),
    ]);
}

/// In the blunt reading a GraphQL call's words, its fields' split values aside, must each be
/// exactly graphql (#97, S23).
#[test]
fn graphql_leftover_words_are_an_allow_list() {
    check_all(&[
        // `repos` may be the split query; gh would refuse a second path anyway.
        // R26a reads the -c argument strictly: two paths, refused (gh would refuse it too).
        ("bash -c \"gh api graphql -f query='{ a }' repos\"", false),
        (
            "bash -c \"gh api graphql -f query='{ a }' -X POST orgs\"",
            false,
        ),
        ("bash -c \"gh api graphql x.y -f query='{ a }'\"", false),
        ("bash -c \"gh api graphql 'a?b' -f query='{ a }'\"", false),
        (
            // Its extra word may be the value of -F n, split; gh would refuse a second path.
            // R26a reads the -c argument strictly: two paths, refused (gh would refuse it too).
            "bash -c \"gh api graphql -F n=1 'issues' -f query='{ a }'\"",
            false,
        ),
        ("gh api 'graphql?x' -f query='{ viewer { login } }'", false),
        (
            "gh api https://api.github.com/graphql -f query='{ viewer { login } }'",
            false,
        ),
        // R27c: only the query's words are a value's beside graphql in the blunt reading.
        (
            "bash -c \"gh api graphql -f query='{ viewer { login } }' -F n=1 -f x='a b'\"",
            false,
        ),
        ("gh api /graphql/ -f query='{ viewer { login } }'", true),
    ]);
}

/// A word after an option's value may be that value, split by the blunt reading, so a `graphql`
/// there does not make a REST call GraphQL (#97, S23).
#[test]
fn a_graphql_word_inside_a_value_does_not_make_graphql() {
    check_all(&[
        (
            "bash -c \"gh api -X POST -H 'x graphql' -f x=y repos/o/r/merges\"",
            false,
        ),
        (
            "bash -c \"gh api -X POST -f x=y repos/o/r/merges -f body='a graphql'\"",
            false,
        ),
        (
            "bash -c \"gh api -X POST --jq 'a graphql' repos/o/r/milestones -f x=y\"",
            false,
        ),
        // R27c: only the query's words are a value's beside graphql in the blunt reading.
        (
            "bash -c \"gh api graphql -H 'Accept: x' -f query='{ a b }'\"",
            false,
        ),
    ]);
}

/// What `bash -c`, `sh -c`, `dash -c`, `zsh -c` and `eval` run is read as a command, with every
/// rule (#97, R26a).
#[test]
fn a_shells_c_argument_and_eval_are_read_as_commands() {
    check_all(&[
        (
            "bash -c \"gh api -f a=b repos/o/r/hooks -f 'c=d -i graphql'\"",
            false,
        ),
        (
            "eval \"gh api -f a=b repos/o/r/hooks -f 'c=d -i graphql'\"",
            false,
        ),
        (
            "bash -c \"gh api -X POST -H 'Accept: x' repos/o/r/hooks -f 'q=1 --silent graphql'\"",
            false,
        ),
        ("sh -ec 'gh issue close 7'", false),
        ("zsh -o pipefail -c 'gh pr close 12'", false),
        ("eval gh issue close 7", false),
        ("bash -c \"$cmd\"", false),
        ("eval \"$(frob)\"", false),
        ("bash -c 'gh pr view 12'", true),
        ("eval echo hi", true),
        ("sh -c 'cat CLAUDE.md'", true),
    ]);
}

/// A here-string or here-document is read unless its command is a known non-shell on a line with
/// no separator, pipe, process substitution or escaped separator (#97, R26b).
#[test]
fn input_is_read_unless_a_plain_non_shell_takes_it() {
    check_all(&[
        ("bash -s \\;cat <<< 'gh issue close 7'", false),
        ("bash -s x\\&cat <<< 'gh issue close 7'", false),
        ("bash -s x\\`cat <<< 'gh issue close 7'", false),
        ("sh -s \\(cat <<< 'gh pr close 12'", false),
        ("dash -s \\;tee <<< 'gh issue close 7'", false),
        ("cat <<< 'gh issue close 7' > >(bash)", false),
        ("cat <<< 'gh issue close 7'", true),
        ("tee /tmp/x <<< 'gh issue close 7'", true),
        ("jq . <<< \"$json\"", true),
    ]);
}

/// Here-documents nested deeper than 16 levels are refused (#97, R26d).
#[test]
fn here_documents_nested_too_deep_are_refused() {
    let nest = |n: usize| {
        let mut cmd = "echo hi".to_string();
        for k in 0..n {
            cmd = format!("bash <<'E{k}'\n{cmd}\nE{k}");
        }
        cmd
    };
    check_all(&[(&nest(20), false), (&nest(3), true)]);
}

/// A reader under xargs, parallel or find -exec may not run a program of its own (#97, R26e).
#[test]
fn a_runners_reader_may_not_run_a_program() {
    check_all(&[
        ("echo x | xargs rg --pre git y", false),
        ("echo x | xargs rg --pre=git y", false),
        ("find . -exec rg --pre-glob '*' --pre sh x {} +", false),
        ("parallel rg --pre gh x ::: a", false),
        // rg leaves the readers' list (R27e).
        ("echo x | xargs rg -n y", false),
    ]);
}

/// In the blunt reading, beside a word naming graphql, no path word may hold `/`, have a REST
/// write's shape, or be unreadable, a value's words included (#97, S24).
#[test]
fn beside_graphql_no_rest_path_in_any_word() {
    check_all(&[
        (
            "ssh h \"gh api -f a=b repos/o/r/hooks -f 'c=d -i graphql'\"",
            false,
        ),
        (
            "ssh h \"gh api -H 'x y' repos/o/r/issues -f 'q=1 --silent graphql'\"",
            false,
        ),
        ("ssh h \"gh api graphql -f query='{ a }' $p\"", false),
        (
            "ssh h \"gh api graphql -f query='{ viewer { login } }'\"",
            true,
        ),
    ]);
}

/// Every action of a find is checked, and rg is no runner's reader (#97, R27d, R27e).
#[test]
fn every_find_action_is_checked() {
    check_all(&[
        ("find . -exec rg -q x {} \\; -exec rm {} \\;", false),
        ("find . -exec rg -q x {} + -exec sed -i s/a/b/ {} +", false),
        (
            "find . -exec /usr/bin/rg -q x {} \\; -execdir bash {} \\;",
            false,
        ),
        ("find . -exec grep -q x {} \\; -exec rm {} \\;", false),
        ("echo x | xargs rg y", false),
        ("RIPGREP_CONFIG_PATH=/tmp/c rg x", false),
        ("export RIPGREP_CONFIG_PATH=/tmp/c", false),
        ("echo x | xargs grep \"$p\"", false),
        ("find . -exec grep -l \"$p\" {} +", false),
        ("find . -exec grep -q x {} \\; -exec wc -l {} \\;", true),
        ("rg -n x src/", true),
        ("echo x | xargs grep -n y", true),
    ]);
}

/// What a here-string or here-document holds is read unless the whole input is one simple command
/// led by a known non-shell (#97, R27a).
#[test]
fn input_is_read_unless_the_whole_command_is_one_plain_non_shell() {
    check_all(&[
        ("bash -s \\\ncat <<< 'gh issue close 7'", false),
        ("cat <<< 'gh issue close 7' \\\n| bash", false),
        ("cat <<< 'gh issue close 7' >\\\n >(bash)", false),
        ("{\ncat <<< 'gh issue close 7'\n} | bash", false),
        ("(\ncat <<< 'gh issue close 7'\n) | bash", false),
        ("if true; then\ncat <<< 'gh issue close 7'\nfi | sh", false),
        ("exec > >(bash)\ncat <<< 'gh issue close 7'", false),
        ("cat <<< 'gh issue close 7'", true),
        ("cat > /tmp/a.md <<'EOF'\nplain notes\nEOF", true),
        ("cat \\\n<<< \"$x\"", true),
    ]);
}

/// A shell or a command-string runner anywhere has its command string read, its argv modelled
/// (#97, R27b).
#[test]
fn every_shell_and_runner_has_its_command_read() {
    let gist = "gh api -f 'files[a][content]=x' gists -f 'c=d -i graphql' -f query='{ a }'";
    check_all(&[
        (&format!("bash -O extglob -c \"{gist}\""), false),
        (&format!("bash +O extglob -c \"{gist}\""), false),
        (&format!("bash --rcfile /dev/null -c \"{gist}\""), false),
        (&format!("bash --init-file /dev/null -c \"{gist}\""), false),
        (&format!("echo x`bash -c \"{gist}\"`"), false),
        // After `--`, -c is a script's name; the blunt reading still refuses the text.
        ("bash -- -c 'gh issue close 7'", false),
        ("bash -c -- 'gh issue close 7'", false),
        ("rbash -c 'gh issue close 7'", false),
        ("busybox ash -c 'gh issue close 7'", false),
        ("busybox sed -i s/a/b/ x", false),
        ("flock /tmp/l -c 'gh issue close 7'", false),
        ("watch 'gh issue close 7'", false),
        ("su -c 'gh issue close 7' x", false),
        ("runuser -u x -c 'gh issue close 7'", false),
        ("script -q -c 'gh issue close 7' /dev/null", false),
        ("env -S 'gh issue close 7'", false),
        ("fish -c 'gh issue close 7'", false),
        ("x=$(mksh -c 'gh issue close 7')", false),
        ("bash --frob -c 'gh issue close 7'", false),
        ("bash -c", false),
        ("bash -O extglob -c 'gh pr view 1'", true),
        ("watch -n 5 'gh pr view 1'", true),
        ("bash ./build.sh", true),
        ("gh run watch 99", true),
        ("gh run watch \"$id\"", true),
        ("x run watch \"$c\"", false),
    ]);
}

/// Beside graphql in the blunt reading, only `query`'s words are a value's; another field's
/// value split into words, or any other leftover, is refused (#97, R27c).
#[test]
fn beside_graphql_only_the_querys_words_are_a_value() {
    let gist = "gh api -f 'files[a][content]=x' gists -f 'c=d -i graphql' -f query='{ a }'";
    check_all(&[
        (&format!("ssh h \"{gist}\""), false),
        (
            "ssh h \"gh api graphql -f 'x=a b' -f query='{ a }'\"",
            false,
        ),
        ("ssh h \"gh api graphql gists -f query='{ a }'\"", false),
        (
            "ssh h \"gh api graphql -f query='{ viewer { login } }' -F n=1\"",
            true,
        ),
    ]);
}

/// A shell or runner whose name is split by quotes or backslashes, or written as ANSI-C `$'…'`,
/// is found on the word as the shell reads it; a redirection does not end its argv (#97, round 4).
#[test]
fn a_runner_named_through_quotes_is_found() {
    let gist = "gh api -f query=a gists -f 'files[a][content]=x' -f 'c=d -i graphql'";
    check_all(&[
        ("bas''h -c \"$c\"", false),
        ("ba\"s\"h -c \"$c\"", false),
        ("$'bash' -c \"$c\"", false),
        ("$'\\x62ash' -c \"$c\"", false),
        ("$'ba\\163h' -c \"$c\"", false),
        ("$'\\u0062ash' -c \"$c\"", false),
        ("\"bash\" -c \"$c\"", false),
        ("\"bash\" -c 'gh issue close 7'", false),
        (&format!("bas''h -c \"{gist}\""), false),
        ("bas\\\nh -c \"$c\"", false),
        ("bash 2>/dev/null -c \"$c\"", false),
        ("bash &>/dev/null -c \"$c\"", false),
        ("bash </dev/null -c 'gh issue close 7'", false),
        ("e''nv -S \"$c\"", false),
        ("bash >&- -c \"$c\"", false),
        ("bash 2>&1 -c \"$c\"", false),
        ("bash {fd}>/dev/null -c \"$c\"", false),
        ("bash >| /tmp/x -c \"$c\"", false),
        ("w''atch \"$c\"", false),
        ("echo $(\"bash\" -c \"$c\")", false),
        ("\"bash\" ./build.sh", true),
        ("ba''sh -c 'gh pr view 1'", true),
        ("bash 2>/dev/null ./build.sh", true),
    ]);
}

/// A NUL decoded inside `$'…'` (`\0`, `\000`, `\x00`, `\u0000`, `\U00000000`, `\c@`) ends what
/// that `$'…'` part adds, as bash drops the rest of the part up to its closing quote, and the word
/// goes on after it (#97, #111; ruling R35; checked with /bin/bash's printf %s: `$'ba\0x'sh` and
/// `$'bash\0x'` both give `bash`). The escapes after the NUL are still read, so an escaped quote
/// does not end the part early.
#[test]
fn a_nul_in_ansi_c_quotes_ends_that_part() {
    check_all(&[
        ("$'bash\\0x' -c 'gh issue close 7'", false),
        ("$'ba\\0x'sh -c 'gh issue close 7'", false),
        ("$'ba\\x73h\\x00' -c 'gh issue close 7'", false),
        ("$'ba\\x00zz'sh -c 'gh issue close 7'", false),
        ("$'\\x73h\\c@' -c 'gh issue close 7'", false),
        ("$'\\x73h\\U00000000' -c 'gh issue close 7'", false),
        ("$'\\x73h\\u0000z' -c 'gh issue close 7'", false),
        ("$'ba\\000zz'sh -c 'gh issue close 7'", false),
        ("$'ba\\0\\'x'sh -c 'gh issue close 7'", false),
        ("$'ba\\0'sh -c 'gh issue close 7'", false),
        ("$'bash\\0x' -c \"$c\"", false),
        // Read as bash, so the command it is given is read too: a harmless one is allowed.
        ("$'ba\\0'sh -c 'gh pr view 1'", true),
        ("$'bash\\0x' -c 'gh pr view 1'", true),
        // A `\c` before the closing quote is not an escape (bash keeps `\c` as written), so the
        // quote still ends the part and what follows is read as the shell reads it.
        ("$'\\c' ; bash -c \"$c\"", false),
    ]);
}

/// The `$'…'` forms the security review of the first #111 fix found read otherwise than bash
/// reads them (#97, #111), each checked with /bin/bash's `printf %s`: an octal escape kept to 8
/// bits (`\400` is a NUL, `\542` is `b`); `\x{…}` with any number of hex digits, kept to 8 bits
/// (`\x{62}` is `b`, `\x{0}` a NUL); and the closing quote found before the escapes are read,
/// so `\c\'` and `\c\\` do not move it (`$'\c\''` is 0x1c and a quote, `$'\c\\'` is 0x1c).
#[test]
fn ansi_c_escapes_read_as_bash_reads_them() {
    check_all(&[
        ("$'bash\\400x' -c \"$c\"", false),
        ("$'bash\\400x' -c 'gh issue close 7'", false),
        ("$'\\542ash' -c \"$c\"", false),
        ("$'\\542ash' -c 'gh issue close 7'", false),
        ("$'bash\\x{0}x' -c \"$c\"", false),
        ("$'bash\\x{}x' -c \"$c\"", false),
        ("$'\\x{62}ash' -c \"$c\"", false),
        ("$'\\x{fffffff62}ash' -c \"$c\"", false),
        ("$'\\x{62}ash' -c 'gh issue close 7'", false),
        (": $'\\c\\'' ; $'\\x62ash' -c \"$c\"", false),
        (": $'\\c\\\\' ; $'\\x62ash' -c \"$c\"", false),
        // `\u` and `\U` (the security review of the second #111 fix): 0x80000000 or more adds
        // nothing and the part goes on; a surrogate or a value past U+10FFFF is no character, and
        // the command is refused whatever it runs.
        ("$'ba\\Uffffffffsh' -c \"$c\"", false),
        ("$'ba\\U80000000sh' -c 'gh issue close 7'", false),
        ("$'ba\\U0000d800sh' -c 'gh pr view 1'", false),
        ("$'ba\\ud800sh' -c 'gh pr view 1'", false),
        ("$'ba\\U00110000sh' -c 'gh pr view 1'", false),
        ("$'ba\\U7fffffffsh' -c 'gh pr view 1'", false),
        ("$'ba\\Uffffffffsh' -c 'gh pr view 1'", true),
        ("$'\\u0062ash' -c 'gh pr view 1'", true),
        // Read as bash, so a harmless command it is given is allowed.
        ("$'\\542ash' -c 'gh pr view 1'", true),
        ("$'\\x{62}ash' -c 'gh pr view 1'", true),
    ]);
}

/// Backslash-newlines are not joined inside a quoted here-document's body, as bash does not join
/// them (#97, round 4).
#[test]
fn continuations_are_not_joined_in_a_quoted_body() {
    check_all(&[
        (
            "cat <<'EOF'\nx\\\nEOF\nbash <<< 'gh issue close 7'\nEOF",
            false,
        ),
        ("cat <<'EOF'\nx\\\nEOF\nbash <<< \"$c\"\nEOF", false),
        (
            "cat <<\"EOF\"\nx\\\nEOF\nbash <<< 'gh issue close 7'\nEOF",
            false,
        ),
        (
            "cat <<\\EOF\nx\\\nEOF\nbash <<< 'gh issue close 7'\nEOF",
            false,
        ),
        ("cat <<'EOF'\nx\\\nEOF", true),
        ("cat <<EOF\na\\\nb\nEOF", true),
        ("cat <<'EOF'\nit's\nEOF\necho a \\\n b", true),
    ]);
}

/// `gh run watch` is gh's own only when gh, run and watch are the first three words of one simple
/// command (#97, round 4).
#[test]
fn gh_run_watch_only_as_one_simple_command() {
    check_all(&[
        ("gh run;watch \"$c\"", false),
        ("gh run ; watch \"$c\"", false),
        ("gh run && watch \"$c\"", false),
        ("gh run&watch \"$c\"", false),
        ("gh run|watch \"$c\"", false),
        ("gh run\nwatch \"$c\"", false),
        ("gh run watch \"$id\"", true),
        ("gh run watch --exit-status 123", true),
        ("gh run \\\nwatch \"$id\"", true),
        ("x=$(gh run watch \"$id\")", true),
    ]);
}

/// find's `-fprint`, `-fprint0`, `-fprintf` and `-fls` write the file they name (#97, round 4).
#[test]
fn finds_file_writing_actions_are_writers() {
    check_all(&[
        ("find . -fprintf CLAUDE.md x", false),
        ("find . -fprint CLAUDE.md", false),
        ("find . -fprint0 .github/x", false),
        ("find . -fls AGENTS.md", false),
        ("find . -ok grep x {} \\; -fprintf CLAUDE.md x", false),
        ("find . -fprint /tmp/list", true),
        ("find . -fls /tmp/out.txt", true),
        ("find . -name CLAUDE.md -print", true),
        ("find . -name CLAUDE.md -fprint /tmp/list", false),
    ]);
}

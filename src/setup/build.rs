//! factoryctl's own steps of a build: the config (step 2), then steps 8 to 11 and the template.

use super::{Check, DeployKey, Line, Step, Values, doc, shell_quote};
use crate::config::CREDENTIALS_ROOT;
use crate::doctor::probe::socket_unit;
use crate::init::credentials::source;
use crate::session_settings::{SESSION_DIR, SETTINGS_FILE, SETTINGS_ROOT};
use crate::units::credential_file;
use std::path::Path;

fn text(t: &str) -> Line {
    Line::Text(t.to_string())
}

fn cmd(c: String) -> Line {
    Line::Command(c)
}

/// Where the credential `id` of the build lives, as a word of a command.
fn cred_path(v: &Values, id: &str) -> String {
    v.q(&format!(
        "{CREDENTIALS_ROOT}/{}/{}",
        v.build,
        credential_file(id)
    ))
}

const INSTALL: &str = "sudo install -m 0600 -o root -g root";

pub fn config_step(v: &Values) -> Step {
    let n = v.q(&v.build);
    Step {
        title: "The build's config".to_string(),
        lines: vec![
            text(&format!(
                "Each build has its own config, /etc/factoryctl/builds/{}.toml: several builds \
                 may be installed, each with its own accounts, folders and repositories \
                 (doctor's builds apart row checks them), and one runs at a time; change a \
                 config only when no build is running.",
                v.build
            )),
            text("The wizard writes the root-owned config a session cannot change."),
            cmd(format!("sudo factoryctl init config ask {n}")),
            text(&format!(
                "Or install a finished config with: sudo factoryctl init config file <build> <file>. {} lists every key, deploy_key (with each repository) among them.",
                doc("05-configuration.md")
            )),
        ],
        check: Check::Rows(vec!["config", "builds", "builds apart"]),
    }
}

/// The deploy key block: made, installed, registered on its repository, then removed.
fn deploy_key_block(v: &Values, k: &DeployKey, lines: &mut Vec<Line>) {
    let a = v.q(&k.alias);
    let id = format!("ssh-{}", k.alias);
    let title = v.q(&format!("{}-{}", v.build, k.alias));
    lines.push(text(&format!(
        "As the owner, with gh logged in as {}:",
        v.owner
    )));
    lines.push(cmd("d=$(mktemp -d)".to_string()));
    lines.push(cmd(format!(
        "ssh-keygen -t ed25519 -N '' -C {title} -f \"$d\"/{a}"
    )));
    lines.push(cmd(format!("{INSTALL} \"$d\"/{a} {}", cred_path(v, &id))));
    lines.push(cmd(format!(
        "gh api -X POST repos/{} -f title={title} -f \"key=$(cat \"$d\"/{})\" -F read_only=false",
        v.q(&format!("{}/keys", k.repository)),
        v.q(&format!("{}.pub", k.alias)),
    )));
    lines.push(cmd("rm -r \"$d\"".to_string()));
}

fn credentials_step(v: &Values) -> Step {
    let n = v.q(&v.build);
    let mut lines = vec![
        text(
            "This makes the folders (root's, mode 0710, group factoryctl-drivers: the driver user opens a file by its name and never lists the folder; an old 0700 folder is changed after it asks) and lists each credential the config names that is missing. Each file is root's, mode 0600.",
        ),
        cmd(format!("sudo factoryctl init credentials {n}")),
    ];
    if v.deploy_keys
        .iter()
        .any(|k| v.credentials.contains(&format!("ssh-{}", k.alias)))
    {
        lines.push(text(&format!(
            "The gh api blocks below, and step 9's gh api meta, run in the admin's shell on this server, with gh logged in as {} first (gh auth login); the last GitHub step ends that login.",
            v.owner
        )));
    }
    // True after a deploy key's block, which is run as the owner: the next credential is not.
    let mut in_owner_block = false;
    for id in &v.credentials {
        let src = source(id);
        let key = id
            .strip_prefix("ssh-")
            .and_then(|alias| v.deploy_keys.iter().find(|k| k.alias == alias));
        if let Some(k) = key {
            lines.push(text(&format!("{id}: {src}.")));
            deploy_key_block(v, k, &mut lines);
            in_owner_block = true;
            continue;
        }
        if in_owner_block {
            lines.push(text("As the admin, back in your own shell:"));
            in_owner_block = false;
        }
        if id == "signing-key" {
            lines.push(text(&format!("{id}: {src}.")));
            lines.push(text(
                "Replace <name> and <email> below, the angle brackets included, with the machine account's name (no ' in it) and its verified email. The brackets around the email in the next command stay: GPG needs them in the user ID.",
            ));
            lines.push(cmd("name='<name>'".to_string()));
            lines.push(cmd("email='<email>'".to_string()));
            lines.push(cmd("export GNUPGHOME=$(mktemp -d)".to_string()));
            lines.push(cmd(
                "gpg --batch --passphrase '' --quick-generate-key \"$name <$email>\" ed25519 sign 1y"
                    .to_string(),
            ));
            lines.push(cmd("gpg --list-secret-keys --keyid-format long".to_string()));
            lines.push(text(
                "Check that the uid line ends in the address in angle brackets, as in Name <address>, before the key is installed. Without them GitHub lists the key with no email.",
            ));
            let key = cred_path(v, id);
            lines.push(cmd(
                "(umask 077; gpg --armor --export-secret-keys > \"$GNUPGHOME/signing-key.asc\")"
                    .to_string(),
            ));
            lines.push(cmd(format!(
                "test -s \"$GNUPGHOME/signing-key.asc\" && grep -q -- '-----BEGIN PGP PRIVATE KEY BLOCK-----' \"$GNUPGHOME/signing-key.asc\" && gpg --batch --list-packets \"$GNUPGHOME/signing-key.asc\" >/dev/null && {INSTALL} \"$GNUPGHOME/signing-key.asc\" {key} && sudo cmp \"$GNUPGHOME/signing-key.asc\" {key}"
            )));
            lines.push(text(
                "If that command stopped, the saved key was left as it was: find out why, and run it again before the next line removes the folder.",
            ));
            lines.push(cmd("gpg --armor --export".to_string()));
            lines.push(cmd("gpgconf --kill gpg-agent".to_string()));
            lines.push(cmd("rm -r \"$GNUPGHOME\"".to_string()));
            lines.push(cmd("unset GNUPGHOME".to_string()));
            lines.push(text(
                "Add the public half to the GitHub account the commits are pushed as; note the key's expiry.",
            ));
        } else {
            lines.push(text(&format!("{id}: {src}.")));
            if id == "claude-token" {
                lines.push(text(
                    "Run claude setup-token as the build's machine account, on any machine, and copy the token.",
                ));
            }
            lines.push(text("Paste it, then press Ctrl-D."));
            lines.push(cmd(format!("{INSTALL} /dev/stdin {}", cred_path(v, id))));
        }
    }
    lines.push(text(
        "The session's gh-token and the driver's token are fine-grained tokens of the machine accounts, for the build's repositories only.",
    ));
    lines.push(text(
        "Session token: Issues and Pull requests read and write; Contents and Metadata read.",
    ));
    lines.push(text(&format!(
        "The session token is the account {} (gate.session_account): its receipts for the owner's rulings count, no other's, and the build user's doctor checks the token answers with that login.",
        v.session_account
    )));
    lines.push(text(
        "Driver token: Contents, Issues and Pull requests read and write; Metadata read; Administration, Secrets, Actions and Environments read only.",
    ));
    lines.push(text(
        "Neither token may write Administration, Workflows, Secrets, Actions or Environments, or hold an organisation permission. The session token cannot merge. An organisation owner approves both.",
    ));
    lines.push(text(&format!(
        "As {d} (machinectl shell {d}@):",
        d = v.driver
    )));
    lines.push(cmd("gh auth login --with-token".to_string()));
    lines.push(text(
        "Paste the driver token, then press Ctrl-D. The tokens' permissions: no row can check them, since a token cannot report its own.",
    ));
    Step {
        title: "The credentials: tokens and keys".to_string(),
        lines,
        check: Check::Rows(vec![
            "credentials folder",
            "credential files",
            "credentials",
            "claude token age",
            "signing key",
            "driver token",
            "token owner",
        ]),
    }
}

/// The folders `setfacl -m u:D:x` goes on: `home`, then every folder between it and each
/// checkout's parent, each once, in path order. Placeholders give `home` alone.
fn acl_folders(v: &Values) -> Vec<String> {
    let mut folders = vec![v.home.clone()];
    if !v.filled {
        return folders;
    }
    let home = Path::new(&v.home);
    for c in &v.checkouts {
        let Some(parent) = Path::new(c).parent() else {
            continue;
        };
        let mut cur = if parent.starts_with(home) {
            home.to_path_buf()
        } else {
            Path::new("/").to_path_buf()
        };
        let rest = parent.strip_prefix(&cur).unwrap_or(parent).to_path_buf();
        for comp in rest.components() {
            cur.push(comp);
            let f = cur.to_string_lossy().into_owned();
            if !folders.contains(&f) {
                folders.push(f);
            }
        }
    }
    folders
}

fn checkouts_step(v: &Values) -> Step {
    let b = v.q(&v.builder);
    let known = format!("{}/.ssh/known_hosts.setup", v.home);
    let known_q = v.q(&known);
    let ssh_dir = v.q(&format!("{}/.ssh", v.home));
    let mut lines = vec![
        text("As the admin, back in your own shell (exit the driver's shell first):"),
        text(
            "GitHub's host keys come from GitHub's API, never trusted on first use; make the .ssh folder first if it is missing.",
        ),
        text("gh api meta needs gh logged in as the owner, as in step 8."),
        cmd(format!("sudo -u {b} mkdir -p -m 0700 {ssh_dir}")),
        cmd(format!(
            "{{ gh api meta --jq '.ssh_keys[] | \"github.com \" + .' || {{ echo \"gh api meta failed: log gh in as the owner first\" >&2; false; }}; }} | sudo -u {b} tee {known_q} >/dev/null"
        )),
        cmd(format!("sudo -u {b} test -s {known_q}")),
        text(
            "Each checkout is cloned as the build user with its own deploy key, copied to a temporary file and removed; its origin is then set to the key's alias, as doctor's remote row expects.",
        ),
    ];
    // A path with a quote or a space needs its own quoting inside the command string git runs.
    let plain = !v.filled || shell_quote(&known) == known;
    for k in &v.deploy_keys {
        lines.push(cmd(format!("key=$(sudo -u {b} mktemp)")));
        lines.push(cmd(format!(
            "sudo cat {} | sudo -u {b} tee \"$key\" >/dev/null",
            cred_path(v, &format!("ssh-{}", k.alias))
        )));
        let ssh_cmd = if plain {
            format!(
                "GIT_SSH_COMMAND=\"ssh -i $key -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile={known}\""
            )
        } else {
            format!(
                "GIT_SSH_COMMAND='ssh -i '\"$key\"' -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile='{}",
                shell_quote(&known_q)
            )
        };
        // The build's own checkout is cloned on the base branch, whatever the remote's default is.
        let branch = if v.repositories.first() == Some(&k.repository) {
            format!("--branch {} ", v.q(&v.base))
        } else {
            String::new()
        };
        lines.push(cmd(format!(
            "sudo -u {b} env {ssh_cmd} git clone {branch}git@github.com:{}.git {}",
            v.q(&k.repository),
            v.q(&k.checkout)
        )));
        lines.push(cmd(format!(
            "sudo -u {b} git -C {} remote set-url origin {}",
            v.q(&k.checkout),
            v.q(&format!("git@{}:{}.git", k.alias, k.repository))
        )));
        lines.push(cmd(format!("sudo -u {b} rm \"$key\"")));
    }
    lines.push(cmd(format!("sudo -u {b} rm {known_q}")));
    let mkdirs: Vec<&String> = v
        .checkouts
        .iter()
        .filter(|c| !v.deploy_keys.iter().any(|k| &k.checkout == *c))
        .collect();
    if !mkdirs.is_empty() {
        lines.push(text(
            "No deploy key clones these folders, so make them first.",
        ));
        for c in mkdirs {
            lines.push(cmd(format!("sudo -u {b} mkdir -p {}", v.q(c))));
        }
    }
    lines.push(text(
        "The driver user reads the checkouts to check them: search on each folder above them, read on the checkouts.",
    ));
    let acl = v.q(&format!("u:{}:x", v.driver));
    for f in acl_folders(v) {
        lines.push(cmd(format!("sudo setfacl -m {acl} {}", v.q(&f))));
    }
    let rx = v.q(&format!("u:{}:rX", v.driver));
    for c in &v.checkouts {
        let c = v.q(c);
        lines.push(cmd(format!("sudo setfacl -R -m {rx} {c}")));
        lines.push(cmd(format!("sudo setfacl -R -d -m {rx} {c}")));
    }
    Step {
        title: "The checkouts, and the driver user's read access".to_string(),
        lines,
        check: Check::Rows(vec![
            "checkout",
            "checkout paths",
            "checkout branch",
            "tamper",
        ]),
    }
}

fn units_step(v: &Values) -> Step {
    let n = v.q(&v.build);
    Step {
        title: "The session units".to_string(),
        lines: vec![
            text(
                "First, check that Ubuntu restricts user namespaces. The command only reads; run it as any user.",
            ),
            cmd("sysctl kernel.apparmor_restrict_unprivileged_userns".to_string()),
            text(
                "A pass is `kernel.apparmor_restrict_unprivileged_userns = 1`. No doctor row checks it, and it is one setting for the whole server, not for this build.",
            ),
            text(&format!(
                "If it is 0, find out what set it, and why, before changing anything ({}, \"User namespaces stay restricted\", says how). If it does not exist, this kernel lacks the restriction: find out what else limits user namespaces before running a build.",
                doc("07-build-server.md")
            )),
            text("Never set it to 0 to make a program work: that weakens every account."),
            text(
                "`= 1` is what is expected, not proof: the restriction can be bypassed where AppArmor allows user namespaces (a profile run with aa-exec, or a container manager such as LXD; to verify against Ubuntu's own wording). Ubuntu's announcement (https://ubuntu.com/blog/ubuntu-23-10-restricted-unprivileged-user-namespaces, 9 October 2023, read 2026-12-02) says: \"unprivileged processes will only be able to create user namespaces if they are confined\". The server is not protected by this line alone.",
            ),
            text(
                "The units are written from the config, systemd reloading them, then the socket is started.",
            ),
            cmd(format!("sudo factoryctl init units {n}")),
            cmd(format!(
                "sudo systemctl enable --now {}",
                v.q(&socket_unit(&v.build))
            )),
        ],
        check: Check::Rows(vec!["units", "socket"]),
    }
}

fn settings_step(v: &Values) -> Step {
    let n = v.q(&v.build);
    Step {
        title: "The managed settings".to_string(),
        lines: vec![
            text(&format!(
                "It writes {SETTINGS_ROOT}/{}/{SETTINGS_FILE} from this build's config: the guard's hook (timeout 30), auto-update off and the build's [guard] plugins.",
                v.build
            )),
            text(&format!(
                "The session unit mounts that folder over {SESSION_DIR}, so only this build's sessions see it; other accounts' Claude Code does not."
            )),
            text("It shows a diff and asks first."),
            text(
                "The build's folder holds that one file: init settings refuses while it holds any other entry, or a key factoryctl has not reviewed. This step comes before the units, so the socket never opens before the settings exist.",
            ),
            cmd(format!("sudo factoryctl init settings {n}")),
        ],
        check: Check::Rows(vec![
            "managed settings",
            "settings folder",
            "session settings",
        ]),
    }
}

pub fn before_caches(v: &Values) -> Vec<Step> {
    vec![
        credentials_step(v),
        checkouts_step(v),
        settings_step(v),
        units_step(v),
    ]
}

/// Step 14 (13 without the caches step): the template's staged copy, and its first baseline.
pub fn template(v: &Values) -> Step {
    let n = v.q(&v.build);
    let mut lines = vec![
        text(&format!("As {d} (machinectl shell {d}@):", d = v.driver)),
        cmd(format!("factoryctl stage config {n}")),
        text("That stages an empty copy when there is no template yet."),
        text(&format!(
            "Fill the staged copy at {}, with no secret:",
            v.staged
        )),
    ];
    let mut rewrites = Vec::new();
    for k in &v.deploy_keys {
        let r = &k.repository;
        rewrites.push(format!(
            "url.\"git@{}:{r}\".insteadOf for https://github.com/{r}, git@github.com:{r} and ssh://git@github.com/{r}",
            k.alias
        ));
    }
    lines.push(text(&format!(
        ".gitconfig: user.name, user.email, commit.gpgsign true, user.signingkey, and {}.",
        rewrites.join("; ")
    )));
    let hosts: Vec<String> = v
        .deploy_keys
        .iter()
        .map(|k| {
            format!(
                "Host {a}, HostName github.com, IdentityFile ~/.ssh/{a}, IdentitiesOnly yes",
                a = k.alias
            )
        })
        .collect();
    lines.push(text(&format!(".ssh/config: {}.", hosts.join("; "))));
    lines.push(text(".ssh/known_hosts: from gh api meta, as in step 9."));
    lines.push(text(".config/gh/config.yml: git_protocol: ssh."));
    lines.push(text(&format!(
        ".claude/settings.json: the model alone (\"model\"); the root step refuses any other key and any env name ({}, \"The template and its checks\").",
        doc("06-safety.md")
    )));
    if !v.plugins.is_empty() {
        lines.push(text(&format!(
            "The plugins named by [guard] plugins, installed: {}.",
            v.plugins.join(", ")
        )));
        lines.push(text(
            "After the plugin install, edit .claude/settings.json and .claude.json back to only the keys above: an install may add enabledPlugins (and .claude.json keys), which the root step and accept config refuse; the build's managed settings already enable the plugins. Leave no other .json file directly in .claude/; the plugins' own files under .claude/plugins/ stay.",
        ));
    }
    lines.push(text(&format!(
        "Playwright's browsers, if the build needs them: never in the template's env. A root-owned folder outside the home (for example /opt/ms-playwright, nothing in it writable by group or others), named by home.playwright_browsers_path in the build's config; the session's unit sets it as PLAYWRIGHT_BROWSERS_PATH, and doctor's playwright browsers row checks it. If the server can't download them, see {} (\"Playwright's browsers when the server cannot download them\").",
        doc("07-build-server.md")
    )));
    // Sessions start in the area's worktree under <worktrees> since 0.4.0 (#121). The server test
    // (fctest area 21, 2026-12-27, Claude Code 2.1.330) ran a -p session in a worktree that no
    // entry trusted, so the worktrees folder needs none; the entry stays allowed
    // (reference/claude-code-notes.md).
    lines.push(text(
        ".claude.json: with the checkout trusted, and nothing but hasCompletedOnboarding, projects.<checkout>.hasTrustDialogAccepted and, if you want it, projects.<worktrees>.hasTrustDialogAccepted (the root step refuses any other key). The area's worktree, where each session starts, needs no entry: a -p session ran there with none.",
    ));
    lines.push(text("Then, still as the driver user:"));
    lines.push(cmd(format!("factoryctl accept config {n}")));
    lines.push(text(
        "The first session's root step records the first baseline. Until then every session is refused, and doctor's session service row says the request is pending.",
    ));
    Step {
        title: "The template, and its first baseline".to_string(),
        lines,
        check: Check::Rows(vec!["template", "session service"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::test_support::fixture_values;

    fn commands(s: &Step) -> Vec<&str> {
        s.lines
            .iter()
            .filter_map(|l| match l {
                Line::Command(c) => Some(c.as_str()),
                _ => None,
            })
            .collect()
    }

    fn all(s: &Step) -> Vec<&str> {
        s.lines
            .iter()
            .map(|l| match l {
                Line::Command(c) | Line::Text(c) => c.as_str(),
            })
            .collect()
    }

    fn has(s: &Step, needle: &str) -> bool {
        all(s).iter().any(|l| l.contains(needle))
    }

    #[test]
    fn factoryctl_titles_in_order() {
        let v = fixture_values();
        let t: Vec<String> = before_caches(&v).into_iter().map(|s| s.title).collect();
        assert_eq!(
            t,
            [
                "The credentials: tokens and keys",
                "The checkouts, and the driver user's read access",
                "The managed settings",
                "The session units"
            ]
        );
        assert_eq!(template(&v).title, "The template, and its first baseline");
    }

    fn step8(v: &Values) -> Step {
        before_caches(v).remove(0)
    }

    fn step9(v: &Values) -> Step {
        before_caches(v).remove(1)
    }

    #[test]
    fn token_lines_ask_for_no_checks_permission() {
        let s = step8(&fixture_values());
        let lines = all(&s);
        assert!(!lines.iter().any(|l| l.contains("Checks")), "{lines:?}");
        assert!(lines.contains(
            &"Session token: Issues and Pull requests read and write; Contents and Metadata read."
        ));
        assert!(lines.contains(
            &"Driver token: Contents, Issues and Pull requests read and write; Metadata read; Administration, Secrets, Actions and Environments read only."
        ));
    }

    #[test]
    fn one_install_per_credential() {
        let s = step8(&fixture_values());
        let installs: Vec<&str> = all(&s)
            .into_iter()
            .filter(|l| l.contains("sudo install -m 0600 -o root -g root"))
            .collect();
        assert_eq!(installs.len(), 7, "{installs:?}");
        let root = "/etc/factoryctl/credentials/m39/";
        for id in ["claude-token", "gh-token", "signing-key"] {
            assert!(installs.iter().any(|l| l.ends_with(&format!("{root}{id}"))));
        }
        for a in ["blazor", "package-format", "agents", "provenance"] {
            assert!(
                installs
                    .iter()
                    .any(|l| l.ends_with(&format!("{root}ssh/{a}")))
            );
        }
    }

    #[test]
    fn deploy_key_registered_on_its_repository() {
        let s = step8(&fixture_values());
        assert!(has(
            &s,
            "gh api -X POST repos/Consultologist/consultologist-agents/keys -f title=m39-agents"
        ));
    }

    #[test]
    fn token_reminder_present() {
        let s = step8(&fixture_values());
        assert!(has(
            &s,
            "Neither token may write Administration, Workflows, Secrets, Actions or Environments"
        ));
        assert!(has(&s, "The session token cannot merge"));
    }

    #[test]
    fn sources_shared_with_init() {
        let s = step8(&fixture_values());
        assert!(has(&s, &crate::init::credentials::source("claude-token")));
    }

    #[test]
    fn clone_per_deploy_key() {
        let s = step9(&fixture_values());
        assert!(has(
            &s,
            "git clone git@github.com:Consultologist/consultologist-agents.git /home/builder/Projects/consultologist-agents"
        ));
    }

    #[test]
    fn units_step_checks_user_namespaces() {
        for v in [fixture_values(), Values::placeholders()] {
            let s = before_caches(&v).remove(3);
            assert_eq!(s.title, "The session units");
            let cmds = commands(&s);
            assert_eq!(
                cmds[0],
                "sysctl kernel.apparmor_restrict_unprivileged_userns"
            );
            let init = cmds.iter().position(|c| c.contains("init units")).unwrap();
            assert!(init > 0, "the check comes before init units");
            for c in &cmds {
                assert!(!c.contains("sysctl -w"), "{c}");
                assert!(!c.contains("sysctl.d"), "{c}");
                assert!(!c.contains("tee"), "{c}");
            }
            for needle in [
                "= 1",
                "No doctor row",
                "one setting for the whole server",
                "find out what set it",
                "If it does not exist",
                "Never set it to 0 to make a program work",
                "not proof",
                "aa-exec",
                "LXD",
                "to verify",
                "/usr/share/doc/factoryctl/docs/07-build-server.md",
            ] {
                assert!(has(&s, needle), "missing {needle:?}");
            }
        }
    }

    /// `init units` reloads systemd itself (0.5.0, #145): the step prints no reload.
    #[test]
    fn units_lines_have_no_reload() {
        for v in [fixture_values(), Values::placeholders()] {
            let s = before_caches(&v).remove(3);
            assert_eq!(s.title, "The session units");
            assert!(
                commands(&s).iter().all(|c| !c.contains("daemon-reload")),
                "{:?}",
                commands(&s)
            );
        }
    }

    #[test]
    fn units_lines() {
        let s = before_caches(&fixture_values()).remove(3);
        let cmds: Vec<&str> = commands(&s)
            .into_iter()
            .filter(|c| !c.starts_with("sysctl "))
            .collect();
        assert_eq!(
            cmds,
            [
                "sudo factoryctl init units m39",
                "sudo systemctl enable --now factoryctl-session-m39.socket"
            ]
        );
    }

    #[test]
    fn acl_for_each_checkout() {
        let v = fixture_values();
        let s = step9(&v);
        let cmds = commands(&s);
        for c in &v.checkouts {
            assert!(cmds.contains(&format!("sudo setfacl -R -m u:driver:rX {c}").as_str()));
            assert!(cmds.contains(&format!("sudo setfacl -R -d -m u:driver:rX {c}").as_str()));
        }
        // The fixture has five checkouts (the build's, its worktrees, three content
        // repositories): five recursive lines and five default lines, none more, none fewer.
        assert_eq!(v.checkouts.len(), 5, "{:?}", v.checkouts);
        let with = |p: &str| cmds.iter().filter(|c| c.starts_with(p)).count();
        assert_eq!(with("sudo setfacl -R -m "), 5, "{cmds:?}");
        assert_eq!(with("sudo setfacl -R -d -m "), 5, "{cmds:?}");
        let once = |l: &str| cmds.iter().filter(|c| **c == l).count();
        assert_eq!(once("sudo setfacl -m u:driver:x /home/builder"), 1);
        assert_eq!(once("sudo setfacl -m u:driver:x /home/builder/Projects"), 1);
    }

    #[test]
    fn mkdir_for_uncloned_checkouts_only() {
        let v = fixture_values();
        let s = step9(&v);
        let cmds = commands(&s);
        let pos = |l: &str| cmds.iter().position(|c| *c == l).unwrap();
        let mk = pos("sudo -u builder mkdir -p /home/builder/Projects/worktrees");
        assert!(mk < pos("sudo setfacl -R -m u:driver:rX /home/builder/Projects/worktrees"));
        let mkdirs: Vec<&&str> = cmds
            .iter()
            .filter(|c| c.contains("mkdir -p") && !c.contains(".ssh"))
            .collect();
        assert_eq!(mkdirs.len(), 1, "{mkdirs:?}");
    }

    #[test]
    fn gh_login_precondition_named() {
        let v = fixture_values();
        assert!(has(
            &step8(&v),
            "with gh logged in as owner first (gh auth login); the last GitHub step ends that login"
        ));
        assert!(has(&step9(&v), "gh api meta needs gh logged in"));
    }

    #[test]
    fn acl_quotes_a_space() {
        let mut v = fixture_values();
        v.checkouts.push("/home/builder/My Projects/x".to_string());
        let s = step9(&v);
        let cmds = commands(&s);
        assert!(cmds.contains(&"sudo setfacl -R -m u:driver:rX '/home/builder/My Projects/x'"));
        assert!(cmds.contains(&"sudo setfacl -m u:driver:x '/home/builder/My Projects'"));
    }

    #[test]
    fn acl_outside_home_walks_from_root() {
        let mut v = fixture_values();
        v.checkouts = vec!["/srv/build/x".to_string()];
        let cmds: Vec<String> = commands(&step9(&v)).iter().map(|c| c.to_string()).collect();
        let pos = |l: &str| cmds.iter().position(|c| c == l).unwrap();
        assert!(
            pos("sudo setfacl -m u:driver:x /home/builder")
                < pos("sudo setfacl -m u:driver:x /srv")
        );
        assert!(
            pos("sudo setfacl -m u:driver:x /srv") < pos("sudo setfacl -m u:driver:x /srv/build")
        );
    }

    #[test]
    fn template_names_staged_path_and_accept() {
        let v = fixture_values();
        let s = template(&v);
        assert!(has(&s, "factoryctl stage config m39"));
        assert!(has(&s, &v.staged));
        assert!(has(
            &s,
            "url.\"git@blazor:Consultologist/Consultologist-Blazor\".insteadOf"
        ));
        assert!(has(&s, "factoryctl accept config m39"));
    }

    #[test]
    fn template_playwright_line_names_the_copy_route() {
        let s = template(&fixture_values());
        let line = all(&s)
            .into_iter()
            .find(|l| l.starts_with("Playwright's browsers"))
            .expect("the Playwright line");
        assert!(line.contains("If the server can't download them, see "));
        assert!(line.contains(&doc("07-build-server.md")));
        assert!(line.contains("Playwright's browsers when the server cannot download them"));
    }

    #[test]
    fn placeholders_use_one_key_and_home_only() {
        let v = Values::placeholders();
        let s = step9(&v);
        let cmds = commands(&s);
        assert!(cmds.contains(&"sudo setfacl -m u:<driver>:x <home>"));
        assert_eq!(
            cmds.iter()
                .filter(|c| c.starts_with("sudo setfacl -m "))
                .count(),
            1
        );
        assert!(has(
            &s,
            "git clone --branch <base> git@github.com:<owner>/<repo>.git <checkout>"
        ));
    }

    /// Each token's how-to comes before its paste line, and the admin's shell is named again after
    /// a block run as the owner, before the next credential.
    #[test]
    fn credentials_order_and_the_admin_line() {
        let mut v = fixture_values();
        v.credentials = vec![
            "ssh-alias".to_string(),
            "signing-key".to_string(),
            "claude-token".to_string(),
        ];
        v.deploy_keys[0].alias = "alias".to_string();
        let lines = credentials_step(&v).lines;
        let at = |needle: &str| {
            lines
                .iter()
                .position(|l| matches!(l, Line::Text(t) if t.starts_with(needle)))
                .unwrap_or_else(|| panic!("{needle}"))
        };
        assert!(
            at("As the owner, with gh logged in as") < at("As the admin, back in your own shell:")
        );
        assert!(at("As the admin, back in your own shell:") < at("signing-key:"));
        assert!(at("claude-token:") < at("Run claude setup-token"));
        assert!(at("Run claude setup-token") < at("Paste it, then press Ctrl-D."));
        let admin_lines = lines
            .iter()
            .filter(|l| matches!(l, Line::Text(t) if t == "As the admin, back in your own shell:"))
            .count();
        assert_eq!(admin_lines, 1);
    }

    #[test]
    fn clone_never_trusts_on_first_use() {
        let s = step9(&fixture_values());
        let cmds = commands(&s);
        let clones: Vec<&&str> = cmds.iter().filter(|c| c.contains("git clone")).collect();
        assert_eq!(clones.len(), 4);
        for c in clones {
            assert!(c.contains("-o StrictHostKeyChecking=yes"), "{c}");
        }
        let meta = cmds
            .iter()
            .position(|c| c.starts_with("{ gh api meta"))
            .unwrap();
        assert!(
            cmds[meta].contains(
                "|| { echo \"gh api meta failed: log gh in as the owner first\" >&2; false; }"
            ),
            "{}",
            cmds[meta]
        );
        assert_eq!(
            cmds[meta + 1],
            "sudo -u builder test -s /home/builder/.ssh/known_hosts.setup"
        );
    }

    #[test]
    fn clone_ssh_command_round_trips_for_an_odd_home() {
        let mut v = fixture_values();
        v.home = "/home/a b'c".to_string();
        let s = step9(&v);
        let clone = commands(&s)
            .into_iter()
            .find(|c| c.contains("git clone"))
            .unwrap()
            .to_string();
        let assign = clone
            .strip_prefix("sudo -u builder env ")
            .unwrap()
            .split(" git clone ")
            .next()
            .unwrap()
            .to_string();
        assert!(
            !assign.contains("\"ssh"),
            "must take the quoted branch: {assign}"
        );
        // What git does with GIT_SSH_COMMAND: a shell word list, here printed one per line.
        let script = format!(
            "key=/tmp/k; env {assign} sh -c 'eval \"set -- $GIT_SSH_COMMAND\"; printf \"%s\\n\" \"$@\"'"
        );
        let out = std::process::Command::new("/usr/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let got = String::from_utf8(out.stdout).unwrap();
        let want = "ssh\n-i\n/tmp/k\n-o\nIdentitiesOnly=yes\n-o\nStrictHostKeyChecking=yes\n-o\nUserKnownHostsFile=/home/a b'c/.ssh/known_hosts.setup\n";
        assert_eq!(got, want, "{script}");
    }

    #[test]
    fn main_clone_names_base_branch() {
        let v = fixture_values();
        let s = step9(&v);
        let clones: Vec<String> = commands(&s)
            .into_iter()
            .filter(|c| c.contains("git clone"))
            .map(|c| c.to_string())
            .collect();
        let own = format!("git clone --branch {} git@github.com:", v.q(&v.base));
        let with: Vec<&String> = clones.iter().filter(|c| c.contains("--branch")).collect();
        assert_eq!(with.len(), 1, "{clones:?}");
        assert!(with[0].contains(&own), "{}", with[0]);
        assert!(with[0].contains(&v.q(&v.repositories[0])), "{}", with[0]);
        assert!(clones.len() > 1);
    }

    #[test]
    fn clone_branch_round_trips_through_sh() {
        let mut v = fixture_values();
        v.base = "release/2027".to_string();
        let s = step9(&v);
        let clone = commands(&s)
            .into_iter()
            .find(|c| c.contains("--branch"))
            .unwrap()
            .to_string();
        let rest = clone.split(" git clone ").nth(1).unwrap().to_string();
        let script = format!("set -- {rest}; printf '%s\\n' \"$@\"");
        let out = std::process::Command::new("/usr/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let got = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(&lines[..2], ["--branch", "release/2027"], "{script}");
    }

    #[test]
    fn clone_sets_remote_to_alias() {
        let v = fixture_values();
        let s = step9(&v);
        let cmds = commands(&s);
        assert!(!v.deploy_keys.is_empty());
        let mut n = 0;
        for k in &v.deploy_keys {
            let i = cmds
                .iter()
                .position(|c| c.contains("git clone") && c.ends_with(&v.q(&k.checkout)))
                .unwrap();
            assert_eq!(
                cmds[i + 1],
                format!(
                    "sudo -u builder git -C {} remote set-url origin {}",
                    v.q(&k.checkout),
                    v.q(&format!("git@{}:{}.git", k.alias, k.repository))
                )
            );
            assert_eq!(cmds[i + 2], "sudo -u builder rm \"$key\"");
            n += 1;
        }
        assert_eq!(n, v.deploy_keys.len());
    }

    #[test]
    fn set_url_round_trips_through_sh() {
        let mut v = fixture_values();
        v.deploy_keys[0].checkout = "/home/a b'c/x".to_string();
        v.deploy_keys[0].alias = "blazor".to_string();
        let repo = v.deploy_keys[0].repository.clone();
        let s = step9(&v);
        let line = commands(&s)
            .into_iter()
            .find(|c| c.contains("remote set-url") && c.contains("a b"))
            .unwrap()
            .strip_prefix("sudo -u builder ")
            .unwrap()
            .to_string();
        let script = format!("git() {{ printf '%s\\n' git \"$@\"; }}; {line}");
        let out = std::process::Command::new("/usr/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let got = String::from_utf8(out.stdout).unwrap();
        let want =
            format!("git\n-C\n/home/a b'c/x\nremote\nset-url\norigin\ngit@blazor:{repo}.git\n");
        assert_eq!(got, want, "{script}");
    }

    fn key_lines(s: &Step) -> Vec<&str> {
        commands(s)
            .into_iter()
            .skip_while(|c| !c.starts_with("name="))
            .collect()
    }

    #[test]
    fn signing_key_email_keeps_its_brackets() {
        let s = step8(&fixture_values());
        let c = key_lines(&s);
        assert_eq!(c[0], "name='<name>'");
        assert_eq!(c[1], "email='<email>'");
        let g = c
            .iter()
            .position(|l| {
                *l == "gpg --batch --passphrase '' --quick-generate-key \"$name <$email>\" ed25519 sign 1y"
            })
            .unwrap();
        assert_eq!(c[g + 1], "gpg --list-secret-keys --keyid-format long");
        let lines = all(&s);
        let i = lines
            .iter()
            .position(|l| l.contains("uid line ends in the address in angle brackets"))
            .unwrap();
        let inst = lines
            .iter()
            .position(|l| l.contains("signing-key.asc\" /"))
            .unwrap();
        assert!(i < inst);
    }

    #[test]
    fn signing_key_is_installed_from_a_file() {
        let s = step8(&fixture_values());
        for l in all(&s) {
            assert!(!l.contains("| sudo install"), "{l}");
            assert!(
                !l.contains("/dev/stdin") || !l.contains("export-secret-keys"),
                "{l}"
            );
        }
        let c = key_lines(&s);
        assert!(c.contains(
            &"(umask 077; gpg --armor --export-secret-keys > \"$GNUPGHOME/signing-key.asc\")"
        ));
        let chain = c.iter().find(|l| l.starts_with("test -s")).unwrap();
        let root = "/etc/factoryctl/credentials/m39/signing-key";
        let want = format!(
            "test -s \"$GNUPGHOME/signing-key.asc\" && grep -q -- '-----BEGIN PGP PRIVATE KEY BLOCK-----' \"$GNUPGHOME/signing-key.asc\" && gpg --batch --list-packets \"$GNUPGHOME/signing-key.asc\" >/dev/null && sudo install -m 0600 -o root -g root \"$GNUPGHOME/signing-key.asc\" {root} && sudo cmp \"$GNUPGHOME/signing-key.asc\" {root}"
        );
        assert_eq!(**chain, want);
        assert!(
            all(&s)
                .iter()
                .any(|l| l.contains("the saved key was left as it was"))
        );
    }

    /// Runs the printed chain with stand-ins for sudo, gpg and install, and no real key or /etc.
    fn run_chain(contents: &str) -> (bool, String) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let log = dir.path().join("calls");
        for (name, body) in [
            ("sudo", "exec \"$@\"".to_string()),
            ("gpg", "exit 0".to_string()),
            ("cmp", "exit 0".to_string()),
            ("install", format!("echo install >> {}", log.display())),
        ] {
            let f = bin.join(name);
            std::fs::write(&f, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let home = dir.path().join("gnupg");
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("signing-key.asc"), contents).unwrap();
        let s = step8(&fixture_values());
        let chain = key_lines(&s)
            .into_iter()
            .find(|l| l.starts_with("test -s"))
            .unwrap()
            .to_string();
        let status = std::process::Command::new("/usr/bin/sh")
            .args(["-c", &chain])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("GNUPGHOME", &home)
            .status()
            .unwrap();
        (
            status.success(),
            std::fs::read_to_string(&log).unwrap_or_default(),
        )
    }

    #[test]
    fn signing_key_chain_stops_on_empty() {
        let (ok, calls) = run_chain("");
        assert!(!ok);
        assert_eq!(calls, "");
        let (ok, calls) = run_chain("not a key\n");
        assert!(!ok);
        assert_eq!(calls, "");
        let (ok, calls) = run_chain("-----BEGIN PGP PRIVATE KEY BLOCK-----\nx\n");
        assert!(ok);
        assert_eq!(calls, "install\n");
    }

    #[test]
    fn signing_key_block_ends_the_agent_and_the_variable() {
        let s = step8(&fixture_values());
        let cmds = commands(&s);
        let kill = cmds
            .iter()
            .position(|c| *c == "gpgconf --kill gpg-agent")
            .unwrap();
        assert_eq!(cmds[kill + 1], "rm -r \"$GNUPGHOME\"");
        assert_eq!(cmds[kill + 2], "unset GNUPGHOME");
    }

    #[test]
    fn no_plugins_leaves_the_plugin_line_out() {
        let mut v = fixture_values();
        v.plugins.clear();
        let s = template(&v);
        assert!(!has(&s, "The plugins named by"));
        assert!(!has(&s, "installed: ."));
        assert!(has(&template(&fixture_values()), "The plugins named by"));
    }

    #[test]
    fn step_9_opens_with_the_admin() {
        for v in [fixture_values(), Values::placeholders()] {
            let s = step9(&v);
            assert_eq!(
                s.lines[0],
                Line::Text(
                    "As the admin, back in your own shell (exit the driver's shell first):"
                        .to_string()
                )
            );
        }
    }

    /// The managed settings step writes this build's own file with `init settings <build>`, says
    /// its sessions alone see it and that its folder holds that one file; nothing of the server's
    /// `/etc/claude-code` or of every build's plugins.
    #[test]
    fn settings_step_is_the_builds_own() {
        for v in [fixture_values(), Values::placeholders()] {
            let s = settings_step(&v);
            let n = v.q(&v.build);
            assert_eq!(commands(&s), [format!("sudo factoryctl init settings {n}")]);
            assert!(has(&s, "/etc/factoryctl/claude-code/"), "{:?}", all(&s));
            assert!(has(&s, "holds that one file"), "{:?}", all(&s));
            assert!(has(&s, "only this build's sessions"), "{:?}", all(&s));
            assert!(!has(&s, "every installed build"), "{:?}", all(&s));
            assert!(!has(&s, "managed-settings.d"), "{:?}", all(&s));
            assert!(
                !all(&s)
                    .iter()
                    .any(|l| l.contains("/etc/claude-code/managed-settings.json")),
                "{:?}",
                all(&s)
            );
            assert_eq!(
                s.check,
                Check::Rows(vec![
                    "managed settings",
                    "settings folder",
                    "session settings"
                ])
            );
        }
    }

    #[test]
    fn caches_sit_between_the_tool_step_and_the_template() {
        let mut v = fixture_values();
        v.read_only_sources = vec!["/opt/pw".to_string()];
        let t: Vec<String> = crate::setup::steps(&v)
            .into_iter()
            .map(|s| s.title)
            .collect();
        let i12 = t
            .iter()
            .position(|x| x == "Caches and toolchains, root-owned")
            .unwrap();
        assert_eq!(t[i12 - 1], "factoryctl's own settings, and its journal");
        assert_eq!(t[i12 - 2], "The session units");
        assert_eq!(t[i12 + 1], "The template, and its first baseline");
    }
}

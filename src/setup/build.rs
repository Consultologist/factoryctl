//! factoryctl's own steps of a build: the config (step 2), then steps 8 to 11 and the template.

use super::{Check, DeployKey, Line, Step, Values, doc};
use crate::config::CREDENTIALS_ROOT;
use crate::doctor::probe::socket_unit;
use crate::init::credentials::source;
use crate::session_settings::{SESSION_DIR, SETTINGS_FILE, SETTINGS_ROOT};
use crate::units::credential_file;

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

/// Step 9 is one command (0.5.0, #143): `init checkouts` clones, makes the folders and sets the
/// ACLs this step printed in 0.4.0.
fn checkouts_step(v: &Values) -> Step {
    let n = v.q(&v.build);
    Step {
        title: "The checkouts, and the driver user's read access".to_string(),
        lines: vec![
            text("As the admin, back in your own shell (exit the driver's shell first):"),
            text(
                "It clones each repository as the build user with its deploy key, sets its origin to the key's host alias, makes the folders no key clones, and gives the driver user read access to the checkouts. A checkout already there is left as it is when it matches; one that differs stops it before any change.",
            ),
            text(
                "It reads GitHub's host keys from GitHub's API (https://api.github.com/meta), and never trusts a host key on first use.",
            ),
            cmd(format!("sudo factoryctl init checkouts {n}")),
        ],
        check: Check::Rows(vec![
            "checkout",
            "checkout paths",
            "checkout branch",
            "remote",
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
                "The units are written from the config and systemd reloaded; then the socket is started.",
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
        text(
            "With no template yet, that stages the files the template needs, written from this build's config: .gitconfig, .ssh/config, .ssh/known_hosts (GitHub's host keys from its API), .config/gh/config.yml, .claude.json (the checkout trusted) and .claude/settings.json.",
        ),
        text(&format!(
            "Fill the staged copy at {}, with no secret: <name>, <email> and <signing key> in .gitconfig, and <model> in .claude/settings.json (the model alone; the root step refuses any other key and any env name; {}, \"The template and its checks\"). Each placeholder is refused until filled.",
            v.staged,
            doc("06-safety.md")
        )),
    ];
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
    fn gh_login_precondition_named() {
        let v = fixture_values();
        assert!(has(
            &step8(&v),
            "with gh logged in as owner first (gh auth login); the last GitHub step ends that login"
        ));
    }

    /// The template step says what `stage config` writes and lists only what the owner fills
    /// (#144).
    #[test]
    fn template_lists_only_what_the_owner_fills() {
        let mut v = fixture_values();
        v.plugins = Vec::new();
        let s = template(&v);
        assert!(has(&s, "stages the files the template needs"));
        for part in ["<name>", "<email>", "<signing key>", "<model>"] {
            assert!(has(&s, part), "{part}");
        }
        for part in [
            "insteadOf",
            "gh api meta",
            "IdentityFile",
            "git_protocol",
            "plugin",
        ] {
            assert!(!has(&s, part), "{part}");
        }
        v.plugins = vec!["p@m".to_string()];
        assert!(has(&template(&v), "installed: p@m."));
    }

    #[test]
    fn template_names_staged_path_and_accept() {
        let v = fixture_values();
        let s = template(&v);
        assert!(has(&s, "factoryctl stage config m39"));
        assert!(has(&s, &v.staged));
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

    /// Step 9 is `init checkouts` alone (0.5.0, #143), with the rows that check what it does.
    #[test]
    fn step_9_is_init_checkouts() {
        for v in [fixture_values(), Values::placeholders()] {
            let s = step9(&v);
            assert_eq!(
                commands(&s),
                [format!("sudo factoryctl init checkouts {}", v.q(&v.build))]
            );
            assert!(has(&s, "never trusts a host key on first use"));
            assert!(has(&s, "https://api.github.com/meta"));
            assert_eq!(
                s.check,
                Check::Rows(vec![
                    "checkout",
                    "checkout paths",
                    "checkout branch",
                    "remote",
                    "tamper"
                ])
            );
        }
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

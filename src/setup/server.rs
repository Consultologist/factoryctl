//! Steps 1 to 6 and 12: the server itself, before and after the build's config.

use super::{Check, Line, Step, Values, shell_quote};
use crate::doctor::probe::{CLAUDE, MIN_CLAUDE_CODE};

fn text(t: &str) -> Line {
    Line::Text(t.to_string())
}

fn cmd(c: String) -> Line {
    Line::Command(c)
}

/// One file under `/etc/ssh/sshd_config.d/`, as one command. Each line is built first, then
/// quoted whole, so a filled value cannot break the quoting.
fn ssh_file(name: &str, lines: &[String]) -> Line {
    let args: Vec<String> = lines.iter().map(|l| shell_quote(l)).collect();
    cmd(format!(
        "printf '%s\\n' {} | sudo tee /etc/ssh/sshd_config.d/{name} >/dev/null",
        args.join(" ")
    ))
}

pub fn steps(v: &Values) -> Vec<Step> {
    let b = v.q(&v.builder);
    let d = v.q(&v.driver);
    let (bn, dn) = (&v.builder, &v.driver);

    let accounts = Step {
        title: "The accounts".to_string(),
        lines: vec![
            text("Run this for each account that does not exist yet; the build user usually does."),
            cmd(format!("sudo adduser --disabled-password --gecos \"\" {d}")),
            text(
                "Neither account may log in with a password, and no cloud-init rule may give sudo.",
            ),
            cmd(format!("sudo usermod -p '!*' {d}")),
            cmd(format!("sudo usermod -p '!*' {b}")),
            text(
                "Before the next line, give the admin a password (sudo passwd <admin>) and check the admin is in the sudo group (groups <admin>): on a fresh cloud image the admin's sudo may come only from this rule.",
            ),
            cmd("sudo rm -f /etc/sudoers.d/90-cloud-init-users".to_string()),
            text("The admin keeps sudo, with a password. Check the sudoers files still parse."),
            cmd("sudo visudo -c".to_string()),
            text("Then test sudo in a new login (sudo -k; sudo true) before closing this one."),
        ],
        check: Check::Rows(vec!["users", "passwords", "sudo", "cloud-init sudo rule"]),
    };

    let groups = Step {
        title: "The groups and lingering".to_string(),
        lines: vec![
            text("The .deb creates the group; the driver user joins it to reach the socket."),
            text("The build user must share no group with the driver user."),
            cmd(format!("sudo usermod -aG factoryctl-drivers {d}")),
            cmd(format!("sudo loginctl enable-linger {d}")),
            cmd(format!("sudo loginctl disable-linger {b}")),
        ],
        check: Check::Rows(vec!["groups", "lingering", "runtime folder"]),
    };

    let f04 = ssh_file(
        "04-builder-local.conf",
        &[
            format!("Match User {bn},{dn} Address 127.0.0.1,::1"),
            "    AuthorizedKeysFile /etc/ssh/authorized_keys/%u".to_string(),
            "    AuthenticationMethods publickey".to_string(),
            "    KbdInteractiveAuthentication no".to_string(),
            "    PasswordAuthentication no".to_string(),
            "    AllowTcpForwarding no".to_string(),
            "    X11Forwarding no".to_string(),
        ],
    );
    let f05 = ssh_file(
        "05-mfa.conf",
        &[
            "UsePAM yes".to_string(),
            "KbdInteractiveAuthentication yes".to_string(),
            "AuthenticationMethods publickey,keyboard-interactive".to_string(),
        ],
    );
    let f10 = ssh_file(
        "10-allow-users.conf",
        &[format!(
            "AllowUsers <admin> {bn}@127.0.0.1 {bn}@::1 {dn}@127.0.0.1 {dn}@::1"
        )],
    );
    let ssh = Step {
        title: "SSH".to_string(),
        lines: vec![
            text(
                "sshd keeps the first value it reads, so the file names set the order: 04 before 05.",
            ),
            f04,
            f05,
            text("Replace <admin> with your own login before running the next line."),
            f10,
            text(
                "The key files are root-owned, so nothing running as the build user can add a key.",
            ),
            cmd("sudo install -d -m 0755 -o root -g root /etc/ssh/authorized_keys".to_string()),
            text("Paste each account's public key, then press Ctrl-D."),
            cmd(format!(
                "sudo install -m 0644 -o root -g root /dev/stdin /etc/ssh/authorized_keys/{b}"
            )),
            cmd(format!(
                "sudo install -m 0644 -o root -g root /dev/stdin /etc/ssh/authorized_keys/{d}"
            )),
            cmd("sudo sshd -t".to_string()),
            cmd("sudo systemctl reload ssh".to_string()),
            text(
                "Test a new login before closing this one. The admin's TOTP uses libpam-oath (docs/07).",
            ),
        ],
        check: Check::Rows(vec!["ssh"]),
    };

    let cron = Step {
        title: "No cron or at for the build user".to_string(),
        lines: vec![
            text("A job scheduled by the build user would run outside the guard."),
            cmd(format!("echo {b} | sudo tee -a /etc/cron.deny")),
            cmd(format!("echo {b} | sudo tee -a /etc/at.deny")),
            text("Remove the build user from /etc/cron.allow and /etc/at.allow if they exist."),
        ],
        check: Check::Rows(vec!["cron and at"]),
    };

    let git = Step {
        title: "Git ignores bare repositories".to_string(),
        lines: vec![
            text(
                "A bare repository planted in a checkout can run its hooks; git must not use one unasked.",
            ),
            cmd("sudo git config --system safe.bareRepository explicit".to_string()),
        ],
        check: Check::Rows(vec!["git system config"]),
    };

    let claude = Step {
        title: "Claude Code, root-owned".to_string(),
        lines: vec![
            text(&format!(
                "Claude Code's native binary goes at {CLAUDE}, owned by root, at least version {MIN_CLAUDE_CODE}."
            )),
            text(
                "Its folders must not be writable by group or others, so a session cannot replace it.",
            ),
            text(
                "How to install it as root is to verify (docs/10); auto-update goes off in step 11.",
            ),
        ],
        check: Check::Rows(vec!["tools", "claude version"]),
    };

    vec![accounts, groups, ssh, cron, git, claude]
}

/// Step 12: `None` when the build has no read-only source to own.
pub fn caches(v: &Values) -> Option<Step> {
    if v.read_only_sources.is_empty() {
        return None;
    }
    let mut lines = vec![
        text(
            "Fill each source first (for example the Playwright browsers, copied from the laptop).",
        ),
        text(
            "Root owns it and no one else can write to it; the template's settings point at it (step 13).",
        ),
    ];
    for src in &v.read_only_sources {
        let q = v.q(src);
        lines.push(cmd(format!("sudo chown -R root:root {q}")));
        lines.push(cmd(format!("sudo chmod -R go-w {q}")));
    }
    Some(Step {
        title: "Caches and toolchains, root-owned".to_string(),
        lines,
        check: Check::Not("only the build's [doctor] checks can, for what they name".to_string()),
    })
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

    #[test]
    fn server_titles_in_order() {
        let t: Vec<String> = steps(&fixture_values())
            .into_iter()
            .map(|s| s.title)
            .collect();
        assert_eq!(
            t,
            [
                "The accounts",
                "The groups and lingering",
                "SSH",
                "No cron or at for the build user",
                "Git ignores bare repositories",
                "Claude Code, root-owned"
            ]
        );
    }

    #[test]
    fn accounts_name_both_users() {
        let all = steps(&fixture_values());
        let c = commands(&all[0]);
        assert!(c.contains(&"sudo usermod -p '!*' driver"));
        assert!(c.contains(&"sudo usermod -p '!*' builder"));
    }

    #[test]
    fn ssh_files_filled_in() {
        let all = steps(&fixture_values());
        let c = commands(&all[2]).join("\n");
        assert!(c.contains(
            "AllowUsers <admin> builder@127.0.0.1 builder@::1 driver@127.0.0.1 driver@::1"
        ));
        assert!(c.contains("Match User builder,driver Address 127.0.0.1,::1"));
        assert!(c.contains("/etc/ssh/authorized_keys/driver"));
    }

    #[test]
    fn cron_and_at_lines() {
        let all = steps(&fixture_values());
        assert_eq!(
            commands(&all[3]),
            [
                "echo builder | sudo tee -a /etc/cron.deny",
                "echo builder | sudo tee -a /etc/at.deny"
            ]
        );
    }

    #[test]
    fn caches_none_when_empty() {
        assert!(caches(&fixture_values()).is_none());
    }

    #[test]
    fn caches_quotes_a_source() {
        let mut v = fixture_values();
        v.read_only_sources = vec!["/opt/my cache".to_string()];
        let step = caches(&v).unwrap();
        let c = commands(&step);
        assert_eq!(c.len(), 2);
        assert!(c.iter().all(|x| x.contains("'/opt/my cache'")));
    }

    #[test]
    fn caches_placeholder() {
        let step = caches(&Values::placeholders()).unwrap();
        assert!(commands(&step).iter().all(|x| x.contains("<source>")));
    }
}

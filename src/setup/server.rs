//! The server's own steps, after the build's config (accounts to Claude Code), and the caches.

use super::{Check, Line, Step, Values, doc, shell_quote};
use crate::doctor::probe::CLAUDE;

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

/// The tail both branches of step 5 end with: the check and reload as one line (no reload after
/// a failed check), the driver user's key file, the result for the build user, doctor, and a new
/// login before this one is closed.
fn ssh_tail(v: &Values, see_builder: &str, after: &str) -> Vec<Line> {
    let d = v.q(&v.driver);
    let dn = &v.driver;
    vec![
        text("Check the files, and reload sshd only if they pass:"),
        cmd("sudo sshd -t && sudo systemctl reload ssh".to_string()),
        text(&format!(
            "The key file is root-owned, so nothing running as the build user can add a key. Paste {dn}'s public key, then press Ctrl-D."
        )),
        cmd("sudo install -d -m 0755 -o root -g root /etc/ssh/authorized_keys".to_string()),
        cmd(format!(
            "sudo install -m 0644 -o root -g root /dev/stdin /etc/ssh/authorized_keys/{d}"
        )),
        text(
            "See the result for the build user: no allowusers entry may name it, or a denyusers entry names it with no host. Then doctor's ssh row must pass.",
        ),
        cmd(see_builder.to_string()),
        cmd(format!("sudo factoryctl doctor {}", v.q(&v.build))),
        text(&format!(
            "Test a new login as the admin and as {dn} before closing this one. If one fails, put the copy back with the restore line above.{after}"
        )),
    ]
}

/// Step 5: only the driver user has SSH, from localhost with its key (decided by the owner,
/// 2026-11-28); the build user has none. The step looks at the server first; on one that has
/// SSH settings the admin edits the files with sudoedit, guided, and nothing is written by a
/// generated command (decision 3, 2026-12-01); on a new server it writes the three files.
fn ssh_step(v: &Values) -> Step {
    let b = v.q(&v.builder);
    let (bn, dn) = (&v.builder, &v.driver);
    let backup = v.q(&format!("/root/ssh-before-{}", v.build));
    let partial = v.q(&format!("/root/ssh-before-{}.partial", v.build));
    let admin_check = [
        text(
            "Before the reload, check you are still let in. Replace <admin>, <your address> and <your host> with your login, the address you connect from and its name; an allowusers entry must name you:",
        ),
        cmd(
            "sudo sshd -T -C user=<admin>,addr=<your address>,host=<your host> | grep -i allowusers"
                .to_string(),
        ),
    ];
    let see_builder = format!(
        "sudo sshd -T -C user={b},addr=127.0.0.1,host=localhost | grep -i -E '^(allowusers|denyusers)'"
    );
    let local_block = [
        format!("Match User {dn} Address 127.0.0.1,::1"),
        "    AuthorizedKeysFile /etc/ssh/authorized_keys/%u".to_string(),
        "    AuthenticationMethods publickey".to_string(),
        "    KbdInteractiveAuthentication no".to_string(),
        "    PasswordAuthentication no".to_string(),
        "    AllowTcpForwarding no".to_string(),
        "    X11Forwarding no".to_string(),
    ];
    let f04 = ssh_file(&v.q(&format!("04-{dn}-local.conf")), &local_block);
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
        &[format!("AllowUsers <admin> {dn}@127.0.0.1 {dn}@::1")],
    );

    let mut lines = vec![
        text(&format!(
            "Only {dn} logs in over SSH: from localhost, with its own key, listed in a root-owned file (the owner's terminal for the build: herdr, watch, log follow, scp). The build user {bn} has no SSH at all; maintenance goes through machinectl shell {bn}@ from the admin. This is about logins to this server: a session's git over SSH to GitHub does not change."
        )),
        text("First look at what sshd reads:"),
        cmd("sudo ls -l /etc/ssh/sshd_config.d/".to_string()),
        cmd(
            "sudo grep -n -i -E '^[[:space:]]*(Match|AllowUsers|DenyUsers)' /etc/ssh/sshd_config /etc/ssh/sshd_config.d/*"
                .to_string(),
        ),
        cmd(see_builder.clone()),
        text(
            "If any of these files exist, or the grep shows lines, follow *A server that has SSH settings*; otherwise *A new server*.",
        ),
        text(
            "Either way, keep a copy of sshd's settings before any change. An existing copy is kept on purpose: it holds the settings from before the first change, so this line does nothing when it is there. The copy is made beside it and moved into place only when whole, so a half-done copy is never kept.",
        ),
        cmd(format!(
            "sudo test ! -e {backup} && sudo rm -rf {partial} && sudo mkdir -m 0700 {partial} && sudo cp -a /etc/ssh/sshd_config /etc/ssh/sshd_config.d {partial}/ && sudo mv {partial} {backup}"
        )),
        text(
            "To put the copy back at any point (only when the copy holds both, the live folder is removed first, so a file added since goes too), then check and reload; keep this terminal open until a new login works:",
        ),
        cmd(format!(
            "sudo test -d {backup}/sshd_config.d && sudo test -f {backup}/sshd_config && sudo rm -rf /etc/ssh/sshd_config.d && sudo cp -a {backup}/sshd_config.d /etc/ssh/ && sudo cp -a {backup}/sshd_config /etc/ssh/sshd_config"
        )),
        cmd("sudo sshd -t && sudo systemctl reload ssh".to_string()),
        // The branch for a server that has SSH settings: guided edits, never a generated one.
        text(
            "A server that has SSH settings (vps-setup's, for one: its file names vary, so use the ones the grep named): edit the files yourself with sudoedit; nothing here writes them.",
        ),
        text("Replace <file> with each file the grep named, in turn:"),
        cmd("sudoedit <file>".to_string()),
        text(&format!(
            "1. Add {dn} to the Match User line of the local block (the one on Address 127.0.0.1,::1). If there is none, add this block in a file of its own that sorts before the one setting AuthenticationMethods for everyone (05-mfa.conf), such as sudoedit /etc/ssh/sshd_config.d/04-{dn}-local.conf (sudoedit makes it):"
        )),
    ];
    lines.extend(local_block.iter().map(|l| text(l)));
    lines.extend([
        text(&format!(
            "2. Add {dn}@127.0.0.1 {dn}@::1 to the AllowUsers line, or, if there is no AllowUsers line, add AllowUsers <admin> {dn}@127.0.0.1 {dn}@::1, your own login first (in place of <admin>), in /etc/ssh/sshd_config.d/10-allow-users.conf (sudoedit makes it), never after a Match line: everything after one belongs to that block."
        )),
        text(
            "3. In the same edit, if the build user is named on any line, remove it, and remove a line or block that would be left with no name. Never touch 05-mfa.conf or the admin's entry.",
        ),
        text(
            "An account still used by M39 or an older build keeps its SSH until that build has finished.",
        ),
        text(
            "The build user's key file goes too, but run this only once no other build (M39 or an older one) still uses that account:",
        ),
        cmd(format!("sudo rm -f /etc/ssh/authorized_keys/{b}")),
    ]);
    lines.extend(admin_check.clone());
    lines.extend(ssh_tail(
        v,
        &see_builder,
        " This server is done: skip *A new server*, below.",
    ));
    // The branch for a new server: the three files, written whole.
    lines.extend([
        text(&format!(
            "A new server: write the three files. sshd keeps the first value it reads, so the file names set the order: 04 before 05. The admin's TOTP uses libpam-oath ({}, \"SSH\").",
            doc("07-build-server.md")
        )),
        f04,
        f05,
        text("Replace <admin> with your own login before running the next line."),
        f10,
    ]);
    lines.extend(admin_check);
    lines.extend(ssh_tail(v, &see_builder, ""));
    Step {
        title: "SSH".to_string(),
        lines,
        check: Check::Rows(vec!["ssh"]),
    }
}

/// Step 1: the package. GitHub's own apt repository for `gh` first (the package depends on it),
/// then this project's, as docs/08 prints them.
pub fn factoryctl_step() -> Step {
    // GitHub's lines for gh, quoted from
    // https://github.com/cli/cli/blob/trunk/docs/install_linux.md (checked 2026-11-28), as one
    // line, and without that page's last two (`sudo apt update`, `sudo apt install gh -y`):
    // the last command here updates and installs, and the package depends on gh.
    let gh = concat!(
        "(type -p wget >/dev/null || (sudo apt update && sudo apt install wget -y))",
        " && sudo mkdir -p -m 755 /etc/apt/keyrings",
        " && out=$(mktemp) && wget -nv -O$out https://cli.github.com/packages/githubcli-archive-keyring.gpg",
        " && cat $out | sudo tee /etc/apt/keyrings/githubcli-archive-keyring.gpg > /dev/null",
        " && sudo chmod go+r /etc/apt/keyrings/githubcli-archive-keyring.gpg",
        " && sudo mkdir -p -m 755 /etc/apt/sources.list.d",
        " && echo \"deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main\" | sudo tee /etc/apt/sources.list.d/github-cli.list > /dev/null",
    );
    Step {
        title: "factoryctl itself".to_string(),
        lines: vec![
            text(&format!(
                "Shown for reference: factoryctl must already be installed to print this, so the same steps are in the README and {}, for a server that has no copy yet.",
                doc("08-distribution.md")
            )),
            text(
                "The package installs the binary, the man pages, the completions, the factoryctl-drivers group and the empty folders under /etc/factoryctl and /var/lib/factoryctl. It depends on gh, which comes from GitHub's own apt repository, so that is added first.",
            ),
            cmd(gh.to_string()),
            text("Then this project's repository and its signing key, and the install."),
            cmd(
                "curl -fsSL https://packages.consultologist.ai/key.gpg | sudo tee /etc/apt/keyrings/consultologist.gpg >/dev/null"
                    .to_string(),
            ),
            cmd(
                "echo \"deb [signed-by=/etc/apt/keyrings/consultologist.gpg] https://packages.consultologist.ai stable main\" | sudo tee /etc/apt/sources.list.d/consultologist.list"
                    .to_string(),
            ),
            cmd("sudo apt update && sudo apt install factoryctl".to_string()),
        ],
        check: Check::Not(
            "doctor runs factoryctl itself, so it cannot run before it".to_string(),
        ),
    }
}

pub fn steps(v: &Values) -> Vec<Step> {
    let accounts = Step {
        title: "The accounts".to_string(),
        lines: vec![
            text(
                "One command makes the accounts the config declares, with their homes, and sets them up: it locks both passwords, puts the driver user in the factoryctl-drivers group (the package made the group; init accounts makes it only for a binary installed by hand), turns lingering on for the driver user and off for the build user, and denies cron and at to the build user.",
            ),
            text(
                "It asks before it changes an account that already exists, and it stops if the build user shares a group with the driver user.",
            ),
            cmd(format!("sudo factoryctl init accounts {}", v.q(&v.build))),
            text(
                "If the build user is listed in /etc/cron.allow or /etc/at.allow, remove that line first: init never edits an allow file, and stops if it finds one.",
            ),
        ],
        check: Check::Rows(vec![
            "users",
            "passwords",
            "groups",
            "lingering",
            "runtime folder",
            "cron and at",
        ]),
    };

    let sudo = Step {
        title: "The admin's sudo".to_string(),
        lines: vec![
            text(
                "No cloud-init rule may give sudo to the accounts. A mistake here can lock the admin out, so these lines stay yours to run.",
            ),
            text(
                "Before the next line, give the admin a password (sudo passwd <admin>) and check the admin is in the sudo group (groups <admin>): on a fresh cloud image the admin's sudo may come only from this rule.",
            ),
            cmd("sudo rm -f /etc/sudoers.d/90-cloud-init-users".to_string()),
            text("The admin keeps sudo, with a password. Check the sudoers files still parse."),
            cmd("sudo visudo -c".to_string()),
            text("Then test sudo in a new login (sudo -k; sudo true) before closing this one."),
        ],
        check: Check::Rows(vec!["sudo", "cloud-init sudo rule"]),
    };

    let ssh = ssh_step(v);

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
                "Claude Code's native binary goes at {CLAUDE}, owned by root, at a version this factoryctl was tested with ({}): only those run.",
                crate::claude_version::tested_list()
            )),
            text(
                "Its folders must not be writable by group or others, so a session cannot replace it.",
            ),
            text(&format!(
                "How to install it as root is to verify ({}); auto-update goes off in step 10.",
                doc("10-open-questions.md")
            )),
        ],
        check: Check::Rows(vec!["tools", "claude version"]),
    };

    vec![accounts, sudo, ssh, git, claude]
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
    fn factoryctl_step_first() {
        let s = factoryctl_step();
        assert_eq!(s.title, "factoryctl itself");
        let c = commands(&s);
        assert_eq!(c.len(), 4);
        // GitHub's own lines for gh, as cli.github.com documents them (checked 2026-11-28), in
        // order, as one command.
        let want_gh = [
            "(type -p wget >/dev/null || (sudo apt update && sudo apt install wget -y))",
            "sudo mkdir -p -m 755 /etc/apt/keyrings",
            "out=$(mktemp) && wget -nv -O$out https://cli.github.com/packages/githubcli-archive-keyring.gpg",
            "cat $out | sudo tee /etc/apt/keyrings/githubcli-archive-keyring.gpg > /dev/null",
            "sudo chmod go+r /etc/apt/keyrings/githubcli-archive-keyring.gpg",
            "sudo mkdir -p -m 755 /etc/apt/sources.list.d",
            "echo \"deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main\" | sudo tee /etc/apt/sources.list.d/github-cli.list > /dev/null",
        ];
        assert_eq!(c[0], want_gh.join(" && "));
        assert_eq!(
            c[1],
            "curl -fsSL https://packages.consultologist.ai/key.gpg | sudo tee /etc/apt/keyrings/consultologist.gpg >/dev/null"
        );
        assert_eq!(
            c[2],
            "echo \"deb [signed-by=/etc/apt/keyrings/consultologist.gpg] https://packages.consultologist.ai stable main\" | sudo tee /etc/apt/sources.list.d/consultologist.list"
        );
        assert_eq!(c[3], "sudo apt update && sudo apt install factoryctl");
        match &s.check {
            Check::Not(why) => assert_eq!(
                why,
                "doctor runs factoryctl itself, so it cannot run before it"
            ),
            Check::Rows(_) => panic!("no doctor row checks the install"),
        }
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
                "The admin's sudo",
                "SSH",
                "Git ignores bare repositories",
                "Claude Code, root-owned"
            ]
        );
    }

    #[test]
    fn accounts_is_one_command() {
        let all = steps(&fixture_values());
        assert_eq!(commands(&all[0]), ["sudo factoryctl init accounts m39"]);
        let ph = steps(&Values::placeholders());
        assert_eq!(commands(&ph[0]), ["sudo factoryctl init accounts <build>"]);
    }

    #[test]
    fn sudo_step_keeps_the_admins_lines() {
        let all = steps(&fixture_values());
        assert_eq!(
            commands(&all[1]),
            [
                "sudo rm -f /etc/sudoers.d/90-cloud-init-users",
                "sudo visudo -c"
            ]
        );
    }

    fn ssh_step(v: &Values) -> Step {
        steps(v)
            .into_iter()
            .find(|s| s.title == "SSH")
            .expect("an SSH step")
    }

    fn texts(s: &Step) -> Vec<&str> {
        s.lines
            .iter()
            .filter_map(|l| match l {
                Line::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    /// The index of the first line holding `needle`, text or command.
    fn at(s: &Step, needle: &str) -> usize {
        s.lines
            .iter()
            .position(|l| match l {
                Line::Text(t) | Line::Command(t) => t.contains(needle),
            })
            .unwrap_or_else(|| panic!("no line holds {needle:?}"))
    }

    /// The lines of the branch whose first text line starts with `head`: up to the next branch,
    /// or the end of the step.
    fn branch<'a>(s: &'a Step, head: &str) -> &'a [Line] {
        let start = s
            .lines
            .iter()
            .position(|l| matches!(l, Line::Text(t) if t.starts_with(head)))
            .unwrap_or_else(|| panic!("no branch {head:?}"));
        let end = s.lines[start + 1..]
            .iter()
            .position(|l| matches!(l, Line::Text(t) if t.starts_with(SET_UP) || t.starts_with(NEW)))
            .map_or(s.lines.len(), |i| start + 1 + i);
        &s.lines[start..end]
    }

    fn branch_commands(lines: &[Line]) -> Vec<&str> {
        lines
            .iter()
            .filter_map(|l| match l {
                Line::Command(c) => Some(c.as_str()),
                _ => None,
            })
            .collect()
    }

    const SET_UP: &str = "A server that has SSH settings";
    const NEW: &str = "A new server";

    /// Only the driver user has SSH (decided by the owner, 2026-11-28): every line that grants a
    /// login names the driver user and never the build user, except the one line that removes
    /// the build user's key file.
    #[test]
    fn ssh_step_driver_only() {
        let s = ssh_step(&fixture_values());
        let grants =
            regex::Regex::new(r"Match User |AllowUsers [^|)]|/etc/ssh/authorized_keys/[^%]")
                .unwrap();
        let builder = regex::Regex::new(r"\bbuilder\b").unwrap();
        let rm = "sudo rm -f /etc/ssh/authorized_keys/builder";
        let mut seen_rm = 0;
        let mut seen = 0;
        for l in &s.lines {
            match l {
                Line::Command(c) if c == rm => seen_rm += 1,
                Line::Command(c) if grants.is_match(c) => {
                    seen += 1;
                    assert!(c.contains("driver"), "{c}");
                    assert!(!builder.is_match(c), "{c}");
                }
                Line::Text(t) if grants.is_match(t) => {
                    seen += 1;
                    assert!(!builder.is_match(t), "{t}");
                }
                _ => {}
            }
        }
        assert_eq!(seen_rm, 1, "the build user's key file is removed once");
        assert!(
            branch_commands(branch(&s, SET_UP)).contains(&rm),
            "the rm line is in the set-up branch"
        );
        assert!(seen >= 6, "only {seen} lines grant a login");
        let c = commands(&s).join("\n");
        assert!(c.contains("Match User driver Address 127.0.0.1,::1"), "{c}");
        assert!(
            c.contains("AllowUsers <admin> driver@127.0.0.1 driver@::1"),
            "{c}"
        );
        assert!(c.contains("/etc/ssh/authorized_keys/driver"), "{c}");
        assert!(
            c.contains("/etc/ssh/sshd_config.d/04-driver-local.conf"),
            "{c}"
        );
        assert!(!c.contains("04-builder-local.conf"), "{c}");
        // The placeholders' form names the placeholders the same way.
        let ph = commands(&ssh_step(&Values::placeholders())).join("\n");
        assert!(
            ph.contains("Match User <driver> Address 127.0.0.1,::1"),
            "{ph}"
        );
        assert!(
            ph.contains("/etc/ssh/sshd_config.d/04-<driver>-local.conf"),
            "{ph}"
        );
        assert!(!ph.contains("Match User <builder>"), "{ph}");
    }

    /// The step looks at what the server holds before it says which branch to follow.
    #[test]
    fn ssh_step_looks_first() {
        let s = ssh_step(&fixture_values());
        let c = commands(&s);
        assert_eq!(
            &c[..3],
            [
                "sudo ls -l /etc/ssh/sshd_config.d/",
                "sudo grep -n -i -E '^[[:space:]]*(Match|AllowUsers|DenyUsers)' /etc/ssh/sshd_config /etc/ssh/sshd_config.d/*",
                "sudo sshd -T -C user=builder,addr=127.0.0.1,host=localhost | grep -i -E '^(allowusers|denyusers)'",
            ]
        );
        let says = at(
            &s,
            "If any of these files exist, or the grep shows lines, follow *A server that has SSH settings*; otherwise *A new server*.",
        );
        assert!(says > at(&s, "sudo sshd -T -C user=builder"));
        let opens = |head: &str| {
            s.lines
                .iter()
                .position(|l| matches!(l, Line::Text(t) if t.starts_with(head)))
                .unwrap()
        };
        assert!(says < opens(SET_UP) && says < opens(NEW));
        let ph_step = ssh_step(&Values::placeholders());
        let ph = commands(&ph_step);
        assert_eq!(
            ph[2],
            "sudo sshd -T -C user=<builder>,addr=127.0.0.1,host=localhost | grep -i -E '^(allowusers|denyusers)'"
        );
    }

    /// A copy of sshd's settings is kept before any change, never over an older one, and the
    /// line that puts it back is printed with the check and the reload (R1-2, R1-4, R4-6).
    #[test]
    fn ssh_step_backup_and_restore() {
        let s = ssh_step(&fixture_values());
        // The copy is made in a folder beside it and moved into place only when whole, so a
        // half-done copy is never kept as the backup.
        let backup = "sudo test ! -e /root/ssh-before-m39 && sudo rm -rf /root/ssh-before-m39.partial && sudo mkdir -m 0700 /root/ssh-before-m39.partial && sudo cp -a /etc/ssh/sshd_config /etc/ssh/sshd_config.d /root/ssh-before-m39.partial/ && sudo mv /root/ssh-before-m39.partial /root/ssh-before-m39";
        // The live folder is removed only when the copy holds both.
        let restore = "sudo test -d /root/ssh-before-m39/sshd_config.d && sudo test -f /root/ssh-before-m39/sshd_config && sudo rm -rf /etc/ssh/sshd_config.d && sudo cp -a /root/ssh-before-m39/sshd_config.d /etc/ssh/ && sudo cp -a /root/ssh-before-m39/sshd_config /etc/ssh/sshd_config";
        let c = commands(&s);
        let b = c
            .iter()
            .position(|x| *x == backup)
            .expect("the backup line");
        let r = c
            .iter()
            .position(|x| *x == restore)
            .expect("the restore line");
        assert_eq!(c[r + 1], "sudo sshd -t && sudo systemctl reload ssh");
        // Before any change: no sudoedit, tee, rm or install comes before it.
        let first_change = c
            .iter()
            .position(|x| {
                x.starts_with("sudoedit ")
                    || x.contains("| sudo tee ")
                    || x.starts_with("sudo rm -f /etc/ssh/")
                    || x.starts_with("sudo install ")
            })
            .unwrap();
        assert!(b < first_change && b < r, "{c:?}");
        let t = texts(&s).join("\n");
        assert!(
            t.contains("keep this terminal open until a new login works"),
            "{t}"
        );
        assert!(t.contains("An existing copy is kept on purpose"), "{t}");
        let ph_step = ssh_step(&Values::placeholders());
        let ph = commands(&ph_step);
        assert!(ph.contains(&"sudo test ! -e /root/ssh-before-<build> && sudo rm -rf /root/ssh-before-<build>.partial && sudo mkdir -m 0700 /root/ssh-before-<build>.partial && sudo cp -a /etc/ssh/sshd_config /etc/ssh/sshd_config.d /root/ssh-before-<build>.partial/ && sudo mv /root/ssh-before-<build>.partial /root/ssh-before-<build>"), "{ph:?}");
        assert!(ph.contains(&"sudo test -d /root/ssh-before-<build>/sshd_config.d && sudo test -f /root/ssh-before-<build>/sshd_config && sudo rm -rf /etc/ssh/sshd_config.d && sudo cp -a /root/ssh-before-<build>/sshd_config.d /etc/ssh/ && sudo cp -a /root/ssh-before-<build>/sshd_config /etc/ssh/sshd_config"), "{ph:?}");
    }

    /// On a server that has SSH settings nothing is written by a generated command: the admin
    /// edits the files with sudoedit, guided in order (decision 3, 2026-12-01).
    #[test]
    fn ssh_step_guided_edit() {
        let s = ssh_step(&fixture_values());
        let lines = branch(&s, SET_UP);
        let c = branch_commands(lines);
        let into_etc_ssh = regex::Regex::new(r">\s*/etc/ssh").unwrap();
        for x in &c {
            assert!(!x.contains("sed "), "{x}");
            assert!(!x.contains("tee "), "{x}");
            assert!(!into_etc_ssh.is_match(x), "{x}");
        }
        assert!(c.contains(&"sudoedit <file>"), "{c:?}");
        let text: Vec<&str> = lines
            .iter()
            .filter_map(|l| match l {
                Line::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let pos = |needle: &str| {
            text.iter()
                .position(|t| t.contains(needle))
                .unwrap_or_else(|| panic!("no text holds {needle:?}: {text:#?}"))
        };
        let match_line = pos("Add driver to the Match User line of the local block");
        let block = pos("Match User driver Address 127.0.0.1,::1");
        let allow = pos("Add driver@127.0.0.1 driver@::1 to the AllowUsers line");
        let no_allow = pos(
            "if there is no AllowUsers line, add AllowUsers <admin> driver@127.0.0.1 driver@::1, your own login first",
        );
        // Where it goes: a file of its own, never after a Match line.
        let where_ = pos("in /etc/ssh/sshd_config.d/10-allow-users.conf");
        assert_eq!(where_, no_allow, "{text:#?}");
        assert!(
            text[no_allow]
                .contains("never after a Match line: everything after one belongs to that block"),
            "{text:#?}"
        );
        let remove = pos(
            "In the same edit, if the build user is named on any line, remove it, and remove a line or block that would be left with no name",
        );
        let never = pos("Never touch 05-mfa.conf or the admin's entry");
        let m39 = pos(
            "An account still used by M39 or an older build keeps its SSH until that build has finished",
        );
        assert!(
            match_line < block && block < allow && allow <= no_allow,
            "{text:#?}"
        );
        assert!(
            no_allow < remove && remove <= never && never <= m39,
            "{text:#?}"
        );
        // The admin is shown still let in, before the reload.
        let admin = "sudo sshd -T -C user=<admin>,addr=<your address>,host=<your host> | grep -i allowusers";
        let a = c
            .iter()
            .position(|x| *x == admin)
            .expect("the admin's check");
        let reload = c
            .iter()
            .position(|x| *x == "sudo sshd -t && sudo systemctl reload ssh")
            .unwrap();
        assert!(a < reload, "{c:?}");
        assert!(
            c.contains(&"sudo rm -f /etc/ssh/authorized_keys/builder"),
            "{c:?}"
        );
        // The old key file goes only when no other build still uses the account.
        let rm_at = lines
            .iter()
            .position(|l| matches!(l, Line::Command(x) if x == "sudo rm -f /etc/ssh/authorized_keys/builder"))
            .unwrap();
        match &lines[rm_at - 1] {
            Line::Text(t) => assert!(
                t.contains(
                    "only once no other build (M39 or an older one) still uses that account"
                ),
                "{t}"
            ),
            other => panic!("no text before the rm line: {other:?}"),
        }
    }

    /// On a new server the three files are written, naming only the driver user.
    #[test]
    fn ssh_step_new_server() {
        let s = ssh_step(&fixture_values());
        let c = branch_commands(branch(&s, NEW));
        for file in ["04-driver-local.conf", "05-mfa.conf", "10-allow-users.conf"] {
            assert!(
                c.iter().any(|x| x.starts_with("printf '%s\\n' ")
                    && x.ends_with(&format!(
                        "| sudo tee /etc/ssh/sshd_config.d/{file} >/dev/null"
                    ))),
                "no line writes {file}: {c:?}"
            );
        }
        let files: Vec<&str> = c
            .iter()
            .copied()
            .filter(|x| x.contains("| sudo tee "))
            .collect();
        assert_eq!(files.len(), 3, "{c:?}");
        let builder = regex::Regex::new(r"\bbuilder\b").unwrap();
        for f in files {
            assert!(!builder.is_match(f), "{f}");
        }
        assert!(!c.join("\n").contains("sudoedit"), "{c:?}");
        // The admin is shown still let in, after the files are written and before the reload.
        let admin = "sudo sshd -T -C user=<admin>,addr=<your address>,host=<your host> | grep -i allowusers";
        let a = c
            .iter()
            .position(|x| *x == admin)
            .expect("the admin's check");
        let f10 = c
            .iter()
            .position(|x| x.contains("10-allow-users.conf"))
            .unwrap();
        let reload = c
            .iter()
            .position(|x| *x == "sudo sshd -t && sudo systemctl reload ssh")
            .unwrap();
        assert!(f10 < a && a < reload, "{c:?}");
    }

    /// Both branches end the same way: the check and reload as one line, the driver's key file,
    /// the result for the build user, doctor, and a new login before this one is closed.
    #[test]
    fn ssh_step_checks_and_reloads() {
        let s = ssh_step(&fixture_values());
        for head in [SET_UP, NEW] {
            let lines = branch(&s, head);
            let c = branch_commands(lines);
            let tail = [
                "sudo sshd -t && sudo systemctl reload ssh",
                "sudo install -d -m 0755 -o root -g root /etc/ssh/authorized_keys",
                "sudo install -m 0644 -o root -g root /dev/stdin /etc/ssh/authorized_keys/driver",
                "sudo sshd -T -C user=builder,addr=127.0.0.1,host=localhost | grep -i -E '^(allowusers|denyusers)'",
                "sudo factoryctl doctor m39",
            ];
            assert!(c.len() >= tail.len(), "{head}: {c:?}");
            assert_eq!(&c[c.len() - tail.len()..], tail, "{head}");
            assert!(
                !c.contains(&"sudo sshd -t"),
                "{head}: a check without the reload"
            );
            assert!(
                !c.contains(&"sudo systemctl reload ssh"),
                "{head}: a reload alone"
            );
            let last = match lines.last() {
                Some(Line::Text(t)) => t.as_str(),
                other => panic!("{head}: ends with {other:?}"),
            };
            assert!(
                last.contains(
                    "Test a new login as the admin and as driver before closing this one"
                ),
                "{head}: {last}"
            );
        }
    }

    /// The new-server branch's sshd files are the lines of docs/07's block (the design this
    /// step prints), as the `printf | sudo tee` form that writes each file from the admin's shell.
    #[test]
    fn ssh_files_are_docs_lines_in_the_printf_tee_form() {
        let doc = include_str!("../../docs/07-build-server.md");
        let start = doc.find("# 04-<driver>-local.conf").unwrap();
        let block = &doc[start..start + doc[start..].find("```").unwrap()];
        let s = ssh_step(&fixture_values());
        let c = branch_commands(branch(&s, NEW));
        let mut seen = 0;
        for line in block
            .lines()
            .filter(|l| !l.starts_with('#') && !l.is_empty())
        {
            let line = line.replace("<driver>", "driver");
            let quoted = shell_quote(&line);
            assert!(
                c.iter().any(|x| x.contains(&format!(" {quoted} "))),
                "docs line {line:?} is not in step SSH"
            );
            seen += 1;
        }
        assert_eq!(seen, 7 + 3 + 1, "the block has changed shape");
        for (file, first) in [
            ("04-driver-local.conf", "Match User driver Address"),
            ("05-mfa.conf", "UsePAM yes"),
            ("10-allow-users.conf", "AllowUsers <admin>"),
        ] {
            let line = c
                .iter()
                .find(|x| {
                    x.ends_with(&format!(
                        "| sudo tee /etc/ssh/sshd_config.d/{file} >/dev/null"
                    ))
                })
                .unwrap_or_else(|| panic!("no command writes {file}"));
            assert!(
                line.starts_with(&format!("printf '%s\\n' '{first}")),
                "{line}"
            );
        }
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

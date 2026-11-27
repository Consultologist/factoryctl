//! Steps 14 to 17: GitHub per repository, notifications, the runbook's names, the full check.

use super::{Check, Line, Notice, Step, Values};

fn text(t: &str) -> Line {
    Line::Text(t.to_string())
}

fn cmd(c: String) -> Line {
    Line::Command(c)
}

/// Step 13 for repository number `i` of `n`.
fn repository_step(v: &Values, repo: &str, i: usize, n: usize) -> Step {
    let limits = v.q(&format!("repos/{repo}/interaction-limits"));
    let perms = v.q(&format!("repos/{repo}/actions/permissions/workflow"));
    let mut lines = Vec::new();
    if i == 0 {
        lines.push(text(
            "As the admin, back in your own shell (exit the driver's shell first):",
        ));
    }
    lines.push(text(&format!(
        "As the owner, with gh logged in as {}:",
        v.owner
    )));
    lines.extend([
        cmd(format!(
            "gh api -X PUT {limits} -f limit=collaborators_only -f expiry=six_months"
        )),
        cmd(format!(
            "gh api -X PUT {perms} -f default_workflow_permissions=read"
        )),
        text(
            "Interaction limits expire, so renew them before they end; a private repository refuses them, which is fine.",
        ),
        text(&format!(
            "In the settings at https://github.com/{repo}/settings/rules, which no command here can set, so a session cannot write to the base or integration branch or to a tag:"
        )),
        text(&format!(
            "- rulesets on {} and {}: a pull request, the required checks {}, force pushes and deletion blocked, no required approving reviews;",
            v.base,
            v.integration,
            v.required_checks.join(", ")
        )),
        text("- a tag ruleset blocking creation, update and deletion for all but the owner;"),
        text(&format!(
            "- secrets only in environments whose deployment branches are {};",
            v.base
        )),
        text(&format!(
            "- no workflow on {} granting checks: write or write-all.",
            v.base
        )),
    ]);
    if i == 0 {
        lines.push(text(
            "factoryctl run creates the integration branch and the labels when they are missing.",
        ));
    }
    if i + 1 == n {
        lines.push(text(
            "This ends the owner's gh login that step 7 began, so no session or later step can use it:",
        ));
        lines.push(cmd(format!(
            "gh auth logout --hostname github.com --user {}",
            v.q(&v.owner)
        )));
    }
    Step {
        title: format!("GitHub: {repo}"),
        lines,
        check: Check::Rows(vec![
            "rulesets",
            "tag ruleset",
            "approving reviews",
            "secrets",
            "environments",
            "interaction limits",
            "workflow permissions",
            "checks: write",
            "integration branch",
            "labels",
        ]),
    }
}

fn notifications(v: &Values) -> Step {
    let ntfy = |server: &str, topic: &str| {
        format!(
            "Subscribe to the topic {topic} on {server} in the ntfy app on your phone, so the driver's notices reach you."
        )
    };
    let none_body = "no notifications are sent, by choice.";
    let none = format!("[notify] method is \"none\": {none_body}");
    let lines = match &v.notify {
        Notice::Ntfy { server, topic } => vec![text(&ntfy(server, topic))],
        Notice::None => vec![text(&none)],
        Notice::Placeholder => vec![
            text(&format!(
                "If [notify] method is \"ntfy\": {}",
                ntfy("<server>", "<topic>")
            )),
            text(&format!("If [notify] method is \"none\": {none_body}")),
        ],
    };
    Step {
        title: "Notifications".to_string(),
        lines,
        check: Check::Not("doctor cannot see a phone".to_string()),
    }
}

fn runbook(v: &Values) -> Step {
    Step {
        title: "The runbook's names".to_string(),
        lines: vec![
            text(&format!(
                "The runbook ([build] runbook, in the checkout) must use these names exactly: base {}, integration {}, area branches {}, issue titles starting {}, labels {}.",
                v.base,
                v.integration,
                v.area_branch,
                v.issue_title_prefix,
                v.labels.join(", ")
            )),
            text(&format!(
                "It follows only {}'s comments (docs/06, section 9). A skeleton is a later plan (docs/10, question 4).",
                v.owner
            )),
        ],
        check: Check::Not("the gate checks the names on every merge, not doctor".to_string()),
    }
}

fn full_check(v: &Values) -> Step {
    let n = v.q(&v.build);
    Step {
        title: "The full check, then the first run".to_string(),
        lines: vec![
            cmd(format!("sudo factoryctl doctor {n}")),
            text(&format!(
                "As {} (machinectl shell {}):",
                v.q(&v.driver),
                v.q(&format!("{}@", v.driver))
            )),
            cmd(format!("factoryctl run background {n}")),
            text(
                "Every row passes but session service, which waits for the first session to apply step 12's accept; run doctor again after the first session.",
            ),
        ],
        check: Check::Not("this is the check".to_string()),
    }
}

pub fn steps(v: &Values) -> Vec<Step> {
    let n = v.repositories.len();
    let mut all: Vec<Step> = v
        .repositories
        .iter()
        .enumerate()
        .map(|(i, r)| repository_step(v, r, i, n))
        .collect();
    all.push(notifications(v));
    all.push(runbook(v));
    all.push(full_check(v));
    all
}

#[cfg(test)]
mod tests {
    use super::super::test_support::fixture_values;
    use super::*;

    fn has(s: &Step, needle: &str) -> bool {
        s.lines.iter().any(|l| match l {
            Line::Text(t) | Line::Command(t) => t.contains(needle),
        })
    }

    #[test]
    fn github_step_per_repository() {
        let v = fixture_values();
        let all = steps(&v);
        let titles: Vec<&str> = all.iter().take(4).map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "GitHub: Consultologist/Consultologist-Blazor",
                "GitHub: Consultologist/consultologist-agents",
                "GitHub: Consultologist/consultologist-package-format",
                "GitHub: Consultologist/consultologist-provenance",
            ]
        );
        assert!(has(
            &all[0],
            "creates the integration branch and the labels"
        ));
        for s in &all[1..4] {
            assert!(!has(s, "creates the integration branch"));
        }
        assert!(has(
            &all[0],
            "gh api -X PUT repos/Consultologist/Consultologist-Blazor/interaction-limits -f limit=collaborators_only -f expiry=six_months"
        ));
        assert!(has(
            &all[0],
            "https://github.com/Consultologist/Consultologist-Blazor/settings/rules"
        ));
    }

    #[test]
    fn github_without_content_repositories() {
        let mut v = fixture_values();
        v.repositories.truncate(1);
        let all = steps(&v);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].title, "GitHub: Consultologist/Consultologist-Blazor");
        assert!(has(&all[0], "gh auth logout"));
    }

    #[test]
    fn gh_auth_logout_once_in_the_last_github_step() {
        let all = steps(&fixture_values());
        let n = all
            .iter()
            .flat_map(|s| &s.lines)
            .filter(|l| {
                **l == Line::Command(
                    "gh auth logout --hostname github.com --user owner".to_string(),
                )
            })
            .count();
        assert_eq!(n, 1);
        assert!(has(&all[3], "gh auth logout"));
        assert!(has(&all[3], "that step 7 began"));
    }

    #[test]
    fn first_github_step_opens_with_the_admin() {
        for v in [fixture_values(), Values::placeholders()] {
            let all = steps(&v);
            assert_eq!(
                all[0].lines[0],
                Line::Text(
                    "As the admin, back in your own shell (exit the driver's shell first):"
                        .to_string()
                )
            );
        }
        let all = steps(&fixture_values());
        assert!(!has(&all[1], "As the admin"));
    }

    #[test]
    fn placeholder_notify_says_none_once() {
        let p = notifications(&Values::placeholders());
        for l in &p.lines {
            if let Line::Text(t) = l {
                assert!(t.matches("[notify] method is").count() == 1, "{t}");
            }
        }
    }

    #[test]
    fn notify_none_and_ntfy() {
        let mut v = fixture_values();
        let s = notifications(&v);
        assert!(has(&s, "test-topic"));
        assert!(has(&s, "https://ntfy.sh"));
        v.notify = Notice::None;
        let s = notifications(&v);
        assert!(!has(&s, "ntfy"));
        assert!(has(
            &s,
            "[notify] method is \"none\": no notifications are sent, by choice"
        ));
        let p = notifications(&Values::placeholders());
        assert!(has(&p, "ntfy"));
        assert!(has(&p, "\"none\""));
    }

    #[test]
    fn runbook_names() {
        let v = fixture_values();
        let s = runbook(&v);
        assert!(has(&s, &v.issue_title_prefix));
        for l in &v.labels {
            assert!(has(&s, l), "{l}");
        }
    }

    #[test]
    fn full_check_lines() {
        let s = full_check(&fixture_values());
        let cmds: Vec<&str> = s
            .lines
            .iter()
            .filter_map(|l| match l {
                Line::Command(c) => Some(c.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            cmds,
            [
                "sudo factoryctl doctor m39",
                "factoryctl run background m39"
            ]
        );
        assert!(s.lines.contains(&Line::Text(
            "As driver (machinectl shell driver@):".to_string()
        )));
    }
}

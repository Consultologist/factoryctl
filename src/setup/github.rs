//! Steps 15 to 18: GitHub per repository, notifications, the runbook, the full check.

use serde_json::{Value, json};

use super::{Check, Line, Notice, Step, Values};

fn text(t: &str) -> Line {
    Line::Text(t.to_string())
}

fn cmd(c: String) -> Line {
    Line::Command(c)
}

/// Step 15 (14 without the caches step) for repository number `i` of `n`.
fn repository_step(v: &Values, repo: &str, i: usize, n: usize) -> Step {
    let limits = v.q(&format!("repos/{repo}/interaction-limits"));
    let perms = v.q(&format!("repos/{repo}/actions/permissions/workflow"));
    let mut lines = vec![text(&format!(
        "As the owner, in the admin's shell with gh logged in as {}:",
        v.owner
    ))];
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
    ]);
    lines.extend(ruleset_step_lines(v, repo, i == 0));
    lines.extend([
        text(&format!(
            "Set these in the settings at https://github.com/{repo}/settings, which no command here does:"
        )),
        text(&format!(
            "- secrets only in environments whose deployment rules are each {}, a tag pattern (the tag ruleset above keeps sessions from making tags), or {} with {} as the environment's only required reviewer;",
            v.base, v.integration, v.owner
        )),
        text(&format!(
            "- no workflow on {} granting checks: write or write-all.",
            v.base
        )),
    ]);
    if i == 0 {
        lines.push(text(&format!(
            "\"Automatically delete head branches\" may be on: GitHub deletes each area branch after the gate merges it, and nothing needs it afterwards; the deletion rule of the ruleset on {i} keeps {i} when it is merged into {}.",
            v.base,
            i = v.integration
        )));
        lines.push(text(&format!(
            "No workflow on {}, {} or the default branch that runs on any event but release, workflow_dispatch, schedule or workflow_call may grant pull-requests: write, contents: write, actions: write or write-all, nor run on pull_request_target: such a workflow could retarget or merge an area's pull request behind the gate (doctor's workflow writes row).",
            v.base, v.integration
        )));
        lines.push(text(&format!(
            "The gate merges with a squash a pull request whose own commits change and put back a protected path or a link that leads outside the project, whatever merge_method says, and stops the run when GitHub refuses. So allow squash merging, and keep squash among the allowed merge methods of any ruleset on {}:",
            v.integration
        )));
        lines.push(cmd(format!(
            "gh api -X PATCH {} -F allow_squash_merge=true",
            v.q(&format!("repos/{repo}"))
        )));
        lines.push(text(
            "factoryctl run creates the integration branch and the labels when they are missing.",
        ));
    }
    if i + 1 == n {
        lines.push(text(
            "This ends the owner's gh login that step 8 began, so no session or later step can use it:",
        ));
        lines.push(cmd(format!(
            "gh auth logout --hostname github.com --user {}",
            v.q(&v.owner)
        )));
    }
    let mut rows = vec![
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
    ];
    if i == 0 {
        // The build's repository alone (0.4.0, #131), after `checks: write` as doctor prints it.
        // Placed by name, not by a counted index; were `checks: write` ever gone, the row is
        // still printed, last.
        let at = rows
            .iter()
            .position(|r| *r == "checks: write")
            .map_or(rows.len(), |p| p + 1);
        rows.insert(at, "workflow writes");
        rows.push("squash merges");
        rows.push("area branches");
    }
    Step {
        title: format!("GitHub: {repo}"),
        lines,
        check: Check::Rows(rows),
    }
}

/// The rulesets of `repo` (#146), each as its name and the body `POST repos/<repo>/rulesets`
/// takes: the base and integration branches, then all tags, then, for the build's own repository
/// (`first`), the area branches (#96). No one is in a bypass list (#117). The `pull_request` rule
/// sets only what factoryctl chooses; GitHub fills in its other settings.
pub fn rulesets(v: &Values, _repo: &str, first: bool) -> Vec<(String, Value)> {
    let branch = |name: &str| format!("refs/heads/{name}");
    let ruleset = |what: &str, target: &str, include: Vec<String>, rules: Value| {
        let name = format!("{}: {what}", v.build);
        let body = json!({
            "name": name,
            "target": target,
            "enforcement": "active",
            "bypass_actors": [],
            "conditions": {"ref_name": {"exclude": [], "include": include}},
            "rules": rules,
        });
        (name, body)
    };
    // 15368 is GitHub Actions' app, so no one else's status passes a required check.
    let checks: Vec<Value> = v
        .required_checks
        .iter()
        .map(|c| json!({"context": c, "integration_id": 15368}))
        .collect();
    let mut all = vec![
        ruleset(
            "main and integration branch",
            "branch",
            vec![branch(&v.base), branch(&v.integration)],
            json!([
                {"type": "pull_request", "parameters": {
                    "allowed_merge_methods": ["merge", "squash", "rebase"],
                    "dismiss_stale_reviews_on_push": false,
                    "require_code_owner_review": false,
                    "require_last_push_approval": false,
                    "required_approving_review_count": 0,
                    "required_review_thread_resolution": false,
                }},
                {"type": "required_status_checks", "parameters": {
                    "do_not_enforce_on_create": false,
                    "required_status_checks": checks,
                    "strict_required_status_checks_policy": false,
                }},
                {"type": "non_fast_forward"},
                {"type": "deletion"},
            ]),
        ),
        ruleset(
            "tags, no bypass",
            "tag",
            vec!["~ALL".to_string()],
            json!([{"type": "creation"}, {"type": "update"}, {"type": "deletion"}]),
        ),
    ];
    if first {
        all.push(ruleset(
            "area branches, no force push",
            "branch",
            vec![area_branches_pattern(&v.area_branch)],
            json!([{"type": "non_fast_forward"}]),
        ));
    }
    all
}

/// The command that creates one ruleset, the body on one line in a here-document whose quoted
/// word keeps every character of it as it is. `render` prints the `EOF` at the first column.
fn ruleset_lines(repo: &str, name: &str, body: &Value) -> Vec<Line> {
    vec![
        text(&format!("The ruleset \"{name}\":")),
        cmd(format!(
            "gh api -X POST repos/{repo}/rulesets --input - <<'EOF'"
        )),
        // A `Value` prints as compact JSON, on one line, and cannot fail.
        cmd(body.to_string()),
        cmd("EOF".to_string()),
    ]
}

/// What a step says of `repo`'s rulesets, and the commands that create them.
fn ruleset_step_lines(v: &Values, repo: &str, first: bool) -> Vec<Line> {
    let settings = format!("https://github.com/{repo}/settings/rules");
    let mut lines = vec![
        text(
            "So that no session can write to the base or integration branch or to a tag, create these rulesets:",
        ),
        text(&format!(
            "- each command fails if a ruleset of that name exists, so look at {settings} first;"
        )),
        text("- a private repository on GitHub's Free plan refuses rulesets;"),
        text(
            "- integration_id 15368 is GitHub Actions; change it if a required check comes from another app;",
        ),
        text(
            "- each has an empty bypass list, and no one belongs in it, not the repository admin role or the owner either, since a write deploy key counts as the admin role (doctor sees the bypass list only with an admin's token, so check it there);",
        ),
    ];
    if first {
        lines.push(text(
            "- the ruleset on the area branches ([areas] branch with {area} as *) blocks force pushes and nothing else: no deletion rule, so GitHub can delete a merged area's branch, and no required pull request or checks, so sessions can push;",
        ));
        lines.push(text(
            "- doctor's rulesets, tag ruleset, area branches and approving reviews rows check them.",
        ));
    } else {
        lines.push(text(&format!(
            "- doctor's rulesets, tag ruleset and approving reviews rows read the build's repository only, so check these at {settings}."
        )));
    }
    if !v.filled {
        lines.push(text(
            "Fill in the <...> values in these commands before you run them.",
        ));
    }
    for (name, body) in rulesets(v, repo, first) {
        lines.extend(ruleset_lines(&v.q(repo), &name, &body));
    }
    lines
}

/// The ruleset pattern of the area branches (#96): `refs/heads/` and `[areas] branch` with each
/// `{area}` as `*`.
pub fn area_branches_pattern(branch: &str) -> String {
    format!("refs/heads/{}", branch.replace("{area}", "*"))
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
        title: "The runbook".to_string(),
        lines: vec![
            text("Print the skeleton into a file in the current folder:"),
            cmd(format!("factoryctl runbook {} > runbook.md", v.build)),
            text(&format!(
                "Complete runbook.md, then commit it at [build] runbook ({}) on {}.",
                v.runbook, v.base
            )),
        ],
        check: Check::Not("the runbook is the owner's text".to_string()),
    }
}

fn full_check(v: &Values) -> Step {
    let n = v.q(&v.build);
    Step {
        title: "The full check, then the first run".to_string(),
        lines: vec![
            cmd(format!("sudo factoryctl doctor {n}")),
            text(&format!("As {d} (machinectl shell {d}@):", d = v.driver)),
            cmd(format!("factoryctl run background {n}")),
            text(
                "Every row passes but session service, which waits for the first session to apply the accept of the step \"The template, and its first baseline\"; run doctor again after the first session.",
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

    /// The build's repository's rows name `workflow writes` right after `checks: write`, as
    /// doctor prints them (0.4.0, #131); the other repositories' rows do not name it.
    #[test]
    fn workflow_writes_follows_checks_write() {
        let all = steps(&fixture_values());
        let rows = |i: usize| match &all[i].check {
            Check::Rows(r) => r.clone(),
            other => panic!("{other:?}"),
        };
        let first = rows(0);
        let at = first.iter().position(|r| *r == "checks: write");
        assert_eq!(
            at.map(|i| first.get(i + 1)),
            Some(Some(&"workflow writes")),
            "{first:?}"
        );
        assert!(!rows(1).contains(&"workflow writes"));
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

    /// #73: the setting may be on, verified; the integration branch is kept by its ruleset's
    /// deletion rule. Said for the build's own repository only: content repositories have no area
    /// pull requests.
    #[test]
    fn github_step_names_automatic_branch_deletion() {
        for v in [fixture_values(), Values::placeholders()] {
            let all = steps(&v);
            let s = &all[0];
            assert!(has(s, "\"Automatically delete head branches\" may be on"));
            assert!(has(
                s,
                &format!(
                    "the deletion rule of the ruleset on {i} keeps {i} when it is merged into {}",
                    v.base,
                    i = v.integration
                )
            ));
            for s in &all {
                assert!(!has(s, "is to verify"), "{}", s.title);
                assert!(!has(s, "don't merge"), "{}", s.title);
            }
        }
        let v = fixture_values();
        for s in &steps(&v)[1..4] {
            assert!(!has(s, "Automatically delete head branches"), "{}", s.title);
        }
    }

    /// #96: the build's own repository gets the area branches' ruleset, its pattern `[areas]
    /// branch` with `{area}` as `*`, wherever the id is; the content repositories do not.
    #[test]
    fn github_step_names_the_area_branches_ruleset() {
        for (branch, pattern) in [
            ("{area}-work", "refs/heads/*-work"),
            ("m39-area-{area}", "refs/heads/m39-area-*"),
            ("a-{area}-b", "refs/heads/a-*-b"),
        ] {
            let mut v = fixture_values();
            v.area_branch = branch.to_string();
            let all = steps(&v);
            assert!(
                has(&all[0], &format!("\"include\":[\"{pattern}\"]")),
                "{branch}"
            );
            assert!(has(&all[0], "blocks force pushes and nothing else"));
            assert!(matches!(&all[0].check, Check::Rows(r) if r.contains(&"area branches")));
            for s in &all[1..4] {
                assert!(!has(s, pattern), "{}", s.title);
                assert!(!has(s, "area branches, no force push"), "{}", s.title);
                assert!(!matches!(&s.check, Check::Rows(r) if r.contains(&"area branches")));
            }
        }
        assert_eq!(area_branches_pattern("x-{area}-{area}"), "refs/heads/x-*-*");
        let p = steps(&Values::placeholders());
        assert!(has(&p[0], "refs/heads/<area-branch>"), "{:?}", p[0].lines);
    }

    /// #117: no one may bypass a ruleset; the owner checks it, since doctor may not see it.
    #[test]
    fn github_step_says_who_may_bypass_the_tag_ruleset() {
        for s in steps(&fixture_values()).iter().take(4) {
            assert!(has(
                s,
                "not the repository admin role or the owner either, since a write deploy key \
                 counts as the admin role (doctor sees the bypass list only with an admin's \
                 token, so check it there)"
            ));
        }
    }

    /// #68: an environment's secrets may be deployed from the base branch, a tag pattern under the
    /// tag ruleset, or the integration branch with the owner as its only required reviewer.
    #[test]
    fn github_step_names_the_deployments_allowed() {
        let v = fixture_values();
        for s in steps(&v).iter().take(4) {
            assert!(has(
                s,
                "- secrets only in environments whose deployment rules are each main, a tag pattern \
                 (the tag ruleset above keeps sessions from making tags), or m39-build with owner \
                 as the environment's only required reviewer;"
            ));
        }
    }

    #[test]
    fn the_build_repository_allows_squash_merges() {
        let v = fixture_values();
        let all = steps(&v);
        assert!(has(
            &all[0],
            "gh api -X PATCH repos/Consultologist/Consultologist-Blazor -F allow_squash_merge=true"
        ));
        assert!(has(&all[0], "allowed merge methods"));
        assert!(matches!(&all[0].check, Check::Rows(r) if r.contains(&"squash merges")));
        for s in &all[1..4] {
            assert!(!has(s, "allow_squash_merge"));
            assert!(!matches!(&s.check, Check::Rows(r) if r.contains(&"squash merges")));
        }
    }

    /// #131: the build's repository's step names doctor's `workflow writes` row, after `checks:
    /// write` as doctor prints it, and says what it checks; the content repositories' do not.
    #[test]
    fn the_build_repository_names_workflow_writes() {
        let v = fixture_values();
        let all = steps(&v);
        let Check::Rows(rows) = &all[0].check else {
            panic!("the build repository's step checks rows");
        };
        let at = |name: &str| rows.iter().position(|r| *r == name);
        assert_eq!(at("workflow writes"), at("checks: write").map(|i| i + 1));
        assert!(has(
            &all[0],
            "runs on any event but release, workflow_dispatch, schedule or workflow_call"
        ));
        for s in &all[1..4] {
            assert!(!has(s, "workflow_dispatch"));
            assert!(!matches!(&s.check, Check::Rows(r) if r.contains(&"workflow writes")));
        }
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
        assert!(has(&all[3], "that step 8 began"));
    }

    #[test]
    fn each_github_step_opens_with_one_owner_line_in_the_admins_shell() {
        let all = steps(&fixture_values());
        for step in &all[..2] {
            assert_eq!(
                step.lines[0],
                Line::Text(
                    "As the owner, in the admin's shell with gh logged in as owner:".to_string()
                )
            );
            let as_lines = step
                .lines
                .iter()
                .filter(|l| matches!(l, Line::Text(t) if t.starts_with("As ")))
                .count();
            assert_eq!(as_lines, 1);
        }
        let p = steps(&Values::placeholders());
        assert!(has(
            &p[0],
            "As the owner, in the admin's shell with gh logged in as <owner-login>:"
        ));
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
    fn runbook_step() {
        let v = fixture_values();
        let s = runbook(&v);
        assert_eq!(s.title, "The runbook");
        assert!(s.lines.contains(&Line::Command(
            "factoryctl runbook m39 > runbook.md".to_string()
        )));
        assert!(has(&s, &v.runbook));
        assert!(has(&s, &v.base));
        assert!(has(&s, "factoryctl runbook"));
        let p = runbook(&Values::placeholders());
        assert!(has(&p, "factoryctl runbook <build> > runbook.md"));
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

    /// The template step's number depends on whether the caches step is printed, so the full
    /// check names it by its title, never by a number.
    #[test]
    fn full_check_names_the_template_step_by_title() {
        let s = full_check(&fixture_values());
        let texts: Vec<&str> = s
            .lines
            .iter()
            .filter_map(|l| match l {
                Line::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let all = texts.join("\n");
        assert!(
            all.contains("\"The template, and its first baseline\""),
            "{all}"
        );
        assert!(
            !regex::Regex::new(r"step \d").unwrap().is_match(&all),
            "{all}"
        );
    }

    fn fctest2_values() -> Values {
        let mut v = fixture_values();
        v.build = "fctest2".to_string();
        v.base = "main".to_string();
        v.integration = "fctest2-build".to_string();
        v.area_branch = "fctest2-area-{area}".to_string();
        v.required_checks = vec!["test".to_string()];
        v
    }

    /// Every key and value of `body` is in `fixture`, arrays element for element. The path of
    /// each key only the fixture has is put in `extra`.
    fn contained(body: &Value, fixture: &Value, path: &str, extra: &mut Vec<String>) -> bool {
        match (body, fixture) {
            (Value::Object(b), Value::Object(f)) => {
                extra.extend(
                    f.keys()
                        .filter(|k| !b.contains_key(*k))
                        .map(|k| format!("{path}.{k}")),
                );
                b.iter().all(|(k, x)| {
                    f.get(k)
                        .is_some_and(|y| contained(x, y, &format!("{path}.{k}"), extra))
                })
            }
            (Value::Array(b), Value::Array(f)) => {
                b.len() == f.len()
                    && b.iter()
                        .zip(f)
                        .enumerate()
                        .all(|(i, (x, y))| contained(x, y, &format!("{path}[{i}]"), extra))
            }
            _ => body == fixture,
        }
    }

    /// The bodies are the rulesets of `Consultologist/fctest2-sandbox` as GitHub answered them
    /// (read 2026-12-29), less the settings factoryctl never chose: a new one in an answer
    /// fails here.
    #[test]
    fn rulesets_match_fctest2() {
        let fixtures = [
            include_str!("../../tests/fixtures/rulesets/fctest2-main-and-integration.json"),
            include_str!("../../tests/fixtures/rulesets/fctest2-tags.json"),
            include_str!("../../tests/fixtures/rulesets/fctest2-area-branches.json"),
        ];
        let made = rulesets(&fctest2_values(), "Consultologist/fctest2-sandbox", true);
        assert_eq!(made.len(), fixtures.len());
        let mut extra = Vec::new();
        for ((name, body), fixture) in made.iter().zip(fixtures) {
            let fixture: Value = serde_json::from_str(fixture).unwrap();
            assert_eq!(body["name"], Value::from(name.as_str()));
            let found = extra.len();
            assert!(
                contained(body, &fixture, name, &mut extra),
                "{name}: {body} is not in {fixture}"
            );
            if !name.ends_with("integration branch") {
                assert_eq!(extra.len(), found, "{extra:?}");
            }
        }
        let p = "fctest2: main and integration branch.rules[0].parameters";
        assert_eq!(
            extra,
            [
                format!("{p}.dismissal_restriction"),
                format!("{p}.require_extra_approval_for_unattributed_changes"),
                format!("{p}.required_reviewers"),
            ]
        );
    }

    #[test]
    fn content_repository_gets_two() {
        let v = fixture_values();
        let names: Vec<String> = rulesets(&v, "o/r", false)
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(
            names,
            ["m39: main and integration branch", "m39: tags, no bypass"]
        );
        let all = steps(&v);
        let posts = |s: &Step| {
            s.lines
                .iter()
                .filter(|l| matches!(l, Line::Command(c) if c.starts_with("gh api -X POST ")))
                .count()
        };
        assert_eq!(posts(&all[0]), 3);
        for s in &all[1..4] {
            assert_eq!(posts(s), 2, "{}", s.title);
        }
    }

    /// The body lines of a step: what follows each `<<'EOF'` command.
    fn bodies(s: &Step) -> Vec<&str> {
        s.lines
            .windows(2)
            .filter_map(|w| match w {
                [Line::Command(c), Line::Command(body)] if c.ends_with("<<'EOF'") => {
                    Some(body.as_str())
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn each_body_one_line() {
        let all = steps(&fixture_values());
        let found = bodies(&all[0]);
        assert_eq!(found.len(), 3);
        for body in found {
            assert!(!body.contains('\n'), "{body}");
            assert!(serde_json::from_str::<Value>(body).is_ok(), "{body}");
        }
    }

    #[test]
    fn no_line_is_eof() {
        let mut v = fixture_values();
        v.required_checks = vec!["EOF".to_string(), "a\nEOF\nb".to_string()];
        for body in bodies(&steps(&v)[0]) {
            assert!(body.lines().all(|l| l.trim() != "EOF"), "{body}");
        }
    }

    /// Runs the ruleset commands of the step as `render` prints them, indentation and all,
    /// through `/bin/sh` with a stub `gh` first on `PATH`, and checks what the stub was given.
    fn round_trip(v: &Values) {
        let step = repository_step(v, &v.repositories[0], 0, v.repositories.len());
        let mut out = Vec::new();
        super::super::render(v, std::slice::from_ref(&step), &mut out).unwrap();
        let printed = String::from_utf8(out).unwrap();
        let mut script = String::new();
        let mut inside = false;
        for line in printed.lines() {
            inside |= line.trim_start().starts_with("gh api -X POST ");
            if inside {
                script.push_str(line);
                script.push('\n');
                inside = line != "EOF";
            }
        }
        assert!(!inside, "a here-document with no end: {script}");
        let dir = tempfile::tempdir().unwrap();
        // The shell writes the stub itself: a file this process wrote could still be open in
        // another test's fork when it is run (ETXTBSY).
        let setup = "set -e\nmkdir bin\ncat > bin/gh <<'STUB'\n#!/bin/sh\n\
                     n=1\nwhile [ -e args$n ]; do n=$((n+1)); done\n\
                     printf '%s\\n' \"$@\" > args$n\ncat > stdin$n\nSTUB\n\
                     chmod 755 bin/gh\nPATH=\"$PWD/bin:$PATH\"\n";
        let run = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("{setup}{script}"))
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        assert!(run.stderr.is_empty(), "{run:?}");
        let repo = &v.repositories[0];
        let made = rulesets(v, repo, true);
        for (i, (_, body)) in made.iter().enumerate() {
            let read = |f: &str| {
                std::fs::read_to_string(dir.path().join(format!("{f}{}", i + 1))).unwrap()
            };
            assert_eq!(
                read("args"),
                format!("api\n-X\nPOST\nrepos/{repo}/rulesets\n--input\n-\n")
            );
            assert_eq!(
                &serde_json::from_str::<Value>(&read("stdin")).unwrap(),
                body
            );
        }
        assert!(!dir.path().join(format!("args{}", made.len() + 1)).exists());
    }

    #[test]
    fn printed_block_round_trips() {
        round_trip(&fixture_values());
    }

    #[test]
    fn quote_in_check_name_round_trips() {
        let mut v = fixture_values();
        v.required_checks = vec!["it's".to_string(), "$(x) `y` \\ \"z\"".to_string()];
        assert!(has(&steps(&v)[0], "\"context\":\"it's\""));
        round_trip(&v);
    }

    #[test]
    fn notes_present() {
        let v = fixture_values();
        let all = steps(&v);
        for note in [
            "fails if a ruleset of that name exists, so look at \
             https://github.com/Consultologist/Consultologist-Blazor/settings/rules first",
            "a private repository on GitHub's Free plan refuses rulesets",
            "integration_id 15368 is GitHub Actions; change it if a required check comes from \
             another app",
            "doctor's rulesets, tag ruleset, area branches and approving reviews rows check them",
        ] {
            assert!(has(&all[0], note), "{note}: {:?}", all[0].lines);
        }
        for s in &all[1..4] {
            assert!(
                has(s, "rows read the build's repository only"),
                "{}",
                s.title
            );
        }
    }

    #[test]
    fn environments_and_workflow_rules_stay_prose() {
        let all = steps(&fixture_values());
        for needle in [
            "- secrets only in environments",
            "- no workflow on main granting checks: write or write-all.",
        ] {
            assert!(
                all[0]
                    .lines
                    .iter()
                    .any(|l| matches!(l, Line::Text(t) if t.starts_with(needle))),
                "{needle}"
            );
        }
        for l in &all[0].lines {
            if let Line::Command(c) = l {
                assert!(!c.contains("/environments"), "{c}");
            }
        }
    }

    #[test]
    fn placeholders_print_placeholders() {
        let all = steps(&Values::placeholders());
        for needle in [
            "gh api -X POST repos/<owner>/<repo>/rulesets --input - <<'EOF'",
            "\"name\":\"<build>: main and integration branch\"",
            "\"refs/heads/<base>\",\"refs/heads/<integration>\"",
            "\"context\":\"<check>\"",
            "refs/heads/<area-branch>",
            "Fill in the <...> values in these commands before you run them.",
        ] {
            assert!(has(&all[0], needle), "{needle}: {:?}", all[0].lines);
        }
        for s in steps(&fixture_values()) {
            assert!(!has(&s, "Fill in the <...>"), "{}", s.title);
        }
    }
}

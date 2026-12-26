mod common;

use common::FIXTURE;
use factoryctl::config::{Author, Plans, parse_build};
use factoryctl::init::ask::{Default, Kind, ask, questions, render};
use factoryctl::init::config_ask;
use factoryctl::init::install::{Installed, Target};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

/// The M39 answers, keyed by question key. A multi-line answer carries its own terminator.
fn m39() -> BTreeMap<String, String> {
    let pairs: &[(&str, &str)] = &[
        ("build.title", "Milestone 39: specVersion 31"),
        ("build.repository", "Consultologist/Consultologist-Blazor"),
        ("build.deploy_key", "blazor"),
        ("accounts.build.user", "builder"),
        ("accounts.build.home", ""),
        ("accounts.driver.user", "driver"),
        ("accounts.driver.home", ""),
        (
            "build.checkout",
            "/home/builder/Projects/Consultologist-Blazor",
        ),
        ("build.worktrees", "/home/builder/Projects/worktrees"),
        ("build.base_branch", "main"),
        ("build.integration_branch", ""),
        ("build.stop_on_base_change", "yes"),
        (
            "build.runbook",
            "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md",
        ),
        ("areas.ids", "00-13"),
        ("areas.branch", "m39-area-{area}"),
        ("areas.issue_title_prefix", "M39 build, area {area}:"),
        ("areas.issues_by", "session"),
        ("areas.plans_by", "session"),
        // Asked only after `owner`.
        ("areas.stop_on_plan_change", "no"),
        ("labels.area", "m39-area"),
        ("labels.parent", "m39-build-parent"),
        ("labels.built", "m39-built"),
        ("labels.needs_decision", "needs-decision"),
        ("gate.owner", "owner"),
        ("gate.session_account", "session-bot"),
        ("gate.required_checks", "test\n\n"),
        ("gate.accepted_conclusions", "success\nskipped\nneutral\n\n"),
        ("gate.merge_method", "merge"),
        ("gate.check_minutes", "120"),
        ("tamper.folder_links", "refuse"),
        ("protected.extra", "\n"),
        ("guard.forbid_commands", "az\n\n"),
        ("guard.plugins", "superpowers@claude-plugins-official\n\n"),
        ("guard.skills_refused", "\n"),
        ("sessions.max_sessions", "8"),
        ("sessions.wait_minutes", "60"),
        ("sessions.limit_wait_hours", "192"),
        ("sessions.claude_args", "\n"),
        ("sessions.stop_on_skill_choice", "no"),
        ("sessions.effort", ""),
        ("sessions.claude_version", "2.1.330"),
        ("home.binds", "/home/builder/Projects\n\n"),
        ("home.read_only_binds", "\n"),
        ("home.uses_playwright", "no"),
        // Asked only after `yes`.
        ("home.playwright_browsers_path", "/opt/ms-playwright"),
        (
            "content_repositories",
            "Consultologist/consultologist-package-format = /home/builder/Projects/consultologist-package-format\n\
             Consultologist/consultologist-agents = /home/builder/Projects/consultologist-agents\n\
             Consultologist/consultologist-provenance = /home/builder/Projects/consultologist-provenance\n\n",
        ),
        // One per content repository, by repository name.
        (
            "content_repositories.deploy_key",
            "agents\npackage-format\nprovenance\n",
        ),
        ("notify.method", "ntfy"),
        ("notify.ntfy_topic", "test-topic"),
        ("notify.ntfy_server", "https://ntfy.sh"),
        ("notify.silent_hours", "6"),
        (
            "doctor.checks",
            "playwright-browser\nls -d ~/.cache/ms-playwright/chromium_headless_shell-*\n\
             copy it from the laptop: scripts/copy-playwright-browsers.sh in vps-setup\n\n",
        ),
        ("paths.state", ""),
    ];
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// The script for `build`: each asked question's answer, in `questions` order. A question the
/// answers lack is a test error. `skip` leaves a key out of the script.
fn script(build: &str, answers: &BTreeMap<String, String>) -> String {
    let mut s = String::new();
    for q in questions(build) {
        if q.fixed {
            continue;
        }
        // Asked only after its answer (the ntfy fields, the Playwright path).
        if let Some((key, want)) = q.only_if
            && answers.get(key).map(String::as_str) != Some(want)
        {
            continue;
        }
        let a = answers
            .get(q.key)
            .unwrap_or_else(|| panic!("no answer for {}", q.key));
        s.push_str(a);
        if !a.ends_with('\n') || a.is_empty() {
            s.push('\n');
        }
    }
    s
}

fn run_ask(build: &str, input: &str) -> (Result<factoryctl::init::ask::Answers, String>, String) {
    let mut cur = Cursor::new(input.as_bytes().to_vec());
    let mut out = Vec::new();
    let r = ask(build, &mut cur, &mut out);
    (r, String::from_utf8_lossy(&out).to_string())
}

fn render_m39() -> String {
    let (a, _) = run_ask("m39", &script("m39", &m39()));
    render("m39", &a.unwrap())
}

#[test]
fn m39_answers_render_the_fixture() {
    let text = render_m39();
    let got = parse_build("m39", &text, Path::new("x")).unwrap();
    let want = parse_build("m39", FIXTURE, Path::new("x")).unwrap();
    assert_eq!(got, want, "text was:\n{text}");
}

/// The keys the fixture must hold for the config to load (those with no default).
fn required_paths() -> Vec<Vec<&'static str>> {
    let optional = [
        "build.title",
        "build.integration_branch",
        "areas.branch",
        "labels.area",
        "labels.parent",
        "labels.built",
    ];
    let mut v: Vec<Vec<&'static str>> = Vec::new();
    for role in ["build", "driver"] {
        for field in ["user", "home"] {
            v.push(vec!["accounts", role, field]);
        }
    }
    for (sec, keys) in [
        (
            "build",
            vec![
                "repository",
                "checkout",
                "deploy_key",
                "worktrees",
                "base_branch",
                "stop_on_base_change",
                "runbook",
            ],
        ),
        (
            "areas",
            vec!["ids", "issue_title_prefix", "issues_by", "plans_by"],
        ),
        ("labels", vec!["needs_decision"]),
        (
            "gate",
            vec![
                "owner",
                "session_account",
                "required_checks",
                "accepted_conclusions",
                "merge_method",
                "check_minutes",
            ],
        ),
        ("tamper", vec!["folder_links", "submodules"]),
        ("protected", vec!["extra"]),
        (
            "guard",
            vec!["forbid_commands", "plugins", "skills_refused"],
        ),
        (
            "sessions",
            vec![
                "max_sessions",
                "wait_minutes",
                "limit_wait_hours",
                "claude_args",
                "stop_on_skill_choice",
            ],
        ),
        ("home", vec!["binds", "read_only_binds"]),
        (
            "notify",
            vec!["method", "ntfy_topic", "ntfy_server", "silent_hours"],
        ),
        ("doctor", vec!["checks"]),
        ("paths", vec!["state"]),
    ] {
        for k in keys {
            if !optional.contains(&format!("{sec}.{k}").as_str()) {
                v.push(vec![sec, k]);
            }
        }
    }
    v.push(vec!["format"]);
    v.push(vec!["content_repositories"]);
    v
}

#[test]
fn every_required_key_is_asked() {
    let text = render_m39();
    let table: toml::Table = text.parse().unwrap();
    let asked: Vec<&str> = questions("m39").iter().map(|q| q.key).collect();
    for path in required_paths() {
        // The question for it exists (format is not asked).
        let key = path.join(".");
        if key != "format" {
            assert!(asked.contains(&key.as_str()), "no question for {key}");
        }
        // Removing it makes the loader refuse the text.
        let mut t = table.clone();
        match path.as_slice() {
            [k] => {
                t.remove(*k);
            }
            [s, k] => {
                t.get_mut(*s)
                    .and_then(|v| v.as_table_mut())
                    .unwrap()
                    .remove(*k);
            }
            [s, r, k] => {
                t.get_mut(*s)
                    .and_then(|v| v.as_table_mut())
                    .and_then(|v| v.get_mut(*r))
                    .and_then(|v| v.as_table_mut())
                    .unwrap()
                    .remove(*k);
            }
            _ => unreachable!(),
        }
        let broken = toml::to_string(&t).unwrap();
        assert!(
            parse_build("m39", &broken, Path::new("x")).is_err(),
            "{key} removed and the config still loads"
        );
    }
}

#[test]
fn derived_defaults_taken_with_enter() {
    let mut a = m39();
    for k in [
        "build.title",
        "build.integration_branch",
        "areas.branch",
        "labels.area",
        "labels.parent",
        "labels.built",
    ] {
        a.insert(k.to_string(), String::new());
    }
    let (r, _) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap();
    let s = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap().to_string();
    assert_eq!(s("build.title"), "m39");
    assert_eq!(s("build.integration_branch"), "m39-build");
    assert_eq!(s("areas.branch"), "m39-area-{area}");
    assert_eq!(s("labels.area"), "m39-area");
    assert_eq!(s("labels.parent"), "m39-build-parent");
    assert_eq!(s("labels.built"), "m39-built");
    // The derived values are not written, so the file keeps docs/05's shape.
    let text = render("m39", &r);
    assert!(!text.contains("integration_branch"), "{text}");
    assert!(parse_build("m39", &text, Path::new("x")).is_ok());
}

// ---- 0.3.0 plan 1 task 4: the format 3 settings ----

/// The new questions, where they stand, and that none has a suggestion: an empty answer is asked
/// again.
#[test]
fn new_questions_asked() {
    let qs = questions("m39");
    let keys: Vec<&str> = qs.iter().map(|q| q.key).collect();
    let at = |k: &str| {
        keys.iter()
            .position(|x| *x == k)
            .unwrap_or_else(|| panic!("no question for {k}"))
    };
    assert_eq!(at("build.deploy_key"), at("build.repository") + 1);
    assert!(at("build.stop_on_base_change") > at("build.base_branch"));
    assert!(at("areas.stop_on_plan_change") > at("areas.plans_by"));
    assert!(at("content_repositories.deploy_key") > at("content_repositories"));
    for key in [
        "build.deploy_key",
        "build.stop_on_base_change",
        "areas.issues_by",
        "areas.plans_by",
        "areas.stop_on_plan_change",
        "guard.skills_refused",
        "content_repositories.deploy_key",
        "sessions.stop_on_skill_choice",
    ] {
        assert!(
            matches!(qs[at(key)].default, Default::None),
            "{key} has a suggestion"
        );
    }
    for (key, good) in [
        ("build.deploy_key", "blazor"),
        ("build.stop_on_base_change", "yes"),
        ("areas.issues_by", "owner"),
        ("areas.plans_by", "session"),
        ("sessions.stop_on_skill_choice", "no"),
    ] {
        let mut a = m39();
        a.insert(key.into(), format!("\n{good}"));
        let (r, out) = run_ask("m39", &script("m39", &a));
        assert!(r.is_ok(), "{key}: {out}");
        assert_eq!(
            out.matches("An answer is needed.").count(),
            1,
            "{key}: {out}"
        );
    }
}

/// A yes/no setting takes only those two words, and is written as a TOML boolean.
#[test]
fn yes_no_written_as_a_boolean() {
    for key in ["build.stop_on_base_change", "sessions.stop_on_skill_choice"] {
        for (word, value) in [("yes", true), ("no", false)] {
            let mut a = m39();
            a.insert(key.into(), format!("true\ny\n{word}"));
            let (r, out) = run_ask("m39", &script("m39", &a));
            assert_eq!(out.matches("Answer yes or no.").count(), 2, "{key}: {out}");
            let table: toml::Table = render("m39", &r.unwrap()).parse().unwrap();
            let (section, name) = key.split_once('.').unwrap();
            assert_eq!(
                table[section][name].as_bool(),
                Some(value),
                "{key} = {word}"
            );
        }
    }
}

#[test]
fn plan_change_asked_only_for_owner_plans() {
    const QUESTION: &str = "replace a plan after its area started";
    let mut a = m39();
    a.insert("areas.plans_by".into(), "owner".into());
    a.insert("areas.stop_on_plan_change".into(), "\nyes".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(out.contains(QUESTION), "{out}");
    let table: toml::Table = render("m39", &r.unwrap()).parse().unwrap();
    assert_eq!(table["areas"]["stop_on_plan_change"].as_bool(), Some(true));
    assert!(table["areas"]["plans"].as_table().unwrap().is_empty());
    let (r, out) = run_ask("m39", &script("m39", &m39()));
    assert!(!out.contains(QUESTION), "{out}");
    let text = render("m39", &r.unwrap());
    assert!(!text.contains("stop_on_plan_change"), "{text}");
    assert!(!text.contains("[areas.plans]"), "{text}");
}

/// The checkouts are asked as pairs, then one alias for each repository by name; the file has one
/// table per repository.
#[test]
fn content_repository_gets_its_key() {
    let mut a = m39();
    // Refused and asked again for the same repository: nothing, a name ssh reads, a hidden
    // name, and the build's own alias; then, for the next one, the alias just given.
    a.insert(
        "content_repositories.deploy_key".into(),
        "\nconfig\n.hidden\nblazor\nagents\nagents\npackage-format\nprovenance\n".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    let text = render("m39", &r.unwrap_or_else(|e| panic!("{e}\n{out}")));
    let agents = "Consultologist/consultologist-agents";
    assert_eq!(out.matches(&format!("key of {agents}: ")).count(), 5);
    for want in [
        "An answer is needed.",
        "deploy_key is not a host alias",
        "is build.deploy_key's alias too",
        "is content_repositories.\"Consultologist/consultologist-agents\".deploy_key's alias too",
    ] {
        assert!(out.contains(want), "no {want:?} in {out}");
    }
    let table: toml::Table = text.parse().unwrap();
    for name in ["agents", "package-format", "provenance"] {
        let entry = table["content_repositories"][&format!("Consultologist/consultologist-{name}")]
            .as_table()
            .unwrap();
        assert_eq!(entry.len(), 2, "{text}");
        assert_eq!(entry["deploy_key"].as_str(), Some(name));
        assert_eq!(
            entry["checkout"].as_str(),
            Some(format!("/home/builder/Projects/consultologist-{name}").as_str())
        );
    }
    // No content repository: no alias is asked, and the config loads.
    a.insert("content_repositories".into(), "\n".into());
    let (r, out) = run_ask(
        "m39",
        &script("m39", &a).replace(&a["content_repositories.deploy_key"], ""),
    );
    let text = render("m39", &r.unwrap_or_else(|e| panic!("{e}\n{out}")));
    assert!(!out.contains("deploy key of"), "{out}");
    let cfg = parse_build("m39", &text, Path::new("x")).unwrap();
    assert!(cfg.content_repositories.is_empty());
}

/// The build's own repository, and one already given in another letter case, are refused as the
/// pair is given; the list goes on.
#[test]
fn content_repository_named_twice_asked_again() {
    let mut a = m39();
    a.insert(
        "content_repositories".into(),
        "consultologist/consultologist-blazor = /home/builder/Projects/b\n\
         o/r = /home/builder/Projects/r\n\
         O/R = /home/builder/Projects/r2\n\
         o/r = /home/builder/Projects/r3\n\n"
            .into(),
    );
    a.insert("content_repositories.deploy_key".into(), "r".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    let text = render("m39", &r.unwrap_or_else(|e| panic!("{e}\n{out}")));
    for want in [
        "content_repositories.\"consultologist/consultologist-blazor\" is build.repository",
        "content_repositories.\"O/R\" and \"o/r\" differ only in letter case",
        "\"o/r\" is already given",
    ] {
        assert!(out.contains(want), "no {want:?} in {out}");
    }
    let cfg = parse_build("m39", &text, Path::new("x")).unwrap();
    assert_eq!(
        cfg.content_repositories,
        [("o/r".to_string(), PathBuf::from("/home/builder/Projects/r"))]
    );
}

/// The build's alias is checked as it is answered, by the loader's rule.
#[test]
fn bad_build_alias_asked_again() {
    let mut a = m39();
    a.insert("build.deploy_key".into(), "config\na b\nblazor".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert_eq!(
        r.unwrap().get("build.deploy_key").and_then(|v| v.as_str()),
        Some("blazor")
    );
    assert_eq!(out.matches("is not a host alias").count(), 2, "{out}");
}

/// Skills are checked as the list is answered; the whole list is asked again.
#[test]
fn skills_refused_asked_again() {
    let mut a = m39();
    a.insert(
        "guard.skills_refused".into(),
        "a b\n\nx:y\nx:y\n\nsuperpowers:brainstorming\nsimplify\n\n".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(
        out.contains("guard.skills_refused entry 1 is not a skill's name"),
        "{out}"
    );
    assert!(
        out.contains("guard.skills_refused entry 2 is guard.skills_refused entry 1 again"),
        "{out}"
    );
    let cfg = parse_build("m39", &render("m39", &r.unwrap()), Path::new("x")).unwrap();
    assert_eq!(
        cfg.skills_refused,
        ["superpowers:brainstorming", "simplify"]
    );
}

/// The credentials a session loads are worked out by the loader: no question, and no key.
#[test]
fn credentials_not_asked() {
    for q in questions("m39") {
        assert!(
            !["home.credentials", "home.deploy_keys"].contains(&q.key),
            "{} is asked",
            q.key
        );
    }
    let table: toml::Table = render_m39().parse().unwrap();
    let home = table["home"].as_table().unwrap();
    assert!(!home.contains_key("credentials") && !home.contains_key("deploy_keys"));
}

/// The text loads whoever writes the plans and files the issues.
#[test]
fn answers_load() {
    for (plans_by, plans) in [
        ("session", Plans::BySession),
        (
            "owner",
            Plans::ByOwner {
                stop_on_change: false,
                approved: BTreeMap::new(),
            },
        ),
    ] {
        for (issues_by, author) in [("owner", Author::Owner), ("session", Author::Session)] {
            let mut a = m39();
            a.insert("areas.plans_by".into(), plans_by.into());
            a.insert("areas.issues_by".into(), issues_by.into());
            let (r, out) = run_ask("m39", &script("m39", &a));
            let text = render("m39", &r.unwrap_or_else(|e| panic!("{e}\n{out}")));
            let cfg = parse_build("m39", &text, Path::new("x"))
                .unwrap_or_else(|e| panic!("{plans_by}, {issues_by}: {e}\n{text}"));
            assert_eq!(cfg.areas.plans, plans);
            assert_eq!(cfg.areas.issues_by, author);
        }
    }
}

#[test]
fn required_key_has_no_default() {
    let mut a = m39();
    a.insert("build.repository".into(), "\nConsultologist/x".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap();
    assert_eq!(
        r.get("build.repository").and_then(|v| v.as_str()),
        Some("Consultologist/x")
    );
    assert!(out.contains("An answer is needed"), "{out}");
}

#[test]
fn bad_answer_asked_again() {
    let mut a = m39();
    a.insert("build.repository".into(), "nope\no/r".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert_eq!(
        r.unwrap().get("build.repository").and_then(|v| v.as_str()),
        Some("o/r")
    );
    assert!(out.contains("owner/name"), "{out}");
}

#[test]
fn range_expands() {
    let mut a = m39();
    a.insert("areas.ids".into(), "00-03".into());
    let (r, _) = run_ask("m39", &script("m39", &a));
    let ids: Vec<String> = r
        .unwrap()
        .get("areas.ids")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["00", "01", "02", "03"]);
    a.insert("areas.ids".into(), "3-1\n1, 2".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    let ids = r.unwrap();
    assert_eq!(ids.get("areas.ids").unwrap().as_array().unwrap().len(), 2);
    assert!(out.contains("3-1"), "{out}");
}

/// An id is judged by the config's own rule, in its words.
#[test]
fn an_area_id_is_checked_by_the_configs_own_rule() {
    for bad in ["-a", "a.lock", "a..b", "HEAD"] {
        let mut a = m39();
        a.insert("areas.ids".into(), format!("{bad}\n1, 2"));
        let (r, out) = run_ask("m39", &script("m39", &a));
        assert_eq!(
            r.unwrap()
                .get("areas.ids")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let rule = factoryctl::config::check_area_id(bad).unwrap_err();
        assert!(out.contains(&rule), "{bad}: {out}");
    }
}

#[test]
fn asks_accounts_with_homes() {
    // The homes are suggested from the users, shown, and taken only with Enter; a typed home
    // is kept as typed.
    let mut a = m39();
    a.insert("accounts.build.home".into(), "/home/builder".into());
    a.insert("accounts.driver.home".into(), "/srv/d".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap();
    let s = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap().to_string();
    assert_eq!(s("accounts.build.user"), "builder");
    assert_eq!(s("accounts.build.home"), "/home/builder");
    assert_eq!(s("accounts.driver.user"), "driver");
    assert_eq!(s("accounts.driver.home"), "/srv/d");
    assert_eq!(s("paths.state"), "/srv/d/.local/state/factoryctl");
    assert!(out.contains("[/home/builder]"), "{out}");
    assert!(out.contains("[/home/driver]"), "{out}");
    let text = render("m39", &r);
    assert!(text.contains("[accounts]\nbuild = {"), "{text}");
    assert!(text.contains("home = \"/srv/d\""), "{text}");
}

#[test]
fn tilde_answer_refused() {
    for (key, bad, good) in [
        ("accounts.build.home", "~builder", "/home/builder"),
        ("build.checkout", "~/Projects/x", "/home/builder/Projects/x"),
        (
            "build.worktrees",
            "~/Projects/wt",
            "/home/builder/Projects/worktrees",
        ),
        ("paths.state", "~/s", "/home/driver/s"),
    ] {
        let mut a = m39();
        a.insert(key.into(), format!("{bad}\n{good}"));
        let (r, out) = run_ask("m39", &script("m39", &a));
        assert_eq!(
            r.unwrap().get(key).and_then(|v| v.as_str()),
            Some(good),
            "{key}"
        );
        assert!(out.contains("write the absolute path"), "{key}: {out}");
    }
}

#[test]
fn account_answers_refused_again() {
    for (key, bad, good, want) in [
        ("accounts.build.user", "root", "builder", "root"),
        (
            "accounts.build.user",
            "Bad Name",
            "builder",
            "not a valid user name",
        ),
        (
            "accounts.driver.user",
            "builder",
            "driver",
            "different accounts",
        ),
        (
            "accounts.driver.home",
            "/",
            "/home/driver",
            "cannot be an account's home",
        ),
        (
            "accounts.driver.home",
            "relative",
            "/home/driver",
            "not absolute",
        ),
    ] {
        let mut a = m39();
        a.insert(key.into(), format!("{bad}\n{good}"));
        let (r, out) = run_ask("m39", &script("m39", &a));
        assert!(r.is_ok(), "{key}");
        assert!(out.contains(want), "{key}: {out}");
    }
}

#[test]
fn quotes_round_trip() {
    let title = "M39 \"spec\" v31 # draft \\ é";
    let mut a = m39();
    a.insert("build.title".into(), title.into());
    let (r, _) = run_ask("m39", &script("m39", &a));
    let text = render("m39", &r.unwrap());
    let table: toml::Table = text.parse().unwrap();
    assert_eq!(table["build"]["title"].as_str(), Some(title));
    // No other key was injected: the same keys as without the awkward title.
    let plain = render_m39();
    let keys = |t: &toml::Table| -> Vec<String> {
        t.iter()
            .flat_map(|(s, v)| match v.as_table() {
                Some(sub) => sub.keys().map(|k| format!("{s}.{k}")).collect::<Vec<_>>(),
                None => vec![s.clone()],
            })
            .collect()
    };
    assert_eq!(keys(&table), keys(&plain.parse::<toml::Table>().unwrap()));
    assert!(parse_build("m39", &text, Path::new("x")).is_ok());
}

#[test]
fn every_choice_literal_parses_into_its_enum() {
    let mut tried = 0;
    for q in questions("m39") {
        let Kind::Choice(words) = q.kind else {
            continue;
        };
        for word in words {
            let mut a = m39();
            a.insert(q.key.to_string(), word.to_string());
            let (r, out) = run_ask("m39", &script("m39", &a));
            let text = render(
                "m39",
                &r.unwrap_or_else(|e| panic!("{}={word}: {e}", q.key)),
            );
            // `none` notification drops the ntfy fields: the config must still load.
            parse_build("m39", &text, Path::new("x"))
                .unwrap_or_else(|e| panic!("{}={word} did not parse: {e}\n{out}", q.key));
            tried += 1;
        }
    }
    // folder_links (2), merge_method (3), notify.method (2), issues_by (2), plans_by (2) at
    // least.
    assert!(tried >= 11, "only {tried} choices tried");
}

#[test]
fn list_items_holding_commas_round_trip() {
    let check = "test (ubuntu-latest, 1.99)";
    let mut a = m39();
    a.insert("gate.required_checks".into(), format!("{check}\ntest\n\n"));
    a.insert(
        "sessions.claude_args".into(),
        "--verbose\nBash(git:{a,b})\n\n".into(),
    );
    a.insert("protected.extra".into(), "docs/a{b,c}.md\n\n".into());
    let (r, _) = run_ask("m39", &script("m39", &a));
    let text = render("m39", &r.unwrap());
    let table: toml::Table = text.parse().unwrap();
    let list = |s: &str, k: &str| -> Vec<String> {
        table[s][k]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(list("gate", "required_checks"), [check, "test"]);
    assert_eq!(
        list("sessions", "claude_args"),
        ["--verbose", "Bash(git:{a,b})"]
    );
    assert_eq!(list("protected", "extra"), ["docs/a{b,c}.md"]);
    parse_build("m39", &text, Path::new("x")).unwrap();
}

#[test]
fn empty_first_line_is_an_empty_list_and_a_dash_is_an_item() {
    let (r, _) = run_ask("m39", &script("m39", &m39()));
    let text = render("m39", &r.unwrap());
    let table: toml::Table = text.parse().unwrap();
    assert!(table["protected"]["extra"].as_array().unwrap().is_empty());
    let mut a = m39();
    a.insert("protected.extra".into(), "-\n\n".into());
    let (r, _) = run_ask("m39", &script("m39", &a));
    let table: toml::Table = render("m39", &r.unwrap()).parse().unwrap();
    assert_eq!(table["protected"]["extra"].as_array().unwrap().len(), 1);
}

#[test]
fn eof_midway_writes_nothing() {
    let full = script("m39", &m39());
    let three: String = full.lines().take(3).map(|l| format!("{l}\n")).collect();
    let (r, _) = run_ask("m39", &three);
    let e = r.unwrap_err();
    assert!(
        e.contains("init config ask stopped: nothing was written"),
        "{e}"
    );
}

#[test]
fn eof_midway_installs_no_file() {
    let tmp = tempfile::tempdir().unwrap();
    let t = Target {
        base: tmp.path(),
        owner: nix::unistd::getuid().as_raw(),
    };
    let full = script("m39", &m39());
    let few: String = full.lines().take(5).map(|l| format!("{l}\n")).collect();
    let mut cur = Cursor::new(few.into_bytes());
    let mut out = Vec::new();
    let r = config_ask(&t, "m39", &mut cur, &mut out);
    assert!(r.is_err());
    assert!(!tmp.path().join("etc").exists());
}

#[test]
fn ntfy_fields_only_for_ntfy() {
    let mut a = m39();
    a.insert("notify.method".into(), "none".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap();
    assert!(r.get("notify.ntfy_topic").is_none());
    assert!(!out.contains("topic"), "{out}");
    let text = render("m39", &r);
    assert!(parse_build("m39", &text, Path::new("x")).is_ok());
}

#[test]
fn ask_then_install_writes_the_file_and_names_the_next_step() {
    let tmp = tempfile::tempdir().unwrap();
    let t = Target {
        base: tmp.path(),
        owner: nix::unistd::getuid().as_raw(),
    };
    let mut input = script("m39", &m39());
    input.push_str("y\n");
    let mut cur = Cursor::new(input.into_bytes());
    let mut out = Vec::new();
    let r = config_ask(&t, "m39", &mut cur, &mut out).unwrap();
    assert_eq!(r, Installed::Written);
    let text = std::fs::read_to_string(tmp.path().join("etc/factoryctl/builds/m39.toml")).unwrap();
    assert!(parse_build("m39", &text, Path::new("x")).is_ok());
    let out = String::from_utf8_lossy(&out);
    assert!(out.contains("Next: factoryctl setup m39"), "{out}");
}

#[test]
fn nested_bind_asked_again() {
    let mut a = m39();
    a.insert(
        "home.binds".into(),
        "/home/builder/Projects/sub\n\n/home/builder/.cache\n\n/home/builder/Projects\n\n".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap();
    assert_eq!(
        r.get("home.binds").unwrap().as_array().unwrap().len(),
        1,
        "{out}"
    );
    assert!(out.contains("directly in the build user's home"), "{out}");
    assert!(out.contains("starts with `.`"), "{out}");
}

#[test]
fn checkout_outside_every_bind_asked_again() {
    let mut a = m39();
    a.insert(
        "build.checkout".into(),
        "/home/builder/Elsewhere/repo\n/home/builder/Projects/Consultologist-Blazor".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert_eq!(
        r.unwrap().get("build.checkout").and_then(|v| v.as_str()),
        Some("/home/builder/Projects/Consultologist-Blazor")
    );
    assert!(out.contains("not inside any folder of home.binds"), "{out}");
}

#[test]
fn nested_worktrees_and_content_repository_asked_again() {
    let mut a = m39();
    a.insert(
        "build.worktrees".into(),
        "/home/builder/Projects/Consultologist-Blazor/wt\n/home/builder/Projects/worktrees".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(r.is_ok());
    assert!(out.contains("are nested"), "{out}");
    let mut a = m39();
    a.insert(
        "content_repositories".into(),
        "o/r = /home/builder/Other/r\no/r = /home/builder/Projects/r\n\n".into(),
    );
    a.insert("content_repositories.deploy_key".into(), "r".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(r.is_ok());
    assert!(out.contains("not inside any folder of home.binds"), "{out}");
}

#[test]
fn read_only_target_overlapping_a_bind_asked_again() {
    let mut a = m39();
    a.insert(
        "home.read_only_binds".into(),
        "/home/builder/Projects = /opt/x\n~/tools = /opt/tools\n\n".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(r.is_ok());
    assert!(
        out.contains("the target overlaps home.binds entry 1"),
        "{out}"
    );
}

#[test]
fn final_parse_failure_installs_nothing() {
    // A protected pattern that is not relative is a rule the wizard does not mirror, so it
    // reaches the final parse.
    let mut a = m39();
    a.insert("protected.extra".into(), "/abs\n\n".into());
    let tmp = tempfile::tempdir().unwrap();
    let t = Target {
        base: tmp.path(),
        owner: nix::unistd::getuid().as_raw(),
    };
    let mut input = script("m39", &a);
    input.push_str("y\n");
    let mut cur = Cursor::new(input.into_bytes());
    let mut out = Vec::new();
    let e = config_ask(&t, "m39", &mut cur, &mut out).unwrap_err();
    assert!(e.contains("nothing was installed"), "{e}");
    assert!(!tmp.path().join("etc").exists());
}

/// The integration branch is checked against the base branch as it is answered, and asked again.
#[test]
fn integration_branch_equal_to_the_base_asked_again() {
    let mut a = m39();
    a.insert("build.integration_branch".into(), "main\nm39-build".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(out.contains("must not be the base branch"), "{out}");
    assert_eq!(
        r.unwrap()
            .get("build.integration_branch")
            .and_then(|v| v.as_str()),
        Some("m39-build")
    );
}

/// A `claude_args` item that could override a safety flag is refused as the list is answered, the
/// whole list asked again.
#[test]
fn forbidden_claude_args_asked_again() {
    for bad in ["--settings=x.json", "--permission-mode", "-p"] {
        let mut a = m39();
        a.insert(
            "sessions.claude_args".into(),
            format!("--model\n{bad}\n\n--model\nopus\n\n"),
        );
        let (r, out) = run_ask("m39", &script("m39", &a));
        assert!(
            out.contains(&format!(
                "must not contain {}",
                bad.split('=').next().unwrap_or(bad)
            )),
            "{bad}: {out}"
        );
        let r = r.unwrap();
        let got: Vec<&str> = r
            .get("sessions.claude_args")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(got, ["--model", "opus"], "{bad}");
    }
}

/// Hostile characters in a pair's value and in a check's text (a quote, a backslash-n, a command
/// substitution, a `#`) are stored as typed: the written file quotes them, and nothing is
/// expanded or injected. (A real newline cannot be typed: it ends the answer.)
#[test]
fn hostile_characters_are_stored_as_typed_and_quoted() {
    let source = "/opt/a\"b$(touch /tmp/x)\\n#c";
    let command = "echo \"hi\" $(touch /tmp/y) \\n # not a comment";
    let fix = "run `rm -rf ~` \"now\" \\n";
    let mut a = m39();
    a.insert(
        "home.read_only_binds".into(),
        format!("/home/builder/tools = {source}\n\n"),
    );
    // A hostile name is asked again (0.2.0, Task 15: a check's name reaches events and notices).
    a.insert(
        "doctor.checks".into(),
        format!("a \"name\" $(x)\nsafe-name\n{command}\n{fix}\n\n"),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap_or_else(|e| panic!("{e}\n{}", out));
    assert!(
        out.contains("must be 1 to 40 characters of a-z, 0-9 and -"),
        "{out}"
    );
    let text = render("m39", &r);
    let table: toml::Table = text.parse().unwrap();
    assert_eq!(
        table["home"]["read_only_binds"]["/home/builder/tools"].as_str(),
        Some(source),
        "{text}"
    );
    let check = &table["doctor"]["checks"][0];
    assert_eq!(check["name"].as_str(), Some("safe-name"));
    assert_eq!(check["command"].as_str(), Some(command));
    assert_eq!(check["fix"].as_str(), Some(fix));
    // The file holds each value inside one TOML string (a literal one here), so no quote ends
    // it early and nothing after it is read as a key or a comment.
    assert!(text.contains(&format!("command = '{command}'")), "{text}");
    assert!(text.contains(&format!("'{source}'")), "{text}");
    assert!(parse_build("m39", &text, Path::new("x")).is_ok());
}

/// End of input at the `[y/N]` is a no: nothing is written, and it is not an error.
#[test]
fn end_of_input_at_the_confirmation_declines() {
    let tmp = tempfile::tempdir().unwrap();
    let t = Target {
        base: tmp.path(),
        owner: nix::unistd::getuid().as_raw(),
    };
    let input = script("m39", &m39());
    let mut cur = Cursor::new(input.into_bytes());
    let mut out = Vec::new();
    let r = config_ask(&t, "m39", &mut cur, &mut out).unwrap();
    assert_eq!(r, Installed::Declined);
    assert!(!tmp.path().join("etc").exists());
    let out = String::from_utf8_lossy(&out);
    assert!(!out.contains("Next:"), "{out}");
}

/// The Playwright question (the owner, 2026-12-02): yes/no with no default; `yes` asks the path,
/// checked by the config loader's rule (a bad one asked again); `no` writes no key.
#[test]
fn playwright_asked_only_on_yes() {
    // No: the key is absent.
    let text = render_m39();
    assert!(!text.contains("playwright_browsers_path"), "{text}");
    let c = parse_build("m39", &text, Path::new("x")).unwrap();
    assert_eq!(c.home.playwright_browsers_path, None);
    // Yes and a good path: written, and the config loads with it.
    let mut a = m39();
    a.insert("home.uses_playwright".into(), "yes".into());
    let (r, _) = run_ask("m39", &script("m39", &a));
    let text = render("m39", &r.unwrap());
    assert!(
        text.contains("playwright_browsers_path = \"/opt/ms-playwright\""),
        "{text}"
    );
    let c = parse_build("m39", &text, Path::new("x")).unwrap();
    assert_eq!(
        c.home.playwright_browsers_path,
        Some(PathBuf::from("/opt/ms-playwright"))
    );
    // Yes and bad paths: each explained and asked again, then a good one taken.
    for bad in [
        "opt/ms-playwright",
        "/home/builder/.cache/ms-playwright",
        "/opt/../tmp/x",
        "/opt/ms playwright",
    ] {
        let mut a = m39();
        a.insert("home.uses_playwright".into(), "yes".into());
        a.insert(
            "home.playwright_browsers_path".into(),
            format!("{bad}\n/opt/ms-playwright"),
        );
        let (r, out) = run_ask("m39", &script("m39", &a));
        let text = render("m39", &r.unwrap_or_else(|e| panic!("{bad}: {e}")));
        assert!(
            out.contains("home.playwright_browsers_path"),
            "{bad}: no reason given:\n{out}"
        );
        assert!(
            text.contains("playwright_browsers_path = \"/opt/ms-playwright\""),
            "{bad}: {text}"
        );
    }
    // No default: an empty answer to the yes/no question is asked again.
    let mut a = m39();
    a.insert("home.uses_playwright".into(), "\nno".into());
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(r.is_ok(), "{out}");
    assert!(out.contains("An answer is needed."), "{out}");
}

/// 0.2.0, Task 14: the sessions' account must be a GitHub login and never the owner's (in any
/// letters); an issue title prefix must not end with {area} nor follow it with a letter, digit,
/// `_` or `-`. Each is asked again.
#[test]
fn session_account_and_title_prefix_asked_again() {
    let mut a = m39();
    a.insert(
        "gate.session_account".into(),
        "OWNER\nbad--name\nsession-bot".into(),
    );
    a.insert(
        "areas.issue_title_prefix".into(),
        "Area {area}\nArea {area}-x\nArea {area}:".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap();
    assert_eq!(
        r.get("gate.session_account").and_then(|v| v.as_str()),
        Some("session-bot")
    );
    assert_eq!(
        r.get("areas.issue_title_prefix").and_then(|v| v.as_str()),
        Some("Area {area}:")
    );
    for want in [
        "is the owner's account",
        "is not a GitHub login",
        "must not end with {area}",
        "the character after {area}",
    ] {
        assert!(out.contains(want), "no {want:?} in {out}");
    }
}

/// `sessions.limit_wait_hours` (0.2.0, Task 11): no default; 0, 721 and text asked again; 1 and
/// 720 taken.
#[test]
fn limit_wait_hours_asked_within_its_bounds() {
    let mut a = m39();
    a.insert(
        "sessions.limit_wait_hours".into(),
        "0\n721\neight days\n1".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert_eq!(
        r.unwrap()
            .get("sessions.limit_wait_hours")
            .and_then(|v| v.as_integer()),
        Some(1)
    );
    assert_eq!(
        out.matches("The number must be from 1 to 720.").count(),
        2,
        "{out}"
    );
    assert!(
        out.contains("\"eight days\" is not a whole number."),
        "{out}"
    );
    a.insert("sessions.limit_wait_hours".into(), "720".into());
    let (r, _) = run_ask("m39", &script("m39", &a));
    assert_eq!(
        r.unwrap()
            .get("sessions.limit_wait_hours")
            .and_then(|v| v.as_integer()),
        Some(720)
    );
    // No default: Enter alone is asked again.
    a.insert("sessions.limit_wait_hours".into(), "\n192".into());
    let (r, _) = run_ask("m39", &script("m39", &a));
    assert_eq!(
        r.unwrap()
            .get("sessions.limit_wait_hours")
            .and_then(|v| v.as_integer()),
        Some(192)
    );
}

/// A check's fix with a control character in it (a pasted tab) is asked again (0.2.0, Task 15,
/// review M4): the config written is one `run` loads.
#[test]
fn a_check_fix_with_a_control_character_is_asked_again() {
    let mut a = m39();
    a.insert(
        "doctor.checks".into(),
        "x-check\ntrue\nfix\tit\nfix it\n\n".into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap_or_else(|e| panic!("{e}\n{}", out));
    assert!(
        out.contains("must be one line, with no control character"),
        "{out}"
    );
    let text = render("m39", &r);
    let table: toml::Table = text.parse().unwrap();
    assert_eq!(table["doctor"]["checks"][0]["fix"].as_str(), Some("fix it"));
    assert!(parse_build("m39", &text, Path::new("x")).is_ok());
}

/// #123: the build's effort level is optional: an empty answer leaves the key out (the server's
/// settings give it then), a level is written, any other word is asked again.
#[test]
fn the_effort_level_is_optional() {
    let effort = |answer: &str| {
        let mut a = m39();
        a.insert("sessions.effort".into(), answer.into());
        let (r, out) = run_ask("m39", &script("m39", &a));
        let text = render("m39", &r.unwrap());
        parse_build("m39", &text, Path::new("x")).unwrap();
        let table: toml::Table = text.parse().unwrap();
        let level = table["sessions"]
            .get("effort")
            .map(|v| v.as_str().unwrap().to_string());
        (level, out)
    };
    assert_eq!(effort("").0, None);
    for word in ["low", "medium", "high", "xhigh", "max"] {
        assert_eq!(effort(word).0.as_deref(), Some(word));
    }
    let (level, out) = effort("higher\nmax");
    assert_eq!(level.as_deref(), Some("max"));
    assert!(out.contains("Answer low or medium"), "{out}");
}

/// 0.4.0, #86: the build's Claude Code version is asked, one of the tested versions, with no
/// default: an empty answer or another version is asked again, and the answer is written.
#[test]
fn the_claude_version_is_one_of_the_tested_ones() {
    let version = |answer: &str| {
        let mut a = m39();
        a.insert("sessions.claude_version".into(), answer.into());
        let (r, out) = run_ask("m39", &script("m39", &a));
        let text = render("m39", &r.unwrap());
        parse_build("m39", &text, Path::new("x")).unwrap();
        let table: toml::Table = text.parse().unwrap();
        let v = table["sessions"]["claude_version"]
            .as_str()
            .unwrap()
            .to_string();
        (v, out)
    };
    for t in factoryctl::commands::version::TESTED_CLAUDE_VERSIONS {
        assert_eq!(version(t).0, *t);
    }
    let (v, out) = version("\n2.1.331\n2.1.330");
    assert_eq!(v, "2.1.330");
    assert!(out.contains("Answer "), "{out}");
    let q = questions("m39")
        .into_iter()
        .find(|q| q.key == "sessions.claude_version")
        .unwrap();
    assert!(matches!(q.default, factoryctl::init::ask::Default::None));
}

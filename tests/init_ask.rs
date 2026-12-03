mod common;

use common::FIXTURE;
use factoryctl::config::parse_build;
use factoryctl::init::ask::{Kind, ask, questions, render};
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
        (
            "build.runbook",
            "docs/customizable-workflow/package-format-v31/BUILD-RUNBOOK.md",
        ),
        ("areas.ids", "00-13"),
        ("areas.branch", "m39-area-{area}"),
        ("areas.issue_title_prefix", "M39 build, area {area}:"),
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
        ("sessions.max_sessions", "8"),
        ("sessions.wait_minutes", "60"),
        ("sessions.limit_wait_hours", "192"),
        ("sessions.claude_args", "\n"),
        (
            "home.credentials",
            "claude-token\ngh-token\nsigning-key\nssh-blazor\nssh-package-format\nssh-agents\nssh-provenance\n\n",
        ),
        (
            "home.deploy_keys",
            "Consultologist/Consultologist-Blazor = blazor\n\
             Consultologist/consultologist-package-format = package-format\n\
             Consultologist/consultologist-agents = agents\n\
             Consultologist/consultologist-provenance = provenance\n\n",
        ),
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
                "worktrees",
                "base_branch",
                "runbook",
            ],
        ),
        ("areas", vec!["ids", "issue_title_prefix"]),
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
        ("guard", vec!["forbid_commands", "plugins"]),
        (
            "sessions",
            vec![
                "max_sessions",
                "wait_minutes",
                "limit_wait_hours",
                "claude_args",
            ],
        ),
        ("home", vec!["credentials", "binds", "read_only_binds"]),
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

/// The M39 deploy keys, with the build's own repository named `repo` instead.
fn keys_for(repo: &str) -> String {
    format!(
        "{repo} = blazor\n\
         Consultologist/consultologist-package-format = package-format\n\
         Consultologist/consultologist-agents = agents\n\
         Consultologist/consultologist-provenance = provenance\n\n"
    )
}

#[test]
fn deploy_keys_asked() {
    let qs: Vec<&str> = questions("m39").iter().map(|q| q.key).collect();
    let at = |k: &str| qs.iter().position(|x| *x == k).unwrap();
    assert!(at("content_repositories") < at("home.deploy_keys"));
    assert!(at("home.deploy_keys") < at("home.credentials"));
    let (a, out) = run_ask("m39", &script("m39", &m39()));
    let text = render("m39", &a.unwrap());
    assert!(text.contains("deploy_keys = {"), "{text}");
    let cfg = parse_build("m39", &text, Path::new("x")).unwrap();
    assert_eq!(cfg.home.deploy_keys.len(), 4, "{out}");
}

#[test]
fn deploy_keys_refused_when_given() {
    let mut a = m39();
    a.insert(
        "home.deploy_keys".into(),
        "o/unknown = x\nConsultologist/Consultologist-Blazor = .hidden\n".to_string()
            + &keys_for("Consultologist/Consultologist-Blazor"),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    let r = r.unwrap();
    assert_eq!(
        r.get("home.deploy_keys")
            .unwrap()
            .as_table()
            .unwrap()
            .get("Consultologist/Consultologist-Blazor")
            .and_then(|v| v.as_str()),
        Some("blazor")
    );
    assert!(
        out.contains("\"o/unknown\" is not the build's repository"),
        "{out}"
    );
    assert!(out.contains("is not a host alias"), "{out}");
}

#[test]
fn deploy_keys_missing_one_asked_on() {
    let mut a = m39();
    a.insert(
        "home.deploy_keys".into(),
        "Consultologist/Consultologist-Blazor = blazor\n\n".to_string()
            + &keys_for("Consultologist/Consultologist-Blazor"),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(r.is_ok(), "{out}");
    assert!(out.contains("has no key for"), "{out}");
}

#[test]
fn credentials_checked_against_keys() {
    let mut a = m39();
    a.insert(
        "home.credentials".into(),
        "claude-token\ngh-token\nsigning-key\nssh-blazor\n\
         ssh-package-format\nssh-agents\nssh-provenance\nssh-spare\n\n\
         claude-token\ngh-token\nsigning-key\nssh-blazor\n\n\
         claude-token\ngh-token\nsigning-key\nssh-blazor\n\
         ssh-package-format\nssh-agents\nssh-provenance\n\n"
            .into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(r.is_ok(), "{out}");
    assert!(
        out.contains("\"ssh-spare\" is no home.deploy_keys alias"),
        "{out}"
    );
    assert!(out.contains("lacks \"ssh-agents\""), "{out}");
}

#[test]
fn required_key_has_no_default() {
    let mut a = m39();
    a.insert("build.repository".into(), "\nConsultologist/x".into());
    a.insert("home.deploy_keys".into(), keys_for("Consultologist/x"));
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
    a.insert("home.deploy_keys".into(), keys_for("o/r"));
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
    // folder_links (2), merge_method (3), notify.method (2) at least.
    assert!(tried >= 7, "only {tried} choices tried");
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
fn credentials_must_name_the_required_ids() {
    let mut a = m39();
    a.insert(
        "home.credentials".into(),
        "claude-token\ngh-token\n\nclaude-token\ngh-token\nsigning-key\nssh-blazor\n\
         ssh-package-format\nssh-agents\nssh-provenance\n\n"
            .into(),
    );
    let (r, out) = run_ask("m39", &script("m39", &a));
    assert!(r.is_ok());
    assert!(out.contains("signing-key"), "{out}");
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
    a.insert(
        "home.deploy_keys".into(),
        "Consultologist/Consultologist-Blazor = blazor\no/r = r\n\n".into(),
    );
    a.insert(
        "home.credentials".into(),
        "claude-token\ngh-token\nsigning-key\nssh-blazor\nssh-r\n\n".into(),
    );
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
    assert!(out.contains("overlaps the bind"), "{out}");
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
            out.contains(&format!("must not contain \"{bad}\"")),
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

/// A credential id listed twice, or not an id at all, is refused as the list is answered.
#[test]
fn duplicate_and_bad_credential_ids_asked_again() {
    let good = "claude-token\ngh-token\nsigning-key\nssh-blazor\nssh-package-format\nssh-agents\n\
                ssh-provenance\n\n";
    for (bad, want) in [
        (
            "claude-token\nclaude-token\ngh-token\nsigning-key\nssh-blazor\n\n",
            "\"claude-token\" is listed twice",
        ),
        (
            "claude-token\ngh-token\nsigning-key\nssh-config\n\n",
            "ssh-config",
        ),
        ("claude-token\ngh-token\nsigning-key\nother\n\n", "other"),
        ("claude-token\ngh-token\nsigning-key\nssh-\n\n", "ssh-"),
    ] {
        let mut a = m39();
        a.insert("home.credentials".into(), format!("{bad}{good}"));
        let (r, out) = run_ask("m39", &script("m39", &a));
        let r = r.unwrap_or_else(|e| panic!("{want}: {e}\n{out}"));
        assert!(out.contains(want), "{want}: {out}");
        assert_eq!(
            r.get("home.credentials").unwrap().as_array().unwrap().len(),
            7,
            "{want}"
        );
    }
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

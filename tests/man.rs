//! The man pages are generated from the clap definitions plus the hand-written sections.

#[path = "../examples/mangen/pages.rs"]
mod pages;

use factoryctl::cli;
use std::fs;

fn render() -> (tempfile::TempDir, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let files = pages::write_pages(dir.path()).unwrap();
    let names = files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    (dir, names)
}

fn page(dir: &tempfile::TempDir, name: &str) -> String {
    fs::read_to_string(dir.path().join(name)).unwrap()
}

#[test]
fn every_subcommand_has_a_page() {
    let (dir, names) = render();
    let mut expected = vec!["factoryctl.1".to_string()];
    let top = cli::command();
    for sub in top.get_subcommands().filter(|s| !s.is_hide_set()) {
        expected.push(format!("factoryctl-{}.1", sub.get_name()));
        for mode in sub.get_subcommands().filter(|s| !s.is_hide_set()) {
            expected.push(format!(
                "factoryctl-{}-{}.1",
                sub.get_name(),
                mode.get_name()
            ));
        }
    }
    for e in &expected {
        assert!(names.contains(e), "missing {e} in {names:?}");
    }
    assert!(names.contains(&"factoryctl-stop-abort.1".to_string()));
    assert!(names.contains(&"factoryctl-init-config.1".to_string()));
    assert!(names.contains(&"factoryctl-init-checkouts.1".to_string()));
    for mode in ["area", "plan", "protected"] {
        assert!(
            names.contains(&format!("factoryctl-add-{mode}.1")),
            "{mode}"
        );
    }
    // Three words (0.3.0, #94): the page tree recurses.
    for page in [
        "factoryctl-delete.1",
        "factoryctl-delete-logs.1",
        "factoryctl-delete-logs-unlisted.1",
        "factoryctl-delete-logs-unneeded.1",
    ] {
        assert!(
            names.contains(&page.to_string()),
            "missing {page} in {names:?}"
        );
    }
    // `stop session` is a real mode, so only the top-level names are checked.
    for hidden in ["factoryctl-session.1", "factoryctl-guard.1"] {
        assert!(!names.contains(&hidden.to_string()), "{hidden}");
    }
    assert!(!names.iter().any(|n| n.starts_with("factoryctl-guard")));
    assert!(!names.iter().any(|n| n.starts_with("factoryctl-session-")));
    assert!(!names.iter().any(|n| n.starts_with("factoryctl-add-helper")));
    let top = page(&dir, "factoryctl.1");
    assert!(!top.contains("helper") && !top.contains("Two commands"));
}

#[test]
fn top_page_has_the_extra_sections() {
    let (dir, _) = render();
    let top = page(&dir, "factoryctl.1");
    for h in [
        ".SH \"EXIT STATUS\"",
        ".SH FILES",
        ".SH ENVIRONMENT",
        ".SH \"SEE ALSO\"",
    ] {
        assert!(top.contains(h), "missing {h}");
    }
    let exit = &top[top.find(".SH \"EXIT STATUS\"").unwrap()..];
    let exit = &exit[..exit[1..].find("\n.SH").map_or(exit.len(), |i| i + 1)];
    for code in ["0", "1", "2", "3", "4", "5"] {
        assert!(
            exit.contains(&format!(".TP\n\\fB{code}\\fR\n")),
            "no entry for exit {code}"
        );
    }
    assert!(exit.contains("usage error"));
    assert!(exit.contains("needs the owner"));
    assert!(exit.contains("setup is wrong"));
    assert!(exit.contains("unfinished"));
    for f in [
        "/etc/factoryctl/builds/<build>.toml",
        "/etc/factoryctl/credentials/",
        "/var/lib/factoryctl/",
    ] {
        assert!(
            top.contains(&f.replace('-', "\\-")) || top.contains(f),
            "{f}"
        );
    }
    assert!(top.contains("NO_COLOR"));
}

#[test]
fn top_page_names_the_hidden_commands() {
    let (dir, _) = render();
    let top = page(&dir, "factoryctl.1");
    let at = top
        .find(".SH \"COMMANDS RUN BY OTHER PROGRAMS\"")
        .expect("section");
    let sec = &top[at..];
    let sec = &sec[..sec[1..].find("\n.SH").map_or(sec.len(), |i| i + 1)];
    assert!(sec.contains("session"));
    assert!(sec.contains("systemd"));
    assert!(sec.contains("session socket"));
    assert!(sec.contains("guard"));
    assert!(sec.contains("Claude Code"));
    assert!(sec.contains("managed settings"));
    assert!(sec.contains("before every tool call"));
    assert!(sec.contains("not run by hand"));
    assert!(sec.contains("docs/04"));
}

#[test]
fn pages_carry_the_about_text() {
    let (dir, _) = render();
    let abort = cli::command()
        .find_subcommand("stop")
        .unwrap()
        .find_subcommand("abort")
        .unwrap()
        .get_about()
        .unwrap()
        .to_string();
    assert!(page(&dir, "factoryctl-stop-abort.1").contains(abort.trim_end_matches('.')));
}

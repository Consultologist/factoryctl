use clap_complete::Shell;
use factoryctl::cli;

fn names(cmd: &clap::Command, out: &mut Vec<String>) {
    for s in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
        out.push(s.get_name().to_string());
        names(s, out);
    }
}

#[test]
fn completions_name_every_command() {
    let mut expected = Vec::new();
    names(&cli::public_command(), &mut expected);
    assert!(expected.contains(&"abort".to_string()));
    assert!(expected.contains(&"claude-version".to_string()));
    assert!(expected.contains(&"runbook".to_string()));
    // `init tool` (0.3.0, #94).
    assert!(expected.contains(&"tool".to_string()));
    // `init checkouts` (0.5.0, #143).
    assert!(expected.contains(&"checkouts".to_string()));
    // `delete logs unlisted|unneeded` (0.3.0, #94).
    for mode in ["delete", "logs", "unlisted", "unneeded"] {
        assert!(expected.contains(&mode.to_string()), "{mode}");
    }
    for mode in ["add", "area", "plan", "protected"] {
        assert!(expected.contains(&mode.to_string()), "{mode}");
    }
    for shell in [Shell::Bash, Shell::Zsh, Shell::Fish] {
        let mut buf = Vec::new();
        clap_complete::generate(shell, &mut cli::public_command(), "factoryctl", &mut buf);
        let text = String::from_utf8(buf).unwrap();
        for n in &expected {
            assert!(text.contains(n.as_str()), "{shell}: no {n}");
        }
        // `session` is also a mode of `stop`, so only `guard` (and its about text) can be
        // checked as text; `session` has no clap definition at all (main.rs handles it).
        assert!(
            !text.contains("PreToolUse"),
            "{shell} names the hidden guard"
        );
        assert!(
            !text.contains("factoryctl__subcmd__guard") && !text.contains("(guard)"),
            "{shell}"
        );
        assert!(!text.contains("add-helper"), "{shell}");
        assert!(
            !text.contains("factoryctl,guard") && !text.contains("\"guard\""),
            "{shell}"
        );
        assert!(
            !text.contains("'guard:") && !text.contains(" guard "),
            "{shell}"
        );
    }
}

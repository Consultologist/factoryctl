//! Quoting a value for a command the owner will paste into a shell.

/// `s` as one shell word: bare when it is not empty and every character is in
/// `[A-Za-z0-9_./:@%+=,-]`, otherwise single-quoted with each `'` written `'\''`.
pub fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./:@%+=,-".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// The line that runs `name` (`add plan`, say) on `build` with `values`, to copy into a shell: each
/// quoted where it must be, and after `--` when one could be read as a flag.
pub fn add_line(name: &str, build: &str, values: &[&str]) -> String {
    let mut line = format!("sudo factoryctl {name} {build}");
    if values.iter().any(|v| v.starts_with('-')) {
        line.push_str(" --");
    }
    for v in values {
        line.push(' ');
        line.push_str(&shell_quote(v));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::shell_quote;

    #[test]
    fn quote_leaves_plain_values_bare() {
        assert_eq!(shell_quote("builder"), "builder");
        assert_eq!(shell_quote("/home/b/Projects"), "/home/b/Projects");
    }

    #[test]
    fn quote_wraps_the_rest() {
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn quote_round_trips_through_sh() {
        for input in ["a b", "it's", "$HOME", "a;b", "*", "\\", "`x`", "a\nb"] {
            let out = std::process::Command::new("/usr/bin/sh")
                .arg("-c")
                .arg(format!("printf %s {}", shell_quote(input)))
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), input);
        }
    }
}

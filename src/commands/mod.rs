//! One file per command group; `main` calls these. Everything a command prints goes through
//! a writer, and everything it needs from the system is passed in, so tests use fakes.

pub mod version;

use std::io::IsTerminal;

/// `--color`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}

/// The one place colour is decided and applied; every command's output goes through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub color: bool,
}

impl Style {
    /// `always` and `never` are as said. `auto` is colour only on a terminal and with
    /// `NO_COLOR` unset or empty (no-color.org: a non-empty value turns colour off).
    pub fn resolve(choice: ColorChoice, is_terminal: bool, no_color: Option<&str>) -> Style {
        let color = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => is_terminal && no_color.is_none_or(str::is_empty),
        };
        Style { color }
    }

    /// For standard output.
    pub fn for_stdout(choice: ColorChoice) -> Style {
        let no_color = std::env::var("NO_COLOR").ok();
        Style::resolve(choice, std::io::stdout().is_terminal(), no_color.as_deref())
    }

    /// For standard error (the error lines).
    pub fn for_stderr(choice: ColorChoice) -> Style {
        let no_color = std::env::var("NO_COLOR").ok();
        Style::resolve(choice, std::io::stderr().is_terminal(), no_color.as_deref())
    }

    fn paint(self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    pub fn red(self, text: &str) -> String {
        self.paint("31", text)
    }
    pub fn green(self, text: &str) -> String {
        self.paint("32", text)
    }
    pub fn yellow(self, text: &str) -> String {
        self.paint("33", text)
    }
}
